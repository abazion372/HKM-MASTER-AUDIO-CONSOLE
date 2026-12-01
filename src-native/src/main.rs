//! HKM Audio System v2.0 — Ultra-Lean Pure Native Rust GPU Pro-Audio Console.
//!
//! Broadcast Obsidian + Electric Violet + Neon Cyan + Vivid Emerald UI built directly
//! on top of our 64-bit native Rust DSP engine (`WASAPI + Steinberg ASIO + Clarity Kitchen
//! + 20-Band PEQ + 31-Band GEQ + LR24 Crossover + 12-Pedal FX + 0–2,000 ms Alignment Delay
//! + 4× Oversampled True-Peak Limiter`). Zero WebView2, Zero HTTP Server, Single `.exe`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../src-tauri/src/engine/mod.rs"]
pub mod engine;

mod state;
mod ui_home;
mod ui_stages;
mod updater;
mod widgets;
mod win_rt;

use egui::{Align, Layout, RichText, Stroke};
use engine::analyzer::SignalTelemetry;
use engine::io::enumerate_devices;
use engine::params::{CallbackStats, EngineDeviceInfo};
use engine::{FastMeters, NativeEngine};
use state::{ConsoleState, ConsoleTab};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui_home::render_home_overview;
use ui_stages::{
    render_stage_amp, render_stage_crossover, render_stage_dsp, render_stage_eq,
    render_stage_mixing, render_stage_speakers, render_tab_inputs, render_tab_speakers,
    SpectrumData, UiSelection,
};
use updater::{AutoUpdater, UpdateStatus, CURRENT_VERSION};
use widgets::*;

struct HkmNativeConsoleApp {
    engine: Arc<NativeEngine>,
    updater: AutoUpdater,
    show_update_modal: bool,
    state: ConsoleState,
    tab: ConsoleTab,
    sel: UiSelection,
    devices: Vec<EngineDeviceInfo>,
    running: bool,
    render_mode: String,
    sample_rate: u32,
    status_toast: Option<(String, Instant)>,
    last_error: Option<String>,
    // Cached telemetry (refreshed adaptively for zero idle heat!)
    meters: FastMeters,
    telemetry: SignalTelemetry,
    spectrum: SpectrumData,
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
        let updater = AutoUpdater::new();
        updater.check_async(); // Automatic non-blocking background update scan on startup
        let state = ConsoleState::load_from_disk();
        let devices = enumerate_devices();
        let ram_mb = win_rt::current_process_ram_mb();
        HkmNativeConsoleApp {
            engine,
            updater,
            show_update_modal: false,
            state,
            tab: ConsoleTab::Home,
            sel: UiSelection::default(),
            devices,
            running: false,
            render_mode: "wasapi".into(),
            sample_rate: 48_000,
            status_toast: None,
            last_error: None,
            meters: FastMeters::default(),
            telemetry: SignalTelemetry::default(),
            spectrum: SpectrumData::default(),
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
        win_rt::set_realtime_audio_hardening(true);
        if self.state.source_mode == "desktop-audio" && self.state.isolation_enabled {
            let _ = win_rt::isolation().set_enabled(true);
        }
        let cfg = self.state.to_engine_config();
        match self.engine.start(cfg) {
            Ok(status) => {
                self.running = status.running;
                self.render_mode = status
                    .render_mode
                    .unwrap_or_else(|| "shared".to_string());
                self.sample_rate = status.sample_rate.max(44_100);
                self.last_error = status.last_error;
                self.set_toast(format!(
                    "Audio ONLINE ({} · {} kHz)",
                    self.render_mode.to_uppercase(),
                    self.sample_rate / 1000
                ));
            }
            Err(err) => {
                self.running = false;
                win_rt::set_realtime_audio_hardening(false);
                let _ = win_rt::isolation().set_enabled(false);
                self.last_error = Some(err);
            }
        }
    }

    fn stop_engine(&mut self) {
        self.engine.stop();
        self.running = false;
        let _ = win_rt::isolation().set_enabled(false);
        win_rt::set_realtime_audio_hardening(false);
        self.set_toast("Audio Standby (Zero-Heat Idle)");
    }

    fn push_config_now(&mut self) {
        self.config_dirty = false;
        self.last_apply_at = Instant::now();
        if self.running {
            if self.state.source_mode == "desktop-audio" && self.state.isolation_enabled {
                if !win_rt::isolation().is_enabled() {
                    let _ = win_rt::isolation().set_enabled(true);
                }
            } else if win_rt::isolation().is_enabled() {
                let _ = win_rt::isolation().set_enabled(false);
            }
            let cfg = self.state.to_engine_config();
            let status = self.engine.apply_config(cfg);
            self.running = status.running;
            self.render_mode = status
                .render_mode
                .unwrap_or_else(|| "shared".to_string());
            self.sample_rate = status.sample_rate.max(44_100);
            self.last_error = status.last_error;
        }
    }

    fn poll_live_telemetry(&mut self) {
        if self.running {
            self.meters = self.engine.fast_meters();
            if self.last_telemetry_at.elapsed() >= Duration::from_millis(160) {
                self.last_telemetry_at = Instant::now();
                self.telemetry = self.engine.telemetry();
                if matches!(
                    self.tab,
                    ConsoleTab::Dsp | ConsoleTab::OutputEq | ConsoleTab::Crossover
                ) {
                    let (frequencies, _pre_db, post_db) = self.engine.spectrum();
                    self.spectrum = SpectrumData {
                        frequencies,
                        post_db,
                    };
                }
                self.diag = self.meters.callback_stats;
            }
        } else {
            self.meters = FastMeters::default();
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
}

impl Drop for HkmNativeConsoleApp {
    fn drop(&mut self) {
        let _ = self.state.save_to_disk();
        self.stop_engine();
    }
}

impl eframe::App for HkmNativeConsoleApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));

        if self.config_dirty && self.last_apply_at.elapsed() >= Duration::from_millis(16) {
            self.push_config_now();
        }

        if !minimized {
            self.poll_live_telemetry();
        }

        // -------------------------------------------------------------------
        // TOP BROADCAST HEADER BAR (Zero overlap down to 980 px + zero □ glyphs!)
        // -------------------------------------------------------------------
        egui::TopBottomPanel::top("hkm_broadcast_header")
            .exact_height(50.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;

                    // Brand Waveform + AUDIO SYSTEM
                    paint_brand_waveform(ui);
                    ui.label(
                        RichText::new("AUDIO SYSTEM")
                            .size(13.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.separator();

                    // Main PA · Live Source Mode Selector
                    let mode_label = match self.state.source_mode.as_str() {
                        "live-mic" => "Main PA · Mic",
                        "pink-noise" => "Main PA · Pink",
                        _ => "Main PA · Live",
                    };
                    egui::ComboBox::from_id_salt("header_mode_combo")
                        .selected_text(RichText::new(mode_label).size(11.0).color(TEXT_PRIMARY))
                        .width(114.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_value(&mut self.state.source_mode, "desktop-audio".to_string(), "Main PA · Live (PC Audio)").changed() {
                                if let Some(ch0) = self.state.channels.first_mut() {
                                    if ch0.hardware_input_id.is_empty() || ch0.hardware_input_id == "default" {
                                        ch0.hardware_input_id = engine::io::DESKTOP_LOOPBACK_ID.to_string();
                                    }
                                }
                                self.config_dirty = true;
                            }
                            if ui.selectable_value(&mut self.state.source_mode, "live-mic".to_string(), "Main PA · Live Mic / Board").changed() {
                                if let Some(ch0) = self.state.channels.first_mut() {
                                    if ch0.hardware_input_id == engine::io::DESKTOP_LOOPBACK_ID {
                                        ch0.hardware_input_id = "default".to_string();
                                    }
                                }
                                self.config_dirty = true;
                            }
                            if ui.selectable_value(&mut self.state.source_mode, "pink-noise".to_string(), "Main PA · Pink Noise Test").changed() {
                                self.config_dirty = true;
                            }
                        });

                    ui.separator();

                    // Status Pills: ONLINE | 48 kHz | DSP SYNCED (compact & non-overlapping!)
                    let online_col = if self.running { ACCENT_EMERALD } else { ACCENT_AMBER };
                    let online_lbl = if self.running { "● ONLINE" } else { "○ START" };
                    if console_button(ui, online_lbl, self.running, online_col, false).clicked() {
                        self.toggle_engine();
                    }

                    ui.label(
                        RichText::new(format!("{}kHz", self.sample_rate / 1000))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                    );

                    let dsp_active = !self.state.dsp_bypassed;
                    let dsp_lbl = if dsp_active { "● DSP ON" } else { "○ BYPASS" };
                    if console_button(
                        ui,
                        dsp_lbl,
                        dsp_active,
                        if dsp_active { ACCENT_EMERALD } else { ACCENT_AMBER },
                        self.sel.locked,
                    )
                    .clicked()
                    {
                        self.state.dsp_bypassed = !self.state.dsp_bypassed;
                        self.config_dirty = true;
                    }

                    // Right side: Master Output | Recall | Save | Update pill (pure ASCII, zero □!)
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        let out_db = if self.running {
                            self.meters.post_rms_db
                        } else {
                            self.state.master_output_gain_db as f32
                        };
                        let db_txt = if self.running && out_db <= -90.0 {
                            "-inf dB".to_string()
                        } else {
                            format!("{:+.1} dB", out_db)
                        };
                        ui.label(
                            RichText::new(db_txt)
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );

                        ui.vertical(|ui| {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Master Out")
                                    .size(9.0)
                                    .color(TEXT_MUTED),
                            );
                            horizontal_level_bar(
                                ui,
                                if self.running { self.meters.post_rms_db } else { -96.0 },
                                68.0,
                                6.0,
                            );
                        });

                        ui.separator();

                        if console_button(ui, "Recall", false, ACCENT_VIOLET_BRIGHT, self.sel.locked).clicked() {
                            let live_out = self.state.output_endpoint_id.clone();
                            let live_excl = self.state.exclusive_mode;
                            let mut recalled = ConsoleState::load_from_disk();
                            // Preserve active Primary PA speaker & Exclusive mode while live so
                            // recalling a studio mix preset NEVER disconnects live PA audio!
                            if self.running {
                                recalled.output_endpoint_id = live_out;
                                recalled.exclusive_mode = live_excl;
                            }
                            self.state = recalled;
                            self.config_dirty = true;
                            self.set_toast("Session recalled (live audio uninterrupted)");
                        }
                        if console_button(ui, "Save", false, ACCENT_CYAN, false).clicked() {
                            match self.state.save_to_disk() {
                                Ok(()) => self.set_toast("Session saved"),
                                Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                            }
                        }

                        // Auto-Update Scanner Pill (pure ASCII — zero missing-glyph boxes!)
                        let upd_status = self.updater.status();
                        let (upd_lbl, upd_active, upd_col) = match &upd_status {
                            UpdateStatus::Checking => ("Scan...".to_string(), false, ACCENT_CYAN),
                            UpdateStatus::Available(info) => (
                                format!("UP v{}", info.version),
                                true,
                                ACCENT_VIOLET_BRIGHT,
                            ),
                            UpdateStatus::Downloading { progress, .. } => (
                                format!("DL {:.0}%", progress * 100.0),
                                true,
                                ACCENT_AMBER,
                            ),
                            UpdateStatus::ReadyToInstall { version, .. } => (
                                format!("Install v{}", version),
                                true,
                                ACCENT_EMERALD,
                            ),
                            UpdateStatus::UpToDate => (
                                format!("v{CURRENT_VERSION}"),
                                false,
                                ACCENT_EMERALD,
                            ),
                            UpdateStatus::Error(_) => ("Updates".to_string(), false, TEXT_MUTED),
                            UpdateStatus::Idle => (format!("v{CURRENT_VERSION}"), false, TEXT_MUTED),
                        };
                        if console_button(ui, &upd_lbl, upd_active, upd_col, false).clicked() {
                            match upd_status {
                                UpdateStatus::Available(_)
                                | UpdateStatus::Downloading { .. }
                                | UpdateStatus::ReadyToInstall { .. }
                                | UpdateStatus::Error(_) => {
                                    self.show_update_modal = true;
                                }
                                _ => {
                                    self.updater.check_async();
                                    self.show_update_modal = true;
                                }
                            }
                        }
                    });
                });
            });

        // -------------------------------------------------------------------
        // 9-TAB TOP NAVIGATION BAR (HOME · INPUTS · MIXER · DSP · OUTPUT EQ ·
        // CROSSOVER · AMPLIFIERS · SPEAKERS · PATCHBAY)
        // -------------------------------------------------------------------
        egui::TopBottomPanel::top("hkm_nav_tabs")
            .exact_height(38.0)
            .frame(egui::Frame::new().fill(BG_TABBAR))
            .show(ctx, |ui| {
                top_nav_tab_bar(ui, &mut self.tab);
            });

        // -------------------------------------------------------------------
        // CENTRAL WORKSPACE
        // -------------------------------------------------------------------
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_CHASSIS)
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ctx, |ui| {
                if let Some(err) = self.last_error.clone() {
                    rack_card(ui, ACCENT_ROSE, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("AUDIO NOTICE: {err}"))
                                    .monospace()
                                    .size(10.5)
                                    .strong()
                                    .color(ACCENT_ROSE),
                            );
                            if console_button(ui, "DISMISS", false, ACCENT_ROSE, false).clicked() {
                                self.last_error = None;
                            }
                        });
                    });
                    ui.add_space(6.0);
                } else if let Some((toast, _)) = &self.status_toast {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("● {toast}"))
                                .monospace()
                                .size(10.0)
                                .color(ACCENT_EMERALD),
                        );
                    });
                }

                let mut rescan = false;
                let mut save_now = false;
                let mut navigate_to: Option<ConsoleTab> = None;

                let changed = match self.tab {
                    ConsoleTab::Home => {
                        render_home_overview(
                            ui,
                            &self.state,
                            &self.meters,
                            &self.diag,
                            self.ram_mb,
                            self.running,
                            &self.render_mode,
                            self.sample_rate,
                            &mut navigate_to,
                        );
                        false
                    }
                    ConsoleTab::Inputs => render_tab_inputs(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.devices,
                        &self.meters,
                        self.running,
                        &mut navigate_to,
                    ),
                    ConsoleTab::Mixer => render_stage_mixing(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.devices,
                        &self.meters,
                        self.running,
                        &mut navigate_to,
                    ),
                    ConsoleTab::Dsp => render_stage_dsp(
                        ui,
                        &mut self.state,
                        &self.sel,
                        &self.telemetry,
                        &self.spectrum,
                    ),
                    ConsoleTab::OutputEq => {
                        render_stage_eq(ui, &mut self.state, &mut self.sel, &self.spectrum)
                    }
                    ConsoleTab::Crossover => {
                        render_stage_crossover(ui, &mut self.state, &mut self.sel, &self.spectrum)
                    }
                    ConsoleTab::Amplifiers => render_stage_amp(
                        ui,
                        &mut self.state,
                        &self.sel,
                        &self.meters,
                        self.running,
                    ),
                    ConsoleTab::Speakers => render_tab_speakers(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.meters,
                        self.running,
                        &mut navigate_to,
                    ),
                    ConsoleTab::Patchbay => render_stage_speakers(
                        ui,
                        &mut self.state,
                        &self.sel,
                        &self.devices,
                        &self.diag,
                        self.ram_mb,
                        &mut rescan,
                        &mut save_now,
                    ),
                };

                if let Some(target) = navigate_to {
                    self.tab = target;
                }
                if changed {
                    self.config_dirty = true;
                }
                if rescan {
                    self.devices = enumerate_devices();
                    self.set_toast(format!("Scanned {} audio endpoints", self.devices.len()));
                }
                if save_now {
                    match self.state.save_to_disk() {
                        Ok(()) => self.set_toast("Session saved to disk"),
                        Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                    }
                }
            });

        // Auto-Update Modal (mirrors former UpdateNotificationModal with Ed25519 verification!)
        if self.show_update_modal {
            let mut open = self.show_update_modal;
            let status = self.updater.status();
            let mut trigger_exit = false;
            egui::Window::new("HKM Audio System — Software Updater")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .fixed_size([440.0, 210.0])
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
                                egui::ScrollArea::vertical().max_height(80.0).show(ui, |ui| {
                                    ui.label(RichText::new(&info.notes).size(10.5).color(TEXT_PRIMARY));
                                });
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

        // Zero-heat adaptive repaint scheduler:
        // - Minimized / Stopped: 0 Hz (zero idle heat!), except while checking/downloading update
        // - Running + live audio: 30 Hz smooth hardware LED meters
        // - Running + silence: 4 Hz
        let updater_busy = matches!(
            self.updater.status(),
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        );
        if !minimized && (self.running || updater_busy) {
            let is_silent = self.meters.pre_rms_db <= -90.0 && self.meters.post_rms_db <= -90.0;
            let delay = if !self.running {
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
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("HKM Audio System v2.0 — Pure Native 64-Bit Console")
        .with_inner_size([1360.0, 820.0])
        .with_min_inner_size([1060.0, 680.0]);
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
