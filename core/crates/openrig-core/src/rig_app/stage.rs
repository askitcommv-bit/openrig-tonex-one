//! Full-screen, high-contrast Stage View for playing live (ToneX One v1.4.90 parity,
//! capability-driven for every `openrig-device` target: ToneX One, Standalone, POD HD Pro).
//!
//! Renders over the full viewport (no editor chrome): top strip (Setlist + status pills + Tuner +
//! Exit Stage view), fixed-region Preset Hero Card (giant title, AMP/CAB/TEMPO stats, big touch
//! amp sliders, numbered 1-9 FX stomp chips with inline ⚙ big-slider editor), giant NOTES card,
//! full-size Tuner view when active, and the 124px bottom Footswitch action bar.

use std::sync::Arc;

use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use openrig_device::{
    BlockState, DeviceCommand, LooperCmd, MeterFrame, RigState, TempoDiv, TunerReading,
};

use super::capabilities_ui::VisibleControls;
use super::flow::{block_color, block_display_name};
use super::status_widgets;
use crate::theme;

const STAGE_BG: Color32 = Color32::from_rgb(8, 9, 12);
const CARD_BG: Color32 = Color32::from_rgb(17, 19, 25);
const CARD_EDGE: Color32 = Color32::from_rgb(36, 40, 50);
const TUNER_COL: Color32 = Color32::from_rgb(65, 225, 235);
const AMP_COL: Color32 = Color32::from_rgb(235, 92, 92);
const CAB_COL: Color32 = Color32::from_rgb(220, 148, 86);
const DELAY_COL: Color32 = Color32::from_rgb(156, 130, 245);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsMode {
    Ab,
    Stomp,
    Cycle,
    Looper,
    Pedalboard,
}

fn active_fs_mode(state: &RigState) -> FsMode {
    match state.footswitch.as_ref().map(|f| f.mode) {
        Some(0) => FsMode::Ab,
        Some(1) => FsMode::Stomp,
        Some(2) => FsMode::Cycle,
        Some(3) => FsMode::Looper,
        Some(4) => FsMode::Pedalboard,
        _ => FsMode::Stomp,
    }
}

fn model_id_str(b: &BlockState) -> &str {
    match &b.model {
        openrig_device::ModelRef::Fx { id } => id.as_str(),
        openrig_device::ModelRef::Generic { id, .. } => id.as_str(),
    }
}

fn is_amp_or_cab(b: &BlockState) -> bool {
    let cat = b.category_label.to_ascii_lowercase();
    let m = model_id_str(b).to_ascii_lowercase();
    cat.contains("amp")
        || cat.contains("nam")
        || cat.contains("cab")
        || m.starts_with("amp.")
        || m.starts_with("nam.")
        || m.starts_with("cab.")
}

fn is_amp(b: &BlockState) -> bool {
    let cat = b.category_label.to_ascii_lowercase();
    let m = model_id_str(b).to_ascii_lowercase();
    cat.contains("amp") || cat.contains("nam") || m.starts_with("amp.") || m.starts_with("nam.")
}

fn is_cab(b: &BlockState) -> bool {
    let cat = b.category_label.to_ascii_lowercase();
    let m = model_id_str(b).to_ascii_lowercase();
    cat.contains("cab") || m.starts_with("cab.")
}

fn stage_fx_blocks(state: &RigState) -> Vec<&BlockState> {
    state
        .chain
        .blocks
        .iter()
        .filter(|b| !is_amp_or_cab(b))
        .collect()
}

fn slot_usable(state: &RigState, idx: usize) -> bool {
    state
        .presets
        .slots
        .get(idx)
        .is_some_and(|s| !s.empty || !s.name.trim().is_empty())
}

fn slot_color(state: &RigState, idx: usize) -> Color32 {
    state
        .presets
        .slots
        .get(idx)
        .and_then(|s| s.color)
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
        .unwrap_or(theme::CYAN)
}

fn slot_title(state: &RigState, idx: usize) -> String {
    state
        .presets
        .slots
        .get(idx)
        .map(|s| s.name.trim())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Slot {}", idx + 1))
}

fn cycle_slots(state: &RigState) -> Vec<usize> {
    let Some(fs) = &state.footswitch else {
        return (0..state.presets.slots.len()).collect();
    };
    let n = (fs.cycle_count as usize).clamp(2, fs.cycle_slots.len().max(2));
    fs.cycle_slots
        .iter()
        .take(n)
        .map(|&s| s as usize)
        .collect()
}

fn step_in(state: &RigState, order: Vec<usize>, forward: bool) -> Option<u16> {
    let total = state.presets.slots.len();
    if total == 0 || order.is_empty() {
        return None;
    }
    let cur = state.presets.active_index as usize;
    let order: Vec<usize> = order.into_iter().map(|s| s.min(total - 1)).collect();
    let n = order.len();
    let start = order.iter().position(|&s| s == cur);
    let steps = (1..=n).map(|step| match (start, forward) {
        (Some(i), true) => order[(i + step) % n],
        (Some(i), false) => order[(i + n - step % n) % n],
        (None, true) => order[step - 1],
        (None, false) => order[n - step],
    });
    steps
        .filter(|&s| s != cur)
        .find(|&s| slot_usable(state, s))
        .map(|s| s as u16)
}

fn neighbour_slot(state: &RigState, forward: bool) -> Option<u16> {
    let order = match active_fs_mode(state) {
        FsMode::Ab => {
            if let Some(fs) = &state.footswitch {
                vec![fs.ab_slot_a as usize, fs.ab_slot_b as usize]
            } else {
                (0..state.presets.slots.len()).collect()
            }
        }
        FsMode::Cycle => cycle_slots(state),
        FsMode::Stomp => (0..state.presets.slots.len()).collect(),
        FsMode::Looper | FsMode::Pedalboard => return None,
    };
    step_in(state, order, forward)
}

fn focus_step(state: &RigState, forward: bool) -> Option<u32> {
    let blocks = &state.chain.blocks;
    if blocks.is_empty() {
        return None;
    }
    let cur = state
        .footswitch
        .as_ref()
        .and_then(|f| f.pedalboard_focus)
        .unwrap_or(blocks[0].id);
    let idx = blocks.iter().position(|b| b.id == cur).unwrap_or(0);
    let next = if forward {
        (idx + 1) % blocks.len()
    } else {
        (idx + blocks.len() - 1) % blocks.len()
    };
    Some(blocks[next].id)
}

fn tempo_div_label(d: TempoDiv) -> &'static str {
    match d {
        TempoDiv::Free => "Free",
        TempoDiv::Quarter => "1/4",
        TempoDiv::DottedEighth => "1/8d",
        TempoDiv::Eighth => "1/8",
        TempoDiv::TripletEighth => "1/8t",
        TempoDiv::Half => "1/2",
    }
}

fn midi_note_label(note: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let name = NAMES[(note % 12) as usize];
    let oct = (note as i32 / 12) - 1;
    format!("{name}{oct}")
}

/// Handle Stage View live keyboard shortcuts (`Esc`, arrows, `PageUp`/`PageDown`, `Space`,
/// `B`, `T`, `1`-`9`). Returns `true` if `Esc` requested leaving Stage View.
pub fn handle_stage_keys(
    ctx: &egui::Context,
    state: &RigState,
    vis: &VisibleControls,
    cmds: &mut Vec<DeviceCommand>,
) -> bool {
    let mut exit = false;
    ctx.input(|i| {
        if i.key_pressed(egui::Key::Escape) {
            exit = true;
            return;
        }
        if i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::PageUp) {
            match active_fs_mode(state) {
                FsMode::Pedalboard => {
                    if let Some(id) = focus_step(state, false) {
                        cmds.push(DeviceCommand::SetPedalboardFocus(id));
                    }
                }
                _ => {
                    if let Some(s) = neighbour_slot(state, false) {
                        cmds.push(DeviceCommand::SelectPreset(s));
                    }
                }
            }
        }
        if i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::PageDown) {
            match active_fs_mode(state) {
                FsMode::Pedalboard => {
                    if let Some(id) = focus_step(state, true) {
                        cmds.push(DeviceCommand::SetPedalboardFocus(id));
                    }
                }
                _ => {
                    if let Some(s) = neighbour_slot(state, true) {
                        cmds.push(DeviceCommand::SelectPreset(s));
                    }
                }
            }
        }
        if i.key_pressed(egui::Key::Space) {
            match active_fs_mode(state) {
                FsMode::Stomp => cmds.push(DeviceCommand::SetBypass(!state.bypass)),
                FsMode::Looper => {
                    let sel = state.looper.as_ref().map(|l| l.selected).unwrap_or(0);
                    cmds.push(DeviceCommand::Looper(LooperCmd::TapTrack(sel)));
                }
                FsMode::Pedalboard => {
                    if let Some(id) = focus_step(state, true) {
                        cmds.push(DeviceCommand::SetPedalboardFocus(id));
                    }
                }
                FsMode::Ab | FsMode::Cycle => {
                    if let Some(s) = neighbour_slot(state, true) {
                        cmds.push(DeviceCommand::SelectPreset(s));
                    }
                }
            }
        }
        if i.key_pressed(egui::Key::B) {
            cmds.push(DeviceCommand::SetBypass(!state.bypass));
        }
        if i.key_pressed(egui::Key::T) && vis.tuner {
            cmds.push(DeviceCommand::SetTuner(!state.tuner_on));
        }
        let digit_keys = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        let fx = stage_fx_blocks(state);
        for (idx, k) in digit_keys.iter().enumerate() {
            if i.key_pressed(*k) {
                if let Some(b) = fx.get(idx) {
                    cmds.push(DeviceCommand::SetBlockOn {
                        block: b.id,
                        on: !b.on,
                    });
                }
            }
        }
    });
    exit
}

/// Render full-screen high-contrast Stage View (owns the entire `CentralPanel`).
/// Returns `true` if the user clicked "Exit Stage view".
#[allow(clippy::too_many_arguments)]
pub fn show_stage_view(
    ctx: &egui::Context,
    state: &RigState,
    vis: &VisibleControls,
    _meters: &MeterFrame,
    tuner: &TunerReading,
    cmds: &mut Vec<DeviceCommand>,
) -> bool {
    let mut exit_clicked = false;
    let layout = crate::layout::get(ctx);
    let margin = if layout.compact() { 12.0 } else { 24.0 };

    // Stage view has no text fields: surrender any lingering widget focus so Space/arrows work cleanly.
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });

    egui::CentralPanel::default()
        .frame(egui::Frame::default().fill(STAGE_BG).inner_margin(margin))
        .show(ctx, |ui| {
            let slot = state.presets.active_index as usize;
            let connected = state.connection.is_connected();
            let setlist_name = state
                .presets
                .setlist_name
                .as_deref()
                .unwrap_or("Rig");
            let active_dirty = state
                .presets
                .slots
                .get(slot)
                .is_some_and(|s| s.dirty);

            // --- Top strip: SETLIST on left; clock/battery, status pills, Tuner, Exit Stage view on right ---
            let setlist_row = |ui: &mut egui::Ui| {
                ui.label(RichText::new("SETLIST").size(13.0).strong().color(theme::MUTED));
                ui.label(RichText::new(setlist_name).size(18.0).strong().color(theme::TEXT));
            };
            let stacked = layout.compact() && layout.portrait;
            if stacked {
                ui.horizontal(setlist_row);
                ui.add_space(6.0);
            }
            ui.horizontal(|ui| {
                if !stacked {
                    setlist_row(ui);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Exit Stage view").size(15.0))
                                .min_size(vec2(0.0, 34.0))
                                .corner_radius(CornerRadius::same(17)),
                        )
                        .on_hover_text("Back to the editor (Esc)")
                        .clicked()
                    {
                        exit_clicked = true;
                    }
                    if vis.tuner {
                        let tun_on = state.tuner_on;
                        let tun_btn = egui::Button::new(
                            RichText::new(if tun_on { "Tuner: ON" } else { "Tuner" })
                                .size(15.0)
                                .strong()
                                .color(if tun_on { TUNER_COL } else { theme::TEXT }),
                        )
                        .min_size(vec2(0.0, 34.0))
                        .corner_radius(CornerRadius::same(17));
                        if ui
                            .add_enabled(connected, tun_btn)
                            .on_hover_text("Onboard tuner (T)")
                            .clicked()
                        {
                            cmds.push(DeviceCommand::SetTuner(!tun_on));
                        }
                    }
                    status_widgets::show_status_clock_and_battery(ui, state.battery_pct);
                    if !connected {
                        pill(ui, "OFFLINE", theme::WARN);
                    }
                    if state.bypass {
                        pill(ui, "BYPASS", theme::WARN);
                    }
                    if let Some(fs) = &state.footswitch {
                        let mode_lbl = match fs.mode {
                            0 => "FOOTSWITCH: A/B".to_owned(),
                            1 => "FOOTSWITCH: STOMP BYPASS".to_owned(),
                            2 => format!("FOOTSWITCH: CYCLE ({})", cycle_slots(state).len()),
                            3 => "FOOTSWITCH: LOOPER".to_owned(),
                            _ => "FOOTSWITCH: PEDALBOARD".to_owned(),
                        };
                        pill(ui, &mode_lbl, theme::MUTED).on_hover_text(
                            "Bottom buttons match the pedal's footswitch mode. Space = tap, Left/Right = step, B = bypass, 1-9 = toggle effects.",
                        );
                    }
                    if active_dirty {
                        pill(ui, "UNSAVED", theme::ERR).on_hover_text(
                            "Edits stay active for this session. Save in the editor to keep them.",
                        );
                    }
                    if let Some(lp) = &state.looper {
                        let rec = lp.tracks.iter().position(|t| t.state == 1);
                        let play = lp.tracks.iter().any(|t| t.state == 2);
                        let muted = lp.tracks.iter().any(|t| t.state == 3);
                        if let Some(i) = rec {
                            pill(
                                ui,
                                &format!("REC LOOP {}", i + 1),
                                Color32::from_rgb(220, 70, 70),
                            );
                        } else if play {
                            pill(ui, "LOOPER PLAYING", theme::OK);
                        } else if muted {
                            pill(ui, "LOOPER MUTED", Color32::from_rgb(210, 170, 70));
                        }
                    }
                });
            });

            // --- Fixed regions: bottom 124px footswitch bar, top 2/3 preset hero card, bottom 1/3 notes ---
            ui.add_space(14.0);
            let rest = ui.available_rect_before_wrap();
            ui.allocate_rect(rest, Sense::hover());
            let nav_h = 124.0;
            let gap = 14.0;
            let nav_rect =
                egui::Rect::from_min_max(pos2(rest.left(), rest.bottom() - nav_h), rest.max);
            let mid_rect =
                egui::Rect::from_min_max(rest.min, pos2(rest.right(), nav_rect.top() - gap));
            let region = |ui: &mut egui::Ui, rect: egui::Rect| {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.set_clip_rect(rect.intersect(ui.clip_rect()));
                child
            };

            footswitch_bar(&mut region(ui, nav_rect), state, cmds);

            if state.tuner_on && connected {
                show_big_tuner(&mut region(ui, mid_rect), state, tuner);
                return;
            }

            let notes = state
                .presets
                .slots
                .get(slot)
                .map(|s| s.notes.trim())
                .unwrap_or("");
            let notes_h = match (layout.compact() && notes.is_empty(), mid_rect.height() < 240.0) {
                (true, true) => 0.0,
                (true, false) => 120.0,
                _ => (mid_rect.height() / 3.0).max(90.0),
            };
            let card_gap = if notes_h > 0.0 { gap } else { 0.0 };
            let card_rect = egui::Rect::from_min_max(
                mid_rect.min,
                pos2(mid_rect.right(), mid_rect.bottom() - notes_h - card_gap),
            );
            let notes_rect = egui::Rect::from_min_max(
                pos2(mid_rect.left(), mid_rect.bottom() - notes_h),
                mid_rect.max,
            );

            let led = slot_color(state, slot);
            let name_size = (card_rect.width() / 12.0)
                .min(card_rect.height() / 5.0)
                .clamp(34.0, 92.0);
            {
                let mut card_ui = region(ui, card_rect);
                egui::ScrollArea::vertical()
                    .id_salt("unified_stage_card")
                    .auto_shrink([false, false])
                    .show(&mut card_ui, |ui| {
                        preset_card(ui, state, slot, led, name_size, card_rect.height(), cmds);
                    });
            }

            if notes_h <= 0.0 {
                return;
            }
            let mut notes_ui = region(ui, notes_rect);
            card().show(&mut notes_ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height((notes_h - 38.0).max(40.0));
                bold_label(ui, "NOTES", 20.0, theme::MUTED);
                ui.add_space(6.0);
                if notes.is_empty() {
                    ui.label(
                        RichText::new(layout.hint(
                            "No notes yet. In the editor, right-click the preset and pick Notes...",
                            "No notes yet. In the editor, tap the preset's ... button and pick Notes...",
                        ))
                        .size(18.0)
                        .italics()
                        .color(theme::MUTED),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("unified_stage_notes")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(notes)
                                        .size((name_size * 0.38).max(22.0))
                                        .color(Color32::from_rgb(225, 228, 235)),
                                )
                                .wrap(),
                            );
                        });
                }
            });
        });

    exit_clicked
}

fn card() -> egui::Frame {
    egui::Frame::NONE
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0_f32, CARD_EDGE))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(24, 18))
}

fn pill(ui: &mut egui::Ui, text: &str, col: Color32) -> egui::Response {
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.7)))
        .corner_radius(CornerRadius::same(17))
        .inner_margin(egui::Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(15.0).strong().color(col))
        })
        .response
}

fn preset_card(
    ui: &mut egui::Ui,
    state: &RigState,
    slot: usize,
    led: Color32,
    name_size: f32,
    card_h: f32,
    cmds: &mut Vec<DeviceCommand>,
) {
    let natural_id = egui::Id::new("unified_stage_card_natural");
    let (natural, gaps): (f32, f32) = ui
        .ctx()
        .data(|d| d.get_temp(natural_id))
        .unwrap_or((0.0, 3.0));
    let inner_h = (card_h - 44.0).max(120.0);
    let gap = ((inner_h - natural) / gaps).clamp(14.0, 90.0);

    let resp = card()
        .inner_margin(egui::Margin {
            left: 34,
            right: 24,
            top: 20,
            bottom: 20,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let top = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:02}", slot + 1))
                        .size(name_size * 0.55)
                        .monospace()
                        .strong()
                        .color(led),
                );
                ui.add_space(14.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(slot_title(state, slot))
                            .size(name_size)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .wrap(),
                );
            });
            ui.add_space(gap);

            // Live tone summary: AMP / CAB / TEMPO
            let amps: Vec<String> = state
                .chain
                .blocks
                .iter()
                .filter(|b| b.on && is_amp(b))
                .map(block_display_name)
                .collect();
            let cabs: Vec<String> = state
                .chain
                .blocks
                .iter()
                .filter(|b| b.on && is_cab(b))
                .map(block_display_name)
                .collect();
            let synced = state.chain.blocks.iter().find_map(|b| {
                if !b.on {
                    return None;
                }
                let div = b.tempo_div.filter(|&d| d != TempoDiv::Free)?;
                let bpm = state.tempo_bpm?;
                Some(format!(
                    "{bpm:.0} BPM  ·  {} {}",
                    b.category_label,
                    tempo_div_label(div)
                ))
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(36.0, 10.0);
                let amp_str = if amps.is_empty() {
                    "Off".to_string()
                } else {
                    amps.join("  +  ")
                };
                stat(ui, "AMP", &amp_str, AMP_COL);
                if !cabs.is_empty() {
                    stat(ui, "CAB", &cabs.join("  +  "), CAB_COL);
                }
                if let Some(tempo) = &synced {
                    stat(ui, "TEMPO", tempo, DELAY_COL);
                }
            });

            // Big amp tone/volume sliders on ONE row (exact ToneX One v1.4.90 layout).
            let tone_globals: Vec<_> = state
                .globals
                .iter()
                .filter(|g| {
                    let l = g.spec.label.to_ascii_lowercase();
                    l.contains("gain")
                        || l.contains("bass")
                        || l.contains("mid")
                        || l.contains("treble")
                        || l.contains("volume")
                })
                .take(5)
                .collect();
            let mut used = 1.0f32;
            if !tone_globals.is_empty() {
                ui.add_space(gap);
                used += 1.0;
                let sgap = 22.0;
                let n = tone_globals.len() as f32;
                // Subtract small rounding margin so all 5 sliders always fit on one single row.
                let w = ((ui.available_width() - sgap * (n - 1.0) - 8.0) / n)
                    .floor()
                    .max(90.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(sgap, 10.0);
                    for g in tone_globals {
                        let span = (g.spec.max - g.spec.min).max(1e-6);
                        let frac = ((g.value - g.spec.min) / span).clamp(0.0, 1.0);
                        let short_lbl = g
                            .spec
                            .label
                            .replace("Amp ", "")
                            .replace("Master ", "")
                            .to_ascii_uppercase();
                        let follows_knob =
                            short_lbl == "VOLUME" && state.io.vol_follow_knob == Some(true);
                        let shown = if follows_knob {
                            "pedal knob".to_owned()
                        } else {
                            format!("{:.1}", frac * 10.0)
                        };
                        let (new_frac, resp) =
                            big_slider(ui, w, &short_lbl, frac, &shown, AMP_COL, !follows_knob);
                        if follows_knob {
                            resp.on_hover_text(
                                "Volume follows the pedal's Main knob (Output card in the editor)",
                            );
                        } else if let Some(nf) = new_frac {
                            let new_val = g.spec.min + nf * span;
                            cmds.push(DeviceCommand::SetGlobal {
                                param: g.id,
                                value: new_val,
                            });
                        }
                    }
                });
            }

            // Numbered FX stomp chips (1-9) with inline ⚙ settings drawer
            let open_id = egui::Id::new("unified_stage_fx_open");
            let mut open_blk: Option<u32> = ui.ctx().data(|d| d.get_temp(open_id)).flatten();
            let fx = stage_fx_blocks(state);
            if open_blk.is_some_and(|id| !fx.iter().any(|b| b.id == id)) {
                open_blk = None;
            }
            let pb_focus = (active_fs_mode(state) == FsMode::Pedalboard)
                .then(|| state.footswitch.as_ref().and_then(|f| f.pedalboard_focus))
                .flatten();

            if !fx.is_empty() {
                ui.add_space(gap);
                used += 1.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                    for (i, b) in fx.iter().enumerate() {
                        let focused = pb_focus == Some(b.id);
                        let (toggle, settings) =
                            fx_chip(ui, state, b, i + 1, focused, open_blk == Some(b.id));
                        if toggle {
                            cmds.push(DeviceCommand::SetBlockOn {
                                block: b.id,
                                on: !b.on,
                            });
                        }
                        if settings {
                            open_blk = if open_blk == Some(b.id) {
                                None
                            } else {
                                Some(b.id)
                            };
                        }
                    }
                });
            }
            ui.ctx().data_mut(|d| d.insert_temp(open_id, open_blk));

            let shown_id = open_blk.or_else(|| pb_focus.filter(|id| fx.iter().any(|b| b.id == *id)));
            if let Some(b) = shown_id.and_then(|id| fx.iter().find(|b| b.id == id)) {
                ui.add_space(gap);
                used += 1.0;
                fx_settings_strip(ui, b, cmds);
            }

            let content = ui.cursor().top() - top - gap * used;
            ui.ctx()
                .data_mut(|d| d.insert_temp(natural_id, (content.max(0.0), used.max(1.0))));
            ui.set_min_height(inner_h);
        });

    let r = resp.response.rect;
    let bar = egui::Rect::from_min_max(
        pos2(r.left() + 1.0, r.top() + 14.0),
        pos2(r.left() + 7.0, r.bottom() - 14.0),
    );
    ui.painter().rect_filled(bar, CornerRadius::same(3), led);
}

fn fx_settings_strip(ui: &mut egui::Ui, b: &BlockState, cmds: &mut Vec<DeviceCommand>) {
    let col = block_color(&b.category_label);
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.07))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(18, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                bold_label(ui, &b.category_label.to_ascii_uppercase(), 22.0, col);
                ui.label(
                    RichText::new(block_display_name(b))
                        .size(20.0)
                        .strong()
                        .color(theme::TEXT),
                );
                if !b.on {
                    ui.label(RichText::new("(off)").size(14.0).color(theme::MUTED));
                }
            });
            ui.add_space(6.0);
            let params: Vec<_> = b.params.iter().take(4).collect();
            if params.is_empty() {
                return;
            }
            let gap = 22.0;
            let n = params.len() as f32;
            let w = ((ui.available_width() - gap * (n - 1.0) - 8.0) / n)
                .floor()
                .max(90.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, 8.0);
                for p in params {
                    let span = (p.spec.max - p.spec.min).max(1e-6);
                    let frac = ((p.value - p.spec.min) / span).clamp(0.0, 1.0);
                    let shown = match &p.spec.unit {
                        openrig_device::ParamUnit::Ms => format!("{:.0} ms", p.value),
                        openrig_device::ParamUnit::Seconds => format!("{:.2} s", p.value),
                        openrig_device::ParamUnit::Db => format!("{:+.1} dB", p.value),
                        openrig_device::ParamUnit::Hz => format!("{:.0} Hz", p.value),
                        openrig_device::ParamUnit::Semitones => format!("{:+.0} st", p.value),
                        openrig_device::ParamUnit::Bpm => format!("{:.0} BPM", p.value),
                        openrig_device::ParamUnit::Custom(u) => format!("{:.1} {u}", p.value),
                        openrig_device::ParamUnit::Percent | openrig_device::ParamUnit::None => {
                            format!("{:.0}%", frac * 100.0)
                        }
                    };
                    let max_frac = b
                        .param_limits
                        .iter()
                        .find(|(pid, _, _)| *pid == p.id)
                        .map(|(_, max_cc, _)| (*max_cc as f32 / 127.0).clamp(0.0, 1.0))
                        .unwrap_or(1.0);
                    let (new_frac, _resp) = big_slider(
                        ui,
                        w,
                        &p.spec.label.to_ascii_uppercase(),
                        frac,
                        &shown,
                        col,
                        true,
                    );
                    if let Some(nf) = new_frac {
                        let clamped = nf.min(max_frac);
                        let new_val = p.spec.min + clamped * span;
                        cmds.push(DeviceCommand::SetParam {
                            block: b.id,
                            param: p.id,
                            value: new_val,
                        });
                    }
                }
            });
        });
}

fn big_slider(
    ui: &mut egui::Ui,
    w: f32,
    label: &str,
    frac: f32,
    shown: &str,
    col: Color32,
    enabled: bool,
) -> (Option<f32>, egui::Response) {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, 92.0),
        if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let col = if enabled { col } else { theme::MUTED };
    let p = ui.painter();
    let lbl = fit_galley(ui, label, 25.0, col, w);
    bold_galley(
        p,
        pos2(rect.center().x - lbl.size().x / 2.0, rect.top()),
        &lbl,
        col,
    );
    let track = egui::Rect::from_min_max(
        pos2(rect.left() + 14.0, rect.top() + 42.0),
        pos2(rect.right() - 14.0, rect.top() + 54.0),
    );
    p.rect_filled(track, CornerRadius::same(6), Color32::from_rgb(34, 37, 46));
    let fill = egui::Rect::from_min_max(
        track.min,
        pos2(track.left() + track.width() * frac, track.bottom()),
    );
    p.rect_filled(
        fill,
        CornerRadius::same(6),
        col.gamma_multiply(if enabled { 0.85 } else { 0.4 }),
    );
    let thumb = pos2(track.left() + track.width() * frac, track.center().y);
    let active = resp.hovered() || resp.dragged();
    let r = if active { 15.0 } else { 13.0 };
    p.circle_filled(thumb, r, Color32::WHITE);
    p.circle_stroke(thumb, r, Stroke::new(2.0_f32, col));
    let val_col = if enabled { Color32::WHITE } else { theme::MUTED };
    let val = fit_galley(ui, shown, 20.0, val_col, w);
    bold_galley(
        ui.painter(),
        pos2(rect.center().x - val.size().x / 2.0, rect.top() + 66.0),
        &val,
        val_col,
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let new = (enabled && (resp.dragged() || resp.clicked()))
        .then(|| resp.interact_pointer_pos())
        .flatten()
        .map(|pos| ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0));
    (new, resp)
}

fn fx_chip(
    ui: &mut egui::Ui,
    state: &RigState,
    b: &BlockState,
    n: usize,
    focused: bool,
    open: bool,
) -> (bool, bool) {
    let base = block_color(&b.category_label);
    let on = b.on;
    let col = if on && state.bypass {
        theme::MUTED
    } else {
        base
    };
    let cat = b.category_label.to_ascii_uppercase();
    let name = block_display_name(b);
    let cat_g = ui
        .painter()
        .layout_no_wrap(cat.clone(), egui::FontId::proportional(20.0), col);
    let name_g = ui.painter().layout_no_wrap(
        name,
        egui::FontId::proportional(18.0),
        if on { Color32::WHITE } else { theme::MUTED },
    );
    let key_w = if n <= 9 { 26.0 } else { 0.0 };
    let gear_w = if b.params.is_empty() { 0.0 } else { 40.0 };
    let w = 16.0 + key_w + cat_g.size().x.max(name_g.size().x) + 14.0 + gear_w;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 74.0), Sense::hover());
    let main_rect = egui::Rect::from_min_max(rect.min, pos2(rect.right() - gear_w, rect.bottom()));
    let gear_rect = egui::Rect::from_min_max(pos2(rect.right() - gear_w, rect.top()), rect.max);
    let resp = ui.interact(main_rect, egui::Id::new(("u_stage_chip", b.id)), Sense::click());
    let gear = (gear_w > 0.0).then(|| {
        ui.interact(
            gear_rect,
            egui::Id::new(("u_stage_chip_gear", b.id)),
            Sense::click(),
        )
    });
    let hovered = resp.hovered();
    let p = ui.painter();
    let fill = if on {
        col.gamma_multiply(if hovered { 0.30 } else { 0.22 })
    } else if hovered {
        Color32::from_rgb(26, 29, 37)
    } else {
        CARD_BG
    };
    p.rect_filled(rect, CornerRadius::same(12), fill);
    let edge = if on {
        Stroke::new(2.0_f32, col)
    } else {
        Stroke::new(1.0_f32, col.gamma_multiply(0.35))
    };
    p.rect_stroke(rect, CornerRadius::same(12), edge, egui::StrokeKind::Inside);
    if focused {
        p.rect_stroke(
            rect.expand(4.0),
            CornerRadius::same(15),
            Stroke::new(2.0_f32, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 14.0;
    if n <= 9 {
        let c = pos2(x + 9.0, rect.center().y);
        if on {
            p.circle_filled(c, 10.0, col);
        } else {
            p.circle_stroke(c, 10.0, Stroke::new(1.2_f32, col.gamma_multiply(0.5)));
        }
        let key_col = if on {
            Color32::from_rgb(12, 13, 17)
        } else {
            col.gamma_multiply(0.7)
        };
        p.text(
            c,
            egui::Align2::CENTER_CENTER,
            n.to_string(),
            egui::FontId::monospace(12.0),
            key_col,
        );
        x += key_w;
    }
    let text_w = cat_g.size().x.max(name_g.size().x);
    bold_galley(
        p,
        pos2(x + (text_w - cat_g.size().x) / 2.0, rect.top() + 9.0),
        &cat_g,
        col,
    );
    p.galley(
        pos2(x + (text_w - name_g.size().x) / 2.0, rect.top() + 40.0),
        name_g,
        Color32::WHITE,
    );

    let settings = if let Some(gr) = gear {
        let sep_x = gear_rect.left();
        p.line_segment(
            [
                pos2(sep_x, rect.top() + 12.0),
                pos2(sep_x, rect.bottom() - 12.0),
            ],
            Stroke::new(1.0_f32, col.gamma_multiply(0.35)),
        );
        if gr.hovered() || open {
            p.rect_filled(
                gear_rect.shrink(4.0),
                CornerRadius::same(9),
                col.gamma_multiply(if open { 0.35 } else { 0.2 }),
            );
        }
        let gear_col = if open {
            Color32::WHITE
        } else {
            col.gamma_multiply(0.8)
        };
        p.text(
            gear_rect.center(),
            egui::Align2::CENTER_CENTER,
            "⚙",
            egui::FontId::proportional(18.0),
            gear_col,
        );
        gr.on_hover_text(format!("{cat} settings")).clicked()
    } else {
        false
    };
    let key = if n <= 9 {
        format!(" or press {n}")
    } else {
        String::new()
    };
    let toggle = resp
        .on_hover_text(format!(
            "{cat}: click{key} to switch it {}",
            if on { "off" } else { "on" }
        ))
        .clicked();
    (toggle, settings)
}

fn stat(ui: &mut egui::Ui, label: &str, value: &str, col: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        bold_label(ui, label, 22.0, col);
        ui.label(RichText::new(value).size(26.0).strong().color(theme::TEXT));
    });
}

fn footswitch_bar(ui: &mut egui::Ui, state: &RigState, cmds: &mut Vec<DeviceCommand>) {
    let gap = 16.0;
    let full = ui.available_width();
    let split = |n: f32| ((full - gap * (n - 1.0)) / n).max(80.0);
    let slot_btn = |ui: &mut egui::Ui, w: f32, caption: &str, slot: Option<u16>, lit: bool| {
        let num = slot.map(|s| (format!("{:02}  ", s + 1), slot_color(state, s as usize)));
        let title = slot.map_or("-".to_owned(), |s| slot_title(state, s as usize));
        let lit_col = (lit && slot.is_some()).then(|| num.as_ref().map_or(theme::OK, |n| n.1));
        big_button(ui, w, caption, num, &title, lit_col, slot.is_some())
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        match active_fs_mode(state) {
            FsMode::Ab => {
                let (a, b) = state
                    .footswitch
                    .as_ref()
                    .map(|f| (f.ab_slot_a, f.ab_slot_b))
                    .unwrap_or((0, 1));
                let w = split(2.0);
                for (i, slot) in [a, b].into_iter().enumerate() {
                    let caption = if i == 0 {
                        "A   ·   TAP TO SWITCH"
                    } else {
                        "B   ·   TAP TO SWITCH"
                    };
                    let on = state.presets.active_index == slot;
                    let target = slot_usable(state, slot as usize).then_some(slot);
                    if slot_btn(ui, w, caption, target, on)
                        .on_hover_text("Space / Left / Right switch A <-> B")
                        .clicked()
                        && !on
                    {
                        cmds.push(DeviceCommand::SelectPreset(slot));
                    }
                }
            }
            FsMode::Cycle => {
                let w = split(2.0);
                let cycle = cycle_slots(state);
                for forward in [false, true] {
                    let target = neighbour_slot(state, forward);
                    let step = target
                        .and_then(|t| cycle.iter().position(|&s| s == t as usize))
                        .map_or(String::new(), |i| {
                            format!("   ·   STEP {}", (b'A' + (i as u8 % 26)) as char)
                        });
                    let caption = if forward {
                        format!("NEXT  ▶{step}")
                    } else {
                        format!("◀  PREVIOUS{step}")
                    };
                    if slot_btn(ui, w, &caption, target, false).clicked() {
                        if let Some(s) = target {
                            cmds.push(DeviceCommand::SelectPreset(s));
                        }
                    }
                }
            }
            FsMode::Stomp => {
                let side = split(3.0) * 1.1;
                let mid = (full - 2.0 * (side + gap)).max(80.0);
                let prev = neighbour_slot(state, false);
                if slot_btn(ui, side, "◀  PREVIOUS   ·   ALT + HOLD", prev, false)
                    .on_hover_text("Left / Page Up")
                    .clicked()
                {
                    if let Some(s) = prev {
                        cmds.push(DeviceCommand::SelectPreset(s));
                    }
                }
                let title = if state.bypass { "Bypassed" } else { "Rig active" };
                let lit = state.bypass.then_some(theme::WARN);
                if big_button(ui, mid, "TAP: BYPASS", None, title, lit, true)
                    .on_hover_text("Space / B")
                    .clicked()
                {
                    cmds.push(DeviceCommand::SetBypass(!state.bypass));
                }
                let next = neighbour_slot(state, true);
                if slot_btn(ui, side, "NEXT  ▶   ·   HOLD", next, false)
                    .on_hover_text("Right / Page Down")
                    .clicked()
                {
                    if let Some(s) = next {
                        cmds.push(DeviceCommand::SelectPreset(s));
                    }
                }
            }
            FsMode::Looper => {
                let w = split(3.0);
                for i in 0..3u8 {
                    let (st_code, sel) = state
                        .looper
                        .as_ref()
                        .map(|l| (l.tracks[i as usize].state, l.selected == i))
                        .unwrap_or((0, i == 0));
                    let (word, col) = match st_code {
                        1 => ("Recording", Color32::from_rgb(220, 70, 70)),
                        2 => ("Playing", theme::OK),
                        3 => ("Muted", Color32::from_rgb(210, 170, 70)),
                        _ => ("Empty: tap to record", theme::MUTED),
                    };
                    let caption = if sel {
                        format!("LOOP {}   ·   SELECTED", i + 1)
                    } else {
                        format!("LOOP {}", i + 1)
                    };
                    let lit = (st_code != 0 || sel).then_some(if st_code == 0 {
                        theme::TEXT
                    } else {
                        col
                    });
                    if big_button(ui, w, &caption, None, word, lit, true).clicked() {
                        cmds.push(DeviceCommand::Looper(LooperCmd::TapTrack(i)));
                    }
                }
            }
            FsMode::Pedalboard => {
                let side = split(3.0) * 0.9;
                let mid = (full - 2.0 * (side + gap)).max(80.0);
                let prev_id = focus_step(state, false);
                let next_id = focus_step(state, true);
                let cur_id = state
                    .footswitch
                    .as_ref()
                    .and_then(|f| f.pedalboard_focus)
                    .or_else(|| state.chain.blocks.first().map(|b| b.id));
                let title_for = |id: Option<u32>| -> (String, Option<Color32>, bool) {
                    if let Some(b) = id.and_then(|i| state.chain.blocks.iter().find(|b| b.id == i))
                    {
                        (
                            format!(
                                "{}  {}",
                                b.category_label.to_ascii_uppercase(),
                                block_display_name(b)
                            ),
                            Some(block_color(&b.category_label)),
                            b.on,
                        )
                    } else {
                        ("-".into(), None, false)
                    }
                };
                let (pt, _, _) = title_for(prev_id);
                if big_button(ui, side, "◀  FOCUS PREVIOUS", None, &pt, None, prev_id.is_some())
                    .clicked()
                {
                    if let Some(id) = prev_id {
                        cmds.push(DeviceCommand::SetPedalboardFocus(id));
                    }
                }
                let (ct, cc, c_on) = title_for(cur_id);
                let cap = if c_on {
                    "FOCUSED   ·   HOLD: SWITCH OFF"
                } else {
                    "FOCUSED   ·   HOLD: SWITCH ON"
                };
                if big_button(
                    ui,
                    mid,
                    cap,
                    None,
                    &ct,
                    c_on.then(|| cc.unwrap_or(theme::OK)),
                    cur_id.is_some(),
                )
                .clicked()
                {
                    if let Some(id) = cur_id {
                        cmds.push(DeviceCommand::SetBlockOn {
                            block: id,
                            on: !c_on,
                        });
                    }
                }
                let (nt, _, _) = title_for(next_id);
                if big_button(
                    ui,
                    side,
                    "FOCUS NEXT  ▶   ·   TAP",
                    None,
                    &nt,
                    None,
                    next_id.is_some(),
                )
                    .clicked()
                {
                    if let Some(id) = next_id {
                        cmds.push(DeviceCommand::SetPedalboardFocus(id));
                    }
                }
            }
        }
    });
}

fn big_button(
    ui: &mut egui::Ui,
    w: f32,
    caption: &str,
    num: Option<(String, Color32)>,
    title: &str,
    lit: Option<Color32>,
    enabled: bool,
) -> egui::Response {
    let h = 124.0;
    let k = if crate::layout::get(ui.ctx()).compact() {
        (w / 300.0).clamp(0.55, 1.0)
    } else {
        1.0
    };
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, h),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let hovered = enabled && resp.hovered();
    let p = ui.painter();
    let fill = match lit {
        Some(c) => c.gamma_multiply(if hovered { 0.30 } else { 0.22 }),
        None if hovered => Color32::from_rgb(27, 31, 40),
        None => CARD_BG,
    };
    p.rect_filled(rect, CornerRadius::same(16), fill);
    let edge = lit.map_or(Stroke::new(1.0_f32, CARD_EDGE), |c| Stroke::new(2.0_f32, c));
    p.rect_stroke(rect, CornerRadius::same(16), edge, egui::StrokeKind::Inside);

    let pad = 20.0 * k;
    let cap_col = lit.unwrap_or(Color32::from_rgb(170, 176, 190));
    let cap = fit_galley(ui, caption, 28.0 * k, cap_col, w - pad * 2.0);
    bold_galley(
        p,
        pos2(rect.center().x - cap.size().x / 2.0, rect.top() + 16.0),
        &cap,
        cap_col,
    );
    let mut job = egui::text::LayoutJob::default();
    if let Some((n, c)) = &num {
        job.append(
            n,
            0.0,
            egui::TextFormat::simple(egui::FontId::monospace(26.0 * k), *c),
        );
    }
    let title_col = if enabled { Color32::WHITE } else { theme::MUTED };
    job.append(
        title,
        0.0,
        egui::TextFormat::simple(egui::FontId::proportional(30.0 * k), title_col),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((w - pad * 2.0).max(10.0));
    let galley = ui.fonts(|f| f.layout_job(job));
    ui.painter().galley(
        pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 66.0),
        galley,
        Color32::WHITE,
    );
    resp
}

fn fit_galley(ui: &egui::Ui, text: &str, size: f32, col: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        egui::FontId::proportional(size),
        col,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(10.0));
    ui.fonts(|f| f.layout_job(job))
}

fn bold_galley(p: &egui::Painter, pos: egui::Pos2, g: &Arc<egui::Galley>, col: Color32) {
    p.galley(pos, g.clone(), col);
    p.galley(pos + vec2(0.8, 0.0), g.clone(), col);
}

fn bold_label(ui: &mut egui::Ui, text: &str, size: f32, col: Color32) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), egui::FontId::proportional(size), col);
    let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(1.0, 0.0), Sense::hover());
    bold_galley(ui.painter(), rect.min, &g, col);
    resp
}

fn show_big_tuner(ui: &mut egui::Ui, state: &RigState, tuner: &TunerReading) {
    let locked = tuner.detected;
    let cents = tuner.cents.round() as i32;
    let in_tune = locked && cents.abs() <= 4;
    let col = if in_tune {
        theme::OK
    } else if !locked {
        theme::MUTED
    } else if cents.abs() <= 15 {
        theme::WARN
    } else {
        theme::ERR
    };
    let muted = state
        .footswitch
        .as_ref()
        .map(|f| f.tuner_mute)
        .unwrap_or(true);
    ui.vertical_centered(|ui| {
        let hdr = if muted {
            "TUNER (MUTED)"
        } else {
            "TUNER (LIVE)"
        };
        ui.label(RichText::new(hdr).size(20.0).strong().color(TUNER_COL));
        let note = if locked {
            midi_note_label(tuner.midi_note)
        } else {
            "--".into()
        };
        ui.label(
            RichText::new(note)
                .size(160.0)
                .strong()
                .monospace()
                .color(if locked { col } else { theme::MUTED }),
        );

        let w = (ui.available_width() * 0.8).max(200.0);
        let (rect, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(20, 22, 28));
        let cx = rect.center().x;
        p.line_segment(
            [pos2(cx, rect.top() + 2.0), pos2(cx, rect.bottom() - 2.0)],
            Stroke::new(3.0_f32, theme::OK),
        );
        if locked {
            let frac = (tuner.cents / 50.0).clamp(-1.0, 1.0);
            p.circle_filled(
                pos2(cx + frac * rect.width() * 0.47, rect.center().y),
                16.0,
                col,
            );
        }
        ui.add_space(8.0);
        let txt = if !locked {
            "Pluck a string...".to_owned()
        } else if in_tune {
            format!("{cents:+} cents · IN TUNE")
        } else if cents < 0 {
            format!("{cents:+} cents · FLAT (tune up)")
        } else {
            format!("{cents:+} cents · SHARP (tune down)")
        };
        ui.label(RichText::new(txt).size(28.0).monospace().color(col));
    });
}
