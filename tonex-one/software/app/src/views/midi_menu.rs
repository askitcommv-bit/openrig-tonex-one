//! The shared OpenRig mapping UI (`openrig_core::mapping`) wired to this app's targets, MIDI
//! router and intents: right-click Keyboard / MIDI menus, mapping badges and the Keys / MIDI pills.

use crate::intent::Intent;
use eframe::egui;
use openrig_core::mapping::{
    attach_mapping_menu, device_memory_full_prompt, mapping_pills_with_lights, DeviceMidiMemory, MappingAction, MappingInfo, MappingRow, MappingSummary,
    MidiLight, MidiRows, PillAction,
};
use pod_midi::map::{Control, Light, MidiMap, Target};
use pod_midi::tonex::{pedal_map_full_for, pedal_stored, target_has_state, PEDAL_MIDI_MAP_MAX};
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

/// What the light values mean on the connected controller.
fn light_hint(device: &str) -> String {
    let n = device.to_ascii_lowercase();
    if n.contains("apc mini mk2") {
        "APC mini mk2: colour palette index (21 green, 5 red, 13 yellow, 45 blue; 0 off).".into()
    } else if n.contains("apc mini") {
        "APC mini: 1 green, 3 red, 5 yellow (2, 4, 6 blink); 0 off.".into()
    } else {
        "Depends on the controller: usually 0 is dark and 127 fully lit; colour pads use their own palette.".into()
    }
}

/// The pedal's own MIDI mapping table: which of `map`'s mappings it holds and runs by itself.
pub fn pedal_memory(map: &MidiMap) -> DeviceMidiMemory {
    DeviceMidiMemory { device: "pedal".into(), capacity: PEDAL_MIDI_MAP_MAX, stored: pedal_stored(map) }
}

/// Would learning `target` now find the pedal's MIDI memory full?
pub fn pedal_full_for(midi: Midi, target: &Target) -> bool {
    midi.is_some_and(|r| pedal_map_full_for(r.map(), target))
}

/// "The pedal's MIDI memory is full" for a learn waiting in `pending`.
pub fn memory_full_prompt(ctx: &egui::Context, pending: &mut Option<Target>, midi: Midi, out: &mut Vec<Intent>) {
    let (Some(target), Some(r)) = (pending.as_ref(), midi) else {
        *pending = None;
        return;
    };
    match device_memory_full_prompt(ctx, &pedal_memory(r.map())) {
        Some(true) => {
            out.push(Intent::MidiLearnAnyway(target.clone()));
            *pending = None;
        }
        Some(false) => *pending = None,
        None => {}
    }
}

/// The top bar's "MIDI · <device> (n) · k/64 on pedal" and "Keys (n)" pills (the pedal part while
/// `pedal` is connected). Only ToneX One mappings are listed: the controller's file may also hold
/// OpenRig for POD HD Pro mappings, which stay in it untouched. `pressed` = the control just
/// pressed on the controller, highlighted in the list.
pub fn pills(ui: &mut egui::Ui, device: Option<&str>, midi: Midi, pressed: Option<Control>, pedal: bool, out: &mut Vec<Intent>) {
    let km = crate::key_map::current(ui.ctx());
    let keys: Vec<(MappingRow, Target)> = km
        .as_ref()
        .map(|d| d.mappings.iter().map(|m| (MappingRow { trigger: m.binding.label(), action: m.target.label() }, m.target.clone())).collect())
        .unwrap_or_default();
    let lit = pod_midi::device::lit_velocity(device.unwrap_or(""));
    let mine: Vec<&pod_midi::map::Mapping> = midi.map(|r| r.map().mappings.iter().filter(|m| m.target.is_tonex()).collect()).unwrap_or_default();
    let midi_rows: Vec<(MappingRow, Target)> =
        mine.iter().map(|m| (MappingRow { trigger: short(m.control), action: m.target.label() }, m.target.clone())).collect();
    let summary = MappingSummary {
        keys: keys.iter().map(|(r, _)| r.clone()).collect(),
        midi_device: device.map(str::to_string),
        midi: midi_rows.iter().map(|(r, _)| r.clone()).collect(),
        midi_files: midi.is_some(),
    };
    let memory = midi.filter(|_| pedal).map(|r| {
        let all = pedal_memory(r.map());
        let stored = r.map().mappings.iter().zip(all.stored).filter(|(m, _)| m.target.is_tonex()).map(|(_, s)| s).collect();
        DeviceMidiMemory { stored, ..all }
    });
    let map = midi.map(|r| r.map());
    let shown: Vec<Option<MidiLight>> = mine
        .iter()
        .map(|m| {
            target_has_state(&m.target).then(|| {
                let l = map.map(|mp| mp.light_for(m, lit)).unwrap_or(Light { on: lit, off: 0 });
                MidiLight { on: l.on, off: l.off }
            })
        })
        .collect();
    let default_shown = map.map(|mp| {
        let l = mp.default_light.unwrap_or(Light { on: lit, off: 0 });
        MidiLight { on: l.on, off: l.off }
    });
    let pressed_row = pressed.and_then(|c| mine.iter().position(|m| m.control == c));
    let mut extra = MidiRows {
        lights: shown.clone(),
        hint: light_hint(device.unwrap_or("")),
        pressed: pressed_row,
        pressed_unmapped: pressed.filter(|_| pressed_row.is_none()).map(describe),
        default_light: default_shown,
        apply_default_to_all: false,
    };
    let picked = mapping_pills_with_lights(ui, &summary, memory.as_ref(), Some(&mut extra));
    if extra.default_light != default_shown {
        if let Some(d) = extra.default_light {
            out.push(Intent::MidiSetDefaultLight(Some(Light { on: d.on, off: d.off })));
        }
    }
    if extra.apply_default_to_all {
        out.push(Intent::MidiResetLights);
    }
    for ((m, before), after) in mine.iter().zip(&shown).zip(&extra.lights) {
        if let (Some(_), Some(a)) = (before, after) {
            if before != after {
                out.push(Intent::MidiSetLight(m.control, Some(Light { on: a.on, off: a.off })));
            }
        }
    }
    let intent = match picked {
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
