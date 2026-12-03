//! The shared OpenRig mapping UI (`openrig_core::mapping`) wired to this app's targets, MIDI
//! router and intents: right-click Keyboard / MIDI menus, mapping badges and the Keys / MIDI pills.

use crate::intent::Intent;
use eframe::egui;
use openrig_core::mapping::{attach_mapping_menu, mapping_pills, MappingAction, MappingInfo, MappingRow, MappingSummary, PillAction};
use pod_midi::map::{Control, Target};
use pod_midi::router::Router;

/// What the views need to know about MIDI: the router, if a controller is connected.
pub type Midi<'a> = Option<&'a Router>;

/// How `target` is mapped right now (menu section and badges).
pub fn info(ctx: &egui::Context, target: &Target, midi: Midi) -> MappingInfo {
    let control = midi.and_then(|r| r.map().control_of(target));
    MappingInfo {
        key_mappable: target.is_key_mappable(),
        key: crate::key_map::label_for(ctx, target),
        midi_connected: midi.is_some(),
        midi: control.map(short),
        midi_long: control.map(describe),
    }
}

/// The intent for a pick in the mapping section.
pub fn intent(target: Target, action: MappingAction) -> Intent {
    match action {
        MappingAction::LearnKey => Intent::KeyLearn(target),
        MappingAction::ForgetKey => Intent::KeyForget(target),
        MappingAction::LearnMidi => Intent::MidiLearn(target),
        MappingAction::ForgetMidi => Intent::MidiForget(target),
    }
}

/// Adds the Keyboard / MIDI context menu to `resp` for `target`.
pub fn attach(resp: &egui::Response, target: Target, midi: Midi, out: &mut Vec<Intent>) {
    attach_with(resp, target, midi, out, |_, _| {});
}

/// [`attach`] with more items above the Keyboard & MIDI ones (e.g. copy / paste, a pedal menu).
pub fn attach_with(resp: &egui::Response, target: Target, midi: Midi, out: &mut Vec<Intent>, extra: impl FnOnce(&mut egui::Ui, &mut Vec<Intent>)) {
    let info = info(&resp.ctx, &target, midi);
    let picked = attach_mapping_menu(resp, &info, |ui| extra(ui, out));
    if let Some(a) = picked {
        out.push(intent(target, a));
    }
}

/// Spelled out, for menus and lists.
pub fn describe(control: Control) -> String {
    match control {
        Control::Note { channel, note } => format!("pad {note} (ch {})", channel + 1),
        Control::Cc { channel, cc } => format!("control {cc} (ch {})", channel + 1),
    }
}

/// Short, for badges: "N 36", "CC 20" (channel added when it isn't 1).
pub fn short(control: Control) -> String {
    let ch = |c: u8| if c == 0 { String::new() } else { format!("·{}", c + 1) };
    match control {
        Control::Note { channel, note } => format!("N {note}{}", ch(channel)),
        Control::Cc { channel, cc } => format!("CC {cc}{}", ch(channel)),
    }
}

/// The top bar's "MIDI · <device> (n)" and "Keys (n)" pills.
pub fn pills(ui: &mut egui::Ui, device: Option<&str>, midi: Midi, out: &mut Vec<Intent>) {
    let km = crate::key_map::current(ui.ctx());
    let keys: Vec<(MappingRow, Target)> = km
        .as_ref()
        .map(|d| d.mappings.iter().map(|m| (MappingRow { trigger: m.binding.label(), action: m.target.label() }, m.target.clone())).collect())
        .unwrap_or_default();
    let midi_rows: Vec<(MappingRow, Target)> = midi
        .map(|r| r.map().mappings.iter().map(|m| (MappingRow { trigger: short(m.control), action: m.target.label() }, m.target.clone())).collect())
        .unwrap_or_default();
    let summary = MappingSummary {
        keys: keys.iter().map(|(r, _)| r.clone()).collect(),
        midi_device: device.map(str::to_string),
        midi: midi_rows.iter().map(|(r, _)| r.clone()).collect(),
        midi_files: midi.is_some(),
    };
    let intent = match mapping_pills(ui, &summary) {
        Some(PillAction::ForgetKey(i)) => Intent::KeyForget(keys[i].1.clone()),
        Some(PillAction::ClearKeys) => Intent::KeyClear,
        Some(PillAction::ForgetMidi(i)) => Intent::MidiForget(midi_rows[i].1.clone()),
        Some(PillAction::ClearMidi) => Intent::MidiClear,
        Some(PillAction::ExportMidi) => Intent::MidiExport,
        Some(PillAction::ImportMidi) => Intent::MidiImport,
        Some(PillAction::ReconnectMidi) => Intent::MidiReconnect,
        None => return,
    };
    out.push(intent);
}
