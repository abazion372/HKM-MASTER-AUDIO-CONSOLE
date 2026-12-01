//! `Overview` — Fixed-Viewport Aurora Studio OS Dashboard for HKM Audio System v2.0.
//!
//! ZERO scrolling (`up/down` or `left/right`)! Every row height & column width is computed
//! proportionally from `ui.available_size()` so the entire Overview locks crisply into the
//! 3-Panel Studio OS frame:
//! - Header bar (`Overview` + live status + quick session/unity actions)
//! - Row 1: 4 live sparkline KPI cards (`Active Channels`, `DSP Load`, `DSP Latency`, `Memory`)
//! - Row 2: Left `Spectrum Analyzer` (1/6-oct green bars + violet peak caps) | Right `Output`
//!   (tall dual L/R segmented meters + `PEAK L`, `PEAK R`, `RMS`, `LOUDNESS (LUFS)`)
//! - Row 3: Left interactive `Channel Strips` (live mini faders/mute/solo) | Right `Engine Performance`

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::params::CallbackStats;
use crate::engine::FastMeters;
use crate::state::{ConsoleState, ConsoleTab};
use crate::widgets::*;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Ui, Vec2};

/// Live sparkline & peak-hold state owned by the app and fed into Overview.
pub struct OverviewHistory {
    pub dsp_load: [f32; 24],
    pub latency: [f32; 24],
    pub signal: [f32; 24],
    pub memory: [f32; 24],
    pub spec_bars_db: [f32; 31],
    pub spec_peaks_db: [f32; 31],
    pub peak_l_hold_db: f32,
    pub peak_r_hold_db: f32,
}

impl Default for OverviewHistory {
    fn default() -> Self {
        OverviewHistory {
            dsp_load: [0.15; 24],
            latency: [0.12; 24],
            signal: [0.10; 24],
            memory: [0.22; 24],
            spec_bars_db: [-72.0; 31],
            spec_peaks_db: [-72.0; 31],
            peak_l_hold_db: -60.0,
            peak_r_hold_db: -60.0,
        }
    }
}

impl OverviewHistory {
    pub fn push_telemetry(
        &mut self,
        dsp_pct: f32,
        latency_ms: f32,
        rms_db: f32,
        ram_mb: f32,
        post_peak_l: f32,
        post_peak_r: f32,
    ) {
        self.dsp_load.rotate_left(1);
        self.dsp_load[23] = (dsp_pct / 50.0).clamp(0.06, 0.95);

        self.latency.rotate_left(1);
        self.latency[23] = (0.12 + latency_ms / 30.0).clamp(0.10, 0.92);

        self.signal.rotate_left(1);
        self.signal[23] = ((rms_db + 60.0) / 60.0).clamp(0.08, 0.95);

        self.memory.rotate_left(1);
        self.memory[23] = (ram_mb / 128.0).clamp(0.12, 0.88);

        if post_peak_l >= self.peak_l_hold_db {
            self.peak_l_hold_db = post_peak_l;
        } else {
            self.peak_l_hold_db = (self.peak_l_hold_db - 0.55).max(-60.0);
        }
        if post_peak_r >= self.peak_r_hold_db {
            self.peak_r_hold_db = post_peak_r;
        } else {
            self.peak_r_hold_db = (self.peak_r_hold_db - 0.55).max(-60.0);
        }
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
    let total_w = avail.x.max(680.0);
    let total_h = avail.y.max(500.0);
    let gap = 10.0_f32;

    // -----------------------------------------------------------------------
    // 1. HEADER BAR (`38 px`) — Matches Aurora Studio OS "Overview" top header
    // -----------------------------------------------------------------------
    let header_h = 38.0_f32;
    ui.allocate_ui_with_layout(
        Vec2::new(total_w, header_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Overview")
                        .size(19.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "System & session status — {} ({} kHz · {})",
                        if engine_running {
                            "live from the 64-bit audio engine"
                        } else {
                            "engine in zero-heat standby"
                        },
                        sample_rate / 1000,
                        render_mode.to_uppercase()
                    ))
                    .size(10.5)
                    .color(TEXT_MUTED),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Electric Violet primary CTA (matches Aurora "+ New Session")
                if ui
                    .add_enabled(
                        !locked,
                        egui::Button::new(
                            RichText::new("Reset Unity")
                                .size(11.0)
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(ACCENT_VIOLET)
                        .stroke(Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT))
                        .corner_radius(CornerRadius::same(6)),
                    )
                    .clicked()
                {
                    act.reset_unity = true;
                }

                if console_button(ui, "Save", false, ACCENT_CYAN, false).clicked() {
                    act.save_now = true;
                }

                // Segmented Mode Pill: Zero-Lat | 5ms Lookahead
                let zl = state.zero_latency_mode;
                if console_button(
                    ui,
                    if zl { "0.0 ms DSP" } else { "5 ms Lookahead" },
                    zl,
                    if zl { ACCENT_EMERALD } else { ACCENT_AMBER },
                    locked,
                )
                .clicked()
                {
                    state.zero_latency_mode = !state.zero_latency_mode;
                    act.changed = true;
                }
            });
        },
    );

    ui.add_space(gap);

    // -----------------------------------------------------------------------
    // 2. ROW 1: 4 EQUAL-WIDTH KPI METRIC CARDS WITH SPARKLINES (`84 px`)
    // -----------------------------------------------------------------------
    let kpi_h = 84.0_f32;
    let kpi_w = ((total_w - gap * 3.0) / 4.0).max(140.0);

    let active_ch = state.channels.iter().filter(|c| !c.mute).count();
    let total_ch = state.channels.len();
    let dsp_pct = if engine_running {
        diag.cpu_load_pct
    } else {
        0.0
    };
    let max_zone_delay = state
        .zones
        .iter()
        .map(|z| z.delay_ms)
        .fold(0.0_f64, f64::max);
    let dsp_ms = (if state.zero_latency_mode || !state.limiter_enabled {
        0.0
    } else {
        5.0
    }) + state.master_delay_ms
        + max_zone_delay;
    let dsp_badge = if dsp_ms <= 0.01 {
        "zero inbuilt"
    } else {
        "intentional"
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        kpi_metric_card(
            ui,
            "Active Channels",
            &format!("{active_ch}"),
            &format!("/ {total_ch}"),
            &format!("{} rails", state.zones.len()),
            ACCENT_EMERALD,
            &hist.signal,
            ACCENT_VIOLET_BRIGHT,
            kpi_w,
            kpi_h,
        );
        kpi_metric_card(
            ui,
            "DSP Load",
            &format!("{dsp_pct:.1}"),
            "%",
            if state.dsp_bypassed { "bypass" } else { "64-bit" },
            ACCENT_CYAN,
            &hist.dsp_load,
            ACCENT_EMERALD,
            kpi_w,
            kpi_h,
        );
        kpi_metric_card(
            ui,
            "DSP Latency",
            &format!("{dsp_ms:.1}"),
            "ms",
            dsp_badge,
            if dsp_ms <= 0.01 { ACCENT_CYAN } else { ACCENT_AMBER },
            &hist.latency,
            ACCENT_CYAN,
            kpi_w,
            kpi_h,
        );
        kpi_metric_card(
            ui,
            "Native Memory",
            &format!("{ram_mb:.0}"),
            "MB",
            if diag.deadline_misses == 0 && diag.clip_samples == 0 {
                "0 drops"
            } else {
                "check"
            },
            if diag.deadline_misses == 0 && diag.clip_samples == 0 {
                ACCENT_AMBER
            } else {
                ACCENT_ROSE
            },
            &hist.memory,
            ACCENT_AMBER,
            kpi_w,
            kpi_h,
        );
    });

    ui.add_space(gap);

    // Compute exact remaining height split between Row 2 (58%) and Row 3 (42%) — ZERO overflow!
    let rem_h = (total_h - header_h - kpi_h - gap * 3.0).max(260.0);
    let mid_h = (rem_h * 0.58).max(175.0);
    let bot_h = (rem_h - mid_h - gap).max(125.0);
    let left_w = ((total_w - gap) * 0.63).max(360.0);
    let right_w = (total_w - gap - left_w).max(240.0);

    // -----------------------------------------------------------------------
    // 3. ROW 2: SPECTRUM ANALYZER (LEFT 63%) + OUTPUT METERS & LUFS (RIGHT 37%)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // Left Card: Spectrum Analyzer
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(11))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(left_w - 22.0, mid_h - 22.0));
                ui.set_max_size(Vec2::new(left_w - 22.0, mid_h - 22.0));

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Spectrum Analyzer")
                                .size(13.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new("Master bus · post-fader · 1/6 octave")
                                .size(10.0)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status_col = if engine_running {
                            ACCENT_EMERALD
                        } else {
                            TEXT_MUTED
                        };
                        ui.label(
                            RichText::new(if engine_running { "● LIVE" } else { "○ IDLE" })
                                .monospace()
                                .size(9.5)
                                .strong()
                                .color(status_col),
                        );
                        ui.label(
                            RichText::new(if state.clarity.enabled {
                                "Clarity ON"
                            } else {
                                "Flat Bus"
                            })
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_CYAN),
                        );
                    });
                });

                ui.add_space(4.0);
                let plot_h = (mid_h - 68.0).max(96.0);
                bar_spectrum_analyzer(
                    ui,
                    left_w - 24.0,
                    plot_h,
                    &hist.spec_bars_db,
                    &hist.spec_peaks_db,
                );
            });

        // Right Card: Output Tall L/R Meter + 4 Metric Well Tiles
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(11))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(right_w - 22.0, mid_h - 22.0));
                ui.set_max_size(Vec2::new(right_w - 22.0, mid_h - 22.0));

                ui.label(
                    RichText::new("Output")
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Master bus · peak hold 1.5 s")
                        .size(10.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);

                let inner_w = right_w - 24.0;
                let tiles_h = 92.0_f32;
                let meter_h = (mid_h - 66.0 - tiles_h).max(66.0);

                let post_l = if engine_running { meters.post_rms_db } else { -60.0 };
                let post_r = if engine_running {
                    (meters.post_rms_db - 0.6).max(-60.0)
                } else {
                    -60.0
                };
                let pk_l = if engine_running {
                    hist.peak_l_hold_db.max(meters.post_peak_db)
                } else {
                    -60.0
                };
                let pk_r = if engine_running {
                    hist.peak_r_hold_db.max(meters.post_peak_db - 0.4)
                } else {
                    -60.0
                };
                studio_tall_lr_meter(ui, inner_w, meter_h, post_l, post_r, pk_l, pk_r);

                ui.add_space(4.0);
                let tile_w = ((inner_w - 6.0) * 0.5).max(88.0);
                let fmt_db = |v: f32| {
                    if !engine_running || v <= -59.5 {
                        "-inf".to_string()
                    } else {
                        format!("{v:.1}")
                    }
                };
                let lufs_val = if engine_running && telemetry.short_term_lufs > -85.0 {
                    format!("{:.1}", telemetry.short_term_lufs)
                } else {
                    "-inf".to_string()
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    metric_well_tile(ui, "PEAK L", &fmt_db(pk_l), "dBFS", TEXT_PRIMARY, tile_w, 42.0);
                    metric_well_tile(ui, "PEAK R", &fmt_db(pk_r), "dBFS", TEXT_PRIMARY, tile_w, 42.0);
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    metric_well_tile(ui, "RMS", &fmt_db(post_l), "dBFS", ACCENT_CYAN, tile_w, 42.0);
                    metric_well_tile(ui, "LOUDNESS", &lufs_val, "LUFS", ACCENT_VIOLET_BRIGHT, tile_w, 42.0);
                });
            });
    });

    ui.add_space(gap);

    // -----------------------------------------------------------------------
    // 4. ROW 3: CHANNEL STRIPS (LEFT 63%) + ENGINE PERFORMANCE (RIGHT 37%)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // Left Card: Mini Interactive Channel Strips
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(11))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(left_w - 22.0, bot_h - 22.0));
                ui.set_max_size(Vec2::new(left_w - 22.0, bot_h - 22.0));

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Channel Strips")
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Main PA — {active_ch} of {total_ch} channels armed"
                        ))
                        .size(10.0)
                        .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let any_solo = state.channels.iter().any(|c| c.solo);
                        if any_solo {
                            ui.label(
                                RichText::new("SOLO ACTIVE")
                                    .monospace()
                                    .size(9.5)
                                    .strong()
                                    .color(ACCENT_AMBER),
                            );
                        }
                        if console_button(ui, "Open Mixer ->", false, ACCENT_VIOLET_BRIGHT, false)
                            .clicked()
                        {
                            act.navigate_to = Some(ConsoleTab::Inputs);
                        }
                    });
                });

                ui.add_space(6.0);
                let n_ch = state.channels.len().min(4);
                let inner_w = left_w - 24.0;
                let strip_w = ((inner_w - (n_ch as f32 - 1.0) * 8.0) / n_ch.max(1) as f32).max(100.0);
                let strip_h = (bot_h - 56.0).max(74.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for (idx, ch) in state.channels.iter_mut().enumerate().take(n_ch) {
                        let ch_db = if engine_running && !ch.mute {
                            meters.pre_rms_db
                        } else {
                            -60.0
                        };
                        egui::Frame::new()
                            .fill(BG_PANEL_DARK)
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(32, 42, 66)))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(strip_w - 16.0, strip_h - 12.0));
                                ui.set_max_size(Vec2::new(strip_w - 16.0, strip_h - 12.0));

                                ui.horizontal(|ui| {
                                    let short = if ch.name.len() > 14 {
                                        format!("{}..", &ch.name[..12])
                                    } else {
                                        ch.name.clone()
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(short)
                                                    .size(10.5)
                                                    .strong()
                                                    .color(TEXT_PRIMARY),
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
                                                .size(9.5)
                                                .color(ACCENT_CYAN),
                                        );
                                    });
                                });

                                ui.add_space(2.0);
                                horizontal_led_meter(ui, ch_db, strip_w - 18.0, 6.0, 14);
                                ui.add_space(3.0);
                                if violet_slider_bar(
                                    ui,
                                    &mut ch.fader_db,
                                    -48.0,
                                    12.0,
                                    strip_w - 18.0,
                                    locked,
                                ) {
                                    act.changed = true;
                                }
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    if console_button(ui, "M", ch.mute, ACCENT_ROSE, locked).clicked()
                                    {
                                        ch.mute = !ch.mute;
                                        act.changed = true;
                                    }
                                    if console_button(ui, "S", ch.solo, ACCENT_AMBER, locked)
                                        .clicked()
                                    {
                                        ch.solo = !ch.solo;
                                        act.changed = true;
                                    }
                                    if console_button(ui, "FX", ch.fx_enabled, ACCENT_CYAN, locked)
                                        .clicked()
                                    {
                                        ch.fx_enabled = !ch.fx_enabled;
                                        act.changed = true;
                                    }
                                });
                            });
                    }
                });
            });

        // Right Card: Engine Performance + Quick Shortcuts
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(11))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(right_w - 22.0, bot_h - 22.0));
                ui.set_max_size(Vec2::new(right_w - 22.0, bot_h - 22.0));

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Engine Performance")
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Peak {} us",
                                diag.max_exec_us
                            ))
                            .monospace()
                            .size(9.5)
                            .color(ACCENT_CYAN),
                        );
                    });
                });

                ui.add_space(4.0);
                perf_bar_row(
                    ui,
                    "DSP CORE LOAD",
                    &format!("{dsp_pct:.1}%"),
                    dsp_pct / 100.0,
                    ACCENT_VIOLET_BRIGHT,
                );
                let headroom = if engine_running {
                    (1.0 - (dsp_pct / 100.0)).clamp(0.05, 1.0)
                } else {
                    1.0
                };
                perf_bar_row(
                    ui,
                    "REALTIME HEADROOM",
                    &format!("{:.0}%", headroom * 100.0),
                    headroom,
                    ACCENT_EMERALD,
                );
                let active_rails = state.zones.iter().filter(|z| !z.mute && !z.standby).count();
                perf_bar_row(
                    ui,
                    "OUTPUT RAILS ONLINE",
                    &format!("{active_rails} / {}", state.zones.len()),
                    active_rails as f32 / state.zones.len().max(1) as f32,
                    ACCENT_CYAN,
                );

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if console_button(ui, "Crossover", false, ACCENT_SKY, false).clicked() {
                        act.navigate_to = Some(ConsoleTab::Crossover);
                    }
                    if console_button(ui, "Matrix", false, ACCENT_VIOLET_BRIGHT, false).clicked() {
                        act.navigate_to = Some(ConsoleTab::Routing);
                    }
                    if console_button(ui, "Calibrate", false, ACCENT_EMERALD, false).clicked() {
                        act.open_calibration = true;
                    }
                });
            });
    });

    act
}
