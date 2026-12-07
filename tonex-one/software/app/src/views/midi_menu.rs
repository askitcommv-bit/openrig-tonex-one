//! The shared OpenRig mapping UI (`openrig_core::mapping`) wired to this app's targets, MIDI
//! router and intents: right-click Keyboard / MIDI menus, mapping badges and the Keys / MIDI pills.

use crate::intent::Intent;
use crate::theme;
use eframe::egui::{self, RichText};
use openrig_core::mapping::{
    attach_mapping_menu, device_memory_full_prompt, mapping_pills_with_lights, DeviceMidiMemory, MappingAction, MappingInfo, MappingRow, MappingSummary,
    MidiLight, MidiRows, PillAction,
};
use pod_midi::map::{Control, Light, MidiMap, Target};
use pod_midi::tonex::{pedal_map_full_for, pedal_stored, target_has_state, PEDAL_MIDI_MAP_MAX};
use pod_midi::router::Router;
use std::sync::Arc;

/// What the views need to know about MIDI: the router, if a controller is connected.
pub type Midi<'a> = Option<&'a Router>;

#[derive(Clone)]
struct PublishedMidi {
    map: Option<Arc<MidiMap>>,
}

fn published_id() -> egui::Id {
    egui::Id::new("tonex_midi_map_published")
}

/// Publishes the active controller's MIDI map into `ctx` for this frame so slider helpers
/// (`fx_slider`) can attach MIDI Learn menus & badges without threading `Midi` through every call.
pub fn publish(ctx: &egui::Context, midi: Midi) {
    let p = Arc::new(PublishedMidi {
        map: midi.map(|r| Arc::new(r.map().clone())),
    });
    ctx.data_mut(|d| d.insert_temp(published_id(), p));
}

fn published(ctx: &egui::Context) -> Option<Arc<PublishedMidi>> {
    ctx.data(|d| d.get_temp::<Arc<PublishedMidi>>(published_id()))
}

/// How `target` is mapped right now (using the per-frame published MIDI map).
pub fn info_published(ctx: &egui::Context, target: &Target) -> MappingInfo {
    let p = published(ctx);
    let map = p.as_ref().and_then(|pm| pm.map.as_ref());
    let control = map.and_then(|m| m.control_of(target));
    MappingInfo {
        key_mappable: target.is_key_mappable(),
        key: crate::key_map::label_for(ctx, target),
        midi_connected: map.is_some(),
        midi: control.map(short),
        midi_long: control.map(describe),
    }
}

fn shown_open_id() -> egui::Id {
    egui::Id::new("tonex_midi_menu_shown_open")
}

/// Screenshot scenes: the Keyboard / MIDI menu of `target`'s slider is drawn open.
pub fn show_menu_open_for(ctx: &egui::Context, target: Target) {
    ctx.data_mut(|d| d.insert_temp(shown_open_id(), target));
}

/// Adds the Keyboard / MIDI context menu (plus `extra` items above) using the published MIDI map.
pub fn attach_with_published(
    resp: &egui::Response,
    target: Target,
    out: &mut Vec<Intent>,
    extra: impl FnOnce(&mut egui::Ui, &mut Vec<Intent>),
) {
    if resp.ctx.data(|d| d.get_temp::<Target>(shown_open_id())).as_ref() == Some(&target) {
        openrig_core::mapping::show_context_menu_open(resp);
    }
    let info = info_published(&resp.ctx, &target);
    let picked = attach_mapping_menu(resp, &info, |ui| extra(ui, out));
    if let Some(a) = picked {
        out.push(intent(target, a));
    }
}

/// Compact amber badge after a slider when a MIDI controller CC/note is mapped to `target`.
pub fn badge_published(ui: &mut egui::Ui, target: &Target) {
    let info = info_published(ui.ctx(), target);
    if let Some(m) = info.midi {
        let hover = info
            .midi_long
            .map(|l| format!("Controlled by MIDI {l}"))
            .unwrap_or_else(|| format!("Controlled by MIDI {m}"));
        ui.label(RichText::new(m).size(10.5).strong().color(theme::WARN))
            .on_hover_text(hover);
    }
}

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
    let midi_rows: Vec<(MappingRow, Target)> = mine
        .iter()
        .map(|m| {
            let action = match &m.target {
                Target::TonexFxParam { block, pidx } => {
                    if let Some(sname) = super::knob_menu::setting_name(ui.ctx(), *block, *pidx) {
                        let base = m.target.label();
                        let prefix = base.split(" · ").next().unwrap_or(&base);
                        format!("{prefix} · {sname}")
                    } else {
                        m.target.label()
                    }
                }
                _ => m.target.label(),
            };
            (MappingRow { trigger: short(m.control), action }, m.target.clone())
        })
        .collect();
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
