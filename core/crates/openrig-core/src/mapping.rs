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

fn rows(ui: &mut egui::Ui, list: &[MappingRow], color: Color32, forget: impl Fn(usize) -> PillAction, picked: &mut Option<PillAction>) {
    for (i, m) in list.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("[{}]", m.trigger)).monospace().strong().size(11.5).color(color));
            ui.label(RichText::new(format!("→ {}", m.action)).size(11.5));
            if ui.small_button("×").on_hover_text("Remove this mapping").clicked() {
                *picked = Some(forget(i));
            }
        });
    }
}

/// "MIDI · <device> (n)" and "Keys (n)", each opening the list of its mappings.
pub fn mapping_pills(ui: &mut egui::Ui, s: &MappingSummary) -> Option<PillAction> {
    let mut picked = None;

    let midi_text = match (&s.midi_device, s.midi.len()) {
        (Some(d), 0) => format!("MIDI · {d}"),
        (Some(d), n) => format!("MIDI · {d} ({n})"),
        (None, _) => "No MIDI".to_string(),
    };
    let midi_color = if s.midi_device.is_some() { theme::OK } else { theme::MUTED };
    ui.menu_button(RichText::new(midi_text).size(12.0).color(midi_color), |ui| {
        if s.midi_device.is_some() {
            ui.label(RichText::new("Right-click any preset, block, knob or button → Learn MIDI…").size(11.5).color(theme::MUTED));
            if !s.midi.is_empty() {
                ui.separator();
                rows(ui, &s.midi, theme::CYAN, PillAction::ForgetMidi, &mut picked);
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
            rows(ui, &s.keys, theme::OK, PillAction::ForgetKey, &mut picked);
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
