//! Custom GPU-accelerated pro-broadcast hardware widgets for HKM Audio System v2.0.
//!
//! Styled directly after the obsidian-slate + electric-violet + neon-cyan + vivid-emerald
//! broadcast console design language. Every widget allocates an exact compact bounding box
//! so multi-column racks never clip or overlap.

use crate::state::ConsoleTab;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Pos2, Rect, Response, Sense, Shape,
    Stroke, Ui, Vec2,
};
use std::f32::consts::PI;

// Broadcast Obsidian + Electric Violet + Neon Cyan + Vivid Emerald palette
pub const BG_CHASSIS: Color32 = Color32::from_rgb(13, 17, 29);
pub const BG_HEADER: Color32 = Color32::from_rgb(17, 22, 36);
pub const BG_TABBAR: Color32 = Color32::from_rgb(20, 26, 43);
pub const BG_PANEL: Color32 = Color32::from_rgb(20, 26, 42);
pub const BG_PANEL_DARK: Color32 = Color32::from_rgb(15, 20, 34);
pub const BG_SUBCOL: Color32 = Color32::from_rgb(15, 20, 35);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 52, 77);
pub const BORDER_BRIGHT: Color32 = Color32::from_rgb(64, 79, 114);

pub const ACCENT_VIOLET: Color32 = Color32::from_rgb(124, 58, 237);
pub const ACCENT_VIOLET_BRIGHT: Color32 = Color32::from_rgb(167, 139, 250);
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
pub const ACCENT_EMERALD: Color32 = Color32::from_rgb(34, 197, 94);
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const ACCENT_FUCHSIA: Color32 = Color32::from_rgb(192, 132, 252);
pub const ACCENT_INDIGO: Color32 = Color32::from_rgb(129, 140, 248);
pub const ACCENT_ROSE: Color32 = Color32::from_rgb(244, 63, 94);
pub const ACCENT_SKY: Color32 = Color32::from_rgb(56, 189, 248);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CHASSIS;
    visuals.panel_fill = BG_CHASSIS;
    visuals.extreme_bg_color = Color32::from_rgb(10, 14, 24);
    visuals.faint_bg_color = BG_PANEL_DARK;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(24, 32, 52);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(24, 32, 52);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(32, 42, 68);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(32, 42, 68);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.active.bg_fill = ACCENT_VIOLET;
    visuals.widgets.active.weak_bg_fill = ACCENT_VIOLET;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.open.bg_fill = Color32::from_rgb(32, 42, 68);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgb(32, 42, 68);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(124, 58, 237, 110);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);
    ctx.set_visuals(visuals);
}

/// Studio module card frame with crisp hairline slate-indigo border.
pub fn rack_card(ui: &mut Ui, accent: Color32, add_contents: impl FnOnce(&mut Ui)) {
    let border = Color32::from_rgba_unmultiplied(
        ((accent.r() as u16 + BORDER_SUBTLE.r() as u16 * 2) / 3) as u8,
        ((accent.g() as u16 + BORDER_SUBTLE.g() as u16 * 2) / 3) as u8,
        ((accent.b() as u16 + BORDER_SUBTLE.b() as u16 * 2) / 3) as u8,
        220,
    );
    egui::Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::same(11))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

/// Recessed vertical hardware sub-column (`INPUT`, `TONE EQ`, `DYNAMICS`).
pub fn sub_column_card(
    ui: &mut Ui,
    title: &str,
    accent: Color32,
    width: f32,
    add_contents: impl FnOnce(&mut Ui),
) {
    egui::Frame::new()
        .fill(BG_SUBCOL)
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 75),
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(6, 8))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(title)
                        .monospace()
                        .size(9.5)
                        .strong()
                        .color(accent),
                );
                ui.add_space(4.0);
                add_contents(ui);
            });
        });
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
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 72)
    } else {
        Color32::from_rgb(24, 31, 50)
    };
    let stroke = if active {
        Stroke::new(1.2_f32, accent)
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    let text_color = if active { Color32::WHITE } else { TEXT_MUTED };
    ui.add_enabled(
        !disabled,
        egui::Button::new(
            egui::RichText::new(label)
                .monospace()
                .size(10.0)
                .strong()
                .color(text_color),
        )
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6)),
    )
}

/// Fixed-width pedalboard tile button matching the 4×3 FX Inserts Bay.
pub fn pedal_tile(
    ui: &mut Ui,
    label: &str,
    engaged: bool,
    selected: bool,
    accent: Color32,
    width: f32,
) -> Response {
    let fill = if engaged {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 65)
    } else if selected {
        Color32::from_rgb(31, 39, 64)
    } else {
        Color32::from_rgb(18, 24, 40)
    };
    let stroke = if engaged {
        Stroke::new(1.3_f32, accent)
    } else if selected {
        Stroke::new(1.2_f32, ACCENT_VIOLET_BRIGHT)
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    let dot = if engaged { "● " } else { "○ " };
    let text_col = if engaged {
        Color32::WHITE
    } else if selected {
        ACCENT_VIOLET_BRIGHT
    } else {
        TEXT_MUTED
    };
    ui.add_sized(
        Vec2::new(width, 28.0),
        egui::Button::new(
            egui::RichText::new(format!("{dot}{label}"))
                .monospace()
                .size(10.0)
                .strong()
                .color(text_col),
        )
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6)),
    )
}

/// Full-width 9-tab hardware navigation strip right below the top bar (exact mockup style!).
pub fn top_nav_tab_bar(ui: &mut Ui, active: &mut ConsoleTab) {
    let total_w = ui.available_width().max(720.0);
    let h = 38.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::ZERO, BG_TABBAR);
    painter.line_segment(
        [
            Pos2::new(rect.left(), rect.bottom()),
            Pos2::new(rect.right(), rect.bottom()),
        ],
        Stroke::new(1.0_f32, BORDER_SUBTLE),
    );

    let n = ConsoleTab::ALL.len();
    let tab_w = total_w / n as f32;

    for (i, tab) in ConsoleTab::ALL.iter().enumerate() {
        let x0 = rect.left() + i as f32 * tab_w;
        let x1 = x0 + tab_w;
        let trect = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        let resp = ui.interact(trect, ui.id().with(("top_tab", i)), Sense::click());
        if resp.clicked() {
            *active = *tab;
        }

        let is_active = *active == *tab;
        if is_active {
            // Solid electric violet fill with bright top highlight (matches mockup HOME tab!)
            painter.rect_filled(trect, CornerRadius::same(4), ACCENT_VIOLET);
            painter.line_segment(
                [
                    Pos2::new(trect.left() + 2.0, trect.top() + 1.0),
                    Pos2::new(trect.right() - 2.0, trect.top() + 1.0),
                ],
                Stroke::new(2.0_f32, ACCENT_VIOLET_BRIGHT),
            );
        } else if resp.hovered() {
            painter.rect_filled(
                trect,
                CornerRadius::ZERO,
                Color32::from_rgb(28, 36, 58),
            );
        }

        // Subtle vertical divider between inactive tabs
        if i > 0 && !is_active {
            painter.line_segment(
                [
                    Pos2::new(x0, rect.top() + 8.0),
                    Pos2::new(x0, rect.bottom() - 8.0),
                ],
                Stroke::new(1.0_f32, Color32::from_rgb(35, 44, 66)),
            );
        }

        let text_col = if is_active {
            Color32::WHITE
        } else if resp.hovered() {
            TEXT_PRIMARY
        } else {
            Color32::from_rgb(180, 193, 214)
        };
        let label = format!("{}  {}", tab.icon(), tab.label());
        painter.text(
            trect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(11.5),
            text_col,
        );
    }
}

/// GPU-painted waveform brand badge (left of `AUDIO SYSTEM` in the header).
pub fn paint_brand_waveform(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 22.0), Sense::hover());
    let p = ui.painter();
    let cy = rect.center().y;
    let pts = [
        Pos2::new(rect.left() + 1.0, cy),
        Pos2::new(rect.left() + 5.0, cy),
        Pos2::new(rect.left() + 8.0, cy - 8.0),
        Pos2::new(rect.left() + 11.5, cy + 8.0),
        Pos2::new(rect.left() + 15.0, cy - 5.0),
        Pos2::new(rect.left() + 18.0, cy + 5.0),
        Pos2::new(rect.left() + 21.0, cy),
        Pos2::new(rect.right() - 1.0, cy),
    ];
    p.add(Shape::line(
        pts.to_vec(),
        Stroke::new(2.2_f32, ACCENT_VIOLET_BRIGHT),
    ));
}

/// Horizontal segmented LED bar meter (used inside `SYSTEM OVERVIEW` cards, `LIVE OUTPUTS`, and header).
pub fn horizontal_led_meter(
    ui: &mut Ui,
    db: f32,
    width: f32,
    height: f32,
    segments: usize,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    paint_horizontal_led_meter(ui.painter(), rect, db, segments);
}

pub fn paint_horizontal_led_meter(
    painter: &egui::Painter,
    rect: Rect,
    db: f32,
    segments: usize,
) {
    let segs = segments.max(6);
    let gap = 2.5_f32;
    let seg_w = ((rect.width() - gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);
    let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let lit_count = (norm * segs as f32).round() as usize;

    for i in 0..segs {
        let x0 = rect.left() + i as f32 * (seg_w + gap);
        let srect = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x0 + seg_w, rect.bottom()));
        let frac = (i as f32 + 1.0) / segs as f32;
        let base_col = if frac > 0.92 {
            ACCENT_ROSE
        } else if frac > 0.78 {
            ACCENT_AMBER
        } else {
            ACCENT_EMERALD
        };
        let col = if i < lit_count {
            base_col
        } else {
            Color32::from_rgb(35, 45, 65)
        };
        painter.rect_filled(srect, CornerRadius::same(1), col);
    }
}

/// GPU-painted pro-audio rotary knob inside a STRICT compact bounding box.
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
    let box_w = (size + 26.0).max(74.0);
    let box_h = size + 34.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(box_w, box_h), Sense::hover());

    let dial_center = Pos2::new(full_rect.center().x, full_rect.top() + 14.0 + size * 0.5);
    let dial_rect = Rect::from_center_size(dial_center, Vec2::splat(size));
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let resp = ui.interact(
        dial_rect,
        ui.id().with((
            "knob",
            label,
            full_rect.left().to_bits(),
            full_rect.top().to_bits(),
        )),
        sense,
    );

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
    let r_outer = size * 0.45;
    let r_body = size * 0.34;
    let start_ang = 0.75 * PI;
    let sweep = 1.5 * PI;
    let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;

    painter.text(
        Pos2::new(full_rect.center().x, full_rect.top() + 6.5),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(9.5),
        if disabled {
            Color32::from_rgb(100, 116, 139)
        } else {
            Color32::from_rgb(196, 208, 226)
        },
    );

    let track_pts: Vec<Pos2> = (0..=28)
        .map(|i| {
            let a = start_ang + sweep * (i as f32 / 28.0);
            Pos2::new(
                dial_center.x + a.cos() * r_outer,
                dial_center.y + a.sin() * r_outer,
            )
        })
        .collect();
    painter.add(Shape::line(
        track_pts,
        Stroke::new(3.2_f32, Color32::from_rgb(30, 40, 62)),
    ));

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
                Pos2::new(
                    dial_center.x + a.cos() * r_outer,
                    dial_center.y + a.sin() * r_outer,
                )
            })
            .collect();
        painter.add(Shape::line(val_pts, Stroke::new(3.5_f32, arc_color)));
    }

    let cap_fill = if resp.hovered() && !disabled {
        Color32::from_rgb(35, 45, 70)
    } else {
        Color32::from_rgb(22, 30, 48)
    };
    painter.circle_filled(dial_center, r_body, cap_fill);
    painter.circle_stroke(
        dial_center,
        r_body,
        Stroke::new(
            1.2_f32,
            if resp.dragged() {
                arc_color
            } else {
                BORDER_BRIGHT
            },
        ),
    );

    let cur_ang = start_ang + sweep * norm;
    let p0 = Pos2::new(
        dial_center.x + cur_ang.cos() * (r_body * 0.22),
        dial_center.y + cur_ang.sin() * (r_body * 0.22),
    );
    let p1 = Pos2::new(
        dial_center.x + cur_ang.cos() * (r_body * 0.85),
        dial_center.y + cur_ang.sin() * (r_body * 0.85),
    );
    painter.line_segment([p0, p1], Stroke::new(2.2_f32, arc_color));

    let txt = if max >= 1000.0 && *value >= 1000.0 && unit == "Hz" {
        format!("{:.1}k", *value / 1000.0)
    } else if (max - min) >= 100.0 {
        format!("{:.0}{}", *value, if unit.is_empty() { "" } else { unit })
    } else if min < 0.0 && max > 0.0 && unit == "dB" {
        format!("{:+.1} dB", *value)
    } else {
        format!("{:.1}{}", *value, if unit.is_empty() { "" } else { unit })
    };
    painter.text(
        Pos2::new(full_rect.center().x, full_rect.bottom() - 7.0),
        Align2::CENTER_CENTER,
        txt,
        FontId::monospace(9.5),
        if disabled { TEXT_MUTED } else { arc_color },
    );

    changed
}

/// Circular Channel Gain ring readout.
pub fn channel_gain_ring(ui: &mut Ui, gain_db: f64, width: f32) {
    let h = 68.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    let painter = ui.painter();
    let c = Pos2::new(rect.center().x, rect.top() + 26.0);
    let r = 22.0;

    painter.circle_filled(c, r, BG_PANEL_DARK);
    painter.circle_stroke(c, r, Stroke::new(2.6_f32, ACCENT_EMERALD));
    painter.text(
        c,
        Align2::CENTER_CENTER,
        format!("{:+.1}", gain_db),
        FontId::monospace(11.0),
        ACCENT_EMERALD,
    );
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 8.0),
        Align2::CENTER_CENTER,
        "CHANNEL GAIN (DB)",
        FontId::monospace(8.5),
        TEXT_MUTED,
    );
}

/// Vertical studio channel fader (-60..+12 dB) with dB scale ticks & double-click unity reset.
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
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(56.0, height), sense);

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
    let cx = rect.left() + 36.0;
    let top = rect.top() + 12.0;
    let bot = rect.bottom() - 12.0;
    let track_h = (bot - top).max(1.0);

    for &mark in &[10.0, 5.0, 0.0, -6.0, -12.0, -24.0, -36.0, -48.0] {
        if mark < min_db || mark > max_db {
            continue;
        }
        let n = ((mark - min_db) / (max_db - min_db)).clamp(0.0, 1.0) as f32;
        let my = bot - n * track_h;
        let col = if mark.abs() < 0.1 {
            ACCENT_EMERALD
        } else {
            Color32::from_rgb(100, 116, 139)
        };
        painter.text(
            Pos2::new(rect.left() + 18.0, my),
            Align2::RIGHT_CENTER,
            if mark > 0.0 {
                format!("+{:.0}", mark)
            } else {
                format!("{:.0}", mark)
            },
            FontId::monospace(8.0),
            col,
        );
        painter.line_segment(
            [Pos2::new(rect.left() + 21.0, my), Pos2::new(cx - 7.0, my)],
            Stroke::new(1.0_f32, col),
        );
    }

    let slot = Rect::from_center_size(Pos2::new(cx, (top + bot) * 0.5), Vec2::new(6.0, track_h));
    painter.rect_filled(slot, CornerRadius::same(3), Color32::from_rgb(10, 14, 24));
    painter.rect_stroke(
        slot,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let norm = ((*value_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0) as f32;
    let y = bot - norm * track_h;
    let fill_rect = Rect::from_min_max(Pos2::new(cx - 2.2, y), Pos2::new(cx + 2.2, bot));
    painter.rect_filled(fill_rect, CornerRadius::same(2), accent);

    let cap = Rect::from_center_size(Pos2::new(cx, y), Vec2::new(26.0, 14.0));
    painter.rect_filled(cap, CornerRadius::same(3), Color32::from_rgb(38, 49, 74));
    painter.rect_stroke(
        cap,
        CornerRadius::same(3),
        Stroke::new(1.2_f32, if resp.dragged() { accent } else { BORDER_BRIGHT }),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [Pos2::new(cap.left() + 4.0, y), Pos2::new(cap.right() - 4.0, y)],
        Stroke::new(2.0_f32, accent),
    );
    changed
}

/// Hardware vertical segmented LED dBFS meter with peak hold.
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
    painter.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(10, 14, 24));
    painter.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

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
            Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), 28)
        };
        let y_bot = rect.bottom() - gap - (i as f32) * (seg_h + gap);
        let seg_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, y_bot - seg_h),
            Pos2::new(rect.right() - 2.0, y_bot),
        );
        painter.rect_filled(seg_rect, CornerRadius::same(1), col);
    }
}

/// GPU-accelerated log-frequency RTA Spectrum & EQ/Crossover transfer curve plot (20 Hz – 20 kHz).
#[allow(clippy::too_many_arguments)]
pub fn frequency_plot(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    curve_db: Option<&[(f32, f32)]>,
    band_dots: Option<&[(f32, f32, usize, bool)]>,
    curve_color: Color32,
    title: &str,
) {
    let w = ui.available_width().max(260.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(12, 16, 28));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad_l = 36.0;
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

    for hz in [30.0, 60.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = hz_to_x(hz);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(26, 34, 54)),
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

    for db in [-18.0_f32, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
        let norm = (db + 18.0) / 36.0;
        let y = plot.bottom() - norm * plot.height();
        let col = if db.abs() < 0.1 {
            BORDER_BRIGHT
        } else {
            Color32::from_rgb(26, 34, 54)
        };
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, col),
        );
        painter.text(
            Pos2::new(rect.left() + 17.0, y),
            Align2::CENTER_CENTER,
            format!("{:+.0}", db),
            FontId::monospace(8.5),
            TEXT_MUTED,
        );
    }

    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(200);
        let step = (rta_freqs.len() / 180).max(1);
        for i in (1..rta_freqs.len()).step_by(step) {
            let hz = rta_freqs[i];
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let db = rta_post_db[i].clamp(-100.0, 12.0);
            let norm = ((db + 100.0) / 112.0).clamp(0.0, 1.0);
            pts.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
        }
        if pts.len() >= 2 {
            let fill_col = Color32::from_rgba_unmultiplied(56, 189, 248, 24);
            for p in pts.iter().step_by(2) {
                painter.line_segment(
                    [*p, Pos2::new(p.x, plot.bottom())],
                    Stroke::new(2.0_f32, fill_col),
                );
            }
            painter.add(Shape::line(
                pts,
                Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(56, 189, 248, 165)),
            ));
        }
    }

    if let Some(pts_hz_db) = curve_db {
        if pts_hz_db.len() >= 2 {
            let pts: Vec<Pos2> = pts_hz_db
                .iter()
                .map(|&(hz, db)| {
                    let norm = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0);
                    Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height())
                })
                .collect();
            painter.add(Shape::line(pts, Stroke::new(2.3_f32, curve_color)));
        }
    }

    if let Some(dots) = band_dots {
        for &(hz, db, idx, selected) in dots {
            let x = hz_to_x(hz);
            let norm = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0);
            let y = plot.bottom() - norm * plot.height();
            let c = Pos2::new(x, y);
            let r = if selected { 6.5 } else { 4.2 };
            let col = if selected { ACCENT_CYAN } else { curve_color };
            painter.circle_filled(c, r, col);
            if selected {
                painter.circle_stroke(c, r + 2.5, Stroke::new(1.3_f32, Color32::WHITE));
                painter.text(
                    Pos2::new(x, y - 12.0),
                    Align2::CENTER_CENTER,
                    format!("B{}", idx + 1),
                    FontId::monospace(9.0),
                    Color32::WHITE,
                );
            }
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

/// Atomic fixed-size "Master Out" label + level bar widget (`88 x 26 px`) that
/// can NEVER expand or push neighbors in a `right_to_left` header layout!
pub fn master_output_meter(ui: &mut Ui, db: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(88.0, 26.0), Sense::hover());
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.left(), rect.top() + 5.5),
        Align2::LEFT_CENTER,
        "Master Out",
        FontId::proportional(9.5),
        TEXT_MUTED,
    );
    let bar = Rect::from_min_size(
        Pos2::new(rect.left(), rect.bottom() - 8.0),
        Vec2::new(rect.width(), 6.5),
    );
    painter.rect_filled(bar, CornerRadius::same(3), Color32::from_rgb(31, 41, 66));
    let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if norm > 0.01 {
        let fill_col = if db > -3.0 {
            ACCENT_ROSE
        } else if db > -10.0 {
            ACCENT_AMBER
        } else {
            ACCENT_EMERALD
        };
        let filled = Rect::from_min_size(bar.min, Vec2::new(bar.width() * norm, bar.height()));
        painter.rect_filled(filled, CornerRadius::same(3), fill_col);
    }
}
