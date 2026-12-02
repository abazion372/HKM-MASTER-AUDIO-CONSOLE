//! `Shows` — Show & Snapshot Memory Console + Broadcast Alignment Oscillator.
//!
//! Full live-safe snapshot stack (Store, Recall with selective Scope, Update, Delete,
//! Undo Recall), 4 Broadcast Quick Templates, Active Memory Dossier, and Sine Test Tone
//! Generator (ZERO `ScrollArea`).

use crate::state::{ConsoleState, RecallScope, ShowMemory};
use crate::theme::*;
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui, Vec2};

#[allow(clippy::too_many_arguments)]
pub fn render_shows_dashboard(
    ui: &mut Ui,
    state: &mut ConsoleState,
    locked: bool,
    new_memory_name: &mut String,
    recall_scope: &mut RecallScope,
    undo_memory: &mut Option<ShowMemory>,
    save_now: &mut bool,
    toast_out: &mut Option<String>,
) -> bool {
    let mut changed = false;
    let avail = ui.available_size();
    let total_w = avail.x.max(660.0);
    let total_h = avail.y.max(440.0);
    let gap = 8.0_f32;

    // -----------------------------------------------------------------------
    // 1. HEADER BAR (`38 px`): Show Name + Live-Safe Recall Scope Toggles
    // -----------------------------------------------------------------------
    let header_h = 38.0_f32;
    ui.allocate_ui_with_layout(
        Vec2::new(total_w, header_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new("SHOW & MEMORIES")
                    .monospace()
                    .size(15.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);
            ui.label(RichText::new("SHOW:").monospace().size(9.5).color(TEXT_MUTED));
            if ui
                .add_enabled(
                    !locked,
                    egui::TextEdit::singleline(&mut state.show_name).desired_width(180.0),
                )
                .changed()
            {
                changed = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if console_tactile_button(ui, "PROTECT SAFE", recall_scope.protection_safe, ACCENT_EMERALD, false).clicked() {
                    recall_scope.protection_safe = !recall_scope.protection_safe;
                }
                if console_tactile_button(ui, "MATRIX", recall_scope.routing_matrix, ACCENT_EMERALD, false).clicked() {
                    recall_scope.routing_matrix = !recall_scope.routing_matrix;
                }
                if console_tactile_button(ui, "OUT EQ/XOV", recall_scope.output_eq_xover, ACCENT_TEAL, false).clicked() {
                    recall_scope.output_eq_xover = !recall_scope.output_eq_xover;
                }
                if console_tactile_button(ui, "DSP", recall_scope.dsp, ACCENT_AMBER, false).clicked() {
                    recall_scope.dsp = !recall_scope.dsp;
                }
                if console_tactile_button(ui, "MIX", recall_scope.mix, ACCENT_BLUE, false).clicked() {
                    recall_scope.mix = !recall_scope.mix;
                }
                ui.label(RichText::new("RECALL SCOPE:").monospace().size(9.0).color(TEXT_MUTED));
            });
        },
    );
    ui.add_space(gap);

    let body_h = (total_h - header_h - gap).max(360.0);
    let left_w = ((total_w - gap) * 0.57).max(340.0);
    let right_w = (total_w - gap - left_w).max(260.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        // -------------------------------------------------------------------
        // LEFT PANEL: MEMORY STACK + BROADCAST QUICK TEMPLATES
        // -------------------------------------------------------------------
        console_panel(ui, left_w, body_h, Some(ACCENT_BLUE), |ui| {
            let iw = ui.available_width();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("SNAPSHOT MEMORY STACK ({} STORED)", state.memories.len()))
                        .monospace()
                        .size(10.5)
                        .strong()
                        .color(ACCENT_BLUE_BRIGHT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(prev) = undo_memory.as_ref() {
                        if console_tactile_button(ui, "UNDO RECALL", true, ACCENT_AMBER, locked).clicked() {
                            let snap = prev.clone();
                            state.recall_memory(&snap, &RecallScope::default());
                            *undo_memory = None;
                            changed = true;
                            *toast_out = Some("Reverted previous console snapshot".into());
                        }
                    }
                    if console_tactile_button(ui, "SAVE DISK", false, ACCENT_EMERALD, false).clicked() {
                        *save_now = true;
                    }
                });
            });
            ui.add_space(6.0);

            // Store New Snapshot Row
            ui.horizontal(|ui| {
                ui.add_enabled(
                    !locked,
                    egui::TextEdit::singleline(new_memory_name)
                        .desired_width((iw - 118.0).max(120.0))
                        .hint_text("Snapshot name (e.g. Sermon, Choir, Full Band)..."),
                );
                if console_tactile_button(ui, "STORE NEW", true, ACCENT_BLUE, locked).clicked() {
                    let idx = state.memories.len() + 1;
                    let nm = if new_memory_name.trim().is_empty() {
                        format!("Cue {idx:02}")
                    } else {
                        new_memory_name.trim().to_string()
                    };
                    let notes = format!(
                        "{} ch · {} spk · {}",
                        state.channels.len(),
                        state.zones.len(),
                        state.clarity.profile
                    );
                    let mem = state.capture_memory(nm.clone(), notes);
                    if state.memories.len() >= 7 {
                        state.memories.remove(0);
                    }
                    state.memories.push(mem);
                    state.active_memory_idx = Some(state.memories.len() - 1);
                    new_memory_name.clear();
                    *save_now = true;
                    *toast_out = Some(format!("Stored snapshot '{nm}'"));
                }
            });
            ui.add_space(8.0);

            let list_h = (body_h - 134.0).max(160.0);
            console_well(ui, iw, list_h, BORDER_HAIRLINE, |ui| {
                let lw = ui.available_width();
                if state.memories.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("No snapshots stored yet. Enter a name above and click STORE NEW, or apply a Broadcast Template below.")
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                    });
                } else {
                    let mut action: Option<(usize, u8)> = None; // 0=recall, 1=update, 2=delete
                    for (i, m) in state.memories.iter().enumerate().take(7) {
                        let is_act = state.active_memory_idx == Some(i);
                        console_well(
                            ui,
                            lw,
                            31.0,
                            if is_act { ACCENT_BLUE_BRIGHT } else { BORDER_HAIRLINE },
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("M{:02}", i + 1))
                                            .monospace()
                                            .size(9.5)
                                            .strong()
                                            .color(if is_act { ACCENT_BLUE_BRIGHT } else { TEXT_MUTED }),
                                    );
                                    ui.label(RichText::new(&m.name).size(10.5).strong().color(TEXT_PRIMARY));
                                    ui.label(RichText::new(&m.notes).monospace().size(8.5).color(TEXT_MUTED));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if console_tactile_button(ui, "DEL", false, ACCENT_CRIMSON, locked).clicked() {
                                            action = Some((i, 2));
                                        }
                                        if console_tactile_button(ui, "UPD", false, ACCENT_AMBER, locked).clicked() {
                                            action = Some((i, 1));
                                        }
                                        if console_tactile_button(ui, "RECALL", is_act, ACCENT_EMERALD, locked).clicked() {
                                            action = Some((i, 0));
                                        }
                                    });
                                });
                            },
                        );
                        ui.add_space(3.0);
                    }
                    if let Some((idx, kind)) = action {
                        match kind {
                            0 => {
                                *undo_memory = Some(state.capture_memory("Pre-Recall".into(), "Undo state".into()));
                                let mem = state.memories[idx].clone();
                                state.recall_memory(&mem, recall_scope);
                                state.active_memory_idx = Some(idx);
                                changed = true;
                                *toast_out = Some(format!("Recalled snapshot '{}'", mem.name));
                            }
                            1 => {
                                let nm = state.memories[idx].name.clone();
                                let notes = format!(
                                    "{} ch · {} spk · {}",
                                    state.channels.len(),
                                    state.zones.len(),
                                    state.clarity.profile
                                );
                                state.memories[idx] = state.capture_memory(nm.clone(), notes);
                                state.active_memory_idx = Some(idx);
                                *save_now = true;
                                *toast_out = Some(format!("Updated snapshot '{nm}'"));
                            }
                            _ => {
                                let nm = state.memories[idx].name.clone();
                                state.memories.remove(idx);
                                if state.active_memory_idx == Some(idx) {
                                    state.active_memory_idx = None;
                                } else if let Some(a) = state.active_memory_idx {
                                    if a > idx {
                                        state.active_memory_idx = Some(a - 1);
                                    }
                                }
                                *save_now = true;
                                *toast_out = Some(format!("Deleted snapshot '{nm}'"));
                            }
                        }
                    }
                }
            });

            ui.add_space(6.0);
            ui.label(RichText::new("BROADCAST QUICK TEMPLATES").monospace().size(9.0).color(TEXT_MUTED));
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (tid, lbl, col) in [
                    ("worship-live", "WORSHIP", ACCENT_BLUE),
                    ("broadcast-speech", "SPEECH", ACCENT_TEAL),
                    ("concert-full", "CONCERT", ACCENT_EMERALD),
                    ("club-superbass", "CLUB SUB+", ACCENT_AMBER),
                    ("pa-sub-split", "PA+SUB", ACCENT_BLUE_BRIGHT),
                    ("flat-unity", "FLAT", TEXT_SECONDARY),
                ] {
                    if console_tactile_button(ui, lbl, false, col, locked).clicked() {
                        *undo_memory = Some(state.capture_memory("Pre-Template".into(), "Undo state".into()));
                        state.apply_broadcast_template(tid);
                        changed = true;
                        *toast_out = Some(format!("Applied template '{lbl}'"));
                    }
                }
            });
        });

        // -------------------------------------------------------------------
        // RIGHT PANEL: ACTIVE SNAPSHOT DOSSIER + ALIGNMENT TEST TONE OSCILLATOR
        // -------------------------------------------------------------------
        ui.allocate_ui_with_layout(Vec2::new(right_w, body_h), Layout::top_down(Align::LEFT), |ui| {
            let top_card_h = (body_h * 0.52).max(175.0);
            let bot_card_h = (body_h - top_card_h - gap).max(165.0);

            console_panel(ui, right_w, top_card_h, Some(ACCENT_TEAL), |ui| {
                ui.label(RichText::new("ACTIVE SHOW & VCA SUMMARY").monospace().size(10.5).strong().color(ACCENT_TEAL));
                ui.add_space(6.0);
                let active_mem = state
                    .active_memory_idx
                    .and_then(|i| state.memories.get(i))
                    .map(|m| m.name.as_str())
                    .unwrap_or("Unsaved Live Desk");
                for (k, v, col) in [
                    ("Show File", state.show_name.as_str(), TEXT_PRIMARY),
                    ("Active Cue", active_mem, ACCENT_BLUE_BRIGHT),
                    ("Clarity Profile", state.clarity.profile.as_str(), ACCENT_TEAL),
                    ("Safety Lock", "DAC & Exclusive Hardware Isolated", ACCENT_EMERALD),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(k).size(9.5).color(TEXT_MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(v).monospace().size(9.5).strong().color(col));
                        });
                    });
                    ui.add_space(3.0);
                }

                ui.add_space(6.0);
                ui.label(RichText::new("VCA MASTER GROUPS").monospace().size(9.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                let iw = ui.available_width();
                let vw = ((iw - 12.0) * 0.25).max(50.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (vi, v) in state.vca_groups.iter().enumerate().take(4) {
                        let col = strip_palette_color(&v.color_tag);
                        let val_s = if v.mute {
                            "CUT".to_string()
                        } else {
                            format!("{:+.1}", v.fader_db)
                        };
                        console_metric_well(
                            ui,
                            &format!("VCA{}", vi + 1),
                            &val_s,
                            if v.mute { "" } else { "dB" },
                            if v.mute { ACCENT_CRIMSON } else { col },
                            vw,
                            38.0,
                        );
                    }
                });
            });

            ui.add_space(gap);

            console_panel(ui, right_w, bot_card_h, Some(ACCENT_AMBER), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("BROADCAST ALIGNMENT OSCILLATOR")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(ACCENT_AMBER),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if console_led_switch(ui, &mut state.test_tone_enabled, ACCENT_AMBER, locked) {
                            changed = true;
                        }
                        ui.label(
                            RichText::new(if state.test_tone_enabled { "ON AIR" } else { "OFF" })
                                .monospace()
                                .size(9.0)
                                .strong()
                                .color(if state.test_tone_enabled { ACCENT_AMBER } else { TEXT_MUTED }),
                        );
                    });
                });
                ui.add_space(8.0);

                ui.label(RichText::new("SINE FREQUENCY").monospace().size(9.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (hz, lbl) in [
                        (100.0, "100 Hz"),
                        (440.0, "440 Hz"),
                        (1000.0, "1 kHz"),
                        (10000.0, "10 kHz"),
                    ] {
                        let act = (state.test_tone_hz - hz).abs() < 1.0;
                        if console_tactile_button(ui, lbl, act, ACCENT_AMBER, locked).clicked() {
                            state.test_tone_hz = hz;
                            changed = true;
                        }
                    }
                });

                ui.add_space(8.0);
                ui.label(RichText::new("CALIBRATION LEVEL").monospace().size(9.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (db, lbl) in [
                        (-20.0, "-20 dBFS SMPTE"),
                        (-18.0, "-18 dBFS EBU"),
                        (-12.0, "-12 dBFS"),
                    ] {
                        let act = (state.test_tone_db - db).abs() < 0.2;
                        if console_tactile_button(ui, lbl, act, ACCENT_TEAL, locked).clicked() {
                            state.test_tone_db = db;
                            changed = true;
                        }
                    }
                });

                ui.add_space(6.0);
                ui.label(
                    RichText::new("Phase-continuous sine oscillator injected into Master Bus pre-DSP for gain & meter calibration.")
                        .size(9.0)
                        .color(TEXT_MUTED),
                );
            });
        });
    });

    changed
}
