//! HKM Core Audio Engine v2 — 100% Native Rust 64-Bit Real-Time Audio Engine.
//!
//! Zero audio samples ever pass through Chromium, JavaScript, or WebAudio.
//! The React/Next.js console is purely a thin control surface sending atomic
//! commands into lock-free `rtrb` ring buffers and reading 30–60 Hz meters.

pub mod asio_io;
pub mod core;
pub mod dsp;
pub mod params;
pub mod resampler;
pub mod telemetry;
#[cfg(test)]
mod tests;
pub mod wasapi_io;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use rtrb::{Producer, RingBuffer};

use self::asio_io::AsioPipelineResources;
use self::core::{
    AudioEngineCore, EngineCommand, LatestParamsSnapshot, LatestParamsSync, RealtimeCounters,
};
use self::params::{
    NativeAudioDeviceInfo, NativeChannelParam, NativeDspConfig, NativeEngineStatus,
    NativeFeedbackRisk, NativeHumRisk, NativeMonitorState, NativeMudRisk, NativeSpeakerZone,
    NativeStartRequest, NativeTelemetrySnapshot, MAX_CHANNELS,
};
use self::telemetry::{spawn_telemetry_worker, TelemetrySharedState};
use self::wasapi_io::{
    list_wasapi_devices, run_wasapi_render_loop, spawn_capture_worker, ActiveStreamMeta,
    CaptureWorkerHandle, StripInputSlot,
};

struct ActiveSession {
    stop: Arc<AtomicBool>,
    telemetry_stop: Arc<(Mutex<bool>, Condvar)>,
    render_join: Option<JoinHandle<()>>,
    telemetry_join: Option<JoinHandle<()>>,
    cmd_tx: Producer<EngineCommand>,
    latest_params: Arc<LatestParamsSync>,
    counters: Arc<RealtimeCounters>,
    meta: Arc<Mutex<ActiveStreamMeta>>,
    telemetry: Arc<TelemetrySharedState>,
    target_rate: Arc<AtomicU32>,
    input_slots: Arc<Vec<StripInputSlot>>,
    capture_workers: Arc<Mutex<Vec<Option<CaptureWorkerHandle>>>>,
    asio_active: Arc<AtomicBool>,
    source_mode: String,
    active_input_label: Arc<Mutex<String>>,
    last_request: NativeStartRequest,
}

impl ActiveSession {
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let (lock, cvar) = &*self.telemetry_stop;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
        }
        cvar.notify_all();
        if let Ok(mut workers) = self.capture_workers.lock() {
            for w_opt in workers.iter_mut() {
                if let Some(mut w) = w_opt.take() {
                    w.stop_and_join();
                }
            }
        }
        if let Some(j) = self.render_join.take() {
            let _ = j.join();
        }
        if let Some(j) = self.telemetry_join.take() {
            let _ = j.join();
        }
    }
}

/// Top-level native engine state owned by Tauri `DesktopState`.
#[derive(Default)]
pub struct NativeAudioEngine {
    session: Mutex<Option<ActiveSession>>,
    cached_channels: Mutex<Vec<NativeChannelParam>>,
    cached_dsp: Mutex<NativeDspConfig>,
    cached_zones: Mutex<Vec<NativeSpeakerZone>>,
    cached_monitor: Mutex<NativeMonitorState>,
    cached_output_id: Mutex<Option<String>>,
    cached_output_label: Mutex<Option<String>>,
    cached_driver_pref: Mutex<String>,
}

impl NativeAudioEngine {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            cached_channels: Mutex::new(Vec::new()),
            cached_dsp: Mutex::new(NativeDspConfig::default()),
            cached_zones: Mutex::new(Vec::new()),
            cached_monitor: Mutex::new(NativeMonitorState::default()),
            cached_output_id: Mutex::new(None),
            cached_output_label: Mutex::new(None),
            cached_driver_pref: Mutex::new("auto".to_string()),
        }
    }

    pub fn list_devices(&self) -> Vec<NativeAudioDeviceInfo> {
        let mut devs = list_wasapi_devices();
        devs.extend(asio_io::list_asio_drivers());
        devs
    }

    pub fn start(&self, mut req: NativeStartRequest) -> Result<NativeEngineStatus, String> {
        if req.zones.is_empty() {
            if let Ok(z) = self.cached_zones.lock() {
                if !z.is_empty() {
                    req.zones = z.clone();
                }
            }
        }
        if req.output_device_id.is_none() {
            if let Ok(o) = self.cached_output_id.lock() {
                req.output_device_id = o.clone();
            }
        }
        if req.output_device_label.is_none() {
            if let Ok(l) = self.cached_output_label.lock() {
                req.output_device_label = l.clone();
            }
        }
        if req.driver_preference.is_empty() {
            if let Ok(dp) = self.cached_driver_pref.lock() {
                req.driver_preference = dp.clone();
            }
        }

        // Persist latest config snapshot
        if let Ok(mut g) = self.cached_channels.lock() {
            *g = req.channels.clone();
        }
        if let Ok(mut g) = self.cached_dsp.lock() {
            *g = req.dsp.clone();
        }
        if let Ok(mut g) = self.cached_zones.lock() {
            *g = req.zones.clone();
        }
        if let Ok(mut g) = self.cached_monitor.lock() {
            *g = req.monitor.clone();
        }
        if let Ok(mut g) = self.cached_output_id.lock() {
            *g = req.output_device_id.clone();
        }
        if let Ok(mut g) = self.cached_output_label.lock() {
            *g = req.output_device_label.clone();
        }
        if let Ok(mut g) = self.cached_driver_pref.lock() {
            *g = req.driver_preference.clone();
        }

        // Stop any running session cleanly first
        self.stop();

        let requested_sr = req.sample_rate.clamp(44_100, 192_000);
        let stop = Arc::new(AtomicBool::new(false));
        let telemetry_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let counters = Arc::new(RealtimeCounters::default());
        let meta = Arc::new(Mutex::new(ActiveStreamMeta {
            sample_rate: requested_sr,
            ..ActiveStreamMeta::default()
        }));
        let telemetry = Arc::new(TelemetrySharedState::new());
        let target_rate = Arc::new(AtomicU32::new(requested_sr));

        let latest_params = Arc::new(LatestParamsSync::new(LatestParamsSnapshot {
            source_mode: req.source_mode.clone(),
            channels: req.channels.clone(),
            dsp: req.dsp.clone(),
            zones: req.zones.clone(),
            monitor: req.monitor.clone(),
        }));

        // Generous 1024-entry lock-free command ring + atomic generation fallback
        let (cmd_tx, cmd_rx) = RingBuffer::<EngineCommand>::new(1024);
        let (fft_tx, fft_rx) = RingBuffer::new(16_384);
        let (meter_tx, meter_rx) = RingBuffer::new(32);

        let mut core = AudioEngineCore::new(requested_sr as f64, counters.clone());
        core.apply_command(EngineCommand::SetSourceMode(req.source_mode.clone()));
        core.apply_channels(&req.channels);
        core.apply_dsp(&req.dsp);
        core.apply_zones(&req.zones);
        core.apply_monitor(&req.monitor);
        core.snap_smoothers();

        let telemetry_join = spawn_telemetry_worker(
            telemetry_stop.clone(),
            target_rate.clone(),
            telemetry.clone(),
            meter_rx,
            fft_rx,
        );

        let input_slots: Arc<Vec<StripInputSlot>> = Arc::new(
            (0..MAX_CHANNELS)
                .map(|_| Arc::new(Mutex::new(None)))
                .collect(),
        );
        let capture_workers: Arc<Mutex<Vec<Option<CaptureWorkerHandle>>>> =
            Arc::new(Mutex::new((0..MAX_CHANNELS).map(|_| None).collect()));

        let asio_clsid: Option<(String, String)> = {
            let out_id = req.output_device_id.as_deref().unwrap_or("");
            if let Some(clsid) = out_id.strip_prefix("asio:") {
                Some((
                    clsid.to_string(),
                    req.output_device_label
                        .clone()
                        .unwrap_or_else(|| "ASIO Audio Device".to_string()),
                ))
            } else if req.driver_preference.eq_ignore_ascii_case("asio") {
                asio_io::list_asio_drivers()
                    .into_iter()
                    .next()
                    .and_then(|d| d.id.strip_prefix("asio:").map(|c| (c.to_string(), d.name)))
            } else {
                None
            }
        };

        let has_process_loopback = Self::channels_use_process_loopback(&req.source_mode, &req.channels);
        let prefer_exclusive = if req.driver_preference.eq_ignore_ascii_case("wasapi-exclusive") {
            true
        } else if req.driver_preference.eq_ignore_ascii_case("wasapi-raw")
            || req.driver_preference.eq_ignore_ascii_case("wasapi-shared")
        {
            false
        } else {
            // In "auto" mode:
            // - Physical mic/line/USB → PA power amp uses WASAPI Exclusive (bit-exact direct DAC).
            // - Desktop Audio / Per-App Loopback uses WASAPI Shared RAW (bypasses OEM speaker APOs
            //   while keeping Windows Shared Mixer open so YouTube/Spotify/ProPresenter can play!).
            !has_process_loopback
        };

        let asio_active = Arc::new(AtomicBool::new(asio_clsid.is_some()));
        let active_input_label = Arc::new(Mutex::new(if asio_clsid.is_some() {
            "Steinberg ASIO Hardware Inputs".to_string()
        } else {
            String::new()
        }));

        if asio_clsid.is_none() {
            if let Ok(mut w) = capture_workers.lock() {
                let lbl = Self::reconcile_capture_workers(
                    &req.source_mode,
                    &req.channels,
                    &target_rate,
                    &input_slots,
                    &mut w,
                );
                if let Ok(mut l) = active_input_label.lock() {
                    *l = lbl;
                }
            }
        }

        let stop_r = stop.clone();
        let meta_r = meta.clone();
        let counters_r = counters.clone();
        let params_r = latest_params.clone();
        let rate_r = target_rate.clone();
        let slots_r = input_slots.clone();
        let workers_r = capture_workers.clone();
        let asio_flag_r = asio_active.clone();
        let label_r = active_input_label.clone();
        let out_id_r = req.output_device_id.clone();
        let out_lbl_r = req.output_device_label.clone();
        let failover_src_mode = req.source_mode.clone();
        let failover_channels = req.channels.clone();

        let render_join = thread::Builder::new()
            .name("hkm-native-render".to_string())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let wasapi_resources = if let Some((clsid, drv_name)) = asio_clsid {
                        let res = AsioPipelineResources {
                            engine: core,
                            cmd_rx,
                            fft_tx,
                            meter_tx,
                        };
                        match asio_io::run_asio_session(
                            &clsid,
                            &drv_name,
                            requested_sr,
                            stop_r.clone(),
                            rate_r.clone(),
                            meta_r.clone(),
                            counters_r.clone(),
                            res,
                        ) {
                            Ok(()) => return,
                            Err(err_box) => {
                                let (err, recovered) = *err_box;
                                eprintln!(
                                    "[HKM Native Audio] ASIO failed ({}); failing over seamlessly to WASAPI Exclusive/RAW.",
                                    err
                                );
                                asio_flag_r.store(false, Ordering::Relaxed);
                                if let Ok(mut m) = meta_r.lock() {
                                    m.last_error = Some(format!("ASIO unavailable ({}) — running WASAPI", err));
                                }
                                if stop_r.load(Ordering::Relaxed) {
                                    return;
                                }
                                // Arm WASAPI capture workers for seamless failover
                                if let Ok(mut w) = workers_r.lock() {
                                    let lbl = Self::reconcile_capture_workers(
                                        &failover_src_mode,
                                        &failover_channels,
                                        &rate_r,
                                        &slots_r,
                                        &mut w,
                                    );
                                    if let Ok(mut l) = label_r.lock() {
                                        *l = lbl;
                                    }
                                }
                                Some(recovered)
                            }
                        }
                    } else {
                        Some(AsioPipelineResources {
                            engine: core,
                            cmd_rx,
                            fft_tx,
                            meter_tx,
                        })
                    };

                    if let Some(r) = wasapi_resources {
                        // Strip any "asio:" prefix on failover so WASAPI opens the real OS default speaker
                        let safe_out_id = out_id_r.filter(|id| !id.starts_with("asio:"));
                        let safe_out_lbl = if safe_out_id.is_none()
                            && out_lbl_r
                                .as_deref()
                                .map(|l| l.starts_with("ASIO"))
                                .unwrap_or(false)
                        {
                            None
                        } else {
                            out_lbl_r
                        };
                        run_wasapi_render_loop(
                            stop_r,
                            safe_out_id,
                            safe_out_lbl,
                            prefer_exclusive,
                            requested_sr,
                            rate_r,
                            meta_r,
                            counters_r,
                            params_r,
                            r.engine,
                            r.cmd_rx,
                            slots_r,
                            r.fft_tx,
                            r.meter_tx,
                        );
                    }
                }));
            })
            .map_err(|e| format!("Failed to spawn native audio render thread: {}", e))?;

        let session = ActiveSession {
            stop,
            telemetry_stop,
            render_join: Some(render_join),
            telemetry_join: Some(telemetry_join),
            cmd_tx,
            latest_params,
            counters,
            meta,
            telemetry,
            target_rate,
            input_slots,
            capture_workers,
            asio_active,
            source_mode: req.source_mode.clone(),
            active_input_label,
            last_request: req,
        };

        if let Ok(mut guard) = self.session.lock() {
            *guard = Some(session);
        }

        // Brief settle wait (~60 ms) so WASAPI/ASIO initialization populates exact driver metadata
        thread::sleep(std::time::Duration::from_millis(60));
        Ok(self.status())
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.session.lock() {
            if let Some(mut sess) = guard.take() {
                sess.shutdown();
            }
        }
    }

    pub fn update_channels(&self, channels: Vec<NativeChannelParam>, source_mode: String) {
        if let Ok(mut g) = self.cached_channels.lock() {
            *g = channels.clone();
        }
        let mut restart_for_loopback: Option<NativeStartRequest> = None;
        if let Ok(mut guard) = self.session.lock() {
            if let Some(sess) = guard.as_mut() {
                let uses_loopback = Self::channels_use_process_loopback(&source_mode, &channels);
                let is_auto_driver = sess.last_request.driver_preference.is_empty()
                    || sess.last_request.driver_preference.eq_ignore_ascii_case("auto");
                let currently_exclusive = sess
                    .meta
                    .lock()
                    .map(|m| m.exclusive_mode)
                    .unwrap_or(false);

                sess.source_mode = source_mode.clone();
                sess.last_request.channels = channels.clone();
                sess.last_request.source_mode = source_mode.clone();

                // If the user just added Desktop Audio / Per-App Loopback while running in
                // "auto" WASAPI Exclusive mode, smoothly reopen in WASAPI Shared RAW (APO Bypass)
                // so other desktop apps (YouTube/Spotify/ProPresenter) aren't blocked by Exclusive lock!
                if is_auto_driver
                    && uses_loopback
                    && currently_exclusive
                    && !sess.asio_active.load(Ordering::Relaxed)
                {
                    restart_for_loopback = Some(sess.last_request.clone());
                } else {
                    sess.latest_params.update(|s| {
                        s.channels = channels.clone();
                        s.source_mode = source_mode.clone();
                    });
                    let _ = sess.cmd_tx.push(EngineCommand::UpdateChannels {
                        channels: channels.clone(),
                        source_mode: source_mode.clone(),
                    });
                    if !sess.asio_active.load(Ordering::Relaxed) {
                        if let Ok(mut w) = sess.capture_workers.lock() {
                            let lbl = Self::reconcile_capture_workers(
                                &source_mode,
                                &channels,
                                &sess.target_rate,
                                &sess.input_slots,
                                &mut w,
                            );
                            if let Ok(mut l) = sess.active_input_label.lock() {
                                *l = lbl;
                            }
                        }
                    }
                }
            }
        }
        if let Some(req) = restart_for_loopback {
            let _ = self.start(req);
        }
    }

    fn channels_use_process_loopback(source_mode: &str, channels: &[NativeChannelParam]) -> bool {
        if source_mode != "hardware" && source_mode != "live" {
            return false;
        }
        channels.iter().any(|ch| {
            ch.hardware_input_id
                .as_deref()
                .map(|id| id == "native-desktop-audio" || id.starts_with("native-app-audio:"))
                .unwrap_or(false)
        })
    }

    pub fn update_dsp(&self, dsp: NativeDspConfig) {
        if let Ok(mut g) = self.cached_dsp.lock() {
            *g = dsp.clone();
        }
        if let Ok(mut guard) = self.session.lock() {
            if let Some(sess) = guard.as_mut() {
                sess.last_request.dsp = dsp.clone();
                sess.latest_params.update(|s| s.dsp = dsp.clone());
                let _ = sess.cmd_tx.push(EngineCommand::UpdateDsp(Box::new(dsp)));
            }
        }
    }

    pub fn update_zones(&self, zones: Vec<NativeSpeakerZone>) {
        if let Ok(mut g) = self.cached_zones.lock() {
            *g = zones.clone();
        }
        if let Ok(mut guard) = self.session.lock() {
            if let Some(sess) = guard.as_mut() {
                sess.last_request.zones = zones.clone();
                sess.latest_params.update(|s| s.zones = zones.clone());
                let _ = sess.cmd_tx.push(EngineCommand::UpdateZones(zones));
            }
        }
    }

    pub fn update_monitor(&self, monitor: NativeMonitorState) {
        if let Ok(mut g) = self.cached_monitor.lock() {
            *g = monitor.clone();
        }
        if let Ok(mut guard) = self.session.lock() {
            if let Some(sess) = guard.as_mut() {
                sess.last_request.monitor = monitor.clone();
                sess.latest_params.update(|s| s.monitor = monitor.clone());
                let _ = sess.cmd_tx.push(EngineCommand::UpdateMonitor(monitor));
            }
        }
    }

    pub fn set_output_device(
        &self,
        output_device_id: Option<String>,
        output_device_label: Option<String>,
        driver_preference: Option<String>,
    ) -> Result<NativeEngineStatus, String> {
        if let Ok(mut g) = self.cached_output_id.lock() {
            *g = output_device_id.clone();
        }
        if let Ok(mut g) = self.cached_output_label.lock() {
            *g = output_device_label.clone();
        }
        if let Some(ref dp) = driver_preference {
            if let Ok(mut g) = self.cached_driver_pref.lock() {
                *g = dp.clone();
            }
        }

        let restart_req = {
            let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().and_then(|sess| {
                let same_id = sess.last_request.output_device_id == output_device_id;
                let same_drv = driver_preference
                    .as_deref()
                    .map(|dp| dp.eq_ignore_ascii_case(&sess.last_request.driver_preference))
                    .unwrap_or(true);
                if same_id && same_drv {
                    return None;
                }
                let mut r = sess.last_request.clone();
                r.output_device_id = output_device_id.clone();
                r.output_device_label = output_device_label.clone();
                if let Some(dp) = driver_preference.clone() {
                    r.driver_preference = dp;
                }
                Some(r)
            })
        };

        if let Some(req) = restart_req {
            self.start(req)
        } else {
            Ok(self.status())
        }
    }

    pub fn status(&self) -> NativeEngineStatus {
        let Ok(guard) = self.session.lock() else {
            return Self::idle_status();
        };
        let Some(sess) = guard.as_ref() else {
            return Self::idle_status();
        };
        let m = sess.meta.lock().map(|g| g.clone()).unwrap_or_default();
        let xruns = sess.counters.xruns.load(Ordering::Relaxed);
        let bypassed = sess.counters.bypassed.load(Ordering::Relaxed);
        let block_us = sess.counters.last_block_us.load(Ordering::Relaxed);
        let budget_us = sess.counters.budget_us.load(Ordering::Relaxed).max(1);
        let cpu_load_pct = ((block_us as f64 / budget_us as f64) * 100.0).clamp(0.0, 100.0);
        let active_input_count = sess
            .capture_workers
            .lock()
            .map(|w| w.iter().filter(|x| x.is_some()).count())
            .unwrap_or(0);
        let input_lbl = sess
            .active_input_label
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        NativeEngineStatus {
            running: true,
            backend: m.backend,
            exclusive_mode: m.exclusive_mode,
            raw_mode: m.raw_mode,
            bypassed,
            sample_rate: m.sample_rate,
            buffer_frames: m.buffer_frames,
            bit_depth: m.bit_depth,
            output_channels: m.output_channels,
            round_trip_latency_ms: m.round_trip_latency_ms,
            output_device_name: m.output_device_name,
            active_input_label: input_lbl,
            active_input_count,
            xruns,
            cpu_load_pct,
            last_error: m.last_error,
        }
    }

    pub fn telemetry(&self, include_spectrum: bool) -> NativeTelemetrySnapshot {
        let Ok(guard) = self.session.lock() else {
            return Self::idle_telemetry();
        };
        let Some(sess) = guard.as_ref() else {
            return Self::idle_telemetry();
        };
        let m = sess.meta.lock().map(|g| g.clone()).unwrap_or_default();
        let input_lbl = sess
            .active_input_label
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        sess.telemetry.snapshot(
            true,
            m.sample_rate,
            &m.backend,
            m.exclusive_mode,
            m.round_trip_latency_ms,
            &input_lbl,
            &sess.counters,
            include_spectrum,
        )
    }

    fn idle_status() -> NativeEngineStatus {
        NativeEngineStatus {
            running: false,
            backend: "Native Rust 64-Bit (Standby)".to_string(),
            exclusive_mode: false,
            raw_mode: false,
            bypassed: false,
            sample_rate: 48_000,
            buffer_frames: 480,
            bit_depth: 32,
            output_channels: 2,
            round_trip_latency_ms: 0.0,
            output_device_name: "Standby".to_string(),
            active_input_label: "Standby".to_string(),
            active_input_count: 0,
            xruns: 0,
            cpu_load_pct: 0.0,
            last_error: None,
        }
    }

    fn idle_telemetry() -> NativeTelemetrySnapshot {
        NativeTelemetrySnapshot {
            running: false,
            sample_rate: 48_000,
            backend: "Native Rust 64-Bit (Standby)".to_string(),
            exclusive_mode: false,
            bypassed: false,
            round_trip_latency_ms: 0.0,
            xruns: 0,
            active_input_label: "Standby".to_string(),
            captured_channels: 0,
            pre_rms_db: -96.0,
            post_rms_db: -96.0,
            post_l_rms_db: -96.0,
            post_r_rms_db: -96.0,
            pre_peak_db: -96.0,
            post_peak_db: -96.0,
            post_l_peak_db: -96.0,
            post_r_peak_db: -96.0,
            true_peak_db: -96.0,
            estimated_lufs: -70.0,
            gain_reduction_db: 0.0,
            noise_floor_db: -96.0,
            clipping_events: 0,
            feedback_risk: NativeFeedbackRisk::default(),
            hum_risk: NativeHumRisk::default(),
            mud_risk: NativeMudRisk::default(),
            channels: Vec::new(),
            zones: Vec::new(),
            spectrum_pre_db: None,
            spectrum_post_db: None,
        }
    }

    fn reconcile_capture_workers(
        source_mode: &str,
        channels: &[NativeChannelParam],
        target_rate: &Arc<AtomicU32>,
        input_slots: &Arc<Vec<StripInputSlot>>,
        workers: &mut [Option<CaptureWorkerHandle>],
    ) -> String {
        let mut desired: Vec<Option<(String, String)>> = vec![None; MAX_CHANNELS];

        if source_mode == "pink-noise" {
            for idx in 0..MAX_CHANNELS {
                if let Some(mut w) = workers[idx].take() {
                    w.stop_and_join();
                }
                if let Ok(mut g) = input_slots[idx].lock() {
                    *g = None;
                }
            }
            return "Calibrated 64-Bit Pink Noise (-20 dBFS)".to_string();
        } else if source_mode == "desktop-audio" {
            desired[0] = Some((
                "native-desktop-audio".to_string(),
                "Native Windows Desktop Loopback (Process-Exclusion)".to_string(),
            ));
        } else {
            let mut any_bound = false;
            for (i, ch) in channels.iter().take(MAX_CHANNELS).enumerate() {
                let raw_id = ch.hardware_input_id.as_deref().unwrap_or("").trim();
                let raw_label = ch.hardware_input_label.as_deref().unwrap_or("").trim();
                if !raw_id.is_empty() && raw_id != "none" && raw_id != "communications" {
                    let key = format!("{}::{}", raw_id, raw_label);
                    let lbl = if !raw_label.is_empty() {
                        raw_label.to_string()
                    } else if !ch.name.is_empty() {
                        ch.name.clone()
                    } else {
                        format!("Input {}", i + 1)
                    };
                    desired[i] = Some((key, lbl));
                    any_bound = true;
                }
            }
            if !any_bound {
                desired[0] = Some((
                    "default::Default Audio Input".to_string(),
                    "Default Audio Input".to_string(),
                ));
            }
        }

        let mut active_labels = Vec::new();

        for idx in 0..MAX_CHANNELS {
            let current_key = workers[idx].as_ref().map(|w| w.target_key.as_str());
            let desired_key = desired[idx].as_ref().map(|(k, _)| k.as_str());

            if current_key != desired_key {
                if let Some(mut old) = workers[idx].take() {
                    old.stop_and_join();
                }
                if let Ok(mut g) = input_slots[idx].lock() {
                    *g = None;
                }

                if let Some((key, label)) = &desired[idx] {
                    let (raw_id, raw_label) = match key.split_once("::") {
                        Some((id, lbl)) => (id.to_string(), lbl.to_string()),
                        None => (key.clone(), label.clone()),
                    };
                    // 32768 f32 slots = 16384 stereo frames (~340 ms generous anti-jitter ring)
                    let (tx, rx) = RingBuffer::<f32>::new(32_768);
                    if let Ok(mut g) = input_slots[idx].lock() {
                        *g = Some(rx);
                    }
                    let mut handle =
                        spawn_capture_worker(idx, raw_id, raw_label, target_rate.clone(), tx);
                    handle.target_key = key.clone();
                    handle.label = label.clone();
                    workers[idx] = Some(handle);
                }
            }

            if let Some(w) = &workers[idx] {
                active_labels.push(w.label.clone());
            }
        }

        if active_labels.len() == 1 {
            active_labels[0].clone()
        } else if active_labels.len() > 1 {
            format!("{} Live Native WASAPI Inputs", active_labels.len())
        } else {
            "Ready — Assign Live Hardware Input".to_string()
        }
    }
}
