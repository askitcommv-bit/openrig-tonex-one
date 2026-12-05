//! Pedal knob assignments on block settings (Firmware v1.2.10+): the right-click "Pedal knob" menu
//! on every block setting, the badge on an assigned setting, and the "Pedal knobs" toolbar drawer
//! (Factory / Global / Custom per preset).
//!
//! The active preset's knob map is published into the egui context once per frame (like the key
//! map), so the block setting sliders don't each need it passed in.

use super::tonex::block_meta;
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{KnobMode, TonexIntent, TonexManager};
use eframe::egui::{self, RichText};
use pod_midi::tonex::{fx_effective_block, TonexKnobMap, TonexKnobTarget, FX_EQ, FX_NUM_BLOCKS, KNOB_BUILTIN_JOBS, KNOB_LAYER_NAMES, KNOB_NAMES};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
struct Published {
    /// The map the pedal uses for the active preset.
    map: TonexKnobMap,
    mode: KnobMode,
    global_users: usize,
    models: [u8; FX_NUM_BLOCKS],
}

fn published_id() -> egui::Id {
    egui::Id::new("tonex_knob_map")
}

fn names_id() -> egui::Id {
    egui::Id::new("tonex_knob_setting_names")
}

/// Publishes the active preset's knob map for this frame.
pub fn publish(ctx: &egui::Context, tonex: &TonexManager) {
    let mut models = [0u8; FX_NUM_BLOCKS];
    for (m, fb) in models.iter_mut().zip(tonex.fx.iter()) {
        *m = fb.model;
    }
    let p = Arc::new(Published {
        map: tonex.effective_knobs(),
        mode: tonex.knob_mode,
        global_users: tonex.global_knob_users(),
        models,
    });
    ctx.data_mut(|d| d.insert_temp(published_id(), p));
}

fn current(ctx: &egui::Context) -> Option<Arc<Published>> {
    ctx.data(|d| d.get_temp::<Arc<Published>>(published_id()))
}

/// Remembers how a setting is labelled on its slider, to name it elsewhere ("replaces …", the card).
fn note_name(ctx: &egui::Context, t: TonexKnobTarget, label: &str) {
    let known = ctx.data(|d| {
        d.get_temp::<Arc<HashMap<(u8, u8), String>>>(names_id())
            .is_some_and(|m| m.get(&(t.block, t.pidx)).is_some_and(|l| l == label))
    });
    if !known {
        ctx.data_mut(|d| {
            let mut m = d.get_temp::<Arc<HashMap<(u8, u8), String>>>(names_id()).map(|a| (*a).clone()).unwrap_or_default();
            m.insert((t.block, t.pidx), label.to_string());
            d.insert_temp(names_id(), Arc::new(m));
        });
    }
}

/// The slider label of block `block` setting `pidx`, once a card has shown it.
pub fn setting_name(ctx: &egui::Context, block: usize, pidx: usize) -> Option<String> {
    ctx.data(|d| d.get_temp::<Arc<HashMap<(u8, u8), String>>>(names_id())).and_then(|m| m.get(&(block as u8, pidx as u8)).cloned())
}

/// Remembers the label of a setting shown by a slider other than [`attach`]'s (e.g. the built-in
/// Gain / Bass / Mid / Treble CC sliders).
pub fn remember_setting_name(ctx: &egui::Context, block: usize, pidx: usize, label: &str) {
    note_name(ctx, TonexKnobTarget { block: block as u8, pidx: pidx as u8 }, label);
}

/// "Delay · Mix": the block's name and the setting's slider label (if it has been shown).
fn target_name(ctx: &egui::Context, p: &Published, t: TonexKnobTarget) -> String {
    let blk = t.block as usize;
    let block = if blk < FX_NUM_BLOCKS { block_meta(fx_effective_block(blk, p.models[blk])).1 } else { "?" };
    let setting = ctx
        .data(|d| d.get_temp::<Arc<HashMap<(u8, u8), String>>>(names_id()))
        .and_then(|m| m.get(&(t.block, t.pidx)).cloned())
        .unwrap_or_else(|| format!("setting {}", t.pidx + 1));
    format!("{block} · {setting}")
}

/// What `layer`/`knob` does now: the assigned setting's name, or its built-in job.
fn knob_job(ctx: &egui::Context, p: &Published, layer: usize, knob: usize) -> String {
    match p.map.layers[layer][knob] {
        Some(t) => target_name(ctx, p, t),
        None => builtin_job(p, layer, knob),
    }
}

/// A knob's built-in job in this preset: on a multi-band EQ (3-band parametric, 10-band graphic /
/// parametric) the Main-layer Bass / Mid / Treble drive the EQ's bands (Firmware v1.3.7+).
fn builtin_job(p: &Published, layer: usize, knob: usize) -> String {
    let sub = pod_midi::tonex::fx_sub_model(FX_EQ, p.models[FX_EQ]);
    if layer == 0 && (4..=6).contains(&sub) {
        let part = ["low", "mid", "high"][knob.min(2)];
        return if sub == 4 { format!("EQ {part} band gain") } else { format!("EQ {part} bands") };
    }
    KNOB_BUILTIN_JOBS[layer][knob].to_string()
}

fn knob_label(layer: usize, knob: usize) -> String {
    format!("{} {}", KNOB_LAYER_NAMES[layer], KNOB_NAMES[knob])
}

/// Badge after the slider of block `block` setting `pidx` when a pedal knob controls it, and the
/// right-click "Pedal knob" menu on `resp`.
pub fn attach(ui: &mut egui::Ui, resp: &egui::Response, block: usize, pidx: usize, label: &str, out: &mut Vec<Intent>) {
    let Some(p) = current(ui.ctx()) else { return };
    let t = TonexKnobTarget { block: block as u8, pidx: pidx as u8 };
    note_name(ui.ctx(), t, label);

    if let Some((l, k)) = p.map.knob_of(t) {
        ui.label(RichText::new(format!("{}·{}", KNOB_LAYER_NAMES[l], KNOB_NAMES[k])).size(10.5).strong().color(theme::CYAN))
            .on_hover_text(format!(
                "On the pedal, the {} knob controls this setting in this preset (instead of {}).",
                knob_label(l, k),
                builtin_job(&p, l, k)
            ));
    }

    resp.context_menu(|ui| {
        ui.set_min_width(300.0);
        let (head, note) = match p.mode {
            KnobMode::Factory => ("Pedal knob", "This preset uses Factory knobs; assigning switches it to Custom knobs."),
            KnobMode::Custom => ("Pedal knob (this preset's Custom knobs)", "The knob controls this setting instead of its usual job."),
            KnobMode::Global => ("Pedal knob (Global knobs)", "Changes the Global knobs, used by every preset set to Global."),
        };
        ui.label(RichText::new(head).strong());
        ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        if p.mode == KnobMode::Global {
            ui.label(RichText::new(format!("{} preset(s) in this setlist use Global knobs.", p.global_users)).size(11.0).color(theme::MUTED));
        }
        for layer in 0..2 {
            ui.separator();
            let head = if layer == 0 { "Main layer".to_string() } else { "ALT layer (after pressing ALT)".to_string() };
            ui.label(RichText::new(head).size(11.0).color(theme::MUTED));
            for knob in 0..3 {
                let here = p.map.layers[layer][knob] == Some(t);
                let text = if here {
                    format!("{} knob: controls this", KNOB_NAMES[knob])
                } else {
                    format!("{} knob: replaces {}", KNOB_NAMES[knob], knob_job(ui.ctx(), &p, layer, knob))
                };
                if ui.selectable_label(here, text).clicked() {
                    if !here {
                        out.push(Intent::Tonex(TonexIntent::SetKnob { layer, knob, target: Some(t) }));
                    }
                    ui.close_menu();
                }
            }
        }
        if let Some((l, k)) = p.map.knob_of(t) {
            ui.separator();
            if ui.button(format!("Remove from {} knob (back to {})", knob_label(l, k), builtin_job(&p, l, k))).clicked() {
                out.push(Intent::Tonex(TonexIntent::SetKnob { layer: l, knob: k, target: None }));
                ui.close_menu();
            }
        }
    });
}

/// Toolbar button that opens the Pedal knobs drawer (next to Footswitch).
pub fn toolbar_button(ui: &mut egui::Ui, tonex: &mut TonexManager) {
    let arrow = if tonex.show_knob_drawer { "▴" } else { "▾" };
    let hover = "What the pedal's Bass / Mid / Treble knobs control in this preset, on the Main and ALT layers";
    let unsaved = super::unsaved::knobs_changed(ui.ctx());
    let label = if unsaved {
        RichText::new(format!("Pedal knobs: {} * {arrow}", tonex.knob_mode.label())).color(openrig_core::rig::unsaved::UNSAVED)
    } else {
        RichText::new(format!("Pedal knobs: {} {arrow}", tonex.knob_mode.label()))
    };
    if ui
        .selectable_label(tonex.show_knob_drawer, label)
        .on_hover_text(if unsaved { format!("{hover}

Unsaved: knob assignments") } else { hover.to_string() })
        .clicked()
    {
        tonex.show_knob_drawer = !tonex.show_knob_drawer;
        if tonex.show_knob_drawer {
            tonex.show_hardware_drawer = false;
        }
    }
}

/// The Pedal knobs drawer: the preset's knob mode and what each of the six knobs does.
pub fn drawer(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(p) = current(ui.ctx()) else { return };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Pedal knobs (this preset):").size(12.0).color(theme::MUTED));
        let mut mode = tonex.knob_mode;
        ui.selectable_value(&mut mode, KnobMode::Factory, "Factory")
            .on_hover_text("Usual jobs: Bass / Mid / Treble, and on ALT: Gate / Delay mix / Reverb mix");
        ui.selectable_value(&mut mode, KnobMode::Global, "Global")
            .on_hover_text(format!("The same knobs for every preset set to Global ({} in this setlist)", p.global_users));
        ui.selectable_value(&mut mode, KnobMode::Custom, "Custom")
            .on_hover_text("Knobs of this preset only");
        if mode != tonex.knob_mode {
            out.push(Intent::Tonex(TonexIntent::SetKnobMode(mode)));
        }
    });
    let hint = match tonex.knob_mode {
        KnobMode::Factory => "Right-click any block setting → Pedal knob to put it on a knob (the preset switches to Custom).",
        KnobMode::Global => "Right-click any block setting → Pedal knob. Changes apply to every preset set to Global.",
        KnobMode::Custom => "Right-click any block setting → Pedal knob. Volume always stays Volume (Main) and Amp gain (ALT).",
    };
    ui.label(RichText::new(hint).size(11.0).color(theme::MUTED));
    ui.add_space(4.0);
    egui::Grid::new("tonex_knob_drawer").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
        for knob in 0..3 {
            for layer in 0..2 {
                ui.label(RichText::new(knob_label(layer, knob)).size(11.5).color(theme::MUTED));
                match p.map.layers[layer][knob] {
                    Some(t) => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(target_name(ui.ctx(), &p, t)).size(11.5).strong().color(theme::CYAN));
                            if ui.small_button("×").on_hover_text(format!("Back to {}", builtin_job(&p, layer, knob))).clicked() {
                                out.push(Intent::Tonex(TonexIntent::SetKnob { layer, knob, target: None }));
                            }
                        });
                    }
                    None => {
                        ui.label(RichText::new(builtin_job(&p, layer, knob)).size(11.5).color(theme::TEXT));
                    }
                }
            }
            ui.end_row();
        }
    });
}
