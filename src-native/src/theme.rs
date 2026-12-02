#![allow(dead_code)]
//! HKM Broadcast Console Design System (`theme.rs`).
//!
//! Hardware-inspired broadcast dark console chrome:
//! - Machined anthracite chassis & brushed gunmetal hardware bezels with 1px specular edges
//! - Deep recessed OLED/TFT instrument wells (`BG_OLED_WELL`)
//! - Strict semantic broadcast path color-coding (Crimson Mains, Emerald Aux, Amber Dynamics/Subs,
//!   Yellow Groups/Delay, Teal Inputs, Signature Electric Blue Active Access/EQ)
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
// Semantic Broadcast Color System
// ---------------------------------------------------------------------------
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(0, 156, 230);
pub const ACCENT_BLUE_BRIGHT: Color32 = Color32::from_rgb(56, 196, 255);
pub const ACCENT_TEAL: Color32 = Color32::from_rgb(0, 184, 212);
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const ACCENT_ORANGE: Color32 = Color32::from_rgb(255, 132, 0);
pub const ACCENT_EMERALD: Color32 = Color32::from_rgb(22, 198, 108);
pub const ACCENT_CRIMSON: Color32 = Color32::from_rgb(230, 57, 70);
pub const ACCENT_YELLOW: Color32 = Color32::from_rgb(234, 179, 8);
pub const ACCENT_MAGENTA: Color32 = Color32::from_rgb(196, 82, 212);

/// User-assignable fader & path color palette (8 hues).
pub const STRIP_PALETTE_COLORS: [(&str, &str, Color32); 8] = [
    ("teal", "TEAL", ACCENT_TEAL),
    ("blue", "BLUE", ACCENT_BLUE),
    ("emerald", "GRN", ACCENT_EMERALD),
    ("yellow", "YEL", ACCENT_YELLOW),
    ("amber", "AMB", ACCENT_AMBER),
    ("orange", "ORG", ACCENT_ORANGE),
    ("crimson", "RED", ACCENT_CRIMSON),
    ("magenta", "MAG", ACCENT_MAGENTA),
];

pub fn strip_palette_color(tag: &str) -> Color32 {
    STRIP_PALETTE_COLORS
        .iter()
        .find(|(k, _, _)| *k == tag)
        .map(|&(_, _, c)| c)
        .unwrap_or(ACCENT_TEAL)
}

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(168, 180, 198);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(108, 121, 142);
pub const GRID_LINE: Color32 = Color32::from_rgb(28, 35, 48);

/// Semantic path color resolution for console buses and speaker zones.
pub fn path_role_color(role: &str, is_primary: bool, routed: bool) -> Color32 {
    if !routed && !is_primary {
        return TEXT_MUTED;
    }
    if is_primary || role == "main-lr" {
        return ACCENT_CRIMSON;
    }
    match role {
        "sub" => ACCENT_AMBER,
        "delay" => ACCENT_YELLOW,
        "monitor" => ACCENT_BLUE,
        "livestream" => ACCENT_TEAL,
        _ => ACCENT_EMERALD,
    }
}

/// Apply the Broadcast Console dark theme identically across both Dark and Light
/// egui slots so Windows OS Light Mode can never override menus, ComboBoxes, or TextEdits.
pub fn apply_console_theme(ctx: &egui::Context) {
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
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE_BRIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = Color32::from_rgb(14, 58, 86);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(14, 58, 86);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, ACCENT_BLUE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    visuals.widgets.open.bg_fill = BG_PANEL_RAISED;
    visuals.widgets.open.weak_bg_fill = BG_PANEL_RAISED;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_BLUE_BRIGHT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.open.corner_radius = CornerRadius::same(4);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0, 156, 230, 88);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_BLUE_BRIGHT);

    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals.clone());
    ctx.set_visuals(visuals);
}
