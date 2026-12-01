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
use widgets::*;

struct HkmNativeConsoleApp {
    engine: Arc<NativeEngine>,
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
        let state = ConsoleState::load_from_disk();
        let devices = enumerate_devices();
        let ram_mb = win_rt::current_process_ram_mb();
        HkmNativeConsoleApp {
            engine,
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
        // TOP BROADCAST HEADER BAR (Exact mockup layout!)
        // -------------------------------------------------------------------
        egui::TopBottomPanel::top("hkm_broadcast_header")
            .exact_height(50.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(14, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    // Brand Waveform + AUDIO SYSTEM
                    paint_brand_waveform(ui);
                    ui.label(
                        RichText::new("AUDIO SYSTEM")
                            .size(14.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.separator();

                    // Main PA · Live Source Mode Selector
                    let mode_label = match self.state.source_mode.as_str() {
                        "live-mic" => "Main PA · Live Mic",
                        "pink-noise" => "Main PA · Pink Test",
                        _ => "Main PA · Live",
                    };
                    egui::ComboBox::from_id_salt("header_mode_combo")
                        .selected_text(RichText::new(mode_label).size(12.0).color(TEXT_PRIMARY))
                        .width(138.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_value(&mut self.state.source_mode, "desktop-audio".to_string(), "Main PA · Live (PC Audio)").changed() {
                                self.config_dirty = true;
                            }
                            if ui.selectable_value(&mut self.state.source_mode, "live-mic".to_string(), "Main PA · Live Mic / Board").changed() {
                                self.config_dirty = true;
                            }
                            if ui.selectable_value(&mut self.state.source_mode, "pink-noise".to_string(), "Main PA · Pink Noise Test").changed() {
                                self.config_dirty = true;
                            }
                        });

                    ui.separator();

                    // Status Pills: ● ONLINE (click to Start/Stop) | ● 48 kHz | ● DSP SYNCED (click to Bypass)
                    let online_col = if self.running { ACCENT_EMERALD } else { ACCENT_AMBER };
                    let online_lbl = if self.running { "●  ONLINE" } else { "○  START AUDIO" };
                    if console_button(ui, online_lbl, self.running, online_col, false).clicked() {
                        self.toggle_engine();
                    }

                    ui.label(
                        RichText::new(format!("●  {} kHz", self.sample_rate / 1000))
                            .size(11.5)
                            .strong()
                            .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                    );

                    let dsp_active = !self.state.dsp_bypassed;
                    let dsp_lbl = if dsp_active { "●  DSP SYNCED" } else { "○  DSP BYPASS" };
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

                    // Right side: Save | Recall | Master Output Bar + dB
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;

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
                                .size(11.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );

                        ui.vertical(|ui| {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Master Output")
                                    .size(9.5)
                                    .color(TEXT_MUTED),
                            );
                            horizontal_level_bar(
                                ui,
                                if self.running { self.meters.post_rms_db } else { -96.0 },
                                88.0,
                                6.0,
                            );
                        });

                        ui.separator();

                        if console_button(ui, "↺ Recall", false, ACCENT_VIOLET_BRIGHT, self.sel.locked).clicked() {
                            self.state = ConsoleState::load_from_disk();
                            self.config_dirty = true;
                            self.set_toast("Session recalled from disk");
                        }
                        if console_button(ui, "Save", false, ACCENT_CYAN, false).clicked() {
                            match self.state.save_to_disk() {
                                Ok(()) => self.set_toast("Session saved"),
                                Err(e) => self.last_error = Some(format!("Save failed: {e}")),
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

        // Zero-heat adaptive repaint scheduler:
        // - Minimized / Stopped: 0 Hz (zero idle heat!)
        // - Running + live audio: 30 Hz smooth hardware LED meters
        // - Running + silence: 4 Hz
        if !minimized && self.running {
            let is_silent = self.meters.pre_rms_db <= -90.0 && self.meters.post_rms_db <= -90.0;
            let delay = if is_silent {
                Duration::from_millis(250)
            } else {
                Duration::from_millis(33)
            };
            ctx.request_repaint_after(delay);
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HKM Audio System v2.0 — Pure Native 64-Bit Console")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([1060.0, 680.0]),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "HKM Audio System v2.0",
        options,
        Box::new(|cc| Ok(Box::new(HkmNativeConsoleApp::new(cc)))),
    )
}
