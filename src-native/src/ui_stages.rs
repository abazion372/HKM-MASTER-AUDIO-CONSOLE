//! HKM Studio & Broadcast Workspaces (`ui_stages.rs`) for HKM Audio System v2.0.
//!
//! Fixed-viewport broadcast engineering screens (`ZERO ScrollArea`):
//! 1. `Inputs`: Fader Bank (console channel strips), Path Processing (EQ/Dyn order swap + A/B + color/VCA), VCA Masters, 12-Pedal Inserts
//! 2. `DSP`: Clarity Kitchen, Bus Dynamics & Delay (live Transfer Curve + GR), 31-Band GEQ, Broadcast Protection
//! 3. `OutputEq`: Interactive 20-Band Parametric EQ with drag nodes & A/B Compare
//! 4. `Crossover`: 6-48 dB/oct HPF/LPF & All-Pass Phase, 3-Way LR24, Linear-Phase FIR
//! 5. `Outputs`: Real per-speaker metering + Limiter GR + Alignment Delay + Acoustic Summary
//! 6. `Routing`: Speaker Patchbay, N x M Matrix & Mix-Minus (N-1), Room Auto-Calibration (ATM), Engine Diagnostics.

use crate::engine::afs::AfsLiveSlot;
use crate::engine::analyzer::SignalTelemetry;
use crate::engine::calibrate::{MicCalibration, RoomCalibrationResult, TargetCurvePreset};
use crate::engine::dsp::{eval_biquad_complex, BiquadKind};
use crate::engine::fir::{design_linear_phase_crossover, design_room_eq_fir, load_impulse_file};
use crate::engine::params::{EqFilterType,
    AfsFilterKind, AfsFilterMode, AfsFilterSpec, CallbackStats, EngineDeviceInfo,
    OutputCrossoverSlope,
};
use crate::engine::obs_shm::ObsBridgeStatus;
use crate::engine::recorder::{RecordFormat, RecordSource, RecorderStatus};
use crate::engine::FastMeters;
use crate::obs_plugin::ObsPluginStatus;
use crate::obs_ws::{ObsClient, ObsStatusSnapshot};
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

#[allow(dead_code)]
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
    pub xover_show_all_outputs: bool,
    pub outputs_subtab: usize,
    pub routing_subtab: usize,
    pub vca_ch_bank: usize,
    pub matrix_ch_bank: usize,
    pub matrix_zone_bank: usize,
    pub patchbay_zone_bank: usize,
    pub selected_afs_slot: usize,
    pub afs_manual_hz: f64,
    pub fir_taps_choice: usize,
    pub fir_import_path: String,
    pub fir_status: Option<String>,
    /// REW filter-settings import dialog (Output EQ workspace).
    pub rew_import: Option<RewImportUi>,
    pub locked: bool,
    pub eq_ab_is_b: bool,
    pub eq_ab_store: HashMap<String, Vec<EqBandModel>>,
    pub ch_eq_ab_is_b: bool,
    pub ch_eq_ab_store: HashMap<String, (f64, f64, f64, f64)>,
    pub mix_minus_exclude_ch: usize,
    pub undo_memory: Option<ShowMemory>,
    pub new_memory_name: String,
    pub recall_scope: RecallScope,
    /// `None` = Master Bus DSP; `Some(i)` = Dedicated Per-Speaker DSP (`OutputRail[i]`).
    pub dsp_target_zone: Option<usize>,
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
            xover_show_all_outputs: true,
            outputs_subtab: 0,
            routing_subtab: 0,
            vca_ch_bank: 0,
            matrix_ch_bank: 0,
            matrix_zone_bank: 0,
            patchbay_zone_bank: 0,
            selected_afs_slot: 0,
            afs_manual_hz: 1000.0,
            fir_taps_choice: 1025,
            fir_import_path: String::new(),
            fir_status: None,
            rew_import: None,
            locked: false,
            eq_ab_is_b: false,
            eq_ab_store: HashMap::new(),
            ch_eq_ab_is_b: false,
            ch_eq_ab_store: HashMap::new(),
            mix_minus_exclude_ch: 0,
            undo_memory: None,
            new_memory_name: String::new(),
            recall_scope: RecallScope::default(),
            dsp_target_zone: None,
        }
    }
}

/// State for the REW "Filter Settings" import dialog (Output EQ workspace).
#[derive(Default)]
pub struct RewImportUi {
    pub text: String,
    pub status: String,
    pub error: bool,
}

const PEDAL_SPEC: [(&str, &str, Color32); 12] = [
    ("noiseGate", "Noise Gate", ACCENT_EMERALD),
    ("wah", "Auto-Wah", ACCENT_AMBER),
    ("octaver", "Octaver", ACCENT_BLUE_BRIGHT),
    ("compressor", "Studio Comp", ACCENT_TEAL),
    ("overdrive", "Tube Drive", ACCENT_AMBER),
    ("distortion", "Distortion", ACCENT_CRIMSON),
    ("phaser", "Phaser", ACCENT_BLUE),
    ("chorus", "Stereo Chorus", ACCENT_TEAL),
    ("flanger", "Jet Flanger", ACCENT_BLUE_BRIGHT),
    ("tremolo", "Tremolo", ACCENT_EMERALD),
    ("delay", "Tape Delay", ACCENT_YELLOW),
    ("reverb", "FDN Reverb", ACCENT_BLUE),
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
    let w = ui.available_width().max(520.0);
    if w < 1040.0 {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).monospace().size(15.0).strong().color(TEXT_PRIMARY));
            ui.label(RichText::new(subtitle).size(9.5).color(TEXT_SECONDARY));
            if let Some((active, labels)) = sub_tab {
                ui.add_space(4.0);
                console_sub_tabs(ui, active, labels);
            }
        });
    } else {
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
                        console_sub_tabs(ui, active, labels);
                    });
                }
            },
        );
    }
    ui.add_space(7.0);
}

fn render_rail_selector_row(ui: &mut Ui, state: &ConsoleState, selected_zone: &mut usize) {
    if state.zones.is_empty() {
        return;
    }
    if *selected_zone >= state.zones.len() {
        *selected_zone = 0;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
        ui.label(RichText::new("OUTPUT:").monospace().size(9.0).strong().color(TEXT_MUTED));
        for (i, z) in state.zones.iter().enumerate() {
            let active = *selected_zone == i;
            let is_pri = z.hardware_output_id == state.output_endpoint_id;
            let routed = is_pri || z.routed_enabled;
            let col = if active {
                ACCENT_BLUE_BRIGHT
            } else {
                path_role_color(&z.role, is_pri, routed)
            };
            let dot = if routed { "●" } else { "○" };
            let ch_tag = if z.output_channel_pair.is_empty() {
                String::new()
            } else {
                format!(" {}", z.output_channel_pair.replace("channels-", "ch"))
            };
            let band = z.passband_summary();
            let lbl = format!("{dot} {}{ch_tag} [{band}]", short_name(&z.name, 16));
            if console_tactile_button(ui, &lbl, active, col, false).clicked() {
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
    let three_way_active = z.three_way_enabled || z.super_bass_enabled;
    let bw_q = std::f64::consts::FRAC_1_SQRT_2;
    let mul = |a: (f64, f64), b: (f64, f64)| -> (f64, f64) {
        (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
    };
    let db_lin = |db: f64| 10.0_f64.powf(db / 20.0);

    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let (mut re, mut im) = (1.0_f64, 0.0_f64);

        if three_way_active {
            let f1 = z.three_way_sub_mid_hz.clamp(40.0, 400.0);
            let f2 = z.three_way_mid_high_hz.clamp(f1 + 200.0, 16_000.0);
            let sub_lp = eval_biquad_complex(BiquadKind::Lowpass, sample_rate, f1, bw_q, 0.0, hz);
            let mut sub_c = mul(sub_lp, sub_lp);
            let sub_ap = eval_biquad_complex(BiquadKind::Allpass, sample_rate, f2, bw_q, 0.0, hz);
            sub_c = mul(sub_c, sub_ap);
            if z.super_bass_enabled {
                if z.super_bass_hpf_hz > 15.0 {
                    let infra = eval_biquad_complex(BiquadKind::Highpass, sample_rate, z.super_bass_hpf_hz, bw_q, 0.0, hz);
                    sub_c = mul(sub_c, mul(infra, infra));
                }
                let (sb_kind, sb_f, sb_q, sb_g) = match z.super_bass_mode {
                    0 => (BiquadKind::Peaking, 62.0, 2.1, z.super_bass_boost_db),
                    1 => (BiquadKind::Lowshelf, 46.0, 0.85, z.super_bass_boost_db * 0.85),
                    _ => (BiquadKind::Peaking, 40.0, 1.35, z.super_bass_boost_db),
                };
                let sb_c = eval_biquad_complex(sb_kind, sample_rate, sb_f, sb_q, sb_g, hz);
                sub_c = mul(sub_c, sb_c);
            }
            let mid_hp = eval_biquad_complex(BiquadKind::Highpass, sample_rate, f1, bw_q, 0.0, hz);
            let mid_lp = eval_biquad_complex(BiquadKind::Lowpass, sample_rate, f2, bw_q, 0.0, hz);
            let mid_c = mul(mul(mid_hp, mid_hp), mul(mid_lp, mid_lp));
            let hi_hp = eval_biquad_complex(BiquadKind::Highpass, sample_rate, f2, bw_q, 0.0, hz);
            let hi_c = mul(mul(mid_hp, mid_hp), mul(hi_hp, hi_hp));

            let any_solo = z.three_way_sub_solo || z.three_way_mid_solo || z.three_way_high_solo;
            let gs = if z.three_way_sub_mute || (any_solo && !z.three_way_sub_solo) {
                0.0
            } else {
                db_lin(z.three_way_sub_gain_db)
            };
            let gm = if z.three_way_mid_mute || (any_solo && !z.three_way_mid_solo) {
                0.0
            } else {
                db_lin(z.three_way_mid_gain_db)
            };
            let gh = if z.three_way_high_mute || (any_solo && !z.three_way_high_solo) {
                0.0
            } else {
                db_lin(z.three_way_high_gain_db)
            };
            re = sub_c.0 * gs + mid_c.0 * gm + hi_c.0 * gh;
            im = sub_c.1 * gs + mid_c.1 * gm + hi_c.1 * gh;
        }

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
        let mag_db = (20.0 * (re * re + im * im).sqrt().max(1e-6).log10()).clamp(-24.0, 12.0);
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
        "Modular broadcast channel strips, VCA master control groups, path EQ/Dynamics & 12-pedal inserts",
        Some((
            &mut sel.inputs_subtab,
            &["Faders", "Channel Strip", "Buses & Groups", "FX Pedals"],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(380.0);
    let locked = sel.locked;

    if state.channels.is_empty() {
        console_panel(ui, total_w, total_h, Some(ACCENT_TEAL), |ui| {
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
        // Sub-tab 0: Broadcast Vertical Channel Strips (ALL inputs visible with horizontal scroll!)
        0 => {
            let count = state.channels.len().max(1);
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).clamp(186.0, 260.0);
            let mut extra_h = 0.0_f32;
            if (count as f32) * (col_w + gap) > total_w + 4.0 {
                ui.label(
                    RichText::new(format!("ALL {count} INPUTS LOADED · SCROLL HORIZONTALLY FOR ALL STRIPS"))
                        .monospace()
                        .size(8.5)
                        .color(ACCENT_TEAL),
                );
                ui.add_space(4.0);
                extra_h = 20.0;
            }
            let card_h = (total_h - extra_h).max(385.0);
            let fader_h = (card_h - 246.0).clamp(96.0, 210.0);
            let sip_armed = state.sip_mode_armed;

            egui::ScrollArea::horizontal()
                .id_salt("hkm_inputs_fader_bay_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (i, ch) in state.channels.iter_mut().enumerate() {
                            let is_sel = sel.selected_channel == i;
                    let strip_col = strip_palette_color(&ch.color_tag);

                    console_panel(ui, col_w, card_h, Some(if is_sel { ACCENT_BLUE_BRIGHT } else { strip_col }), |ui| {
                        let iw = ui.available_width();
                        // LAT-6: live per-strip input latency (ring occupancy + device
                        // estimate) straight from engine telemetry — previously this
                        // existed only in the removed web UI, never in the native console.
                        let in_lat_ms = if running {
                            meters.channel_latency_ms.get(i).copied().unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        let feed_parked = running
                            && meters
                                .channel_parked
                                .get(i)
                                .copied()
                                .unwrap_or(false);
                        let kind_sub = if feed_parked {
                            // This strip's feed waits for its card's single
                            // HDAudio recording bus (Xonar DGX class).
                            "WASAPI · BUS PARKED".to_string()
                        } else if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                            format!("LOOPBACK · IN {in_lat_ms:.1}ms")
                        } else {
                            format!("WASAPI · IN {in_lat_ms:.1}ms")
                        };
                        let ch_rms = if running && !ch.mute {
                            meters.channel_rms_db.get(i).copied().unwrap_or(-60.0)
                        } else {
                            -60.0
                        };
                        let ch_pk = if running && !ch.mute {
                            meters.channel_peak_db.get(i).copied().unwrap_or(-60.0)
                        } else {
                            -60.0
                        };
                        let ch_gr = if running && !ch.mute {
                            meters.channel_comp_gr_db.get(i).copied().unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        let eq_on = ch.eq_low_db.abs() > 0.1 || ch.eq_mid_db.abs() > 0.1 || ch.eq_high_db.abs() > 0.1 || ch.hpf_hz > 25.0;
                        let vca_lbl = ch.vca_group.map(|g| format!("V{}", g + 1));
                        let mut badges: Vec<(&str, bool, Color32)> = vec![
                            ("CLIP", running && !ch.mute && ch_pk >= -0.15, ACCENT_CRIMSON),
                            ("EQ", eq_on, ACCENT_BLUE_BRIGHT),
                            ("DYN", ch.comp_enabled, ACCENT_AMBER),
                            ("FX", ch.fx_enabled, ACCENT_TEAL),
                        ];
                        if let Some(ref vl) = vca_lbl {
                            badges.insert(0, (vl.as_str(), true, ACCENT_EMERALD));
                        }
                        if console_strip_oled(
                            ui,
                            iw,
                            &format!("IN {:02}", i + 1),
                            &short_name(&ch.name, 19),
                            &kind_sub,
                            strip_col,
                            is_sel,
                            &badges,
                        )
                        .clicked()
                        {
                            sel.selected_channel = i;
                        }

                        ui.add_space(5.0);

                        // TRIM & PAN LED-Ring Encoders (signed dB around 0.0 dB unity!)
                        let is_loopback = ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID;
                        ui.horizontal(|ui| {
                            let pad = ((iw - 134.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if is_loopback {
                                if console_encoder(ui, "TRIM", &mut ch.gain_db, -24.0, 24.0, 0.0, "dB", ACCENT_TEAL, 34.0, locked) {
                                    changed = true;
                                }
                            } else {
                                let mut trim_db = (ch.gain_db - 24.0).clamp(-24.0, 36.0);
                                if console_encoder(ui, "TRIM", &mut trim_db, -24.0, 36.0, 0.0, "dB", ACCENT_TEAL, 34.0, locked) {
                                    ch.gain_db = (trim_db + 24.0).clamp(0.0, 60.0);
                                    changed = true;
                                }
                            }
                            ui.add_space(6.0);
                            if console_encoder(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_BLUE_BRIGHT, 34.0, locked) {
                                changed = true;
                            }
                        });

                        ui.add_space(5.0);

                        // Vertical 3D Linear Fader + Real Channel Level & GR Meter
                        ui.horizontal(|ui| {
                            let pad = ((iw - 76.0) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if console_fader(ui, &mut ch.fader_db, -48.0, 12.0, 0.0, 46.0, fader_h, strip_col, true, locked) {
                                changed = true;
                            }
                            ui.add_space(8.0);
                            console_strip_meter_with_gr(ui, fader_h, ch_rms, ch_pk, ch_gr);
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
                            if console_tactile_button_sized(ui, "CUT", ch.mute, ACCENT_CRIMSON, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.mute = !ch.mute;
                                changed = true;
                            }
                            let (pfl_lbl, pfl_col) = if sip_armed {
                                ("SIP!", ACCENT_CRIMSON)
                            } else {
                                ("PFL", ACCENT_AMBER)
                            };
                            if console_tactile_button_sized(ui, pfl_lbl, ch.solo, pfl_col, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.solo = !ch.solo;
                                changed = true;
                            }
                            if console_tactile_button_sized(ui, "FX", ch.fx_enabled, ACCENT_TEAL, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.fx_enabled = !ch.fx_enabled;
                                changed = true;
                            }
                        });
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if console_tactile_button_sized(ui, "PAD", ch.pad_db, ACCENT_AMBER, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.pad_db = !ch.pad_db;
                                changed = true;
                            }
                            if console_tactile_button_sized(ui, "Ø180", ch.polarity_inverted, ACCENT_CRIMSON, locked, Vec2::new(btn_w, 22.0)).clicked() {
                                ch.polarity_inverted = !ch.polarity_inverted;
                                changed = true;
                            }
                            if console_tactile_button_sized(ui, "ACCESS", is_sel, ACCENT_BLUE, false, Vec2::new(btn_w, 22.0)).clicked() {
                                sel.selected_channel = i;
                                sel.inputs_subtab = 1;
                            }
                        });
                    });
                }
            });
                });
        }

        // Sub-tab 1: Path Processing (Color, VCA, Order Swap EQ<->DYN, A/B, Preamp, EQ Plot, Dynamics Curve)
        1 => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.label(RichText::new("ACCESS:").monospace().size(9.0).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let col = strip_palette_color(&c.color_tag);
                    let lbl = format!("IN{} · {}", i + 1, short_name(&c.name, 16));
                    if console_tactile_button(ui, &lbl, sel.selected_channel == i, if sel.selected_channel == i { ACCENT_BLUE_BRIGHT } else { col }, false).clicked() {
                        sel.selected_channel = i;
                    }
                }
            });
            ui.add_space(5.0);

            // Second toolbar: User Path Color + VCA Assign + DSP Order Swap
            let ch_idx = sel.selected_channel;
            let ch = &mut state.channels[ch_idx];
            let is_loopback = ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.label(RichText::new("COLOR:").monospace().size(8.5).color(TEXT_MUTED));
                for &(tag, short, col) in &STRIP_PALETTE_COLORS {
                    if console_tactile_button(ui, short, ch.color_tag == tag, col, locked).clicked() {
                        ch.color_tag = tag.into();
                        changed = true;
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("VCA:").monospace().size(8.5).color(TEXT_MUTED));
                if console_tactile_button(ui, "OFF", ch.vca_group.is_none(), TEXT_SECONDARY, locked).clicked() {
                    ch.vca_group = None;
                    changed = true;
                }
                for vg in 0..4u8 {
                    if console_tactile_button(ui, &format!("V{}", vg + 1), ch.vca_group == Some(vg), ACCENT_EMERALD, locked).clicked() {
                        ch.vca_group = Some(vg);
                        changed = true;
                    }
                }
                let ord_lbl = if ch.dyn_pre_eq { "ORDER: DYN -> EQ" } else { "ORDER: EQ -> DYN" };
                if console_tactile_button(ui, ord_lbl, ch.dyn_pre_eq, ACCENT_AMBER, locked).clicked() {
                    ch.dyn_pre_eq = !ch.dyn_pre_eq;
                    changed = true;
                }
                if console_tactile_button(ui, "MAIN L/R", ch.assign_main, ACCENT_BLUE, locked).clicked() {
                    ch.assign_main = !ch.assign_main;
                    changed = true;
                }
                ui.label(RichText::new("MUTE GRP:").monospace().size(8.5).color(TEXT_MUTED));
                if console_tactile_button(ui, "-", ch.mute_group.is_none(), TEXT_SECONDARY, locked).clicked() {
                    ch.mute_group = None;
                    changed = true;
                }
                for mg in 0..4u8 {
                    if console_tactile_button(ui, &format!("M{}", mg + 1), ch.mute_group == Some(mg), ACCENT_CRIMSON, locked).clicked() {
                        ch.mute_group = Some(mg);
                        changed = true;
                    }
                }
                ui.label(RichText::new("BUS:").monospace().size(8.5).color(TEXT_MUTED));
                if ch.bus_sends_db.len() < 8 {
                    ch.bus_sends_db.resize(8, -96.0);
                }
                for (bi, send_val) in ch.bus_sends_db.iter_mut().enumerate().take(8usize) {
                    let send_on = *send_val > -79.0;
                    if console_tactile_button(ui, &format!("B{}", bi + 1), send_on, ACCENT_TEAL, locked).clicked() {
                        *send_val = if send_on { -96.0 } else { 0.0 };
                        changed = true;
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.label(RichText::new("1-CLICK PRESET:").monospace().size(8.5).color(ACCENT_TEAL));
                for &(lbl, id) in &[
                    ("VOCAL", "vocal"),
                    ("SPCH", "speech"),
                    ("BASS", "kick-bass"),
                    ("ACST", "acoustic"),
                    ("MEDIA", "media"),
                    ("FLAT", "flat"),
                ] {
                    if console_tactile_button(ui, lbl, false, ACCENT_BLUE, locked).clicked() {
                        ch.apply_strip_preset(id, is_loopback);
                        changed = true;
                    }
                }
            });
            ui.add_space(6.0);

            let card_h = (total_h - 86.0).max(260.0);
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(195.0);
            let ch_rms = if running && !ch.mute {
                meters.channel_rms_db.get(ch_idx).copied().unwrap_or(-60.0)
            } else {
                -60.0
            };
            let ch_pk = if running && !ch.mute {
                meters.channel_peak_db.get(ch_idx).copied().unwrap_or(-60.0)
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

                // Panel 1: Input Stage & Preamp (signed dB around 0.0 dB unity!)
                console_panel(ui, col_w, card_h, Some(ACCENT_TEAL), |ui| {
                    ui.label(RichText::new("INPUT STAGE & PREAMP").monospace().size(10.5).strong().color(ACCENT_TEAL));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if is_loopback {
                            if console_encoder(ui, "PREAMP", &mut ch.gain_db, -24.0, 24.0, 0.0, "dB", ACCENT_TEAL, 44.0, locked) {
                                changed = true;
                            }
                        } else {
                            let mut trim_db = (ch.gain_db - 24.0).clamp(-24.0, 36.0);
                            if console_encoder(ui, "PREAMP", &mut trim_db, -24.0, 36.0, 0.0, "dB", ACCENT_TEAL, 44.0, locked) {
                                ch.gain_db = (trim_db + 24.0).clamp(0.0, 60.0);
                                changed = true;
                            }
                        }
                        ui.add_space(6.0);
                        if console_encoder(ui, "HPF CUT", &mut ch.hpf_hz, 20.0, 300.0, 20.0, "Hz", ACCENT_AMBER, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "FADER", &mut ch.fader_db, -48.0, 12.0, 0.0, "dB", ACCENT_BLUE_BRIGHT, 44.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if console_encoder(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_EMERALD, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    // Input latency alignment (engine feature since v2.2.0; the knob
                    // lived only in the removed web UI — now on the native console).
                    // Delays THIS strip (0..=250 ms, dual-tap crossfaded) so faster
                    // sources time-align with loopback/process-loopback feeds.
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "IN DELAY", &mut ch.input_delay_ms, 0.0, 250.0, 0.0, "ms", ACCENT_TEAL, 44.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        let lat_col = if running {
                            if meters
                                .channel_parked
                                .get(ch_idx)
                                .copied()
                                .unwrap_or(false)
                            {
                                ACCENT_TEAL // parked on the card's single recording bus
                            } else {
                                let live_ms =
                                    meters.channel_latency_ms.get(ch_idx).copied().unwrap_or(0.0);
                                if live_ms > 0.5 { ACCENT_AMBER } else { ACCENT_EMERALD }
                            }
                        } else {
                            ACCENT_EMERALD
                        };
                        let lat_txt = if running {
                            if meters
                                .channel_parked
                                .get(ch_idx)
                                .copied()
                                .unwrap_or(false)
                            {
                                "IN LAT — BUS PARKED".into()
                            } else {
                                format!(
                                    "IN LAT {:.1}ms",
                                    meters.channel_latency_ms.get(ch_idx).copied().unwrap_or(0.0)
                                )
                            }
                        } else {
                            "IN LAT --".into()
                        };
                        ui.label(RichText::new(lat_txt).monospace().size(9.5).strong().color(lat_col));
                        // Automatic input alignment (ADC) compensation currently
                        // applied to THIS strip by `ALIGN AUTO` (0.0 when off or
                        // when this strip is already the slowest input).
                        let auto_ms = meters.channel_align_ms.get(ch_idx).copied().unwrap_or(0.0);
                        if running && auto_ms > 0.05 {
                            ui.label(
                                RichText::new(format!("+AUTO {auto_ms:.1}ms"))
                                    .monospace()
                                    .size(9.5)
                                    .strong()
                                    .color(ACCENT_TEAL),
                            );
                        }
                        let pk_col = if running && !ch.mute && ch_pk >= -0.15 {
                            ACCENT_CRIMSON
                        } else if running && !ch.mute && ch_pk > -6.0 {
                            ACCENT_AMBER
                        } else {
                            TEXT_SECONDARY
                        };
                        let pk_txt = if running && !ch.mute && ch_pk > -60.0 {
                            if ch_pk >= -0.15 {
                                format!("PRE CLIP {ch_pk:.1}dB")
                            } else {
                                format!("PRE {ch_pk:.1}dB")
                            }
                        } else {
                            "PRE --".into()
                        };
                        ui.label(RichText::new(pk_txt).monospace().size(9.0).strong().color(pk_col));
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if console_tactile_button(ui, "-20dB PAD", ch.pad_db, ACCENT_AMBER, locked).clicked() {
                            ch.pad_db = !ch.pad_db;
                            changed = true;
                        }
                        if console_tactile_button(ui, "POLARITY 180", ch.polarity_inverted, ACCENT_CRIMSON, locked).clicked() {
                            ch.polarity_inverted = !ch.polarity_inverted;
                            changed = true;
                        }
                    });
                });

                // Panel 2: Channel 3-Band EQ + Mini Plot + A/B Compare
                console_panel(ui, col_w, card_h, Some(ACCENT_BLUE), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("3-BAND CHANNEL EQ").monospace().size(10.5).strong().color(ACCENT_BLUE_BRIGHT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_tactile_button(ui, "FLAT", false, ACCENT_AMBER, locked).clicked() {
                                ch.eq_low_db = 0.0;
                                ch.eq_mid_db = 0.0;
                                ch.eq_high_db = 0.0;
                                changed = true;
                            }
                            let ab_lbl = if sel.ch_eq_ab_is_b { "EQ: B" } else { "EQ: A" };
                            if console_tactile_button(ui, ab_lbl, sel.ch_eq_ab_is_b, ACCENT_BLUE_BRIGHT, locked).clicked() {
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
                    console_channel_eq_mini_plot(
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
                        if console_encoder(ui, "LOW 100", &mut ch.eq_low_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 36.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if console_encoder(ui, "HIGH 8k", &mut ch.eq_high_db, -15.0, 15.0, 0.0, "dB", ACCENT_TEAL, 36.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "MID GAIN", &mut ch.eq_mid_db, -15.0, 15.0, 0.0, "dB", ACCENT_BLUE_BRIGHT, 36.0, locked) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                        if console_encoder(ui, "MID FREQ", &mut ch.eq_mid_freq_hz, 200.0, 5000.0, 1200.0, "Hz", ACCENT_AMBER, 36.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Panel 3: Channel Dynamics (Live Transfer Curve + GR Bar + Encoders)
                console_panel(ui, col_w, card_h, Some(ACCENT_AMBER), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("CHANNEL DYNAMICS").monospace().size(10.5).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut ch.comp_enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("DYN IN").monospace().size(8.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(4.0);
                    let curve_h = (card_h - 166.0).clamp(86.0, 140.0);
                    console_dynamics_curve(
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
                    console_gr_bar(ui, "COMP GR", ch_gr, iw);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "THRESH", &mut ch.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 42.0, locked) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        if console_encoder(ui, "RATIO", &mut ch.comp_ratio, 1.0, 12.0, 3.0, ":1", ACCENT_CRIMSON, 42.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
                        ui.label(RichText::new("ATK").monospace().size(8.5).color(TEXT_MUTED));
                        if ui
                            .add_enabled(
                                !locked,
                                egui::DragValue::new(&mut ch.comp_attack_ms)
                                    .range(1.0..=150.0)
                                    .speed(0.5)
                                    .suffix("ms")
                                    .max_decimals(0),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label(RichText::new("REL").monospace().size(8.5).color(TEXT_MUTED));
                        if ui
                            .add_enabled(
                                !locked,
                                egui::DragValue::new(&mut ch.comp_release_ms)
                                    .range(15.0..=800.0)
                                    .speed(2.0)
                                    .suffix("ms")
                                    .max_decimals(0),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label(RichText::new("MKUP").monospace().size(8.5).color(TEXT_MUTED));
                        if ui
                            .add_enabled(
                                !locked,
                                egui::DragValue::new(&mut ch.comp_makeup_db)
                                    .range(-6.0..=15.0)
                                    .speed(0.2)
                                    .suffix("dB")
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

        // Sub-tab 2: Console VCA Masters + Mix Buses (1..4) + Mute Groups (1..4) (`HKM-002`)
        2 => {
            state.ensure_vca_defaults();
            state.ensure_bus_defaults();
            let gap = 8.0_f32;
            let bus_strip_h = 132.0_f32;
            let bot_strip_h = 68.0_f32;
            let vca_h = (total_h - bot_strip_h - bus_strip_h - gap * 2.0).max(200.0);
            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            let fader_h = (vca_h - 122.0).clamp(72.0, 210.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for vi in 0..4 {
                    let members = state.channels.iter().filter(|c| c.vca_group == Some(vi as u8)).count();
                    let v = &mut state.vca_groups[vi];
                    let vcol = strip_palette_color(&v.color_tag);
                    console_panel(ui, col_w, vca_h, Some(vcol), |ui| {
                        let iw = ui.available_width();
                        console_strip_oled(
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
                            if console_fader(ui, &mut v.fader_db, -48.0, 12.0, 0.0, 52.0, fader_h, vcol, true, locked) {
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
                        if console_tactile_button_sized(
                            ui,
                            if v.mute { "VCA CUT ON" } else { "VCA CUT" },
                            v.mute,
                            ACCENT_CRIMSON,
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
            console_panel(ui, total_w, bot_strip_h, Some(ACCENT_BLUE), |ui| {
                ui.label(RichText::new("CHANNEL TO VCA ASSIGNMENT MATRIX").monospace().size(9.5).strong().color(ACCENT_BLUE_BRIGHT));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 5.0);
                    for (ci, ch) in state.channels.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.label(RichText::new(format!("IN{}:", ci + 1)).monospace().size(9.0).color(TEXT_SECONDARY));
                            if console_tactile_button(ui, "-", ch.vca_group.is_none(), TEXT_MUTED, locked).clicked() {
                                ch.vca_group = None;
                                changed = true;
                            }
                            for vg in 0..4u8 {
                                if console_tactile_button(ui, &format!("{}", vg + 1), ch.vca_group == Some(vg), ACCENT_EMERALD, locked).clicked() {
                                    ch.vca_group = Some(vg);
                                    changed = true;
                                }
                            }
                        });
                    }
                });
            });

            ui.add_space(gap);
            console_panel(ui, total_w, bus_strip_h, Some(ACCENT_TEAL), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.label(RichText::new("8 OUTPUT BUSES (SUBGROUPS / PARALLEL AUX) & MUTE GROUPS").monospace().size(9.5).strong().color(ACCENT_TEAL));
                    if console_tactile_button(ui, "5-BUS PARALLEL SPLIT", false, ACCENT_EMERALD, locked)
                        .on_hover_text("Route speakers 1..5+ each to their own independent Output Bus (Bus 1..5 -> DSP -> EQ -> Xover -> Amp)")
                        .clicked()
                    {
                        state.apply_five_bus_parallel_split();
                        changed = true;
                    }
                    ui.add_space(6.0);
                    for (mgi, mg_slot) in state.mute_groups.iter_mut().enumerate() {
                        let mg_on = *mg_slot;
                        if console_tactile_button(ui, &format!("MUTE GRP {}", mgi + 1), mg_on, ACCENT_CRIMSON, locked).clicked() {
                            *mg_slot = !mg_on;
                            changed = true;
                        }
                    }
                });
                ui.add_space(4.0);
                let bw = ((ui.available_width() - gap * 4.0) / 5.0).clamp(140.0, 210.0);
                egui::ScrollArea::horizontal()
                    .id_salt("hkm_output_buses_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (bi, b) in state.mix_buses.iter_mut().enumerate().take(8) {
                                let bcol = strip_palette_color(&b.color_tag);
                                let b_rms = if running && !b.mute {
                                    meters.bus_rms_db.get(bi).copied().unwrap_or(-60.0)
                                } else {
                                    -60.0
                                };
                                let b_pk = if running && !b.mute {
                                    meters.bus_peak_db.get(bi).copied().unwrap_or(-60.0)
                                } else {
                                    -60.0
                                };
                                console_well(ui, bw, 84.0, if b.mute { ACCENT_CRIMSON } else { bcol }, |ui| {
                                    let biw = ui.available_width();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&b.name).monospace().size(8.5).strong().color(bcol));
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(format!("{:+.1}dB", b.level_db)).monospace().size(8.5).color(TEXT_PRIMARY));
                                        });
                                    });
                                    console_horizontal_led_meter(ui, b_rms, b_pk, biw, 5.0, 12);
                                    ui.add_space(2.0);
                                    if console_horizontal_fader(ui, &mut b.level_db, -48.0, 10.0, 0.0, biw, bcol, locked) {
                                        changed = true;
                                    }
                                    ui.add_space(2.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        if console_tactile_button(ui, "CUT", b.mute, ACCENT_CRIMSON, locked).clicked() {
                                            b.mute = !b.mute;
                                            changed = true;
                                        }
                                        if console_tactile_button(ui, "PFL", b.solo, ACCENT_AMBER, locked).clicked() {
                                            b.solo = !b.solo;
                                            changed = true;
                                        }
                                        if console_tactile_button(ui, if b.assign_main { "SUB→PA" } else { "AUX" }, b.assign_main, ACCENT_EMERALD, locked).clicked() {
                                            b.assign_main = !b.assign_main;
                                            changed = true;
                                        }
                                    });
                                });
                            }
                        });
                    });
            });
        }

        // Sub-tab 3: 12-Pedal Hardware Insert Bay
        _ => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.label(RichText::new("PATH:").monospace().size(9.0).color(TEXT_MUTED));
                for (i, c) in state.channels.iter().enumerate() {
                    let lbl = format!("IN {} · {}", i + 1, short_name(&c.name, 16));
                    if console_tactile_button(ui, &lbl, sel.selected_channel == i, ACCENT_BLUE, false).clicked() {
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

                console_panel(ui, left_w, card_h, Some(ACCENT_TEAL), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("12-PEDAL INSERT BAY (ZERO-FFT)").monospace().size(10.5).strong().color(ACCENT_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut ch.fx_enabled, ACCENT_TEAL, locked) {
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
                                let resp = console_pedal_tile(ui, label, engaged, is_sel, color, tile_w);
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

                console_panel(ui, right_w, card_h, Some(ACCENT_BLUE), |ui| {
                    let (_, pname, pcol) = PEDAL_SPEC
                        .iter()
                        .find(|(id, _, _)| *id == sel.selected_pedal)
                        .copied()
                        .unwrap_or(("reverb", "FDN Reverb", ACCENT_BLUE));
                    if let Some(slot) = ch.fx_slots.get_mut(&sel.selected_pedal) {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(pname.to_uppercase()).monospace().size(11.5).strong().color(pcol));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if console_led_switch(ui, &mut slot.engaged, pcol, locked) {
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
                                        if console_encoder(ui, &k.to_uppercase(), val, mn, mx, *val, unit, pcol, 38.0, locked) {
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
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_dsp(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    meters: &FastMeters,
    telemetry: &SignalTelemetry,
    spectrum: &SpectrumData,
    running: bool,
    sample_rate: u32,
    navigate_to: &mut Option<ConsoleTab>,
) -> bool {
    let mut changed = false;
    if sel.dsp_target_zone.map(|idx| idx >= state.zones.len()).unwrap_or(false) {
        sel.dsp_target_zone = None;
    }
    if let Some(zi) = sel.dsp_target_zone {
        render_workspace_header(
            ui,
            &format!("SPEAKER {} DEDICATED DSP", zi + 1),
            "Isolated speaker-level DSP chain: Inputs -> Mixer -> Bus -> [SPK DSP] -> EQ -> Xover -> Amp -> Speaker",
            None,
        );
    } else {
        render_workspace_header(
            ui,
            "MASTER BUS DSP",
            "Shared Master Bus processing (use target selector below for per-speaker dedicated DSP)",
            Some((
                &mut sel.dsp_subtab,
                &[
                    "Clarity",
                    "Dynamics",
                    "31-Band EQ",
                    "Protection",
                    "Feedback AFS",
                ],
            )),
        );
    }

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = (avail.y - 30.0).max(340.0);
    let locked = sel.locked;

    egui::ScrollArea::horizontal()
        .id_salt("hkm_dsp_target_selector")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(RichText::new("DSP TARGET:").monospace().size(8.5).color(TEXT_MUTED));
                if console_tactile_button(ui, "MASTER BUS (SHARED)", sel.dsp_target_zone.is_none(), ACCENT_TEAL, false).clicked() {
                    sel.dsp_target_zone = None;
                }
                for (zi, z) in state.zones.iter().enumerate() {
                    let active = sel.dsp_target_zone == Some(zi);
                    let dot = if z.dsp.enabled { "● " } else { "" };
                    let lbl = format!("{dot}SPK {}: {}", zi + 1, short_name(&z.name, 14));
                    if console_tactile_button(
                        ui,
                        &lbl,
                        active,
                        if z.dsp.enabled { ACCENT_BLUE_BRIGHT } else { ACCENT_BLUE },
                        false,
                    )
                    .on_hover_text("Independent Per-Speaker DSP (before this speaker's EQ, Crossover, and Amplifier)")
                    .clicked()
                    {
                        sel.dsp_target_zone = Some(zi);
                    }
                }
            });
        });
    ui.add_space(4.0);

    if let Some(zi) = sel.dsp_target_zone {
        let z = &mut state.zones[zi];
        let zname = z.name.clone();
        let src_str = if z.matrix_enabled {
            "N x M MATRIX".to_string()
        } else if let Some(bi) = z.bus_source {
            format!("OUTPUT BUS {}", bi + 1)
        } else {
            "MASTER BUS".to_string()
        };
        let zdsp = &mut z.dsp;
        console_panel(ui, total_w, (total_h * 0.96).max(320.0), Some(ACCENT_BLUE_BRIGHT), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                if console_led_switch(ui, &mut zdsp.enabled, ACCENT_BLUE_BRIGHT, locked) {
                    changed = true;
                }
                ui.label(
                    RichText::new(format!("SPK {} DEDICATED DSP — {} ({src_str})", zi + 1, zname.to_uppercase()))
                        .monospace()
                        .size(10.5)
                        .strong()
                        .color(ACCENT_BLUE_BRIGHT),
                );
                if console_tactile_button(ui, "FLAT UNITY", false, TEXT_MUTED, locked).clicked() {
                    *zdsp = crate::state::RailDspModel::default();
                    zdsp.enabled = true;
                    changed = true;
                }
                if console_tactile_button(ui, "LOAD CLEAN PUNCH", false, ACCENT_EMERALD, locked).clicked() {
                    zdsp.enabled = true;
                    zdsp.clarity = ClarityModel::preset("clean-punch");
                    changed = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if console_tactile_button(ui, "SPEAKERS →", false, TEXT_SECONDARY, false).clicked() {
                        *navigate_to = Some(ConsoleTab::Outputs);
                    }
                    if console_tactile_button(ui, "XOVER →", false, ACCENT_TEAL, false).clicked() {
                        sel.selected_zone = zi;
                        *navigate_to = Some(ConsoleTab::Crossover);
                    }
                    if console_tactile_button(ui, "EDIT EQ →", false, ACCENT_BLUE, false).clicked() {
                        sel.selected_zone = zi;
                        *navigate_to = Some(ConsoleTab::OutputEq);
                    }
                });
            });
            ui.add_space(6.0);
            let gap = 8.0_f32;
            let cw = ((total_w - gap * 2.0 - 24.0) / 3.0).max(200.0);
            let ch = (total_h - 85.0).max(240.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                // Card 1: Trim, Width & Gate
                console_panel(ui, cw, ch, Some(ACCENT_EMERALD), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("TRIM, WIDTH & GATE").monospace().size(9.5).strong().color(ACCENT_EMERALD));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_tactile_button(ui, "MONO", zdsp.mono_sum, ACCENT_AMBER, locked).clicked() {
                                zdsp.mono_sum = !zdsp.mono_sum;
                                changed = true;
                            }
                            if console_led_switch(ui, &mut zdsp.gate_enabled, ACCENT_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if console_encoder(ui, "TRIM", &mut zdsp.input_trim_db, -36.0, 24.0, 0.0, "dB", ACCENT_TEAL, 36.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "WIDTH", &mut zdsp.stereo_width, 0.0, 1.5, 1.0, "x", ACCENT_BLUE_BRIGHT, 36.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "GATE THR", &mut zdsp.gate_threshold_db, -80.0, -20.0, -50.0, "dB", ACCENT_EMERALD, 36.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "RANGE", &mut zdsp.gate_range_db, -60.0, 0.0, -30.0, "dB", ACCENT_TEAL, 36.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Card 2: Dedicated Per-Speaker Dynamics Compressor
                console_panel(ui, cw, ch, Some(ACCENT_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SPEAKER DYNAMICS").monospace().size(9.5).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut zdsp.comp_enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if console_encoder(ui, "THRESH", &mut zdsp.comp_threshold_db, -60.0, 0.0, -18.0, "dB", ACCENT_AMBER, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "RATIO", &mut zdsp.comp_ratio, 1.0, 16.0, 2.5, ":1", ACCENT_ORANGE, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "ATK", &mut zdsp.comp_attack_ms, 1.0, 200.0, 12.0, "ms", ACCENT_TEAL, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "REL", &mut zdsp.comp_release_ms, 20.0, 1000.0, 140.0, "ms", ACCENT_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "MAKEUP", &mut zdsp.comp_makeup_db, -6.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Card 3: Dedicated Per-Speaker Clarity / Clean Punch
                console_panel(ui, cw, ch, Some(ACCENT_BLUE), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        ui.label(RichText::new("RAIL CLARITY").monospace().size(9.5).strong().color(ACCENT_BLUE_BRIGHT));
                        if console_led_switch(ui, &mut zdsp.clarity.enabled, ACCENT_BLUE, locked) {
                            changed = true;
                        }
                        for (id, lbl) in [
                            ("clean-punch", "PUNCH"),
                            ("live-pa", "PA"),
                            ("studio-clarity", "STUDIO"),
                            ("reference-pure", "OFF"),
                        ] {
                            if console_tactile_button(ui, lbl, zdsp.clarity.profile == id, ACCENT_TEAL, locked).clicked() {
                                zdsp.clarity = ClarityModel::preset(id);
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if console_encoder(ui, "DE-MUD", &mut zdsp.clarity.de_mud_pct, 0.0, 100.0, 0.0, "%", ACCENT_AMBER, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "FOCUS", &mut zdsp.clarity.focus_pct, 0.0, 100.0, 38.0, "%", ACCENT_TEAL, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "AIR", &mut zdsp.clarity.air_silk_pct, 0.0, 100.0, 22.0, "%", ACCENT_BLUE_BRIGHT, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "BASS", &mut zdsp.clarity.deep_bass_pct, 0.0, 100.0, 32.0, "%", ACCENT_EMERALD, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "GLUE", &mut zdsp.clarity.glue_pct, 0.0, 100.0, 0.0, "%", ACCENT_BLUE, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "SPACE", &mut zdsp.clarity.space_pct, 0.0, 100.0, 0.0, "%", ACCENT_YELLOW, 32.0, locked) {
                            changed = true;
                        }
                    });
                });
            });
        });
        return changed;
    }

    match sel.dsp_subtab {
        // Sub-tab 0: Clarity Kitchen + Live RTA
        0 => {
            let plot_h = (total_h * 0.42).clamp(130.0, 225.0);
            console_rta_plot(
                ui,
                plot_h,
                &spectrum.frequencies,
                &spectrum.post_db,
                ACCENT_TEAL,
                "MASTER BUS POST-DSP RTA SPECTRUM (20 Hz - 20 kHz)",
            );
            ui.add_space(8.0);

            let card_h = (total_h - plot_h - 8.0).max(195.0);
            console_panel(ui, total_w, card_h, Some(ACCENT_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CLARITY KITCHEN").monospace().size(10.5).strong().color(ACCENT_BLUE_BRIGHT));
                    ui.add_space(6.0);
                    for (id, lbl) in [
                        ("clean-punch", "CLEAN PUNCH"),
                        ("studio-clarity", "STUDIO"),
                        ("live-pa", "LIVE PA"),
                        ("club-bass", "CLUB BASS"),
                        ("pc-speaker-pro", "PC SPK"),
                        ("broadcast-voice", "VOICE"),
                        ("live-worship", "WORSHIP"),
                        ("reference-pure", "PURE OFF"),
                    ] {
                        if console_tactile_button(ui, lbl, state.clarity.profile == id, ACCENT_TEAL, locked).clicked() {
                            state.clarity = ClarityModel::preset(id);
                            changed = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_led_switch(ui, &mut state.clarity.enabled, ACCENT_BLUE, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("CLARITY").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });

                ui.add_space(10.0);
                let knob_sz = ((total_w - 200.0) / 6.0).clamp(38.0, 56.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if console_encoder(ui, "DE-MUD", &mut state.clarity.de_mud_pct, 0.0, 100.0, 45.0, "%", ACCENT_AMBER, knob_sz, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "FOCUS", &mut state.clarity.focus_pct, 0.0, 100.0, 38.0, "%", ACCENT_TEAL, knob_sz, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "AIR SILK", &mut state.clarity.air_silk_pct, 0.0, 100.0, 35.0, "%", ACCENT_BLUE_BRIGHT, knob_sz, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "DEEP BASS", &mut state.clarity.deep_bass_pct, 0.0, 100.0, 30.0, "%", ACCENT_EMERALD, knob_sz, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "GLUE", &mut state.clarity.glue_pct, 0.0, 100.0, 35.0, "%", ACCENT_BLUE, knob_sz, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "SPACE", &mut state.clarity.space_pct, 0.0, 100.0, 35.0, "%", ACCENT_YELLOW, knob_sz, locked) {
                        changed = true;
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if console_tactile_button(ui, "SMALL SPEAKER GUARD", state.clarity.small_speaker_guard, ACCENT_EMERALD, locked).clicked() {
                        state.clarity.small_speaker_guard = !state.clarity.small_speaker_guard;
                        changed = true;
                    }
                    if console_tactile_button(ui, "AUTO LOUDNESS MATCH", state.clarity.auto_loudness_match, ACCENT_TEAL, locked).clicked() {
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
                            .color(ACCENT_TEAL),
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
                console_dynamics_curve(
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

                console_panel(ui, gr_w, top_h, Some(ACCENT_AMBER), |ui| {
                    let iw = ui.available_width();
                    ui.label(RichText::new("MASTER GAIN REDUCTION & LOUDNESS").monospace().size(9.5).strong().color(ACCENT_AMBER));
                    ui.add_space(4.0);
                    console_gr_bar(ui, "BUS COMP", comp_gr, iw);
                    ui.add_space(3.0);
                    console_gr_bar(ui, "LIMITER", lim_gr, iw);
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
                        console_metric_well(ui, "LUFS-S", &lufs_s, "LU", ACCENT_YELLOW, mw, 32.0);
                        console_metric_well(ui, "TRUE PEAK", &tp_s, "dBTP", ACCENT_TEAL, mw, 32.0);
                    });
                });
            });

            ui.add_space(gap);

            let col_w = ((total_w - gap * 3.0) / 4.0).max(150.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Card 1: Noise Gate & Hum Conditioning
                console_panel(ui, col_w, bot_h, Some(ACCENT_EMERALD), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("NOISE GATE").monospace().size(10.0).strong().color(ACCENT_EMERALD));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.gate_enabled, ACCENT_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "THRESH", &mut state.gate_threshold_db, -80.0, -20.0, -50.0, "dB", ACCENT_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "RANGE", &mut state.gate_range_db, -60.0, 0.0, -30.0, "dB", ACCENT_TEAL, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new("HUM & DC CONDITIONING").monospace().size(8.5).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    if console_tactile_button(ui, "DC BLOCKER", state.dc_blocker_enabled, ACCENT_TEAL, locked).clicked() {
                        state.dc_blocker_enabled = !state.dc_blocker_enabled;
                        changed = true;
                    }
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        for (k, lbl) in [("off", "OFF"), ("50hz", "50Hz"), ("60hz", "60Hz")] {
                            if console_tactile_button(ui, lbl, state.mains_hum_notch == k, ACCENT_AMBER, locked).clicked() {
                                state.mains_hum_notch = k.into();
                                changed = true;
                            }
                        }
                    });
                });

                // Card 2: De-Esser & Stereo Width
                console_panel(ui, col_w, bot_h, Some(ACCENT_TEAL), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("DE-ESSER").monospace().size(10.0).strong().color(ACCENT_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.de_esser_enabled, ACCENT_TEAL, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "FREQ", &mut state.de_esser_hz, 3000.0, 10000.0, 6500.0, "Hz", ACCENT_TEAL, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "THRESH", &mut state.de_esser_threshold_db, -45.0, 0.0, -22.0, "dB", ACCENT_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "WIDTH", &mut state.stereo_width, 0.0, 2.0, 1.0, "x", ACCENT_BLUE, 34.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(16.0);
                            if console_tactile_button(ui, "Ø180", state.polarity_inverted, ACCENT_CRIMSON, locked).clicked() {
                                state.polarity_inverted = !state.polarity_inverted;
                                changed = true;
                            }
                        });
                    });
                });

                // Card 3: Bus Compressor (+ Release + Quick Dynamics Presets)
                console_panel(ui, col_w, bot_h, Some(ACCENT_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("BUS COMP").monospace().size(10.0).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.comp_enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (did, dlbl) in [("glue", "GLUE"), ("broadcast", "BCST"), ("concert", "CONC"), ("club", "CLUB"), ("off", "OFF")] {
                            if console_tactile_button(ui, dlbl, false, ACCENT_AMBER, locked).clicked() {
                                state.apply_dynamics_preset(did);
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "THRESH", &mut state.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_AMBER, 30.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "RATIO", &mut state.comp_ratio, 1.0, 12.0, 2.5, ":1", ACCENT_CRIMSON, 30.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "ATTACK", &mut state.comp_attack_ms, 0.5, 100.0, 12.0, "ms", ACCENT_TEAL, 30.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "RELEASE", &mut state.comp_release_ms, 20.0, 1000.0, 140.0, "ms", ACCENT_BLUE_BRIGHT, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "MAKEUP", &mut state.comp_makeup_db, 0.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 32.0, locked) {
                            changed = true;
                        }
                    });
                });

                // Card 4: True-Peak Limiter & Master Delay
                console_panel(ui, col_w, bot_h, Some(ACCENT_CRIMSON), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("LIMITER").monospace().size(10.0).strong().color(ACCENT_CRIMSON));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.limiter_enabled, ACCENT_CRIMSON, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "CEILING", &mut state.limiter_ceiling_db, -12.0, -0.1, -1.0, "dB", ACCENT_CRIMSON, 34.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "RELEASE", &mut state.limiter_release_ms, 20.0, 400.0, 80.0, "ms", ACCENT_AMBER, 34.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "DELAY", &mut state.master_delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(10.0);
                            if console_led_switch(ui, &mut state.zero_latency_mode, ACCENT_EMERALD, locked) {
                                changed = true;
                            }
                            ui.label(
                                RichText::new(if state.zero_latency_mode { "0.0ms" } else { "5ms LA" })
                                    .monospace()
                                    .size(8.5)
                                    .color(if state.zero_latency_mode { ACCENT_EMERALD } else { ACCENT_AMBER }),
                            );
                        });
                    });
                });
            });
        }

        // Sub-tab 2: Full-Width 31-Band Graphic EQ
        2 => {
            console_panel(ui, total_w, total_h, Some(ACCENT_TEAL), |ui| {
                let iw = ui.available_width();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("31-BAND 1/3-OCTAVE ISO GRAPHIC EQ (20 Hz - 20 kHz)")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_TEAL),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_tactile_button(ui, "FLATTEN ALL", false, ACCENT_AMBER, locked).clicked() {
                            state.apply_geq31_preset("flat");
                            changed = true;
                        }
                        for (gid, glbl, gcol) in [
                            ("warm-acoustic", "WARM", ACCENT_YELLOW),
                            ("de-mud", "DE-MUD", ACCENT_AMBER),
                            ("vocal-clarity", "VOCAL", ACCENT_BLUE_BRIGHT),
                            ("deep-bass", "DEEP BASS", ACCENT_EMERALD),
                            ("harman-live", "HARMAN", ACCENT_BLUE),
                        ] {
                            if console_tactile_button(ui, glbl, false, gcol, locked).clicked() {
                                state.apply_geq31_preset(gid);
                                changed = true;
                            }
                        }
                        if console_led_switch(ui, &mut state.geq31_enabled, ACCENT_TEAL, locked) {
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
                                        .color(if g.abs() > 0.2 { ACCENT_BLUE_BRIGHT } else { TEXT_MUTED }),
                                );
                                if console_fader(ui, g, -12.0, 12.0, 0.0, slider_w, slider_h, ACCENT_TEAL, false, locked) {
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
        3 => {
            let gap = 8.0_f32;
            let col_w = ((total_w - gap * 2.0) / 3.0).max(195.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Panel 1: Smart AGC Auto-Leveler
                console_panel(ui, col_w, total_h, Some(ACCENT_BLUE), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SMART AGC AUTO-LEVELER").monospace().size(10.5).strong().color(ACCENT_BLUE_BRIGHT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.smart_agc_enabled, ACCENT_BLUE, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "TARGET", &mut state.smart_agc_target_rms_db, -32.0, -6.0, -18.0, "dB", ACCENT_BLUE_BRIGHT, 44.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "MAX BOOST", &mut state.smart_agc_max_boost_db, 0.0, 18.0, 6.0, "dB", ACCENT_EMERALD, 44.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "MAX CUT", &mut state.smart_agc_max_cut_db, 0.0, 24.0, 12.0, "dB", ACCENT_AMBER, 44.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(10.0);
                            console_metric_well(
                                ui,
                                "LIVE AGC",
                                &format!("{:+.1}", telemetry.agc_gain_db),
                                "dB",
                                ACCENT_BLUE_BRIGHT,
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
                console_panel(ui, col_w, total_h, Some(ACCENT_EMERALD), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("STANDBY & QUALITY GUARD").monospace().size(10.5).strong().color(ACCENT_EMERALD));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.quality_gate_enabled, ACCENT_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "MIN SCORE", &mut state.quality_gate_min_score, 40.0, 95.0, 80.0, "%", ACCENT_EMERALD, 40.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "STBY THR", &mut state.standby_gate_threshold_db, -85.0, -45.0, -64.0, "dB", ACCENT_TEAL, 40.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "HOLD", &mut state.standby_gate_hold_ms, 500.0, 8000.0, 2000.0, "ms", ACCENT_BLUE, 40.0, locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if console_led_switch(ui, &mut state.standby_gate_enabled, ACCENT_TEAL, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("Adaptive Clean Standby Gate").size(10.0).color(TEXT_PRIMARY));
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if console_tactile_button(ui, "FBK PROTECT", state.quality_gate_feedback_protect, ACCENT_CRIMSON, locked).clicked() {
                            state.quality_gate_feedback_protect = !state.quality_gate_feedback_protect;
                            changed = true;
                        }
                        if console_tactile_button(ui, "CLIP PROTECT", state.quality_gate_clip_protect, ACCENT_AMBER, locked).clicked() {
                            state.quality_gate_clip_protect = !state.quality_gate_clip_protect;
                            changed = true;
                        }
                    });
                });

                // Panel 3: Broadcast Alignment Test Tone Oscillator
                console_panel(ui, col_w, total_h, Some(ACCENT_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("TEST TONE OSCILLATOR").monospace().size(10.5).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut state.test_tone_enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new("FREQUENCY").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (hz, lbl) in [(100.0, "100"), (440.0, "440"), (1000.0, "1k"), (10000.0, "10k")] {
                            if console_tactile_button(ui, lbl, (state.test_tone_hz - hz).abs() < 1.0, ACCENT_AMBER, locked).clicked() {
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
                            if console_tactile_button(ui, lbl, (state.test_tone_db - db).abs() < 0.2, ACCENT_TEAL, locked).clicked() {
                                state.test_tone_db = db;
                                changed = true;
                            }
                        }
                    });
                });
            });
        }

        // Sub-tab 4: HKM AFS PRO (24-Filter Fixed + Live Acoustic Feedback Suppressor)
        _ => {
            // Top Action Bar: Enable, Bypass, Ring-Out Wizard, Freeze, Lock Live->Fixed, Clear Live, Clear All
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if console_led_switch(ui, &mut state.afs.enabled, ACCENT_EMERALD, locked) {
                    changed = true;
                }
                ui.label(
                    RichText::new("AFS PRO")
                        .monospace()
                        .size(10.0)
                        .strong()
                        .color(if state.afs.enabled { ACCENT_EMERALD } else { TEXT_MUTED }),
                );
                if console_tactile_button(ui, "BYPASS", state.afs.bypass, ACCENT_AMBER, locked).clicked() {
                    state.afs.bypass = !state.afs.bypass;
                    changed = true;
                }
                if console_tactile_button(
                    ui,
                    if state.afs.ring_out_mode { "● RING-OUT ACTIVE" } else { "RING-OUT WIZARD" },
                    state.afs.ring_out_mode,
                    ACCENT_CRIMSON,
                    locked,
                )
                .clicked()
                {
                    if state.afs.ring_out_mode {
                        state.afs.sync_fixed_from_telemetry(&telemetry.afs);
                        state.afs.ring_out_mode = false;
                    } else {
                        state.afs.enabled = true;
                        state.afs.bypass = false;
                        state.afs.freeze_detect = false;
                        state.afs.ring_out_mode = true;
                    }
                    changed = true;
                }
                if console_tactile_button(ui, "FREEZE", state.afs.freeze_detect, ACCENT_BLUE_BRIGHT, locked).clicked() {
                    state.afs.freeze_detect = !state.afs.freeze_detect;
                    changed = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if console_tactile_button(ui, "CLR ALL", false, ACCENT_CRIMSON, locked).clicked() {
                        state.afs.fixed_filters.clear();
                        state.afs.clear_all_seq = state.afs.clear_all_seq.wrapping_add(1);
                        state.afs.ring_out_mode = false;
                        changed = true;
                    }
                    if console_tactile_button(ui, "CLR LIVE", false, ACCENT_AMBER, locked).clicked() {
                        state.afs.clear_live_seq = state.afs.clear_live_seq.wrapping_add(1);
                        changed = true;
                    }
                    if console_tactile_button(ui, "LOCK LIVE > FIX", false, ACCENT_TEAL, locked).clicked() {
                        state.afs.sync_fixed_from_telemetry(&telemetry.afs);
                        state.afs.lock_live_to_fixed_seq = state.afs.lock_live_to_fixed_seq.wrapping_add(1);
                        changed = true;
                    }
                });
            });
            ui.add_space(4.0);

            // 1-Click AFS Scenario Presets Row
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("AFS PRESET:").monospace().size(8.5).color(ACCENT_TEAL));
                for &(lbl, id, col) in &[
                    ("PODIUM / SPEECH", "speech", ACCENT_TEAL),
                    ("LIVE BAND PA", "live-band", ACCENT_BLUE_BRIGHT),
                    ("WORSHIP / STAGE", "worship", ACCENT_EMERALD),
                    ("ACOUSTIC / STUDIO", "acoustic", ACCENT_BLUE),
                    ("MONITOR WEDGE", "wedge", ACCENT_AMBER),
                    ("OFF", "off", TEXT_SECONDARY),
                ] {
                    if console_tactile_button(ui, lbl, false, col, locked).clicked() {
                        state.afs.apply_preset(id);
                        changed = true;
                    }
                }
            });
            ui.add_space(5.0);

            let plot_h = (total_h * 0.36).clamp(115.0, 178.0);
            let bot_h = (total_h - plot_h - 56.0).max(175.0);

            if let Some(clicked_hz) = console_afs_rta_graph(
                ui,
                plot_h,
                &spectrum.frequencies,
                &spectrum.post_db,
                &telemetry.afs,
                sample_rate,
                sel.selected_afs_slot,
                telemetry.feedback_risk.frequency_hz,
                "AFS PRO — LIVE RTA & 24-NOTCH RESPONSE (CLICK SPECTRUM TO SELECT / DROP FIXED NOTCH)",
            ) {
                if let Some(hit) = telemetry.afs.filters.iter().find(|s| {
                    s.kind != AfsFilterKind::Empty
                        && s.cut_db < -0.05
                        && ((s.freq_hz / clicked_hz.max(20.0)).ln().abs() < 0.12)
                }) {
                    sel.selected_afs_slot = hit.index;
                    sel.afs_manual_hz = hit.freq_hz as f64;
                } else if !locked {
                    let cap = (state.afs.fixed_count as usize).clamp(1, 24);
                    if state.afs.fixed_filters.len() < cap {
                        state.afs.fixed_filters.push(AfsFilterSpec {
                            freq_hz: clicked_hz.clamp(60.0, 16_000.0),
                            cut_db: -6.0,
                            q: state.afs.mode.default_q(),
                            kind: AfsFilterKind::Fixed,
                            locked: true,
                            bypassed: false,
                        });
                        state.afs.enabled = true;
                        state.afs.bypass = false;
                        sel.selected_afs_slot = state.afs.fixed_filters.len() - 1;
                        sel.afs_manual_hz = clicked_hz.clamp(60.0, 16_000.0) as f64;
                        changed = true;
                    }
                }
            }
            ui.add_space(6.0);

            let gap = 8.0_f32;
            let left_w = ((total_w - gap) * 0.43).max(280.0);
            let right_w = (total_w - gap - left_w).max(360.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                // Left Deck: Precision Width Modes + Encoders + OLED GBF Telemetry
                console_panel(ui, left_w, bot_h, Some(ACCENT_TEAL), |ui| {
                    let iw = ui.available_width();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.label(RichText::new("WIDTH:").monospace().size(8.5).color(TEXT_MUTED));
                        for m in AfsFilterMode::ALL {
                            if console_tactile_button(
                                ui,
                                m.short_label(),
                                state.afs.mode == m,
                                ACCENT_TEAL,
                                locked,
                            )
                            .clicked()
                            {
                                state.afs.mode = m;
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(5.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut fixed_f = state.afs.fixed_count as f64;
                        if console_encoder(ui, "FIXED", &mut fixed_f, 0.0, 24.0, 12.0, "", ACCENT_TEAL, 31.0, locked) {
                            state.afs.fixed_count = fixed_f.round().clamp(0.0, 24.0) as u8;
                            changed = true;
                        }
                        if console_encoder(ui, "SENS", &mut state.afs.sensitivity_pct, 0.0, 100.0, 60.0, "%", ACCENT_BLUE_BRIGHT, 31.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "MAX CUT", &mut state.afs.max_depth_db, -24.0, -3.0, -18.0, "dB", ACCENT_AMBER, 31.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if console_led_switch(ui, &mut state.afs.live_lift_enabled, ACCENT_EMERALD, locked) {
                                    changed = true;
                                }
                                ui.label(RichText::new("LIFT").monospace().size(8.0).color(ACCENT_EMERALD));
                            });
                            if console_encoder(ui, "LIFT SEC", &mut state.afs.live_lift_sec, 5.0, 300.0, 60.0, "s", ACCENT_EMERALD, 28.0, locked) {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(5.0);

                    let mw = ((iw - 12.0) * 0.25).max(58.0);
                    let ring_txt = telemetry
                        .afs
                        .last_caught_hz
                        .map(|h| {
                            if h >= 1000.0 {
                                format!("{:.2}k", h / 1000.0)
                            } else {
                                format!("{:.0}Hz", h)
                            }
                        })
                        .unwrap_or_else(|| "---".into());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        console_metric_well(
                            ui,
                            "FIXED",
                            &format!("{}/{}", telemetry.afs.active_fixed, state.afs.fixed_count),
                            "",
                            ACCENT_TEAL,
                            mw,
                            34.0,
                        );
                        console_metric_well(
                            ui,
                            "LIVE",
                            &format!("{}/{}", telemetry.afs.active_live, 24u8.saturating_sub(state.afs.fixed_count)),
                            "",
                            ACCENT_AMBER,
                            mw,
                            34.0,
                        );
                        console_metric_well(
                            ui,
                            "EST GBF",
                            &format!("+{:.1}", telemetry.afs.estimated_gbf_db),
                            "dB",
                            ACCENT_EMERALD,
                            mw,
                            34.0,
                        );
                        console_metric_well(
                            ui,
                            "CAUGHT",
                            &ring_txt,
                            "",
                            if telemetry.afs.last_caught_hz.is_some() { ACCENT_CRIMSON } else { TEXT_MUTED },
                            mw,
                            34.0,
                        );
                    });
                });

                // Right Deck: 4x6 OLED Matrix of all 24 AFS Filters + Selected Slot Micro-Editor
                console_panel(ui, right_w, bot_h, Some(ACCENT_BLUE), |ui| {
                    let iw = ui.available_width();
                    let fixed_cap = (state.afs.fixed_count as usize).min(24);
                    let cell_w = ((iw - 20.0) / 6.0).max(54.0);
                    let cell_h = ((bot_h - 60.0) / 4.0).clamp(24.0, 36.0);

                    if sel.selected_afs_slot >= 24 {
                        sel.selected_afs_slot = 0;
                    }

                    for row in 0..4usize {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for col in 0..6usize {
                                let idx = row * 6 + col;
                                let live_slot: Option<&AfsLiveSlot> = telemetry.afs.filters.get(idx);
                                let cfg_slot: Option<&AfsFilterSpec> = if idx < fixed_cap {
                                    state.afs.fixed_filters.get(idx)
                                } else {
                                    None
                                };
                                let (kind, freq_hz, cut_db, bypassed) = if let Some(cs) = cfg_slot {
                                    (AfsFilterKind::Fixed, cs.freq_hz, cs.cut_db, cs.bypassed)
                                } else if let Some(ls) = live_slot {
                                    (ls.kind, ls.freq_hz, ls.cut_db, ls.bypassed)
                                } else {
                                    (AfsFilterKind::Empty, 0.0, 0.0, false)
                                };

                                let prefix = if idx < fixed_cap { "F" } else { "L" };
                                let is_active = kind != AfsFilterKind::Empty && cut_db < -0.05;
                                let is_sel = sel.selected_afs_slot == idx;
                                let accent = if is_sel {
                                    ACCENT_BLUE_BRIGHT
                                } else if is_active && !bypassed {
                                    if kind == AfsFilterKind::Fixed { ACCENT_TEAL } else { ACCENT_AMBER }
                                } else {
                                    TEXT_MUTED
                                };
                                let lbl = if is_active {
                                    let ftxt = if freq_hz >= 1000.0 {
                                        format!("{:.1}k", freq_hz / 1000.0)
                                    } else {
                                        format!("{:.0}", freq_hz)
                                    };
                                    format!("{prefix}{:02} {ftxt}\n{:.0}dB", idx + 1, cut_db)
                                } else {
                                    format!("{prefix}{:02}\n---", idx + 1)
                                };
                                if console_tactile_button_sized(
                                    ui,
                                    &lbl,
                                    is_sel || (is_active && !bypassed),
                                    accent,
                                    false,
                                    Vec2::new(cell_w, cell_h),
                                )
                                .clicked()
                                {
                                    sel.selected_afs_slot = idx;
                                }
                            }
                        });
                        ui.add_space(2.0);
                    }

                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let si = sel.selected_afs_slot;
                        if si < state.afs.fixed_filters.len() && si < fixed_cap {
                            let spec = &mut state.afs.fixed_filters[si];
                            ui.label(RichText::new(format!("F{:02}:", si + 1)).monospace().size(9.0).strong().color(ACCENT_TEAL));
                            if ui.add_enabled(!locked, egui::DragValue::new(&mut spec.freq_hz).range(60.0..=16000.0).speed(5.0).suffix(" Hz")).changed() {
                                changed = true;
                            }
                            if ui.add_enabled(!locked, egui::DragValue::new(&mut spec.cut_db).range(-24.0..=-0.5).speed(0.25).suffix(" dB").max_decimals(1)).changed() {
                                changed = true;
                            }
                            if ui.add_enabled(!locked, egui::DragValue::new(&mut spec.q).range(4.0..=140.0).speed(0.5).prefix("Q").max_decimals(1)).changed() {
                                changed = true;
                            }
                            if console_tactile_button(ui, "BYP", spec.bypassed, ACCENT_AMBER, locked).clicked() {
                                spec.bypassed = !spec.bypassed;
                                changed = true;
                            }
                            if console_tactile_button(ui, "DEL", false, ACCENT_CRIMSON, locked).clicked() {
                                state.afs.fixed_filters.remove(si);
                                changed = true;
                            }
                        } else if let Some(ls) = telemetry.afs.filters.get(si).filter(|s| s.kind == AfsFilterKind::Live && s.cut_db < -0.05) {
                            ui.label(
                                RichText::new(format!(
                                    "L{:02}: {:.0}Hz {:.1}dB Q{:.0} (Lift {:.0}s)",
                                    si + 1, ls.freq_hz, ls.cut_db, ls.q, ls.lift_remaining_sec
                                ))
                                .monospace()
                                .size(8.5)
                                .color(ACCENT_AMBER),
                            );
                            if console_tactile_button(ui, "LOCK ALL > FIX", false, ACCENT_TEAL, locked).clicked() {
                                state.afs.sync_fixed_from_telemetry(&telemetry.afs);
                                state.afs.lock_live_to_fixed_seq = state.afs.lock_live_to_fixed_seq.wrapping_add(1);
                                changed = true;
                            }
                        } else {
                            ui.label(RichText::new("MANUAL NOTCH:").monospace().size(8.5).color(TEXT_MUTED));
                            ui.add_enabled(!locked, egui::DragValue::new(&mut sel.afs_manual_hz).range(60.0..=16000.0).speed(5.0).suffix(" Hz"));
                            let can_add = state.afs.fixed_filters.len() < fixed_cap.max(1);
                            if console_tactile_button(ui, "+ ADD FIXED", false, ACCENT_TEAL, locked || !can_add).clicked() {
                                state.afs.fixed_filters.push(AfsFilterSpec {
                                    freq_hz: sel.afs_manual_hz as f32,
                                    cut_db: -6.0,
                                    q: state.afs.mode.default_q(),
                                    kind: AfsFilterKind::Fixed,
                                    locked: true,
                                    bypassed: false,
                                });
                                state.afs.enabled = true;
                                state.afs.bypass = false;
                                sel.selected_afs_slot = state.afs.fixed_filters.len() - 1;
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
        console_panel(ui, total_w, total_h, Some(ACCENT_BLUE), |ui| {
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
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let z = &mut state.zones[sel.selected_zone];
        if console_led_switch(ui, &mut z.eq_enabled, ACCENT_BLUE, locked) {
            changed = true;
        }
        ui.label(RichText::new("EQ").monospace().size(9.0).color(TEXT_MUTED));
        ui.add_space(4.0);
        for (vid, vlbl, vcol) in [
            ("harman-live", "HARMAN", ACCENT_BLUE),
            ("deep-sub-lift", "DEEP SUB", ACCENT_EMERALD),
            ("warm-pa", "WARM", ACCENT_YELLOW),
            ("vocal-presence", "VOCAL", ACCENT_TEAL),
            ("de-mud", "DEMUD", ACCENT_AMBER),
            ("airy-tops", "AIRY", ACCENT_BLUE_BRIGHT),
        ] {
            if console_tactile_button(ui, vlbl, false, vcol, locked).clicked() {
                z.apply_eq_voicing_preset(vid);
                changed = true;
            }
        }
        let ab_lbl = if sel.eq_ab_is_b { "CURVE B" } else { "CURVE A" };
        if console_tactile_button(ui, ab_lbl, sel.eq_ab_is_b, ACCENT_BLUE_BRIGHT, locked).clicked() {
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
        if console_tactile_button(ui, "COPY A>B", false, ACCENT_TEAL, locked).clicked() {
            sel.eq_ab_store.insert(z.id.clone(), z.eq_bands.clone());
        }
        if console_tactile_button(ui, "FLATTEN", false, ACCENT_AMBER, locked).clicked() {
            for b in &mut z.eq_bands {
                b.gain_db = 0.0;
            }
            changed = true;
        }
        if console_tactile_button(ui, "IMPORT REW", false, ACCENT_TEAL, locked).clicked() {
            sel.rew_import = Some(RewImportUi::default());
        }
    });

    ui.add_space(6.0);
    let rem_h = (total_h - 32.0).max(310.0);
    let plot_h = (rem_h * 0.47).clamp(135.0, 235.0);
    let bank_h = (rem_h - plot_h - 8.0).max(165.0);

    let z = &mut state.zones[sel.selected_zone];
    let curve = eval_eq_curve(&z.eq_bands, sample_rate as f64);
    let start_idx = if sel.selected_eq_bank == 0 { 0 } else { 10 };
    let end_idx = (start_idx + 10).min(z.eq_bands.len());

    let (plot_changed, clicked_node) = console_eq_plot_interactive(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        &curve,
        &mut z.eq_bands,
        (start_idx, end_idx),
        ACCENT_BLUE_BRIGHT,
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
                ACCENT_BLUE_BRIGHT
            } else {
                BORDER_HAIRLINE
            };
            console_well(ui, col_w, bank_h, border, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    let ft_short = match b.filter_type.as_str() {
                        "lowshelf" => "LS",
                        "highshelf" => "HS",
                        "highpass" => "HP",
                        "lowpass" => "LP",
                        "notch" => "NT",
                        _ => "PK",
                    };
                    ui.horizontal(|ui| {
                        let b_lbl = format!("B{}", bi + 1);
                        if console_tactile_button(ui, &b_lbl, b.enabled, ACCENT_TEAL, locked).clicked() {
                            b.enabled = !b.enabled;
                            changed = true;
                        }
                        if console_tactile_button(ui, ft_short, false, ACCENT_BLUE_BRIGHT, locked).clicked() {
                            b.filter_type = match b.filter_type.as_str() {
                                "peaking" => "lowshelf",
                                "lowshelf" => "highshelf",
                                "highshelf" => "highpass",
                                "highpass" => "lowpass",
                                "lowpass" => "notch",
                                _ => "peaking",
                            }
                            .into();
                            changed = true;
                        }
                    });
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
                    if console_fader(ui, &mut b.gain_db, -18.0, 18.0, 0.0, 16.0, fader_h, ACCENT_BLUE_BRIGHT, false, locked) {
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

    // REW "Filter Settings" import dialog (opened by the IMPORT REW button).
    if let Some(rew) = sel.rew_import.as_mut() {
        let mut apply = false;
        let mut close = false;
        egui::Window::new("IMPORT REW FILTER SETTINGS")
            .id(egui::Id::new("rew-import-window"))
            .min_width(560.0)
            .resizable(true)
            .show(ui.ctx(), |ui| {
                ui.label(
                    RichText::new(
                        "Paste the 'Filter Settings' block from REW (File -> Export -> \
                         Filter settings as text). Both ',' and '.' decimal separators \
                         are accepted; PK/LS/HS/LP/HP/NO filter types map onto the \
                         20-band zone EQ.",
                    )
                    .monospace()
                    .size(10.0)
                    .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::multiline(&mut rew.text)
                        .desired_width(f32::INFINITY)
                        .desired_rows(10)
                        .font(egui::TextStyle::Monospace),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("APPLY TO ZONE").clicked() {
                        apply = true;
                    }
                    if ui.button("CANCEL").clicked() {
                        close = true;
                    }
                });
                if !rew.status.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&rew.status)
                            .monospace()
                            .size(10.5)
                            .color(if rew.error {
                                ACCENT_CRIMSON
                            } else {
                                ACCENT_EMERALD
                            }),
                    );
                }
            });
        if apply {
            match crate::engine::rew::parse_rew_bands(&rew.text) {
                Ok(bands) => {
                    let on: Vec<_> = bands.into_iter().filter(|b| b.enabled).collect();
                    if on.is_empty() {
                        rew.status = "No enabled filters found in the pasted text.".into();
                        rew.error = true;
                    } else {
                        let dropped = on.len().saturating_sub(20);
                        let mut full: Vec<EqBandModel> = on
                            .iter()
                            .take(20)
                            .map(|b| {
                                let ft = match b.type_ {
                                    EqFilterType::Lowshelf => "lowshelf",
                                    EqFilterType::Highshelf => "highshelf",
                                    EqFilterType::Highpass => "highpass",
                                    EqFilterType::Lowpass => "lowpass",
                                    EqFilterType::Notch => "notch",
                                    EqFilterType::Allpass => "allpass",
                                    EqFilterType::Peaking => "peaking",
                                };
                                EqBandModel {
                                    enabled: true,
                                    filter_type: ft.into(),
                                    frequency: b.frequency,
                                    gain_db: b.gain_db,
                                    q: b.q,
                                }
                            })
                            .collect();
                        while full.len() < 20 {
                            full.push(EqBandModel {
                                enabled: false,
                                filter_type: "peaking".into(),
                                frequency: 1000.0,
                                gain_db: 0.0,
                                q: 1.41,
                            });
                        }
                        let zone_name = state.zones[sel.selected_zone].name.clone();
                        let z = &mut state.zones[sel.selected_zone];
                        z.eq_bands = full;
                        z.eq_enabled = true;
                        rew.status = format!(
                            "Applied {} filter(s) to {}.{}",
                            on.len().min(20),
                            zone_name,
                            if dropped > 0 {
                                format!(" ({dropped} dropped: zone EQ has 20 slots)")
                            } else {
                                String::new()
                            }
                        );
                        rew.error = false;
                        changed = true;
                    }
                }
                Err(e) => {
                    rew.status = e;
                    rew.error = true;
                }
            }
        }
        if close {
            sel.rew_import = None;
        }
    }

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
        "Each hardware output (or multi-ch DAC pair) owns an independent frequency band — assign Sub / Mid / Top bands per output",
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
        console_panel(ui, total_w, total_h, Some(ACCENT_TEAL), |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No available speaker outputs detected.").size(11.5).color(TEXT_MUTED));
            });
        });
        return false;
    }
    if sel.selected_zone >= state.zones.len() {
        sel.selected_zone = 0;
    }

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        render_rail_selector_row(ui, state, &mut sel.selected_zone);
        if console_tactile_button(ui, "ALL OUTPUTS", sel.xover_show_all_outputs, ACCENT_EMERALD, false).clicked() {
            sel.xover_show_all_outputs = !sel.xover_show_all_outputs;
        }
    });
    ui.add_space(6.0);

    let rem_h = (total_h - 30.0).max(310.0);
    let plot_h = (rem_h * 0.43).clamp(125.0, 215.0);
    let bot_h = (rem_h - plot_h - 8.0).max(175.0);

    type OwnedCurveOverlay = (String, Color32, Vec<(f32, f32)>);
    let extra_storage: Vec<OwnedCurveOverlay> = if sel.xover_show_all_outputs {
        state
            .zones
            .iter()
            .enumerate()
            .filter(|(zi, oz)| {
                *zi != sel.selected_zone && (oz.hardware_output_id == state.output_endpoint_id || oz.routed_enabled)
            })
            .take(5)
            .map(|(_, oz)| {
                let is_pri = oz.hardware_output_id == state.output_endpoint_id;
                let col = path_role_color(&oz.role, is_pri, true);
                let (m, _) = compute_xover_mag_phase(oz, sample_rate as f64);
                let lbl = format!("{} [{}]", short_name(&oz.name, 10), oz.passband_summary());
                (lbl, col, m)
            })
            .collect()
    } else {
        Vec::new()
    };
    let extra_refs: Vec<XoverCurveOverlay<'_>> = extra_storage
        .iter()
        .map(|(l, c, v)| (l.as_str(), *c, v.clone()))
        .collect();

    let z = &mut state.zones[sel.selected_zone];
    let (mag_curve, phase_curve) = compute_xover_mag_phase(z, sample_rate as f64);
    console_xover_mag_phase_graph(
        ui,
        plot_h,
        &spectrum.frequencies,
        &spectrum.post_db,
        &mag_curve,
        &phase_curve,
        &extra_refs,
        ACCENT_BLUE_BRIGHT,
        ACCENT_AMBER,
        &format!(
            "{} [{}] — MAGNITUDE & PHASE ({} / {} · {} kHz)",
            z.name.to_uppercase(),
            z.passband_summary(),
            z.resolved_hpf_slope().label(),
            z.resolved_lpf_slope().label(),
            sample_rate / 1000
        ),
    );
    ui.add_space(8.0);

    match sel.xover_subtab {
        0 => {
            let gap = 8.0_f32;
            let left_w = ((total_w - gap) * 0.56).max(330.0);
            let right_w = (total_w - gap - left_w).max(250.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;

                console_panel(ui, left_w, bot_h, Some(ACCENT_TEAL), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("HPF & LPF (6-48 dB/oct)").monospace().size(10.0).strong().color(ACCENT_TEAL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut z.xover_enabled, ACCENT_TEAL, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("ENABLE").monospace().size(8.5).color(TEXT_MUTED));
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                        ui.label(RichText::new("DRIVER:").monospace().size(8.0).color(TEXT_MUTED));
                        for &(lbl, id, col) in &[
                            ("18\" SUB", "sub-18", ACCENT_AMBER),
                            ("15\" SUB", "sub-15", ACCENT_ORANGE),
                            ("PA TOPS", "tops-80", ACCENT_BLUE_BRIGHT),
                            ("FULL PA", "full-pa", ACCENT_TEAL),
                            ("MID", "mid-band", ACCENT_EMERALD),
                            ("HF HORN", "hf-horn", ACCENT_BLUE),
                            ("WEDGE", "wedge", ACCENT_TEAL),
                            ("FLAT", "flat", TEXT_SECONDARY),
                        ] {
                            if console_tactile_button(ui, lbl, false, col, locked).clicked() {
                                z.apply_xover_driver_preset(id);
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if console_tactile_button(ui, "HPF", z.hpf_enabled, ACCENT_TEAL, locked).clicked() {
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
                            if console_encoder(ui, "HPF FREQ", &mut z.hpf_hz, 20.0, 8000.0, 80.0, "Hz", ACCENT_TEAL, 34.0, locked) {
                                changed = true;
                            }
                        });
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if console_tactile_button(ui, "LPF", z.lpf_enabled, ACCENT_AMBER, locked).clicked() {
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
                            if console_encoder(ui, "LPF FREQ", &mut z.lpf_hz, 60.0, 20000.0, 20000.0, "Hz", ACCENT_AMBER, 34.0, locked) {
                                changed = true;
                            }
                        });
                    });
                });

                console_panel(ui, right_w, bot_h, Some(ACCENT_AMBER), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("ALL-PASS PHASE ALIGNMENT").monospace().size(10.0).strong().color(ACCENT_AMBER));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_tactile_button(ui, "POL 180", z.polarity_inverted, ACCENT_CRIMSON, locked).clicked() {
                                z.polarity_inverted = !z.polarity_inverted;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    for (idx, ap) in z.phase_ap.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            if console_led_switch(ui, &mut ap.enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new(format!("AP{}", idx + 1)).monospace().size(9.0).strong().color(ACCENT_AMBER));
                            for (ord, lbl) in [(1u8, "1st"), (2u8, "2nd")] {
                                if console_tactile_button(ui, lbl, ap.order == ord, ACCENT_BLUE, locked).clicked() {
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
            console_panel(ui, total_w, bot_h, Some(ACCENT_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} — ISOLATED 3-WAY LR24 & DEEP SUPERBASS", z.name.to_uppercase()))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_BLUE_BRIGHT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_led_switch(ui, &mut z.three_way_enabled, ACCENT_BLUE, locked) {
                            changed = true;
                        }
                        ui.label(RichText::new("3-WAY ACTIVE").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new("DEEP SUPERBASS:").monospace().size(8.5).color(ACCENT_AMBER));
                    for &(lbl, id, col) in &[
                        ("EARTHQUAKE", "earthquake", ACCENT_ORANGE),
                        ("808 PUNCH", "club-808", ACCENT_AMBER),
                        ("SUBHARMONIC", "subharmonic", ACCENT_EMERALD),
                        ("WORSHIP SUB", "worship-sub", ACCENT_TEAL),
                        ("CINEMA LFE", "cinema-lfe", ACCENT_BLUE_BRIGHT),
                        ("OFF", "off", TEXT_SECONDARY),
                    ] {
                        if console_tactile_button(ui, lbl, false, col, locked).clicked() {
                            z.apply_super_bass_preset(id);
                            changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if console_encoder(ui, "SUB/MID", &mut z.three_way_sub_mid_hz, 40.0, 300.0, 85.0, "Hz", ACCENT_AMBER, 34.0, locked) {
                        changed = true;
                    }
                    if console_encoder(ui, "MID/HI", &mut z.three_way_mid_high_hz, 800.0, 8000.0, 2500.0, "Hz", ACCENT_TEAL, 34.0, locked) {
                        changed = true;
                    }
                    ui.vertical(|ui| {
                        if console_encoder(ui, "SUB GAIN", &mut z.three_way_sub_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_AMBER, 34.0, locked) {
                            changed = true;
                        }
                        ui.horizontal(|ui| {
                            if console_tactile_button(ui, "M", z.three_way_sub_mute, ACCENT_CRIMSON, locked).clicked() {
                                z.three_way_sub_mute = !z.three_way_sub_mute;
                                changed = true;
                            }
                            if console_tactile_button(ui, "S", z.three_way_sub_solo, ACCENT_YELLOW, locked).clicked() {
                                z.three_way_sub_solo = !z.three_way_sub_solo;
                                changed = true;
                            }
                        });
                    });
                    ui.vertical(|ui| {
                        if console_encoder(ui, "MID GAIN", &mut z.three_way_mid_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_EMERALD, 34.0, locked) {
                            changed = true;
                        }
                        ui.horizontal(|ui| {
                            if console_tactile_button(ui, "M", z.three_way_mid_mute, ACCENT_CRIMSON, locked).clicked() {
                                z.three_way_mid_mute = !z.three_way_mid_mute;
                                changed = true;
                            }
                            if console_tactile_button(ui, "S", z.three_way_mid_solo, ACCENT_YELLOW, locked).clicked() {
                                z.three_way_mid_solo = !z.three_way_mid_solo;
                                changed = true;
                            }
                        });
                    });
                    ui.vertical(|ui| {
                        if console_encoder(ui, "HI GAIN", &mut z.three_way_high_gain_db, -18.0, 12.0, 0.0, "dB", ACCENT_BLUE_BRIGHT, 34.0, locked) {
                            changed = true;
                        }
                        ui.horizontal(|ui| {
                            if console_tactile_button(ui, "M", z.three_way_high_mute, ACCENT_CRIMSON, locked).clicked() {
                                z.three_way_high_mute = !z.three_way_high_mute;
                                changed = true;
                            }
                            if console_tactile_button(ui, "S", z.three_way_high_solo, ACCENT_YELLOW, locked).clicked() {
                                z.three_way_high_solo = !z.three_way_high_solo;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if console_led_switch(ui, &mut z.super_bass_enabled, ACCENT_AMBER, locked) {
                                changed = true;
                            }
                            ui.label(RichText::new("SUPER BASS").monospace().size(9.0).strong().color(ACCENT_AMBER));
                            for &(m, lbl) in &[(0u8, "808"), (1u8, "WARM"), (2u8, "DEEP")] {
                                if console_tactile_button(ui, lbl, z.super_bass_mode == m, ACCENT_ORANGE, locked).clicked() {
                                    z.super_bass_mode = m;
                                    z.super_bass_enabled = true;
                                    changed = true;
                                }
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            if console_encoder(ui, "BOOST", &mut z.super_bass_boost_db, 0.0, 12.0, 0.0, "dB", ACCENT_AMBER, 32.0, locked) {
                                changed = true;
                            }
                            if console_encoder(ui, "PROTECT HPF", &mut z.super_bass_hpf_hz, 18.0, 45.0, 28.0, "Hz", ACCENT_CRIMSON, 32.0, locked) {
                                changed = true;
                            }
                        });
                    });
                });
            });
        }

        _ => {
            console_panel(ui, total_w, bot_h, Some(ACCENT_BLUE), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} — PARTITIONED LINEAR-PHASE FIR", z.name.to_uppercase()))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_BLUE_BRIGHT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_led_switch(ui, &mut z.fir_enabled, ACCENT_BLUE, locked || z.fir_kernel.is_none()) {
                            changed = true;
                        }
                        ui.label(RichText::new("FIR ACTIVE").monospace().size(9.0).color(TEXT_MUTED));
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("TAPS:").monospace().size(9.0).color(TEXT_MUTED));
                    for t in [513usize, 1025, 2049, 4096] {
                        if console_tactile_button(ui, &format!("{t}"), sel.fir_taps_choice == t, ACCENT_TEAL, locked).clicked() {
                            sel.fir_taps_choice = t;
                        }
                    }
                    if console_tactile_button(ui, "DESIGN LINEAR-PHASE XOVER", true, ACCENT_BLUE, locked).clicked() {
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
                    if z.fir_kernel.is_some() && console_tactile_button(ui, "CLEAR FIR", false, ACCENT_CRIMSON, locked).clicked() {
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
                    if console_tactile_button(ui, "LOAD IR", false, ACCENT_EMERALD, locked).clicked() {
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
                ui.label(RichText::new(status).monospace().size(9.0).color(ACCENT_TEAL));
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
        console_panel(ui, total_w, total_h, Some(ACCENT_EMERALD), |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No available speaker outputs detected.").size(11.5).color(TEXT_MUTED));
            });
        });
        return false;
    }

    let total_zones = state.zones.len().max(1);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        ui.label(RichText::new(format!("ALL {total_zones} SPEAKER RAILS:")).monospace().size(8.5).color(ACCENT_TEAL));
        ui.add_space(4.0);
        ui.label(RichText::new("PROTECTION:").monospace().size(8.5).color(TEXT_MUTED));
        for &(lbl, ceil, col) in &[
            ("SAFE PA -1dB", -1.0_f64, ACCENT_EMERALD),
            ("BROADCAST -1dB", -1.0_f64, ACCENT_TEAL),
            ("CLUB -0.5dB", -0.5_f64, ACCENT_AMBER),
            ("STUDIO -2dB", -2.0_f64, ACCENT_BLUE),
        ] {
            if console_tactile_button(ui, lbl, false, col, locked).clicked() {
                for z in &mut state.zones {
                    z.limiter_enabled = true;
                    z.limiter_ceiling_db = ceil;
                }
                changed = true;
            }
        }
        if console_tactile_button(ui, "LIM ALL ON", false, ACCENT_EMERALD, locked).clicked() {
            for z in &mut state.zones {
                z.limiter_enabled = true;
            }
            changed = true;
        }
        if console_tactile_button(ui, "5-BUS SPLIT", false, ACCENT_BLUE_BRIGHT, locked)
            .on_hover_text("Assign Speaker 1..5+ each to its own independent Output Bus (Bus 1..5 -> DSP -> EQ -> Xover -> Amp)")
            .clicked()
        {
            state.apply_five_bus_parallel_split();
            changed = true;
        }
    });
    ui.add_space(5.0);
    let extra_h = 28.0_f32;

    let count = total_zones;
    let gap = 7.0_f32;
    let col_w = ((total_w - gap * (count as f32 - 1.0)) / count as f32).clamp(192.0, 265.0);
    let card_h = (total_h - extra_h).max(430.0);
    let primary_ep = state.output_endpoint_id.clone();

    egui::ScrollArea::horizontal()
        .id_salt("hkm_outputs_rail_bay_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (i, z) in state.zones.iter_mut().enumerate() {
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

            console_panel(ui, col_w, card_h, Some(if z.mute || z.standby { ACCENT_CRIMSON } else { role_col }), |ui| {
                let iw = ui.available_width();
                let tag = if is_primary { "MAIN" } else { z.role.as_str() };
                console_strip_oled(
                    ui,
                    iw,
                    &tag.to_uppercase(),
                    &short_name(&z.name, 19),
                    &format!("{}ch · {}kHz", z.hw_channels.max(2), z.hw_sample_rate.max(44_100) / 1000),
                    role_col,
                    is_primary,
                    &[
                        ("OVL", rm.clipping && running, ACCENT_CRIMSON),
                        ("DSP", z.dsp.enabled, ACCENT_BLUE_BRIGHT),
                        (
                            "LIM",
                            z.limiter_enabled,
                            if running && z.limiter_enabled && rm.limiter_reduction_db >= 0.5 {
                                ACCENT_AMBER
                            } else {
                                ACCENT_EMERALD
                            },
                        ),
                    ],
                );
                if !is_primary {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if z.routed_enabled { "ROUTED" } else { "UNROUTED" })
                                .monospace()
                                .size(8.5)
                                .color(if z.routed_enabled { ACCENT_EMERALD } else { TEXT_MUTED }),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if console_led_switch(ui, &mut z.routed_enabled, ACCENT_EMERALD, locked) {
                                changed = true;
                            }
                        });
                    });
                }

                ui.add_space(4.0);
                console_horizontal_led_meter(ui, z_rms, z_pk, iw, 6.0, 14);
                ui.add_space(3.0);
                console_gr_bar(ui, "LIM GR", z_gr, iw);
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                    let prot_on = z.protection.enabled;
                    if console_tactile_button(
                        ui,
                        if prot_on { "PROTECT ON" } else { "PROTECT" },
                        prot_on,
                        ACCENT_EMERALD,
                        locked,
                    )
                    .on_hover_text("Enforce mandatory HPF & non-bypassable ceiling on this zone (`R-1`)")
                    .clicked()
                    {
                        z.protection.enabled = !prot_on;
                        if z.protection.enabled {
                            z.protection.driver_class = z.role.clone();
                            z.protection.limiter_mandatory = true;
                            z.protection.max_ceiling_db = z.limiter_ceiling_db.min(-0.2);
                            z.protection.min_hpf_hz = if z.xover_enabled && z.hpf_enabled {
                                z.hpf_hz
                            } else {
                                20.0
                            };
                            z.limiter_enabled = true;
                        }
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SRC:").monospace().size(8.5).color(TEXT_MUTED));
                        let src_text = if z.matrix_enabled {
                            "MATRIX".to_string()
                        } else if let Some(bi) = z.bus_source {
                            format!("BUS {}", bi + 1)
                        } else {
                            "MASTER".to_string()
                        };
                        egui::ComboBox::from_id_salt(("hkm_zone_src_combo", i))
                            .selected_text(RichText::new(src_text).monospace().size(8.5).color(ACCENT_TEAL))
                            .width((iw - 108.0).clamp(64.0, 108.0))
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(!z.matrix_enabled && z.bus_source.is_none(), "MASTER BUS").clicked() {
                                    z.matrix_enabled = false;
                                    z.bus_source = None;
                                    changed = true;
                                }
                                for bi in 0..8u8 {
                                    let bname = state
                                        .mix_buses
                                        .get(bi as usize)
                                        .map(|b| b.name.as_str())
                                        .unwrap_or("BUS");
                                    if ui
                                        .selectable_label(!z.matrix_enabled && z.bus_source == Some(bi), format!("BUS {}: {bname}", bi + 1))
                                        .clicked()
                                    {
                                        z.matrix_enabled = false;
                                        z.bus_source = Some(bi);
                                        changed = true;
                                    }
                                }
                                if ui.selectable_label(z.matrix_enabled, "N x M MATRIX").clicked() {
                                    z.matrix_enabled = true;
                                    changed = true;
                                }
                            });
                    });
                });
                ui.add_space(4.0);

                if sel.outputs_subtab == 0 {
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "TRIM", &mut z.level_db, -48.0, 12.0, 0.0, "dB", role_col, 32.0, locked) {
                            changed = true;
                        }
                        if console_encoder(ui, "DELAY", &mut z.delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_TEAL, 32.0, locked || z.delay_locked) {
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if console_encoder(ui, "CEILING", &mut z.limiter_ceiling_db, -18.0, -0.1, -1.0, "dB", ACCENT_CRIMSON, 32.0, locked) {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!("{:.2} m", z.delay_ms * 0.343))
                                    .monospace()
                                    .size(9.0)
                                    .color(ACCENT_TEAL),
                            );
                            if console_tactile_button_sized(
                                ui,
                                if z.delay_locked { "LOCKED" } else { "LOCK" },
                                z.delay_locked,
                                ACCENT_TEAL,
                                locked,
                                Vec2::new(44.0, 18.0),
                            )
                            .on_hover_text("Lock static stage delay against accidental change")
                            .clicked()
                            {
                                z.delay_locked = !z.delay_locked;
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(5.0);
                    let bw = ((iw - 4.0) * 0.5).max(46.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if console_tactile_button_sized(ui, "MUTE", z.mute, ACCENT_CRIMSON, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.mute = !z.mute;
                            changed = true;
                        }
                        if console_tactile_button_sized(ui, "STANDBY", z.standby, ACCENT_AMBER, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.standby = !z.standby;
                            changed = true;
                        }
                    });
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if console_tactile_button_sized(ui, "LIMITER", z.limiter_enabled, ACCENT_EMERALD, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.limiter_enabled = !z.limiter_enabled;
                            changed = true;
                        }
                        if console_tactile_button_sized(ui, "POL Ø", z.polarity_inverted, ACCENT_CRIMSON, locked, Vec2::new(bw, 22.0)).clicked() {
                            z.polarity_inverted = !z.polarity_inverted;
                            changed = true;
                        }
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let jw = ((iw - 6.0) / 3.0).max(36.0);
                        if console_tactile_button_sized(ui, "DSP", z.dsp.enabled, ACCENT_BLUE_BRIGHT, false, Vec2::new(jw, 20.0)).clicked() {
                            sel.dsp_target_zone = Some(i);
                            *navigate_to = Some(ConsoleTab::Dsp);
                        }
                        if console_tactile_button_sized(ui, "EQ", z.eq_enabled, ACCENT_BLUE, false, Vec2::new(jw, 20.0)).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        if console_tactile_button_sized(ui, "XOV", z.xover_enabled, ACCENT_TEAL, false, Vec2::new(jw, 20.0)).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::Crossover);
                        }
                    });
                } else {
                    let dist_m = z.delay_ms * 0.343;
                    console_well(ui, iw, 126.0, BORDER_HAIRLINE, |ui| {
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
                            .color(ACCENT_TEAL),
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
                            .color(ACCENT_AMBER),
                        );
                        ui.label(RichText::new(format!("DELAY: {:.2} ms ({:.2} m)", z.delay_ms, dist_m)).monospace().size(9.0).color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new(format!(
                                "FIR: {}",
                                if z.fir_enabled && z.fir_kernel.is_some() { z.fir_label.as_str() } else { "0.0ms IIR" }
                            ))
                            .monospace()
                            .size(9.0)
                            .color(ACCENT_BLUE_BRIGHT),
                        );
                        let feed_str = if z.matrix_enabled {
                            "N x M Matrix".to_string()
                        } else if let Some(bi) = z.bus_source {
                            format!("Output Bus {}", bi + 1)
                        } else {
                            "Master Bus".to_string()
                        };
                        ui.label(
                            RichText::new(format!("FEED: {feed_str}  ·  DSP: {}", if z.dsp.enabled { "ON" } else { "OFF" }))
                                .monospace()
                                .size(9.0)
                                .color(ACCENT_EMERALD),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if console_tactile_button(ui, "DSP", false, ACCENT_BLUE_BRIGHT, false).clicked() {
                            sel.dsp_target_zone = Some(i);
                            *navigate_to = Some(ConsoleTab::Dsp);
                        }
                        if console_tactile_button(ui, "EDIT EQ", false, ACCENT_BLUE, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        if console_tactile_button(ui, "XOVER", false, ACCENT_TEAL, false).clicked() {
                            sel.selected_zone = i;
                            *navigate_to = Some(ConsoleTab::Crossover);
                        }
                    });
                }
            });
        }
    });
        });

    changed
}

pub struct BroadcastUiCtx<'a> {
    pub rec_status: &'a RecorderStatus,
    pub obs_status: &'a ObsStatusSnapshot,
    pub obs_client: &'a ObsClient,
    pub obs_bridge: &'a ObsBridgeStatus,
    pub obs_plugin: &'a ObsPluginStatus,
    pub install_obs_plugin: &'a mut bool,
    pub start_rec: &'a mut bool,
    pub toggle_pause_rec: &'a mut bool,
    pub stop_rec: &'a mut bool,
    pub open_rec_folder: &'a mut bool,
}

// ===========================================================================
// 6. ROUTING & CALIBRATION WORKSPACE (`Patchbay` | `N x M Matrix` | `Room Cal` | `Diagnostics`)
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
    engine_dsp_ms: f32,
    rescan: &mut bool,
    save_now: &mut bool,
    trigger_sweep: &mut bool,
    navigate_to: &mut Option<ConsoleTab>,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    sel.routing_subtab = sel.routing_subtab.min(3);
    render_workspace_header(
        ui,
        "ROUTING & CALIBRATION",
        "Hardware speaker patchbay, N x M Matrix & Mix-Minus, Room Calibration & Engine Diagnostics",
        Some((
            &mut sel.routing_subtab,
            &[
                "Patchbay",
                "N x M Matrix",
                "Room Cal",
                "Diagnostics",
            ],
        )),
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let locked = sel.locked;

    match sel.routing_subtab {
        // Sub-tab 0: Speaker Patchbay (responsive stacking + ALL speakers shown)
        0 => {
            let gap = 8.0_f32;
            let stacked = total_w < 880.0;
            let left_w = if stacked { total_w } else { (total_w * 0.30).clamp(230.0, 280.0) };
            let right_w = if stacked { total_w } else { (total_w - gap - left_w).max(520.0) };
            let card_h = if stacked { 220.0 } else { total_h };

            if stacked {
                if render_patchbay_driver_panel(ui, left_w, card_h, state, devices, locked, rescan, save_now) {
                    changed = true;
                }
                ui.add_space(gap);
                if render_patchbay_speakers_panel(
                    ui,
                    right_w,
                    280.0,
                    state,
                    sel,
                    devices,
                    locked,
                    rescan,
                    navigate_to,
                ) {
                    changed = true;
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    if render_patchbay_driver_panel(ui, left_w, total_h, state, devices, locked, rescan, save_now) {
                        changed = true;
                    }
                    if render_patchbay_speakers_panel(
                        ui,
                        right_w,
                        total_h,
                        state,
                        sel,
                        devices,
                        locked,
                        rescan,
                        navigate_to,
                    ) {
                        changed = true;
                    }
                });
            }
        }

        // Sub-tab 1: True N x M Crosspoint Matrix & One-Click Mix-Minus (N-1) — ALL inputs & outputs!
        1 => {
            console_panel(ui, total_w, total_h, Some(ACCENT_BLUE), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.label(
                        RichText::new("N x M CROSSPOINT MATRIX & MIX-MINUS (N-1)")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_BLUE_BRIGHT),
                    );
                    if !state.zones.is_empty() && !state.channels.is_empty() {
                        if sel.selected_zone >= state.zones.len() {
                            sel.selected_zone = 0;
                        }
                        if sel.mix_minus_exclude_ch >= state.channels.len() {
                            sel.mix_minus_exclude_ch = 0;
                        }
                        ui.label(RichText::new("N-1:").monospace().size(8.5).color(TEXT_MUTED));
                        egui::ComboBox::from_id_salt("mm_dest_z_cb")
                            .selected_text(RichText::new(short_name(&state.zones[sel.selected_zone].name, 14)).monospace().size(8.5))
                            .width(116.0)
                            .show_ui(ui, |ui| {
                                for (zi, z) in state.zones.iter().enumerate() {
                                    ui.selectable_value(&mut sel.selected_zone, zi, &z.name);
                                }
                            });
                        egui::ComboBox::from_id_salt("mm_excl_ch_cb")
                            .selected_text(RichText::new(format!("EXCL IN {}", sel.mix_minus_exclude_ch + 1)).monospace().size(8.5))
                            .width(84.0)
                            .show_ui(ui, |ui| {
                                for (ci, c) in state.channels.iter().enumerate() {
                                    ui.selectable_value(&mut sel.mix_minus_exclude_ch, ci, format!("IN {}: {}", ci + 1, short_name(&c.name, 12)));
                                }
                            });
                        if console_tactile_button(ui, "APPLY N-1 CLEAN FEED", true, ACCENT_AMBER, locked).clicked() {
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
                    }
                });
                ui.add_space(6.0);

                if state.channels.is_empty() || state.zones.is_empty() {
                    ui.label(RichText::new("Waiting for available inputs and speakers...").color(TEXT_MUTED));
                } else {
                    let total_ch = state.channels.len();
                    let iw = ui.available_width();
                    let cell_w = ((iw - 230.0) / total_ch.max(1) as f32).clamp(108.0, 185.0);

                    egui::ScrollArea::horizontal()
                        .id_salt("hkm_matrix_grid_hscroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add_sized(Vec2::new(142.0, 20.0), egui::Label::new(RichText::new("SPEAKER").monospace().size(9.0).color(TEXT_MUTED)));
                                ui.add_sized(Vec2::new(78.0, 20.0), egui::Label::new(RichText::new("BUS").monospace().size(9.0).color(TEXT_MUTED)));
                                for (ci, ch) in state.channels.iter().enumerate() {
                                    let ccol = strip_palette_color(&ch.color_tag);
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

                            for z in state.zones.iter_mut() {
                                if z.matrix_sends_db.len() < total_ch {
                                    z.matrix_sends_db.resize(total_ch, -96.0);
                                }
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        Vec2::new(142.0, 24.0),
                                        egui::Label::new(RichText::new(short_name(&z.name, 18)).size(9.5).strong().color(TEXT_PRIMARY)),
                                    );
                                    if console_tactile_button_sized(
                                        ui,
                                        if z.matrix_enabled { "MATRIX" } else { "MASTER" },
                                        z.matrix_enabled,
                                        ACCENT_BLUE,
                                        locked,
                                        Vec2::new(72.0, 22.0),
                                    )
                                    .clicked()
                                    {
                                        z.matrix_enabled = !z.matrix_enabled;
                                        changed = true;
                                    }
                                    ui.add_space(6.0);
                                    for send in z.matrix_sends_db.iter_mut().take(total_ch) {
                                        let is_on = *send > -79.0;
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(cell_w, 24.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                if console_tactile_button(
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
                                ui.add_space(5.0);
                            }
                        });
                }
            });
        }

        // Sub-tab 2: Room Auto-Calibration Studio (ATM + TuneEQ + 2049-Tap FIR)
        2 => {
            console_panel(ui, total_w, total_h, Some(ACCENT_EMERALD), |ui| {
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
                        if console_tactile_button(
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

                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("UMIK-1 / MIC CAL (.txt):").monospace().size(9.0).color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut cal.mic_cal_path)
                            .desired_width((total_w - 310.0).max(150.0))
                            .hint_text("Optional UMIK-1 / Dayton EMM-6 calibration .txt file..."),
                    );
                    if console_tactile_button(ui, "LOAD CAL", false, ACCENT_TEAL, false).clicked() {
                        let p = cal.mic_cal_path.trim().trim_matches('"');
                        match MicCalibration::from_file(Path::new(p)) {
                            Ok(c) => {
                                cal.status_msg = Some(format!("Loaded mic calibration '{}' ({} pts)", c.name, c.points.len()));
                                cal.mic_cal = Some(c);
                            }
                            Err(e) => cal.status_msg = Some(format!("Mic cal error: {e}")),
                        }
                    }
                    if cal.mic_cal.is_some() && console_tactile_button(ui, "CLEAR", false, ACCENT_CRIMSON, false).clicked() {
                        cal.mic_cal = None;
                        cal.status_msg = Some("Mic calibration cleared".into());
                    }
                });

                ui.add_space(6.0);
                let graph_h = (total_h - 148.0).clamp(120.0, 250.0);
                if let Some(res) = cal.result.clone() {
                    console_calibration_graph(ui, graph_h, &res.freqs_hz, &res.measured_db, &res.target_db, &res.predicted_db);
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
                            .color(ACCENT_EMERALD),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let z = &mut state.zones[cal.target_zone_idx];
                            if console_tactile_button(ui, "APPLY 2049t FIR", true, ACCENT_BLUE, locked).clicked() {
                                z.fir_taps = design_room_eq_fir(res.sample_rate, 2049, &res.freqs_hz, &res.fir_correction_db);
                                z.fir_label = format!("RoomCal {}t", z.fir_taps.len());
                                z.compile_fir_kernel(res.sample_rate);
                                z.fir_enabled = true;
                                changed = true;
                                *toast_out = Some(format!("Applied 2049-tap Room FIR to {}", z.name));
                            }
                            if console_tactile_button(ui, &format!("APPLY TuneEQ ({})", res.suggested_eq.len()), true, ACCENT_EMERALD, locked).clicked() {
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
                            if console_tactile_button(ui, "APPLY ATM DELAY", true, ACCENT_TEAL, locked).clicked() {
                                z.delay_ms = (res.detected_delay_ms * 100.0).round() / 100.0;
                                changed = true;
                                *toast_out = Some(format!("Applied ATM {:.2} ms delay to {}", z.delay_ms, z.name));
                            }
                        });
                    });
                } else {
                    console_well(ui, ui.available_width(), graph_h, BORDER_HAIRLINE, |ui| {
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

                console_panel(ui, half_w, total_h, Some(ACCENT_EMERALD), |ui| {
                    ui.label(RichText::new("ZERO-LATENCY OUT-OF-BOX AUDIT").monospace().size(10.5).strong().color(ACCENT_EMERALD));
                    ui.add_space(10.0);
                    // LAT-6: engine-reported algorithmic path latency (render period +
                    // the ALWAYS-ON 5 ms rail lookahead), never a UI-flag guess.
                    let lim_ms = if running { engine_dsp_ms as f64 } else { 0.0 };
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
                        ("Intentional Master Delay", format!("{:.2} ms", state.master_delay_ms), ACCENT_TEAL),
                        ("Intentional Speaker Alignment", format!("{max_z_delay:.2} ms"), ACCENT_TEAL),
                        ("Optional Linear-Phase FIR", format!("{max_fir_ms:.2} ms"), ACCENT_BLUE_BRIGHT),
                        ("TOTAL DSP DELAY", format!("{total_dsp:.2} ms"), if total_dsp == 0.0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                        ("Active Driver Mode", format!("{} @ {} Hz", render_mode.to_uppercase(), sample_rate), TEXT_PRIMARY),
                        ("WASAPI Capture / Aux Rings", "IAudioClient3 ~3ms | 8 ms primary | 14 ms ±0.25 ms lock".into(), ACCENT_TEAL),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).size(10.0).color(TEXT_SECONDARY));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(v).monospace().size(10.0).strong().color(col));
                            });
                        });
                        ui.add_space(7.0);
                    }
                    // LAT-1: honest loopback disclosure — the default desktop-audio
                    // source carries ~1 OS period (~10 ms on Windows) that the DSP
                    // number above does NOT include (it is pre-capture).
                    if state.source_mode == "desktop-audio" {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(
                                "DESKTOP LOOPBACK adds ~1 OS period (~10 ms) BEFORE this DSP path — align faster sources with IN DELAY (Inputs › Path Processing).",
                            )
                            .size(8.5)
                            .color(ACCENT_AMBER),
                        );
                    }
                });

                console_panel(ui, half_w, total_h, Some(ACCENT_BLUE), |ui| {
                    ui.label(RichText::new("24/7 REAL-TIME STABILITY TELEMETRY").monospace().size(10.5).strong().color(ACCENT_BLUE_BRIGHT));
                    ui.add_space(10.0);
                    for (k, v, col) in [
                        ("Engine State", if running { "ONLINE (REAL-TIME)".into() } else { "STANDBY (ZERO HEAT)".into() }, if running { ACCENT_EMERALD } else { TEXT_MUTED }),
                        ("DSP CPU Load", format!("{:.2} %", diag.cpu_load_pct), ACCENT_BLUE_BRIGHT),
                        ("Callback Latency (Avg/p50/p95/p99/Max)", format!("{}/{}/{}/{}/{} us", diag.avg_exec_us, diag.p50_exec_us, diag.p95_exec_us, diag.p99_exec_us, diag.max_exec_us), ACCENT_TEAL),
                        ("Callback Deadline Budget", format!("{} us", diag.deadline_us), TEXT_PRIMARY),
                        ("Deadline Misses", format!("{}", diag.deadline_misses), if diag.deadline_misses == 0 { ACCENT_EMERALD } else { ACCENT_CRIMSON }),
                        ("Ring Underruns / Overruns", format!("{} / {}", meters.underruns, meters.overruns), if meters.underruns == 0 && meters.overruns == 0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                        ("DAC Clip Samples", format!("{}", diag.clip_samples), if diag.clip_samples == 0 { ACCENT_EMERALD } else { ACCENT_CRIMSON }),
                        ("Native Working Set", format!("{ram_mb:.1} MB (Pure Native)"), ACCENT_EMERALD),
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

// ===========================================================================
// 7. DEDICATED BROADCAST WORKSPACE (`OBS Bridge` | `Studio FLAC/WAV Recorder` | `OBS Remote WS v5`)
// ===========================================================================
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_broadcast(
    ui: &mut Ui,
    state: &mut ConsoleState,
    devices: &[EngineDeviceInfo],
    meters: &FastMeters,
    running: bool,
    locked: bool,
    mut broadcast: BroadcastUiCtx<'_>,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    render_workspace_header(
        ui,
        "BROADCAST, RECORDING & OBS",
        "Zero-dropout Stream Bus & OBS Native Plugin Bridge, Lossless FLAC/WAV Studio Recorder & OBS Remote Control",
        None,
    );

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(360.0);
    let gap = 8.0_f32;
    let stacked = total_w < 860.0;
    let col_w = if stacked {
        total_w
    } else {
        ((total_w - gap * 2.0) / 3.0).max(270.0)
    };
    let col_min_h = if stacked { 340.0 } else { total_h.max(430.0) };
    let renders: Vec<&EngineDeviceInfo> =
        devices.iter().filter(|d| d.direction == "render").collect();

    if stacked {
        if render_broadcast_stream_card(
            ui,
            col_w,
            col_min_h,
            state,
            devices,
            &renders,
            meters,
            locked,
            &mut broadcast,
            toast_out,
        ) {
            changed = true;
        }
        ui.add_space(gap);
        render_studio_recorder_card(ui, col_w, col_min_h, state, running, locked, &mut broadcast);
        ui.add_space(gap);
        render_obs_remote_card(ui, col_w, col_min_h, state, locked, &broadcast);
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if render_broadcast_stream_card(
                ui,
                col_w,
                col_min_h,
                state,
                devices,
                &renders,
                meters,
                locked,
                &mut broadcast,
                toast_out,
            ) {
                changed = true;
            }
            render_studio_recorder_card(ui, col_w, col_min_h, state, running, locked, &mut broadcast);
            render_obs_remote_card(ui, col_w, col_min_h, state, locked, &broadcast);
        });
    }

    changed
}

#[allow(clippy::too_many_arguments)]
fn render_patchbay_driver_panel(
    ui: &mut Ui,
    w: f32,
    h: f32,
    state: &mut ConsoleState,
    devices: &[EngineDeviceInfo],
    locked: bool,
    rescan: &mut bool,
    save_now: &mut bool,
) -> bool {
    let mut changed = false;
    console_panel(ui, w, h, Some(ACCENT_TEAL), |ui| {
        ui.label(RichText::new("AUDIO DRIVER & HARDWARE").monospace().size(10.5).strong().color(ACCENT_TEAL));
        ui.add_space(8.0);

        let n_in = state.channels.len();
        let n_out = state.zones.len();
        let n_routed = state
            .zones
            .iter()
            .filter(|z| z.routed_enabled || z.hardware_output_id == state.output_endpoint_id)
            .count();

        ui.label(RichText::new(format!("Inputs: {n_in} | Speakers: {n_out}")).monospace().size(9.5).color(ACCENT_EMERALD));
        ui.label(RichText::new(format!("Active Routed: {n_routed} / {n_out}")).monospace().size(9.5).color(ACCENT_BLUE_BRIGHT));

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if console_led_switch(ui, &mut state.exclusive_mode, ACCENT_AMBER, locked) {
                changed = true;
            }
            ui.label(RichText::new("WASAPI Exclusive (~2.7 ms)").size(10.0).color(TEXT_PRIMARY));
        });
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            if console_led_switch(ui, &mut state.isolation_enabled, ACCENT_BLUE, locked) {
                changed = true;
            }
            ui.label(RichText::new("Desktop Source Isolation").size(10.0).color(TEXT_PRIMARY));
        });
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            if console_led_switch(ui, &mut state.zero_latency_mode, ACCENT_EMERALD, locked) {
                changed = true;
            }
            // Honest label (external audit LAT-6/NEW-1): this toggle only switches
            // the STREAM limiter curve — PA rails ALWAYS run the 5 ms lookahead
            // mastering curve, so "0.0 ms DSP" was never true with rails active.
            ui.label(RichText::new("Stream ZL (PA rails stay 5 ms LA)").size(10.0).color(ACCENT_EMERALD));
        });

        ui.add_space(8.0);
        ui.label(RichText::new("OUTPUT FAILOVER POLICY").monospace().size(8.5).color(TEXT_MUTED));
        let fo_lbl = state
            .failover_endpoint_id
            .as_deref()
            .and_then(|id| devices.iter().find(|d| d.id == id).map(|d| d.label.as_str()))
            .unwrap_or("Fail Silent + Alarm (Safe)");
        egui::ComboBox::from_id_salt("hkm_failover_target_cb")
            .selected_text(RichText::new(short_name(fo_lbl, 24)).monospace().size(8.5))
            .width((ui.available_width() - 4.0).max(160.0))
            .show_ui(ui, |ui| {
                if ui.selectable_label(state.failover_endpoint_id.is_none(), "Fail Silent + Alarm (Safe)").clicked() {
                    state.failover_endpoint_id = None;
                    changed = true;
                }
                for d in devices.iter().filter(|d| d.direction == "render" && d.id != state.output_endpoint_id) {
                    let sel_d = state.failover_endpoint_id.as_deref() == Some(d.id.as_str());
                    if ui.selectable_label(sel_d, &d.label).clicked() {
                        state.failover_endpoint_id = Some(d.id.clone());
                        changed = true;
                    }
                }
            });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if console_led_switch(ui, &mut state.allow_default_failover, ACCENT_AMBER, locked) {
                changed = true;
            }
            ui.label(RichText::new("Allow OS Default Failover").size(9.5).color(TEXT_SECONDARY));
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("C/LFE XOV:").monospace().size(8.5).color(TEXT_MUTED));
            for hz in [80.0, 100.0, 120.0] {
                if console_tactile_button(ui, &format!("{hz:.0}"), (state.center_lfe_xover_hz - hz).abs() < 1.0, ACCENT_TEAL, locked).clicked() {
                    state.center_lfe_xover_hz = hz;
                    changed = true;
                }
            }
        });

        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if console_tactile_button(ui, "RESCAN HARDWARE", true, ACCENT_TEAL, false).clicked() {
                *rescan = true;
            }
            if console_tactile_button(ui, "STORE", false, ACCENT_EMERALD, false).clicked() {
                *save_now = true;
            }
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new("Only live Windows WASAPI & ASIO hardware endpoints appear. Toggle any secondary speaker ON for clock-locked multi-output routing.")
                .size(9.0)
                .color(TEXT_MUTED),
        );
    });
    changed
}

#[allow(clippy::too_many_arguments)]
fn render_patchbay_speakers_panel(
    ui: &mut Ui,
    w: f32,
    h: f32,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    devices: &[EngineDeviceInfo],
    locked: bool,
    rescan: &mut bool,
    navigate_to: &mut Option<ConsoleTab>,
) -> bool {
    let mut changed = false;
    console_panel(ui, w, h, Some(ACCENT_BLUE), |ui| {
        let has_multichannel_hw = devices.iter().any(|d| {
            d.direction == "render"
                && d.channels > 2
                && !crate::engine::graph::is_virtual_cable_label(&d.label)
        }) || state.zones.iter().any(|z| {
            z.hw_channels > 2 && !crate::engine::graph::is_virtual_cable_label(&z.name)
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.label(
                RichText::new(format!(
                    "LIVE SPEAKER PATCHBAY ({} OUTPUTS · MULTI-OUTPUT + MULTICHANNEL)",
                    state.zones.len()
                ))
                .monospace()
                .size(10.5)
                .strong()
                .color(ACCENT_BLUE_BRIGHT),
            );
            if has_multichannel_hw {
                let mc_lbl = if state.multichannel_discrete_mode {
                    "5.1/7.1: DISCRETE"
                } else {
                    "5.1/7.1: PAIRS"
                };
                if console_tactile_button(
                    ui,
                    mc_lbl,
                    state.multichannel_discrete_mode,
                    ACCENT_TEAL,
                    locked,
                )
                .on_hover_text("Toggle real 5.1/7.1 hardware cards between discrete single outputs and stereo pairs")
                .clicked()
                {
                    state.multichannel_discrete_mode = !state.multichannel_discrete_mode;
                    *rescan = true;
                    changed = true;
                }
            }
        });
        ui.add_space(6.0);

        if state.zones.is_empty() {
            ui.label(RichText::new("No output speakers detected. Click RESCAN HARDWARE.").size(10.5).color(TEXT_MUTED));
        } else {
            let mut promote_ep: Option<String> = None;
            let primary_ep = state.output_endpoint_id.clone();

            for (zi, z) in state.zones.iter_mut().enumerate() {
                let is_primary = z.hardware_output_id == primary_ep;
                let active_route = is_primary || z.routed_enabled;
                let role_col = path_role_color(&z.role, is_primary, active_route);
                let row_w = ui.available_width();

                console_well_auto(ui, row_w, 42.0, if is_primary { ACCENT_CRIMSON } else if active_route { role_col } else { BORDER_HAIRLINE }, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        if is_primary {
                            ui.label(RichText::new("● MAIN").monospace().size(9.0).strong().color(ACCENT_CRIMSON));
                        } else {
                            if console_led_switch(ui, &mut z.routed_enabled, role_col, locked) {
                                changed = true;
                            }
                            if console_tactile_button(ui, "PRIMARY", false, ACCENT_TEAL, locked).clicked() {
                                promote_ep = Some(z.hardware_output_id.clone());
                            }
                        }

                        ui.label(
                            RichText::new(short_name(&z.name, 24))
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

                        if let Some(prefix) = crate::state::discrete_channel_prefix(&z.output_channel_pair) {
                            let feed_lbl = if z.output_channel_pair.ends_with("-l") {
                                "FEED: L"
                            } else if z.output_channel_pair.ends_with("-r") {
                                "FEED: R"
                            } else {
                                "FEED: L+R"
                            };
                            if console_tactile_button(ui, feed_lbl, true, ACCENT_AMBER, locked)
                                .on_hover_text("Cycle mono hardware channel feed (L / R / L+R sum)")
                                .clicked()
                            {
                                let next_suffix = if z.output_channel_pair.ends_with("-l") {
                                    "r"
                                } else if z.output_channel_pair.ends_with("-r") {
                                    "sum"
                                } else {
                                    "l"
                                };
                                z.output_channel_pair = format!("{prefix}{next_suffix}");
                                changed = true;
                            }
                        } else {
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
                        }

                        if console_tactile_button(ui, "EQ", false, ACCENT_BLUE, false).clicked() {
                            sel.selected_zone = zi;
                            *navigate_to = Some(ConsoleTab::OutputEq);
                        }
                        if console_tactile_button(ui, "XOV", false, ACCENT_TEAL, false).clicked() {
                            sel.selected_zone = zi;
                            *navigate_to = Some(ConsoleTab::Crossover);
                        }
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
    changed
}

#[allow(clippy::too_many_arguments)]
fn render_broadcast_stream_card(
    ui: &mut Ui,
    w: f32,
    min_h: f32,
    state: &mut ConsoleState,
    devices: &[EngineDeviceInfo],
    renders: &[&EngineDeviceInfo],
    meters: &FastMeters,
    locked: bool,
    broadcast: &mut BroadcastUiCtx<'_>,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    console_panel(ui, w, min_h, Some(ACCENT_TEAL), |ui| {
        let iw = ui.available_width();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("BROADCAST STREAM BUS")
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(ACCENT_TEAL),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if console_led_switch(ui, &mut state.stream_enabled, ACCENT_EMERALD, locked) {
                    changed = true;
                }
            });
        });
        ui.label(
            RichText::new("PRE-RAIL ISOLATED (PA MUTE SAFE)")
                .monospace()
                .size(8.0)
                .color(ACCENT_EMERALD),
        );
        ui.add_space(4.0);
        ui.label(RichText::new("NATIVE OBS DIRECT PLUGIN").monospace().size(8.5).color(TEXT_MUTED));
        let (bridge_txt, bridge_col) = if broadcast.obs_bridge.obs_connected {
            (
                format!("● OBS DIRECT LINKED ({} Hz)", broadcast.obs_bridge.sample_rate),
                ACCENT_EMERALD,
            )
        } else if broadcast.obs_plugin.plugin_installed {
            (
                "● READY: Add 'HKM Audio Console' in OBS".to_string(),
                ACCENT_TEAL,
            )
        } else if broadcast.obs_plugin.bundled_dll_found {
            (
                "Plugin not installed — click below to add to OBS".to_string(),
                ACCENT_AMBER,
            )
        } else {
            (
                "Build src-obs-plugin to enable Native OBS Source".to_string(),
                TEXT_MUTED,
            )
        };
        ui.label(RichText::new(bridge_txt).monospace().size(8.5).color(bridge_col));
        let inst_lbl = if broadcast.obs_plugin.needs_update {
            "UPDATE NATIVE OBS PLUGIN"
        } else if broadcast.obs_plugin.plugin_installed {
            "REINSTALL NATIVE OBS PLUGIN"
        } else {
            "INSTALL NATIVE OBS PLUGIN"
        };
        if console_tactile_button(
            ui,
            inst_lbl,
            broadcast.obs_plugin.plugin_installed && !broadcast.obs_plugin.needs_update,
            if broadcast.obs_plugin.needs_update { ACCENT_AMBER } else { ACCENT_TEAL },
            !broadcast.obs_plugin.bundled_dll_found,
        )
        .clicked()
        {
            *broadcast.install_obs_plugin = true;
        }

        ui.add_space(6.0);
        ui.label(RichText::new("OPTIONAL VIRTUAL CABLE SINK").monospace().size(8.5).color(TEXT_MUTED));
        let cur_ep = state.stream_endpoint_id.as_deref().unwrap_or("");
        let ep_lbl = if cur_ep.is_empty() {
            "Direct OBS Plugin Only".to_string()
        } else {
            renders
                .iter()
                .find(|d| d.id == cur_ep)
                .map(|d| short_name(&d.label, 24))
                .unwrap_or_else(|| "Selected Output".into())
        };
        let loopback_risk = !cur_ep.is_empty()
            && renders
                .iter()
                .find(|d| d.id == cur_ep)
                .map(|d| state.is_virtual_cable_in_use_as_input(&d.label, devices))
                .unwrap_or(false);
        egui::ComboBox::from_id_salt("obs_stream_ep_cb")
            .selected_text(RichText::new(ep_lbl).monospace().size(9.0))
            .width(iw)
            .show_ui(ui, |ui| {
                if ui.selectable_label(state.stream_endpoint_id.is_none(), "Direct OBS Plugin Only (No Cable)").clicked() {
                    state.stream_endpoint_id = None;
                    changed = true;
                }
                for dev in renders {
                    if dev.id == state.output_endpoint_id {
                        continue;
                    }
                    let is_sel = state.stream_endpoint_id.as_deref() == Some(dev.id.as_str());
                    let in_use_in = state.is_virtual_cable_in_use_as_input(&dev.label, devices);
                    let opt_lbl = if in_use_in {
                        format!("{} [LOOPBACK RISK]", dev.label)
                    } else {
                        dev.label.clone()
                    };
                    if ui.selectable_label(is_sel, opt_lbl).clicked() {
                        state.stream_endpoint_id = Some(dev.id.clone());
                        state.stream_enabled = true;
                        changed = true;
                    }
                }
            });
        if loopback_risk {
            ui.label(
                RichText::new("WARN: Cable also assigned as HKM Input — use Direct OBS Plugin or a 2nd cable!")
                    .size(8.0)
                    .color(ACCENT_AMBER),
            );
        }
        ui.add_space(3.0);
        if console_tactile_button(ui, "AUTO-DETECT SPARE CABLE", false, ACCENT_TEAL, locked).clicked() {
            if let Some(lbl) = state.auto_select_obs_virtual_cable(devices) {
                changed = true;
                *toast_out = Some(format!("Broadcast stream routed to {lbl}"));
            } else {
                *toast_out = Some("No spare Virtual Cable found — use Direct OBS Plugin above (zero loopback)".into());
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if console_encoder(ui, "STREAM TRIM", &mut state.stream_gain_db, -36.0, 12.0, 0.0, "dB", ACCENT_TEAL, 30.0, locked) {
                changed = true;
            }
            if console_encoder(ui, "CEILING", &mut state.stream_limiter_ceiling_db, -12.0, -0.1, -1.0, "dB", ACCENT_CRIMSON, 30.0, locked) {
                changed = true;
            }
        });

        // Broadcast Loudness Ride — constant studio loudness to OBS (EBU R128-class).
        ui.add_space(6.0);
        ui.label(RichText::new("LOUDNESS RIDE (CONSTANT LUFS TO OBS)").monospace().size(8.5).color(TEXT_MUTED));
        ui.horizontal(|ui| {
            if console_tactile_button(
                ui,
                if state.stream_loudness_rider { "RIDE ON" } else { "RIDE OFF" },
                state.stream_loudness_rider,
                crate::theme::ACCENT_EMERALD,
                locked,
            )
            .clicked()
            {
                state.stream_loudness_rider = !state.stream_loudness_rider;
                changed = true;
            }
            if console_encoder(
                ui,
                "TARGET",
                &mut state.stream_loudness_target_lufs,
                -30.0,
                -8.0,
                -16.0,
                "LUFS",
                ACCENT_TEAL,
                28.0,
                locked || !state.stream_loudness_rider,
            ) {
                changed = true;
            }
            if console_encoder(
                ui,
                "BOOST",
                &mut state.stream_rider_max_boost_db,
                0.0,
                18.0,
                6.0,
                "dB",
                ACCENT_TEAL,
                26.0,
                locked || !state.stream_loudness_rider,
            ) {
                changed = true;
            }
            if console_encoder(
                ui,
                "CUT",
                &mut state.stream_rider_max_cut_db,
                0.0,
                24.0,
                12.0,
                "dB",
                ACCENT_CRIMSON,
                26.0,
                locked || !state.stream_loudness_rider,
            ) {
                changed = true;
            }
        });
        {
            let lufs_m = meters.stream_lufs_m;
            let lufs_s = meters.stream_lufs_s;
            let lufs_i = meters.stream_lufs_i;
            let rider_db = meters.stream_rider_db;
            let readout_col = if !state.stream_loudness_rider {
                TEXT_MUTED
            } else if (lufs_s - state.stream_loudness_target_lufs as f32).abs() > 4.0 {
                ACCENT_AMBER
            } else {
                crate::theme::ACCENT_EMERALD
            };
            ui.label(
                RichText::new(format!(
                    "M {lufs_m:6.1}   S {lufs_s:6.1}   I {lufs_i:6.1} LUFS    RIDER {rider_db:+.1} dB",
                ))
                .monospace()
                .size(8.5)
                .color(readout_col),
            );
        }

        ui.add_space(6.0);
        ui.label(RichText::new("BROADCAST OUTPUT LEVEL").monospace().size(8.5).color(TEXT_MUTED));
        console_horizontal_led_meter(ui, meters.stream_rms_db, meters.stream_peak_db, iw, 7.0, 16);
        ui.add_space(3.0);
        console_gr_bar(ui, "STREAM LIM GR", meters.stream_gr_db, iw);
    });
    changed
}

fn render_studio_recorder_card(
    ui: &mut Ui,
    w: f32,
    min_h: f32,
    state: &mut ConsoleState,
    running: bool,
    locked: bool,
    broadcast: &mut BroadcastUiCtx<'_>,
) {
    console_panel(ui, w, min_h, Some(ACCENT_CRIMSON), |ui| {
        let rec = broadcast.rec_status;
        let iw = ui.available_width();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("STUDIO LOSSLESS RECORDER")
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(if rec.active { ACCENT_CRIMSON } else { TEXT_PRIMARY }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let st_txt = if rec.active && rec.paused {
                    "PAUSED"
                } else if rec.active {
                    "● REC"
                } else {
                    "READY"
                };
                let st_col = if rec.active && !rec.paused {
                    ACCENT_CRIMSON
                } else if rec.paused {
                    ACCENT_AMBER
                } else {
                    ACCENT_EMERALD
                };
                ui.label(RichText::new(st_txt).monospace().size(9.5).strong().color(st_col));
            });
        });
        ui.add_space(6.0);

        ui.add_enabled_ui(!rec.active, |ui| {
            ui.label(RichText::new("CAPTURE TAP SOURCE").monospace().size(8.5).color(TEXT_MUTED));
            egui::ComboBox::from_id_salt("rec_src_cb")
                .selected_text(RichText::new(state.record_source.label()).monospace().size(9.0))
                .width(iw)
                .show_ui(ui, |ui| {
                    for s in [RecordSource::MasterMix, RecordSource::StreamBus, RecordSource::PreDspRaw] {
                        ui.selectable_value(&mut state.record_source, s, s.label());
                    }
                });
            ui.add_space(4.0);
            ui.label(RichText::new("MASTER FILE FORMAT").monospace().size(8.5).color(TEXT_MUTED));
            egui::ComboBox::from_id_salt("rec_fmt_cb")
                .selected_text(RichText::new(state.record_format.label()).monospace().size(9.0))
                .width(iw)
                .show_ui(ui, |ui| {
                    for f in [
                        RecordFormat::Flac24Bit,
                        RecordFormat::Flac16Bit,
                        RecordFormat::Wav24Bit,
                        RecordFormat::Wav32Float,
                        RecordFormat::Wav16Bit,
                    ] {
                        ui.selectable_value(&mut state.record_format, f, f.label());
                    }
                });
            ui.add_space(4.0);
            ui.label(RichText::new("OUTPUT FOLDER").monospace().size(8.5).color(TEXT_MUTED));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut state.record_dir).desired_width((iw - 52.0).max(90.0)));
                if console_tactile_button(ui, "OPEN", false, ACCENT_TEAL, false).clicked() {
                    *broadcast.open_rec_folder = true;
                }
            });
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if !rec.active {
                let start_lbl = if state.record_format.is_flac() {
                    "● START RECORDING FLAC"
                } else {
                    "● START RECORDING WAV"
                };
                if console_tactile_button_sized(
                    ui,
                    start_lbl,
                    true,
                    ACCENT_CRIMSON,
                    locked || !running,
                    Vec2::new(iw, 28.0),
                )
                .clicked()
                {
                    *broadcast.start_rec = true;
                }
            } else {
                let bw = ((iw - 6.0) * 0.5).max(70.0);
                let p_lbl = if rec.paused { "RESUME" } else { "PAUSE" };
                if console_tactile_button_sized(ui, p_lbl, rec.paused, ACCENT_AMBER, false, Vec2::new(bw, 28.0)).clicked() {
                    *broadcast.toggle_pause_rec = true;
                }
                if console_tactile_button_sized(ui, "■ STOP & SAVE", true, ACCENT_CRIMSON, false, Vec2::new(bw, 28.0)).clicked() {
                    *broadcast.stop_rec = true;
                }
            }
        });
        if !running && !rec.active {
            ui.label(RichText::new("Engage LIVE AUDIO first to arm recorder.").size(8.5).color(ACCENT_AMBER));
        }

        ui.add_space(6.0);
        let total_s = rec.elapsed_sec.max(0.0) as u64;
        let hh = total_s / 3600;
        let mm = (total_s % 3600) / 60;
        let ss = total_s % 60;
        let mb = rec.bytes_written as f64 / (1024.0 * 1024.0);
        console_well(ui, iw, 74.0, BORDER_HAIRLINE, |ui| {
            ui.label(RichText::new(format!("TIME: {hh:02}:{mm:02}:{ss:02}   SIZE: {mb:.2} MB")).monospace().size(9.5).strong().color(TEXT_PRIMARY));
            ui.label(
                RichText::new(format!("DROPPED FRAMES: {}", rec.dropped_frames))
                    .monospace()
                    .size(9.0)
                    .color(if rec.dropped_frames == 0 { ACCENT_EMERALD } else { ACCENT_CRIMSON }),
            );
            if !rec.file_path.is_empty() {
                let fname = Path::new(&rec.file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&rec.file_path);
                ui.label(RichText::new(short_name(fname, 30)).monospace().size(8.5).color(ACCENT_TEAL));
            }
            if let Some(err) = &rec.last_error {
                ui.label(RichText::new(short_name(err, 32)).size(8.5).color(ACCENT_CRIMSON));
            }
        });

        ui.add_space(5.0);
        ui.checkbox(&mut state.link_rec_with_obs, "Sync REC with OBS Record");
    });
}

fn render_obs_remote_card(
    ui: &mut Ui,
    w: f32,
    min_h: f32,
    state: &mut ConsoleState,
    locked: bool,
    broadcast: &BroadcastUiCtx<'_>,
) {
    console_panel(ui, w, min_h, Some(ACCENT_BLUE), |ui| {
        let obs = broadcast.obs_status;
        let iw = ui.available_width();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("OBS STUDIO REMOTE (WS v5)")
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(ACCENT_BLUE_BRIGHT),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (lbl, col) = if obs.connected {
                    ("LINKED", ACCENT_EMERALD)
                } else if obs.connecting {
                    ("SYNC...", ACCENT_AMBER)
                } else {
                    ("OFFLINE", TEXT_MUTED)
                };
                ui.label(RichText::new(lbl).monospace().size(9.0).strong().color(col));
            });
        });
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("HOST").monospace().size(8.5).color(TEXT_MUTED));
            ui.add(egui::TextEdit::singleline(&mut state.obs_host).desired_width((iw - 118.0).max(70.0)));
            ui.label(RichText::new("PORT").monospace().size(8.5).color(TEXT_MUTED));
            ui.add(egui::DragValue::new(&mut state.obs_port).range(1..=65535));
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("PASS").monospace().size(8.5).color(TEXT_MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut state.obs_password)
                    .password(true)
                    .desired_width((iw - 122.0).max(70.0)),
            );
            let conn_lbl = if obs.connected { "DISCONNECT" } else { "CONNECT" };
            if console_tactile_button(ui, conn_lbl, obs.connected, if obs.connected { ACCENT_EMERALD } else { ACCENT_BLUE }, false).clicked() {
                if obs.connected {
                    broadcast.obs_client.disconnect();
                } else {
                    broadcast.obs_client.connect(&state.obs_host, state.obs_port, &state.obs_password);
                }
            }
        });

        ui.add_space(6.0);
        console_well(ui, iw, 54.0, BORDER_HAIRLINE, |ui| {
            if obs.connected {
                ui.label(RichText::new(format!("OBS v{}  |  SCENE: {}", obs.obs_version, obs.current_scene)).monospace().size(9.0).color(ACCENT_EMERALD));
                ui.label(RichText::new(format!("STR: {}  |  REC: {}", obs.stream_timecode, obs.record_timecode)).monospace().size(9.0).color(TEXT_PRIMARY));
            } else if let Some(err) = &obs.last_error {
                ui.label(RichText::new(short_name(err, 40)).size(8.5).color(ACCENT_CRIMSON));
            } else {
                ui.label(RichText::new("Enable Tools -> WebSocket Server Settings (port 4455) in OBS.").size(8.5).color(TEXT_MUTED));
            }
        });

        ui.add_space(6.0);
        let bw = ((iw - 6.0) * 0.5).max(70.0);
        ui.horizontal(|ui| {
            let s_lbl = if obs.streaming { "■ END STREAM" } else { "● GO LIVE OBS" };
            if console_tactile_button_sized(ui, s_lbl, obs.streaming, ACCENT_CRIMSON, !obs.connected || locked, Vec2::new(bw, 26.0)).clicked() {
                broadcast.obs_client.set_streaming(!obs.streaming);
            }
            let r_lbl = if obs.recording { "■ OBS REC STOP" } else { "● OBS REC" };
            if console_tactile_button_sized(ui, r_lbl, obs.recording, ACCENT_AMBER, !obs.connected || locked, Vec2::new(bw, 26.0)).clicked() {
                broadcast.obs_client.set_recording(!obs.recording);
            }
        });

        ui.add_space(6.0);
        ui.label(RichText::new("OBS PROGRAM SCENES").monospace().size(8.5).color(TEXT_MUTED));
        ui.add_space(3.0);
        if obs.scenes.is_empty() {
            ui.label(RichText::new("Connect to OBS to switch live scenes.").size(8.5).color(TEXT_MUTED));
        } else {
            for chunk in obs.scenes.iter().take(6).collect::<Vec<_>>().chunks(2) {
                ui.horizontal(|ui| {
                    for sname in chunk {
                        let active = obs.current_scene == **sname;
                        if console_tactile_button_sized(
                            ui,
                            &short_name(sname, 16),
                            active,
                            ACCENT_BLUE_BRIGHT,
                            locked,
                            Vec2::new(bw, 22.0),
                        )
                        .clicked()
                        {
                            broadcast.obs_client.set_scene(sname);
                        }
                    }
                });
                ui.add_space(2.0);
            }
        }
    });
}
