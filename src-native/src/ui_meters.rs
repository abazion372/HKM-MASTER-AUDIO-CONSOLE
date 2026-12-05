//! `Meters` — HKM Broadcast Upstand Meter Bridge & EBU R128 / ATSC A/85 Loudness Console.
//!
//! Displays all live hardware input strip meters (+ Comp GR), all speaker output rail meters
//! (+ Limiter GR & OVL clip), Master Program L/R + GR, Loudness Compliance bars + trend graph,
//! and real-time Acoustic Protection telemetry (ZERO `ScrollArea`).

use crate::engine::analyzer::SignalTelemetry;
use crate::engine::FastMeters;
use crate::state::ConsoleState;
use crate::theme::*;
use crate::ui_home::OverviewHistory;
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui, Vec2};

pub fn loudness_target_lufs(preset: u8) -> (f32, &'static str) {
    match preset {
        1 => (-24.0, "ATSC A/85 (-24 LKFS)"),
        2 => (-16.0, "LIVE / PA (-16 LUFS)"),
        3 => (-14.0, "STREAM (-14 LUFS)"),
        _ => (-23.0, "EBU R128 (-23 LUFS)"),
    }
}

pub fn render_meters_dashboard(
    ui: &mut Ui,
    state: &mut ConsoleState,
    meters: &FastMeters,
    telemetry: &SignalTelemetry,
    hist: &OverviewHistory,
    running: bool,
) -> bool {
    let mut changed = false;
    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(440.0);
    let gap = 8.0_f32;

    // -----------------------------------------------------------------------
    // 1. HEADER BAR (`36 px`)
    // -----------------------------------------------------------------------
    let header_h = 36.0_f32;
    let (target_lufs, target_desc) = loudness_target_lufs(state.loudness_target_preset);
    ui.allocate_ui_with_layout(
        Vec2::new(total_w, header_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("BROADCAST METER BRIDGE & LOUDNESS")
                        .monospace()
                        .size(15.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "Multi-path EBU / PPM bargraphs, Gain Reduction & BS.1770-5 compliance — {target_desc}"
                    ))
                    .monospace()
                    .size(9.5)
                    .color(TEXT_SECONDARY),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (code, lbl) in [
                    (3u8, "STREAM -14"),
                    (2u8, "LIVE -16"),
                    (1u8, "ATSC -24"),
                    (0u8, "EBU -23"),
                ] {
                    if console_tactile_button(
                        ui,
                        lbl,
                        state.loudness_target_preset == code,
                        ACCENT_YELLOW,
                        false,
                    )
                    .clicked()
                    {
                        state.loudness_target_preset = code;
                        changed = true;
                    }
                }
            });
        },
    );
    ui.add_space(gap);

    let rem_h = (total_h - header_h - gap * 2.0).max(360.0);
    let top_h = (rem_h * 0.47).max(165.0);
    let bot_h = (rem_h - top_h).max(175.0);

    // -----------------------------------------------------------------------
    // 2. ROW 1: INPUT PATH METER BANK (52%) + OUTPUT SPEAKER RAIL BANK (48%)
    // -----------------------------------------------------------------------
    let in_bank_w = ((total_w - gap) * 0.52).max(310.0);
    let out_bank_w = (total_w - gap - in_bank_w).max(290.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // Left: Input Path Meter Bank
        console_panel(ui, in_bank_w, top_h, Some(ACCENT_TEAL), |ui| {
            let iw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("INPUT PATH METER BANK (LEVEL + COMP GR)")
                        .monospace()
                        .size(10.0)
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} ACTIVE", state.channels.iter().filter(|c| !c.mute).count()))
                            .monospace()
                            .size(9.0)
                            .color(TEXT_SECONDARY),
                    );
                });
            });
            ui.add_space(4.0);

            let n_in = state.channels.len();
            let cell_h = (top_h - 42.0).max(115.0);
            if n_in == 0 {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("No active input devices detected.").size(10.5).color(TEXT_MUTED));
                });
            } else {
                let cell_w = ((iw - (n_in as f32 - 1.0) * 6.0) / n_in as f32).clamp(68.0, 110.0);
                let meter_h = (cell_h - 46.0).max(56.0);
                egui::ScrollArea::horizontal()
                    .id_salt("hkm_meters_in_bank_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (i, ch) in state.channels.iter().enumerate() {
                        let col = strip_palette_color(&ch.color_tag);
                        let rms = if running && !ch.mute {
                            meters.channel_rms_db.get(i).copied().unwrap_or(-60.0)
                        } else {
                            -60.0
                        };
                        let pk = if running && !ch.mute {
                            meters.channel_peak_db.get(i).copied().unwrap_or(rms)
                        } else {
                            -60.0
                        };
                        let gr = if running && !ch.mute {
                            meters.channel_comp_gr_db.get(i).copied().unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        console_well(ui, cell_w, cell_h, BORDER_HAIRLINE, |ui| {
                            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                                let short: String = ch.name.chars().take(8).collect();
                                ui.label(RichText::new(format!("IN{}", i + 1)).monospace().size(8.5).strong().color(col));
                                ui.label(RichText::new(short).size(8.5).color(TEXT_PRIMARY));
                                console_strip_meter_with_gr(ui, meter_h, rms, pk, gr);
                                let status_lbl = if ch.mute {
                                    ("CUT", ACCENT_CRIMSON)
                                } else if ch.solo {
                                    if state.sip_mode_armed {
                                        ("SIP!", ACCENT_CRIMSON)
                                    } else {
                                        ("PFL", ACCENT_AMBER)
                                    }
                                } else if pk >= -0.15 && running {
                                    ("CLIP", ACCENT_CRIMSON)
                                } else if pk > -60.0 && running {
                                    ("ON", ACCENT_EMERALD)
                                } else {
                                    ("IDLE", TEXT_MUTED)
                                };
                                ui.label(RichText::new(status_lbl.0).monospace().size(8.0).strong().color(status_lbl.1));
                            });
                        });
                    }
                });
                    });
            }
        });

        // Right: Output Speaker Rail Meter Bank
        console_panel(ui, out_bank_w, top_h, Some(ACCENT_EMERALD), |ui| {
            let iw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("OUTPUT RAIL METER BANK (LEVEL + LIMITER GR)")
                        .monospace()
                        .size(10.0)
                        .strong()
                        .color(ACCENT_EMERALD),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} SPEAKERS", state.zones.len()))
                            .monospace()
                            .size(9.0)
                            .color(TEXT_SECONDARY),
                    );
                });
            });
            ui.add_space(4.0);

            let n_out = state.zones.len();
            let cell_h = (top_h - 42.0).max(115.0);
            if n_out == 0 {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("No speaker outputs detected.").size(10.5).color(TEXT_MUTED));
                });
            } else {
                let cell_w = ((iw - (n_out as f32 - 1.0) * 6.0) / n_out as f32).clamp(68.0, 110.0);
                let meter_h = (cell_h - 46.0).max(56.0);
                let primary_ep = &state.output_endpoint_id;
                egui::ScrollArea::horizontal()
                    .id_salt("hkm_meters_out_bank_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for z in state.zones.iter() {
                        let is_pri = &z.hardware_output_id == primary_ep;
                        let routed = is_pri || z.routed_enabled;
                        let col = path_role_color(&z.role, is_pri, routed);
                        let rm = meters.rail_telemetry.get(&z.id).copied().unwrap_or_default();
                        let rms = if running && routed && !z.mute && !z.standby {
                            rm.rms_db
                        } else {
                            -60.0
                        };
                        let pk = if running && routed && !z.mute && !z.standby {
                            rm.peak_db
                        } else {
                            -60.0
                        };
                        let gr = if running && routed {
                            rm.limiter_reduction_db
                        } else {
                            0.0
                        };
                        console_well(ui, cell_w, cell_h, BORDER_HAIRLINE, |ui| {
                            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                                let role_tag = if is_pri { "MAIN" } else { z.role.as_str() };
                                let short: String = z.name.chars().take(8).collect();
                                ui.label(RichText::new(role_tag.to_uppercase()).monospace().size(8.0).strong().color(col));
                                ui.label(RichText::new(short).size(8.5).color(TEXT_PRIMARY));
                                console_strip_meter_with_gr(ui, meter_h, rms, pk, gr);
                                let badge = if rm.clipping && running {
                                    ("OVL", ACCENT_CRIMSON)
                                } else if !routed {
                                    ("OFF", TEXT_MUTED)
                                } else if z.mute || z.standby {
                                    ("CUT", ACCENT_CRIMSON)
                                } else if running && z.limiter_enabled && rm.limiter_reduction_db >= 0.5 {
                                    ("LIM", ACCENT_AMBER)
                                } else {
                                    ("OK", ACCENT_EMERALD)
                                };
                                ui.label(RichText::new(badge.0).monospace().size(8.0).strong().color(badge.1));
                            });
                        });
                    }
                });
                    });
            }
        });
    });

    ui.add_space(gap);

    // -----------------------------------------------------------------------
    // 3. ROW 2: MASTER PROGRAM L/R (26%) + LOUDNESS COMPLIANCE (42%) + PROTECTION (32%)
    // -----------------------------------------------------------------------
    let w_master = ((total_w - gap * 2.0) * 0.26).max(170.0);
    let w_loud = ((total_w - gap * 2.0) * 0.42).max(260.0);
    let w_prot = (total_w - gap * 2.0 - w_master - w_loud).max(200.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // Left: Master Program L/R + GR
        console_panel(ui, w_master, bot_h, Some(ACCENT_CRIMSON), |ui| {
            let iw = ui.available_width();
            ui.label(RichText::new("MASTER PROGRAM L/R").monospace().size(10.0).strong().color(ACCENT_CRIMSON));
            ui.add_space(4.0);
            let m_h = (bot_h - 72.0).max(76.0);
            let l_rms = if running { meters.post_l_rms_db } else { -60.0 };
            let r_rms = if running { meters.post_r_rms_db } else { -60.0 };
            let l_pk = if running { hist.peak_l_hold_db.max(meters.post_l_peak_db) } else { -60.0 };
            let r_pk = if running { hist.peak_r_hold_db.max(meters.post_r_peak_db) } else { -60.0 };
            let gr = if running { (meters.master_gr_db + meters.limiter_gr_db).abs() } else { 0.0 };
            console_broadcast_lr_meter(ui, iw, m_h, l_rms, r_rms, l_pk, r_pk, gr, true);
            ui.add_space(4.0);
            let tp_txt = if running && telemetry.true_peak_dbtp > -85.0 {
                format!("{:.2}", telemetry.true_peak_dbtp)
            } else {
                "-inf".into()
            };
            console_metric_well(ui, "TRUE PEAK (4x OVERSAMPLED)", &tp_txt, "dBTP", ACCENT_TEAL, iw, 36.0);
        });

        // Center: EBU R128 / BS.1770-5 Loudness Compliance
        console_panel(ui, w_loud, bot_h, Some(ACCENT_YELLOW), |ui| {
            let iw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(RichText::new("BS.1770-5 LOUDNESS COMPLIANCE").monospace().size(10.0).strong().color(ACCENT_YELLOW));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let delta = telemetry.integrated_lufs - target_lufs;
                    let ok = telemetry.integrated_lufs <= -70.0 || delta.abs() <= 2.0;
                    ui.label(
                        RichText::new(if !running {
                            "STANDBY".into()
                        } else if telemetry.integrated_lufs <= -70.0 {
                            "WAIT".into()
                        } else {
                            format!("{delta:+.1} LU")
                        })
                        .monospace()
                        .size(9.0)
                        .strong()
                        .color(if ok { ACCENT_EMERALD } else { ACCENT_AMBER }),
                    );
                });
            });
            ui.add_space(4.0);
            let m_lu = if running { telemetry.momentary_lufs } else { -80.0 };
            let s_lu = if running { telemetry.short_term_lufs } else { -80.0 };
            let i_lu = if running { telemetry.integrated_lufs } else { -80.0 };
            console_loudness_bar(ui, "MOMENTARY (M)", m_lu, target_lufs, iw);
            ui.add_space(3.0);
            console_loudness_bar(ui, "SHORT-TERM (S)", s_lu, target_lufs, iw);
            ui.add_space(3.0);
            console_loudness_bar(ui, "INTEGRATED (I)", i_lu, target_lufs, iw);
            ui.add_space(4.0);
            let hist_h = (bot_h - 110.0).max(66.0);
            console_loudness_history_graph(ui, iw, hist_h, &hist.lufs_history, target_lufs);
        });

        // Right: Acoustic Protection & Integrity
        console_panel(ui, w_prot, bot_h, Some(ACCENT_AMBER), |ui| {
            let iw = ui.available_width();
            ui.label(RichText::new("ACOUSTIC PROTECTION & TELEMETRY").monospace().size(10.0).strong().color(ACCENT_AMBER));
            ui.add_space(6.0);

            let fbk_txt = if telemetry.feedback_risk.detected {
                format!(
                    "{} @ {:.0}Hz",
                    telemetry.feedback_risk.severity.to_uppercase(),
                    telemetry.feedback_risk.frequency_hz.unwrap_or(0.0)
                )
            } else {
                "CLEAR".into()
            };
            let hum_txt = if telemetry.hum_risk.detected {
                format!("{:.0}Hz DETECTED", telemetry.hum_risk.fundamental_hz.unwrap_or(50.0))
            } else {
                "CLEAR".into()
            };
            let mud_txt = if telemetry.mud_risk.detected {
                format!("{:.0}Hz ({:+.1}dB)", telemetry.mud_risk.center_hz, telemetry.mud_risk.band_energy_db)
            } else {
                "CLEAR".into()
            };

            let rows: [(&str, String, egui::Color32); 7] = [
                ("Quality Score", format!("{:.0}%", telemetry.quality_score_pct), if telemetry.quality_score_pct >= 80.0 { ACCENT_EMERALD } else { ACCENT_AMBER }),
                ("Noise Floor", if running { format!("{:.1} dBFS", telemetry.noise_floor_db) } else { "-inf".into() }, TEXT_PRIMARY),
                ("Feedback Risk", fbk_txt, if telemetry.feedback_risk.detected { ACCENT_CRIMSON } else { ACCENT_EMERALD }),
                ("Mains Hum", hum_txt, if telemetry.hum_risk.detected { ACCENT_AMBER } else { ACCENT_EMERALD }),
                ("Low-Mid Mud", mud_txt, if telemetry.mud_risk.detected { ACCENT_YELLOW } else { ACCENT_EMERALD }),
                ("Smart AGC Trim", format!("{:+.1} dB", telemetry.agc_gain_db), ACCENT_BLUE_BRIGHT),
                ("Clip Events", format!("{}", telemetry.clipping_events), if telemetry.clipping_events == 0 { ACCENT_EMERALD } else { ACCENT_CRIMSON }),
            ];
            for (k, v, col) in rows {
                ui.allocate_ui_with_layout(Vec2::new(iw, 18.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.label(RichText::new(k).size(9.5).color(TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(v).monospace().size(9.5).strong().color(col));
                    });
                });
            }
            ui.add_space(4.0);
            let surg = if telemetry.active_surgical_filters.is_empty() {
                "Surgical Notches: NONE".to_string()
            } else {
                format!("Active: {}", telemetry.active_surgical_filters.join(", "))
            };
            ui.label(RichText::new(surg).monospace().size(8.5).color(ACCENT_TEAL));
        });
    });

    changed
}
