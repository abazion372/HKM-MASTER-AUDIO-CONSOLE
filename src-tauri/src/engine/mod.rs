//! HKM native audio engine — orchestration module.
//!
//! The engine owns the whole audio path in Rust: WASAPI capture threads →
//! rtrb rings → the DSP graph running on the primary render thread → WASAPI
//! render (primary + aux zone sinks + OBS stream bus). The webview is a pure
//! control surface: it swaps config snapshots in and polls meters out. No
//! audio byte ever crosses the IPC boundary.
//!
//! Reconciliation model: applying a new config only swaps the atomic
//! snapshot (faders/EQ/FX knobs take effect at the next 128-frame chunk).
//! When the *hardware patch* changes (different capture devices, primary
//! endpoint, aux zone sinks, or the raw/exclusive override), the stream set
//! is rebuilt — the same full-snapshot-and-rebuild pattern the web engine's
//! self-healing watchdog used, now with native streams.

pub mod analyzer;
pub mod control;
pub mod dsp;
pub mod fx;
pub mod graph;
pub mod io;
pub mod master;
pub mod params;
pub mod rail;
pub mod strip;

use analyzer::Analyzer;
use control::ControlPlane;
use params::{EngineConfig, EngineStatus, RailMeter};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Fast meter snapshot (mirrors FastMeterSnapshot + rail telemetry for the UI).
#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FastMeters {
    pub is_running: bool,
    pub sample_rate: u32,
    pub pre_rms_db: f32,
    pub post_rms_db: f32,
    pub post_l_rms_db: f32,
    pub post_r_rms_db: f32,
    pub post_peak_db: f32,
    pub post_l_peak_db: f32,
    pub post_r_peak_db: f32,
    pub captured_channels: usize,
    pub channel_rms_db: Vec<f32>,
    pub channel_peak_db: Vec<f32>,
    pub channel_comp_gr_db: Vec<f32>,
    pub master_gr_db: f32,
    pub limiter_gr_db: f32,
    pub rail_telemetry: HashMap<String, RailMeter>,
    pub underruns: u64,
    pub overruns: u64,
}

pub struct NativeEngine {
    plane: Arc<ControlPlane>,
    inner: Mutex<Option<RunningEngine>>,
    watchdog_stop: Arc<AtomicBool>,
}

struct RunningEngine {
    primary: io::PrimaryHandle,
    feeds: Vec<io::CaptureHandle>,
    sinks: Vec<io::SinkHandle>,
    stream_sink: Option<io::SinkHandle>,
    analyzer: Arc<Mutex<Analyzer>>,
    capture_sig: String,
    route_sig: String,
}

impl NativeEngine {
    pub fn new() -> Arc<Self> {
        Arc::new(NativeEngine {
            plane: Arc::new(ControlPlane::new()),
            inner: Mutex::new(None),
            watchdog_stop: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn plane(&self) -> &Arc<ControlPlane> {
        &self.plane
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap().is_some()
    }

    /// Force a full stream rebuild (used by `recoverAudioGraph`).
    pub fn restart(&self) -> Result<EngineStatus, String> {
        let cfg = self.plane.load_config();
        self.start((*cfg).clone())
    }

    // -----------------------------------------------------------------
    // Signatures — decide when the hardware patch must be rebuilt
    // -----------------------------------------------------------------

    fn capture_signature(cfg: &EngineConfig) -> String {
        let mut sig = cfg.capture_binding_signature();
        if cfg.source_mode == "desktop-audio" {
            sig.push_str("|bridge");
        }
        sig
    }

    fn route_signature(cfg: &EngineConfig) -> String {
        let mut sig = String::new();
        let raw = &cfg.monitor.raw_output;
        if raw.enabled {
            sig.push_str(&format!(
                "raw:{}:{}:{};",
                raw.endpoint_id.clone().unwrap_or_default(),
                raw.channels.unwrap_or(2),
                raw.exclusive
            ));
        } else {
            sig.push_str(&format!(
                "out:{};",
                cfg.monitor.output_endpoint_id.clone().unwrap_or_default()
            ));
        }
        sig.push_str(&format!("stream:{};", cfg.monitor.stream_endpoint_id.clone().unwrap_or_default()));
        let mut aux: Vec<&String> = cfg
            .zones
            .iter()
            .filter_map(|z| z.hardware_output_id.as_ref())
            .collect();
        aux.sort();
        aux.dedup();
        for a in aux {
            sig.push_str(a);
            sig.push(',');
        }
        sig
    }

    // -----------------------------------------------------------------
    // Lifecycle
    // -----------------------------------------------------------------

    /// Start the engine with a full config snapshot.
    pub fn start(&self, cfg: EngineConfig) -> Result<EngineStatus, String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.is_some() {
            self.stop_locked(&mut inner);
        }
        self.plane.store_config(cfg.clone());
        let running = self.build_streams(&cfg)?;
        let status = self.make_status(&running);
        *inner = Some(running);
        self.plane.running.store(true, Ordering::Release);
        self.plane.set_status(|s| *s = status.clone());
        Ok(status)
    }

    /// Stop everything (audio path stands down; config is kept).
    pub fn stop(&self) -> EngineStatus {
        let mut inner = self.inner.lock().unwrap();
        self.stop_locked(&mut inner);
        self.plane.running.store(false, Ordering::Release);
        let status = self.plane.get_status();
        status
    }

    fn stop_locked(&self, inner: &mut Option<RunningEngine>) {
        self.watchdog_stop.store(true, Ordering::Relaxed);
        if let Some(mut running) = inner.take() {
            running.primary.stop();
            for feed in running.feeds.iter_mut() {
                feed.stop();
            }
            for sink in running.sinks.iter_mut() {
                sink.stop();
            }
            if let Some(ss) = running.stream_sink.as_mut() {
                ss.stop();
            }
        }
        self.watchdog_stop.store(false, Ordering::Relaxed);
    }

    /// Apply a new config; rebuilds streams only when the patch changed.
    pub fn apply_config(&self, cfg: EngineConfig) -> EngineStatus {
        let capture_sig = Self::capture_signature(&cfg);
        let route_sig = Self::route_signature(&cfg);
        self.plane.store_config(cfg.clone());
        let mut inner = self.inner.lock().unwrap();
        match inner.as_mut() {
            None => self.plane.get_status(),
            Some(running) => {
                let rebuild = running.capture_sig != capture_sig || running.route_sig != route_sig;
                if rebuild {
                    let cfg_now = self.plane.load_config();
                    drop(inner);
                    match self.build_streams(&cfg_now) {
                        Ok(new_running) => {
                            let mut inner = self.inner.lock().unwrap();
                            self.stop_locked(&mut inner);
                            let status = self.make_status(&new_running);
                            *inner = Some(new_running);
                            self.plane.set_status(|s| *s = status.clone());
                            status
                        }
                        Err(err) => {
                            self.plane.set_status(|s| {
                                s.last_error = Some(err.clone());
                            });
                            self.plane.get_status()
                        }
                    }
                } else {
                    self.plane.get_status()
                }
            }
        }
    }

    fn make_status(&self, running: &RunningEngine) -> EngineStatus {
        EngineStatus {
            running: true,
            sample_rate: running.primary.info.sample_rate,
            period_frames: running.primary.info.period_frames,
            render_channels: running.primary.info.channels,
            render_endpoint: running.primary.info.endpoint.clone(),
            render_mode: Some(running.primary.info.mode.to_string()),
            captures: running
                .feeds
                .iter()
                .map(|f| f.binding_id.clone())
                .collect(),
            underruns: self.plane.meters.underruns.load(Ordering::Relaxed),
            overruns: self.plane.meters.overruns.load(Ordering::Relaxed),
            recoveries: self.plane.recovery_count.load(Ordering::Relaxed),
            last_error: None,
        }
    }

    // -----------------------------------------------------------------
    // Stream construction
    // -----------------------------------------------------------------

    fn build_streams(&self, cfg: &EngineConfig) -> Result<RunningEngine, String> {
        let devices = io::enumerate_devices();
        let labels: HashMap<String, String> = devices
            .iter()
            .map(|d| (d.id.clone(), d.label.clone()))
            .collect();
        let default_render = devices
            .iter()
            .find(|d| d.direction == "render" && d.is_default)
            .map(|d| d.id.clone());

        // ---- primary endpoint resolution (no hardcoded ids) ----
        let raw = &cfg.monitor.raw_output;
        let (primary_endpoint, exclusive, channels_hint) = if raw.enabled {
            (
                raw.endpoint_id.clone().filter(|s| !s.is_empty()).or(default_render.clone()),
                raw.exclusive,
                raw.channels,
            )
        } else {
            (
                cfg.monitor
                    .output_endpoint_id
                    .clone()
                    .filter(|s| !s.is_empty() && s != "default")
                    .or(default_render.clone()),
                false,
                None,
            )
        };

        // ---- capture feeds ----
        let mut wanted: Vec<(String, Option<String>, bool, bool)> = Vec::new(); // (binding, endpoint, loopback, process)
        for ch in cfg.channels.iter() {
            let bind = match ch.hardware_input_id.as_deref() {
                Some(b) if !b.is_empty() => b,
                _ => continue,
            };
            if bind == io::DESKTOP_LOOPBACK_ID {
                wanted.push((bind.to_string(), None, false, true));
            } else if let Some(pid_str) = bind.strip_prefix("native-app-audio:") {
                // per-app process loopback: pid embedded in the binding id
                let _ = pid_str.parse::<u32>();
                wanted.push((bind.to_string(), None, false, true));
            } else if bind == "default" || bind == "communications" {
                wanted.push((bind.to_string(), None, false, false));
            } else if let Some(dev) = devices.iter().find(|d| d.id == bind) {
                if dev.direction == "capture" {
                    wanted.push((bind.to_string(), Some(dev.id.clone()), false, false));
                } else {
                    // render endpoint bound as an input = loopback capture
                    wanted.push((bind.to_string(), Some(dev.id.clone()), true, false));
                }
            }
        }
        if cfg.source_mode == "desktop-audio"
            && !wanted.iter().any(|w| w.0 == io::DESKTOP_LOOPBACK_ID)
        {
            wanted.push((io::DESKTOP_LOOPBACK_ID.to_string(), None, false, true));
        }
        wanted.sort();
        wanted.dedup();

        // provisional engine rate: primary endpoint mix rate if known, else 48k
        let engine_rate = devices
            .iter()
            .find(|d| Some(&d.id) == primary_endpoint.as_ref() && d.direction == "render")
            .map(|d| d.sample_rate)
            .unwrap_or(48_000);

        let mut feeds: Vec<io::CaptureHandle> = Vec::new();
        for (binding, endpoint, loopback, process) in &wanted {
            let label = endpoint
                .as_ref()
                .and_then(|e| labels.get(e).cloned())
                .unwrap_or_else(|| "desktop-audio".to_string());
            match io::start_capture(
                binding.clone(),
                label,
                endpoint.clone(),
                *loopback,
                *process,
                engine_rate,
                self.plane.clone(),
            ) {
                Ok(feed) => feeds.push(feed),
                Err(err) => {
                    for f in feeds.iter_mut() {
                        f.stop();
                    }
                    return Err(format!("cannot open input '{binding}': {err}"));
                }
            }
        }

        // ---- aux zone sinks ----
        let mut aux_ids: Vec<String> = Vec::new();
        for zone in cfg.zones.iter() {
            let sink = match zone.hardware_output_id.as_deref() {
                Some(s) if !s.is_empty() && s != "default" => s,
                _ => continue,
            };
            if Some(sink) == primary_endpoint.as_deref() {
                continue; // primary sink renders via the main graph
            }
            if let Some(dev) = devices.iter().find(|d| d.id == sink && d.direction == "render") {
                if graph::is_virtual_cable_label(&dev.label) {
                    continue;
                }
                if !aux_ids.contains(&dev.id) {
                    aux_ids.push(dev.id.clone());
                }
            }
        }
        let mut sinks: Vec<io::SinkHandle> = Vec::new();
        for id in &aux_ids {
            let label = labels.get(id).cloned().unwrap_or_else(|| id.clone());
            match io::start_sink(Some(id.clone()), label) {
                Ok(sink) => sinks.push(sink),
                Err(err) => {
                    for f in feeds.iter_mut() {
                        f.stop();
                    }
                    for s in sinks.iter_mut() {
                        s.stop();
                    }
                    return Err(format!("cannot open zone output: {err}"));
                }
            }
        }

        // ---- stream/OBS sink ----
        let mut stream_sink = None;
        if let Some(stream_ep) = cfg.monitor.stream_endpoint_id.as_deref() {
            if !stream_ep.is_empty() && stream_ep != "none" && stream_ep != "default" {
                if let Some(dev) = devices
                    .iter()
                    .find(|d| d.id == stream_ep && d.direction == "render")
                {
                    let label = dev.label.clone();
                    stream_sink = io::start_sink(Some(dev.id.clone()), label).ok();
                }
            } else if stream_ep == "default" {
                stream_sink = io::start_sink(None, "Stream (default output)".into()).ok();
            }
        }

        // ---- analysis rings + graph + primary ----
        let (pre_prod, pre_cons) = rtrb::RingBuffer::new(control::ANALYSIS_FRAMES * 4);
        let (post_prod, post_cons) = rtrb::RingBuffer::new(control::ANALYSIS_FRAMES * 4);
        let graph = graph::EngineGraph::with_analysis_rings(
            self.plane.clone(),
            Some(pre_prod),
            Some(post_prod),
        );
        let config_generation = self.plane.config_generation.clone();

        let feed_workers: Vec<io::CaptureWorker> =
            feeds.iter_mut().map(|f| f.take_worker()).collect();
        let sink_workers: Vec<io::SinkWorker> =
            sinks.iter_mut().map(|s| s.take_worker()).collect();
        let stream_worker = stream_sink.as_mut().map(|s| s.take_worker());

        let primary = io::start_primary(
            primary_endpoint.clone(),
            exclusive,
            channels_hint,
            self.plane.clone(),
            graph,
            feed_workers,
            sink_workers,
            stream_worker,
            config_generation,
        )
        .map_err(|err| {
            for f in feeds.iter_mut() {
                f.stop();
            }
            for s in sinks.iter_mut() {
                s.stop();
            }
            if let Some(ss) = stream_sink.as_mut() {
                ss.stop();
            }
            err
        })?;

        // ---- analyzer + watchdog ----
        let fs = primary.info.sample_rate;
        let analyzer = Arc::new(Mutex::new(Analyzer::new(fs)));
        let watchdog_analyzer = analyzer.clone();
        let watchdog_plane = self.plane.clone();
        let watchdog_stop = self.watchdog_stop.clone();
        let mut pre_cons = pre_cons;
        let mut post_cons = post_cons;
        let mut pre_buf: Vec<f32> = Vec::new();
        let mut post_buf: Vec<f32> = Vec::new();
        let _ = std::thread::Builder::new()
            .name("hkm-watchdog".into())
            .spawn(move || {
                loop {
                    if watchdog_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    analyzer::drain_ring(&mut pre_cons, &mut pre_buf, control::ANALYSIS_FRAMES);
                    analyzer::drain_ring(&mut post_cons, &mut post_buf, control::ANALYSIS_FRAMES);
                    let cfg = watchdog_plane.load_config();
                    let label = cfg
                        .channels
                        .iter()
                        .find(|c| {
                            c.hardware_input_id
                                .as_deref()
                                .map(|b| !b.is_empty())
                                .unwrap_or(false)
                        })
                        .and_then(|c| c.hardware_input_id.clone());
                    watchdog_analyzer
                        .lock()
                        .unwrap()
                        .tick(&watchdog_plane, &cfg, fs, &pre_buf, &post_buf, label.as_deref());
                }
            });

        Ok(RunningEngine {
            primary,
            feeds,
            sinks,
            stream_sink,
            analyzer,
            capture_sig: Self::capture_signature(cfg),
            route_sig: Self::route_signature(cfg),
        })
    }

    // -----------------------------------------------------------------
    // Telemetry / meters
    // -----------------------------------------------------------------

    pub fn fast_meters(&self) -> FastMeters {
        let inner = self.inner.lock().unwrap();
        let m = &self.plane.meters;
        let f = |v: &std::sync::atomic::AtomicU32| f32::from_bits(v.load(Ordering::Relaxed));
        let strip_count = if let Some(r) = inner.as_ref() {
            r.analyzer
                .lock()
                .unwrap()
                .telemetry()
                .captured_channels
        } else {
            0
        };
        let mut channel_rms = Vec::with_capacity(strip_count);
        let mut channel_peak = Vec::with_capacity(strip_count);
        let mut channel_gr = Vec::with_capacity(strip_count);
        for i in 0..strip_count.min(control::MAX_STRIPS) {
            channel_rms.push(m.strips.read_rms(i));
            channel_peak.push(m.strips.read_peak(i));
            channel_gr.push(f(&m.strips.comp_gr_db[i]));
        }
        let mut rails = HashMap::new();
        let zone_ids = self.plane.meters.rails.zone_ids.lock().unwrap().clone();
        for (i, zid) in zone_ids.iter().enumerate().take(control::MAX_RAILS) {
            rails.insert(
                zid.clone(),
                RailMeter {
                    rms_db: f(&m.rails.rms_db[i]),
                    peak_db: f(&m.rails.peak_db[i]),
                    limiter_reduction_db: f(&m.rails.limiter_db[i]),
                    clipping: m.rails.clipping[i].load(Ordering::Relaxed),
                },
            );
        }
        FastMeters {
            is_running: inner.is_some(),
            sample_rate: inner.as_ref().map(|r| r.primary.info.sample_rate).unwrap_or(48_000),
            pre_rms_db: f(&m.pre_rms_db),
            post_rms_db: f(&m.post_rms_db),
            post_l_rms_db: f(&m.post_l_rms_db),
            post_r_rms_db: f(&m.post_r_rms_db),
            post_peak_db: f(&m.post_peak_db),
            post_l_peak_db: f(&m.post_l_peak_db),
            post_r_peak_db: f(&m.post_r_peak_db),
            captured_channels: strip_count,
            channel_rms_db: channel_rms,
            channel_peak_db: channel_peak,
            channel_comp_gr_db: channel_gr,
            master_gr_db: f(&m.master_gr_db),
            limiter_gr_db: f(&m.limiter_gr_db),
            rail_telemetry: rails,
            underruns: m.underruns.load(Ordering::Relaxed),
            overruns: m.overruns.load(Ordering::Relaxed),
        }
    }

    pub fn telemetry(&self) -> analyzer::SignalTelemetry {
        let inner = self.inner.lock().unwrap();
        match inner.as_ref() {
            Some(r) => r.analyzer.lock().unwrap().telemetry(),
            None => analyzer::SignalTelemetry::default(),
        }
    }

    pub fn spectrum(&self) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let inner = self.inner.lock().unwrap();
        match inner.as_ref() {
            Some(r) => r.analyzer.lock().unwrap().spectrum(),
            None => (
                Vec::new(),
                vec![-96.0; 2048],
                vec![-96.0; 2048],
            ),
        }
    }

    pub fn status(&self) -> EngineStatus {
        let inner = self.inner.lock().unwrap();
        match inner.as_ref() {
            Some(r) => {
                let mut s = self.make_status(r);
                s.running = true;
                s
            }
            None => self.plane.get_status(),
        }
    }
}

impl Default for NativeEngine {
    fn default() -> Self {
        unreachable!("use NativeEngine::new()")
    }
}
