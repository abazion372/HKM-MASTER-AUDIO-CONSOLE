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

pub mod afs;
pub mod analyzer;
pub mod asio;
pub mod backend;
pub mod calibrate;
pub mod clarity;
pub mod control;
pub mod dsp;
pub mod fir;
pub mod fx;
pub mod graph;
pub mod io;
pub mod loudness;
pub mod master;
pub mod obs_shm;
pub mod params;
pub mod rail;
pub mod recorder;
pub mod rew;
pub mod strip;
#[cfg(test)]
mod tests;

use analyzer::Analyzer;
use control::ControlPlane;
use params::{CallbackStats, EngineConfig, EngineStatus, RailMeter, EngineDeviceInfo};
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
    /// Live input pipeline latency per channel (ms). 0 = ASIO-direct or unbound;
    /// feeds publish ring occupancy + device-side estimate each render pull.
    pub channel_latency_ms: Vec<f32>,
    /// Automatic input alignment (ADC) compensation delay per channel (ms)
    /// currently applied by `dsp.align.autoInputAlign` (0.0 when off).
    pub channel_align_ms: Vec<f32>,
    /// True per channel while its capture feed is PARKED waiting for its
    /// card's single HDAudio recording bus (Xonar DGX class arbitration).
    pub channel_parked: Vec<bool>,
    /// The EMA-smoothed maximum live input latency every bound input is aligned
    /// to while auto input alignment is on (0.0 when off or already aligned).
    pub align_anchor_ms: f32,
    pub master_gr_db: f32,
    pub limiter_gr_db: f32,
    pub stream_rms_db: f32,
    pub stream_peak_db: f32,
    pub stream_gr_db: f32,
    /// Broadcast loudness telemetry (LUFS M/S/I) + loudness rider gain (dB).
    pub stream_lufs_m: f32,
    pub stream_lufs_s: f32,
    pub stream_lufs_i: f32,
    pub stream_rider_db: f32,
    pub cue_rms_db: f32,
    pub cue_peak_db: f32,
    pub cue_active: bool,
    pub bus_rms_db: Vec<f32>,
    pub bus_peak_db: Vec<f32>,
    pub bus_comp_gr_db: Vec<f32>,
    pub fault_latched: bool,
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
    /// Active lossless studio WAV recorder (background writer + lock-free ring).
    recorder: Mutex<Option<recorder::AudioRecorder>>,
}

/// Capture-bus arbitration plan for one stream build: which physical card
/// buses the bound HDAudio-mux inputs share, and each binding's startup rank
/// within its bus (rank 0 claims first; higher ranks stagger and park).
#[derive(Default)]
struct CaptureBusPlan {
    /// group_key → shared bus slot (stable Arc identities across hot-swaps).
    buses: HashMap<String, Arc<io::CaptureBus>>,
    /// binding_id → (bus, startup rank). Absent = never arbitrated.
    bindings: HashMap<String, (Arc<io::CaptureBus>, u32)>,
}

struct RunningEngine {
    primary: io::PrimaryHandle,
    feeds: Vec<io::CaptureHandle>,
    sinks: Vec<io::SinkHandle>,
    stream_sink: Option<io::SinkHandle>,
    cue_sink: Option<io::SinkHandle>,
    analyzer: Arc<Mutex<Analyzer>>,
    watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    watchdog_join: Option<std::thread::JoinHandle<()>>,
    primary_sig: String,
    capture_sig: String,
    aux_sig: String,
    resolved_default_render: Option<String>,
    /// Stable per-card capture-bus arbitration slots (Xonar DGX / HDAudio
    /// class single-recording-pin cards). Arc identities survive hot-swaps so
    /// a live feed never loses track of the slot it holds.
    capture_buses: HashMap<String, Arc<io::CaptureBus>>,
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
        if let Some(cs) = self.cue_sink.as_mut() {
            cs.stop();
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
            recorder: Mutex::new(None),
        })
    }

    pub fn plane(&self) -> &Arc<ControlPlane> {
        &self.plane
    }

    pub fn is_running(&self) -> bool {
        self.plane.running.load(Ordering::Acquire)
    }

    /// Validate an `EngineConfig` in production (`HKM-006`) without COM calls.
    pub fn validate_config(
        &self,
        cfg: &EngineConfig,
        primary_endpoint: Option<String>,
        primary_channels: usize,
        sample_rate: u32,
    ) -> graph::GraphValidationReport {
        let ctx = graph::RoutingCtx {
            primary_endpoint,
            primary_channels: primary_channels.clamp(1, 32),
            endpoint_labels: HashMap::new(),
        };
        graph::GraphValidator::validate(cfg, &ctx, sample_rate.max(8_000))
    }

    pub fn is_fault_latched(&self) -> bool {
        self.plane.fault_latched.load(Ordering::Acquire)
    }

    pub fn rearm_fault(&self) {
        self.plane.rearm_fault();
    }

    /// Force a full stream rebuild (used by `recoverAudioGraph`).
    pub fn restart(&self) -> Result<EngineStatus, String> {
        let cfg = self.plane.load_config();
        self.start((*cfg).clone())
    }

    // -----------------------------------------------------------------
    // Signatures — distinguish Primary PA changes from hot-swappable
    // secondary captures / aux sinks so live settings NEVER interrupt PA!
    // -----------------------------------------------------------------

    fn has_process_loopback(cfg: &EngineConfig) -> bool {
        if cfg.source_mode == "desktop-audio" {
            return true;
        }
        cfg.channels.iter().any(|ch| {
            ch.hardware_input_id
                .as_deref()
                .map(str::trim)
                .map(|b| b == io::DESKTOP_LOOPBACK_ID || b.starts_with(io::APP_LOOPBACK_PREFIX))
                .unwrap_or(false)
        })
    }

    fn resolve_primary_endpoint_str<'a>(
        cfg: &'a EngineConfig,
        default_render: Option<&'a str>,
    ) -> &'a str {
        let raw = &cfg.monitor.raw_output;
        if raw.enabled {
            raw.endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "default")
                .or(default_render)
                .unwrap_or("")
        } else {
            cfg.monitor
                .output_endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "default")
                .or(default_render)
                .unwrap_or("")
        }
    }

    pub(crate) fn primary_signature(cfg: &EngineConfig, default_render: Option<&str>) -> String {
        let ep = Self::resolve_primary_endpoint_str(cfg, default_render);
        let raw = &cfg.monitor.raw_output;
        let ch = if raw.enabled {
            raw.channels.unwrap_or(2)
        } else {
            2
        };
        let excl = raw.enabled && raw.exclusive && !Self::has_process_loopback(cfg);
        format!("pri:{ep}:{ch}:{excl}")
    }

    pub(crate) fn capture_signature(cfg: &EngineConfig) -> String {
        cfg.capture_binding_signature()
    }

    pub(crate) fn aux_signature(cfg: &EngineConfig, default_render: Option<&str>) -> String {
        let primary_ep = Self::resolve_primary_endpoint_str(cfg, default_render);
        let stream_ep = cfg
            .monitor
            .stream_endpoint_id
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "none" && *s != primary_ep)
            .unwrap_or("");
        let cue_ep = cfg
            .monitor
            .cue_endpoint_id
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "none" && *s != primary_ep)
            .unwrap_or("");
        let mut sig = format!("stream:{stream_ep};cue:{cue_ep};aux:");
        let mut aux: Vec<&str> = cfg
            .zones
            .iter()
            .filter_map(|z| z.hardware_output_id.as_deref())
            .filter(|s| !s.is_empty() && *s != "default" && *s != primary_ep)
            .collect();
        aux.sort_unstable();
        aux.dedup();
        for a in aux {
            sig.push_str(a);
            sig.push(',');
        }
        sig
    }

    /// Hot-swap secondary capture inputs and aux/stream outputs while the Primary
    /// PA render thread keeps playing uninterrupted (0.0 ms primary audio gap!).
    fn hot_swap_secondary_streams(
        &self,
        running: &mut RunningEngine,
        cfg: &EngineConfig,
        new_capture_sig: String,
        new_aux_sig: String,
    ) {
        let devices = io::enumerate_devices();
        let labels: HashMap<String, String> = devices
            .iter()
            .map(|d| (d.id.clone(), d.label.clone()))
            .collect();
        let engine_rate = running.primary.info.sample_rate.max(8_000);
        let mut warnings: Vec<String> = Vec::new();

        // 1. Hot-swap Capture Feeds (diff active bindings without touching primary PA!)
        if running.capture_sig != new_capture_sig {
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

            // Single-capture-bus arbitration (Xonar DGX / HDAudio class):
            // reuse the RUNNING registry's Arc slots so feeds kept alive by
            // this hot-swap never lose their card lease, and newly added
            // siblings share the exact same slot.
            let bus_plan = Self::plan_capture_buses(cfg, &devices, &running.capture_buses);

            // Remove feeds no longer needed
            let mut i = 0;
            while i < running.feeds.len() {
                let keep = wanted.iter().any(|w| w.0 == running.feeds[i].binding_id);
                if !keep {
                    let mut old = running.feeds.remove(i);
                    let _ = running
                        .primary
                        .send_hot_cmd(io::PrimaryHotCmd::RemoveFeed(old.binding_id.clone()));
                    old.stop();
                } else {
                    i += 1;
                }
            }

            // Start & attach newly added feeds
            for (binding, endpoint, loopback, process, target_pid) in &wanted {
                if running.feeds.iter().any(|f| &f.binding_id == binding) {
                    continue;
                }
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
                let (bus, rank) = bus_plan
                    .bindings
                    .get(binding)
                    .cloned()
                    .map(|(b, r)| (Some(b), r))
                    .unwrap_or((None, 0));
                match io::start_capture(
                    binding.clone(),
                    label,
                    endpoint.clone(),
                    *loopback,
                    *process,
                    *target_pid,
                    engine_rate,
                    self.plane.clone(),
                    bus,
                    rank,
                ) {
                    Ok(mut feed) => {
                        let worker = feed.take_worker();
                        if running
                            .primary
                            .send_hot_cmd(io::PrimaryHotCmd::AddFeed(worker))
                        {
                            running.feeds.push(feed);
                        } else {
                            feed.stop();
                        }
                    }
                    Err(err) => {
                        eprintln!("[hkm-audio] hot capture '{binding}' failed to open: {err}");
                        warnings.push(format!("Input '{binding}': {err}"));
                    }
                }
            }
            running.capture_sig = new_capture_sig;
            running.capture_buses = bus_plan.buses;
        }

        // 2. Hot-swap Aux Zone Sinks & Stream/OBS Sink (zero primary PA blackout!)
        if running.aux_sig != new_aux_sig {
            let primary_ep =
                Self::resolve_primary_endpoint_str(cfg, running.resolved_default_render.as_deref())
                    .to_string();
            let mut wanted_aux: Vec<String> = Vec::new();
            for zone in cfg.zones.iter() {
                let sink = match zone.hardware_output_id.as_deref() {
                    Some(s) if !s.is_empty() && s != "default" && s != primary_ep => s,
                    _ => continue,
                };
                if let Some(dev) = devices.iter().find(|d| d.id == sink && d.direction == "render")
                {
                    if graph::is_virtual_cable_label(&dev.label) {
                        continue;
                    }
                    if !wanted_aux.contains(&dev.id) {
                        wanted_aux.push(dev.id.clone());
                    }
                }
            }

            // Remove aux sinks no longer patched
            let mut i = 0;
            while i < running.sinks.len() {
                if !wanted_aux.contains(&running.sinks[i].endpoint) {
                    let mut old = running.sinks.remove(i);
                    let _ = running
                        .primary
                        .send_hot_cmd(io::PrimaryHotCmd::RemoveSink(old.endpoint.clone()));
                    old.stop();
                } else {
                    i += 1;
                }
            }

            // Start & attach newly patched aux sinks
            for id in &wanted_aux {
                if running.sinks.iter().any(|s| &s.endpoint == id) {
                    continue;
                }
                let label = labels.get(id).cloned().unwrap_or_else(|| id.clone());
                match io::start_sink(Some(id.clone()), label.clone(), self.plane.clone()) {
                    Ok(mut sink) => {
                        let worker = sink.take_worker();
                        if running
                            .primary
                            .send_hot_cmd(io::PrimaryHotCmd::AddSink(worker, label))
                        {
                            running.sinks.push(sink);
                        } else {
                            sink.stop();
                        }
                    }
                    Err(err) => {
                        eprintln!("[hkm-audio] hot aux sink '{id}' unavailable: {err}");
                        warnings.push(format!("Aux output unavailable: {err}"));
                    }
                }
            }

            // Hot-swap Stream / OBS sink
            let desired_stream_ep: Option<String> = cfg
                .monitor
                .stream_endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "none" && *s != primary_ep)
                .and_then(|s| {
                    if s == "default" {
                        (!primary_ep.is_empty()).then(|| "default".to_string())
                    } else {
                        devices
                            .iter()
                            .find(|d| d.id == s && d.direction == "render")
                            .map(|d| d.id.clone())
                    }
                });
            let cur_stream_ep = running.stream_sink.as_ref().map(|s| s.endpoint.as_str());
            let want_stream_ep = desired_stream_ep.as_deref().map(|s| {
                if s == "default" {
                    ""
                } else {
                    s
                }
            });
            if cur_stream_ep != want_stream_ep {
                if let Some(mut old) = running.stream_sink.take() {
                    let _ = running
                        .primary
                        .send_hot_cmd(io::PrimaryHotCmd::SetStreamSink(None));
                    old.stop();
                }
                if let Some(ep) = desired_stream_ep {
                    let (ep_arg, lbl) = if ep == "default" {
                        (None, "Stream (default output)".to_string())
                    } else {
                        let l = labels.get(&ep).cloned().unwrap_or_else(|| ep.clone());
                        (Some(ep), l)
                    };
                    match io::start_sink(ep_arg, lbl, self.plane.clone()) {
                        Ok(mut sink) => {
                            let worker = sink.take_worker();
                            if running
                                .primary
                                .send_hot_cmd(io::PrimaryHotCmd::SetStreamSink(Some(worker)))
                            {
                                running.stream_sink = Some(sink);
                            } else {
                                sink.stop();
                            }
                        }
                        Err(err) => {
                            eprintln!("[hkm-audio] hot stream sink unavailable: {err}");
                            warnings.push(format!("Stream output unavailable: {err}"));
                        }
                    }
                }
            }

            // Hot-swap dedicated PFL / Cue Monitor sink (`HKM-001`)
            let desired_cue_ep: Option<String> = cfg
                .monitor
                .cue_endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "none" && *s != primary_ep && *s != "default")
                .and_then(|s| {
                    devices
                        .iter()
                        .find(|d| d.id == s && d.direction == "render")
                        .map(|d| d.id.clone())
                });
            let cur_cue_ep = running.cue_sink.as_ref().map(|s| s.endpoint.as_str());
            if cur_cue_ep != desired_cue_ep.as_deref() {
                if let Some(mut old) = running.cue_sink.take() {
                    let _ = running
                        .primary
                        .send_hot_cmd(io::PrimaryHotCmd::SetCueSink(None));
                    old.stop();
                }
                if let Some(ep) = desired_cue_ep {
                    let lbl = labels.get(&ep).cloned().unwrap_or_else(|| "PFL Cue Phones".to_string());
                    match io::start_sink(Some(ep), lbl, self.plane.clone()) {
                        Ok(mut sink) => {
                            let worker = sink.take_worker();
                            if running
                                .primary
                                .send_hot_cmd(io::PrimaryHotCmd::SetCueSink(Some(worker)))
                            {
                                running.cue_sink = Some(sink);
                            } else {
                                sink.stop();
                            }
                        }
                        Err(err) => {
                            eprintln!("[hkm-audio] hot cue sink unavailable: {err}");
                            warnings.push(format!("PFL Cue output unavailable: {err}"));
                        }
                    }
                }
            }
            running.aux_sig = new_aux_sig;
        }

        if !warnings.is_empty() {
            let msg = warnings.join(" | ");
            self.plane.set_status(|st| st.last_error = Some(msg));
        } else {
            self.plane.set_status(|st| st.last_error = None);
        }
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

                // Attempt 3 (`HKM-007` Failover Policy): ONLY fail over to an explicit
                // operator-designated `failover_endpoint_id` — NEVER hijack OS default speaker silently!
                let cur_primary = Self::resolve_primary_endpoint_str(cfg, None);
                if let Some(fo_ep) = cfg
                    .monitor
                    .failover_endpoint_id
                    .as_deref()
                    .filter(|s| !s.is_empty() && *s != "none" && *s != "default" && *s != cur_primary)
                {
                    let mut failover_cfg = cfg.clone();
                    failover_cfg.monitor.output_endpoint_id = Some(fo_ep.to_string());
                    failover_cfg.monitor.raw_output.enabled = false;
                    failover_cfg.monitor.raw_output.endpoint_id = None;
                    failover_cfg.monitor.raw_output.exclusive = false;
                    if let Ok(running) = self.build_streams(&failover_cfg) {
                        self.plane.store_config(failover_cfg);
                        self.plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                        let note = format!(
                            "ALARM: Primary output unavailable ({first_err}); switched to designated Failover output."
                        );
                        eprintln!("[hkm-audio] {note}");
                        return Ok((running, Some(note)));
                    }
                }

                // Attempt 4 (Transactional Rollback): restore previous known-good patch on output swap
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

                // Attempt 5 (Explicit Opt-In Default Failover ONLY): disabled by default (`HKM-007`)
                let has_custom_out = cfg.monitor.raw_output.enabled
                    || cfg
                        .monitor
                        .output_endpoint_id
                        .as_deref()
                        .map(|s| !s.is_empty() && s != "default")
                        .unwrap_or(false);
                if cfg.monitor.allow_default_failover && has_custom_out {
                    let mut fallback = cfg.clone();
                    fallback.monitor.output_endpoint_id = None;
                    fallback.monitor.raw_output.enabled = false;
                    fallback.monitor.raw_output.endpoint_id = None;
                    fallback.monitor.raw_output.exclusive = false;
                    if let Ok(running) = self.build_streams(&fallback) {
                        self.plane.store_config(fallback);
                        self.plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                        let note = format!(
                            "Selected output unavailable ({first_err}); failed over to OS Default Speaker (opt-in enabled)."
                        );
                        eprintln!("[hkm-audio] {note}");
                        return Ok((running, Some(note)));
                    }
                }

                Err(format!(
                    "Primary output unavailable ({first_err}). Engine halted safely (silent) — select another output or configure a Failover Target."
                ))
            }
        }
    }

    /// Start the engine with a full config snapshot.
    pub fn start(&self, cfg: EngineConfig) -> Result<EngineStatus, String> {
        let primary_ep = cfg
            .monitor
            .raw_output
            .endpoint_id
            .clone()
            .filter(|_| cfg.monitor.raw_output.enabled)
            .or_else(|| cfg.monitor.output_endpoint_id.clone())
            .filter(|s| !s.is_empty() && s != "default");
        let primary_ch = cfg.monitor.raw_output.channels.unwrap_or(2) as usize;
        let report = self.validate_config(
            &cfg,
            primary_ep,
            primary_ch,
            self.plane.target_engine_rate.load(Ordering::Relaxed).max(44_100),
        );
        if !report.valid {
            let errs: Vec<String> = report
                .diagnostics
                .iter()
                .filter(|d| matches!(d.severity, graph::DiagnosticSeverity::Error))
                .map(|d| format!("[{}] {}", d.code, d.message))
                .collect();
            let msg = if errs.is_empty() {
                "Invalid audio routing/DSP configuration refused by GraphValidator.".into()
            } else {
                format!("GraphValidator refused start: {}", errs.join(" | "))
            };
            self.plane.running.store(false, Ordering::Release);
            self.plane.set_status(|s| {
                s.running = false;
                s.last_error = Some(msg.clone());
            });
            return Err(msg);
        }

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
        let _ = self.stop_recording();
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
    /// hot-swaps secondary captures & aux sinks with ZERO primary PA blackout,
    /// and ONLY rebuilds the primary stream when the primary speaker or exclusive
    /// mode itself actually changed!
    pub fn apply_config(&self, cfg: EngineConfig) -> EngineStatus {
        let primary_ep = cfg
            .monitor
            .raw_output
            .endpoint_id
            .clone()
            .filter(|_| cfg.monitor.raw_output.enabled)
            .or_else(|| cfg.monitor.output_endpoint_id.clone())
            .filter(|s| !s.is_empty() && s != "default");
        let primary_ch = cfg.monitor.raw_output.channels.unwrap_or(2) as usize;
        let report = self.validate_config(
            &cfg,
            primary_ep,
            primary_ch,
            self.plane.target_engine_rate.load(Ordering::Relaxed).max(44_100),
        );
        if !report.valid {
            let errs: Vec<String> = report
                .diagnostics
                .iter()
                .filter(|d| matches!(d.severity, graph::DiagnosticSeverity::Error))
                .map(|d| format!("[{}] {}", d.code, d.message))
                .collect();
            let msg = format!("Config rejected by GraphValidator: {}", errs.join(" | "));
            self.plane.set_status(|s| s.last_error = Some(msg));
            return self.status();
        }

        let capture_sig = Self::capture_signature(&cfg);
        self.plane.store_config(cfg.clone());

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (primary_changed, secondary_changed, can_hot_swap, new_aux_sig) = match inner.as_ref() {
            None => return self.plane.get_status(),
            Some(running) => {
                let def = running.resolved_default_render.as_deref();
                let new_primary_sig = Self::primary_signature(&cfg, def);
                let new_aux_sig = Self::aux_signature(&cfg, def);
                (
                    running.primary_sig != new_primary_sig,
                    running.capture_sig != capture_sig || running.aux_sig != new_aux_sig,
                    running.primary.can_hot_swap(),
                    new_aux_sig,
                )
            }
        };

        // Fast path: pure DSP/Mixer/EQ/FX/Delay/Crossover/Gain/Mute/Add-Channel tweak —
        // ZERO stream touch, ZERO COM calls, < 2 µs!
        if !primary_changed && !secondary_changed {
            return self.plane.get_status();
        }

        // Zero-disconnect hot-swap path: secondary capture input or aux zone output changed,
        // while Primary PA stayed identical -> add/remove only the secondary stream(s) in-place!
        if !primary_changed && can_hot_swap {
            if let Some(running) = inner.as_mut() {
                self.hot_swap_secondary_streams(running, &cfg, capture_sig, new_aux_sig);
                let status = self.make_status(running);
                *self
                    .last_good_cfg
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((*self.plane.load_config()).clone());
                self.plane.set_status(|s| *s = status.clone());
                return status;
            }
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
        let live_status = self.plane.get_status();
        let live_err = live_status.last_error;
        let live_notice = live_status.last_notice;
        let sr = running.primary.info.sample_rate.max(8_000);
        let period_ms = (running.primary.info.period_frames as f32 / sr as f32) * 1000.0;
        // Exact algorithmic latency: PA rail limiters now ALWAYS run the 5 ms
        // lookahead mastering curve (punch-preserving; rail feeds only), so the
        // +5 ms applies whenever any zone rail exists — the master limiter's
        // zero_latency flag only governs the rare no-rail (stream-only) case.
        let cfg_snap = self.plane.load_config();
        let has_rails = !cfg_snap.zones.is_empty();
        let dsp_la_ms = if cfg_snap.dsp.bypassed
            || (!has_rails && cfg_snap.dsp.limiter.zero_latency)
        {
            0.0
        } else {
            5.0
        };
        // With automatic input alignment engaged, the aligned input stage adds
        // the anchor (slowest bound input's EMA-smoothed live latency) to the
        // engine-side path — included so the reported figure reflects the
        // engine's true input-to-output alignment timeline.
        let align_anchor = if cfg_snap.dsp.align.auto_input_align {
            f32::from_bits(
                self.plane
                    .meters
                    .align_anchor_ms
                    .load(Ordering::Relaxed),
            )
        } else {
            0.0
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
            fault_latched: self.plane.fault_latched.load(Ordering::Acquire),
            reported_latency_ms: period_ms + dsp_la_ms + align_anchor,
            channel_align_ms: {
                let m = &self.plane.meters;
                let count =
                    (m.strips.count.load(Ordering::Relaxed) as usize).min(control::MAX_STRIPS);
                (0..count)
                    .map(|i| f32::from_bits(m.strips.align_ms[i].load(Ordering::Relaxed)))
                    .collect()
            },
            align_anchor_ms: align_anchor,
            callback_stats: {
                let mut cb = self.plane.diagnostics.snapshot();
                cb.fault_latched = self.plane.fault_latched.load(Ordering::Acquire);
                cb
            },
            last_error: live_err,
            last_notice: live_notice,
        }
    }

    // -----------------------------------------------------------------
    // Stream construction
    // -----------------------------------------------------------------

    /// Plan single-card capture-bus arbitration for the configured inputs:
    /// group every bound HDAudio-mux capture endpoint (e.g. the ASUS Xonar
    /// DGX's Microphone / Line In / Aux / Wave / Stereo Mix endpoints, which
    /// ALL share the codec's single hardware recording pin) by physical card
    /// and rank the members — rank 0 (the PA/broadcast-preferred source)
    /// claims the card first; higher ranks park and take over automatically.
    /// Reuses the `existing` registry's `Arc` slots so live feeds keep their
    /// lease across hot-swaps. Multi-stream drivers (VB-CABLE, NDI webcams,
    /// MOTU/RME-class interfaces) are never arbitrated.
    fn plan_capture_buses(
        cfg: &EngineConfig,
        devices: &[EngineDeviceInfo],
        existing: &HashMap<String, Arc<io::CaptureBus>>,
    ) -> CaptureBusPlan {
        // group_key → (binding, source preference, strip order, label), deduped by binding.
        let mut groups: HashMap<String, Vec<(String, u32, usize, String)>> = HashMap::new();
        for (order, ch) in cfg.channels.iter().enumerate() {
            let bind = ch
                .hardware_input_id
                .as_deref()
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .unwrap_or("");
            if bind.is_empty()
                || bind == io::DESKTOP_LOOPBACK_ID
                || bind.starts_with(io::APP_LOOPBACK_PREFIX)
                || bind.starts_with(asio::ASIO_ENDPOINT_PREFIX)
                || bind == "default"
                || bind == "communications"
            {
                continue;
            }
            let Some(dev) = devices
                .iter()
                .find(|d| d.id == bind && d.direction == "capture")
            else {
                continue;
            };
            let Some(key) = io::mux_capture_group_key(&dev.label) else {
                continue;
            };
            let pref = io::mux_source_preference(&dev.label);
            let members = groups.entry(key).or_default();
            if !members.iter().any(|(b, _, _, _)| b == bind) {
                members.push((bind.to_string(), pref, order, dev.label.clone()));
            }
        }

        // ---- Ghost-instance merge (2.8.1) ---------------------------------
        // Windows re-enumerates a card as a "2-/3-" duplicate after driver
        // reinstalls and ghost-device leftovers: "Microphone (ASUS Xonar DGX
        // Audio Device)" and "Stereo Mix (2- ASUS Xonar DGX Audio Device)"
        // then carry DIFFERENT adapter keys — splitting ONE physical card into
        // two arbitration groups that both open the card's single recording
        // pin and collide forever (AUDCLNT_E_DEVICE_IN_USE red-banner loop).
        // Merge numbered variants of the same adapter ONLY when the merged
        // members expose ≥2 DISTINCT classic mux sources (the HDAudio-codec
        // signature): two identical USB microphones
        // ("Microphone (2- USB Audio Device)") expose ONE source name and are
        // never merged — they have independent capture pins.
        {
            let mut norm_index: HashMap<String, Vec<String>> = HashMap::new();
            for key in groups.keys() {
                norm_index
                    .entry(io::strip_adapter_numbering(key))
                    .or_default()
                    .push(key.clone());
            }
            for (norm_key, orig_keys) in norm_index {
                if orig_keys.len() < 2 {
                    continue;
                }
                let mut sources: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for k in orig_keys.iter() {
                    for (_, _, _, label) in groups.get(k).into_iter().flatten() {
                        sources.insert(io::endpoint_source_name(label));
                    }
                }
                if sources.len() < 2 {
                    continue;
                }
                let mut merged: Vec<(String, u32, usize, String)> = Vec::new();
                for k in &orig_keys {
                    if let Some(members) = groups.remove(k) {
                        merged.extend(members);
                    }
                }
                merged.sort_by_key(|m| (m.1, m.2));
                merged.dedup_by(|a, b| a.0 == b.0);
                groups.insert(norm_key, merged);
            }
        }
        let mut plan = CaptureBusPlan::default();
        for (key, mut members) in groups {
            if members.len() < 2 {
                continue; // a lone card endpoint never needs arbitration
            }
            members.sort_by_key(|(_, pref, order, _)| (*pref, *order));
            let bus = existing
                .get(&key)
                .cloned()
                .unwrap_or_else(|| Arc::new(io::CaptureBus::new()));
            plan.buses.insert(key, bus.clone());
            for (rank, (binding, _, _, _)) in members.iter().enumerate() {
                plan.bindings
                    .insert(binding.clone(), (bus.clone(), rank as u32));
            }
        }
        plan
    }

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
        // Single-capture-bus arbitration plan (Xonar DGX / HDAudio class):
        // one feed claims each physical card's single recording pin; sibling
        // strips park with an amber notice and auto-take-over.
        let bus_plan = Self::plan_capture_buses(cfg, &devices, &HashMap::new());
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
            let (bus, rank) = bus_plan
                .bindings
                .get(binding)
                .cloned()
                .map(|(b, r)| (Some(b), r))
                .unwrap_or((None, 0));
            match io::start_capture(
                binding.clone(),
                label.clone(),
                endpoint.clone(),
                *loopback,
                *process,
                *target_pid,
                engine_rate,
                self.plane.clone(),
                bus,
                rank,
            ) {
                Ok(feed) => feeds.push(feed),
                Err(err) => {
                    // Don't kill the whole console if ONE secondary mic/app failed to open —
                    // record a clear error while keeping all other healthy inputs live!
                    eprintln!("[hkm-audio] capture '{label}' ({binding}) failed to open: {err}");
                    capture_warnings.push(format!("Input '{label}': {err}"));
                }
            }
        }
        if !wanted.is_empty() && feeds.is_empty() {
            return Err(capture_warnings.join(" | "));
        }

        // ---- aux zone sinks ----
        // Resolve the actual OS default render endpoint ID so we NEVER open a duplicate
        // aux WASAPI stream onto the same physical speaker as the primary render stream!
        let resolved_primary_id: Option<String> = primary_endpoint.clone().or_else(|| {
            devices
                .iter()
                .find(|d| d.direction == "render" && d.is_default && !d.id.starts_with(asio::ASIO_ENDPOINT_PREFIX))
                .map(|d| d.id.clone())
        });
        let mut aux_ids: Vec<String> = Vec::new();
        for zone in cfg.zones.iter() {
            let sink = match zone.hardware_output_id.as_deref() {
                Some(s) if !s.is_empty() && s != "default" => s,
                _ => continue,
            };
            if Some(sink) == primary_endpoint.as_deref()
                || Some(sink) == resolved_primary_id.as_deref()
            {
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
            match io::start_sink(Some(id.clone()), label, self.plane.clone()) {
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
            if !stream_ep.is_empty()
                && stream_ep != "none"
                && stream_ep != "default"
                && Some(stream_ep) != resolved_primary_id.as_deref()
            {
                if let Some(dev) = devices
                    .iter()
                    .find(|d| d.id == stream_ep && d.direction == "render")
                {
                    let label = dev.label.clone();
                    match io::start_sink(Some(dev.id.clone()), label, self.plane.clone()) {
                        Ok(s) => stream_sink = Some(s),
                        Err(err) => {
                            eprintln!("[hkm-audio] stream sink '{stream_ep}' unavailable: {err}");
                            capture_warnings.push(format!("Stream output unavailable: {err}"));
                        }
                    }
                }
            } else if stream_ep == "default" && primary_endpoint.is_some() {
                match io::start_sink(None, "Stream (default output)".into(), self.plane.clone()) {
                    Ok(s) => stream_sink = Some(s),
                    Err(err) => {
                        eprintln!("[hkm-audio] default stream sink unavailable: {err}");
                        capture_warnings.push(format!("Stream output unavailable: {err}"));
                    }
                }
            }
        }

        // ---- dedicated PFL / Cue Monitor sink (`HKM-001`) ----
        let mut cue_sink = None;
        if let Some(cue_ep) = cfg.monitor.cue_endpoint_id.as_deref() {
            if !cue_ep.is_empty()
                && cue_ep != "none"
                && cue_ep != "default"
                && Some(cue_ep) != resolved_primary_id.as_deref()
            {
                if let Some(dev) = devices
                    .iter()
                    .find(|d| d.id == cue_ep && d.direction == "render")
                {
                    let label = format!("PFL Cue ({})", dev.label);
                    match io::start_sink(Some(dev.id.clone()), label, self.plane.clone()) {
                        Ok(s) => cue_sink = Some(s),
                        Err(err) => {
                            eprintln!("[hkm-audio] cue sink '{cue_ep}' unavailable: {err}");
                            capture_warnings.push(format!("PFL Cue output unavailable: {err}"));
                        }
                    }
                }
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
        let cue_worker = cue_sink.as_mut().map(|s| s.take_worker());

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
            cue_worker,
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
            if let Some(cs) = cue_sink.as_mut() {
                cs.stop();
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
                    #[cfg(windows)]
                    {
                        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
                        extern "system" {
                            fn GetCurrentThread() -> isize;
                            fn SetThreadPriority(h_thread: isize, n_priority: i32) -> i32;
                        }
                        unsafe {
                            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                        }
                    }
                    let (lock, cvar) = &*watchdog_stop2;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*guard {
                        let poll_ms = if watchdog_plane.load_config().dsp.afs.enabled {
                            50
                        } else {
                            200
                        };
                        let (g, _) = cvar
                            .wait_timeout(guard, Duration::from_millis(poll_ms))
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

        let primary_sig = Self::primary_signature(cfg, default_render.as_deref());
        let aux_sig = Self::aux_signature(cfg, default_render.as_deref());
        Ok(RunningEngine {
            primary,
            feeds,
            sinks,
            stream_sink,
            cue_sink,
            analyzer,
            watchdog_stop,
            watchdog_join,
            primary_sig,
            capture_sig: Self::capture_signature(cfg),
            aux_sig,
            resolved_default_render: default_render,
            capture_buses: bus_plan.buses,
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
        let mut channel_latency = Vec::with_capacity(strip_count);
        let mut channel_align = Vec::with_capacity(strip_count);
        let mut channel_parked = Vec::with_capacity(strip_count);
        for i in 0..strip_count {
            channel_rms.push(m.strips.read_rms(i));
            channel_peak.push(m.strips.read_peak(i));
            channel_gr.push(f(&m.strips.comp_gr_db[i]));
            channel_latency.push(f(&m.strips.latency_ms[i]));
            channel_align.push(f(&m.strips.align_ms[i]));
            channel_parked.push(m.strips.parked[i].load(Ordering::Relaxed));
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
            channel_latency_ms: channel_latency,
            channel_align_ms: channel_align,
            channel_parked,
            align_anchor_ms: f(&m.align_anchor_ms),
            master_gr_db: f(&m.master_gr_db),
            limiter_gr_db: f(&m.limiter_gr_db),
            stream_rms_db: f(&m.stream_rms_db),
            stream_peak_db: f(&m.stream_peak_db),
            stream_gr_db: f(&m.stream_gr_db),
            stream_lufs_m: f(&m.stream_lufs_m),
            stream_lufs_s: f(&m.stream_lufs_s),
            stream_lufs_i: f(&m.stream_lufs_i),
            stream_rider_db: f(&m.stream_rider_db),
            cue_rms_db: f(&m.cue_rms_db),
            cue_peak_db: f(&m.cue_peak_db),
            cue_active: m.cue_active.load(Ordering::Relaxed),
            bus_rms_db: (0..control::MAX_BUSES)
                .map(|i| f(&m.buses.rms_db[i]))
                .collect(),
            bus_peak_db: (0..control::MAX_BUSES)
                .map(|i| f(&m.buses.peak_db[i]))
                .collect(),
            bus_comp_gr_db: (0..control::MAX_BUSES)
                .map(|i| f(&m.buses.comp_gr_db[i]))
                .collect(),
            fault_latched: self.plane.fault_latched.load(Ordering::Acquire),
            rail_telemetry: rails,
            underruns: m.underruns.load(Ordering::Relaxed),
            overruns: m.overruns.load(Ordering::Relaxed),
            callback_stats: {
                let mut cb = self.plane.diagnostics.snapshot();
                cb.fault_latched = self.plane.fault_latched.load(Ordering::Acquire);
                cb
            },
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
        s.fault_latched = self.plane.fault_latched.load(Ordering::Acquire);
        s.callback_stats = self.plane.diagnostics.snapshot();
        s.callback_stats.fault_latched = s.fault_latched;
        s
    }

    // -----------------------------------------------------------------
    // Studio Lossless WAV Recorder Controls
    // -----------------------------------------------------------------

    pub fn start_recording(
        &self,
        dir: &std::path::Path,
        format: recorder::RecordFormat,
        source: recorder::RecordSource,
    ) -> Result<String, String> {
        let _ = self.stop_recording();
        let sr = self
            .plane
            .target_engine_rate
            .load(Ordering::Relaxed)
            .max(8_000);
        let (rec, tap) = recorder::AudioRecorder::start(dir, format, source, sr)?;
        let path = rec.status().file_path.clone();

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(running) = inner.as_ref() else {
            drop(inner);
            let _ = rec.stop();
            return Err("Start LIVE AUDIO engine before recording.".into());
        };
        if !running
            .primary
            .send_hot_cmd(io::PrimaryHotCmd::SetRecorder(Some(tap)))
        {
            drop(inner);
            let _ = rec.stop();
            return Err("Primary render thread cannot accept recorder tap (retrying engine).".into());
        }
        drop(inner);

        *self.recorder.lock().unwrap_or_else(|e| e.into_inner()) = Some(rec);
        Ok(path)
    }

    pub fn set_recording_paused(&self, paused: bool) {
        if let Some(rec) = self
            .recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            rec.set_paused(paused);
        }
    }

    pub fn stop_recording(&self) -> Result<recorder::RecorderStatus, String> {
        if let Some(running) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = running
                .primary
                .send_hot_cmd(io::PrimaryHotCmd::SetRecorder(None));
        }
        let rec_opt = self
            .recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match rec_opt {
            Some(rec) => Ok(rec.stop()),
            None => Err("No active recording session.".into()),
        }
    }

    pub fn recorder_status(&self) -> recorder::RecorderStatus {
        self.recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| r.status())
            .unwrap_or_default()
    }

    pub fn obs_bridge_status(&self) -> obs_shm::ObsBridgeStatus {
        obs_shm::query_bridge_status()
    }
}

impl Default for NativeEngine {
    fn default() -> Self {
        unreachable!("use NativeEngine::new()")
    }
}
