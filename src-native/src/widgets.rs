#![allow(dead_code)]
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
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.window_fill = BG_CHASSIS;
    visuals.panel_fill = BG_CHASSIS;
    visuals.extreme_bg_color = Color32::from_rgb(13, 18, 32);
    visuals.faint_bg_color = BG_PANEL_DARK;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(20, 27, 45);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(20, 27, 45);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(30, 40, 66);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(30, 40, 66);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.active.bg_fill = ACCENT_VIOLET;
    visuals.widgets.active.weak_bg_fill = ACCENT_VIOLET;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.open.bg_fill = Color32::from_rgb(28, 36, 58);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgb(28, 36, 58);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(124, 58, 237, 110);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT);

    // Force identical obsidian dark visuals on BOTH Dark and Light theme slots so
    // Windows Light Mode can NEVER turn Menu Buttons, ComboBoxes, or TextEdits white!
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals.clone());
    ctx.set_visuals(visuals);
}

/// Fixed-size Studio OS panel card that ALWAYS establishes an explicit `top_down`
/// layout even when placed inside a parent `ui.horizontal(...)` row!
pub fn studio_card(
    ui: &mut Ui,
    width: f32,
    height: f32,
    stroke_col: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    let w = width.max(60.0);
    let h = height.max(60.0);
    let pad = 10_i8;
    let inner_w = (w - 20.0).max(40.0);
    let inner_h = (h - 20.0).max(40.0);
    ui.allocate_ui_with_layout(Vec2::new(w, h), Layout::top_down(Align::LEFT), |ui| {
        egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, stroke_col))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(pad))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(inner_w, inner_h));
                ui.set_max_size(Vec2::new(inner_w, inner_h));
                ui.with_layout(Layout::top_down(Align::LEFT), add_contents);
            });
    });
}

/// Recessed dark inner sub-card (also strictly `top_down` inside horizontal rows!).
pub fn studio_inner_card(
    ui: &mut Ui,
    width: f32,
    height: f32,
    stroke_col: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    let w = width.max(50.0);
    let h = height.max(50.0);
    let inner_w = (w - 16.0).max(34.0);
    let inner_h = (h - 12.0).max(34.0);
    ui.allocate_ui_with_layout(Vec2::new(w, h), Layout::top_down(Align::LEFT), |ui| {
        egui::Frame::new()
            .fill(BG_PANEL_DARK)
            .stroke(Stroke::new(1.0_f32, stroke_col))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(inner_w, inner_h));
                ui.set_max_size(Vec2::new(inner_w, inner_h));
                ui.with_layout(Layout::top_down(Align::LEFT), add_contents);
            });
    });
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

/// Sleek Aurora Studio OS interchangeable workspace sub-tab pill strip.
/// Always lays out tabs strictly left-to-right even inside a `right_to_left` header!
pub fn studio_sub_tabs(ui: &mut Ui, active: &mut usize, labels: &[&str]) -> bool {
    let mut switched = false;
    egui::Frame::new()
        .fill(BG_PANEL_DARK)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(4, 3))
        .show(ui, |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, &lbl) in labels.iter().enumerate() {
                    let is_act = *active == i;
                    let fill = if is_act {
                        ACCENT_VIOLET
                    } else {
                        Color32::TRANSPARENT
                    };
                    let txt_col = if is_act { Color32::WHITE } else { TEXT_MUTED };
                    let resp = ui.add(
                        egui::Button::new(
                            egui::RichText::new(lbl)
                                .size(11.0)
                                .strong()
                                .color(txt_col),
                        )
                        .fill(fill)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5)),
                    );
                    if resp.clicked() && !is_act {
                        *active = i;
                        switched = true;
                    }
                }
            });
        });
    switched
}

/// Exact Aurora Studio OS Electric Violet sliding pill toggle switch.
pub fn pill_toggle_switch(ui: &mut Ui, checked: &mut bool, disabled: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(36.0, 20.0),
        if disabled { Sense::hover() } else { Sense::click() },
    );
    let mut changed = false;
    if !disabled && resp.clicked() {
        *checked = !*checked;
        changed = true;
    }
    let p = ui.painter();
    let bg = if *checked {
        ACCENT_VIOLET
    } else {
        Color32::from_rgb(44, 54, 78)
    };
    p.rect_filled(rect, CornerRadius::same(10), bg);
    let kx = if *checked {
        rect.right() - 10.0
    } else {
        rect.left() + 10.0
    };
    p.circle_filled(Pos2::new(kx, rect.center().y), 7.2, Color32::WHITE);
    changed
}

/// Exact Aurora Control Room glowing violet horizontal slider bar.
pub fn violet_slider_bar(
    ui: &mut Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    width: f32,
    disabled: bool,
) -> bool {
    let mut changed = false;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(width.max(60.0), 18.0),
        if disabled {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        },
    );
    if !disabled && (resp.clicked() || resp.dragged()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
            let next = min + t * (max - min);
            if (next - *value).abs() > 1e-4 {
                *value = next;
                changed = true;
            }
        }
    }
    let p = ui.painter();
    let cy = rect.center().y;
    let track = Rect::from_min_max(
        Pos2::new(rect.left(), cy - 2.5),
        Pos2::new(rect.right(), cy + 2.5),
    );
    p.rect_filled(track, CornerRadius::same(3), Color32::from_rgb(36, 46, 70));
    let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
    let kx = rect.left() + norm * rect.width();
    let filled = Rect::from_min_max(track.min, Pos2::new(kx, track.max.y));
    p.rect_filled(filled, CornerRadius::same(3), ACCENT_VIOLET);
    p.circle_filled(Pos2::new(kx, cy), 6.2, Color32::from_rgb(236, 233, 255));
    p.circle_stroke(Pos2::new(kx, cy), 6.2, Stroke::new(1.5_f32, ACCENT_VIOLET_BRIGHT));
    changed
}

/// Compact vertical fader slider with configurable width (for channel strips, 31-band GEQ & PEQ).
#[allow(clippy::too_many_arguments)]
pub fn fader_slider(
    ui: &mut Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    default_val: f64,
    height: f32,
    accent: Color32,
    disabled: bool,
) -> bool {
    fader_slider_w(ui, value, min, max, default_val, 16.0, height, accent, disabled)
}

#[allow(clippy::too_many_arguments)]
pub fn fader_slider_w(
    ui: &mut Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    default_val: f64,
    width: f32,
    height: f32,
    accent: Color32,
    disabled: bool,
) -> bool {
    let mut changed = false;
    let w = width.clamp(10.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(w, height.max(48.0)),
        if disabled {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        },
    );
    if !disabled {
        if resp.double_clicked() {
            if (*value - default_val).abs() > 1e-6 {
                *value = default_val;
                changed = true;
            }
        } else if resp.clicked() || resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let t = (1.0 - (pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0) as f64;
                let next = min + t * (max - min);
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
        }
    }
    let p = ui.painter();
    let cx = rect.center().x;
    let track = Rect::from_min_max(
        Pos2::new(cx - 2.0, rect.top() + 4.0),
        Pos2::new(cx + 2.0, rect.bottom() - 4.0),
    );
    p.rect_filled(track, CornerRadius::same(2), Color32::from_rgb(24, 32, 52));
    let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
    let ky = track.bottom() - norm * track.height();
    let zero_norm = ((0.0 - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
    let zy = track.bottom() - zero_norm * track.height();
    let (y0, y1) = if ky < zy { (ky, zy) } else { (zy, ky) };
    p.rect_filled(
        Rect::from_min_max(Pos2::new(cx - 2.0, y0), Pos2::new(cx + 2.0, y1)),
        CornerRadius::same(2),
        accent,
    );
    let cap_w = (w - 2.0).clamp(8.0, 15.0);
    let cap = Rect::from_center_size(Pos2::new(cx, ky), Vec2::new(cap_w, 6.5));
    p.rect_filled(cap, CornerRadius::same(2), Color32::from_rgb(230, 236, 248));
    p.rect_stroke(cap, CornerRadius::same(2), Stroke::new(1.0_f32, accent), egui::StrokeKind::Inside);
    changed
}

/// Compact dual vertical LED strip meter for narrow channel strips (zero wasted width).
pub fn compact_vertical_lr_meter(ui: &mut Ui, height: f32, left_db: f32, right_db: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0, height.max(60.0)), Sense::hover());
    let p = ui.painter();
    let segs = 16usize;
    let gap = 2.0_f32;
    let seg_h = ((rect.height() - gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);
    let bar_w = 8.0_f32;
    for (ci, db) in [(0usize, left_db), (1usize, right_db)] {
        let x0 = rect.left() + ci as f32 * (bar_w + 4.0) + 1.0;
        let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let lit = (norm * segs as f32).round() as usize;
        for i in 0..segs {
            let y1 = rect.bottom() - i as f32 * (seg_h + gap);
            let y0 = y1 - seg_h;
            let srect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + bar_w, y1));
            let frac = (i as f32 + 1.0) / segs as f32;
            let col = if i < lit {
                if frac > 0.88 {
                    ACCENT_ROSE
                } else if frac > 0.72 {
                    ACCENT_AMBER
                } else {
                    ACCENT_EMERALD
                }
            } else {
                Color32::from_rgb(24, 32, 52)
            };
            p.rect_filled(srect, CornerRadius::same(1), col);
        }
    }
}

/// GPU-painted minimalist icon for the Left Studio Navigation Rail.
fn paint_nav_icon(p: &egui::Painter, c: Pos2, kind: usize, col: Color32) {
    let st = Stroke::new(1.5_f32, col);
    match kind {
        0 => {
            // Overview: 2x2 rounded grid
            for (dx, dy) in [(-4.5, -4.5), (4.5, -4.5), (-4.5, 4.5), (4.5, 4.5)] {
                let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(6.0));
                p.rect_stroke(r, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            }
        }
        1 => {
            // Inputs: 3 vertical fader tracks with caps
            for (dx, ky) in [(-5.5, -2.5), (0.0, 3.0), (5.5, -1.0)] {
                p.line_segment([Pos2::new(c.x + dx, c.y - 7.0), Pos2::new(c.x + dx, c.y + 7.0)], st);
                p.circle_filled(Pos2::new(c.x + dx, c.y + ky), 2.1, col);
            }
        }
        2 => {
            // DSP: 4-point spark / processor star
            p.line_segment([Pos2::new(c.x, c.y - 7.5), Pos2::new(c.x, c.y + 7.5)], st);
            p.line_segment([Pos2::new(c.x - 7.5, c.y), Pos2::new(c.x + 7.5, c.y)], st);
            p.circle_filled(c, 2.8, col);
        }
        3 => {
            // Output EQ: bell curve
            let pts = [
                Pos2::new(c.x - 7.5, c.y + 3.0),
                Pos2::new(c.x - 3.5, c.y + 2.5),
                Pos2::new(c.x, c.y - 5.5),
                Pos2::new(c.x + 3.5, c.y + 2.5),
                Pos2::new(c.x + 7.5, c.y + 3.0),
            ];
            p.add(Shape::line(pts.to_vec(), st));
            p.circle_filled(Pos2::new(c.x, c.y - 5.5), 2.0, col);
        }
        4 => {
            // Crossover: intersecting HPF + LPF curves
            p.add(Shape::line(
                vec![
                    Pos2::new(c.x - 7.5, c.y - 4.0),
                    Pos2::new(c.x - 1.5, c.y - 4.0),
                    Pos2::new(c.x + 4.5, c.y + 5.5),
                ],
                st,
            ));
            p.add(Shape::line(
                vec![
                    Pos2::new(c.x - 4.5, c.y + 5.5),
                    Pos2::new(c.x + 1.5, c.y - 4.0),
                    Pos2::new(c.x + 7.5, c.y - 4.0),
                ],
                st,
            ));
        }
        5 => {
            // Outputs: speaker cabinet + cone
            let r = Rect::from_center_size(c, Vec2::new(13.0, 15.0));
            p.rect_stroke(r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.circle_stroke(Pos2::new(c.x, c.y + 2.0), 3.2, st);
            p.circle_filled(Pos2::new(c.x, c.y - 4.0), 1.4, col);
        }
        6 => {
            // Routing: 3 connected matrix nodes
            let a = Pos2::new(c.x - 5.5, c.y);
            let b = Pos2::new(c.x + 5.5, c.y - 5.0);
            let d = Pos2::new(c.x + 5.5, c.y + 5.0);
            p.line_segment([a, b], st);
            p.line_segment([a, d], st);
            p.circle_filled(a, 2.3, col);
            p.circle_filled(b, 2.3, col);
            p.circle_filled(d, 2.3, col);
        }
        7 => {
            // Calibrate: acoustic crosshair target
            p.circle_stroke(c, 6.2, st);
            p.circle_filled(c, 2.0, col);
            p.line_segment([Pos2::new(c.x, c.y - 8.5), Pos2::new(c.x, c.y - 5.0)], st);
            p.line_segment([Pos2::new(c.x, c.y + 5.0), Pos2::new(c.x, c.y + 8.5)], st);
        }
        _ => {
            // Lock: padlock
            let body = Rect::from_center_size(Pos2::new(c.x, c.y + 2.5), Vec2::new(11.0, 8.5));
            p.rect_stroke(body, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.line_segment([Pos2::new(c.x - 3.2, c.y - 1.5), Pos2::new(c.x - 3.2, c.y - 5.0)], st);
            p.line_segment([Pos2::new(c.x + 3.2, c.y - 1.5), Pos2::new(c.x + 3.2, c.y - 5.0)], st);
            p.line_segment([Pos2::new(c.x - 3.2, c.y - 5.0), Pos2::new(c.x + 3.2, c.y - 5.0)], st);
        }
    }
}

/// Aurora Studio OS Left Icon Navigation Rail (`70 px` fixed width, zero scroll).
pub fn left_nav_rail(
    ui: &mut Ui,
    active: &mut ConsoleTab,
    open_calibration: &mut bool,
    locked: &mut bool,
) {
    let avail_h = ui.available_height();
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(4.0);

        for (i, tab) in ConsoleTab::ALL.iter().enumerate() {
            let is_act = *active == *tab;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(58.0, 50.0), Sense::click());
            if resp.clicked() {
                *active = *tab;
            }
            let p = ui.painter();
            if is_act {
                p.rect_filled(rect, CornerRadius::same(10), ACCENT_VIOLET);
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(26, 33, 52));
            }
            let fg = if is_act {
                Color32::WHITE
            } else if resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            };
            paint_nav_icon(p, Pos2::new(rect.center().x, rect.top() + 19.0), i, fg);
            p.text(
                Pos2::new(rect.center().x, rect.bottom() - 10.0),
                Align2::CENTER_CENTER,
                tab.label(),
                FontId::proportional(9.5),
                fg,
            );
        }

        // Push bottom utility actions cleanly to the footer without ever overflowing
        let used = 4.0 + ConsoleTab::ALL.len() as f32 * 54.0 + 108.0;
        if avail_h > used {
            ui.add_space(avail_h - used);
        } else {
            ui.add_space(4.0);
        }

        // Calibrate shortcut
        let (crect, cresp) = ui.allocate_exact_size(Vec2::new(58.0, 46.0), Sense::click());
        if cresp.clicked() {
            *open_calibration = true;
        }
        let p = ui.painter();
        if cresp.hovered() {
            p.rect_filled(crect, CornerRadius::same(9), Color32::from_rgb(26, 33, 52));
        }
        let ccol = if cresp.hovered() { ACCENT_CYAN } else { TEXT_MUTED };
        paint_nav_icon(p, Pos2::new(crect.center().x, crect.top() + 17.0), 7, ccol);
        p.text(
            Pos2::new(crect.center().x, crect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            "Calibrate",
            FontId::proportional(9.0),
            ccol,
        );

        // Safety Lock button
        let (lrect, lresp) = ui.allocate_exact_size(Vec2::new(58.0, 46.0), Sense::click());
        if lresp.clicked() {
            *locked = !*locked;
        }
        let p = ui.painter();
        if *locked {
            p.rect_filled(
                lrect,
                CornerRadius::same(9),
                Color32::from_rgba_unmultiplied(245, 158, 11, 45),
            );
            p.rect_stroke(
                lrect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, ACCENT_AMBER),
                egui::StrokeKind::Inside,
            );
        } else if lresp.hovered() {
            p.rect_filled(lrect, CornerRadius::same(9), Color32::from_rgb(26, 33, 52));
        }
        let lcol = if *locked { ACCENT_AMBER } else { TEXT_MUTED };
        paint_nav_icon(p, Pos2::new(lrect.center().x, lrect.top() + 17.0), 8, lcol);
        p.text(
            Pos2::new(lrect.center().x, lrect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            if *locked { "Locked" } else { "Unlock" },
            FontId::proportional(9.0),
            lcol,
        );
    });
}

/// Glowing Violet rounded square brand logo matching the Aurora Studio OS header.
pub fn paint_brand_waveform(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), ACCENT_VIOLET);
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, ACCENT_VIOLET_BRIGHT),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    let pts = [
        Pos2::new(rect.left() + 4.0, cy),
        Pos2::new(rect.left() + 8.0, cy),
        Pos2::new(rect.left() + 11.0, cy - 7.0),
        Pos2::new(rect.left() + 14.0, cy + 7.0),
        Pos2::new(rect.left() + 17.5, cy - 4.5),
        Pos2::new(rect.left() + 20.5, cy + 3.5),
        Pos2::new(rect.right() - 4.0, cy),
    ];
    p.add(Shape::line(pts.to_vec(), Stroke::new(1.9_f32, Color32::WHITE)));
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
    let box_w = (size + 20.0).max(58.0);
    let box_h = size + 30.0;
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

/// Dual-axis Magnitude (dB) + Acoustic Phase (-180°..+180°) response plot for
/// the Pro Crossover + All-Pass Phase Alignment stage.
#[allow(clippy::too_many_arguments)]
pub fn crossover_mag_phase_graph(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    mag_db: &[(f32, f32)],
    phase_deg: &[(f32, f32)],
    mag_color: Color32,
    phase_color: Color32,
    title: &str,
) {
    let w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(10, 14, 24));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad_l = 34.0;
    let pad_r = 38.0;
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

    // Left axis: Magnitude (-24..+6 dB) | Right axis: Phase (-180..+180 deg)
    for (db, deg) in [
        (-24.0_f32, "-180"),
        (-18.0, "-120"),
        (-12.0, "-60"),
        (-6.0, "0"),
        (0.0, "+60"),
        (6.0, "+180"),
    ] {
        let norm = (db + 24.0) / 30.0;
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
        painter.text(
            Pos2::new(rect.right() - 19.0, y),
            Align2::CENTER_CENTER,
            format!("{deg}d"),
            FontId::monospace(8.0),
            Color32::from_rgba_unmultiplied(phase_color.r(), phase_color.g(), phase_color.b(), 170),
        );
    }

    // Live RTA overlay
    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(180);
        let step = (rta_freqs.len() / 160).max(1);
        for i in (1..rta_freqs.len()).step_by(step) {
            let hz = rta_freqs[i];
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let norm = ((rta_post_db[i].clamp(-100.0, 12.0) + 100.0) / 112.0).clamp(0.0, 1.0);
            pts.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
        }
        if pts.len() >= 2 {
            painter.add(Shape::line(
                pts,
                Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(56, 189, 248, 80)),
            ));
        }
    }

    // Phase response (-180..+180 deg, broken cleanly at wrap jumps > 150 deg!)
    if phase_deg.len() >= 2 {
        let mut seg = Vec::with_capacity(phase_deg.len());
        let mut prev_deg = phase_deg[0].1;
        for &(hz, deg) in phase_deg {
            if (deg - prev_deg).abs() > 150.0 && seg.len() >= 2 {
                painter.add(Shape::line(
                    std::mem::take(&mut seg),
                    Stroke::new(
                        1.5_f32,
                        Color32::from_rgba_unmultiplied(
                            phase_color.r(),
                            phase_color.g(),
                            phase_color.b(),
                            190,
                        ),
                    ),
                ));
            } else if (deg - prev_deg).abs() > 150.0 {
                seg.clear();
            }
            let norm = ((deg.clamp(-180.0, 180.0) + 180.0) / 360.0).clamp(0.0, 1.0);
            seg.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
            prev_deg = deg;
        }
        if seg.len() >= 2 {
            painter.add(Shape::line(
                seg,
                Stroke::new(
                    1.5_f32,
                    Color32::from_rgba_unmultiplied(
                        phase_color.r(),
                        phase_color.g(),
                        phase_color.b(),
                        190,
                    ),
                ),
            ));
        }
    }

    // Magnitude curve (-24..+6 dB)
    if mag_db.len() >= 2 {
        let pts: Vec<Pos2> = mag_db
            .iter()
            .map(|&(hz, db)| {
                let norm = ((db.clamp(-24.0, 6.0) + 24.0) / 30.0).clamp(0.0, 1.0);
                Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height())
            })
            .collect();
        painter.add(Shape::line(pts, Stroke::new(2.4_f32, mag_color)));
    }

    painter.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 11.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(10.0),
        mag_color,
    );
    painter.text(
        Pos2::new(rect.right() - 10.0, rect.top() + 11.0),
        Align2::RIGHT_CENTER,
        "MAG (dB) | PHASE (deg)",
        FontId::monospace(9.0),
        phase_color,
    );
}

/// Room Calibration Response Graph (Measured = Amber, Target = Slate/White, Corrected = Emerald).
pub fn calibration_response_graph(
    ui: &mut Ui,
    height: f32,
    freqs_hz: &[f64],
    measured_db: &[f64],
    target_db: &[f64],
    predicted_db: &[f64],
) {
    let w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(10, 14, 24));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 20.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 20.0),
    );
    let f_min = 25.0_f64.ln();
    let f_max = 18_000.0_f64.ln();
    let hz_to_x = |hz: f64| -> f32 {
        let t = ((hz.clamp(25.0, 18_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0);
        plot.left() + (t as f32) * plot.width()
    };
    let db_to_y = |db: f64| -> f32 {
        let norm = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0);
        plot.bottom() - (norm as f32) * plot.height()
    };

    for hz in [30.0, 60.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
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
    for db in [-12.0_f64, -6.0, 0.0, 6.0, 12.0] {
        let y = db_to_y(db);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(
                1.0_f32,
                if db.abs() < 0.1 {
                    BORDER_BRIGHT
                } else {
                    Color32::from_rgb(26, 34, 54)
                },
            ),
        );
        painter.text(
            Pos2::new(rect.left() + 17.0, y),
            Align2::CENTER_CENTER,
            format!("{:+.0}", db),
            FontId::monospace(8.5),
            TEXT_MUTED,
        );
    }

    let draw_curve = |vals: &[f64], color: Color32, width: f32| {
        if freqs_hz.len() == vals.len() && vals.len() >= 2 {
            let pts: Vec<Pos2> = freqs_hz
                .iter()
                .zip(vals.iter())
                .map(|(&f, &d)| Pos2::new(hz_to_x(f), db_to_y(d)))
                .collect();
            painter.add(Shape::line(pts, Stroke::new(width, color)));
        }
    };
    draw_curve(target_db, TEXT_MUTED, 1.5);
    draw_curve(measured_db, ACCENT_AMBER, 2.0);
    draw_curve(predicted_db, ACCENT_EMERALD, 2.4);

    painter.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 10.0),
        Align2::LEFT_CENTER,
        "MEASURED (AMBER)  |  TARGET (GRAY)  |  TuneEQ PREDICTED (GREEN)",
        FontId::monospace(9.5),
        ACCENT_CYAN,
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

/// Exact Aurora Studio OS Overview KPI Metric Card with live sparkline!
#[allow(clippy::too_many_arguments)]
pub fn kpi_metric_card(
    ui: &mut Ui,
    title: &str,
    big_val: &str,
    unit: &str,
    badge: &str,
    badge_col: Color32,
    spark: &[f32],
    spark_col: Color32,
    width: f32,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(120.0), height.max(76.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), BG_PANEL);
    p.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad = 11.0;
    // Title row
    p.text(
        Pos2::new(rect.left() + pad, rect.top() + 14.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(11.0),
        TEXT_MUTED,
    );

    // Big metric value + unit + colored pill badge
    let val_y = rect.top() + 38.0;
    let val_galley = p.layout_no_wrap(big_val.to_string(), FontId::proportional(21.0), TEXT_PRIMARY);
    let val_w = val_galley.size().x;
    p.galley(Pos2::new(rect.left() + pad, val_y - val_galley.size().y * 0.5), val_galley, TEXT_PRIMARY);

    let mut cur_x = rect.left() + pad + val_w + 4.0;
    if !unit.is_empty() {
        let u_galley = p.layout_no_wrap(unit.to_string(), FontId::proportional(11.5), TEXT_MUTED);
        let uw = u_galley.size().x;
        p.galley(Pos2::new(cur_x, val_y - u_galley.size().y * 0.35), u_galley, TEXT_MUTED);
        cur_x += uw + 7.0;
    } else {
        cur_x += 4.0;
    }

    if !badge.is_empty() && cur_x + 36.0 < rect.right() - 6.0 {
        let b_galley = p.layout_no_wrap(badge.to_string(), FontId::monospace(9.5), badge_col);
        let bw = (b_galley.size().x + 12.0).min((rect.right() - cur_x - 8.0).max(28.0));
        let brect = Rect::from_min_size(Pos2::new(cur_x, val_y - 9.0), Vec2::new(bw, 18.0));
        p.rect_filled(
            brect,
            CornerRadius::same(9),
            Color32::from_rgba_unmultiplied(badge_col.r(), badge_col.g(), badge_col.b(), 34),
        );
        p.text(
            brect.center(),
            Align2::CENTER_CENTER,
            badge,
            FontId::monospace(9.0),
            badge_col,
        );
    }

    // Bottom sparkline with translucent fill
    let sp = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.bottom() - 24.0),
        Pos2::new(rect.right() - pad, rect.bottom() - 8.0),
    );
    let fill_col = Color32::from_rgba_unmultiplied(spark_col.r(), spark_col.g(), spark_col.b(), 26);
    p.rect_filled(
        Rect::from_min_max(Pos2::new(sp.left(), sp.top() + 4.0), sp.max),
        CornerRadius::same(2),
        fill_col,
    );
    if spark.len() >= 2 {
        let n = spark.len();
        let pts: Vec<Pos2> = spark
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let tx = i as f32 / (n - 1) as f32;
                let ty = v.clamp(0.05, 0.95);
                Pos2::new(sp.left() + tx * sp.width(), sp.bottom() - ty * sp.height())
            })
            .collect();
        p.add(Shape::line(pts, Stroke::new(1.6_f32, spark_col)));
    }
}

/// Exact Aurora Studio OS 1/6-Octave Vertical Green Bar Spectrum Analyzer with Violet Peak-Hold Caps!
pub fn bar_spectrum_analyzer(
    ui: &mut Ui,
    width: f32,
    height: f32,
    bars_db: &[f32; 31],
    peaks_db: &[f32; 31],
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(220.0), height.max(110.0)), Sense::hover());
    let p = ui.painter();

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top() + 4.0),
        Pos2::new(rect.right() - 4.0, rect.bottom() - 18.0),
    );
    p.rect_filled(plot, CornerRadius::same(6), Color32::from_rgb(13, 18, 32));

    // Horizontal faint guide lines
    for i in 1..4 {
        let y = plot.top() + plot.height() * (i as f32 / 4.0);
        p.line_segment(
            [Pos2::new(plot.left() + 2.0, y), Pos2::new(plot.right() - 2.0, y)],
            Stroke::new(1.0_f32, Color32::from_rgb(24, 32, 52)),
        );
    }

    let n = 31usize;
    let inner_w = (plot.width() - 14.0).max(60.0);
    let gap = 3.0_f32;
    let bar_w = ((inner_w - gap * (n as f32 - 1.0)) / n as f32).max(2.5);
    let x_start = plot.left() + 7.0;

    for i in 0..n {
        let x0 = x_start + i as f32 * (bar_w + gap);
        let norm = ((bars_db[i] + 72.0) / 72.0).clamp(0.02, 0.98);
        let bh = norm * (plot.height() - 10.0);
        let bar_rect = Rect::from_min_max(
            Pos2::new(x0, plot.bottom() - 4.0 - bh),
            Pos2::new(x0 + bar_w, plot.bottom() - 4.0),
        );
        let bar_col = if norm > 0.88 {
            ACCENT_AMBER
        } else {
            Color32::from_rgb(26, 152, 85)
        };
        p.rect_filled(bar_rect, CornerRadius::same(2), bar_col);
        // Subtle bright inner highlight strip
        if bh > 6.0 {
            let top_cap = Rect::from_min_size(bar_rect.min, Vec2::new(bar_w, 2.5));
            p.rect_filled(top_cap, CornerRadius::same(1), ACCENT_EMERALD);
        }

        // Violet peak-hold cap floating above each bar (exact Aurora style!)
        let pnorm = ((peaks_db[i] + 72.0) / 72.0).clamp(norm, 0.99);
        let py = plot.bottom() - 4.0 - pnorm * (plot.height() - 10.0) - 3.5;
        let cap_rect = Rect::from_min_size(Pos2::new(x0, py.max(plot.top() + 2.0)), Vec2::new(bar_w, 2.5));
        p.rect_filled(cap_rect, CornerRadius::same(1), ACCENT_VIOLET_BRIGHT);
    }

    // Frequency scale labels along the bottom matching Aurora
    let labels = [
        (2usize, "31"),
        (5, "62"),
        (8, "125"),
        (11, "250"),
        (14, "500"),
        (17, "1k"),
        (20, "2k"),
        (23, "4k"),
        (26, "8k"),
        (29, "16k Hz"),
    ];
    for &(idx, txt) in &labels {
        let cx = x_start + idx as f32 * (bar_w + gap) + bar_w * 0.5;
        p.text(
            Pos2::new(cx.min(rect.right() - 18.0), rect.bottom() - 7.0),
            Align2::CENTER_CENTER,
            txt,
            FontId::monospace(8.5),
            TEXT_MUTED,
        );
    }
}

/// Exact Aurora Studio OS Tall Dual Segmented Vertical L/R Meter (`Output` panel).
pub fn studio_tall_lr_meter(
    ui: &mut Ui,
    width: f32,
    height: f32,
    left_db: f32,
    right_db: f32,
    peak_l_db: f32,
    peak_r_db: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(120.0), height.max(90.0)), Sense::hover());
    let p = ui.painter();

    let segs = 18usize;
    let gap = 2.0_f32;
    let meter_h = (rect.height() - 8.0).max(50.0);
    let seg_h = ((meter_h - gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);
    let bar_w = 15.0_f32;
    let cx = rect.center().x;

    let draw_col = |x0: f32, db: f32, pk_db: f32| {
        let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let lit = (norm * segs as f32).round() as usize;
        let pk_idx = (((pk_db + 60.0) / 60.0).clamp(0.0, 1.0) * (segs as f32 - 1.0)).round() as usize;

        for i in 0..segs {
            let y1 = rect.bottom() - 4.0 - i as f32 * (seg_h + gap);
            let y0 = y1 - seg_h;
            let srect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + bar_w, y1));
            let frac = (i as f32 + 1.0) / segs as f32;
            let col = if i == pk_idx && pk_db > -58.0 {
                Color32::from_rgb(235, 240, 250)
            } else if i < lit {
                if frac > 0.88 {
                    ACCENT_ROSE
                } else if frac > 0.70 {
                    ACCENT_AMBER
                } else {
                    ACCENT_EMERALD
                }
            } else {
                Color32::from_rgb(26, 34, 54)
            };
            p.rect_filled(srect, CornerRadius::same(1), col);
        }

        // Tick labels immediately left of each bar
        for &(tick_db, lbl) in &[
            (0.0_f32, "0"),
            (-6.0, "-6"),
            (-12.0, "-12"),
            (-24.0, "-24"),
            (-40.0, "-40"),
            (-60.0, "-60"),
        ] {
            let tn = ((tick_db + 60.0) / 60.0).clamp(0.0, 1.0);
            let ty = rect.bottom() - 4.0 - tn * meter_h;
            p.text(
                Pos2::new(x0 - 5.0, ty),
                Align2::RIGHT_CENTER,
                lbl,
                FontId::monospace(8.0),
                TEXT_MUTED,
            );
        }
    };

    draw_col(cx - 26.0, left_db, peak_l_db);
    draw_col(cx + 28.0, right_db, peak_r_db);
}

/// Dark recessed metric well tile (`PEAK L`, `PEAK R`, `RMS`, `LOUDNESS`).
pub fn metric_well_tile(
    ui: &mut Ui,
    label: &str,
    value: &str,
    unit: &str,
    val_col: Color32,
    width: f32,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(78.0), height.max(42.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), BG_PANEL_DARK);
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, Color32::from_rgb(30, 38, 60)),
        egui::StrokeKind::Inside,
    );
    p.text(
        Pos2::new(rect.left() + 8.0, rect.top() + 12.0),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(8.5),
        TEXT_MUTED,
    );
    p.text(
        Pos2::new(rect.left() + 8.0, rect.bottom() - 14.0),
        Align2::LEFT_CENTER,
        format!("{value} {unit}"),
        FontId::monospace(12.0),
        val_col,
    );
}

/// Sleek horizontal performance bar row (`CPU`, `DSP`, `BUFFER HEADROOM`).
pub fn perf_bar_row(ui: &mut Ui, label: &str, value_txt: &str, frac: f32, accent: Color32) {
    let w = ui.available_width().max(120.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::hover());
    let p = ui.painter();
    p.text(
        Pos2::new(rect.left(), rect.top() + 6.0),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(9.5),
        TEXT_MUTED,
    );
    p.text(
        Pos2::new(rect.right(), rect.top() + 6.0),
        Align2::RIGHT_CENTER,
        value_txt,
        FontId::monospace(10.0),
        TEXT_PRIMARY,
    );
    let track = Rect::from_min_max(
        Pos2::new(rect.left(), rect.bottom() - 8.0),
        Pos2::new(rect.right(), rect.bottom() - 2.0),
    );
    p.rect_filled(track, CornerRadius::same(3), Color32::from_rgb(26, 34, 54));
    let fw = track.width() * frac.clamp(0.02, 1.0);
    p.rect_filled(
        Rect::from_min_size(track.min, Vec2::new(fw, track.height())),
        CornerRadius::same(3),
        accent,
    );
}
