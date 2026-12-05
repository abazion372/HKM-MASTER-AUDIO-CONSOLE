//! `Overview` — HKM Broadcast Broadcast Console Overview & Upstand Meter Bridge.
//!
//! Zero `ScrollArea`, strict `console_panel` / `console_well` layout, 100% real stereo L/R
//! and per-channel telemetry with live acoustic protection tallies.

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::params::CallbackStats;
use crate::engine::FastMeters;
use crate::state::{ConsoleState, ConsoleTab};
use crate::theme::*;
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui, Vec2};

/// Live sparkline, peak-hold, and loudness trend state owned by the console app.
pub struct OverviewHistory {
    pub dsp_load: [f32; 24],
    pub latency: [f32; 24],
    pub signal: [f32; 24],
    pub memory: [f32; 24],
    pub spec_bars_db: [f32; 31],
    pub spec_peaks_db: [f32; 31],
    pub peak_l_hold_db: f32,
    pub peak_r_hold_db: f32,
    pub gr_hold_db: f32,
    pub lufs_history: [f32; 48],
}

impl Default for OverviewHistory {
    fn default() -> Self {
        OverviewHistory {
            dsp_load: [0.12; 24],
            latency: [0.10; 24],
            signal: [0.08; 24],
            memory: [0.20; 24],
            spec_bars_db: [-72.0; 31],
            spec_peaks_db: [-72.0; 31],
            peak_l_hold_db: -60.0,
            peak_r_hold_db: -60.0,
            gr_hold_db: 0.0,
            lufs_history: [-48.0; 48],
        }
    }
}

impl OverviewHistory {
    #[allow(clippy::too_many_arguments)]
    pub fn push_telemetry(
        &mut self,
        dsp_pct: f32,
        latency_ms: f32,
        rms_db: f32,
        ram_mb: f32,
        post_l_peak_db: f32,
        post_r_peak_db: f32,
        gr_db: f32,
        short_lufs: f32,
    ) {
        self.dsp_load.rotate_left(1);
        self.dsp_load[23] = (dsp_pct / 50.0).clamp(0.06, 0.95);

        self.latency.rotate_left(1);
        self.latency[23] = (0.10 + latency_ms / 30.0).clamp(0.08, 0.92);

        self.signal.rotate_left(1);
        self.signal[23] = ((rms_db + 60.0) / 60.0).clamp(0.08, 0.95);

        self.memory.rotate_left(1);
        self.memory[23] = (ram_mb / 256.0).clamp(0.12, 0.88);

        if post_l_peak_db >= self.peak_l_hold_db {
            self.peak_l_hold_db = post_l_peak_db;
        } else {
            self.peak_l_hold_db = (self.peak_l_hold_db - 0.55).max(-60.0);
        }
        if post_r_peak_db >= self.peak_r_hold_db {
            self.peak_r_hold_db = post_r_peak_db;
        } else {
            self.peak_r_hold_db = (self.peak_r_hold_db - 0.55).max(-60.0);
        }

        let gr_mag = gr_db.abs();
        if gr_mag >= self.gr_hold_db {
            self.gr_hold_db = gr_mag;
        } else {
            self.gr_hold_db = (self.gr_hold_db - 0.35).max(0.0);
        }

        self.lufs_history.rotate_left(1);
        self.lufs_history[47] = if short_lufs > -70.0 {
            short_lufs.clamp(-48.0, 0.0)
        } else {
            -48.0
        };
    }

    pub fn update_spectrum_bars(&mut self, freqs: &[f32], post_db: &[f32], running: bool) {
        const BANDS: [f32; 31] = [
            20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0,
            400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0,
            5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 19500.0,
        ];
        if !running || freqs.len() != post_db.len() || freqs.len() < 8 {
            for i in 0..31 {
                self.spec_bars_db[i] = (self.spec_bars_db[i] - 3.5).max(-72.0);
                self.spec_peaks_db[i] = (self.spec_peaks_db[i] - 1.5).max(-72.0);
            }
            return;
        }
        for (bi, &center) in BANDS.iter().enumerate() {
            let lo = center * 0.88;
            let hi = center * 1.14;
            let mut max_v = -96.0_f32;
            for (&f, &db) in freqs.iter().zip(post_db.iter()) {
                if f >= lo && f <= hi && db > max_v {
                    max_v = db;
                }
            }
            let target = max_v.clamp(-72.0, 0.0);
            if target >= self.spec_bars_db[bi] {
                self.spec_bars_db[bi] = self.spec_bars_db[bi] * 0.35 + target * 0.65;
            } else {
                self.spec_bars_db[bi] = (self.spec_bars_db[bi] - 2.4).max(target);
            }
            if self.spec_bars_db[bi] >= self.spec_peaks_db[bi] {
                self.spec_peaks_db[bi] = self.spec_bars_db[bi];
            } else {
                self.spec_peaks_db[bi] = (self.spec_peaks_db[bi] - 0.55).max(self.spec_bars_db[bi]);
            }
        }
    }
}

pub struct OverviewActions {
    pub changed: bool,
    pub save_now: bool,
    pub reset_unity: bool,
    pub navigate_to: Option<ConsoleTab>,
    pub open_channel: Option<usize>,
    pub open_calibration: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn render_overview_dashboard(
    ui: &mut Ui,
    state: &mut ConsoleState,
    locked: bool,
    meters: &FastMeters,
    telemetry: &SignalTelemetry,
    diag: &CallbackStats,
    hist: &OverviewHistory,
    ram_mb: f32,
    engine_running: bool,
    render_mode: &str,
    sample_rate: u32,
    engine_dsp_ms: f32,
) -> OverviewActions {
    let mut act = OverviewActions {
        changed: false,
        save_now: false,
        reset_unity: false,
        navigate_to: None,
        open_channel: None,
        open_calibration: false,
    };

    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(460.0);
    let gap = 8.0_f32;

    // -----------------------------------------------------------------------
    // 1. HEADER BAR (`36 px`)
    // -----------------------------------------------------------------------
    let header_h = 36.0_f32;
    ui.allocate_ui_with_layout(
        Vec2::new(total_w, header_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("CONSOLE OVERVIEW")
                        .monospace()
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{} · {} kHz · {} · 64-BIT SVF DSP",
                        state.show_name,
                        sample_rate / 1000,
                        render_mode.to_uppercase()
                    ))
                    .monospace()
                    .size(9.5)
                    .color(TEXT_SECONDARY),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if console_tactile_button(ui, "UNITY RESET", false, ACCENT_AMBER, locked).clicked() {
                    act.reset_unity = true;
                }
                if console_tactile_button(ui, "STORE", false, ACCENT_BLUE, false).clicked() {
                    act.save_now = true;
                }
                let zl = state.zero_latency_mode;
                if console_tactile_button(
                    ui,
                    if zl { "0.0ms LIVE" } else { "5ms LA" },
                    zl,
                    if zl { ACCENT_EMERALD } else { ACCENT_AMBER },
                    locked,
                )
                .clicked()
                {
                    state.zero_latency_mode = !state.zero_latency_mode;
                    act.changed = true;
                }
                // Automatic Input Alignment (ADC / PDC — v2.6.0): the engine
                // EMA-tracks every bound input's live latency and delays faster
                // inputs to the slowest one's timeline, so structurally-unfixable
                // input latencies (process loopback, virtual cables, mismatched
                // rates) never skew the mix. Best-practice prepared default: ON.
                let aa = state.auto_input_align;
                if console_tactile_button(
                    ui,
                    if aa { "ALIGN AUTO" } else { "ALIGN MAN" },
                    aa,
                    if aa { ACCENT_TEAL } else { ACCENT_AMBER },
                    locked,
                )
                .clicked()
                {
                    state.auto_input_align = !state.auto_input_align;
                    act.changed = true;
                }
            });
        },
    );

    ui.add_space(gap);

    // -----------------------------------------------------------------------
    // 1b. REALTIME BUDGET WARNING (measured, not estimated)
    // The engine continuously measures its own per-callback cost against the
    // audio deadline. Above 85% the configured system does not safely fit this
    // CPU core anymore — tell the operator plainly, before it becomes
    // dropouts. This is the honest-envelope companion to docs/PERFORMANCE.md:
    // the engine supports far more than one weak core can carry; the meter,
    // not a marketing number, decides.
    // -----------------------------------------------------------------------
    if engine_running && diag.cpu_load_pct >= 85.0 {
        let misses = diag.deadline_misses;
        egui::Frame::default()
            .fill(ACCENT_CRIMSON.gamma_multiply(0.10))
            .stroke(egui::Stroke::new(1.0_f32, ACCENT_CRIMSON))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("!")
                            .monospace()
                            .size(15.0)
                            .strong()
                            .color(ACCENT_CRIMSON),
                    );
                    ui.label(
                        RichText::new(format!(
                            "ENGINE LOAD {:.0}% — this configuration exceeds the safe realtime budget on this CPU{}.",
                            diag.cpu_load_pct,
                            if misses > 0 {
                                format!(" ({misses} deadline misses)")
                            } else {
                                String::new()
                            }
                        ))
                        .monospace()
                        .size(12.0)
                        .strong()
                        .color(ACCENT_CRIMSON),
                    );
                    ui.label(
                        RichText::new(
                            "Reduce strips / zones / FIR load or run on a faster machine.",
                        )
                        .monospace()
                        .size(10.5)
                        .color(TEXT_MUTED),
                    );
                });
            });
        ui.add_space(gap);
    }

    // -----------------------------------------------------------------------
    // 2. ROW 1: 4 TELEMETRY KPI TILES (`78 px`)
    // -----------------------------------------------------------------------
    let kpi_h = 78.0_f32;
    let kpi_w = ((total_w - gap * 3.0) / 4.0).max(140.0);

    let active_ch = state.channels.iter().filter(|c| !c.mute).count();
    let total_ch = state.channels.len();
    let routed_out = state
        .zones
        .iter()
        .filter(|z| z.routed_enabled || z.hardware_output_id == state.output_endpoint_id)
        .count();
    let total_out = state.zones.len();
    let dsp_pct = if engine_running { diag.cpu_load_pct } else { 0.0 };
    let max_zone_delay = state
        .zones
        .iter()
        .filter(|z| z.routed_enabled || z.hardware_output_id == state.output_endpoint_id)
        .map(|z| z.delay_ms)
        .fold(0.0_f64, f64::max);
    let dsp_ms = (if engine_running {
        engine_dsp_ms as f64
    } else {
        0.0
    }) + state.master_delay_ms
        + max_zone_delay;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        console_kpi_tile(
            ui,
            "ACTIVE PATHS",
            &format!("{active_ch}"),
            &format!("/{total_ch} IN"),
            &format!("{routed_out}/{total_out} SPK"),
            ACCENT_TEAL,
            &hist.signal,
            ACCENT_TEAL,
            kpi_w,
            kpi_h,
        );
        console_kpi_tile(
            ui,
            "DSP CORE LOAD",
            &format!("{dsp_pct:.1}"),
            "%",
            if state.dsp_bypassed { "BYPASS" } else { "64-BIT" },
            if state.dsp_bypassed { ACCENT_AMBER } else { ACCENT_BLUE_BRIGHT },
            &hist.dsp_load,
            ACCENT_BLUE,
            kpi_w,
            kpi_h,
        );
        console_kpi_tile(
            ui,
            "DSP LATENCY",
            &format!("{dsp_ms:.2}"),
            "ms",
            if !engine_running {
                "STANDBY"
            } else {
                // Engine-reported path (render period + rail LA) + intentional
                // alignment delays — external audit LAT-6: never a UI-flag guess.
                "ENGINE + ALIGN"
            },
            if !engine_running || dsp_ms <= 0.01 {
                ACCENT_EMERALD
            } else {
                ACCENT_AMBER
            },
            &hist.latency,
            if !engine_running || dsp_ms <= 0.01 {
                ACCENT_EMERALD
            } else {
                ACCENT_AMBER
            },
            kpi_w,
            kpi_h,
        );
        let healthy = diag.deadline_misses == 0 && diag.clip_samples == 0;
        console_kpi_tile(
            ui,
            "INTEGRITY / RAM",
            &format!("{ram_mb:.0}"),
            "MB",
            if healthy { "0 DROPS" } else { "FAULT" },
            if healthy { ACCENT_EMERALD } else { ACCENT_CRIMSON },
            &hist.memory,
            if healthy { ACCENT_EMERALD } else { ACCENT_CRIMSON },
            kpi_w,
            kpi_h,
        );
    });

    ui.add_space(gap);

    let rem_h = (total_h - header_h - kpi_h - gap * 3.0).max(260.0);
    let mid_h = (rem_h * 0.58).max(175.0);
    let bot_h = (rem_h - mid_h - gap).max(120.0);
    let left_w = ((total_w - gap) * 0.62).max(360.0);
    let right_w = (total_w - gap - left_w).max(240.0);

    // -----------------------------------------------------------------------
    // 3. ROW 2: SPECTRUM METER BRIDGE (LEFT 62%) + MASTER PROGRAM & LOUDNESS (RIGHT 38%)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        console_panel(ui, left_w, mid_h, Some(ACCENT_BLUE), |ui| {
            let iw = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(iw, 22.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new("SPECTRUM METER BRIDGE · 1/3 OCTAVE POST-DSP")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            RichText::new(if engine_running { "● ON AIR" } else { "○ STANDBY" })
                                .monospace()
                                .size(9.0)
                                .strong()
                                .color(if engine_running { ACCENT_CRIMSON } else { TEXT_MUTED }),
                        );
                        ui.label(
                            RichText::new(if state.clarity.enabled { "CLARITY ON" } else { "FLAT BUS" })
                                .monospace()
                                .size(8.5)
                                .color(ACCENT_TEAL),
                        );
                        for &(m, lbl) in &[(2u8, "LED"), (1u8, "CRV"), (0u8, "HYB")] {
                            if console_tactile_button(ui, lbl, state.spectrum_mode == m, ACCENT_BLUE, false).clicked() {
                                state.spectrum_mode = m;
                                act.changed = true;
                            }
                        }
                        if engine_running && telemetry.standby_closed {
                            ui.label(RichText::new("STBY MUTE").monospace().size(8.5).strong().color(ACCENT_AMBER));
                        }
                        if engine_running && telemetry.gate_closed {
                            ui.label(RichText::new("GATE SHUT").monospace().size(8.5).strong().color(ACCENT_AMBER));
                        }
                        if telemetry.mud_risk.detected {
                            ui.label(RichText::new("MUD").monospace().size(8.5).strong().color(ACCENT_YELLOW));
                        }
                        if telemetry.hum_risk.detected {
                            ui.label(RichText::new("HUM").monospace().size(8.5).strong().color(ACCENT_AMBER));
                        }
                        if telemetry.feedback_risk.detected {
                            ui.label(RichText::new("FBK").monospace().size(8.5).strong().color(ACCENT_CRIMSON));
                        }
                    });
                },
            );
            ui.add_space(4.0);
            let plot_h = (mid_h - 48.0).max(100.0);
            console_spectrum_bridge(ui, iw, plot_h, &hist.spec_bars_db, &hist.spec_peaks_db, state.spectrum_mode);
        });

        console_panel(ui, right_w, mid_h, Some(ACCENT_CRIMSON), |ui| {
            let iw = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(iw, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new("MASTER PROGRAM BUS")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_tactile_button(ui, "METERS", false, ACCENT_BLUE, false).clicked() {
                            act.navigate_to = Some(ConsoleTab::Meters);
                        }
                    });
                },
            );
            ui.add_space(4.0);

            let tiles_h = 80.0_f32;
            let meter_h = (mid_h - 50.0 - tiles_h).max(64.0);

            let post_l = if engine_running { meters.post_l_rms_db } else { -60.0 };
            let post_r = if engine_running { meters.post_r_rms_db } else { -60.0 };
            let pk_l = if engine_running {
                hist.peak_l_hold_db.max(meters.post_l_peak_db)
            } else {
                -60.0
            };
            let pk_r = if engine_running {
                hist.peak_r_hold_db.max(meters.post_r_peak_db)
            } else {
                -60.0
            };
            let total_gr = if engine_running {
                (meters.master_gr_db + meters.limiter_gr_db).abs().max(hist.gr_hold_db)
            } else {
                0.0
            };
            console_broadcast_lr_meter(ui, iw, meter_h, post_l, post_r, pk_l, pk_r, total_gr, true);

            ui.add_space(4.0);
            let tile_w = ((iw - 6.0) * 0.5).max(76.0);
            let fmt_db = |v: f32| {
                if !engine_running || v <= -59.5 {
                    "-inf".to_string()
                } else {
                    format!("{v:.1}")
                }
            };
            let lufs_s = if engine_running && telemetry.short_term_lufs > -85.0 {
                format!("{:.1}", telemetry.short_term_lufs)
            } else {
                "-inf".to_string()
            };
            let tp_s = if engine_running && telemetry.true_peak_dbtp > -85.0 {
                format!("{:.1}", telemetry.true_peak_dbtp)
            } else {
                "-inf".to_string()
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                console_metric_well(ui, "PEAK L", &fmt_db(pk_l), "dBFS", TEXT_PRIMARY, tile_w, 36.0);
                console_metric_well(ui, "PEAK R", &fmt_db(pk_r), "dBFS", TEXT_PRIMARY, tile_w, 36.0);
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                console_metric_well(ui, "LUFS-S", &lufs_s, "LU", ACCENT_YELLOW, tile_w, 36.0);
                console_metric_well(ui, "TRUE PEAK", &tp_s, "dBTP", ACCENT_TEAL, tile_w, 36.0);
            });
        });
    });

    ui.add_space(gap);

    // -----------------------------------------------------------------------
    // 4. ROW 3: ACTIVE INPUT FADER BAY (LEFT 62%) + ENGINE HEALTH (RIGHT 38%)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        console_panel(ui, left_w, bot_h, Some(ACCENT_TEAL), |ui| {
            let iw = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(iw, 22.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new(format!("ACTIVE INPUT FADER BAY ({active_ch}/{total_ch})"))
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_tactile_button(ui, "FADER BANK", false, ACCENT_BLUE, false).clicked() {
                            act.navigate_to = Some(ConsoleTab::Inputs);
                        }
                        if state.channels.iter().any(|c| c.solo) || state.mix_buses.iter().any(|b| b.solo) {
                            let (lbl, col) = if state.sip_mode_armed {
                                ("SIP ARMED (PA!)", ACCENT_CRIMSON)
                            } else {
                                ("PFL CUE ACTIVE", ACCENT_AMBER)
                            };
                            ui.label(RichText::new(lbl).monospace().size(9.0).strong().color(col));
                        }
                    });
                },
            );

            ui.add_space(4.0);
            let n_ch = state.channels.len();
            let strip_h = (bot_h - 48.0).max(76.0);
            if n_ch == 0 {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Scanning available Windows audio inputs...")
                            .size(10.5)
                            .color(TEXT_MUTED),
                    );
                });
            } else {
                let strip_w = ((iw - (n_ch as f32 - 1.0) * 7.0) / n_ch as f32).clamp(142.0, 220.0);
                egui::ScrollArea::horizontal()
                    .id_salt("hkm_overview_inputs_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            for (idx, ch) in state.channels.iter_mut().enumerate() {
                        let ch_col = strip_palette_color(&ch.color_tag);
                        let ch_rms = if engine_running && !ch.mute {
                            meters.channel_rms_db.get(idx).copied().unwrap_or(-60.0)
                        } else {
                            -60.0
                        };
                        let ch_pk = if engine_running && !ch.mute {
                            meters.channel_peak_db.get(idx).copied().unwrap_or(-60.0)
                        } else {
                            -60.0
                        };
                        console_well(ui, strip_w, strip_h, BORDER_HAIRLINE, |ui| {
                            let sw = ui.available_width();
                            ui.horizontal(|ui| {
                                let short = if ch.name.chars().count() > 13 {
                                    format!("{}..", ch.name.chars().take(11).collect::<String>())
                                } else {
                                    ch.name.clone()
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(short)
                                                .size(10.0)
                                                .strong()
                                                .color(ch_col),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                                {
                                    act.open_channel = Some(idx);
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!("{:+.0}dB", ch.fader_db))
                                            .monospace()
                                            .size(8.5)
                                            .color(TEXT_PRIMARY),
                                    );
                                    if engine_running && !ch.mute && ch_pk >= -0.15 {
                                        ui.label(
                                            RichText::new("CLIP")
                                                .monospace()
                                                .size(8.0)
                                                .strong()
                                                .color(ACCENT_CRIMSON),
                                        );
                                    }
                                });
                            });
                            ui.add_space(2.0);
                            console_horizontal_led_meter(ui, ch_rms, ch_pk, sw, 5.5, 14);
                            ui.add_space(2.0);
                            if console_horizontal_fader(ui, &mut ch.fader_db, -48.0, 12.0, 0.0, sw, ch_col, locked) {
                                act.changed = true;
                            }
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                if console_tactile_button(ui, "CUT", ch.mute, ACCENT_CRIMSON, locked).clicked() {
                                    ch.mute = !ch.mute;
                                    act.changed = true;
                                }
                                let pfl_lbl = if state.sip_mode_armed { "SIP!" } else { "PFL" };
                                let pfl_col = if state.sip_mode_armed { ACCENT_CRIMSON } else { ACCENT_AMBER };
                                if console_tactile_button(ui, pfl_lbl, ch.solo, pfl_col, locked).clicked() {
                                    ch.solo = !ch.solo;
                                    act.changed = true;
                                }
                                if console_tactile_button(ui, "FX", ch.fx_enabled, ACCENT_TEAL, locked).clicked() {
                                    ch.fx_enabled = !ch.fx_enabled;
                                    act.changed = true;
                                }
                            });
                        });
                    }
                });
                    });
            }
        });

        console_panel(ui, right_w, bot_h, Some(ACCENT_EMERALD), |ui| {
            let iw = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(iw, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new("ENGINE HEALTH & ACCESS")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Avg {} / Pk {} us", diag.avg_exec_us, diag.max_exec_us))
                                .monospace()
                                .size(8.5)
                                .color(ACCENT_TEAL),
                        );
                    });
                },
            );

            ui.add_space(3.0);
            console_perf_bar(ui, "DSP CORE LOAD", &format!("{dsp_pct:.1}%"), dsp_pct / 100.0, ACCENT_BLUE_BRIGHT);
            let headroom = if engine_running {
                (1.0 - (dsp_pct / 100.0)).clamp(0.05, 1.0)
            } else {
                1.0
            };
            console_perf_bar(
                ui,
                "CALLBACK HEADROOM",
                &format!("{:.0}%", headroom * 100.0),
                headroom,
                ACCENT_EMERALD,
            );
            console_perf_bar(
                ui,
                "ROUTED SPEAKERS",
                &format!("{routed_out} / {total_out}"),
                if total_out > 0 {
                    routed_out as f32 / total_out as f32
                } else {
                    0.0
                },
                ACCENT_TEAL,
            );

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if console_tactile_button(ui, "PATCHBAY", false, ACCENT_BLUE, false).clicked() {
                    act.navigate_to = Some(ConsoleTab::Routing);
                }
                if console_tactile_button(ui, "XOVER", false, ACCENT_TEAL, false).clicked() {
                    act.navigate_to = Some(ConsoleTab::Crossover);
                }
                if console_tactile_button(ui, "SHOWS", false, ACCENT_AMBER, false).clicked() {
                    act.navigate_to = Some(ConsoleTab::Shows);
                }
                if console_tactile_button(ui, "CAL", false, ACCENT_EMERALD, false).clicked() {
                    act.open_calibration = true;
                }
            });
        });
    });

    act
}
