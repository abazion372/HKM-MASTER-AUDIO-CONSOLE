#![allow(dead_code)]
//! HKM Audio Broadcast Hardware GPU Widget Library (`widgets.rs`).
//!
//! Pure-Rust GPU-painted controls modeled after Pro Broadcast Hardware Consoles:
//! - Machined gunmetal containers (`console_panel`, `console_well`) with strict `top_down` layout
//! - Illuminated keycaps (`console_tactile_button`) & hardware LED switches (`console_led_switch`)
//! - 21-segment LED-ring rotary encoders (`console_encoder`) with bipolar support & wheel nudge
//! - Sculpted 3D linear broadcast faders (`console_fader`, `console_horizontal_fader`)
//! - EBU / PPM L/R + downward Gain Reduction (GR) meters (`console_broadcast_lr_meter`, etc.)
//! - Mini-TFT channel scribble strips (`console_strip_oled`)
//! - Interactive Parametric EQ, Dynamics Transfer Curve, Crossover Mag/Phase & Spectrum Bridge.

use crate::engine::afs::AfsTelemetry;
use crate::engine::dsp::{eval_biquad_complex, BiquadKind};
use crate::engine::params::AfsFilterKind;
use crate::state::{ConsoleTab, EqBandModel};
use crate::theme::*;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Mesh, Pos2, Rect, Response, Sense,
    Shape, Stroke, Ui, Vec2,
};
use std::f32::consts::PI;

// ---------------------------------------------------------------------------
// Internal GPU Drawing Helpers
// ---------------------------------------------------------------------------

/// Draw a smooth translucent area fill between a polyline and a baseline `y_base`.
fn paint_curve_area_fill(
    painter: &egui::Painter,
    pts: &[Pos2],
    y_base: f32,
    fill_color: Color32,
) {
    if pts.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    for w in pts.windows(2) {
        let p0 = w[0];
        let p1 = w[1];
        let b0 = Pos2::new(p0.x, y_base);
        let b1 = Pos2::new(p1.x, y_base);
        let idx = mesh.vertices.len() as u32;
        mesh.colored_vertex(p0, fill_color);
        mesh.colored_vertex(p1, fill_color);
        mesh.colored_vertex(b1, fill_color);
        mesh.colored_vertex(b0, fill_color);
        mesh.add_triangle(idx, idx + 1, idx + 2);
        mesh.add_triangle(idx, idx + 2, idx + 3);
    }
    painter.add(Shape::mesh(mesh));
}

fn format_knob_value(value: f64, min: f64, max: f64, unit: &str) -> String {
    if max >= 1000.0 && value >= 1000.0 && unit == "Hz" {
        format!("{:.2}kHz", value / 1000.0)
    } else if unit == "Hz" {
        format!("{:.0}Hz", value)
    } else if (max - min) >= 100.0 {
        format!("{:.0}{}", value, unit)
    } else if min < 0.0 && max > 0.0 && unit == "dB" {
        format!("{:+.1}dB", value)
    } else if min < 0.0 && max > 0.0 && unit.is_empty() {
        if value.abs() < 0.03 {
            "C".to_string()
        } else if value < 0.0 {
            format!("L{:.0}", -value * 100.0)
        } else {
            format!("R{:.0}", value * 100.0)
        }
    } else {
        format!("{:.1}{}", value, unit)
    }
}

fn meter_segment_color(frac: f32) -> Color32 {
    if frac > 0.94 {
        ACCENT_CRIMSON // > -3.6 dBFS
    } else if frac > 0.84 {
        ACCENT_AMBER // -9..-3.6 dBFS
    } else if frac > 0.68 {
        ACCENT_YELLOW // -18..-9 dBFS
    } else {
        ACCENT_EMERALD // -60..-18 dBFS
    }
}

// ---------------------------------------------------------------------------
// 1. Machined Broadcast Containers (Strict top_down layout!)
// ---------------------------------------------------------------------------

/// Adaptive-height machined broadcast module card: locks exact `width`, enforces `min_height`,
/// and expands vertically when contents require scrolling rather than clipping controls.
pub fn console_panel(
    ui: &mut Ui,
    width: f32,
    min_height: f32,
    top_accent: Option<Color32>,
    add_contents: impl FnOnce(&mut Ui),
) {
    let w = width.max(60.0);
    let h = min_height.max(60.0);
    let pad_x = 9_i8;
    let pad_top = if top_accent.is_some() { 10_i8 } else { 8_i8 };
    let pad_bot = 8_i8;
    let inner_w = (w - (pad_x as f32) * 2.0).max(40.0);
    let inner_h = (h - (pad_top as f32 + pad_bot as f32)).max(40.0);

    ui.vertical(|ui| {
        ui.set_min_width(w);
        ui.set_max_width(w);
        let resp = egui::Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin {
                left: pad_x,
                right: pad_x,
                top: pad_top,
                bottom: pad_bot,
            })
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(inner_w, inner_h));
                ui.set_max_width(inner_w);
                ui.with_layout(Layout::top_down(Align::LEFT), add_contents);
            });

        let r = resp.response.rect;
        let p = ui.painter();
        if let Some(acc) = top_accent {
            let bar = Rect::from_min_max(
                Pos2::new(r.left() + 1.0, r.top() + 1.0),
                Pos2::new(r.right() - 1.0, r.top() + 3.5),
            );
            p.rect_filled(bar, CornerRadius::same(1), acc);
        } else {
            p.line_segment(
                [Pos2::new(r.left() + 3.0, r.top() + 1.0), Pos2::new(r.right() - 3.0, r.top() + 1.0)],
                Stroke::new(1.0_f32, BORDER_SPECULAR),
            );
        }
    });
}

/// Recessed OLED/TFT well with exact width and expandable height so wrapped rows never clip.
pub fn console_well_auto(
    ui: &mut Ui,
    width: f32,
    min_height: f32,
    border_col: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    let w = width.max(50.0);
    let h = min_height.max(32.0);
    let inner_w = (w - 14.0).max(34.0);
    let inner_h = (h - 10.0).max(22.0);
    ui.vertical(|ui| {
        ui.set_min_width(w);
        ui.set_max_width(w);
        egui::Frame::new()
            .fill(BG_OLED_WELL)
            .stroke(Stroke::new(1.0_f32, border_col))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(7, 5))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(inner_w, inner_h));
                ui.set_max_width(inner_w);
                ui.with_layout(Layout::top_down(Align::LEFT), add_contents);
            });
    });
}

/// Recessed deep OLED/TFT display well (`BG_OLED_WELL`) with crisp 1px border.
pub fn console_well(
    ui: &mut Ui,
    width: f32,
    height: f32,
    border_col: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    let w = width.max(50.0);
    let h = height.max(40.0);
    let inner_w = (w - 14.0).max(34.0);
    let inner_h = (h - 10.0).max(28.0);
    ui.allocate_ui_with_layout(Vec2::new(w, h), Layout::top_down(Align::LEFT), |ui| {
        egui::Frame::new()
            .fill(BG_OLED_WELL)
            .stroke(Stroke::new(1.0_f32, border_col))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(7, 5))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(inner_w, inner_h));
                ui.set_max_size(Vec2::new(inner_w, inner_h));
                ui.with_layout(Layout::top_down(Align::LEFT), add_contents);
            });
    });
}

// ---------------------------------------------------------------------------
// 2. Tactile Controls (Keycaps, Interlock Switches, Tabs, Inserts)
// ---------------------------------------------------------------------------

/// Illuminated broadcast keycap with 2.5px top LED edge bar when active.
pub fn console_tactile_button(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    disabled: bool,
) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::monospace(9.5),
        TEXT_PRIMARY,
    );
    let w = (galley.size().x + 14.0).max(34.0);
    console_tactile_button_sized(ui, label, active, accent, disabled, Vec2::new(w, 23.0))
}

/// Fixed-size illuminated keycap button.
pub fn console_tactile_button_sized(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    disabled: bool,
    size: Vec2,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if disabled {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let resp = if !disabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let p = ui.painter();

    let fill = if disabled {
        Color32::from_rgb(19, 23, 30)
    } else if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 118)
    } else if resp.hovered() {
        Color32::from_rgb(44, 53, 70)
    } else {
        Color32::from_rgb(31, 38, 52)
    };
    let stroke = if active && !disabled {
        Stroke::new(1.4_f32, accent)
    } else if resp.hovered() && !disabled {
        Stroke::new(1.1_f32, BORDER_SPECULAR)
    } else {
        Stroke::new(1.0_f32, Color32::from_rgb(66, 78, 100))
    };

    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.rect_stroke(rect, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);

    // Top 3.0px glowing LED bar (clear unlit slit when inactive)
    let led_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 3.0, rect.top() + 2.0),
        Pos2::new(rect.right() - 3.0, rect.top() + 5.0),
    );
    let led_col = if disabled {
        Color32::from_rgb(32, 38, 48)
    } else if active {
        accent
    } else {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 64)
    };
    p.rect_filled(led_rect, CornerRadius::same(1), led_col);

    let txt_col = if disabled {
        TEXT_MUTED
    } else if active {
        Color32::WHITE
    } else if resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    p.text(
        Pos2::new(rect.center().x, rect.center().y + 1.5),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(9.5),
        txt_col,
    );
    resp
}

/// High-visibility labeled ON/OFF pill switch for immediate beginner legibility.
pub fn console_led_switch(
    ui: &mut Ui,
    checked: &mut bool,
    accent: Color32,
    disabled: bool,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(58.0, 22.0),
        if disabled {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let mut changed = false;
    if !disabled && resp.clicked() {
        *checked = !*checked;
        changed = true;
    }
    let resp = if !disabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let is_on = *checked;
    let tip = if disabled {
        "Locked — click SAFE LOCK on the left rail to edit"
    } else if is_on {
        "ON (Active) — click to switch OFF"
    } else {
        "OFF — click to switch ON"
    };

    let p = ui.painter();
    let bg = if disabled {
        Color32::from_rgb(22, 27, 36)
    } else if is_on {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 175)
    } else if resp.hovered() {
        Color32::from_rgb(44, 54, 74)
    } else {
        Color32::from_rgb(30, 38, 52)
    };
    let border = if disabled {
        BORDER_HAIRLINE
    } else if is_on {
        accent
    } else if resp.hovered() {
        BORDER_SPECULAR
    } else {
        Color32::from_rgb(88, 102, 128)
    };
    p.rect_filled(rect, CornerRadius::same(11), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(if is_on { 1.5_f32 } else { 1.2_f32 }, border),
        egui::StrokeKind::Inside,
    );

    if is_on {
        p.text(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Align2::CENTER_CENTER,
            "ON",
            FontId::monospace(9.5),
            Color32::WHITE,
        );
        let knob_c = Pos2::new(rect.right() - 11.0, rect.center().y);
        p.circle_filled(knob_c, 7.8, Color32::WHITE);
        p.circle_filled(knob_c, 2.8, accent);
    } else {
        let knob_c = Pos2::new(rect.left() + 11.0, rect.center().y);
        p.circle_filled(knob_c, 7.8, Color32::from_rgb(198, 210, 226));
        p.circle_filled(knob_c, 2.5, Color32::from_rgb(76, 88, 108));
        p.text(
            Pos2::new(rect.right() - 18.0, rect.center().y),
            Align2::CENTER_CENTER,
            "OFF",
            FontId::monospace(9.0),
            Color32::from_rgb(180, 192, 212),
        );
    }
    let _ = resp.on_hover_text(tip);
    changed
}

/// Assist screen sub-tab rail (wraps cleanly on compact displays).
pub fn console_sub_tabs(ui: &mut Ui, active: &mut usize, labels: &[&str]) -> bool {
    let mut switched = false;
    egui::Frame::new()
        .fill(BG_OLED_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_HAIRLINE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(4, 3))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                for (i, &lbl) in labels.iter().enumerate() {
                    let is_act = *active == i;
                    let g = ui.painter().layout_no_wrap(
                        lbl.to_string(),
                        FontId::proportional(11.0),
                        TEXT_PRIMARY,
                    );
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(g.size().x + 20.0, 26.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let p = ui.painter();
                    if is_act {
                        p.rect_filled(rect, CornerRadius::same(3), BG_PANEL_RAISED);
                        p.rect_stroke(
                            rect,
                            CornerRadius::same(3),
                            Stroke::new(1.0_f32, BORDER_SPECULAR),
                            egui::StrokeKind::Inside,
                        );
                        p.rect_filled(
                            Rect::from_min_max(
                                Pos2::new(rect.left() + 2.0, rect.bottom() - 2.5),
                                Pos2::new(rect.right() - 2.0, rect.bottom()),
                            ),
                            CornerRadius::same(1),
                            ACCENT_BLUE,
                        );
                    } else if resp.hovered() {
                        p.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(20, 25, 34));
                    }
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        lbl,
                        FontId::proportional(11.0),
                        if is_act {
                            Color32::WHITE
                        } else if resp.hovered() {
                            TEXT_PRIMARY
                        } else {
                            TEXT_SECONDARY
                        },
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

/// Hardware Insert slot button for the 4x3 FX Inserts Bay.
pub fn console_pedal_tile(
    ui: &mut Ui,
    label: &str,
    engaged: bool,
    selected: bool,
    accent: Color32,
    width: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(80.0), 28.0), Sense::click());
    let p = ui.painter();
    let fill = if engaged {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 44)
    } else if selected {
        BG_PANEL_RAISED
    } else {
        BG_OLED_WELL
    };
    let stroke = if selected {
        Stroke::new(1.3_f32, ACCENT_BLUE_BRIGHT)
    } else if engaged {
        Stroke::new(1.1_f32, accent)
    } else {
        Stroke::new(1.0_f32, BORDER_HAIRLINE)
    };
    p.rect_filled(rect, CornerRadius::same(4), fill);
    p.rect_stroke(rect, CornerRadius::same(4), stroke, egui::StrokeKind::Inside);

    let led_pos = Pos2::new(rect.left() + 11.0, rect.center().y);
    p.circle_filled(
        led_pos,
        3.5,
        if engaged {
            accent
        } else {
            Color32::from_rgb(42, 49, 63)
        },
    );
    if engaged {
        p.circle_stroke(
            led_pos,
            4.8,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110)),
        );
    }

    let txt_col = if engaged {
        Color32::WHITE
    } else if selected {
        ACCENT_BLUE_BRIGHT
    } else {
        TEXT_SECONDARY
    };
    p.text(
        Pos2::new(rect.left() + 21.0, rect.center().y),
        Align2::LEFT_CENTER,
        label.to_uppercase(),
        FontId::monospace(9.5),
        txt_col,
    );
    resp
}

// ---------------------------------------------------------------------------
// 3. 21-Segment LED-Ring Rotary Encoder
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn console_encoder(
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
    let box_w = (size + 22.0).max(62.0);
    let box_h = size + 32.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(box_w, box_h), Sense::hover());

    let dial_center = Pos2::new(full_rect.center().x, full_rect.top() + 14.0 + size * 0.5);
    let dial_rect = Rect::from_center_size(dial_center, Vec2::splat(size + 6.0));
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let resp = ui.interact(
        dial_rect,
        ui.id().with((
            "console_enc",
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
            let sens = if fine { 0.0011 } else { 0.0052 };
            let dy = -resp.drag_delta().y as f64;
            let range = (max - min).max(1e-6);
            let next = (*value + dy * range * sens).clamp(min, max);
            if (next - *value).abs() > 1e-6 {
                *value = next;
                changed = true;
            }
        } else if resp.hovered() {
            // Require Ctrl or Shift while scrolling over knobs so trackpad/panel
            // scrolling never accidentally pegs Gain/Gate/Delay controls.
            let mod_ok = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl);
            let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
            if mod_ok && scroll_y.abs() > 0.1 {
                let fine = ui.input(|i| i.modifiers.shift);
                let step = (max - min).max(1e-6) * if fine { 0.005 } else { 0.025 };
                let dir = if scroll_y > 0.0 { 1.0 } else { -1.0 };
                let next = (*value + dir * step).clamp(min, max);
                if (next - *value).abs() > 1e-6 {
                    *value = next;
                    changed = true;
                }
            }
        }
    }

    let p = ui.painter();
    let r_ring = size * 0.48;
    let r_body = size * 0.35;
    let start_ang = 0.75 * PI;
    let sweep = 1.5 * PI;
    let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
    let is_bipolar = min < 0.0 && max > 0.0;
    let zero_norm = if is_bipolar {
        ((0.0 - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    // Top parameter label
    p.text(
        Pos2::new(full_rect.center().x, full_rect.top() + 6.0),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(8.5),
        if disabled { TEXT_MUTED } else { TEXT_SECONDARY },
    );

    // 21 discrete illuminated LED ring segments
    let led_count = 21usize;
    let active_col = if disabled {
        Color32::from_rgb(65, 76, 94)
    } else {
        accent
    };
    let dim_col = Color32::from_rgb(28, 35, 48);
    let dot_r = (size * 0.048).clamp(1.4, 2.5);

    for i in 0..led_count {
        let t = i as f32 / (led_count - 1) as f32;
        let a = start_ang + sweep * t;
        let pos = Pos2::new(dial_center.x + a.cos() * r_ring, dial_center.y + a.sin() * r_ring);
        let lit = if is_bipolar {
            let lo = zero_norm.min(norm) - 0.025;
            let hi = zero_norm.max(norm) + 0.025;
            t >= lo && t <= hi && ((norm - zero_norm).abs() > 0.015 || (t - zero_norm).abs() < 0.03)
        } else {
            t <= norm + 0.02 && norm > 0.005
        };
        p.circle_filled(pos, dot_r, if lit { active_col } else { dim_col });
    }

    // Machined metallic dial body with specular rim
    let cap_fill = if resp.hovered() && !disabled {
        Color32::from_rgb(38, 46, 61)
    } else {
        Color32::from_rgb(26, 32, 44)
    };
    p.circle_filled(dial_center, r_body, cap_fill);
    p.circle_stroke(
        dial_center,
        r_body,
        Stroke::new(
            1.2_f32,
            if resp.dragged() {
                active_col
            } else {
                BORDER_SPECULAR
            },
        ),
    );
    p.circle_stroke(
        dial_center,
        (r_body - 2.2).max(2.0),
        Stroke::new(0.8_f32, BORDER_SHADOW),
    );

    // Radial indicator slit
    let cur_ang = start_ang + sweep * norm;
    let p0 = Pos2::new(
        dial_center.x + cur_ang.cos() * (r_body * 0.25),
        dial_center.y + cur_ang.sin() * (r_body * 0.25),
    );
    let p1 = Pos2::new(
        dial_center.x + cur_ang.cos() * (r_body * 0.86),
        dial_center.y + cur_ang.sin() * (r_body * 0.86),
    );
    p.line_segment([p0, p1], Stroke::new(2.2_f32, if disabled { TEXT_MUTED } else { Color32::WHITE }));

    // Bottom recessed OLED value pill
    let pill = Rect::from_center_size(
        Pos2::new(full_rect.center().x, full_rect.bottom() - 7.5),
        Vec2::new((box_w - 6.0).max(48.0), 14.0),
    );
    p.rect_filled(pill, CornerRadius::same(2), BG_OLED_WELL);
    p.rect_stroke(
        pill,
        CornerRadius::same(2),
        Stroke::new(0.8_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );
    let txt = format_knob_value(*value, min, max, unit);
    p.text(
        pill.center(),
        Align2::CENTER_CENTER,
        &txt,
        FontId::monospace(8.5),
        if disabled { TEXT_MUTED } else { active_col },
    );

    if !disabled {
        resp.on_hover_text(format!(
            "{label}: {txt} — Drag to adjust · Ctrl/Shift+Wheel to trim · Double-click to reset"
        ));
    }

    changed
}

// ---------------------------------------------------------------------------
// 4. Broadcast Linear Faders (Vertical & Horizontal)
// ---------------------------------------------------------------------------

/// Vertical broadcast linear fader with optional calibrated dB scale & 3D concave cap.
#[allow(clippy::too_many_arguments)]
pub fn console_fader(
    ui: &mut Ui,
    value_db: &mut f64,
    min_db: f64,
    max_db: f64,
    default_val: f64,
    width: f32,
    height: f32,
    accent: Color32,
    show_scale: bool,
    disabled: bool,
) -> bool {
    let mut changed = false;
    let w = if show_scale { width.max(46.0) } else { width.clamp(12.0, 32.0) };
    let h = height.max(48.0);
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), sense);

    let pad_y = 7.0_f32;
    let top = rect.top() + pad_y;
    let bot = rect.bottom() - pad_y;
    let track_h = (bot - top).max(12.0);

    if !disabled {
        if resp.double_clicked() {
            if (*value_db - default_val).abs() > 1e-6 {
                *value_db = default_val;
                changed = true;
            }
        } else if resp.clicked() || resp.dragged() {
            let fine = ui.input(|i| i.modifiers.shift);
            if resp.dragged() && fine {
                let dy = -resp.drag_delta().y as f64;
                let next = (*value_db + (dy / track_h as f64) * (max_db - min_db) * 0.22)
                    .clamp(min_db, max_db);
                if (next - *value_db).abs() > 1e-6 {
                    *value_db = next;
                    changed = true;
                }
            } else if let Some(pos) = resp.interact_pointer_pos() {
                let t = (1.0 - (pos.y - top) / track_h).clamp(0.0, 1.0) as f64;
                let next = (min_db + t * (max_db - min_db)).clamp(min_db, max_db);
                if (next - *value_db).abs() > 1e-4 {
                    *value_db = next;
                    changed = true;
                }
            }
        } else if resp.hovered() {
            let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
            if scroll_y.abs() > 0.1 {
                let fine = ui.input(|i| i.modifiers.shift);
                let step = if fine { 0.2 } else { 1.0 };
                let dir = if scroll_y > 0.0 { 1.0 } else { -1.0 };
                let next = (*value_db + dir * step).clamp(min_db, max_db);
                if (next - *value_db).abs() > 1e-6 {
                    *value_db = next;
                    changed = true;
                }
            }
        }
    }

    let p = ui.painter();
    let cx = if show_scale {
        rect.left() + 28.0 + (w - 28.0) * 0.5
    } else {
        rect.center().x
    };

    if show_scale {
        for &mark in &[10.0, 5.0, 0.0, -6.0, -12.0, -24.0, -36.0, -48.0] {
            if mark < min_db || mark > max_db {
                continue;
            }
            let n = ((mark - min_db) / (max_db - min_db).max(1e-6)).clamp(0.0, 1.0) as f32;
            let my = bot - n * track_h;
            let is_unity = mark.abs() < 0.1;
            let col = if is_unity { ACCENT_EMERALD } else { TEXT_MUTED };
            p.text(
                Pos2::new(rect.left() + 19.0, my),
                Align2::RIGHT_CENTER,
                if mark > 0.0 {
                    format!("+{:.0}", mark)
                } else {
                    format!("{:.0}", mark)
                },
                FontId::monospace(7.5),
                col,
            );
            p.line_segment(
                [Pos2::new(rect.left() + 21.0, my), Pos2::new(cx - 7.0, my)],
                Stroke::new(if is_unity { 1.4_f32 } else { 0.9_f32 }, col),
            );
        }
    }

    // Recessed fader trough
    let slot_w = if show_scale { 5.5 } else { 4.0 };
    let slot = Rect::from_center_size(Pos2::new(cx, (top + bot) * 0.5), Vec2::new(slot_w, track_h));
    p.rect_filled(slot, CornerRadius::same(2), BG_OLED_WELL);
    p.rect_stroke(
        slot,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    // Unity notch inside narrow faders too
    if min_db < 0.0 && max_db > 0.0 {
        let zn = ((0.0 - min_db) / (max_db - min_db).max(1e-6)).clamp(0.0, 1.0) as f32;
        let zy = bot - zn * track_h;
        p.line_segment(
            [Pos2::new(cx - 7.0, zy), Pos2::new(cx + 7.0, zy)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(22, 198, 108, 140)),
        );
    }

    let norm = ((*value_db - min_db) / (max_db - min_db).max(1e-6)).clamp(0.0, 1.0) as f32;
    let ky = bot - norm * track_h;

    if min_db < 0.0 && max_db > 0.0 && !show_scale {
        let zn = ((0.0 - min_db) / (max_db - min_db).max(1e-6)).clamp(0.0, 1.0) as f32;
        let zy = bot - zn * track_h;
        let (y0, y1) = if ky < zy { (ky, zy) } else { (zy, ky) };
        p.rect_filled(
            Rect::from_min_max(Pos2::new(cx - 1.8, y0), Pos2::new(cx + 1.8, y1)),
            CornerRadius::same(1),
            accent,
        );
    } else {
        p.rect_filled(
            Rect::from_min_max(Pos2::new(cx - 1.8, ky), Pos2::new(cx + 1.8, bot)),
            CornerRadius::same(1),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 190),
        );
    }

    // 3D machined concave broadcast fader cap
    let cap_w = if show_scale { 22.0 } else { (w - 2.0).clamp(10.0, 18.0) };
    let cap_h = if show_scale { 14.0 } else { 8.5 };
    let cap = Rect::from_center_size(Pos2::new(cx, ky), Vec2::new(cap_w, cap_h));
    p.rect_filled(cap, CornerRadius::same(2), Color32::from_rgb(46, 54, 68));
    // Upper concave highlight & lower shadow
    p.line_segment(
        [Pos2::new(cap.left() + 1.5, cap.top() + 1.5), Pos2::new(cap.right() - 1.5, cap.top() + 1.5)],
        Stroke::new(1.0_f32, Color32::from_rgb(92, 106, 130)),
    );
    p.line_segment(
        [Pos2::new(cap.left() + 1.5, cap.bottom() - 1.5), Pos2::new(cap.right() - 1.5, cap.bottom() - 1.5)],
        Stroke::new(1.0_f32, Color32::from_rgb(16, 20, 27)),
    );
    p.rect_stroke(
        cap,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, if resp.dragged() { accent } else { BORDER_SPECULAR }),
        egui::StrokeKind::Inside,
    );
    // Center index groove
    p.line_segment(
        [Pos2::new(cap.left() + 2.5, ky), Pos2::new(cap.right() - 2.5, ky)],
        Stroke::new(1.8_f32, if disabled { TEXT_MUTED } else { Color32::WHITE }),
    );
    changed
}

/// Clean horizontal broadcast fader with recessed track, 0 dB unity notch, and machined cap.
#[allow(clippy::too_many_arguments)]
pub fn console_horizontal_fader(
    ui: &mut Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    default_val: f64,
    width: f32,
    accent: Color32,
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

    let pad_x = 5.0_f32;
    let left = rect.left() + pad_x;
    let right = rect.right() - pad_x;
    let span = (right - left).max(12.0);

    if !disabled {
        if resp.double_clicked() {
            if (*value - default_val).abs() > 1e-6 {
                *value = default_val;
                changed = true;
            }
        } else if resp.clicked() || resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let t = ((pos.x - left) / span).clamp(0.0, 1.0) as f64;
                let next = (min + t * (max - min)).clamp(min, max);
                if (next - *value).abs() > 1e-4 {
                    *value = next;
                    changed = true;
                }
            }
        } else if resp.hovered() {
            let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
            if scroll_y.abs() > 0.1 {
                let step = (max - min).max(1e-6) * if ui.input(|i| i.modifiers.shift) { 0.005 } else { 0.02 };
                let next = (*value + if scroll_y > 0.0 { step } else { -step }).clamp(min, max);
                if (next - *value).abs() > 1e-6 {
                    *value = next;
                    changed = true;
                }
            }
        }
    }

    let p = ui.painter();
    let cy = rect.center().y;
    let track = Rect::from_min_max(Pos2::new(left, cy - 2.5), Pos2::new(right, cy + 2.5));
    p.rect_filled(track, CornerRadius::same(2), BG_OLED_WELL);
    p.rect_stroke(
        track,
        CornerRadius::same(2),
        Stroke::new(0.8_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    if min < 0.0 && max > 0.0 {
        let zn = ((0.0 - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
        let zx = left + zn * span;
        p.line_segment(
            [Pos2::new(zx, cy - 5.5), Pos2::new(zx, cy + 5.5)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(22, 198, 108, 150)),
        );
    }

    let norm = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0) as f32;
    let kx = left + norm * span;
    p.rect_filled(
        Rect::from_min_max(track.min, Pos2::new(kx, track.max.y)),
        CornerRadius::same(2),
        if disabled { TEXT_MUTED } else { accent },
    );

    let cap = Rect::from_center_size(Pos2::new(kx, cy), Vec2::new(9.0, 14.0));
    p.rect_filled(cap, CornerRadius::same(2), Color32::from_rgb(50, 59, 74));
    p.rect_stroke(
        cap,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, if resp.dragged() { accent } else { BORDER_SPECULAR }),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [Pos2::new(kx, cap.top() + 2.5), Pos2::new(kx, cap.bottom() - 2.5)],
        Stroke::new(1.4_f32, Color32::WHITE),
    );
    changed
}

// ---------------------------------------------------------------------------
// 5. Broadcast Metering Suite (EBU / PPM / Gain Reduction)
// ---------------------------------------------------------------------------

/// High-resolution 24-segment stereo L/R LED bargraph with dBFS scale, OVL clip LEDs,
/// and optional top-down Amber/Orange Gain Reduction (GR) bargraph.
#[allow(clippy::too_many_arguments)]
pub fn console_broadcast_lr_meter(
    ui: &mut Ui,
    width: f32,
    height: f32,
    l_rms_db: f32,
    r_rms_db: f32,
    l_peak_db: f32,
    r_peak_db: f32,
    gr_db: f32,
    show_gr: bool,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(120.0), height.max(84.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let top_pad = 14.0_f32;
    let bot_pad = 13.0_f32;
    let meter_h = (rect.height() - top_pad - bot_pad).max(40.0);
    let meter_top = rect.top() + top_pad;
    let meter_bot = meter_top + meter_h;

    let segs = 24usize;
    let gap = 1.8_f32;
    let seg_h = ((meter_h - gap * (segs as f32 - 1.0)) / segs as f32).max(1.5);
    let bar_w = 14.0_f32;

    let cx = if show_gr { rect.center().x - 14.0 } else { rect.center().x };
    let l_x = cx - 22.0 - bar_w * 0.5;
    let r_x = cx + 22.0 - bar_w * 0.5;

    let draw_bar = |x0: f32, lbl: &str, rms_db: f32, peak_db: f32| {
        let ovl = peak_db >= -0.1;
        p.circle_filled(
            Pos2::new(x0 + bar_w * 0.5, rect.top() + 7.0),
            3.0,
            if ovl {
                ACCENT_CRIMSON
            } else {
                Color32::from_rgb(42, 22, 26)
            },
        );

        let rms_norm = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
        let lit = (rms_norm * segs as f32).round() as usize;
        let pk_idx = (((peak_db + 60.0) / 60.0).clamp(0.0, 1.0) * (segs as f32 - 1.0)).round() as usize;

        for i in 0..segs {
            let y1 = meter_bot - i as f32 * (seg_h + gap);
            let y0 = y1 - seg_h;
            let srect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + bar_w, y1));
            let frac = (i as f32 + 1.0) / segs as f32;
            let base = meter_segment_color(frac);
            let col = if peak_db > -58.0 && i == pk_idx {
                Color32::WHITE
            } else if i < lit {
                base
            } else {
                Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 24)
            };
            p.rect_filled(srect, CornerRadius::same(1), col);
        }

        p.text(
            Pos2::new(x0 + bar_w * 0.5, rect.bottom() - 6.5),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(8.0),
            TEXT_SECONDARY,
        );
    };

    draw_bar(l_x, "L", l_rms_db, l_peak_db);
    draw_bar(r_x, "R", r_rms_db, r_peak_db);

    // Calibrated center dBFS scale
    for &(tick_db, lbl) in &[
        (0.0_f32, "0"),
        (-6.0, "-6"),
        (-12.0, "-12"),
        (-18.0, "-18"),
        (-24.0, "-24"),
        (-36.0, "-36"),
        (-48.0, "-48"),
        (-60.0, "-60"),
    ] {
        let tn = ((tick_db + 60.0) / 60.0).clamp(0.0, 1.0);
        let ty = meter_bot - tn * meter_h;
        p.text(
            Pos2::new(cx, ty),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(7.0),
            if tick_db.abs() < 0.1 {
                ACCENT_CRIMSON
            } else if (tick_db + 18.0).abs() < 0.1 {
                ACCENT_YELLOW
            } else {
                TEXT_MUTED
            },
        );
    }

    // Optional right-hand top-down Gain Reduction (GR) meter (0..-24 dB)
    if show_gr {
        let gr_x = r_x + bar_w + 18.0;
        let gr_w = 10.0_f32;
        let gr_mag = gr_db.abs().clamp(0.0, 24.0);
        let gr_lit = ((gr_mag / 24.0) * segs as f32).round() as usize;
        for i in 0..segs {
            // Pulls downward from top!
            let y0 = meter_top + i as f32 * (seg_h + gap);
            let y1 = y0 + seg_h;
            let srect = Rect::from_min_max(Pos2::new(gr_x, y0), Pos2::new(gr_x + gr_w, y1));
            let col = if i < gr_lit {
                if i > 14 { ACCENT_ORANGE } else { ACCENT_AMBER }
            } else {
                Color32::from_rgba_unmultiplied(245, 158, 11, 24)
            };
            p.rect_filled(srect, CornerRadius::same(1), col);
        }
        p.text(
            Pos2::new(gr_x + gr_w * 0.5, rect.top() + 7.0),
            Align2::CENTER_CENTER,
            "GR",
            FontId::monospace(7.5),
            ACCENT_AMBER,
        );
        p.text(
            Pos2::new(gr_x + gr_w * 0.5, rect.bottom() - 6.5),
            Align2::CENTER_CENTER,
            if gr_mag > 0.1 {
                format!("-{gr_mag:.0}")
            } else {
                "0".into()
            },
            FontId::monospace(7.5),
            if gr_mag > 0.1 { ACCENT_AMBER } else { TEXT_MUTED },
        );
    }
}

/// Compact vertical strip meter: left 20-segment signal level + right thin top-down orange GR bar.
pub fn console_strip_meter_with_gr(
    ui: &mut Ui,
    height: f32,
    rms_db: f32,
    peak_db: f32,
    gr_db: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0, height.max(60.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(0.8_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let segs = 20usize;
    let gap = 1.6_f32;
    let inner_h = (rect.height() - 6.0).max(30.0);
    let seg_h = ((inner_h - gap * (segs as f32 - 1.0)) / segs as f32).max(1.4);

    let sig_x = rect.left() + 3.0;
    let sig_w = 9.0_f32;
    let rms_norm = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
    let lit = (rms_norm * segs as f32).round() as usize;
    let pk_idx = (((peak_db + 60.0) / 60.0).clamp(0.0, 1.0) * (segs as f32 - 1.0)).round() as usize;

    let is_clipping = peak_db >= -0.15;
    for i in 0..segs {
        let y1 = rect.bottom() - 3.0 - i as f32 * (seg_h + gap);
        let y0 = y1 - seg_h;
        let srect = Rect::from_min_max(Pos2::new(sig_x, y0), Pos2::new(sig_x + sig_w, y1));
        let frac = (i as f32 + 1.0) / segs as f32;
        let base = meter_segment_color(frac);
        let col = if is_clipping && i == segs - 1 {
            ACCENT_CRIMSON
        } else if peak_db > -58.0 && i == pk_idx {
            Color32::WHITE
        } else if i < lit {
            base
        } else {
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 22)
        };
        p.rect_filled(srect, CornerRadius::same(1), col);
    }

    // Right thin top-down GR bar
    let gr_x = sig_x + sig_w + 3.0;
    let gr_w = 4.5_f32;
    let gr_lit = ((gr_db.abs().clamp(0.0, 24.0) / 24.0) * segs as f32).round() as usize;
    for i in 0..segs {
        let y0 = rect.top() + 3.0 + i as f32 * (seg_h + gap);
        let y1 = y0 + seg_h;
        let srect = Rect::from_min_max(Pos2::new(gr_x, y0), Pos2::new(gr_x + gr_w, y1));
        let col = if i < gr_lit {
            ACCENT_ORANGE
        } else {
            Color32::from_rgba_unmultiplied(245, 158, 11, 20)
        };
        p.rect_filled(srect, CornerRadius::same(1), col);
    }
}

/// Crisp segmented horizontal LED bargraph with floating peak segment.
pub fn console_horizontal_led_meter(
    ui: &mut Ui,
    db: f32,
    peak_db: f32,
    width: f32,
    height: f32,
    segments: usize,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(36.0), height.max(4.0)), Sense::hover());
    paint_console_horizontal_led_meter(ui.painter(), rect, db, peak_db, segments);
}

pub fn paint_console_horizontal_led_meter(
    p: &egui::Painter,
    rect: Rect,
    db: f32,
    peak_db: f32,
    segments: usize,
) {
    let segs = segments.max(6);
    let gap = 2.0_f32;
    let seg_w = ((rect.width() - gap * (segs as f32 - 1.0)) / segs as f32).max(1.8);
    let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let lit = (norm * segs as f32).round() as usize;
    let pk_idx = (((peak_db + 60.0) / 60.0).clamp(0.0, 1.0) * (segs as f32 - 1.0)).round() as usize;

    for i in 0..segs {
        let x0 = rect.left() + i as f32 * (seg_w + gap);
        let srect = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x0 + seg_w, rect.bottom()));
        let frac = (i as f32 + 1.0) / segs as f32;
        let base = meter_segment_color(frac);
        let col = if peak_db > -58.0 && i == pk_idx {
            Color32::WHITE
        } else if i < lit {
            base
        } else {
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 26)
        };
        p.rect_filled(srect, CornerRadius::same(1), col);
    }
}

/// Compact horizontal right-to-left Amber/Orange Gain Reduction bar (`0..-24 dB`).
pub fn console_gr_bar(ui: &mut Ui, label: &str, gr_db: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(100.0), 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(0.8_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let mag = gr_db.abs().clamp(0.0, 24.0);
    p.text(
        Pos2::new(rect.left() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(8.5),
        TEXT_SECONDARY,
    );

    let bar_x0 = rect.left() + 58.0;
    let bar_x1 = rect.right() - 48.0;
    if bar_x1 > bar_x0 + 16.0 {
        let bar_rect = Rect::from_min_max(
            Pos2::new(bar_x0, rect.center().y - 3.5),
            Pos2::new(bar_x1, rect.center().y + 3.5),
        );
        p.rect_filled(bar_rect, CornerRadius::same(2), Color32::from_rgb(24, 29, 38));
        let frac = mag / 24.0;
        if frac > 0.005 {
            let fw = bar_rect.width() * frac;
            // Right-to-left gain reduction bar
            let fill = Rect::from_min_max(
                Pos2::new(bar_rect.right() - fw, bar_rect.top()),
                bar_rect.max,
            );
            p.rect_filled(
                fill,
                CornerRadius::same(2),
                if mag > 12.0 { ACCENT_ORANGE } else { ACCENT_AMBER },
            );
        }
    }

    p.text(
        Pos2::new(rect.right() - 6.0, rect.center().y),
        Align2::RIGHT_CENTER,
        if mag > 0.05 {
            format!("-{mag:.1}dB")
        } else {
            "0.0dB".into()
        },
        FontId::monospace(8.5),
        if mag > 0.05 { ACCENT_AMBER } else { TEXT_MUTED },
    );
}

// ---------------------------------------------------------------------------
// 6. Mini-TFT Channel Scribble Strip
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn console_strip_oled(
    ui: &mut Ui,
    width: f32,
    path_id: &str,
    name: &str,
    sublabel: &str,
    path_color: Color32,
    is_selected: bool,
    badges: &[(&str, bool, Color32)],
) -> Response {
    let w = width.max(96.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 50.0), Sense::click());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(
            if is_selected { 1.3_f32 } else { 1.0_f32 },
            if is_selected {
                ACCENT_BLUE_BRIGHT
            } else if resp.hovered() {
                BORDER_SPECULAR
            } else {
                BORDER_HAIRLINE
            },
        ),
        egui::StrokeKind::Inside,
    );

    // 3px top path-color LED bar
    p.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, rect.top() + 1.0),
            Pos2::new(rect.right() - 1.0, rect.top() + 4.0),
        ),
        CornerRadius::same(1),
        path_color,
    );

    // Top row: Path ID pill + status micro-LEDs
    let id_galley = p.layout_no_wrap(path_id.to_string(), FontId::monospace(8.5), Color32::WHITE);
    let pill_w = id_galley.size().x + 10.0;
    let id_pill = Rect::from_min_size(Pos2::new(rect.left() + 5.0, rect.top() + 7.0), Vec2::new(pill_w, 14.0));
    p.rect_filled(
        id_pill,
        CornerRadius::same(2),
        if is_selected {
            ACCENT_BLUE
        } else {
            Color32::from_rgba_unmultiplied(path_color.r(), path_color.g(), path_color.b(), 64)
        },
    );
    p.text(
        id_pill.center(),
        Align2::CENTER_CENTER,
        path_id,
        FontId::monospace(8.5),
        Color32::WHITE,
    );

    let mut bx = rect.right() - 5.0;
    for &(b_lbl, b_on, b_col) in badges.iter().rev() {
        let bw = (b_lbl.len() as f32 * 5.2 + 6.0).max(20.0);
        let brect = Rect::from_min_size(Pos2::new(bx - bw, rect.top() + 7.5), Vec2::new(bw, 13.0));
        if brect.left() <= id_pill.right() + 4.0 {
            break;
        }
        p.rect_filled(
            brect,
            CornerRadius::same(2),
            if b_on {
                Color32::from_rgba_unmultiplied(b_col.r(), b_col.g(), b_col.b(), 54)
            } else {
                Color32::from_rgb(18, 22, 29)
            },
        );
        p.text(
            brect.center(),
            Align2::CENTER_CENTER,
            b_lbl,
            FontId::monospace(7.5),
            if b_on { b_col } else { TEXT_MUTED },
        );
        bx -= bw + 3.0;
    }

    // Channel / Speaker Hardware Name
    p.text(
        Pos2::new(rect.left() + 6.0, rect.top() + 29.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(11.0),
        TEXT_PRIMARY,
    );

    // Subtitle
    p.text(
        Pos2::new(rect.left() + 6.0, rect.bottom() - 8.5),
        Align2::LEFT_CENTER,
        sublabel,
        FontId::monospace(8.0),
        path_color,
    );

    resp
}

// ---------------------------------------------------------------------------
// 7. Graphical DSP, Interactive EQ & Spectrum Bridge Screens
// ---------------------------------------------------------------------------

/// signature Dynamics Transfer Curve (`-60..0 dBFS` Input vs Output).
/// Combines Gate, Compressor, and True-Peak Limiter into an interactive-looking live graph
/// with 1:1 unity reference, shaded amber knee curve, and live cyan operating dot.
#[allow(clippy::too_many_arguments)]
pub fn console_dynamics_curve(
    ui: &mut Ui,
    width: f32,
    height: f32,
    gate_on: bool,
    gate_thresh_db: f64,
    gate_range_db: f64,
    comp_on: bool,
    comp_thresh_db: f64,
    comp_ratio: f64,
    comp_makeup_db: f64,
    lim_on: bool,
    lim_ceil_db: f64,
    live_in_db: f32,
    live_gr_db: f32,
    title: &str,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(150.0), height.max(92.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 26.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 14.0),
    );
    let to_x = |db: f64| -> f32 {
        let n = ((db.clamp(-60.0, 0.0) + 60.0) / 60.0) as f32;
        plot.left() + n * plot.width()
    };
    let to_y = |db: f64| -> f32 {
        let n = ((db.clamp(-60.0, 0.0) + 60.0) / 60.0) as f32;
        plot.bottom() - n * plot.height()
    };

    for db in [-48.0_f64, -36.0, -24.0, -12.0, 0.0] {
        let x = to_x(db);
        let y = to_y(db);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(0.8_f32, GRID_LINE));
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.8_f32, GRID_LINE));
        p.text(
            Pos2::new(rect.left() + 13.0, y),
            Align2::CENTER_CENTER,
            format!("{:.0}", db),
            FontId::monospace(7.0),
            TEXT_MUTED,
        );
    }

    // 1:1 unity diagonal reference
    p.line_segment(
        [Pos2::new(plot.left(), plot.bottom()), Pos2::new(plot.right(), plot.top())],
        Stroke::new(1.0_f32, Color32::from_rgb(52, 62, 80)),
    );

    let eval_transfer = |in_db: f64| -> f64 {
        let mut out = in_db;
        if gate_on && in_db < gate_thresh_db {
            let diff = gate_thresh_db - in_db;
            let atten = (diff * 1.5).min(gate_range_db.abs());
            out -= atten;
        }
        if comp_on && out > comp_thresh_db {
            let r = comp_ratio.max(1.0);
            out = comp_thresh_db + (out - comp_thresh_db) / r;
        }
        if comp_on {
            out += comp_makeup_db;
        }
        if lim_on && out > lim_ceil_db {
            out = lim_ceil_db;
        }
        out.clamp(-60.0, 0.0)
    };

    let steps = 64usize;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let in_db = -60.0 + (i as f64 / steps as f64) * 60.0;
            Pos2::new(to_x(in_db), to_y(eval_transfer(in_db)))
        })
        .collect();
    paint_curve_area_fill(
        p,
        &pts,
        plot.bottom(),
        Color32::from_rgba_unmultiplied(245, 158, 11, 24),
    );
    p.add(Shape::line(pts, Stroke::new(2.0_f32, ACCENT_AMBER)));

    // Threshold vertical guide ticks
    if comp_on {
        let tx = to_x(comp_thresh_db);
        p.line_segment(
            [Pos2::new(tx, plot.top()), Pos2::new(tx, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(245, 158, 11, 110)),
        );
    }
    if lim_on {
        let ly = to_y(lim_ceil_db);
        p.line_segment(
            [Pos2::new(plot.left(), ly), Pos2::new(plot.right(), ly)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(230, 57, 70, 140)),
        );
    }

    // Live operating dot riding along curve
    let in_clamped = (live_in_db as f64).clamp(-60.0, 0.0);
    let out_clamped = (eval_transfer(in_clamped) - live_gr_db.abs() as f64 * 0.25).clamp(-60.0, 0.0);
    let op = Pos2::new(to_x(in_clamped), to_y(out_clamped));
    p.circle_filled(op, 4.0, ACCENT_BLUE_BRIGHT);
    p.circle_stroke(op, 5.5, Stroke::new(1.0_f32, Color32::WHITE));

    p.text(
        Pos2::new(rect.left() + 8.0, rect.top() + 9.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(8.5),
        ACCENT_AMBER,
    );
}

/// Interactive Parametric EQ Screen with translucent curve fill, RTA overlay,
/// and direct node drag-and-drop (`b.frequency` & `b.gain_db`).
/// Returns `(changed, Option<clicked_band_index>)`.
#[allow(clippy::too_many_arguments)]
pub fn console_eq_plot_interactive(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    curve_db: &[(f32, f32)],
    bands: &mut [EqBandModel],
    active_range: (usize, usize),
    curve_color: Color32,
    title: &str,
    locked: bool,
) -> (bool, Option<usize>) {
    let mut changed = false;
    let mut clicked_band: Option<usize> = None;

    let w = ui.available_width().max(260.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height.max(110.0)), Sense::hover());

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
    let x_to_hz = |x: f32| -> f64 {
        let t = ((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
        (f_min + t * (f_max - f_min)).exp() as f64
    };
    let db_to_y = |db: f32| -> f32 {
        let norm = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0).clamp(0.0, 1.0);
        plot.bottom() - norm * plot.height()
    };
    let y_to_db = |y: f32| -> f64 {
        let norm = (1.0 - (y - plot.top()) / plot.height().max(1.0)).clamp(0.0, 1.0);
        (-18.0 + norm * 36.0) as f64
    };

    // Interact with EQ band handles FIRST (using current painter coordinates)
    let mut hovered_idx: Option<usize> = None;
    for (idx, b) in bands.iter_mut().enumerate() {
        if !b.enabled {
            continue;
        }
        let cx = hz_to_x(b.frequency as f32);
        let cy = db_to_y(b.gain_db as f32);
        let hit_rect = Rect::from_center_size(Pos2::new(cx, cy), Vec2::splat(16.0));
        let hresp = ui.interact(
            hit_rect,
            ui.id().with(("console_eq_node", idx)),
            if locked { Sense::hover() } else { Sense::click_and_drag() },
        );
        if hresp.hovered() || hresp.dragged() {
            hovered_idx = Some(idx);
        }
        if !locked {
            if hresp.clicked() || hresp.drag_started() {
                clicked_band = Some(idx);
            }
            if hresp.dragged() {
                if let Some(pos) = hresp.interact_pointer_pos() {
                    b.frequency = x_to_hz(pos.x).clamp(20.0, 20000.0);
                    b.gain_db = y_to_db(pos.y).clamp(-18.0, 18.0);
                    changed = true;
                }
            } else if hresp.double_clicked() {
                b.gain_db = 0.0;
                changed = true;
            }
        }
    }

    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    for hz in [30.0, 60.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = hz_to_x(hz);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0_f32, GRID_LINE));
        let lbl = if hz >= 1000.0 {
            format!("{}k", (hz / 1000.0) as u32)
        } else {
            format!("{}", hz as u32)
        };
        p.text(Pos2::new(x, rect.bottom() - 9.0), Align2::CENTER_CENTER, lbl, FontId::monospace(8.0), TEXT_MUTED);
    }

    let y_zero = db_to_y(0.0);
    for db in [-18.0_f32, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0] {
        let y = db_to_y(db);
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db.abs() < 0.1 { BORDER_SPECULAR } else { GRID_LINE }),
        );
        p.text(
            Pos2::new(rect.left() + 17.0, y),
            Align2::CENTER_CENTER,
            format!("{:+.0}", db),
            FontId::monospace(8.0),
            TEXT_MUTED,
        );
    }

    // Live RTA overlay
    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(180);
        let step = (rta_freqs.len() / 180).max(1);
        for i in (1..rta_freqs.len()).step_by(step) {
            let hz = rta_freqs[i];
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let norm = ((rta_post_db[i].clamp(-100.0, 12.0) + 100.0) / 112.0).clamp(0.0, 1.0);
            pts.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
        }
        if pts.len() >= 2 {
            paint_curve_area_fill(
                p,
                &pts,
                plot.bottom(),
                Color32::from_rgba_unmultiplied(0, 184, 212, 22),
            );
            p.add(Shape::line(
                pts,
                Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(0, 184, 212, 145)),
            ));
        }
    }

    // Shaded translucent area between EQ curve and 0 dB line + crisp stroke
    if curve_db.len() >= 2 {
        let pts: Vec<Pos2> = curve_db
            .iter()
            .map(|&(hz, db)| Pos2::new(hz_to_x(hz), db_to_y(db)))
            .collect();
        paint_curve_area_fill(
            p,
            &pts,
            y_zero,
            Color32::from_rgba_unmultiplied(curve_color.r(), curve_color.g(), curve_color.b(), 36),
        );
        p.add(Shape::line(pts, Stroke::new(2.2_f32, curve_color)));
    }

    // Draw EQ band nodes
    for (idx, b) in bands.iter().enumerate() {
        if !b.enabled {
            continue;
        }
        let in_bank = idx >= active_range.0 && idx < active_range.1;
        let active = in_bank && b.gain_db.abs() > 0.1;
        let is_hov = hovered_idx == Some(idx);
        let c = Pos2::new(hz_to_x(b.frequency as f32), db_to_y(b.gain_db as f32));
        let r = if is_hov { 6.5 } else if active { 5.2 } else if in_bank { 3.8 } else { 2.8 };
        let col = if is_hov {
            Color32::WHITE
        } else if active {
            ACCENT_BLUE_BRIGHT
        } else if in_bank {
            curve_color
        } else {
            TEXT_MUTED
        };
        p.circle_filled(c, r, col);
        if is_hov || active {
            p.circle_stroke(c, r + 2.0, Stroke::new(1.1_f32, Color32::WHITE));
            p.text(
                Pos2::new(c.x, (c.y - 12.0).max(plot.top() + 8.0)),
                Align2::CENTER_CENTER,
                format!("B{}", idx + 1),
                FontId::monospace(8.5),
                Color32::WHITE,
            );
        }
    }

    p.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 11.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(9.5),
        curve_color,
    );
    p.text(
        Pos2::new(rect.right() - 10.0, rect.top() + 11.0),
        Align2::RIGHT_CENTER,
        "DRAG NODES  |  DBL-CLICK: 0 dB",
        FontId::monospace(8.0),
        TEXT_MUTED,
    );

    (changed, clicked_band)
}

/// Read-only frequency + live RTA plot (used in Clarity Kitchen Master Bus RTA).
pub fn console_rta_plot(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    curve_color: Color32,
    title: &str,
) {
    let w = ui.available_width().max(260.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height.max(100.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 20.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 18.0),
    );
    let f_min = 20.0_f32.ln();
    let f_max = 20_000.0_f32.ln();
    let hz_to_x = |hz: f32| -> f32 {
        let t = ((hz.clamp(20.0, 20_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0);
        plot.left() + t * plot.width()
    };

    for hz in [30.0, 60.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = hz_to_x(hz);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0_f32, GRID_LINE));
        let lbl = if hz >= 1000.0 {
            format!("{}k", (hz / 1000.0) as u32)
        } else {
            format!("{}", hz as u32)
        };
        p.text(Pos2::new(x, rect.bottom() - 9.0), Align2::CENTER_CENTER, lbl, FontId::monospace(8.0), TEXT_MUTED);
    }

    for db in [-72.0_f32, -54.0, -36.0, -18.0, 0.0] {
        let norm = (db + 84.0) / 96.0;
        let y = plot.bottom() - norm * plot.height();
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0_f32, GRID_LINE));
        p.text(Pos2::new(rect.left() + 17.0, y), Align2::CENTER_CENTER, format!("{:.0}", db), FontId::monospace(8.0), TEXT_MUTED);
    }

    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(180);
        let step = (rta_freqs.len() / 180).max(1);
        for i in (1..rta_freqs.len()).step_by(step) {
            let hz = rta_freqs[i];
            if !(20.0..=20_000.0).contains(&hz) {
                continue;
            }
            let norm = ((rta_post_db[i].clamp(-84.0, 12.0) + 84.0) / 96.0).clamp(0.0, 1.0);
            pts.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
        }
        if pts.len() >= 2 {
            paint_curve_area_fill(
                p,
                &pts,
                plot.bottom(),
                Color32::from_rgba_unmultiplied(curve_color.r(), curve_color.g(), curve_color.b(), 32),
            );
            p.add(Shape::line(pts, Stroke::new(1.8_f32, curve_color)));
        }
    }

    p.text(Pos2::new(rect.left() + 10.0, rect.top() + 10.0), Align2::LEFT_CENTER, title, FontId::monospace(9.5), curve_color);
}

/// Compact live frequency response graph for Input Channel 3-Band EQ + HPF.
#[allow(clippy::too_many_arguments)]
pub fn console_channel_eq_mini_plot(
    ui: &mut Ui,
    width: f32,
    height: f32,
    hpf_hz: f64,
    low_db: f64,
    mid_db: f64,
    mid_freq_hz: f64,
    high_db: f64,
    sample_rate: f64,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(150.0), height.max(72.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 16.0),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 14.0),
    );
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let hz_to_x = |hz: f64| -> f32 {
        let t = ((hz.clamp(20.0, 20_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0) as f32;
        plot.left() + t * plot.width()
    };
    let db_to_y = |db: f64| -> f32 {
        let n = ((db.clamp(-18.0, 18.0) + 18.0) / 36.0) as f32;
        plot.bottom() - n * plot.height()
    };

    for hz in [60.0, 250.0, 1000.0, 4000.0, 16000.0] {
        let x = hz_to_x(hz);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(0.8_f32, GRID_LINE));
        let lbl = if hz >= 1000.0 { format!("{}k", (hz / 1000.0) as u32) } else { format!("{}", hz as u32) };
        p.text(Pos2::new(x, rect.bottom() - 7.0), Align2::CENTER_CENTER, lbl, FontId::monospace(7.0), TEXT_MUTED);
    }
    let y0 = db_to_y(0.0);
    for db in [-12.0_f64, 0.0, 12.0] {
        let y = db_to_y(db);
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(0.8_f32, if db.abs() < 0.1 { BORDER_SPECULAR } else { GRID_LINE }),
        );
        p.text(Pos2::new(rect.left() + 12.0, y), Align2::CENTER_CENTER, format!("{:+.0}", db), FontId::monospace(7.0), TEXT_MUTED);
    }

    let sr = sample_rate.max(44_100.0);
    let n = 80usize;
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let hz = (f_min + (f_max - f_min) * (i as f64 / (n - 1) as f64)).exp();
        let mut mag = 1.0_f64;
        let mul_mag = |kind: BiquadKind, freq: f64, q: f64, gain: f64| -> f64 {
            let (re, im) = eval_biquad_complex(kind, sr, freq, q, gain, hz);
            (re * re + im * im).sqrt().max(1e-6)
        };
        if hpf_hz > 22.0 {
            mag *= mul_mag(BiquadKind::Highpass, hpf_hz, 0.707, 0.0);
        }
        if low_db.abs() > 0.05 {
            mag *= mul_mag(BiquadKind::Lowshelf, 100.0, 0.707, low_db);
        }
        if mid_db.abs() > 0.05 {
            mag *= mul_mag(BiquadKind::Peaking, mid_freq_hz, 1.2, mid_db);
        }
        if high_db.abs() > 0.05 {
            mag *= mul_mag(BiquadKind::Highshelf, 8000.0, 0.707, high_db);
        }
        let db = 20.0 * mag.log10();
        pts.push(Pos2::new(hz_to_x(hz), db_to_y(db)));
    }
    paint_curve_area_fill(
        p,
        &pts,
        y0,
        Color32::from_rgba_unmultiplied(0, 156, 230, 34),
    );
    p.add(Shape::line(pts, Stroke::new(1.8_f32, ACCENT_BLUE_BRIGHT)));
    p.text(
        Pos2::new(rect.left() + 7.0, rect.top() + 8.0),
        Align2::LEFT_CENTER,
        "HPF + 3-BAND RESPONSE",
        FontId::monospace(8.0),
        ACCENT_BLUE_BRIGHT,
    );
}

/// Overlay curve descriptor `(short_label, line_color, (freq_hz, mag_db)_points)` for multi-output crossover graphs.
pub type XoverCurveOverlay<'a> = (&'a str, Color32, Vec<(f32, f32)>);

/// Dual-axis Magnitude (`-24..+12 dB`, multi-output passband overlay) + Acoustic Phase (`-180..+180 deg`) plot.
#[allow(clippy::too_many_arguments)]
pub fn console_xover_mag_phase_graph(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    mag_db: &[(f32, f32)],
    phase_deg: &[(f32, f32)],
    extra_mag_curves: &[XoverCurveOverlay<'_>],
    mag_color: Color32,
    phase_color: Color32,
    title: &str,
) {
    let w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height.max(110.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 22.0),
        Pos2::new(rect.right() - 38.0, rect.bottom() - 20.0),
    );
    let f_min = 20.0_f32.ln();
    let f_max = 20_000.0_f32.ln();
    let hz_to_x = |hz: f32| -> f32 {
        let t = ((hz.clamp(20.0, 20_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0);
        plot.left() + t * plot.width()
    };

    for hz in [30.0, 60.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = hz_to_x(hz);
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0_f32, GRID_LINE));
        let lbl = if hz >= 1000.0 {
            format!("{}k", (hz / 1000.0) as u32)
        } else {
            format!("{}", hz as u32)
        };
        p.text(Pos2::new(x, rect.bottom() - 9.0), Align2::CENTER_CENTER, lbl, FontId::monospace(8.0), TEXT_MUTED);
    }

    for (db, deg) in [
        (-24.0_f32, "-180"),
        (-18.0, "-120"),
        (-12.0, "-60"),
        (-6.0, "0"),
        (0.0, "+60"),
        (6.0, "+120"),
        (12.0, "+180"),
    ] {
        let norm = (db + 24.0) / 36.0;
        let y = plot.bottom() - norm * plot.height();
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db.abs() < 0.1 { BORDER_SPECULAR } else { GRID_LINE }),
        );
        p.text(Pos2::new(rect.left() + 17.0, y), Align2::CENTER_CENTER, format!("{:+.0}", db), FontId::monospace(8.0), TEXT_MUTED);
        p.text(
            Pos2::new(rect.right() - 19.0, y),
            Align2::CENTER_CENTER,
            format!("{deg}d"),
            FontId::monospace(7.5),
            Color32::from_rgba_unmultiplied(phase_color.r(), phase_color.g(), phase_color.b(), 180),
        );
    }

    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut pts = Vec::with_capacity(160);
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
            p.add(Shape::line(pts, Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(0, 184, 212, 85))));
        }
    }

    // Secondary physical outputs passband curves (so engineers see sub + tops + fill together!)
    for &(_, col, ref curve) in extra_mag_curves {
        if curve.len() >= 2 {
            let pts: Vec<Pos2> = curve
                .iter()
                .map(|&(hz, db)| {
                    let norm = ((db.clamp(-24.0, 12.0) + 24.0) / 36.0).clamp(0.0, 1.0);
                    Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height())
                })
                .collect();
            paint_curve_area_fill(
                p,
                &pts,
                plot.bottom(),
                Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 16),
            );
            p.add(Shape::line(
                pts,
                Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 175)),
            ));
        }
    }

    // Phase response (-180..+180 deg, split cleanly at wrap jumps)
    if phase_deg.len() >= 2 {
        let mut seg = Vec::with_capacity(phase_deg.len());
        let mut prev_deg = phase_deg[0].1;
        let ph_col = Color32::from_rgba_unmultiplied(phase_color.r(), phase_color.g(), phase_color.b(), 195);
        for &(hz, deg) in phase_deg {
            if (deg - prev_deg).abs() > 150.0 && seg.len() >= 2 {
                p.add(Shape::line(std::mem::take(&mut seg), Stroke::new(1.4_f32, ph_col)));
            } else if (deg - prev_deg).abs() > 150.0 {
                seg.clear();
            }
            let norm = ((deg.clamp(-180.0, 180.0) + 180.0) / 360.0).clamp(0.0, 1.0);
            seg.push(Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height()));
            prev_deg = deg;
        }
        if seg.len() >= 2 {
            p.add(Shape::line(seg, Stroke::new(1.4_f32, ph_col)));
        }
    }

    if mag_db.len() >= 2 {
        let pts: Vec<Pos2> = mag_db
            .iter()
            .map(|&(hz, db)| {
                let norm = ((db.clamp(-24.0, 12.0) + 24.0) / 36.0).clamp(0.0, 1.0);
                Pos2::new(hz_to_x(hz), plot.bottom() - norm * plot.height())
            })
            .collect();
        paint_curve_area_fill(
            p,
            &pts,
            plot.bottom(),
            Color32::from_rgba_unmultiplied(mag_color.r(), mag_color.g(), mag_color.b(), 34),
        );
        p.add(Shape::line(pts, Stroke::new(2.4_f32, mag_color)));
    }

    p.text(Pos2::new(rect.left() + 10.0, rect.top() + 11.0), Align2::LEFT_CENTER, title, FontId::monospace(9.0), mag_color);
    if !extra_mag_curves.is_empty() {
        let mut lx = plot.right() - 6.0;
        for &(lbl, col, _) in extra_mag_curves.iter().rev().take(4) {
            let g = p.layout_no_wrap(lbl.to_string(), FontId::monospace(7.5), col);
            let bw = g.size().x + 8.0;
            lx -= bw + 4.0;
            if lx < rect.left() + 260.0 {
                break;
            }
            let pill = Rect::from_min_size(Pos2::new(lx, rect.top() + 4.0), Vec2::new(bw, 13.0));
            p.rect_filled(pill, CornerRadius::same(2), Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 24));
            p.text(pill.center(), Align2::CENTER_CENTER, lbl, FontId::monospace(7.5), col);
        }
    }
    p.text(Pos2::new(rect.right() - 10.0, rect.top() + 11.0), Align2::RIGHT_CENTER, "MAG | PHASE", FontId::monospace(8.0), phase_color);
}

/// Interactive 24-Filter Fixed + Live Acoustic Feedback Suppressor RTA & Notch Graph.
/// Returns `Some(clicked_hz)` when the operator clicks inside the plot area.
#[allow(clippy::too_many_arguments)]
pub fn console_afs_rta_graph(
    ui: &mut Ui,
    height: f32,
    rta_freqs: &[f32],
    rta_post_db: &[f32],
    afs_tel: &AfsTelemetry,
    sample_rate: u32,
    selected_slot: usize,
    ring_hz: Option<f32>,
    title: &str,
) -> Option<f32> {
    let w = ui.available_width().max(320.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height.max(115.0)), Sense::click());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 20.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 20.0),
    );
    let f_min = 20.0_f64.ln();
    let f_max = 20_000.0_f64.ln();
    let hz_to_x = |hz: f64| -> f32 {
        let t = ((hz.clamp(20.0, 20_000.0).ln() - f_min) / (f_max - f_min)).clamp(0.0, 1.0);
        plot.left() + (t as f32) * plot.width()
    };
    let rta_y = |db: f32| -> f32 {
        let norm = ((db.clamp(-90.0, 0.0) + 90.0) / 90.0).clamp(0.0, 1.0);
        plot.bottom() - norm * plot.height()
    };
    let notch_top = plot.top() + 4.0;
    let notch_bot = plot.top() + plot.height() * 0.68;
    let notch_y = |db: f32| -> f32 {
        let t = ((-db).clamp(0.0, 24.0) / 24.0).clamp(0.0, 1.0);
        notch_top + t * (notch_bot - notch_top)
    };

    for hz in [30.0, 60.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = hz_to_x(hz);
        p.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, GRID_LINE),
        );
        let lbl = if hz >= 1000.0 {
            format!("{}k", (hz / 1000.0) as u32)
        } else {
            format!("{}", hz as u32)
        };
        p.text(
            Pos2::new(x, rect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(8.0),
            TEXT_MUTED,
        );
    }
    for db in [0.0_f32, -12.0, -24.0, -48.0, -72.0] {
        let y = rta_y(db);
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, GRID_LINE),
        );
        p.text(
            Pos2::new(rect.left() + 17.0, y),
            Align2::CENTER_CENTER,
            format!("{:.0}", db),
            FontId::monospace(7.5),
            TEXT_MUTED,
        );
    }
    p.line_segment(
        [Pos2::new(plot.left(), notch_top), Pos2::new(plot.right(), notch_top)],
        Stroke::new(1.0_f32, BORDER_SPECULAR),
    );

    // Live Post Spectrum RTA curve (-90..0 dB)
    if rta_freqs.len() == rta_post_db.len() && rta_freqs.len() > 8 {
        let mut rta_pts: Vec<Pos2> = Vec::with_capacity(140);
        let step = 140usize;
        for i in 0..step {
            let t = i as f64 / (step - 1) as f64;
            let f = (f_min + t * (f_max - f_min)).exp() as f32;
            let idx = rta_freqs
                .partition_point(|&rf| rf < f)
                .min(rta_post_db.len() - 1);
            let db = rta_post_db[idx];
            rta_pts.push(Pos2::new(hz_to_x(f as f64), rta_y(db)));
        }
        paint_curve_area_fill(
            p,
            &rta_pts,
            plot.bottom(),
            Color32::from_rgba_unmultiplied(ACCENT_TEAL.r(), ACCENT_TEAL.g(), ACCENT_TEAL.b(), 30),
        );
        p.add(Shape::line(
            rta_pts,
            Stroke::new(
                1.3_f32,
                Color32::from_rgba_unmultiplied(ACCENT_TEAL.r(), ACCENT_TEAL.g(), ACCENT_TEAL.b(), 150),
            ),
        ));
    }

    // Combined 24-Notch Transfer Response
    let sr = sample_rate.max(8000) as f64;
    let active_notches: Vec<&crate::engine::afs::AfsLiveSlot> = afs_tel
        .filters
        .iter()
        .filter(|s| s.kind != AfsFilterKind::Empty && s.cut_db < -0.05 && !s.bypassed)
        .collect();

    let n_pts = 160usize;
    let mut curve_pts = Vec::with_capacity(n_pts);
    for i in 0..n_pts {
        let t = i as f64 / (n_pts - 1) as f64;
        let f = (f_min + t * (f_max - f_min)).exp();
        let mut total_db = 0.0_f64;
        if afs_tel.enabled && !afs_tel.bypassed {
            for s in &active_notches {
                let (re, im) = eval_biquad_complex(
                    BiquadKind::Peaking,
                    f,
                    sr,
                    (s.freq_hz as f64).clamp(20.0, sr * 0.48),
                    (s.q as f64).clamp(2.0, 140.0),
                    (s.cut_db as f64).clamp(-24.0, 0.0),
                );
                let mag = (re * re + im * im).sqrt();
                total_db += 20.0 * mag.max(1e-6).log10();
            }
        }
        curve_pts.push(Pos2::new(hz_to_x(f), notch_y(total_db as f32)));
    }
    p.add(Shape::line(curve_pts, Stroke::new(2.1_f32, ACCENT_BLUE_BRIGHT)));

    // Individual Notch Pins + Pills
    for s in &afs_tel.filters {
        if s.kind == AfsFilterKind::Empty || s.cut_db >= -0.05 {
            continue;
        }
        let x = hz_to_x(s.freq_hz as f64);
        let y = notch_y(s.cut_db);
        let is_sel = s.index == selected_slot;
        let base_col = if s.bypassed {
            TEXT_MUTED
        } else if s.kind == AfsFilterKind::Fixed {
            if is_sel { ACCENT_BLUE_BRIGHT } else { ACCENT_TEAL }
        } else if is_sel {
            ACCENT_YELLOW
        } else {
            ACCENT_AMBER
        };
        p.line_segment(
            [Pos2::new(x, notch_top), Pos2::new(x, y)],
            Stroke::new(if is_sel { 2.0_f32 } else { 1.2_f32 }, base_col),
        );
        p.circle_filled(Pos2::new(x, y), if is_sel { 4.2 } else { 3.0 }, base_col);
        if is_sel || active_notches.len() <= 12 {
            let tag = match s.kind {
                AfsFilterKind::Fixed => format!("F{}", s.index + 1),
                AfsFilterKind::Live => format!("L{}", s.index + 1),
                AfsFilterKind::Empty => String::new(),
            };
            p.text(
                Pos2::new(x, (y + 9.0).min(plot.bottom() - 8.0)),
                Align2::CENTER_CENTER,
                tag,
                FontId::monospace(7.0),
                base_col,
            );
        }
    }

    // Active detected feedback howl marker
    if let Some(rhz) = ring_hz {
        if rhz >= 60.0 {
            let rx = hz_to_x(rhz as f64);
            p.line_segment(
                [Pos2::new(rx, plot.top()), Pos2::new(rx, plot.bottom())],
                Stroke::new(1.5_f32, ACCENT_CRIMSON),
            );
            let lbl = if rhz >= 1000.0 {
                format!("RING {:.2}k", rhz / 1000.0)
            } else {
                format!("RING {:.0}", rhz)
            };
            p.text(
                Pos2::new((rx + 4.0).min(plot.right() - 52.0), plot.top() + 10.0),
                Align2::LEFT_CENTER,
                lbl,
                FontId::monospace(8.0),
                ACCENT_CRIMSON,
            );
        }
    }

    p.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 10.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(9.0),
        ACCENT_BLUE_BRIGHT,
    );
    p.text(
        Pos2::new(rect.right() - 10.0, rect.top() + 10.0),
        Align2::RIGHT_CENTER,
        &afs_tel.status_label,
        FontId::monospace(8.0),
        if afs_tel.ring_out_active {
            ACCENT_AMBER
        } else if afs_tel.enabled && !afs_tel.bypassed {
            ACCENT_EMERALD
        } else {
            TEXT_MUTED
        },
    );

    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if plot.contains(pos) {
                let norm_x = ((pos.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0) as f64;
                let clicked_hz = (f_min + norm_x * (f_max - f_min)).exp() as f32;
                return Some(clicked_hz);
            }
        }
    }
    None
}

/// Room Calibration Response Graph (Measured = Amber, Target = Steel Gray, TuneEQ Predicted = Emerald).
pub fn console_calibration_graph(
    ui: &mut Ui,
    height: f32,
    freqs_hz: &[f64],
    measured_db: &[f64],
    target_db: &[f64],
    predicted_db: &[f64],
) {
    let w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height.max(110.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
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
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0_f32, GRID_LINE));
        let lbl = if hz >= 1000.0 { format!("{}k", (hz / 1000.0) as u32) } else { format!("{}", hz as u32) };
        p.text(Pos2::new(x, rect.bottom() - 9.0), Align2::CENTER_CENTER, lbl, FontId::monospace(8.0), TEXT_MUTED);
    }
    for db in [-12.0_f64, -6.0, 0.0, 6.0, 12.0] {
        let y = db_to_y(db);
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db.abs() < 0.1 { BORDER_SPECULAR } else { GRID_LINE }),
        );
        p.text(Pos2::new(rect.left() + 17.0, y), Align2::CENTER_CENTER, format!("{:+.0}", db), FontId::monospace(8.0), TEXT_MUTED);
    }

    let draw_curve = |vals: &[f64], color: Color32, width: f32| {
        if freqs_hz.len() == vals.len() && vals.len() >= 2 {
            let pts: Vec<Pos2> = freqs_hz
                .iter()
                .zip(vals.iter())
                .map(|(&f, &d)| Pos2::new(hz_to_x(f), db_to_y(d)))
                .collect();
            p.add(Shape::line(pts, Stroke::new(width, color)));
        }
    };
    draw_curve(target_db, TEXT_SECONDARY, 1.4);
    draw_curve(measured_db, ACCENT_AMBER, 2.0);
    draw_curve(predicted_db, ACCENT_EMERALD, 2.4);

    p.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 10.0),
        Align2::LEFT_CENTER,
        "MEASURED (AMBER)  |  TARGET (STEEL)  |  TuneEQ PREDICTED (EMERALD)",
        FontId::monospace(9.0),
        ACCENT_BLUE_BRIGHT,
    );
}

const SPECTRUM_BANDS_HZ: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0,
    400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0,
    5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 19500.0,
];

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
    )
}

fn spectrum_ramp_color(norm: f32) -> Color32 {
    let n = norm.clamp(0.0, 1.0);
    if n < 0.32 {
        lerp_color(Color32::from_rgb(0, 118, 145), ACCENT_TEAL, n / 0.32)
    } else if n < 0.62 {
        lerp_color(ACCENT_TEAL, ACCENT_EMERALD, (n - 0.32) / 0.30)
    } else if n < 0.80 {
        lerp_color(ACCENT_EMERALD, ACCENT_YELLOW, (n - 0.62) / 0.18)
    } else if n < 0.92 {
        lerp_color(ACCENT_YELLOW, ACCENT_AMBER, (n - 0.80) / 0.12)
    } else {
        lerp_color(ACCENT_AMBER, ACCENT_CRIMSON, (n - 0.92) / 0.08)
    }
}

fn smooth_polyline(nodes: &[Pos2]) -> Vec<Pos2> {
    if nodes.len() < 3 {
        return nodes.to_vec();
    }
    let mut out = Vec::with_capacity(nodes.len() * 4);
    out.push(nodes[0]);
    for i in 0..nodes.len() - 1 {
        let p0 = if i == 0 { nodes[0] } else { nodes[i - 1] };
        let p1 = nodes[i];
        let p2 = nodes[i + 1];
        let p3 = if i + 2 < nodes.len() { nodes[i + 2] } else { nodes[nodes.len() - 1] };
        for s in 1..=4 {
            let t = s as f32 / 4.0;
            let t2 = t * t;
            let t3 = t2 * t;
            let catmull = |a: f32, b: f32, c: f32, d: f32| -> f32 {
                0.5 * ((2.0 * b)
                    + (-a + c) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                    + (-a + 3.0 * b - 3.0 * c + d) * t3)
            };
            out.push(Pos2::new(
                catmull(p0.x, p1.x, p2.x, p3.x),
                catmull(p0.y, p1.y, p2.y, p3.y),
            ));
        }
    }
    out
}

fn freq_note_name(hz: f32) -> String {
    const NOTES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let midi = (69.0 + 12.0 * (hz.max(16.0) / 440.0).log2()).round() as i32;
    let note = NOTES[(midi.rem_euclid(12)) as usize];
    let oct = (midi / 12) - 1;
    format!("{note}{oct}")
}

/// Broadcast 31-Band 1/3-Octave Spectrum Bridge (`0 = HYBRID`, `1 = CURVE`, `2 = SEG LED`)
/// with spectral balance zones, smooth peak-hold ribbon, and interactive hover crosshair readout.
pub fn console_spectrum_bridge(
    ui: &mut Ui,
    width: f32,
    height: f32,
    bars_db: &[f32; 31],
    peaks_db: &[f32; 31],
    mode: u8,
) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(220.0), height.max(100.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let zone_bar_h = 13.0_f32;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 28.0, rect.top() + zone_bar_h + 4.0),
        Pos2::new(rect.right() - 6.0, rect.bottom() - 17.0),
    );
    let n = 31usize;
    let inner_w = (plot.width() - 8.0).max(60.0);
    let gap = 2.2_f32;
    let bar_w = ((inner_w - gap * (n as f32 - 1.0)) / n as f32).max(2.5);
    let x_start = plot.left() + 4.0;
    let col_x = |idx: usize| -> f32 { x_start + idx as f32 * (bar_w + gap) };

    // Top spectral tonal-balance zone strip (SUB | BASS | MID | PRESENCE | AIR)
    for &(b_start, b_end, lbl, zcol) in &[
        (0usize, 5usize, "SUB", ACCENT_AMBER),
        (5, 11, "BASS", ACCENT_YELLOW),
        (11, 20, "MID", ACCENT_TEAL),
        (20, 25, "PRES", ACCENT_BLUE_BRIGHT),
        (25, 31, "AIR", ACCENT_EMERALD),
    ] {
        let zx0 = col_x(b_start);
        let zx1 = col_x(b_end - 1) + bar_w;
        let zrect = Rect::from_min_max(Pos2::new(zx0, rect.top() + 3.0), Pos2::new(zx1, rect.top() + zone_bar_h + 1.0));
        p.rect_filled(
            zrect,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(zcol.r(), zcol.g(), zcol.b(), 20),
        );
        p.text(
            zrect.center(),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(7.0),
            Color32::from_rgba_unmultiplied(zcol.r(), zcol.g(), zcol.b(), 190),
        );
        if b_start > 0 {
            let sep_x = zx0 - gap * 0.5;
            p.line_segment(
                [Pos2::new(sep_x, plot.top()), Pos2::new(sep_x, plot.bottom())],
                Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(zcol.r(), zcol.g(), zcol.b(), 32)),
            );
        }
    }

    // Calibrated dBFS graticule (-72..0 dB) with subtle -18 dBFS broadcast ref & 0 dB ceiling
    for (db, lbl) in [
        (0.0_f32, "0"),
        (-12.0, "-12"),
        (-18.0, "-18"),
        (-36.0, "-36"),
        (-54.0, "-54"),
        (-72.0, "-72"),
    ] {
        let norm = ((db + 72.0) / 72.0).clamp(0.0, 1.0);
        let y = plot.bottom() - norm * plot.height();
        let line_col = if db.abs() < 0.1 {
            Color32::from_rgba_unmultiplied(230, 57, 70, 75)
        } else if (db + 18.0).abs() < 0.1 {
            Color32::from_rgba_unmultiplied(234, 179, 8, 65)
        } else {
            GRID_LINE
        };
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.8_f32, line_col));
        let lbl_col = if (db + 18.0).abs() < 0.1 {
            Color32::from_rgba_unmultiplied(234, 179, 8, 190)
        } else {
            TEXT_MUTED
        };
        p.text(Pos2::new(rect.left() + 24.0, y), Align2::RIGHT_CENTER, lbl, FontId::monospace(7.5), lbl_col);
    }

    // Check pointer hover for interactive frequency/dBFS inspector
    let hover_band = resp.hover_pos().and_then(|pos| {
        if plot.contains(pos) {
            let rel = ((pos.x - x_start) / (bar_w + gap)).floor() as isize;
            if rel >= 0 && (rel as usize) < n {
                Some((rel as usize, pos))
            } else {
                None
            }
        } else {
            None
        }
    });

    if let Some((hb, _)) = hover_band {
        let hx0 = col_x(hb) - 1.0;
        p.rect_filled(
            Rect::from_min_max(Pos2::new(hx0, plot.top()), Pos2::new(hx0 + bar_w + 2.0, plot.bottom())),
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(56, 196, 255, 24),
        );
    }

    let mut live_nodes = Vec::with_capacity(n);
    let mut peak_nodes = Vec::with_capacity(n);
    let usable_h = (plot.height() - 4.0).max(20.0);

    for i in 0..n {
        let x0 = col_x(i);
        let norm = ((bars_db[i] + 72.0) / 72.0).clamp(0.015, 0.995);
        let pnorm = ((peaks_db[i] + 72.0) / 72.0).clamp(norm, 0.995);
        let ly = (plot.bottom() - 2.0 - norm * usable_h).clamp(plot.top() + 1.0, plot.bottom() - 2.0);
        let py = (plot.bottom() - 2.0 - pnorm * usable_h).clamp(plot.top() + 1.0, plot.bottom() - 2.0);
        live_nodes.push(Pos2::new(x0 + bar_w * 0.5, ly));
        peak_nodes.push(Pos2::new(x0 + bar_w * 0.5, py));

        // Discrete Micro-LED Brick Columns in HYBRID (0) and SEG LED (2) modes
        if mode != 1 {
            let brick_pitch = 3.8_f32;
            let brick_gap = 1.3_f32;
            let brick_rows = ((usable_h / brick_pitch).floor() as usize).clamp(12, 40);
            let row_h = ((usable_h - brick_gap * (brick_rows as f32 - 1.0)) / brick_rows as f32).max(1.4);
            let lit_rows = ((norm * brick_rows as f32).round() as usize).min(brick_rows);
            let peak_row = ((pnorm * (brick_rows as f32 - 1.0)).round() as usize).min(brick_rows - 1);
            let is_hovered = hover_band.map(|(hb, _)| hb == i).unwrap_or(false);

            for r in 0..brick_rows {
                let y1 = plot.bottom() - 2.0 - r as f32 * (row_h + brick_gap);
                let y0 = y1 - row_h;
                let srect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + bar_w, y1));
                let r_frac = (r as f32 + 1.0) / brick_rows as f32;
                let base = spectrum_ramp_color(r_frac);
                let col = if peaks_db[i] > -70.0 && r == peak_row && mode == 2 {
                    ACCENT_BLUE_BRIGHT
                } else if r < lit_rows {
                    let alpha = if is_hovered { 255 } else if mode == 0 { 200 } else { 235 };
                    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha)
                } else {
                    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), if is_hovered { 26 } else { 14 })
                };
                p.rect_filled(srect, CornerRadius::same(1), col);
            }
        }
    }

    // Luminous Smooth Spectral Contour & Peak Ribbon in HYBRID (0) and CURVE (1) modes
    if mode == 1 {
        let smooth_live = smooth_polyline(&live_nodes);
        let smooth_peaks = smooth_polyline(&peak_nodes);
        paint_curve_area_fill(
            p,
            &smooth_live,
            plot.bottom() - 2.0,
            Color32::from_rgba_unmultiplied(0, 156, 230, 52),
        );
        p.add(Shape::line(
            smooth_peaks,
            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(165, 230, 255, 165)),
        ));
        p.add(Shape::line(smooth_live, Stroke::new(2.1_f32, ACCENT_BLUE_BRIGHT)));
    } else if mode == 0 {
        let smooth_live = smooth_polyline(&live_nodes);
        let smooth_peaks = smooth_polyline(&peak_nodes);
        p.add(Shape::line(
            smooth_live,
            Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(241, 245, 249, 130)),
        ));
        p.add(Shape::line(
            smooth_peaks,
            Stroke::new(1.6_f32, Color32::from_rgba_unmultiplied(56, 196, 255, 220)),
        ));
        for (i, &pn) in peak_nodes.iter().enumerate() {
            if peaks_db[i] > -69.5 {
                p.circle_filled(pn, 1.8, Color32::WHITE);
            }
        }
    }

    // Bottom ISO Band Scale Labels
    for &(idx, txt) in &[
        (2usize, "31"),
        (5, "63"),
        (8, "125"),
        (11, "250"),
        (14, "500"),
        (17, "1k"),
        (20, "2k"),
        (23, "4k"),
        (26, "8k"),
        (29, "16k"),
    ] {
        let cx = col_x(idx) + bar_w * 0.5;
        let active_tick = hover_band.map(|(hb, _)| hb == idx).unwrap_or(false);
        p.text(
            Pos2::new(cx.min(rect.right() - 16.0), rect.bottom() - 8.0),
            Align2::CENTER_CENTER,
            txt,
            FontId::monospace(8.0),
            if active_tick { ACCENT_BLUE_BRIGHT } else { TEXT_MUTED },
        );
    }

    // Interactive Hover Crosshair & Top-Right OLED Frequency / Musical Note / dB Readout
    if let Some((hb, pointer_pos)) = hover_band {
        let node = live_nodes[hb];
        p.line_segment(
            [Pos2::new(node.x, plot.top()), Pos2::new(node.x, plot.bottom())],
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(56, 196, 255, 110)),
        );
        p.line_segment(
            [Pos2::new(plot.left(), pointer_pos.y), Pos2::new(plot.right(), pointer_pos.y)],
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(56, 196, 255, 75)),
        );
        p.circle_filled(node, 3.2, ACCENT_BLUE_BRIGHT);

        let hz = SPECTRUM_BANDS_HZ[hb];
        let hz_txt = if hz >= 1000.0 {
            format!("{:.1}kHz", hz / 1000.0)
        } else {
            format!("{:.0}Hz", hz)
        };
        let readout = format!(
            "{} ({})  {:+.1}dB  PK {:+.1}",
            hz_txt,
            freq_note_name(hz),
            bars_db[hb],
            peaks_db[hb]
        );
        let galley = p.layout_no_wrap(readout, FontId::monospace(8.5), TEXT_PRIMARY);
        let bw = galley.size().x + 12.0;
        let pill = Rect::from_min_size(
            Pos2::new((plot.right() - bw - 4.0).max(plot.left() + 4.0), plot.top() + 3.0),
            Vec2::new(bw, 16.0),
        );
        p.rect_filled(pill, CornerRadius::same(3), Color32::from_rgba_unmultiplied(9, 12, 17, 232));
        p.rect_stroke(pill, CornerRadius::same(3), Stroke::new(1.0_f32, ACCENT_BLUE_BRIGHT), egui::StrokeKind::Inside);
        p.galley(Pos2::new(pill.left() + 6.0, pill.center().y - galley.size().y * 0.5), galley, TEXT_PRIMARY);
    }
}

// ---------------------------------------------------------------------------
// 8. Telemetry KPI Tiles, Metric Wells & Perf Bars
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn console_kpi_tile(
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
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(120.0), height.max(72.0)), Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(4), BG_PANEL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );
    // 2px top accent bar
    p.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, rect.top() + 1.0),
            Pos2::new(rect.right() - 1.0, rect.top() + 3.0),
        ),
        CornerRadius::same(1),
        spark_col,
    );

    let pad = 10.0;
    p.text(
        Pos2::new(rect.left() + pad, rect.top() + 14.0),
        Align2::LEFT_CENTER,
        title,
        FontId::monospace(9.5),
        TEXT_SECONDARY,
    );

    let val_y = rect.top() + 35.0;
    let val_galley = p.layout_no_wrap(big_val.to_string(), FontId::monospace(19.5), TEXT_PRIMARY);
    let val_w = val_galley.size().x;
    p.galley(Pos2::new(rect.left() + pad, val_y - val_galley.size().y * 0.5), val_galley, TEXT_PRIMARY);

    let mut cur_x = rect.left() + pad + val_w + 4.0;
    if !unit.is_empty() {
        let u_galley = p.layout_no_wrap(unit.to_string(), FontId::monospace(10.5), TEXT_MUTED);
        let uw = u_galley.size().x;
        p.galley(Pos2::new(cur_x, val_y - u_galley.size().y * 0.35), u_galley, TEXT_MUTED);
        cur_x += uw + 7.0;
    } else {
        cur_x += 4.0;
    }

    if !badge.is_empty() && cur_x + 36.0 < rect.right() - 6.0 {
        let b_galley = p.layout_no_wrap(badge.to_string(), FontId::monospace(8.5), badge_col);
        let bw = (b_galley.size().x + 10.0).min((rect.right() - cur_x - 8.0).max(28.0));
        let brect = Rect::from_min_size(Pos2::new(cur_x, val_y - 8.5), Vec2::new(bw, 17.0));
        p.rect_filled(
            brect,
            CornerRadius::same(3),
            Color32::from_rgba_unmultiplied(badge_col.r(), badge_col.g(), badge_col.b(), 34),
        );
        p.rect_stroke(
            brect,
            CornerRadius::same(3),
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(badge_col.r(), badge_col.g(), badge_col.b(), 120)),
            egui::StrokeKind::Inside,
        );
        p.text(brect.center(), Align2::CENTER_CENTER, badge, FontId::monospace(8.5), badge_col);
    }

    let sp = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.bottom() - 22.0),
        Pos2::new(rect.right() - pad, rect.bottom() - 6.0),
    );
    p.rect_filled(sp, CornerRadius::same(2), BG_OLED_WELL);
    if spark.len() >= 2 {
        let n = spark.len();
        let pts: Vec<Pos2> = spark
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let tx = i as f32 / (n - 1) as f32;
                let ty = v.clamp(0.06, 0.94);
                Pos2::new(sp.left() + tx * sp.width(), sp.bottom() - ty * sp.height())
            })
            .collect();
        paint_curve_area_fill(
            p,
            &pts,
            sp.bottom(),
            Color32::from_rgba_unmultiplied(spark_col.r(), spark_col.g(), spark_col.b(), 30),
        );
        p.add(Shape::line(pts, Stroke::new(1.4_f32, spark_col)));
    }
}

pub fn console_metric_well(
    ui: &mut Ui,
    label: &str,
    value: &str,
    unit: &str,
    val_col: Color32,
    width: f32,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(72.0), height.max(36.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );
    p.text(
        Pos2::new(rect.left() + 7.0, rect.top() + 10.0),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(8.0),
        TEXT_MUTED,
    );
    p.text(
        Pos2::new(rect.left() + 7.0, rect.bottom() - 12.0),
        Align2::LEFT_CENTER,
        if unit.is_empty() {
            value.to_string()
        } else {
            format!("{value} {unit}")
        },
        FontId::monospace(11.0),
        val_col,
    );
}

pub fn console_perf_bar(ui: &mut Ui, label: &str, value_txt: &str, frac: f32, accent: Color32) {
    let w = ui.available_width().max(110.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::hover());
    let p = ui.painter();
    p.text(Pos2::new(rect.left(), rect.top() + 6.0), Align2::LEFT_CENTER, label, FontId::monospace(8.5), TEXT_SECONDARY);
    p.text(Pos2::new(rect.right(), rect.top() + 6.0), Align2::RIGHT_CENTER, value_txt, FontId::monospace(9.5), TEXT_PRIMARY);

    let track = Rect::from_min_max(
        Pos2::new(rect.left(), rect.bottom() - 7.0),
        Pos2::new(rect.right(), rect.bottom() - 2.0),
    );
    p.rect_filled(track, CornerRadius::same(2), BG_OLED_WELL);
    let fw = track.width() * frac.clamp(0.02, 1.0);
    p.rect_filled(Rect::from_min_size(track.min, Vec2::new(fw, track.height())), CornerRadius::same(2), accent);
}

/// Horizontal EBU R128 / ATSC A/85 Loudness Bar (`-48..0 LUFS`) with target reference tick.
pub fn console_loudness_bar(
    ui: &mut Ui,
    label: &str,
    lufs: f32,
    target_lufs: f32,
    width: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(120.0), 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(0.8_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    p.text(
        Pos2::new(rect.left() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::monospace(8.5),
        TEXT_SECONDARY,
    );

    let bar_x0 = rect.left() + 86.0;
    let bar_x1 = rect.right() - 56.0;
    let active = lufs > -69.5;
    if bar_x1 > bar_x0 + 20.0 {
        let bar = Rect::from_min_max(
            Pos2::new(bar_x0, rect.center().y - 4.0),
            Pos2::new(bar_x1, rect.center().y + 4.0),
        );
        p.rect_filled(bar, CornerRadius::same(2), Color32::from_rgb(22, 27, 36));
        if active {
            let norm = ((lufs + 48.0) / 48.0).clamp(0.0, 1.0);
            let diff = lufs - target_lufs;
            let col = if diff > 2.0 {
                ACCENT_CRIMSON
            } else if diff.abs() <= 2.0 {
                ACCENT_EMERALD
            } else {
                ACCENT_BLUE_BRIGHT
            };
            p.rect_filled(
                Rect::from_min_size(bar.min, Vec2::new(bar.width() * norm, bar.height())),
                CornerRadius::same(2),
                col,
            );
        }
        // Vertical target marker tick
        let tn = ((target_lufs + 48.0) / 48.0).clamp(0.0, 1.0);
        let tx = bar.left() + tn * bar.width();
        p.line_segment(
            [Pos2::new(tx, bar.top() - 3.0), Pos2::new(tx, bar.bottom() + 3.0)],
            Stroke::new(1.5_f32, ACCENT_YELLOW),
        );
    }

    let val_txt = if active {
        format!("{lufs:.1}LU")
    } else {
        "-inf".into()
    };
    p.text(
        Pos2::new(rect.right() - 6.0, rect.center().y),
        Align2::RIGHT_CENTER,
        val_txt,
        FontId::monospace(8.5),
        if active { TEXT_PRIMARY } else { TEXT_MUTED },
    );
}

/// Live scrolling Loudness Compliance trend trace (`-48..0 LUFS`) with +/-2 LU target band.
pub fn console_loudness_history_graph(
    ui: &mut Ui,
    width: f32,
    height: f32,
    history_lufs: &[f32],
    target_lufs: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(150.0), height.max(80.0)), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, BORDER_HAIRLINE),
        egui::StrokeKind::Inside,
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 28.0, rect.top() + 18.0),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 8.0),
    );
    let to_y = |lufs: f32| -> f32 {
        let n = ((lufs.clamp(-48.0, 0.0) + 48.0) / 48.0).clamp(0.0, 1.0);
        plot.bottom() - n * plot.height()
    };

    // Target tolerance band (+/-2 LU around target_lufs)
    let y_hi = to_y(target_lufs + 2.0);
    let y_lo = to_y(target_lufs - 2.0);
    p.rect_filled(
        Rect::from_min_max(Pos2::new(plot.left(), y_hi), Pos2::new(plot.right(), y_lo)),
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(22, 198, 108, 22),
    );

    for lufs in [-40.0_f32, -30.0, -23.0, -16.0, -6.0] {
        let y = to_y(lufs);
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.8_f32, GRID_LINE));
        p.text(Pos2::new(rect.left() + 24.0, y), Align2::RIGHT_CENTER, format!("{:.0}", lufs), FontId::monospace(7.0), TEXT_MUTED);
    }

    let yt = to_y(target_lufs);
    p.line_segment([Pos2::new(plot.left(), yt), Pos2::new(plot.right(), yt)], Stroke::new(1.2_f32, ACCENT_YELLOW));

    if history_lufs.len() >= 2 {
        let n = history_lufs.len();
        let pts: Vec<Pos2> = history_lufs
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let tx = i as f32 / (n - 1) as f32;
                Pos2::new(plot.left() + tx * plot.width(), to_y(v))
            })
            .collect();
        paint_curve_area_fill(
            p,
            &pts,
            plot.bottom(),
            Color32::from_rgba_unmultiplied(0, 156, 230, 28),
        );
        p.add(Shape::line(pts, Stroke::new(1.8_f32, ACCENT_BLUE_BRIGHT)));
    }

    p.text(
        Pos2::new(rect.left() + 8.0, rect.top() + 9.0),
        Align2::LEFT_CENTER,
        format!("LOUDNESS HISTORY  |  TARGET {target_lufs:.0} LUFS"),
        FontId::monospace(8.5),
        ACCENT_YELLOW,
    );
}

// ---------------------------------------------------------------------------
// 9. Brand Emblem & Left Navigation Spine
// ---------------------------------------------------------------------------

pub fn console_brand_badge(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), BG_OLED_WELL);
    p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.2_f32, ACCENT_BLUE), egui::StrokeKind::Inside);
    let cy = rect.center().y;
    let pts = [
        Pos2::new(rect.left() + 4.0, cy),
        Pos2::new(rect.left() + 7.5, cy),
        Pos2::new(rect.left() + 10.5, cy - 7.0),
        Pos2::new(rect.left() + 13.5, cy + 7.0),
        Pos2::new(rect.left() + 17.0, cy - 4.5),
        Pos2::new(rect.left() + 20.0, cy + 3.5),
        Pos2::new(rect.right() - 4.0, cy),
    ];
    p.add(Shape::line(pts.to_vec(), Stroke::new(1.9_f32, ACCENT_BLUE_BRIGHT)));
}

fn paint_nav_icon(p: &egui::Painter, c: Pos2, kind: usize, col: Color32) {
    let st = Stroke::new(1.3_f32, col);
    match kind {
        0 => {
            // Overview: 2x2 grid
            for (dx, dy) in [(-4.0, -4.0), (4.0, -4.0), (-4.0, 4.0), (4.0, 4.0)] {
                let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(5.5));
                p.rect_stroke(r, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            }
        }
        1 => {
            // Meters: 3 vertical bargraph columns
            for (dx, h) in [(-5.0, 9.0), (0.0, 13.0), (5.0, 7.0)] {
                let r = Rect::from_min_max(
                    Pos2::new(c.x + dx - 1.8, c.y + 6.5 - h),
                    Pos2::new(c.x + dx + 1.8, c.y + 6.5),
                );
                p.rect_filled(r, CornerRadius::same(1), col);
            }
        }
        2 => {
            // Inputs: 3 faders
            for (dx, ky) in [(-5.0, -2.5), (0.0, 3.0), (5.0, -1.0)] {
                p.line_segment([Pos2::new(c.x + dx, c.y - 6.5), Pos2::new(c.x + dx, c.y + 6.5)], st);
                p.rect_filled(Rect::from_center_size(Pos2::new(c.x + dx, c.y + ky), Vec2::new(4.0, 2.8)), CornerRadius::same(1), col);
            }
        }
        3 => {
            // DSP: processor cross
            p.line_segment([Pos2::new(c.x, c.y - 7.0), Pos2::new(c.x, c.y + 7.0)], st);
            p.line_segment([Pos2::new(c.x - 7.0, c.y), Pos2::new(c.x + 7.0, c.y)], st);
            p.circle_filled(c, 2.6, col);
        }
        4 => {
            // Output EQ: bell curve
            let pts = [
                Pos2::new(c.x - 7.0, c.y + 2.8),
                Pos2::new(c.x - 3.2, c.y + 2.2),
                Pos2::new(c.x, c.y - 5.0),
                Pos2::new(c.x + 3.2, c.y + 2.2),
                Pos2::new(c.x + 7.0, c.y + 2.8),
            ];
            p.add(Shape::line(pts.to_vec(), st));
            p.circle_filled(Pos2::new(c.x, c.y - 5.0), 1.9, col);
        }
        5 => {
            // Crossover: intersecting HPF + LPF
            p.add(Shape::line(
                vec![Pos2::new(c.x - 7.0, c.y - 3.8), Pos2::new(c.x - 1.5, c.y - 3.8), Pos2::new(c.x + 4.2, c.y + 5.0)],
                st,
            ));
            p.add(Shape::line(
                vec![Pos2::new(c.x - 4.2, c.y + 5.0), Pos2::new(c.x + 1.5, c.y - 3.8), Pos2::new(c.x + 7.0, c.y - 3.8)],
                st,
            ));
        }
        6 => {
            // Outputs: speaker cabinet
            let r = Rect::from_center_size(c, Vec2::new(12.0, 14.0));
            p.rect_stroke(r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.circle_stroke(Pos2::new(c.x, c.y + 2.0), 3.0, st);
            p.circle_filled(Pos2::new(c.x, c.y - 3.8), 1.3, col);
        }
        7 => {
            // Routing: matrix nodes
            let a = Pos2::new(c.x - 5.0, c.y);
            let b = Pos2::new(c.x + 5.0, c.y - 4.5);
            let d = Pos2::new(c.x + 5.0, c.y + 4.5);
            p.line_segment([a, b], st);
            p.line_segment([a, d], st);
            p.circle_filled(a, 2.0, col);
            p.circle_filled(b, 2.0, col);
            p.circle_filled(d, 2.0, col);
        }
        8 => {
            // Broadcast: glowing antenna waves (REC & OBS)
            p.circle_filled(Pos2::new(c.x, c.y + 1.0), 2.0, col);
            p.line_segment([Pos2::new(c.x, c.y + 3.0), Pos2::new(c.x, c.y + 6.8)], st);
            p.circle_stroke(Pos2::new(c.x, c.y + 1.0), 4.6, Stroke::new(1.1_f32, col));
            p.circle_stroke(Pos2::new(c.x, c.y + 1.0), 7.2, Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 150)));
        }
        9 => {
            // Shows: stacked snapshot memory cards
            let back = Rect::from_center_size(Pos2::new(c.x + 1.8, c.y - 1.8), Vec2::new(10.0, 11.0));
            p.rect_stroke(back, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            let front = Rect::from_center_size(Pos2::new(c.x - 1.8, c.y + 1.8), Vec2::new(10.0, 11.0));
            p.rect_filled(front, CornerRadius::same(1), BG_BEZEL);
            p.rect_stroke(front, CornerRadius::same(1), st, egui::StrokeKind::Inside);
        }
        10 => {
            // Calibrate: acoustic target
            p.circle_stroke(c, 5.8, st);
            p.circle_filled(c, 1.9, col);
            p.line_segment([Pos2::new(c.x, c.y - 8.0), Pos2::new(c.x, c.y - 4.5)], st);
            p.line_segment([Pos2::new(c.x, c.y + 4.5), Pos2::new(c.x, c.y + 8.0)], st);
        }
        _ => {
            // Lock: padlock
            let body = Rect::from_center_size(Pos2::new(c.x, c.y + 2.2), Vec2::new(10.5, 8.0));
            p.rect_stroke(body, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            p.line_segment([Pos2::new(c.x - 3.0, c.y - 1.5), Pos2::new(c.x - 3.0, c.y - 4.8)], st);
            p.line_segment([Pos2::new(c.x + 3.0, c.y - 1.5), Pos2::new(c.x + 3.0, c.y - 4.8)], st);
            p.line_segment([Pos2::new(c.x - 3.0, c.y - 4.8), Pos2::new(c.x + 3.0, c.y - 4.8)], st);
        }
    }
}

/// Left Bezel Navigation Spine (`84 px` width, grouped into MONITOR / SIGNAL / SYSTEM + CAL + SAFE).
pub fn console_nav_spine(
    ui: &mut Ui,
    active: &mut ConsoleTab,
    open_calibration: &mut bool,
    locked: &mut bool,
) {
    let avail_h = ui.available_height();
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(2.0);

        let groups: [(&str, &[ConsoleTab]); 3] = [
            ("MONITOR", &[ConsoleTab::Overview, ConsoleTab::Meters]),
            (
                "SIGNAL",
                &[
                    ConsoleTab::Inputs,
                    ConsoleTab::Dsp,
                    ConsoleTab::OutputEq,
                    ConsoleTab::Crossover,
                    ConsoleTab::Outputs,
                ],
            ),
            (
                "SYSTEM",
                &[ConsoleTab::Routing, ConsoleTab::Broadcast, ConsoleTab::Shows],
            ),
        ];

        for (gi, (hdr, tabs)) in groups.iter().enumerate() {
            if gi > 0 {
                ui.add_space(3.0);
            }
            ui.label(
                egui::RichText::new(*hdr)
                    .monospace()
                    .size(7.5)
                    .color(TEXT_MUTED),
            );
            for tab in *tabs {
                let is_act = *active == *tab;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(72.0, 36.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    *active = *tab;
                }
                let p = ui.painter();
                if is_act {
                    p.rect_filled(rect, CornerRadius::same(4), BG_PANEL_RAISED);
                    p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0_f32, BORDER_SPECULAR), egui::StrokeKind::Inside);
                    p.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(rect.left() + 1.0, rect.top() + 4.0),
                            Pos2::new(rect.left() + 4.0, rect.bottom() - 4.0),
                        ),
                        CornerRadius::same(1),
                        ACCENT_BLUE,
                    );
                } else if resp.hovered() {
                    p.rect_filled(rect, CornerRadius::same(4), BG_PANEL);
                }

                let fg = if is_act {
                    Color32::WHITE
                } else if resp.hovered() {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                };
                let (icon_idx, short_lbl, tip) = match tab {
                    ConsoleTab::Overview => (0, "OVERVIEW", "Live signal-flow overview and system status"),
                    ConsoleTab::Meters => (1, "METERS", "Full-screen L/R loudness & channel meters"),
                    ConsoleTab::Inputs => (2, "INPUTS", "Mics, instruments, desktop audio & 8 Mix Buses"),
                    ConsoleTab::Dsp => (3, "DSP", "Master Bus & per-speaker DSP (Clarity, Gate, Comp)"),
                    ConsoleTab::OutputEq => (4, "OUT EQ", "Dedicated 20-band Parametric EQ per speaker"),
                    ConsoleTab::Crossover => (5, "XOVER", "Dedicated Crossover, Phase & FIR per speaker"),
                    ConsoleTab::Outputs => (6, "SPEAKERS", "Speaker outputs, bus assignment, amplifiers & delay"),
                    ConsoleTab::Routing => (7, "ROUTING", "Hardware patchbay, N×M Matrix, Room Cal & Diagnostics"),
                    ConsoleTab::Broadcast => (8, "BROADCAST", "OBS Virtual Bridge, Studio FLAC/WAV Recorder & OBS Remote"),
                    ConsoleTab::Shows => (9, "SHOWS", "Save, recall & lock Show Memories / Presets"),
                };
                paint_nav_icon(p, Pos2::new(rect.center().x + 1.0, rect.top() + 12.5), icon_idx, if is_act { ACCENT_BLUE_BRIGHT } else { fg });
                p.text(
                    Pos2::new(rect.center().x + 1.0, rect.bottom() - 7.0),
                    Align2::CENTER_CENTER,
                    short_lbl,
                    FontId::monospace(7.8),
                    fg,
                );
                let _ = resp.on_hover_text(tip);
            }
        }

        let used = 2.0 + 3.0 * 16.0 + 10.0 * 38.0 + 78.0;
        if avail_h > used {
            ui.add_space(avail_h - used);
        } else {
            ui.add_space(4.0);
        }

        // CAL shortcut
        let (crect, cresp) = ui.allocate_exact_size(Vec2::new(72.0, 34.0), Sense::click());
        let cresp = cresp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if cresp.clicked() {
            *open_calibration = true;
        }
        let p = ui.painter();
        if cresp.hovered() {
            p.rect_filled(crect, CornerRadius::same(4), BG_PANEL);
        }
        let ccol = if cresp.hovered() { ACCENT_TEAL } else { TEXT_SECONDARY };
        paint_nav_icon(p, Pos2::new(crect.center().x, crect.top() + 12.0), 10, ccol);
        p.text(Pos2::new(crect.center().x, crect.bottom() - 7.0), Align2::CENTER_CENTER, "ROOM CAL", FontId::monospace(7.5), ccol);
        let _ = cresp.on_hover_text("Jump to Automatic Room Calibration & TuneEQ");

        // SAFE (Surface Lock)
        let (lrect, lresp) = ui.allocate_exact_size(Vec2::new(72.0, 34.0), Sense::click());
        let lresp = lresp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if lresp.clicked() {
            *locked = !*locked;
        }
        let p = ui.painter();
        if *locked {
            p.rect_filled(lrect, CornerRadius::same(4), Color32::from_rgba_unmultiplied(245, 158, 11, 56));
            p.rect_stroke(lrect, CornerRadius::same(4), Stroke::new(1.2_f32, ACCENT_AMBER), egui::StrokeKind::Inside);
        } else if lresp.hovered() {
            p.rect_filled(lrect, CornerRadius::same(4), BG_PANEL);
        }
        let lcol = if *locked { ACCENT_AMBER } else { TEXT_SECONDARY };
        paint_nav_icon(p, Pos2::new(lrect.center().x, lrect.top() + 12.0), 11, lcol);
        p.text(
            Pos2::new(lrect.center().x, lrect.bottom() - 7.0),
            Align2::CENTER_CENTER,
            if *locked { "LOCKED" } else { "SAFE LOCK" },
            FontId::monospace(7.5),
            lcol,
        );
        let _ = lresp.on_hover_text("Lock all console controls against accidental bumps during a live event");
    });
}
