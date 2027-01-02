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
use pod_midi::tonex::{
    fx_effective_block, knob_ext_label, TonexKnobMap, TonexKnobTarget,
    FX_ACOUSTIC, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_DYNEQ, FX_EQ, FX_FILTER,
    FXFLT_RINGMOD, FX_DRIVE2, FX_FEEDBACK, FX_FREEZE, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1, FX_NAM2,
    FX_NUM_BLOCKS, FX_PITCH, FX_REVERB, KNOB_BLK_EXT, KNOB_EXT_COUNT, KNOB_EXT_VOLUME,
    KNOB_LAYER_NAMES, KNOB_NAMES,
};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
struct Published {
    /// The map the pedal uses for the active preset.
    map: TonexKnobMap,
    mode: KnobMode,
    global_users: usize,
    models: [u8; FX_NUM_BLOCKS],
    /// Firmware v1.3.10+ drives a reassigned Main knob. Unknown (no pedal yet) stays open.
    main_knob: bool,
    /// Full-size TONEX Pedal (connected or last-connected while offline).
    is_pedal: bool,
    /// Full-size TONEX Pedal whose rear EXT CONTROL jack is configured as an Expression Pedal
    /// (not as Single/Dual External Footswitches).
    ext_ctrl_is_exp: bool,
    /// True only when no pedal has been seen yet in this session (fresh offline state).
    board_unknown: bool,
    /// Firmware v1.4.32+ supports reassignable EXT CONTROL (`0x6B 0x0B`). Unknown stays open.
    ext_ctrl_supported: bool,
    fw_label: String,
    fw_ver: Option<(u8, u8, u8)>,
}

const EXT_CTRL_BUILTIN: &str = "Output · Master Volume";

fn show_ext_ctrl(p: &Published) -> bool {
    p.ext_ctrl_is_exp || ((p.is_pedal || p.board_unknown) && p.map.ext_ctrl.is_some())
}

pub(super) fn ext_ctrl_hint(fw_label: &str) -> String {
    format!(
        "EXT CONTROL assignment needs firmware v1.4.32 or newer. This pedal is on {fw_label}, so update firmware to reassign it."
    )
}

/// First firmware that applies Main / ALT Main assignments on the pedal.
const MAIN_KNOB_FW: (u8, u8, u8) = (1, 3, 10);

fn main_knob_supported(fw: Option<(u8, u8, u8)>) -> bool {
    match fw {
        Some((2, _, _)) => false,
        Some(v) => v >= MAIN_KNOB_FW,
        None => true,
    }
}

fn main_knob_hint(fw_label: &str) -> String {
    format!(
        "Main knob and ALT Main need firmware v1.3.10 or newer. This pedal is on {fw_label}, so those two stay Volume and Amp gain until you update (Firmware menu)."
    )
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
    if let Some(prev) = current(ctx) {
        if prev.models != models {
            ctx.data_mut(|d| {
                if let Some(existing) = d.get_temp::<Arc<HashMap<(u8, u8), String>>>(names_id()) {
                    let mut m = (*existing).clone();
                    let before = m.len();
                    m.retain(|&(blk, _), _| {
                        let b = blk as usize;
                        b >= FX_NUM_BLOCKS || prev.models[b] == models[b]
                    });
                    if m.len() != before {
                        d.insert_temp(names_id(), Arc::new(m));
                    }
                }
            });
        }
    }
    let p = Arc::new(Published {
        map: tonex.effective_knobs(),
        mode: tonex.knob_mode,
        global_users: tonex.global_knob_users(),
        models,
        main_knob: main_knob_supported(tonex.fw_ver),
        is_pedal: tonex.has_ext_ctrl_jack(),
        ext_ctrl_is_exp: tonex.has_ext_ctrl_jack() && tonex.fs_opts_cfg.ext_switch_count() == 0,
        board_unknown: tonex.board.is_none() && tonex.last_board.is_none(),
        ext_ctrl_supported: tonex.supports_ext_ctrl(),
        fw_label: tonex.fw_version_label().unwrap_or_else(|| "an older version".into()),
        fw_ver: tonex.fw_ver,
    });
    ctx.data_mut(|d| d.insert_temp(published_id(), p));
}

/// True when the active hardware published for this frame is a TONEX Pedal whose rear EXT CONTROL
/// jack is configured as an Expression Pedal (not External Footswitch).
pub fn has_exp_pedal(ctx: &egui::Context) -> bool {
    current(ctx).is_some_and(|p| p.ext_ctrl_is_exp)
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

/// The model byte `block` plays, `None` before the first frame.
pub fn block_model(ctx: &egui::Context, block: usize) -> Option<u8> {
    current(ctx)?.models.get(block).copied()
}

/// Remembers the label of a setting shown by a slider other than [`attach`]'s (e.g. the built-in
/// Gain / Bass / Mid / Treble CC sliders).
pub fn remember_setting_name(ctx: &egui::Context, block: usize, pidx: usize, label: &str) {
    note_name(ctx, TonexKnobTarget { block: block as u8, pidx: pidx as u8 }, label);
}

/// "Delay · Mix": the block's name and the setting's slider label (if it has been shown).
fn target_name(ctx: &egui::Context, p: &Published, t: TonexKnobTarget) -> String {
    if t.block == KNOB_BLK_EXT {
        return knob_ext_label(t.pidx).to_string();
    }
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

/// Display order in menus and the Pedal knobs drawer: big Main knob first, then Bass / Mid / Treble.
pub(super) const UI_KNOB_ORDER: [usize; 4] = [3, 0, 1, 2];

/// A knob's built-in job in this preset: on a multi-band EQ (3-band parametric, 10-band graphic /
/// parametric) the Main-layer Bass / Mid / Treble drive the EQ's bands (Firmware v1.3.7+).
fn builtin_job(p: &Published, layer: usize, knob: usize) -> String {
    let sub = pod_midi::tonex::fx_sub_model(FX_EQ, p.models[FX_EQ]);
    if layer == 0 && knob < 3 && (4..=6).contains(&sub) {
        let part = ["low", "mid", "high"][knob];
        return if sub == 4 { format!("EQ {part} band gain") } else { format!("EQ {part} bands") };
    }
    pod_midi::tonex::knob_builtin_job(layer, knob, p.fw_ver).to_string()
}

pub(super) fn knob_label(layer: usize, knob: usize) -> String {
    if layer == 0 && knob == 3 {
        "Main knob".to_string()
    } else {
        format!("{} {}", KNOB_LAYER_NAMES[layer], KNOB_NAMES[knob])
    }
}

fn knob_badge(layer: usize, knob: usize) -> String {
    if layer == 0 && knob == 3 {
        "Main".to_string()
    } else {
        format!("{}·{}", KNOB_LAYER_NAMES[layer], KNOB_NAMES[knob])
    }
}

/// Cyan badge after a slider when a pedal knob or EXT CONTROL controls that setting.
pub fn badge(ui: &mut egui::Ui, block: usize, pidx: usize, label: &str) {
    let Some(p) = current(ui.ctx()) else { return };
    let t = TonexKnobTarget { block: block as u8, pidx: pidx as u8 };
    note_name(ui.ctx(), t, label);
    if let Some((l, k)) = p.map.knob_of(t) {
        let on_pedal = if l == 0 && k == 3 {
            "the Main knob".to_string()
        } else {
            format!("the {} knob", knob_label(l, k))
        };
        ui.label(RichText::new(knob_badge(l, k)).size(10.5).strong().color(theme::CYAN))
            .on_hover_text(format!(
                "On the pedal, {on_pedal} controls this setting in this preset (instead of {}).",
                builtin_job(&p, l, k)
            ));
    }
    if show_ext_ctrl(&p) {
        let master_vol = TonexKnobTarget { block: KNOB_BLK_EXT, pidx: KNOB_EXT_VOLUME };
        if p.map.is_ext_ctrl(t) {
            ui.label(RichText::new("EXT").size(10.5).strong().color(theme::CYAN))
                .on_hover_text(format!(
                    "On the TONEX Pedal, EXT CONTROL (expression pedal) controls this setting in this preset (instead of {EXT_CTRL_BUILTIN})."
                ));
        } else if p.ext_ctrl_is_exp && p.map.ext_ctrl.is_none() && t == master_vol {
            ui.label(RichText::new("EXT").size(10.5).strong().color(theme::CYAN))
                .on_hover_text(format!(
                    "On the TONEX Pedal, EXT CONTROL (expression pedal) controls {EXT_CTRL_BUILTIN} by default."
                ));
        }
    }
}

/// Pedal knob section for an open context menu (e.g. above Keyboard / MIDI). Scrolls when the
/// OpenRig window is too short — egui menus live inside the window and cannot spill outside it.
pub fn menu_section(ui: &mut egui::Ui, block: usize, pidx: usize, label: &str, out: &mut Vec<Intent>) {
    let Some(p) = current(ui.ctx()) else { return };
    let t = TonexKnobTarget { block: block as u8, pidx: pidx as u8 };
    note_name(ui.ctx(), t, label);

    let max_h = (ui.ctx().screen_rect().height() * 0.55).clamp(180.0, 420.0);
    egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
        ui.set_min_width(300.0);
        let (head, note) = match p.mode {
            KnobMode::Factory => ("Pedal knob", "This preset uses Factory knobs; assigning switches it to Custom knobs."),
            KnobMode::Custom => ("Pedal knob (this preset's Custom knobs)", "The knob controls this setting instead of its usual job."),
            KnobMode::Global => ("Pedal knob (Global knobs)", "Changes the Global knobs, used by every preset set to Global."),
        };
        ui.label(RichText::new(head).strong());
        ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        if !p.main_knob {
            ui.label(RichText::new(main_knob_hint(&p.fw_label)).size(11.0).color(theme::WARN));
        }
        if p.mode == KnobMode::Global {
            ui.label(RichText::new(format!("{} preset(s) in this setlist use Global knobs.", p.global_users)).size(11.0).color(theme::MUTED));
        }
        for layer in 0..2 {
            ui.separator();
            let head = if layer == 0 { "Main layer".to_string() } else { "ALT layer (after pressing ALT)".to_string() };
            ui.label(RichText::new(head).size(11.0).color(theme::MUTED));
            for &knob in &UI_KNOB_ORDER {
                let here = p.map.layers[layer][knob] == Some(t);
                let text = if here {
                    format!("{} knob: controls this", KNOB_NAMES[knob])
                } else {
                    format!("{} knob: replaces {}", KNOB_NAMES[knob], knob_job(ui.ctx(), &p, layer, knob))
                };
                let offered = p.main_knob || knob != 3;
                let row = ui.add_enabled(offered, egui::SelectableLabel::new(here, text));
                if !offered {
                    row.on_disabled_hover_text(main_knob_hint(&p.fw_label));
                } else if row.clicked() {
                    if !here {
                        out.push(Intent::Tonex(TonexIntent::SetKnob { layer, knob, target: Some(t) }));
                    }
                    ui.close_menu();
                }
            }
        }
        if let Some((l, k)) = p.map.knob_of(t) {
            ui.separator();
            let remove_lbl = if l == 0 && k == 3 {
                format!("Remove from Main knob (back to {})", builtin_job(&p, l, k))
            } else {
                format!("Remove from {} knob (back to {})", knob_label(l, k), builtin_job(&p, l, k))
            };
            if ui.button(remove_lbl).clicked() {
                out.push(Intent::Tonex(TonexIntent::SetKnob { layer: l, knob: k, target: None }));
                ui.close_menu();
            }
        }
        if show_ext_ctrl(&p) {
            ui.separator();
            ui.label(RichText::new("EXT CONTROL (Expression Pedal)").size(11.0).color(theme::MUTED));
            if p.is_pedal && !p.ext_ctrl_is_exp {
                ui.label(
                    RichText::new("Rear jack is currently set to External Footswitch (Footswitch settings).")
                        .size(10.5)
                        .color(theme::MUTED),
                );
            }
            let here = p.map.is_ext_ctrl(t);
            let cur_job = match p.map.ext_ctrl {
                Some(cur) => target_name(ui.ctx(), &p, cur),
                None => EXT_CTRL_BUILTIN.to_string(),
            };
            let text = if here {
                "EXT CONTROL: controls this".to_string()
            } else {
                format!("EXT CONTROL: replaces {cur_job}")
            };
            let row = ui.add_enabled(p.ext_ctrl_supported, egui::SelectableLabel::new(here, text));
            if !p.ext_ctrl_supported {
                row.on_disabled_hover_text(ext_ctrl_hint(&p.fw_label));
            } else if row.clicked() {
                if !here {
                    out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: Some(t) }));
                }
                ui.close_menu();
            }
            if here {
                let clear_btn = ui.add_enabled(
                    p.ext_ctrl_supported,
                    egui::Button::new(format!("Remove from EXT CONTROL (back to {EXT_CTRL_BUILTIN})")),
                );
                if !p.ext_ctrl_supported {
                    clear_btn.on_disabled_hover_text(ext_ctrl_hint(&p.fw_label));
                } else if clear_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: None }));
                    ui.close_menu();
                }
            }
        }
    });
}

/// Badge after the slider of block `block` setting `pidx`, plus its own right-click Pedal knob menu.
pub fn attach(ui: &mut egui::Ui, resp: &egui::Response, block: usize, pidx: usize, label: &str, out: &mut Vec<Intent>) {
    badge(ui, block, pidx, label);
    resp.context_menu(|ui| menu_section(ui, block, pidx, label, out));
}

/// Toolbar button that opens the Pedal knobs drawer (next to Footswitch).
pub fn toolbar_button(ui: &mut egui::Ui, tonex: &mut TonexManager) {
    let arrow = if tonex.show_knob_drawer { "▴" } else { "▾" };
    let hover = "What the pedal's Main / Bass / Mid / Treble knobs control in this preset, on the Main and ALT layers";
    let unsaved = super::unsaved::knobs_changed(ui.ctx());
    let mode_txt = if tonex.knob_pickup {
        format!("{} · Pickup", tonex.knob_mode.label())
    } else {
        tonex.knob_mode.label().to_string()
    };
    let label = if unsaved {
        RichText::new(format!("Pedal knobs: {mode_txt} * {arrow}")).color(openrig_core::rig::unsaved::UNSAVED)
    } else {
        RichText::new(format!("Pedal knobs: {mode_txt} {arrow}"))
    };
    if openrig_core::widgets::choice_chip(
        ui,
        tonex.show_knob_drawer,
        label,
        ui.visuals().selection.bg_fill,
    )
    .on_hover_text(if unsaved {
        format!("{hover}\n\nUnsaved: knob assignments")
    } else {
        hover.to_string()
    })
    .clicked()
    {
        tonex.show_knob_drawer = !tonex.show_knob_drawer;
        if tonex.show_knob_drawer {
            tonex.show_hardware_drawer = false;
            tonex.show_looper_drawer = false;
        }
    }
}

/// Default parameter labels for a block when its card hasn't been visited yet in this session.
pub(super) fn default_param_labels_for(eff_blk: usize, sub: u8) -> [&'static str; 4] {
    use pod_midi::tonex::{
        DELAY_TWIN, FXDRV2_BITCRUSH, FXDRV2_SAG, FXDRV2_TAPE, FXEXT_AW_CYBERCITY, FXEXT_AW_GALACTIC,
        FXEXT_DOUBLER, FXEXT_FB_LOOPER, FXEXT_LOFI_DELAY, FXEXT_LOFI_REVERB, FXEXT_RESONATOR,
        FXFRZ_AUTO_SWELL, FXFRZ_GRABBER, FXMOD2_SLICER, FXMOD_CLASSIC_STEREO,
        FXMOD_MODERN_STEREO, FXMOD_STEREO_EXPANDER,
    };
    match (eff_blk, sub) {
        (FX_GATE, pod_midi::tonex::FXGATE_SOFT) => ["Threshold", "Decay", "Softness", "Floor"],
        (FX_FILTER, FXFLT_RINGMOD) => ["Frequency", "Unused", "Level", "Mix"],
        (FX_DELAY, 4 | 6 | DELAY_TWIN) => ["Time", "Feedback", "Mix", "Mod Depth"],
        (FX_MOD, FXMOD_MODERN_STEREO) => ["Width", "Depth", "Low Cut", "High Cut"],
        (FX_MOD, FXMOD_CLASSIC_STEREO) => ["Width", "Phase Rev", "Delayed Lvl", "Direct Lvl"],
        (FX_MOD, FXMOD_STEREO_EXPANDER) => ["Width", "Unused", "Unused", "Unused"],
        (FX_MOD2, FXMOD2_SLICER) => ["Rate", "Depth", "Mix", "Pattern"],
        (FX_DRIVE2, FXDRV2_BITCRUSH) => ["Bit Depth", "Sample Rate", "Mix", "Filter"],
        (FX_DRIVE2, FXDRV2_TAPE) => ["Drive", "Wow & Flutter", "Head Tone", "Mix"],
        (FX_DRIVE2, FXDRV2_SAG) => ["Trigger", "Sag", "Recovery", "Mix"],
        (FX_FREEZE, FXFRZ_AUTO_SWELL) => ["Sensitivity", "Attack", "Tone", "Mix"],
        (FX_FREEZE, FXFRZ_GRABBER) => ["Length", "Clock / Pitch", "Scrub / Slip", "Mix"],
        (FX_DYNEQ, FXEXT_AW_GALACTIC) => ["Replace", "Brightness", "Detune", "Mix"],
        (FX_DYNEQ, FXEXT_AW_CYBERCITY) => ["Regen", "Tone", "Atmosphere", "Mix"],
        (FX_DYNEQ, FXEXT_LOFI_DELAY) => ["Time", "Feedback", "Glitch Mode", "Mix"],
        (FX_DYNEQ, FXEXT_LOFI_REVERB) => ["Decay", "Warp", "Crush", "Mix"],
        (FX_DYNEQ, FXEXT_RESONATOR) => ["Decay", "Root Note", "Damping", "Mix"],
        (FX_DYNEQ, FXEXT_FB_LOOPER) => ["Feedback", "Loop Time", "Filter / Drive", "Mix"],
        (FX_DYNEQ, FXEXT_DOUBLER) => ["Spread", "Doubled Lvl", "Detector", "Unused"],
        _ => default_param_labels(eff_blk),
    }
}

fn default_param_labels(eff_blk: usize) -> [&'static str; 4] {
    match eff_blk {
        FX_GATE => ["Threshold", "Release / Ratio", "Hold / Knee", "Floor / Release"],
        FX_COMP => ["Sustain / Thresh", "Attack / Ratio", "Level / Release", "Mix / Tone"],
        FX_DRIVE => ["Drive", "Tone", "Level", "Mix / Low"],
        FX_NAM1 | FX_NAM2 => ["Gain / Input", "Bass / Trim", "Mid / Tone", "Level / Align"],
        FX_EQ => ["Bass", "Mid", "Treble", "Presence"],
        FX_MOD => ["Rate", "Depth", "Mix", "Feedback"],
        FX_MOD2 => ["Rate", "Depth", "Mix", "Resonance / Tone"],
        FX_DELAY => ["Time", "Feedback", "Mix", "Tone"],
        FX_REVERB => ["Decay", "Damping", "Mix", "Pre-Delay / Width"],
        FX_PITCH => ["Shift / Key", "Mix / Scale", "Tone / Interval", "Track / Mix"],
        FX_FILTER => ["Sensitivity / Freq", "Resonance", "Range / Mix", "Speed / Mode"],
        FX_CAB1 | FX_CAB2 => ["Low Cut", "High Cut", "Cab Level", "Align Delay"],
        FX_ACOUSTIC => ["Body", "Top", "Mix", "Shimmer / Tone"],
        FX_FREEZE => ["Level", "Attack", "Release", "Tone"],
        FX_DRIVE2 => ["Gain / Fuzz", "Treble / Bias", "Volume", "Bass / Input"],
        FX_FEEDBACK => ["Level", "Onset", "Sensitivity", "Drift"],
        FX_DYNEQ => ["Amount", "Level", "Threshold", "Unused"],
        _ => ["Setting 1", "Setting 2", "Setting 3", "Setting 4"],
    }
}

/// True if parameter slot `pidx` (0..4) is active for `(eff_blk, sub)` rather than `"Unused"`.
pub fn param_used(eff_blk: usize, sub: u8, pidx: usize) -> bool {
    default_param_labels_for(eff_blk, sub)[pidx.min(3)] != "Unused"
}

/// The name of block `blk`'s setting `pidx` (0-3) while it runs `model`: the editor slider's
/// label once a card has shown it, else the usual one for that kind of block.
pub fn setting_label(ctx: &egui::Context, blk: usize, model: u8, pidx: usize) -> String {
    let eff = fx_effective_block(blk, model);
    let sub = pod_midi::tonex::fx_sub_model(blk, model);
    setting_name(ctx, blk, pidx).unwrap_or_else(|| default_param_labels_for(eff, sub)[pidx.min(3)].to_string())
}

fn param_label_for(ctx: &egui::Context, p: &Published, blk: usize, pidx: usize) -> String {
    if let Some(cached) = setting_name(ctx, blk, pidx) {
        return cached;
    }
    let eff = fx_effective_block(blk, p.models[blk]);
    let sub = pod_midi::tonex::fx_sub_model(blk, p.models[blk]);
    default_param_labels_for(eff, sub)[pidx.min(3)].to_string()
}

/// The Pedal knobs drawer: the preset's knob mode and clickable assignment pickers for all 8 knobs.
pub fn drawer(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(p) = current(ui.ctx()) else { return };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Pedal knobs (this preset):").size(12.0).color(theme::MUTED));
        let mut mode = tonex.knob_mode;
        openrig_core::widgets::choice(ui, &mut mode, KnobMode::Factory, "Factory")
            .on_hover_text("Usual jobs: Main (Volume) / Bass / Mid / Treble, and on ALT: Amp gain / Gate / Compressor / Reverb mix, as printed on the pedal (firmware v1.3.43+; before: Delay mix on ALT Mid)");
        openrig_core::widgets::choice(ui, &mut mode, KnobMode::Global, "Global")
            .on_hover_text(format!("The same knobs for every preset set to Global ({} in this setlist)", p.global_users));
        openrig_core::widgets::choice(ui, &mut mode, KnobMode::Custom, "Custom")
            .on_hover_text("Knobs of this preset only");
        if mode != tonex.knob_mode {
            out.push(Intent::Tonex(TonexIntent::SetKnobMode(mode)));
        }
    });
    let pickup_supported = tonex.has_knob_pickup();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Knob takeover (global):").size(12.0).color(theme::MUTED));
        let mut pickup = tonex.knob_pickup;
        ui.add_enabled_ui(pickup_supported, |ui| {
            openrig_core::widgets::choice(ui, &mut pickup, false, "Jump")
                .on_hover_text("Knobs immediately jump the parameter to the physical knob position as soon as turned.")
                .on_disabled_hover_text("Soft Takeover (Pickup) needs a connected pedal on firmware v1.4.6 or newer.");
            openrig_core::widgets::choice(ui, &mut pickup, true, "Pickup (Soft Takeover)")
                .on_hover_text("Knobs wait until they cross the current parameter value before taking over, preventing sudden jumps after preset changes.")
                .on_disabled_hover_text("Soft Takeover (Pickup) needs a connected pedal on firmware v1.4.6 or newer.");
        });
        if pickup != tonex.knob_pickup {
            out.push(Intent::Tonex(TonexIntent::SetCc {
                cc: pod_midi::tonex::CC_KNOB_PICKUP,
                value: if pickup { 127 } else { 0 },
            }));
        }
    });
    let hint = match tonex.knob_mode {
        KnobMode::Factory => "Click any knob below to assign a parameter, or right-click any parameter name / slider (switches preset to Custom).",
        KnobMode::Global => "Click any knob below or right-click any parameter name / slider. Changes apply to every preset set to Global.",
        KnobMode::Custom => "Click any knob below or right-click any parameter name / slider to assign Main, Bass, Mid, or Treble on either layer.",
    };
    ui.label(RichText::new(hint).size(11.0).color(theme::MUTED));
    if !p.main_knob {
        ui.label(RichText::new(main_knob_hint(&p.fw_label)).size(11.0).color(theme::WARN));
    }
    ui.add_space(4.0);
    egui::Grid::new("tonex_knob_drawer").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
        for &knob in &UI_KNOB_ORDER {
            for layer in 0..2 {
                ui.label(RichText::new(knob_label(layer, knob)).size(11.5).color(theme::MUTED));
                let cur_target = p.map.layers[layer][knob];
                let offered = p.main_knob || knob != 3;
                let btn_text = match cur_target {
                    Some(t) => RichText::new(format!("{} ▾", target_name(ui.ctx(), &p, t)))
                        .size(11.5)
                        .strong()
                        .color(theme::CYAN),
                    None => RichText::new(format!("{} ▾", builtin_job(&p, layer, knob)))
                        .size(11.5)
                        .color(theme::TEXT),
                };
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(offered, |ui| {
                        ui.menu_button(btn_text, |ui| {
                            ui.set_min_width(220.0);
                            if cur_target.is_some()
                                && ui
                                    .button(format!("Reset to Built-in ({})", builtin_job(&p, layer, knob)))
                                    .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::SetKnob {
                                    layer,
                                    knob,
                                    target: None,
                                }));
                                ui.close_menu();
                            }
                            ui.separator();
                            let max_h = (ui.ctx().screen_rect().height() * 0.55).clamp(200.0, 440.0);
                            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                                for &b in &tonex.chain_order {
                                    let blk = b as usize;
                                    if blk >= FX_NUM_BLOCKS {
                                        continue;
                                    }
                                    let eff = fx_effective_block(blk, p.models[blk]);
                                    let sub = pod_midi::tonex::fx_sub_model(blk, p.models[blk]);
                                    let (_, full_name, _) = block_meta(eff);
                                    ui.menu_button(full_name, |ui| {
                                        for pidx in 0..4usize {
                                            let tgt = TonexKnobTarget {
                                                block: blk as u8,
                                                pidx: pidx as u8,
                                            };
                                            if !param_used(eff, sub, pidx) && cur_target != Some(tgt) {
                                                continue;
                                            }
                                            let lbl = param_label_for(ui.ctx(), &p, blk, pidx);
                                            if ui.selectable_label(cur_target == Some(tgt), lbl).clicked() {
                                                out.push(Intent::Tonex(TonexIntent::SetKnob {
                                                    layer,
                                                    knob,
                                                    target: Some(tgt),
                                                }));
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                }
                                ui.separator();
                                ui.menu_button("Extended (Scene · Output · Split · Mics · EQ)", |ui| {
                                    let ext_h = (ui.ctx().screen_rect().height() * 0.55).clamp(200.0, 440.0);
                                    let scenes_ok = !tonex.is_connected() || tonex.has_scenes_fw();
                                    let out_lr_ok = !tonex.is_connected() || tonex.supports_out_lr_levels();
                                    egui::ScrollArea::vertical().max_height(ext_h).show(ui, |ui| {
                                        for pidx in 0..KNOB_EXT_COUNT {
                                            let tgt = TonexKnobTarget {
                                                block: KNOB_BLK_EXT,
                                                pidx,
                                            };
                                            if pidx == pod_midi::tonex::KNOB_EXT_SCENE && !scenes_ok {
                                                ui.add_enabled(
                                                    false,
                                                    egui::SelectableLabel::new(
                                                        cur_target == Some(tgt),
                                                        format!("{} (FW v1.4.40+)", knob_ext_label(pidx)),
                                                    ),
                                                )
                                                .on_disabled_hover_text(
                                                    "Requires OpenRig firmware v1.4.40+ on the pedal.",
                                                );
                                            } else if matches!(
                                                pidx,
                                                pod_midi::tonex::KNOB_EXT_OUT_LEVEL_L
                                                    | pod_midi::tonex::KNOB_EXT_OUT_LEVEL_R
                                            ) && !out_lr_ok
                                            {
                                                ui.add_enabled(
                                                    false,
                                                    egui::SelectableLabel::new(
                                                        cur_target == Some(tgt),
                                                        format!("{} (FW v1.4.45+)", knob_ext_label(pidx)),
                                                    ),
                                                )
                                                .on_disabled_hover_text(
                                                    "Requires OpenRig firmware v1.4.45+ on the pedal.",
                                                );
                                            } else if ui
                                                .selectable_label(cur_target == Some(tgt), knob_ext_label(pidx))
                                                .clicked()
                                            {
                                                out.push(Intent::Tonex(TonexIntent::SetKnob {
                                                    layer,
                                                    knob,
                                                    target: Some(tgt),
                                                }));
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                });
                            });
                        })
                        .response
                        .on_hover_text("Click to choose which parameter this pedal knob controls")
                        .on_disabled_hover_text(main_knob_hint(&p.fw_label));
                    });
                    if cur_target.is_some()
                        && ui
                            .small_button("×")
                            .on_hover_text(format!("Back to {}", builtin_job(&p, layer, knob)))
                            .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::SetKnob { layer, knob, target: None }));
                    }
                });
            }
            ui.end_row();
        }
        if show_ext_ctrl(&p) {
            let ext_lbl = if p.is_pedal && !p.ext_ctrl_is_exp {
                "EXT CONTROL (jack: Ext FS)"
            } else {
                "EXT CONTROL (Exp)"
            };
            ui.label(RichText::new(ext_lbl).size(11.5).color(theme::MUTED));
            let cur_target = p.map.ext_ctrl;
            let btn_text = match cur_target {
                Some(t) => RichText::new(format!("{} ▾", target_name(ui.ctx(), &p, t)))
                    .size(11.5)
                    .strong()
                    .color(theme::CYAN),
                None => RichText::new(format!("{EXT_CTRL_BUILTIN} ▾"))
                    .size(11.5)
                    .color(theme::TEXT),
            };
            ui.horizontal(|ui| {
                ui.add_enabled_ui(p.ext_ctrl_supported, |ui| {
                    ui.menu_button(btn_text, |ui| {
                        ui.set_min_width(220.0);
                        if cur_target.is_some()
                            && ui.button(format!("Reset to Default ({EXT_CTRL_BUILTIN})")).clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: None }));
                            ui.close_menu();
                        }
                        ui.separator();
                        let max_h = (ui.ctx().screen_rect().height() * 0.55).clamp(200.0, 440.0);
                        egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                            for &b in &tonex.chain_order {
                                let blk = b as usize;
                                if blk >= FX_NUM_BLOCKS {
                                    continue;
                                }
                                let eff = fx_effective_block(blk, p.models[blk]);
                                let sub = pod_midi::tonex::fx_sub_model(blk, p.models[blk]);
                                let (_, full_name, _) = block_meta(eff);
                                ui.menu_button(full_name, |ui| {
                                    for pidx in 0..4usize {
                                        let tgt = TonexKnobTarget { block: blk as u8, pidx: pidx as u8 };
                                        if !param_used(eff, sub, pidx) && cur_target != Some(tgt) {
                                            continue;
                                        }
                                        let lbl = param_label_for(ui.ctx(), &p, blk, pidx);
                                        if ui.selectable_label(cur_target == Some(tgt), lbl).clicked() {
                                            out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: Some(tgt) }));
                                            ui.close_menu();
                                        }
                                    }
                                });
                            }
                            ui.separator();
                            ui.menu_button("Extended (Scene · Output · Split · Mics · EQ)", |ui| {
                                let ext_h = (ui.ctx().screen_rect().height() * 0.55).clamp(200.0, 440.0);
                                let scenes_ok = !tonex.is_connected() || tonex.has_scenes_fw();
                                let out_lr_ok = !tonex.is_connected() || tonex.supports_out_lr_levels();
                                egui::ScrollArea::vertical().max_height(ext_h).show(ui, |ui| {
                                    for pidx in 0..KNOB_EXT_COUNT {
                                        let tgt = TonexKnobTarget { block: KNOB_BLK_EXT, pidx };
                                        if pidx == pod_midi::tonex::KNOB_EXT_SCENE && !scenes_ok {
                                            ui.add_enabled(
                                                false,
                                                egui::SelectableLabel::new(
                                                    cur_target == Some(tgt),
                                                    format!("{} (FW v1.4.40+)", knob_ext_label(pidx)),
                                                ),
                                            )
                                            .on_disabled_hover_text(
                                                "Requires OpenRig firmware v1.4.40+ on the pedal.",
                                            );
                                        } else if matches!(
                                            pidx,
                                            pod_midi::tonex::KNOB_EXT_OUT_LEVEL_L
                                                | pod_midi::tonex::KNOB_EXT_OUT_LEVEL_R
                                        ) && !out_lr_ok
                                        {
                                            ui.add_enabled(
                                                false,
                                                egui::SelectableLabel::new(
                                                    cur_target == Some(tgt),
                                                    format!("{} (FW v1.4.45+)", knob_ext_label(pidx)),
                                                ),
                                            )
                                            .on_disabled_hover_text(
                                                "Requires OpenRig firmware v1.4.45+ on the pedal.",
                                            );
                                        } else if ui
                                            .selectable_label(cur_target == Some(tgt), knob_ext_label(pidx))
                                            .clicked()
                                        {
                                            out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: Some(tgt) }));
                                            ui.close_menu();
                                        }
                                    }
                                });
                            });
                        });
                    })
                    .response
                    .on_hover_text(if p.is_pedal && !p.ext_ctrl_is_exp {
                        format!(
                            "Rear EXT CONTROL jack is currently set to External Footswitch (Footswitch settings). \
                             Clear or edit the saved expression assignment (default: {EXT_CTRL_BUILTIN})."
                        )
                    } else {
                        format!("Choose what the TONEX Pedal EXT CONTROL expression pedal controls (default: {EXT_CTRL_BUILTIN})")
                    })
                    .on_disabled_hover_text(ext_ctrl_hint(&p.fw_label));
                });
                if cur_target.is_some()
                    && ui
                        .add_enabled(
                            p.ext_ctrl_supported,
                            egui::Button::new("×").small(),
                        )
                        .on_hover_text(format!("Back to {EXT_CTRL_BUILTIN}"))
                        .on_disabled_hover_text(ext_ctrl_hint(&p.fw_label))
                        .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: None }));
                }
            });
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_ctrl_default_and_fw_gate() {
        assert_eq!(EXT_CTRL_BUILTIN, "Output · Master Volume");
        let check = |fw| {
            let mut m = TonexManager::new(egui::Context::default());
            m.fw_ver = fw;
            m.supports_ext_ctrl()
        };
        assert!(check(None));
        assert!(check(Some((1, 4, 32))));
        assert!(check(Some((1, 5, 0))));
        assert!(!check(Some((1, 4, 31))));
        assert!(!check(Some((2, 0, 0))));
    }

    #[test]
    fn ring_mod_knob_labels_hide_unused_p1() {
        assert_eq!(
            default_param_labels_for(FX_FILTER, FXFLT_RINGMOD),
            ["Frequency", "Unused", "Level", "Mix"]
        );
        assert!(!param_used(FX_FILTER, FXFLT_RINGMOD, 1));
        assert!(param_used(FX_FILTER, FXFLT_RINGMOD, 0));
        assert!(param_used(FX_FILTER, FXFLT_RINGMOD, 2));
        assert!(param_used(FX_FILTER, FXFLT_RINGMOD, 3));
    }

    #[test]
    fn ext_ctrl_hidden_on_tonex_one_and_one_plus_even_with_stale_assignment() {
        use pod_midi::tonex::{Board, EXT_JACK_EXP_PEDAL, EXT_JACK_SW1_NO};

        let collect_texts = |board: Option<Board>,
                             last_board: Option<Board>,
                             stale_ext: bool,
                             ext_mode: u8|
         -> Vec<String> {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.board = board;
            tonex.last_board = last_board;
            tonex.fw_ver = board.map(|_| (1, 4, 41));
            tonex.fs_opts_cfg.ext_ctrl_mode = ext_mode;
            tonex.knob_mode = KnobMode::Custom;
            if stale_ext {
                tonex.knobs.ext_ctrl = Some(TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 });
            }
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
            let mut out = Vec::new();
            let full = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                publish(ctx, &tonex);
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawer(ui, &tonex, &mut out);
                    badge(ui, FX_DELAY, 2, "Mix");
                    badge(ui, KNOB_BLK_EXT as usize, KNOB_EXT_VOLUME as usize, "Master Volume");
                    menu_section(ui, FX_DELAY, 2, "Mix", &mut out);
                });
            });
            full.shapes
                .into_iter()
                .filter_map(|c| match c.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };

        for board in [Board::ToneXOne, Board::ToneXOnePlus] {
            let texts = collect_texts(Some(board), Some(board), true, EXT_JACK_EXP_PEDAL);
            assert!(
                !texts.iter().any(|t| t.contains("EXT CONTROL") || t == "EXT"),
                "{board:?} must never show EXT CONTROL or EXT badge, got: {texts:?}"
            );
            let offline_texts = collect_texts(None, Some(board), true, EXT_JACK_EXP_PEDAL);
            assert!(
                !offline_texts.iter().any(|t| t.contains("EXT CONTROL") || t == "EXT"),
                "offline last_board={board:?} must not show EXT CONTROL, got: {offline_texts:?}"
            );
        }

        // Switching from TONEX Pedal to ToneX One immediately hides EXT CONTROL.
        let switched = collect_texts(Some(Board::ToneXOne), Some(Board::ToneXPedal), true, EXT_JACK_EXP_PEDAL);
        assert!(
            !switched.iter().any(|t| t.contains("EXT CONTROL") || t == "EXT"),
            "connected ToneX One after TONEX Pedal must hide EXT CONTROL, got: {switched:?}"
        );

        // Fresh offline (no board ever seen): hidden by default, visible only if preset carries ext_ctrl.
        let fresh_clean = collect_texts(None, None, false, EXT_JACK_EXP_PEDAL);
        assert!(
            !fresh_clean.iter().any(|t| t.contains("EXT CONTROL") || t == "EXT"),
            "fresh offline without ext_ctrl must hide EXT CONTROL, got: {fresh_clean:?}"
        );
        let fresh_imported = collect_texts(None, None, true, EXT_JACK_EXP_PEDAL);
        assert!(
            fresh_imported.iter().any(|t| t == "EXT CONTROL (Exp)")
                && fresh_imported.iter().any(|t| t == "EXT CONTROL (Expression Pedal)"),
            "fresh offline with imported ext_ctrl must show EXT CONTROL, got: {fresh_imported:?}"
        );

        // TONEX Pedal in Expression Pedal mode: both drawer and menu_section show EXT CONTROL + EXT badge.
        let pedal_texts = collect_texts(Some(Board::ToneXPedal), Some(Board::ToneXPedal), false, EXT_JACK_EXP_PEDAL);
        assert!(
            pedal_texts.iter().any(|t| t == "EXT CONTROL (Exp)")
                && pedal_texts.iter().any(|t| t == "EXT CONTROL (Expression Pedal)"),
            "TONEX Pedal must show EXT CONTROL in both drawer and menu_section, got: {pedal_texts:?}"
        );
        assert!(
            pedal_texts.iter().any(|t| t == "EXT"),
            "TONEX Pedal in Exp mode must show default EXT badge on Master Volume, got: {pedal_texts:?}"
        );

        // TONEX Pedal offline: keeps EXT CONTROL visible.
        let pedal_offline = collect_texts(None, Some(Board::ToneXPedal), false, EXT_JACK_EXP_PEDAL);
        assert!(
            pedal_offline.iter().any(|t| t == "EXT CONTROL (Exp)")
                && pedal_offline.iter().any(|t| t == "EXT CONTROL (Expression Pedal)"),
            "offline TONEX Pedal must keep EXT CONTROL visible, got: {pedal_offline:?}"
        );

        // TONEX Pedal with rear jack configured as External Footswitch:
        // hides EXT CONTROL and default EXT badge when unassigned; keeps clearable note when assigned.
        let pedal_sw_clean = collect_texts(Some(Board::ToneXPedal), Some(Board::ToneXPedal), false, EXT_JACK_SW1_NO);
        assert!(
            !pedal_sw_clean.iter().any(|t| t.contains("EXT CONTROL") || t == "EXT"),
            "TONEX Pedal in External Footswitch mode with no ext_ctrl must hide EXT CONTROL and EXT badge, got: {pedal_sw_clean:?}"
        );
        let pedal_sw_stale = collect_texts(Some(Board::ToneXPedal), Some(Board::ToneXPedal), true, EXT_JACK_SW1_NO);
        assert!(
            pedal_sw_stale.iter().any(|t| t == "EXT CONTROL (jack: Ext FS)")
                && pedal_sw_stale.iter().any(|t| t.contains("External Footswitch")),
            "TONEX Pedal in External Footswitch mode with stale ext_ctrl must show clearable note, got: {pedal_sw_stale:?}"
        );
    }
}
