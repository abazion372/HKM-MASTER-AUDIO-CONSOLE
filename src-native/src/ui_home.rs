//! `HOME` — `SYSTEM OVERVIEW` live signal-flow dashboard for HKM Audio System v2.0.
//!
//! GPU-painted interactive topology diagram:
//! - Floating violet `PATCHBAY (Cross-Routing Active)` pill with dashed routing lines
//! - 6 live clickable DSP stage cards (`INPUTS` -> `INPUT PROCESSING` -> `MIXER` ->
//!   `DSP MATRIX` -> `OUTPUT EQ` -> `CROSSOVER`) with live mini graphics & LED meters
//! - 5-rail output fan-out (`SUB / LOW / MID / HIGH / HF` -> `AMP 1..5` -> Speaker icons)
//! - Bottom `LIVE OUTPUTS` 4-bus horizontal LED meter rack & `SYSTEM HEALTH` panel

use crate::engine::params::CallbackStats;
use crate::engine::FastMeters;
use crate::state::{ConsoleState, ConsoleTab};
use crate::widgets::*;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use std::f32::consts::PI;

fn paint_dashed_line(painter: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke, dash: f32) {
    let delta = b - a;
    let len = delta.length();
    if len < 1.0 {
        return;
    }
    let dir = delta / len;
    let mut t = 0.0_f32;
    while t < len {
        let p0 = a + dir * t;
        let p1 = a + dir * (t + dash).min(len);
        painter.line_segment([p0, p1], stroke);
        t += dash * 1.9;
    }
}

fn paint_arrow(painter: &egui::Painter, a: Pos2, b: Pos2, col: Color32, width: f32) {
    painter.line_segment([a, b], Stroke::new(width, col));
    let delta = b - a;
    let len = delta.length();
    if len < 2.0 {
        return;
    }
    let dir = delta / len;
    let perp = Vec2::new(-dir.y, dir.x);
    let tip = b;
    let back = b - dir * 6.5;
    painter.add(Shape::convex_polygon(
        vec![tip, back + perp * 3.8, back - perp * 3.8],
        col,
        Stroke::NONE,
    ));
}

fn paint_down_arrowhead(painter: &egui::Painter, tip: Pos2, col: Color32) {
    painter.add(Shape::convex_polygon(
        vec![
            tip,
            Pos2::new(tip.x - 4.0, tip.y - 6.0),
            Pos2::new(tip.x + 4.0, tip.y - 6.0),
        ],
        col,
        Stroke::NONE,
    ));
}

/// GPU-painted studio microphone icon inside the `INPUTS` card.
fn paint_mic_icon(painter: &egui::Painter, center: Pos2) {
    let body = Rect::from_center_size(Pos2::new(center.x, center.y - 6.0), Vec2::new(14.0, 22.0));
    painter.rect_filled(body, CornerRadius::same(7), Color32::from_rgb(176, 190, 212));
    painter.rect_stroke(
        body,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, Color32::from_rgb(226, 232, 240)),
        egui::StrokeKind::Inside,
    );
    // Grille lines
    for dy in [-10.0, -7.0, -4.0] {
        painter.line_segment(
            [
                Pos2::new(center.x - 4.5, center.y + dy),
                Pos2::new(center.x + 4.5, center.y + dy),
            ],
            Stroke::new(1.0_f32, BG_PANEL),
        );
    }
    // U-cradle arc + stand
    let cradle_pts: Vec<Pos2> = (0..=14)
        .map(|i| {
            let a = PI * (i as f32 / 14.0);
            Pos2::new(center.x + a.cos() * 11.0, center.y - 3.0 + a.sin() * 11.0)
        })
        .collect();
    painter.add(Shape::line(
        cradle_pts,
        Stroke::new(1.8_f32, Color32::from_rgb(148, 163, 184)),
    ));
    painter.line_segment(
        [Pos2::new(center.x, center.y + 8.0), Pos2::new(center.x, center.y + 15.0)],
        Stroke::new(1.8_f32, Color32::from_rgb(148, 163, 184)),
    );
    painter.line_segment(
        [Pos2::new(center.x - 7.0, center.y + 15.0), Pos2::new(center.x + 7.0, center.y + 15.0)],
        Stroke::new(2.0_f32, Color32::from_rgb(148, 163, 184)),
    );
}

/// GPU-painted mini HPF knee curve on grid (`INPUT PROCESSING` card).
fn paint_hpf_mini_graph(painter: &egui::Painter, rect: Rect) {
    let grid_col = Color32::from_rgb(30, 40, 62);
    for i in 1..4 {
        let x = rect.left() + rect.width() * (i as f32 / 4.0);
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, grid_col));
    }
    for i in 1..3 {
        let y = rect.top() + rect.height() * (i as f32 / 3.0);
        painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, grid_col));
    }
    let pts: Vec<Pos2> = (0..=24)
        .map(|i| {
            let t = i as f32 / 24.0;
            let x = rect.left() + t * rect.width();
            let knee = 1.0 / (1.0 + (0.28 / (t + 0.02)).powi(3));
            let y = rect.bottom() - (0.08 + 0.72 * knee) * rect.height();
            Pos2::new(x, y)
        })
        .collect();
    painter.add(Shape::line(pts, Stroke::new(2.0_f32, ACCENT_CYAN)));
}

/// GPU-painted 4 mini channel faders (`MIXER` card).
fn paint_mixer_mini_faders(painter: &egui::Painter, rect: Rect, state: &ConsoleState) {
    let count = 4usize;
    let step = rect.width() / count as f32;
    for i in 0..count {
        let cx = rect.left() + step * (i as f32 + 0.5);
        let top = rect.top() + 3.0;
        let bot = rect.bottom() - 3.0;
        let fader_db = state.channels.get(i).map(|c| c.fader_db as f32).unwrap_or(-12.0);
        let norm = ((fader_db + 48.0) / 60.0).clamp(0.15, 0.88);
        let knob_y = bot - norm * (bot - top);

        painter.line_segment([Pos2::new(cx, top), Pos2::new(cx, bot)], Stroke::new(3.0_f32, Color32::from_rgb(34, 44, 68)));
        painter.line_segment([Pos2::new(cx, knob_y), Pos2::new(cx, bot)], Stroke::new(3.0_f32, ACCENT_CYAN));
        let cap = Rect::from_center_size(Pos2::new(cx, knob_y), Vec2::new(11.0, 6.0));
        painter.rect_filled(cap, CornerRadius::same(2), Color32::from_rgb(203, 213, 225));
    }
}

/// GPU-painted DSP routing matrix block diagram (`DSP MATRIX` card).
fn paint_dsp_matrix_icon(painter: &egui::Painter, rect: Rect, active: bool) {
    let col = if active { ACCENT_CYAN } else { ACCENT_AMBER };
    let cx = rect.center().x;
    let top_y = rect.top() + 14.0;
    let bot_y = rect.bottom() - 12.0;

    let top_box = Rect::from_center_size(Pos2::new(cx, top_y), Vec2::new(12.0, 10.0));
    let bl = Rect::from_center_size(Pos2::new(cx - 20.0, bot_y), Vec2::new(12.0, 10.0));
    let br = Rect::from_center_size(Pos2::new(cx + 20.0, bot_y), Vec2::new(12.0, 10.0));
    let ml = Rect::from_center_size(Pos2::new(cx - 18.0, top_y + 10.0), Vec2::new(8.0, 8.0));
    let mr = Rect::from_center_size(Pos2::new(cx + 18.0, top_y + 10.0), Vec2::new(8.0, 8.0));

    painter.line_segment([Pos2::new(cx, rect.top() + 2.0), Pos2::new(cx, top_box.top())], Stroke::new(1.4_f32, col));
    painter.line_segment([Pos2::new(cx - 20.0, top_y), Pos2::new(cx + 20.0, top_y)], Stroke::new(1.4_f32, col));
    painter.line_segment([Pos2::new(cx - 20.0, top_y), Pos2::new(cx - 20.0, bl.top())], Stroke::new(1.4_f32, col));
    painter.line_segment([Pos2::new(cx + 20.0, top_y), Pos2::new(cx + 20.0, br.top())], Stroke::new(1.4_f32, col));
    for b in [top_box, bl, br, ml, mr] {
        painter.rect_filled(b, CornerRadius::same(2), BG_PANEL_DARK);
        painter.rect_stroke(b, CornerRadius::same(2), Stroke::new(1.3_f32, col), egui::StrokeKind::Inside);
    }
}

/// GPU-painted mini EQ curve with glowing nodes (`OUTPUT EQ` card).
fn paint_eq_mini_graph(painter: &egui::Painter, rect: Rect) {
    let grid_col = Color32::from_rgb(30, 40, 62);
    for i in 1..4 {
        let x = rect.left() + rect.width() * (i as f32 / 4.0);
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, grid_col));
    }
    let cy = rect.center().y;
    painter.line_segment([Pos2::new(rect.left(), cy), Pos2::new(rect.right(), cy)], Stroke::new(1.0_f32, grid_col));
    let nodes = [
        (0.10_f32, 0.25_f32),
        (0.32, 0.56),
        (0.55, 0.64),
        (0.75, 0.54),
        (0.92, 0.60),
    ];
    let pts: Vec<Pos2> = nodes
        .iter()
        .map(|&(tx, ty)| Pos2::new(rect.left() + tx * rect.width(), rect.bottom() - ty * rect.height()))
        .collect();
    painter.add(Shape::line(pts.clone(), Stroke::new(2.0_f32, ACCENT_CYAN)));
    for p in pts {
        painter.circle_filled(p, 3.2, ACCENT_CYAN);
    }
}

/// GPU-painted 5-color overlapping crossover curves (`CROSSOVER` card).
fn paint_xover_mini_graph(painter: &egui::Painter, rect: Rect) {
    let bands = [
        (0.15_f32, 0.26_f32, ACCENT_CYAN),
        (0.35, 0.28, ACCENT_EMERALD),
        (0.52, 0.28, ACCENT_AMBER),
        (0.70, 0.28, ACCENT_ROSE),
        (0.86, 0.26, ACCENT_VIOLET_BRIGHT),
    ];
    for &(center_t, width_t, col) in &bands {
        let pts: Vec<Pos2> = (0..=26)
            .map(|i| {
                let t = i as f32 / 26.0;
                let d = (t - center_t) / width_t;
                let y_norm = (-d * d * 2.2).exp() * 0.78 + 0.08;
                Pos2::new(rect.left() + t * rect.width(), rect.bottom() - y_norm * rect.height())
            })
            .collect();
        painter.add(Shape::line(pts, Stroke::new(1.6_f32, col)));
    }
}

/// GPU-painted woofer speaker cone OR compression horn driver icon.
fn paint_speaker_icon(painter: &egui::Painter, center: Pos2, is_horn: bool) {
    if is_horn {
        let box_r = Rect::from_center_size(center, Vec2::splat(24.0));
        painter.rect_filled(box_r, CornerRadius::same(4), Color32::from_rgb(28, 35, 52));
        painter.rect_stroke(box_r, CornerRadius::same(4), Stroke::new(1.0_f32, BORDER_BRIGHT), egui::StrokeKind::Inside);
        let inner = Rect::from_center_size(center, Vec2::splat(11.0));
        painter.rect_filled(inner, CornerRadius::same(2), Color32::from_rgb(10, 14, 24));
        painter.line_segment([box_r.left_top(), inner.left_top()], Stroke::new(1.0_f32, TEXT_MUTED));
        painter.line_segment([box_r.right_top(), inner.right_top()], Stroke::new(1.0_f32, TEXT_MUTED));
        painter.line_segment([box_r.left_bottom(), inner.left_bottom()], Stroke::new(1.0_f32, TEXT_MUTED));
        painter.line_segment([box_r.right_bottom(), inner.right_bottom()], Stroke::new(1.0_f32, TEXT_MUTED));
        painter.circle_filled(center, 3.0, Color32::from_rgb(148, 163, 184));
    } else {
        painter.circle_filled(center, 12.5, Color32::from_rgb(38, 47, 68));
        painter.circle_stroke(center, 12.5, Stroke::new(1.2_f32, Color32::from_rgb(148, 163, 184)));
        painter.circle_filled(center, 9.0, Color32::from_rgb(18, 24, 38));
        painter.circle_stroke(center, 6.2, Stroke::new(1.0_f32, Color32::from_rgb(71, 85, 105)));
        painter.circle_filled(center, 3.6, Color32::from_rgb(100, 116, 139));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_home_overview(
    ui: &mut Ui,
    state: &ConsoleState,
    meters: &FastMeters,
    diag: &CallbackStats,
    ram_mb: f32,
    engine_running: bool,
    render_mode: &str,
    sample_rate: u32,
    navigate_to: &mut Option<ConsoleTab>,
) {
    let avail = ui.available_size();
    let total_w = avail.x.max(980.0);

    egui::ScrollArea::vertical().show(ui, |ui| {
        // -------------------------------------------------------------------
        // HEADER: SYSTEM OVERVIEW + Live signal flow · Main PA
        // -------------------------------------------------------------------
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("SYSTEM OVERVIEW")
                        .size(22.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "Live signal flow · Main PA · {}",
                        if engine_running { "Real-Time Active" } else { "Standby (Click ONLINE to Start)" }
                    ))
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
            });
        });

        ui.add_space(6.0);

        // -------------------------------------------------------------------
        // INTERACTIVE GPU SIGNAL-FLOW CANVAS
        // -------------------------------------------------------------------
        let canvas_h = 330.0_f32;
        let (canvas_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, canvas_h), Sense::hover());
        let painter = ui.painter();

        // Geometry calculations (scales cleanly across 1024..2560 px!)
        let right_tree_w = (total_w * 0.27).clamp(275.0, 340.0);
        let chain_w = (total_w - right_tree_w - 28.0).max(660.0);
        let arrow_gap = 20.0_f32;
        let card_w = ((chain_w - arrow_gap * 5.0) / 6.0).clamp(96.0, 148.0);
        let card_h = 186.0_f32;
        let cards_y0 = canvas_rect.top() + 92.0;
        let cards_ym = cards_y0 + card_h * 0.5;

        let card_rect = |idx: usize| -> Rect {
            let x0 = canvas_rect.left() + idx as f32 * (card_w + arrow_gap);
            Rect::from_min_size(Pos2::new(x0, cards_y0), Vec2::new(card_w, card_h))
        };

        // 1) Floating PATCHBAY pill centered above stages 3–4
        let pb_w = 196.0_f32;
        let pb_h = 46.0_f32;
        let pb_cx = canvas_rect.left() + chain_w * 0.64;
        let pb_rect = Rect::from_center_size(Pos2::new(pb_cx, canvas_rect.top() + 26.0), Vec2::new(pb_w, pb_h));
        let pb_resp = ui.interact(pb_rect, ui.id().with("home_patchbay_pill"), Sense::click());
        if pb_resp.clicked() {
            *navigate_to = Some(ConsoleTab::Patchbay);
        }
        painter.rect_filled(
            pb_rect,
            CornerRadius::same(8),
            if pb_resp.hovered() {
                Color32::from_rgb(42, 30, 74)
            } else {
                Color32::from_rgb(28, 24, 52)
            },
        );
        painter.rect_stroke(
            pb_rect,
            CornerRadius::same(8),
            Stroke::new(1.5_f32, ACCENT_VIOLET_BRIGHT),
            egui::StrokeKind::Inside,
        );
        painter.text(
            Pos2::new(pb_rect.center().x, pb_rect.top() + 15.0),
            Align2::CENTER_CENTER,
            "⤨  PATCHBAY",
            FontId::proportional(12.0),
            TEXT_PRIMARY,
        );
        painter.text(
            Pos2::new(pb_rect.center().x, pb_rect.bottom() - 12.0),
            Align2::CENTER_CENTER,
            "Cross-Routing Active",
            FontId::proportional(10.0),
            Color32::from_rgb(196, 181, 253),
        );

        // Dashed cross-routing lines from PATCHBAY -> Input Processing (idx 1), Output EQ (idx 4), Speakers (right)
        let dash_stroke = Stroke::new(1.1_f32, Color32::from_rgb(110, 128, 160));
        let c1 = card_rect(1);
        let c4 = card_rect(4);
        let spk_x = canvas_rect.right() - 78.0;

        // Left branch to Input Processing
        let lp_y = pb_rect.center().y;
        paint_dashed_line(painter, Pos2::new(pb_rect.left(), lp_y), Pos2::new(c1.center().x, lp_y), dash_stroke, 4.0);
        paint_dashed_line(painter, Pos2::new(c1.center().x, lp_y), Pos2::new(c1.center().x, c1.top() - 6.0), dash_stroke, 4.0);
        paint_down_arrowhead(painter, Pos2::new(c1.center().x, c1.top() - 4.0), Color32::from_rgb(130, 150, 185));

        // Center drop to Output EQ
        paint_dashed_line(painter, Pos2::new(c4.center().x, pb_rect.bottom()), Pos2::new(c4.center().x, c4.top() - 6.0), dash_stroke, 4.0);
        paint_down_arrowhead(painter, Pos2::new(c4.center().x, c4.top() - 4.0), Color32::from_rgb(130, 150, 185));

        // Right branch to Speakers column
        let tree_top = canvas_rect.top() + 68.0;
        paint_dashed_line(painter, Pos2::new(pb_rect.right(), lp_y), Pos2::new(spk_x, lp_y), dash_stroke, 4.0);
        paint_dashed_line(painter, Pos2::new(spk_x, lp_y), Pos2::new(spk_x, tree_top - 4.0), dash_stroke, 4.0);
        paint_down_arrowhead(painter, Pos2::new(spk_x, tree_top - 2.0), Color32::from_rgb(130, 150, 185));

        // 2) Draw the 6 Interactive Signal-Flow Stage Cards
        let active_in_count = state.channels.iter().filter(|c| !c.mute).count();
        let pre_db = if engine_running { meters.pre_rms_db } else { -96.0 };
        let post_db = if engine_running { meters.post_rms_db } else { -96.0 };

        let cards_meta = [
            ("INPUTS", "Mic / Line / USB", ConsoleTab::Inputs, pre_db),
            ("INPUT PROCESSING", "Gain / HPF / Phase", ConsoleTab::Inputs, pre_db),
            ("MIXER", "Channels -> Main L/R", ConsoleTab::Mixer, pre_db),
            ("DSP MATRIX", "Routing / Delay / Dynamics", ConsoleTab::Dsp, post_db),
            ("OUTPUT EQ", "5 Rails", ConsoleTab::OutputEq, post_db),
            ("CROSSOVER", "5 Rails", ConsoleTab::Crossover, post_db),
        ];

        for (idx, &(title, sub, target_tab, meter_db)) in cards_meta.iter().enumerate() {
            let r = card_rect(idx);
            let resp = ui.interact(r, ui.id().with(("flow_card", idx)), Sense::click());
            if resp.clicked() {
                *navigate_to = Some(target_tab);
            }

            let fill = if resp.hovered() {
                Color32::from_rgb(26, 34, 56)
            } else {
                BG_PANEL
            };
            let border = if resp.hovered() {
                Stroke::new(1.5_f32, ACCENT_CYAN)
            } else {
                Stroke::new(1.1_f32, BORDER_BRIGHT)
            };
            painter.rect_filled(r, CornerRadius::same(9), fill);
            painter.rect_stroke(r, CornerRadius::same(9), border, egui::StrokeKind::Inside);

            // Title & subtitle
            painter.text(
                Pos2::new(r.center().x, r.top() + 18.0),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(11.0),
                TEXT_PRIMARY,
            );
            painter.text(
                Pos2::new(r.center().x, r.top() + 33.0),
                Align2::CENTER_CENTER,
                sub,
                FontId::proportional(9.5),
                TEXT_MUTED,
            );

            // Center visual graphic per card
            let viz_rect = Rect::from_min_max(
                Pos2::new(r.left() + 12.0, r.top() + 48.0),
                Pos2::new(r.right() - 12.0, r.top() + 118.0),
            );
            match idx {
                0 => {
                    paint_mic_icon(painter, Pos2::new(r.center().x, r.top() + 72.0));
                    painter.text(
                        Pos2::new(r.center().x, r.top() + 108.0),
                        Align2::CENTER_CENTER,
                        format!("{}", active_in_count.max(1)),
                        FontId::proportional(16.0),
                        ACCENT_EMERALD,
                    );
                    painter.text(
                        Pos2::new(r.center().x, r.top() + 124.0),
                        Align2::CENTER_CENTER,
                        "Active",
                        FontId::proportional(9.5),
                        TEXT_MUTED,
                    );
                }
                1 => paint_hpf_mini_graph(painter, viz_rect),
                2 => paint_mixer_mini_faders(painter, viz_rect, state),
                3 => paint_dsp_matrix_icon(painter, viz_rect, !state.dsp_bypassed),
                4 => paint_eq_mini_graph(painter, viz_rect),
                _ => paint_xover_mini_graph(painter, viz_rect),
            }

            // Status LED (`● OK` / `● BYPASS`) on cards 1..5
            if idx >= 1 {
                let (st_col, st_txt) = if idx == 3 && state.dsp_bypassed {
                    (ACCENT_AMBER, "BYPASS")
                } else if engine_running {
                    (ACCENT_EMERALD, "OK")
                } else {
                    (TEXT_MUTED, "RDY")
                };
                painter.circle_filled(Pos2::new(r.center().x - 14.0, r.bottom() - 40.0), 4.0, st_col);
                painter.text(
                    Pos2::new(r.center().x + 4.0, r.bottom() - 40.0),
                    Align2::CENTER_CENTER,
                    st_txt,
                    FontId::proportional(10.5),
                    st_col,
                );
            }

            // Bottom horizontal 12-segment green LED meter bar inside every card
            let mrect = Rect::from_min_max(
                Pos2::new(r.left() + 10.0, r.bottom() - 24.0),
                Pos2::new(r.right() - 10.0, r.bottom() - 9.0),
            );
            paint_horizontal_led_meter(painter, mrect, meter_db, 11);

            // Connecting cyan arrow to next card
            if idx < 5 {
                let next_r = card_rect(idx + 1);
                paint_arrow(
                    painter,
                    Pos2::new(r.right() + 2.0, cards_ym),
                    Pos2::new(next_r.left() - 2.0, cards_ym),
                    ACCENT_CYAN,
                    2.0,
                );
            }
        }

        // 3) Right 5-Rail Fan-Out Tree: CROSSOVER -> [SUB..HF] -> [AMP 1..5] -> [SUB WOOFERS..HF DRIVERS]
        let xover_r = card_rect(5);
        let trunk_x = xover_r.right() + 22.0;
        let col_band_x = trunk_x + 18.0;
        let band_w = 54.0_f32;
        let col_amp_x = col_band_x + band_w + 18.0;
        let amp_w = 58.0_f32;
        let col_spk_x = col_amp_x + amp_w + 18.0;
        let spk_w = (canvas_rect.right() - col_spk_x - 4.0).max(118.0);

        let rail_specs = [
            ("SUB", "AMP 1", "SUB WOOFERS", false),
            ("LOW", "AMP 2", "LOW SPEAKERS", false),
            ("MID", "AMP 3", "MID SPEAKERS", false),
            ("HIGH", "AMP 4", "HIGH SPEAKERS", true),
            ("HF", "AMP 5", "HF DRIVERS", true),
        ];

        let row_h = 34.0_f32;
        let row_gap = 12.0_f32;
        let tree_total_h = 5.0 * row_h + 4.0 * row_gap;
        let tree_y0 = cards_ym - tree_total_h * 0.5;
        let first_cy = tree_y0 + row_h * 0.5;
        let last_cy = tree_y0 + 4.0 * (row_h + row_gap) + row_h * 0.5;

        // Glowing cyan trunk from CROSSOVER right edge
        painter.line_segment(
            [Pos2::new(xover_r.right(), cards_ym), Pos2::new(trunk_x, cards_ym)],
            Stroke::new(2.0_f32, ACCENT_CYAN),
        );
        painter.line_segment(
            [Pos2::new(trunk_x, first_cy), Pos2::new(trunk_x, last_cy)],
            Stroke::new(2.0_f32, ACCENT_CYAN),
        );

        for (ri, &(band_lbl, amp_lbl, spk_lbl, is_horn)) in rail_specs.iter().enumerate() {
            let cy = tree_y0 + ri as f32 * (row_h + row_gap) + row_h * 0.5;

            // Branch arrow into Band pill
            paint_arrow(painter, Pos2::new(trunk_x, cy), Pos2::new(col_band_x - 2.0, cy), ACCENT_CYAN, 1.8);

            // Band Pill (SUB / LOW / MID / HIGH / HF)
            let brect = Rect::from_min_size(Pos2::new(col_band_x, cy - 14.0), Vec2::new(band_w, 28.0));
            let bresp = ui.interact(brect, ui.id().with(("home_band", ri)), Sense::click());
            if bresp.clicked() {
                *navigate_to = Some(ConsoleTab::Crossover);
            }
            painter.rect_filled(brect, CornerRadius::same(6), if bresp.hovered() { Color32::from_rgb(30, 40, 64) } else { BG_PANEL });
            painter.rect_stroke(brect, CornerRadius::same(6), Stroke::new(1.0_f32, if bresp.hovered() { ACCENT_CYAN } else { BORDER_BRIGHT }), egui::StrokeKind::Inside);
            painter.text(brect.center(), Align2::CENTER_CENTER, band_lbl, FontId::proportional(10.5), TEXT_PRIMARY);

            // Arrow -> AMP pill
            paint_arrow(painter, Pos2::new(brect.right() + 2.0, cy), Pos2::new(col_amp_x - 2.0, cy), ACCENT_CYAN, 1.8);

            // AMP Pill (AMP 1..5)
            let arect = Rect::from_min_size(Pos2::new(col_amp_x, cy - 14.0), Vec2::new(amp_w, 28.0));
            let aresp = ui.interact(arect, ui.id().with(("home_amp", ri)), Sense::click());
            if aresp.clicked() {
                *navigate_to = Some(ConsoleTab::Amplifiers);
            }
            painter.rect_filled(arect, CornerRadius::same(6), if aresp.hovered() { Color32::from_rgb(30, 40, 64) } else { BG_PANEL });
            painter.rect_stroke(arect, CornerRadius::same(6), Stroke::new(1.0_f32, if aresp.hovered() { ACCENT_CYAN } else { BORDER_BRIGHT }), egui::StrokeKind::Inside);
            painter.text(arect.center(), Align2::CENTER_CENTER, amp_lbl, FontId::proportional(10.0), Color32::from_rgb(203, 213, 225));

            // Arrow -> Speaker Cabinet pill
            paint_arrow(painter, Pos2::new(arect.right() + 2.0, cy), Pos2::new(col_spk_x - 2.0, cy), ACCENT_CYAN, 1.8);

            // Speaker Cabinet Card with GPU Woofer/Horn Icon
            let srect = Rect::from_min_size(Pos2::new(col_spk_x, cy - 15.0), Vec2::new(spk_w, 30.0));
            let sresp = ui.interact(srect, ui.id().with(("home_spk", ri)), Sense::click());
            if sresp.clicked() {
                *navigate_to = Some(ConsoleTab::Speakers);
            }
            painter.rect_filled(srect, CornerRadius::same(6), if sresp.hovered() { Color32::from_rgb(30, 40, 64) } else { BG_PANEL });
            painter.rect_stroke(srect, CornerRadius::same(6), Stroke::new(1.0_f32, if sresp.hovered() { ACCENT_CYAN } else { BORDER_BRIGHT }), egui::StrokeKind::Inside);
            paint_speaker_icon(painter, Pos2::new(srect.left() + 17.0, cy), is_horn);
            painter.text(
                Pos2::new(srect.left() + 36.0, cy),
                Align2::LEFT_CENTER,
                spk_lbl,
                FontId::proportional(9.5),
                TEXT_PRIMARY,
            );
        }

        ui.add_space(12.0);

        // -------------------------------------------------------------------
        // BOTTOM 2-PANEL STRIP: LIVE OUTPUTS (72%) | SYSTEM HEALTH (28%)
        // -------------------------------------------------------------------
        let gap = 12.0_f32;
        let left_w = (total_w - gap) * 0.72;
        let right_w = (total_w - gap) * 0.28;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // LEFT: LIVE OUTPUTS (4 horizontal segmented emerald LED meters)
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 108.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    rack_card(ui, ACCENT_VIOLET, |ui| {
                        ui.horizontal(|ui| {
                            let (bar, _) = ui.allocate_exact_size(Vec2::new(4.0, 14.0), Sense::hover());
                            ui.painter().rect_filled(bar, CornerRadius::same(2), ACCENT_VIOLET_BRIGHT);
                            ui.label(
                                egui::RichText::new("LIVE OUTPUTS")
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });
                        ui.add_space(10.0);

                        let rail_db = |idx: usize| -> f32 {
                            if !engine_running {
                                return -96.0;
                            }
                            if let Some(z) = state.zones.get(idx) {
                                if let Some(rm) = meters.rail_telemetry.get(&z.id) {
                                    return rm.rms_db;
                                }
                            }
                            meters.post_rms_db
                        };

                        let bus_w = ((left_w - 60.0) / 4.0).max(120.0);
                        let buses = [
                            ("SUB L/R", rail_db(0)),
                            ("LOW L/R", rail_db(1)),
                            ("MID L/R", rail_db(2)),
                            ("HF L/R", rail_db(3)),
                        ];

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            for (i, &(name, db)) in buses.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                ui.allocate_ui_with_layout(
                                    Vec2::new(bus_w, 50.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(bus_w);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(name)
                                                    .size(11.0)
                                                    .strong()
                                                    .color(Color32::from_rgb(203, 213, 225)),
                                            );
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                let txt = if db <= -90.0 {
                                                    "-inf dB".to_string()
                                                } else {
                                                    format!("{:.1} dB", db)
                                                };
                                                ui.label(
                                                    egui::RichText::new(txt)
                                                        .monospace()
                                                        .size(11.0)
                                                        .strong()
                                                        .color(if db > -90.0 { ACCENT_EMERALD } else { TEXT_MUTED }),
                                                );
                                            });
                                        });
                                        ui.add_space(5.0);
                                        horizontal_led_meter(ui, db, bus_w - 4.0, 18.0, 16);
                                    },
                                );
                            }
                        });
                    });
                },
            );

            // RIGHT: SYSTEM HEALTH (DSP/RAM · Engine · Clock)
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 108.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(right_w);
                    rack_card(ui, ACCENT_VIOLET, |ui| {
                        ui.horizontal(|ui| {
                            let (bar, _) = ui.allocate_exact_size(Vec2::new(4.0, 14.0), Sense::hover());
                            ui.painter().rect_filled(bar, CornerRadius::same(2), ACCENT_VIOLET_BRIGHT);
                            ui.label(
                                egui::RichText::new("SYSTEM HEALTH")
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });
                        ui.add_space(10.0);

                        let col_w = ((right_w - 36.0) / 3.0).max(74.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            // Metric 1: DSP Load & RAM
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 50.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.label(egui::RichText::new("DSP / RAM").size(10.0).color(TEXT_MUTED));
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{:.1}%",
                                            if engine_running { diag.cpu_load_pct } else { 0.0 }
                                        ))
                                        .monospace()
                                        .size(13.0)
                                        .strong()
                                        .color(ACCENT_EMERALD),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!("{:.0} MB", ram_mb))
                                            .monospace()
                                            .size(9.5)
                                            .color(ACCENT_VIOLET_BRIGHT),
                                    );
                                },
                            );

                            // Metric 2: Driver Mode
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 50.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.label(egui::RichText::new("Driver").size(10.0).color(TEXT_MUTED));
                                    ui.label(
                                        egui::RichText::new(render_mode.to_uppercase())
                                            .monospace()
                                            .size(12.5)
                                            .strong()
                                            .color(ACCENT_EMERALD),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!("{} miss", diag.deadline_misses))
                                            .monospace()
                                            .size(9.5)
                                            .color(TEXT_MUTED),
                                    );
                                },
                            );

                            // Metric 3: Sample Clock
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 50.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.label(egui::RichText::new("Clock").size(10.0).color(TEXT_MUTED));
                                    ui.label(
                                        egui::RichText::new(format!("{} kHz ✓", sample_rate / 1000))
                                            .monospace()
                                            .size(12.5)
                                            .strong()
                                            .color(ACCENT_EMERALD),
                                    );
                                    ui.label(
                                        egui::RichText::new("64-bit Sync")
                                            .monospace()
                                            .size(9.5)
                                            .color(ACCENT_CYAN),
                                    );
                                },
                            );
                        });
                    });
                },
            );
        });
    });
}
