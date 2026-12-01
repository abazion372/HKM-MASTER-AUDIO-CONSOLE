//! All 6 interactive pro-audio console stages for HKM Audio System v2.0.

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::io::DESKTOP_LOOPBACK_ID;
use crate::engine::params::{CallbackStats, EngineDeviceInfo, FX_SLOT_IDS};
use crate::engine::FastMeters;
use crate::state::{ChannelModel, ClarityModel, ConsoleState, EqBandModel, ISO_31_HZ};
use crate::widgets::*;
use egui::{Color32, RichText, Ui};

#[derive(Default)]
pub struct SpectrumData {
    pub frequencies: Vec<f32>,
    pub post_db: Vec<f32>,
}

pub struct UiSelection {
    pub active_channel: usize,
    pub active_fx_slot: String,
    pub active_zone: usize,
    pub active_eq_band: usize,
    pub show_geq31: bool,
    pub locked: bool,
}

impl Default for UiSelection {
    fn default() -> Self {
        UiSelection {
            active_channel: 0,
            active_fx_slot: "compressor".into(),
            active_zone: 0,
            active_eq_band: 0,
            show_geq31: false,
            locked: false,
        }
    }
}

/// Evaluate composite biquad magnitude curve (in dB) for a zone's 20-band EQ.
fn compute_eq_curve(bands: &[EqBandModel], eq_enabled: bool, fs: f64) -> Vec<(f32, f32)> {
    let n = 160usize;
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let mut total_db = 0.0_f64;
        if eq_enabled {
            for b in bands {
                if !b.enabled {
                    continue;
                }
                if b.filter_type == "peaking" && b.gain_db.abs() < 0.02 {
                    continue;
                }
                let f0 = b.frequency.clamp(20.0, fs * 0.48);
                let q = b.q.clamp(0.2, 18.0);
                let r = hz / f0;
                match b.filter_type.as_str() {
                    "lowshelf" => {
                        let t = 1.0 / (1.0 + r.powf(2.0 * q.max(0.5)));
                        total_db += b.gain_db * t;
                    }
                    "highshelf" => {
                        let t = 1.0 / (1.0 + (1.0 / r.max(1e-4)).powf(2.0 * q.max(0.5)));
                        total_db += b.gain_db * t;
                    }
                    "highpass" => {
                        if r < 1.0 {
                            total_db += (40.0 * r.log10()).clamp(-24.0, 0.0);
                        }
                    }
                    "lowpass" => {
                        if r > 1.0 {
                            total_db += (-40.0 * r.log10()).clamp(-24.0, 0.0);
                        }
                    }
                    "notch" => {
                        let dist = (hz.ln() - f0.ln()).abs() * q * 3.0;
                        total_db -= 18.0 / (1.0 + dist * dist);
                    }
                    _ => {
                        // Peaking bell response
                        let oct = (hz / f0).log2();
                        let bw = 1.0 / q.max(0.2);
                        let resp = 1.0 / (1.0 + (2.0 * oct / bw).powi(2));
                        total_db += b.gain_db * resp;
                    }
                }
            }
        }
        pts.push((hz as f32, total_db.clamp(-18.0, 18.0) as f32));
    }
    pts
}

/// Evaluate zone HPF/LPF Linkwitz-Riley magnitude curve (in dB).
fn compute_xover_curve(
    enabled: bool,
    hpf_on: bool,
    hpf_hz: f64,
    hpf_lr24: bool,
    lpf_on: bool,
    lpf_hz: f64,
    lpf_lr24: bool,
) -> Vec<(f32, f32)> {
    let n = 160usize;
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let mut mag = 1.0_f64;
        if enabled {
            if hpf_on && hpf_hz > 20.5 {
                let order = if hpf_lr24 { 4.0 } else { 2.0 };
                let r = hpf_hz / hz.max(1.0);
                let bw = 1.0 / (1.0 + r.powf(order)).sqrt();
                mag *= if hpf_lr24 { bw * bw } else { bw };
            }
            if lpf_on && lpf_hz < 19_800.0 {
                let order = if lpf_lr24 { 4.0 } else { 2.0 };
                let r = hz / lpf_hz.max(20.0);
                let bw = 1.0 / (1.0 + r.powf(order)).sqrt();
                mag *= if lpf_lr24 { bw * bw } else { bw };
            }
        }
        let db = if mag <= 1e-6 { -36.0 } else { 20.0 * mag.log10() };
        pts.push((hz as f32, db.clamp(-18.0, 6.0) as f32));
    }
    pts
}

// ===========================================================================
// STAGE 1: MIXING & INPUTS (Channel Strip + Fader + Meters + 12-Pedal FX Bay)
// ===========================================================================

#[allow(clippy::too_many_arguments)]
pub fn render_stage_mixing(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    devices: &[EngineDeviceInfo],
    meters: &FastMeters,
    engine_running: bool,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    // Top Channel Selector Bar
    rack_card(ui, ACCENT_CYAN, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("STAGE 1 · ACTIVE INPUTS")
                    .monospace()
                    .size(11.0)
                    .strong()
                    .color(ACCENT_CYAN),
            );
            ui.separator();
            for (i, ch) in state.channels.iter().enumerate() {
                let lbl = format!("CH{} {}", i + 1, ch.name);
                if console_button(ui, &lbl, sel.active_channel == i, ACCENT_CYAN, false).clicked() {
                    sel.active_channel = i;
                }
            }
            if state.channels.len() < 16
                && console_button(ui, "+ ADD CH", false, ACCENT_EMERALD, locked).clicked()
            {
                let next_idx = state.channels.len();
                state.channels.push(ChannelModel::default_channel(next_idx));
                sel.active_channel = next_idx;
                dirty = true;
            }
        });
    });

    ui.add_space(6.0);
    if sel.active_channel >= state.channels.len() {
        sel.active_channel = 0;
    }

    let ch_idx = sel.active_channel;
    let ch_rms = meters
        .channel_rms_db
        .get(ch_idx)
        .copied()
        .unwrap_or(-96.0);
    let ch_peak = meters
        .channel_peak_db
        .get(ch_idx)
        .copied()
        .unwrap_or(-96.0);

    ui.columns(2, |cols| {
        // LEFT COLUMN: Input Conditioning + Vertical Fader + Stereo Master Meter
        rack_card(&mut cols[0], ACCENT_CYAN, |ui| {
            let ch = &mut state.channels[ch_idx];
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("INPUT CONDITIONING · CH{} {}", ch_idx + 1, ch.name))
                        .monospace()
                        .size(11.5)
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(ui, "SOLO", ch.solo, ACCENT_AMBER, locked).clicked() {
                        ch.solo = !ch.solo;
                        dirty = true;
                    }
                    if console_button(ui, "Ø", ch.polarity_inverted, ACCENT_AMBER, locked).clicked() {
                        ch.polarity_inverted = !ch.polarity_inverted;
                        dirty = true;
                    }
                    if console_button(ui, "-20", ch.pad_db, ACCENT_SKY, locked).clicked() {
                        ch.pad_db = !ch.pad_db;
                        dirty = true;
                    }
                });
            });

            // Input port selector
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("INPUT PORT:").monospace().size(10.0).color(TEXT_MUTED));
                let selected_label = if ch.hardware_input_id == DESKTOP_LOOPBACK_ID {
                    "System Desktop Audio (Process Loopback)".to_string()
                } else if ch.hardware_input_id == "default" || ch.hardware_input_id.is_empty() {
                    "System Default Capture / Loopback".to_string()
                } else {
                    devices
                        .iter()
                        .find(|d| d.id == ch.hardware_input_id)
                        .map(|d| d.label.clone())
                        .unwrap_or_else(|| ch.hardware_input_id.clone())
                };
                egui::ComboBox::from_id_salt(("ch_input_port", ch_idx))
                    .selected_text(RichText::new(selected_label).monospace().size(10.5))
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut ch.hardware_input_id,
                                DESKTOP_LOOPBACK_ID.to_string(),
                                "Desktop Audio (Process Loopback)",
                            )
                            .changed()
                        {
                            state.source_mode = "desktop-audio".into();
                            dirty = true;
                        }
                        if ui
                            .selectable_value(
                                &mut ch.hardware_input_id,
                                "default".to_string(),
                                "System Default Capture",
                            )
                            .changed()
                        {
                            dirty = true;
                        }
                        for dev in devices.iter().filter(|d| d.direction == "capture") {
                            if ui
                                .selectable_value(
                                    &mut ch.hardware_input_id,
                                    dev.id.clone(),
                                    format!("{} ({} Hz)", dev.label, dev.sample_rate),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                        }
                    });
            });

            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                // Input & Dynamics Knobs Column
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "PREAMP", &mut ch.gain_db, -24.0, 48.0, 0.0, "dB", ACCENT_CYAN, 48.0, locked) {
                            dirty = true;
                        }
                        if rotary_knob(ui, "HPF", &mut ch.hpf_hz, 20.0, 400.0, 80.0, "Hz", ACCENT_AMBER, 48.0, locked) {
                            dirty = true;
                        }
                        if rotary_knob(ui, "PAN", &mut ch.pan, -1.0, 1.0, 0.0, "", ACCENT_SKY, 48.0, locked) {
                            dirty = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if rotary_knob(ui, "HIGH", &mut ch.eq_high_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 48.0, locked) {
                            dirty = true;
                        }
                        if rotary_knob(ui, "MID", &mut ch.eq_mid_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 48.0, locked) {
                            dirty = true;
                        }
                        if rotary_knob(ui, "MID HZ", &mut ch.eq_mid_freq_hz, 200.0, 6000.0, 1200.0, "Hz", ACCENT_AMBER, 48.0, locked) {
                            dirty = true;
                        }
                        if rotary_knob(ui, "LOW", &mut ch.eq_low_db, -15.0, 15.0, 0.0, "dB", ACCENT_EMERALD, 48.0, locked) {
                            dirty = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if console_button(
                            ui,
                            if ch.comp_enabled { "COMP ON" } else { "COMP OFF" },
                            ch.comp_enabled,
                            ACCENT_FUCHSIA,
                            locked,
                        )
                        .clicked()
                        {
                            ch.comp_enabled = !ch.comp_enabled;
                            dirty = true;
                        }
                        if rotary_knob(
                            ui,
                            "COMP THR",
                            &mut ch.comp_threshold_db,
                            -48.0,
                            0.0,
                            -18.0,
                            "dB",
                            ACCENT_FUCHSIA,
                            46.0,
                            locked || !ch.comp_enabled,
                        ) {
                            dirty = true;
                        }
                        if rotary_knob(
                            ui,
                            "RATIO",
                            &mut ch.comp_ratio,
                            1.0,
                            12.0,
                            3.0,
                            ":1",
                            ACCENT_FUCHSIA,
                            46.0,
                            locked || !ch.comp_enabled,
                        ) {
                            dirty = true;
                        }
                    });
                });

                ui.add_space(12.0);
                // Channel Fader + Active/Mute + Meter
                ui.vertical_centered(|ui| {
                    if console_button(
                        ui,
                        if ch.mute { "MUTED" } else { "ACTIVE" },
                        !ch.mute,
                        if ch.mute { ACCENT_ROSE } else { ACCENT_EMERALD },
                        locked,
                    )
                    .clicked()
                    {
                        ch.mute = !ch.mute;
                        dirty = true;
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        segmented_led_meter(
                            ui,
                            if engine_running && !ch.mute { ch_rms } else { -96.0 },
                            if engine_running && !ch.mute { ch_peak } else { -96.0 },
                            180.0,
                            12.0,
                            20,
                        );
                        if vertical_fader(ui, &mut ch.fader_db, -60.0, 12.0, 180.0, ACCENT_EMERALD, locked) {
                            dirty = true;
                        }
                    });
                    ui.label(
                        RichText::new(format!("{:+.1} dB", ch.fader_db))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_EMERALD),
                    );
                });

                ui.add_space(10.0);
                // Master Output Meter Column
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("MAIN").monospace().size(10.0).strong().color(ACCENT_CYAN));
                    ui.horizontal(|ui| {
                        segmented_led_meter(
                            ui,
                            if engine_running { meters.post_l_rms_db } else { -96.0 },
                            if engine_running { meters.post_l_peak_db } else { -96.0 },
                            180.0,
                            12.0,
                            20,
                        );
                        segmented_led_meter(
                            ui,
                            if engine_running { meters.post_r_rms_db } else { -96.0 },
                            if engine_running { meters.post_r_peak_db } else { -96.0 },
                            180.0,
                            12.0,
                            20,
                        );
                    });
                    ui.label(
                        RichText::new(if engine_running {
                            format!("{:.1} dB", meters.post_rms_db)
                        } else {
                            "STBY".into()
                        })
                        .monospace()
                        .size(10.0)
                        .color(if engine_running { ACCENT_EMERALD } else { TEXT_MUTED }),
                    );
                });
            });
        });

        // RIGHT COLUMN: Per-Channel 12-Pedal FX Insert Bay
        rack_card(&mut cols[1], ACCENT_FUCHSIA, |ui| {
            let ch = &mut state.channels[ch_idx];
            let engaged_count = ch.fx_slots.values().filter(|s| s.engaged).count();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "FX INSERTS BAY · PEDALBOARD ({}/12)",
                        engaged_count
                    ))
                    .monospace()
                    .size(11.5)
                    .strong()
                    .color(Color32::WHITE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(
                        ui,
                        if ch.fx_enabled { "RACK ON" } else { "BYPASS" },
                        ch.fx_enabled,
                        ACCENT_EMERALD,
                        locked,
                    )
                    .clicked()
                    {
                        ch.fx_enabled = !ch.fx_enabled;
                        dirty = true;
                    }
                });
            });
            ui.add_space(6.0);

            // 4x3 Pedal Grid
            let labels = [
                ("noiseGate", "GATE"),
                ("wah", "WAH"),
                ("octaver", "OCT"),
                ("compressor", "COMP"),
                ("overdrive", "OD"),
                ("distortion", "DIST"),
                ("phaser", "PHASE"),
                ("chorus", "CHORUS"),
                ("flanger", "FLANGE"),
                ("tremolo", "TREM"),
                ("delay", "DELAY"),
                ("reverb", "VERB"),
            ];
            for row in labels.chunks(4) {
                ui.horizontal(|ui| {
                    for &(id, short) in row {
                        let engaged = ch.fx_slots.get(id).map(|s| s.engaged).unwrap_or(false);
                        let is_selected = sel.active_fx_slot == id;
                        let col = if engaged {
                            ACCENT_EMERALD
                        } else if is_selected {
                            ACCENT_CYAN
                        } else {
                            TEXT_MUTED
                        };
                        let resp = console_button(
                            ui,
                            &format!("{} {}", if engaged { "●" } else { "○" }, short),
                            engaged || is_selected,
                            col,
                            false,
                        );
                        if resp.clicked() {
                            sel.active_fx_slot = id.to_string();
                        }
                        if resp.double_clicked() && !locked {
                            if let Some(slot) = ch.fx_slots.get_mut(id) {
                                slot.engaged = !slot.engaged;
                                if slot.engaged {
                                    ch.fx_enabled = true;
                                }
                                dirty = true;
                            }
                        }
                    }
                });
                ui.add_space(3.0);
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);

            // Selected Pedal Editor
            let slot_id = if FX_SLOT_IDS.contains(&sel.active_fx_slot.as_str()) {
                sel.active_fx_slot.clone()
            } else {
                "compressor".to_string()
            };
            if let Some(slot) = ch.fx_slots.get_mut(&slot_id) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("PEDAL: {}", slot_id.to_uppercase()))
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(ACCENT_CYAN),
                    );
                    if console_button(
                        ui,
                        if slot.engaged { "ENGAGED" } else { "OFF" },
                        slot.engaged,
                        ACCENT_EMERALD,
                        locked,
                    )
                    .clicked()
                    {
                        slot.engaged = !slot.engaged;
                        if slot.engaged {
                            ch.fx_enabled = true;
                        }
                        dirty = true;
                    }
                });
                ui.add_space(6.0);
                let keys: Vec<String> = slot.params.keys().cloned().collect();
                ui.horizontal_wrapped(|ui| {
                    for k in keys {
                        if let Some(val) = slot.params.get_mut(&k) {
                            let (lo, hi, unit) = fx_param_range(&slot_id, &k);
                            if rotary_knob(
                                ui,
                                &k.to_uppercase(),
                                val,
                                lo,
                                hi,
                                *val,
                                unit,
                                ACCENT_CYAN,
                                46.0,
                                locked || !slot.engaged,
                            ) {
                                dirty = true;
                            }
                        }
                    }
                });
            }
        });
    });

    dirty
}

fn fx_param_range(slot: &str, param: &str) -> (f64, f64, &'static str) {
    match (slot, param) {
        (_, "threshold") => (-70.0, 0.0, "dB"),
        (_, "ratio") => (1.0, 20.0, ":1"),
        (_, "attack") => (0.5, 100.0, "ms"),
        (_, "release") => (20.0, 1000.0, "ms"),
        (_, "range") => (-80.0, 0.0, "dB"),
        (_, "makeup") => (0.0, 24.0, "dB"),
        (_, "drive") => (1.0, 30.0, ""),
        (_, "bpm") => (20.0, 240.0, "BPM"),
        (_, "delayMs") => (2.0, 60.0, "ms"),
        (_, "predelay") => (0.0, 150.0, "ms"),
        (_, "decay") => (0.2, 8.0, "s"),
        (_, "frequency") => (250.0, 4000.0, "Hz"),
        (_, "lowCut") => (60.0, 400.0, "Hz"),
        (_, "highCut") => (1000.0, 16000.0, "Hz"),
        ("overdrive" | "distortion", "tone") => (0.0, 1.0, ""),
        (_, "tone") => (400.0, 12000.0, "Hz"),
        (_, "rate") => (0.1, 12.0, "Hz"),
        (_, "q") => (0.5, 12.0, ""),
        (_, "mode") => (0.0, 2.0, ""),
        (_, "subdivision" | "type") => (0.0, 3.0, ""),
        (_, "waveform") => (0.0, 2.0, ""),
        _ => (0.0, 1.0, ""),
    }
}

// ===========================================================================
// STAGE 2: MAIN DSP PROCESSING (Clarity Kitchen + Trim/Delay + Dynamics + RTA)
// ===========================================================================

pub fn render_stage_dsp(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &UiSelection,
    telemetry: &SignalTelemetry,
    spectrum: &SpectrumData,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    // 1. HKM CLARITY KITCHEN (64-Bit Studio Enhancer)
    rack_card(ui, ACCENT_CYAN, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("HKM CLARITY KITCHEN · 64-BIT STUDIO ENHANCER")
                    .monospace()
                    .size(12.0)
                    .strong()
                    .color(ACCENT_CYAN),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if console_button(
                    ui,
                    if state.clarity.enabled { "CLARITY ON" } else { "BYPASSED" },
                    state.clarity.enabled,
                    ACCENT_EMERALD,
                    locked,
                )
                .clicked()
                {
                    state.clarity.enabled = !state.clarity.enabled;
                    dirty = true;
                }
                if console_button(
                    ui,
                    if state.clarity.auto_loudness_match { "LOUDNESS MATCH" } else { "MATCH OFF" },
                    state.clarity.auto_loudness_match,
                    ACCENT_SKY,
                    locked || !state.clarity.enabled,
                )
                .clicked()
                {
                    state.clarity.auto_loudness_match = !state.clarity.auto_loudness_match;
                    dirty = true;
                }
                if console_button(
                    ui,
                    if state.clarity.small_speaker_guard { "PC GUARD ON" } else { "PC GUARD OFF" },
                    state.clarity.small_speaker_guard,
                    ACCENT_AMBER,
                    locked || !state.clarity.enabled,
                )
                .clicked()
                {
                    state.clarity.small_speaker_guard = !state.clarity.small_speaker_guard;
                    dirty = true;
                }
            });
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let presets = [
                ("reference-pure", "Reference Pure"),
                ("studio-clarity", "Studio Clarity"),
                ("pc-speaker-pro", "PC Speaker Pro"),
                ("broadcast-voice", "Broadcast Voice"),
                ("live-worship", "Live Worship"),
            ];
            for (pid, label) in presets {
                let active = state.clarity.profile == pid;
                if console_button(ui, label, active, ACCENT_CYAN, locked).clicked() {
                    state.clarity = ClarityModel::preset(pid);
                    if pid != "reference-pure" {
                        state.dsp_bypassed = false;
                    }
                    dirty = true;
                }
            }
        });

        ui.add_space(6.0);
        let c_dis = locked || !state.clarity.enabled;
        ui.horizontal_wrapped(|ui| {
            if rotary_knob(ui, "DE-MUD", &mut state.clarity.de_mud_pct, 0.0, 100.0, 45.0, "%", ACCENT_CYAN, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
            if rotary_knob(ui, "FOCUS", &mut state.clarity.focus_pct, 0.0, 100.0, 38.0, "%", ACCENT_SKY, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
            if rotary_knob(ui, "AIR & SILK", &mut state.clarity.air_silk_pct, 0.0, 100.0, 35.0, "%", ACCENT_EMERALD, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
            if rotary_knob(ui, "DEEP BASS", &mut state.clarity.deep_bass_pct, 0.0, 100.0, 30.0, "%", ACCENT_AMBER, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
            if rotary_knob(ui, "GLUE", &mut state.clarity.glue_pct, 0.0, 100.0, 35.0, "%", ACCENT_FUCHSIA, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
            if rotary_knob(ui, "SPACE", &mut state.clarity.space_pct, 0.0, 100.0, 35.0, "%", ACCENT_EMERALD, 50.0, c_dis) {
                state.clarity.profile = "custom".into();
                dirty = true;
            }
        });
    });

    ui.add_space(6.0);

    // 2. THREE-COLUMN HARDWARE MODULES: Bus Trim/Delay/Imaging | Gate/Hum | De-Esser/Feedback
    ui.columns(3, |cols| {
        rack_card(&mut cols[0], ACCENT_SKY, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("1 · BUS TRIM, DELAY & IMAGING").monospace().size(10.5).strong().color(ACCENT_SKY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(ui, "Ø", state.polarity_inverted, ACCENT_AMBER, locked).clicked() {
                        state.polarity_inverted = !state.polarity_inverted;
                        dirty = true;
                    }
                    let is_mono = state.stereo_width <= 0.05;
                    if console_button(ui, if is_mono { "MONO" } else { "ST" }, is_mono, ACCENT_AMBER, locked).clicked() {
                        state.stereo_width = if is_mono { 1.0 } else { 0.0 };
                        dirty = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if rotary_knob(ui, "IN TRIM", &mut state.input_trim_db, -18.0, 18.0, 0.0, "dB", ACCENT_SKY, 48.0, locked) {
                    dirty = true;
                }
                if rotary_knob(ui, "WIDTH", &mut state.stereo_width, 0.0, 1.5, 1.0, "x", ACCENT_EMERALD, 48.0, locked) {
                    dirty = true;
                }
                if rotary_knob(ui, "BUS DELAY", &mut state.master_delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_CYAN, 48.0, locked) {
                    dirty = true;
                }
                if rotary_knob(ui, "BUS OUT", &mut state.master_output_gain_db, -24.0, 12.0, 0.0, "dB", ACCENT_SKY, 48.0, locked) {
                    dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("DELAY ms:").monospace().size(9.5).color(TEXT_MUTED));
                if ui
                    .add_enabled(
                        !locked,
                        egui::DragValue::new(&mut state.master_delay_ms)
                            .range(0.0..=2000.0)
                            .speed(1.0)
                            .suffix(" ms"),
                    )
                    .changed()
                {
                    dirty = true;
                }
                ui.label(
                    RichText::new(format!("≈ {:.1} m", state.master_delay_ms * 0.343))
                        .monospace()
                        .size(9.5)
                        .color(ACCENT_CYAN),
                );
            });
        });

        rack_card(&mut cols[1], ACCENT_CYAN, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("2 · BUS GATE & HUM CLEAN").monospace().size(10.5).strong().color(ACCENT_CYAN));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(
                        ui,
                        if state.gate_enabled { "GATE ON" } else { "OFF" },
                        state.gate_enabled,
                        ACCENT_EMERALD,
                        locked,
                    )
                    .clicked()
                    {
                        state.gate_enabled = !state.gate_enabled;
                        dirty = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if rotary_knob(ui, "THRESH", &mut state.gate_threshold_db, -80.0, -10.0, -50.0, "dB", ACCENT_SKY, 48.0, locked || !state.gate_enabled) {
                    dirty = true;
                }
                if rotary_knob(ui, "RANGE", &mut state.gate_range_db, -80.0, 0.0, -30.0, "dB", ACCENT_AMBER, 48.0, locked || !state.gate_enabled) {
                    dirty = true;
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("HUM NOTCH:").monospace().size(9.5).color(TEXT_MUTED));
                for h in ["off", "50hz", "60hz"] {
                    if console_button(ui, &h.to_uppercase(), state.mains_hum_notch == h, ACCENT_CYAN, locked).clicked() {
                        state.mains_hum_notch = h.to_string();
                        dirty = true;
                    }
                }
            });
        });

        rack_card(&mut cols[2], ACCENT_EMERALD, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("3 · DE-ESSER & FEEDBACK").monospace().size(10.5).strong().color(ACCENT_EMERALD));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(
                        ui,
                        if state.de_esser_enabled { "DE-ESS ON" } else { "OFF" },
                        state.de_esser_enabled,
                        ACCENT_EMERALD,
                        locked,
                    )
                    .clicked()
                    {
                        state.de_esser_enabled = !state.de_esser_enabled;
                        dirty = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if rotary_knob(ui, "DE-ESS HZ", &mut state.de_esser_hz, 3000.0, 10000.0, 6500.0, "Hz", ACCENT_EMERALD, 48.0, locked || !state.de_esser_enabled) {
                    dirty = true;
                }
                if rotary_knob(ui, "THRESH", &mut state.de_esser_threshold_db, -48.0, 0.0, -22.0, "dB", ACCENT_AMBER, 48.0, locked || !state.de_esser_enabled) {
                    dirty = true;
                }
            });
            ui.add_space(4.0);
            let fb_txt = if telemetry.feedback_risk.detected {
                format!("RINGING @ {:.0} Hz", telemetry.feedback_risk.frequency_hz.unwrap_or(0.0))
            } else {
                "Feedback Spectrum Clear".into()
            };
            ui.label(
                RichText::new(fb_txt)
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(if telemetry.feedback_risk.detected { ACCENT_ROSE } else { ACCENT_EMERALD }),
            );
        });
    });

    ui.add_space(6.0);

    // 3. MASTER COMPRESSOR + SAFETY TRUE-PEAK LIMITER + LIVE GPU RTA SPECTRUM
    ui.columns(2, |cols| {
        rack_card(&mut cols[0], ACCENT_FUCHSIA, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("4 · MASTER BUS COMPRESSOR").monospace().size(10.5).strong().color(ACCENT_FUCHSIA));
                ui.label(
                    RichText::new(format!("GR: -{:.1} dB", telemetry.gain_reduction_db.abs()))
                        .monospace()
                        .size(10.0)
                        .color(ACCENT_AMBER),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(ui, if state.comp_enabled { "COMP ON" } else { "BYPASS" }, state.comp_enabled, ACCENT_FUCHSIA, locked).clicked() {
                        state.comp_enabled = !state.comp_enabled;
                        dirty = true;
                    }
                });
            });
            ui.add_space(4.0);
            let cd = locked || !state.comp_enabled;
            ui.horizontal_wrapped(|ui| {
                if rotary_knob(ui, "THRESH", &mut state.comp_threshold_db, -48.0, 0.0, -18.0, "dB", ACCENT_FUCHSIA, 46.0, cd) { dirty = true; }
                if rotary_knob(ui, "RATIO", &mut state.comp_ratio, 1.0, 12.0, 2.5, ":1", ACCENT_FUCHSIA, 46.0, cd) { dirty = true; }
                if rotary_knob(ui, "ATTACK", &mut state.comp_attack_ms, 1.0, 120.0, 12.0, "ms", ACCENT_SKY, 46.0, cd) { dirty = true; }
                if rotary_knob(ui, "RELEASE", &mut state.comp_release_ms, 20.0, 800.0, 140.0, "ms", ACCENT_SKY, 46.0, cd) { dirty = true; }
                if rotary_knob(ui, "MAKEUP", &mut state.comp_makeup_db, -6.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 46.0, cd) { dirty = true; }
            });
        });

        rack_card(&mut cols[1], ACCENT_AMBER, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("5 · 4× TRUE-PEAK SAFETY LIMITER").monospace().size(10.5).strong().color(ACCENT_AMBER));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(ui, if state.limiter_enabled { "LIMITER ON" } else { "OFF" }, state.limiter_enabled, ACCENT_AMBER, locked).clicked() {
                        state.limiter_enabled = !state.limiter_enabled;
                        dirty = true;
                    }
                });
            });
            ui.add_space(4.0);
            let ld = locked || !state.limiter_enabled;
            ui.horizontal(|ui| {
                if rotary_knob(ui, "CEILING", &mut state.limiter_ceiling_db, -12.0, -0.2, -1.0, "dB", ACCENT_ROSE, 48.0, ld) { dirty = true; }
                if rotary_knob(ui, "RELEASE", &mut state.limiter_release_ms, 35.0, 500.0, 80.0, "ms", ACCENT_AMBER, 48.0, ld) { dirty = true; }
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("TRUE PEAK: {:.2} dBTP", telemetry.true_peak_dbtp)).monospace().size(10.0).color(ACCENT_AMBER));
                    ui.label(RichText::new(format!("LUFS (I):  {:.1} LUFS", telemetry.integrated_lufs)).monospace().size(10.0).color(ACCENT_CYAN));
                    ui.label(RichText::new(format!("SHORT-T:   {:.1} LUFS", telemetry.short_term_lufs)).monospace().size(10.0).color(ACCENT_EMERALD));
                });
            });
        });
    });

    ui.add_space(6.0);
    frequency_plot(
        ui,
        150.0,
        &spectrum.frequencies,
        &spectrum.post_db,
        None,
        ACCENT_CYAN,
        "LIVE 4096-PT FFT RTA SPECTRUM (POST MASTER BUS)",
    );

    dirty
}

// ===========================================================================
// STAGE 3: EQUALIZATION (5x 20-Band Per-Zone PEQ + 31-Band ISO Graphic EQ)
// ===========================================================================

pub fn render_stage_eq(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    spectrum: &SpectrumData,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    rack_card(ui, ACCENT_EMERALD, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("STAGE 3 · EQUALIZATION").monospace().size(11.5).strong().color(ACCENT_EMERALD));
            ui.separator();
            for (i, z) in state.zones.iter().enumerate() {
                if console_button(ui, &z.name, !sel.show_geq31 && sel.active_zone == i, ACCENT_EMERALD, false).clicked() {
                    sel.show_geq31 = false;
                    sel.active_zone = i;
                }
            }
            ui.separator();
            if console_button(ui, "31-BAND MASTER GEQ", sel.show_geq31, ACCENT_CYAN, false).clicked() {
                sel.show_geq31 = true;
            }
        });
    });

    ui.add_space(6.0);

    if sel.show_geq31 {
        rack_card(ui, ACCENT_CYAN, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("31-BAND ISO MASTER GRAPHIC EQ (±12 dB)").monospace().size(11.5).strong().color(ACCENT_CYAN));
                if console_button(ui, if state.geq31_enabled { "GEQ ON" } else { "BYPASS" }, state.geq31_enabled, ACCENT_EMERALD, locked).clicked() {
                    state.geq31_enabled = !state.geq31_enabled;
                    dirty = true;
                }
                if console_button(ui, "FLAT ALL", false, ACCENT_AMBER, locked).clicked() {
                    state.geq31_gains.fill(0.0);
                    dirty = true;
                }
            });
            ui.add_space(8.0);
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, &hz) in ISO_31_HZ.iter().enumerate() {
                        ui.vertical_centered(|ui| {
                            let lbl = if hz >= 1000.0 { format!("{:.1}k", hz / 1000.0) } else { format!("{:.0}", hz) };
                            ui.label(RichText::new(lbl).monospace().size(8.5).color(TEXT_MUTED));
                            if ui
                                .add_enabled(
                                    !locked && state.geq31_enabled,
                                    egui::Slider::new(&mut state.geq31_gains[i], -12.0..=12.0)
                                        .vertical()
                                        .show_value(false),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            ui.label(
                                RichText::new(format!("{:+.0}", state.geq31_gains[i]))
                                    .monospace()
                                    .size(8.5)
                                    .color(if state.geq31_gains[i].abs() > 0.1 { ACCENT_CYAN } else { TEXT_MUTED }),
                            );
                        });
                    }
                });
            });
        });
        return dirty;
    }

    if sel.active_zone >= state.zones.len() {
        sel.active_zone = 0;
    }
    let z = &mut state.zones[sel.active_zone];
    let curve = compute_eq_curve(&z.eq_bands, z.eq_enabled, 48_000.0);

    frequency_plot(
        ui,
        210.0,
        &spectrum.frequencies,
        &spectrum.post_db,
        Some(&curve),
        ACCENT_EMERALD,
        &format!("{} · 20-BAND 64-BIT SVF PARAMETRIC EQ RESPONSE", z.name.to_uppercase()),
    );

    ui.add_space(6.0);

    rack_card(ui, ACCENT_EMERALD, |ui| {
        ui.horizontal(|ui| {
            if console_button(ui, if z.eq_enabled { "ZONE EQ ON" } else { "BYPASSED" }, z.eq_enabled, ACCENT_EMERALD, locked).clicked() {
                z.eq_enabled = !z.eq_enabled;
                dirty = true;
            }
            if console_button(ui, "FLATTEN ZONE EQ", false, ACCENT_AMBER, locked).clicked() {
                for b in &mut z.eq_bands {
                    b.gain_db = 0.0;
                }
                dirty = true;
            }
        });
        ui.add_space(6.0);

        // Band selector buttons (1..20)
        ui.horizontal_wrapped(|ui| {
            for (i, b) in z.eq_bands.iter().enumerate() {
                let active_gain = b.gain_db.abs() >= 0.05;
                let lbl = if b.frequency >= 1000.0 {
                    format!("B{} {:.1}k", i + 1, b.frequency / 1000.0)
                } else {
                    format!("B{} {:.0}", i + 1, b.frequency)
                };
                let col = if sel.active_eq_band == i {
                    ACCENT_CYAN
                } else if active_gain {
                    ACCENT_EMERALD
                } else {
                    TEXT_MUTED
                };
                if console_button(ui, &lbl, sel.active_eq_band == i || active_gain, col, false).clicked() {
                    sel.active_eq_band = i;
                }
            }
        });

        ui.add_space(8.0);
        if sel.active_eq_band >= z.eq_bands.len() {
            sel.active_eq_band = 0;
        }
        let band = &mut z.eq_bands[sel.active_eq_band];
        ui.horizontal_wrapped(|ui| {
            if console_button(ui, if band.enabled { "BAND ON" } else { "OFF" }, band.enabled, ACCENT_EMERALD, locked).clicked() {
                band.enabled = !band.enabled;
                dirty = true;
            }
            for ft in ["peaking", "lowshelf", "highshelf", "highpass", "lowpass", "notch"] {
                if console_button(ui, &ft.to_uppercase(), band.filter_type == ft, ACCENT_SKY, locked).clicked() {
                    band.filter_type = ft.to_string();
                    dirty = true;
                }
            }
        });
        ui.add_space(6.0);
        let bd = locked || !z.eq_enabled || !band.enabled;
        ui.horizontal(|ui| {
            if rotary_knob(ui, "FREQ", &mut band.frequency, 20.0, 20000.0, 1000.0, "Hz", ACCENT_CYAN, 54.0, bd) { dirty = true; }
            if rotary_knob(ui, "GAIN", &mut band.gain_db, -18.0, 18.0, 0.0, "dB", ACCENT_EMERALD, 54.0, bd) { dirty = true; }
            if rotary_knob(ui, "Q FACTOR", &mut band.q, 0.2, 18.0, 2.2, "Q", ACCENT_AMBER, 54.0, bd) { dirty = true; }
        });
    });

    dirty
}

// ===========================================================================
// STAGE 4: CROSSOVER (5x Per-Zone LR24/LR12 HPF/LPF + 3-Way Bus Crossover)
// ===========================================================================

pub fn render_stage_crossover(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &mut UiSelection,
    spectrum: &SpectrumData,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    if sel.active_zone >= state.zones.len() {
        sel.active_zone = 0;
    }

    rack_card(ui, ACCENT_AMBER, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("STAGE 4 · CROSSOVER (LR24 / LR12)").monospace().size(11.5).strong().color(ACCENT_AMBER));
            ui.separator();
            for (i, z) in state.zones.iter().enumerate() {
                if console_button(ui, &z.name, sel.active_zone == i, ACCENT_AMBER, false).clicked() {
                    sel.active_zone = i;
                }
            }
        });
    });

    ui.add_space(6.0);
    let z = &mut state.zones[sel.active_zone];
    let curve = compute_xover_curve(
        z.xover_enabled,
        z.hpf_enabled,
        z.hpf_hz,
        z.hpf_lr24,
        z.lpf_enabled,
        z.lpf_hz,
        z.lpf_lr24,
    );
    frequency_plot(
        ui,
        190.0,
        &spectrum.frequencies,
        &spectrum.post_db,
        Some(&curve),
        ACCENT_AMBER,
        &format!("{} · LINKWITZ-RILEY CROSSOVER RESPONSE", z.name.to_uppercase()),
    );

    ui.add_space(6.0);
    ui.columns(2, |cols| {
        rack_card(&mut cols[0], ACCENT_AMBER, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("ZONE: {}", z.name.to_uppercase())).monospace().size(11.0).strong().color(ACCENT_AMBER));
                if console_button(ui, if z.xover_enabled { "XOVER ON" } else { "BYPASS" }, z.xover_enabled, ACCENT_EMERALD, locked).clicked() {
                    z.xover_enabled = !z.xover_enabled;
                    dirty = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if console_button(ui, if z.hpf_enabled { "HPF ON" } else { "HPF OFF" }, z.hpf_enabled, ACCENT_CYAN, locked || !z.xover_enabled).clicked() {
                    z.hpf_enabled = !z.hpf_enabled;
                    dirty = true;
                }
                if rotary_knob(ui, "HPF HZ", &mut z.hpf_hz, 20.0, 12000.0, 80.0, "Hz", ACCENT_CYAN, 50.0, locked || !z.xover_enabled || !z.hpf_enabled) {
                    dirty = true;
                }
                if console_button(ui, if z.hpf_lr24 { "LR24" } else { "LR12" }, z.hpf_lr24, ACCENT_AMBER, locked || !z.xover_enabled).clicked() {
                    z.hpf_lr24 = !z.hpf_lr24;
                    dirty = true;
                }
                ui.separator();
                if console_button(ui, if z.lpf_enabled { "LPF ON" } else { "LPF OFF" }, z.lpf_enabled, ACCENT_FUCHSIA, locked || !z.xover_enabled).clicked() {
                    z.lpf_enabled = !z.lpf_enabled;
                    dirty = true;
                }
                if rotary_knob(ui, "LPF HZ", &mut z.lpf_hz, 40.0, 20000.0, 20000.0, "Hz", ACCENT_FUCHSIA, 50.0, locked || !z.xover_enabled || !z.lpf_enabled) {
                    dirty = true;
                }
                if console_button(ui, if z.lpf_lr24 { "LR24" } else { "LR12" }, z.lpf_lr24, ACCENT_AMBER, locked || !z.xover_enabled).clicked() {
                    z.lpf_lr24 = !z.lpf_lr24;
                    dirty = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if console_button(ui, "Full-Range", false, ACCENT_SKY, locked).clicked() {
                    z.xover_enabled = false;
                    dirty = true;
                }
                if console_button(ui, "Subwoofer 30–90 Hz", false, ACCENT_AMBER, locked).clicked() {
                    z.xover_enabled = true;
                    z.hpf_enabled = true;
                    z.hpf_hz = 30.0;
                    z.lpf_enabled = true;
                    z.lpf_hz = 90.0;
                    dirty = true;
                }
                if console_button(ui, "Main Tops HPF 85 Hz", false, ACCENT_EMERALD, locked).clicked() {
                    z.xover_enabled = true;
                    z.hpf_enabled = true;
                    z.hpf_hz = 85.0;
                    z.lpf_enabled = false;
                    dirty = true;
                }
                if console_button(ui, "Fill/Delay HPF 100 Hz", false, ACCENT_CYAN, locked).clicked() {
                    z.xover_enabled = true;
                    z.hpf_enabled = true;
                    z.hpf_hz = 100.0;
                    z.lpf_enabled = false;
                    dirty = true;
                }
            });
        });

        // Master 3-Way Bus Crossover + Super Bass
        rack_card(&mut cols[1], ACCENT_CYAN, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("MASTER 3-WAY LR24 CROSSOVER & SUPER BASS").monospace().size(10.5).strong().color(ACCENT_CYAN));
                if console_button(ui, if state.bus_xover_enabled { "3-WAY ON" } else { "BYPASS" }, state.bus_xover_enabled, ACCENT_EMERALD, locked).clicked() {
                    state.bus_xover_enabled = !state.bus_xover_enabled;
                    dirty = true;
                }
            });
            ui.add_space(4.0);
            let xd = locked || !state.bus_xover_enabled;
            ui.horizontal_wrapped(|ui| {
                if rotary_knob(ui, "SUB/MID", &mut state.bus_xover_sub_mid_hz, 40.0, 250.0, 85.0, "Hz", ACCENT_AMBER, 46.0, xd) { dirty = true; }
                if rotary_knob(ui, "MID/HI", &mut state.bus_xover_mid_high_hz, 800.0, 8000.0, 2500.0, "Hz", ACCENT_CYAN, 46.0, xd) { dirty = true; }
                if rotary_knob(ui, "SUB GAIN", &mut state.bus_xover_sub_gain_db, -24.0, 12.0, 0.0, "dB", ACCENT_AMBER, 46.0, xd) { dirty = true; }
                if rotary_knob(ui, "MID GAIN", &mut state.bus_xover_mid_gain_db, -24.0, 12.0, 0.0, "dB", ACCENT_EMERALD, 46.0, xd) { dirty = true; }
                if rotary_knob(ui, "HI GAIN", &mut state.bus_xover_high_gain_db, -24.0, 12.0, 0.0, "dB", ACCENT_SKY, 46.0, xd) { dirty = true; }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if console_button(ui, if state.super_bass_enabled { "SUPER BASS ON" } else { "SUPER BASS OFF" }, state.super_bass_enabled, ACCENT_AMBER, xd).clicked() {
                    state.super_bass_enabled = !state.super_bass_enabled;
                    dirty = true;
                }
                if rotary_knob(ui, "SUB BOOST", &mut state.super_bass_boost_db, 0.0, 12.0, 0.0, "dB", ACCENT_AMBER, 44.0, xd || !state.super_bass_enabled) {
                    dirty = true;
                }
            });
        });
    });

    dirty
}

// ===========================================================================
// STAGE 5: AMPLIFICATION (Output Drive · Peak Limiter · 0–2,000 ms Delay)
// ===========================================================================

pub fn render_stage_amp(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &UiSelection,
    meters: &FastMeters,
    engine_running: bool,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    egui::ScrollArea::vertical().show(ui, |ui| {
        for (idx, z) in state.zones.iter_mut().enumerate() {
            let rm = meters.rail_telemetry.get(&z.id);
            let rms = rm.map(|r| r.rms_db).unwrap_or(-96.0);
            let peak = rm.map(|r| r.peak_db).unwrap_or(-96.0);
            let gr = rm.map(|r| r.limiter_reduction_db).unwrap_or(0.0);

            rack_card(ui, ACCENT_FUCHSIA, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Zone Identity + Protection Buttons
                    ui.vertical(|ui| {
                        ui.set_min_width(180.0);
                        ui.label(
                            RichText::new(format!("AMP {} · {}", idx + 1, z.name.to_uppercase()))
                                .monospace()
                                .size(11.5)
                                .strong()
                                .color(Color32::WHITE),
                        );
                        ui.label(
                            RichText::new(format!("ROLE: {}", z.role.to_uppercase()))
                                .monospace()
                                .size(9.5)
                                .color(ACCENT_FUCHSIA),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if console_button(ui, if z.mute { "MUTED" } else { "MUTE" }, z.mute, ACCENT_ROSE, locked).clicked() {
                                z.mute = !z.mute;
                                dirty = true;
                            }
                            if console_button(ui, if z.standby { "STBY" } else { "LIVE" }, !z.standby, ACCENT_EMERALD, locked).clicked() {
                                z.standby = !z.standby;
                                dirty = true;
                            }
                            if console_button(ui, "Ø POL", z.polarity_inverted, ACCENT_AMBER, locked).clicked() {
                                z.polarity_inverted = !z.polarity_inverted;
                                dirty = true;
                            }
                        });
                    });

                    ui.separator();

                    // Amp Gain + Peak Limiter + 0..2000 ms Intentional Alignment Delay
                    if rotary_knob(ui, "AMP GAIN", &mut z.level_db, -48.0, 12.0, 0.0, "dB", ACCENT_FUCHSIA, 52.0, locked) {
                        dirty = true;
                    }
                    ui.vertical_centered(|ui| {
                        if rotary_knob(
                            ui,
                            "LIMITER",
                            &mut z.limiter_ceiling_db,
                            -24.0,
                            -0.2,
                            -1.0,
                            "dBFS",
                            ACCENT_ROSE,
                            52.0,
                            locked || !z.limiter_enabled,
                        ) {
                            dirty = true;
                        }
                        if console_button(ui, if z.limiter_enabled { "PROTECT ON" } else { "BYPASS" }, z.limiter_enabled, ACCENT_AMBER, locked).clicked() {
                            z.limiter_enabled = !z.limiter_enabled;
                            dirty = true;
                        }
                    });
                    ui.vertical_centered(|ui| {
                        if rotary_knob(ui, "DELAY", &mut z.delay_ms, 0.0, 2000.0, 0.0, "ms", ACCENT_SKY, 52.0, locked) {
                            dirty = true;
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !locked,
                                    egui::DragValue::new(&mut z.delay_ms)
                                        .range(0.0..=2000.0)
                                        .speed(1.0)
                                        .suffix(" ms"),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            ui.label(
                                RichText::new(format!("≈ {:.1} m", z.delay_ms * 0.343))
                                    .monospace()
                                    .size(9.5)
                                    .color(ACCENT_SKY),
                            );
                        });
                    });

                    ui.separator();

                    // Live Output LED Meters + GR
                    ui.horizontal(|ui| {
                        let active = engine_running && !z.mute && !z.standby;
                        segmented_led_meter(ui, if active { rms } else { -96.0 }, if active { peak } else { -96.0 }, 74.0, 11.0, 14);
                        segmented_led_meter(ui, if active { rms } else { -96.0 }, if active { peak } else { -96.0 }, 74.0, 11.0, 14);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("RMS:  {:.1} dB", rms)).monospace().size(9.5).color(ACCENT_EMERALD));
                            ui.label(RichText::new(format!("PEAK: {:.1} dB", peak)).monospace().size(9.5).color(ACCENT_CYAN));
                            ui.label(RichText::new(format!("LIM:  {:.1} dB", gr)).monospace().size(9.5).color(ACCENT_AMBER));
                        });
                    });
                });
            });
            ui.add_space(5.0);
        }
    });

    dirty
}

// ===========================================================================
// STAGE 6: SPEAKERS & HARDWARE I/O (Endpoint Patching + Zero-Heat Diagnostics)
// ===========================================================================

#[allow(clippy::too_many_arguments)]
pub fn render_stage_speakers(
    ui: &mut Ui,
    state: &mut ConsoleState,
    sel: &UiSelection,
    devices: &[EngineDeviceInfo],
    diag: &CallbackStats,
    ram_mb: f32,
    on_rescan: &mut bool,
    on_save_session: &mut bool,
) -> bool {
    let mut dirty = false;
    let locked = sel.locked;

    ui.columns(2, |cols| {
        // Left: Hardware Endpoint Routing & Driver Selection
        rack_card(&mut cols[0], ACCENT_SKY, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("STAGE 6 · SPEAKERS & HARDWARE PATCHBAY").monospace().size(11.5).strong().color(ACCENT_SKY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if console_button(ui, "RESCAN DEVICES", false, ACCENT_CYAN, false).clicked() {
                        *on_rescan = true;
                    }
                });
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("PRIMARY OUTPUT:").monospace().size(10.0).color(TEXT_MUTED));
                let cur_name = if state.output_endpoint_id == "default" || state.output_endpoint_id.is_empty() {
                    "System Default Speaker (Auto)".to_string()
                } else {
                    devices
                        .iter()
                        .find(|d| d.id == state.output_endpoint_id)
                        .map(|d| d.label.clone())
                        .unwrap_or_else(|| state.output_endpoint_id.clone())
                };
                egui::ComboBox::from_id_salt("primary_out_device")
                    .selected_text(RichText::new(cur_name).monospace().size(10.5))
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut state.output_endpoint_id,
                                "default".to_string(),
                                "System Default Speaker (WASAPI Shared)",
                            )
                            .changed()
                        {
                            dirty = true;
                        }
                        for dev in devices.iter().filter(|d| d.direction == "render") {
                            let tag = if dev.id.starts_with("asio:") { "[ASIO] " } else { "" };
                            if ui
                                .selectable_value(
                                    &mut state.output_endpoint_id,
                                    dev.id.clone(),
                                    format!("{}{} ({}ch {}Hz)", tag, dev.label, dev.channels, dev.sample_rate),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                        }
                    });
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if console_button(
                    ui,
                    if state.exclusive_mode { "WASAPI EXCLUSIVE" } else { "WASAPI SHARED" },
                    state.exclusive_mode,
                    ACCENT_AMBER,
                    locked,
                )
                .clicked()
                {
                    state.exclusive_mode = !state.exclusive_mode;
                    dirty = true;
                }
                if console_button(
                    ui,
                    if state.isolation_enabled { "DESKTOP ISOLATION ON" } else { "ISOLATION OFF" },
                    state.isolation_enabled,
                    ACCENT_EMERALD,
                    locked,
                )
                .clicked()
                {
                    state.isolation_enabled = !state.isolation_enabled;
                    dirty = true;
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.label(RichText::new("PER-ZONE AUX ENDPOINT ROUTING:").monospace().size(10.0).color(ACCENT_SKY));
            ui.add_space(4.0);
            for (idx, z) in state.zones.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}. {:<18}", idx + 1, z.name)).monospace().size(10.0).color(Color32::WHITE));
                    let lbl = if z.hardware_output_id.is_empty() {
                        if idx == 0 { "Primary Output".into() } else { "Virtual / Meter Only".into() }
                    } else if z.hardware_output_id == "default" {
                        "System Default Speaker".into()
                    } else {
                        devices
                            .iter()
                            .find(|d| d.id == z.hardware_output_id)
                            .map(|d| d.label.clone())
                            .unwrap_or_else(|| z.hardware_output_id.clone())
                    };
                    egui::ComboBox::from_id_salt(("zone_out", idx))
                        .selected_text(RichText::new(lbl).monospace().size(9.5))
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_value(&mut z.hardware_output_id, String::new(), "Primary / Virtual").changed() {
                                dirty = true;
                            }
                            for dev in devices.iter().filter(|d| d.direction == "render" && !d.id.starts_with("asio:")) {
                                if ui.selectable_value(&mut z.hardware_output_id, dev.id.clone(), &dev.label).changed() {
                                    dirty = true;
                                }
                            }
                        });
                });
            }
        });

        // Right: Live Engine Telemetry, Zero-Heat Resource Monitor & Persistence
        rack_card(&mut cols[1], ACCENT_EMERALD, |ui| {
            ui.label(RichText::new("ULTRA-LEAN PURE NATIVE ENGINE DIAGNOSTICS").monospace().size(11.5).strong().color(ACCENT_EMERALD));
            ui.add_space(6.0);
            egui::Grid::new("diag_grid").striped(true).spacing([14.0, 5.0]).show(ui, |ui| {
                ui.label(RichText::new("Architecture").monospace().color(TEXT_MUTED));
                ui.label(RichText::new("v2.0 Pure Rust GPU (Zero WebView2 / Zero Server)").monospace().strong().color(ACCENT_EMERALD));
                ui.end_row();

                ui.label(RichText::new("Process RAM").monospace().color(TEXT_MUTED));
                ui.label(RichText::new(format!("{:.1} MB Working Set", ram_mb)).monospace().strong().color(ACCENT_CYAN));
                ui.end_row();

                ui.label(RichText::new("DSP Callback Avg").monospace().color(TEXT_MUTED));
                ui.label(RichText::new(format!("{} µs / {} µs ({:.1}% load)", diag.avg_exec_us, diag.deadline_us, diag.cpu_load_pct)).monospace().strong().color(ACCENT_EMERALD));
                ui.end_row();

                ui.label(RichText::new("DSP Callback Peak").monospace().color(TEXT_MUTED));
                ui.label(RichText::new(format!("{} µs (Deadline misses: {})", diag.max_exec_us, diag.deadline_misses)).monospace().color(Color32::WHITE));
                ui.end_row();

                ui.label(RichText::new("Callbacks / Frames").monospace().color(TEXT_MUTED));
                ui.label(RichText::new(format!("{} callbacks | {} frames", diag.total_callbacks, diag.total_frames)).monospace().color(Color32::WHITE));
                ui.end_row();

                ui.label(RichText::new("Clipped Samples").monospace().color(TEXT_MUTED));
                ui.label(RichText::new(format!("{}", diag.clip_samples)).monospace().color(if diag.clip_samples == 0 { ACCENT_EMERALD } else { ACCENT_ROSE }));
                ui.end_row();

                ui.label(RichText::new("Win11 Hardening").monospace().color(TEXT_MUTED));
                ui.label(RichText::new("HIGH_PRIORITY + EcoQoS OFF + MMCSS Pro Audio").monospace().color(ACCENT_SKY));
                ui.end_row();
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if console_button(ui, "SAVE SESSION NOW", false, ACCENT_EMERALD, false).clicked() {
                    *on_save_session = true;
                }
                if console_button(ui, "RESET CLEAN UNITY", false, ACCENT_AMBER, locked).clicked() {
                    state.reset_clean_unity();
                    dirty = true;
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("Session file: {}", ConsoleState::session_path().display()))
                    .monospace()
                    .size(9.0)
                    .color(TEXT_MUTED),
            );
        });
    });

    dirty
}
