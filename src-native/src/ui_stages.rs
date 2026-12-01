//! Calrec Audio Ltd Broadcast Workspaces (`ui_stages.rs`) for HKM Audio System v2.0.
//!
//! Fixed-viewport broadcast engineering screens (`ZERO ScrollArea`):
//! 1. `Inputs`: Fader Bank (Argo strips), Path Processing (EQ/Dyn order swap + A/B + color/VCA), VCA Masters, 12-Pedal Inserts
//! 2. `DSP`: Clarity Kitchen, Bus Dynamics & Delay (live Transfer Curve + GR), 31-Band GEQ, Broadcast Protection
//! 3. `OutputEq`: Interactive 20-Band Parametric EQ with drag nodes & A/B Compare
//! 4. `Crossover`: 6-48 dB/oct HPF/LPF & All-Pass Phase, 3-Way LR24, Linear-Phase FIR
//! 5. `Outputs`: Real per-speaker metering + Limiter GR + Alignment Delay + Acoustic Summary
//! 6. `Routing`: Speaker Patchbay, N x M Matrix & Mix-Minus (N-1), Room Auto-Calibration (ATM), Engine Diagnostics.

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::calibrate::{MicCalibration, RoomCalibrationResult, TargetCurvePreset};
use crate::engine::dsp::{eval_biquad_complex, BiquadKind};
use crate::engine::fir::{design_linear_phase_crossover, design_room_eq_fir, load_impulse_file};
use crate::engine::params::{CallbackStats, EngineDeviceInfo, OutputCrossoverSlope};
use crate::engine::FastMeters;
use crate::state::{
    ClarityModel, ConsoleState, ConsoleTab, EqBandModel, RecallScope, ShowMemory, ZoneModel,
    ISO_31_HZ,
};
use crate::theme::*;
use crate::widgets::*;
use egui::{Align, Color32, Layout, RichText, Ui, Vec2};
use std::collections::HashMap;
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
    pub eq_ab_is_b: bool,
    pub eq_ab_store: HashMap<String, Vec<EqBandModel>>,
    pub ch_eq_ab_is_b: bool,
    pub ch_eq_ab_store: HashMap<String, (f64, f64, f64, f64)>,
    pub mix_minus_exclude_ch: usize,
    pub undo_memory: Option<ShowMemory>,
    pub new_memory_name: String,
    pub recall_scope: RecallScope,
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
            eq_ab_is_b: false,
            eq_ab_store: HashMap::new(),
            ch_eq_ab_is_b: false,
            ch_eq_ab_store: HashMap::new(),
            mix_minus_exclude_ch: 0,
            undo_memory: None,
            new_memory_name: String::new(),
            recall_scope: RecallScope::default(),
        }
    }
}

const PEDAL_SPEC: [(&str, &str, Color32); 12] = [
    ("noiseGate", "Noise Gate", CALREC_EMERALD),
    ("wah", "Auto-Wah", CALREC_AMBER),
    ("octaver", "Octaver", CALREC_BLUE_BRIGHT),
    ("compressor", "Studio Comp", CALREC_TEAL),
    ("overdrive", "Tube Drive", CALREC_AMBER),
    ("distortion", "Distortion", CALREC_CRIMSON),
    ("phaser", "Phaser", CALREC_BLUE),
    ("chorus", "Stereo Chorus", CALREC_TEAL),
    ("flanger", "Jet Flanger", CALREC_BLUE_BRIGHT),
    ("tremolo", "Tremolo", CALREC_EMERALD),
    ("delay", "Tape Delay", CALREC_YELLOW),
    ("reverb", "FDN Reverb", CALREC_BLUE),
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
        Vec2::new(w, 36.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).monospace().size(15.5).strong().color(TEXT_PRIMARY));
                ui.label(RichText::new(subtitle).size(9.5).color(TEXT_SECONDARY));
            });
            if let Some((active, labels)) = sub_tab {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    calrec_sub_tabs(ui, active, labels);
                });
            }
        },
    );
    ui.add_space(7.0);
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
        ui.label(RichText::new("PATH:").monospace().size(9.0).strong().color(TEXT_MUTED));
        for (i, z) in state.zones.iter().enumerate() {
            let active = *selected_zone == i;
            let is_pri = z.hardware_output_id == state.output_endpoint_id;
            let routed = is_pri || z.routed_enabled;
            let col = if active {
                CALREC_BLUE_BRIGHT
            } else {
                path_role_color(&z.role, is_pri, routed)
            };
            let dot = if routed { "● " } else { "○ " };
            let lbl = format!("{dot}{}", short_name(&z.name, 18));
            if calrec_tactile_button(ui, &lbl, active, col, false).clicked() {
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
// 1. INPUTS WORKSPACE (`Fader Bank` | `Path Processing` | `VCA Masters` | `12-Pedal Inserts`)
// ===========================================================================
pub fn render_workspace_inputs(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    meters: &FastMeters,
    running: bool,
    sample_rate: u32,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "INPUTS & FADER BANK",
        "Calrec Argo channel strips, VCA master control groups, path EQ/Dynamics & 12-pedal inserts",
        Some((
            &mut sel.inputs_subtab,
            &["Fader Bank", "Path Processing", "VCA Masters", "12-Pedal Inserts"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(380.0);
    let locked = sel.locked;

    if state.channels.is_empty() {
        calrec_panel(ui, total_w, total_h, Some(CALREC_TEAL), |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(
                        "No active audio input devices detected. Connect a microphone or audio interface and click RESCAN HARDWARE in Routing.",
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
        // Sub-tab 0: Calrec Argo Vertical Channel Strips (up to 4 per bank)
        0 => {
            let per_bank = 4usize;
            let total_banks = state.channels.len().div_ceil(per_bank).max(1);
            if sel.input_bank >= total_banks {
                sel.input_bank = 0;
            }
            let mut extra_h = 0.0_f32;
            if total_banks > 1 {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("FADER BANK:").monospace().size(9.0).color(TEXT_MUTED));
                    for b in 0..total_banks {
                        let s = b * per_bank + 1;
                        let e = ((b + 1) * per_bank).min(state.channels.len());
                        if calrec_tactile_button(ui, &format!("IN {s}-{e}"), sel.input_bank == b, CALREC_BLUE, false).clicked() {
                            sel.input_bank = b;
                        }
                    }
                });
                ui.add_space(5.0);
                extra_h = 28.0;
            }

            let start = sel.input_bank * per_bank;
            let end = (start + per_bank).min(state.channels.len());
            let count = (end - start).max(1);
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).max(150.0);
            let card_h = (total_h - extra_h).max(340.0);
            let fader_h = (card_h - 246.0).clamp(78.0, 210.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (i, ch) in state.channels.iter_mut().enumerate().take(end).skip(start) {
                    let is_sel = sel.selected_channel == i;
                    let strip_col = calrec_strip_color(&ch.color_tag);

                    calrec_panel(ui, col_w, card_h, Some(if is_sel { CALREC_BLUE_BRIGHT } else { strip_col }), |ui| {
                        let iw = ui.available_width();
                        let kind_sub = if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                            "LOOPBACK CAPTURE"
                        } else {
                            "WASAPI HARDWARE"
                        };
                        let eq_on = ch.eq_low_db.abs() > 0.1 || ch.eq_mid_db.abs() > 0.1 || ch.eq_high_db.abs() > 0.1 || ch.hpf_hz > 25.0;
                        let vca_lbl = ch.vca_group.map(|g| format!("V{}", g + 1));
                        let mut badges: Vec<(&str, bool, Color32)> = vec![
                            ("EQ", eq_on, CALREC_BLUE_BRIGHT),
                            ("DYN", ch.comp_enabled, CALREC_AMBER),
                            ("FX", ch.fx_enabled, CALREC_TEAL),
                        ];
                        if let Some(ref vl) = vca_lbl {
                            badges.insert(0, (vl.as_str(), true, CALREC_EMERALD));
                        }
                        if calrec_strip_oled(
                            ui,
                            iw,
                            &format!("IN {:02}", i + 1),
                            &short_name(&ch.name, 19),
                            kind_sub,
                            strip_col,
                            is_sel,
                            &badges,
                        )
                        .clicked()
                        {
                            sel.selected_channel = i;
                        }

                        ui.add_space(5.0);

                        // TRIM & PAN LED-Ring Encoders
                        ui.horizontal(|ui| {
                            let pad = ((iw - 134.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if calrec_encoder(ui, "TRIM", &mut ch.gain_db, -24.0, 36.0, 0.0, "dB", CALREC_TEAL, 34.0, locked) {
                                changed = true;
                            }
                            ui.add_space(6.0);
                            if calrec_encoder(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", CALREC_BLUE_BRIGHT, 34.0, locked) {
                                changed = true;
                            }
                        });

                        ui.add_space(5.0);

                        // Vertical 3D Linear Fader + Real Channel Level & GR Meter
                        let ch_rms = if running && !ch.mute {
                            meters.channel_rms_db.get(i).copied().unwrap_or(meters.pre_rms_db)
                        } else {
                            -60.0
                        };
                        let ch_pk = if running && !ch.mute {
                            meters.channel_peak_db.get(i).copied().unwrap_or(ch_rms)
                        } else {
                            -60.0
                        };
                        let ch_gr = if running && !ch.mute {
                            meters.channel_comp_gr_db.get(i).copied().unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        ui.horizontal(|ui| {
                            let pad = ((iw - 76.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if calrec_fader(ui, &mut ch.fader_db, -48.0, 12.0, 0.0, 46.0, fader_h, strip_col, true, locked) {
                                changed = true;
                            }
                            ui.add_space(8.0);
                            calrec_strip_meter_with_gr(ui, fader_h, ch_rms, ch_pk, ch_gr);
                        });

                        ui.allocate_ui_with_layout(Vec2::new(iw, 16.0), Layout::top_down(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:+.1} dB", ch.fader_db))
                                    .monospace()
                                    .size(9.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });

                        ui.add_space(3.0);
                        let btn_w = ((iw - 8.0) / 3.0).max(40.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if calrec_tactile_button_sized(ui, "CUT", ch.mute, CALREC_CRIMSON, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.mute = !ch.mute;
                                changed = true;
                            }
                            if calrec_tactile_button_sized(ui, "PFL", ch.solo, CALREC_AMBER, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.solo = !ch.solo;
                                changed = true;
                            }
                            if calrec_tactile_button_sized(ui, "FX", ch.fx_enabled, CALREC_TEAL, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.fx_enabled = !ch.fx_enabled;
                                changed = true;
                            }
                        });
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if calrec_tactile_button_sized(ui, "PAD", ch.pad_db, CALREC_AMBER, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.pad_db = !ch.pad_db;
                                changed = true;
                            }
                            if calrec_tactile_button_sized(ui, "Ø180", ch.polarity_inverted, CALREC_CRIMSON, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.polarity_inverted = !ch.polarity_inverted;
                                changed = true;
                            }
                            if calrec_tactile_button_sized(ui, "ACCESS", is_sel, CALREC_BLUE, false, Vec2::new(btn_w, 22.0)).clicked() {
                                sel.selected_channel = i;
                                sel.inputs_subtab = 1;
                            }
                        });
                    });
                }
            });
        }

        // Sub-tab 1: Path Processing (Color, VCA, Order Swap EQ<->DYN, A/B, Preamp, EQ Plot, Dynamics Curve)
        1 => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("ACCESS:").monospace().size(9.0).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let col = calrec_strip_color(&c.color_tag);
                    let lbl = format!("IN{} · {}", i + 1, short_name(&c.name, 14));
                    if calrec_tactile_button(ui, &lbl, sel.selected_channel == i, if sel.selected_channel == i { CALREC_BLUE_BRIGHT } else { col }, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(5.0);

            // Second toolbar: User Path Color + VCA Assign + DSP Order Swap + Channel EQ A/B
            let ch_idx = sel.selected_channel;
            let ch = &mut state.channels[ch_idx];
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("COLOR:").monospace().size(8.5).color(TEXT_MUTED));
                for &(tag, short, col) in &CALREC_STRIP_COLORS {
                    if calrec_tactile_button(ui, short, ch.color_tag == tag, col, locked).clicked() {
                        ch.color_tag = tag.into();
                        changed = true;
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("VCA:").monospace().size(8.5).color(TEXT_MUTED));
                if calrec_tactile_button(ui, "OFF", ch.vca_group.is_none(), TEXT_SECONDARY, locked).clicked() {
                    ch.vca_group = None;
                    changed = true;
                }
                for vg in 0..4u8 {
                    if calrec_tactile_button(ui, &format!("V{}", vg + 1), ch.vca_group == Some(vg), CALREC_EMERALD, locked).clicked() {
                        ch.vca_group = Some(vg);
                        changed = true;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ord_lbl = if ch.dyn_pre_eq { "ORDER: DYN -> EQ" } else { "ORDER: EQ -> DYN" };
                    if calrec_tactile_button(ui, ord_lbl, ch.dyn_pre_eq, CALREC_AMBER, locked).clicked() {
                        ch.dyn_pre_eq = !ch.dyn_pre_eq;
                        changed = true;
                    }
                });
            });
            ui.add_space(6.0);

            let card_h = (total_h - 62.0).max(280.0);
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(195.0);
            let ch_rms = if running && !ch.mute {
                meters.channel_rms_db.get(ch_idx).copied().unwrap_or(meters.pre_rms_db)
            } else {
                -60.0
            };
            let ch_gr = if running && !ch.mute {
                meters.channel_comp_gr_db.get(ch_idx).copied().unwrap_or(0.0)
            } else {
                0.0
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Panel 1: Input Stage & Preamp
                calrec_panel(ui, col_w, card_h, Some(CALREC_TEAL), |ui| {
                    ui.label(RichText::new("INPUT STAGE & PREAMP").monospace().size(10.5).strong().color(CALREC_TEAL));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "PREAMP", &mut ch.gain_db, -24.0, 36.0, 0.0, "dB", CALREC_TEAL, 44.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if calrec_encoder(ui, "HPF CUT", &mut ch.hpf_hz, 20.0, 300.0, 20.0, "Hz", CALREC_AMBER, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "FADER", &mut ch.fader_db, -48.0, 12.0, 0.0, "dB", CALREC_BLUE_BRIGHT, 44.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if calrec_encoder(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", CALREC_EMERALD, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if calrec_tactile_button(ui, "-20dB PAD", ch.pad_db, CALREC_AMBER, locked).clicked() {
                            ch.pad_db = !ch.pad_db;
                            changed = true;
                        }
                        if calrec_tactile_button(ui, "POLARITY 180", ch.polarity_inverted, CALREC_CRIMSON, locked).clicked() {
                            ch.polarity_inverted = !ch.polarity_inverted;
                            changed = true;
                        }
                    });
                });

                // Panel 2: Channel 3-Band EQ + Mini Plot + A/B Compare
                calrec_panel(ui, col_w, card_h, Some(CALREC_BLUE), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("3-BAND CHANNEL EQ").monospace().size(10.5).strong().color(CALREC_BLUE_BRIGHT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_tactile_button(ui, "FLAT", false, CALREC_AMBER, locked).clicked() {
                                ch.eq_low_db = 0.0;
                                ch.eq_mid_db = 0.0;
                                ch.eq_high_db = 0.0;
                                changed = true;
                            }
                            let ab_lbl = if sel.ch_eq_ab_is_b { "EQ: B" } else { "EQ: A" };
                            if calrec_tactile_button(ui, ab_lbl, sel.ch_eq_ab_is_b, CALREC_BLUE_BRIGHT, locked).clicked() {
                                let cur = (ch.eq_low_db, ch.eq_mid_db, ch.eq_mid_freq_hz, ch.eq_high_db);
                                let prev = sel
                                    .ch_eq_ab_store
                                    .insert(ch.id.clone(), cur)
                                    .unwrap_or((0.0, 0.0, 1200.0, 0.0));
                                ch.eq_low_db = prev.0;
                                ch.eq_mid_db = prev.1;
                                ch.eq_mid_freq_hz = prev.2;
                                ch.eq_high_db = prev.3;
                                sel.ch_eq_ab_is_b = !sel.ch_eq_ab_is_b;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let plot_h = (card_h - 208.0).clamp(64.0, 108.0);
                    calrec_channel_eq_mini_plot(
                        ui,
                        iw,
                        plot_h,
                        ch.hpf_hz,
                        ch.eq_low_db,
                        ch.eq_mid_db,
                        ch.eq_mid_freq_hz,
                        ch.eq_high_db,
                        sample_rate as f64,
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "LOW 100", &mut ch.eq_low_db, -15.0, 15.0, 0.0, "dB", CALREC_EMERALD, 36.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if calrec_encoder(ui, "HIGH 8k", &mut ch.eq_high_db, -15.0, 15.0, 0.0, "dB", CALREC_TEAL, 36.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "MID GAIN", &mut ch.eq_mid_db, -15.0, 15.0, 0.0, "dB", CALREC_BLUE_BRIGHT, 36.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if calrec_encoder(ui, "MID FREQ", &mut ch.eq_mid_freq_hz, 200.0, 5000.0, 1200.0, "Hz", CALREC_AMBER, 36.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Panel 3: Channel Dynamics (Live Transfer Curve + GR Bar + Encoders)
                calrec_panel(ui, col_w, card_h, Some(CALREC_AMBER), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("CHANNEL DYNAMICS").monospace().size(10.5).strong().color(CALREC_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut ch.comp_enabled, CALREC_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("DYN IN").monospace().size(8.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(4.0);
                    let curve_h = (card_h - 166.0).clamp(86.0, 140.0);
                    calrec_dynamics_curve(
                        ui,
                        iw,
                        curve_h,
                        false,
                        -50.0,
                        -30.0,
                        ch.comp_enabled,
                        ch.comp_threshold_db,
                        ch.comp_ratio,
                        0.0,
                        false,
                        -1.0,
                        ch_rms,
                        ch_gr,
                        "VCA COMP TRANSFER",
                    );
                    ui.add_space(4.0);
                    calrec_gr_bar(ui, "COMP GR", ch_gr, iw);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "THRESH", &mut ch.comp_threshold_db, -48.0, 0.0, -18.0, "dB", CALREC_AMBER, 42.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if calrec_encoder(ui, "RATIO", &mut ch.comp_ratio, 1.0, 12.0, 3.0, ":1", CALREC_CRIMSON, 42.0, locked) {
                            changed = true;
                        }
                    });
                });
            });
        }

        // Sub-tab 2: Calrec VCA Master Control Groups (VCA 1..4)
        2 => {
            state.ensure_vca_defaults();
            let gap = 8.0_f32;
            let bot_strip_h = 74.0_f32;
            let vca_h = (total_h - bot_strip_h - gap).max(240.0);
            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            let fader_h = (vca_h - 122.0).clamp(90.0, 240.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for vi in 0..4 {
                    let members = state.channels.iter().filter(|c| c.vca_group == Some(vi as u8)).count();
                    let v = &mut state.vca_groups[vi];
                    let vcol = calrec_strip_color(&v.color_tag);
                    calrec_panel(ui, col_w, vca_h, Some(vcol), |ui| {
                        let iw = ui.available_width();
                        calrec_strip_oled(
                            ui,
                            iw,
                            &format!("VCA {}", vi + 1),
                            &v.name,
                            &format!("{members} ASSIGNED CH"),
                            vcol,
                            false,
                            &[("GRP", members > 0, vcol)],
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let pad = ((iw - 52.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if calrec_fader(ui, &mut v.fader_db, -48.0, 12.0, 0.0, 52.0, fader_h, vcol, true, locked) {
                                changed = true;
                            }
                        });
                        ui.allocate_ui_with_layout(Vec2::new(iw, 16.0), Layout::top_down(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:+.1} dB", v.fader_db))
                                    .monospace()
                                    .size(9.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });
                        ui.add_space(3.0);
                        if calrec_tactile_button_sized(
                            ui,
                            if v.mute { "VCA CUT ON" } else { "VCA CUT" },
                            v.mute,
                            CALREC_CRIMSON,
                            locked,
                            Vec2::new(iw, 23.0),
                        )
                        .clicked()
                        {
                            v.mute = !v.mute;
                            changed = true;
                        }
                    });
                }
            });

            ui.add_space(gap);
            calrec_panel(ui, total_w, bot_strip_h, Some(CALREC_BLUE), |ui| {
                ui.label(RichText::new("CHANNEL TO VCA ASSIGNMENT MATRIX").monospace().size(9.5).strong().color(CALREC_BLUE_BRIGHT));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    for (ci, ch) in state.channels.iter_mut().enumerate().take(4) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.label(RichText::new(format!("IN{}:", ci + 1)).monospace().size(9.0).color(TEXT_SECONDARY));
                            if calrec_tactile_button(ui, "-", ch.vca_group.is_none(), TEXT_MUTED, locked).clicked() {
                                ch.vca_group = None;
                                changed = true;
                            }
                            for vg in 0..4u8 {
                                if calrec_tactile_button(ui, &format!("{}", vg + 1), ch.vca_group == Some(vg), CALREC_EMERALD, locked).clicked() {
                                    ch.vca_group = Some(vg);
                                    changed = true;
                                }
                            }
                        });
                    }
                });
            });
        }

        // Sub-tab 3: 12-Pedal Hardware Insert Bay
        _ => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("PATH:").monospace().size(9.0).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let lbl = format!("IN {} · {}", i + 1, short_name(&c.name, 16));
                    if calrec_tactile_button(ui, &lbl, sel.selected_channel == i, CALREC_BLUE, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(6.0);

            let ch = &mut state.channels[sel.selected_channel];
            let card_h = (total_h - 32.0).max(290.0);
            let gap = 8.0_f32;
            let left_w = ((total_w - gap) * 0.56).max(340.0);
            let right_w = (total_w - gap - left_w).max(250.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                calrec_panel(ui, left_w, card_h, Some(CALREC_TEAL), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("12-PEDAL INSERT BAY (ZERO-FFT)").monospace().size(10.5).strong().color(CALREC_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut ch.fx_enabled, CALREC_TEAL, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("INSERTS").monospace().size(9.0).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(8.0);
                    let tile_w = ((iw - 16.0) / 3.0).max(92.0);
                    for row in 0..4 {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for col in 0..3 {
                                let (id, label, color) = PEDAL_SPEC[row * 3 + col];
                                let engaged = ch.fx_slots.get(id).map(|s| s.engaged).unwrap_or(false);
                                let is_sel = sel.selected_pedal == id;
                                let resp = calrec_pedal_tile(ui, label, engaged, is_sel, color, tile_w);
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
                        ui.add_space(7.0);
                    }
                    ui.label(RichText::new("Click to inspect parameters · Double-click to engage/bypass").size(9.0).color(TEXT_MUTED));
                });

                calrec_panel(ui, right_w, card_h, Some(CALREC_BLUE), |ui| {
                    let (_, pname, pcol) = PEDAL_SPEC
                        .iter()
                        .find(|(id, _, _)| *id == sel.selected_pedal)
                        .copied()
                        .unwrap_or(("reverb", "FDN Reverb", CALREC_BLUE));
                    if let Some(slot) = ch.fx_slots.get_mut(&sel.selected_pedal) {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(pname.to_uppercase()).monospace().size(11.5).strong().color(pcol));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if calrec_led_switch(ui, &mut slot.engaged, pcol, locked) {
                                    if slot.engaged {
                                        ch.fx_enabled = true;
                                    }
                                    changed = true;
                                }
                                ui.label(RichText::new("ENGAGE").monospace().size(9.0).color(TEXT_MUTED));
                            });
                        });
                        ui.add_space(10.0);
                        let keys: Vec<String> = slot.params.keys().cloned().collect();
                        for chunk in keys.chunks(3) {
                            ui.horizontal(|ui| {
                                for k in chunk {
                                    if let Some(val) = slot.params.get_mut(k) {
                                        let (mn, mx, unit) = match k.as_str() {
                                            "threshold" | "range" => (-60.0, 0.0, "dB"),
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
                                        if calrec_encoder(ui, &k.to_uppercase(), val, mn, mx, *val, unit, pcol, 38.0, locked) {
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
// 2. DSP WORKSPACE (`Clarity Kitchen` | `Bus Dynamics & Delay` | `31-Band GEQ` | `Broadcast Protection`)
// ===========================================================================
pub fn render_workspace_dsp(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    meters: &FastMeters,
    telemetry: &SignalTelemetry,
    spectrum: &SpectrumData,
    running: bool,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "MASTER DSP ENGINE",
        "Clarity Kitchen, Bus Dynamics with live transfer curve, 31-Band GEQ & Broadcast Protection",
        Some((
            &mut sel.dsp_subtab,
            &["Clarity Kitchen", "Bus Dynamics & Delay", "31-Band GEQ", "Broadcast Protection"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(380.0);
    let locked = sel.locked;

    match sel.dsp_subtab {
        // Sub-tab 0: Clarity Kitchen + Live RTA
        0 => {
            let plot_h = (total_h * 0.42).clamp(130.0, 225.0);
            calrec_rta_plot(
                ui,
                plot_h,
                &spectrum.frequencies,
                &spectrum.post_db,
                CALREC_TEAL,
                "MASTER BUS POST-DSP RTA SPECTRUM (20 Hz - 20 kHz)",
            );
            ui.add_space(8.0);

            let card_h = (total_h - plot_h - 8.0).max(195.0);
            calrec_panel(ui, total_w, card_h, Some(CALREC_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CLARITY KITCHEN").monospace().size(10.5).strong().color(CALREC_BLUE_BRIGHT));
                    ui.add_space(6.0);
                    for (id, lbl) in [
                        ("studio-clarity", "STUDIO"),
                        ("pc-speaker-pro", "PC SPK"),
                        ("broadcast-voice", "VOICE"),
                        ("live-worship", "WORSHIP"),
                        ("reference-pure", "PURE OFF"),
                    ] {
                        if calrec_tactile_button(ui, lbl, state.clarity.profile == id, CALREC_TEAL, locked).clicked() {
                            state.clarity = ClarityModel::preset(id);
                            changed = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if calrec_led_switch(ui, &mut state.clarity.enabled, CALREC_BLUE, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("IN").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });

                ui.add_space(10.0);
                let knob_sz = ((total_w - 200.0) / 6.0).clamp(38.0, 56.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if calrec_encoder(ui, "DE-MUD", &mut state.clarity.de_mud_pct, 0.0, 100.0, 45.0, "%", CALREC_AMBER, knob_sz, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "FOCUS", &mut state.clarity.focus_pct, 0.0, 100.0, 38.0, "%", CALREC_TEAL, knob_sz, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "AIR SILK", &mut state.clarity.air_silk_pct, 0.0, 100.0, 35.0, "%", CALREC_BLUE_BRIGHT, knob_sz, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "DEEP BASS", &mut state.clarity.deep_bass_pct, 0.0, 100.0, 30.0, "%", CALREC_EMERALD, knob_sz, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "GLUE", &mut state.clarity.glue_pct, 0.0, 100.0, 35.0, "%", CALREC_BLUE, knob_sz, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "SPACE", &mut state.clarity.space_pct, 0.0, 100.0, 35.0, "%", CALREC_YELLOW, knob_sz, locked) {
                        changed = true;
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if calrec_tactile_button(ui, "SMALL SPEAKER GUARD", state.clarity.small_speaker_guard, CALREC_EMERALD, locked).clicked() {
                        state.clarity.small_speaker_guard = !state.clarity.small_speaker_guard;
                        changed = true;
                    }
                    if calrec_tactile_button(ui, "AUTO LOUDNESS MATCH", state.clarity.auto_loudness_match, CALREC_TEAL, locked).clicked() {
                        state.clarity.auto_loudness_match = !state.clarity.auto_loudness_match;
                        changed = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "LUFS {:.1} | TP {:.1} dBTP | GR {:.1} dB",
                                telemetry.short_term_lufs, telemetry.true_peak_dbtp, telemetry.gain_reduction_db
                            ))
                            .monospace()
                            .size(9.5)
                            .color(CALREC_TEAL),
                        );
                    });
                });
            });
        }

        // Sub-tab 1: Master Bus Dynamics (Top Transfer Curve + GR Telemetry, Bottom 4 Modules)
        1 => {
            let gap = 8.0_f32;
            let top_h = (total_h * 0.29).clamp(104.0, 134.0);
            let bot_h = (total_h - top_h - gap).max(230.0);

            let curve_w = ((total_w - gap) * 0.48).max(260.0);
            let gr_w = (total_w - gap - curve_w).max(260.0);
            let live_in = if running { meters.pre_rms_db } else { -60.0 };
            let comp_gr = if running { meters.master_gr_db } else { 0.0 };
            let lim_gr = if running { meters.limiter_gr_db } else { 0.0 };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                calrec_dynamics_curve(
                    ui,
                    curve_w,
                    top_h,
                    state.gate_enabled,
                    state.gate_threshold_db,
                    state.gate_range_db,
                    state.comp_enabled,
                    state.comp_threshold_db,
                    state.comp_ratio,
                    state.comp_makeup_db,
                    state.limiter_enabled,
                    state.limiter_ceiling_db,
                    live_in,
                    comp_gr + lim_gr,
                    "MASTER BUS DYNAMICS TRANSFER CURVE",
                );

                calrec_panel(ui, gr_w, top_h, Some(CALREC_AMBER), |ui| {
                    let iw = ui.available_width();
                    ui.label(RichText::new("MASTER GAIN REDUCTION & LOUDNESS").monospace().size(9.5).strong().color(CALREC_AMBER));
                    ui.add_space(4.0);
                    calrec_gr_bar(ui, "BUS COMP", comp_gr, iw);
                    ui.add_space(3.0);
                    calrec_gr_bar(ui, "LIMITER", lim_gr, iw);
                    ui.add_space(4.0);
                    let mw = ((iw - 6.0) * 0.5).max(80.0);
                    let lufs_s = if running && telemetry.short_term_lufs > -85.0 {
                        format!("{:.1}", telemetry.short_term_lufs)
                    } else {
                        "-inf".into()
                    };
                    let tp_s = if running && telemetry.true_peak_dbtp > -85.0 {
                        format!("{:.1}", telemetry.true_peak_dbtp)
                    } else {
                        "-inf".into()
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        calrec_metric_well(ui, "LUFS-S", &lufs_s, "LU", CALREC_YELLOW, mw, 32.0);
                        calrec_metric_well(ui, "TRUE PEAK", &tp_s, "dBTP", CALREC_TEAL, mw, 32.0);
                    });
                });
            });

            ui.add_space(gap);

            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Card 1: Noise Gate & Hum Conditioning
                calrec_panel(ui, col_w, bot_h, Some(CALREC_EMERALD), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("NOISE GATE").monospace().size(10.0).strong().color(CALREC_EMERALD));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.gate_enabled, CALREC_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "THRESH", &mut state.gate_threshold_db, -80.0, -10.0, -50.0, "dB", CALREC_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "RANGE", &mut state.gate_range_db, -60.0, 0.0, -30.0, "dB", CALREC_TEAL, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new("HUM & DC CONDITIONING").monospace().size(8.5).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    if calrec_tactile_button(ui, "DC BLOCKER", state.dc_blocker_enabled, CALREC_TEAL, locked).clicked() {
                        state.dc_blocker_enabled = !state.dc_blocker_enabled;
                        changed = true;
                    }
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        for (k, lbl) in [("off", "OFF"), ("50hz", "50Hz"), ("60hz", "60Hz")] {
                            if calrec_tactile_button(ui, lbl, state.mains_hum_notch == k, CALREC_AMBER, locked).clicked() {
                                state.mains_hum_notch = k.into();
                                changed = true;
                            }
                        }
                    });
                });

                // Card 2: De-Esser & Stereo Width
                calrec_panel(ui, col_w, bot_h, Some(CALREC_TEAL), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("DE-ESSER").monospace().size(10.0).strong().color(CALREC_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.de_esser_enabled, CALREC_TEAL, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "FREQ", &mut state.de_esser_hz, 3000.0, 10000.0, 6500.0, "Hz", CALREC_TEAL, 34.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "THRESH", &mut state.de_esser_threshold_db, -45.0, 0.0, -22.0, "dB", CALREC_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "WIDTH", &mut state.stereo_width, 0.0, 2.0, 1.0, "x", CALREC_BLUE, 34.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(16.0);
                            if calrec_tactile_button(ui, "Ø180", state.polarity_inverted, CALREC_CRIMSON, locked).clicked() {
                                state.polarity_inverted = !state.polarity_inverted;
                                changed = true;
                            }
                        });
                    });
                });

                // Card 3: Bus Compressor
                calrec_panel(ui, col_w, bot_h, Some(CALREC_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("BUS COMP").monospace().size(10.0).strong().color(CALREC_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.comp_enabled, CALREC_AMBER, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "THRESH", &mut state.comp_threshold_db, -48.0, 0.0, -18.0, "dB", CALREC_AMBER, 34.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "RATIO", &mut state.comp_ratio, 1.0, 12.0, 2.5, ":1", CALREC_CRIMSON, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "ATTACK", &mut state.comp_attack_ms, 0.5, 100.0, 12.0, "ms", CALREC_TEAL, 34.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "MAKEUP", &mut state.comp_makeup_db, 0.0, 18.0, 0.0, "dB", CALREC_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Card 4: True-Peak Limiter & Master Delay
                calrec_panel(ui, col_w, bot_h, Some(CALREC_CRIMSON), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("LIMITER").monospace().size(10.0).strong().color(CALREC_CRIMSON));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.limiter_enabled, CALREC_CRIMSON, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "CEILING", &mut state.limiter_ceiling_db, -12.0, -0.1, -1.0, "dB", CALREC_CRIMSON, 34.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "RELEASE", &mut state.limiter_release_ms, 20.0, 400.0, 80.0, "ms", CALREC_AMBER, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "DELAY", &mut state.master_delay_ms, 0.0, 2000.0, 0.0, "ms", CALREC_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(10.0);
                            if calrec_led_switch(ui, &mut state.zero_latency_mode, CALREC_EMERALD, locked) {
                                changed = true;
                            }
                            ui.label(
                                RichText::new(if state.zero_latency_mode { "0.0ms" } else { "5ms LA" })
                                    .monospace()
                                    .size(8.5)
                                    .color(if state.zero_latency_mode { CALREC_EMERALD } else { CALREC_AMBER }),
                            );
                        });
                    });
                });
            });
        }

        // Sub-tab 2: Full-Width 31-Band Graphic EQ
        2 => {
            calrec_panel(ui, total_w, total_h, Some(CALREC_TEAL), |ui| {
                let iw = ui.available_width();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("31-BAND 1/3-OCTAVE ISO GRAPHIC EQ (20 Hz - 20 kHz)")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(CALREC_TEAL),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if calrec_tactile_button(ui, "FLATTEN ALL", false, CALREC_AMBER, locked).clicked() {
                            state.geq31_gains.fill(0.0);
                            changed = true;
                        }
                        if calrec_led_switch(ui, &mut state.geq31_enabled, CALREC_TEAL, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("GEQ IN").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });

                ui.add_space(8.0);
                let band_w = (iw / 31.0).max(15.0);
                let slider_w = (band_w - 4.0).clamp(12.0, 18.0);
                let slider_h = (total_h - 102.0).clamp(130.0, 310.0);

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
                                        .color(if g.abs() > 0.2 { CALREC_BLUE_BRIGHT } else { TEXT_MUTED }),
                                );
                                if calrec_fader(ui, g, -12.0, 12.0, 0.0, slider_w, slider_h, CALREC_TEAL, false, locked) {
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

        // Sub-tab 3: Broadcast Protection Suite (Smart AGC, Clean Standby, Quality Gate, Alignment Oscillator)
        _ => {
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(195.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Panel 1: Smart AGC Auto-Leveler
                calrec_panel(ui, col_w, total_h, Some(CALREC_BLUE), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SMART AGC AUTO-LEVELER").monospace().size(10.5).strong().color(CALREC_BLUE_BRIGHT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.smart_agc_enabled, CALREC_BLUE, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "TARGET", &mut state.smart_agc_target_rms_db, -32.0, -6.0, -18.0, "dB", CALREC_BLUE_BRIGHT, 44.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "MAX BOOST", &mut state.smart_agc_max_boost_db, 0.0, 18.0, 6.0, "dB", CALREC_EMERALD, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "MAX CUT", &mut state.smart_agc_max_cut_db, 0.0, 24.0, 12.0, "dB", CALREC_AMBER, 44.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(10.0);
                            calrec_metric_well(
                                ui,
                                "LIVE AGC",
                                &format!("{:+.1}", telemetry.agc_gain_db),
                                "dB",
                                CALREC_BLUE_BRIGHT,
                                96.0,
                                40.0,
                            );
                        });
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Broadcast voice & program automatic gain leveling with gated silence hold.")
                            .size(9.5)
                            .color(TEXT_MUTED),
                    );
                });

                // Panel 2: Clean Standby Gate & Quality Protection
                calrec_panel(ui, col_w, total_h, Some(CALREC_EMERALD), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("STANDBY & QUALITY GUARD").monospace().size(10.5).strong().color(CALREC_EMERALD));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.quality_gate_enabled, CALREC_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "MIN SCORE", &mut state.quality_gate_min_score, 40.0, 95.0, 80.0, "%", CALREC_EMERALD, 40.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "STBY THR", &mut state.standby_gate_threshold_db, -75.0, -30.0, -58.0, "dB", CALREC_TEAL, 40.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "HOLD", &mut state.standby_gate_hold_ms, 500.0, 8000.0, 2000.0, "ms", CALREC_BLUE, 40.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if calrec_led_switch(ui, &mut state.standby_gate_enabled, CALREC_TEAL, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("Adaptive Clean Standby Gate").size(10.0).color(TEXT_PRIMARY));
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if calrec_tactile_button(ui, "FBK PROTECT", state.quality_gate_feedback_protect, CALREC_CRIMSON, locked).clicked() {
                            state.quality_gate_feedback_protect = !state.quality_gate_feedback_protect;
                            changed = true;
                        }
                        if calrec_tactile_button(ui, "CLIP PROTECT", state.quality_gate_clip_protect, CALREC_AMBER, locked).clicked() {
                            state.quality_gate_clip_protect = !state.quality_gate_clip_protect;
                            changed = true;
                        }
                    });
                });

                // Panel 3: Broadcast Alignment Test Tone Oscillator
                calrec_panel(ui, col_w, total_h, Some(CALREC_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("TEST TONE OSCILLATOR").monospace().size(10.5).strong().color(CALREC_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut state.test_tone_enabled, CALREC_AMBER, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new("FREQUENCY").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (hz, lbl) in [(100.0, "100"), (440.0, "440"), (1000.0, "1k"), (10000.0, "10k")] {
                            if calrec_tactile_button(ui, lbl, (state.test_tone_hz - hz).abs() < 1.0, CALREC_AMBER, locked).clicked() {
                                state.test_tone_hz = hz;
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new("CALIBRATION LEVEL").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (db, lbl) in [(-20.0, "-20 dBFS"), (-18.0, "-18 dBFS"), (-12.0, "-12 dBFS")] {
                            if calrec_tactile_button(ui, lbl, (state.test_tone_db - db).abs() < 0.2, CALREC_TEAL, locked).clicked() {
                                state.test_tone_db = db;
                                changed = true;
                            }
                        }
                    });
                });
            });
        }
    }

    changed
}

// ===========================================================================
// 3. OUTPUT EQ WORKSPACE (Interactive 20-Band PEQ + A/B Compare)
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
        "OUTPUT PARAMETRIC EQ",
        "Interactive 20-band 64-bit SVF Parametric EQ per hardware speaker — drag nodes directly or fine-tune faders",
        Some((&mut sel.selected_eq_bank, &["Bands 1 - 10", "Bands 11 - 20"])),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    if state.zones.is_empty() {
        calrec_panel(ui, total_w, total_h, Some(CALREC_BLUE), |ui| {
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
            if calrec_tactile_button(ui, "FLATTEN", false, CALREC_AMBER, locked).clicked() {
                for b in &mut z.eq_bands {
                    b.gain_db = 0.0;
                }
                changed = true;
            }
            if calrec_tactile_button(ui, "COPY A>B", false, CALREC_TEAL, locked).clicked() {
                sel.eq_ab_store.insert(z.id.clone(), z.eq_bands.clone());
            }
            let ab_lbl = if sel.eq_ab_is_b { "CURVE B" } else { "CURVE A" };
            if calrec_tactile_button(ui, ab_lbl, sel.eq_ab_is_b, CALREC_BLUE_BRIGHT, locked).clicked() {
                let current = z.eq_bands.clone();
                if let Some(other) = sel.eq_ab_store.insert(z.id.clone(), current) {
                    if other.len() == z.eq_bands.len() {
                        z.eq_bands = other;
                    }
                } else {
                    for b in &mut z.eq_bands {
                        b.gain_db = 0.0;
                    }
                }
                sel.eq_ab_is_b = !sel.eq_ab_is_b;
                changed = true;
            }
            if calrec_led_switch(ui, &mut z.eq_enabled, CALREC_BLUE, locked) {
                changed = true;
            }
            ui.label(RichText::new("EQ IN").monospace().size(9.0).color(TEXT_MUTED));
        });
    });

    ui.add_space(6.0);
    let rem_h = (total_h - 32.0).max(310.0);
    let plot_h = (rem_h * 0.47).clamp(135.0, 235.0);
    let bank_h = (rem_h - plot_h - 8.0).max(165.0);

    let z = &mut state.zones[sel.selected_zone];
    let curve = eval_eq_curve(&z.eq_bands, sample_rate as f64);
    let start_idx = if sel.selected_eq_bank == 0 { 0 } else { 10 };
    let end_idx = (start_idx + 10).min(z.eq_bands.len());

    let (plot_changed, clicked_node) = calrec_eq_plot_interactive(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        &curve,
        &mut z.eq_bands,
        (start_idx, end_idx),
        CALREC_BLUE_BRIGHT,
        &format!("{} — 20-BAND PEQ ({} kHz)", z.name.to_uppercase(), sample_rate / 1000),
        locked,
    );
    if plot_changed {
        changed = true;
    }
    if let Some(node_idx) = clicked_node {
        sel.selected_eq_bank = if node_idx < 10 { 0 } else { 1 };
    }

    ui.add_space(8.0);

    let start_idx = if sel.selected_eq_bank == 0 { 0 } else { 10 };
    let end_idx = (start_idx + 10).min(z.eq_bands.len());
    let gap = 5.0_f32;
    let col_w = ((total_w - gap * 9.0) / 10.0).max(56.0);
    let fader_h = (bank_h - 114.0).clamp(44.0, 114.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (bi, b) in z.eq_bands.iter_mut().enumerate().take(end_idx).skip(start_idx) {
            let border = if b.enabled && b.gain_db.abs() > 0.1 {
                CALREC_BLUE_BRIGHT
            } else {
                BORDER_HAIRLINE
            };
            calrec_well(ui, col_w, bank_h, border, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    let b_lbl = format!("B{}", bi + 1);
                    if calrec_tactile_button(ui, &b_lbl, b.enabled, CALREC_TEAL, locked).clicked() {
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
                    if calrec_fader(ui, &mut b.gain_db, -18.0, 18.0, 0.0, 16.0, fader_h, CALREC_BLUE_BRIGHT, false, locked) {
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
// 4. CROSSOVER WORKSPACE (`6-48 dB & Phase` | `3-Way LR24` | `Linear-Phase FIR`)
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
        "CROSSOVER, PHASE & FIR",
        "Per-speaker 6-48 dB/oct Linkwitz-Riley / Butterworth / Bessel, All-Pass Phase & Partitioned FIR",
        Some((
            &mut sel.xover_subtab,
            &["6-48 dB HPF/LPF & Phase", "3-Way LR24 & Super Bass", "Linear-Phase FIR"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    if state.zones.is_empty() {
        calrec_panel(ui, total_w, total_h, Some(CALREC_TEAL), |ui| {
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
    ui.add_space(6.0);

    let rem_h = (total_h - 30.0).max(310.0);
    let plot_h = (rem_h * 0.45).clamp(130.0, 225.0);
    let bot_h = (rem_h - plot_h - 8.0).max(170.0);

    let z = &mut state.zones[sel.selected_zone];
    let (mag_curve, phase_curve) = compute_xover_mag_phase(z, sample_rate as f64);
    calrec_xover_mag_phase_graph(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        &mag_curve,
        &phase_curve,
        CALREC_BLUE_BRIGHT,
        CALREC_AMBER,
        &format!(
            "{} — MAGNITUDE & PHASE ({} / {} · {} kHz)",
            z.name.to_uppercase(),
            z.resolved_hpf_slope().label(),
            z.resolved_lpf_slope().label(),
            sample_rate / 1000
        ),
    );
    ui.add_space(8.0);

    match sel.xover_subtab {
        0 => {
            let gap = 8.0_f32;
            let left_w = ((total_w - gap) * 0.54).max(330.0);
            let right_w = (total_w - gap - left_w).max(260.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                calrec_panel(ui, left_w, bot_h, Some(CALREC_TEAL), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("HPF & LPF (6-48 dB/oct)").monospace().size(10.0).strong().color(CALREC_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut z.xover_enabled, CALREC_TEAL, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("ENABLE").monospace().size(8.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if calrec_tactile_button(ui, "HPF", z.hpf_enabled, CALREC_TEAL, locked).clicked() {
                                    z.hpf_enabled = !z.hpf_enabled;
                                    changed = true;
                                }
                                let mut cur_s = z.resolved_hpf_slope();
                                egui::ComboBox::from_id_salt(("hpf_slope_cb", sel.selected_zone))
                                    .selected_text(RichText::new(cur_s.label()).monospace().size(9.0))
                                    .width(114.0)
                                    .show_ui(ui, |ui| {
                                        for s in OutputCrossoverSlope::ALL {
                                            if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                z.hpf_slope = s.code().into();
                                                changed = true;
                                            }
                                        }
                                    });
                            });
                            if calrec_encoder(ui, "HPF FREQ", &mut z.hpf_hz, 20.0, 8000.0, 80.0, "Hz", CALREC_TEAL, 38.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if calrec_tactile_button(ui, "LPF", z.lpf_enabled, CALREC_AMBER, locked).clicked() {
                                    z.lpf_enabled = !z.lpf_enabled;
                                    changed = true;
                                }
                                let mut cur_s = z.resolved_lpf_slope();
                                egui::ComboBox::from_id_salt(("lpf_slope_cb", sel.selected_zone))
                                    .selected_text(RichText::new(cur_s.label()).monospace().size(9.0))
                                    .width(114.0)
                                    .show_ui(ui, |ui| {
                                        for s in OutputCrossoverSlope::ALL {
                                            if ui.selectable_value(&mut cur_s, s, s.label()).clicked() {
                                                z.lpf_slope = s.code().into();
                                                changed = true;
                                            }
                                        }
                                    });
                            });
                            if calrec_encoder(ui, "LPF FREQ", &mut z.lpf_hz, 60.0, 20000.0, 20000.0, "Hz", CALREC_AMBER, 38.0, locked) {
                                changed = true;
                            }
                        });
                    });
                });

                calrec_panel(ui, right_w, bot_h, Some(CALREC_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("ALL-PASS PHASE ALIGNMENT").monospace().size(10.0).strong().color(CALREC_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_tactile_button(ui, "POL 180", z.polarity_inverted, CALREC_CRIMSON, locked).clicked() {
                                z.polarity_inverted = !z.polarity_inverted;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    for (idx, ap) in z.phase_ap.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            if calrec_led_switch(ui, &mut ap.enabled, CALREC_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new(format!("AP{}", idx + 1)).monospace().size(9.0).strong().color(CALREC_AMBER));
                            for (ord, lbl) in [(1u8, "1st"), (2u8, "2nd")] {
                                if calrec_tactile_button(ui, lbl, ap.order == ord, CALREC_BLUE, locked).clicked() {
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
                        ui.add_space(6.0);
                    }
                });
            });
        }

        1 => {
            calrec_panel(ui, total_w, bot_h, Some(CALREC_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} — ISOLATED 3-WAY LR24 & SUPER BASS", z.name.to_uppercase()))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(CALREC_BLUE_BRIGHT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if calrec_led_switch(ui, &mut z.three_way_enabled, CALREC_BLUE, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("3-WAY ACTIVE").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if calrec_encoder(ui, "SUB/MID", &mut z.three_way_sub_mid_hz, 40.0, 300.0, 85.0, "Hz", CALREC_AMBER, 40.0, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "MID/HI", &mut z.three_way_mid_high_hz, 800.0, 8000.0, 2500.0, "Hz", CALREC_TEAL, 40.0, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "SUB GAIN", &mut z.three_way_sub_gain_db, -18.0, 12.0, 0.0, "dB", CALREC_AMBER, 40.0, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "MID GAIN", &mut z.three_way_mid_gain_db, -18.0, 12.0, 0.0, "dB", CALREC_EMERALD, 40.0, locked) {
                        changed = true;
                    }
                    if calrec_encoder(ui, "HI GAIN", &mut z.three_way_high_gain_db, -18.0, 12.0, 0.0, "dB", CALREC_BLUE_BRIGHT, 40.0, locked) {
                        changed = true;
                    }
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if calrec_led_switch(ui, &mut z.super_bass_enabled, CALREC_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("SUPER BASS").monospace().size(9.5).strong().color(CALREC_AMBER));
                        });
                        if calrec_encoder(ui, "BOOST", &mut z.super_bass_boost_db, 0.0, 12.0, 0.0, "dB", CALREC_AMBER, 34.0, locked) {
                            changed = true;
                        }
                    });
                });
            });
        }

        _ => {
            calrec_panel(ui, total_w, bot_h, Some(CALREC_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} — PARTITIONED LINEAR-PHASE FIR", z.name.to_uppercase()))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(CALREC_BLUE_BRIGHT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if calrec_led_switch(ui, &mut z.fir_enabled, CALREC_BLUE, locked || z.fir_kernel.is_none()) {
                            changed = true;
                        }
                        ui.label(RichText::new("FIR ACTIVE").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("TAPS:").monospace().size(9.0).color(TEXT_MUTED));
                    for t in [513usize, 1025, 2049, 4096] {
                        if calrec_tactile_button(ui, &format!("{t}"), sel.fir_taps_choice == t, CALREC_TEAL, locked).clicked() {
                            sel.fir_taps_choice = t;
                        }
                    }
                    if calrec_tactile_button(ui, "DESIGN LINEAR-PHASE XOVER", true, CALREC_BLUE, locked).clicked() {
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
                    if z.fir_kernel.is_some() && calrec_tactile_button(ui, "CLEAR FIR", false, CALREC_CRIMSON, locked).clicked() {
                        z.fir_taps.clear();
                        z.fir_kernel = None;
                        z.fir_label.clear();
                        z.fir_enabled = false;
                        sel.fir_status = Some("FIR cleared (0.00 ms restored)".into());
                        changed = true;
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("IMPORT IR (.wav / .txt):").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut sel.fir_import_path)
                            .desired_width((total_w - 300.0).max(160.0))
                            .hint_text("Path to rePhase / REW .wav or .txt impulse file..."),
                    );
                    if calrec_tactile_button(ui, "LOAD IR", false, CALREC_EMERALD, locked).clicked() {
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
                                sel.fir_status = Some(format!("Loaded IR '{fname}' ({} taps @ {} Hz)", z.fir_taps.len(), sr_use));
                                changed = true;
                            }
                            Err(e) => sel.fir_status = Some(format!("IR load error: {e}")),
                        }
                    }
                });
                ui.add_space(5.0);
                let status = sel.fir_status.as_deref().unwrap_or(if z.fir_kernel.is_some() {
                    &z.fir_label
                } else {
                    "No FIR loaded (0.00 ms zero-latency IIR mode active)."
                });
                ui.label(RichText::new(status).monospace().size(9.0).color(CALREC_TEAL));
            });
        }
    }

    changed
}

// ===========================================================================
// 5. OUTPUTS WORKSPACE (`Amplifiers & Delay` | `Speaker Acoustic Summary`)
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
        "OUTPUT SPEAKERS & AMPLIFIERS",
        "Per-speaker gain, alignment delay (0-2000 ms), true-peak limiters & live rail metering",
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
        calrec_panel(ui, total_w, total_h, Some(CALREC_EMERALD), |ui| {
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
            ui.label(RichText::new("SPEAKER BANK:").monospace().size(9.0).color(TEXT_MUTED));
            for b in 0..total_banks {
                let s = b * per_bank + 1;
                let e = ((b + 1) * per_bank).min(state.zones.len());
                if calrec_tactile_button(ui, &format!("SPK {s}-{e}"), sel.output_bank == b, CALREC_BLUE, false).clicked() {
                    sel.output_bank = b;
                }
            }
        });
        ui.add_space(5.0);
        extra_h = 28.0;
    }

    let start = sel.output_bank * per_bank;
    let end = (start + per_bank).min(state.zones.len());
    let count = (end - start).max(1);
    let gap = 7.0_f32;
    let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).max(138.0);
    let card_h = (total_h - extra_h).max(330.0);
    let primary_ep = state.output_endpoint_id.clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, z) in state.zones.iter_mut().enumerate().take(end).skip(start) {
            let is_primary = z.hardware_output_id == primary_ep;
            let active_route = is_primary || z.routed_enabled;
            let role_col = path_role_color(&z.role, is_primary, active_route);
            let rm = meters.rail_telemetry.get(&z.id).copied().unwrap_or_default();
            let z_rms = if running && active_route && !z.mute && !z.standby {
                rm.rms_db
            } else {
                -60.0
            };
            let z_pk = if running && active_route && !z.mute && !z.standby {
                rm.peak_db
            } else {
                -60.0
            };
            let z_gr = if running && active_route { rm.limiter_reduction_db } else { 0.0 };

            calrec_panel(ui, col_w, card_h, Some(if z.mute || z.standby { CALREC_CRIMSON } else { role_col }), |ui| {
                let iw = ui.available_width();
                let tag = if is_primary { "MAIN" } else { z.role.as_str() };
                calrec_strip_oled(
                    ui,
                    iw,
                    &tag.to_uppercase(),
                    &short_name(&z.name, 19),
                    &format!("{}ch · {}kHz", z.hw_channels.max(2), z.hw_sample_rate.max(44_100) / 1000),
                    role_col,
                    is_primary,
                    &[
                        ("OVL", rm.clipping && running, CALREC_CRIMSON),
                        ("LIM", z.limiter_enabled, CALREC_EMERALD),
                    ],
                );
                if !is_primary {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if z.routed_enabled { "ROUTED" } else { "UNROUTED" })
                                .monospace()
                                .size(8.5)
                                .color(if z.routed_enabled { CALREC_EMERALD } else { TEXT_MUTED }),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if calrec_led_switch(ui, &mut z.routed_enabled, CALREC_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                }

                ui.add_space(4.0);
                calrec_horizontal_led_meter(ui, z_rms, z_pk, iw, 6.0, 14);
                ui.add_space(3.0);
                calrec_gr_bar(ui, "LIM GR", z_gr, iw);
                ui.add_space(6.0);

                if sel.outputs_subtab == 0 {
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "TRIM", &mut z.level_db, -48.0, 12.0, 0.0, "dB", role_col, 32.0, locked) {
                            changed = true;
                        }
                        if calrec_encoder(ui, "DELAY", &mut z.delay_ms, 0.0, 2000.0, 0.0, "ms", CALREC_TEAL, 32.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if calrec_encoder(ui, "CEILING", &mut z.limiter_ceiling_db, -18.0, -0.1, -1.0, "dB", CALREC_CRIMSON, 32.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(16.0);
                            ui.label(
                                RichText::new(format!("{:.2} m", z.delay_ms * 0.343))
                                    .monospace()
                                    .size(9.0)
                                    .color(CALREC_TEAL),
                            );
                        });
                    });
                    ui.add_space(5.0);
                    let bw = ((iw - 4.0) * 0.5).max(46.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if calrec_tactile_button_sized(ui, "CUT", z.mute, CALREC_CRIMSON, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.mute = !z.mute;
                            changed = true;
                        }
                        if calrec_tactile_button_sized(ui, "STBY", z.standby, CALREC_AMBER, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.standby = !z.standby;
                            changed = true;
                        }
                    });
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if calrec_tactile_button_sized(ui, "LIM", z.limiter_enabled, CALREC_EMERALD, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.limiter_enabled = !z.limiter_enabled;
                            changed = true;
                        }
                        if calrec_tactile_button_sized(ui, "Ø180", z.polarity_inverted, CALREC_CRIMSON, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.polarity_inverted = !z.polarity_inverted;
                            changed = true;
                        }
                    });
                } else {
                    let dist_m = z.delay_ms * 0.343;
                    calrec_well(ui, iw, 126.0, BORDER_HAIRLINE, |ui| {
                        ui.label(RichText::new(format!("ROLE: {}", z.role.to_uppercase())).monospace().size(9.0).color(role_col));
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
                            .size(9.0)
                            .color(CALREC_TEAL),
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
                            .size(9.0)
                            .color(CALREC_AMBER),
                        );
                        ui.label(RichText::new(format!("DELAY: {:.2} ms ({:.2} m)", z.delay_ms, dist_m)).monospace().size(9.0).color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new(format!(
                                "FIR: {}",
                                if z.fir_enabled && z.fir_kernel.is_some() { z.fir_label.as_str() } else { "0.0ms IIR" }
                            ))
                            .monospace()
                            .size(9.0)
                            .color(CALREC_BLUE_BRIGHT),
                        );
                        ui.label(
                            RichText::new(format!("FEED: {}", if z.matrix_enabled { "N x M Matrix" } else { "Master Bus" }))
                                .monospace()
                                .size(9.0)
                                .color(CALREC_EMERALD),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if calrec_tactile_button(ui, "EDIT EQ", false, CALREC_BLUE, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        if calrec_tactile_button(ui, "XOVER", false, CALREC_TEAL, false).clicked() {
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
// 6. ROUTING WORKSPACE (`Speaker Patchbay` | `N x M Matrix & N-1` | `Room Calibration` | `Engine Diagnostics`)
// ===========================================================================
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_routing(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    cal: &mut CalibrationUiState,
    devices: &[EngineDeviceInfo],
    meters: &FastMeters,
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
        "PATCHBAY, MATRIX & CALIBRATION",
        "Hardware speaker routing, N x M Matrix & Mix-Minus (N-1), Room Calibration (ATM) & Diagnostics",
        Some((
            &mut sel.routing_subtab,
            &[
                "Speaker Patchbay",
                "N x M Matrix & N-1",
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
        // Sub-tab 0: Speaker Patchbay
        0 => {
            let gap = 8.0_f32;
            let left_w = ((total_w - gap) * 0.34).max(240.0);
            let right_w = (total_w - gap - left_w).max(380.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                calrec_panel(ui, left_w, total_h, Some(CALREC_TEAL), |ui| {
                    ui.label(RichText::new("AUDIO DRIVER & HARDWARE").monospace().size(10.5).strong().color(CALREC_TEAL));
                    ui.add_space(8.0);

                    let n_in = state.channels.len();
                    let n_out = state.zones.len();
                    let n_routed = state
                        .zones
                        .iter()
                        .filter(|z| z.routed_enabled || z.hardware_output_id == state.output_endpoint_id)
                        .count();

                    ui.label(RichText::new(format!("Inputs: {n_in} | Speakers: {n_out}")).monospace().size(9.5).color(CALREC_EMERALD));
                    ui.label(RichText::new(format!("Active Routed: {n_routed} / {n_out}")).monospace().size(9.5).color(CALREC_BLUE_BRIGHT));

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if calrec_led_switch(ui, &mut state.exclusive_mode, CALREC_AMBER, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("WASAPI Exclusive (~2.7 ms)").size(10.0).color(TEXT_PRIMARY));
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if calrec_led_switch(ui, &mut state.isolation_enabled, CALREC_BLUE, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("Desktop Source Isolation").size(10.0).color(TEXT_PRIMARY));
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if calrec_led_switch(ui, &mut state.zero_latency_mode, CALREC_EMERALD, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("Zero-Latency (0.0 ms DSP)").size(10.0).color(CALREC_EMERALD));
                    });

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if calrec_tactile_button(ui, "RESCAN HARDWARE", true, CALREC_TEAL, false).clicked() {
                            *rescan = true;
                        }
                        if calrec_tactile_button(ui, "STORE", false, CALREC_EMERALD, false).clicked() {
                            *save_now = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Only live Windows WASAPI & ASIO hardware endpoints appear. Toggle any secondary speaker ON for clock-locked multi-output routing.")
                            .size(9.0)
                            .color(TEXT_MUTED),
                    );
                });

                calrec_panel(ui, right_w, total_h, Some(CALREC_BLUE), |ui| {
                    ui.label(
                        RichText::new("LIVE SPEAKER PATCHBAY (MULTI-OUTPUT + MULTICHANNEL)")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(CALREC_BLUE_BRIGHT),
                    );
                    ui.add_space(6.0);

                    if state.zones.is_empty() {
                        ui.label(RichText::new("No output speakers detected. Click RESCAN HARDWARE.").size(10.5).color(TEXT_MUTED));
                    } else {
                        let mut promote_ep: Option<String> = None;
                        let primary_ep = state.output_endpoint_id.clone();

                        for (zi, z) in state.zones.iter_mut().enumerate().take(7) {
                            let is_primary = z.hardware_output_id == primary_ep;
                            let active_route = is_primary || z.routed_enabled;
                            let role_col = path_role_color(&z.role, is_primary, active_route);
                            let row_w = ui.available_width();

                            calrec_well(ui, row_w, 46.0, if is_primary { CALREC_CRIMSON } else if active_route { role_col } else { BORDER_HAIRLINE }, |ui| {
                                ui.horizontal(|ui| {
                                    if is_primary {
                                        ui.label(RichText::new("● MAIN").monospace().size(9.0).strong().color(CALREC_CRIMSON));
                                    } else {
                                        if calrec_led_switch(ui, &mut z.routed_enabled, role_col, locked) {
                                            changed = true;
                                        }
                                        if calrec_tactile_button(ui, "PRIMARY", false, CALREC_TEAL, locked).clicked() {
                                            promote_ep = Some(z.hardware_output_id.clone());
                                        }
                                    }

                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(short_name(&z.name, 22))
                                            .size(10.0)
                                            .strong()
                                            .color(if active_route { TEXT_PRIMARY } else { TEXT_MUTED }),
                                    );
                                    ui.label(
                                        RichText::new(format!("({}ch·{}k)", z.hw_channels.max(2), z.hw_sample_rate.max(44_100) / 1000))
                                            .monospace()
                                            .size(8.0)
                                            .color(TEXT_MUTED),
                                    );

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if calrec_tactile_button(ui, "XOV", false, CALREC_TEAL, false).clicked() {
                                            sel.selected_zone = zi;
                                            *navigate_to = Some(ConsoleTab::Crossover);
                                        }
                                        if calrec_tactile_button(ui, "EQ", false, CALREC_BLUE, false).clicked() {
                                            sel.selected_zone = zi;
                                            *navigate_to = Some(ConsoleTab::OutputEq);
                                        }

                                        let max_pairs = ((z.hw_channels.max(2)) / 2).clamp(1, 8);
                                        if max_pairs > 1 {
                                            let pair_lbl = if z.output_channel_pair.is_empty() {
                                                "Ch 1-2".to_string()
                                            } else {
                                                z.output_channel_pair.replace("channels-", "Ch ")
                                            };
                                            egui::ComboBox::from_id_salt(("spk_pair_cb", zi))
                                                .selected_text(RichText::new(pair_lbl).monospace().size(8.5))
                                                .width(68.0)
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

                                        egui::ComboBox::from_id_salt(("spk_role_cb", zi))
                                            .selected_text(RichText::new(z.role.to_uppercase()).monospace().size(8.5))
                                            .width(74.0)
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
                            });
                            ui.add_space(4.0);
                        }

                        if let Some(ep) = promote_ep {
                            state.set_primary_speaker(&ep);
                            changed = true;
                        }
                    }
                });
            });
        }

        // Sub-tab 1: True N x M Crosspoint Matrix & One-Click Mix-Minus (N-1)
        1 => {
            calrec_panel(ui, total_w, total_h, Some(CALREC_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("N x M CROSSPOINT MATRIX & MIX-MINUS (N-1)")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(CALREC_BLUE_BRIGHT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !state.zones.is_empty() && !state.channels.is_empty() {
                            if sel.selected_zone >= state.zones.len() {
                                sel.selected_zone = 0;
                            }
                            if sel.mix_minus_exclude_ch >= state.channels.len() {
                                sel.mix_minus_exclude_ch = 0;
                            }
                            if calrec_tactile_button(ui, "APPLY N-1 CLEAN FEED", true, CALREC_AMBER, locked).clicked() {
                                let z = &mut state.zones[sel.selected_zone];
                                let n_ch = state.channels.len().max(1);
                                z.matrix_enabled = true;
                                z.matrix_sends_db.resize(n_ch, 0.0);
                                for (ci, s) in z.matrix_sends_db.iter_mut().enumerate() {
                                    *s = if ci == sel.mix_minus_exclude_ch { -96.0 } else { 0.0 };
                                }
                                changed = true;
                                *toast_out = Some(format!(
                                    "Applied Mix-Minus (N-1 excluding IN {}) to {}",
                                    sel.mix_minus_exclude_ch + 1,
                                    z.name
                                ));
                            }
                            egui::ComboBox::from_id_salt("mm_excl_ch_cb")
                                .selected_text(RichText::new(format!("EXCL IN {}", sel.mix_minus_exclude_ch + 1)).monospace().size(8.5))
                                .width(84.0)
                                .show_ui(ui, |ui| {
                                    for (ci, c) in state.channels.iter().enumerate() {
                                        ui.selectable_value(&mut sel.mix_minus_exclude_ch, ci, format!("IN {}: {}", ci + 1, short_name(&c.name, 12)));
                                    }
                                });
                            egui::ComboBox::from_id_salt("mm_dest_z_cb")
                                .selected_text(RichText::new(short_name(&state.zones[sel.selected_zone].name, 14)).monospace().size(8.5))
                                .width(116.0)
                                .show_ui(ui, |ui| {
                                    for (zi, z) in state.zones.iter().enumerate() {
                                        ui.selectable_value(&mut sel.selected_zone, zi, &z.name);
                                    }
                                });
                            ui.label(RichText::new("N-1:").monospace().size(8.5).color(TEXT_MUTED));
                        }
                    });
                });
                ui.add_space(6.0);

                if state.channels.is_empty() || state.zones.is_empty() {
                    ui.label(RichText::new("Waiting for available inputs and speakers...").color(TEXT_MUTED));
                } else {
                    let n_in = state.channels.len().min(4);
                    let iw = ui.available_width();
                    let cell_w = ((iw - 230.0) / n_in.max(1) as f32).clamp(90.0, 185.0);

                    ui.horizontal(|ui| {
                        ui.add_sized(Vec2::new(142.0, 20.0), egui::Label::new(RichText::new("SPEAKER").monospace().size(9.0).color(TEXT_MUTED)));
                        ui.add_sized(Vec2::new(78.0, 20.0), egui::Label::new(RichText::new("BUS").monospace().size(9.0).color(TEXT_MUTED)));
                        for (ci, ch) in state.channels.iter().enumerate().take(n_in) {
                            let ccol = calrec_strip_color(&ch.color_tag);
                            ui.add_sized(
                                Vec2::new(cell_w, 20.0),
                                egui::Label::new(
                                    RichText::new(format!("IN {}: {}", ci + 1, short_name(&ch.name, 11)))
                                        .monospace()
                                        .size(8.5)
                                        .color(ccol),
                                ),
                            );
                        }
                    });
                    ui.separator();
                    ui.add_space(4.0);

                    for z in state.zones.iter_mut().take(7) {
                        if z.matrix_sends_db.len() < n_in {
                            z.matrix_sends_db.resize(n_in, -96.0);
                        }
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                Vec2::new(142.0, 24.0),
                                egui::Label::new(RichText::new(short_name(&z.name, 18)).size(9.5).strong().color(TEXT_PRIMARY)),
                            );
                            if calrec_tactile_button_sized(
                                ui,
                                if z.matrix_enabled { "MATRIX" } else { "MASTER" },
                                z.matrix_enabled,
                                CALREC_BLUE,
                                locked,
                                Vec2::new(72.0, 22.0),
                            )
                            .clicked()
                            {
                                z.matrix_enabled = !z.matrix_enabled;
                                changed = true;
                            }
                            ui.add_space(6.0);
                            for send in z.matrix_sends_db.iter_mut().take(n_in) {
                                let is_on = *send > -79.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(cell_w, 24.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        if calrec_tactile_button(
                                            ui,
                                            if is_on { "ON" } else { "OFF" },
                                            is_on && z.matrix_enabled,
                                            CALREC_EMERALD,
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
                        ui.add_space(5.0);
                    }
                }
            });
        }

        // Sub-tab 2: Room Auto-Calibration Studio (ATM + TuneEQ + 2049-Tap FIR)
        2 => {
            calrec_panel(ui, total_w, total_h, Some(CALREC_EMERALD), |ui| {
                if state.zones.is_empty() {
                    ui.label(RichText::new("No available speakers to calibrate.").color(TEXT_MUTED));
                    return;
                }
                if cal.target_zone_idx >= state.zones.len() {
                    cal.target_zone_idx = 0;
                }
                let captures: Vec<&EngineDeviceInfo> = devices.iter().filter(|d| d.direction == "capture").collect();
                if cal.mic_endpoint_id.is_empty() || !captures.iter().any(|d| d.id == cal.mic_endpoint_id) {
                    if let Some(first_mic) = captures.first() {
                        cal.mic_endpoint_id = first_mic.id.clone();
                    }
                }

                ui.horizontal(|ui| {
                    ui.label(RichText::new("SPEAKER:").monospace().size(9.0).color(TEXT_MUTED));
                    let z_name = short_name(&state.zones[cal.target_zone_idx].name, 16);
                    egui::ComboBox::from_id_salt("cal_rail_cb")
                        .selected_text(RichText::new(z_name).monospace().size(9.0))
                        .width(128.0)
                        .show_ui(ui, |ui| {
                            for (i, z) in state.zones.iter().enumerate() {
                                ui.selectable_value(&mut cal.target_zone_idx, i, &z.name);
                            }
                        });

                    ui.label(RichText::new("MIC:").monospace().size(9.0).color(TEXT_MUTED));
                    let mic_lbl = captures
                        .iter()
                        .find(|d| d.id == cal.mic_endpoint_id)
                        .map(|d| short_name(&d.label, 16))
                        .unwrap_or_else(|| "No Mic Detected".into());
                    egui::ComboBox::from_id_salt("cal_mic_cb")
                        .selected_text(RichText::new(mic_lbl).monospace().size(9.0))
                        .width(134.0)
                        .show_ui(ui, |ui| {
                            for dev in &captures {
                                ui.selectable_value(&mut cal.mic_endpoint_id, dev.id.clone(), &dev.label);
                            }
                        });

                    ui.label(RichText::new("CURVE:").monospace().size(9.0).color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("cal_curve_cb")
                        .selected_text(RichText::new(cal.target_preset.label()).monospace().size(8.5))
                        .width(134.0)
                        .show_ui(ui, |ui| {
                            for p in TargetCurvePreset::ALL {
                                ui.selectable_value(&mut cal.target_preset, p, p.label());
                            }
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = if cal.running { "SWEEPING..." } else { "RUN 2s SWEEP" };
                        if calrec_tactile_button(
                            ui,
                            lbl,
                            true,
                            if cal.running { CALREC_AMBER } else { CALREC_EMERALD },
                            cal.running || captures.is_empty(),
                        )
                        .clicked()
                        {
                            *trigger_sweep = true;
                        }
                    });
                });

                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("UMIK-1 / MIC CAL (.txt):").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut cal.mic_cal_path)
                            .desired_width((total_w - 310.0).max(150.0))
                            .hint_text("Optional UMIK-1 / Dayton EMM-6 calibration .txt file..."),
                    );
                    if calrec_tactile_button(ui, "LOAD CAL", false, CALREC_TEAL, false).clicked() {
                        let p = cal.mic_cal_path.trim().trim_matches('"');
                        match MicCalibration::from_file(Path::new(p)) {
                            Ok(c) => {
                                cal.status_msg = Some(format!("Loaded mic calibration '{}' ({} pts)", c.name, c.points.len()));
                                cal.mic_cal = Some(c);
                            }
                            Err(e) => cal.status_msg = Some(format!("Mic cal error: {e}")),
                        }
                    }
                    if cal.mic_cal.is_some() && calrec_tactile_button(ui, "CLEAR", false, CALREC_CRIMSON, false).clicked() {
                        cal.mic_cal = None;
                        cal.status_msg = Some("Mic calibration cleared".into());
                    }
                });

                ui.add_space(6.0);
                let graph_h = (total_h - 148.0).clamp(120.0, 250.0);
                if let Some(res) = cal.result.clone() {
                    calrec_calibration_graph(ui, graph_h, &res.freqs_hz, &res.measured_db, &res.target_db, &res.predicted_db);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "ATM: {:.2} ms ({:.2} m) | CONF: {:.0}% | RMS: {:.1} -> {:.1} dB",
                                res.detected_delay_ms, res.detected_distance_m, res.confidence_pct, res.rms_error_before_db, res.rms_error_after_db
                            ))
                            .monospace()
                            .size(9.0)
                            .strong()
                            .color(CALREC_EMERALD),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let z = &mut state.zones[cal.target_zone_idx];
                            if calrec_tactile_button(ui, "APPLY 2049t FIR", true, CALREC_BLUE, locked).clicked() {
                                z.fir_taps = design_room_eq_fir(res.sample_rate, 2049, &res.freqs_hz, &res.fir_correction_db);
                                z.fir_label = format!("RoomCal {}t", z.fir_taps.len());
                                z.compile_fir_kernel(res.sample_rate);
                                z.fir_enabled = true;
                                changed = true;
                                *toast_out = Some(format!("Applied 2049-tap Room FIR to {}", z.name));
                            }
                            if calrec_tactile_button(ui, &format!("APPLY TuneEQ ({})", res.suggested_eq.len()), true, CALREC_EMERALD, locked).clicked() {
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
                            if calrec_tactile_button(ui, "APPLY ATM DELAY", true, CALREC_TEAL, locked).clicked() {
                                z.delay_ms = (res.detected_delay_ms * 100.0).round() / 100.0;
                                changed = true;
                                *toast_out = Some(format!("Applied ATM {:.2} ms delay to {}", z.delay_ms, z.name));
                            }
                        });
                    });
                } else {
                    calrec_well(ui, ui.available_width(), graph_h, BORDER_HAIRLINE, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(
                                    cal.status_msg.as_deref().unwrap_or(
                                        "Place measurement microphone (UMIK-1 / EMM-6) at listening position and click RUN 2s SWEEP.\n\
                                         Measures sub-0.02 ms ATM speaker arrival time, room magnitude, TuneEQ filters, and 2049-tap Room FIR.",
                                    ),
                                )
                                .size(10.5)
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                }
            });
        }

        // Sub-tab 3: Zero-Latency Breakdown & 24/7 Stability Telemetry
        _ => {
            let gap = 8.0_f32;
            let half_w = ((total_w - gap) * 0.5).max(300.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                calrec_panel(ui, half_w, total_h, Some(CALREC_EMERALD), |ui| {
                    ui.label(RichText::new("ZERO-LATENCY OUT-OF-BOX AUDIT").monospace().size(10.5).strong().color(CALREC_EMERALD));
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
                        ("DSP Algorithmic Delay", format!("{lim_ms:.2} ms"), if lim_ms == 0.0 { CALREC_EMERALD } else { CALREC_AMBER }),
                        ("Intentional Master Delay", format!("{:.2} ms", state.master_delay_ms), CALREC_TEAL),
                        ("Intentional Speaker Alignment", format!("{max_z_delay:.2} ms"), CALREC_TEAL),
                        ("Optional Linear-Phase FIR", format!("{max_fir_ms:.2} ms"), CALREC_BLUE_BRIGHT),
                        ("TOTAL DSP DELAY", format!("{total_dsp:.2} ms"), if total_dsp == 0.0 { CALREC_EMERALD } else { CALREC_AMBER }),
                        ("Active Driver Mode", format!("{} @ {} Hz", render_mode.to_uppercase(), sample_rate), TEXT_PRIMARY),
                        ("WASAPI Capture / Aux Rings", "3-4 ms primary | 6-8 ms aux PLL".into(), CALREC_TEAL),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).size(10.0).color(TEXT_SECONDARY));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(v).monospace().size(10.0).strong().color(col));
                            });
                        });
                        ui.add_space(7.0);
                    }
                });

                calrec_panel(ui, half_w, total_h, Some(CALREC_BLUE), |ui| {
                    ui.label(RichText::new("24/7 REAL-TIME STABILITY TELEMETRY").monospace().size(10.5).strong().color(CALREC_BLUE_BRIGHT));
                    ui.add_space(10.0);
                    for (k, v, col) in [
                        ("Engine State", if running { "ONLINE (REAL-TIME)".into() } else { "STANDBY (ZERO HEAT)".into() }, if running { CALREC_EMERALD } else { TEXT_MUTED }),
                        ("DSP CPU Load", format!("{:.2} %", diag.cpu_load_pct), CALREC_BLUE_BRIGHT),
                        ("Callback Latency (Avg/p50/p95/p99/Max)", format!("{}/{}/{}/{}/{} us", diag.avg_exec_us, diag.p50_exec_us, diag.p95_exec_us, diag.p99_exec_us, diag.max_exec_us), CALREC_TEAL),
                        ("Callback Deadline Budget", format!("{} us", diag.deadline_us), TEXT_PRIMARY),
                        ("Deadline Misses", format!("{}", diag.deadline_misses), if diag.deadline_misses == 0 { CALREC_EMERALD } else { CALREC_CRIMSON }),
                        ("Ring Underruns / Overruns", format!("{} / {}", meters.underruns, meters.overruns), if meters.underruns == 0 && meters.overruns == 0 { CALREC_EMERALD } else { CALREC_AMBER }),
                        ("DAC Clip Samples", format!("{}", diag.clip_samples), if diag.clip_samples == 0 { CALREC_EMERALD } else { CALREC_CRIMSON }),
                        ("Native Working Set", format!("{ram_mb:.1} MB (Pure Native)"), CALREC_EMERALD),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).size(10.0).color(TEXT_SECONDARY));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(v).monospace().size(9.5).strong().color(col));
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
