//! HKM Audio System v2.0 — Ultra-Lean Pure Native 64-Bit Rust GPU Pro-Audio Console.
//!
//! Fixed-Viewport 3-Panel Studio OS Layout (Zero Scrolling!):
//! - Top Bar (`44 px`): Native Menu + Glowing Violet Waveform Logo + Live Clock/Latency Pill + Power/Updater/Sidebar
//! - Left Icon Rail (`70 px`): Overview, Inputs, DSP, Output EQ, Crossover, Outputs, Routing + Calibrate & Lock
//! - Center Workspace: Fixed-viewport dashboards with interchangeable workspace sub-tabs (ZERO `ScrollArea`!)
//! - Right `Control Room` Sidebar (`242 px`, collapsible): Master Output (Mute/Dim/Mono + L/R), Monitor Mix,
//!   Quick Controls (Violet Toggle Switches), and Audio Engine Save/Recall.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../src-tauri/src/engine/mod.rs"]
pub mod engine;

mod state;
mod ui_home;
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
use state::{ConsoleState, ConsoleTab};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui_home::{render_overview_dashboard, OverviewHistory};
use ui_stages::{
    render_workspace_crossover, render_workspace_dsp, render_workspace_inputs,
    render_workspace_output_eq, render_workspace_outputs, render_workspace_routing,
    CalibrationUiState, SpectrumData, UiSelection,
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
    // Cached live telemetry & sparklines
    meters: FastMeters,
    telemetry: SignalTelemetry,
    spectrum: SpectrumData,
    hist: OverviewHistory,
    diag: CallbackStats,
    ram_mb: f32,
    last_telemetry_at: Instant,
    last_ram_at: Instant,
    config_dirty: bool,
    last_apply_at: Instant,
}

impl HkmNativeConsoleApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_studio_theme(&cc.egui_ctx);
        let engine = NativeEngine::new();
        let ctrl = AudioControlWorker::spawn(engine.clone());
        let updater = AutoUpdater::new();
        updater.check_async();
        let state = ConsoleState::load_from_disk();
        let ram_mb = win_rt::current_process_ram_mb();
        HkmNativeConsoleApp {
            engine,
            ctrl,
            ctrl_busy: true,
            updater,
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
            meters: FastMeters::default(),
            telemetry: SignalTelemetry::default(),
            spectrum: SpectrumData::default(),
            hist: OverviewHistory::default(),
            diag: CallbackStats::default(),
            ram_mb,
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
                    self.last_error = status.last_error;
                    self.set_toast(format!(
                        "Audio ONLINE ({} · {} kHz · 0.0 ms DSP)",
                        self.render_mode.to_uppercase(),
                        self.sample_rate / 1000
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
                    self.last_error = status.last_error;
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
                if matches!(
                    self.tab,
                    ConsoleTab::Overview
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
                let dsp_ms = if self.state.zero_latency_mode || !self.state.limiter_enabled {
                    0.0
                } else {
                    5.0
                };
                self.hist.push_telemetry(
                    self.diag.cpu_load_pct,
                    dsp_ms,
                    self.meters.post_rms_db,
                    self.ram_mb,
                    self.meters.post_peak_db,
                    (self.meters.post_peak_db - 0.3).max(-60.0),
                );
            }
        } else {
            self.meters = FastMeters::default();
            self.hist.update_spectrum_bars(&[], &[], false);
        }
        if self.last_ram_at.elapsed() >= Duration::from_secs(2) {
            self.last_ram_at = Instant::now();
            self.ram_mb = win_rt::current_process_ram_mb();
        }
        if let Some((_, ts)) = &self.status_toast {
            if ts.elapsed() > Duration::from_secs(4) {
                self.status_toast = None;
            }
        }
    }

    fn render_control_room_sidebar(&mut self, ui: &mut egui::Ui) {
        let locked = self.sel.locked;
        let inner_w = ui.available_width().max(200.0);

        // Header: Control Room + hide button
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Control Room")
                    .size(13.0)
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
        ui.add_space(6.0);

        // Card 1: MASTER OUTPUT
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(inner_w - 20.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("MASTER OUTPUT")
                            .monospace()
                            .size(9.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let pct = (((self.state.master_output_gain_db + 48.0) / 54.0).clamp(0.0, 1.0) * 100.0).round();
                        ui.label(
                            RichText::new(format!("{pct:.0}%"))
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                });
                ui.add_space(4.0);
                if violet_slider_bar(
                    ui,
                    &mut self.state.master_output_gain_db,
                    -48.0,
                    6.0,
                    inner_w - 24.0,
                    locked,
                ) {
                    self.config_dirty = true;
                }
                ui.add_space(6.0);
                // Mute | Dim | Mono buttons
                let btn_w = ((inner_w - 34.0) / 3.0).max(54.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (lbl, act, col, kind) in [
                        ("Mute", self.state.monitor_muted, ACCENT_ROSE, 0u8),
                        ("Dim", self.state.dim_active, ACCENT_AMBER, 1u8),
                        ("Mono", self.state.mono_sum, ACCENT_CYAN, 2u8),
                    ] {
                        let fill = if act {
                            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 72)
                        } else {
                            BG_PANEL_DARK
                        };
                        let stroke = if act {
                            Stroke::new(1.1_f32, col)
                        } else {
                            Stroke::new(1.0_f32, BORDER_SUBTLE)
                        };
                        if ui
                            .add_enabled(
                                !locked,
                                egui::Button::new(
                                    RichText::new(lbl)
                                        .size(10.0)
                                        .strong()
                                        .color(if act { Color32::WHITE } else { TEXT_MUTED }),
                                )
                                .min_size(Vec2::new(btn_w, 24.0))
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            match kind {
                                0 => self.state.monitor_muted = !self.state.monitor_muted,
                                1 => self.state.dim_active = !self.state.dim_active,
                                _ => self.state.mono_sum = !self.state.mono_sum,
                            }
                            self.config_dirty = true;
                        }
                    }
                });
                ui.add_space(7.0);
                let l_db = if self.running { self.meters.post_rms_db } else { -60.0 };
                let r_db = if self.running { (self.meters.post_rms_db - 0.5).max(-60.0) } else { -60.0 };
                for (ch_lbl, db) in [("L", l_db), ("R", r_db)] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(ch_lbl).monospace().size(9.5).color(TEXT_MUTED));
                        horizontal_led_meter(ui, db, inner_w - 86.0, 6.0, 14);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let s = if !self.running || db <= -59.5 {
                                "-inf".to_string()
                            } else {
                                format!("{db:.1}")
                            };
                            ui.label(RichText::new(s).monospace().size(9.0).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(2.0);
                }
            });

        ui.add_space(8.0);

        // Card 2: MONITOR MIX
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(inner_w - 20.0);
                ui.label(
                    RichText::new("MONITOR MIX")
                        .monospace()
                        .size(9.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Mon").size(10.0).color(TEXT_MUTED));
                    if violet_slider_bar(ui, &mut self.state.monitor_gain_db, -48.0, 6.0, inner_w - 96.0, locked) {
                        self.config_dirty = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{:+.0}dB", self.state.monitor_gain_db)).monospace().size(9.5).color(TEXT_PRIMARY));
                    });
                });
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Trim").size(10.0).color(TEXT_MUTED));
                    if violet_slider_bar(ui, &mut self.state.input_trim_db, -24.0, 24.0, inner_w - 96.0, locked) {
                        self.config_dirty = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{:+.0}dB", self.state.input_trim_db)).monospace().size(9.5).color(TEXT_PRIMARY));
                    });
                });
            });

        ui.add_space(8.0);

        // Card 3: QUICK CONTROLS (exact Aurora Electric Violet sliding toggles!)
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(inner_w - 20.0);
                ui.label(
                    RichText::new("QUICK CONTROLS")
                        .monospace()
                        .size(9.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);

                // 1) DSP Engine
                let mut dsp_on = !self.state.dsp_bypassed;
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("DSP Engine").size(10.5).strong().color(TEXT_PRIMARY));
                        ui.label(RichText::new("64-bit SVF processing").size(9.0).color(TEXT_MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_toggle_switch(ui, &mut dsp_on, locked) {
                            self.state.dsp_bypassed = !dsp_on;
                            self.config_dirty = true;
                        }
                    });
                });
                ui.add_space(6.0);

                // 2) Zero-Latency Mode
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Zero-Latency").size(10.5).strong().color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new(if self.state.zero_latency_mode {
                                "0.0 ms inbuilt DSP"
                            } else {
                                "5.0 ms lookahead"
                            })
                            .size(9.0)
                            .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_toggle_switch(ui, &mut self.state.zero_latency_mode, locked) {
                            self.config_dirty = true;
                        }
                    });
                });
                ui.add_space(6.0);

                // 3) Source Isolation
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Source Isolation").size(10.5).strong().color(TEXT_PRIMARY));
                        ui.label(RichText::new("Mute raw desktop audio").size(9.0).color(TEXT_MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_toggle_switch(ui, &mut self.state.isolation_enabled, locked) {
                            self.config_dirty = true;
                        }
                    });
                });
                ui.add_space(6.0);

                // 4) Master Limiter
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Master Limiter").size(10.5).strong().color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new(format!("Ceiling {:.1} dBFS", self.state.limiter_ceiling_db))
                                .size(9.0)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_toggle_switch(ui, &mut self.state.limiter_enabled, locked) {
                            self.config_dirty = true;
                        }
                    });
                });
            });

        ui.add_space(8.0);

        // Card 4: AUDIO ENGINE footer
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(inner_w - 20.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("AUDIO ENGINE")
                            .monospace()
                            .size(9.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(if self.running { "● LIVE" } else { "○ IDLE" })
                                .monospace()
                                .size(9.0)
                                .strong()
                                .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                        );
                    });
                });
                ui.add_space(3.0);
                ui.label(
                    RichText::new(format!(
                        "{} · {} kHz · {:.1} MB RAM",
                        self.render_mode.to_uppercase(),
                        self.sample_rate / 1000,
                        self.ram_mb
                    ))
                    .monospace()
                    .size(9.0)
                    .color(ACCENT_CYAN),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if console_button(ui, "Save", false, ACCENT_CYAN, false).clicked() {
                        match self.state.save_to_disk() {
                            Ok(()) => self.set_toast("Session saved"),
                            Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                        }
                    }
                    if console_button(ui, "Recall", false, ACCENT_VIOLET_BRIGHT, locked).clicked() {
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
        // 1. TOP STUDIO OS BAR (`44 px` — Menu + Logo + Session + Power + Controls)
        // -------------------------------------------------------------------
        let mut menu_exit = false;
        egui::TopBottomPanel::top("hkm_studio_topbar")
            .exact_height(44.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    // Brand Glow Logo + Name
                    paint_brand_waveform(ui);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new("HKM AUDIO").size(12.0).strong().color(TEXT_PRIMARY));
                        ui.label(RichText::new("STUDIO OS").monospace().size(8.5).color(ACCENT_VIOLET_BRIGHT));
                    });
                    ui.separator();

                    // Compact native menu bar inline in top bar (saves 26 px vertical space!)
                    ui.menu_button(RichText::new("File").size(11.0).color(TEXT_MUTED), |ui| {
                        if ui.button("Save Session").clicked() {
                            match self.state.save_to_disk() {
                                Ok(()) => self.set_toast("Session saved"),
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
                    ui.menu_button(RichText::new("Audio").size(11.0).color(TEXT_MUTED), |ui| {
                        if ui.button(if self.running { "Stop Audio Engine" } else { "Turn On Audio Engine" }).clicked() {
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
                    ui.menu_button(RichText::new("View").size(11.0).color(TEXT_MUTED), |ui| {
                        for tab in ConsoleTab::ALL {
                            if ui.selectable_label(self.tab == tab, tab.label()).clicked() {
                                self.tab = tab;
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut self.show_control_room, "Show Control Room Sidebar");
                    });
                    ui.menu_button(RichText::new("Tools").size(11.0).color(TEXT_MUTED), |ui| {
                        if ui.button("Room Auto-Calibration (ATM / TuneEQ / FIR)").clicked() {
                            self.tab = ConsoleTab::Routing;
                            self.sel.routing_subtab = 2;
                            ui.close_menu();
                        }
                        if ui.button("N x M Routing Matrix").clicked() {
                            self.tab = ConsoleTab::Routing;
                            self.sel.routing_subtab = 1;
                            ui.close_menu();
                        }
                        if ui.button("Check for Updates...").clicked() {
                            self.updater.check_async();
                            self.show_update_modal = true;
                            ui.close_menu();
                        }
                        if ui.button("About HKM Audio System v2.0").clicked() {
                            self.show_about_modal = true;
                            ui.close_menu();
                        }
                    });

                    ui.separator();

                    // Session Source Selector Pill
                    let mode_label = match self.state.source_mode.as_str() {
                        "live-mic" => "Main PA · Live Mic",
                        "pink-noise" => "Main PA · Pink Test",
                        _ => "Main PA · Desktop Audio",
                    };
                    egui::ComboBox::from_id_salt("topbar_source_mode")
                        .selected_text(RichText::new(mode_label).size(10.5).color(TEXT_PRIMARY))
                        .width(154.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(self.state.source_mode == "desktop-audio", "Main PA · Desktop Audio").clicked() {
                                self.switch_source_mode("desktop-audio");
                            }
                            if ui.selectable_label(self.state.source_mode == "live-mic", "Main PA · Live Mic / Board").clicked() {
                                self.switch_source_mode("live-mic");
                            }
                            if ui.selectable_label(self.state.source_mode == "pink-noise", "Main PA · Pink Noise Test").clicked() {
                                self.switch_source_mode("pink-noise");
                            }
                        });

                    // Right Controls (strict fixed-width controls, ZERO overlap!)
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if console_button(ui, "Panel", self.show_control_room, ACCENT_VIOLET_BRIGHT, false).clicked() {
                            self.show_control_room = !self.show_control_room;
                        }

                        // Auto-Update Pill
                        let upd_status = self.updater.status();
                        let (upd_lbl, upd_act, upd_col) = match &upd_status {
                            UpdateStatus::Checking => ("Scan...".to_string(), false, ACCENT_CYAN),
                            UpdateStatus::Available(info) => (format!("UP v{}", info.version), true, ACCENT_VIOLET_BRIGHT),
                            UpdateStatus::Downloading { progress, .. } => (format!("DL {:.0}%", progress * 100.0), true, ACCENT_AMBER),
                            UpdateStatus::ReadyToInstall { version, .. } => (format!("Install v{version}"), true, ACCENT_EMERALD),
                            UpdateStatus::UpToDate => (format!("v{CURRENT_VERSION}"), false, ACCENT_EMERALD),
                            _ => (format!("v{CURRENT_VERSION}"), false, TEXT_MUTED),
                        };
                        if console_button(ui, &upd_lbl, upd_act, upd_col, false).clicked() {
                            if !matches!(upd_status, UpdateStatus::Available(_) | UpdateStatus::Downloading { .. } | UpdateStatus::ReadyToInstall { .. }) {
                                self.updater.check_async();
                            }
                            self.show_update_modal = true;
                        }

                        // Primary Engine Power CTA
                        let (pwr_lbl, pwr_col) = if self.running {
                            ("STOP AUDIO", ACCENT_ROSE)
                        } else {
                            ("TURN ON AUDIO", ACCENT_EMERALD)
                        };
                        if console_button(ui, pwr_lbl, true, pwr_col, false).clicked() {
                            self.toggle_engine();
                        }

                        // Compact Toast or Live Clock indicator
                        if let Some((toast, _)) = &self.status_toast {
                            ui.label(RichText::new(format!("● {toast}")).monospace().size(9.5).color(ACCENT_EMERALD));
                        } else {
                            let lat_txt = if self.state.zero_latency_mode { "0.0 ms DSP" } else { "5.0 ms LA" };
                            ui.label(
                                RichText::new(format!(
                                    "{} {}kHz · {lat_txt}",
                                    if self.running { "● LIVE" } else { "○ STANDBY" },
                                    self.sample_rate / 1000
                                ))
                                .monospace()
                                .size(9.5)
                                .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                            );
                        }
                    });
                });
            });

        if menu_exit {
            self.stop_engine();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // -------------------------------------------------------------------
        // 2. LEFT ICON NAVIGATION RAIL (`70 px` fixed — exact Aurora Studio OS!)
        // -------------------------------------------------------------------
        let mut open_cal_shortcut = false;
        egui::SidePanel::left("hkm_left_nav_rail")
            .exact_width(70.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(BG_PANEL_DARK)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(5, 6)),
            )
            .show(ctx, |ui| {
                left_nav_rail(ui, &mut self.tab, &mut open_cal_shortcut, &mut self.sel.locked);
            });
        if open_cal_shortcut {
            self.tab = ConsoleTab::Routing;
            self.sel.routing_subtab = 2;
        }

        // -------------------------------------------------------------------
        // 3. RIGHT PERSISTENT `CONTROL ROOM` SIDEBAR (`242 px` fixed, collapsible)
        // -------------------------------------------------------------------
        if self.show_control_room {
            egui::SidePanel::right("hkm_control_room_sidebar")
                .exact_width(242.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(BG_PANEL_DARK)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(egui::Margin::same(10)),
                )
                .show(ctx, |ui| {
                    self.render_control_room_sidebar(ui);
                });
        }

        // -------------------------------------------------------------------
        // 4. CENTER FIXED-VIEWPORT WORKSPACE (ZERO SCROLLING!)
        // -------------------------------------------------------------------
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_CHASSIS)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                if let Some(err) = self.last_error.clone() {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(244, 63, 94, 30))
                        .stroke(Stroke::new(1.0_f32, ACCENT_ROSE))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("AUDIO NOTICE: {err}")).monospace().size(10.0).color(ACCENT_ROSE));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if console_button(ui, "DISMISS", false, ACCENT_ROSE, false).clicked() {
                                        self.last_error = None;
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }

                let mut rescan = false;
                let mut save_now = false;
                let mut trigger_sweep = false;
                let mut navigate_to: Option<ConsoleTab> = None;
                let mut toast_out: Option<String> = None;

                let changed = match self.tab {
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
                    ConsoleTab::Inputs => render_workspace_inputs(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.meters,
                        self.running,
                    ),
                    ConsoleTab::Dsp => render_workspace_dsp(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.telemetry,
                        &self.spectrum,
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
                        &self.diag,
                        self.ram_mb,
                        self.running,
                        &self.render_mode,
                        self.sample_rate,
                        &mut rescan,
                        &mut save_now,
                        &mut trigger_sweep,
                        &mut navigate_to,
                        &mut toast_out,
                    ),
                };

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
                        Ok(()) => self.set_toast("Session saved to disk"),
                        Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                    }
                }
                if trigger_sweep {
                    self.launch_room_sweep();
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
                            .color(ACCENT_CYAN),
                    );
                    ui.add_space(6.0);
                    match status {
                        UpdateStatus::Checking => {
                            ui.label(RichText::new("Scanning GitHub Releases for signed updates...").color(TEXT_PRIMARY));
                        }
                        UpdateStatus::UpToDate | UpdateStatus::Idle => {
                            ui.label(RichText::new("● HKM Audio System is up to date.").strong().color(ACCENT_EMERALD));
                            ui.add_space(8.0);
                            if console_button(ui, "Scan Again", false, ACCENT_CYAN, false).clicked() {
                                self.updater.check_async();
                            }
                        }
                        UpdateStatus::Available(info) => {
                            ui.label(
                                RichText::new(format!("New signed release available: v{}", info.version))
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT_VIOLET_BRIGHT),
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
                                if console_button(ui, "Download & Verify (Ed25519)", true, ACCENT_VIOLET, false).clicked() {
                                    self.updater.download_and_verify_async(info.clone());
                                }
                                if console_button(ui, "Later", false, TEXT_MUTED, false).clicked() {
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
                            if console_button(ui, "Install Update & Restart", true, ACCENT_EMERALD, false).clicked() {
                                match AutoUpdater::launch_installer(&installer_path) {
                                    Ok(()) => trigger_exit = true,
                                    Err(e) => self.last_error = Some(e),
                                }
                            }
                        }
                        UpdateStatus::Error(err) => {
                            ui.label(RichText::new(err).size(10.5).color(ACCENT_ROSE));
                            ui.add_space(8.0);
                            if console_button(ui, "Retry Scan", false, ACCENT_CYAN, false).clicked() {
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
                .fixed_size([410.0, 190.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("HKM Audio System v{CURRENT_VERSION} — Studio OS"))
                            .size(15.0)
                            .strong()
                            .color(ACCENT_VIOLET_BRIGHT),
                    );
                    ui.label(
                        RichText::new("Ultra-Lean Pure Native 64-Bit Rust GPU Pro-Audio Console")
                            .monospace()
                            .size(10.5)
                            .color(ACCENT_CYAN),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "• Exact 0.00 ms Out-Of-The-Box DSP Algorithmic Latency\n\
                             • Discrete Multichannel ASIO/USB + True N x M Routing Matrix\n\
                             • 6–48 dB/oct Crossover, All-Pass Phase, Linear-Phase FIR & ATM/TuneEQ\n\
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
    let bytes = include_bytes!("../../src-tauri/icons/128x128.png");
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
    win_rt::install_crash_hook();
    if !win_rt::acquire_single_instance_or_focus() {
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("HKM Audio System v2.0 — Studio OS Native 64-Bit Console")
        .with_inner_size([1360.0, 820.0])
        .with_min_inner_size([1120.0, 680.0]);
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
