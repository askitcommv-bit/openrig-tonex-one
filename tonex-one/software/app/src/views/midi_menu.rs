//! The shared OpenRig mapping UI (`openrig_core::mapping`) wired to this app's targets, MIDI
//! router and intents: right-click Keyboard / MIDI menus, mapping badges and the Controllers panel.

use crate::intent::Intent;
use crate::theme;
use eframe::egui::{self, RichText};
use openrig_core::mapping::{
    attach_mapping_menu, device_memory_full_prompt, shared_control_prompt, SharedControlChoice, SharedControlPrompt, manual_midi_dialog, DeviceMidiMemory, MidiInputActivity, MidiMenuSection, ManualMidi, ManualMidiDialog,
    ManualMidiNotes, ManualMidiOutcome, MappingAction, MappingInfo, MappingRow, MappingSummary, MidiKind, MidiLight, MidiRole, MidiRows, PillAction,
    QuickMap, QuickMaps,
};
use pod_midi::map::{press_for, Control, Light, MidiMap, Press, Target, ANY_CHANNEL};
use pod_midi::quick_setup::QuickSetup;
use pod_midi::tonex::{pedal_map_entry, PedalFw, pedal_map_full_for, pedal_reserved, pedal_stored, target_has_state, PEDAL_MIDI_MAP_MAX};
use pod_midi::router::Router;
use std::sync::Arc;

/// The shared crate's tap / hold as core's (the pills and the dialog use core's).
pub fn core_press(p: Press) -> openrig_core::Press {
    match p {
        Press::Any => openrig_core::Press::Any,
        Press::Tap => openrig_core::Press::Tap,
        Press::Hold => openrig_core::Press::Hold,
    }
}

/// Core's tap / hold as the shared crate's.
pub fn map_press(p: openrig_core::Press) -> Press {
    match p {
        openrig_core::Press::Any => Press::Any,
        openrig_core::Press::Tap => Press::Tap,
        openrig_core::Press::Hold => Press::Hold,
    }
}

/// What the views need to know about MIDI: the router holding the mappings (also with no
/// controller connected: see [`controller_connected`]).
pub type Midi<'a> = Option<&'a Router>;

fn connected_id() -> egui::Id {
    egui::Id::new("tonex_midi_controller_connected")
}

/// Says for this frame whether a MIDI controller is connected to the computer (MIDI Learn needs one).
pub fn set_controller_connected(ctx: &egui::Context, connected: bool) {
    ctx.data_mut(|d| d.insert_temp(connected_id(), connected));
}

/// A MIDI controller is connected to the computer this frame.
pub fn controller_connected(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(connected_id())).unwrap_or(false)
}

fn pedal_fw_id() -> egui::Id {
    egui::Id::new("tonex_pedal_fw")
}

/// Says for this frame which firmware the pedal runs, for what its MIDI map can hold: before
/// v1.3.46 it keeps channel 1's CC 14–36 and Program Change 0–15 for OpenRig
/// (`pod_midi::tonex::pedal_reserved`), before v1.3.47 it can't run MMC commands.
pub fn set_pedal_fw(ctx: &egui::Context, fw: PedalFw) {
    ctx.data_mut(|d| d.insert_temp(pedal_fw_id(), fw));
}

/// The pedal's firmware this frame ([`PedalFw::CURRENT`] when unknown).
pub fn pedal_fw(ctx: &egui::Context) -> PedalFw {
    ctx.data(|d| d.get_temp::<PedalFw>(pedal_fw_id())).unwrap_or_default()
}

/// What a MIDI message does to `target`.
pub fn role_of(target: &Target) -> MidiRole {
    if target.is_switch() {
        MidiRole::Switch
    } else if matches!(
        target,
        Target::TonexParam { .. }
            | Target::TonexFxParam { .. }
            | Target::TonexFxExtra { .. }
            | Target::TonexSplitBlend
            | Target::TonexLoopLevel { .. }
            | Target::TonexLoopTone { .. }
    ) {
        MidiRole::Knob
    } else {
        MidiRole::Button
    }
}

/// The messages `target` can be assigned to by hand: knobs follow a CC's value; Audio Freeze can
/// be held, so it needs a release (no program change or MMC); other buttons take any of the four.
pub fn manual_kinds(target: &Target) -> Vec<MidiKind> {
    if !target.is_tonex() {
        return Vec::new();
    }
    match (role_of(target), target) {
        (MidiRole::Knob, _) => vec![MidiKind::Cc],
        (_, Target::TonexFreezeTrigger) => vec![MidiKind::Cc, MidiKind::Note],
        _ => vec![MidiKind::Cc, MidiKind::Note, MidiKind::Program, MidiKind::Mmc],
    }
}

/// `control` as the dialog shows it.
pub fn manual_of(control: Control, by_value: bool, press: Press) -> ManualMidi {
    let (kind, number) = match control {
        Control::Note { note, .. } => (MidiKind::Note, note),
        Control::Cc { cc, .. } => (MidiKind::Cc, cc),
        Control::Pc { program, .. } => (MidiKind::Program, program),
        Control::Mmc { cmd } => (MidiKind::Mmc, cmd),
    };
    let ch = control.channel();
    ManualMidi { kind, channel: (ch != ANY_CHANNEL).then_some(ch & 0x0f), number: number & 0x7f, by_value, press: core_press(press) }
}

/// The control a dialog value stands for.
pub fn control_of_manual(v: &ManualMidi) -> Control {
    let channel = v.channel.map(|c| c & 0x0f).unwrap_or(ANY_CHANNEL);
    let n = v.number & 0x7f;
    match v.kind {
        MidiKind::Cc => Control::Cc { channel, cc: n },
        MidiKind::Note => Control::Note { channel, note: n },
        MidiKind::Program => Control::Pc { channel, program: n },
        MidiKind::Mmc => Control::Mmc { cmd: n },
    }
}

/// The "Assign MIDI manually" dialog for one function.
#[derive(Debug, Clone, PartialEq)]
pub struct ManualAssign {
    pub target: Target,
    pub dialog: ManualMidiDialog,
}

/// Opens the dialog on `target`'s mapping, or on a suggestion: a CC on channel 1 that nothing
/// uses yet (channel 2 with firmware before v1.3.46, where channel 1's CC 14–36 belong to OpenRig).
pub fn manual_dialog_for(target: Target, map: &MidiMap, fw: PedalFw) -> ManualAssign {
    let kinds = manual_kinds(&target);
    let value = match map.mappings.iter().find(|m| m.target == target) {
        Some(m) if kinds.contains(&manual_of(m.control, m.by_value, m.press).kind) => manual_of(m.control, m.by_value, m.press),
        _ => {
            let channel = if fw.legacy_cc() { 1 } else { 0 };
            let used = |cc: u8| map.mappings.iter().any(|m| matches!(m.control, Control::Cc { cc: c, .. } if c == cc) && m.control.overlaps(Control::Cc { channel, cc }));
            let number = (20..=119).chain(0..20).find(|&cc| !used(cc)).unwrap_or(20);
            ManualMidi { kind: MidiKind::Cc, channel: Some(channel), number, by_value: false, press: openrig_core::Press::Any }
        }
    };
    let dialog = ManualMidiDialog { function: target.label(), role: role_of(&target), kinds, value };
    ManualAssign { target, dialog }
}

/// What to tell the user about assigning `control` to `target` in `map`: what else that message
/// runs (on its exact channel or any channel, both ways), and whether the pedal can hold it.
/// `fw`: the pedal's firmware. `press`: when the new mapping runs; the other half of a tap / hold
/// pair never runs with it, so it isn't named.
pub fn manual_notes(map: &MidiMap, target: &Target, control: Control, press: Press, fw: PedalFw) -> ManualMidiNotes {
    let press = press_for(control, target, false, press);
    let also_runs = map
        .others_on(control, target)
        .into_iter()
        .filter(|m| press.is_any() || m.press != press.partner())
        .map(|m| format!("{}{}", m.target.label(), m.press.suffix()))
        .collect();
    let warning = if pedal_map_entry(target).is_none() {
        Some("The pedal can't run this function by itself: it works while OpenRig runs, with the controller on the computer.".to_string())
    } else if matches!(control, Control::Mmc { .. }) && !fw.runs_mmc() {
        Some("The pedal's firmware is older than v1.3.47, which can't run MMC commands by itself: this one works only while \
             OpenRig runs. Update the firmware to have the pedal run it on its own."
            .to_string())
    } else if pedal_reserved(control, fw) {
        Some(match control {
            Control::Pc { .. } => "The pedal's firmware is older than v1.3.46, which picks presets with program changes 0–15 on channel 1 \
                 itself, so this one isn't stored on the pedal (it works only while OpenRig runs). Update the firmware, or use channel 2–16."
                .to_string(),
            _ => "The pedal's firmware is older than v1.3.46, which OpenRig sets with CC 14–36 on channel 1, so this one isn't stored on \
                 the pedal (it works only while OpenRig runs). Update the firmware, or use another number or channel 2–16."
                .to_string(),
        })
    } else if pedal_map_full_for(map, target, fw) {
        Some(format!("The pedal's MIDI memory is full ({PEDAL_MIDI_MAP_MAX} mappings): this one works only while OpenRig runs."))
    } else {
        None
    };
    ManualMidiNotes { also_runs, warning }
}

/// Draws the "Assign MIDI manually" dialog while `state` holds one.
pub fn manual_dialog(ctx: &egui::Context, state: &mut Option<ManualAssign>, midi: Midi, out: &mut Vec<Intent>) {
    let (Some(a), Some(r)) = (state.as_mut(), midi) else {
        *state = None;
        return;
    };
    let notes = manual_notes(r.map(), &a.target, control_of_manual(&a.dialog.value), map_press(a.dialog.value.press), pedal_fw(ctx));
    match manual_midi_dialog(ctx, &mut a.dialog, &notes) {
        Some(ManualMidiOutcome::Assign(v)) => {
            out.push(Intent::MidiAssign {
                target: a.target.clone(),
                control: control_of_manual(&v),
                by_value: v.by_value,
                press: map_press(v.press),
                replace: false,
            });
            *state = None;
        }
        Some(ManualMidiOutcome::Replace(v)) => {
            out.push(Intent::MidiAssign {
                target: a.target.clone(),
                control: control_of_manual(&v),
                by_value: v.by_value,
                press: map_press(v.press),
                replace: true,
            });
            *state = None;
        }
        Some(ManualMidiOutcome::Cancel) => *state = None,
        None => {}
    }
}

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
    let mapping = map.and_then(|m| m.mapping_for_target(target));
    MappingInfo {
        key_mappable: target.is_key_mappable(),
        key: crate::key_map::label_for(ctx, target),
        midi_connected: map.is_some() && controller_connected(ctx),
        midi: mapping.map(|m| format!("{}{}", short(m.control), m.press.suffix())),
        midi_long: mapping.map(|m| format!("{}{}", describe(m.control), m.press.suffix())),
        midi_manual: if map.is_some() { manual_kinds(target) } else { Vec::new() },
        press_modes: target.takes_press(),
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
    let mapping = midi.and_then(|r| r.map().mapping_for_target(target));
    MappingInfo {
        key_mappable: target.is_key_mappable(),
        key: crate::key_map::label_for(ctx, target),
        midi_connected: midi.is_some() && controller_connected(ctx),
        midi: mapping.map(|m| format!("{}{}", short(m.control), m.press.suffix())),
        midi_long: mapping.map(|m| format!("{}{}", describe(m.control), m.press.suffix())),
        midi_manual: if midi.is_some() { manual_kinds(target) } else { Vec::new() },
        press_modes: target.takes_press(),
    }
}

/// The intent for a pick in the mapping section.
pub fn intent(target: Target, action: MappingAction) -> Intent {
    match action {
        MappingAction::LearnKey => Intent::KeyLearn(target),
        MappingAction::LearnKeyHold => Intent::KeyLearnHold(target),
        MappingAction::ForgetKey => Intent::KeyForget(target),
        MappingAction::LearnMidi => Intent::MidiLearn(target),
        MappingAction::LearnMidiHold => Intent::MidiLearnHold(target),
        MappingAction::ForgetMidi => Intent::MidiForget(target),
        MappingAction::AssignMidi => Intent::MidiAssignOpen(target),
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
    let ch = |c: u8| if c == ANY_CHANNEL { "any ch".to_string() } else { format!("ch {}", c + 1) };
    match control {
        Control::Note { channel, note } => format!("note {note} ({})", ch(channel)),
        Control::Cc { channel, cc } => format!("CC {cc} ({})", ch(channel)),
        Control::Pc { channel, program } => format!("program change {program} ({})", ch(channel)),
        Control::Mmc { cmd } => openrig_midi::mmc::label(cmd),
    }
}

/// Short, for badges: "N 36", "CC 20", "PC 5" (channel added when it isn't 1, "·*" for any).
pub fn short(control: Control) -> String {
    let ch = |c: u8| match c {
        0 => String::new(),
        ANY_CHANNEL => "·*".to_string(),
        c => format!("·{}", c + 1),
    };
    match control {
        Control::Note { channel, note } => format!("N {note}{}", ch(channel)),
        Control::Cc { channel, cc } => format!("CC {cc}{}", ch(channel)),
        Control::Pc { channel, program } => format!("PC {program}{}", ch(channel)),
        Control::Mmc { cmd } => openrig_midi::mmc::label(cmd),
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
pub fn pedal_memory(map: &MidiMap, fw: PedalFw) -> DeviceMidiMemory {
    DeviceMidiMemory { device: "pedal".into(), capacity: PEDAL_MIDI_MAP_MAX, stored: pedal_stored(map, fw) }
}

/// Would learning `target` now find the pedal's MIDI memory full?
pub fn pedal_full_for(midi: Midi, target: &Target, fw: PedalFw) -> bool {
    midi.is_some_and(|r| pedal_map_full_for(r.map(), target, fw))
}

/// "The pedal's MIDI memory is full" for a learn waiting in `pending`.
pub fn memory_full_prompt(ctx: &egui::Context, pending: &mut Option<Target>, midi: Midi, out: &mut Vec<Intent>) {
    let (Some(target), Some(r)) = (pending.as_ref(), midi) else {
        *pending = None;
        return;
    };
    match device_memory_full_prompt(ctx, &pedal_memory(r.map(), pedal_fw(ctx))) {
        Some(true) => {
            out.push(Intent::MidiLearnAnyway(target.clone()));
            *pending = None;
        }
        Some(false) => *pending = None,
        None => {}
    }
}

/// "CC 64 (ch 1) is already assigned: replace, add or tap / hold?" while a learn waits for it
/// ([`Router::pending_learn`]).
pub fn shared_prompt(ctx: &egui::Context, midi: Midi, out: &mut Vec<Intent>) {
    let Some((control, target, others)) = midi.and_then(Router::pending_learn) else { return };
    let prompt = SharedControlPrompt {
        control: describe(control),
        function: target.label(),
        others,
        tap_hold: midi.and_then(Router::tap_hold_partner).map(Target::label),
    };
    use pod_midi::router::SharedChoice;
    if let Some(c) = shared_control_prompt(ctx, &prompt) {
        out.push(Intent::MidiResolveLearn(match c {
            SharedControlChoice::Replace => SharedChoice::Replace,
            SharedControlChoice::Add => SharedChoice::Add,
            SharedControlChoice::TapHold => SharedChoice::TapHold,
            SharedControlChoice::Cancel => SharedChoice::Cancel,
        }));
    }
}

/// What the Controllers button sums up: the controller (named while connected), its ToneX One
/// mappings and the keyboard keys.
pub fn status<'a>(ctx: &egui::Context, device: Option<&'a str>, midi: Midi) -> openrig_core::controllers::ControllersStatus<'a> {
    openrig_core::controllers::ControllersStatus {
        midi_device: device,
        midi_connected: controller_connected(ctx),
        midi_mappings: midi.map_or(0, |r| r.map().mappings.iter().filter(|m| m.target.is_tonex()).count()),
        keys: crate::key_map::current(ctx).map_or(0, |d| d.mappings.len()),
    }
}

/// Human-readable description and optional 0..=127 level bar value for one incoming MIDI message.
pub fn format_live_message(msg: pod_midi::Message) -> (String, Option<u8>) {
    match msg {
        pod_midi::Message::Cc { channel, cc, value } => (format!("CC {cc} = {value} (ch {})", channel + 1), Some(value)),
        pod_midi::Message::Note { channel, note, velocity } if velocity > 0 => {
            (format!("Note {note} = {velocity} (ch {})", channel + 1), Some(velocity))
        }
        pod_midi::Message::Note { channel, note, .. } => (format!("Note {note} released (ch {})", channel + 1), Some(0)),
        pod_midi::Message::Pc { channel, program } => (format!("PC {program} (ch {})", channel + 1), None),
        pod_midi::Message::Mmc { cmd } => (openrig_midi::mmc::label(cmd), None),
    }
}

/// Builds the live MIDI activity snapshot for the Controllers panel from `surface`.
pub fn live_activity(ctx: &egui::Context, surface: &crate::midi_surface::MidiSurface) -> Option<MidiInputActivity> {
    if !surface.any_connected() && surface.last_activity().is_none() {
        return None;
    }
    let held = surface.held_controls().into_iter().map(describe).collect();
    let Some(act) = surface.last_activity() else {
        return Some(MidiInputActivity { held, ..Default::default() });
    };
    let (last_message, value) = format_live_message(act.message);
    let ctrl = act.message.control();
    let labels: Vec<String> = surface
        .router_for_key(&act.source_key)
        .map(|router| {
            router
                .map()
                .mappings_for(ctrl)
                .filter(|m| m.target.is_tonex())
                .map(|m| target_display_name(ctx, &m.target))
                .collect()
        })
        .unwrap_or_default();
    let mapped_to = (!labels.is_empty()).then(|| labels.join(", "));
    Some(MidiInputActivity {
        source: surface.has_multiple_controllers().then(|| act.source_name.clone()),
        last_message: Some(last_message),
        value,
        mapped_to,
        held,
        flash: act.at.elapsed() < crate::midi_surface::ACTIVITY_FLASH,
    })
}

fn target_display_name(ctx: &egui::Context, target: &Target) -> String {
    match target {
        Target::TonexFxParam { block, pidx } => {
            if let Some(sname) = super::knob_menu::setting_name(ctx, *block, *pidx) {
                let base = target.label();
                let prefix = base.split(" · ").next().unwrap_or(&base);
                format!("{prefix} · {sname}")
            } else {
                target.label()
            }
        }
        Target::TonexFxExtra { block, idx } => {
            let own = super::knob_menu::block_model(ctx, *block)
                .and_then(|model| pod_midi::tonex_extras::of_block(*block, model, *idx));
            let base = target.label();
            match own {
                Some(e) => format!("{} · {}", base.split(" · ").next().unwrap_or(&base), e.name),
                None => base,
            }
        }
        _ => target.label(),
    }
}

/// Core's Controllers panel while `open`, with this app's lists: the MIDI controller with its
/// mappings ("k/64 on pedal" while `pedal` is connected), Bluetooth (`bt`) and the keyboard keys.
/// Only ToneX One mappings are listed: the controller's file may also hold OpenRig for POD HD Pro
/// mappings, which stay in it untouched. `pressed` = the control just pressed on the controller,
/// highlighted in the list. `activity` = live MIDI input monitor state. `pedal`: the map shown is
/// the pedal's (its memory applies); `section`: the app's own part of the MIDI list
/// ([`super::controllers_menu`]).
#[allow(clippy::too_many_arguments)]
pub fn panel(
    ctx: &egui::Context,
    open: &mut bool,
    bt: Option<&openrig_midi::bluetooth::Bluetooth>,
    device: Option<&str>,
    midi: Midi,
    pressed: Option<Control>,
    activity: Option<MidiInputActivity>,
    pedal: bool,
    section: Option<MidiMenuSection>,
    out: &mut Vec<Intent>,
) {
    if !*open {
        return;
    }
    let km = crate::key_map::current(ctx);
    let keys: Vec<(MappingRow, Target)> = km
        .as_ref()
        .map(|d| {
            d.mappings
                .iter()
                .map(|m| (MappingRow { trigger: format!("{}{}", m.binding.label(), m.press.suffix()), action: m.target.label() }, m.target.clone()))
                .collect()
        })
        .unwrap_or_default();
    let lit = pod_midi::map::lit_velocity(device.unwrap_or(""));
    let mine: Vec<&pod_midi::map::Mapping> = midi.map(|r| r.map().mappings.iter().filter(|m| m.target.is_tonex()).collect()).unwrap_or_default();
    let midi_rows: Vec<(MappingRow, Target)> = mine
        .iter()
        .map(|m| (MappingRow { trigger: short(m.control), action: target_display_name(ctx, &m.target) }, m.target.clone()))
        .collect();
    let connected = controller_connected(ctx);
    let summary = MappingSummary {
        keys: keys.iter().map(|(r, _)| r.clone()).collect(),
        midi_device: device.map(|d| if connected { d.to_string() } else { format!("{d} (not connected)") }),
        midi: midi_rows.iter().map(|(r, _)| r.clone()).collect(),
        midi_files: midi.is_some(),
        midi_displays: midi.is_some(),
    };
    let memory = midi.filter(|_| pedal).map(|r| {
        let all = pedal_memory(r.map(), pedal_fw(ctx));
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
    let pressed_row = pressed.and_then(|c| mine.iter().position(|m| m.control.overlaps(c)));
    // Tap / hold per row, where it means something (a button, not a knob, program change or by-value).
    let presses: Vec<Option<openrig_core::Press>> = mine
        .iter()
        .map(|m| (press_for(m.control, &m.target, m.by_value, Press::Hold) == Press::Hold).then(|| core_press(m.press)))
        .collect();
    let mut extra = MidiRows {
        lights: shown.clone(),
        hint: light_hint(device.unwrap_or("")),
        pressed: pressed_row,
        pressed_unmapped: pressed.filter(|_| pressed_row.is_none()).map(describe),
        activity,
        default_light: default_shown,
        apply_default_to_all: false,
        presses: presses.clone(),
    };
    let by_value: Vec<Option<bool>> = mine.iter().map(|m| m.target.is_switch().then_some(m.by_value)).collect();
    let mut by_value_edit = by_value.clone();
    let mut quick = QuickMaps {
        items: QuickSetup::ALL
            .iter()
            .map(|s| QuickMap { label: s.label().into(), detail: s.detail(), note: s.note().into() })
            .collect(),
        picked: None,
    };
    let shown_panel = openrig_core::controllers::show_controllers_panel(
        ctx,
        open,
        &summary,
        memory.as_ref(),
        Some(&mut extra),
        Some(&mut by_value_edit),
        midi.is_some().then_some(&mut quick),
        section,
        bt,
    );
    if shown_panel.start_bluetooth {
        out.push(Intent::BluetoothStart);
    }
    let picked = shown_panel.picked;
    if let Some((i, channel)) = quick.picked {
        out.push(Intent::MidiQuickSetup { setup: QuickSetup::ALL[i], channel: channel.unwrap_or(ANY_CHANNEL) });
    }
    for ((m, before), after) in mine.iter().zip(&by_value).zip(&by_value_edit) {
        if let (Some(b), Some(a)) = (before, after) {
            if b != a {
                out.push(Intent::MidiSetByValue(m.target.clone(), *a));
            }
        }
    }
    if extra.default_light != default_shown {
        if let Some(d) = extra.default_light {
            out.push(Intent::MidiSetDefaultLight(Some(Light { on: d.on, off: d.off })));
        }
    }
    for ((m, before), after) in mine.iter().zip(&presses).zip(&extra.presses) {
        if let (Some(b), Some(a)) = (before, after) {
            if b != a {
                out.push(Intent::MidiSetPress(m.target.clone(), map_press(*a)));
            }
        }
    }
    if extra.apply_default_to_all {
        out.push(Intent::MidiResetLights);
    }
    for ((m, before), after) in mine.iter().zip(&shown).zip(&extra.lights) {
        if let (Some(_), Some(a)) = (before, after) {
            if before != after {
                out.push(Intent::MidiSetLight(m.target.clone(), Some(Light { on: a.on, off: a.off })));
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
        Some(PillAction::ControllerDisplays) => Intent::ControllerDisplays,
        None => return,
    };
    out.push(intent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_warns_about_shared_messages_both_ways_and_keeps_channel_1_free_from_v1_3_46() {
        let mut map = MidiMap::default();
        let cc20 = Control::Cc { channel: 0, cc: 20 };
        map.assign(cc20, Target::TonexTuner);
        // Any channel over an exact-channel mapping, and the other way round: both warn.
        let n = manual_notes(&map, &Target::TonexBypass, cc20.with_channel(ANY_CHANNEL), Press::Any, PedalFw::CURRENT);
        assert_eq!(n.also_runs, vec![Target::TonexTuner.label()]);
        map.assign(Control::Note { channel: ANY_CHANNEL, note: 60 }, Target::TonexTrails);
        let n = manual_notes(&map, &Target::TonexBypass, Control::Note { channel: 4, note: 60 }, Press::Any, PedalFw::CURRENT);
        assert_eq!(n.also_runs, vec![Target::TonexTrails.label()]);
        assert!(manual_notes(&map, &Target::TonexTuner, cc20, Press::Any, PedalFw::CURRENT).also_runs.is_empty(), "its own mapping isn't 'also'");
        // From v1.3.46, channel 1's CC 14–36 and PC 0–15 are the user's: no warning, stored on the pedal.
        assert_eq!(manual_notes(&map, &Target::TonexBypass, Control::Pc { channel: 0, program: 0 }, Press::Any, PedalFw::CURRENT).warning, None);
        let old = manual_notes(&map, &Target::TonexBypass, Control::Pc { channel: 0, program: 0 }, Press::Any, PedalFw(Some((1, 3, 40))));
        assert!(old.warning.is_some_and(|w| w.contains("older than v1.3.46")));
        // The suggestion starts on channel 1 now (channel 2 for older firmware) and skips a CC in use.
        let d = manual_dialog_for(Target::TonexSave, &map, PedalFw::CURRENT).dialog.value;
        assert_eq!((d.channel, d.number), (Some(0), 21));
        assert_eq!(manual_dialog_for(Target::TonexSave, &map, PedalFw(Some((1, 3, 40)))).dialog.value.channel, Some(1));
    }

    #[test]
    fn an_mmc_button_is_named_offered_by_hand_and_app_only_on_older_firmware() {
        let play = Control::Mmc { cmd: 0x02 };
        assert_eq!(describe(play), "MMC Play");
        assert_eq!(short(Control::Mmc { cmd: 0x04 }), "MMC Fast Forward");
        // Buttons can be assigned to an MMC command by hand; a knob or Audio Freeze (held) can't.
        assert!(manual_kinds(&Target::TonexPreset { slot: 0 }).contains(&MidiKind::Mmc));
        assert!(!manual_kinds(&Target::TonexParam { cc: 18 }).contains(&MidiKind::Mmc));
        assert!(!manual_kinds(&Target::TonexFreezeTrigger).contains(&MidiKind::Mmc));
        let v = manual_of(play, false, Press::Any);
        assert_eq!((v.kind, v.number, v.channel), (MidiKind::Mmc, 0x02, None));
        assert_eq!(control_of_manual(&v), play, "the dialog round-trips it");
        // The pedal runs it by itself from v1.3.47; before, it says so.
        let map = MidiMap::default();
        assert_eq!(manual_notes(&map, &Target::TonexBypass, play, Press::Any, PedalFw::CURRENT).warning, None);
        let old = manual_notes(&map, &Target::TonexBypass, play, Press::Any, PedalFw(Some((1, 3, 46))));
        assert!(old.warning.is_some_and(|w| w.contains("older than v1.3.47") && w.contains("only while")));
    }

    #[test]
    fn tap_and_hold_show_in_the_dialog_and_badges() {
        let stomp = Control::Cc { channel: 0, cc: 80 };
        let mut r = Router::new(MidiMap::default());
        r.assign(stomp, Target::TonexTapTempo, false, Press::Tap);
        r.assign(stomp, Target::TonexTuner, false, Press::Hold);
        let a = manual_dialog_for(Target::TonexTuner, r.map(), PedalFw::CURRENT);
        assert_eq!(a.dialog.value.press, openrig_core::Press::Hold, "the dialog opens on the mapping's hold");
        assert_eq!(map_press(core_press(Press::Tap)), Press::Tap);
        let ctx = egui::Context::default();
        let info = info(&ctx, &Target::TonexTuner, Some(&r));
        assert_eq!(info.midi.as_deref(), Some("CC 80 hold"));
        assert!(info.press_modes, "a button offers Learn MIDI for Hold");
        assert!(!super::info(&ctx, &Target::TonexParam { cc: 18 }, Some(&r)).press_modes, "a knob doesn't");
        let notes = manual_notes(r.map(), &Target::TonexSave, stomp, Press::Any, PedalFw::CURRENT);
        assert_eq!(notes.also_runs, vec!["ToneX tap tempo tap".to_string(), "ToneX tuner on/off hold".to_string()], "an on-press mapping runs with both halves");
        let notes = manual_notes(r.map(), &Target::TonexTuner, stomp, Press::Hold, PedalFw::CURRENT);
        assert!(notes.also_runs.is_empty(), "the tap half never runs with the hold: {:?}", notes.also_runs);
    }
}
