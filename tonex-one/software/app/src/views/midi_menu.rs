//! Right-click "Learn MIDI" menus, shared by every control that can be mapped.

use crate::intent::Intent;
use crate::theme;
use eframe::egui::{self, RichText};
use pod_midi::map::{Control, Target};
use pod_midi::router::Router;

/// What the views need to know about MIDI: the router, if a controller is connected.
pub type Midi<'a> = Option<&'a Router>;

/// Adds the MIDI context menu to `resp` for `target`.
pub fn attach(resp: &egui::Response, target: Target, midi: Midi, out: &mut Vec<Intent>) {
    attach_with(resp, target, midi, out, |_, _| {});
}

/// [`attach`] with more items above the Keyboard & MIDI ones (e.g. the expression pedal on knobs).
pub fn attach_with(resp: &egui::Response, target: Target, midi: Midi, out: &mut Vec<Intent>, extra: impl FnOnce(&mut egui::Ui, &mut Vec<Intent>)) {
    resp.context_menu(|ui| {
        extra(ui, out);
        if target.is_key_mappable() {
            let bound_key = crate::key_map::label_for(&resp.ctx, &target);
            if let Some(ref k) = bound_key {
                ui.label(RichText::new(format!("Key: [{k}]")).color(theme::OK));
            }
            if ui
                .button("Map Keyboard Key…")
                .on_hover_text("Then press any key on your keyboard (e.g. A, 1, Space, F1) to trigger this")
                .clicked()
            {
                out.push(Intent::KeyLearn(target.clone()));
                ui.close_menu();
            }
            if bound_key.is_some() && ui.button("Clear Keyboard Key").clicked() {
                out.push(Intent::KeyForget(target.clone()));
                ui.close_menu();
            }
            ui.separator();
        }
        let Some(router) = midi else {
            ui.label(RichText::new("No MIDI controller connected").color(theme::MUTED));
            return;
        };
        if let Some(control) = router.map().control_of(&target) {
            ui.label(RichText::new(format!("MIDI: {}", describe(control))).color(theme::MUTED));
        }
        if ui.button("Learn MIDI…").on_hover_text("Then touch a pad, knob or fader on the controller").clicked() {
            out.push(Intent::MidiLearn(target.clone()));
            ui.close_menu();
        }
        if router.map().control_of(&target).is_some() && ui.button("Forget MIDI").clicked() {
            out.push(Intent::MidiForget(target));
            ui.close_menu();
        }
    });
}

pub fn describe(control: Control) -> String {
    match control {
        Control::Note { channel, note } => format!("pad {note} (ch {})", channel + 1),
        Control::Cc { channel, cc } => format!("control {cc} (ch {})", channel + 1),
    }
}
