//! HKM Audio System v2.0 — Ultra-Lean Pure Native Rust GPU Pro-Audio Console.
//!
//! Zero WebView2 · Zero HTTP Server · Zero Node/Bun · Single Self-Contained `.exe`.
//! Directly embeds our 64-bit native Rust DSP engine (`WASAPI + Steinberg ASIO +
//! Clarity Kitchen + 20-Band PEQ + 31-Band GEQ + LR24 Crossover + 12-Pedal FX +
//! 0–2,000 ms Alignment Delay + 4× Oversampled True-Peak Limiter`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../src-tauri/src/engine/mod.rs"]
pub mod engine;

mod state;
mod ui_stages;
mod widgets;
mod win_rt;

use egui::Color32;
use engine::analyzer::SignalTelemetry;
use engine::io::enumerate_devices;
use engine::params::{CallbackStats, EngineDeviceInfo};
use engine::{FastMeters, NativeEngine};
use state::{ConsoleStage, ConsoleState};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui_stages::{
    render_stage_amp, render_stage_crossover, render_stage_dsp, render_stage_eq,
    render_stage_mixing, render_stage_speakers, SpectrumData, UiSelection,
};
use widgets::*;

struct HkmNativeConsoleApp {
    engine: Arc<NativeEngine>,
    state: ConsoleState,
    stage: ConsoleStage,
    sel: UiSelection,
    devices: Vec<EngineDeviceInfo>,
    running: bool,
    status_note: Option<String>,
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
            stage: ConsoleStage::MixingInputs,
            sel: UiSelection::default(),
            devices,
            running: false,
            status_note: Some("Ready — Pure Native Rust GPU Console v2.0".into()),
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
                self.status_note = Some(format!(
                    "LIVE · {} · {} ch · {} Hz",
                    status.render_mode.as_deref().unwrap_or("shared").to_uppercase(),
                    status.render_channels,
                    status.sample_rate
                ));
                self.last_error = status.last_error;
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
        self.status_note = Some("Stopped — Zero-Heat Idle Standby".into());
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
            self.status_note = Some(format!(
                "LIVE · {} · {} ch · {} Hz",
                status.render_mode.as_deref().unwrap_or("shared").to_uppercase(),
                status.render_channels,
                status.sample_rate
            ));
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
                    self.stage,
                    ConsoleStage::DspProcessing | ConsoleStage::Equalization | ConsoleStage::Crossover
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

        // Coalesce rapid knob drags at 60 Hz direct in-process swap (zero IPC!)
        if self.config_dirty && self.last_apply_at.elapsed() >= Duration::from_millis(16) {
            self.push_config_now();
        }

        // Only poll meters/FFT when window is NOT minimized (0% UI CPU when hidden!)
        if !minimized {
            self.poll_live_telemetry();
        }

        // Top Hardware Transport & Status Bar
        egui::TopBottomPanel::top("hkm_top_bar")
            .exact_height(46.0)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(9, 15, 28))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new("HKM AUDIO SYSTEM")
                            .monospace()
                            .size(13.0)
                            .strong()
                            .color(ACCENT_CYAN),
                    );
                    ui.label(
                        egui::RichText::new("v2.0 NATIVE 64-BIT")
                            .monospace()
                            .size(9.5)
                            .strong()
                            .color(ACCENT_EMERALD),
                    );
                    ui.separator();

                    // START / STOP AUDIO
                    if console_button(
                        ui,
                        if self.running { "■ STOP AUDIO" } else { "▶ START AUDIO" },
                        self.running,
                        if self.running { ACCENT_ROSE } else { ACCENT_EMERALD },
                        false,
                    )
                    .clicked()
                    {
                        self.toggle_engine();
                    }

                    // DSP BYPASS
                    if console_button(
                        ui,
                        if self.state.dsp_bypassed { "BYPASSED" } else { "DSP ACTIVE" },
                        self.state.dsp_bypassed,
                        if self.state.dsp_bypassed { ACCENT_AMBER } else { ACCENT_EMERALD },
                        self.sel.locked,
                    )
                    .clicked()
                    {
                        self.state.dsp_bypassed = !self.state.dsp_bypassed;
                        self.config_dirty = true;
                    }

                    ui.separator();

                    // Quick Source Mode Switcher
                    for (mode, lbl) in [
                        ("desktop-audio", "PC AUDIO"),
                        ("live-mic", "MIC / BOARD"),
                        ("pink-noise", "PINK"),
                    ] {
                        if console_button(
                            ui,
                            lbl,
                            self.state.source_mode == mode,
                            ACCENT_CYAN,
                            self.sel.locked,
                        )
                        .clicked()
                        {
                            self.state.source_mode = mode.to_string();
                            self.config_dirty = true;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if console_button(
                            ui,
                            if self.sel.locked { "🔒 LOCKED" } else { "🔓 LOCK" },
                            self.sel.locked,
                            ACCENT_AMBER,
                            false,
                        )
                        .clicked()
                        {
                            self.sel.locked = !self.sel.locked;
                        }

                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "RAM {:.1} MB | DSP {:.1}%",
                                self.ram_mb,
                                if self.running { self.diag.cpu_load_pct } else { 0.0 }
                            ))
                            .monospace()
                            .size(10.0)
                            .color(ACCENT_SKY),
                        );

                        if let Some(note) = &self.status_note {
                            ui.separator();
                            ui.label(
                                egui::RichText::new(note)
                                    .monospace()
                                    .size(10.0)
                                    .color(if self.running { ACCENT_EMERALD } else { TEXT_MUTED }),
                            );
                        }
                    });
                });
            });

        // Bottom 6-Stage Interlocking High-Contrast Chevron Pipeline Bar
        egui::TopBottomPanel::bottom("hkm_pipeline_bar")
            .exact_height(52.0)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(5, 9, 17))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ctx, |ui| {
                chevron_pipeline_bar(ui, &mut self.stage, self.running);
            });

        // Main Stage Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_CHASSIS)
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                if let Some(err) = self.last_error.clone() {
                    rack_card(ui, ACCENT_ROSE, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("AUDIO NOTICE: {err}"))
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
                }

                let mut rescan = false;
                let mut save_now = false;
                let mut next_stage: Option<ConsoleStage> = None;
                let changed = match self.stage {
                    ConsoleStage::MixingInputs => render_stage_mixing(
                        ui,
                        &mut self.state,
                        &mut self.sel,
                        &self.devices,
                        &self.meters,
                        self.running,
                        &mut next_stage,
                    ),
                    ConsoleStage::DspProcessing => render_stage_dsp(
                        ui,
                        &mut self.state,
                        &self.sel,
                        &self.telemetry,
                        &self.spectrum,
                    ),
                    ConsoleStage::Equalization => {
                        render_stage_eq(ui, &mut self.state, &mut self.sel, &self.spectrum)
                    }
                    ConsoleStage::Crossover => {
                        render_stage_crossover(ui, &mut self.state, &mut self.sel, &self.spectrum)
                    }
                    ConsoleStage::Amplification => render_stage_amp(
                        ui,
                        &mut self.state,
                        &self.sel,
                        &self.meters,
                        self.running,
                    ),
                    ConsoleStage::Speakers => render_stage_speakers(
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

                if let Some(st) = next_stage {
                    self.stage = st;
                }
                if changed {
                    self.config_dirty = true;
                }
                if rescan {
                    self.devices = enumerate_devices();
                    self.status_note = Some(format!("Scanned {} audio endpoints", self.devices.len()));
                }
                if save_now {
                    match self.state.save_to_disk() {
                        Ok(()) => self.status_note = Some("Session saved to disk".into()),
                        Err(e) => self.last_error = Some(format!("Save failed: {e}")),
                    }
                }
            });

        // Zero-heat adaptive repaint scheduler:
        // - Minimized: 0 Hz (never burns CPU/GPU in background!)
        // - Running + live audio: 30 Hz smooth hardware LED meters (~33 ms)
        // - Running + digital silence: 4 Hz (~250 ms)
        // - Stopped: pure event-driven (0 Hz unless user moves mouse/clicks!)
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
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([1024.0, 660.0]),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "HKM Audio System v2.0",
        options,
        Box::new(|cc| Ok(Box::new(HkmNativeConsoleApp::new(cc)))),
    )
}
