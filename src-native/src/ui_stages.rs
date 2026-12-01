//! Fixed-Viewport Studio OS Workspaces for all HKM Audio System v2.0 dashboards:
//! - `Inputs`    (`Channel Strips` | `Conditioning & EQ` | `12-Pedal FX Bay`)
//! - `DSP`       (`Clarity Kitchen` | `Bus Dynamics & Delay` | `31-Band GEQ`)
//! - `Output EQ` (Per-rail 20-Band PEQ with live curve & Bands 1–10 / 11–20 bank switch)
//! - `Crossover` (Shared Magnitude + Acoustic Phase plot + `6–48 dB HPF/LPF & Phase` | `3-Way LR24 & Super Bass` | `Linear-Phase FIR`)
//! - `Outputs`   (`Amplifiers & Delay` | `Speaker Cabinets`)
//! - `Routing`   (`Hardware & Multichannel I/O` | `N × M Matrix` | `Room Calibration (ATM/TuneEQ)` | `Engine Diagnostics`)
//!
//! ZERO `ScrollArea` calls anywhere — every workspace computes exact proportional
//! dimensions from `ui.available_size()` and organizes complex tools into clean
//! interchangeable sub-tabs!

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::calibrate::{MicCalibration, RoomCalibrationResult, TargetCurvePreset};
use crate::engine::dsp::{eval_biquad_complex, BiquadKind};
use crate::engine::fir::{design_linear_phase_crossover, design_room_eq_fir, load_impulse_file};
use crate::engine::params::{CallbackStats, EngineDeviceInfo, OutputCrossoverSlope};
use crate::engine::FastMeters;
use crate::state::{ClarityModel, ConsoleState, ConsoleTab, EqBandModel, ZoneModel, ISO_31_HZ};
use crate::widgets::*;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Ui, Vec2};
use std::path::Path;

pub type MagPhaseCurves = (Vec<(f32, f32)>, Vec<(f32, f32)>);

#[derive(Clone, Default)]
pub struct SpectrumData {
    pub frequencies: Vec<f32>,
    pub post_db: Vec<f32>,
}

/// Integrated Room Calibration state shared between `main.rs` (async sweep thread) and `Routing -> Calibration`.
pub struct CalibrationUiState {
    pub target_zone_idx: usize,
    pub mic_endpoint_id: String,
    pub target_preset: TargetCurvePreset,
    pub mic_cal_path: String,
    pub mic_cal: Option<MicCalibration>,
    pub running: bool,
    pub status_msg: Option<String>,
    pub result: Option<RoomCalibrationResult>,
}

impl Default for CalibrationUiState {
    fn default() -> Self {
        CalibrationUiState {
            target_zone_idx: 0,
            mic_endpoint_id: "default".into(),
            target_preset: TargetCurvePreset::HarmanLive,
            mic_cal_path: String::new(),
            mic_cal: None,
            running: false,
            status_msg: None,
            result: None,
        }
    }
}

pub struct UiSelection {
    pub selected_channel: usize,
    pub selected_pedal: String,
    pub selected_zone: usize,
    pub selected_eq_bank: usize, // 0 = Bands 1..10, 1 = Bands 11..20
    pub inputs_subtab: usize,    // 0 = Channel Strips, 1 = Conditioning & EQ, 2 = 12-Pedal FX
    pub dsp_subtab: usize,       // 0 = Clarity Kitchen, 1 = Bus Dynamics & Delay, 2 = 31-Band GEQ
    pub xover_subtab: usize,     // 0 = 6-48dB & Phase, 1 = 3-Way LR24 & Super Bass, 2 = Linear-Phase FIR
    pub outputs_subtab: usize,   // 0 = Amplifiers & Delay, 1 = Speaker Cabinets
    pub routing_subtab: usize,   // 0 = Hardware I/O, 1 = N x M Matrix, 2 = Room Calibration, 3 = Diagnostics
    pub fir_taps_choice: usize,
    pub fir_import_path: String,
    pub fir_status: Option<String>,
    pub locked: bool,
}

impl Default for UiSelection {
    fn default() -> Self {
        UiSelection {
            selected_channel: 0,
            selected_pedal: "reverb".into(),
            selected_zone: 0,
            selected_eq_bank: 0,
            inputs_subtab: 0,
            dsp_subtab: 0,
            xover_subtab: 0,
            outputs_subtab: 0,
            routing_subtab: 0,
            fir_taps_choice: 1025,
            fir_import_path: String::new(),
            fir_status: None,
            locked: false,
        }
    }
}

const PEDAL_SPEC: [(&str, &str, Color32); 12] = [
    ("noiseGate", "Noise Gate", ACCENT_EMERALD),
    ("wah", "Auto-Wah", ACCENT_AMBER),
    ("octaver", "Octaver", ACCENT_VIOLET_BRIGHT),
    ("compressor", "Studio Comp", ACCENT_CYAN),
    ("overdrive", "Tube Drive", ACCENT_AMBER),
    ("distortion", "Distortion", ACCENT_ROSE),
    ("phaser", "Phaser", ACCENT_VIOLET_BRIGHT),
    ("chorus", "Stereo Chorus", ACCENT_CYAN),
    ("flanger", "Jet Flanger", ACCENT_SKY),
    ("tremolo", "Tremolo", ACCENT_EMERALD),
    ("delay", "Tape Delay", ACCENT_AMBER),
    ("reverb", "FDN Reverb", ACCENT_VIOLET_BRIGHT),
];

fn render_workspace_header(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    sub_tab: Option<(&mut usize, &[&str])>,
) {
    let w = ui.available_width().max(640.0);
    ui.allocate_ui_with_layout(
        Vec2::new(w, 38.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(18.0).strong().color(TEXT_PRIMARY));
                ui.label(RichText::new(subtitle).size(10.0).color(TEXT_MUTED));
            });
            if let Some((active, labels)) = sub_tab {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    studio_sub_tabs(ui, active, labels);
                });
            }
        },
    );
    ui.add_space(8.0);
}

fn render_rail_selector_row(ui: &mut Ui, state: &ConsoleState, selected_zone: &mut usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("OUTPUT RAIL:")
                .monospace()
                .size(9.5)
                .strong()
                .color(TEXT_MUTED),
        );
        for (i, z) in state.zones.iter().enumerate() {
            let active = *selected_zone == i;
            if console_button(ui, &z.name, active, ACCENT_VIOLET_BRIGHT, false).clicked() {
                *selected_zone = i;
            }
        }
    });
}

fn eval_eq_curve(bands: &[EqBandModel], sample_rate: f64) -> Vec<(f32, f32)> {
    let n = 120usize;
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let mut total_db = 0.0_f64;
        for b in bands {
            if !b.enabled || b.gain_db.abs() < 0.05 {
                continue;
            }
            let kind = match b.filter_type.as_str() {
                "lowshelf" => BiquadKind::Lowshelf,
                "highshelf" => BiquadKind::Highshelf,
                "highpass" => BiquadKind::Highpass,
                "lowpass" => BiquadKind::Lowpass,
                "notch" => BiquadKind::Notch,
                _ => BiquadKind::Peaking,
            };
            let (re, im) = eval_biquad_complex(kind, sample_rate, b.frequency, b.q, b.gain_db, hz);
            let mag = (re * re + im * im).sqrt().max(1e-6);
            total_db += 20.0 * mag.log10();
        }
        out.push((hz as f32, total_db.clamp(-18.0, 18.0) as f32));
    }
    out
}

fn compute_xover_mag_phase(z: &ZoneModel, sample_rate: f64) -> MagPhaseCurves {
    let n = 140usize;
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let mut mag_pts = Vec::with_capacity(n);
    let mut phase_pts = Vec::with_capacity(n);

    let hpf_stages = z.resolved_hpf_slope().stages();
    let lpf_stages = z.resolved_lpf_slope().stages();

    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let (mut re, mut im) = (1.0_f64, 0.0_f64);
        let mul = |a: (f64, f64), b: (f64, f64)| -> (f64, f64) {
            (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
        };

        if z.xover_enabled && z.hpf_enabled {
            for st in hpf_stages {
                let kind = if st.first_order {
                    BiquadKind::Highpass1
                } else {
                    BiquadKind::Highpass
                };
                let c = eval_biquad_complex(kind, sample_rate, z.hpf_hz, f64::from(st.q), 0.0, hz);
                (re, im) = mul((re, im), c);
            }
        }
        if z.xover_enabled && z.lpf_enabled {
            for st in lpf_stages {
                let kind = if st.first_order {
                    BiquadKind::Lowpass1
                } else {
                    BiquadKind::Lowpass
                };
                let c = eval_biquad_complex(kind, sample_rate, z.lpf_hz, f64::from(st.q), 0.0, hz);
                (re, im) = mul((re, im), c);
            }
        }
        for ap in &z.phase_ap {
            if ap.enabled {
                let kind = if ap.order <= 1 {
                    BiquadKind::Allpass1
                } else {
                    BiquadKind::Allpass
                };
                let c = eval_biquad_complex(kind, sample_rate, ap.frequency_hz, ap.q, 0.0, hz);
                (re, im) = mul((re, im), c);
            }
        }
        if z.polarity_inverted {
            re = -re;
            im = -im;
        }
        let mag_db = (20.0 * (re * re + im * im).sqrt().max(1e-6).log10()).clamp(-24.0, 6.0);
        let deg = im.atan2(re).to_degrees();
        mag_pts.push((hz as f32, mag_db as f32));
        phase_pts.push((hz as f32, deg as f32));
    }
    (mag_pts, phase_pts)
}

// ===========================================================================
// 1. INPUTS WORKSPACE (`Channel Strips` | `Conditioning & EQ` | `12-Pedal FX`)
// ===========================================================================
pub fn render_workspace_inputs(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    devices: &[EngineDeviceInfo],
    meters: &FastMeters,
    running: bool,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Inputs & Mixer",
        "Channel strips, hardware preamps, 3-band EQ, dynamics, and 12-pedal FX bay",
        Some((
            &mut sel.inputs_subtab,
            &["Channel Strips", "Conditioning & EQ", "12-Pedal FX Bay"],
        )),
    );

    if sel.selected_channel >= state.channels.len() {
        sel.selected_channel = 0;
    }

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(400.0);
    let locked = sel.locked;

    match sel.inputs_subtab {
        // Sub-tab 0: 4 Full-Height Mixing Console Channel Strips (ZERO SCROLL!)
        0 => {
            let n = state.channels.len().clamp(1, 4);
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * (n as f32 - 1.0)) / n as f32).max(150.0);
            let card_h = total_h.max(380.0);
            let fader_h = (card_h - 246.0).clamp(110.0, 260.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (i, ch) in state.channels.iter_mut().enumerate().take(n) {
                    let is_sel = sel.selected_channel == i;
                    let accent = if is_sel { ACCENT_VIOLET_BRIGHT } else { BORDER_SUBTLE };

                    egui::Frame::new()
                        .fill(BG_PANEL)
                        .stroke(Stroke::new(if is_sel { 1.4_f32 } else { 1.0_f32 }, accent))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(col_w - 20.0, card_h - 20.0));
                            ui.set_max_size(Vec2::new(col_w - 20.0, card_h - 20.0));

                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(
                                        is_sel,
                                        RichText::new(format!("CH {}", i + 1))
                                            .monospace()
                                            .strong()
                                            .size(11.0)
                                            .color(if is_sel { ACCENT_VIOLET_BRIGHT } else { ACCENT_CYAN }),
                                    )
                                    .clicked()
                                {
                                    sel.selected_channel = i;
                                }
                                ui.add(
                                    egui::TextEdit::singleline(&mut ch.name)
                                        .desired_width((col_w - 84.0).max(60.0)),
                                );
                            });

                            ui.add_space(4.0);
                            // Hardware Input Picker
                            let cur_lbl = if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                                "Desktop Loopback".to_string()
                            } else if ch.hardware_input_id.is_empty() {
                                "Unassigned".to_string()
                            } else if ch.hardware_input_id == "default" {
                                "Default Mic".to_string()
                            } else {
                                devices
                                    .iter()
                                    .find(|d| d.id == ch.hardware_input_id)
                                    .map(|d| d.label.clone())
                                    .unwrap_or_else(|| ch.hardware_input_id.clone())
                            };
                            egui::ComboBox::from_id_salt(("ch_in_dev", i))
                                .selected_text(RichText::new(cur_lbl).size(10.0))
                                .width((col_w - 26.0).max(90.0))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(
                                            &mut ch.hardware_input_id,
                                            crate::engine::io::DESKTOP_LOOPBACK_ID.to_string(),
                                            "PC Desktop Loopback",
                                        )
                                        .clicked()
                                    {
                                        changed = true;
                                    }
                                    if ui
                                        .selectable_value(
                                            &mut ch.hardware_input_id,
                                            "default".to_string(),
                                            "Default Capture Mic",
                                        )
                                        .clicked()
                                    {
                                        changed = true;
                                    }
                                    if ui
                                        .selectable_value(
                                            &mut ch.hardware_input_id,
                                            String::new(),
                                            "Unassigned",
                                        )
                                        .clicked()
                                    {
                                        changed = true;
                                    }
                                    for dev in devices.iter().filter(|d| d.direction == "capture") {
                                        if ui
                                            .selectable_value(
                                                &mut ch.hardware_input_id,
                                                dev.id.clone(),
                                                &dev.label,
                                            )
                                            .clicked()
                                        {
                                            changed = true;
                                        }
                                    }
                                });

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if rotary_knob(ui, "TRIM", &mut ch.gain_db, -24.0, 24.0, 0.0, "dB", ACCENT_CYAN, 34.0, locked) {
                                    changed = true;
                                }
                                if rotary_knob(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_VIOLET_BRIGHT, 34.0, locked) {
                                    changed = true;
                                }
                            });

                            ui.add_space(4.0);
                            // Vertical Fader + Live Signal Meter centered
                            let ch_db = if running && !ch.mute { meters.pre_rms_db } else { -60.0 };
                            ui.horizontal(|ui| {
                                let side_pad = ((col_w - 110.0) * 0.5).max(4.0);
                                ui.add_space(side_pad);
                                if fader_slider(ui, &mut ch.fader_db, -48.0, 12.0, 0.0, fader_h, ACCENT_VIOLET_BRIGHT, locked) {
                                    changed = true;
                                }
                                ui.add_space(10.0);
                                studio_tall_lr_meter(ui, 44.0, fader_h, ch_db, ch_db, ch_db, ch_db);
                            });

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if console_button(ui, "MUTE", ch.mute, ACCENT_ROSE, locked).clicked() {
                                    ch.mute = !ch.mute;
                                    changed = true;
                                }
                                if console_button(ui, "SOLO", ch.solo, ACCENT_AMBER, locked).clicked() {
                                    ch.solo = !ch.solo;
                                    changed = true;
                                }
                                if console_button(ui, "FX", ch.fx_enabled, ACCENT_CYAN, locked).clicked() {
                                    ch.fx_enabled = !ch.fx_enabled;
                                    changed = true;
                                }
                            });
                            ui.add_space(3.0);
                            ui.horizontal(|ui| {
                                if console_button(ui, "PAD", ch.pad_db, ACCENT_AMBER, locked).clicked() {
                                    ch.pad_db = !ch.pad_db;
                                    changed = true;
                                }
                                if console_button(ui, "POL", ch.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                    ch.polarity_inverted = !ch.polarity_inverted;
                                    changed = true;
                                }
                                if console_button(ui, "EDIT EQ", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                                    sel.selected_channel = i;
                                    sel.inputs_subtab = 1;
                                }
                            });
                        });
                }
            });
        }

        // Sub-tab 1: Channel Conditioning, 3-Band EQ & Dynamics (ZERO SCROLL!)
        1 => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("CHANNEL:").monospace().size(9.5).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    if console_button(ui, &format!("CH {} · {}", i + 1, c.name), sel.selected_channel == i, ACCENT_VIOLET_BRIGHT, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(8.0);
            let ch = &mut state.channels[sel.selected_channel];
            let card_h = (total_h - 38.0).max(300.0);
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(200.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Card 1: Input Stage & Preamp
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.set_max_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.label(RichText::new("INPUT STAGE & PREAMP").monospace().size(11.0).strong().color(ACCENT_CYAN));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "PREAMP", &mut ch.gain_db, -24.0, 24.0, 0.0, "dB", ACCENT_CYAN, 48.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "HPF CUT", &mut ch.hpf_hz, 20.0, 300.0, 20.0, "Hz", ACCENT_AMBER, 48.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "FADER", &mut ch.fader_db, -48.0, 12.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 48.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_EMERALD, 48.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if console_button(ui, "-20 dB PAD", ch.pad_db, ACCENT_AMBER, locked).clicked() {
                                ch.pad_db = !ch.pad_db;
                                changed = true;
                            }
                            if console_button(ui, "POLARITY 180", ch.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                ch.polarity_inverted = !ch.polarity_inverted;
                                changed = true;
                            }
                        });
                    });

                // Card 2: 3-Band Channel Tone EQ
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.set_max_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.label(RichText::new("3-BAND CHANNEL TONE EQ").monospace().size(11.0).strong().color(ACCENT_EMERALD));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "LOW 100Hz", &mut ch.eq_low_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 48.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "HIGH 8kHz", &mut ch.eq_high_db, -15.0, 15.0, 0.0, "dB", ACCENT_CYAN, 48.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "MID GAIN", &mut ch.eq_mid_db, -15.0, 15.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 48.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "MID FREQ", &mut ch.eq_mid_freq_hz, 200.0, 5000.0, 1200.0, "Hz", ACCENT_AMBER, 48.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(12.0);
                        if console_button(ui, "FLATTEN CHANNEL EQ", false, ACCENT_EMERALD, locked).clicked() {
                            ch.eq_low_db = 0.0;
                            ch.eq_mid_db = 0.0;
                            ch.eq_high_db = 0.0;
                            changed = true;
                        }
                    });

                // Card 3: Channel Dynamics
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.set_max_size(Vec2::new(col_w - 24.0, card_h - 24.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("CHANNEL COMPRESSOR").monospace().size(11.0).strong().color(ACCENT_AMBER));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut ch.comp_enabled, locked) {
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "THRESH", &mut ch.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 50.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "RATIO", &mut ch.comp_ratio, 1.0, 12.0, 3.0, ":1", ACCENT_ROSE, 50.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("64-bit RMS opto-VCA dynamics stage with zero algorithmic delay and click-free bypass.")
                                .size(10.0)
                                .color(TEXT_MUTED),
                        );
                    });
            });
        }

        // Sub-tab 2: 12-Pedal FX Bay (Left 56% 4x3 Pedalboard | Right 44% Active Pedal Controls — ZERO SCROLL!)
        _ => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("CHANNEL:").monospace().size(9.5).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    if console_button(ui, &format!("CH {} · {}", i + 1, c.name), sel.selected_channel == i, ACCENT_VIOLET_BRIGHT, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(8.0);
            let ch = &mut state.channels[sel.selected_channel];
            let card_h = (total_h - 38.0).max(300.0);
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.56).max(340.0);
            let right_w = (total_w - gap - left_w).max(260.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left: 4 x 3 Stompbox Pedalboard
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(left_w - 24.0, card_h - 24.0));
                        ui.set_max_size(Vec2::new(left_w - 24.0, card_h - 24.0));

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("12-PEDAL FX RACK (ZERO-FFT REAL-TIME)").monospace().size(11.0).strong().color(ACCENT_VIOLET_BRIGHT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut ch.fx_enabled, locked) {
                                    changed = true;
                                }
                                ui.label(RichText::new("FX BAY").monospace().size(9.5).color(TEXT_MUTED));
                            });
                        });
                        ui.add_space(10.0);
                        let tile_w = ((left_w - 48.0) / 3.0).max(96.0);
                        for row in 0..4 {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                for col in 0..3 {
                                    let (id, label, color) = PEDAL_SPEC[row * 3 + col];
                                    let engaged = ch.fx_slots.get(id).map(|s| s.engaged).unwrap_or(false);
                                    let is_sel = sel.selected_pedal == id;
                                    let resp = pedal_tile(ui, label, engaged, is_sel, color, tile_w);
                                    if resp.clicked() {
                                        sel.selected_pedal = id.to_string();
                                    }
                                    if resp.double_clicked() && !locked {
                                        if let Some(slot) = ch.fx_slots.get_mut(id) {
                                            slot.engaged = !slot.engaged;
                                            ch.fx_enabled = true;
                                            changed = true;
                                        }
                                    }
                                }
                            });
                            ui.add_space(8.0);
                        }
                        ui.label(
                            RichText::new("Click any pedal to inspect parameters · Double-click to engage/bypass")
                                .size(9.5)
                                .color(TEXT_MUTED),
                        );
                    });

                // Right: Active Pedal Parameter Controls
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(right_w - 24.0, card_h - 24.0));
                        ui.set_max_size(Vec2::new(right_w - 24.0, card_h - 24.0));

                        let (_, pname, pcol) = PEDAL_SPEC
                            .iter()
                            .find(|(id, _, _)| *id == sel.selected_pedal)
                            .copied()
                            .unwrap_or(("reverb", "FDN Reverb", ACCENT_VIOLET_BRIGHT));
                        if let Some(slot) = ch.fx_slots.get_mut(&sel.selected_pedal) {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(pname.to_uppercase()).monospace().size(12.0).strong().color(pcol));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if pill_toggle_switch(ui, &mut slot.engaged, locked) {
                                        if slot.engaged {
                                            ch.fx_enabled = true;
                                        }
                                        changed = true;
                                    }
                                    ui.label(RichText::new("ENGAGE").monospace().size(9.5).color(TEXT_MUTED));
                                });
                            });
                            ui.add_space(10.0);
                            let keys: Vec<String> = slot.params.keys().cloned().collect();
                            for chunk in keys.chunks(3) {
                                ui.horizontal(|ui| {
                                    for k in chunk {
                                        if let Some(val) = slot.params.get_mut(k) {
                                            let (mn, mx, unit) = match k.as_str() {
                                                "threshold" => (-60.0, 0.0, "dB"),
                                                "range" => (-60.0, 0.0, "dB"),
                                                "ratio" => (1.0, 12.0, ":1"),
                                                "attack" | "predelay" | "delayMs" => (0.5, 100.0, "ms"),
                                                "release" => (20.0, 500.0, "ms"),
                                                "frequency" | "tone" | "highCut" => (200.0, 12000.0, "Hz"),
                                                "lowCut" => (20.0, 600.0, "Hz"),
                                                "decay" => (0.3, 6.5, "s"),
                                                "bpm" => (60.0, 200.0, ""),
                                                "drive" => (1.0, 14.0, ""),
                                                "rate" => (0.1, 10.0, "Hz"),
                                                "q" => (0.5, 10.0, ""),
                                                "makeup" => (0.0, 12.0, "dB"),
                                                "type" | "mode" | "waveform" | "subdivision" => (0.0, 3.0, ""),
                                                _ => (0.0, 1.0, ""),
                                            };
                                            if rotary_knob(ui, &k.to_uppercase(), val, mn, mx, *val, unit, pcol, 42.0, locked) {
                                                changed = true;
                                            }
                                        }
                                    }
                                });
                                ui.add_space(6.0);
                            }
                        }
                    });
            });
        }
    }

    changed
}

// ===========================================================================
// 2. DSP WORKSPACE (`Clarity Kitchen` | `Bus Dynamics & Delay` | `31-Band GEQ`)
// ===========================================================================
pub fn render_workspace_dsp(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    telemetry: &SignalTelemetry,
    spectrum: &SpectrumData,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Master DSP Engine",
        "64-bit Clarity Kitchen, Zero-Latency Bus Dynamics, Alignment Delay & 31-Band Graphic EQ",
        Some((
            &mut sel.dsp_subtab,
            &["Clarity Kitchen", "Bus Dynamics & Delay", "31-Band GEQ"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(400.0);
    let locked = sel.locked;

    match sel.dsp_subtab {
        // Sub-tab 0: Clarity Kitchen + Live Spectrum (ZERO SCROLL!)
        0 => {
            let plot_h = (total_h * 0.42).clamp(135.0, 230.0);
            frequency_plot(
                ui,
                plot_h,
                &spectrum.frequencies,
                &spectrum.post_db,
                None,
                None,
                ACCENT_CYAN,
                "MASTER BUS POST-DSP RTA SPECTRUM (20 Hz – 20 kHz)",
            );
            ui.add_space(10.0);

            let card_h = (total_h - plot_h - 10.0).max(200.0);
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, card_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, card_h - 24.0));

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("CLARITY KITCHEN — PSYCHOACOUSTIC ENHANCEMENT")
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(ACCENT_VIOLET_BRIGHT),
                        );
                        ui.add_space(8.0);
                        for (id, lbl) in [
                            ("studio-clarity", "Studio"),
                            ("pc-speaker-pro", "PC Speaker"),
                            ("broadcast-voice", "Voice"),
                            ("live-worship", "Worship"),
                            ("reference-pure", "Pure Off"),
                        ] {
                            let active = state.clarity.profile == id;
                            if console_button(ui, lbl, active, ACCENT_CYAN, locked).clicked() {
                                state.clarity = ClarityModel::preset(id);
                                changed = true;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut state.clarity.enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("ACTIVE").monospace().size(9.5).color(TEXT_MUTED));
                        });
                    });

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let knob_sz = ((total_w - 180.0) / 6.0).clamp(44.0, 62.0);
                        if rotary_knob(ui, "DE-MUD", &mut state.clarity.de_mud_pct, 0.0, 100.0, 45.0, "%", ACCENT_AMBER, knob_sz, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "FOCUS", &mut state.clarity.focus_pct, 0.0, 100.0, 38.0, "%", ACCENT_CYAN, knob_sz, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "AIR SILK", &mut state.clarity.air_silk_pct, 0.0, 100.0, 35.0, "%", ACCENT_SKY, knob_sz, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "DEEP BASS", &mut state.clarity.deep_bass_pct, 0.0, 100.0, 30.0, "%", ACCENT_EMERALD, knob_sz, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "GLUE", &mut state.clarity.glue_pct, 0.0, 100.0, 35.0, "%", ACCENT_VIOLET_BRIGHT, knob_sz, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "SPACE", &mut state.clarity.space_pct, 0.0, 100.0, 35.0, "%", ACCENT_FUCHSIA, knob_sz, locked) {
                            changed = true;
                        }
                    });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if console_button(ui, "SMALL SPEAKER GUARD", state.clarity.small_speaker_guard, ACCENT_EMERALD, locked).clicked() {
                            state.clarity.small_speaker_guard = !state.clarity.small_speaker_guard;
                            changed = true;
                        }
                        if console_button(ui, "AUTO LOUDNESS MATCH", state.clarity.auto_loudness_match, ACCENT_CYAN, locked).clicked() {
                            state.clarity.auto_loudness_match = !state.clarity.auto_loudness_match;
                            changed = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "LUFS {:.1} | TP {:.1} dBTP | GR {:.1} dB",
                                    telemetry.short_term_lufs,
                                    telemetry.true_peak_dbtp,
                                    telemetry.gain_reduction_db
                                ))
                                .monospace()
                                .size(10.0)
                                .color(ACCENT_CYAN),
                            );
                        });
                    });
                });
        }

        // Sub-tab 1: Bus Dynamics, True-Peak Limiter (Zero-Latency) & Master Delay (ZERO SCROLL!)
        1 => {
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            let card_h = total_h.max(360.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Card 1: Noise Gate & Mains Conditioning
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.set_max_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("NOISE GATE").monospace().size(10.5).strong().color(ACCENT_EMERALD));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut state.gate_enabled, locked) {
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "THRESH", &mut state.gate_threshold_db, -80.0, -10.0, -50.0, "dB", ACCENT_EMERALD, 40.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "RANGE", &mut state.gate_range_db, -60.0, 0.0, -30.0, "dB", ACCENT_CYAN, 40.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(14.0);
                        ui.label(RichText::new("CLEAN STANDBY & HUM").monospace().size(9.5).color(TEXT_MUTED));
                        ui.add_space(4.0);
                        if console_button(ui, "DC BLOCKER", state.dc_blocker_enabled, ACCENT_CYAN, locked).clicked() {
                            state.dc_blocker_enabled = !state.dc_blocker_enabled;
                            changed = true;
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            for (k, lbl) in [("off", "OFF"), ("50hz", "50Hz"), ("60hz", "60Hz")] {
                                if console_button(ui, lbl, state.mains_hum_notch == k, ACCENT_AMBER, locked).clicked() {
                                    state.mains_hum_notch = k.into();
                                    changed = true;
                                }
                            }
                        });
                    });

                // Card 2: De-Esser & Stereo Width
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.set_max_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("DE-ESSER").monospace().size(10.5).strong().color(ACCENT_CYAN));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut state.de_esser_enabled, locked) {
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "FREQ", &mut state.de_esser_hz, 3000.0, 10000.0, 6500.0, "Hz", ACCENT_CYAN, 40.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "THRESH", &mut state.de_esser_threshold_db, -45.0, 0.0, -22.0, "dB", ACCENT_SKY, 40.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(14.0);
                        ui.label(RichText::new("IMAGING & POLARITY").monospace().size(9.5).color(TEXT_MUTED));
                        ui.add_space(4.0);
                        if rotary_knob(ui, "WIDTH", &mut state.stereo_width, 0.0, 2.0, 1.0, "x", ACCENT_VIOLET_BRIGHT, 40.0, locked) {
                            changed = true;
                        }
                        if console_button(ui, "MASTER POLARITY 180", state.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                            state.polarity_inverted = !state.polarity_inverted;
                            changed = true;
                        }
                    });

                // Card 3: Bus Compressor
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.set_max_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("BUS COMPRESSOR").monospace().size(10.5).strong().color(ACCENT_AMBER));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut state.comp_enabled, locked) {
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "THRESH", &mut state.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 40.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "RATIO", &mut state.comp_ratio, 1.0, 12.0, 2.5, ":1", ACCENT_ROSE, 40.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "ATTACK", &mut state.comp_attack_ms, 0.5, 100.0, 12.0, "ms", ACCENT_CYAN, 40.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "MAKEUP", &mut state.comp_makeup_db, 0.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 40.0, locked) {
                                changed = true;
                            }
                        });
                    });

                // Card 4: True-Peak Limiter (Zero-Latency) & Intentional Master Delay
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.set_max_size(Vec2::new(col_w - 22.0, card_h - 22.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("TRUE-PEAK LIMITER").monospace().size(10.5).strong().color(ACCENT_ROSE));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut state.limiter_enabled, locked) {
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if rotary_knob(ui, "CEILING", &mut state.limiter_ceiling_db, -12.0, -0.1, -1.0, "dB", ACCENT_ROSE, 40.0, locked) {
                                changed = true;
                            }
                            if rotary_knob(ui, "RELEASE", &mut state.limiter_release_ms, 20.0, 400.0, 80.0, "ms", ACCENT_AMBER, 40.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if pill_toggle_switch(ui, &mut state.zero_latency_mode, locked) {
                                changed = true;
                            }
                            ui.label(
                                RichText::new(if state.zero_latency_mode {
                                    "Zero-Latency (0.0 ms)"
                                } else {
                                    "Mastering Lookahead (5 ms)"
                                })
                                .monospace()
                                .size(9.5)
                                .color(if state.zero_latency_mode { ACCENT_EMERALD } else { ACCENT_AMBER }),
                            );
                        });
                        ui.add_space(10.0);
                        ui.label(RichText::new("INTENTIONAL MASTER DELAY").monospace().size(9.5).color(TEXT_MUTED));
                        if rotary_knob(ui, "DELAY", &mut state.master_delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_VIOLET_BRIGHT, 40.0, locked) {
                            changed = true;
                        }
                    });
            });
        }

        // Sub-tab 2: Full-Width 31-Band Graphic EQ (ZERO SCROLL!)
        _ => {
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, total_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, total_h - 24.0));

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("31-BAND 1/3-OCTAVE ISO GRAPHIC EQUALIZER (20 Hz – 20 kHz)")
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(ACCENT_CYAN),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_button(ui, "FLATTEN ALL", false, ACCENT_AMBER, locked).clicked() {
                                state.geq31_gains.fill(0.0);
                                changed = true;
                            }
                            if pill_toggle_switch(ui, &mut state.geq31_enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("ENABLE GEQ").monospace().size(9.5).color(TEXT_MUTED));
                        });
                    });

                    ui.add_space(10.0);
                    let inner_w = (total_w - 40.0).max(560.0);
                    let band_w = (inner_w / 31.0).max(16.0);
                    let slider_h = (total_h - 110.0).clamp(150.0, 320.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (i, &hz) in ISO_31_HZ.iter().enumerate() {
                            if i >= state.geq31_gains.len() {
                                break;
                            }
                            ui.allocate_ui_with_layout(
                                Vec2::new(band_w, slider_h + 36.0),
                                Layout::top_down(Align::Center),
                                |ui| {
                                    let g = &mut state.geq31_gains[i];
                                    ui.label(
                                        RichText::new(format!("{:+.0}", *g))
                                            .monospace()
                                            .size(8.0)
                                            .color(if g.abs() > 0.2 { ACCENT_CYAN } else { TEXT_MUTED }),
                                    );
                                    if fader_slider(ui, g, -12.0, 12.0, 0.0, slider_h, ACCENT_CYAN, locked) {
                                        changed = true;
                                    }
                                    let lbl = if hz >= 1000.0 {
                                        format!("{}k", (hz / 1000.0) as u32)
                                    } else {
                                        format!("{}", hz as u32)
                                    };
                                    ui.label(RichText::new(lbl).monospace().size(7.5).color(TEXT_MUTED));
                                },
                            );
                        }
                    });
                });
        }
    }

    changed
}

// ===========================================================================
// 3. OUTPUT EQ WORKSPACE (20-Band Per-Rail PEQ — ZERO SCROLL!)
// ===========================================================================
pub fn render_workspace_output_eq(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    spectrum: &SpectrumData,
    sample_rate: u32,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Output Parametric EQ",
        "Independent 20-band 64-bit SVF Parametric EQ per output rail (zero bleed across zones)",
        Some((&mut sel.selected_eq_bank, &["Bands 1 – 10", "Bands 11 – 20"])),
    );

    if sel.selected_zone >= state.zones.len() {
        sel.selected_zone = 0;
    }
    let locked = sel.locked;

    // Rail selector + Enable/Flatten toolbar
    ui.horizontal(|ui| {
        render_rail_selector_row(ui, state, &mut sel.selected_zone);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let z = &mut state.zones[sel.selected_zone];
            if console_button(ui, "FLATTEN RAIL", false, ACCENT_AMBER, locked).clicked() {
                for b in &mut z.eq_bands {
                    b.gain_db = 0.0;
                }
                changed = true;
            }
            if pill_toggle_switch(ui, &mut z.eq_enabled, locked) {
                changed = true;
            }
            ui.label(RichText::new("RAIL EQ").monospace().size(9.5).color(TEXT_MUTED));
        });
    });

    ui.add_space(8.0);
    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let plot_h = (total_h * 0.46).clamp(140.0, 250.0);
    let bank_h = (total_h - plot_h - 10.0).max(175.0);

    let z = &mut state.zones[sel.selected_zone];
    let curve = eval_eq_curve(&z.eq_bands, sample_rate as f64);
    let start_idx = if sel.selected_eq_bank == 0 { 0 } else { 10 };
    let end_idx = (start_idx + 10).min(z.eq_bands.len());
    let dots: Vec<(f32, f32, usize, bool)> = z
        .eq_bands
        .iter()
        .enumerate()
        .map(|(i, b)| {
            (
                b.frequency as f32,
                b.gain_db as f32,
                i,
                i >= start_idx && i < end_idx && b.gain_db.abs() > 0.1,
            )
        })
        .collect();

    frequency_plot(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        Some(&curve),
        Some(&dots),
        ACCENT_VIOLET_BRIGHT,
        &format!("{} — 20-BAND PARAMETRIC TRANSFER CURVE ({} kHz)", z.name.to_uppercase(), sample_rate / 1000),
    );

    ui.add_space(10.0);

    // Fixed 10-column band bank (ZERO SCROLL!)
    let gap = 5.0_f32;
    let col_w = ((total_w - gap * 9.0) / 10.0).max(58.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (bi, b) in z.eq_bands.iter_mut().enumerate().take(end_idx).skip(start_idx) {
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(
                    1.0_f32,
                    if b.enabled && b.gain_db.abs() > 0.1 {
                        ACCENT_VIOLET_BRIGHT
                    } else {
                        BORDER_SUBTLE
                    },
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(4, 6))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(col_w - 8.0, bank_h - 12.0));
                    ui.set_max_size(Vec2::new(col_w - 8.0, bank_h - 12.0));
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        let b_lbl = format!("B{}", bi + 1);
                        if console_button(ui, &b_lbl, b.enabled, ACCENT_CYAN, locked).clicked() {
                            b.enabled = !b.enabled;
                            changed = true;
                        }
                        ui.add_space(2.0);
                        let freq_lbl = if b.frequency >= 1000.0 {
                            format!("{:.1}k", b.frequency / 1000.0)
                        } else {
                            format!("{:.0}Hz", b.frequency)
                        };
                        ui.label(RichText::new(freq_lbl).monospace().size(9.0).color(ACCENT_CYAN));
                        if ui
                            .add_enabled(
                                !locked,
                                egui::DragValue::new(&mut b.frequency)
                                    .range(20.0..=20000.0)
                                    .speed(5.0)
                                    .max_decimals(0),
                            )
                            .changed()
                        {
                            changed = true;
                        }

                        let fader_h = (bank_h - 120.0).clamp(52.0, 120.0);
                        if fader_slider(ui, &mut b.gain_db, -18.0, 18.0, 0.0, fader_h, ACCENT_VIOLET_BRIGHT, locked) {
                            changed = true;
                        }
                        ui.label(
                            RichText::new(format!("{:+.1}dB", b.gain_db))
                                .monospace()
                                .size(8.5)
                                .color(if b.gain_db.abs() > 0.1 { TEXT_PRIMARY } else { TEXT_MUTED }),
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Q").monospace().size(8.5).color(TEXT_MUTED));
                            if ui
                                .add_enabled(
                                    !locked,
                                    egui::DragValue::new(&mut b.q)
                                        .range(0.3..=12.0)
                                        .speed(0.05)
                                        .max_decimals(1),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        });
                    });
                });
        }
    });

    changed
}

// ===========================================================================
// 4. CROSSOVER WORKSPACE (`6–48 dB & Phase` | `3-Way LR24` | `Linear-Phase FIR`)
// ===========================================================================
pub fn render_workspace_crossover(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    spectrum: &SpectrumData,
    sample_rate: u32,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Crossover, Phase & FIR",
        "Per-rail 6–48 dB/oct Linkwitz-Riley / Butterworth / Bessel, All-Pass Phase & Partitioned FIR",
        Some((
            &mut sel.xover_subtab,
            &[
                "6–48 dB HPF/LPF & Phase",
                "3-Way LR24 & Super Bass",
                "Linear-Phase FIR",
            ],
        )),
    );

    if sel.selected_zone >= state.zones.len() {
        sel.selected_zone = 0;
    }
    let locked = sel.locked;

    render_rail_selector_row(ui, state, &mut sel.selected_zone);
    ui.add_space(8.0);

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let plot_h = (total_h * 0.45).clamp(135.0, 235.0);
    let bot_h = (total_h - plot_h - 10.0).max(175.0);

    let z = &mut state.zones[sel.selected_zone];
    let (mag_curve, phase_curve) = compute_xover_mag_phase(z, sample_rate as f64);
    crossover_mag_phase_graph(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        &mag_curve,
        &phase_curve,
        ACCENT_CYAN,
        ACCENT_AMBER,
        &format!(
            "{} — MAGNITUDE & ACOUSTIC PHASE ({} / {} · {} kHz)",
            z.name.to_uppercase(),
            z.resolved_hpf_slope().label(),
            z.resolved_lpf_slope().label(),
            sample_rate / 1000
        ),
    );
    ui.add_space(10.0);

    match sel.xover_subtab {
        // Sub-tab 0: 15-Slope HPF/LPF + 2x All-Pass Phase Alignment
        0 => {
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.56).max(340.0);
            let right_w = (total_w - gap - left_w).max(260.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left: HPF & LPF 15-Slope Filters
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(left_w - 22.0, bot_h - 22.0));
                        ui.set_max_size(Vec2::new(left_w - 22.0, bot_h - 22.0));

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("RAIL HPF & LPF (6–48 dB/oct)").monospace().size(10.5).strong().color(ACCENT_CYAN));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_toggle_switch(ui, &mut z.xover_enabled, locked) {
                                    changed = true;
                                }
                                ui.label(RichText::new("ENABLE").monospace().size(9.0).color(TEXT_MUTED));
                            });
                        });
                        ui.add_space(6.0);

                        ui.horizontal(|ui| {
                            // HPF column
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    if console_button(ui, "HPF", z.hpf_enabled, ACCENT_CYAN, locked).clicked() {
                                        z.hpf_enabled = !z.hpf_enabled;
                                        changed = true;
                                    }
                                    let mut cur_s = z.resolved_hpf_slope();
                                    egui::ComboBox::from_id_salt(("hpf_slope_cb", sel.selected_zone))
                                        .selected_text(RichText::new(cur_s.label()).monospace().size(9.5))
                                        .width(126.0)
                                        .show_ui(ui, |ui| {
                                            for s in OutputCrossoverSlope::ALL {
                                                if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                    z.hpf_slope = s.code().into();
                                                    changed = true;
                                                }
                                            }
                                        });
                                });
                                if rotary_knob(ui, "HPF FREQ", &mut z.hpf_hz, 20.0, 8000.0, 80.0, "Hz", ACCENT_CYAN, 42.0, locked) {
                                    changed = true;
                                }
                            });

                            ui.add_space(16.0);

                            // LPF column
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    if console_button(ui, "LPF", z.lpf_enabled, ACCENT_AMBER, locked).clicked() {
                                        z.lpf_enabled = !z.lpf_enabled;
                                        changed = true;
                                    }
                                    let mut cur_s = z.resolved_lpf_slope();
                                    egui::ComboBox::from_id_salt(("lpf_slope_cb", sel.selected_zone))
                                        .selected_text(RichText::new(cur_s.label()).monospace().size(9.5))
                                        .width(126.0)
                                        .show_ui(ui, |ui| {
                                            for s in OutputCrossoverSlope::ALL {
                                                if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                    z.lpf_slope = s.code().into();
                                                    changed = true;
                                                }
                                            }
                                        });
                                });
                                if rotary_knob(ui, "LPF FREQ", &mut z.lpf_hz, 60.0, 20000.0, 20000.0, "Hz", ACCENT_AMBER, 42.0, locked) {
                                    changed = true;
                                }
                            });
                        });
                    });

                // Right: 2x All-Pass Phase Alignment
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(right_w - 22.0, bot_h - 22.0));
                        ui.set_max_size(Vec2::new(right_w - 22.0, bot_h - 22.0));

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("ALL-PASS PHASE ALIGNMENT (0.00 dB)").monospace().size(10.5).strong().color(ACCENT_AMBER));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if console_button(ui, "POL 180", z.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                    z.polarity_inverted = !z.polarity_inverted;
                                    changed = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        for (idx, ap) in z.phase_ap.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if pill_toggle_switch(ui, &mut ap.enabled, locked) {
                                    changed = true;
                                }
                                ui.label(RichText::new(format!("AP{}", idx + 1)).monospace().size(9.5).strong().color(ACCENT_AMBER));
                                for (ord, lbl) in [(1u8, "1st (-180)"), (2u8, "2nd (-360)")] {
                                    if console_button(ui, lbl, ap.order == ord, ACCENT_VIOLET_BRIGHT, locked).clicked() {
                                        ap.order = ord;
                                        changed = true;
                                    }
                                }
                                if ui.add_enabled(!locked, egui::DragValue::new(&mut ap.frequency_hz).range(20.0..=20000.0).speed(5.0).suffix(" Hz")).changed() {
                                    changed = true;
                                }
                                if ap.order >= 2 && ui.add_enabled(!locked, egui::DragValue::new(&mut ap.q).range(0.3..=10.0).speed(0.05).prefix("Q ")).changed() {
                                    changed = true;
                                }
                            });
                            ui.add_space(6.0);
                        }
                    });
            });
        }

        // Sub-tab 1: Per-Rail Isolated 3-Way LR24 Crossover & Super Bass
        1 => {
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, bot_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, bot_h - 24.0));

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} — ISOLATED 3-WAY LR24 & SUPER BASS", z.name.to_uppercase()))
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(ACCENT_CYAN),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut z.three_way_enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("3-WAY ACTIVE").monospace().size(9.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "SUB/MID", &mut z.three_way_sub_mid_hz, 40.0, 300.0, 85.0, "Hz", ACCENT_AMBER, 44.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "MID/HI", &mut z.three_way_mid_high_hz, 800.0, 8000.0, 2500.0, "Hz", ACCENT_CYAN, 44.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "SUB GAIN", &mut z.three_way_sub_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_AMBER, 44.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "MID GAIN", &mut z.three_way_mid_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_EMERALD, 44.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "HI GAIN", &mut z.three_way_high_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_SKY, 44.0, locked) {
                            changed = true;
                        }
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if pill_toggle_switch(ui, &mut z.super_bass_enabled, locked) {
                                    changed = true;
                                }
                                ui.label(RichText::new("SUPER BASS").monospace().size(10.0).strong().color(ACCENT_AMBER));
                            });
                            if rotary_knob(ui, "BOOST", &mut z.super_bass_boost_db, 0.0, 12.0, 0.0, "dB", ACCENT_AMBER, 38.0, locked) {
                                changed = true;
                            }
                        });
                    });
                });
        }

        // Sub-tab 2: Per-Rail Partitioned Linear-Phase FIR Convolver
        _ => {
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, bot_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, bot_h - 24.0));

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} — PARTITIONED LINEAR-PHASE FIR CONVOLVER", z.name.to_uppercase()))
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(ACCENT_VIOLET_BRIGHT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut z.fir_enabled, locked || z.fir_kernel.is_none()) {
                                changed = true;
                            }
                            ui.label(RichText::new("FIR ACTIVE").monospace().size(9.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("TAPS:").monospace().size(9.5).color(TEXT_MUTED));
                        for t in [513usize, 1025, 2049, 4096] {
                            if console_button(ui, &format!("{t}"), sel.fir_taps_choice == t, ACCENT_CYAN, locked).clicked() {
                                sel.fir_taps_choice = t;
                            }
                        }
                        if console_button(ui, "DESIGN LINEAR-PHASE XOVER", true, ACCENT_VIOLET_BRIGHT, locked).clicked() {
                            let hpf = if z.hpf_enabled { Some(z.hpf_hz) } else { None };
                            let lpf = if z.lpf_enabled { Some(z.lpf_hz) } else { None };
                            z.fir_taps = design_linear_phase_crossover(sample_rate, sel.fir_taps_choice, hpf, lpf);
                            z.fir_label = format!("LinPhase {}t @ {}k", z.fir_taps.len(), sample_rate / 1000);
                            z.compile_fir_kernel(sample_rate);
                            z.fir_enabled = true;
                            sel.fir_status = Some(format!(
                                "Compiled {} taps (intentional FIR group delay: {:.2} ms)",
                                z.fir_taps.len(),
                                (z.fir_taps.len() as f64 * 0.5) / sample_rate as f64 * 1000.0
                            ));
                            changed = true;
                        }
                        if z.fir_kernel.is_some() && console_button(ui, "CLEAR FIR", false, ACCENT_ROSE, locked).clicked() {
                            z.fir_taps.clear();
                            z.fir_kernel = None;
                            z.fir_label.clear();
                            z.fir_enabled = false;
                            sel.fir_status = Some("FIR cleared (0.00 ms restored)".into());
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("IMPORT IR (.wav / .txt):").monospace().size(9.5).color(TEXT_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut sel.fir_import_path)
                                .desired_width((total_w - 310.0).max(180.0))
                                .hint_text("Path to rePhase / REW .wav or .txt impulse file..."),
                        );
                        if console_button(ui, "LOAD IR", false, ACCENT_EMERALD, locked).clicked() {
                            let p = sel.fir_import_path.trim().trim_matches('"');
                            let fname = Path::new(p)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Imported IR")
                                .to_string();
                            match load_impulse_file(Path::new(p)) {
                                Ok((taps, sr_opt)) => {
                                    let sr_use = sr_opt.unwrap_or(sample_rate);
                                    z.fir_taps = taps;
                                    z.fir_label = fname.clone();
                                    z.compile_fir_kernel(sr_use);
                                    z.fir_enabled = true;
                                    sel.fir_status = Some(format!(
                                        "Loaded IR '{fname}' ({} taps @ {} Hz)",
                                        z.fir_taps.len(),
                                        sr_use
                                    ));
                                    changed = true;
                                }
                                Err(e) => sel.fir_status = Some(format!("IR load error: {e}")),
                            }
                        }
                    });
                    ui.add_space(6.0);
                    let status = sel.fir_status.as_deref().unwrap_or(if z.fir_kernel.is_some() {
                        &z.fir_label
                    } else {
                        "No FIR loaded (0.00 ms zero-latency IIR mode active)."
                    });
                    ui.label(RichText::new(status).monospace().size(9.5).color(ACCENT_CYAN));
                });
        }
    }

    changed
}

// ===========================================================================
// 5. OUTPUTS WORKSPACE (`Amplifiers & Delay` | `Speaker Cabinets`) — ZERO SCROLL!
// ===========================================================================
pub fn render_workspace_outputs(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    meters: &FastMeters,
    running: bool,
    navigate_to: &mut Option<ConsoleTab>,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Output Rails & Amplifiers",
        "Independent per-rail gain, alignment delay (0–2000 ms), true-peak safety limiters & speaker status",
        Some((
            &mut sel.outputs_subtab,
            &["Amplifiers & Alignment Delay", "Speaker Cabinets & Status"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;
    let n = state.zones.len().clamp(1, 5);
    let gap = 8.0_f32;
    let col_w = ((total_w - gap * (n as f32 - 1.0)) / n as f32).max(122.0);
    let card_h = total_h.max(340.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, z) in state.zones.iter_mut().enumerate().take(n) {
            let z_db = if running && !z.mute && !z.standby {
                (meters.post_rms_db + z.level_db as f32).clamp(-60.0, 0.0)
            } else {
                -60.0
            };

            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(
                    1.0_f32,
                    if z.mute || z.standby {
                        ACCENT_ROSE
                    } else {
                        BORDER_SUBTLE
                    },
                ))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(9))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(col_w - 18.0, card_h - 18.0));
                    ui.set_max_size(Vec2::new(col_w - 18.0, card_h - 18.0));

                    ui.label(RichText::new(format!("AMP {}", i + 1)).monospace().size(9.5).color(ACCENT_CYAN));
                    ui.label(RichText::new(&z.name).size(12.0).strong().color(TEXT_PRIMARY));
                    ui.add_space(4.0);
                    horizontal_led_meter(ui, z_db, col_w - 22.0, 7.0, 14);
                    ui.add_space(8.0);

                    if sel.outputs_subtab == 0 {
                        // Amplifiers & Alignment Delay
                        if rotary_knob(ui, "TRIM", &mut z.level_db, -48.0, 12.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 38.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "DELAY", &mut z.delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_CYAN, 38.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "CEILING", &mut z.limiter_ceiling_db, -18.0, -0.1, -1.0, "dB", ACCENT_ROSE, 38.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if console_button(ui, "MUTE", z.mute, ACCENT_ROSE, locked).clicked() {
                                z.mute = !z.mute;
                                changed = true;
                            }
                            if console_button(ui, "STBY", z.standby, ACCENT_AMBER, locked).clicked() {
                                z.standby = !z.standby;
                                changed = true;
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if console_button(ui, "LIM", z.limiter_enabled, ACCENT_EMERALD, locked).clicked() {
                                z.limiter_enabled = !z.limiter_enabled;
                                changed = true;
                            }
                            if console_button(ui, "POL", z.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                z.polarity_inverted = !z.polarity_inverted;
                                changed = true;
                            }
                        });
                    } else {
                        // Speaker Cabinets & Acoustic Summary
                        let dist_m = z.delay_ms * 0.343;
                        ui.label(
                            RichText::new(format!("Role: {}", z.role.to_uppercase()))
                                .monospace()
                                .size(9.5)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("HPF: {}", if z.xover_enabled && z.hpf_enabled { format!("{:.0} Hz ({})", z.hpf_hz, z.resolved_hpf_slope().code()) } else { "OFF".into() }))
                                .monospace()
                                .size(9.5)
                                .color(ACCENT_CYAN),
                        );
                        ui.label(
                            RichText::new(format!("LPF: {}", if z.xover_enabled && z.lpf_enabled { format!("{:.0} Hz ({})", z.lpf_hz, z.resolved_lpf_slope().code()) } else { "OFF".into() }))
                                .monospace()
                                .size(9.5)
                                .color(ACCENT_AMBER),
                        );
                        ui.label(
                            RichText::new(format!("Delay: {:.2} ms ({:.2} m)", z.delay_ms, dist_m))
                                .monospace()
                                .size(9.5)
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(format!(
                                "FIR: {}",
                                if z.fir_enabled && z.fir_kernel.is_some() {
                                    z.fir_label.as_str()
                                } else {
                                    "0.0 ms IIR"
                                }
                            ))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_VIOLET_BRIGHT),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Feed: {}",
                                if z.matrix_enabled { "N x M Matrix" } else { "Master Bus" }
                            ))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_EMERALD),
                        );
                        ui.add_space(10.0);
                        if console_button(ui, "Edit Rail EQ", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        ui.add_space(4.0);
                        if console_button(ui, "Edit Crossover", false, ACCENT_CYAN, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::Crossover);
                        }
                    }
                });
        }
    });

    changed
}

// ===========================================================================
// 6. ROUTING WORKSPACE (`Hardware I/O` | `N x M Matrix` | `Room Calibration` | `Diagnostics`)
// ===========================================================================
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_routing(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    cal: &mut CalibrationUiState,
    devices: &[EngineDeviceInfo],
    diag: &CallbackStats,
    ram_mb: f32,
    running: bool,
    render_mode: &str,
    sample_rate: u32,
    rescan: &mut bool,
    save_now: &mut bool,
    trigger_sweep: &mut bool,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Routing, Matrix & Calibration",
        "Multichannel ASIO/USB hardware patching, N x M Matrix mixer, Room Auto-Calibration & Latency Audit",
        Some((
            &mut sel.routing_subtab,
            &[
                "Hardware & Multichannel I/O",
                "N x M Matrix",
                "Room Calibration (ATM)",
                "Engine Diagnostics",
            ],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    match sel.routing_subtab {
        // Sub-tab 0: Hardware Endpoints & Discrete Multichannel ASIO/USB Patchbay (ZERO SCROLL!)
        0 => {
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.40).max(260.0);
            let right_w = (total_w - gap - left_w).max(360.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left Card: Primary Audio Interface & Engine Settings
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(left_w - 24.0, total_h - 24.0));
                        ui.set_max_size(Vec2::new(left_w - 24.0, total_h - 24.0));

                        ui.label(RichText::new("PRIMARY AUDIO INTERFACE").monospace().size(11.0).strong().color(ACCENT_CYAN));
                        ui.add_space(8.0);
                        let cur_out = if state.output_endpoint_id.is_empty() || state.output_endpoint_id == "default" {
                            "System Default Render".to_string()
                        } else {
                            devices
                                .iter()
                                .find(|d| d.id == state.output_endpoint_id)
                                .map(|d| d.label.clone())
                                .unwrap_or_else(|| state.output_endpoint_id.clone())
                        };
                        egui::ComboBox::from_id_salt("primary_out_dev")
                            .selected_text(RichText::new(cur_out).size(10.5))
                            .width((left_w - 30.0).max(180.0))
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_value(
                                        &mut state.output_endpoint_id,
                                        "default".to_string(),
                                        "System Default Render",
                                    )
                                    .clicked()
                                {
                                    changed = true;
                                }
                                for dev in devices.iter().filter(|d| d.direction == "render") {
                                    if ui
                                        .selectable_value(
                                            &mut state.output_endpoint_id,
                                            dev.id.clone(),
                                            &dev.label,
                                        )
                                        .clicked()
                                    {
                                        changed = true;
                                    }
                                }
                            });

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if pill_toggle_switch(ui, &mut state.exclusive_mode, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("WASAPI Exclusive Mode (~2.7 ms)").size(10.5).color(TEXT_PRIMARY));
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if pill_toggle_switch(ui, &mut state.isolation_enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("Desktop Source Isolation").size(10.5).color(TEXT_PRIMARY));
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if pill_toggle_switch(ui, &mut state.zero_latency_mode, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("Zero-Latency Out-of-Box (0.0 ms DSP)").size(10.5).color(ACCENT_EMERALD));
                        });

                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if console_button(ui, "RESCAN DEVICES", false, ACCENT_CYAN, false).clicked() {
                                *rescan = true;
                            }
                            if console_button(ui, "SAVE SESSION", false, ACCENT_EMERALD, false).clicked() {
                                *save_now = true;
                            }
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!(
                                "Detected {} Windows WASAPI / ASIO endpoints.",
                                devices.len()
                            ))
                            .monospace()
                            .size(9.5)
                            .color(TEXT_MUTED),
                        );
                    });

                // Right Card: Per-Rail Output Endpoint + Discrete Multichannel Ch Pair Table
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(right_w - 24.0, total_h - 24.0));
                        ui.set_max_size(Vec2::new(right_w - 24.0, total_h - 24.0));

                        ui.label(
                            RichText::new("DISCRETE MULTICHANNEL & MULTI-DAC RAIL PATCHBAY")
                                .monospace()
                                .size(11.0)
                                .strong()
                                .color(ACCENT_VIOLET_BRIGHT),
                        );
                        ui.label(
                            RichText::new("Assign each rail to its own USB/ASIO stereo pair (Ch 1–2 .. Ch 15–16) or independent DAC.")
                                .size(10.0)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(10.0);

                        for (zi, z) in state.zones.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    Vec2::new(112.0, 22.0),
                                    egui::Label::new(
                                        RichText::new(&z.name)
                                            .size(10.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    ),
                                );
                                let dev_lbl = if z.hardware_output_id.is_empty() {
                                    "Primary Interface".to_string()
                                } else if z.hardware_output_id == "default" {
                                    "Primary Default".to_string()
                                } else {
                                    devices
                                        .iter()
                                        .find(|d| d.id == z.hardware_output_id)
                                        .map(|d| d.label.clone())
                                        .unwrap_or_else(|| z.hardware_output_id.clone())
                                };
                                egui::ComboBox::from_id_salt(("rail_hw_ep", zi))
                                    .selected_text(RichText::new(dev_lbl).size(9.5))
                                    .width((right_w - 270.0).clamp(120.0, 210.0))
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_value(&mut z.hardware_output_id, String::new(), "Primary Interface").clicked() {
                                            changed = true;
                                        }
                                        for dev in devices.iter().filter(|d| d.direction == "render") {
                                            if ui.selectable_value(&mut z.hardware_output_id, dev.id.clone(), &dev.label).clicked() {
                                                changed = true;
                                            }
                                        }
                                    });

                                let pair_lbl = if z.output_channel_pair.is_empty() {
                                    "Auto (Ch 1-2)".to_string()
                                } else {
                                    z.output_channel_pair.replace("channels-", "Ch ")
                                };
                                egui::ComboBox::from_id_salt(("rail_ch_pair", zi))
                                    .selected_text(RichText::new(pair_lbl).monospace().size(9.5))
                                    .width(106.0)
                                    .show_ui(ui, |ui| {
                                        for (code, label) in [
                                            ("", "Auto (Ch 1-2)"),
                                            ("channels-0-1", "Ch 1-2"),
                                            ("channels-2-3", "Ch 3-4"),
                                            ("channels-4-5", "Ch 5-6"),
                                            ("channels-6-7", "Ch 7-8"),
                                            ("channels-8-9", "Ch 9-10"),
                                            ("channels-10-11", "Ch 11-12"),
                                            ("channels-12-13", "Ch 13-14"),
                                            ("channels-14-15", "Ch 15-16"),
                                        ] {
                                            if ui.selectable_value(&mut z.output_channel_pair, code.to_string(), label).clicked() {
                                                changed = true;
                                            }
                                        }
                                    });
                            });
                            ui.add_space(6.0);
                        }
                    });
            });
        }

        // Sub-tab 1: True N x M Full Routing Matrix (ZERO SCROLL!)
        1 => {
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, total_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, total_h - 24.0));

                    ui.label(
                        RichText::new("TRUE N x M FULL ROUTING MATRIX (INDEPENDENT INPUT -> RAIL SUBMIXES)")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(ACCENT_VIOLET_BRIGHT),
                    );
                    ui.label(
                        RichText::new("Switch any output rail to MATRIX mode to build an independent custom mix from any input channel with zero clicks.")
                            .size(10.0)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);

                    let n_in = state.channels.len().min(4);
                    let cell_w = ((total_w - 260.0) / n_in.max(1) as f32).clamp(95.0, 180.0);

                    // Column headers
                    ui.horizontal(|ui| {
                        ui.add_sized(Vec2::new(130.0, 22.0), egui::Label::new(RichText::new("OUTPUT RAIL").monospace().size(9.5).color(TEXT_MUTED)));
                        ui.add_sized(Vec2::new(84.0, 22.0), egui::Label::new(RichText::new("FEED MODE").monospace().size(9.5).color(TEXT_MUTED)));
                        for (ci, ch) in state.channels.iter().enumerate().take(n_in) {
                            ui.add_sized(
                                Vec2::new(cell_w, 22.0),
                                egui::Label::new(
                                    RichText::new(format!("CH {}: {}", ci + 1, ch.name))
                                        .monospace()
                                        .size(9.5)
                                        .color(ACCENT_CYAN),
                                ),
                            );
                        }
                    });
                    ui.separator();
                    ui.add_space(4.0);

                    for z in &mut state.zones {
                        if z.matrix_sends_db.len() < n_in {
                            z.matrix_sends_db.resize(n_in, -96.0);
                        }
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                Vec2::new(130.0, 28.0),
                                egui::Label::new(RichText::new(&z.name).size(10.5).strong().color(TEXT_PRIMARY)),
                            );
                            let mode_lbl = if z.matrix_enabled { "MATRIX" } else { "MASTER" };
                            if ui
                                .add_sized(
                                    Vec2::new(78.0, 24.0),
                                    egui::Button::new(RichText::new(mode_lbl).monospace().size(9.5).strong().color(Color32::WHITE))
                                        .fill(if z.matrix_enabled { ACCENT_VIOLET } else { Color32::from_rgb(30, 40, 62) })
                                        .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                                && !locked
                            {
                                z.matrix_enabled = !z.matrix_enabled;
                                changed = true;
                            }
                            ui.add_space(6.0);
                            for ci in 0..n_in {
                                let send = &mut z.matrix_sends_db[ci];
                                let is_on = *send > -79.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(cell_w, 28.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        if console_button(
                                            ui,
                                            if is_on { "ON" } else { "OFF" },
                                            is_on && z.matrix_enabled,
                                            ACCENT_EMERALD,
                                            locked || !z.matrix_enabled,
                                        )
                                        .clicked()
                                        {
                                            *send = if is_on { -96.0 } else { 0.0 };
                                            changed = true;
                                        }
                                        if ui
                                            .add_enabled(
                                                !locked && z.matrix_enabled,
                                                egui::DragValue::new(send)
                                                    .range(-96.0..=12.0)
                                                    .speed(0.5)
                                                    .suffix(" dB")
                                                    .max_decimals(1),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    },
                                );
                            }
                        });
                        ui.add_space(6.0);
                    }
                });
        }

        // Sub-tab 2: Integrated Room Auto-Calibration Studio (ATM + TuneEQ + 2049-Tap FIR — ZERO SCROLL!)
        2 => {
            if cal.target_zone_idx >= state.zones.len() {
                cal.target_zone_idx = 0;
            }
            egui::Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(total_w - 24.0, total_h - 24.0));
                    ui.set_max_size(Vec2::new(total_w - 24.0, total_h - 24.0));

                    // Row 1: Target Rail + Measurement Mic + Target Curve + Run Sweep CTA
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("RAIL:").monospace().size(9.5).color(TEXT_MUTED));
                        let z_name = state.zones[cal.target_zone_idx].name.clone();
                        egui::ComboBox::from_id_salt("cal_rail_cb")
                            .selected_text(RichText::new(z_name).monospace().size(9.5))
                            .width(126.0)
                            .show_ui(ui, |ui| {
                                for (i, z) in state.zones.iter().enumerate() {
                                    ui.selectable_value(&mut cal.target_zone_idx, i, &z.name);
                                }
                            });

                        ui.label(RichText::new("MIC:").monospace().size(9.5).color(TEXT_MUTED));
                        let mic_lbl = if cal.mic_endpoint_id == "default" {
                            "Default Mic".to_string()
                        } else {
                            devices
                                .iter()
                                .find(|d| d.id == cal.mic_endpoint_id)
                                .map(|d| d.label.clone())
                                .unwrap_or_else(|| cal.mic_endpoint_id.clone())
                        };
                        egui::ComboBox::from_id_salt("cal_mic_cb")
                            .selected_text(RichText::new(mic_lbl).monospace().size(9.5))
                            .width(142.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cal.mic_endpoint_id, "default".into(), "Default Capture Mic");
                                for dev in devices.iter().filter(|d| d.direction == "capture") {
                                    ui.selectable_value(&mut cal.mic_endpoint_id, dev.id.clone(), &dev.label);
                                }
                            });

                        ui.label(RichText::new("CURVE:").monospace().size(9.5).color(TEXT_MUTED));
                        egui::ComboBox::from_id_salt("cal_curve_cb")
                            .selected_text(RichText::new(cal.target_preset.label()).monospace().size(9.0))
                            .width(148.0)
                            .show_ui(ui, |ui| {
                                for p in TargetCurvePreset::ALL {
                                    ui.selectable_value(&mut cal.target_preset, p, p.label());
                                }
                            });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let lbl = if cal.running {
                                "SWEEPING (2s)..."
                            } else {
                                "RUN 2s SWEEP"
                            };
                            if console_button(
                                ui,
                                lbl,
                                true,
                                if cal.running { ACCENT_AMBER } else { ACCENT_EMERALD },
                                cal.running,
                            )
                            .clicked()
                            {
                                *trigger_sweep = true;
                            }
                        });
                    });

                    ui.add_space(6.0);
                    // Row 2: UMIK-1 Calibration .txt loader
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("UMIK-1 / MIC CAL (.txt):").monospace().size(9.5).color(TEXT_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut cal.mic_cal_path)
                                .desired_width((total_w - 320.0).max(160.0))
                                .hint_text("Optional UMIK-1 / Dayton EMM-6 calibration .txt file..."),
                        );
                        if console_button(ui, "LOAD CAL", false, ACCENT_CYAN, false).clicked() {
                            let p = cal.mic_cal_path.trim().trim_matches('"');
                            match MicCalibration::from_file(Path::new(p)) {
                                Ok(c) => {
                                    cal.status_msg = Some(format!(
                                        "Loaded mic calibration '{}' ({} pts)",
                                        c.name,
                                        c.points.len()
                                    ));
                                    cal.mic_cal = Some(c);
                                }
                                Err(e) => cal.status_msg = Some(format!("Mic cal error: {e}")),
                            }
                        }
                        if cal.mic_cal.is_some() && console_button(ui, "CLEAR", false, ACCENT_ROSE, false).clicked() {
                            cal.mic_cal = None;
                            cal.status_msg = Some("Mic calibration cleared".into());
                        }
                    });

                    ui.add_space(6.0);
                    let graph_h = (total_h - 165.0).clamp(130.0, 260.0);
                    if let Some(res) = cal.result.clone() {
                        calibration_response_graph(
                            ui,
                            graph_h,
                            &res.freqs_hz,
                            &res.measured_db,
                            &res.target_db,
                            &res.predicted_db,
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "ATM: {:.2} ms ({:.2} m) | CONF: {:.0}% | RMS: {:.1} -> {:.1} dB",
                                    res.detected_delay_ms,
                                    res.detected_distance_m,
                                    res.confidence_pct,
                                    res.rms_error_before_db,
                                    res.rms_error_after_db
                                ))
                                .monospace()
                                .size(9.5)
                                .strong()
                                .color(ACCENT_EMERALD),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let z = &mut state.zones[cal.target_zone_idx];
                                if console_button(ui, "APPLY 2049t FIR", true, ACCENT_VIOLET_BRIGHT, locked).clicked() {
                                    z.fir_taps = design_room_eq_fir(
                                        res.sample_rate,
                                        2049,
                                        &res.freqs_hz,
                                        &res.fir_correction_db,
                                    );
                                    z.fir_label = format!("RoomCal {}t", z.fir_taps.len());
                                    z.compile_fir_kernel(res.sample_rate);
                                    z.fir_enabled = true;
                                    changed = true;
                                    *toast_out = Some(format!("Applied 2049-tap Room FIR to {}", z.name));
                                }
                                if console_button(ui, &format!("APPLY TuneEQ ({})", res.suggested_eq.len()), true, ACCENT_EMERALD, locked).clicked() {
                                    z.eq_enabled = true;
                                    for b in &mut z.eq_bands {
                                        b.gain_db = 0.0;
                                    }
                                    for (i, s) in res.suggested_eq.iter().enumerate() {
                                        let slot = i + 1;
                                        if slot < z.eq_bands.len().saturating_sub(1) {
                                            z.eq_bands[slot] = EqBandModel {
                                                enabled: true,
                                                filter_type: "peaking".into(),
                                                frequency: s.frequency,
                                                gain_db: s.gain_db,
                                                q: s.q,
                                            };
                                        }
                                    }
                                    changed = true;
                                    *toast_out = Some(format!("Applied TuneEQ to {}", z.name));
                                }
                                if console_button(ui, "APPLY ATM DELAY", true, ACCENT_CYAN, locked).clicked() {
                                    z.delay_ms = (res.detected_delay_ms * 100.0).round() / 100.0;
                                    changed = true;
                                    *toast_out = Some(format!("Applied ATM {:.2} ms delay to {}", z.delay_ms, z.name));
                                }
                            });
                        });
                    } else {
                        egui::Frame::new()
                            .fill(BG_PANEL_DARK)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(16))
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(total_w - 60.0, graph_h));
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new(
                                            cal.status_msg.as_deref().unwrap_or(
                                                "Place your measurement microphone (UMIK-1 / EMM-6) at the listening position and click RUN 2s SWEEP.\n\
                                                 Measures exact sub-0.02 ms ATM speaker arrival time, room magnitude, TuneEQ PEQ filters, and 2049-tap Room FIR.",
                                            ),
                                        )
                                        .size(11.0)
                                        .color(TEXT_MUTED),
                                    );
                                });
                            });
                    }
                });
        }

        // Sub-tab 3: Live Latency Budget & Real-Time Engine Diagnostics (ZERO SCROLL!)
        _ => {
            let gap = 10.0_f32;
            let half_w = ((total_w - gap) * 0.5).max(300.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left Card: Zero-Latency Breakdown
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(half_w - 24.0, total_h - 24.0));
                        ui.set_max_size(Vec2::new(half_w - 24.0, total_h - 24.0));

                        ui.label(RichText::new("ZERO-LATENCY OUT-OF-BOX AUDIT").monospace().size(11.0).strong().color(ACCENT_EMERALD));
                        ui.add_space(8.0);
                        let lim_ms = if state.zero_latency_mode || !state.limiter_enabled { 0.0 } else { 5.0 };
                        let max_z_delay = state.zones.iter().map(|z| z.delay_ms).fold(0.0_f64, f64::max);
                        let max_fir_ms = state
                            .zones
                            .iter()
                            .filter(|z| z.fir_enabled && z.fir_kernel.is_some())
                            .map(|z| (z.fir_taps.len() as f64 * 0.5) / sample_rate as f64 * 1000.0)
                            .fold(0.0_f64, f64::max);
                        let total_dsp = lim_ms + state.master_delay_ms + max_z_delay + max_fir_ms;

                        for (k, v, col) in [
                            ("DSP Algorithmic Delay", format!("{lim_ms:.2} ms (0 samples in Zero-Lat)"), if lim_ms == 0.0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                            ("Intentional Master Delay", format!("{:.2} ms", state.master_delay_ms), ACCENT_CYAN),
                            ("Intentional Zone Alignment", format!("{max_z_delay:.2} ms"), ACCENT_CYAN),
                            ("Optional Linear-Phase FIR", format!("{max_fir_ms:.2} ms"), ACCENT_VIOLET_BRIGHT),
                            ("TOTAL DSP DELAY", format!("{total_dsp:.2} ms"), if total_dsp == 0.0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                            ("Active Driver Mode", format!("{} @ {} Hz", render_mode.to_uppercase(), sample_rate), TEXT_PRIMARY),
                            ("WASAPI Capture / Aux Rings", "3–4 ms primary | 6–8 ms aux PLL".into(), ACCENT_CYAN),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(k).size(10.5).color(TEXT_MUTED));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(v).monospace().size(10.5).strong().color(col));
                                });
                            });
                            ui.add_space(6.0);
                        }
                    });

                // Right Card: Real-Time Callback & Health Telemetry
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(half_w - 24.0, total_h - 24.0));
                        ui.set_max_size(Vec2::new(half_w - 24.0, total_h - 24.0));

                        ui.label(RichText::new("24/7 REAL-TIME STABILITY TELEMETRY").monospace().size(11.0).strong().color(ACCENT_CYAN));
                        ui.add_space(8.0);
                        for (k, v, col) in [
                            ("Engine State", if running { "ONLINE (REAL-TIME)".into() } else { "STANDBY (ZERO HEAT)".into() }, if running { ACCENT_EMERALD } else { TEXT_MUTED }),
                            ("DSP CPU Load", format!("{:.2} %", diag.cpu_load_pct), ACCENT_VIOLET_BRIGHT),
                            ("Avg Callback Time", format!("{} us", diag.avg_exec_us), ACCENT_CYAN),
                            ("Peak Callback Time", format!("{} us", diag.max_exec_us), ACCENT_AMBER),
                            ("Deadline Misses", format!("{}", diag.deadline_misses), if diag.deadline_misses == 0 { ACCENT_EMERALD } else { ACCENT_ROSE }),
                            ("DAC Clip Samples", format!("{}", diag.clip_samples), if diag.clip_samples == 0 { ACCENT_EMERALD } else { ACCENT_ROSE }),
                            ("Native Working Set", format!("{ram_mb:.1} MB (Zero WebView2)"), ACCENT_EMERALD),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(k).size(10.5).color(TEXT_MUTED));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(v).monospace().size(10.5).strong().color(col));
                                });
                            });
                            ui.add_space(6.0);
                        }
                    });
            });
        }
    }

    changed
}
