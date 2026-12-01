//! Custom GPU-accelerated hardware studio widgets for HKM Audio System v2.0.
//!
//! All controls render directly via `egui::Painter` on the GPU with zero HTML/CSS
//! overhead, zero layout thrash, and pro-audio tactile behavior (vertical drag,
//! Shift fine-tune, double-click reset to default).

use crate::state::ConsoleStage;
use egui::{
    Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2,
};
use std::f32::consts::PI;

// Studio hardware color tokens
pub const BG_CHASSIS: Color32 = Color32::from_rgb(6, 11, 20);
pub const BG_PANEL: Color32 = Color32::from_rgb(11, 18, 34);
pub const BG_PANEL_DARK: Color32 = Color32::from_rgb(8, 13, 25);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(30, 41, 59);
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(34, 211, 238);
pub const ACCENT_EMERALD: Color32 = Color32::from_rgb(16, 185, 129);
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const ACCENT_FUCHSIA: Color32 = Color32::from_rgb(192, 132, 252);
pub const ACCENT_ROSE: Color32 = Color32::from_rgb(251, 113, 133);
pub const ACCENT_SKY: Color32 = Color32::from_rgb(56, 189, 248);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CHASSIS;
    visuals.panel_fill = BG_CHASSIS;
    visuals.extreme_bg_color = Color32::from_rgb(4, 8, 15);
    visuals.faint_bg_color = BG_PANEL_DARK;
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(15, 23, 42);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(51, 65, 85));
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(22, 34, 58);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_CYAN);
    visuals.widgets.active.bg_fill = Color32::from_rgb(14, 116, 144);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, ACCENT_CYAN);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(34, 211, 238, 60);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_CYAN);
    ctx.set_visuals(visuals);
}

/// Studio module card frame.
pub fn rack_card(ui: &mut Ui, accent: Color32, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 80),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, add_contents);
}

/// Tactile illuminated studio push-button.
pub fn console_button(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    disabled: bool,
) -> Response {
    let fill = if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 58)
    } else {
        Color32::from_rgb(13, 20, 34)
    };
    let stroke = if active {
        Stroke::new(1.2_f32, accent)
    } else {
        Stroke::new(1.0_f32, Color32::from_rgb(45, 58, 79))
    };
    let text_color = if active {
        Color32::WHITE
    } else {
        TEXT_MUTED
    };
    ui.add_enabled(
        !disabled,
        egui::Button::new(
            egui::RichText::new(label)
                .monospace()
                .size(10.5)
                .strong()
                .color(text_color),
        )
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6)),
    )
}

/// GPU-painted pro-audio rotary knob with glowing value arc, Shift fine-tune, and double-click reset.
#[allow(clippy::too_many_arguments)]
pub fn rotary_knob(
    ui: &mut Ui,
    label: &str,
    value: &mut f64,
    min: f64,
    max: f64,
    default_val: f64,
    unit: &str,
    accent: Color32,
    size: f32,
    disabled: bool,
) -> bool {
    let mut changed = false;
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(label)
                .monospace()
                .size(9.5)
                .strong()
                .color(TEXT_MUTED),
        );

        let sense = if disabled {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        };
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);

        if !disabled {
            if resp.double_clicked() {
                if (*value - default_val).abs() > 1e-6 {
                    *value = default_val;
                    changed = true;
                }
            } else if resp.dragged() {
                let fine = ui.input(|i| i.modifiers.shift);
                let sens = if fine { 0.0012 } else { 0.0055 };
                let dy = -resp.drag_delta().y as f64;
                let range = (max - min).max(1e-6);
                let next = (*value + dy * range * sens).clamp(min, max);
                if (next - *value).abs() > 1e-6 {
                    *value = next;
                    changed = true;
                }
            }
        }

        let painter = ui.painter();
        let center = rect.center();
        let r_outer = size * 0.45;
        let r_body = size * 0.34;
        let start_ang = 0.75 * PI; // 135 deg (bottom-left)
        let sweep = 1.5 * PI; // 270 deg clockwise
        let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;

        // Background track arc
        let track_pts: Vec<Pos2> = (0..=28)
            .map(|i| {
                let a = start_ang + sweep * (i as f32 / 28.0);
                Pos2::new(center.x + a.cos() * r_outer, center.y + a.sin() * r_outer)
            })
            .collect();
        painter.add(Shape::line(
            track_pts,
            Stroke::new(3.2_f32, Color32::from_rgb(24, 34, 52)),
        ));

        // Glowing active value arc
        let active_steps = ((norm * 28.0).round() as usize).max(1);
        let arc_color = if disabled {
            Color32::from_rgb(71, 85, 105)
        } else {
            accent
        };
        if norm > 0.004 {
            let val_pts: Vec<Pos2> = (0..=active_steps)
                .map(|i| {
                    let a = start_ang + sweep * norm * (i as f32 / active_steps as f32);
                    Pos2::new(center.x + a.cos() * r_outer, center.y + a.sin() * r_outer)
                })
                .collect();
            painter.add(Shape::line(val_pts, Stroke::new(3.4_f32, arc_color)));
        }

        // Machined metallic knob cap
        let cap_fill = if resp.hovered() && !disabled {
            Color32::from_rgb(28, 39, 58)
        } else {
            Color32::from_rgb(17, 24, 39)
        };
        painter.circle_filled(center, r_body, cap_fill);
        painter.circle_stroke(
            center,
            r_body,
            Stroke::new(
                1.2_f32,
                if resp.dragged() {
                    arc_color
                } else {
                    Color32::from_rgb(56, 72, 98)
                },
            ),
        );

        // Indicator notch
        let cur_ang = start_ang + sweep * norm;
        let p0 = Pos2::new(
            center.x + cur_ang.cos() * (r_body * 0.25),
            center.y + cur_ang.sin() * (r_body * 0.25),
        );
        let p1 = Pos2::new(
            center.x + cur_ang.cos() * (r_body * 0.84),
            center.y + cur_ang.sin() * (r_body * 0.84),
        );
        painter.line_segment([p0, p1], Stroke::new(2.2_f32, arc_color));

        // Value readout
        let txt = if max >= 1000.0 && *value >= 1000.0 && unit == "Hz" {
            format!("{:.1}k", *value / 1000.0)
        } else if (max - min) >= 100.0 {
            format!("{:.0}{}", *value, if unit.is_empty() { "" } else { unit })
        } else {
            format!("{:.1}{}", *value, if unit.is_empty() { "" } else { unit })
        };
        ui.label(
            egui::RichText::new(txt)
                .monospace()
                .size(10.0)
                .strong()
                .color(if disabled { TEXT_MUTED } else { arc_color }),
        );
    });
    changed
}

/// Vertical studio channel fader (-60..+12 dB) with double-click unity (0.0 dB) reset.
pub fn vertical_fader(
    ui: &mut Ui,
    value_db: &mut f64,
    min_db: f64,
    max_db: f64,
    height: f32,
    accent: Color32,
    disabled: bool,
) -> bool {
    let mut changed = false;
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(38.0, height), sense);

    if !disabled {
        if resp.double_clicked() {
            if value_db.abs() > 1e-6 {
                *value_db = 0.0;
                changed = true;
            }
        } else if resp.dragged() {
            let fine = ui.input(|i| i.modifiers.shift);
            let mult = if fine { 0.25 } else { 1.0 };
            let dy = -resp.drag_delta().y as f64;
            let next = (*value_db + (dy / height as f64) * (max_db - min_db) * mult)
                .clamp(min_db, max_db);
            if (next - *value_db).abs() > 1e-6 {
                *value_db = next;
                changed = true;
            }
        }
    }

    let painter = ui.painter();
    let cx = rect.center().x;
    let top = rect.top() + 12.0;
    let bot = rect.bottom() - 12.0;
    let track_h = (bot - top).max(1.0);

    // Recessed fader slot
    let slot = Rect::from_center_size(Pos2::new(cx, (top + bot) * 0.5), Vec2::new(6.0, track_h));
    painter.rect_filled(slot, CornerRadius::same(3), Color32::from_rgb(4, 8, 15));
    painter.rect_stroke(
        slot,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, Color32::from_rgb(30, 41, 59)),
        egui::StrokeKind::Inside,
    );

    // Unity 0 dB tick mark
    let zero_norm = ((0.0 - min_db) / (max_db - min_db)).clamp(0.0, 1.0) as f32;
    let zero_y = bot - zero_norm * track_h;
    painter.line_segment(
        [Pos2::new(rect.left() + 2.0, zero_y), Pos2::new(rect.right() - 2.0, zero_y)],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(16, 185, 129, 120)),
    );

    // Active glowing fill below handle
    let norm = ((*value_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0) as f32;
    let y = bot - norm * track_h;
    let fill_rect = Rect::from_min_max(Pos2::new(cx - 2.2, y), Pos2::new(cx + 2.2, bot));
    painter.rect_filled(fill_rect, CornerRadius::same(2), accent);

    // Machined metallic fader cap
    let cap = Rect::from_center_size(Pos2::new(cx, y), Vec2::new(28.0, 16.0));
    painter.rect_filled(cap, CornerRadius::same(3), Color32::from_rgb(30, 41, 59));
    painter.rect_stroke(
        cap,
        CornerRadius::same(3),
        Stroke::new(1.2_f32, if resp.dragged() { accent } else { Color32::from_rgb(100, 116, 139) }),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [Pos2::new(cap.left() + 4.0, y), Pos2::new(cap.right() - 4.0, y)],
        Stroke::new(2.0_f32, accent),
    );
    changed
}

/// Hardware 20-segment LED dBFS meter with peak hold.
pub fn segmented_led_meter(
    ui: &mut Ui,
    rms_db: f32,
    peak_db: f32,
    height: f32,
    width: f32,
    segments: usize,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(4, 7, 13));

    let segs = segments.max(8);
    let gap = 2.0;
    let seg_h = ((rect.height() - gap * (segs as f32 + 1.0)) / segs as f32).max(1.5);
    let rms_norm = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let peak_norm = ((peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let peak_seg = ((peak_norm * segs as f32).floor() as usize).min(segs - 1);

    for i in 0..segs {
        let frac = (i as f32 + 0.5) / segs as f32;
        let lit = frac <= rms_norm || (peak_db > -58.0 && i == peak_seg);
        let base_col = if frac >= 0.90 {
            ACCENT_ROSE
        } else if frac >= 0.72 {
            ACCENT_AMBER
        } else {
            ACCENT_EMERALD
        };
        let col = if lit {
            base_col
        } else {
            Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), 26)
        };
        let y_bot = rect.bottom() - gap - (i as f32) * (seg_h + gap);
        let seg_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, y_bot - seg_h),
            Pos2::new(rect.right() - 2.0, y_bot),
        );
        painter.rect_filled(seg_rect, CornerRadius::same(1), col);
    }
}

/// High-contrast 6-stage interlocking chevron pipeline bar (exact HKM console design!).
pub fn chevron_pipeline_bar(ui: &mut Ui, active: &mut ConsoleStage, engine_running: bool) {
    let total_w = ui.available_width().max(600.0);
    let h = 44.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
    let n = ConsoleStage::ALL.len();
    let tip = 14.0_f32;
    let overlap = 6.0_f32;
    let seg_w = (total_w + overlap * (n as f32 - 1.0)) / n as f32;

    let stage_colors = [
        (ACCENT_CYAN, Color32::from_rgb(10, 44, 62), Color32::from_rgb(15, 29, 46)),
        (Color32::from_rgb(129, 140, 248), Color32::from_rgb(28, 30, 74), Color32::from_rgb(17, 23, 44)),
        (ACCENT_EMERALD, Color32::from_rgb(9, 52, 46), Color32::from_rgb(14, 29, 39)),
        (ACCENT_AMBER, Color32::from_rgb(62, 42, 12), Color32::from_rgb(24, 27, 42)),
        (ACCENT_FUCHSIA, Color32::from_rgb(54, 22, 68), Color32::from_rgb(22, 23, 44)),
        (ACCENT_SKY, Color32::from_rgb(12, 46, 72), Color32::from_rgb(15, 27, 45)),
    ];

    let painter = ui.painter();
    for (idx, stage) in ConsoleStage::ALL.iter().enumerate() {
        let x0 = full_rect.left() + idx as f32 * (seg_w - overlap);
        let x1 = x0 + seg_w;
        let y0 = full_rect.top() + 2.0;
        let y1 = full_rect.bottom() - 2.0;
        let ym = (y0 + y1) * 0.5;

        let seg_rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
        let resp = ui.interact(seg_rect, ui.id().with(("stage_chevron", idx)), Sense::click());
        if resp.clicked() {
            *active = *stage;
        }

        let is_active = *active == *stage;
        let (accent, active_fill, idle_fill) = stage_colors[idx];
        let fill = if is_active {
            active_fill
        } else if resp.hovered() {
            Color32::from_rgb(
                idle_fill.r().saturating_add(12),
                idle_fill.g().saturating_add(16),
                idle_fill.b().saturating_add(22),
            )
        } else {
            idle_fill
        };
        let border = if is_active {
            Stroke::new(1.8_f32, accent)
        } else {
            Stroke::new(1.0_f32, Color32::from_rgb(44, 59, 82))
        };

        let pts = if idx == 0 {
            vec![
                Pos2::new(x0, y0),
                Pos2::new(x1 - tip, y0),
                Pos2::new(x1, ym),
                Pos2::new(x1 - tip, y1),
                Pos2::new(x0, y1),
            ]
        } else if idx == n - 1 {
            vec![
                Pos2::new(x0, y0),
                Pos2::new(x1, y0),
                Pos2::new(x1, y1),
                Pos2::new(x0, y1),
                Pos2::new(x0 + tip, ym),
            ]
        } else {
            vec![
                Pos2::new(x0, y0),
                Pos2::new(x1 - tip, y0),
                Pos2::new(x1, ym),
                Pos2::new(x1 - tip, y1),
                Pos2::new(x0, y1),
                Pos2::new(x0 + tip, ym),
            ]
        };

        painter.add(Shape::convex_polygon(pts.clone(), fill, border));

        // Number badge + Title + Subtitle
        let pad_left = if idx == 0 { 16.0 } else { 24.0 };
        let badge_c = Pos2::new(x0 + pad_left, ym);
        painter.circle_filled(
            badge_c,
            9.5,
            if is_active {
                accent
            } else {
                Color32::from_rgb(30, 41, 59)
            },
        );
        painter.text(
            badge_c,
            Align2::CENTER_CENTER,
            format!("{}", stage.number()),
            FontId::monospace(10.5),
            if is_active { Color32::BLACK } else { Color32::WHITE },
        );

        let tx = badge_c.x + 15.0;
        painter.text(
            Pos2::new(tx, ym - 6.5),
            Align2::LEFT_CENTER,
            stage.title(),
            FontId::monospace(11.5),
            if is_active { Color32::WHITE } else { Color32::from_rgb(203, 213, 225) },
        );
        painter.text(
            Pos2::new(tx, ym + 8.5),
            Align2::LEFT_CENTER,
            stage.subtitle(),
            FontId::monospace(9.5),
            if is_active { accent } else { TEXT_MUTED },
        );

        if idx == 0 && engine_running {
            painter.circle_filled(Pos2::new(x1 - tip - 10.0, ym), 4.0, ACCENT_EMERALD);
        }
    }
}

/// GPU-accelerated log-frequency spectrum & EQ/Crossover transfer curve plot (20 Hz – 20 kHz).
pub fn frequency_plot(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    curve_db: Option<&[(f32, f32)]>,
    curve_color: Color32,
    title: &str,
) {
    let w = ui.available_width().max(260.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(5, 9, 17));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad_l = 34.0;
    let pad_r = 12.0;
    let pad_t = 22.0;
    let pad_b = 20.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_l, rect.top() + pad_t),
        Pos2::new(rect.right() - pad_r, rect.bottom() - pad_b),
    );

    let f_min = 20.0_f32.ln();
    let f_max = 20_000.0_f32.ln();
    let hz_to_x = |hz: f32| -> f32 {
        let t = ((hz.clamp(20.0, 20_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0);
        plot.left() + t * plot.width()
    };

    // Grid lines
    let grid_hz = [30.0, 60.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
    for hz in grid_hz {
        let x = hz_to_x(hz);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(17, 27, 45)),
        );
        let lbl = if hz >= 1000.0 {
            format!("{}k", (hz / 1000.0) as u32)
        } else {
            format!("{}", hz as u32)
        };
        painter.text(
            Pos2::new(x, rect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(8.5),
            TEXT_MUTED,
        );
    }

    // Horizontal dB lines (-18 .. +18 dB for EQ curve, or -90..0 dB for RTA)
    for db in [-18.0_f32, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
        let norm = (db + 18.0) / 36.0;
        let y = plot.bottom() - norm * plot.height();
        let col = if db.abs() < 0.1 {
            Color32::from_rgb(51, 65, 85)
        } else {
            Color32::from_rgb(17, 27, 45)
        };
        painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0_f32, col));
        painter.text(
            Pos2::new(rect.left() + 16.0, y),
            Align2::CENTER_CENTER,
            format!("{:+.0}", db),
            FontId::monospace(8.5),
            TEXT_MUTED,
        );
    }

    // Live RTA FFT spectrum backdrop (mapped -96..0 dB onto plot height)
    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(200);
        let step = (rta_freqs.len() / 180).max(1);
        for i in (1..rta_freqs.len()).step_by(step) {
            let hz = rta_freqs[i];
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let db = rta_post_db[i].clamp(-96.0, 0.0);
            let norm = (db + 96.0) / 96.0;
            pts.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
        }
        if pts.len() >= 2 {
            painter.add(Shape::line(
                pts,
                Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(34, 211, 238, 125)),
            ));
        }
    }

    // Transfer curve overlay (EQ / Crossover response in ±18 dB)
    if let Some(pts_hz_db) = curve_db {
        if pts_hz_db.len() >= 2 {
            let pts: Vec<Pos2> = pts_hz_db
                .iter()
                .map(|&(hz, db)| {
                    let norm = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0);
                    Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height())
                })
                .collect();
            painter.add(Shape::line(pts, Stroke::new(2.2_f32, curve_color)));
        }
    }

    painter.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 11.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(10.0),
        curve_color,
    );
}
