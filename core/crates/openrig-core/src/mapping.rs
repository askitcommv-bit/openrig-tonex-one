//! Keyboard and MIDI mapping UI shared by every OpenRig app: the mapping section of right-click
//! menus, the badges on mapped controls, and the Keys / MIDI pills in the top bar.
//!
//! Apps keep their own target and MIDI types; they describe a target as [`MappingInfo`] and map
//! the returned [`MappingAction`] / [`PillAction`] onto their own intents.

use crate::theme;
use eframe::egui::{self, Color32, RichText};

/// How one mappable control is mapped right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MappingInfo {
    /// The control can take a keyboard key (some, like continuous knobs, can't).
    pub key_mappable: bool,
    /// The bound key, e.g. "1" or "Ctrl+S".
    pub key: Option<String>,
    /// A MIDI controller is connected.
    pub midi_connected: bool,
    /// The bound MIDI control, short (badge), e.g. "CC 20" or "N 36".
    pub midi: Option<String>,
    /// The same, spelled out for the menu, e.g. "control 20 (ch 1)".
    pub midi_long: Option<String>,
}

/// What the user picked in the mapping section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingAction {
    LearnKey,
    ForgetKey,
    LearnMidi,
    ForgetMidi,
}

/// The Keyboard / MIDI section of a context menu (call inside `context_menu`).
pub fn mapping_menu_items(ui: &mut egui::Ui, info: &MappingInfo) -> Option<MappingAction> {
    let mut picked = None;
    if info.key_mappable {
        if let Some(k) = &info.key {
            ui.label(RichText::new(format!("Key: [{k}]")).color(theme::OK));
        }
        if ui
            .button("Map Keyboard Key…")
            .on_hover_text("Then press any key on your keyboard (e.g. A, 1, Space, F1) to trigger this")
            .clicked()
        {
            picked = Some(MappingAction::LearnKey);
        }
        if info.key.is_some() && ui.button("Clear Keyboard Key").clicked() {
            picked = Some(MappingAction::ForgetKey);
        }
        ui.separator();
    }
    if !info.midi_connected {
        ui.label(RichText::new("No MIDI controller connected").color(theme::MUTED));
    } else {
        if let Some(m) = info.midi_long.as_ref().or(info.midi.as_ref()) {
            ui.label(RichText::new(format!("MIDI: {m}")).color(theme::CYAN));
        }
        if ui.button("Learn MIDI…").on_hover_text("Then touch a pad, knob or fader on the controller").clicked() {
            picked = Some(MappingAction::LearnMidi);
        }
        if info.midi.is_some() && ui.button("Forget MIDI").clicked() {
            picked = Some(MappingAction::ForgetMidi);
        }
    }
    if picked.is_some() {
        ui.close_menu();
    }
    picked
}

/// Adds a context menu to `resp`: `extra` items first (copy / paste…, anything the app needs),
/// then the mapping section. Returns what was picked in the mapping section.
pub fn attach_mapping_menu(resp: &egui::Response, info: &MappingInfo, extra: impl FnOnce(&mut egui::Ui)) -> Option<MappingAction> {
    let mut picked = None;
    resp.context_menu(|ui| {
        extra(ui);
        picked = mapping_menu_items(ui, info);
    });
    picked
}

/// Screenshot scenes: draws `resp`'s context menu open, as if it had just been right-clicked in its
/// middle (unless another context menu is open). Call it each frame before the `context_menu` /
/// [`attach_mapping_menu`] call on `resp`; the menu follows `resp` if the layout moves.
pub fn show_context_menu_open(resp: &egui::Response) {
    use egui::menu::{BarState, MenuRoot};
    // egui keeps every context menu under this id (`egui::menu::CONTEXT_MENU_ID_STR`, crate-private).
    let menu_id = egui::Id::new("__egui::context_menu");
    let anchor_id = egui::Id::new("openrig_shown_context_menu_at");
    let at = resp.rect.center();
    let mut bar = BarState::load(&resp.ctx, menu_id);
    let open_here = bar.as_ref().is_some_and(|root| root.id == resp.id);
    let moved = resp.ctx.data(|d| d.get_temp::<egui::Pos2>(anchor_id)) != Some(at);
    if bar.is_none() || (open_here && moved) {
        **bar = Some(MenuRoot::new(at, resp.id));
        bar.store(&resp.ctx, menu_id);
        resp.ctx.data_mut(|d| d.insert_temp(anchor_id, at));
    }
}

/// One mapping listed in a pill: what triggers it and what it does.
#[derive(Debug, Clone)]
pub struct MappingRow {
    pub trigger: String,
    pub action: String,
}

/// Everything the Keys / MIDI pills show.
#[derive(Debug, Clone, Default)]
pub struct MappingSummary {
    pub keys: Vec<MappingRow>,
    /// The connected MIDI controller's name.
    pub midi_device: Option<String>,
    pub midi: Vec<MappingRow>,
    /// Offer export / import of the MIDI mappings.
    pub midi_files: bool,
}

/// MIDI mappings the hardware keeps in its own memory and runs without the app (when it can).
#[derive(Debug, Clone, Default)]
pub struct DeviceMidiMemory {
    /// What to call the hardware, e.g. "pedal".
    pub device: String,
    /// How many mappings it holds.
    pub capacity: usize,
    /// For each row of [`MappingSummary::midi`]: is it in the hardware's memory?
    pub stored: Vec<bool>,
}

impl DeviceMidiMemory {
    pub fn used(&self) -> usize {
        self.stored.iter().filter(|&&s| s).count()
    }

    pub fn is_full(&self) -> bool {
        self.used() >= self.capacity
    }
}

/// The values a MIDI mapping sends back to its control's light on the controller (a pad colour on
/// boards like the APC mini, brightness on others): `on` while the mapped function is on, `off`
/// while it is off. MIDI values 0..=127; their meaning depends on the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiLight {
    pub on: u8,
    pub off: u8,
}

/// Live extras for the MIDI rows of [`mapping_pills_with_lights`].
#[derive(Debug, Clone, Default)]
pub struct MidiRows {
    /// For each row of [`MappingSummary::midi`]: its light values, or `None` when the mapping has
    /// no on/off state to show (continuous controls, momentary actions). Edited in place.
    pub lights: Vec<Option<MidiLight>>,
    /// Shown on hover, e.g. which values give which colour on the connected controller.
    pub hint: String,
    /// The row of the control just pressed on the controller, highlighted.
    pub pressed: Option<usize>,
    /// The control just pressed when it isn't mapped, e.g. "pad 60 (ch 1)".
    pub pressed_unmapped: Option<String>,
    /// Light values for mappings without their own, shown above the list when `Some`. Edited in place.
    pub default_light: Option<MidiLight>,
    /// Set when the user asks every mapping to go back to the default light.
    pub apply_default_to_all: bool,
}

/// What the user picked in a pill. Indices refer to [`MappingSummary`]'s lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillAction {
    ForgetKey(usize),
    ClearKeys,
    ForgetMidi(usize),
    ClearMidi,
    ExportMidi,
    ImportMidi,
    ReconnectMidi,
}

/// `app_only(i)`: a note shown after row `i` when it doesn't run on the hardware by itself.
/// `extra`: per-row light values (edited in place) and the pressed control (see [`MidiRows`]).
fn rows(
    ui: &mut egui::Ui,
    list: &[MappingRow],
    color: Color32,
    forget: impl Fn(usize) -> PillAction,
    app_only: impl Fn(usize) -> Option<String>,
    mut extra: Option<&mut MidiRows>,
    picked: &mut Option<PillAction>,
) {
    for (i, m) in list.iter().enumerate() {
        let pressed = extra.as_ref().is_some_and(|x| x.pressed == Some(i));
        let frame = egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(4, 1))
            .corner_radius(4.0)
            .fill(if pressed { color.gamma_multiply(0.28) } else { Color32::TRANSPARENT });
        frame.show(ui, |ui| ui.horizontal(|ui| {
            ui.label(RichText::new(format!("[{}]", m.trigger)).monospace().strong().size(11.5).color(color));
            ui.label(RichText::new(format!("→ {}", m.action)).size(11.5));
            if let Some(note) = app_only(i) {
                ui.label(RichText::new("app only").size(10.5).color(theme::WARN)).on_hover_text(note);
            }
            if let Some(l) = extra.as_deref_mut() {
                let hint = l.hint.clone();
                if let Some(Some(light)) = l.lights.get_mut(i) {
                    ui.label(RichText::new("light").size(10.5).color(theme::MUTED)).on_hover_text(&hint);
                    ui.add(egui::DragValue::new(&mut light.on).range(0..=127).speed(0.2))
                        .on_hover_text(format!("Value sent to the control's light while this function is on.
{hint}"));
                    ui.add(egui::DragValue::new(&mut light.off).range(0..=127).speed(0.2))
                        .on_hover_text(format!("Value sent while it is off (0 is usually dark).
{hint}"));
                }
            }
            if ui.small_button("×").on_hover_text("Remove this mapping").clicked() {
                *picked = Some(forget(i));
            }
        }));
    }
}

/// "MIDI · <device> (n)" and "Keys (n)", each opening the list of its mappings.
pub fn mapping_pills(ui: &mut egui::Ui, s: &MappingSummary) -> Option<PillAction> {
    mapping_pills_with_memory(ui, s, None)
}

/// [`mapping_pills`] for hardware that stores MIDI mappings itself: the MIDI pill also says how
/// much of that memory is used ("12/64 on pedal"), and marks the mappings that only work while
/// the app runs.
pub fn mapping_pills_with_memory(ui: &mut egui::Ui, s: &MappingSummary, mem: Option<&DeviceMidiMemory>) -> Option<PillAction> {
    mapping_pills_with_lights(ui, s, mem, None)
}

/// [`mapping_pills_with_memory`] with live MIDI rows: each can set the values sent back to the
/// control's light on the controller (pad colours; `extra.lights` is edited in place, so the caller
/// sees a change by comparing it with what it passed in), and the control just pressed on the
/// controller is highlighted (or named, when it isn't mapped).
pub fn mapping_pills_with_lights(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    mut extra: Option<&mut MidiRows>,
) -> Option<PillAction> {
    let mut picked = None;

    let on_device = mem.map(|m| format!(" · {}/{} on {}", m.used(), m.capacity, m.device)).unwrap_or_default();
    let midi_text = match (&s.midi_device, s.midi.len()) {
        (Some(d), 0) => format!("MIDI · {d}{on_device}"),
        (Some(d), n) => format!("MIDI · {d} ({n}){on_device}"),
        (None, _) => "No MIDI".to_string(),
    };
    let midi_color = match (&s.midi_device, mem) {
        (None, _) => theme::MUTED,
        (Some(_), Some(m)) if m.is_full() => theme::WARN,
        _ => theme::OK,
    };
    ui.menu_button(RichText::new(midi_text).size(12.0).color(midi_color), |ui| {
        if s.midi_device.is_some() {
            ui.label(RichText::new("Right-click any preset, block, knob or button → Learn MIDI…").size(11.5).color(theme::MUTED));
            if let Some(m) = mem {
                let text = format!(
                    "{} of {} mappings stored on the {}: these work without the computer.",
                    m.used(),
                    m.capacity,
                    m.device
                );
                ui.label(RichText::new(text).size(11.5).color(if m.is_full() { theme::WARN } else { theme::MUTED }));
            }
            if let Some(x) = extra.as_deref_mut() {
                let hint = x.hint.clone();
                if let Some(d) = x.default_light.as_mut() {
                    let mut apply = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Default light").size(11.5)).on_hover_text(format!(
                            "Used by every mapping that has no light values of its own.
{hint}"
                        ));
                        ui.label(RichText::new("on").size(10.5).color(theme::MUTED));
                        ui.add(egui::DragValue::new(&mut d.on).range(0..=127).speed(0.2));
                        ui.label(RichText::new("off").size(10.5).color(theme::MUTED));
                        ui.add(egui::DragValue::new(&mut d.off).range(0..=127).speed(0.2));
                        apply = ui
                            .small_button("Apply to all")
                            .on_hover_text("Every mapping goes back to the default light (removes the values set per mapping).")
                            .clicked();
                    });
                    x.apply_default_to_all |= apply;
                }
            }
            if let Some(name) = extra.as_ref().and_then(|x| x.pressed_unmapped.as_ref()) {
                ui.label(RichText::new(format!("Just pressed: {name} · not mapped")).size(11.5).color(theme::WARN));
            }
            if !s.midi.is_empty() {
                ui.separator();
                let app_only = |i: usize| {
                    let m = mem?;
                    (!m.stored.get(i).copied().unwrap_or(true)).then(|| {
                        format!(
                            "Not stored on the {0} (its memory is full, or the {0} can't do this by itself): works only while this app is running.",
                            m.device
                        )
                    })
                };
                rows(ui, &s.midi, theme::CYAN, PillAction::ForgetMidi, app_only, extra.as_deref_mut(), &mut picked);
                ui.separator();
            }
            if s.midi_files {
                if ui.button("Export mappings…").clicked() {
                    picked = Some(PillAction::ExportMidi);
                }
                if ui.button("Import mappings…").clicked() {
                    picked = Some(PillAction::ImportMidi);
                }
            }
            if !s.midi.is_empty() && ui.button("Clear all MIDI mappings").clicked() {
                picked = Some(PillAction::ClearMidi);
            }
        }
        if ui.button("Look for a controller again").clicked() {
            picked = Some(PillAction::ReconnectMidi);
        }
        if picked.is_some() {
            ui.close_menu();
        }
    })
    .response
    .on_hover_text("MIDI controller and its mappings · right-click any control to map it");

    let n = s.keys.len();
    let key_text = if n > 0 { format!("Keys ({n})") } else { "Keys".to_string() };
    let key_color = if n > 0 { theme::CYAN } else { theme::MUTED };
    ui.menu_button(RichText::new(key_text).size(12.0).color(key_color), |ui| {
        ui.label(RichText::new("Right-click any preset, block or button → Map Keyboard Key…").size(11.5).color(theme::MUTED));
        if n > 0 {
            ui.separator();
            rows(ui, &s.keys, theme::OK, PillAction::ForgetKey, |_| None, None, &mut picked);
            ui.separator();
            if ui.button("Clear all key mappings").clicked() {
                picked = Some(PillAction::ClearKeys);
            }
        }
        if picked.is_some() {
            ui.close_menu();
        }
    })
    .response
    .on_hover_text("Keyboard key mappings · right-click any control to bind a key");
    picked
}

/// Asked before learning a MIDI mapping when the hardware's mapping memory is full: the mapping can
/// still be learned, but then works only while the app runs. `Some(true)` = learn it anyway,
/// `Some(false)` = cancel, `None` = still open.
pub fn device_memory_full_prompt(ctx: &egui::Context, mem: &DeviceMidiMemory) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("openrig-midi-memory-full")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.heading(format!("The {}'s MIDI memory is full", mem.device));
        ui.add_space(6.0);
        ui.label(format!(
            "All {} mappings the {} stores are in use. A new mapping would work only while this app is \
             running on the computer, not when the {} is used on its own.",
            mem.capacity, mem.device, mem.device
        ));
        ui.label(
            RichText::new("To free a place, remove a mapping from the MIDI list in the top bar.")
                .size(11.5)
                .color(theme::MUTED),
        );
        ui.add_space(10.0);
        if ui.button(RichText::new("Learn it anyway (app only)").strong()).clicked() {
            answer = Some(true);
        }
        if ui.button("Cancel").clicked() {
            answer = Some(false);
        }
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws buttons A and B (B `offset` lower) with mapping menus, B's shown open; returns the
    /// "Learn MIDI…" item's rect, if drawn, and B's rect.
    fn frame(ctx: &egui::Context, t: f64, offset: f32) -> (Option<egui::Rect>, egui::Rect) {
        let info = MappingInfo { midi_connected: true, ..Default::default() };
        let mut item = None;
        let mut b_rect = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))),
            time: Some(t),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let a = ui.button("A");
                ui.add_space(offset);
                let b = ui.button("B");
                b_rect = b.rect;
                show_context_menu_open(&b);
                attach_mapping_menu(&a, &info, |_| {});
                attach_mapping_menu(&b, &info, |ui| {
                    item = Some(ui.button("item").rect);
                });
                assert!(!a.context_menu_opened());
            });
        });
        (item, b_rect)
    }

    #[test]
    fn a_scene_shows_a_context_menu_open_without_a_click() {
        let ctx = egui::Context::default();
        assert!(frame(&ctx, 0.0, 20.0).0.is_some(), "the menu is drawn on the first frame (egui sizes it unseen)");
        let (item, b) = frame(&ctx, 0.1, 20.0);
        let item = item.expect("and stays open");
        assert!(item.top() >= b.center().y - 1.0, "the menu opens at the control: {item:?} vs {b:?}");
    }

    #[test]
    fn the_shown_menu_follows_its_control_when_the_layout_moves() {
        let ctx = egui::Context::default();
        let _ = frame(&ctx, 0.0, 20.0);
        let (item, b) = frame(&ctx, 0.1, 120.0);
        let (item2, _) = frame(&ctx, 0.2, 120.0);
        let item = item2.or(item).expect("still open");
        assert!(item.top() >= b.center().y - 1.0, "moved with B: {item:?} vs {b:?}");
    }
}
