//! Fixed-Viewport Studio OS Workspaces for HKM Audio System v2.0.
//!
//! - Uses `studio_card` / `studio_inner_card` (strict explicit `top_down` layout inside
//!   every horizontal row!) so ZERO cards ever stretch horizontally or push neighbors off-screen.
//! - ZERO hardcoded inputs or outputs — every dashboard renders ONLY real detected
//!   Windows WASAPI / ASIO hardware inputs and speakers, with bank pills if >4 inputs or >5 speakers.
//! - ZERO `ScrollArea` calls anywhere.

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::calibrate::{MicCalibration, RoomCalibrationResult, TargetCurvePreset};
use crate::engine::dsp::{eval_biquad_complex, BiquadKind};
use crate::engine::fir::{design_linear_phase_crossover, design_room_eq_fir, load_impulse_file};
use crate::engine::params::{CallbackStats, EngineDeviceInfo, OutputCrossoverSlope};
use crate::engine::FastMeters;
use crate::state::{ClarityModel, ConsoleState, ConsoleTab, EqBandModel, ZoneModel, ISO_31_HZ};
use crate::widgets::*;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Ui, Vec2};
use std::path::Path;

pub type MagPhaseCurves = (Vec<(f32, f32)>, Vec<(f32, f32)>);

#[derive(Clone, Default)]
pub struct SpectrumData {
    pub frequencies: Vec<f32>,
    pub post_db: Vec<f32>,
}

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
            mic_endpoint_id: String::new(),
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
    pub input_bank: usize,
    pub output_bank: usize,
    pub selected_pedal: String,
    pub selected_zone: usize,
    pub selected_eq_bank: usize,
    pub inputs_subtab: usize,
    pub dsp_subtab: usize,
    pub xover_subtab: usize,
    pub outputs_subtab: usize,
    pub routing_subtab: usize,
    pub fir_taps_choice: usize,
    pub fir_import_path: String,
    pub fir_status: Option<String>,
    pub locked: bool,
}

impl Default for UiSelection {
    fn default() -> Self {
        UiSelection {
            selected_channel: 0,
            input_bank: 0,
            output_bank: 0,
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

fn short_name(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        format!(
            "{}..",
            s.chars()
                .take(max_chars.saturating_sub(2))
                .collect::<String>()
        )
    } else {
        s.to_string()
    }
}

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
    if state.zones.is_empty() {
        return;
    }
    if *selected_zone >= state.zones.len() {
        *selected_zone = 0;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(
            RichText::new("SPEAKER:")
                .monospace()
                .size(9.5)
                .strong()
                .color(TEXT_MUTED),
        );
        for (i, z) in state.zones.iter().enumerate() {
            let active = *selected_zone == i;
            let routed = z.routed_enabled || z.hardware_output_id == state.output_endpoint_id;
            let dot = if routed { "● " } else { "○ " };
            let lbl = format!("{dot}{}", short_name(&z.name, 20));
            let col = if active {
                ACCENT_VIOLET_BRIGHT
            } else if routed {
                ACCENT_EMERALD
            } else {
                TEXT_MUTED
            };
            if console_button(ui, &lbl, active, col, false).clicked() {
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
    meters: &FastMeters,
    running: bool,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Inputs & Mixer",
        "Live detected Windows hardware inputs, preamps, 3-band EQ, dynamics & 12-pedal FX bay",
        Some((
            &mut sel.inputs_subtab,
            &["Channel Strips", "Conditioning & EQ", "12-Pedal FX Bay"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(400.0);
    let locked = sel.locked;

    if state.channels.is_empty() {
        studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(
                        "No active audio input devices detected. Connect a microphone or audio interface and click Rescan Devices in Routing.",
                    )
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
            });
        });
        return false;
    }

    if sel.selected_channel >= state.channels.len() {
        sel.selected_channel = 0;
    }

    match sel.inputs_subtab {
        // Sub-tab 0: Real Hardware Channel Strips (strictly vertical cards, up to 4 per bank!)
        0 => {
            let per_bank = 4usize;
            let total_banks = state.channels.len().div_ceil(per_bank).max(1);
            if sel.input_bank >= total_banks {
                sel.input_bank = 0;
            }
            let mut extra_h = 0.0_f32;
            if total_banks > 1 {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("INPUT BANK:").monospace().size(9.5).color(TEXT_MUTED));
                    for b in 0..total_banks {
                        let s = b * per_bank + 1;
                        let e = ((b + 1) * per_bank).min(state.channels.len());
                        if console_button(ui, &format!("Inputs {s}–{e}"), sel.input_bank == b, ACCENT_VIOLET_BRIGHT, false).clicked() {
                            sel.input_bank = b;
                        }
                    }
                });
                ui.add_space(6.0);
                extra_h = 30.0;
            }

            let start = sel.input_bank * per_bank;
            let end = (start + per_bank).min(state.channels.len());
            let count = (end - start).max(1);
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).max(150.0);
            let card_h = (total_h - extra_h).max(360.0);
            let fader_h = (card_h - 230.0).clamp(96.0, 240.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (i, ch) in state.channels.iter_mut().enumerate().take(end).skip(start) {
                    let is_sel = sel.selected_channel == i;
                    let border = if is_sel { ACCENT_VIOLET_BRIGHT } else { BORDER_SUBTLE };

                    studio_card(ui, col_w, card_h, border, |ui| {
                        let iw = ui.available_width();
                        // Row 1: CH badge + Real Device Name
                        ui.horizontal(|ui| {
                            let badge_lbl = format!("IN {}", i + 1);
                            if console_button(ui, &badge_lbl, is_sel, ACCENT_VIOLET_BRIGHT, false).clicked() {
                                sel.selected_channel = i;
                            }
                            ui.label(
                                RichText::new(short_name(&ch.name, 22))
                                    .size(11.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });

                        let kind_lbl = if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                            "System Loopback Capture"
                        } else {
                            "WASAPI / Hardware Capture"
                        };
                        ui.label(RichText::new(kind_lbl).monospace().size(8.5).color(ACCENT_CYAN));
                        ui.add_space(6.0);

                        // Row 2: TRIM & PAN rotary knobs centered
                        ui.horizontal(|ui| {
                            let pad = ((iw - 132.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if rotary_knob(ui, "TRIM", &mut ch.gain_db, -24.0, 36.0, 0.0, "dB", ACCENT_CYAN, 34.0, locked) {
                                changed = true;
                            }
                            ui.add_space(6.0);
                            if rotary_knob(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_VIOLET_BRIGHT, 34.0, locked) {
                                changed = true;
                            }
                        });

                        ui.add_space(6.0);

                        // Row 3: Vertical Fader + Compact Dual L/R LED Meter centered
                        let ch_db = if running && !ch.mute { meters.pre_rms_db } else { -60.0 };
                        ui.horizontal(|ui| {
                            let pad = ((iw - 52.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if fader_slider(ui, &mut ch.fader_db, -48.0, 12.0, 0.0, fader_h, ACCENT_VIOLET_BRIGHT, locked) {
                                changed = true;
                            }
                            ui.add_space(12.0);
                            compact_vertical_lr_meter(ui, fader_h, ch_db, ch_db);
                        });
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(format!("{:+.1} dB", ch.fader_db))
                                    .monospace()
                                    .size(10.0)
                                    .color(TEXT_PRIMARY),
                            );
                        });

                        ui.add_space(4.0);
                        // Row 4: MUTE | SOLO | FX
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
                        ui.add_space(4.0);
                        // Row 5: PAD | POL | EDIT EQ
                        ui.horizontal(|ui| {
                            if console_button(ui, "PAD", ch.pad_db, ACCENT_AMBER, locked).clicked() {
                                ch.pad_db = !ch.pad_db;
                                changed = true;
                            }
                            if console_button(ui, "POL", ch.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                ch.polarity_inverted = !ch.polarity_inverted;
                                changed = true;
                            }
                            if console_button(ui, "EQ", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                                sel.selected_channel = i;
                                sel.inputs_subtab = 1;
                            }
                        });
                    });
                }
            });
        }

        // Sub-tab 1: Channel Conditioning, 3-Band EQ & Dynamics
        1 => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("INPUT:").monospace().size(9.5).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let lbl = format!("IN {} · {}", i + 1, short_name(&c.name, 18));
                    if console_button(ui, &lbl, sel.selected_channel == i, ACCENT_VIOLET_BRIGHT, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(8.0);

            let ch = &mut state.channels[sel.selected_channel];
            let card_h = (total_h - 36.0).max(300.0);
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(195.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
                    ui.label(RichText::new("INPUT STAGE & PREAMP").monospace().size(11.0).strong().color(ACCENT_CYAN));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "PREAMP", &mut ch.gain_db, -24.0, 36.0, 0.0, "dB", ACCENT_CYAN, 46.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if rotary_knob(ui, "HPF CUT", &mut ch.hpf_hz, 20.0, 300.0, 20.0, "Hz", ACCENT_AMBER, 46.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "FADER", &mut ch.fader_db, -48.0, 12.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 46.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if rotary_knob(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_EMERALD, 46.0, locked) {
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

                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
                    ui.label(RichText::new("3-BAND CHANNEL TONE EQ").monospace().size(11.0).strong().color(ACCENT_EMERALD));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "LOW 100Hz", &mut ch.eq_low_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 46.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if rotary_knob(ui, "HIGH 8kHz", &mut ch.eq_high_db, -15.0, 15.0, 0.0, "dB", ACCENT_CYAN, 46.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "MID GAIN", &mut ch.eq_mid_db, -15.0, 15.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 46.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if rotary_knob(ui, "MID FREQ", &mut ch.eq_mid_freq_hz, 200.0, 5000.0, 1200.0, "Hz", ACCENT_AMBER, 46.0, locked) {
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

                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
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
                        if rotary_knob(ui, "THRESH", &mut ch.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 48.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if rotary_knob(ui, "RATIO", &mut ch.comp_ratio, 1.0, 12.0, 3.0, ":1", ACCENT_ROSE, 48.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new("64-bit RMS opto-VCA dynamics stage with 0.00 ms algorithmic delay and click-free bypass.")
                            .size(10.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
        }

        // Sub-tab 2: 12-Pedal FX Bay
        _ => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("INPUT:").monospace().size(9.5).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let lbl = format!("IN {} · {}", i + 1, short_name(&c.name, 18));
                    if console_button(ui, &lbl, sel.selected_channel == i, ACCENT_VIOLET_BRIGHT, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(8.0);

            let ch = &mut state.channels[sel.selected_channel];
            let card_h = (total_h - 36.0).max(300.0);
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.56).max(340.0);
            let right_w = (total_w - gap - left_w).max(250.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                studio_card(ui, left_w, card_h, BORDER_SUBTLE, |ui| {
                    let iw = ui.available_width();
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
                    let tile_w = ((iw - 16.0) / 3.0).max(92.0);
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
                        RichText::new("Click any pedal to edit parameters · Double-click to engage/bypass")
                            .size(9.5)
                            .color(TEXT_MUTED),
                    );
                });

                studio_card(ui, right_w, card_h, BORDER_SUBTLE, |ui| {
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
                                        if rotary_knob(ui, &k.to_uppercase(), val, mn, mx, *val, unit, pcol, 40.0, locked) {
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
        // Sub-tab 0: Clarity Kitchen + Live Spectrum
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
            studio_card(ui, total_w, card_h, BORDER_SUBTLE, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("CLARITY KITCHEN")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(ACCENT_VIOLET_BRIGHT),
                    );
                    ui.add_space(6.0);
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
                let knob_sz = ((total_w - 190.0) / 6.0).clamp(40.0, 58.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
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

        // Sub-tab 1: 4 Equal-Width Vertical Dynamics Cards
        1 => {
            let gap = 10.0_f32;
            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            let card_h = total_h.max(360.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Card 1: Noise Gate & Mains Conditioning
                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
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
                        if rotary_knob(ui, "THRESH", &mut state.gate_threshold_db, -80.0, -10.0, -50.0, "dB", ACCENT_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "RANGE", &mut state.gate_range_db, -60.0, 0.0, -30.0, "dB", ACCENT_CYAN, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(14.0);
                    ui.label(RichText::new("HUM & DC CONDITIONING").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add_space(6.0);
                    if console_button(ui, "DC BLOCKER", state.dc_blocker_enabled, ACCENT_CYAN, locked).clicked() {
                        state.dc_blocker_enabled = !state.dc_blocker_enabled;
                        changed = true;
                    }
                    ui.add_space(6.0);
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
                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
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
                        if rotary_knob(ui, "FREQ", &mut state.de_esser_hz, 3000.0, 10000.0, 6500.0, "Hz", ACCENT_CYAN, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "THRESH", &mut state.de_esser_threshold_db, -45.0, 0.0, -22.0, "dB", ACCENT_SKY, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(14.0);
                    ui.label(RichText::new("STEREO IMAGING").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    if rotary_knob(ui, "WIDTH", &mut state.stereo_width, 0.0, 2.0, 1.0, "x", ACCENT_VIOLET_BRIGHT, 34.0, locked) {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    if console_button(ui, "POLARITY 180", state.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                        state.polarity_inverted = !state.polarity_inverted;
                        changed = true;
                    }
                });

                // Card 3: Bus Compressor
                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("BUS COMP").monospace().size(10.5).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut state.comp_enabled, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "THRESH", &mut state.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "RATIO", &mut state.comp_ratio, 1.0, 12.0, 2.5, ":1", ACCENT_ROSE, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "ATTACK", &mut state.comp_attack_ms, 0.5, 100.0, 12.0, "ms", ACCENT_CYAN, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "MAKEUP", &mut state.comp_makeup_db, 0.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Card 4: True-Peak Limiter & Master Delay
                studio_card(ui, col_w, card_h, BORDER_SUBTLE, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("LIMITER").monospace().size(10.5).strong().color(ACCENT_ROSE));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut state.limiter_enabled, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "CEILING", &mut state.limiter_ceiling_db, -12.0, -0.1, -1.0, "dB", ACCENT_ROSE, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "RELEASE", &mut state.limiter_release_ms, 20.0, 400.0, 80.0, "ms", ACCENT_AMBER, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if pill_toggle_switch(ui, &mut state.zero_latency_mode, locked) {
                            changed = true;
                        }
                        ui.label(
                            RichText::new(if state.zero_latency_mode { "0.0 ms Live" } else { "5 ms LA" })
                                .monospace()
                                .size(9.0)
                                .color(if state.zero_latency_mode { ACCENT_EMERALD } else { ACCENT_AMBER }),
                        );
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("INTENTIONAL DELAY").monospace().size(9.0).color(TEXT_MUTED));
                    if rotary_knob(ui, "MASTER", &mut state.master_delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_VIOLET_BRIGHT, 34.0, locked) {
                        changed = true;
                    }
                });
            });
        }

        // Sub-tab 2: Full-Width 31-Band Graphic EQ (Zero Scroll!)
        _ => {
            studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
                let iw = ui.available_width();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("31-BAND 1/3-OCTAVE ISO GRAPHIC EQ (20 Hz – 20 kHz)")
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
                let band_w = (iw / 31.0).max(15.0);
                let slider_w = (band_w - 4.0).clamp(10.0, 16.0);
                let slider_h = (total_h - 108.0).clamp(140.0, 310.0);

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
                                        .size(7.5)
                                        .color(if g.abs() > 0.2 { ACCENT_CYAN } else { TEXT_MUTED }),
                                );
                                if fader_slider_w(ui, g, -12.0, 12.0, 0.0, slider_w, slider_h, ACCENT_CYAN, locked) {
                                    changed = true;
                                }
                                let lbl = if hz >= 1000.0 {
                                    format!("{}k", (hz / 1000.0) as u32)
                                } else {
                                    format!("{}", hz as u32)
                                };
                                ui.label(RichText::new(lbl).monospace().size(7.0).color(TEXT_MUTED));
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
// 3. OUTPUT EQ WORKSPACE (20-Band Per-Speaker PEQ — ZERO SCROLL!)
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
        "Independent 20-band 64-bit SVF Parametric EQ per detected hardware speaker",
        Some((&mut sel.selected_eq_bank, &["Bands 1 – 10", "Bands 11 – 20"])),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    if state.zones.is_empty() {
        studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No available speaker outputs detected.").size(11.5).color(TEXT_MUTED));
            });
        });
        return false;
    }
    if sel.selected_zone >= state.zones.len() {
        sel.selected_zone = 0;
    }

    ui.horizontal(|ui| {
        render_rail_selector_row(ui, state, &mut sel.selected_zone);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let z = &mut state.zones[sel.selected_zone];
            if console_button(ui, "FLATTEN", false, ACCENT_AMBER, locked).clicked() {
                for b in &mut z.eq_bands {
                    b.gain_db = 0.0;
                }
                changed = true;
            }
            if pill_toggle_switch(ui, &mut z.eq_enabled, locked) {
                changed = true;
            }
            ui.label(RichText::new("EQ").monospace().size(9.5).color(TEXT_MUTED));
        });
    });

    ui.add_space(8.0);
    let rem_h = (total_h - 32.0).max(320.0);
    let plot_h = (rem_h * 0.46).clamp(135.0, 240.0);
    let bank_h = (rem_h - plot_h - 10.0).max(175.0);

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
        &format!(
            "{} — 20-BAND PEQ ({} kHz)",
            z.name.to_uppercase(),
            sample_rate / 1000
        ),
    );

    ui.add_space(10.0);

    let gap = 5.0_f32;
    let col_w = ((total_w - gap * 9.0) / 10.0).max(56.0);
    let fader_h = (bank_h - 122.0).clamp(48.0, 118.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (bi, b) in z.eq_bands.iter_mut().enumerate().take(end_idx).skip(start_idx) {
            let border = if b.enabled && b.gain_db.abs() > 0.1 {
                ACCENT_VIOLET_BRIGHT
            } else {
                BORDER_SUBTLE
            };
            studio_inner_card(ui, col_w, bank_h, border, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    let b_lbl = format!("B{}", bi + 1);
                    if console_button(ui, &b_lbl, b.enabled, ACCENT_CYAN, locked).clicked() {
                        b.enabled = !b.enabled;
                        changed = true;
                    }
                    ui.add_space(2.0);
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
                    ui.add_space(2.0);
                    if fader_slider(ui, &mut b.gain_db, -18.0, 18.0, 0.0, fader_h, ACCENT_VIOLET_BRIGHT, locked) {
                        changed = true;
                    }
                    ui.label(
                        RichText::new(format!("{:+.1}dB", b.gain_db))
                            .monospace()
                            .size(8.5)
                            .color(if b.gain_db.abs() > 0.1 { TEXT_PRIMARY } else { TEXT_MUTED }),
                    );
                    if ui
                        .add_enabled(
                            !locked,
                            egui::DragValue::new(&mut b.q)
                                .range(0.3..=12.0)
                                .speed(0.05)
                                .prefix("Q")
                                .max_decimals(1),
                        )
                        .changed()
                    {
                        changed = true;
                    }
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
        "Per-speaker 6–48 dB/oct Linkwitz-Riley / Butterworth / Bessel, All-Pass Phase & Partitioned FIR",
        Some((
            &mut sel.xover_subtab,
            &[
                "6–48 dB HPF/LPF & Phase",
                "3-Way LR24 & Super Bass",
                "Linear-Phase FIR",
            ],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    if state.zones.is_empty() {
        studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No available speaker outputs detected.").size(11.5).color(TEXT_MUTED));
            });
        });
        return false;
    }
    if sel.selected_zone >= state.zones.len() {
        sel.selected_zone = 0;
    }

    render_rail_selector_row(ui, state, &mut sel.selected_zone);
    ui.add_space(8.0);

    let rem_h = (total_h - 32.0).max(320.0);
    let plot_h = (rem_h * 0.45).clamp(135.0, 230.0);
    let bot_h = (rem_h - plot_h - 10.0).max(175.0);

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
            "{} — MAGNITUDE & PHASE ({} / {} · {} kHz)",
            z.name.to_uppercase(),
            z.resolved_hpf_slope().label(),
            z.resolved_lpf_slope().label(),
            sample_rate / 1000
        ),
    );
    ui.add_space(10.0);

    match sel.xover_subtab {
        0 => {
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.54).max(330.0);
            let right_w = (total_w - gap - left_w).max(260.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                studio_card(ui, left_w, bot_h, BORDER_SUBTLE, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("HPF & LPF (6–48 dB/oct)").monospace().size(10.5).strong().color(ACCENT_CYAN));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut z.xover_enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("ENABLE").monospace().size(9.0).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if console_button(ui, "HPF", z.hpf_enabled, ACCENT_CYAN, locked).clicked() {
                                    z.hpf_enabled = !z.hpf_enabled;
                                    changed = true;
                                }
                                let mut cur_s = z.resolved_hpf_slope();
                                egui::ComboBox::from_id_salt(("hpf_slope_cb", sel.selected_zone))
                                    .selected_text(RichText::new(cur_s.label()).monospace().size(9.5))
                                    .width(116.0)
                                    .show_ui(ui, |ui| {
                                        for s in OutputCrossoverSlope::ALL {
                                            if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                z.hpf_slope = s.code().into();
                                                changed = true;
                                            }
                                        }
                                    });
                            });
                            if rotary_knob(ui, "HPF FREQ", &mut z.hpf_hz, 20.0, 8000.0, 80.0, "Hz", ACCENT_CYAN, 40.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if console_button(ui, "LPF", z.lpf_enabled, ACCENT_AMBER, locked).clicked() {
                                    z.lpf_enabled = !z.lpf_enabled;
                                    changed = true;
                                }
                                let mut cur_s = z.resolved_lpf_slope();
                                egui::ComboBox::from_id_salt(("lpf_slope_cb", sel.selected_zone))
                                    .selected_text(RichText::new(cur_s.label()).monospace().size(9.5))
                                    .width(116.0)
                                    .show_ui(ui, |ui| {
                                        for s in OutputCrossoverSlope::ALL {
                                            if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                z.lpf_slope = s.code().into();
                                                changed = true;
                                            }
                                        }
                                    });
                            });
                            if rotary_knob(ui, "LPF FREQ", &mut z.lpf_hz, 60.0, 20000.0, 20000.0, "Hz", ACCENT_AMBER, 40.0, locked) {
                                changed = true;
                            }
                        });
                    });
                });

                studio_card(ui, right_w, bot_h, BORDER_SUBTLE, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("ALL-PASS PHASE ALIGNMENT").monospace().size(10.5).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_button(ui, "POL 180", z.polarity_inverted, ACCENT_ROSE, locked).clicked() {
                                z.polarity_inverted = !z.polarity_inverted;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    for (idx, ap) in z.phase_ap.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            if pill_toggle_switch(ui, &mut ap.enabled, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new(format!("AP{}", idx + 1)).monospace().size(9.5).strong().color(ACCENT_AMBER));
                            for (ord, lbl) in [(1u8, "1st"), (2u8, "2nd")] {
                                if console_button(ui, lbl, ap.order == ord, ACCENT_VIOLET_BRIGHT, locked).clicked() {
                                    ap.order = ord;
                                    changed = true;
                                }
                            }
                            if ui.add_enabled(!locked, egui::DragValue::new(&mut ap.frequency_hz).range(20.0..=20000.0).speed(5.0).suffix(" Hz")).changed() {
                                changed = true;
                            }
                            if ap.order >= 2 && ui.add_enabled(!locked, egui::DragValue::new(&mut ap.q).range(0.3..=10.0).speed(0.05).prefix("Q")).changed() {
                                changed = true;
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
            });
        }

        1 => {
            studio_card(ui, total_w, bot_h, BORDER_SUBTLE, |ui| {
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
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if rotary_knob(ui, "SUB/MID", &mut z.three_way_sub_mid_hz, 40.0, 300.0, 85.0, "Hz", ACCENT_AMBER, 42.0, locked) {
                        changed = true;
                    }
                    if rotary_knob(ui, "MID/HI", &mut z.three_way_mid_high_hz, 800.0, 8000.0, 2500.0, "Hz", ACCENT_CYAN, 42.0, locked) {
                        changed = true;
                    }
                    if rotary_knob(ui, "SUB GAIN", &mut z.three_way_sub_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_AMBER, 42.0, locked) {
                        changed = true;
                    }
                    if rotary_knob(ui, "MID GAIN", &mut z.three_way_mid_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_EMERALD, 42.0, locked) {
                        changed = true;
                    }
                    if rotary_knob(ui, "HI GAIN", &mut z.three_way_high_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_SKY, 42.0, locked) {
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
                        if rotary_knob(ui, "BOOST", &mut z.super_bass_boost_db, 0.0, 12.0, 0.0, "dB", ACCENT_AMBER, 36.0, locked) {
                            changed = true;
                        }
                    });
                });
            });
        }

        _ => {
            studio_card(ui, total_w, bot_h, BORDER_SUBTLE, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} — PARTITIONED LINEAR-PHASE FIR", z.name.to_uppercase()))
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
                            .desired_width((total_w - 310.0).max(160.0))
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
// 5. OUTPUTS WORKSPACE (`Amplifiers & Delay` | `Speaker Cabinets`) — REAL SPEAKERS ONLY!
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
        "Output Speakers & Amplifiers",
        "Independent per-speaker gain, alignment delay (0–2000 ms), true-peak limiters & routing status",
        Some((
            &mut sel.outputs_subtab,
            &["Amplifiers & Alignment Delay", "Speaker Acoustic Summary"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    if state.zones.is_empty() {
        studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No available speaker outputs detected.").size(11.5).color(TEXT_MUTED));
            });
        });
        return false;
    }

    let per_bank = 5usize;
    let total_banks = state.zones.len().div_ceil(per_bank).max(1);
    if sel.output_bank >= total_banks {
        sel.output_bank = 0;
    }
    let mut extra_h = 0.0_f32;
    if total_banks > 1 {
        ui.horizontal(|ui| {
            ui.label(RichText::new("SPEAKER BANK:").monospace().size(9.5).color(TEXT_MUTED));
            for b in 0..total_banks {
                let s = b * per_bank + 1;
                let e = ((b + 1) * per_bank).min(state.zones.len());
                if console_button(ui, &format!("Speakers {s}–{e}"), sel.output_bank == b, ACCENT_VIOLET_BRIGHT, false).clicked() {
                    sel.output_bank = b;
                }
            }
        });
        ui.add_space(6.0);
        extra_h = 30.0;
    }

    let start = sel.output_bank * per_bank;
    let end = (start + per_bank).min(state.zones.len());
    let count = (end - start).max(1);
    let gap = 8.0_f32;
    let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).max(140.0);
    let card_h = (total_h - extra_h).max(340.0);
    let primary_ep = state.output_endpoint_id.clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, z) in state.zones.iter_mut().enumerate().take(end).skip(start) {
            let is_primary = z.hardware_output_id == primary_ep;
            let active_route = is_primary || z.routed_enabled;
            let z_db = if running && active_route && !z.mute && !z.standby {
                (meters.post_rms_db + z.level_db as f32).clamp(-60.0, 0.0)
            } else {
                -60.0
            };
            let border = if !active_route {
                BORDER_SUBTLE
            } else if z.mute || z.standby {
                ACCENT_ROSE
            } else if is_primary {
                ACCENT_VIOLET_BRIGHT
            } else {
                ACCENT_EMERALD
            };

            studio_card(ui, col_w, card_h, border, |ui| {
                let iw = ui.available_width();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if is_primary { "PRIMARY" } else if active_route { "AUX LIVE" } else { "UNROUTED" })
                            .monospace()
                            .size(9.0)
                            .strong()
                            .color(if is_primary { ACCENT_VIOLET_BRIGHT } else if active_route { ACCENT_EMERALD } else { TEXT_MUTED }),
                    );
                    if !is_primary {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_toggle_switch(ui, &mut z.routed_enabled, locked) {
                                changed = true;
                            }
                        });
                    }
                });
                ui.label(RichText::new(short_name(&z.name, 22)).size(11.5).strong().color(TEXT_PRIMARY));
                ui.label(
                    RichText::new(format!("{} ch · {} kHz", z.hw_channels.max(2), z.hw_sample_rate.max(44_100) / 1000))
                        .monospace()
                        .size(8.5)
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                horizontal_led_meter(ui, z_db, iw, 6.0, 14);
                ui.add_space(8.0);

                if sel.outputs_subtab == 0 {
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "TRIM", &mut z.level_db, -48.0, 12.0, 0.0, "dB", ACCENT_VIOLET_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                        if rotary_knob(ui, "DELAY", &mut z.delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_CYAN, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    if rotary_knob(ui, "CEILING", &mut z.limiter_ceiling_db, -18.0, -0.1, -1.0, "dB", ACCENT_ROSE, 34.0, locked) {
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
                    let dist_m = z.delay_ms * 0.343;
                    ui.label(RichText::new(format!("Role: {}", z.role.to_uppercase())).monospace().size(9.5).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "HPF: {}",
                            if z.xover_enabled && z.hpf_enabled {
                                format!("{:.0} Hz ({})", z.hpf_hz, z.resolved_hpf_slope().code())
                            } else {
                                "OFF".into()
                            }
                        ))
                        .monospace()
                        .size(9.5)
                        .color(ACCENT_CYAN),
                    );
                    ui.label(
                        RichText::new(format!(
                            "LPF: {}",
                            if z.xover_enabled && z.lpf_enabled {
                                format!("{:.0} Hz ({})", z.lpf_hz, z.resolved_lpf_slope().code())
                            } else {
                                "OFF".into()
                            }
                        ))
                        .monospace()
                        .size(9.5)
                        .color(ACCENT_AMBER),
                    );
                    ui.label(RichText::new(format!("Delay: {:.2} ms ({:.2} m)", z.delay_ms, dist_m)).monospace().size(9.5).color(TEXT_PRIMARY));
                    ui.label(
                        RichText::new(format!(
                            "FIR: {}",
                            if z.fir_enabled && z.fir_kernel.is_some() { z.fir_label.as_str() } else { "0.0 ms IIR" }
                        ))
                        .monospace()
                        .size(9.5)
                        .color(ACCENT_VIOLET_BRIGHT),
                    );
                    ui.label(
                        RichText::new(format!("Feed: {}", if z.matrix_enabled { "N x M Matrix" } else { "Master Bus" }))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_EMERALD),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if console_button(ui, "Edit EQ", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        if console_button(ui, "Crossover", false, ACCENT_CYAN, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::Crossover);
                        }
                    });
                }
            });
        }
    });

    changed
}

// ===========================================================================
// 6. ROUTING WORKSPACE (`Speaker Routing` | `N x M Matrix` | `Room Calibration` | `Diagnostics`)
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
    navigate_to: &mut Option<ConsoleTab>,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "Speaker Routing, Matrix & Calibration",
        "Route live audio to any available hardware speaker, N x M Matrix mixer, Room Calibration & Latency Audit",
        Some((
            &mut sel.routing_subtab,
            &[
                "Speaker Routing",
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
        // Sub-tab 0: Live Speaker Routing & Multichannel Hardware I/O (REAL HARDWARE ONLY!)
        0 => {
            let gap = 10.0_f32;
            let left_w = ((total_w - gap) * 0.34).max(240.0);
            let right_w = (total_w - gap - left_w).max(380.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left Card: Audio Driver & Device Scanner
                studio_card(ui, left_w, total_h, BORDER_SUBTLE, |ui| {
                    ui.label(RichText::new("AUDIO DRIVER & HARDWARE").monospace().size(11.0).strong().color(ACCENT_CYAN));
                    ui.add_space(10.0);

                    let n_in = state.channels.len();
                    let n_out = state.zones.len();
                    let n_routed = state
                        .zones
                        .iter()
                        .filter(|z| z.routed_enabled || z.hardware_output_id == state.output_endpoint_id)
                        .count();

                    ui.label(
                        RichText::new(format!("Available Inputs: {n_in} | Available Speakers: {n_out}"))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_EMERALD),
                    );
                    ui.label(
                        RichText::new(format!("Active Routed Speakers: {n_routed} / {n_out}"))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_VIOLET_BRIGHT),
                    );

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if pill_toggle_switch(ui, &mut state.exclusive_mode, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("WASAPI Exclusive (~2.7 ms)").size(10.5).color(TEXT_PRIMARY));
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
                        ui.label(RichText::new("Zero-Latency (0.0 ms DSP)").size(10.5).color(ACCENT_EMERALD));
                    });

                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        if console_button(ui, "RESCAN HARDWARE", true, ACCENT_CYAN, false).clicked() {
                            *rescan = true;
                        }
                        if console_button(ui, "SAVE", false, ACCENT_EMERALD, false).clicked() {
                            *save_now = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Only currently connected Windows WASAPI & ASIO inputs/speakers are listed. Toggle any secondary speaker ON to run simultaneous clock-locked multi-output routing.")
                            .size(9.5)
                            .color(TEXT_MUTED),
                    );
                });

                // Right Card: Live Speaker Routing Table (REAL AVAILABLE SPEAKERS ONLY!)
                studio_card(ui, right_w, total_h, BORDER_SUBTLE, |ui| {
                    ui.label(
                        RichText::new("AVAILABLE SPEAKER ROUTING (MULTI-OUTPUT + MULTICHANNEL)")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(ACCENT_VIOLET_BRIGHT),
                    );
                    ui.add_space(8.0);

                    if state.zones.is_empty() {
                        ui.label(RichText::new("No output speakers detected. Click RESCAN HARDWARE.").size(10.5).color(TEXT_MUTED));
                    } else {
                        let mut promote_ep: Option<String> = None;
                        let primary_ep = state.output_endpoint_id.clone();

                        for (zi, z) in state.zones.iter_mut().enumerate().take(7) {
                            let is_primary = z.hardware_output_id == primary_ep;
                            let active_route = is_primary || z.routed_enabled;
                            let row_w = ui.available_width();

                            studio_inner_card(
                                ui,
                                row_w,
                                52.0,
                                if is_primary {
                                    ACCENT_VIOLET_BRIGHT
                                } else if active_route {
                                    ACCENT_EMERALD
                                } else {
                                    BORDER_SUBTLE
                                },
                                |ui| {
                                    ui.horizontal(|ui| {
                                        // Route switch (Primary stays always active)
                                        if is_primary {
                                            ui.label(
                                                RichText::new("● PRIMARY")
                                                    .monospace()
                                                    .size(9.0)
                                                    .strong()
                                                    .color(ACCENT_VIOLET_BRIGHT),
                                            );
                                        } else {
                                            if pill_toggle_switch(ui, &mut z.routed_enabled, locked) {
                                                changed = true;
                                            }
                                            if console_button(ui, "Set Primary", false, ACCENT_CYAN, locked).clicked() {
                                                promote_ep = Some(z.hardware_output_id.clone());
                                            }
                                        }

                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(short_name(&z.name, 26))
                                                .size(10.5)
                                                .strong()
                                                .color(if active_route { TEXT_PRIMARY } else { TEXT_MUTED }),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "({}ch · {}k)",
                                                z.hw_channels.max(2),
                                                z.hw_sample_rate.max(44_100) / 1000
                                            ))
                                            .monospace()
                                            .size(8.5)
                                            .color(TEXT_MUTED),
                                        );

                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if console_button(ui, "XOV", false, ACCENT_CYAN, false).clicked() {
                                                sel.selected_zone = zi;
                                                *navigate_to = Some(ConsoleTab::Crossover);
                                            }
                                            if console_button(ui, "EQ", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                                                sel.selected_zone = zi;
                                                *navigate_to = Some(ConsoleTab::OutputEq);
                                            }

                                            // Channel-pair selector ONLY listing real supported pairs!
                                            let max_pairs = ((z.hw_channels.max(2)) / 2).clamp(1, 8);
                                            if max_pairs > 1 {
                                                let pair_lbl = if z.output_channel_pair.is_empty() {
                                                    "Ch 1-2".to_string()
                                                } else {
                                                    z.output_channel_pair.replace("channels-", "Ch ")
                                                };
                                                egui::ComboBox::from_id_salt(("spk_pair_cb", zi))
                                                    .selected_text(RichText::new(pair_lbl).monospace().size(9.0))
                                                    .width(74.0)
                                                    .show_ui(ui, |ui| {
                                                        for p_idx in 0..max_pairs {
                                                            let c0 = p_idx * 2;
                                                            let c1 = c0 + 1;
                                                            let code = if p_idx == 0 {
                                                                String::new()
                                                            } else {
                                                                format!("channels-{c0}-{c1}")
                                                            };
                                                            let lbl = format!("Ch {}-{}", c0 + 1, c1 + 1);
                                                            if ui.selectable_value(&mut z.output_channel_pair, code, lbl).clicked() {
                                                                changed = true;
                                                            }
                                                        }
                                                    });
                                            }

                                            // Role tag selector for real speaker
                                            egui::ComboBox::from_id_salt(("spk_role_cb", zi))
                                                .selected_text(RichText::new(z.role.to_uppercase()).monospace().size(8.5))
                                                .width(78.0)
                                                .show_ui(ui, |ui| {
                                                    for (code, lbl) in [
                                                        ("main-lr", "Main PA"),
                                                        ("sub", "Subwoofer"),
                                                        ("delay", "Delay Fill"),
                                                        ("monitor", "Monitor"),
                                                        ("livestream", "Stream"),
                                                        ("aux", "Aux Out"),
                                                    ] {
                                                        if ui.selectable_value(&mut z.role, code.to_string(), lbl).clicked() {
                                                            changed = true;
                                                        }
                                                    }
                                                });
                                        });
                                    });
                                },
                            );
                            ui.add_space(5.0);
                        }

                        if let Some(ep) = promote_ep {
                            state.set_primary_speaker(&ep);
                            changed = true;
                        }
                    }
                });
            });
        }

        // Sub-tab 1: True N x M Full Routing Matrix (Real Available Inputs x Real Available Speakers!)
        1 => {
            studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
                ui.label(
                    RichText::new("TRUE N x M ROUTING MATRIX (AVAILABLE INPUTS -> AVAILABLE SPEAKERS)")
                        .monospace()
                        .size(11.0)
                        .strong()
                        .color(ACCENT_VIOLET_BRIGHT),
                );
                ui.label(
                    RichText::new("Toggle any speaker to MATRIX mode to build an independent custom send mix from available inputs.")
                        .size(10.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(10.0);

                if state.channels.is_empty() || state.zones.is_empty() {
                    ui.label(RichText::new("Waiting for available inputs and speakers...").color(TEXT_MUTED));
                } else {
                    let n_in = state.channels.len().min(4);
                    let iw = ui.available_width();
                    let cell_w = ((iw - 236.0) / n_in.max(1) as f32).clamp(90.0, 185.0);

                    ui.horizontal(|ui| {
                        ui.add_sized(Vec2::new(142.0, 22.0), egui::Label::new(RichText::new("SPEAKER").monospace().size(9.5).color(TEXT_MUTED)));
                        ui.add_sized(Vec2::new(82.0, 22.0), egui::Label::new(RichText::new("MODE").monospace().size(9.5).color(TEXT_MUTED)));
                        for (ci, ch) in state.channels.iter().enumerate().take(n_in) {
                            ui.add_sized(
                                Vec2::new(cell_w, 22.0),
                                egui::Label::new(
                                    RichText::new(format!("IN {}: {}", ci + 1, short_name(&ch.name, 12)))
                                        .monospace()
                                        .size(9.0)
                                        .color(ACCENT_CYAN),
                                ),
                            );
                        }
                    });
                    ui.separator();
                    ui.add_space(6.0);

                    for z in state.zones.iter_mut().take(7) {
                        if z.matrix_sends_db.len() < n_in {
                            z.matrix_sends_db.resize(n_in, -96.0);
                        }
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                Vec2::new(142.0, 26.0),
                                egui::Label::new(RichText::new(short_name(&z.name, 18)).size(10.0).strong().color(TEXT_PRIMARY)),
                            );
                            let mode_lbl = if z.matrix_enabled { "MATRIX" } else { "MASTER" };
                            if ui
                                .add_sized(
                                    Vec2::new(76.0, 22.0),
                                    egui::Button::new(RichText::new(mode_lbl).monospace().size(9.0).strong().color(Color32::WHITE))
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
                            for send in z.matrix_sends_db.iter_mut().take(n_in) {
                                let is_on = *send > -79.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(cell_w, 26.0),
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
                }
            });
        }

        // Sub-tab 2: Integrated Room Auto-Calibration Studio (ATM + TuneEQ + 2049-Tap FIR)
        2 => {
            studio_card(ui, total_w, total_h, BORDER_SUBTLE, |ui| {
                if state.zones.is_empty() {
                    ui.label(RichText::new("No available speakers to calibrate.").color(TEXT_MUTED));
                    return;
                }
                if cal.target_zone_idx >= state.zones.len() {
                    cal.target_zone_idx = 0;
                }
                let captures: Vec<&EngineDeviceInfo> =
                    devices.iter().filter(|d| d.direction == "capture").collect();
                if cal.mic_endpoint_id.is_empty()
                    || !captures.iter().any(|d| d.id == cal.mic_endpoint_id)
                {
                    if let Some(first_mic) = captures.first() {
                        cal.mic_endpoint_id = first_mic.id.clone();
                    }
                }

                ui.horizontal(|ui| {
                    ui.label(RichText::new("SPEAKER:").monospace().size(9.5).color(TEXT_MUTED));
                    let z_name = short_name(&state.zones[cal.target_zone_idx].name, 18);
                    egui::ComboBox::from_id_salt("cal_rail_cb")
                        .selected_text(RichText::new(z_name).monospace().size(9.5))
                        .width(136.0)
                        .show_ui(ui, |ui| {
                            for (i, z) in state.zones.iter().enumerate() {
                                ui.selectable_value(&mut cal.target_zone_idx, i, &z.name);
                            }
                        });

                    ui.label(RichText::new("MIC:").monospace().size(9.5).color(TEXT_MUTED));
                    let mic_lbl = captures
                        .iter()
                        .find(|d| d.id == cal.mic_endpoint_id)
                        .map(|d| short_name(&d.label, 18))
                        .unwrap_or_else(|| "No Mic Detected".into());
                    egui::ComboBox::from_id_salt("cal_mic_cb")
                        .selected_text(RichText::new(mic_lbl).monospace().size(9.5))
                        .width(142.0)
                        .show_ui(ui, |ui| {
                            for dev in &captures {
                                ui.selectable_value(&mut cal.mic_endpoint_id, dev.id.clone(), &dev.label);
                            }
                        });

                    ui.label(RichText::new("CURVE:").monospace().size(9.5).color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("cal_curve_cb")
                        .selected_text(RichText::new(cal.target_preset.label()).monospace().size(9.0))
                        .width(142.0)
                        .show_ui(ui, |ui| {
                            for p in TargetCurvePreset::ALL {
                                ui.selectable_value(&mut cal.target_preset, p, p.label());
                            }
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = if cal.running { "SWEEPING (2s)..." } else { "RUN 2s SWEEP" };
                        if console_button(
                            ui,
                            lbl,
                            true,
                            if cal.running { ACCENT_AMBER } else { ACCENT_EMERALD },
                            cal.running || captures.is_empty(),
                        )
                        .clicked()
                        {
                            *trigger_sweep = true;
                        }
                    });
                });

                ui.add_space(6.0);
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
                let graph_h = (total_h - 160.0).clamp(130.0, 260.0);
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
                    studio_inner_card(ui, ui.available_width(), graph_h, BORDER_SUBTLE, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(
                                    cal.status_msg.as_deref().unwrap_or(
                                        "Place your measurement microphone (UMIK-1 / EMM-6) at the listening position and click RUN 2s SWEEP.\n\
                                         Measures sub-0.02 ms ATM speaker arrival time, room magnitude, TuneEQ filters, and 2049-tap Room FIR.",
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

        // Sub-tab 3: Zero-Latency Breakdown & Real-Time Engine Diagnostics
        _ => {
            let gap = 10.0_f32;
            let half_w = ((total_w - gap) * 0.5).max(300.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                studio_card(ui, half_w, total_h, BORDER_SUBTLE, |ui| {
                    ui.label(RichText::new("ZERO-LATENCY OUT-OF-BOX AUDIT").monospace().size(11.0).strong().color(ACCENT_EMERALD));
                    ui.add_space(10.0);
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
                        ("DSP Algorithmic Delay", format!("{lim_ms:.2} ms"), if lim_ms == 0.0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                        ("Intentional Master Delay", format!("{:.2} ms", state.master_delay_ms), ACCENT_CYAN),
                        ("Intentional Speaker Alignment", format!("{max_z_delay:.2} ms"), ACCENT_CYAN),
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
                        ui.add_space(8.0);
                    }
                });

                studio_card(ui, half_w, total_h, BORDER_SUBTLE, |ui| {
                    ui.label(RichText::new("24/7 REAL-TIME STABILITY TELEMETRY").monospace().size(11.0).strong().color(ACCENT_CYAN));
                    ui.add_space(10.0);
                    for (k, v, col) in [
                        ("Engine State", if running { "ONLINE (REAL-TIME)".into() } else { "STANDBY (ZERO HEAT)".into() }, if running { ACCENT_EMERALD } else { TEXT_MUTED }),
                        ("DSP CPU Load", format!("{:.2} %", diag.cpu_load_pct), ACCENT_VIOLET_BRIGHT),
                        ("Avg Callback Time", format!("{} us", diag.avg_exec_us), ACCENT_CYAN),
                        ("Peak Callback Time", format!("{} us", diag.max_exec_us), ACCENT_AMBER),
                        ("Deadline Misses", format!("{}", diag.deadline_misses), if diag.deadline_misses == 0 { ACCENT_EMERALD } else { ACCENT_ROSE }),
                        ("DAC Clip Samples", format!("{}", diag.clip_samples), if diag.clip_samples == 0 { ACCENT_EMERALD } else { ACCENT_ROSE }),
                        ("Native Working Set", format!("{ram_mb:.1} MB (Pure Native)"), ACCENT_EMERALD),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).size(10.5).color(TEXT_MUTED));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(v).monospace().size(10.5).strong().color(col));
                            });
                        });
                        ui.add_space(8.0);
                    }
                });
            });
        }
    }

    changed
}
