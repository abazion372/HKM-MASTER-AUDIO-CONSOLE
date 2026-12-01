#![allow(dead_code)]
//! Authentic Calrec Audio Ltd Broadcast Console Design System (`theme.rs`).
//!
//! Modeled after Calrec Argo (Q/S/M), Calrec Assist, Calrec Brio, and Calrec Type R:
//! - Machined anthracite chassis & brushed gunmetal hardware bezels with 1px specular edges
//! - Deep recessed OLED/TFT instrument wells (`BG_OLED_WELL`)
//! - Strict semantic broadcast path color-coding (Crimson Mains, Emerald Aux, Amber Dynamics/Subs,
//!   Yellow Groups/Delay, Teal Inputs, Signature Calrec Blue Active Access/EQ)
//! - Dual Dark/Light theme slot lock so Windows Light Mode never bleeds into native widgets.

use egui::{Color32, CornerRadius, Stroke};

// ---------------------------------------------------------------------------
// Surface & Hardware Bevel Palette
// ---------------------------------------------------------------------------
pub const BG_CHASSIS: Color32 = Color32::from_rgb(13, 16, 22);
pub const BG_BEZEL: Color32 = Color32::from_rgb(18, 22, 29);
pub const BG_PANEL: Color32 = Color32::from_rgb(24, 29, 38);
pub const BG_PANEL_RAISED: Color32 = Color32::from_rgb(30, 36, 48);
pub const BG_OLED_WELL: Color32 = Color32::from_rgb(9, 12, 17);

pub const BORDER_HAIRLINE: Color32 = Color32::from_rgb(42, 49, 63);
pub const BORDER_SPECULAR: Color32 = Color32::from_rgb(62, 72, 92);
pub const BORDER_SHADOW: Color32 = Color32::from_rgb(7, 9, 13);

// ---------------------------------------------------------------------------
// Calrec Semantic Broadcast Color System
// ---------------------------------------------------------------------------
pub const CALREC_BLUE: Color32 = Color32::from_rgb(0, 156, 230);
pub const CALREC_BLUE_BRIGHT: Color32 = Color32::from_rgb(56, 196, 255);
pub const CALREC_TEAL: Color32 = Color32::from_rgb(0, 184, 212);
pub const CALREC_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const CALREC_ORANGE: Color32 = Color32::from_rgb(255, 132, 0);
pub const CALREC_EMERALD: Color32 = Color32::from_rgb(22, 198, 108);
pub const CALREC_CRIMSON: Color32 = Color32::from_rgb(230, 57, 70);
pub const CALREC_YELLOW: Color32 = Color32::from_rgb(234, 179, 8);
pub const CALREC_MAGENTA: Color32 = Color32::from_rgb(196, 82, 212);

/// Calrec user-assignable fader & path color palette (8 hues).
pub const CALREC_STRIP_COLORS: [(&str, &str, Color32); 8] = [
    ("teal", "TEAL", CALREC_TEAL),
    ("blue", "BLUE", CALREC_BLUE),
    ("emerald", "GRN", CALREC_EMERALD),
    ("yellow", "YEL", CALREC_YELLOW),
    ("amber", "AMB", CALREC_AMBER),
    ("orange", "ORG", CALREC_ORANGE),
    ("crimson", "RED", CALREC_CRIMSON),
    ("magenta", "MAG", CALREC_MAGENTA),
];

pub fn calrec_strip_color(tag: &str) -> Color32 {
    CALREC_STRIP_COLORS
        .iter()
        .find(|(k, _, _)| *k == tag)
        .map(|&(_, _, c)| c)
        .unwrap_or(CALREC_TEAL)
}

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(168, 180, 198);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(108, 121, 142);
pub const GRID_LINE: Color32 = Color32::from_rgb(28, 35, 48);

/// Semantic path color resolution matching Calrec Assist / Argo bus identification.
pub fn path_role_color(role: &str, is_primary: bool, routed: bool) -> Color32 {
    if !routed && !is_primary {
        return TEXT_MUTED;
    }
    if is_primary || role == "main-lr" {
        return CALREC_CRIMSON;
    }
    match role {
        "sub" => CALREC_AMBER,
        "delay" => CALREC_YELLOW,
        "monitor" => CALREC_BLUE,
        "livestream" => CALREC_TEAL,
        _ => CALREC_EMERALD,
    }
}

/// Apply the Calrec Broadcast Console dark theme identically across both Dark and Light
/// egui slots so Windows OS Light Mode can never override menus, ComboBoxes, or TextEdits.
pub fn apply_calrec_theme(ctx: &egui::Context) {
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.set_theme(egui::Theme::Dark);

    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.window_fill = BG_CHASSIS;
    visuals.panel_fill = BG_CHASSIS;
    visuals.extreme_bg_color = BG_OLED_WELL;
    visuals.faint_bg_color = BG_BEZEL;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_SPECULAR);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.menu_corner_radius = CornerRadius::same(4);
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_HAIRLINE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = BG_PANEL_RAISED;
    visuals.widgets.inactive.weak_bg_fill = BG_PANEL_RAISED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_HAIRLINE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 46, 61);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 46, 61);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, CALREC_BLUE_BRIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = Color32::from_rgb(14, 58, 86);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(14, 58, 86);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, CALREC_BLUE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    visuals.widgets.open.bg_fill = BG_PANEL_RAISED;
    visuals.widgets.open.weak_bg_fill = BG_PANEL_RAISED;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, CALREC_BLUE_BRIGHT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.open.corner_radius = CornerRadius::same(4);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0, 156, 230, 88);
    visuals.selection.stroke = Stroke::new(1.0_f32, CALREC_BLUE_BRIGHT);

    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals.clone());
    ctx.set_visuals(visuals);
}
