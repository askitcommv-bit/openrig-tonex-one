//! ToneX One v1.4.90 baseline Rig Toolbar and Hardware Drawers (capability-driven).

use eframe::egui::{self, vec2, Color32, RichText, Sense};
use openrig_device::{
    AbSlot, DeviceCommand, FootswitchState, HardwareKnobsState, Lane, ModelRef, RigState,
};

use super::capabilities_ui::VisibleControls;
use super::controls::{UnifiedControls, UnifiedTarget};
use crate::mapping::MappingAction;
use crate::theme;

const PALETTE_NAMES: [&str; 8] = [
    "Green", "Blue", "Red", "Yellow", "Cyan", "Magenta", "White", "Off",
];
const PALETTE_RGB: [[u8; 3]; 8] = [
    [60, 220, 90],
    [70, 145, 255],
    [245, 75, 75],
    [245, 215, 65],
    [65, 225, 235],
    [225, 90, 235],
    [235, 235, 240],
    [70, 72, 78],
];

/// Persistent fold-out drawer state for the rig toolbar.
#[derive(Default)]
pub struct ToolbarState {
    pub footswitch_open: bool,
    pub knobs_open: bool,
    pub looper_open: bool,
}

impl ToolbarState {
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        st: &RigState,
        vis: &VisibleControls,
        controls: &UnifiedControls,
        shot_open_menu: bool,
        pending_cmds: &mut Vec<DeviceCommand>,
        pending_mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
    ) {
        crate::rig::toolbar::toolbar(ui, |ui| {
            // --- Row 1: Play Controls ---
            ui.horizontal_wrapped(|ui| {
                // Master Bypass
                let byp_lbl = if st.bypass {
                    "Bypass: ON (Clean DI)"
                } else {
                    "Rig Active"
                };
                let byp_col = if st.bypass { theme::WARN } else { theme::OK };
                let byp_resp = ui
                    .add(egui::Button::new(
                        RichText::new(byp_lbl).strong().size(12.0).color(byp_col),
                    ))
                    .on_hover_text("Master Bypass · right-click: Map Key / MIDI");
                if byp_resp.clicked() {
                    pending_cmds.push(DeviceCommand::SetBypass(!st.bypass));
                }
                if shot_open_menu {
                    crate::mapping::show_context_menu_open(&byp_resp);
                }
                attach_map(
                    &byp_resp,
                    UnifiedTarget::Bypass,
                    "Bypass",
                    controls,
                    pending_mapping_picks,
                );

                // Trails (spillover)
                if let Some(trails_on) = st.trails {
                    ui.separator();
                    let resp = ui
                        .add(egui::Button::new(
                            RichText::new(if trails_on { "Trails: ON" } else { "Trails: OFF" })
                                .size(11.5)
                                .color(if trails_on { theme::OK } else { theme::MUTED }),
                        ))
                        .on_hover_text("Delay & Reverb Spillover / Trails");
                    if resp.clicked() {
                        pending_cmds.push(DeviceCommand::SetTrails(!trails_on));
                    }
                }

                // On-device Auto-save
                if let Some((auto_on, writable)) = st.autosave {
                    let resp = ui
                        .add(egui::Button::new(
                            RichText::new(if auto_on {
                                "Auto-save: ON"
                            } else {
                                "Auto-save: OFF"
                            })
                            .size(11.5)
                            .color(if auto_on && writable {
                                theme::OK
                            } else {
                                theme::MUTED
                            }),
                        ))
                        .on_hover_text(if writable {
                            "Automatically save knob/MIDI edits made standalone on the pedal"
                        } else {
                            "Auto-save requires compatible firmware on a connected pedal"
                        });
                    if resp.clicked() && writable {
                        pending_cmds.push(DeviceCommand::SetAutosave(!auto_on));
                    }
                }

                // Chromatic Tuner
                if vis.tuner {
                    let t_col = if st.tuner_on {
                        Color32::from_rgb(65, 225, 235)
                    } else {
                        theme::TEXT
                    };
                    let r = ui
                        .add(egui::Button::new(
                            RichText::new(if st.tuner_on { "Tuner: ON" } else { "Tuner" })
                                .strong()
                                .size(11.5)
                                .color(t_col),
                        ))
                        .on_hover_text("Chromatic Tuner · right-click: Map Key / MIDI");
                    if r.clicked() {
                        pending_cmds.push(DeviceCommand::SetTuner(!st.tuner_on));
                    }
                    attach_map(
                        &r,
                        UnifiedTarget::Tuner,
                        "Tuner",
                        controls,
                        pending_mapping_picks,
                    );
                }

                // A/B Tone Compare (matches ToneX One v1.4.90 pill + clear ×)
                if vis.ab_compare {
                    let (ab_lbl, ab_col) = if !st.ab_active {
                        ("A/B", theme::MUTED)
                    } else if st.ab_slot == AbSlot::B {
                        ("B · Ref", theme::WARN)
                    } else {
                        ("A · Live", theme::OK)
                    };
                    let next_ab = if st.ab_slot == AbSlot::A {
                        AbSlot::B
                    } else {
                        AbSlot::A
                    };
                    let r = ui
                        .add(egui::Button::new(
                            RichText::new(ab_lbl).strong().size(11.5).color(ab_col),
                        ))
                        .on_hover_text("A/B Tone Compare: flip between live edits (A) and reference snapshot (B) · right-click: Map Key / MIDI");
                    if r.clicked() {
                        pending_cmds.push(DeviceCommand::SetAb(next_ab));
                    }
                    attach_map(
                        &r,
                        UnifiedTarget::AbToggle,
                        "A/B Slot",
                        controls,
                        pending_mapping_picks,
                    );
                    if st.ab_active
                        && ui
                            .small_button("×")
                            .on_hover_text("Exit A/B Compare (keep current tone)")
                            .clicked()
                    {
                        pending_cmds.push(DeviceCommand::ClearAb);
                    }
                }

                // Tap Tempo + editable BPM drag/scroll
                if vis.tap_tempo {
                    let r = ui
                        .add(egui::Button::new(
                            RichText::new("Tap").strong().size(11.5).color(theme::TEXT),
                        ))
                        .on_hover_text(
                            "Tap rhythmically to set BPM for tempo-synced Delay & Mod · right-click: Map Key / MIDI",
                        );
                    if r.clicked() {
                        pending_cmds.push(DeviceCommand::TapTempo);
                    }
                    attach_map(
                        &r,
                        UnifiedTarget::TapTempo,
                        "Tap Tempo",
                        controls,
                        pending_mapping_picks,
                    );

                    let mut bpm = st.tempo_bpm.unwrap_or(120.0);
                    let mut bpm_resp = ui
                        .add(
                            egui::DragValue::new(&mut bpm)
                                .range(40.0..=240.0)
                                .speed(0.5)
                                .max_decimals(0)
                                .suffix(" BPM"),
                        )
                        .on_hover_text("Drag, scroll wheel (±1 BPM), or double-click to type BPM");
                    crate::widgets::apply_wheel_f32(ui, &mut bpm_resp, &mut bpm, 40.0..=240.0, 1.0);
                    if bpm_resp.changed() {
                        pending_cmds.push(DeviceCommand::SetTempoBpm(bpm));
                    }
                }

                // Parallel Split A/B
                if vis.parallel_split {
                    let cur_split = st.chain.split.clone().unwrap_or_default();
                    let sp_on = cur_split.enabled;
                    let r = ui
                        .add(egui::Button::new(
                            RichText::new(if sp_on { "Split A/B: ON" } else { "Split A/B" })
                                .strong()
                                .size(11.5)
                                .color(if sp_on {
                                    Color32::from_rgb(75, 200, 220)
                                } else {
                                    theme::MUTED
                                }),
                        ))
                        .on_hover_text(
                            "Toggle 2-Path Parallel Split/Merge routing (PRE / Path A / Path B / POST) · right-click: Map Key / MIDI",
                        );
                    if r.clicked() {
                        let mut next = cur_split;
                        next.enabled = !next.enabled;
                        pending_cmds.push(DeviceCommand::SetSplit(next));
                    }
                    attach_map(
                        &r,
                        UnifiedTarget::SplitToggle,
                        "Split A/B",
                        controls,
                        pending_mapping_picks,
                    );
                }

                // Full + Add Block catalog (FreeForm drivers like Standalone)
                if vis.add_remove_blocks {
                    ui.menu_button("+ Add Block", |ui| {
                        ui.set_min_width(190.0);
                        for (label, model_id) in [
                            ("Noise Gate", "gate.classic"),
                            ("Compressor (Opto)", "comp.opto"),
                            ("Pitch / Octave", "pitch.octave"),
                            ("Filter / Auto-Wah", "filter.auto_wah"),
                            ("Overdrive (TS808)", "drive.ts808"),
                            ("Boost / Fuzz", "drive.klon"),
                            ("Amp (Plexi)", "amp.plexi"),
                            ("NAM Capture", "nam.capture"),
                            ("Cabinet (4x12 Greenback)", "cab.marshall_4x12_gb"),
                            ("EQ (10-Band Parametric)", "eq.param10"),
                            ("Modulation (Chorus)", "mod.chorus"),
                            ("Delay (Digital)", "delay.digital"),
                            ("Reverb (Studio Plate)", "reverb.studio_plate"),
                            ("Acoustic Sim", "acoustic.dreadnought"),
                            ("Audio Freeze", "freeze.pad"),
                            ("Feedbacker", "feedback.harmonic"),
                        ] {
                            if ui.button(label).clicked() {
                                pending_cmds.push(DeviceCommand::AddBlock {
                                    lane: Lane::Pre,
                                    index: st.chain.blocks.len(),
                                    model: ModelRef::Fx {
                                        id: model_id.into(),
                                    },
                                });
                                ui.close_menu();
                            }
                        }
                    });
                }
            });

            // --- Row 2: Hardware / Pedal Row (LED color swatches, Footswitch drawer, Pedal Knobs drawer, Looper drawer) ---
            let show_hw_row = vis.preset_colors
                || (vis.footswitch_config && st.footswitch.is_some())
                || st.hardware_knobs.is_some()
                || vis.looper;
            if show_hw_row {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if vis.preset_colors {
                        crate::widgets::choice_label(ui, "LED:");
                        let active_color = st.presets.active_slot().and_then(|s| s.color);
                        for (idx, rgb) in PALETTE_RGB.iter().enumerate() {
                            let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            let selected = active_color == Some(*rgb);
                            let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                            let painter = ui.painter();
                            painter.circle_filled(r.center(), 5.5, col);
                            if selected {
                                painter.circle_stroke(
                                    r.center(),
                                    7.2,
                                    egui::Stroke::new(1.5_f32, theme::TEXT),
                                );
                            }
                            if resp
                                .on_hover_text(format!("Set preset LED color: {}", PALETTE_NAMES[idx]))
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::SetPresetColor {
                                    slot: st.presets.active_index,
                                    color: Some(*rgb),
                                });
                            }
                        }
                    }

                    if vis.footswitch_config {
                        if let Some(fs) = &st.footswitch {
                            if vis.preset_colors {
                                ui.separator();
                            }
                            let mode_summary = match fs.mode {
                                0 => format!(
                                    "Footswitch: A/B ({:02}↔{:02})",
                                    fs.ab_slot_a + 1,
                                    fs.ab_slot_b + 1
                                ),
                                1 => "Footswitch: Stomp Bypass".into(),
                                2 => format!("Footswitch: Cycle ({})", fs.cycle_count),
                                3 => "Footswitch: Looper".into(),
                                _ => "Footswitch: Pedalboard".into(),
                            };
                            let arrow = if self.footswitch_open { "▴" } else { "▾" };
                            if ui
                                .selectable_label(
                                    self.footswitch_open,
                                    format!("{mode_summary} {arrow}"),
                                )
                                .on_hover_text(
                                    "Configure physical Footswitch mode, Extended Cycle steps, and Tuner hold options",
                                )
                                .clicked()
                            {
                                self.footswitch_open = !self.footswitch_open;
                                if self.footswitch_open {
                                    self.knobs_open = false;
                                    self.looper_open = false;
                                }
                            }
                        }
                    }

                    if let Some(knobs) = &st.hardware_knobs {
                        let arrow = if self.knobs_open { "▴" } else { "▾" };
                        let mode_lbl = knobs
                            .modes
                            .get(knobs.mode as usize)
                            .map(String::as_str)
                            .unwrap_or("Factory");
                        let text = if knobs.dirty {
                            RichText::new(format!("Pedal knobs: {mode_lbl} * {arrow}"))
                                .color(crate::rig::unsaved::UNSAVED)
                        } else {
                            RichText::new(format!("Pedal knobs: {mode_lbl} {arrow}"))
                        };
                        if ui
                            .selectable_label(self.knobs_open, text)
                            .on_hover_text(
                                "What the pedal's physical Main / Bass / Mid / Treble knobs control in this preset (Main and ALT layers)",
                            )
                            .clicked()
                        {
                            self.knobs_open = !self.knobs_open;
                            if self.knobs_open {
                                self.footswitch_open = false;
                                self.looper_open = false;
                            }
                        }
                    }

                    if vis.looper {
                        let arrow = if self.looper_open { "▴" } else { "▾" };
                        let (lbl, col) = looper_button_style(st, arrow);
                        let lbl_col = if self.looper_open {
                            ui.visuals().selection.stroke.color
                        } else {
                            col
                        };
                        let r = ui
                            .selectable_label(self.looper_open, RichText::new(lbl).color(lbl_col))
                            .on_hover_text(
                                "Show or hide the 3-track looper · right-click: Map Key / MIDI",
                            );
                        if r.clicked() {
                            self.looper_open = !self.looper_open;
                            if self.looper_open {
                                self.footswitch_open = false;
                                self.knobs_open = false;
                            }
                        }
                        attach_map(
                            &r,
                            UnifiedTarget::LooperToggle,
                            "Looper",
                            controls,
                            pending_mapping_picks,
                        );
                    }
                });
            }

            // --- Fold-out Footswitch Configuration Drawer ---
            if self.footswitch_open {
                if let Some(fs) = &st.footswitch {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    show_footswitch_drawer(ui, st, fs, pending_cmds);
                }
            }

            // --- Fold-out Pedal Knobs Configuration Drawer ---
            if self.knobs_open {
                if let Some(knobs) = &st.hardware_knobs {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    show_knobs_drawer(ui, knobs, pending_cmds);
                }
            }
        });

        // High-CPU warning banner (>= 90%, exact ToneX One v1.4.90 guardrail)
        if let Some(cpu) = &st.cpu {
            if cpu.total_percent >= 90.0 {
                ui.add_space(6.0);
                crate::rig::toolbar::high_load_banner(
                    ui,
                    &format!(
                        "High DSP CPU ({:.0}%): approaching real-time budget. Bypass an effect or disable a second amp for more headroom.",
                        cpu.total_percent
                    ),
                );
            }
        }
    }
}

fn show_footswitch_drawer(
    ui: &mut egui::Ui,
    st: &RigState,
    fs: &FootswitchState,
    pending_cmds: &mut Vec<DeviceCommand>,
) {
    ui.horizontal_wrapped(|ui| {
        crate::widgets::choice_label(ui, "Footswitch:");
        let mut mode = fs.mode;
        for (i, label) in fs.modes.iter().enumerate() {
            crate::widgets::choice(ui, &mut mode, i as u8, label);
        }
        if mode != fs.mode {
            pending_cmds.push(DeviceCommand::SetFootswitchMode(mode));
        }

        // A/B Dual slot pickers
        if fs.mode == 0 && !st.presets.slots.is_empty() {
            ui.add_space(4.0);
            let label_for = |idx: u16| -> String {
                st.presets
                    .slots
                    .iter()
                    .find(|s| s.index == idx)
                    .map(|s| format!("{:02}: {}", idx + 1, s.name))
                    .unwrap_or_else(|| format!("Slot {:02}", idx + 1))
            };
            ui.label(RichText::new("A:").size(11.5).strong().color(theme::OK));
            egui::ComboBox::from_id_salt("u_fs_ab_a")
                .selected_text(label_for(fs.ab_slot_a))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for s in &st.presets.slots {
                        if ui
                            .selectable_label(fs.ab_slot_a == s.index, label_for(s.index))
                            .clicked()
                        {
                            pending_cmds.push(DeviceCommand::SetFootswitchAbSlots {
                                slot_a: s.index,
                                slot_b: fs.ab_slot_b,
                            });
                        }
                    }
                });
            ui.label(
                RichText::new("B:")
                    .size(11.5)
                    .strong()
                    .color(Color32::from_rgb(245, 165, 65)),
            );
            egui::ComboBox::from_id_salt("u_fs_ab_b")
                .selected_text(label_for(fs.ab_slot_b))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for s in &st.presets.slots {
                        if ui
                            .selectable_label(fs.ab_slot_b == s.index, label_for(s.index))
                            .clicked()
                        {
                            pending_cmds.push(DeviceCommand::SetFootswitchAbSlots {
                                slot_a: fs.ab_slot_a,
                                slot_b: s.index,
                            });
                        }
                    }
                });
        }

        ui.separator();
        crate::widgets::choice_label(ui, "Hold Stomp 3s:");
        let mut hold = fs.hold_action;
        crate::widgets::choice(ui, &mut hold, 0, "Tuner");
        crate::widgets::choice(ui, &mut hold, 1, "Bypass");
        crate::widgets::choice(ui, &mut hold, 2, "Off");
        if hold != fs.hold_action {
            pending_cmds.push(DeviceCommand::SetFootswitchHoldAction(hold));
        }

        let mut mute = fs.tuner_mute;
        if ui
            .checkbox(
                &mut mute,
                RichText::new("Mute in Tuner").size(11.5).color(theme::MUTED),
            )
            .changed()
        {
            pending_cmds.push(DeviceCommand::SetTunerMute(mute));
        }
    });

    // Extended Cycle step count + LED mode + bank colors + 16-step per-slot grid
    if fs.mode == 2 {
        let mut count = fs.cycle_count.clamp(2, 16);
        let mut led_mode = fs.cycle_led_mode;
        let mut bank_colors = fs.cycle_bank_colors;
        let mut slots = fs.cycle_slots.clone();
        if slots.len() < 16 {
            for i in slots.len()..16 {
                slots.push(i as u16);
            }
        }
        let mut changed = false;

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            crate::widgets::choice_label(ui, "Cycle steps:");
            if ui
                .add(egui::DragValue::new(&mut count).range(2..=16).speed(0.1))
                .changed()
            {
                changed = true;
            }
            ui.separator();
            crate::widgets::choice_label(ui, "LED Mode:");
            for (m, name) in [
                (0u8, "Preset Color"),
                (1, "4-LED Bank"),
                (2, "Binary"),
                (4, "3-Light + ALT"),
            ] {
                if crate::widgets::choice(ui, &mut led_mode, m, name).changed() {
                    changed = true;
                }
            }
        });

        // 4 Bank color pickers when bank-colored LED modes are active
        if led_mode == 1 || led_mode == 4 {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                crate::widgets::choice_label(ui, "Bank Colors:");
                for b in 0..4usize {
                    let c_idx = (bank_colors[b] as usize) % PALETTE_RGB.len();
                    let rgb = PALETTE_RGB[c_idx];
                    let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    ui.menu_button(
                        RichText::new(format!("B{} · {}", b + 1, PALETTE_NAMES[c_idx]))
                            .size(11.0)
                            .color(col),
                        |ui| {
                            for (idx, p_rgb) in PALETTE_RGB.iter().enumerate() {
                                let p_col = Color32::from_rgb(p_rgb[0], p_rgb[1], p_rgb[2]);
                                if ui
                                    .selectable_label(
                                        c_idx == idx,
                                        RichText::new(PALETTE_NAMES[idx]).color(p_col),
                                    )
                                    .clicked()
                                {
                                    bank_colors[b] = idx as u8;
                                    changed = true;
                                    ui.close_menu();
                                }
                            }
                        },
                    );
                }
            });
        }

        // Responsive 4-column per-step slot grid with live 4-LED indicators
        ui.add_space(6.0);
        let slot_short = |slot_idx: u16| -> String {
            st.presets
                .slots
                .iter()
                .find(|s| s.index == slot_idx)
                .map(|s| format!("{:02}: {}", slot_idx + 1, s.name))
                .unwrap_or_else(|| format!("Slot {:02}", slot_idx + 1))
        };
        let slot_rgb = |slot_idx: u16| -> Color32 {
            st.presets
                .slots
                .iter()
                .find(|s| s.index == slot_idx)
                .and_then(|s| s.color)
                .map(|rgb| Color32::from_rgb(rgb[0], rgb[1], rgb[2]))
                .unwrap_or(theme::CYAN)
        };
        let cols = if ui.available_width() < 520.0 { 2 } else { 4 };
        let steps_n = count as usize;
        let rows = steps_n.div_ceil(cols);
        for r_idx in 0..rows {
            ui.columns(cols, |uis| {
                for c_idx in 0..cols {
                    let step = r_idx * cols + c_idx;
                    if step >= steps_n {
                        continue;
                    }
                    let target_slot = slots[step];
                    let active_step = target_slot == st.presets.active_index;
                    let stroke_col = if active_step { theme::CYAN } else { theme::LINE };
                    egui::Frame::NONE
                        .fill(theme::CARD)
                        .stroke(egui::Stroke::new(1.0_f32, stroke_col))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(6, 4))
                        .show(&mut uis[c_idx], |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("Step {}", step + 1))
                                        .size(10.5)
                                        .strong()
                                        .color(if active_step { theme::CYAN } else { theme::MUTED }),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let (led_rect, _) = ui.allocate_exact_size(
                                            vec2(48.0, 12.0),
                                            Sense::hover(),
                                        );
                                        let p = ui.painter();
                                        let (mask, base_col) = cycle_step_leds(
                                            step,
                                            led_mode,
                                            &bank_colors,
                                            slot_rgb(target_slot),
                                        );
                                        for l in 0..4usize {
                                            let cx = led_rect.left() + 6.0 + (l as f32) * 12.0;
                                            let cy = led_rect.center().y;
                                            let on = (mask & (1u8 << l)) != 0;
                                            let lc = if on {
                                                base_col
                                            } else {
                                                Color32::from_rgb(66, 70, 82)
                                            };
                                            p.circle_filled(egui::pos2(cx, cy), 3.8, lc);
                                        }
                                    },
                                );
                            });
                            egui::ComboBox::from_id_salt(("u_ext_step", step))
                                .selected_text(slot_short(target_slot))
                                .width(ui.available_width())
                                .truncate()
                                .show_ui(ui, |ui| {
                                    for s in &st.presets.slots {
                                        if ui
                                            .selectable_label(
                                                target_slot == s.index,
                                                slot_short(s.index),
                                            )
                                            .clicked()
                                        {
                                            slots[step] = s.index;
                                            changed = true;
                                        }
                                    }
                                });
                        });
                }
            });
            if r_idx + 1 < rows {
                ui.add_space(4.0);
            }
        }

        if changed {
            pending_cmds.push(DeviceCommand::SetCycleConfig {
                count,
                led_mode,
                bank_colors,
                slots,
            });
        }
    }

    // Pedalboard focus block picker
    if fs.mode >= 4 {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            crate::widgets::choice_label(ui, "Pedalboard focus:");
            for b in &st.chain.blocks {
                let selected = fs.pedalboard_focus == Some(b.id);
                if ui
                    .selectable_label(selected, &b.category_label)
                    .clicked()
                {
                    pending_cmds.push(DeviceCommand::SetPedalboardFocus(b.id));
                }
            }
        });
    }
}

fn cycle_step_leds(
    step: usize,
    led_mode: u8,
    bank_colors: &[u8; 4],
    preset_col: Color32,
) -> (u8, Color32) {
    let bank = (step / 4) % 4;
    let in_bank = step % 4;
    let bank_rgb = PALETTE_RGB[(bank_colors[bank] as usize) % PALETTE_RGB.len()];
    let bank_col = Color32::from_rgb(bank_rgb[0], bank_rgb[1], bank_rgb[2]);
    match led_mode {
        0 => (1u8 << in_bank, preset_col),
        1 => (1u8 << in_bank, bank_col),
        2 => (((step as u8) + 1) & 0x0F, theme::CYAN),
        4 => {
            let pos = step % 3;
            let mask = (1u8 << pos) | 0x08;
            (mask, bank_col)
        }
        _ => (1u8 << in_bank, preset_col),
    }
}

fn show_knobs_drawer(
    ui: &mut egui::Ui,
    knobs: &HardwareKnobsState,
    pending_cmds: &mut Vec<DeviceCommand>,
) {
    ui.horizontal_wrapped(|ui| {
        crate::widgets::choice_label(ui, "Pedal knobs (this preset):");
        let mut mode = knobs.mode;
        for (i, label) in knobs.modes.iter().enumerate() {
            crate::widgets::choice(ui, &mut mode, i as u8, label);
        }
        if mode != knobs.mode {
            pending_cmds.push(DeviceCommand::SetHardwareKnobMode(mode));
        }
    });
    let hint = match knobs.mode {
        0 => "Click any knob below to assign a parameter, or right-click any slider (switches preset to Custom).",
        1 => "Changes apply to every preset set to Global.",
        _ => "Click any knob below or right-click any slider to assign Main, Bass, Mid, or Treble on either layer.",
    };
    ui.label(RichText::new(hint).size(11.0).color(theme::MUTED));
    ui.add_space(4.0);

    // Group options once by block/category name preserving order.
    let mut groups: Vec<(&str, Vec<(u8, u8, &str)>)> = Vec::new();
    for opt in &knobs.options {
        if let Some((_, list)) = groups.iter_mut().find(|(g, _)| *g == opt.group.as_str()) {
            list.push((opt.block, opt.param, opt.label.as_str()));
        } else {
            groups.push((opt.group.as_str(), vec![(opt.block, opt.param, opt.label.as_str())]));
        }
    }

    egui::Grid::new("unified_knob_drawer")
        .num_columns(4)
        .spacing([14.0, 4.0])
        .show(ui, |ui| {
            // Pair Main layer (layer 0) and ALT layer (layer 1) side by side per knob row.
            let knob_order = [3u8, 0, 1, 2];
            for k in knob_order {
                for layer in 0..2u8 {
                    let Some(slot) = knobs.slots.iter().find(|s| s.layer == layer && s.knob == k)
                    else {
                        ui.label("");
                        ui.label("");
                        continue;
                    };
                    ui.label(RichText::new(&slot.name).size(11.5).color(theme::MUTED));
                    let btn_txt = match &slot.assigned {
                        Some(t) => RichText::new(format!("{} ▾", t.label))
                            .size(11.5)
                            .strong()
                            .color(theme::CYAN),
                        None => RichText::new(format!("{} ▾", slot.builtin_job))
                            .size(11.5)
                            .color(theme::TEXT),
                    };
                    ui.add_enabled_ui(slot.enabled, |ui| {
                        let resp = ui
                            .menu_button(btn_txt, |ui| {
                                ui.set_min_width(220.0);
                                if slot.assigned.is_some()
                                    && ui
                                        .button(format!(
                                            "Reset to Built-in ({})",
                                            slot.builtin_job
                                        ))
                                        .clicked()
                                {
                                    pending_cmds.push(DeviceCommand::SetHardwareKnob {
                                        layer,
                                        knob: k,
                                        target: None,
                                    });
                                    ui.close_menu();
                                }
                                ui.separator();
                                let max_h =
                                    (ui.ctx().screen_rect().height() * 0.55).clamp(200.0, 420.0);
                                egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                                    for (g_name, items) in &groups {
                                        ui.menu_button(*g_name, |ui| {
                                            for &(blk, param, lbl) in items {
                                                let selected = slot.assigned.as_ref().is_some_and(
                                                    |t| t.block == blk && t.param == param,
                                                );
                                                if ui.selectable_label(selected, lbl).clicked() {
                                                    pending_cmds.push(
                                                        DeviceCommand::SetHardwareKnob {
                                                            layer,
                                                            knob: k,
                                                            target: Some((blk, param)),
                                                        },
                                                    );
                                                    ui.close_menu();
                                                }
                                            }
                                        });
                                    }
                                });
                            })
                            .response;
                        if let Some(msg) = &slot.disabled_hint {
                            if !slot.enabled {
                                resp.on_disabled_hover_text(msg);
                            }
                        }
                    });
                }
                ui.end_row();
            }
        });
}

fn looper_button_style(st: &RigState, arrow: &str) -> (String, Color32) {
    let Some(lp) = &st.looper else {
        return (format!("Looper {arrow}"), theme::TEXT);
    };
    let rec = lp.tracks.iter().any(|t| t.state == 1);
    let dub = lp.tracks.iter().any(|t| t.state == 3);
    let play = lp.tracks.iter().any(|t| t.state == 2);
    if rec {
        (format!("● Looper: REC {arrow}"), theme::ERR)
    } else if dub {
        (format!("● Looper: DUB {arrow}"), theme::WARN)
    } else if play {
        (format!("▶ Looper: PLAY {arrow}"), theme::OK)
    } else {
        (format!("Looper {arrow}"), theme::TEXT)
    }
}

fn attach_map(
    resp: &egui::Response,
    target: UnifiedTarget,
    label: &str,
    controls: &UnifiedControls,
    out: &mut Vec<(UnifiedTarget, String, MappingAction)>,
) {
    let info = controls.mapping_info(&target);
    if let Some(act) = crate::mapping::attach_mapping_menu(resp, &info, |_| {}) {
        out.push((target, label.into(), act));
    }
}
