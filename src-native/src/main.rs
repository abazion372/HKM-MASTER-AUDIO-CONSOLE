//! HKM Audio System v2.0 — Studio & Broadcast Broadcast Master Audio Console.
//!
//! Fixed-Viewport 4-Zone Broadcast Console Shell (Zero Scrolling!):
//! - Top Status Bar (`46 px`): Brand + Menus + Active Show/Cue + Live OLED Telemetry + Tallies (`PFL CLR`, `TONE`, `TB`, `ON AIR`)
//! - Left Bezel Navigation Spine (`76 px`): Overview, Meters, Inputs, DSP, Output EQ, Crossover, Outputs, Routing, Shows + CAL & SAFE
//! - Center Fixed-Viewport Workspace: 9 interchangeable broadcast dashboards (ZERO `ScrollArea`!)
//! - Right `Control Room` Desk (`256 px`, collapsible): Program Master + L/R/GR + EBU R128 Loudness + Monitor + Interlocks + Show Memory
//! - Bottom Telemetry Footer (`24 px`): Active Paths, Callback Latency, Integrity Counters, Tallies & Hotkey Legend.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The unified 64-bit native DSP engine lives in-tree at `src/engine/`
// (moved from the removed src-tauri web shell — v2.3.0 pure-Rust transition).
pub mod engine;

mod obs_plugin;
mod obs_ws;
mod state;
mod theme;
mod ui_home;
mod ui_meters;
mod ui_shows;
mod ui_stages;
mod updater;
mod widgets;
mod win_rt;

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use engine::analyzer::SignalTelemetry;
use engine::calibrate::{run_live_room_sweep, RoomCalibrationResult};
use engine::io::enumerate_devices;
use engine::params::{CallbackStats, EngineConfig, EngineDeviceInfo, EngineStatus};
use engine::{FastMeters, NativeEngine};
use state::{ConsoleState, ConsoleTab, RecallScope};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::*;
use ui_home::{render_overview_dashboard, OverviewHistory};
use ui_meters::render_meters_dashboard;
use ui_shows::render_shows_dashboard;
use ui_stages::{
    render_workspace_broadcast, render_workspace_crossover, render_workspace_dsp,
    render_workspace_inputs, render_workspace_output_eq, render_workspace_outputs,
    render_workspace_routing, BroadcastUiCtx, CalibrationUiState, SpectrumData, UiSelection,
};
use updater::{AutoUpdater, UpdateStatus, CURRENT_VERSION};
use widgets::*;

// ---------------------------------------------------------------------------
// Dedicated MTA Audio Control Worker (4 MB stack + catch_unwind + coalescing)
// ---------------------------------------------------------------------------

enum ControlCmd {
    Start {
        cfg: EngineConfig,
        want_isolation: bool,
    },
    Stop,
    ApplyConfig {
        cfg: EngineConfig,
        want_isolation: bool,
    },
    RescanDevices,
    Shutdown,
}

enum ControlEvent {
    Started(Result<EngineStatus, String>),
    Stopped,
    ConfigApplied(EngineStatus),
    DevicesScanned(Vec<EngineDeviceInfo>),
}

struct AudioControlWorker {
    tx: Sender<ControlCmd>,
    rx: Receiver<ControlEvent>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl AudioControlWorker {
    fn spawn(engine: Arc<NativeEngine>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ControlCmd>();
        let (ev_tx, ev_rx) = mpsc::channel::<ControlEvent>();

        let join = std::thread::Builder::new()
            .name("hkm-v2-audio-ctrl".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    win_rt::ensure_self_sessions_unmuted();
                    let initial_devices = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        enumerate_devices,
                    ))
                    .unwrap_or_default();
                    let _ = ev_tx.send(ControlEvent::DevicesScanned(initial_devices));

                    while let Ok(mut cmd) = cmd_rx.recv() {
                        if matches!(cmd, ControlCmd::ApplyConfig { .. }) {
                            while let Ok(next) = cmd_rx.try_recv() {
                                match next {
                                    ControlCmd::ApplyConfig { .. } => cmd = next,
                                    other => {
                                        Self::exec_cmd(&engine, &ev_tx, cmd);
                                        cmd = other;
                                        if matches!(cmd, ControlCmd::Shutdown) {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if matches!(cmd, ControlCmd::Shutdown) {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.stop();
                                let _ = win_rt::isolation().set_enabled(false);
                                win_rt::set_realtime_audio_hardening(false);
                            }));
                            break;
                        }
                        Self::exec_cmd(&engine, &ev_tx, cmd);
                    }
                }));
            })
            .ok();

        AudioControlWorker {
            tx: cmd_tx,
            rx: ev_rx,
            join,
        }
    }

    fn exec_cmd(engine: &Arc<NativeEngine>, ev_tx: &Sender<ControlEvent>, cmd: ControlCmd) {
        match cmd {
            ControlCmd::Start {
                cfg,
                want_isolation,
            } => {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    win_rt::ensure_self_sessions_unmuted();
                    win_rt::set_realtime_audio_hardening(true);
                    if want_isolation {
                        let _ = win_rt::isolation().set_enabled(true);
                    } else if win_rt::isolation().is_enabled() {
                        let _ = win_rt::isolation().set_enabled(false);
                    }
                    match engine.start(cfg) {
                        Ok(status) => Ok(status),
                        Err(err) => {
                            win_rt::set_realtime_audio_hardening(false);
                            let _ = win_rt::isolation().set_enabled(false);
                            Err(err)
                        }
                    }
                }))
                .unwrap_or_else(|_| {
                    win_rt::set_realtime_audio_hardening(false);
                    let _ = win_rt::isolation().set_enabled(false);
                    Err("Recovered cleanly from transient audio startup fault; please retry."
                        .into())
                });
                let _ = ev_tx.send(ControlEvent::Started(res));
            }
            ControlCmd::Stop => {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.stop();
                    let _ = win_rt::isolation().set_enabled(false);
                    win_rt::set_realtime_audio_hardening(false);
                }));
                let _ = ev_tx.send(ControlEvent::Stopped);
            }
            ControlCmd::ApplyConfig {
                cfg,
                want_isolation,
            } => {
                let fallback = engine.status();
                let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if want_isolation {
                        if !win_rt::isolation().is_enabled() {
                            let _ = win_rt::isolation().set_enabled(true);
                        }
                    } else if win_rt::isolation().is_enabled() {
                        let _ = win_rt::isolation().set_enabled(false);
                    }
                    engine.apply_config(cfg)
                }))
                .unwrap_or_else(|_| {
                    let mut st = fallback;
                    st.last_error = Some(
                        "Recovered cleanly from transient audio route fault during config update."
                            .into(),
                    );
                    st
                });
                let _ = ev_tx.send(ControlEvent::ConfigApplied(status));
            }
            ControlCmd::RescanDevices => {
                let devices =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(enumerate_devices))
                        .unwrap_or_default();
                let _ = ev_tx.send(ControlEvent::DevicesScanned(devices));
            }
            ControlCmd::Shutdown => {}
        }
    }

    fn shutdown(&mut self) {
        let _ = self.tx.send(ControlCmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

struct HkmNativeConsoleApp {
    engine: Arc<NativeEngine>,
    ctrl: AudioControlWorker,
    ctrl_busy: bool,
    updater: AutoUpdater,
    obs_client: obs_ws::ObsClient,
    obs_plugin_status: obs_plugin::ObsPluginStatus,
    obs_plugin_checked_at: Instant,
    show_update_modal: bool,
    show_about_modal: bool,
    show_control_room: bool,
    cal: CalibrationUiState,
    cal_rx: Option<Receiver<Result<RoomCalibrationResult, String>>>,
    resume_after_cal: bool,
    state: ConsoleState,
    tab: ConsoleTab,
    sel: UiSelection,
    devices: Vec<EngineDeviceInfo>,
    running: bool,
    render_mode: String,
    sample_rate: u32,
    status_toast: Option<(String, Instant)>,
    last_error: Option<String>,
    /// Amber (non-error) operator notices from the engine — e.g. a parked
    /// capture input waiting for its card's single HDAudio recording bus
    /// (Xonar DGX class capture-pin arbitration).
    last_notice: Option<String>,
    /// Engine-side source of the last displayed error/notice (change
    /// detection): a banner the operator dismissed is never resurrected by
    /// the 120 ms poll until a NEW message arrives.
    last_error_src: Option<String>,
    last_notice_src: Option<String>,
    // Cached live telemetry & sparklines
    meters: FastMeters,
    telemetry: SignalTelemetry,
    /// Engine-reported algorithmic path latency (render period + rail/master
    /// lookahead) — external audit LAT-6/NEW-1: the console used to GUESS this
    /// from UI flags ("0.0 ms") while the engine unconditionally ran 5 ms rail
    /// lookahead. This is the honest, measured number.
    engine_dsp_ms: f32,
    spectrum: SpectrumData,
    hist: OverviewHistory,
    diag: CallbackStats,
    ram_mb: f32,
    last_ac_status: Option<u8>,
    last_telemetry_at: Instant,
    last_ram_at: Instant,
    config_dirty: bool,
    last_apply_at: Instant,
}

impl HkmNativeConsoleApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        win_rt::set_current_thread_normal();
        apply_console_theme(&cc.egui_ctx);
        let engine = NativeEngine::new();
        let ctrl = AudioControlWorker::spawn(engine.clone());
        let updater = AutoUpdater::new();
        updater.check_async();
        let obs_client = obs_ws::ObsClient::new();
        let obs_plugin_status = obs_plugin::inspect_status();
        let state = ConsoleState::load_from_disk();
        let ram_mb = win_rt::current_process_ram_mb();
        HkmNativeConsoleApp {
            engine,
            ctrl,
            ctrl_busy: true,
            updater,
            obs_client,
            obs_plugin_status,
            obs_plugin_checked_at: Instant::now(),
            show_update_modal: false,
            show_about_modal: false,
            show_control_room: true,
            cal: CalibrationUiState::default(),
            cal_rx: None,
            resume_after_cal: false,
            state,
            tab: ConsoleTab::Overview,
            sel: UiSelection::default(),
            devices: Vec::new(),
            running: false,
            render_mode: "wasapi".into(),
            sample_rate: 48_000,
            status_toast: None,
            last_error: None,
            last_notice: None,
            last_error_src: None,
            last_notice_src: None,
            meters: FastMeters::default(),
            telemetry: SignalTelemetry::default(),
            engine_dsp_ms: 0.0,
            spectrum: SpectrumData::default(),
            hist: OverviewHistory::default(),
            diag: CallbackStats::default(),
            ram_mb,
            last_ac_status: win_rt::current_ac_line_status(),
            last_telemetry_at: Instant::now(),
            last_ram_at: Instant::now(),
            config_dirty: false,
            last_apply_at: Instant::now(),
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn toggle_engine(&mut self) {
        if self.running {
            self.stop_engine();
        } else {
            self.start_engine();
        }
    }

    fn start_engine(&mut self) {
        self.last_error = None;
        self.ctrl_busy = true;
        let cfg = self.state.to_engine_config();
        let want_isolation =
            self.state.source_mode == "desktop-audio" && self.state.isolation_enabled;
        let _ = self.ctrl.tx.send(ControlCmd::Start {
            cfg,
            want_isolation,
        });
        self.set_toast("Starting 64-bit audio engine...");
    }

    fn stop_engine(&mut self) {
        self.running = false;
        self.ctrl_busy = true;
        let _ = self.ctrl.tx.send(ControlCmd::Stop);
        self.set_toast("Audio Standby (Zero-Heat Idle)");
    }

    fn request_device_rescan(&mut self) {
        self.ctrl_busy = true;
        let _ = self.ctrl.tx.send(ControlCmd::RescanDevices);
    }

    fn push_config_now(&mut self) {
        self.config_dirty = false;
        self.last_apply_at = Instant::now();
        if self.running {
            let cfg = self.state.to_engine_config();
            self.engine.plane().store_config(cfg.clone());
            let want_isolation =
                self.state.source_mode == "desktop-audio" && self.state.isolation_enabled;
            let _ = self.ctrl.tx.send(ControlCmd::ApplyConfig {
                cfg,
                want_isolation,
            });
        }
    }

    fn launch_room_sweep(&mut self) {
        if self.cal.running || self.state.zones.is_empty() {
            return;
        }
        if self.cal.target_zone_idx >= self.state.zones.len() {
            self.cal.target_zone_idx = 0;
        }
        // If live Exclusive WASAPI is active, pause cleanly so the 2 s sweep can open the DAC cleanly!
        let need_pause = self.running && self.state.exclusive_mode;
        if need_pause {
            self.resume_after_cal = true;
            self.stop_engine();
        } else {
            self.resume_after_cal = false;
        }
        self.cal.running = true;
        self.cal.status_msg = Some(
            "Playing 25 Hz – 20 kHz Farina log sweep & analyzing room IR...".into(),
        );
        let mic_ep = if self.cal.mic_endpoint_id.is_empty() || self.cal.mic_endpoint_id == "default" {
            None
        } else {
            Some(self.cal.mic_endpoint_id.clone())
        };
        let z_ep = &self.state.zones[self.cal.target_zone_idx].hardware_output_id;
        let out_ep = if !z_ep.is_empty() && z_ep != "default" {
            Some(z_ep.clone())
        } else if !self.state.output_endpoint_id.is_empty()
            && self.state.output_endpoint_id != "default"
        {
            Some(self.state.output_endpoint_id.clone())
        } else {
            None
        };
        let cal_copy = self.cal.mic_cal.clone();
        let preset = self.cal.target_preset;
        let (tx, rx) = mpsc::channel();
        self.cal_rx = Some(rx);
        let _ = std::thread::Builder::new()
            .name("hkm-room-sweep".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                if need_pause {
                    std::thread::sleep(Duration::from_millis(220));
                }
                let res = run_live_room_sweep(mic_ep, out_ep, cal_copy, preset);
                let _ = tx.send(res);
            });
    }

    fn drain_control_events(&mut self) {
        while let Ok(ev) = self.ctrl.rx.try_recv() {
            match ev {
                ControlEvent::Started(Ok(status)) => {
                    self.ctrl_busy = false;
                    self.running = status.running;
                    self.render_mode = status
                        .render_mode
                        .unwrap_or_else(|| "shared".to_string());
                    self.sample_rate = status.sample_rate.max(44_100);
                    self.engine_dsp_ms = status.reported_latency_ms;
                    self.last_error = status.last_error;
                    self.last_notice = status.last_notice;
                    self.set_toast(format!(
                        "Audio ONLINE ({} · {} kHz · {:.1} ms engine-path)",
                        self.render_mode.to_uppercase(),
                        self.sample_rate / 1000,
                        self.engine_dsp_ms
                    ));
                }
                ControlEvent::Started(Err(err)) => {
                    self.ctrl_busy = false;
                    self.running = false;
                    self.last_error = Some(err);
                }
                ControlEvent::Stopped => {
                    self.ctrl_busy = false;
                    self.running = false;
                }
                ControlEvent::ConfigApplied(status) => {
                    self.running = status.running;
                    self.render_mode = status
                        .render_mode
                        .unwrap_or_else(|| "shared".to_string());
                    self.sample_rate = status.sample_rate.max(44_100);
                    self.engine_dsp_ms = status.reported_latency_ms;
                    self.last_error = status.last_error;
                    self.last_notice = status.last_notice;
                }
                ControlEvent::DevicesScanned(devs) => {
                    self.ctrl_busy = false;
                    let n = devs.len();
                    let had_devices = !self.devices.is_empty();
                    self.state.sync_with_hardware_devices(&devs);
                    self.devices = devs;
                    if self.running {
                        self.config_dirty = true;
                    }
                    if had_devices {
                        self.set_toast(format!("Synced {n} live hardware endpoints"));
                    }
                }
            }
        }
    }

    fn recall_session_live_safe(&mut self) {
        let live_out = self.state.output_endpoint_id.clone();
        let live_excl = self.state.exclusive_mode;
        let mut recalled = ConsoleState::load_from_disk();
        if !self.devices.is_empty() {
            recalled.sync_with_hardware_devices(&self.devices);
        }
        if self.running {
            recalled.output_endpoint_id = live_out;
            recalled.exclusive_mode = live_excl;
        }
        self.state = recalled;
        self.config_dirty = true;
        self.set_toast("Session recalled (live audio uninterrupted)");
    }

    fn switch_source_mode(&mut self, mode: &str) {
        self.state.source_mode = mode.to_string();
        for ch in &mut self.state.channels {
            let is_lb = ch.hardware_input_id == engine::io::DESKTOP_LOOPBACK_ID;
            if mode == "desktop-audio" {
                ch.mute = !is_lb;
            } else if mode == "live-mic" && is_lb {
                ch.mute = true;
            }
        }
        if mode == "live-mic"
            && self
                .state
                .channels
                .iter()
                .filter(|c| c.hardware_input_id != engine::io::DESKTOP_LOOPBACK_ID)
                .all(|c| c.mute)
        {
            if let Some(mic) = self
                .state
                .channels
                .iter_mut()
                .find(|c| c.hardware_input_id != engine::io::DESKTOP_LOOPBACK_ID)
            {
                mic.mute = false;
            }
        }
        self.config_dirty = true;
    }

    fn poll_live_telemetry(&mut self) {
        if self.running {
            self.meters = self.engine.fast_meters();
            if self.last_telemetry_at.elapsed() >= Duration::from_millis(120) {
                self.last_telemetry_at = Instant::now();
                self.telemetry = self.engine.telemetry();
                // LAT-6: refresh the engine-reported path latency (the honest
                // number — capture cushion changes and rail lookahead included).
                let status = self.engine.status();
                self.engine_dsp_ms = status.reported_latency_ms;
                // Live banner refresh: follow engine-side message changes, but
                // never resurrect a banner the operator explicitly dismissed
                // (only a NEW message re-shows it).
                if status.last_error != self.last_error_src {
                    self.last_error_src = status.last_error.clone();
                    self.last_error = status.last_error;
                }
                if status.last_notice != self.last_notice_src {
                    self.last_notice_src = status.last_notice.clone();
                    self.last_notice = status.last_notice;
                }
                if let Some(rm) = status.render_mode.as_deref() {
                    if !rm.is_empty() {
                        self.render_mode = rm.to_string();
                    }
                }
                if self.state.afs.ring_out_mode
                    || (self.state.afs.lock_live_to_fixed_seq > 0
                        && !self.config_dirty
                        && self.telemetry.afs.active_fixed > self.state.afs.fixed_filters.len())
                {
                    self.state.afs.sync_fixed_from_telemetry(&self.telemetry.afs);
                }
                if matches!(
                    self.tab,
                    ConsoleTab::Overview
                        | ConsoleTab::Meters
                        | ConsoleTab::Dsp
                        | ConsoleTab::OutputEq
                        | ConsoleTab::Crossover
                ) {
                    let (frequencies, _pre_db, post_db) = self.engine.spectrum();
                    self.hist
                        .update_spectrum_bars(&frequencies, &post_db, self.running);
                    self.spectrum = SpectrumData {
                        frequencies,
                        post_db,
                    };
                }
                self.diag = self.meters.callback_stats;
                // Honest DSP latency: engine-reported (period + rail LA), NOT a
                // UI-flag guess (external audit LAT-6 / gap NEW-1).
                let dsp_ms = if self.running {
                    self.engine_dsp_ms
                } else {
                    0.0_f32
                };
                self.hist.push_telemetry(
                    self.diag.cpu_load_pct,
                    dsp_ms,
                    self.meters.post_rms_db,
                    self.ram_mb,
                    self.meters.post_l_peak_db,
                    self.meters.post_r_peak_db,
                    self.meters.master_gr_db + self.meters.limiter_gr_db,
                    self.telemetry.short_term_lufs,
                );
            }
        } else {
            self.meters = FastMeters::default();
            self.hist.update_spectrum_bars(&[], &[], false);
        }
        if self.last_ram_at.elapsed() >= Duration::from_secs(1) {
            self.last_ram_at = Instant::now();
            self.ram_mb = win_rt::current_process_ram_mb();
            let ac_now = win_rt::current_ac_line_status();
            if ac_now.is_some() && ac_now != self.last_ac_status {
                self.last_ac_status = ac_now;
                if self.running {
                    win_rt::set_realtime_audio_hardening(true);
                    self.set_toast("Power state changed — real-time audio shield re-locked");
                }
            }
        }
        if let Some((_, ts)) = &self.status_toast {
            if ts.elapsed() > Duration::from_secs(4) {
                self.status_toast = None;
            }
        }
    }

    fn render_control_room_sidebar(&mut self, ui: &mut egui::Ui) {
        let locked = self.sel.locked;
        let inner_w = ui.available_width().max(216.0);

        // Header: Control Room + hide button
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("CONTROL ROOM DESK")
                    .monospace()
                    .size(10.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("x").monospace().size(11.0).color(TEXT_MUTED)).frame(false))
                    .clicked()
                {
                    self.show_control_room = false;
                }
            });
        });
        ui.add_space(4.0);

        // Card 1: PROGRAM MASTER (146 px)
        console_panel(ui, inner_w, 146.0, Some(ACCENT_CRIMSON), |ui| {
            let cw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(RichText::new("PROGRAM MASTER").monospace().size(9.0).strong().color(ACCENT_CRIMSON));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:+.1} dB", self.state.master_output_gain_db))
                            .monospace()
                            .size(9.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                });
            });
            ui.add_space(3.0);
            if console_horizontal_fader(ui, &mut self.state.master_output_gain_db, -48.0, 6.0, 0.0, cw, ACCENT_BLUE, locked) {
                self.config_dirty = true;
            }
            ui.add_space(4.0);

            // CUT | DIM | MONO | EMRG
            let bw = ((cw - 12.0) / 4.0).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if console_tactile_button_sized(ui, "CUT", self.state.monitor_muted, ACCENT_CRIMSON, locked, Vec2::new(bw, 21.0)).clicked() {
                    self.state.monitor_muted = !self.state.monitor_muted;
                    self.config_dirty = true;
                }
                if console_tactile_button_sized(ui, "DIM", self.state.dim_active, ACCENT_AMBER, locked, Vec2::new(bw, 21.0)).clicked() {
                    self.state.dim_active = !self.state.dim_active;
                    self.config_dirty = true;
                }
                if console_tactile_button_sized(ui, "MONO", self.state.mono_sum, ACCENT_BLUE, locked, Vec2::new(bw, 21.0)).clicked() {
                    self.state.mono_sum = !self.state.mono_sum;
                    self.config_dirty = true;
                }
                if console_tactile_button_sized(ui, "EMRG", self.state.emergency_mute, ACCENT_CRIMSON, false, Vec2::new(bw, 21.0)).clicked() {
                    self.state.emergency_mute = !self.state.emergency_mute;
                    self.config_dirty = true;
                }
            });
            ui.add_space(5.0);

            let l_rms = if self.running { self.meters.post_l_rms_db } else { -60.0 };
            let r_rms = if self.running { self.meters.post_r_rms_db } else { -60.0 };
            let l_pk = if self.running { self.meters.post_l_peak_db } else { -60.0 };
            let r_pk = if self.running { self.meters.post_r_peak_db } else { -60.0 };
            for (lbl, rms, pk) in [("L", l_rms, l_pk), ("R", r_rms, r_pk)] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lbl).monospace().size(8.5).color(TEXT_MUTED));
                    console_horizontal_led_meter(ui, rms, pk, cw - 62.0, 5.5, 16);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let s = if !self.running || rms <= -59.5 { "-inf".into() } else { format!("{rms:.1}") };
                        ui.label(RichText::new(s).monospace().size(8.5).color(TEXT_SECONDARY));
                    });
                });
                ui.add_space(2.0);
            }
            let lim_gr = if self.running { self.meters.limiter_gr_db } else { 0.0 };
            console_gr_bar(ui, "LIM GR", lim_gr, cw);
        });

        ui.add_space(5.0);

        // Card 2: EBU R128 LOUDNESS (74 px)
        console_panel(ui, inner_w, 74.0, Some(ACCENT_YELLOW), |ui| {
            let cw = ui.available_width();
            let hw = ((cw - 6.0) * 0.5).max(80.0);
            let fmt_lu = |v: f32| if self.running && v > -70.0 { format!("{v:.1}") } else { "-inf".into() };
            let tp = if self.running && self.telemetry.true_peak_dbtp > -80.0 {
                format!("{:.1} dBTP", self.telemetry.true_peak_dbtp)
            } else {
                "-inf".into()
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new("EBU R128").monospace().size(8.5).strong().color(ACCENT_YELLOW));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("TP {tp}")).monospace().size(8.5).color(ACCENT_TEAL));
                });
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                console_metric_well(ui, "MOM (M)", &fmt_lu(self.telemetry.momentary_lufs), "LU", TEXT_PRIMARY, hw, 34.0);
                console_metric_well(ui, "SHORT (S)", &fmt_lu(self.telemetry.short_term_lufs), "LU", ACCENT_YELLOW, hw, 34.0);
            });
        });

        ui.add_space(5.0);

        // Card 3: CONTROL ROOM MONITOR, TRIM & PFL CUE (`HKM-001`)
        console_panel(ui, inner_w, 134.0, Some(ACCENT_TEAL), |ui| {
            let cw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(RichText::new("MONITOR & PFL CUE").monospace().size(8.5).strong().color(ACCENT_TEAL));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let sip_lbl = if self.state.sip_mode_armed { "SIP!" } else { "PFL" };
                    let sip_col = if self.state.sip_mode_armed { ACCENT_CRIMSON } else { ACCENT_AMBER };
                    if console_tactile_button(ui, sip_lbl, self.state.sip_mode_armed, sip_col, locked)
                        .on_hover_text("Toggle between safe non-destructive PFL Cue (amber) and Solo-In-Place PA mode (crimson)")
                        .clicked()
                    {
                        self.state.sip_mode_armed = !self.state.sip_mode_armed;
                        self.config_dirty = true;
                    }
                });
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("MON").monospace().size(8.5).color(TEXT_MUTED));
                if console_horizontal_fader(ui, &mut self.state.monitor_gain_db, -48.0, 6.0, 0.0, cw - 78.0, ACCENT_TEAL, locked) {
                    self.config_dirty = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:+.0}dB", self.state.monitor_gain_db)).monospace().size(8.5).color(TEXT_PRIMARY));
                });
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("TRM").monospace().size(8.5).color(TEXT_MUTED));
                if console_horizontal_fader(ui, &mut self.state.input_trim_db, -24.0, 24.0, 0.0, cw - 78.0, ACCENT_BLUE_BRIGHT, locked) {
                    self.config_dirty = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:+.0}dB", self.state.input_trim_db)).monospace().size(8.5).color(TEXT_PRIMARY));
                });
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("CUE").monospace().size(8.5).color(if self.meters.cue_active { ACCENT_AMBER } else { TEXT_MUTED }));
                if console_horizontal_fader(ui, &mut self.state.cue_gain_db, -48.0, 12.0, 0.0, cw - 78.0, ACCENT_AMBER, locked) {
                    self.config_dirty = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:+.0}dB", self.state.cue_gain_db)).monospace().size(8.5).color(ACCENT_AMBER));
                });
            });
            ui.add_space(3.0);
            let cur_cue_lbl = self
                .state
                .cue_endpoint_id
                .as_deref()
                .and_then(|id| self.devices.iter().find(|d| d.id == id).map(|d| d.label.as_str()))
                .unwrap_or("Cue Bus (Meter Only)");
            egui::ComboBox::from_id_salt("hkm_cue_ep_cb")
                .selected_text(RichText::new(cur_cue_lbl).monospace().size(8.0))
                .width(cw)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(self.state.cue_endpoint_id.is_none(), "Cue Bus (Meter Only)").clicked() {
                        self.state.cue_endpoint_id = None;
                        self.config_dirty = true;
                    }
                    for d in self.devices.iter().filter(|d| d.direction == "render" && d.id != self.state.output_endpoint_id) {
                        let sel_d = self.state.cue_endpoint_id.as_deref() == Some(d.id.as_str());
                        if ui.selectable_label(sel_d, &d.label).clicked() {
                            self.state.cue_endpoint_id = Some(d.id.clone());
                            self.config_dirty = true;
                        }
                    }
                });
        });

        ui.add_space(5.0);

        // Card 4: SYSTEM INTERLOCKS (116 px)
        console_panel(ui, inner_w, 116.0, Some(ACCENT_BLUE), |ui| {
            ui.label(RichText::new("SYSTEM INTERLOCKS").monospace().size(8.5).strong().color(ACCENT_BLUE_BRIGHT));
            ui.add_space(4.0);

            let mut dsp_on = !self.state.dsp_bypassed;
            for (lbl, checked, col, kind) in [
                ("DSP Engine (64-bit)", dsp_on, ACCENT_BLUE, 0u8),
                ("Zero-Latency (0.0ms)", self.state.zero_latency_mode, ACCENT_EMERALD, 1u8),
                ("Source Isolation", self.state.isolation_enabled, ACCENT_TEAL, 2u8),
                ("True-Peak Limiter", self.state.limiter_enabled, ACCENT_CRIMSON, 3u8),
            ] {
                let mut val = checked;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lbl).size(9.5).color(TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_led_switch(ui, &mut val, col, locked) {
                            match kind {
                                0 => {
                                    dsp_on = val;
                                    self.state.dsp_bypassed = !dsp_on;
                                }
                                1 => self.state.zero_latency_mode = val,
                                2 => self.state.isolation_enabled = val,
                                _ => self.state.limiter_enabled = val,
                            }
                            self.config_dirty = true;
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });

        ui.add_space(5.0);

        // Card 5: SHOW MEMORY & ENGINE (68 px)
        console_panel(ui, inner_w, 68.0, Some(ACCENT_EMERALD), |ui| {
            let cw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} · {}k · {:.0}MB",
                        self.render_mode.to_uppercase(),
                        self.sample_rate / 1000,
                        self.ram_mb
                    ))
                    .monospace()
                    .size(8.5)
                    .color(ACCENT_TEAL),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(if self.running { "● LIVE" } else { "○ IDLE" })
                            .monospace()
                            .size(8.5)
                            .strong()
                            .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                    );
                });
            });
            ui.add_space(5.0);
            let bw = ((cw - 6.0) * 0.5).max(60.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if console_tactile_button_sized(ui, "STORE", false, ACCENT_EMERALD, false, Vec2::new(bw, 22.0)).clicked() {
                    match self.state.save_to_disk() {
                        Ok(()) => self.set_toast("Session stored to disk"),
                        Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                    }
                }
                if console_tactile_button_sized(ui, "RECALL", false, ACCENT_BLUE, locked, Vec2::new(bw, 22.0)).clicked() {
                    self.recall_session_live_safe();
                }
            });
        });
    }
}

impl Drop for HkmNativeConsoleApp {
    fn drop(&mut self) {
        let _ = self.state.save_to_disk();
        self.ctrl.shutdown();
    }
}

impl eframe::App for HkmNativeConsoleApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));

        // Interactive UI Zoom hotkeys (`Ctrl` + `+`/`=`/`-`/`0`)
        if !ctx.wants_keyboard_input() {
            let mut zoom_delta = 0.0_f32;
            let mut reset_zoom = false;
            ctx.input(|i| {
                if i.modifiers.command {
                    if i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals) {
                        zoom_delta += 0.10;
                    }
                    if i.key_pressed(egui::Key::Minus) {
                        zoom_delta -= 0.10;
                    }
                    if i.key_pressed(egui::Key::Num0) {
                        reset_zoom = true;
                    }
                }
            });
            if reset_zoom {
                self.state.ui_zoom = 1.0;
                let _ = self.state.save_to_disk();
                self.set_toast("UI Zoom: 100%");
            } else if zoom_delta.abs() > 1e-4 {
                self.state.ui_zoom = ((self.state.ui_zoom + zoom_delta) * 20.0).round() / 20.0;
                self.state.ui_zoom = self.state.ui_zoom.clamp(0.70, 1.50);
                let _ = self.state.save_to_disk();
                self.set_toast(format!("UI Zoom: {:.0}%", self.state.ui_zoom * 100.0));
            }
        }
        let active_zoom = if self.state.ui_zoom.is_finite() {
            self.state.ui_zoom.clamp(0.70, 1.50)
        } else {
            1.0
        };
        ctx.set_zoom_factor(active_zoom);

        self.drain_control_events();

        // Poll async room sweep result & auto-restore Exclusive mode if we paused it
        if let Some(rx) = self.cal_rx.as_ref() {
            if let Ok(res) = rx.try_recv() {
                self.cal.running = false;
                self.cal_rx = None;
                match res {
                    Ok(cal_res) => {
                        self.cal.status_msg = Some(format!(
                            "Sweep complete: ATM {:.2} ms ({:.2} m) | Conf {:.0}% | RMS {:.1} -> {:.1} dB",
                            cal_res.detected_delay_ms,
                            cal_res.detected_distance_m,
                            cal_res.confidence_pct,
                            cal_res.rms_error_before_db,
                            cal_res.rms_error_after_db
                        ));
                        self.cal.result = Some(cal_res);
                    }
                    Err(e) => {
                        self.cal.status_msg = Some(format!("Sweep failed: {e}"));
                    }
                }
                if self.resume_after_cal {
                    self.resume_after_cal = false;
                    self.start_engine();
                }
            }
        }

        if self.config_dirty && self.last_apply_at.elapsed() >= Duration::from_millis(16) {
            self.push_config_now();
        }

        if !minimized {
            self.poll_live_telemetry();
        }

        // -------------------------------------------------------------------
        // 1. TOP BROADCAST STATUS BAR (`46 px`)
        // -------------------------------------------------------------------
        let screen_w = ctx.screen_rect().width();
        let compact_topbar = screen_w < 1120.0;
        let mut menu_exit = false;
        egui::TopBottomPanel::top("hkm_console_topbar")
            .exact_height(46.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_BEZEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(if compact_topbar { 6 } else { 10 }, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = if compact_topbar { 4.0 } else { 7.0 };

                    console_brand_badge(ui);
                    if !compact_topbar {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(RichText::new("HKM AUDIO").monospace().size(11.5).strong().color(TEXT_PRIMARY));
                            ui.label(RichText::new("PRO BROADCAST").monospace().size(8.0).color(ACCENT_BLUE_BRIGHT));
                        });
                    } else {
                        ui.label(RichText::new("HKM").monospace().size(11.0).strong().color(TEXT_PRIMARY));
                    }
                    ui.separator();

                    ui.menu_button(RichText::new("File").size(10.5).color(TEXT_SECONDARY), |ui| {
                        if ui.button("Save Session").clicked() {
                            match self.state.save_to_disk() {
                                Ok(()) => self.set_toast("Session stored to disk"),
                                Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                            }
                            ui.close_menu();
                        }
                        if ui.button("Recall Session (Live-Safe)").clicked() {
                            self.recall_session_live_safe();
                            ui.close_menu();
                        }
                        if ui.add_enabled(!self.sel.locked, egui::Button::new("Reset Clean Unity")).clicked() {
                            self.state.reset_clean_unity();
                            self.config_dirty = true;
                            self.set_toast("Reset to clean unity gain");
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Exit").clicked() {
                            menu_exit = true;
                            ui.close_menu();
                        }
                    });
                    ui.menu_button(RichText::new("Audio").size(10.5).color(TEXT_SECONDARY), |ui| {
                        if ui.button(if self.running { "Stop Audio Engine" } else { "Engage Audio Engine" }).clicked() {
                            self.toggle_engine();
                            ui.close_menu();
                        }
                        if ui.checkbox(&mut self.state.zero_latency_mode, "Zero-Latency Mode (0.0 ms DSP)").changed() {
                            self.config_dirty = true;
                        }
                        if ui.checkbox(&mut self.state.isolation_enabled, "Desktop Source Isolation").changed() {
                            self.config_dirty = true;
                        }
                        if ui.checkbox(&mut self.state.exclusive_mode, "WASAPI Exclusive Mode").changed() {
                            self.config_dirty = true;
                        }
                        ui.separator();
                        if ui.button("Rescan Audio Devices").clicked() {
                            self.request_device_rescan();
                            ui.close_menu();
                        }
                    });
                    ui.menu_button(RichText::new("View").size(10.5).color(TEXT_SECONDARY), |ui| {
                        for tab in ConsoleTab::ALL {
                            if ui.selectable_label(self.tab == tab, tab.label()).clicked() {
                                self.tab = tab;
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut self.show_control_room, "Show Control Room Desk");
                        ui.separator();
                        ui.menu_button("UI Zoom / Scale", |ui| {
                            for (pct, z) in [
                                ("75% Mini-Fit", 0.75_f32),
                                ("85% Compact", 0.85),
                                ("100% Default", 1.00),
                                ("115% Large", 1.15),
                                ("125% Broadcast", 1.25),
                                ("140% Comfort", 1.40),
                                ("150% Max", 1.50),
                            ] {
                                let selected = (self.state.ui_zoom - z).abs() < 0.02;
                                if ui.selectable_label(selected, pct).clicked() {
                                    self.state.ui_zoom = z;
                                    let _ = self.state.save_to_disk();
                                    self.set_toast(format!("UI Zoom: {:.0}%", z * 100.0));
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    ui.menu_button(RichText::new("Tools").size(10.5).color(TEXT_SECONDARY), |ui| {
                        if ui.button("Broadcast Meter Bridge & Loudness").clicked() {
                            self.tab = ConsoleTab::Meters;
                            ui.close_menu();
                        }
                        if ui.button("Show & Snapshot Memories").clicked() {
                            self.tab = ConsoleTab::Shows;
                            ui.close_menu();
                        }
                        if ui.button("Room Auto-Calibration (ATM / TuneEQ / FIR)").clicked() {
                            self.tab = ConsoleTab::Routing;
                            self.sel.routing_subtab = 2;
                            ui.close_menu();
                        }
                        if ui.button("N x M Routing Matrix & Mix-Minus").clicked() {
                            self.tab = ConsoleTab::Routing;
                            self.sel.routing_subtab = 1;
                            ui.close_menu();
                        }
                        if ui.button("Broadcast Stream, WAV REC & OBS Remote").clicked() {
                            self.tab = ConsoleTab::Broadcast;
                            ui.close_menu();
                        }
                        if ui.button("Feedback Suppression (AFS Pro)").clicked() {
                            self.tab = ConsoleTab::Dsp;
                            self.sel.dsp_subtab = 4;
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Check for Updates...").clicked() {
                            self.updater.check_async();
                            self.show_update_modal = true;
                            ui.close_menu();
                        }
                        if ui.button(format!("About HKM Audio System v{CURRENT_VERSION}")).clicked() {
                            self.show_about_modal = true;
                            ui.close_menu();
                        }
                    });

                    ui.separator();

                    // Source Mode Selector
                    let mode_label = match self.state.source_mode.as_str() {
                        "live-mic" => "PA · Live Mic",
                        "pink-noise" => "PA · Pink Test",
                        _ => "PA · Desktop",
                    };
                    egui::ComboBox::from_id_salt("topbar_source_mode")
                        .selected_text(RichText::new(mode_label).monospace().size(9.5).color(TEXT_PRIMARY))
                        .width(114.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(self.state.source_mode == "desktop-audio", "PA · Desktop Audio").clicked() {
                                self.switch_source_mode("desktop-audio");
                            }
                            if ui.selectable_label(self.state.source_mode == "live-mic", "PA · Live Mic / Board").clicked() {
                                self.switch_source_mode("live-mic");
                            }
                            if ui.selectable_label(self.state.source_mode == "pink-noise", "PA · Pink Noise Test").clicked() {
                                self.switch_source_mode("pink-noise");
                            }
                        });

                    // Active Show / Quick Memory Stepper
                    let mem_count = self.state.memories.len();
                    if mem_count > 0 {
                        if console_tactile_button(ui, "<", false, ACCENT_BLUE, self.sel.locked).clicked() {
                            let cur = self.state.active_memory_idx.unwrap_or(0);
                            let prev = if cur == 0 { mem_count - 1 } else { cur - 1 };
                            let mem = self.state.memories[prev].clone();
                            self.state.recall_memory(&mem, &RecallScope::default());
                            self.state.active_memory_idx = Some(prev);
                            self.config_dirty = true;
                            self.set_toast(format!("Recalled M{:02}: {}", prev + 1, mem.name));
                        }
                        let cue_lbl = self
                            .state
                            .active_memory_idx
                            .and_then(|i| self.state.memories.get(i).map(|m| format!("M{:02} {}", i + 1, m.name)))
                            .unwrap_or_else(|| "LIVE".into());
                        if console_tactile_button(ui, &cue_lbl, false, ACCENT_TEAL, false).clicked() {
                            self.tab = ConsoleTab::Shows;
                        }
                        if console_tactile_button(ui, ">", false, ACCENT_BLUE, self.sel.locked).clicked() {
                            let next = self
                                .state
                                .active_memory_idx
                                .map(|i| (i + 1) % mem_count)
                                .unwrap_or(0);
                            let mem = self.state.memories[next].clone();
                            self.state.recall_memory(&mem, &RecallScope::default());
                            self.state.active_memory_idx = Some(next);
                            self.config_dirty = true;
                            self.set_toast(format!("Recalled M{:02}: {}", next + 1, mem.name));
                        }
                    }

                    // Right Controls & Global Broadcast Tallies
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        if console_tactile_button(ui, "CTRL", self.show_control_room, ACCENT_BLUE, false).clicked() {
                            self.show_control_room = !self.show_control_room;
                        }

                        // Compact UI Zoom Stepper (- | 100% | +)
                        if console_tactile_button(ui, "+", false, ACCENT_TEAL, false).clicked() {
                            self.state.ui_zoom = (self.state.ui_zoom + 0.10).clamp(0.70, 1.50);
                            let _ = self.state.save_to_disk();
                            self.set_toast(format!("UI Zoom: {:.0}%", self.state.ui_zoom * 100.0));
                        }
                        let zoom_lbl = format!("{:.0}%", self.state.ui_zoom * 100.0);
                        let zoom_custom = (self.state.ui_zoom - 1.0).abs() > 0.02;
                        if console_tactile_button(ui, &zoom_lbl, zoom_custom, ACCENT_TEAL, false).clicked() {
                            self.state.ui_zoom = 1.0;
                            let _ = self.state.save_to_disk();
                            self.set_toast("UI Zoom: 100%");
                        }
                        if console_tactile_button(ui, "-", false, ACCENT_TEAL, false).clicked() {
                            self.state.ui_zoom = (self.state.ui_zoom - 0.10).clamp(0.70, 1.50);
                            let _ = self.state.save_to_disk();
                            self.set_toast(format!("UI Zoom: {:.0}%", self.state.ui_zoom * 100.0));
                        }

                        // Auto-Update Pill
                        let upd_status = self.updater.status();
                        let (upd_lbl, upd_act, upd_col) = match &upd_status {
                            UpdateStatus::Checking => ("SCAN".to_string(), false, ACCENT_TEAL),
                            UpdateStatus::Available(info) => (format!("UP v{}", info.version), true, ACCENT_BLUE_BRIGHT),
                            UpdateStatus::Downloading { progress, .. } => (format!("DL {:.0}%", progress * 100.0), true, ACCENT_AMBER),
                            UpdateStatus::ReadyToInstall { version, .. } => (format!("INST v{version}"), true, ACCENT_EMERALD),
                            UpdateStatus::UpToDate => (format!("v{CURRENT_VERSION}"), false, ACCENT_EMERALD),
                            _ => (format!("v{CURRENT_VERSION}"), false, TEXT_MUTED),
                        };
                        if console_tactile_button(ui, &upd_lbl, upd_act, upd_col, false).clicked() {
                            if !matches!(upd_status, UpdateStatus::Available(_) | UpdateStatus::Downloading { .. } | UpdateStatus::ReadyToInstall { .. }) {
                                self.updater.check_async();
                            }
                            self.show_update_modal = true;
                        }

                        // Primary ON AIR / ENGAGE CTA
                        let (pwr_lbl, pwr_col) = if self.running {
                            ("ON AIR · STOP", ACCENT_CRIMSON)
                        } else {
                            ("ENGAGE AUDIO", ACCENT_EMERALD)
                        };
                        if console_tactile_button(ui, pwr_lbl, true, pwr_col, false).clicked() {
                            self.toggle_engine();
                        }

                        // Global Talkback Dim, Alignment Tone & AFS Feedback Suppressor Tallies
                        if console_tactile_button(ui, "TB", self.state.talkback_active, ACCENT_AMBER, self.sel.locked).clicked() {
                            self.state.talkback_active = !self.state.talkback_active;
                            self.config_dirty = true;
                        }
                        if console_tactile_button(ui, "TONE", self.state.test_tone_enabled, ACCENT_AMBER, self.sel.locked).clicked() {
                            self.state.test_tone_enabled = !self.state.test_tone_enabled;
                            self.config_dirty = true;
                        }
                        let afs_tot = self.telemetry.afs.active_fixed + self.telemetry.afs.active_live;
                        let (afs_lbl, afs_act, afs_col) = if let Some(rhz) = self.telemetry.feedback_risk.frequency_hz.filter(|_| self.telemetry.feedback_risk.detected && self.running) {
                            let ft = if rhz >= 1000.0 { format!("{:.1}k", rhz / 1000.0) } else { format!("{:.0}", rhz) };
                            (format!("RING {ft}"), true, ACCENT_CRIMSON)
                        } else if self.state.afs.ring_out_mode {
                            (format!("RING-OUT {afs_tot}"), true, ACCENT_CRIMSON)
                        } else if self.state.afs.enabled && !self.state.afs.bypass {
                            (format!("AFS {afs_tot}/24"), true, ACCENT_EMERALD)
                        } else {
                            ("AFS OFF".to_string(), false, TEXT_MUTED)
                        };
                        if console_tactile_button(ui, &afs_lbl, afs_act, afs_col, false).clicked() {
                            self.tab = ConsoleTab::Dsp;
                            self.sel.dsp_subtab = 4;
                        }
                        let rec_snap = self.engine.recorder_status();
                        let (rec_lbl, rec_act, rec_col) = if rec_snap.active {
                            let ts = rec_snap.elapsed_sec.max(0.0) as u64;
                            (
                                format!("{} {:02}:{:02}", if rec_snap.paused { "PAUSE" } else { "● REC" }, ts / 60, ts % 60),
                                true,
                                if rec_snap.paused { ACCENT_AMBER } else { ACCENT_CRIMSON },
                            )
                        } else {
                            ("● REC".to_string(), false, TEXT_MUTED)
                        };
                        if console_tactile_button(ui, &rec_lbl, rec_act, rec_col, false).clicked() {
                            self.tab = ConsoleTab::Broadcast;
                        }
                        let obs_top = self.obs_client.snapshot();
                        let (obs_lbl, obs_act, obs_col) = if obs_top.streaming {
                            ("OBS LIVE".to_string(), true, ACCENT_CRIMSON)
                        } else if obs_top.connected {
                            ("OBS LINK".to_string(), true, ACCENT_EMERALD)
                        } else {
                            ("OBS".to_string(), false, TEXT_MUTED)
                        };
                        if console_tactile_button(ui, &obs_lbl, obs_act, obs_col, false).clicked() {
                            self.tab = ConsoleTab::Broadcast;
                        }
                        let any_pfl = self.state.channels.iter().any(|c| c.solo)
                            || self.state.mix_buses.iter().any(|b| b.solo);
                        if any_pfl
                            && console_tactile_button(
                                ui,
                                if self.state.sip_mode_armed { "SIP CLR!" } else { "PFL CLR" },
                                true,
                                if self.state.sip_mode_armed { ACCENT_CRIMSON } else { ACCENT_AMBER },
                                self.sel.locked,
                            )
                            .clicked()
                        {
                            for c in &mut self.state.channels {
                                c.solo = false;
                            }
                            for b in &mut self.state.mix_buses {
                                b.solo = false;
                            }
                            self.config_dirty = true;
                        }
                        if self.state.sip_mode_armed {
                            ui.label(RichText::new("SIP ARMED").monospace().size(8.5).strong().color(ACCENT_CRIMSON));
                        }

                        // Recessed OLED Telemetry Strip (or active Toast)
                        egui::Frame::new()
                            .fill(BG_OLED_WELL)
                            .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                if let Some((toast, _)) = &self.status_toast {
                                    ui.label(RichText::new(format!("● {toast}")).monospace().size(9.0).color(ACCENT_EMERALD));
                                } else {
                                    // LAT-6: engine-reported algorithmic path latency
                                    // (render period + 5 ms rail lookahead), not a guess.
                                    let lat = if self.running {
                                        format!("{:.1}ms", self.engine_dsp_ms)
                                    } else {
                                        "0.0ms".to_string()
                                    };
                                    let lufs = if self.running && self.telemetry.short_term_lufs > -85.0 {
                                        format!("{:.1}LU", self.telemetry.short_term_lufs)
                                    } else {
                                        "--LU".into()
                                    };
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}k {} {}",
                                            if self.running { "● LOCK" } else { "○ STBY" },
                                            self.sample_rate / 1000,
                                            lat,
                                            lufs
                                        ))
                                        .monospace()
                                        .size(9.0)
                                        .color(if self.running { ACCENT_TEAL } else { TEXT_MUTED }),
                                    );
                                }
                            });
                    });
                });
            });

        if menu_exit {
            self.stop_engine();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // -------------------------------------------------------------------
        // 2. BOTTOM BROADCAST TELEMETRY FOOTER (`24 px`)
        // -------------------------------------------------------------------
        egui::TopBottomPanel::bottom("hkm_console_footer")
            .exact_height(24.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_BEZEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let active_in = self.state.channels.iter().filter(|c| !c.mute).count();
                    let routed_out = self
                        .state
                        .zones
                        .iter()
                        .filter(|z| z.routed_enabled || z.hardware_output_id == self.state.output_endpoint_id)
                        .count();
                    ui.label(
                        RichText::new(format!(
                            "PATHS: {active_in}/{} IN · {routed_out}/{} SPK",
                            self.state.channels.len(),
                            self.state.zones.len()
                        ))
                        .monospace()
                        .size(8.5)
                        .color(TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(format!(
                            "CB: {}/{}/{} us",
                            self.diag.avg_exec_us, self.diag.p99_exec_us, self.diag.max_exec_us
                        ))
                        .monospace()
                        .size(8.5)
                        .color(ACCENT_TEAL),
                    );
                    let healthy = self.diag.deadline_misses == 0 && self.diag.clip_samples == 0;
                    ui.label(
                        RichText::new(format!(
                            "{} DROPS · {} CLIPS",
                            self.diag.deadline_misses, self.diag.clip_samples
                        ))
                        .monospace()
                        .size(8.5)
                        .color(if healthy { ACCENT_EMERALD } else { ACCENT_CRIMSON }),
                    );
                    if self.state.emergency_mute {
                        ui.label(RichText::new("EMRG MUTE").monospace().size(8.5).strong().color(ACCENT_CRIMSON));
                    }
                    if self.state.talkback_active {
                        ui.label(RichText::new("TB DIM").monospace().size(8.5).strong().color(ACCENT_AMBER));
                    }
                    if self.running && self.telemetry.gate_closed {
                        ui.label(RichText::new("GATE SHUT").monospace().size(8.5).strong().color(ACCENT_AMBER));
                    }
                    if self.running && self.telemetry.standby_closed {
                        ui.label(RichText::new("STBY MUTE").monospace().size(8.5).strong().color(ACCENT_AMBER));
                    }
                    if self.state.test_tone_enabled {
                        ui.label(RichText::new("TONE ON").monospace().size(8.5).strong().color(ACCENT_AMBER));
                    }
                    if screen_w >= 960.0 {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("CTRL +/-: ZOOM  |  DRAG / CTRL+WHEEL: ADJUST  |  SHIFT: FINE  |  DBL-CLICK: UNITY")
                                    .monospace()
                                    .size(8.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                    }
                });
            });

        // -------------------------------------------------------------------
        // 3. LEFT CONSOLE BEZEL NAVIGATION SPINE (`84 px` grouped, vertical scroll on compact screens)
        // -------------------------------------------------------------------
        let mut open_cal_shortcut = false;
        egui::SidePanel::left("hkm_console_nav_spine")
            .exact_width(84.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(BG_BEZEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
                    .inner_margin(egui::Margin::symmetric(5, 4)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("hkm_nav_spine_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        console_nav_spine(ui, &mut self.tab, &mut open_cal_shortcut, &mut self.sel.locked);
                    });
            });
        if open_cal_shortcut {
            self.tab = ConsoleTab::Routing;
            self.sel.routing_subtab = 2;
        }

        // -------------------------------------------------------------------
        // 4. RIGHT PERSISTENT `CONTROL ROOM DESK` (responsive width, always scrollable)
        // -------------------------------------------------------------------
        if self.show_control_room {
            let desk_w = if screen_w < 1120.0 { 228.0 } else { 256.0 };
            egui::SidePanel::right("hkm_console_control_room")
                .exact_width(desk_w)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(BG_BEZEL)
                        .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
                        .inner_margin(egui::Margin::same(8)),
                )
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("hkm_ctrl_room_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.render_control_room_sidebar(ui);
                        });
                });
        }

        // -------------------------------------------------------------------
        // 5. CENTER WORKSPACE (Fixed-Viewport at 100%, Smooth Scroll When Zoomed)
        // -------------------------------------------------------------------
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_CHASSIS)
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                let mut rescan = false;
                let mut save_now = false;
                let mut trigger_sweep = false;
                let mut start_rec = false;
                let mut toggle_pause_rec = false;
                let mut stop_rec = false;
                let mut open_rec_folder = false;
                let mut install_obs_plugin = false;
                let mut navigate_to: Option<ConsoleTab> = None;
                let mut toast_out: Option<String> = None;
                let rec_status_snap = self.engine.recorder_status();
                let obs_status_snap = self.obs_client.snapshot();
                let obs_bridge_snap = self.engine.obs_bridge_status();
                if self.obs_plugin_checked_at.elapsed() >= Duration::from_secs(3) {
                    self.obs_plugin_status = obs_plugin::inspect_status();
                    self.obs_plugin_checked_at = Instant::now();
                }

                let avail_size = ui.available_size();

                let mut changed = false;
                let mut render_body = |ui: &mut egui::Ui| {
                    if self.engine.is_fault_latched() {
                        egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(230, 57, 70, 52))
                            .stroke(Stroke::new(1.5_f32, ACCENT_CRIMSON))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("● AUDIO FAULT LATCHED: Output muted safely after DSP unwind recovery")
                                            .monospace()
                                            .size(9.5)
                                            .strong()
                                            .color(ACCENT_CRIMSON),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if console_tactile_button(ui, "RE-ARM ENGINE", true, ACCENT_EMERALD, false).clicked() {
                                            self.engine.rearm_fault();
                                            self.last_error = None;
                                        }
                                    });
                                });
                            });
                        ui.add_space(5.0);
                    }
                    if let Some(err) = self.last_error.clone() {
                        egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(230, 57, 70, 28))
                            .stroke(Stroke::new(1.0_f32, ACCENT_CRIMSON))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("AUDIO NOTICE: {err}"))
                                            .monospace()
                                            .size(9.5)
                                            .color(ACCENT_CRIMSON),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if console_tactile_button(ui, "DISMISS", false, ACCENT_CRIMSON, false).clicked() {
                                            self.last_error = None;
                                        }
                                    });
                                });
                            });
                        ui.add_space(5.0);
                    }
                    // Amber operator notices — EXPECTED operational states
                    // (NOT errors): e.g. a parked input waiting for its card's
                    // single HDAudio recording bus (Xonar DGX class).
                    if let Some(notice) = self.last_notice.clone() {
                        egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(255, 180, 40, 22))
                            .stroke(Stroke::new(1.0_f32, ACCENT_AMBER))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("AUDIO INFO: {notice}"))
                                            .monospace()
                                            .size(9.5)
                                            .color(ACCENT_AMBER),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if console_tactile_button(ui, "DISMISS", false, ACCENT_AMBER, false).clicked() {
                                            self.last_notice = None;
                                        }
                                    });
                                });
                            });
                        ui.add_space(5.0);
                    }

                    changed = match self.tab {
                        ConsoleTab::Overview => {
                            let a = render_overview_dashboard(
                                ui,
                                &mut self.state,
                                self.sel.locked,
                                &self.meters,
                                &self.telemetry,
                                &self.diag,
                                &self.hist,
                                self.ram_mb,
                                self.running,
                                &self.render_mode,
                                self.sample_rate,
                                self.engine_dsp_ms,
                            );
                            if a.save_now {
                                save_now = true;
                            }
                            if a.reset_unity {
                                self.state.reset_clean_unity();
                                toast_out = Some("Reset to clean unity gain".into());
                            }
                            if let Some(ch_i) = a.open_channel {
                                self.sel.selected_channel = ch_i;
                                self.sel.inputs_subtab = 1;
                                navigate_to = Some(ConsoleTab::Inputs);
                            }
                            if a.open_calibration {
                                self.sel.routing_subtab = 2;
                                navigate_to = Some(ConsoleTab::Routing);
                            }
                            if let Some(t) = a.navigate_to {
                                navigate_to = Some(t);
                            }
                            a.changed || a.reset_unity
                        }
                        ConsoleTab::Meters => render_meters_dashboard(
                            ui,
                            &mut self.state,
                            &self.meters,
                            &self.telemetry,
                            &self.hist,
                            self.running,
                        ),
                        ConsoleTab::Inputs => render_workspace_inputs(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &self.meters,
                            self.running,
                            self.sample_rate,
                        ),
                        ConsoleTab::Dsp => render_workspace_dsp(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &self.meters,
                            &self.telemetry,
                            &self.spectrum,
                            self.running,
                            self.sample_rate,
                            &mut navigate_to,
                        ),
                        ConsoleTab::OutputEq => render_workspace_output_eq(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &self.spectrum,
                            self.sample_rate,
                        ),
                        ConsoleTab::Crossover => render_workspace_crossover(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &self.spectrum,
                            self.sample_rate,
                        ),
                        ConsoleTab::Outputs => render_workspace_outputs(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &self.meters,
                            self.running,
                            &mut navigate_to,
                        ),
                        ConsoleTab::Routing => render_workspace_routing(
                            ui,
                            &mut self.state,
                            &mut self.sel,
                            &mut self.cal,
                            &self.devices,
                            &self.meters,
                            &self.diag,
                            self.ram_mb,
                            self.running,
                            &self.render_mode,
                            self.sample_rate,
                            self.engine_dsp_ms,
                            &mut rescan,
                            &mut save_now,
                            &mut trigger_sweep,
                            &mut navigate_to,
                            &mut toast_out,
                        ),
                        ConsoleTab::Broadcast => render_workspace_broadcast(
                            ui,
                            &mut self.state,
                            &self.devices,
                            &self.meters,
                            self.running,
                            self.sel.locked,
                            BroadcastUiCtx {
                                rec_status: &rec_status_snap,
                                obs_status: &obs_status_snap,
                                obs_client: &self.obs_client,
                                obs_bridge: &obs_bridge_snap,
                                obs_plugin: &self.obs_plugin_status,
                                install_obs_plugin: &mut install_obs_plugin,
                                start_rec: &mut start_rec,
                                toggle_pause_rec: &mut toggle_pause_rec,
                                stop_rec: &mut stop_rec,
                                open_rec_folder: &mut open_rec_folder,
                            },
                            &mut toast_out,
                        ),
                        ConsoleTab::Shows => render_shows_dashboard(
                            ui,
                            &mut self.state,
                            self.sel.locked,
                            &mut self.sel.new_memory_name,
                            &mut self.sel.recall_scope,
                            &mut self.sel.undo_memory,
                            &mut save_now,
                            &mut toast_out,
                        ),
                    };
                };

                egui::ScrollArea::both()
                    .id_salt("hkm_center_workspace_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(avail_size.x.max(660.0));
                        ui.set_min_height(avail_size.y.max(400.0));
                        render_body(ui);
                    });

                if let Some(target) = navigate_to {
                    self.tab = target;
                }
                if changed {
                    self.config_dirty = true;
                }
                if rescan {
                    self.request_device_rescan();
                }
                if save_now {
                    match self.state.save_to_disk() {
                        Ok(()) => self.set_toast("Session stored to disk"),
                        Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                    }
                }
                if trigger_sweep {
                    self.launch_room_sweep();
                }
                if start_rec {
                    match self.engine.start_recording(
                        std::path::Path::new(&self.state.record_dir),
                        self.state.record_format,
                        self.state.record_source,
                    ) {
                        Ok(path) => {
                            if self.state.link_rec_with_obs && obs_status_snap.connected {
                                self.obs_client.set_recording(true);
                            }
                            let _ = self.state.save_to_disk();
                            self.set_toast(format!("Recording started: {path}"));
                        }
                        Err(e) => self.set_toast(e),
                    }
                }
                if toggle_pause_rec {
                    let next_pause = !rec_status_snap.paused;
                    self.engine.set_recording_paused(next_pause);
                    self.set_toast(if next_pause { "Recording paused" } else { "Recording resumed" });
                }
                if stop_rec {
                    match self.engine.stop_recording() {
                        Ok(st) => {
                            if self.state.link_rec_with_obs && obs_status_snap.connected {
                                self.obs_client.set_recording(false);
                            }
                            let fmt_tag = if st.format.is_flac() { "FLAC" } else { "WAV" };
                            self.set_toast(format!(
                                "Saved {fmt_tag} ({:.2} MB, {} drops): {}",
                                st.bytes_written as f64 / (1024.0 * 1024.0),
                                st.dropped_frames,
                                st.file_path
                            ));
                        }
                        Err(e) => self.set_toast(e),
                    }
                }
                if install_obs_plugin {
                    match obs_plugin::install_plugin() {
                        Ok(dst) => {
                            self.obs_plugin_status = obs_plugin::inspect_status();
                            self.obs_plugin_checked_at = Instant::now();
                            self.set_toast(format!(
                                "Installed OBS Source Plugin ({}). In OBS click Sources -> '+' -> 'HKM Audio Console (Broadcast Bus)'.",
                                dst.display()
                            ));
                        }
                        Err(e) => self.set_toast(e),
                    }
                }
                if open_rec_folder {
                    let dir = std::path::PathBuf::from(&self.state.record_dir);
                    let _ = std::fs::create_dir_all(&dir);
                    #[cfg(windows)]
                    {
                        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                    }
                }
                if let Some(t) = toast_out {
                    self.set_toast(t);
                }
            });

        // Auto-Update Modal (Signed Ed25519 Auto-Updater)
        if self.show_update_modal {
            let mut open = self.show_update_modal;
            let status = self.updater.status();
            let mut trigger_exit = false;
            egui::Window::new("HKM Audio System — Software Updater")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .fixed_size([440.0, 220.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("Installed Version: v{CURRENT_VERSION} (Pure Native 64-Bit)"))
                            .monospace()
                            .size(11.0)
                            .color(ACCENT_TEAL),
                    );
                    ui.add_space(6.0);
                    match status {
                        UpdateStatus::Checking => {
                            ui.label(RichText::new("Scanning GitHub Releases for signed updates...").color(TEXT_PRIMARY));
                        }
                        UpdateStatus::UpToDate | UpdateStatus::Idle => {
                            ui.label(RichText::new("● HKM Audio System is up to date.").strong().color(ACCENT_EMERALD));
                            ui.add_space(8.0);
                            if console_tactile_button(ui, "SCAN AGAIN", false, ACCENT_TEAL, false).clicked() {
                                self.updater.check_async();
                            }
                        }
                        UpdateStatus::Available(info) => {
                            ui.label(
                                RichText::new(format!("New signed release available: v{}", info.version))
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT_BLUE_BRIGHT),
                            );
                            if let Some(d) = &info.pub_date {
                                ui.label(RichText::new(format!("Published: {d}")).size(10.0).color(TEXT_MUTED));
                            }
                            ui.add_space(6.0);
                            if !info.notes.trim().is_empty() {
                                let preview: String = info.notes.chars().take(220).collect();
                                ui.label(RichText::new(preview).size(10.0).color(TEXT_PRIMARY));
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if console_tactile_button(ui, "DOWNLOAD & VERIFY (Ed25519)", true, ACCENT_BLUE, false).clicked() {
                                    self.updater.download_and_verify_async(info.clone());
                                }
                                if console_tactile_button(ui, "LATER", false, TEXT_MUTED, false).clicked() {
                                    self.show_update_modal = false;
                                }
                            });
                        }
                        UpdateStatus::Downloading { version, progress } => {
                            ui.label(RichText::new(format!("Downloading & verifying v{version}...")).color(ACCENT_AMBER));
                            ui.add(egui::ProgressBar::new(progress).show_percentage());
                        }
                        UpdateStatus::ReadyToInstall { version, installer_path } => {
                            ui.label(
                                RichText::new(format!("OK: v{version} signature verified (Minisign Ed25519)"))
                                    .strong()
                                    .color(ACCENT_EMERALD),
                            );
                            ui.add_space(8.0);
                            if console_tactile_button(ui, "INSTALL UPDATE & RESTART", true, ACCENT_EMERALD, false).clicked() {
                                match AutoUpdater::launch_installer(&installer_path) {
                                    Ok(()) => trigger_exit = true,
                                    Err(e) => self.last_error = Some(e),
                                }
                            }
                        }
                        UpdateStatus::Error(err) => {
                            ui.label(RichText::new(err).size(10.5).color(ACCENT_CRIMSON));
                            ui.add_space(8.0);
                            if console_tactile_button(ui, "RETRY SCAN", false, ACCENT_TEAL, false).clicked() {
                                self.updater.check_async();
                            }
                        }
                    }
                });
            if !open {
                self.show_update_modal = false;
            }
            if trigger_exit {
                self.stop_engine();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        if self.show_about_modal {
            let mut open = self.show_about_modal;
            egui::Window::new("About HKM Audio System v2.0")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .fixed_size([420.0, 195.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("HKM Audio System v{CURRENT_VERSION} — Broadcast Console"))
                            .size(14.5)
                            .strong()
                            .color(ACCENT_BLUE_BRIGHT),
                    );
                    ui.label(
                        RichText::new("Pure Native 64-Bit Rust GPU Pro-Broadcast Audio Console")
                            .monospace()
                            .size(10.0)
                            .color(ACCENT_TEAL),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "• Exact 0.00 ms Out-Of-The-Box DSP Algorithmic Latency\n\
                             • VCA Master Groups, Mix-Minus (N-1), EBU R128 Meter Bridge & Show Memories\n\
                             • 6-48 dB/oct Crossover, All-Pass Phase, Linear-Phase FIR & ATM/TuneEQ\n\
                             • Cryptographic Ed25519 Signed Auto-Updater (Zero WebView2)",
                        )
                        .size(10.5)
                        .color(TEXT_PRIMARY),
                    );
                });
            if !open {
                self.show_about_modal = false;
            }
        }

        // Zero-heat adaptive repaint scheduler
        let updater_busy = matches!(
            self.updater.status(),
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        );
        if !minimized && (self.running || updater_busy || self.ctrl_busy || self.cal.running) {
            let is_silent = self.meters.pre_rms_db <= -90.0 && self.meters.post_rms_db <= -90.0;
            let delay = if self.ctrl_busy || self.cal.running {
                Duration::from_millis(40)
            } else if !self.running {
                Duration::from_millis(200)
            } else if is_silent {
                Duration::from_millis(250)
            } else {
                Duration::from_millis(33)
            };
            ctx.request_repaint_after(delay);
        }
    }
}

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../icons/128x128.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes.as_slice()));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in buf[..info.buffer_size()].chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        _ => return None,
    };
    Some(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    })
}

fn main() -> eframe::Result<()> {
    // FMA is the shipped CPU baseline (see .cargo/config.toml and
    // docs/PERFORMANCE.md): fail with a plain-language error on pre-2013
    // CPUs instead of dying on an illegal instruction mid-session.
    #[cfg(target_arch = "x86_64")]
    {
        let ok = std::arch::is_x86_feature_detected!("fma");
        if !ok {
            let msg = "HKM Audio System requires a CPU with FMA support \
                       (Intel Haswell 2013+ / AMD Excavator 2015+). This CPU \
                       does not provide it, so the DSP engine cannot run here.";
            eprintln!("{msg}");
            #[cfg(target_os = "windows")]
            {
                use windows::core::PCWSTR;
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
                };
                fn wide(s: &str) -> Vec<u16> {
                    s.encode_utf16().chain(std::iter::once(0)).collect()
                }
                let text = wide("HKM Audio System requires a CPU with FMA support \
                                 (Intel Haswell 2013+ / AMD Excavator 2015+). \
                                 This CPU cannot run it.");
                let title = wide("HKM Audio System — unsupported CPU");
                // SAFETY: plain Win32 message-box call with valid wide-string
                // pointers of the exact expected lifetime (both outlive the call).
                unsafe {
                    let _ = MessageBoxW(
                        HWND::default(),
                        PCWSTR(text.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
                    );
                }
            }
            std::process::exit(0x10);
        }
    }

    win_rt::install_crash_hook();
    if !win_rt::acquire_single_instance_or_focus() {
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("HKM Audio System v2.0 — Broadcast Master Audio Console")
        .with_inner_size([1280.0, 760.0])
        .with_min_inner_size([840.0, 520.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "HKM Audio System v2.0",
        options,
        Box::new(|cc| Ok(Box::new(HkmNativeConsoleApp::new(cc)))),
    )
}
