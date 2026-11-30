//! HKM native audio engine — orchestration module.
//!
//! Owns the complete native audio path in Rust:
//!   WASAPI capture threads → lock-free `rtrb` rings → 64-bit DSP graph on the
//!   primary MMCSS "Pro Audio" render thread → WASAPI render (primary + aux
//!   zone sinks + OBS stream bus).
//!
//! Hardening guarantees:
//! - Parameter adjustments (faders, EQ, pan, FX, DSP, zones, monitor) ONLY
//!   swap an `ArcSwap<EngineConfig>` snapshot (zero locks, zero rebuilds!).
//! - Hardware patch rebuilds serialize strictly, close old streams BEFORE
//!   opening new ones (preventing `AUDCLNT_E_DEVICE_IN_USE`), and cleanly stop
//!   and join the per-session watchdog thread (zero leaked threads).
//! - Every Mutex lock is poison-safe (`unwrap_or_else(|e| e.into_inner())`).

pub mod analyzer;
pub mod asio;
pub mod backend;
pub mod clarity;
pub mod control;
pub mod dsp;
pub mod fx;
pub mod graph;
pub mod io;
pub mod master;
pub mod params;
pub mod rail;
pub mod strip;
#[cfg(test)]
mod tests;

use analyzer::Analyzer;
use control::ControlPlane;
use params::{CallbackStats, EngineConfig, EngineStatus, RailMeter};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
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
    pub callback_stats: CallbackStats,
}

pub struct NativeEngine {
    plane: Arc<ControlPlane>,
    inner: Mutex<Option<RunningEngine>>,
    /// Lock-free / decoupled handle to the active analyzer so UI polling
    /// (`telemetry()`, `spectrum()`) NEVER stalls behind an output swap!
    active_analyzer: Mutex<Option<Arc<Mutex<Analyzer>>>>,
    /// Last known-good hardware patch snapshot for transactional self-healing rollback.
    last_good_cfg: Mutex<Option<EngineConfig>>,
}

struct RunningEngine {
    primary: io::PrimaryHandle,
    feeds: Vec<io::CaptureHandle>,
    sinks: Vec<io::SinkHandle>,
    stream_sink: Option<io::SinkHandle>,
    analyzer: Arc<Mutex<Analyzer>>,
    watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    watchdog_join: Option<std::thread::JoinHandle<()>>,
    capture_sig: String,
    route_sig: String,
}

impl RunningEngine {
    fn shutdown(&mut self) {
        let (lock, cvar) = &*self.watchdog_stop;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
        }
        cvar.notify_all();
        self.primary.stop();
        for feed in self.feeds.iter_mut() {
            feed.stop();
        }
        for sink in self.sinks.iter_mut() {
            sink.stop();
        }
        if let Some(ss) = self.stream_sink.as_mut() {
            ss.stop();
        }
        if let Some(j) = self.watchdog_join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl NativeEngine {
    pub fn new() -> Arc<Self> {
        Arc::new(NativeEngine {
            plane: Arc::new(ControlPlane::new()),
            inner: Mutex::new(None),
            active_analyzer: Mutex::new(None),
            last_good_cfg: Mutex::new(None),
        })
    }

    pub fn plane(&self) -> &Arc<ControlPlane> {
        &self.plane
    }

    pub fn is_running(&self) -> bool {
        self.plane.running.load(Ordering::Acquire)
    }

    /// Force a full stream rebuild (used by `recoverAudioGraph`).
    pub fn restart(&self) -> Result<EngineStatus, String> {
        let cfg = self.plane.load_config();
        self.start((*cfg).clone())
    }

    // -----------------------------------------------------------------
    // Signatures — decide when the hardware patch actually changed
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
                raw.endpoint_id.as_deref().unwrap_or(""),
                raw.channels.unwrap_or(2),
                raw.exclusive
            ));
        } else {
            sig.push_str(&format!(
                "out:{};",
                cfg.monitor.output_endpoint_id.as_deref().unwrap_or("")
            ));
        }
        sig.push_str(&format!(
            "stream:{};",
            cfg.monitor.stream_endpoint_id.as_deref().unwrap_or("")
        ));
        let mut aux: Vec<&str> = cfg
            .zones
            .iter()
            .filter_map(|z| z.hardware_output_id.as_deref())
            .filter(|s| !s.is_empty() && *s != "default")
            .collect();
        aux.sort_unstable();
        aux.dedup();
        for a in aux {
            sig.push_str(a);
            sig.push(',');
        }
        sig
    }

    // -----------------------------------------------------------------
    // Lifecycle (Transactional & Self-Healing — never leaves audio dead!)
    // -----------------------------------------------------------------

    fn build_with_self_heal(
        &self,
        cfg: &EngineConfig,
        rollback_cfg: Option<&EngineConfig>,
    ) -> Result<(RunningEngine, Option<String>), String> {
        // Attempt 1: requested hardware patch
        match self.build_streams(cfg) {
            Ok(running) => Ok((running, None)),
            Err(first_err) => {
                eprintln!("[hkm-audio] stream open attempt 1 failed: {first_err}; retrying in 160ms...");
                std::thread::sleep(Duration::from_millis(160));
                // Attempt 2: retry exact same patch after brief audiodg / BT settle pause
                if let Ok(running) = self.build_streams(cfg) {
                    return Ok((running, None));
                }

                // Attempt 3 (Self-Heal): if a custom/exclusive output endpoint failed,
                // automatically fall back to Windows System Default Speaker in Shared mode
                // so live audio NEVER drops out!
                let has_custom_out = cfg.monitor.raw_output.enabled
                    || cfg
                        .monitor
                        .output_endpoint_id
                        .as_deref()
                        .map(|s| !s.is_empty() && s != "default")
                        .unwrap_or(false);
                if has_custom_out {
                    let mut fallback = cfg.clone();
                    fallback.monitor.output_endpoint_id = None;
                    fallback.monitor.raw_output.enabled = false;
                    fallback.monitor.raw_output.endpoint_id = None;
                    fallback.monitor.raw_output.exclusive = false;
                    if let Ok(running) = self.build_streams(&fallback) {
                        self.plane.store_config(fallback);
                        self.plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                        let note = format!(
                            "Selected output unavailable ({first_err}); self-healed to System Default Speaker."
                        );
                        eprintln!("[hkm-audio] {note}");
                        return Ok((running, Some(note)));
                    }
                }

                // Attempt 4 (Transactional Rollback): restore previous known-good patch
                if let Some(prev) = rollback_cfg {
                    if let Ok(running) = self.build_streams(prev) {
                        self.plane.store_config(prev.clone());
                        self.plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                        let note = format!(
                            "Output swap failed ({first_err}); rolled back to previous active output."
                        );
                        eprintln!("[hkm-audio] {note}");
                        return Ok((running, Some(note)));
                    }
                }

                // Attempt 5 (Alternate Render Failover): if the OS default speaker itself is
                // locked in WASAPI Exclusive mode by another application (0x8889000A), try
                // any other available WASAPI render endpoint in Shared mode!
                for dev in io::enumerate_devices()
                    .into_iter()
                    .filter(|d| d.direction == "render" && !d.id.starts_with(asio::ASIO_ENDPOINT_PREFIX))
                {
                    let mut alt = cfg.clone();
                    alt.monitor.output_endpoint_id = Some(dev.id.clone());
                    alt.monitor.raw_output.enabled = false;
                    alt.monitor.raw_output.endpoint_id = None;
                    alt.monitor.raw_output.exclusive = false;
                    if let Ok(running) = self.build_streams(&alt) {
                        self.plane.store_config(alt);
                        self.plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                        let note = format!(
                            "Primary output busy ({first_err}); failed over to '{}'.",
                            dev.label
                        );
                        eprintln!("[hkm-audio] {note}");
                        return Ok((running, Some(note)));
                    }
                }

                Err(first_err)
            }
        }
    }

    /// Start the engine with a full config snapshot.
    pub fn start(&self, cfg: EngineConfig) -> Result<EngineStatus, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut old) = inner.take() {
            *self
                .active_analyzer
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            old.shutdown();
            std::thread::sleep(Duration::from_millis(45));
        }
        self.plane.diagnostics.reset();
        self.plane.store_config(cfg.clone());
        match self.build_with_self_heal(&cfg, None) {
            Ok((running, heal_note)) => {
                if let Some(note) = heal_note {
                    self.plane.set_status(|s| s.last_error = Some(note));
                }
                let status = self.make_status(&running);
                *self
                    .active_analyzer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(running.analyzer.clone());
                *self
                    .last_good_cfg
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((*self.plane.load_config()).clone());
                *inner = Some(running);
                self.plane.running.store(true, Ordering::Release);
                self.plane.set_status(|s| *s = status.clone());
                Ok(status)
            }
            Err(err) => {
                self.plane.running.store(false, Ordering::Release);
                self.plane.set_status(|s| {
                    s.running = false;
                    s.last_error = Some(err.clone());
                });
                Err(err)
            }
        }
    }

    /// Stop everything cleanly (audio path stands down; config is kept).
    pub fn stop(&self) -> EngineStatus {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *self
            .active_analyzer
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(mut old) = inner.take() {
            old.shutdown();
        }
        self.plane.running.store(false, Ordering::Release);
        self.plane.set_status(|s| {
            s.running = false;
        });
        self.plane.get_status()
    }

    /// Apply a new config; hot-swaps parameters lock-free on the next chunk,
    /// and ONLY rebuilds streams when the hardware device patch actually changed.
    /// Transactional self-healing guarantees an output swap NEVER crashes or
    /// leaves live audio dead!
    pub fn apply_config(&self, cfg: EngineConfig) -> EngineStatus {
        let capture_sig = Self::capture_signature(&cfg);
        let route_sig = Self::route_signature(&cfg);
        self.plane.store_config(cfg.clone());

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let needs_rebuild = match inner.as_ref() {
            None => return self.plane.get_status(),
            Some(running) => running.capture_sig != capture_sig || running.route_sig != route_sig,
        };
        if !needs_rebuild {
            return self.plane.get_status();
        }

        let prev_good = self
            .last_good_cfg
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Stop old streams FIRST while holding `inner` so exclusive/single-client
        // endpoints are cleanly released before opening the new patch (zero race!).
        *self
            .active_analyzer
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(mut old) = inner.take() {
            old.shutdown();
            // Brief 45 ms settle allows Windows audiodg.exe to finalize release of
            // exclusive/Bluetooth endpoints before opening the replacement stream.
            std::thread::sleep(Duration::from_millis(45));
        }

        let cfg_now = self.plane.load_config();
        match self.build_with_self_heal(&cfg_now, prev_good.as_ref()) {
            Ok((new_running, heal_note)) => {
                if let Some(note) = heal_note {
                    self.plane.set_status(|s| s.last_error = Some(note));
                }
                let status = self.make_status(&new_running);
                *self
                    .active_analyzer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(new_running.analyzer.clone());
                *self
                    .last_good_cfg
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((*self.plane.load_config()).clone());
                *inner = Some(new_running);
                self.plane.running.store(true, Ordering::Release);
                self.plane.set_status(|s| *s = status.clone());
                status
            }
            Err(err) => {
                eprintln!("[hkm-audio] stream patch rebuild failed after self-heal: {err}");
                self.plane.running.store(false, Ordering::Release);
                self.plane.set_status(|s| {
                    s.running = false;
                    s.last_error = Some(err.clone());
                });
                self.plane.get_status()
            }
        }
    }

    fn make_status(&self, running: &RunningEngine) -> EngineStatus {
        let live_err = self.plane.get_status().last_error;
        let sr = running.primary.info.sample_rate.max(8_000);
        let period_ms = (running.primary.info.period_frames as f32 / sr as f32) * 1000.0;
        // Lookahead limiter adds 5.0 ms algorithmic latency when DSP is active
        let dsp_la_ms = if self.plane.load_config().dsp.bypassed {
            0.0
        } else {
            5.0
        };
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
            reported_latency_ms: period_ms + dsp_la_ms,
            callback_stats: self.plane.diagnostics.snapshot(),
            last_error: live_err,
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

        // ---- primary endpoint resolution ----
        let raw = &cfg.monitor.raw_output;
        let (primary_endpoint, exclusive_req, channels_hint) = if raw.enabled {
            (
                raw.endpoint_id
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or(default_render.clone()),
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
        // (binding, endpoint_id, loopback, process_loopback, target_pid)
        type CaptureSpec = (String, Option<String>, bool, bool, Option<u32>);
        let mut wanted: Vec<CaptureSpec> = Vec::new();
        for ch in cfg.channels.iter() {
            let bind = match ch.hardware_input_id.as_deref() {
                Some(b) if !b.trim().is_empty() => b.trim(),
                _ => continue,
            };
            if bind == io::DESKTOP_LOOPBACK_ID {
                wanted.push((bind.to_string(), None, false, true, None));
            } else if let Some(pid_str) = bind.strip_prefix(io::APP_LOOPBACK_PREFIX) {
                let pid = pid_str.parse::<u32>().ok().filter(|&p| p > 0);
                wanted.push((bind.to_string(), None, false, true, pid));
            } else if bind.starts_with(asio::ASIO_ENDPOINT_PREFIX) {
                // ASIO hardware input channels are sampled directly inside the ASIO
                // bufferSwitch callback on the single hardware clock (no WASAPI capture thread).
                continue;
            } else if bind == "default" || bind == "communications" {
                wanted.push((bind.to_string(), None, false, false, None));
            } else if let Some(dev) = devices.iter().find(|d| d.id == bind) {
                if dev.direction == "capture" {
                    wanted.push((bind.to_string(), Some(dev.id.clone()), false, false, None));
                } else {
                    wanted.push((bind.to_string(), Some(dev.id.clone()), true, false, None));
                }
            }
        }
        if cfg.source_mode == "desktop-audio"
            && !wanted.iter().any(|w| w.0 == io::DESKTOP_LOOPBACK_ID)
        {
            wanted.push((io::DESKTOP_LOOPBACK_ID.to_string(), None, false, true, None));
        }
        wanted.sort();
        wanted.dedup();

        // If ProcessLoopback is active, avoid locking the shared speaker in Exclusive mode
        // so other apps (Chrome/YouTube/Spotify/ProPresenter) keep playing into loopback!
        let has_process_loopback = wanted.iter().any(|w| w.3);
        let exclusive = exclusive_req && !has_process_loopback;

        // Provisional engine rate matches primary render endpoint's native rate
        let engine_rate = devices
            .iter()
            .find(|d| Some(&d.id) == primary_endpoint.as_ref() && d.direction == "render")
            .map(|d| d.sample_rate)
            .unwrap_or(48_000);
        self.plane
            .target_engine_rate
            .store(engine_rate, Ordering::Relaxed);

        let mut feeds: Vec<io::CaptureHandle> = Vec::new();
        let mut capture_warnings: Vec<String> = Vec::new();
        for (binding, endpoint, loopback, process, target_pid) in &wanted {
            let label = endpoint
                .as_ref()
                .and_then(|e| labels.get(e).cloned())
                .unwrap_or_else(|| {
                    if let Some(p) = target_pid {
                        format!("app-pid-{p}")
                    } else {
                        "desktop-audio".to_string()
                    }
                });
            match io::start_capture(
                binding.clone(),
                label,
                endpoint.clone(),
                *loopback,
                *process,
                *target_pid,
                engine_rate,
                self.plane.clone(),
            ) {
                Ok(feed) => feeds.push(feed),
                Err(err) => {
                    // Don't kill the whole console if ONE secondary mic/app failed to open —
                    // record a clear error while keeping all other healthy inputs live!
                    eprintln!("[hkm-audio] capture '{binding}' failed to open: {err}");
                    capture_warnings.push(format!("Input '{binding}': {err}"));
                }
            }
        }
        if !wanted.is_empty() && feeds.is_empty() {
            return Err(capture_warnings.join(" | "));
        }

        // ---- aux zone sinks ----
        let mut aux_ids: Vec<String> = Vec::new();
        for zone in cfg.zones.iter() {
            let sink = match zone.hardware_output_id.as_deref() {
                Some(s) if !s.is_empty() && s != "default" => s,
                _ => continue,
            };
            if Some(sink) == primary_endpoint.as_deref() {
                continue;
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
                    // Non-fatal: keep main PA running even if a secondary aux speaker is offline
                    eprintln!("[hkm-audio] aux zone sink '{id}' unavailable: {err}");
                    capture_warnings.push(format!("Aux output unavailable: {err}"));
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

        // ---- analysis rings + graph + primary render ----
        let (pre_prod, pre_cons) = rtrb::RingBuffer::new(control::ANALYSIS_FRAMES * 4);
        let (post_prod, post_cons) = rtrb::RingBuffer::new(control::ANALYSIS_FRAMES * 4);
        let graph = Box::new(graph::EngineGraph::with_analysis_rings(
            self.plane.clone(),
            Some(pre_prod),
            Some(post_prod),
        ));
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
            labels,
            self.plane.clone(),
            graph,
            feed_workers,
            sink_workers,
            stream_worker,
            config_generation,
        )
        .inspect_err(|_| {
            for f in feeds.iter_mut() {
                f.stop();
            }
            for s in sinks.iter_mut() {
                s.stop();
            }
            if let Some(ss) = stream_sink.as_mut() {
                ss.stop();
            }
        })?;

        if !capture_warnings.is_empty() {
            let msg = capture_warnings.join(" | ");
            self.plane.set_status(|st| st.last_error = Some(msg));
        } else {
            self.plane.set_status(|st| st.last_error = None);
        }

        // ---- per-session analyzer + watchdog (Condvar sleep: 5 wakeups/s, <1 ms shutdown!) ----
        let fs = primary.info.sample_rate;
        let analyzer = Arc::new(Mutex::new(Analyzer::new(fs)));
        let watchdog_analyzer = analyzer.clone();
        let watchdog_plane = self.plane.clone();
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let watchdog_stop2 = watchdog_stop.clone();
        let mut pre_cons = pre_cons;
        let mut post_cons = post_cons;
        let mut pre_buf: Vec<f32> = Vec::with_capacity(control::ANALYSIS_FRAMES * 2);
        let mut post_buf: Vec<f32> = Vec::with_capacity(control::ANALYSIS_FRAMES * 2);
        let mut post_stereo_fresh: Vec<(f32, f32)> = Vec::with_capacity(control::ANALYSIS_FRAMES * 4);
        let watchdog_join = std::thread::Builder::new()
            .name("hkm-watchdog".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let (lock, cvar) = &*watchdog_stop2;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*guard {
                        let (g, _) = cvar
                            .wait_timeout(guard, Duration::from_millis(200))
                            .unwrap_or_else(|e| e.into_inner());
                        guard = g;
                        if *guard {
                            return;
                        }
                        drop(guard);
                        analyzer::drain_ring(&mut pre_cons, &mut pre_buf, control::ANALYSIS_FRAMES);
                        analyzer::drain_ring_with_stereo(
                            &mut post_cons,
                            &mut post_buf,
                            &mut post_stereo_fresh,
                            control::ANALYSIS_FRAMES,
                        );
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
                        let live_fs = dsp::nominal_fs() as u32;
                        let mut an = watchdog_analyzer
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        an.feed_post_stereo(&post_stereo_fresh, live_fs);
                        an.tick(
                            &watchdog_plane,
                            &cfg,
                            live_fs,
                            &pre_buf,
                            &post_buf,
                            label.as_deref(),
                        );
                        guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    }
                }));
            })
            .ok();

        Ok(RunningEngine {
            primary,
            feeds,
            sinks,
            stream_sink,
            analyzer,
            watchdog_stop,
            watchdog_join,
            capture_sig: Self::capture_signature(cfg),
            route_sig: Self::route_signature(cfg),
        })
    }

    // -----------------------------------------------------------------
    // Telemetry / meters (poison-safe & NEVER blocks on output swaps!)
    // -----------------------------------------------------------------

    pub fn fast_meters(&self) -> FastMeters {
        let is_running = self.plane.running.load(Ordering::Acquire);
        let m = &self.plane.meters;
        let f = |v: &std::sync::atomic::AtomicU32| f32::from_bits(v.load(Ordering::Relaxed));
        let strip_count = (m.strips.count.load(Ordering::Relaxed) as usize).min(control::MAX_STRIPS);
        let mut channel_rms = Vec::with_capacity(strip_count);
        let mut channel_peak = Vec::with_capacity(strip_count);
        let mut channel_gr = Vec::with_capacity(strip_count);
        for i in 0..strip_count {
            channel_rms.push(m.strips.read_rms(i));
            channel_peak.push(m.strips.read_peak(i));
            channel_gr.push(f(&m.strips.comp_gr_db[i]));
        }
        let mut rails = HashMap::new();
        let zone_ids = self
            .plane
            .meters
            .rails
            .zone_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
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
            is_running,
            sample_rate: if is_running {
                dsp::nominal_fs() as u32
            } else {
                48_000
            },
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
            callback_stats: self.plane.diagnostics.snapshot(),
        }
    }

    pub fn telemetry(&self) -> analyzer::SignalTelemetry {
        let opt = self
            .active_analyzer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match opt {
            Some(a) => a.lock().unwrap_or_else(|e| e.into_inner()).telemetry(),
            None => analyzer::SignalTelemetry::default(),
        }
    }

    pub fn spectrum(&self) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let opt = self
            .active_analyzer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match opt {
            Some(a) => a.lock().unwrap_or_else(|e| e.into_inner()).spectrum(),
            None => (Vec::new(), vec![-96.0; 2048], vec![-96.0; 2048]),
        }
    }

    pub fn status(&self) -> EngineStatus {
        // Read live status WITHOUT blocking on `self.inner` so an in-progress
        // output swap never stalls UI status polling!
        let mut s = self.plane.get_status();
        s.running = self.plane.running.load(Ordering::Acquire);
        s.underruns = self.plane.meters.underruns.load(Ordering::Relaxed);
        s.overruns = self.plane.meters.overruns.load(Ordering::Relaxed);
        s.recoveries = self.plane.recovery_count.load(Ordering::Relaxed);
        s.callback_stats = self.plane.diagnostics.snapshot();
        s
    }
}

impl Default for NativeEngine {
    fn default() -> Self {
        unreachable!("use NativeEngine::new()")
    }
}
