//! Unified ToneX One NAM A2-Lite Rig Editor:
//!   - Left Sidebar: PC-managed Setlists + 16 Hardware Preset Slots (with MIDI Learn)
//!   - Center Top:   Interactive, freely reorderable 9-block onboard DSP Signal Chain + live meters
//!   - Center Stack: Card-based Block Inspector for Gate, Comp, Drive, Dual NAM A2-Lite, EQ, Mod, Delay, Reverb

use super::knob_menu;
use super::unsaved;
use super::midi_menu::{self, Midi};
use super::widgets::{paint_scrolling_text, section};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{
    block_category_title, PedalSetlist, TempoSubdiv, TonexIntent, TonexManager, TonexSelection,
    TriggerOwner,
};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use pod_midi::tonex_models as tm;
use pod_midi::tonex_out::{self, OutMode, Output};
use pod_midi::tonex_tempo as tempo;
use openrig_core::views::audio_panel::{show_dual_rig_panel, AudioPanelLabels};
use openrig_core::views::eq_panel::{cut_sliders, show_multiband_eq_panel_with, CutSlope, EqPanelApp, EqPanelMode};
use openrig_core::views::eq_spectrum::{self, SpectrumShow};
use openrig_core::views::looper_panel::{
    show_looper_card_with, LoopModes, LoopTone, LooperCommand, LooperHelp, LooperLoop, LooperSnapshot, LooperWidget,
};
use openrig_core::widgets::{apply_wheel_f32, apply_wheel_u8, apply_wheel_u8_distinct};
use openrig_core::mapping::{MappingAction, MappingInfo};
use openrig_core::rig::presets_menu::{presets_menu, PresetPick};
use openrig_core::rig::{self, card_frame, inline_label, left_label, Answer, BlockActions, BlockTile, BlockType, ChainActions, ChainEvent, FlowHost, FlowLayout, FlowView, InspectorHost, IoTile, LaneSpec, NodeId, NodeTile, RigEvent};
use openrig_core::text_field::{drag_value, TextField};
use openrig_core::adaptive::{self, FitWidth};
use openrig_core::layout::Layout;
use openrig_core::CoreShell;
use pod_midi::map::Target;
use pod_midi::tonex::{
    LOOPER_IN_LEVEL, LOOPER_LEVEL, LOOPER_SELECT,
    fx_effective_block, fx_encode_model, fx_is_assignable, fx_sub_model, TonexCabMicCfg,
    CC_AB_SLOT_A, CC_AB_SLOT_B, CC_BASS, CC_COLOR, CC_GAIN, CC_HP_BOOST,
    CC_INPUT_TRIM, CC_MID, CC_PB_FOCUS, CC_ROUTE, CC_STOMP_HOLD_ACT, CC_STOMP_MODE, CC_TRAILS, CC_TREBLE,
    CC_TUNER, CC_TUNER_HOLD, CC_TUNER_MUTE, CC_VOLUME, CC_VOL_FOLLOW, FX_ACOUSTIC, FX_CAB1,
    FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_DRIVE2, FX_DYNEQ, FEEDBACK_HOLD, FX_FEEDBACK, FX_EQ, FX_FILTER, FX_FREEZE, FX_GATE, FX_MOD, FX_MOD2,
    FX_NAM1, FX_NAM2, FX_PITCH, FX_REVERB, KNOB_BLK_EXT, KNOB_EXT_CAB1_MIC1_DIST,
    KNOB_EXT_CAB1_MIC1_POS, KNOB_EXT_CAB1_MIC2_DIST, KNOB_EXT_CAB1_MIC2_POS,
    KNOB_EXT_CAB1_MIC_BLEND, KNOB_EXT_CAB1_ROOM, KNOB_EXT_CAB2_MIC1_DIST, KNOB_EXT_CAB2_MIC1_POS,
    KNOB_EXT_CAB2_MIC2_DIST, KNOB_EXT_CAB2_MIC2_POS, KNOB_EXT_CAB2_MIC_BLEND, KNOB_EXT_CAB2_ROOM,
    KNOB_EXT_HP_BOOST, KNOB_EXT_INPUT_TRIM, KNOB_EXT_OUT_LEVEL_L, KNOB_EXT_OUT_LEVEL_R,
    KNOB_EXT_SPLIT_BLEND, KNOB_EXT_SPLIT_LVL_A,
    KNOB_EXT_SPLIT_LVL_B, KNOB_EXT_SPLIT_PAN_A, KNOB_EXT_SPLIT_PAN_B, KNOB_EXT_SPLIT_XOVER,
    KNOB_EXT_VOLUME,
    LANE_A, LANE_B, LANE_POST, LANE_PRE, NUM_SLOTS,
};

use extra_rows::{
    delay_duck_row, freeze_motion_row, harmonizer_rows, ring_mod_rows, shimmer_interval_row, twin_echo_rows, v143_ext_p_slider, v148_ext_p_slider, v16_ext_p_chips,
    v16_ext_p_slider, v16_ext_p_slider_gated, v16_out_vol_row, wet_cuts_row,
};

const PALETTE_NAMES: [&str; 8] = ["Green", "Blue", "Red", "Yellow", "Cyan", "Magenta", "White", "Off"];
const PALETTE_COLORS: [Color32; 8] = [
    Color32::from_rgb(60, 220, 90),
    Color32::from_rgb(70, 145, 255),
    Color32::from_rgb(245, 75, 75),
    Color32::from_rgb(245, 215, 65),
    Color32::from_rgb(65, 225, 235),
    Color32::from_rgb(225, 90, 235),
    Color32::from_rgb(235, 235, 240),
    Color32::from_rgb(70, 72, 78),
];

struct DraggedTonexSlot(u8);

pub(super) fn block_meta(blk: usize) -> (&'static str, &'static str, Color32) {
    match blk {
        FX_GATE   => ("DYNAMICS", "Noise Gate",     Color32::from_rgb(220, 175, 70)),
        FX_COMP   => ("DYNAMICS", "Compressor",     Color32::from_rgb(220, 175, 70)),
        FX_PITCH  => ("PITCH",    "Pitch / Octave", Color32::from_rgb(235, 115, 195)),
        FX_FILTER => ("FILTER",   "Filter / Wah",   Color32::from_rgb(135, 215, 95)),
        FX_DRIVE  => ("DRIVE",    "Drive / Fuzz",   Color32::from_rgb(235, 110, 65)),
        FX_NAM1   => ("AMP / NAM 1", "Amp / NAM 1",    Color32::from_rgb(225, 85, 85)),
        FX_NAM2   => ("AMP / NAM 2", "Amp / NAM 2",    Color32::from_rgb(245, 130, 75)),
        FX_CAB1   => ("CAB / MIC 1", "Cabinet & Mics 1", Color32::from_rgb(230, 155, 75)),
        FX_CAB2   => ("CAB / MIC 2", "Cabinet & Mics 2", Color32::from_rgb(215, 135, 95)),
        FX_EQ     => ("EQ",       "Equalizer (EQ)", Color32::from_rgb(95, 195, 130)),
        FX_MOD    => ("MOD 1",    "Modulation 1",   Color32::from_rgb(90, 165, 245)),
        FX_MOD2   => ("MOD 2",    "Modulation 2",   Color32::from_rgb(80, 210, 245)),
        FX_DELAY  => ("DELAY",    "Stereo Delay",   Color32::from_rgb(70, 205, 195)),
        FX_REVERB => ("REVERB",   "Stereo Reverb",  Color32::from_rgb(175, 125, 245)),
        FX_ACOUSTIC => ("ACOUSTIC", "Acoustic Sim", Color32::from_rgb(196, 164, 108)),
        FX_FREEZE   => ("FREEZE",   "Audio Freeze", Color32::from_rgb(100, 210, 255)),
        FX_DRIVE2   => ("BOOST",    "Boost / Fuzz", Color32::from_rgb(240, 150, 60)),
        FX_FEEDBACK => ("FEEDBACK", "Feedbacker",   Color32::from_rgb(240, 90, 90)),
        FX_DYNEQ    => ("DYN EQ",   "Dynamic EQ",   Color32::from_rgb(95, 210, 175)),
        _         => ("FX",       "Block",          theme::MUTED),
    }
}

const MIC_NAMES: [&str; 8] = [
    "57 Dynamic",
    "121 Ribbon",
    "421 Dynamic",
    "87 Condenser",
    "906 Dynamic",
    "414 Condenser",
    "7B Broadcast Dynamic",
    "160 Ribbon",
];

/// Mic type ids in the order the mic menus list them: names A to Z.
fn mic_menu_order() -> Vec<usize> {
    let mut order: Vec<usize> = (0..MIC_NAMES.len()).collect();
    order.sort_by_cached_key(|&i| MIC_NAMES[i].to_lowercase());
    order
}

const MIC_SHORT: [&str; 8] = ["57", "121", "421", "87", "906", "414", "7B", "160"];

fn amp_short_name(model: u8) -> &'static str {
    tm::amp_model(model).map_or("Amp Model", |m| m.short)
}

fn amp_full_name(model: u8) -> &'static str {
    tm::amp_model(model).map_or("NAM A2-Lite Capture", |m| m.name)
}

fn cab_short_name(model: u8) -> &'static str {
    tm::cab_model(model).map_or("Cab IR", |m| m.short)
}

fn cab_full_name(model: u8) -> &'static str {
    tm::cab_model(model).map_or("Custom .wav IR", |m| m.name)
}

pub(super) fn model_picker(
    ui: &mut egui::Ui,
    blk: usize,
    eff_blk: usize,
    label: &str,
    current_sub: u8,
    names: &[&str],
    out: &mut Vec<Intent>,
) {
    // Keep wrapped rows 2/3 aligned under the start of row 1's buttons (not under "Mode/Type:").
    let label_w = openrig_core::widgets::form_label_width(ui, &[label]) + 8.0;
    openrig_core::widgets::form_row(ui, label_w, label, |ui| {
        model_chips(ui, blk, eff_blk, current_sub, names.iter().enumerate().map(|(i, &nm)| (i as u8, nm)), out);
    });
}

fn model_picker_pairs(
    ui: &mut egui::Ui,
    blk: usize,
    eff_blk: usize,
    label: &str,
    current_sub: u8,
    models: &[(u8, &str)],
    out: &mut Vec<Intent>,
) {
    let label_w = openrig_core::widgets::form_label_width(ui, &[label]) + 8.0;
    openrig_core::widgets::form_row(ui, label_w, label, |ui| {
        model_chips(ui, blk, eff_blk, current_sub, models.iter().copied(), out);
    });
}

fn chip_value<V: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut V,
    value: V,
    label: impl Into<egui::WidgetText>,
    accent: Color32,
) -> egui::Response {
    let resp = openrig_core::widgets::choice_chip(ui, *current == value, label, accent);
    if resp.clicked() {
        *current = value;
    }
    resp
}

/// One row of model chips; a click sets the block's sub-model. Right-click: a key or MIDI button
/// for that type (v1.4.87; on the pedal from FW v1.3.55).
fn model_chips<'a>(
    ui: &mut egui::Ui,
    blk: usize,
    eff_blk: usize,
    current_sub: u8,
    models: impl Iterator<Item = (u8, &'a str)>,
    out: &mut Vec<Intent>,
) {
    let mut m = current_sub;
    for (sub, nm) in models {
        let model = fx_encode_model(blk, eff_blk, sub);
        let selected = sub == current_sub;
        let is_dirty = unsaved::type_unsaved(ui.ctx(), blk, model);
        let label: egui::WidgetText = if is_dirty && !selected {
            RichText::new(nm).color(rig::unsaved::UNSAVED).into()
        } else {
            nm.into()
        };
        let resp = chip_value(ui, &mut m, sub, label, theme::CYAN);
        if is_dirty {
            let dot_col = if selected {
                Color32::from_rgb(255, 160, 160)
            } else {
                rig::unsaved::UNSAVED
            };
            ui.painter().circle_filled(
                egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0),
                2.5,
                dot_col,
            );
        }
        let resp = if is_dirty { resp.on_hover_text(TYPE_UNSAVED_HOVER) } else { resp };
        type_mapping_menu(ui, &resp, blk, model, out);
    }
    if m != current_sub {
        out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model: fx_encode_model(blk, eff_blk, m) }));
    }
}

const TYPE_UNSAVED_HOVER: &str = "Unsaved changes in this type";

/// Category accent color, mapping extended reverb/doubler models under `FX_DYNEQ` to their family colors.
fn block_accent_color(eff_blk: usize, sub_m: u8) -> Color32 {
    if eff_blk == FX_DYNEQ {
        if matches!(
            sub_m,
            pod_midi::tonex::FXEXT_AW_GALACTIC | pod_midi::tonex::FXEXT_LOFI_REVERB
        ) {
            return block_meta(FX_REVERB).2;
        }
        if sub_m == pod_midi::tonex::FXEXT_DOUBLER {
            return block_meta(FX_MOD).2;
        }
    }
    block_meta(eff_blk).2
}

/// Unified 2-group Mod 1 / Stereo picker spanning `FX_MOD` (`0..=7`) and Attack Doubler (`FX_DYNEQ`, sub 7).
fn unified_mod_picker(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    eff_blk: usize,
    sub_m: u8,
    out: &mut Vec<Intent>,
) {
    let draw_group = |ui: &mut egui::Ui,
                      group_lbl: &str,
                      items: &[(usize, u8, &str)],
                      out: &mut Vec<Intent>| {
        ui.horizontal_wrapped(|ui| {
            inline_label(ui, RichText::new(group_lbl).size(11.5).color(theme::MUTED));
            for &(target_eff, sub, nm) in items {
                let model = fx_encode_model(blk, target_eff, sub);
                let selected = eff_blk == target_eff && sub == sub_m;
                let is_dirty = unsaved::type_unsaved(ui.ctx(), blk, model);
                let label: egui::WidgetText = if is_dirty && !selected {
                    RichText::new(nm).color(rig::unsaved::UNSAVED).into()
                } else {
                    nm.into()
                };
                let mut picked = if selected { sub } else { u8::MAX };
                let resp = chip_value(ui, &mut picked, sub, label, theme::CYAN);
                if is_dirty {
                    let dot_col = if selected {
                        Color32::from_rgb(255, 160, 160)
                    } else {
                        rig::unsaved::UNSAVED
                    };
                    ui.painter().circle_filled(
                        egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0),
                        2.5,
                        dot_col,
                    );
                }
                let resp = if is_dirty {
                    resp.on_hover_text(TYPE_UNSAVED_HOVER)
                } else {
                    resp
                };
                type_mapping_menu(ui, &resp, blk, model, out);
                if picked == sub && !selected {
                    out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model }));
                }
            }
        });
    };

    let modulation: Vec<(usize, u8, &str)> = tm::MOD_GROUPS[0]
        .1
        .iter()
        .map(|&(sub, nm)| (FX_MOD, sub, nm))
        .collect();
    draw_group(ui, "Modulation:", &modulation, out);
    if tonex.supports_stereo_expanders() {
        let mut stereo: Vec<(usize, u8, &str)> = tm::MOD_GROUPS[1]
            .1
            .iter()
            .map(|&(sub, nm)| (FX_MOD, sub, nm))
            .collect();
        stereo.push((FX_DYNEQ, pod_midi::tonex::FXEXT_DOUBLER, "Attack Doubler"));
        draw_group(ui, "Stereo:", &stereo, out);
    }
}

/// Unified 2-group Reverb picker spanning classic `FX_REVERB` models and v1.6 extended reverbs.
fn unified_reverb_picker(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    eff_blk: usize,
    sub_m: u8,
    out: &mut Vec<Intent>,
) {
    let draw_group = |ui: &mut egui::Ui,
                      group_lbl: &str,
                      target_eff: usize,
                      items: &[(u8, &str)],
                      out: &mut Vec<Intent>| {
        ui.horizontal_wrapped(|ui| {
            inline_label(ui, RichText::new(group_lbl).size(11.5).color(theme::MUTED));
            let active_sub = if eff_blk == target_eff { sub_m } else { u8::MAX };
            let mut m = active_sub;
            for &(sub, nm) in items {
                let model = fx_encode_model(blk, target_eff, sub);
                let selected = sub == active_sub;
                let is_dirty = unsaved::type_unsaved(ui.ctx(), blk, model);
                let label: egui::WidgetText = if is_dirty && !selected {
                    RichText::new(nm).color(rig::unsaved::UNSAVED).into()
                } else {
                    nm.into()
                };
                let resp = chip_value(ui, &mut m, sub, label, theme::CYAN);
                if is_dirty {
                    let dot_col = if selected {
                        Color32::from_rgb(255, 160, 160)
                    } else {
                        rig::unsaved::UNSAVED
                    };
                    ui.painter().circle_filled(
                        egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0),
                        2.5,
                        dot_col,
                    );
                }
                let resp = if is_dirty {
                    resp.on_hover_text(TYPE_UNSAVED_HOVER)
                } else {
                    resp
                };
                type_mapping_menu(ui, &resp, blk, model, out);
            }
            if m != active_sub && m != u8::MAX {
                out.push(Intent::Tonex(TonexIntent::SetFxModel {
                    block: blk,
                    model: fx_encode_model(blk, target_eff, m),
                }));
            }
        });
    };

    let classic: Vec<(u8, &str)> = tm::REVERB_MODELS
        .iter()
        .enumerate()
        .map(|(i, &nm)| (i as u8, nm))
        .collect();
    draw_group(ui, "Classic & Studio:", FX_REVERB, &classic, out);
    if tonex.supports_v16() {
        const EXT_REVERBS: [(u8, &str); 2] = [
            (pod_midi::tonex::FXEXT_AW_GALACTIC, "Airwindows Galactic"),
            (pod_midi::tonex::FXEXT_LOFI_REVERB, "Lo-Fi Reverb"),
        ];
        draw_group(ui, "Extended (v1.6):", FX_DYNEQ, &EXT_REVERBS, out);
    }
}

/// A type's name with a red `*` when its settings differ from the saved preset (it may not be the
/// type playing: each type keeps its own settings). Not selected, the whole name is red, like a
/// changed setting; selected, the name keeps the highlight's colour so it stays readable.
fn type_label(ctx: &egui::Context, blk: usize, model: u8, name: &str, selected: bool) -> egui::WidgetText {
    if !unsaved::type_unsaved(ctx, blk, model) {
        return name.into();
    }
    if !selected {
        return RichText::new(format!("{name} *")).color(rig::unsaved::UNSAVED).into();
    }
    let font = egui::TextStyle::Button.resolve(&ctx.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(name, 0.0, egui::TextFormat::simple(font.clone(), Color32::PLACEHOLDER));
    job.append(" *", 0.0, egui::TextFormat::simple(font, Color32::from_rgb(255, 160, 160)));
    job.into()
}

fn mapping_hint(info: &openrig_core::mapping::MappingInfo) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(k) = &info.key {
        parts.push(k.clone());
    }
    if let Some(m) = info.effective_midi() {
        parts.push(m.to_string());
    }
    (!parts.is_empty()).then(|| parts.join(" / "))
}

/// Keys / MIDI for one type of `blk` (its model byte `model`) on `resp`, and its badge when mapped.
fn type_mapping_menu(ui: &mut egui::Ui, resp: &egui::Response, blk: usize, model: u8, out: &mut Vec<Intent>) {
    let target = Target::TonexSetBlockType { block: blk, model };
    midi_menu::attach_with_published(resp, target.clone(), out, |_, _| {});
    midi_menu::badge_published(ui, &target);
}

/// A model picker in labelled groups, one row each (sub-model numbers stay as the firmware has them).
fn model_picker_grouped(
    ui: &mut egui::Ui,
    blk: usize,
    eff_blk: usize,
    label: &str,
    current_sub: u8,
    groups: &[(&str, &[(u8, &str)])],
    out: &mut Vec<Intent>,
) {
    inline_label(ui, RichText::new(label).size(12.0).color(theme::MUTED));
    let narrow = ui.available_width() < 380.0;
    for (title, models) in groups {
        if narrow {
            ui.label(RichText::new(*title).size(11.0).color(theme::MUTED));
            ui.horizontal_wrapped(|ui| {
                model_chips(ui, blk, eff_blk, current_sub, models.iter().copied(), out);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.add_sized([96.0, 18.0], egui::Label::new(RichText::new(*title).size(11.0).color(theme::MUTED)));
                model_chips(ui, blk, eff_blk, current_sub, models.iter().copied(), out);
            });
        }
    }
}

/// Modal popup shown the moment ToneX One DSP CPU crosses 90%.
/// The long-IR question (see `IrPrompt`): before a long IR loads while Cab 2 is on, or before Cab 2
/// gets an IR or is switched on while Cab 1 plays a long IR.
pub fn show_ir_prompt(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    use crate::tonex::{Cab2Action, IrPrompt, IrPromptChoice};
    let Some(prompt) = &tonex.ir_prompt else { return };
    let file_name = |p: &str| std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("This IR").to_string();
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-ir-prompt")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 460.0));
        let mut button = |ui: &mut egui::Ui, text: &str, choice: IrPromptChoice, main: bool| {
            let t = if main { RichText::new(text).strong() } else { RichText::new(text) };
            if ui.button(t).clicked() {
                answer = Some(choice);
            }
        };
        match prompt {
            IrPrompt::LongIr { cab_unit, path, .. } => {
                ui.heading("Long IR (2048 samples)");
                ui.add_space(6.0);
                ui.label(format!(
                    "\"{}\" rings on past 1024 samples (21 ms). Long IRs run on Cab 1 and use Cab 2's memory too, so Cab 2 has to be off while it's loaded.",
                    file_name(path)
                ));
                ui.add_space(10.0);
                if *cab_unit == 0 {
                    button(ui, "Turn off Cab 2 and load the full IR", IrPromptChoice::LoadLong, true);
                    button(ui, "Load it shortened to 1024 samples", IrPromptChoice::LoadShort, false);
                } else {
                    button(ui, "Load the full IR into Cab 1 (Cab 2 turns off)", IrPromptChoice::LoadLong, true);
                    button(ui, "Load it shortened into Cab 2", IrPromptChoice::LoadShort, false);
                }
            }
            IrPrompt::MemoryFull { slot, then } => {
                ui.heading("IR memory full");
                ui.add_space(6.0);
                let what = match then {
                    Cab2Action::LoadIr(path) => format!("load \"{}\" into Cab 2", file_name(path)),
                    Cab2Action::Enable => "switch Cab 2 on".to_string(),
                };
                if tonex.cab1_ac200_slot(*slot).is_some() {
                    ui.label(format!(
                        "Cab 1 plays a 200 ms Acoustic IR slot, which uses Cab 2's memory. To {what}, Cab 1's 200 ms IR assignment has to be cleared (the slot itself stays saved in hardware)."
                    ));
                    ui.add_space(10.0);
                    button(ui, "Clear Cab 1's 200 ms IR and continue", IrPromptChoice::ShortenCab1, true);
                } else {
                    ui.label(format!(
                        "Cab 1 plays a 2048-sample IR, which uses Cab 2's memory. To {what}, Cab 1's IR has to be shortened to 1024 samples."
                    ));
                    ui.add_space(10.0);
                    button(ui, "Shorten Cab 1's IR and continue", IrPromptChoice::ShortenCab1, true);
                }
            }
        }
        button(ui, "Cancel", IrPromptChoice::Cancel, false);
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(IrPromptChoice::Cancel);
    }
    if let Some(a) = answer {
        out.push(Intent::Tonex(TonexIntent::IrPromptAnswer(a)));
    }
}

/// "This preset already has 2 delays" (or reverbs, pitch, Mod 1, rotary): why an effect couldn't
/// be added; nothing was changed.
pub fn show_limit_popup(ctx: &egui::Context, tonex: &mut TonexManager) {
    let Some((title, body)) = tonex.limit_prompt.clone() else { return };
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("tonex-fx-limit-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 440.0));
        ui.heading(RichText::new(title).color(theme::WARN));
        ui.add_space(6.0);
        ui.label(body);
        ui.add_space(10.0);
        if ui.button(RichText::new("OK").strong()).clicked() {
            close = true;
        }
    });
    if close || modal.should_close() {
        tonex.limit_prompt = None;
    }
}

/// "Two delays on: each up to 217 ms": before an action that would shorten a delay. Shorten (to
/// 217 ms, then go ahead) or Cancel (nothing changes).
pub fn show_delay_cap_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(p) = tonex.delay_cap_prompt.as_ref() else { return };
    let long = tonex.delays_to_shorten(p.pending);
    if long.is_empty() {
        // The times were changed on the pedal meanwhile and fit now: nothing left to ask.
        out.push(Intent::Tonex(TonexIntent::DelayCapAnswer(true)));
        return;
    }
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-delay-cap-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 470.0));
        ui.heading(RichText::new("Two delays on: 435 ms of delay memory in all").color(theme::WARN));
        ui.add_space(6.0);
        ui.label("The two delays share the pedal's 435 ms of delay memory, and together they're set longer. To fit:");
        ui.add_space(4.0);
        for &(b, ms, p0) in &long {
            let sub = fx_sub_model(b, tonex.fx[b].model);
            let to = pod_midi::tonex::delay_time_ms(sub, p0);
            ui.label(RichText::new(format!("  •  the delay in the {} slot: {ms:.0} ms → {to:.0} ms", block_category_title(b))).strong());
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Shorten sets these times and goes ahead. Cancel changes nothing, so you can set the times yourself first.")
                .size(11.5)
                .color(theme::MUTED),
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Shorten").strong()).clicked() {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    if let Some(a) = answer {
        out.push(Intent::Tonex(TonexIntent::DelayCapAnswer(a)));
    }
}

fn dsp_block_budget_label(tonex: &TonexManager) -> &'static str {
    match tonex.audio_mode.map(|r| r.block_size) {
        Some(48) => "1.0 ms",
        Some(24) => "0.5 ms",
        _ => "0.25 ms",
    }
}

pub fn show_cpu_warn_popup(ctx: &egui::Context, tonex: &mut TonexManager) {
    let pedal = tonex.pedal_name();
    if !tonex.cpu_warn_popup {
        return;
    }
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("tonex-cpu-warn-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 430.0));
        ui.heading(RichText::new(format!("⚠ High {pedal} DSP CPU ({}%)", tonex.cpu_pct)).color(theme::ERR));
        ui.add_space(6.0);
        let blk_ms = dsp_block_budget_label(tonex);
        ui.label(format!(
            "{pedal} processes audio in {blk_ms} real-time blocks at 600 MHz. \
             Up to ~90-92% CPU is completely safe, but pushing past ~95% can cause occasional audio crackles or dropouts.",
        ));
        ui.add_space(6.0);
        let tip = if tonex
            .audio_mode
            .is_some_and(|r| r.can_switch() && r.mode == pod_midi::tonex::DspAudioMode::LowLatency)
        {
            "Tip: Bypassed effects cost 0% CPU. To free headroom, bypass an unused effect, disable NAM 2, or switch Audio mode to High Headroom in Output."
        } else {
            "Tip: Bypassed effects cost 0% CPU. To free headroom, bypass an unused effect or disable NAM 2."
        };
        ui.label(RichText::new(tip).size(11.5).color(theme::MUTED));
        ui.add_space(10.0);
        if ui.button(RichText::new("Got it").strong()).clicked() {
            close = true;
        }
    });
    if close || modal.should_close() {
        tonex.cpu_warn_popup = false;
    }
}

/// Left sidebar: Setlists + 16 Hardware Preset Slots.
/// The setlist sidebar of an expanded window (desktop, tablet sideways), unless hidden from the
/// Panels menu.
pub fn show_library(
    ctx: &egui::Context,
    shell: &mut CoreShell,
    layout: Layout,
    tonex: &mut TonexManager,
    midi: Midi,
    out: &mut Vec<Intent>,
) {
    if !openrig_core::widgets::panel_visible(ctx, "tonex_library") {
        return;
    }
    // Touch: wide enough for the finger-sized rows' ⋯ and ⠿.
    let (default_w, min_w) = if layout.touch { (300.0, 260.0) } else { (248.0, 200.0) };
    let panel = egui::SidePanel::left("tonex_library")
        .default_width(default_w)
        .width_range(min_w..=520.0)
        .resizable(true)
        .frame(egui::Frame::default().fill(theme::PANEL).inner_margin(12.0));
    panel.show(ctx, |ui| library_body(ui, shell, layout, tonex, midi, out));
}

/// The setlist and its 16 preset slots: the desktop sidebar, a tablet's drawer, a phone's
/// Presets pane. Fills `ui`'s rectangle.
pub fn library_body(ui: &mut egui::Ui, shell: &mut CoreShell, layout: Layout, tonex: &mut TonexManager, midi: Midi, out: &mut Vec<Intent>) {
            let pedal = tonex.pedal_name();
            // Isolate sidebar contents in a clipped `new_child` so no inner widget (TextEdit,
            // ComboBox, ScrollArea scrollbar, or dirty row) can ever expand SidePanel's width.
            let panel_body = ui.max_rect();
            ui.set_min_size(panel_body.size());
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("tonex_library_body")
                    .max_rect(panel_body)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            child.set_clip_rect(panel_body.expand(2.0).intersect(ui.clip_rect()));
            let ui = &mut child;
            let panel_w = panel_body.width();
            let touch = layout.touch;

            let connected = tonex.is_connected();
            let on_pedal = tonex.is_active_setlist_on_pedal();
            let cur_name = tonex.setlists[tonex.active_setlist].name.clone();
            let rename_id = egui::Id::new(("tonex_setlist_rename", tonex.active_setlist));
            let rename_focus_id = rename_id.with("focus");
            let renaming: Option<String> = ui.ctx().data(|d| d.get_temp(rename_id));

            // Header row: section label on the left, live pedal sync status on the right.
            ui.horizontal(|ui| {
                ui.set_width(panel_w);
                ui.label(
                    RichText::new("TONEX SETLISTS")
                        .size(10.5)
                        .strong()
                        .color(theme::MUTED),
                );
                if connected {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (badge_col, badge_txt, tip) = if on_pedal {
                            (
                                theme::OK,
                                "On pedal",
                                format!("This setlist is currently loaded on your connected {pedal}"),
                            )
                        } else {
                            (
                                theme::WARN,
                                "Not on pedal",
                                format!("This setlist is only selected on PC. Click Push to Pedal to send it to {pedal}."),
                            )
                        };
                        let _ = ui
                            .label(RichText::new(badge_txt).size(10.5).strong().color(badge_col))
                            .on_hover_text(tip);
                        let (dot_rect, _) = ui.allocate_exact_size(vec2(8.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.2, badge_col);
                    });
                }
            });
            ui.add_space(4.0);

            // Row 1: right-to-left so the compact action buttons stay pinned flush to the right
            // edge and the ComboBox (or inline rename input) takes the exact remaining width.
            let total_slots_hdr = tonex.slot_count();
            let row_h = if layout.touch { layout.target().max(24.0) } else { 24.0 };
            let btn_sq = if layout.touch { row_h } else { 26.0 };
            let row_gap = 4.0_f32;
            let row_right_pad = 4.0_f32;
            let usable_row_w = (panel_w - row_right_pad).max(120.0);
            ui.allocate_ui_with_layout(
                vec2(usable_row_w, row_h),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.set_max_width(usable_row_w);
                    ui.spacing_mut().item_spacing.x = row_gap;
                    let saved_pad = ui.spacing().button_padding;
                    if let Some(mut draft) = renaming {
                        ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                        let cancel = ui
                            .add_sized(vec2(btn_sq, row_h), egui::Button::new("✕"))
                            .on_hover_text("Cancel rename")
                            .clicked();
                        let ok = ui
                            .add_sized(vec2(btn_sq, row_h), egui::Button::new("✓"))
                            .on_hover_text("Save setlist name")
                            .clicked();
                        ui.spacing_mut().button_padding = saved_pad;
                        let edit_w = ui.available_width().max(60.0);
                        let field = TextField::singleline(&mut draft).title("Setlist name").hint("Setlist name").show_sized(ui, vec2(edit_w, row_h));
                        let resp = &field.response;
                        if ui.ctx().data_mut(|d| d.remove_temp::<bool>(rename_focus_id).unwrap_or(false)) {
                            resp.request_focus();
                            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
                                let n = draft.chars().count();
                                let all = egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(n),
                                );
                                state.cursor.set_char_range(Some(all));
                                state.store(ui.ctx(), resp.id);
                            }
                        }
                        let enter = field.submitted;
                        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape)) || field.cancelled;
                        if ok || enter {
                            let trimmed = draft.trim().to_string();
                            if !trimmed.is_empty() {
                                out.push(Intent::Tonex(TonexIntent::RenameSetlist {
                                    idx: tonex.active_setlist,
                                    name: trimmed,
                                }));
                            }
                            ui.ctx().data_mut(|d| d.remove::<String>(rename_id));
                        } else if cancel || esc {
                            ui.ctx().data_mut(|d| d.remove::<String>(rename_id));
                        } else {
                            ui.ctx().data_mut(|d| d.insert_temp(rename_id, draft));
                        }
                    } else {
                        ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                        let menu_btn = ui
                            .add_sized(vec2(btn_sq, row_h), egui::Button::new(""))
                            .on_hover_text("Rename or delete this setlist");
                        openrig_core::icons::paint_sized(
                            ui.painter(),
                            menu_btn.rect,
                            openrig_core::icons::Icon::More,
                            theme::TEXT,
                            15.0,
                        );
                        let menu_id = ui.make_persistent_id("tonex_setlist_more_menu");
                        if menu_btn.clicked() {
                            ui.memory_mut(|m| m.toggle_popup(menu_id));
                        }
                        egui::popup_below_widget(
                            ui,
                            menu_id,
                            &menu_btn,
                            egui::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                ui.set_min_width(200.0);
                                if ui.button("Rename setlist…").clicked() {
                                    ui.ctx().data_mut(|d| {
                                        d.insert_temp(rename_id, cur_name.clone());
                                        d.insert_temp(rename_focus_id, true);
                                    });
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                if connected {
                                    let pulling = tonex.pedal_pull_progress().is_some();
                                    if ui
                                        .add_enabled(!pulling, egui::Button::new("Import all from pedal"))
                                        .on_hover_text(format!("Imports all {total_slots_hdr} stored presets (captures, IRs, names, FX chains, per-type settings & MIDI map) into a new setlist without touching your existing setlists"))
                                        .clicked()
                                    {
                                        out.push(Intent::Tonex(TonexIntent::AskPullAllFromPedal));
                                        ui.memory_mut(|m| m.close_popup());
                                    }
                                    if ui
                                        .add_enabled(!pulling, egui::Button::new("Resync to pedal"))
                                        .on_hover_text(format!("Re-upload all saved captures & FX chains in this setlist to {pedal}"))
                                        .clicked()
                                    {
                                        out.push(Intent::Tonex(TonexIntent::PushAllSaved));
                                        ui.memory_mut(|m| m.close_popup());
                                    }
                                }
                                if tonex.setlists.len() > 1 {
                                    if ui
                                        .button(RichText::new("Delete setlist").color(theme::ERR))
                                        .clicked()
                                    {
                                        out.push(Intent::Tonex(TonexIntent::DeleteSetlist(
                                            tonex.active_setlist,
                                        )));
                                        ui.memory_mut(|m| m.close_popup());
                                    }
                                }
                                ui.separator();
                                ui.label(RichText::new("Current Setlist").size(10.5).strong().color(theme::MUTED));
                                if ui.button("Export Setlist… (.txsetlist)").on_hover_text(format!("Export this {total_slots_hdr}-slot setlist with all embedded NAM captures & Cab IRs")).clicked() {
                                    out.push(Intent::Tonex(TonexIntent::ExportSetlist));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                if ui.button("Import Setlist…").on_hover_text("Import a shared .txsetlist file as a new PC setlist bank").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::ImportSetlist));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                ui.separator();
                                ui.label(RichText::new("Complete Backup").size(10.5).strong().color(theme::MUTED));
                                if ui.button("Export Full Backup… (.txbackup)").on_hover_text("Export ALL setlists, presets, FX favorites, and embedded NAM/IR files").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::ExportFullBackup));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                if ui.button("Import Full Backup…").on_hover_text("Restore all setlists, presets, and FX favorites from a .txbackup file").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::ImportFullBackup));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                if ui.button("Open Auto-Backups Folder").on_hover_text("Open the automatic pre-update backups folder (snapshots saved before every app or firmware update)").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::OpenAutoBackupsFolder));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                ui.separator();
                                ui.label(RichText::new("Factory Showcase Bank").size(10.5).strong().color(theme::MUTED));
                                if ui.button("Restore \"Showcase\" Setlist").on_hover_text("Load/reset the 16-slot factory showcase rig bank (clean, crunch, fusion, prog metal, dual-amp stereo, bass bi-amp & more)").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::LoadArtistSetlist));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                                if ui
                                    .button("Starter pack… (TONE3000)")
                                    .on_hover_text("Sixteen well-known amp captures from TONE3000 as a setlist of their own, downloaded with your TONE3000 sign-in")
                                    .clicked()
                                {
                                    out.push(Intent::StarterPackOpen);
                                    ui.memory_mut(|m| m.close_popup());
                                }
                            },
                        );

                        if ui
                            .add_sized(vec2(btn_sq, row_h), egui::Button::new(RichText::new("+").size(15.0)))
                            .on_hover_text(format!("Create a new {total_slots_hdr}-slot setlist bank on PC"))
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::NewSetlist));
                        }

                        ui.spacing_mut().button_padding = saved_pad;
                        ui.spacing_mut().interact_size.y = row_h;
                        let combo_w = (usable_row_w - 2.0 * btn_sq - 2.0 * row_gap).max(60.0);
                        ui.allocate_ui_with_layout(
                            vec2(combo_w, row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_max_width(combo_w);
                                openrig_core::widgets::dynamic_combo_box(ui, "tonex_setlist_pick", tonex.setlists.len())
                                    .selected_text(&cur_name)
                                    .truncate()
                                    .width(combo_w)
                                    .show_ui(ui, |ui| {
                                        for (i, sl) in tonex.setlists.iter().enumerate() {
                                            let is_hw = connected && tonex.pedal_setlist == PedalSetlist::Known(i);
                                            let label = if is_hw {
                                                RichText::new(format!("●  {}", sl.name)).color(theme::OK)
                                            } else {
                                                RichText::new(&sl.name)
                                            };
                                            if ui.selectable_label(i == tonex.active_setlist, label).clicked() {
                                                out.push(Intent::Tonex(TonexIntent::SelectSetlist(i)));
                                            }
                                        }
                                    });
                            },
                        );
                    }
                },
            );

            // Viewing a setlist that is not the one on the pedal (e.g. right after a setlist switch,
            // + New or Import Setlist): what the pedal plays, what is on screen, and Push as the one
            // step forward. The card pulses a few times when it appears, then stays put: browsing
            // without pushing is a way of working, not a mistake. Offline it shows too (the pedal's
            // last known setlist is not this one, or unknown), with Push greyed out and why, so a
            // hint to push never points at a button that isn't there.
            let last_on_pedal = tonex.pedal_setlist.known();
            if (connected && !on_pedal) || (!connected && last_on_pedal != Some(tonex.active_setlist)) {
                ui.add_space(6.0);
                let other = if connected {
                    tonex.other_pedal_setlist().map(|(i, n)| (i, n.to_string()))
                } else {
                    last_on_pedal.and_then(|i| tonex.setlists.get(i).map(|sl| (i, sl.name.clone())))
                };
                let viewing = tonex.setlists[tonex.active_setlist].name.clone();
                let pulse = push_card_pulse(ui.ctx(), (tonex.active_setlist, other.as_ref().map(|o| o.0)));
                egui::Frame::NONE
                    .fill(Color32::from_rgb(48, 38, 22).lerp_to_gamma(Color32::from_rgb(86, 64, 24), pulse))
                    .stroke(Stroke::new(1.5_f32, theme::WARN.gamma_multiply(0.6 + 0.6 * pulse)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let inner_w = (panel_w - 18.0).max(80.0);
                        ui.set_width(inner_w);
                        let head = match &other {
                            _ if !connected => "Pedal not connected".to_string(),
                            Some((_, p_name)) => format!("Pedal plays \"{p_name}\""),
                            None => "Not on the pedal yet".to_string(),
                        };
                        ui.label(RichText::new(head).size(11.5).strong().color(theme::WARN));
                        ui.label(RichText::new(format!("You're viewing \"{viewing}\"")).size(11.0).color(theme::MUTED));
                        ui.add_space(5.0);
                        let pulling = tonex.pedal_pull_progress().is_some();
                        let push_btn = egui::Button::new(
                            RichText::new(format!("Push \"{}\" to Pedal", short_name(&viewing, 18)))
                                .size(12.0)
                                .strong()
                                .color(Color32::from_rgb(10, 36, 18)),
                        )
                        .fill(Color32::from_rgb(120, 222, 150))
                        .min_size(vec2(0.0, 26.0));
                        if ui
                            .add_enabled(connected && !pulling, push_btn)
                            .on_hover_text(format!("Uploads the presets of \"{viewing}\" (captures, IRs, FX chains) to {pedal}"))
                            .on_disabled_hover_text("Connect the pedal by USB first")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::PushAllSaved));
                        }
                        // Push skips this setlist's empty slots: the pedal keeps what it has there.
                        let replaced = match &other {
                            _ if !connected => "Connect the pedal by USB to push. Its presets are replaced by this setlist's; an empty slot here leaves the pedal's as it is.".to_string(),
                            Some((_, p_name)) => format!("Replaces the presets of \"{p_name}\" on the pedal; an empty slot here leaves the pedal's as it is."),
                            None => "Replaces the presets on the pedal; an empty slot here leaves the pedal's as it is.".to_string(),
                        };
                        ui.label(RichText::new(replaced).size(10.5).color(theme::MUTED));
                        ui.add_space(2.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            if connected && ui
                                .add_enabled_ui(!pulling, |ui| {
                                    openrig_core::widgets::action_link(
                                        ui,
                                        RichText::new("Pull from Pedal").size(11.0),
                                        theme::CYAN,
                                    )
                                })
                                .inner
                                .on_hover_text(format!("Imports all {total_slots_hdr} stored presets (captures, IRs, names, FX chains, per-type settings & MIDI map) into a new setlist without touching your existing setlists"))
                                .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::AskPullAllFromPedal));
                            }
                            if let Some((p_idx, ref p_name)) = other {
                                if openrig_core::widgets::action_link(
                                    ui,
                                    RichText::new("Switch back").size(11.0),
                                    theme::CYAN,
                                )
                                .on_hover_text(format!("Back to \"{p_name}\", the setlist on the pedal"))
                                .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SelectSetlist(p_idx)));
                                }
                            }
                        });
                    });
            }

            ui.add_space(10.0);
            let total_slots_sec = tonex.slot_count().min(tonex.presets().len());
            section(ui, &format!("{total_slots_sec} Hardware Preset Slots"));
            // Leave 14px on the right for the vertical scrollbar so rows sit cleanly beside it.
            let row_w = (panel_w - 14.0).max(120.0);
            let render_slots = |ui: &mut egui::Ui, tonex: &mut TonexManager, out: &mut Vec<Intent>, max_h: Option<f32>| {
                let total_slots = tonex.slot_count().min(tonex.presets().len());
                let num_banks = crate::tonex::num_banks_for_slots(total_slots);
                // TONEX Pedal: slots by its banks of three (01A, 01B, 01C, 02A…), as its display
                // numbers them; a page of 15 holds five.
                // Every setlist alike, a short one (16 presets) too, and offline: the banks are
                // the pedal's own (its display and footswitches), not the setlist's length.
                let pedal_banks = tonex.pedal_banks();
                let slot_num = |s: usize| if pedal_banks { crate::tonex::pedal_slot_label(s) } else { format!("{:02}", s + 1) };
                if tonex.preset_bank >= num_banks {
                    tonex.preset_bank = 0;
                }
                if total_slots > 16 {
                    let cur = tonex.preset_bank;
                    let start_n = cur * crate::tonex::BANK_SIZE + 1;
                    let end_n = ((cur + 1) * crate::tonex::BANK_SIZE).min(total_slots);
                    let cur_bank_label = tonex.setlists[tonex.active_setlist].bank_label(cur, total_slots, pedal_banks);
                    let cur_bank_custom = tonex.setlists[tonex.active_setlist]
                        .bank_names
                        .get(cur)
                        .cloned()
                        .unwrap_or_default();
                    let bank_rename_id = egui::Id::new(("tonex_bank_rename", tonex.active_setlist, cur));
                    let bank_rename_focus_id = bank_rename_id.with("focus");
                    let bank_renaming: Option<String> = ui.ctx().data(|d| d.get_temp(bank_rename_id));
                    let bank_row_w = (panel_w - row_right_pad).max(120.0);

                    let bank_row_layout = if bank_renaming.is_some() {
                        egui::Layout::right_to_left(egui::Align::Center)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.allocate_ui_with_layout(
                        vec2(bank_row_w, row_h),
                        bank_row_layout,
                        |ui| {
                            ui.set_max_width(bank_row_w);
                            ui.spacing_mut().item_spacing.x = row_gap;
                            let saved_pad = ui.spacing().button_padding;
                            if let Some(mut draft) = bank_renaming {
                                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                                let cancel = ui
                                    .add_sized(vec2(btn_sq, row_h), egui::Button::new("✕"))
                                    .on_hover_text("Cancel bank rename")
                                    .clicked();
                                let ok = ui
                                    .add_sized(vec2(btn_sq, row_h), egui::Button::new("✓"))
                                    .on_hover_text("Save bank name (empty resets to default)")
                                    .clicked();
                                ui.spacing_mut().button_padding = saved_pad;
                                let edit_w = (bank_row_w - 2.0 * btn_sq - 2.0 * row_gap).max(60.0);
                                let field = TextField::singleline(&mut draft)
                                    .title("Bank name")
                                    .hint("Bank name (empty = default)")
                                    .show_sized(ui, vec2(edit_w, row_h));
                                let resp = &field.response;
                                if ui.ctx().data_mut(|d| d.remove_temp::<bool>(bank_rename_focus_id).unwrap_or(false)) {
                                    resp.request_focus();
                                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
                                        let n = draft.chars().count();
                                        let all = egui::text::CCursorRange::two(
                                            egui::text::CCursor::new(0),
                                            egui::text::CCursor::new(n),
                                        );
                                        state.cursor.set_char_range(Some(all));
                                        state.store(ui.ctx(), resp.id);
                                    }
                                }
                                let enter = field.submitted;
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape)) || field.cancelled;
                                if ok || enter {
                                    out.push(Intent::Tonex(TonexIntent::RenameBank {
                                        bank: cur,
                                        name: draft.trim().to_string(),
                                    }));
                                    ui.ctx().data_mut(|d| d.remove::<String>(bank_rename_id));
                                } else if cancel || esc {
                                    ui.ctx().data_mut(|d| d.remove::<String>(bank_rename_id));
                                } else {
                                    ui.ctx().data_mut(|d| d.insert_temp(bank_rename_id, draft));
                                }
                            } else {
                                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                                let prev_target = Target::TonexPreviousBank;
                                let prev_info = midi_menu::info_published(ui.ctx(), &prev_target);
                                let prev_tip = match mapping_hint(&prev_info) {
                                    Some(k) => format!("Previous bank ({k})"),
                                    None => "Previous bank (right-click to map Key / MIDI)".to_string(),
                                };
                                let prev_btn = ui
                                    .add_sized(vec2(btn_sq, row_h), egui::Button::new("<"))
                                    .on_hover_text(prev_tip);
                                midi_menu::attach_with_published(&prev_btn, prev_target, out, |_, _| {});
                                if prev_btn.clicked() {
                                    out.push(Intent::Tonex(TonexIntent::StepBank { forward: false }));
                                }

                                ui.spacing_mut().button_padding = saved_pad;
                                ui.spacing_mut().interact_size.y = row_h;
                                let bank_combo_w = (bank_row_w - 3.0 * btn_sq - 3.0 * row_gap).max(40.0);
                                let bank_target = Target::TonexBank { bank: cur as u8 };
                                let bank_info = midi_menu::info_published(ui.ctx(), &bank_target);
                                let page = if pedal_banks {
                                    format!("Banks {:02}-{:02}", (start_n - 1) / crate::tonex::PEDAL_BANK_SLOTS + 1, (end_n.max(start_n) - 1) / crate::tonex::PEDAL_BANK_SLOTS + 1)
                                } else {
                                    format!("Bank {:02}", cur + 1)
                                };
                                let bank_tip = match mapping_hint(&bank_info) {
                                    Some(k) => format!("{page} (slots {start_n}-{end_n}) [{k}]"),
                                    None => format!("{page} (slots {start_n}-{end_n}) - right-click to map Key / MIDI"),
                                };
                                let combo_resp = ui
                                    .allocate_ui_with_layout(
                                        vec2(bank_combo_w, row_h),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(bank_combo_w);
                                            ui.set_max_width(bank_combo_w);
                                            ui.set_clip_rect(ui.max_rect().expand(1.0).intersect(ui.clip_rect()));
                                            openrig_core::widgets::dynamic_combo_box(ui, "tonex_bank_select", num_banks)
                                                .selected_text(&cur_bank_label)
                                                .truncate()
                                                .width(bank_combo_w)
                                                .show_ui(ui, |ui| {
                                                    for b in 0..num_banks {
                                                        let bs = b * crate::tonex::BANK_SIZE + 1;
                                                        let be = ((b + 1) * crate::tonex::BANK_SIZE).min(total_slots);
                                                        let b_lbl = tonex.setlists[tonex.active_setlist].bank_label(b, total_slots, pedal_banks);
                                                        let named = tonex.setlists[tonex.active_setlist]
                                                            .bank_names
                                                            .get(b)
                                                            .is_some_and(|s| !s.trim().is_empty());
                                                        let base = if named { format!("{b_lbl} ({bs}-{be})") } else { b_lbl };
                                                        // What the page holds: the used pages of 150 slots at a glance.
                                                        let item_text = match tonex.setlists[tonex.active_setlist].page_used(b) {
                                                            0 => format!("{base} · empty"),
                                                            1 => format!("{base} · 1 preset"),
                                                            u => format!("{base} · {u} presets"),
                                                        };
                                                        let b_target = Target::TonexBank { bank: b as u8 };
                                                        let b_info = midi_menu::info_published(ui.ctx(), &b_target);
                                                        let b_tip = match mapping_hint(&b_info) {
                                                            Some(k) => format!("Slots {bs}-{be} ({k})"),
                                                            None => format!("Slots {bs}-{be} (right-click to map Key / MIDI)"),
                                                        };
                                                        let item_r = ui
                                                            .selectable_label(cur == b, item_text)
                                                            .on_hover_text(b_tip);
                                                        midi_menu::attach_with_published(&item_r, b_target, out, |_, _| {});
                                                        if item_r.clicked() {
                                                            out.push(Intent::Tonex(TonexIntent::SelectBank(b)));
                                                        }
                                                    }
                                                })
                                                .response
                                        },
                                    )
                                    .inner
                                    .on_hover_text(bank_tip);
                                midi_menu::attach_with_published(&combo_resp, bank_target, out, |_, _| {});

                                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                                let next_target = Target::TonexNextBank;
                                let next_info = midi_menu::info_published(ui.ctx(), &next_target);
                                let next_tip = match mapping_hint(&next_info) {
                                    Some(k) => format!("Next bank ({k})"),
                                    None => "Next bank (right-click to map Key / MIDI)".to_string(),
                                };
                                let next_btn = ui
                                    .add_sized(vec2(btn_sq, row_h), egui::Button::new(">"))
                                    .on_hover_text(next_tip);
                                midi_menu::attach_with_published(&next_btn, next_target, out, |_, _| {});
                                if next_btn.clicked() {
                                    out.push(Intent::Tonex(TonexIntent::StepBank { forward: true }));
                                }

                                let more_btn = ui
                                    .add_sized(vec2(btn_sq, row_h), egui::Button::new(""))
                                    .on_hover_text("Rename bank or map Key / MIDI");
                                openrig_core::icons::paint_sized(
                                    ui.painter(),
                                    more_btn.rect,
                                    openrig_core::icons::Icon::More,
                                    theme::TEXT,
                                    15.0,
                                );
                                let bank_menu_id = ui.make_persistent_id("tonex_bank_more_menu");
                                if more_btn.clicked() {
                                    ui.memory_mut(|m| m.toggle_popup(bank_menu_id));
                                }
                                egui::popup_below_widget(
                                    ui,
                                    bank_menu_id,
                                    &more_btn,
                                    egui::PopupCloseBehavior::CloseOnClickOutside,
                                    |ui| {
                                        ui.set_min_width(200.0);
                                        if ui.button("Rename Bank…").clicked() {
                                            ui.ctx().data_mut(|d| {
                                                d.insert_temp(bank_rename_id, cur_bank_custom.clone());
                                                d.insert_temp(bank_rename_focus_id, true);
                                            });
                                            ui.memory_mut(|m| m.close_popup());
                                        }
                                        if ui
                                            .button(if pedal_banks {
                                                format!("Map {} to Key / MIDI…", tonex.setlists[tonex.active_setlist].bank_label(cur, total_slots, true))
                                            } else {
                                                format!("Map Bank {:02} to Key / MIDI…", cur + 1)
                                            })
                                            .clicked()
                                        {
                                            midi_menu::show_menu_open_for(
                                                ui.ctx(),
                                                Target::TonexBank { bank: cur as u8 },
                                            );
                                            ui.memory_mut(|m| m.close_popup());
                                        }
                                    },
                                );
                                ui.spacing_mut().button_padding = saved_pad;
                            }
                        },
                    );
                    ui.add_space(4.0);
                }
                {
                    let filter_row_w = (panel_w - row_right_pad).max(120.0);
                    ui.allocate_ui_with_layout(
                        vec2(filter_row_w, row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_max_width(filter_row_w);
                            ui.spacing_mut().item_spacing.x = row_gap;
                            let saved_pad = ui.spacing().button_padding;
                            ui.spacing_mut().button_padding = vec2(4.0, 2.0);

                            let prev_p_target = Target::TonexPreviousPreset;
                            let prev_p_info = midi_menu::info_published(ui.ctx(), &prev_p_target);
                            let prev_p_tip = match mapping_hint(&prev_p_info) {
                                Some(k) => format!("Previous preset ({k})"),
                                None => "Previous preset (right-click to map Key / MIDI)".to_string(),
                            };
                            let prev_p_btn = ui
                                .add_sized(vec2(btn_sq, row_h), egui::Button::new("<"))
                                .on_hover_text(prev_p_tip);
                            midi_menu::attach_with_published(&prev_p_btn, prev_p_target, out, |_, _| {});
                            if prev_p_btn.clicked() {
                                out.push(Intent::ControlAction(pod_midi::router::TonexAction::StepPreset { forward: false }));
                            }

                            let next_p_target = Target::TonexNextPreset;
                            let next_p_info = midi_menu::info_published(ui.ctx(), &next_p_target);
                            let next_p_tip = match mapping_hint(&next_p_info) {
                                Some(k) => format!("Next preset ({k})"),
                                None => "Next preset (right-click to map Key / MIDI)".to_string(),
                            };
                            let next_p_btn = ui
                                .add_sized(vec2(btn_sq, row_h), egui::Button::new(">"))
                                .on_hover_text(next_p_tip);
                            midi_menu::attach_with_published(&next_p_btn, next_p_target, out, |_, _| {});
                            if next_p_btn.clicked() {
                                out.push(Intent::ControlAction(pod_midi::router::TonexAction::StepPreset { forward: true }));
                            }

                            ui.spacing_mut().button_padding = saved_pad;
                            let filter_w = (filter_row_w - 2.0 * btn_sq - 2.0 * row_gap).max(56.0);
                            rig::preset_filter(ui, &mut tonex.preset_search, "Filter slots...", filter_w);
                        },
                    );
                    ui.add_space(4.0);
                }
                let query = tonex.preset_search.trim().to_ascii_lowercase();
                let (range_start, range_end) = if total_slots > 16 && query.is_empty() {
                    let s = tonex.preset_bank * crate::tonex::BANK_SIZE;
                    (s, (s + crate::tonex::BANK_SIZE).min(total_slots))
                } else {
                    (0, total_slots)
                };
            let mut sa = egui::ScrollArea::vertical()
                .id_salt("tonex_slots_scroll")
                .auto_shrink([true, false]);
            if let Some(h) = max_h {
                sa = sa.max_height(h);
            }
            sa.show(ui, |ui| {
                    let active = tonex.active_slot;
                    let selected = tonex.selected_slot;
                    let setlist_on_pedal = tonex.is_active_setlist_on_pedal();
                    let mut start_rename: Option<(u8, String)> = None;
                    let mut start_notes: Option<u8> = None;
                    for s in range_start..range_end {
                        let s_u8 = s as u8;
                        let is_active = setlist_on_pedal && active == s_u8;
                        let is_selected = selected == s_u8;
                        let is_dirty = setlist_on_pedal && tonex.is_slot_dirty(s_u8);
                        let is_renaming = tonex.renaming_slot.as_ref().is_some_and(|(rs, _, _)| *rs == s_u8);
                        let loaded_hw = setlist_on_pedal && tonex.slot_is_loaded(s);
                        let occupancy_unknown =
                            setlist_on_pedal && tonex.slot_count() > 16 && !tonex.slot_occupancy_confirmed(s);
                        let raw_name = tonex.presets()[s].name.clone();
                        if !query.is_empty() {
                            let num_str = format!("{}", s + 1);
                            let name_lc = raw_name.to_ascii_lowercase();
                            let bank_str = slot_num(s).to_ascii_lowercase();
                            if !num_str.contains(&query) && !name_lc.contains(&query) && !(pedal_banks && bank_str.contains(&query)) {
                                continue;
                            }
                        }
                        let notes = tonex.presets()[s].notes.trim().to_string();
                        // On a TONEX Pedal the row already starts with 07A: no second, 1-based number.
                        let what = if pedal_banks { String::new() } else { format!("Slot {} ", s + 1) };
                        let title = if raw_name.is_empty() {
                            if loaded_hw {
                                format!("{what}(Loaded)")
                            } else if occupancy_unknown {
                                format!("{what}(...)")
                            } else {
                                format!("{what}(Empty)")
                            }
                        } else {
                            raw_name.clone()
                        };
                        let (dot_color, _) = slot_pedal_led_color(tonex, s_u8);

                        let fill = if is_dirty {
                            Color32::from_rgb(62, 34, 36)
                        } else if is_active {
                            Color32::from_rgb(38, 56, 46)
                        } else if is_selected {
                            Color32::from_rgb(42, 46, 56)
                        } else {
                            Color32::TRANSPARENT
                        };
                        // Keep an active/selected 2 px outline even when a preset is modified
                        // (#51, credit @robbah99 PR #57).
                        let stroke = if is_active && is_dirty {
                            Stroke::new(2.0_f32, theme::OK)
                        } else if is_selected && is_dirty {
                            Stroke::new(2.0_f32, Color32::from_rgb(110, 145, 220))
                        } else if is_dirty {
                            Stroke::new(1.3_f32, theme::ERR)
                        } else if is_active {
                            Stroke::new(1.2_f32, theme::OK)
                        } else if is_selected {
                            Stroke::new(1.0_f32, Color32::from_rgb(110, 145, 220))
                        } else {
                            Stroke::NONE
                        };
                        let title_col = if is_dirty {
                            theme::ERR
                        } else if loaded_hw {
                            theme::TEXT
                        } else {
                            theme::MUTED
                        };
                        let display_title = if is_dirty { format!("{title} *") } else { title };
                        // Touch: finger-height rows, with ⋯ (the right-click menu) and ⠿ (drag to swap) at the end.
                        let row_h = match (touch, is_dirty) {
                            (false, false) => 28.0,
                            (false, true) => 56.0,
                            (true, false) => 48.0,
                            (true, true) => 92.0,
                        };

                        // Allocate exact fixed-width row rect and register click+drag UNDERNEATH
                        // the inline Save/Reset buttons & rename field so they receive input first.
                        if pedal_banks && query.is_empty() && s % crate::tonex::PEDAL_BANK_SLOTS == 0 {
                            // The pedal bank this row starts: its A/B/C follow under it.
                            let (hr, _) = ui.allocate_exact_size(vec2(row_w, 16.0), Sense::hover());
                            let p = ui.painter();
                            let g = p.layout_no_wrap(
                                format!("BANK {:02}", s / crate::tonex::PEDAL_BANK_SLOTS + 1),
                                egui::FontId::proportional(10.0),
                                theme::MUTED,
                            );
                            let ty = hr.bottom() - 2.0 - g.size().y;
                            let gw = g.size().x;
                            p.galley(pos2(hr.left() + 6.0, ty), g, theme::MUTED);
                            let ly = ty + 6.0;
                            p.hline(hr.left() + 12.0 + gw..=hr.right() - 4.0, ly, Stroke::new(1.0_f32, Color32::from_rgb(52, 56, 64)));
                        }
                        let (rect, _) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                        let row_id = ui.make_persistent_id(("tonex_slot_row", s));
                        let row_sense = if is_renaming {
                            Sense::hover()
                        } else if touch {
                            // A finger drag on the row scrolls the list; ⠿ moves it.
                            Sense::click()
                        } else {
                            Sense::click_and_drag()
                        };
                        let row_tip = "Click to select · Double-click to rename · Drag to swap · Right-click: Rename / Notes / Duplicate / Swap / Save / MIDI";
                        let resp = ui
                            .interact(rect, row_id, row_sense)
                            .on_hover_text(if notes.is_empty() { row_tip.to_owned() } else { format!("{notes}\n\n{row_tip}") });
                        let top_cy = rect.top() + if touch { 24.0 } else { 14.0 };
                        let more_rect = egui::Rect::from_center_size(pos2(rect.right() - 54.0, top_cy), vec2(40.0, 44.0));
                        let grip = (touch && !is_renaming).then(|| {
                            let grip_rect = egui::Rect::from_center_size(pos2(rect.right() - 17.0, top_cy), vec2(34.0, 44.0));
                            ui.interact(grip_rect, row_id.with("grip"), Sense::drag())
                        });
                        let drag_src = grip.as_ref().unwrap_or(&resp);
                        if !is_renaming {
                            drag_src.dnd_set_drag_payload(DraggedTonexSlot(s_u8));
                        }
                        if let Some(d) = resp.dnd_release_payload::<DraggedTonexSlot>() {
                            if d.0 != s_u8 {
                                out.push(Intent::Tonex(TonexIntent::SwapSlots { a: d.0, b: s_u8 }));
                            }
                        }
                        let dnd_hover = resp.dnd_hover_payload::<DraggedTonexSlot>().is_some_and(|d| d.0 != s_u8);
                        if !is_renaming && drag_src.dragged() {
                            if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tonex_slot_drag_ghost"));
                                let gp = ui.ctx().layer_painter(layer);
                                let ghost_txt = format!("{}  {}", slot_num(s), display_title);
                                let g = gp.layout_no_wrap(ghost_txt, egui::FontId::proportional(12.0), theme::TEXT);
                                let grect = egui::Rect::from_min_size(ptr + vec2(12.0, 10.0), g.size() + vec2(16.0, 10.0));
                                gp.rect_filled(grect, CornerRadius::same(6), Color32::from_rgba_unmultiplied(30, 34, 44, 235));
                                gp.rect_stroke(grect, CornerRadius::same(6), Stroke::new(1.2_f32, dot_color), egui::StrokeKind::Inside);
                                gp.galley(grect.min + vec2(8.0, 5.0), g, theme::TEXT);
                            }
                        }

                        let bg = if fill == Color32::TRANSPARENT && resp.hovered() {
                            theme::CARD_HOVER
                        } else {
                            fill
                        };
                        let painter = ui.painter();
                        if bg != Color32::TRANSPARENT {
                            painter.rect_filled(rect, CornerRadius::same(6), bg);
                        }
                        if dnd_hover {
                            painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.8_f32, theme::TEXT), egui::StrokeKind::Inside);
                        } else if stroke != Stroke::NONE {
                            painter.rect_stroke(rect, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);
                        }

                        // Top line (y centered at rect.top() + 14.0, 24.0 on touch): LED dot + slot num + scrolling name (or inline rename) + optional 2xNAM tag
                        if let Some(g) = &grip {
                            let col = if g.dragged() { theme::TEXT } else { theme::MUTED };
                            openrig_core::icons::paint_sized(painter, g.rect, openrig_core::icons::Icon::Grip, col, 16.0);
                        }
                        let dot_center = pos2(rect.left() + 13.0, top_cy);
                        let effective_dot = if !loaded_hw {
                            Color32::from_rgb(55, 58, 64)
                        } else {
                            dot_color
                        };
                        painter.circle_filled(dot_center, 4.5, effective_dot);
                        painter.text(
                            pos2(rect.left() + 24.0, top_cy),
                            egui::Align2::LEFT_CENTER,
                            slot_num(s),
                            egui::FontId::monospace(11.0),
                            if is_dirty { theme::ERR } else { theme::MUTED },
                        );

                        let title_left = rect.left() + if pedal_banks { 50.0 } else { 44.0 };
                        if is_renaming {
                            let edit_rect = egui::Rect::from_min_max(
                                pos2(title_left - 2.0, top_cy - 11.0),
                                pos2((rect.right() - 6.0).max(title_left + 20.0), top_cy + 11.0),
                            );
                            let mut finish_commit: Option<String> = None;
                            let mut finish_cancel = false;
                            if let Some((_, draft, just_opened)) = tonex.renaming_slot.as_mut() {
                                let edit_w = (edit_rect.width() - 8.0).max(20.0);
                                let field = TextField::singleline(&mut *draft)
                                    .title(format!("{} name", if pedal_banks { slot_num(s) } else { format!("Slot {}", s + 1) }))
                                    .hint(format!("{} name", if pedal_banks { slot_num(s) } else { format!("Slot {}", s + 1) }))
                                    .char_limit(48)
                                    .with(|te| te.font(egui::FontId::proportional(12.5)).desired_width(edit_w))
                                    .show_at(ui, edit_rect);
                                let r = &field.response;
                                let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                                if *just_opened {
                                    r.request_focus();
                                    *just_opened = false;
                                } else if esc || field.cancelled {
                                    finish_cancel = true;
                                } else if field.prompting {
                                    // Android's text dialog is up: still renaming.
                                } else if enter || field.submitted || r.clicked_elsewhere() || r.lost_focus() {
                                    finish_commit = Some(draft.trim().to_string());
                                }
                            }
                            if let Some(new_name) = finish_commit {
                                out.push(Intent::Tonex(TonexIntent::RenameSlot { slot: s_u8, name: new_name }));
                                tonex.renaming_slot = None;
                            } else if finish_cancel {
                                tonex.renaming_slot = None;
                            }
                        } else {
                            let mut title_right = rect.right() - if touch { 78.0 } else { 8.0 };
                            // Key and MIDI badges, the same shared widget every OpenRig app uses.
                            let map = midi_menu::info(ui.ctx(), &Target::TonexPreset { slot: s_u8 }, midi);
                            let used = openrig_core::widgets::paint_mapping_badges(painter, pos2(title_right, top_cy), true, map.key.as_deref(), map.effective_midi());
                            if used > 0.0 {
                                title_right = (title_right - used - 3.0).max(title_left);
                            }
                            if !notes.is_empty() {
                                painter.text(pos2(title_right, top_cy), egui::Align2::RIGHT_CENTER, "✎", egui::FontId::proportional(12.0), theme::MUTED);
                                title_right = (title_right - 16.0).max(title_left);
                            }

                            let title_rect = egui::Rect::from_min_max(
                                pos2(title_left, top_cy - 11.0),
                                pos2(title_right, top_cy + 11.0),
                            );
                            paint_scrolling_text(
                                ui,
                                title_rect,
                                &display_title,
                                egui::FontId::proportional(12.5),
                                title_col,
                            );
                        }

                        let mut row_action_clicked = false;
                        if is_dirty {
                            let bot_cy = rect.bottom() - if touch { 24.0 } else { 15.0 };
                            ui.painter().text(
                                pos2(rect.left() + 10.0, bot_cy),
                                egui::Align2::LEFT_CENTER,
                                "Unsaved",
                                egui::FontId::proportional(10.5),
                                theme::ERR,
                            );

                            let (btn_h, reset_w, save_w, btn_text) = if touch { (36.0, 80.0, 76.0, 14.0) } else { (20.0, 54.0, 50.0, 11.0) };
                            let reset_rect = egui::Rect::from_min_size(
                                pos2(rect.right() - 8.0 - reset_w, bot_cy - btn_h * 0.5),
                                vec2(reset_w, btn_h),
                            );
                            let save_rect = egui::Rect::from_min_size(
                                pos2(reset_rect.left() - 6.0 - save_w, bot_cy - btn_h * 0.5),
                                vec2(save_w, btn_h),
                            );

                            let save_resp = ui
                                .put(
                                    save_rect,
                                    egui::Button::new(RichText::new("Save").size(btn_text).strong().color(theme::OK))
                                        .wrap_mode(egui::TextWrapMode::Extend)
                                        .small(),
                                )
                                .on_hover_text(format!("Save current FX chain, order, and knobs to {pedal} (Ctrl+S)"));
                            if save_resp.clicked() {
                                out.push(Intent::Tonex(TonexIntent::SaveSlot(s_u8)));
                                row_action_clicked = true;
                            }

                            let reset_resp = ui
                                .put(
                                    reset_rect,
                                    egui::Button::new(RichText::new("Reset").size(btn_text).color(theme::WARN))
                                        .wrap_mode(egui::TextWrapMode::Extend)
                                        .small(),
                                )
                                .on_hover_text(format!("Discard unsaved edits and restore saved preset on {pedal}"));
                            if reset_resp.clicked() {
                                out.push(Intent::Tonex(TonexIntent::RevertSlot(s_u8)));
                                row_action_clicked = true;
                            }
                        }

                        if !is_renaming {
                            if resp.double_clicked() && !row_action_clicked {
                                start_rename = Some((s_u8, raw_name.clone()));
                            } else if resp.clicked() && !row_action_clicked {
                                out.push(Intent::Tonex(TonexIntent::SelectSlot(s_u8)));
                            }
                        }
                        let can_clear = tonex.can_clear_slot(s_u8);
                        if touch && !is_renaming {
                            let more = adaptive::more_button_over(ui, more_rect, ("tonex_slot_more", s));
                            if more.clicked() {
                                adaptive::open_context_menu(&resp, more.rect.left_bottom());
                            }
                        }
                        midi_menu::attach_with(&resp, Target::TonexPreset { slot: s_u8 }, midi, out, |ui, out| {
                            if ui.button("Rename").clicked() {
                                start_rename = Some((s_u8, raw_name.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Notes…").on_hover_text("Your own notes for this preset: song, cues, pickup… Shown in Stage view.").clicked() {
                                start_notes = Some(s_u8);
                                ui.close_menu();
                            }
                            if ui.button("Duplicate to Slot…").clicked() {
                                out.push(Intent::Tonex(TonexIntent::OpenDuplicateModal(s_u8)));
                                ui.close_menu();
                            }
                            let sc_cnt = tonex.saved_scene_count_of(s_u8);
                            if sc_cnt > 1 {
                                let cur_startup = tonex.startup_scene_of(s_u8);
                                ui.menu_button("Scenes", |ui| {
                                    ui.label(RichText::new("Load Scene Directly").size(11.0).strong().color(theme::MUTED));
                                    for sc in 0..sc_cnt {
                                        let sc_nm = tonex.saved_scene_display_name(s_u8, sc);
                                        let is_live = tonex.active_slot == s_u8 && tonex.active_scene() == sc;
                                        let lbl = if sc == cur_startup {
                                            format!("S{}: {sc_nm}  (Startup)", sc + 1)
                                        } else {
                                            format!("S{}: {sc_nm}", sc + 1)
                                        };
                                        if ui.selectable_label(is_live, lbl).clicked() {
                                            out.push(Intent::Tonex(TonexIntent::SelectSlotScene {
                                                slot: s_u8,
                                                scene: sc as u8,
                                            }));
                                            ui.close_menu();
                                        }
                                    }
                                    ui.separator();
                                    ui.label(
                                        RichText::new("Set Startup Scene (without switching)")
                                            .size(11.0)
                                            .strong()
                                            .color(theme::MUTED),
                                    );
                                    let can_startup = tonex.can_set_startup_scene(s_u8);
                                    for sc in 0..sc_cnt {
                                        let sc_nm = tonex.saved_scene_display_name(s_u8, sc);
                                        let is_start = sc == cur_startup;
                                        let can_pick = !is_start && can_startup.is_ok();
                                        let disabled_why = if is_start {
                                            "Already the Startup Scene for this preset"
                                        } else {
                                            can_startup.err().unwrap_or("")
                                        };
                                        if ui
                                            .add_enabled(
                                                can_pick,
                                                egui::SelectableLabel::new(
                                                    is_start,
                                                    format!("Startup -> S{}: {sc_nm}", sc + 1),
                                                ),
                                            )
                                            .on_hover_text(
                                                "Pre-set which scene loads when you switch to this preset later (does not change live sound)",
                                            )
                                            .on_disabled_hover_text(disabled_why)
                                            .clicked()
                                        {
                                            out.push(Intent::Tonex(TonexIntent::SetStartupScene {
                                                slot: s_u8,
                                                scene: sc as u8,
                                            }));
                                            ui.close_menu();
                                        }
                                    }
                                });
                            }
                            let blocked = tonex.swap_blocked();
                            let swap = ui
                                .add_enabled(blocked.is_none(), egui::Button::new("Swap with…"))
                                .on_hover_text("Trade places with a preset in any setlist. In this one you can also drag it there")
                                .on_disabled_hover_text(blocked.unwrap_or_default());
                            if swap.clicked() {
                                out.push(Intent::Tonex(TonexIntent::OpenSwapModal(s_u8)));
                                ui.close_menu();
                            }
                            if ui
                                .button("Save Current Rig Here")
                                .on_hover_text("Copy the rig you're playing now, unsaved edits included, into this slot: settings, captures and cab IRs")
                                .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::AskSaveRigHere(s_u8)));
                                ui.close_menu();
                            }
                            if tonex.is_connected() {
                                let busy = tonex.pedal_pull_progress().is_some();
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Pull Slot from Pedal…"))
                                    .on_hover_text(format!("Overwrite this preset slot with what is stored on {pedal} (including NAM capture & Cab IR)"))
                                    .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::AskPullSlotFromPedal(s_u8)));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Push Slot to Pedal"))
                                    .on_hover_text(format!("Send just this single preset (capture, IR & FX chain) to {pedal}"))
                                    .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::PushSlotToPedal(s_u8)));
                                    ui.close_menu();
                                }
                            }
                            let clear = ui.add_enabled(can_clear, egui::Button::new("Clear Preset…"));
                            let clear = if s_u8 == 0 {
                                clear.on_disabled_hover_text("Slot 1 stays: OpenRig copies it into the slots it fills")
                            } else if !can_clear {
                                clear.on_disabled_hover_text("This slot is already empty")
                            } else {
                                clear.on_hover_text("Empty this slot in OpenRig and on the pedal: the footswitch skips it")
                            };
                            if clear.clicked() {
                                out.push(Intent::Tonex(TonexIntent::AskClearSlot(s_u8)));
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Export Preset… (.txpreset)").on_hover_text("Export this single preset with embedded NAM captures & Cab IRs").clicked() {
                                out.push(Intent::Tonex(TonexIntent::ExportPreset(s_u8)));
                                ui.close_menu();
                            }
                            if ui.button("Import Preset Here…").on_hover_text("Import a shared .txpreset bundle into this slot").clicked() {
                                out.push(Intent::Tonex(TonexIntent::ImportPreset(s_u8)));
                                ui.close_menu();
                            }
                            ui.separator();
                        });
                    }
                    if let Some((slot, name)) = start_rename {
                        tonex.renaming_slot = Some((slot, name, true));
                    }
                    if let Some(slot) = start_notes {
                        tonex.editing_notes = Some((tonex.active_setlist, slot, tonex.presets()[slot as usize].notes.clone()));
                    }
                });
            };
            if shell.show_welcome() {
                // Reserve bottom height for the one-time welcome card (with NAM/TONE3000 credits)
                // so the preset list clips and scrolls cleanly above it without overlapping the header.
                let slots_h = (ui.available_height() - 252.0).max(120.0);
                render_slots(ui, tonex, out, Some(slots_h));
                ui.add_space(6.0);
                shell.show_welcome_card(ui);
            } else {
                render_slots(ui, tonex, out, None);
            }
}

/// "Clear Preset…" asks first: Clear empties the slot (in OpenRig and on the pedal), Cancel or
/// Escape changes nothing.
pub fn show_clear_slot_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(slot) = tonex.clear_prompt else { return };
    let idx = (slot as usize).min(tonex.presets().len().saturating_sub(1));
    let p = &tonex.presets()[idx];
    let title = if p.name.trim().is_empty() { format!("slot {}", idx + 1) } else { format!("\"{}\"", p.name.trim()) };
    let on_pedal = tonex.is_active_setlist_on_pedal();
    let old_fw = on_pedal && !tonex.pedal_fw().clears_slots();
    let mut answer: Option<bool> = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-clear-slot-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 440.0));
        ui.heading(RichText::new(format!("Clear {title}?")).color(theme::WARN));
        ui.add_space(6.0);
        let mut gone = vec!["its name, captures and IRs", "its effect settings"];
        if on_pedal && !old_fw {
            gone.push("the preset on the pedal: the footswitch skips the slot");
        }
        for g in gone {
            ui.label(format!("  •  {g}"));
        }
        ui.add_space(6.0);
        let note = if old_fw {
            "The pedal's firmware is older than v1.3.49: the preset stays on the pedal until another one goes in this slot."
        } else {
            "Your capture and IR files stay on your computer. Export the preset first to keep it."
        };
        ui.label(RichText::new(note).size(11.5).color(theme::MUTED));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Clear").strong().color(theme::ERR)).clicked() {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    match answer {
        Some(true) => out.push(Intent::Tonex(TonexIntent::ClearSlot(slot))),
        Some(false) => out.push(Intent::Tonex(TonexIntent::CancelClearSlot)),
        None => {}
    }
}

/// "Save Current Rig Here" on a filled slot asks before it replaces what is there.
pub fn show_save_here_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(slot) = tonex.save_here_prompt else { return };
    let there = tonex.presets().get(slot as usize).map(|p| p.name.trim()).filter(|n| !n.is_empty());
    let heading = match there {
        Some(name) => format!("Replace \"{name}\" in slot {}?", slot as usize + 1),
        None => format!("Replace slot {}?", slot as usize + 1),
    };
    let dialog = rig::ConfirmDialog { id: egui::Id::new("tonex-save-here"), heading: &heading, confirm: "Replace", blocked: None };
    let answer = dialog.show(ctx, |ui| {
        ui.label("The rig you're playing now goes into this slot: settings, captures and cab IRs, unsaved edits included. The slot keeps its name.");
        ui.add_space(6.0);
        let note = "The preset you're on doesn't change. To keep what is in the slot now, export it first.";
        ui.label(RichText::new(note).size(11.5).color(theme::MUTED));
    });
    match answer {
        Some(rig::Answer::Done(())) => out.push(Intent::Tonex(TonexIntent::SaveRigHere(slot))),
        Some(rig::Answer::Cancel) => out.push(Intent::Tonex(TonexIntent::CancelSaveRigHere)),
        None => {}
    }
}

/// Asks before a full backup takes the place of everything in the app.
pub fn show_restore_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let Some(prompt) = &tonex.restore_prompt else { return };
    let heading = format!("Replace everything with \"{}\"?", prompt.file_name);
    let dialog = rig::ConfirmDialog { id: egui::Id::new("tonex-restore-backup"), heading: &heading, confirm: "Replace", blocked: None };
    let answer = dialog.show(ctx, |ui| {
        ui.label(format!("The backup holds {}. What is in OpenRig now goes: {}.", prompt.brings, prompt.replaces));
        let n = tonex.unsaved_preset_count();
        if n > 0 {
            let lost = format!("Unsaved edits in {n} preset{} are lost.", if n == 1 { "" } else { "s" });
            ui.label(RichText::new(lost).color(theme::WARN));
        }
        ui.add_space(6.0);
        let note = "OpenRig keeps a copy of your saved presets first (setlist menu, Open Auto-Backups Folder). The pedal doesn't change until you push a setlist to it.";
        ui.label(RichText::new(note).size(11.5).color(theme::MUTED));
    });
    match answer {
        Some(rig::Answer::Done(())) => out.push(Intent::Tonex(TonexIntent::RestoreBackup)),
        Some(rig::Answer::Cancel) => out.push(Intent::Tonex(TonexIntent::CancelRestoreBackup)),
        None => {}
    }
}

/// Confirmation modal shown before pulling a preset or full setlist from ToneX One (#45):
/// asks whether to overwrite the active preset / setlist in place or create a new setlist.
pub fn show_pull_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    let Some(prompt) = tonex.pull_prompt else { return };
    let sl_name = tonex
        .setlists
        .get(tonex.active_setlist)
        .map_or("current setlist", |s| s.name.as_str());
    let mut picked: Option<TonexIntent> = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-pull-confirm-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 460.0));
        match prompt {
            crate::tonex::PullPrompt::Setlist => {
                ui.heading(RichText::new(format!("Pull Setlist from {pedal}?")).color(theme::WARN));
                ui.add_space(6.0);
                ui.label(format!(
                    "Do you want to overwrite your current setlist \"{sl_name}\" with the 16 presets on {pedal}, or import them as a new setlist?"
                ));
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(RichText::new(format!("Overwrite \"{sl_name}\"")).strong().color(theme::WARN))
                        .clicked()
                    {
                        picked = Some(TonexIntent::PullAllFromPedalOverwrite);
                    }
                    if ui.button("Import as New Setlist").clicked() {
                        picked = Some(TonexIntent::PullAllFromPedal);
                    }
                    if ui.button("Cancel").clicked() {
                        picked = Some(TonexIntent::CancelPullPrompt);
                    }
                });
            }
            crate::tonex::PullPrompt::Slot(slot) => {
                let idx = (slot as usize).min(tonex.presets().len().saturating_sub(1));
                let p = &tonex.presets()[idx];
                let slot_label = if p.name.trim().is_empty() {
                    format!("Slot {}", idx + 1)
                } else {
                    format!("Slot {} (\"{}\")", idx + 1, p.name.trim())
                };
                ui.heading(RichText::new(format!("Overwrite {slot_label}?")).color(theme::WARN));
                ui.add_space(6.0);
                ui.label(format!(
                    "This will replace {slot_label} in \"{sl_name}\" with the preset stored on {pedal} (including its NAM capture and Cab IR)."
                ));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Overwrite Preset").strong().color(theme::WARN)).clicked() {
                        picked = Some(TonexIntent::PullSlotFromPedal(slot));
                    }
                    if ui.button("Cancel").clicked() {
                        picked = Some(TonexIntent::CancelPullPrompt);
                    }
                });
            }
        }
    });
    if modal.should_close() && picked.is_none() {
        picked = Some(TonexIntent::CancelPullPrompt);
    }
    if let Some(intent) = picked {
        out.push(Intent::Tonex(intent));
    }
}

/// Confirmation modal shown before pushing a browsed setlist onto the pedal when the pedal's
/// currently loaded setlist still has unsaved in-session drafts.
pub fn show_push_setlist_popup(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    let Some(prompt) = tonex.push_setlist_prompt.as_ref() else { return };
    let target_name = tonex
        .setlists
        .get(prompt.target_setlist)
        .map_or("new setlist", |sl| sl.name.as_str());
    let pedal_name = tonex
        .setlists
        .get(prompt.pedal_setlist)
        .map_or("current setlist", |sl| sl.name.as_str());
    let slots_label = tonex
        .setlist_dirty_slots(prompt.pedal_setlist)
        .iter()
        .map(|s| format!("Slot {}", s + 1))
        .collect::<Vec<_>>()
        .join(", ");
    enum Action {
        SaveAndPush,
        DiscardAndPush,
        Cancel,
    }
    let mut action: Option<Action> = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-push-setlist-popup")).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 460.0));
        ui.heading(RichText::new(format!("Push \"{target_name}\" to {pedal}?")).color(theme::WARN));
        ui.add_space(6.0);
        ui.label(format!(
            "\"{pedal_name}\" still has unsaved edits on {slots_label}."
        ));
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Pushing replaces all 16 slots on {pedal}. Save those edits to \"{pedal_name}\" first, or discard them?"
            ))
            .size(12.0)
            .color(theme::MUTED),
        );
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(RichText::new("Save & Push").strong().color(theme::OK))
                .clicked()
            {
                action = Some(Action::SaveAndPush);
            }
            if ui
                .button(RichText::new("Discard & Push").strong().color(theme::WARN))
                .clicked()
            {
                action = Some(Action::DiscardAndPush);
            }
            if ui.button("Cancel").clicked() {
                action = Some(Action::Cancel);
            }
        });
    });
    if modal.should_close() && action.is_none() {
        action = Some(Action::Cancel);
    }
    match action {
        Some(Action::SaveAndPush) => {
            out.push(Intent::Tonex(TonexIntent::ConfirmPushSetlist { save_pedal_drafts: true }));
        }
        Some(Action::DiscardAndPush) => {
            out.push(Intent::Tonex(TonexIntent::ConfirmPushSetlist { save_pedal_drafts: false }));
        }
        Some(Action::Cancel) => {
            out.push(Intent::Tonex(TonexIntent::CancelPushSetlist));
        }
        None => {}
    }
}

/// Modal editor for a preset's notes (`TonexManager::editing_notes`).
pub fn show_notes_dialog(ctx: &egui::Context, tonex: &mut TonexManager, out: &mut Vec<Intent>) {
    let Some((setlist, slot, mut draft)) = tonex.editing_notes.take() else { return };
    let slots = tonex.setlists.get(setlist).map(|sl| sl.slots.as_slice()).unwrap_or_default();
    let idx = (slot as usize).min(slots.len().max(1) - 1);
    let title = match slots.get(idx).map_or("", |p| p.name.as_str()) {
        "" => format!("Slot {:02}", idx + 1),
        name => format!("{:02} \"{name}\"", idx + 1),
    };
    let about = "Song, cues, capo, which pickup… Shown in Stage view. Saved with the preset and its exports; nothing goes to the pedal.";
    let id = egui::Id::new(("tonex-notes-dialog", setlist, slot));
    match rig::notes_dialog(ctx, id, &title, about, &mut draft) {
        Some(Answer::Done(notes)) => out.push(Intent::Tonex(TonexIntent::SetSlotNotes { setlist, slot, notes })),
        Some(Answer::Cancel) => {}
        None => tonex.editing_notes = Some((setlist, slot, draft)),
    }
}

/// Modal dialog asking which Setlist & Slot to duplicate a ToneX One preset into.
pub fn show_duplicate_dialog(ctx: &egui::Context, tonex: &mut TonexManager, out: &mut Vec<Intent>) {
    let Some(mut draft) = tonex.dup_modal.take() else { return };
    let src_idx = (draft.src_slot as usize).min(tonex.presets().len().saturating_sub(1));
    let src_title = match tonex.presets()[src_idx].name.as_str() {
        "" => format!("Slot {:02}", src_idx + 1),
        name => name.to_string(),
    };
    let set_lists: Vec<String> = tonex.setlists.iter().map(|s| s.name.clone()).collect();
    let dialog = rig::DuplicateDialog {
        id: egui::Id::new("tonex-duplicate-dialog"),
        heading: &format!("Duplicate Slot {:02} \"{src_title}\" to…", src_idx + 1),
        about: "Pick destination preset slot (copies NAM 1, NAM 2, Cab IRs, Split routing, and full 14-block FX chain):",
        name_len: 24,
        set_lists: &set_lists,
    };
    match dialog.show(ctx, &mut draft.to, |set_list| slot_choices(tonex, draft.src_slot, set_list)) {
        Some(Answer::Done(slot)) => out.push(Intent::Tonex(TonexIntent::DuplicateSlot {
            src_slot: draft.src_slot,
            dst_setlist: draft.to.set_list,
            dst_slot: slot as u8,
            name: draft.to.name,
        })),
        Some(Answer::Cancel) => {}
        None => tonex.dup_modal = Some(draft),
    }
}

/// Asks which preset, in any setlist, one trades places with ("Swap with…").
pub fn show_swap_dialog(ctx: &egui::Context, tonex: &mut TonexManager, out: &mut Vec<Intent>) {
    let Some(mut draft) = tonex.swap_modal.take() else { return };
    let slot = draft.src_slot;
    let title = match tonex.presets().get(slot as usize).map_or("", |p| p.name.trim()) {
        "" => String::new(),
        name => format!(" \"{name}\""),
    };
    let set_lists: Vec<String> = tonex.setlists.iter().map(|s| s.name.clone()).collect();
    let dialog = rig::SlotDialog {
        id: egui::Id::new("tonex-swap-dialog"),
        heading: &format!("Swap Slot {:02}{title} with…", slot + 1),
        about: "Pick the preset to trade places with. Captures, cab IRs, notes and unsaved edits move along.",
        set_lists: &set_lists,
    };
    match dialog.show(ctx, &mut draft.with, |set_list| slot_choices(tonex, slot, set_list)) {
        Some(Answer::Done(with)) => out.push(Intent::Tonex(if draft.with.set_list == tonex.active_setlist {
            TonexIntent::SwapSlots { a: slot, b: with as u8 }
        } else {
            TonexIntent::SwapWithSetlist { slot, setlist: draft.with.set_list, with: with as u8 }
        })),
        Some(Answer::Cancel) => {}
        None => tonex.swap_modal = Some(draft),
    }
}

/// The slots of a setlist, as the duplicate and swap dialogs offer them.
fn slot_choices(tonex: &TonexManager, src_slot: u8, set_list: usize) -> Vec<rig::SlotChoice> {
    let Some(setlist) = tonex.setlists.get(set_list) else { return Vec::new() };
    let on_pedal = set_list == tonex.active_setlist;
    let slot = |(s, p): (usize, &crate::tonex::TonexPreset)| {
        let loaded = on_pedal && tonex.slot_is_loaded(s);
        let unknown = on_pedal
            && tonex.is_active_setlist_on_pedal()
            && tonex.slot_count() > 16
            && !tonex.slot_occupancy_confirmed(s);
        let shown = match (p.name.as_str(), loaded, unknown) {
            ("", true, _) => format!("Slot {} (Loaded)", s + 1),
            ("", _, true) => "(...)".to_string(),
            ("", ..) => "(Empty)".to_string(),
            (name, ..) => name.to_string(),
        };
        rig::SlotChoice {
            number: format!("{:02}", s + 1),
            shown,
            outline: loaded.then(|| slot_pedal_led_color(tonex, s as u8).0.gamma_multiply(0.65)),
            muted: p.name.is_empty() && unknown,
            enabled: !(on_pedal && s as u8 == src_slot),
        }
    };
    setlist.slots.iter().take(tonex.slot_count()).enumerate().map(slot).collect()
}

/// Which part of the rig [`show_workspace`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspacePane {
    /// Rig controls, chain and settings, as the Panels menu shows them (desktop, tablets).
    All,
    /// A phone's Chain pane: rig controls and the chain.
    Chain,
    /// A phone's Edit pane: the settings of the selected block(s).
    Edit,
}

/// The rig, or the part of it `pane` asks for: a top strip, the signal flow and the inspector stack.
pub fn show_workspace(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    layout: Layout,
    pane: WorkspacePane,
    tonex: &mut TonexManager,
    midi: Midi,
    out: &mut Vec<Intent>,
) {
    let pedal = tonex.pedal_name();
    knob_menu::publish(ctx, tonex);
    midi_menu::publish(ctx, midi);
    unsaved::publish(ctx, tonex);
    let connected = tonex.is_connected();
    let audio_st = tonex.audio_status();
    let (in_peak, out_peak) = tonex.audio_peaks();
    let live_anim = audio_st.listen_active
        || audio_st.input_active
        || tonex.tuner_active
        || tonex.pedal_pull_progress().is_some()
        || in_peak > 0.002
        || out_peak > 0.002;
    if live_anim {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    } else if connected {
        // MIDI telemetry wakes the UI immediately via Waker; keep a gentle 250 ms fallback when silent.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    let edit_only = pane == WorkspacePane::Edit;
    if let Some(err) = tonex.error.as_ref().filter(|_| !edit_only) {
        ui.label(RichText::new(err).color(theme::ERR));
    }

    if let Some((done, total)) = tonex.pedal_pull_progress() {
        egui::Frame::NONE
            .fill(theme::OK.gamma_multiply(0.14))
            .stroke(Stroke::new(1.0_f32, theme::OK.gamma_multiply(0.55)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!(
                            "Importing presets from {pedal} ({done} / {total})…"
                        ))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT),
                    );
                });
            });
        ui.add_space(4.0);
    } else if let Some(count) = tonex.show_fresh_pull_prompt() {
        egui::Frame::NONE
            .fill(theme::OK.gamma_multiply(0.14))
            .stroke(Stroke::new(1.0_f32, theme::OK.gamma_multiply(0.55)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "This {pedal} has {} stored. Import them into OpenRig?",
                            if count == 1 { "1 preset".to_string() } else { format!("{count} presets") }
                        ))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT),
                    );
                    if ui
                        .small_button("Import all from pedal")
                        .on_hover_text(format!("Imports all 16 presets (captures, IRs, names, FX chains, per-type settings & MIDI map) from {pedal} into OpenRig"))
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::AskPullAllFromPedal));
                    }
                    if ui.small_button("Dismiss").clicked() {
                        out.push(Intent::Tonex(TonexIntent::DismissFreshPedalPrompt));
                    }
                });
            });
        ui.add_space(4.0);
    }

    if !edit_only && tonex.is_browsing_other_setlist() {
        let active_name = &tonex.setlists[tonex.active_setlist].name;
        let other = tonex.other_pedal_setlist().map(|(i, n)| (i, n.to_string()));
        let msg = if let Some((_, ref p_name)) = other {
            format!("Browsing \"{active_name}\" - {pedal} is still playing \"{p_name}\"")
        } else {
            format!("Browsing \"{active_name}\" - not loaded on {pedal} yet")
        };
        let pulling = tonex.pedal_pull_progress().is_some();
        egui::Frame::NONE
            .fill(theme::WARN.gamma_multiply(0.14))
            .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.55)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(msg).size(11.5).strong().color(theme::WARN));
                    if ui
                        .add_enabled(
                            !pulling,
                            egui::Button::new(RichText::new("Push to Pedal").size(11.5).strong().color(theme::WARN)),
                        )
                        .on_hover_text(format!("Upload all saved presets in this setlist to {pedal}"))
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::PushAllSaved));
                    }
                    if let Some((p_idx, _)) = other {
                        if ui
                            .small_button("Switch back")
                            .on_hover_text(format!("Return to the setlist currently loaded on {pedal}"))
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::SelectSetlist(p_idx)));
                        }
                    }
                });
            });
        ui.add_space(4.0);
    }

    if !edit_only && tonex.slot_sync_state() == crate::tonex::SlotSyncState::PedalDiffersFromPc {
        let slot = tonex.active_slot;
        egui::Frame::NONE
            .fill(theme::WARN.gamma_multiply(0.14))
            .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.55)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Pedal slot {} differs from your saved PC preset",
                            slot + 1
                        ))
                        .size(11.5)
                        .strong()
                        .color(theme::WARN),
                    );
                    if ui
                        .small_button("Save Pedal → PC")
                        .on_hover_text(format!("Update this PC preset to match what is stored on {pedal}"))
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::AskPullSlotFromPedal(slot)));
                    }
                    if ui
                        .small_button("Load PC → Pedal")
                        .on_hover_text(format!("Send your saved PC preset to {pedal} (replaces pedal slot)"))
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::PushSlotToPedal(slot)));
                    }
                });
            });
        ui.add_space(4.0);
    }

    // Hardware bar: play controls on the first row; Footswitch / Cycle LED / Pedal knobs on the next.
    let (in_peak, out_peak) = tonex.audio_peaks();
    let show_toolbar = match pane {
        WorkspacePane::All => openrig_core::widgets::panel_visible(ctx, "tonex_toolbar"),
        WorkspacePane::Chain => true,
        WorkspacePane::Edit => false,
    };
    // A phone shows the play controls; the pedal's rows (footswitch, LED, knobs, looper) open from "Pedal".
    let pedal_open_id = egui::Id::new("tonex_phone_pedal_rows");
    let pedal_open = ctx.data(|d| d.get_temp::<bool>(pedal_open_id)).unwrap_or(false);
    let pedal_rows = !layout.compact() || pedal_open;
    if show_toolbar {
    rig::toolbar::toolbar(ui, |ui| {
            rig::toolbar::row(ui, |ui| {
                // Master Bypass
                let byp_lbl = if tonex.bypass { "Bypass: ON (Clean DI)" } else { "Rig Active" };
                let byp_btn = ui
                    .add(egui::Button::new(RichText::new(byp_lbl).strong().size(12.0).color(if tonex.bypass { theme::WARN } else { theme::OK })))
                    .on_hover_text(format!("Master Bypass for the entire {pedal} chain · right-click: Map Key / MIDI"));
                if byp_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleBypass));
                }
                midi_menu::attach(&byp_btn, Target::TonexBypass, midi, out);

                ui.separator();
                let tr_on = tonex.trails_enabled;
                let tr_btn = ui
                    .add(egui::Button::new(RichText::new(if tr_on { "Trails: ON" } else { "Trails: OFF" }).size(11.5).color(if tr_on { theme::OK } else { theme::MUTED })))
                    .on_hover_text("Delay & Reverb Spillover / Trails · right-click: Map Key / MIDI");
                if tr_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TRAILS, value: if tr_on { 0 } else { 127 } }));
                }
                midi_menu::attach(&tr_btn, Target::TonexTrails, midi, out);

                if let Some(auto) = tonex.autosave {
                    let on = auto.enabled;
                    let label = RichText::new(if on { "Auto-save: ON" } else { "Auto-save: OFF" })
                        .size(11.5)
                        .color(if on && auto.writable { theme::OK } else { theme::MUTED });
                    let hover = if auto.writable {
                        "Saves edits made on the pedal (its knobs, or a MIDI controller plugged into it) by \
                         itself, once the knobs settle and you stop playing.\n\
                         While OpenRig is connected, Save here works as usual and the pedal doesn't auto-save; \
                         presets it saved on its own are taken in when OpenRig connects.\n\
                         On the pedal: tap ALT 5 times (green = on, red = off).\n\
                         Right-click: Map Key / MIDI"
                            .to_owned()
                    } else {
                        autosave_unavailable_hover(tonex)
                    };
                    // Not disabled when it can't write: a disabled button opens no right-click
                    // menu. It looks muted (label colour) and a click does nothing then.
                    let btn = ui.add(egui::Button::new(label)).on_hover_text(hover);
                    if btn.clicked() && auto.writable {
                        out.push(Intent::Tonex(TonexIntent::SetAutosave(!on)));
                    }
                    midi_menu::attach(&btn, Target::TonexAutosave, midi, out);
                }

                let tun_on = tonex.tuner_active;
                let tun_btn = ui
                    .add(egui::Button::new(RichText::new(if tun_on { "Tuner: ON" } else { "Tuner" }).strong().size(11.5).color(if tun_on { Color32::from_rgb(65, 225, 235) } else { theme::TEXT })))
                    .on_hover_text("Onboard Chromatic Guitar Tuner · right-click: Map Key / MIDI");
                if tun_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER, value: if tun_on { 0 } else { 127 } }));
                }
                midi_menu::attach(&tun_btn, Target::TonexTuner, midi, out);
                pedal_lock_button(ui, tonex, midi, out);

                // A/B Tone Compare (kept together with its × exit button so they never split rows)
                let (ab_btn, exit) = rig::toolbar::ab_compare(ui, tonex.ab_compare.as_ref().map(|ab| ab.listening_b));
                let ab_btn = ab_btn.on_hover_text("A/B Tone Compare: click once to snapshot Reference B, then tweak your rig and click again to flip A ↔ B · right-click: Map Key / MIDI");
                if ab_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleAbCompare));
                }
                midi_menu::attach(&ab_btn, Target::TonexAbCompare, midi, out);
                if exit {
                    out.push(Intent::Tonex(TonexIntent::ClearAbCompare));
                }

                // Tap Tempo + editable BPM
                let tap_btn = ui
                    .add(egui::Button::new(RichText::new("Tap").strong().size(11.5).color(theme::TEXT)))
                    .on_hover_text(if tonex.pedal_fw().tempo() {
                        "Tap rhythmically to set BPM for synced Delay / Mod 1 / Mod 2. The pedal keeps the tempo, and a MIDI button mapped to Tap works on the pedal alone · right-click: Map Key / MIDI"
                    } else {
                        "Tap rhythmically to set BPM for synced Delay / Mod 1 / Mod 2. Works only while OpenRig runs: update the pedal's firmware (v1.3.52) so the pedal keeps the tempo by itself · right-click: Map Key / MIDI"
                    });
                if tap_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::TapTempo));
                }
                midi_menu::attach(&tap_btn, Target::TonexTapTempo, midi, out);
                let beat_supported = tonex.has_beat_clock();
                let beat_btn = ui
                    .add_enabled(
                        beat_supported,
                        egui::Button::new(RichText::new("Beat 1").strong().size(11.5).color(theme::TEXT)),
                    )
                    .on_hover_text("Reset the pedal's exact beat clock to Beat 1 (downbeat sync) for tempo-synced Tremolo and Slicer · right-click: Map Key / MIDI")
                    .on_disabled_hover_text("Beat One needs a connected pedal on firmware v1.4.7 or newer.");
                if beat_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::BeatOne));
                }
                midi_menu::attach(&beat_btn, Target::TonexBeatOne, midi, out);
                let mut bpm_val = tonex.bpm;
                let mut bpm_resp = drag_value(ui, &mut bpm_val, 40.0..=240.0, "Tempo (BPM)", |d| d.speed(0.5).max_decimals(0).suffix(" BPM"))
                    .on_hover_text("Drag, scroll wheel (±1 BPM), or double-click to type exact BPM (40–240)");
                apply_wheel_f32(ui, &mut bpm_resp, &mut bpm_val, 40.0..=240.0, 1.0);
                if bpm_resp.changed() {
                    out.push(Intent::Tonex(TonexIntent::SetBpm(bpm_val)));
                }
                if layout.compact() {
                    if openrig_core::widgets::choice_chip(
                        ui,
                        pedal_open,
                        if pedal_open { "Pedal ▴" } else { "Pedal ▾" },
                        theme::CYAN,
                    )
                    .clicked()
                    {
                        ctx.data_mut(|d| d.insert_temp(pedal_open_id, !pedal_open));
                    }
                }
            });

            if pedal_rows {
            rig::toolbar::row(ui, |ui| {
                if tonex.stomp_mode == 2 && tonex.ext_led_mode != 0 {
                    // Extended Cycle: pedal LEDs show the step's bank color & 4-LED pattern.
                    let (_, step_info) = slot_pedal_led_color(tonex, tonex.selected_slot);
                    if let Some((step, mask)) = step_info {
                        let led_col_alt = ext_alt_color(
                            tonex,
                            step,
                            tonex.ext_led_mode,
                            tonex.selected_slot,
                            ext_step_leds(step, tonex.ext_led_mode, &tonex.ext_bank_colors).1,
                        );
                        let letter = (b'A' + step as u8) as char;
                        // The pedal's four lights, drawn like the colour swatches (same dot, same gap).
                        let mut group = openrig_core::widgets::choice_label(ui, &format!("Cycle {letter}:")).rect;
                        let bank_col = ext_step_leds(step, tonex.ext_led_mode, &tonex.ext_bank_colors).1;
                        for bit in 0..4u8 {
                            let lit = (mask & (1u8 << bit)) != 0;
                            let c = if bit == 3 { led_col_alt } else { bank_col };
                            let (r, _) = led_dot(ui, if lit { c } else { LED_DOT_OFF }, Sense::hover());
                            group = group.union(r.rect);
                        }
                        let resp = ui
                            .interact(group, ui.id().with("cycle_step_leds"), Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Pedal LEDs follow the Extended Cycle bank color — click to configure Cycle Steps");
                        if resp.clicked() {
                            tonex.show_hardware_drawer = true;
                            tonex.show_knob_drawer = false;
                            tonex.show_looper_drawer = false;
                        }
                    } else if openrig_core::widgets::action_link(
                        ui,
                        RichText::new("Cycle: Not in Cycle").size(11.0),
                        theme::CYAN,
                    )
                    .on_hover_text(if let Some(limit) = tonex.fs_opts_cfg.bank_cycle_limit() {
                        format!("The footswitch cycles through the first {limit} slots of the bank. Click to change how many.")
                    } else {
                        "Assign this slot to a Cycle Step to give it a bank LED color".into()
                    })
                    .clicked()
                    {
                        tonex.show_hardware_drawer = true;
                        tonex.show_knob_drawer = false;
                        tonex.show_looper_drawer = false;
                    }
                    // 3-light mode: ALT shows the preset's own colour, so it's set right here, after a
                    // separator so the swatches don't read as the step lights. The other modes have
                    // no colour control: there the lights show the step and nothing shows the preset.
                    if tonex.ext_led_mode == 4 {
                        ui.separator();
                        openrig_core::widgets::choice_label(ui, "ALT:")
                            .on_hover_text("In 3-light mode ALT shows this preset's own colour");
                        preset_color_swatches(ui, tonex, out);
                    }
                } else {
                    openrig_core::widgets::choice_label(ui, "LED:");
                    preset_color_swatches(ui, tonex, out);
                }

                ui.separator();
                let is_pedal = tonex.pedal_banks();
                let mode_summary = if is_pedal {
                    match tonex.stomp_mode {
                        1 => "Footswitch: Stomp (A/B/C)".into(),
                        3 => "Footswitch: Looper".into(),
                        _ => "Footswitch: Preset (A/B/C)".into(),
                    }
                } else {
                    match tonex.stomp_mode {
                        0 => format!("Footswitch: A/B ({:02}↔{:02})", tonex.ab_slot_a + 1, tonex.ab_slot_b + 1),
                        1 => "Footswitch: Stomp Bypass".into(),
                        2 => match tonex.fs_opts_cfg.bank_cycle_limit() {
                            None => format!("Footswitch: Cycle ({})", tonex.ext_count),
                            Some(n) if n < crate::tonex::BANK_SIZE => format!("Footswitch: Cycle (first {n} of this bank)"),
                            Some(_) => "Footswitch: Cycle (this bank)".into(),
                        },
                        3 => "Footswitch: Looper".into(),
                        _ => "Footswitch: Pedalboard".into(),
                    }
                };
                let arrow = if tonex.show_hardware_drawer { "▴" } else { "▾" };
                let hw_btn = openrig_core::widgets::choice_chip(
                    ui,
                    tonex.show_hardware_drawer,
                    format!("{mode_summary} {arrow}"),
                    theme::CYAN,
                )
                .on_hover_text(if is_pedal {
                    "Configure Preset / Stomp / Looper modes, FS A / B / C stomp switches, and EXT CONTROL jack"
                } else {
                    "Configure physical Footswitch mode, Extended Cycle banks, Hold Action, and Tuner stomp options"
                });
                if hw_btn.clicked() {
                    tonex.show_hardware_drawer = !tonex.show_hardware_drawer;
                    if tonex.show_hardware_drawer {
                        tonex.show_knob_drawer = false;
                        tonex.show_looper_drawer = false;
                    }
                }
                knob_menu::toolbar_button(ui, tonex);
                if tonex.fw_ver.is_none_or(|v| v >= (1, 3, 20)) {
                    let arrow = if tonex.show_looper_drawer { "▴" } else { "▾" };
                    let (label, col) = looper_fold_label(tonex, arrow);
                    let lp_text = if !tonex.show_looper_drawer && col != theme::TEXT {
                        egui::WidgetText::from(RichText::new(label).color(col))
                    } else {
                        egui::WidgetText::from(label)
                    };
                    let lp_btn = openrig_core::widgets::choice_chip(ui, tonex.show_looper_drawer, lp_text, theme::CYAN)
                        .on_hover_text("Show or hide the 3-loop SDRAM looper. Loops keep running while folded.");
                    if lp_btn.clicked() {
                        tonex.show_looper_drawer = !tonex.show_looper_drawer;
                        if tonex.show_looper_drawer {
                            tonex.show_hardware_drawer = false;
                            tonex.show_knob_drawer = false;
                        }
                    }
                }
            });
            }

            if tonex.tuner_active {
                ui.add_space(6.0);
                show_tuner_bar(ui, tonex, out);
            }

            if pedal_rows && tonex.show_hardware_drawer {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                let is_pedal = tonex.pedal_banks();
                if is_pedal {
                    ui.label(
                        RichText::new("On the pedal: hold the MODEL encoder for 0.8 s to cycle Preset -> Stomp -> Looper. In Stomp mode, FS A / B / C act as per-preset stompboxes while presets switch via MIDI or the PRESET encoder.")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        openrig_core::widgets::choice_label(ui, "Footswitch:");
                        let mut mode = match tonex.stomp_mode {
                            1 => 1u8,
                            3 => 3u8,
                            _ => 0u8,
                        };
                        let m_prev = mode;
                        let pr_r = chip_value(ui, &mut mode, 0, "Preset (A/B/C)", theme::CYAN)
                            .on_hover_text("FS A / B / C recall bank presets; A+B / B+C step banks · right-click: Map Key");
                        midi_menu::attach(&pr_r, Target::TonexStompMode { mode: 0 }, midi, out);
                        let stomp_ok = tonex.supports_pedal_fs();
                        ui.add_enabled_ui(stomp_ok, |ui| {
                            let st_r = chip_value(ui, &mut mode, 1, "Stomp (A/B/C)", theme::CYAN)
                                .on_hover_text("FS A / B / C act as freely assignable per-preset stompboxes (recall presets via MIDI or PRESET encoder) · right-click: Map Key")
                                .on_disabled_hover_text("Needs pedal firmware v1.4.39 or newer (Firmware window).");
                            midi_menu::attach(&st_r, Target::TonexStompMode { mode: 1 }, midi, out);
                        });
                        if tonex.fw_ver.is_none_or(|v| v >= (1, 3, 20)) {
                            let lp_r = chip_value(ui, &mut mode, 3, "Looper", theme::CYAN)
                                .on_hover_text("FS A / B / C control loops 1-3; B+C stops all; hold 1 s clears · right-click: Map Key");
                            midi_menu::attach(&lp_r, Target::TonexStompMode { mode: 3 }, midi, out);
                        }
                        if mode != m_prev {
                            let cc_val = match mode { 0 => 0, 1 => 45, 3 => 100, _ => 0 };
                            out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_STOMP_MODE, value: cc_val }));
                        }
                        ui.separator();
                        openrig_core::widgets::choice_label(ui, "Hold FS B (1.2s):");
                        let mut fsb_hold = if tonex.stomp_hold_action == 1 { 1u8 } else { 0u8 };
                        let fsb_prev = fsb_hold;
                        chip_value(ui, &mut fsb_hold, 0, "Tuner", theme::CYAN)
                            .on_hover_text("In Preset mode (Release trigger): hold FS B 1.2 s -> Chromatic Tuner (FS A = Bypass, FS C = Tuner)");
                        chip_value(ui, &mut fsb_hold, 1, "Bypass", theme::CYAN)
                            .on_hover_text("In Preset mode (Release trigger): hold FS B 1.2 s -> Toggle Bypass");
                        if fsb_hold != fsb_prev {
                            out.push(Intent::Tonex(TonexIntent::SetCc {
                                cc: CC_STOMP_HOLD_ACT,
                                value: if fsb_hold == 1 { 127 } else { 0 },
                            }));
                        }
                        ui.separator();
                        let mut mute_tuner = tonex.tuner_mute;
                        if ui
                            .checkbox(&mut mute_tuner, RichText::new("Mute in Tuner").size(11.5).color(theme::MUTED))
                            .on_hover_text("Mute output while tuning")
                            .changed()
                        {
                            out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_MUTE, value: if mute_tuner { 127 } else { 0 } }));
                        }
                    });
                    ui.add_space(6.0);
                    show_pedal_stomp_fs_editor(ui, tonex, out);
                    ui.add_space(6.0);
                    footswitch_options(ui, tonex, out);
                } else {
                for line in [
                    "On the pedal: hold ALT and tap the stomp switch to change the footswitch mode. The white light shows the mode, like the dots below.",
                    "With a controller plugged into the pedal, holding ALT also binds the controller button you press to the current preset.",
                ] {
                    ui.label(RichText::new(line).size(11.0).color(theme::MUTED));
                }
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    openrig_core::widgets::choice_label(ui, "Footswitch:");
                    let mut mode = tonex.stomp_mode;
                    let m_prev = mode;
                    footswitch_mode_dots(ui, 0);
                    let ab_r = chip_value(ui, &mut mode, 0, "A/B Dual", theme::CYAN)
                        .on_hover_text("Tap: Slot A <-> Slot B · hold 0.6 s and let go: bypass · right-click: Map Key");
                    midi_menu::attach(&ab_r, Target::TonexStompMode { mode: 0 }, midi, out);
                    footswitch_mode_dots(ui, 1);
                    let st_r = chip_value(ui, &mut mode, 1, "Stomp Bypass", theme::CYAN)
                        .on_hover_text("Tap: bypass · hold 0.6 s and let go: next preset (previous while ALT blinks) · right-click: Map Key");
                    midi_menu::attach(&st_r, Target::TonexStompMode { mode: 1 }, midi, out);
                    footswitch_mode_dots(ui, 2);
                    let ex_r = chip_value(ui, &mut mode, 2, "Extended Cycle (A/B/C…)", theme::CYAN)
                        .on_hover_text("Tap: next step of a 2..16 preset cycle, with 4-LED bank indicator · hold 0.6 s and let go: bypass · right-click: Map Key");
                    midi_menu::attach(&ex_r, Target::TonexStompMode { mode: 2 }, midi, out);
                    if tonex.fw_ver.is_none_or(|v| v >= (1, 3, 20)) {
                        footswitch_mode_dots(ui, 3);
                        let lp_r = chip_value(ui, &mut mode, 3, "Looper", theme::CYAN)
                            .on_hover_text("Tap: record, play, or mute the selected loop · tap ALT: next loop · Volume sets loop level · right-click: Map Key");
                        midi_menu::attach(&lp_r, Target::TonexStompMode { mode: 3 }, midi, out);
                    }
                    if tonex.fw_ver.is_none_or(|v| v >= (1, 3, 27)) {
                        footswitch_mode_dots(ui, 4);
                        let lights = if tonex.fw_ver.is_none_or(|v| v >= pod_midi::tonex::PB_POSITION_LEDS_FW) {
                            " · Bass/Mid/Treble lights: where the focused block is (Bass, Mid, Treble, all three; green for blocks 1-4, then yellow, magenta, blue), blinking while it is off"
                        } else {
                            ""
                        };
                        let pb_r = chip_value(ui, &mut mode, 4, "Pedalboard", theme::CYAN).on_hover_text(format!(
                            "Tap: step through FX/Amp/Cab slots · hold 0.6 s: toggle focused slot ON/OFF · Bass/Mid/Treble/Main edit focused slot's 4 parameters (ALT Main = Volume){lights} · right-click: Map Key"
                        ));
                        midi_menu::attach(&pb_r, Target::TonexStompMode { mode: 4 }, midi, out);
                    }
                    if mode != m_prev {
                        let cc_val = match mode { 0 => 0, 1 => 45, 2 => 75, 3 => 100, _ => 127 };
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_STOMP_MODE, value: cc_val }));
                    }

                    if tonex.stomp_mode == 0 {
                        ui.add_space(4.0);
                        let presets = tonex.presets();
                        let total = tonex.slot_count().min(presets.len());
                        let label_for = |s: u8| -> String {
                            let idx = (s as usize).min(total.saturating_sub(1));
                            let n = &presets[idx].name;
                            if n.is_empty() { format!("Slot {:02}", idx + 1) } else { format!("{:02}: {}", idx + 1, n) }
                        };
                        ui.label(RichText::new("A:").size(11.5).strong().color(theme::OK));
                        egui::ComboBox::from_id_salt("tonex_ab_a")
                            .selected_text(label_for(tonex.ab_slot_a))
                            .fit_width(ui, 120.0)
                            .show_ui(ui, |ui| {
                                for s in 0..total as u8 {
                                    if ui.selectable_label(tonex.ab_slot_a == s, label_for(s)).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_AB_SLOT_A, value: s }));
                                    }
                                }
                            });
                        ui.label(RichText::new("B:").size(11.5).strong().color(Color32::from_rgb(245, 165, 65)));
                        egui::ComboBox::from_id_salt("tonex_ab_b")
                            .selected_text(label_for(tonex.ab_slot_b))
                            .fit_width(ui, 120.0)
                            .show_ui(ui, |ui| {
                                for s in 0..total as u8 {
                                    if ui.selectable_label(tonex.ab_slot_b == s, label_for(s)).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_AB_SLOT_B, value: s }));
                                    }
                                }
                            });
                    }

                    ui.separator();
                    openrig_core::widgets::choice_label(ui, "Hold Stomp 3s:");
                    let mut hold_choice = if !tonex.tuner_hold_enabled {
                        2u8
                    } else if tonex.stomp_hold_action == 1 {
                        1u8
                    } else {
                        0u8
                    };
                    let hc_prev = hold_choice;
                    chip_value(ui, &mut hold_choice, 0, "Tuner", theme::CYAN)
                        .on_hover_text("Hold stomp 3 seconds -> Chromatic Tuner");
                    chip_value(ui, &mut hold_choice, 1, "Bypass", theme::CYAN)
                        .on_hover_text("Hold stomp 3 seconds -> Toggle Bypass (kept on the pedal)");
                    chip_value(ui, &mut hold_choice, 2, "Off", theme::CYAN)
                        .on_hover_text("Disable 3-second stomp hold action");
                    if hold_choice != hc_prev {
                        match hold_choice {
                            0 => {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_HOLD, value: 127 }));
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_STOMP_HOLD_ACT, value: 0 }));
                            }
                            1 => {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_HOLD, value: 127 }));
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_STOMP_HOLD_ACT, value: 127 }));
                            }
                            _ => {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_HOLD, value: 0 }));
                            }
                        }
                    }
                    let mut mute_tuner = tonex.tuner_mute;
                    if ui
                        .checkbox(&mut mute_tuner, RichText::new("Mute in Tuner").size(11.5).color(theme::MUTED))
                        .on_hover_text("Mute output while tuning")
                        .changed()
                    {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_MUTE, value: if mute_tuner { 127 } else { 0 } }));
                    }
                });

                if tonex.stomp_mode == 2 {
                    ui.add_space(6.0);
                    show_ext_cycle_config(ui, tonex, out);
                }
                if tonex.stomp_mode == 4 {
                    ui.add_space(6.0);
                    show_pb_focus_picker(ui, tonex, out);
                }
                ui.add_space(6.0);
                show_v16_footswitch_controls(ui, tonex, out);
                }
            }

            if pedal_rows && tonex.show_knob_drawer {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                knob_menu::drawer(ui, tonex, out);
            }

            if pedal_rows && tonex.show_looper_drawer && tonex.fw_ver.is_none_or(|v| v >= (1, 3, 20)) {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                show_looper_drawer(ui, tonex, midi, out);
            }
        });
    } else if tonex.tuner_active && !edit_only {
        rig::toolbar::toolbar(ui, |ui| {
            show_tuner_bar(ui, tonex, out);
        });
    }

    if tonex.cpu_pct >= 90 && !tonex.cpu_warn_suppressed() && !edit_only {
        ui.add_space(6.0);
        let blk_ms = dsp_block_budget_label(tonex);
        let hint = if tonex
            .audio_mode
            .is_some_and(|r| r.can_switch() && r.mode == pod_midi::tonex::DspAudioMode::LowLatency)
        {
            "Bypass an effect, disable NAM 2, or switch to High Headroom in Output."
        } else {
            "Bypass an effect or disable NAM 2 for more headroom."
        };
        rig::toolbar::high_load_banner(
            ui,
            &format!(
                "⚠ High DSP CPU ({}%): approaching {pedal}'s {blk_ms} real-time budget - audio may crackle/drop out above ~95%. {hint}",
                tonex.cpu_pct
            ),
        );
    }

    let (show_flow, show_inspector) = match pane {
        WorkspacePane::All => (
            openrig_core::widgets::panel_visible(ctx, "tonex_flow"),
            openrig_core::widgets::panel_visible(ctx, "tonex_inspector"),
        ),
        WorkspacePane::Chain => (true, false),
        WorkspacePane::Edit => (false, true),
    };

    if !show_flow && !show_inspector {
        return;
    }
    if layout.compact() {
        // A phone: sliders take what the settings cards leave beside their name and value columns
        // (name 128, value 64, card margins and gaps ~64), so no card is wider than the screen.
        ui.spacing_mut().slider_width = (ui.available_width() - 256.0).clamp(80.0, 160.0);
    }

    // 2. Signal flow (its "Blocks:" line sits right under the toolbar, in what was an 8 px gap) and 3. inspector stack: the shared OpenRig rig screen (openrig_core::rig).
    let flow_title = match (tonex.split.enabled, layout.touch) {
        (true, false) => "Signal Flow · 2-Path Parallel Split (Drag Blocks Across PRE / Path A / Path B / POST)",
        (false, false) => "Signal Flow (Click IN / FX / OUT to Edit · Drag to Reorder · Right-Click or Del to Delete)",
        (true, true) => "Signal Flow · 2-Path Split (hold & drag blocks across PRE / A / B / POST)",
        (false, true) => "Signal Flow (tap a block to edit · hold & drag to reorder)",
    };
    let in_active = connected || audio_st.input_active;
    let out_active = connected || audio_st.listen_active;
    let view = flow_view(tonex, in_peak, out_peak, in_active, out_active);
    let mut filter = tonex.inspector_filter;
    let split_cfg = tonex.split;

    let draw_flow_header = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
        let count = tonex.scene_count();
        let active = tonex.active_scene();
        let active_slot = tonex.active_slot;
        let startup_scene = tonex.startup_scene_of(active_slot);
        let is_pedal = tonex.has_pedal_footswitches();
        let pfs = tonex.v16_extras.pedal_fs.sanitized();
        let tabs: Vec<rig::SceneTab> = (0..count)
            .map(|idx| {
                let target_cur = Target::TonexScene { scene: idx as u8 };
                let target_jump = Target::TonexSlotScene { slot: active_slot, scene: idx as u8 };
                let info_cur = midi_menu::info(ui.ctx(), &target_cur, midi);
                let info_jump = midi_menu::info(ui.ctx(), &target_jump, midi);
                let mut badges = Vec::new();
                for info in [&info_cur, &info_jump] {
                    if let Some(k) = &info.key {
                        if !badges.contains(k) {
                            badges.push(k.clone());
                        }
                    }
                    if let Some(m) = info.effective_midi() {
                        if !badges.iter().any(|b| b == m) {
                            badges.push(m.to_string());
                        }
                    }
                }
                if is_pedal {
                    for (fs_i, lbl) in ["FS A", "FS B", "FS C"].iter().enumerate() {
                        if pfs.switches[fs_i].act == pod_midi::tonex::PEDAL_FS_SCENE
                            && pfs.switches[fs_i].arg == idx as u8
                        {
                            badges.push((*lbl).to_string());
                        }
                    }
                    let ext_cnt = tonex.fs_opts_cfg.ext_switch_count();
                    for (ext_i, lbl) in ["Ext 1", "Ext 2"].iter().enumerate().take(ext_cnt) {
                        if pfs.ext_switches[ext_i].act == pod_midi::tonex::PEDAL_FS_SCENE
                            && pfs.ext_switches[ext_i].arg == idx as u8
                        {
                            badges.push((*lbl).to_string());
                        }
                    }
                }
                let raw_name = tonex.scene_raw_name(idx).to_string();
                let name = tonex.scene_display_name(idx);
                let unsaved = tonex.scene_is_unsaved(idx);
                let is_startup = idx == startup_scene;
                let mut tags = Vec::new();
                if is_startup && count > 1 {
                    tags.push("Startup Scene");
                }
                if unsaved {
                    tags.push("unsaved");
                }
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", tags.join(", "))
                };
                let map_targets = if is_pedal {
                    "Key, MIDI, Footswitch, or Knob"
                } else {
                    "Key, MIDI, or Knob"
                };
                let hover = format!(
                    "{name}{tag_str} - click to switch gaplessly · double-click to rename · right-click to set startup, duplicate/delete, or map {map_targets}"
                );
                rig::SceneTab { name, raw_name, unsaved, is_startup, badges, hover }
            })
            .collect();

        struct TonexSceneTabsHost<'a, 'm> {
            tonex: &'a TonexManager,
            midi: Midi<'m>,
            events: Vec<Intent>,
        }
        impl rig::SceneTabHost for TonexSceneTabsHost<'_, '_> {
            fn event(&mut self, ev: rig::SceneTabEvent) {
                match ev {
                    rig::SceneTabEvent::Select(i) => {
                        self.events.push(Intent::Tonex(TonexIntent::SelectScene(i as u8)));
                    }
                    rig::SceneTabEvent::Add { copy_from } => {
                        self.events.push(Intent::Tonex(TonexIntent::AddScene {
                            copy_from: copy_from.map(|i| i as u8),
                        }));
                    }
                    rig::SceneTabEvent::Delete(i) => {
                        self.events.push(Intent::Tonex(TonexIntent::DeleteScene(i as u8)));
                    }
                    rig::SceneTabEvent::Rename { idx, name } => {
                        self.events.push(Intent::Tonex(TonexIntent::RenameScene { idx: idx as u8, name }));
                    }
                }
            }
            fn tab_menu(&mut self, ui: &mut egui::Ui, idx: usize) {
                show_scene_tab_menu(ui, self.tonex, self.midi, idx, &mut self.events);
            }
        }

        let hint = if flow_title.contains("tap") {
            "Tap to edit · Hold & drag to reorder"
        } else {
            "Click to edit · Drag to reorder · Right-click for menu"
        };
        let mut sc_host = TonexSceneTabsHost { tonex, midi, events: Vec::new() };
        rig::flow_title_bar_with_scenes(
            ui,
            &view,
            &tabs,
            active,
            pod_midi::tonex_scenes::SCENE_MAX_COUNT,
            pod_midi::tonex_scenes::SCENE_NAME_LEN,
            hint,
            &mut sc_host,
            |ui| {
                let sp_on = split_cfg.enabled;
                let sp_btn = ui
                    .add(egui::Button::new(
                        RichText::new(if sp_on { "Split A/B: ON" } else { "Split A/B" })
                            .strong()
                            .size(11.5)
                            .color(if sp_on { Color32::from_rgb(75, 200, 220) } else { theme::MUTED }),
                    ))
                    .on_hover_text("Toggle 2-Path Parallel Split/Merge routing (run dual amps, dual stereo Cab IRs, or Crossover bi-amp) · right-click: Map Key / MIDI");
                if sp_btn.clicked() {
                    let mut sp = split_cfg;
                    sp.enabled = !sp.enabled;
                    out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
                }
                midi_menu::attach(&sp_btn, Target::TonexSplitToggle, midi, out);
                let after_blk = match tonex.selected_node {
                    TonexSelection::Block(b) => Some(b),
                    _ => None,
                };
                show_add_block_button(ui, tonex, after_blk, out);
            },
        );
        out.extend(sc_host.events);
    };

    match (show_flow, show_inspector) {
        (true, true) => {
            // The chain shrinks to compact tiles on short screens, and the divider under it can be dragged.
            let split = rig::FlowSplit::begin(ui, view.id_salt);
            split.top(ui, |ui, density| {
                draw_flow_header(ui, out);
                rig::show_signal_flow_with(ui, &view, &mut TonexFlow { tonex, midi, out }, density)
            });

            split.bottom(ui, |ui| {
                rig::inspector_view_bar(ui, &mut filter);
                tonex.inspector_filter = filter;
                ui.add_space(4.0);

                let mut scroll = std::mem::take(&mut tonex.scroll_to_node);
                let mut cards = TonexCards { tonex, midi, out, in_peak, out_peak, in_active, out_active };
                rig::show_inspector_stack(ui, &view, filter, &mut scroll, &mut cards);
                tonex.scroll_to_node = scroll;
            });
        }
        (true, false) => {
            draw_flow_header(ui, out);
            let _ = rig::show_signal_flow_with(
                ui,
                &view,
                &mut TonexFlow { tonex, midi, out },
                rig::FlowDensity::Full,
            );
        }
        (false, true) => {
            let mut nodes = vec![(NodeId::Input, "Input".to_string())];
            nodes.extend(tonex.chain_order.iter().map(|&b| (NodeId::Block(b as usize), block_subtitle(tonex, b as usize))));
            nodes.push((NodeId::Output, "Output".to_string()));
            let step = rig::with_block_stepper(ui, view.id_salt, &nodes, view.selected, |ui| {
                rig::inspector_view_bar(ui, &mut filter);
                tonex.inspector_filter = filter;
                ui.add_space(4.0);

                let mut scroll = std::mem::take(&mut tonex.scroll_to_node);
                let mut cards = TonexCards { tonex, midi, out, in_peak, out_peak, in_active, out_active };
                rig::show_inspector_stack(ui, &view, filter, &mut scroll, &mut cards);
                tonex.scroll_to_node = scroll;
            });
            if let Some(node) = step {
                out.push(Intent::Tonex(TonexIntent::SelectNode(node)));
            }
        }
        (false, false) => {}
    }
}

/// Context menu for a Scene tab: Startup Scene, Key/MIDI, TONEX Pedal footswitches, and Pedal Knobs.
fn show_scene_tab_menu(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    midi: Midi<'_>,
    idx: usize,
    events: &mut Vec<Intent>,
) {
    let slot = tonex.active_slot;
    let count = tonex.scene_count();
    if count > 1 {
        let cur_startup = tonex.startup_scene_of(slot);
        let saved_cnt = tonex.saved_scene_count_of(slot);
        let is_startup = idx == cur_startup;
        let can_startup = tonex.can_set_startup_scene(slot);
        let can_set = !is_startup && idx < saved_cnt && can_startup.is_ok();
        let disabled_why = if is_startup {
            "This scene is already the Startup Scene for this preset"
        } else if idx >= saved_cnt {
            "Save this preset first before setting this new scene as its Startup Scene"
        } else {
            can_startup.err().unwrap_or("")
        };
        ui.separator();
        let btn = ui
            .add_enabled(
                can_set,
                egui::Button::new(if is_startup {
                    "Startup Scene (active)"
                } else {
                    "Set as Startup Scene"
                }),
            )
            .on_hover_text("Load this scene automatically whenever this preset is selected")
            .on_disabled_hover_text(disabled_why);
        if btn.clicked() {
            events.push(Intent::Tonex(TonexIntent::SetStartupScene {
                slot,
                scene: idx as u8,
            }));
            ui.close_menu();
        }
    }
    ui.separator();
    ui.menu_button("Map Key / MIDI", |ui| {
        ui.set_min_width(230.0);
        let target_cur = Target::TonexScene { scene: idx as u8 };
        let info_cur = midi_menu::info(ui.ctx(), &target_cur, midi);
        ui.label(
            RichText::new(format!("Scene {} (Current Preset)", idx + 1))
                .size(11.0)
                .strong()
                .color(theme::TEXT),
        );
        if let Some(a) = openrig_core::mapping::mapping_menu_items(ui, &info_cur) {
            events.push(midi_menu::intent(target_cur, a));
        }
        ui.separator();
        let target_jump = Target::TonexSlotScene { slot, scene: idx as u8 };
        let info_jump = midi_menu::info(ui.ctx(), &target_jump, midi);
        let slot_lbl = if tonex.pedal_banks() {
            crate::tonex::pedal_slot_label(slot as usize)
        } else {
            format!("Slot {:02}", slot + 1)
        };
        ui.label(
            RichText::new(format!("{slot_lbl} · Scene {} (Jump to Preset + Scene)", idx + 1))
                .size(11.0)
                .strong()
                .color(theme::CYAN),
        );
        if let Some(a) = openrig_core::mapping::mapping_menu_items(ui, &info_jump) {
            events.push(midi_menu::intent(target_jump, a));
        }
        ui.separator();
        let next_info = midi_menu::info(ui.ctx(), &Target::TonexNextScene, midi);
        ui.label(RichText::new("Next Scene").size(11.0).strong().color(theme::MUTED));
        if let Some(a) = openrig_core::mapping::mapping_menu_items(ui, &next_info) {
            events.push(midi_menu::intent(Target::TonexNextScene, a));
        }
        ui.separator();
        let prev_info = midi_menu::info(ui.ctx(), &Target::TonexPrevScene, midi);
        ui.label(RichText::new("Previous Scene").size(11.0).strong().color(theme::MUTED));
        if let Some(a) = openrig_core::mapping::mapping_menu_items(ui, &prev_info) {
            events.push(midi_menu::intent(Target::TonexPrevScene, a));
        }
    });

    let scenes_hw_ok = !tonex.is_connected() || tonex.has_scenes_fw();
    let scenes_hw_tip = "Requires OpenRig firmware v1.4.40+ on the pedal.";

    // Only the full-size 3-footswitch TONEX Pedal has FS A / B / C and the EXT CONTROL jack.
    // Every item in this submenu assigns a Scene, which requires FW v1.4.40+ (strictly >= PEDAL_FS_FW v1.4.39).
    if tonex.has_pedal_footswitches() {
        let ext_cnt = tonex.fs_opts_cfg.ext_switch_count();
        let ext_ok = tonex.supports_ext_fs();
        ui.add_enabled_ui(scenes_hw_ok, |ui| {
            let mb = ui.menu_button("Assign to Pedal Footswitch", |ui| {
                let mut pfs = tonex.v16_extras.pedal_fs.sanitized();
                let desired = pod_midi::tonex::TonexPedalFsSlot::select_scene(idx as u8);
                for (fs_i, lbl) in ["FS A", "FS B", "FS C"].iter().enumerate() {
                    let cur = pfs.switches[fs_i] == desired;
                    if ui.selectable_label(cur, format!("{lbl} -> Scene {}", idx + 1)).clicked() {
                        pfs.switches[fs_i] = desired;
                        events.push(Intent::Tonex(TonexIntent::SetPedalFs(pfs)));
                        ui.close_menu();
                    }
                }
                if ext_cnt > 0 {
                    ui.add_enabled_ui(ext_ok, |ui| {
                        for (ext_i, lbl) in ["Ext FS 1 (Tip)", "Ext FS 2 (Ring)"].iter().enumerate().take(ext_cnt) {
                            let cur = pfs.ext_switches[ext_i] == desired;
                            if ui
                                .selectable_label(cur, format!("{lbl} -> Scene {}", idx + 1))
                                .on_disabled_hover_text("Requires OpenRig firmware v1.4.41+ on the pedal.")
                                .clicked()
                            {
                                pfs.ext_switches[ext_i] = desired;
                                events.push(Intent::Tonex(TonexIntent::SetPedalFs(pfs)));
                                ui.close_menu();
                            }
                        }
                    });
                }
                ui.separator();
                for (act, act_lbl) in [
                    (pod_midi::tonex::PEDAL_FS_NEXT_SCENE, "Next Scene"),
                    (pod_midi::tonex::PEDAL_FS_PREV_SCENE, "Previous Scene"),
                ] {
                    let desired = pod_midi::tonex::TonexPedalFsSlot::simple(act);
                    for (fs_i, lbl) in ["FS A", "FS B", "FS C"].iter().enumerate() {
                        let cur = pfs.switches[fs_i] == desired;
                        if ui.selectable_label(cur, format!("{lbl} -> {act_lbl}")).clicked() {
                            pfs.switches[fs_i] = desired;
                            events.push(Intent::Tonex(TonexIntent::SetPedalFs(pfs)));
                            ui.close_menu();
                        }
                    }
                    if ext_cnt > 0 {
                        ui.add_enabled_ui(ext_ok, |ui| {
                            for (ext_i, lbl) in ["Ext FS 1 (Tip)", "Ext FS 2 (Ring)"].iter().enumerate().take(ext_cnt) {
                                let cur = pfs.ext_switches[ext_i] == desired;
                                if ui
                                    .selectable_label(cur, format!("{lbl} -> {act_lbl}"))
                                    .on_disabled_hover_text("Requires OpenRig firmware v1.4.41+ on the pedal.")
                                    .clicked()
                                {
                                    pfs.ext_switches[ext_i] = desired;
                                    events.push(Intent::Tonex(TonexIntent::SetPedalFs(pfs)));
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                }
            });
            if !scenes_hw_ok {
                mb.response.on_disabled_hover_text(scenes_hw_tip);
            }
        });
    }

    let has_ext_jack = tonex.has_ext_ctrl_jack();
    let show_exp_opt = has_ext_jack && tonex.fs_opts_cfg.ext_switch_count() == 0;
    let knob_menu_title = if show_exp_opt {
        "Assign Scene to Pedal Knob / Exp"
    } else {
        "Assign Scene to Pedal Knob"
    };
    ui.add_enabled_ui(scenes_hw_ok, |ui| {
        let mb = ui.menu_button(knob_menu_title, |ui| {
            let tgt = pod_midi::tonex::TonexKnobTarget {
                block: pod_midi::tonex::KNOB_BLK_EXT,
                pidx: pod_midi::tonex::KNOB_EXT_SCENE,
            };
            let map = tonex.effective_knobs();
            for layer in 0..2 {
                if layer > 0 {
                    ui.separator();
                }
                for &knob in &knob_menu::UI_KNOB_ORDER {
                    let cur = map.layers[layer][knob] == Some(tgt);
                    let lbl = knob_menu::knob_label(layer, knob);
                    if ui.selectable_label(cur, lbl).clicked() {
                        if !cur {
                            events.push(Intent::Tonex(TonexIntent::SetKnob {
                                layer,
                                knob,
                                target: Some(tgt),
                            }));
                        }
                        ui.close_menu();
                    }
                }
            }
            if let Some((l, k)) = map.knob_of(tgt) {
                ui.separator();
                if ui.button(format!("Remove from {}", knob_menu::knob_label(l, k))).clicked() {
                    events.push(Intent::Tonex(TonexIntent::SetKnob { layer: l, knob: k, target: None }));
                    ui.close_menu();
                }
            }
            let ext_assigned = has_ext_jack && map.ext_ctrl == Some(tgt);
            if show_exp_opt || ext_assigned {
                ui.separator();
                let ext_supported = tonex.supports_ext_ctrl();
                let fw_label = tonex.fw_version_label().unwrap_or_else(|| "an older version".into());
                if show_exp_opt {
                    let row = ui.add_enabled(
                        ext_supported,
                        egui::SelectableLabel::new(ext_assigned, "EXT CONTROL (Expression Pedal)"),
                    );
                    if !ext_supported {
                        row.on_disabled_hover_text(knob_menu::ext_ctrl_hint(&fw_label));
                    } else if row.clicked() {
                        if !ext_assigned {
                            events.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: Some(tgt) }));
                        }
                        ui.close_menu();
                    }
                }
                if ext_assigned {
                    let rm = ui.add_enabled(ext_supported, egui::Button::new("Remove from EXT CONTROL"));
                    if !ext_supported {
                        rm.on_disabled_hover_text(knob_menu::ext_ctrl_hint(&fw_label));
                    } else if rm.clicked() {
                        events.push(Intent::Tonex(TonexIntent::SetExtCtrlKnob { target: None }));
                        ui.close_menu();
                    }
                }
            }
        });
        if !scenes_hw_ok {
            mb.response.on_disabled_hover_text(scenes_hw_tip);
        }
    });
}

/// ToneX One state as the shared rig screen's [`FlowView`].
fn flow_view(tonex: &TonexManager, in_peak: f32, out_peak: f32, in_active: bool, out_active: bool) -> FlowView {
    use crate::di_looper::LooperMode;
    let blocks = tonex
        .chain_order
        .iter()
        .filter(|&&b| {
            let blk = b as usize;
            !tonex.removed_blocks[blk] || tonex.fx[blk].enabled || tonex.empty_blocks[blk]
        })
        .map(|&b| {
            let blk = b as usize;
            let fb = tonex.fx[blk];
            let eff_blk = fx_effective_block(blk, fb.model);
            let sub_m = fx_sub_model(blk, fb.model);
            let (base_cat, _, _) = block_meta(eff_blk);
            let color = block_accent_color(eff_blk, sub_m);
            let cat = if eff_blk == FX_DYNEQ {
                match sub_m {
                    pod_midi::tonex::FXEXT_AW_GALACTIC => "GALACTIC",
                    pod_midi::tonex::FXEXT_AW_CYBERCITY => "CYBERCITY",
                    pod_midi::tonex::FXEXT_LOFI_DELAY => "LOFI DLY",
                    pod_midi::tonex::FXEXT_LOFI_REVERB => "LOFI REV",
                    pod_midi::tonex::FXEXT_RESONATOR => "RESONATOR",
                    pod_midi::tonex::FXEXT_FB_LOOPER => "FB LOOP",
                    pod_midi::tonex::FXEXT_DOUBLER => "DOUBLER",
                    _ => base_cat,
                }
            } else {
                base_cat
            };
            let has_capture = match blk {
                FX_NAM1 => fb.model >= 1 || tonex.nam1_ready,
                FX_NAM2 => fb.model >= 1 || tonex.nam2_ready,
                _ => true,
            };
            let is_empty = tonex.empty_blocks.get(blk).copied().unwrap_or(false);
            if is_empty {
                return BlockTile {
                    id: blk,
                    lane: tonex.block_lane[blk],
                    category: "EMPTY".into(),
                    name: "Choose Type...".into(),
                    color: theme::CYAN,
                    enabled: true,
                    lit: false,
                    toggleable: false,
                    draggable: true,
                    peak: None,
                    hover: "Empty block placeholder - click to pick an Amp, Cab, or FX type · Right-click or Del to Delete Block".into(),
                };
            }
            let pb_focused = tonex.stomp_mode == 4 && tonex.pb_focus as usize == blk;
            let cat_label = if pb_focused { format!("{cat} · PB") } else { cat.to_string() };
            let base_hover = if pb_focused {
                "Pedalboard Mode 5 focused block (pedal knobs edit its 4 params) · Click to edit · Drag to reorder · Click dot to toggle · Right-click, hold, or Del: Copy/Paste, Change Type, Delete Block"
            } else {
                "Click to edit · Drag onto another block to reorder · Click dot to toggle · Right-click, hold, or Del: Copy/Paste, Change Type, Delete Block, Map Key/MIDI"
            };
            let hover = if matches!(blk, FX_NAM1 | FX_NAM2) && fb.model == 0 {
                if let Some(detail) = nam_capture_summary(tonex, blk == FX_NAM1) {
                    format!("{detail}\n{base_hover}")
                } else {
                    base_hover.into()
                }
            } else {
                base_hover.into()
            };
            BlockTile {
                id: blk,
                lane: tonex.block_lane[blk],
                category: cat_label,
                name: block_subtitle(tonex, blk),
                color,
                enabled: fb.enabled,
                lit: fb.enabled && has_capture && !tonex.bypass,
                toggleable: true,
                draggable: true,
                peak: tonex.block_peak(blk),
                hover,
            }
        })
        .collect();

    let di_mode = tonex.di_looper.snapshot().mode;
    let in_color = match di_mode {
        LooperMode::Recording => theme::ERR,
        LooperMode::Armed => theme::WARN,
        LooperMode::Playing => theme::OK,
        LooperMode::Idle => {
            if tonex.test_riff { theme::WARN } else { Color32::from_rgb(75, 200, 220) }
        }
    };
    let trim_db = if tonex.input_trim_cc <= 64 {
        (tonex.input_trim_cc as f32 - 64.0) * (15.0 / 64.0)
    } else {
        (tonex.input_trim_cc as f32 - 64.0) * (15.0 / 63.0)
    };
    let in_title = match di_mode {
        LooperMode::Recording => "● Rec DI",
        LooperMode::Armed => "Armed…",
        LooperMode::Playing => "DI Loop ▶",
        LooperMode::Idle => if tonex.test_riff { "Test Riff" } else { "Guitar In" },
    };
    let input = IoTile {
        tag: "INPUT".into(),
        title: in_title.into(),
        badge: format!("{trim_db:+.1} dB"),
        color: in_color,
        fill: Color32::from_rgb(26, 32, 40),
        peak: in_peak,
        active: in_active,
        hover: "Click to adjust Guitar Input Trim, Test Riff, or record your own Dry DI Riff Loop".into(),
    };
    let bal_active = tonex.out_bal_mono && tonex.pedal_fw().out_bal_mono();
    let output = IoTile {
        tag: "OUTPUT".into(),
        title: if bal_active {
            format!("Bal · {}", out_short(tonex.out_mode(Output::Headphones)))
        } else {
            format!("Out · {}", out_short(tonex.out_mode(Output::Headphones)))
        },
        badge: pod_midi::tonex::master_volume_label(tonex.volume),
        color: Color32::from_rgb(75, 215, 130),
        fill: Color32::from_rgb(24, 34, 30),
        peak: out_peak,
        active: out_active,
        hover: if bal_active {
            "Balanced mono ON (Tip = +S, Ring = -S; keep +48V phantom power OFF). Click to adjust output settings".into()
        } else {
            "Click to adjust Master Output Volume, Stereo Wet / L=Wet R=Dry routing, Balanced Mono, and Headphone Boost".into()
        },
    };

    let layout = if tonex.split.enabled {
        let sp = tonex.split;
        let split_label = if sp.split_type == 1 {
            let hz = 80.0 * 50.0_f32.powf(sp.xover_cc as f32 / 127.0);
            format!("SPLIT A/B\nXO {hz:.0}Hz")
        } else {
            "SPLIT A/B\nY-Split".into()
        };
        let ph = if (sp.flags & 1) != 0 { " Ø" } else { "" };
        FlowLayout::Parallel {
            lanes: LaneSpec::standard(LANE_PRE, LANE_A, LANE_B, LANE_POST),
            split: NodeTile {
                label: split_label,
                color: Color32::from_rgb(75, 200, 220),
                fill: Color32::from_rgb(24, 34, 42),
                hover: "Click to configure Split Node (Y-Split or Frequency Crossover)".into(),
            },
            merge: NodeTile {
                label: format!("MERGE A+B\nA/B {}%{ph}", (sp.blend_cc as u32 * 100) / 127),
                color: Color32::from_rgb(235, 175, 75),
                fill: Color32::from_rgb(38, 32, 24),
                hover: "Click to configure Merge Level, Pan, Phase 180°, and A/B Blend".into(),
            },
        }
    } else {
        FlowLayout::Serial
    };

    FlowView { id_salt: "tonex", input, output, blocks, layout, selected: Some(tonex.selected_node) }
}

fn flow_insert_choices(tonex: &TonexManager) -> Vec<BlockType> {
    let mut list: Vec<BlockType> = [FX_NAM1, FX_NAM2, FX_CAB1, FX_CAB2]
        .into_iter()
        .map(|b| BlockType {
            id: b as u32,
            label: block_category_title(b).to_string(),
            current: tonex.fx[b].enabled,
        })
        .collect();
    for cat in tonex.offered_effect_types() {
        list.push(BlockType {
            id: cat as u32,
            label: block_category_title(cat).to_string(),
            current: false,
        });
    }
    list
}

fn show_add_block_button(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    after_blk: Option<usize>,
    out: &mut Vec<Intent>,
) {
    const MAX_BLOCKS_TIP: &str =
        "Maximum of 16 blocks reached (Input, 14 DSP blocks, Output). Right-click, touch-hold, or press Del on a block to Delete Block and free a slot.";
    let can_add = tonex.has_free_flow_slot();
    let label = RichText::new("+ Add Block")
        .strong()
        .size(11.5)
        .color(if can_add { theme::CYAN } else { theme::MUTED });
    let btn = egui::Button::new(label);
    let resp = ui.add_enabled(can_add, btn);
    let tap_id = ui.id().with("max_blocks_tap_until");
    let now = ui.input(|i| i.time);
    if can_add {
        ui.ctx().data_mut(|d| d.remove::<f64>(tap_id));
        if resp
            .on_hover_text("Add an empty block after the selected block (or after Input if none is selected)")
            .clicked()
        {
            out.push(Intent::Tonex(TonexIntent::AddEmptyFlowBlock { after_block: after_blk }));
        }
    } else {
        let mut tapped = None;
        let resp = openrig_core::widgets::disabled_hint(ui, resp, MAX_BLOCKS_TIP, Some(&mut tapped));
        if tapped.is_some() {
            ui.ctx().data_mut(|d| d.insert_temp(tap_id, now + 3.5));
        }
        let until: f64 = ui.ctx().data(|d| d.get_temp(tap_id)).unwrap_or(0.0);
        if until > now && !resp.hovered() {
            egui::containers::popup::show_tooltip_for(
                ui.ctx(),
                ui.layer_id(),
                resp.id.with("tap_tip"),
                &resp.rect,
                |ui| {
                    ui.set_max_width(280.0);
                    ui.label(RichText::new(MAX_BLOCKS_TIP).size(11.5).color(theme::WARN));
                },
            );
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

/// Renders the compact interactive Signal Flow bar inside Stage View (when enabled in layout).
pub(super) fn show_stage_signal_flow(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    out: &mut Vec<Intent>,
) {
    let show_meters = openrig_core::ui_prefs::stage_block_meters(ui.ctx());
    let (in_peak, out_peak) = if show_meters { tonex.audio_peaks() } else { (0.0, 0.0) };
    let active = show_meters && tonex.is_connected();
    let mut view = flow_view(tonex, in_peak, out_peak, active, active);
    if !show_meters {
        for b in &mut view.blocks {
            b.peak = None;
        }
    }
    let after_blk = match tonex.selected_node {
        TonexSelection::Block(b) => Some(b),
        _ => None,
    };
    rig::flow_title_bar(ui, "Signal Flow", &view, |ui| {
        show_add_block_button(ui, tonex, after_blk, out);
    });
    rig::show_signal_flow(ui, &view, &mut TonexFlow { tonex, midi: None, out });
}

/// Maps the shared rig screen's events onto ToneX One intents.
struct TonexFlow<'a, 'm> {
    tonex: &'a TonexManager,
    midi: Midi<'m>,
    out: &'a mut Vec<Intent>,
}

impl FlowHost for TonexFlow<'_, '_> {
    fn unsaved(&self, ctx: &egui::Context, node: NodeId) -> Vec<String> {
        unsaved::node_changes(ctx, self.tonex, node)
    }

    fn event(&mut self, ev: RigEvent) {
        let t = self.tonex;
        let intent = match ev {
            RigEvent::Select(node) => TonexIntent::SelectNode(node),
            RigEvent::Toggle(block) => TonexIntent::SetFxEnable { block, enabled: !t.fx[block].enabled },
            RigEvent::MoveOnto { block, target } => {
                let Some(pos) = t.chain_order.iter().position(|&b| b as usize == target) else { return };
                if t.split.enabled {
                    TonexIntent::MoveBlockToLane { block, lane: t.block_lane[target], target_pos: Some(pos) }
                } else {
                    TonexIntent::MoveFxBlockTo { block, to_pos: pos }
                }
            }
            RigEvent::MoveToLane { block, lane } => TonexIntent::SetBlockLane { block, lane },
            RigEvent::Copy(block) => TonexIntent::CopyFxBlock(block),
            RigEvent::Paste(block) => TonexIntent::PasteFxBlock(block),
            RigEvent::ChangeType { block, type_id } => TonexIntent::SetBlockCategory { block, target_cat_block: type_id as usize },
        };
        self.out.push(Intent::Tonex(intent));
    }

    /// Copy / Paste / Change Effect Type, as the ToneX One allows them for this block.
    fn block_actions(&self, blk: usize) -> BlockActions {
        let t = self.tonex;
        let is_empty = t.empty_blocks.get(blk).copied().unwrap_or(false);
        let eff_blk = fx_effective_block(blk, t.fx[blk].model);
        let (_, name, _) = block_meta(eff_blk);
        BlockActions {
            copy_name: (!is_empty).then(|| name.to_string()),
            paste: t.copied_fx.as_ref().filter(|c| c.can_paste_onto(blk)).map(|c| c.label.clone()),
            types: if fx_is_assignable(blk) {
                t.offered_effect_types()
                    .into_iter()
                    .map(|c| BlockType { id: c as u32, label: block_category_title(c).to_string(), current: c == eff_blk })
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    fn mapping(&self, ctx: &egui::Context, node: NodeId) -> Option<MappingInfo> {
        let NodeId::Block(block) = node else { return None };
        Some(midi_menu::info(ctx, &Target::TonexToggleBlock { block }, self.midi))
    }

    fn mapping_action(&mut self, node: NodeId, action: MappingAction) {
        if let NodeId::Block(block) = node {
            self.out.push(midi_menu::intent(Target::TonexToggleBlock { block }, action));
        }
    }

    fn chain_actions(&self, blk: usize) -> ChainActions {
        let is_empty = self.tonex.empty_blocks.get(blk).copied().unwrap_or(false);
        ChainActions {
            insert: if self.tonex.has_free_flow_slot() {
                flow_insert_choices(self.tonex)
            } else {
                Vec::new()
            },
            paste_after: self
                .tonex
                .copied_fx
                .as_ref()
                .filter(|c| self.tonex.can_paste_block_after(c, blk))
                .map(|c| c.label.clone()),
            duplicate: !is_empty && self.tonex.can_duplicate_block(blk),
            remove: true,
        }
    }

    fn chain_event(&mut self, ev: ChainEvent) {
        match ev {
            ChainEvent::InsertAfter { block, type_id } => {
                self.out.push(Intent::Tonex(TonexIntent::AddFlowBlock {
                    target_cat_block: type_id as usize,
                    after_block: Some(block),
                }));
            }
            ChainEvent::PasteAfter(block) => {
                self.out.push(Intent::Tonex(TonexIntent::PasteFxBlockAfter {
                    after_block: block,
                }));
            }
            ChainEvent::Duplicate(block) => {
                self.out.push(Intent::Tonex(TonexIntent::DuplicateFxBlock(block)));
            }
            ChainEvent::Remove(block) => {
                self.out.push(Intent::Tonex(TonexIntent::RemoveFlowBlock(block)));
            }
        }
    }
}

/// Draws ToneX One's inspector cards for the shared stack.
struct TonexCards<'a, 'm> {
    tonex: &'a mut TonexManager,
    midi: Midi<'m>,
    out: &'a mut Vec<Intent>,
    in_peak: f32,
    out_peak: f32,
    in_active: bool,
    out_active: bool,
}

impl InspectorHost for TonexCards<'_, '_> {
    fn card(&mut self, ui: &mut egui::Ui, node: NodeId) -> egui::Response {
        match node {
            NodeId::Input => input_inspector_card(ui, self.tonex, self.in_peak, self.in_active, self.midi, self.out),
            NodeId::Output => output_inspector_card(ui, self.tonex, self.out_peak, self.out_active, self.midi, self.out),
            NodeId::Split => split_inspector_card(ui, self.tonex, self.out),
            NodeId::Merge => merge_inspector_card(ui, self.tonex, self.midi, self.out),
            NodeId::Block(blk) => {
                let pos = self.tonex.chain_order.iter().position(|&b| b as usize == blk).unwrap_or(0);
                block_inspector_card(ui, self.tonex, blk, pos, self.midi, self.out)
            }
        }
    }
}

pub(super) fn midi_note_label(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let name = NAMES[(note % 12) as usize];
    let oct = (note as i32 / 12) - 1;
    format!("{name}{oct}")
}

fn show_tuner_bar(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let readout = rig::toolbar::TunerReadout {
        locked: tonex.tuner_locked,
        note: if tonex.tuner_locked { midi_note_label(tonex.tuner_note) } else { String::new() },
        cents: tonex.tuner_cents as i32,
        freq_hz: None,
        muted: tonex.tuner_mute,
        can_mute: true,
    };
    let resp = rig::toolbar::tuner_bar(ui, &readout);
    if resp.toggle_mute {
        out.push(Intent::Tonex(TonexIntent::SetCc {
            cc: CC_TUNER_MUTE,
            value: if tonex.tuner_mute { 0 } else { 127 },
        }));
    }
    if resp.exit {
        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER, value: 0 }));
    }
}

/// Returns the LED color actually displayed on the physical ToneX One pedal for `slot`, plus
/// `Some((cycle_step, led_mask))` when Extended Cycle 4-LED indicator mode governs that slot.
pub(super) fn slot_pedal_led_color(tonex: &TonexManager, slot: u8) -> (Color32, Option<(usize, u8)>) {
    if tonex.stomp_mode == 2 && tonex.ext_led_mode != 0 {
        if let Some(limit) = tonex.fs_opts_cfg.bank_cycle_limit() {
            let step = (slot as usize) % crate::tonex::BANK_SIZE;
            if step < limit {
                let (mask, col) = ext_step_leds(step, tonex.ext_led_mode, &tonex.ext_bank_colors);
                let shown = if pod_midi::tonex::ext_step_lights(step, tonex.ext_led_mode).alt_preset { slot_preset_color(tonex, slot) } else { col };
                return (shown, Some((step, mask)));
            }
            return (slot_preset_color(tonex, slot), None);
        }
        let count = (tonex.ext_count as usize).clamp(2, NUM_SLOTS);
        if let Some(step) = (0..count).find(|&i| tonex.ext_slots[i] == slot) {
            let (mask, col) = ext_step_leds(step, tonex.ext_led_mode, &tonex.ext_bank_colors);
            // Mode 4: ALT keeps the preset's own colour, so that's the colour that names the preset.
            let shown = if pod_midi::tonex::ext_step_lights(step, tonex.ext_led_mode).alt_preset { slot_preset_color(tonex, slot) } else { col };
            return (shown, Some((step, mask)));
        }
        return (Color32::from_rgb(72, 76, 86), None);
    }
    (slot_preset_color(tonex, slot), None)
}

/// `slot`'s own LED colour. The active slot shows the colour the pedal is lighting now (the live
/// preset, edits included); the others show the setlist's copy, which is what Push -> Pedal / Save put there.
fn slot_preset_color(tonex: &TonexManager, slot: u8) -> Color32 {
    let ci = if slot == tonex.active_slot {
        (tonex.color_idx as usize) & 7
    } else {
        tonex.presets().get(slot as usize).map(|p| (p.color_idx as usize) & 7).unwrap_or(0)
    };
    PALETTE_COLORS[ci]
}

/// Extended Cycle step `step`'s lit lights (bit 0 Bass .. 3 ALT) and their bank colour, as the
/// pedal draws them (`pod_midi::tonex::ext_step_lights`). In mode 4 ALT shows the preset's own
/// colour instead: see [`ext_alt_color`].
fn ext_step_leds(step: usize, led_mode: u8, bank_colors: &[u8; 4]) -> (u8, Color32) {
    let l = pod_midi::tonex::ext_step_lights(step, led_mode);
    if l.mask == 0 {
        return (0, theme::MUTED);
    }
    (l.mask, PALETTE_COLORS[(bank_colors[l.bank] as usize) & 7])
}

/// The colour of ALT for Extended Cycle step `step` holding `slot`: the bank colour `col`, or in
/// mode 4 the preset's own colour.
fn ext_alt_color(tonex: &TonexManager, step: usize, led_mode: u8, slot: u8, col: Color32) -> Color32 {
    if pod_midi::tonex::ext_step_lights(step, led_mode).alt_preset { slot_preset_color(tonex, slot) } else { col }
}

/// Radius of every coloured dot in the toolbar: the pedal's lights and the colour swatches.
const LED_DOT_R: f32 = 5.5;
/// A pedal light that's off.
const LED_DOT_OFF: Color32 = Color32::from_rgb(52, 56, 66);

/// One toolbar dot in `col`: 15 px wide, the row's control height tall (so it centres on the
/// buttons beside it), radius [`LED_DOT_R`]. Lights and swatches both use it, so they match.
fn led_dot(ui: &mut egui::Ui, col: Color32, sense: Sense) -> (egui::Response, egui::Pos2) {
    let h = openrig_core::widgets::choice_row_height(ui).max(15.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(15.0, h), sense);
    ui.painter().circle_filled(rect.center(), LED_DOT_R, col);
    (resp, rect.center())
}

/// The preset's own LED colour: a row of swatches, the current one ringed.
fn preset_color_swatches(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    for (ci, &col) in PALETTE_COLORS.iter().enumerate() {
        let sel = tonex.color_idx as usize == ci;
        let (resp, center) = led_dot(ui, col, Sense::click());
        if sel {
            ui.painter().circle_stroke(center, LED_DOT_R + 1.5, Stroke::new(1.5_f32, Color32::WHITE));
        }
        if resp.on_hover_text(format!("Preset LED Color: {}", PALETTE_NAMES[ci])).clicked() {
            out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_COLOR, value: ci as u8 }));
        }
    }
}

pub(super) fn looper_fold_label(tonex: &TonexManager, arrow: &str) -> (String, Color32) {
    let recording = tonex.looper_loops.iter().any(|l| l.0 == 1);
    let playing = tonex.looper_loops.iter().any(|l| l.0 == 2);
    let muted = tonex.looper_loops.iter().any(|l| l.0 == 3);
    let (word, col) = if recording {
        ("recording", Color32::from_rgb(220, 70, 70))
    } else if playing {
        ("playing", theme::OK)
    } else if muted {
        ("muted", Color32::from_rgb(210, 170, 70))
    } else {
        ("", theme::TEXT)
    };
    let text = if word.is_empty() {
        format!("Looper {arrow}")
    } else {
        format!("Looper: {word} {arrow}")
    };
    (text, col)
}

/// Why Auto-save does nothing while OpenRig runs from RAM, and the ways to get it.
fn autosave_unavailable_hover(tonex: &TonexManager) -> String {
    let ways = if tonex.openrig_installed() {
        "To use it, go back to the installed OpenRig (Firmware window, Step 1: \"Back to the installed \
         OpenRig\", or unplug the pedal and plug it back in), or install this version (Step 3)."
    } else {
        "To use it, install OpenRig on the pedal (Firmware window, Step 3)."
    };
    format!(
        "Auto-save isn't available while OpenRig runs from RAM (a Step 1 test): firmware in RAM never \
         writes to the pedal's memory, so the pedal can't save presets by itself.\n{ways}\n\
         Right-click: Map Key / MIDI (the mapping works once OpenRig runs from the pedal's memory)"
    )
}

fn pedal_fs_slot_label(tonex: &TonexManager, slot: pod_midi::tonex::TonexPedalFsSlot) -> String {
    use pod_midi::tonex::*;
    let s = slot.sanitized();
    match s.act {
        PEDAL_FS_NONE => "None (Off)".into(),
        PEDAL_FS_TOGGLE_BLOCK => {
            let blk = s.arg as usize;
            if blk < FX_NUM_BLOCKS {
                let name = match blk {
                    FX_NAM1 => "Amp 1 (NAM 1)".to_string(),
                    FX_NAM2 => "Amp 2 (NAM 2)".to_string(),
                    FX_CAB1 => "Cab 1".to_string(),
                    FX_CAB2 => "Cab 2".to_string(),
                    _ => {
                        let eff = fx_effective_block(blk, tonex.fx[blk].model);
                        let base = block_category_title(eff);
                        if eff == blk {
                            base.to_string()
                        } else {
                            format!("{base} (Slot {})", blk + 1)
                        }
                    }
                };
                format!("Toggle {name}")
            } else {
                "None (Off)".into()
            }
        }
        PEDAL_FS_BYPASS => "Bypass".into(),
        PEDAL_FS_TUNER => "Tuner".into(),
        PEDAL_FS_TRAILS => "Trails".into(),
        PEDAL_FS_TAP_TEMPO => "Tap Tempo".into(),
        PEDAL_FS_FREEZE => "Freeze (Hold)".into(),
        PEDAL_FS_SPLIT => "Parallel Split".into(),
        PEDAL_FS_KILL_DRY => "Delay Kill Dry".into(),
        PEDAL_FS_OUT_PHASE => "Output Phase Invert".into(),
        PEDAL_FS_PREV_PRESET => "Previous Preset".into(),
        PEDAL_FS_NEXT_PRESET => "Next Preset".into(),
        PEDAL_FS_SAVE => "Save Preset".into(),
        PEDAL_FS_SCENE => {
            let sc = (s.arg as usize).min(pod_midi::tonex_scenes::SCENE_MAX_COUNT - 1);
            let nm = tonex.scene_raw_name(sc).trim();
            if nm.is_empty() {
                format!("Scene {}", sc + 1)
            } else {
                format!("Scene {} ({nm})", sc + 1)
            }
        }
        PEDAL_FS_NEXT_SCENE => "Next Scene".into(),
        PEDAL_FS_PREV_SCENE => "Previous Scene".into(),
        PEDAL_FS_TOGGLE_STOMP_MODE => "Preset / Stomp Mode".into(),
        _ => "None (Off)".into(),
    }
}

fn pedal_fs_slot_combo(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    id_salt: impl std::hash::Hash,
    slot_val: &mut pod_midi::tonex::TonexPedalFsSlot,
    enabled: bool,
    disabled_tip: &str,
    saved_slot: Option<pod_midi::tonex::TonexPedalFsSlot>,
) {
    use pod_midi::tonex::*;
    const UTILITY_ACTS: [u8; 12] = [
        PEDAL_FS_BYPASS,
        PEDAL_FS_TUNER,
        PEDAL_FS_TRAILS,
        PEDAL_FS_TAP_TEMPO,
        PEDAL_FS_FREEZE,
        PEDAL_FS_SPLIT,
        PEDAL_FS_KILL_DRY,
        PEDAL_FS_OUT_PHASE,
        PEDAL_FS_PREV_PRESET,
        PEDAL_FS_NEXT_PRESET,
        PEDAL_FS_SAVE,
        PEDAL_FS_TOGGLE_STOMP_MODE,
    ];
    let cur_text = pedal_fs_slot_label(tonex, *slot_val);
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(cur_text)
        .fit_width(ui, 150.0)
        .show_ui(ui, |ui| {
            let none_slot = TonexPedalFsSlot::simple(PEDAL_FS_NONE);
            ui.selectable_value(slot_val, none_slot, "None (Off)");
            ui.separator();
            for &blk_u8 in &tonex.chain_order {
                let blk = blk_u8 as usize;
                if blk < FX_NUM_BLOCKS {
                    let cand = TonexPedalFsSlot::toggle_block(blk_u8);
                    let text = pedal_fs_slot_label(tonex, cand);
                    ui.selectable_value(slot_val, cand, text);
                }
            }
            ui.separator();
            let scenes_ok = !tonex.is_connected() || tonex.has_scenes_fw();
            ui.add_enabled_ui(scenes_ok, |ui| {
                for sc in 0..pod_midi::tonex_scenes::SCENE_MAX_COUNT as u8 {
                    let cand = TonexPedalFsSlot::select_scene(sc);
                    let text = if scenes_ok {
                        pedal_fs_slot_label(tonex, cand)
                    } else {
                        format!("{} (FW v1.4.40+)", pedal_fs_slot_label(tonex, cand))
                    };
                    ui.selectable_value(slot_val, cand, text);
                }
                for act in [PEDAL_FS_NEXT_SCENE, PEDAL_FS_PREV_SCENE] {
                    let cand = TonexPedalFsSlot::simple(act);
                    let text = if scenes_ok {
                        pedal_fs_slot_label(tonex, cand)
                    } else {
                        format!("{} (FW v1.4.40+)", pedal_fs_slot_label(tonex, cand))
                    };
                    ui.selectable_value(slot_val, cand, text);
                }
            });
            ui.separator();
            let toggle_stomp_ok = !tonex.is_connected() || tonex.pedal_fw().pedal_fs_toggle_stomp();
            for &act in &UTILITY_ACTS {
                let cand = TonexPedalFsSlot::simple(act);
                let text = pedal_fs_slot_label(tonex, cand);
                if act == PEDAL_FS_TOGGLE_STOMP_MODE && !toggle_stomp_ok {
                    ui.add_enabled(
                        false,
                        egui::SelectableLabel::new(*slot_val == cand, format!("{text} (FW v1.4.45+)")),
                    )
                    .on_disabled_hover_text("Requires OpenRig firmware v1.4.45+");
                } else {
                    ui.selectable_value(slot_val, cand, text);
                }
            }
        });
    if !enabled {
        combo.response.on_disabled_hover_text(disabled_tip);
    } else if let Some(sv) = saved_slot.filter(|&sv| sv != *slot_val) {
        combo.response.on_hover_text(format!("Saved: {}", pedal_fs_slot_label(tonex, sv)));
    }
}

fn show_pedal_stomp_fs_editor(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    use pod_midi::tonex::*;
    let supported = tonex.supports_pedal_fs();
    let tip = "Needs pedal firmware v1.4.39 or newer (Firmware window).";
    let mut cfg = tonex.v16_extras.pedal_fs.sanitized();
    let prev = cfg;
    let saved = unsaved::saved_pedal_fs(ui.ctx(), &cfg);

    let stomp_dirty = saved.is_some_and(|sv| sv.switches != cfg.switches);
    ui.add_enabled_ui(supported, |ui| {
        ui.horizontal_wrapped(|ui| {
            let lbl_text = if stomp_dirty {
                RichText::new("Stomp switches (this preset):").size(11.5).strong().color(theme::ERR)
            } else {
                RichText::new("Stomp switches (this preset):").size(11.5).color(theme::MUTED)
            };
            let lbl = ui.label(lbl_text);
            if stomp_dirty {
                if let Some(sv) = saved {
                    lbl.on_hover_text(format!(
                        "Saved: A = {}, B = {}, C = {}",
                        pedal_fs_slot_label(tonex, sv.switches[0]),
                        pedal_fs_slot_label(tonex, sv.switches[1]),
                        pedal_fs_slot_label(tonex, sv.switches[2]),
                    ));
                }
            }
            const FS_NAMES: [&str; PEDAL_FS_COUNT] = ["FS A", "FS B", "FS C"];
            for idx in 0..PEDAL_FS_COUNT {
                let sw_dirty = saved.is_some_and(|sv| sv.switches[idx] != cfg.switches[idx]);
                let sw_lbl = RichText::new(format!("{}:", FS_NAMES[idx]))
                    .size(11.5)
                    .strong()
                    .color(if sw_dirty { theme::ERR } else { theme::CYAN });
                ui.label(sw_lbl);
                pedal_fs_slot_combo(
                    ui,
                    tonex,
                    ("tonex_pedal_fs", idx),
                    &mut cfg.switches[idx],
                    supported,
                    tip,
                    saved.map(|sv| sv.switches[idx]),
                );
            }
            let def = TonexPedalFsCfg::default();
            if ui
                .add_enabled(cfg != def, egui::Button::new(RichText::new("Reset defaults").size(11.0)))
                .on_hover_text("Restore FS A = Drive, FS B = Delay, FS C = Reverb (Ext FS = Off)")
                .clicked()
            {
                cfg = def;
            }
        });
    });

    let ext_cnt = tonex.fs_opts_cfg.ext_switch_count();
    let ext_ok = tonex.supports_ext_fs();
    let ext_tip = "Needs pedal firmware v1.4.41 or newer (Firmware window).";
    if ext_cnt > 0 {
        let ext_dirty = saved.is_some_and(|sv| sv.ext_switches[..ext_cnt] != cfg.ext_switches[..ext_cnt]);
        ui.add_space(4.0);
        ui.add_enabled_ui(ext_ok, |ui| {
            ui.horizontal_wrapped(|ui| {
                const EXT_NAMES: [&str; EXT_FS_COUNT] = ["Ext FS 1 (Tip)", "Ext FS 2 (Ring)"];
                let ext_lbl = ui.label(
                    RichText::new("EXT CONTROL switches (all modes):")
                        .size(11.5)
                        .strong()
                        .color(if ext_dirty { theme::ERR } else { theme::MUTED }),
                );
                if ext_dirty {
                    if let Some(sv) = saved {
                        let summary = if ext_cnt == 1 {
                            format!("Saved: Ext 1 = {}", pedal_fs_slot_label(tonex, sv.ext_switches[0]))
                        } else {
                            format!(
                                "Saved: Ext 1 = {}, Ext 2 = {}",
                                pedal_fs_slot_label(tonex, sv.ext_switches[0]),
                                pedal_fs_slot_label(tonex, sv.ext_switches[1]),
                            )
                        };
                        ext_lbl.on_hover_text(summary);
                    }
                }
                for idx in 0..ext_cnt {
                    let sw_dirty = saved.is_some_and(|sv| sv.ext_switches[idx] != cfg.ext_switches[idx]);
                    ui.label(
                        RichText::new(format!("{}:", EXT_NAMES[idx]))
                            .size(11.5)
                            .strong()
                            .color(if sw_dirty { theme::ERR } else { theme::CYAN }),
                    );
                    pedal_fs_slot_combo(
                        ui,
                        tonex,
                        ("tonex_ext_fs", idx),
                        &mut cfg.ext_switches[idx],
                        ext_ok,
                        ext_tip,
                        saved.map(|sv| sv.ext_switches[idx]),
                    );
                }
                let bulk_ext_ok = !tonex.is_connected() || tonex.pedal_fw().pedal_fs_toggle_stomp();
                if ui
                    .add_enabled(
                        ext_ok && bulk_ext_ok,
                        egui::Button::new(RichText::new("Apply Ext FS to all presets").size(11.0)),
                    )
                    .on_hover_text(
                        "Copy these Ext FS 1 / Ext FS 2 assignments to every occupied preset in the active setlist",
                    )
                    .on_disabled_hover_text("Requires OpenRig firmware v1.4.45+")
                    .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::ApplyExtFsToAllPresets));
                }
            });
        });
    }

    if cfg != prev {
        out.push(Intent::Tonex(TonexIntent::SetPedalFs(cfg)));
    }
}

fn show_v16_footswitch_controls(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let v16 = tonex.supports_v16();
    let tip = "Requires OpenRig firmware v1.4.0+ on the pedal.";
    const MODE_NAMES: [&str; 5] = ["A/B Dual", "Stomp", "Cycle", "Looper", "Board"];
    const HOLD_NAMES: [&str; 9] = [
        "Tuner",
        "Bypass",
        "Clear Looper",
        "Freeze (Momentary)",
        "Tap Tempo",
        "Toggle Block",
        "Momentary Stutter",
        "Off",
        "Next Scene",
    ];
    ui.add_enabled_ui(v16, |ui| {
        // Mode Rotation (GF Usability #1)
        let mut cfg = tonex.fs_mode_cfg;
        let prev_cfg = cfg;
        ui.horizontal_wrapped(|ui| {
            openrig_core::widgets::choice_label(ui, "Mode Rotation:");
            for pos in 0..5usize {
                let m = (cfg.order[pos] as usize).min(4);
                let bit = 1u8 << m;
                let mut enabled = cfg.mask & bit != 0;
                let cb = ui.checkbox(&mut enabled, MODE_NAMES[m]);
                let cb = if v16 { cb } else { cb.on_disabled_hover_text(tip) };
                if cb.changed() {
                    let next_mask = if enabled { cfg.mask | bit } else { cfg.mask & !bit };
                    if next_mask != 0 {
                        cfg.mask = next_mask;
                    }
                }
                if pos > 0 && ui.small_button("<").on_hover_text("Move earlier in rotation").clicked() {
                    cfg.order.swap(pos, pos - 1);
                }
                if pos < 4 && ui.small_button(">").on_hover_text("Move later in rotation").clicked() {
                    cfg.order.swap(pos, pos + 1);
                }
            }
        });
        if cfg != prev_cfg {
            out.push(Intent::Tonex(TonexIntent::SetV16FsModeCfg(cfg)));
        }

        // Hold Action Picker (GF Usability #2)
        let mut hold = tonex.fs_hold_cfg;
        let prev_hold = hold;
        ui.horizontal_wrapped(|ui| {
            openrig_core::widgets::choice_label(ui, "Hold Action (v1.6):");
            let sel_label = HOLD_NAMES[(hold.action as usize).min(HOLD_NAMES.len() - 1)];
            let scenes_ok = !tonex.is_connected() || tonex.has_scenes_fw();
            let combo = egui::ComboBox::from_id_salt("v16_fs_hold_action")
                .selected_text(sel_label)
                .show_ui(ui, |ui| {
                    for (idx, name) in HOLD_NAMES.iter().enumerate() {
                        if idx == 8 && !scenes_ok {
                            ui.add_enabled(false, egui::SelectableLabel::new(false, format!("{name} (FW v1.4.40+)")))
                                .on_disabled_hover_text("Requires OpenRig firmware v1.4.40+ on the pedal.");
                        } else {
                            ui.selectable_value(&mut hold.action, idx as u8, *name);
                        }
                    }
                });
            if !v16 {
                combo.response.on_disabled_hover_text(tip);
            }
            if hold.action == pod_midi::tonex::FS_HOLD_TOGGLE_BLOCK {
                let blk_idx = (hold.arg0 as usize).min(pod_midi::tonex::FX_NUM_BLOCKS - 1);
                egui::ComboBox::from_id_salt("v16_fs_hold_block")
                    .selected_text(block_category_title(blk_idx))
                    .show_ui(ui, |ui| {
                        for b in 0..pod_midi::tonex::FX_NUM_BLOCKS {
                            ui.selectable_value(&mut hold.arg0, b as u8, block_category_title(b));
                        }
                    });
            }
        });
        if hold != prev_hold {
            out.push(Intent::Tonex(TonexIntent::SetV16FsHoldCfg(hold)));
        }
    });

    ui.add_space(4.0);
    footswitch_options(ui, tonex, out);
}

/// Why the footswitch options are greyed out, for the pedal that's connected.
fn fs_opts_needs(tonex: &TonexManager) -> &'static str {
    if tonex.bundled_fw().is_some_and(|fw| fw.ver < crate::tonex::V1415_FW) {
        "This pedal's firmware doesn't have this yet. It comes with a later update."
    } else {
        "Needs pedal firmware v1.4.15 or newer (Firmware window)."
    }
}

/// When the footswitches react, and what the active preset's own switch does (TONEX Pedal).
/// By AgenticElemental (PR #165).
fn footswitch_options(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    use pod_midi::tonex::{
        EXT_JACK_EXP_PEDAL, EXT_JACK_SW1_LATCH, EXT_JACK_SW1_NC, EXT_JACK_SW1_NO,
        EXT_JACK_SW2_LATCH, EXT_JACK_SW2_NC, EXT_JACK_SW2_NO, FS_ACTIVE_BYPASS,
        FS_ACTIVE_NO_BYPASS, FS_ACTIVE_RELOAD, FS_TRIG_PRESS_CHORD, FS_TRIG_PRESS_INSTANT,
        FS_TRIG_RELEASE,
    };
    let one = !tonex.is_tonex_pedal();
    let triggers: &[(u8, &str, &str)] = if one {
        &[
            (FS_TRIG_RELEASE, "On release", "Reacts when you let go of the footswitch, so holding it can do something else."),
            (FS_TRIG_PRESS_INSTANT, "On press", "Reacts the moment you press. Holding the footswitch then does nothing extra; ALT + footswitch and the Looper work as before."),
        ]
    } else {
        &[
            (FS_TRIG_RELEASE, "On release", "Reacts when you let go of a footswitch, so holding one and pressing two together can do something else."),
            (FS_TRIG_PRESS_CHORD, "On press, keep A+B / B+C", "Reacts 40 ms after you press, just long enough to notice two switches together for the previous or next bank."),
            (FS_TRIG_PRESS_INSTANT, "On press, at once", "Reacts the moment you press. A+B and B+C no longer change the bank; the PRESET knob still does."),
        ]
    };
    let actives: &[(u8, &str, &str)] = &[
        (FS_ACTIVE_BYPASS, "Bypass on/off", "Pressing the switch of the preset you're on turns bypass on or off."),
        (FS_ACTIVE_NO_BYPASS, "Nothing", "Pressing the switch of the preset you're on never bypasses it by accident. If the pedal is bypassed, it turns it back on."),
        (FS_ACTIVE_RELOAD, "Reload saved", "Pressing the switch of the preset you're on brings back its saved sound. Changes you didn't save are gone."),
    ];
    let can = tonex.supports_fs_opts();
    let mut opts = tonex.fs_opts_cfg;
    if one && opts.trigger_mode != FS_TRIG_RELEASE {
        opts.trigger_mode = FS_TRIG_PRESS_INSTANT; // one switch, no pairs to wait for
    }
    let before = opts;
    let chips = |ui: &mut egui::Ui, value: &mut u8, choices: &[(u8, &str, &str)]| {
        for &(v, label, tip) in choices {
            chip_value(ui, value, v, label, theme::CYAN).on_hover_text(tip).on_disabled_hover_text(fs_opts_needs(tonex));
        }
    };
    ui.add_enabled_ui(can, |ui| {
        ui.horizontal_wrapped(|ui| {
            openrig_core::widgets::choice_label(ui, "Footswitch reacts:");
            chips(ui, &mut opts.trigger_mode, triggers);
            if !one {
                ui.separator();
                openrig_core::widgets::choice_label(ui, "Active preset's switch:");
                chips(ui, &mut opts.active_action, actives);
            }
        });
        if opts.trigger_mode != FS_TRIG_RELEASE {
            let note = "The hold actions are off while the footswitch reacts on press (the Looper keeps its own).";
            ui.label(RichText::new(note).size(10.5).color(theme::MUTED));
        }
        if !one {
            let ext_ok = tonex.supports_ext_fs();
            let ext_modes: &[(u8, &str)] = &[
                (EXT_JACK_EXP_PEDAL, "Expression Pedal (TRS)"),
                (EXT_JACK_SW1_NO, "Single Footswitch (Momentary NO)"),
                (EXT_JACK_SW1_NC, "Single Footswitch (Momentary NC)"),
                (EXT_JACK_SW1_LATCH, "Single Footswitch (Latching)"),
                (EXT_JACK_SW2_NO, "Dual Footswitch (TRS Momentary NO)"),
                (EXT_JACK_SW2_NC, "Dual Footswitch (TRS Momentary NC)"),
                (EXT_JACK_SW2_LATCH, "Dual Footswitch (TRS Latching)"),
            ];
            let cur_lbl = ext_modes
                .iter()
                .find(|&&(m, _)| m == opts.ext_ctrl_mode)
                .map_or("Expression Pedal (TRS)", |&(_, l)| l);
            ui.add_space(4.0);
            ui.add_enabled_ui(ext_ok, |ui| {
                ui.horizontal_wrapped(|ui| {
                    openrig_core::widgets::choice_label(ui, "EXT CONTROL jack:");
                    let cb = egui::ComboBox::from_id_salt("tonex_ext_ctrl_jack_mode")
                        .selected_text(cur_lbl)
                        .fit_width(ui, 235.0)
                        .show_ui(ui, |ui| {
                            for &(m, l) in ext_modes {
                                ui.selectable_value(&mut opts.ext_ctrl_mode, m, l);
                            }
                        });
                    if !ext_ok {
                        cb.response.on_disabled_hover_text("Requires OpenRig firmware v1.4.41+ on the pedal.");
                    } else {
                        cb.response.on_hover_text(
                            "Choose whether the rear EXT CONTROL jack reads an Expression Pedal or an external Single (TS) / Dual (TRS) Footswitch (assignable to Scene 4, blocks, Tap Tempo, etc. in all modes).",
                        );
                    }
                });
            });
        }
    });
    if opts != before {
        out.push(Intent::Tonex(TonexIntent::SetV16FsOptsCfg(opts)));
    }
}

fn v16_flag_toggle(ui: &mut egui::Ui, tonex: &TonexManager, flag: u16, label: &str, help: &str, out: &mut Vec<Intent>) {
    let v16 = tonex.supports_v16();
    let tip = if v16 { help } else { "Requires OpenRig firmware v1.4.0+ on the pedal." };
    let mut on = tonex.v16_extras.flags & flag != 0;
    adaptive::row(ui, |ui| {
        if ui.available_width() >= 430.0 {
            ui.add_space(132.0);
        }
        ui.add_enabled_ui(v16, |ui| {
            let r = ui.checkbox(&mut on, label).on_hover_text(tip);
            let r = if v16 { r } else { r.on_disabled_hover_text(tip) };
            if r.changed() {
                let flags = if on {
                    tonex.v16_extras.flags | flag
                } else {
                    tonex.v16_extras.flags & !flag
                };
                out.push(Intent::Tonex(TonexIntent::SetV16PresetFlags(flags)));
            }
        });
    });
}

fn show_looper_drawer(ui: &mut egui::Ui, tonex: &mut TonexManager, midi: Midi, out: &mut Vec<Intent>) {
    let v16 = tonex.supports_v16();
    let tip = "Requires OpenRig firmware v1.4.0+ on the pedal.";
    ui.horizontal(|ui| {
        openrig_core::widgets::choice_label(ui, "Position:");
        let mut pos = tonex.v16_extras.looper_pos & 1;
        let prev_pos = pos;
        ui.add_enabled_ui(v16, |ui| {
            let r0 = chip_value(ui, &mut pos, pod_midi::tonex::LOOPER_POS_POST, "Post-Chain", theme::CYAN);
            let r1 = chip_value(ui, &mut pos, pod_midi::tonex::LOOPER_POS_PRE, "Pre-Chain", theme::CYAN);
            if !v16 {
                r0.on_disabled_hover_text(tip);
                r1.on_disabled_hover_text(tip);
            }
        });
        if pos != prev_pos {
            out.push(Intent::Tonex(TonexIntent::SetV16LooperPos(pos)));
        }
    });
    ui.add_space(4.0);
    let snap = LooperSnapshot {
        selected: tonex.looper_sel,
        mem_pct: tonex.looper_mem,
        restart: tonex.looper_restart,
        loops: [looper_loop(tonex, 0), looper_loop(tonex, 1), looper_loop(tonex, 2)],
        tone: if tonex.looper_has_tone() {
            LoopTone::Db(12.0)
        } else {
            LoopTone::Unavailable(
                "Bass / Mid / Treble for each loop need OpenRig firmware v1.3.41 or newer on the pedal (Firmware window: Step 1 tries it, Step 3 installs it).",
            )
        },
        modes: if tonex.looper_has_modes() {
            LoopModes::Available
        } else {
            LoopModes::Unavailable(
                "Reverse and Half speed need OpenRig firmware v1.3.46 or newer on the pedal (Firmware window: Step 1 tries it, Step 3 installs it).",
            )
        },
    };
    let help = LooperHelp {
        tap: "Like a stomp on this loop: an empty loop records, a recording loop closes and plays, a playing loop mutes, a muted one plays. On the pedal, tap ALT until this loop is selected, then stomp.",
        stop_one: "Stops this loop and leaves the others running.",
        clear_one: "Clears this loop. On the pedal, select it with ALT, hold the stomp for one second, then let go before three seconds (at three seconds the tuner opens instead).",
        all_tap: "All loops at once. On the pedal, tap ALT past loop 3: one stomp stops every loop, the next starts them again together from the top, and the four knobs turn them all together. A double-tap on any loop also stops them all.",
        all_clear: "Clears every loop. On the pedal, select All loops with ALT, then hold the stomp for one second and let go before three seconds.",
        level: "Playback level for this loop. On the pedal in Looper mode, Volume sets the selected loop's (or all of them together).",
        tone: [
            "This loop's bass, -12 to +12 dB around 120 Hz. Changes its playback only, never the recording. On the pedal in Looper mode, the Bass knob sets the selected loop's.",
            "This loop's mids, -12 to +12 dB around 800 Hz. Changes its playback only, never the recording. On the pedal in Looper mode, the Mid knob sets the selected loop's.",
            "This loop's treble, -12 to +12 dB above 3.5 kHz. Changes its playback only, never the recording. On the pedal in Looper mode, the Treble knob sets the selected loop's.",
        ],
        reverse: "Plays this loop backwards, from where it is (switch it any time; the recording stays as it was). On the pedal in Looper mode, hold ALT and turn Bass down for reverse, up for forward (the selected loop, or all of them with All).",
        half_speed: "Plays this loop at half speed: an octave down and twice as long. On the pedal in Looper mode, hold ALT and turn Mid down for half speed, up for normal speed.",
        mapping: Some("Right-click: Map Key / MIDI"),
    };
    let decorate = &mut |w: LooperWidget, resp: &egui::Response| {
        let target = match w {
            LooperWidget::Tap(i) => Target::TonexLoopTap { index: i },
            LooperWidget::Stop(i) => Target::TonexLoopStop { index: i },
            LooperWidget::Clear(i) => Target::TonexLoopClear { index: i },
            LooperWidget::Level(i) => Target::TonexLoopLevel { index: i },
            LooperWidget::Tone(i, band) => Target::TonexLoopTone { index: i, band },
            LooperWidget::Reverse(i) => Target::TonexLoopReverse { index: i },
            LooperWidget::HalfSpeed(i) => Target::TonexLoopHalf { index: i },
        };
        midi_menu::attach(resp, target, midi, out);
    };
    show_looper_card_with(
        ui,
        &snap,
        &help,
        &mut |cmd| match cmd {
            LooperCommand::Select(i) => tonex.looper_cmd(LOOPER_SELECT, i, 0),
            LooperCommand::Tap(i) => tonex.looper_tap(i),
            LooperCommand::StopOne(i) => tonex.looper_stop(i),
            LooperCommand::Clear(i) => tonex.looper_clear(i),
            LooperCommand::Level(i, v) => tonex.looper_cmd(LOOPER_LEVEL, i, v),
            LooperCommand::InputLevel(i, v) => tonex.looper_cmd(LOOPER_IN_LEVEL, i, v),
            LooperCommand::Tone(i, band, v) => tonex.looper_set_tone(i, band, v),
            LooperCommand::Reverse(i, on) => tonex.looper_set_mode(i, false, Some(on)),
            LooperCommand::HalfSpeed(i, on) => tonex.looper_set_mode(i, true, Some(on)),
        },
        decorate,
    );
}

fn looper_loop(tonex: &TonexManager, i: usize) -> LooperLoop {
    let (state, level, in_level, tenths) = tonex.looper_loops[i];
    let m = tonex.looper_modes.unwrap_or_default()[i];
    LooperLoop {
        state,
        level,
        in_level,
        tenths,
        peak: tonex.looper_peaks[i],
        tone: tonex.looper_tone[i],
        reverse: m & pod_midi::tonex::LOOP_MODE_REVERSE != 0,
        half_speed: m & pod_midi::tonex::LOOP_MODE_HALF != 0,
    }
}

/// The pedal's Bass · Mid · Treble lights with the one for footswitch mode `mode` lit white: what the
/// pedal shows while ALT is held (Bass = A/B Dual, Mid = Stomp Bypass, Treble = Extended Cycle,
/// all three = Looper, all three off = Pedalboard).
fn footswitch_mode_dots(ui: &mut egui::Ui, mode: usize) {
    let h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, h), Sense::hover());
    let p = ui.painter();
    for i in 0..3 {
        let c = pos2(rect.left() + 5.0 + i as f32 * 8.0, rect.center().y);
        let lit = (mode <= 2 && i == mode) || mode == 3;
        if lit {
            p.circle_filled(c, 3.2, Color32::WHITE);
        } else {
            p.circle_filled(c, 2.6, Color32::from_rgb(66, 70, 82));
        }
    }
    let tip = match mode {
        3 => "On the pedal, hold ALT: all three lights are white in Looper mode.".to_string(),
        4 => "On the pedal, hold ALT: all three lights are off in Pedalboard mode.".to_string(),
        _ => {
            let led = ["Bass", "Mid", "Treble"][mode.min(2)];
            format!("On the pedal, hold ALT: the {led} light is white in this mode. Tap the stomp switch (ALT still held) to change mode.")
        }
    };
    resp.on_hover_text(tip);
}

/// The pedal's Bass / Mid / Treble lights, small: `mask` bit 0 Bass, 1 Mid, 2 Treble lit in `col`.
fn pedal_light_dots(ui: &mut egui::Ui, mask: u8, col: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(24.0, 7.0), Sense::hover());
    for l in 0..3 {
        let c = pos2(rect.center().x + (l as f32 - 1.0) * 8.0, rect.center().y);
        let on = (mask & (1u8 << l)) != 0;
        ui.painter().circle_filled(c, if on { 3.0 } else { 2.4 }, if on { col } else { Color32::from_rgb(66, 70, 82) });
    }
}

/// Pedalboard Mode 5 focused-slot picker inside the Footswitch drawer: shows all 14 blocks in chain
/// order with their ON/OFF state and lets the user click any block to focus it on the pedal knobs.
/// On firmware v1.3.45+ each block also shows the pedal lights that mark its place in the chain.
fn show_pb_focus_picker(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let lights = tonex.fw_ver.is_none_or(|v| v >= pod_midi::tonex::PB_POSITION_LEDS_FW);
    let note = if lights { " · under each: the pedal's lights for it" } else { "" };
    ui.label(RichText::new(format!("Mode 5 Focused Block (knobs edit its 4 params){note}:")).size(11.5).color(theme::MUTED));

    /// One block of the chain: a button with the pedal's lights for its place under it.
    struct Item {
        blk: usize,
        button: egui::Button<'static>,
        width: f32,
        hover: String,
        led: (u8, Color32),
    }
    let focus_blk = (tonex.pb_focus as usize).min(pod_midi::tonex::FX_NUM_BLOCKS - 1);
    let pad = ui.spacing().button_padding.x;
    let mut items = Vec::new();
    for (pos, &b) in tonex.chain_order.iter().enumerate() {
        let blk = b as usize;
        if blk >= pod_midi::tonex::FX_NUM_BLOCKS {
            continue;
        }
        let fb = tonex.fx[blk];
        let (short_cat, full_name, color) = block_meta(fx_effective_block(blk, fb.model));
        let is_focused = blk == focus_blk;
        let dot = if fb.enabled { "●" } else { "○" };
        let txt = RichText::new(format!("{dot} {short_cat}")).size(11.0);
        let txt = if is_focused {
            txt.strong().color(Color32::WHITE)
        } else if fb.enabled {
            txt.color(color)
        } else {
            txt.color(theme::MUTED)
        };
        let width = egui::WidgetText::from(txt.clone())
            .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button)
            .size()
            .x
            + 2.0 * pad;
        let button = if is_focused {
            egui::Button::new(txt).fill(color.gamma_multiply(0.35)).stroke(Stroke::new(1.5_f32, color))
        } else {
            egui::Button::new(txt).fill(theme::PANEL)
        }
        .wrap_mode(egui::TextWrapMode::Extend);
        let (mask, ci) = pod_midi::tonex::pb_position_leds(pos);
        let state = if fb.enabled { "ON" } else { "OFF" };
        let hover = if lights {
            let lit = ["Bass", "Mid", "Treble"]
                .iter()
                .enumerate()
                .filter(|(l, _)| mask & (1u8 << l) != 0)
                .map(|(_, n)| *n)
                .collect::<Vec<_>>()
                .join(" + ");
            let colour = PALETTE_NAMES[ci as usize].to_lowercase();
            format!("{full_name} ({state}) · block {} in the chain: on the pedal {lit} light {colour} · Click to focus on Pedalboard Mode 5 knobs", pos + 1)
        } else {
            format!("{full_name} ({state}) · Click to focus on Pedalboard Mode 5 knobs")
        };
        items.push(Item { blk, button, width, hover, led: (mask, PALETTE_COLORS[ci as usize]) });
    }

    // Rows of whole blocks, each top-aligned, so every block's lights line up under it.
    let gap = ui.spacing().item_spacing.x;
    let max_w = ui.available_width();
    let mut rows: Vec<Vec<Item>> = vec![Vec::new()];
    let mut row_w = 0.0;
    for it in items {
        if row_w > 0.0 && row_w + gap + it.width > max_w {
            rows.push(Vec::new());
            row_w = 0.0;
        }
        row_w += if row_w > 0.0 { gap } else { 0.0 } + it.width;
        rows.last_mut().expect("a row").push(it);
    }
    for row in rows {
        ui.horizontal_top(|ui| {
            for it in row {
                let clicked = ui
                    .allocate_ui_with_layout(vec2(it.width, 0.0), egui::Layout::top_down(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let clicked = ui.add(it.button).on_hover_text(&it.hover).clicked();
                        if lights {
                            pedal_light_dots(ui, it.led.0, it.led.1);
                        }
                        clicked
                    })
                    .inner;
                if clicked {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_PB_FOCUS, value: it.blk as u8 }));
                    out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Block(it.blk))));
                }
            }
        });
    }
}

/// Extended Cycle through the bank you're in: how many of its slots, counted from the first.
/// Asked for by aaronflynt (#163), built by AgenticElemental (PR #165).
fn cycle_range_choice(ui: &mut egui::Ui, tonex: &TonexManager, opts: &mut pod_midi::tonex::TonexFsOptsCfg) {
    use pod_midi::tonex::{FS_CYCLE_BANK_MAX, FS_CYCLE_BANK_MIN, FS_CYCLE_CURRENT_BANK};
    let label = |v: u8| if v == FS_CYCLE_CURRENT_BANK { format!("All {FS_CYCLE_BANK_MAX} slots") } else { format!("First {v} slots") };
    let now = opts.sanitized().ext_cycle_bank;
    ui.separator();
    openrig_core::widgets::choice_label(ui, "Slots:");
    ui.add_enabled_ui(tonex.supports_fs_opts(), |ui| {
        egui::ComboBox::from_id_salt("tonex_ext_bank_range")
            .selected_text(label(now))
            .fit_width(ui, 118.0)
            .show_ui(ui, |ui| {
                for v in std::iter::once(FS_CYCLE_CURRENT_BANK).chain(FS_CYCLE_BANK_MIN..FS_CYCLE_BANK_MAX) {
                    ui.selectable_value(&mut opts.ext_cycle_bank, v, label(v));
                }
            })
            .response
            .on_hover_text("Keep the footswitch to the first slots of each bank. The other slots stay for MIDI and OpenRig.")
            .on_disabled_hover_text(fs_opts_needs(tonex));
    });
}

/// Extended Cycle through the bank you're in, or its first `limit` slots: which ones those are now.
fn cycle_bank_note(ui: &mut egui::Ui, tonex: &TonexManager, limit: usize) {
    use crate::tonex::BANK_SIZE;
    let bank = tonex.active_slot as usize / BANK_SIZE;
    let first = bank * BANK_SIZE + 1;
    let last = (bank * BANK_SIZE + limit).min(tonex.slot_count());
    let which = if limit < BANK_SIZE { format!("the first {limit} slots of the bank you're in") } else { "the bank you're in".into() };
    let note = format!(
        "The footswitch steps through the filled presets of {which} (now Bank {:02}, slots {first:02}–{last:02}). \
         Pick a preset from another bank, in the list or over MIDI, to cycle that one.",
        bank + 1
    );
    ui.add_space(4.0);
    ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
}

/// Extended Cycle through a list: a card per step with its lights and its preset. True when a step
/// got another preset (in `slots`).
fn cycle_step_cards(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    count: u8,
    led_mode: u8,
    bank_colors: &[u8; 4],
    slots: &mut [u8; 16],
    out: &mut Vec<Intent>,
) -> bool {
    let mut changed = false;
    ui.add_space(6.0);
    let presets = tonex.presets();
    let slot_short = |s: u8| -> String {
        let idx = (s as usize).min(presets.len().saturating_sub(1));
        let n = &presets[idx].name;
        if n.is_empty() { format!("{:02}", idx + 1) } else { format!("{:02}: {}", idx + 1, n) }
    };
    let per_row = if matches!(led_mode, 1 | 4) { 4usize } else { 5usize };
    let total = count as usize;
    let num_rows = (total + per_row - 1) / per_row;
    // Every step card gets the same width (the row split evenly), so rows line up whatever
    // the preset names; the dropdown fills the rest of its card and truncates long names.
    let gap = ui.spacing().item_spacing.x;
    let card_w = ((ui.available_width() - gap * (per_row as f32 - 1.0)) / per_row as f32).floor().max(150.0);
    let card_inner_w = card_w - 2.0 * 6.0 - 2.0; /* inner margin + stroke */
    let card_inner_h = ui.spacing().interact_size.y + 4.0; /* one height for every card: top edges line up */
    for row_idx in 0..num_rows {
        let start = row_idx * per_row;
        let end = (start + per_row).min(total);
        ui.horizontal_top(|ui| {
            for step in start..end {
                let letter = (b'A' + step as u8) as char;
                let target_slot = slots[step];
                let is_cur = tonex.active_slot == target_slot;
                let slot_loaded = tonex.slot_is_loaded(target_slot as usize);
                let (mask, col) = ext_step_leds(step, led_mode, bank_colors);
                let border = if is_cur {
                    theme::OK
                } else if !slot_loaded {
                    theme::WARN
                } else if led_mode != 0 {
                    col.gamma_multiply(0.45)
                } else {
                    Color32::from_rgb(48, 51, 60)
                };
                egui::Frame::default()
                    .fill(if is_cur { Color32::from_rgb(38, 52, 46) } else { Color32::from_rgb(30, 32, 39) })
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(6, 3))
                    .show(ui, |ui| {
                        ui.set_width(card_inner_w);
                        ui.set_height(card_inner_h);
                        ui.horizontal_centered(|ui| {
                            let step_tip = if slot_loaded {
                                format!("Click to jump to Step {letter} (Slot {:02})", target_slot + 1)
                            } else {
                                format!("Slot {:02} is not loaded in pedal RAM yet — click to load & activate", target_slot + 1)
                            };
                            let letter_col = if led_mode != 0 { col } else { theme::TEXT };
                            if ui
                                .add(egui::Button::new(RichText::new(format!("{letter}")).strong().monospace().size(11.5).color(letter_col)).frame(false))
                                .on_hover_text(step_tip)
                                .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::SelectSlot(target_slot)));
                            }
                            if led_mode != 0 {
                                // Live 4-LED preview (Bass, Mid, Treble, Alt)
                                let (rect, _) = ui.allocate_exact_size(vec2(38.0, ui.spacing().interact_size.y), Sense::hover());
                                let p = ui.painter();
                                for l in 0..4 {
                                    let cx = rect.left() + 5.0 + l as f32 * 9.0;
                                    let cy = rect.center().y;
                                    let on = (mask & (1u8 << l)) != 0;
                                    let r = if l == 3 { 4.2 } else { 3.1 };
                                    let lc = if l == 3 { ext_alt_color(tonex, step, led_mode, target_slot, col) } else { col };
                                    p.circle_filled(pos2(cx, cy), r, if on { lc } else { Color32::from_rgb(66, 70, 82) });
                                }
                            }
                            let combo = egui::ComboBox::from_id_salt(("tonex_ext_step", step))
                                .selected_text(slot_short(slots[step]))
                                .width(ui.available_width())
                                .truncate()
                                .show_ui(ui, |ui| {
                                    for s in 0..tonex.slot_count().min(tonex.presets().len()) as u8 {
                                        if ui.selectable_label(slots[step] == s, slot_short(s)).clicked() {
                                            slots[step] = s;
                                            changed = true;
                                        }
                                    }
                                });
                            combo.response.on_hover_text(slot_short(slots[step]));
                        });
                    });
            }
        });
        if row_idx + 1 < num_rows {
            ui.add_space(4.0);
        }
    }
    changed
}

fn show_ext_cycle_config(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let mut count = tonex.ext_count.clamp(2, NUM_SLOTS as u8);
    let mut led_mode = tonex.ext_led_mode.min(pod_midi::tonex::EXT_LED_MODE_MAX);
    let mut bank_colors = tonex.ext_bank_colors;
    let mut slots = tonex.ext_slots;
    let mut changed = false;
    let bank_limit = tonex.fs_opts_cfg.bank_cycle_limit();
    let bank_cycle = bank_limit.is_some();

    egui::Frame::default()
        .fill(Color32::from_rgb(24, 26, 32))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let opts_ok = tonex.supports_fs_opts();
            let mut opts = tonex.fs_opts_cfg;
            let prev_opts = opts;
            ui.horizontal_wrapped(|ui| {
                openrig_core::widgets::choice_label(ui, "Cycle through:");
                ui.add_enabled_ui(opts_ok, |ui| {
                    use openrig_core::widgets::choice_chip;
                    let c0 = choice_chip(ui, !bank_cycle, "My list", theme::CYAN)
                        .on_hover_text("The 2 to 16 presets you pick below, in that order.");
                    let c1 = choice_chip(ui, bank_cycle, "The bank I'm in", theme::CYAN)
                        .on_hover_text("The filled presets of the bank you're in (15 slots, or the first few); empty slots are skipped.");
                    if c0.clicked() {
                        opts.ext_cycle_bank = pod_midi::tonex::FS_CYCLE_CUSTOM;
                    } else if c1.clicked() && !bank_cycle {
                        opts.ext_cycle_bank = pod_midi::tonex::FS_CYCLE_CURRENT_BANK;
                    }
                    if !opts_ok {
                        c0.on_disabled_hover_text(fs_opts_needs(tonex));
                        c1.on_disabled_hover_text(fs_opts_needs(tonex));
                    }
                });

                if bank_cycle {
                    cycle_range_choice(ui, tonex, &mut opts);
                } else {
                    ui.separator();
                    openrig_core::widgets::choice_label(ui, "Cycle Steps:");
                    if ui.add_enabled(count > 2, egui::Button::new("−").min_size(vec2(22.0, 20.0))).clicked() {
                        count -= 1;
                        changed = true;
                    }
                    ui.label(RichText::new(format!("{count}")).monospace().strong().size(12.0));
                    if ui.add_enabled(count < NUM_SLOTS as u8, egui::Button::new("+").min_size(vec2(22.0, 20.0))).clicked() {
                        count += 1;
                        changed = true;
                    }
                }
                if opts != prev_opts {
                    out.push(Intent::Tonex(TonexIntent::SetV16FsOptsCfg(opts)));
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                openrig_core::widgets::choice_label(ui, "4-LED Indicator:");
                let led_mode_name = |m: u8| match m {
                    0 => "Off (Level Meter)",
                    1 => "1-of-4 + Bank Color (4/bank)",
                    2 => "1-of-4 + All-4 (5/bank: E=All4)",
                    4 => "3-light + Preset Color on ALT (4/bank)",
                    _ => "4-Bit Binary (1–16)",
                };
                egui::ComboBox::from_id_salt("tonex_ext_led_mode")
                    .selected_text(led_mode_name(led_mode))
                    .fit_width(ui, 210.0)
                    .show_ui(ui, |ui| {
                        for m in [1u8, 4, 2, 3, 0] {
                            let ok = m != 4 || tonex.ext_preset_alt_supported();
                            let r = ui.add_enabled(ok, egui::SelectableLabel::new(led_mode == m, led_mode_name(m)));
                            let r = if m == 4 {
                                let tip = "Bass / Mid / Treble count the bank's steps (A, B, C, then all three for D) in the bank colour; \
                                           ALT keeps each preset's own colour.";
                                if ok {
                                    r.on_hover_text(tip)
                                } else {
                                    r.on_disabled_hover_text(format!("{tip}\nNeeds pedal firmware v1.3.46 or newer (Firmware window)."))
                                }
                            } else {
                                r
                            };
                            if r.clicked() {
                                led_mode = m;
                                changed = true;
                            }
                        }
                    });

                if led_mode != 0 {
                    let eff_count = bank_limit.unwrap_or(count as usize);
                    let banks_needed = match led_mode {
                        1 | 4 => (eff_count + 3) / 4,
                        2 => (eff_count + 4) / 5,
                        _ => if eff_count >= 16 { 2 } else { 1 },
                    }
                    .clamp(1, 4);
                    ui.separator();
                    for b in 0..banks_needed {
                        let range_lbl = match led_mode {
                            1 | 4 => format!("B{} ({}–{}):", b + 1, (b'A' + (b * 4) as u8) as char, (b'A' + ((b * 4 + 3).min(eff_count - 1)) as u8) as char),
                            2 => format!("B{} ({}–{}):", b + 1, (b'A' + (b * 5) as u8) as char, (b'A' + ((b * 5 + 4).min(eff_count - 1)) as u8) as char),
                            _ => if b == 0 { "1–15:".into() } else { "16:".into() },
                        };
                        openrig_core::widgets::choice_label(ui, &range_lbl);
                        let cur_ci = (bank_colors[b] as usize) & 7;
                        egui::ComboBox::from_id_salt(("tonex_bank_col", b))
                            .selected_text(RichText::new(PALETTE_NAMES[cur_ci]).color(PALETTE_COLORS[cur_ci]))
                            .fit_width(ui, 74.0)
                            .show_ui(ui, |ui| {
                                for ci in 0..7usize {
                                    if ui
                                        .selectable_label(cur_ci == ci, RichText::new(PALETTE_NAMES[ci]).color(PALETTE_COLORS[ci]))
                                        .clicked()
                                    {
                                        bank_colors[b] = ci as u8;
                                        changed = true;
                                    }
                                }
                            });
                    }
                }
            });

            if let Some(limit) = bank_limit {
                cycle_bank_note(ui, tonex, limit);
            } else if cycle_step_cards(ui, tonex, count, led_mode, &bank_colors, &mut slots, out) {
                changed = true;
            }
        });

    if changed {
        out.push(Intent::Tonex(TonexIntent::SetExtStompCfg {
            count,
            led_mode,
            bank_colors,
            slots,
        }));
    }
}

fn merge_blend_fmt(v: u8) -> String {
    if v == 64 {
        "A + B".into()
    } else if v < 64 {
        format!("A + {}% B", (v as u32 * 100) / 64)
    } else {
        format!("{}% A + B", ((127 - v) as u32 * 100) / 63)
    }
}

fn split_inspector_card(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) -> egui::Response {
    let first_intent = out.len();
    let color = Color32::from_rgb(75, 200, 220);
    let selected = tonex.selected_node == TonexSelection::Split;
    let mut sp = tonex.split;
    let prev = sp;

    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, 28.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), color);
                ui.vertical(|ui| {
                    ui.label(RichText::new("PARALLEL ROUTING · SPLIT NODE").size(10.0).color(theme::MUTED));
                    card_title(ui, "Signal Split (Path A // Path B)", true, &unsaved::node_changes(ui.ctx(), tonex, NodeId::Split));
                });
                let et = tonex.v16_extras.env_trig;
                if et.enabled() && et.target_kind == pod_midi::tonex::ENV_TGT_SPLIT_BLEND {
                    if ui
                        .small_button(RichText::new("Level Trigger ->").size(11.0).color(theme::CYAN))
                        .on_hover_text("Jump to Input card to edit Level Trigger")
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Input)));
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Split Type:").size(12.0).color(theme::MUTED));
                chip_value(ui, &mut sp.split_type, 0, "Y-Split (Full Signal to A & B)", theme::CYAN)
                    .on_hover_text("Sends identical full-range guitar signal to both Path A and Path B (classic dual-amp or dual-cab)");
                chip_value(ui, &mut sp.split_type, 1, "Crossover (Lows → A · Highs → B)", theme::CYAN)
                    .on_hover_text("Splits by frequency: low frequencies go to Path A, highs go to Path B (great for bass or tight modern metal!)");
            });
            if sp.split_type == 1 {
                ui.add_space(4.0);
                adaptive::row(ui, |ui| {
                    left_label(ui, 128.0, RichText::new("Crossover Freq").size(12.0));
                    let mut r = ui.add(rig::primary_slider(ui, &mut sp.xover_cc, 0..=127).show_value(false));
                    rig::reset_on_double_click(ui, &mut r, &mut sp.xover_cc, 64);
                    apply_wheel_u8(ui, &mut r, &mut sp.xover_cc, 0..=127, 1);
                    rig::typable_u8(ui, "xover", 64.0, &mut sp.xover_cc, 0..=127, |v| format!("{:.0} Hz", 80.0 * 50.0_f32.powf(v as f32 / 127.0)), |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                    knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_XOVER as usize, "Crossover Freq", out);
                });
            }
        })
        .response;

    if sp != prev {
        out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
    }
    let jumped = out[first_intent..].iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SelectNode(_))));
    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) && !jumped {
        out.push(Intent::Tonex(TonexIntent::FocusCard(TonexSelection::Split)));
    }
    resp
}

fn merge_inspector_card(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    midi: Midi,
    out: &mut Vec<Intent>,
) -> egui::Response {
    let color = Color32::from_rgb(235, 175, 75);
    let selected = tonex.selected_node == TonexSelection::Merge;
    let mut sp = tonex.split;
    let prev = sp;

    let pan_fmt = |v: u8| -> String {
        let p = (v as i32) - 64;
        if p.abs() <= 2 {
            "Center".into()
        } else if p < 0 {
            format!("L {}", (-p * 100) / 64)
        } else {
            format!("R {}", (p * 100) / 63)
        }
    };
    let lvl_fmt = |v: u8| -> String {
        if v == 0 { "Mute".into() } else { format!("{}%", (v as u32 * 100) / 96) }
    };

    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, 28.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), color);
                ui.vertical(|ui| {
                    ui.label(RichText::new("PARALLEL ROUTING · MERGE NODE").size(10.0).color(theme::MUTED));
                    card_title(ui, "Path A + Path B Mixer", true, &unsaved::node_changes(ui.ctx(), tonex, NodeId::Merge));
                });
                ui.add_space(12.0);
                let mut inv_b = (sp.flags & 1) != 0;
                if ui
                    .checkbox(&mut inv_b, RichText::new("Invert Phase B (180°)").size(12.0))
                    .on_hover_text("Flip polarity of Path B — fixes thin/hollow sound when blending two amps or two cab IRs")
                    .changed()
                {
                    if inv_b { sp.flags |= 1; } else { sp.flags &= !1; }
                }
                if ui.small_button("Pan L / R").on_hover_text("Quickly pan Path A Left and Path B Right for wide stereo!").clicked() {
                    sp.pan_a = 0;
                    sp.pan_b = 127;
                }
                if ui.small_button("Center Both").clicked() {
                    sp.pan_a = 64;
                    sp.pan_b = 64;
                }
                if openrig_core::widgets::choice_chip(
                    ui,
                    tonex.is_foh_amp_split(),
                    "FOH L (Cab) · Amp R (No Cab)",
                    theme::CYAN,
                )
                .on_hover_text("One-click stage split: Left = FOH with Cab 1 ON, Right = Stage Amp with no Cab")
                .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::ApplyFohAmpSplit));
                }
            });
            ui.add_space(6.0);
            let blend_fmt = merge_blend_fmt;
            adaptive::row(ui, |ui| {
                left_label(ui, 128.0, RichText::new("A / B Blend").size(12.0));
                let mut br = ui
                    .add(rig::primary_slider(ui, &mut sp.blend_cc, 0..=127).show_value(false))
                    .on_hover_text("0 = 100% Path A · 50% = Full A + Full B · 100% = 100% Path B · double-click: A+B · right-click: Map MIDI / Expression");
                rig::reset_on_double_click(ui, &mut br, &mut sp.blend_cc, 64);
                apply_wheel_u8_distinct(ui, &mut br, &mut sp.blend_cc, 0..=127, blend_fmt);
                rig::typable_u8(ui, "blend", 76.0, &mut sp.blend_cc, 0..=127, blend_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                knob_menu::badge(ui, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_BLEND as usize, "A / B Blend");
                midi_menu::badge_published(ui, &Target::TonexSplitBlend);
                midi_menu::attach_with(&br, Target::TonexSplitBlend, midi, out, |ui, out| {
                    knob_menu::menu_section(ui, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_BLEND as usize, "A / B Blend", out);
                    ui.separator();
                });
            });
            adaptive::row(ui, |ui| {
                left_label(ui, 128.0, RichText::new("Path A Level").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.level_a, 0..=127).show_value(false));
                rig::reset_on_double_click(ui, &mut r, &mut sp.level_a, 96);
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.level_a, 0..=127, lvl_fmt);
                rig::typable_u8(ui, "level_a", 64.0, &mut sp.level_a, 0..=127, lvl_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_LVL_A as usize, "Path A Level", out);
            });
            adaptive::row(ui, |ui| {
                left_label(ui, 128.0, RichText::new("Path A Pan").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.pan_a, 0..=127).show_value(false));
                rig::reset_on_double_click(ui, &mut r, &mut sp.pan_a, 64);
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.pan_a, 0..=127, pan_fmt);
                rig::typable_u8(ui, "pan_a", 64.0, &mut sp.pan_a, 0..=127, pan_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_PAN_A as usize, "Path A Pan", out);
            });
            adaptive::row(ui, |ui| {
                left_label(ui, 128.0, RichText::new("Path B Level").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.level_b, 0..=127).show_value(false));
                rig::reset_on_double_click(ui, &mut r, &mut sp.level_b, 96);
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.level_b, 0..=127, lvl_fmt);
                rig::typable_u8(ui, "level_b", 64.0, &mut sp.level_b, 0..=127, lvl_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_LVL_B as usize, "Path B Level", out);
            });
            adaptive::row(ui, |ui| {
                left_label(ui, 128.0, RichText::new("Path B Pan").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.pan_b, 0..=127).show_value(false));
                rig::reset_on_double_click(ui, &mut r, &mut sp.pan_b, 64);
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.pan_b, 0..=127, pan_fmt);
                rig::typable_u8(ui, "pan_b", 64.0, &mut sp.pan_b, 0..=127, pan_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, KNOB_EXT_SPLIT_PAN_B as usize, "Path B Pan", out);
            });
        })
        .response;

    if sp != prev {
        out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
    }
    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::FocusCard(TonexSelection::Merge)));
    }
    resp
}

fn input_inspector_card(
    ui: &mut egui::Ui,
    tonex: &mut TonexManager,
    in_peak: f32,
    active: bool,
    midi: Midi,
    out: &mut Vec<Intent>,
) -> egui::Response {
    let pedal = tonex.pedal_name();
    use crate::di_looper::{LooperMode, SAMPLE_RATE};

    let di = tonex.di_looper.snapshot();
    let saved_riffs = tonex.di_looper.saved_riffs.clone();
    let color = match di.mode {
        LooperMode::Recording => theme::ERR,
        LooperMode::Armed => theme::WARN,
        LooperMode::Playing => theme::OK,
        LooperMode::Idle => if tonex.test_riff { theme::WARN } else { Color32::from_rgb(75, 200, 220) },
    };
    let selected = tonex.selected_node == TonexSelection::Input;
    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, 28.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), color);
                ui.vertical(|ui| {
                    ui.label(RichText::new("INPUT · STAGE 0").size(10.0).color(theme::MUTED));
                    ui.label(RichText::new("Guitar Input, Test Riff & DI Riff Looper").size(16.5).strong().color(theme::TEXT));
                });
                ui.add_space(16.0);
                level_meter(ui, "Guitar In", in_peak, active);
            });
            crate::mic_permission::note(ui, "record your DI");

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Input Source:").size(12.0).color(theme::MUTED));
                let mut is_riff = tonex.test_riff;
                let prev = is_riff;
                chip_value(ui, &mut is_riff, false, "1/4\" Guitar Jack", theme::CYAN)
                    .on_hover_text(format!("Process live guitar from {pedal}'s 1/4\" instrument input"));
                chip_value(ui, &mut is_riff, true, "Test Riff -> NAM", theme::CYAN)
                    .on_hover_text(format!("Feed built-in rock guitar DI riff straight into your {pedal} signal chain"));
                if is_riff != prev {
                    if di.mode != LooperMode::Idle {
                        out.push(Intent::Tonex(TonexIntent::DiLoopStop));
                    }
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_ROUTE, value: if is_riff { 127 } else { 0 } }));
                }
            });

            ui.add_space(6.0);
            let mut trim_cc = tonex.input_trim_cc;
            let t_prev = trim_cc;
            ui.horizontal_wrapped(|ui| {
                left_label(ui, 128.0, RichText::new("Input Trim").size(12.0));
                let mut trim_r = ui
                    .add(rig::primary_slider(ui, &mut trim_cc, 0..=127).show_value(false))
                    .on_hover_text("Global Guitar Input Trim (-15.0 to +15.0 dB · Dual-ADC HDR calibrated to +12.0 dBu at 0.0 dB · double-click: 0.0 dB)");
                rig::reset_on_double_click(ui, &mut trim_r, &mut trim_cc, 64);
                apply_wheel_u8(ui, &mut trim_r, &mut trim_cc, 0..=127, 1);
                let trim_fmt = |cc: u8| {
                    let db = if cc <= 64 { (cc as f32 - 64.0) * (15.0 / 64.0) } else { (cc as f32 - 64.0) * (15.0 / 63.0) };
                    format!("{db:+.1} dB")
                };
                rig::typable_u8(ui, "input_trim", 64.0, &mut trim_cc, 0..=127, trim_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::TEXT));
                knob_menu::attach(ui, &trim_r, KNOB_BLK_EXT as usize, KNOB_EXT_INPUT_TRIM as usize, "Input Trim", out);
                if trim_cc != 64 && ui.small_button("0 dB").on_hover_text("Reset Input Trim to 0.0 dB").clicked() {
                    trim_cc = 64;
                }
                inline_label(
                    ui,
                    RichText::new("(Dual-ADC HDR · +12 dBu @ 0 dB)")
                        .size(11.0)
                        .color(theme::MUTED),
                );
                if trim_cc != t_prev {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_INPUT_TRIM, value: trim_cc }));
                }
                midi_menu::attach(&trim_r, Target::TonexParam { cc: CC_INPUT_TRIM }, midi, out);
            });
            ui.label(
                RichText::new("Tip: bypass all effects and strum hard, then raise or lower Input Trim until no crackling/clipping is heard.")
                    .size(11.0)
                    .color(theme::MUTED),
            );

            ui.add_space(4.0);
            let pad_supported = tonex.has_input_pad();
            let is_pedal = tonex.is_tonex_pedal();
            let pad_db = if is_pedal { "-12 dB" } else { "-6 dB" };
            ui.horizontal_wrapped(|ui| {
                left_label(ui, 128.0, RichText::new("Input Pad").size(12.0));
                let btn_lbl = if tonex.input_pad {
                    RichText::new(format!("{pad_db} Active")).strong().size(11.5).color(theme::WARN)
                } else {
                    RichText::new("OFF").size(11.5).color(theme::MUTED)
                };
                let hover = if is_pedal {
                    "Global pre-ADC hardware codec analog PGA attenuation (-12 dB PCM1863). Persists globally on the pedal; OFF leaves gain staging completely unchanged."
                } else {
                    "Global pre-ADC hardware codec analog PGA attenuation (-6 dB AK4619VN). Persists globally on the pedal; OFF leaves gain staging completely unchanged."
                };
                let resp = ui.add_enabled(pad_supported, egui::Button::new(btn_lbl));
                if resp
                    .on_hover_text(hover)
                    .on_disabled_hover_text("Input Pad needs a connected pedal on firmware v1.4.6 or newer.")
                    .clicked()
                {
                    let next = if tonex.input_pad { 0 } else { 127 };
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: pod_midi::tonex::CC_INPUT_PAD, value: next }));
                }
                inline_label(
                    ui,
                    RichText::new(format!("(Pre-ADC hardware analog pad · {pad_db})"))
                        .size(11.0)
                        .color(theme::MUTED),
                );
            });

            // PC Dry DI Riff Looper (record your own guitar DI, loop it hands-free while tweaking amps/IRs/FX!)
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            let has_loop = di.sample_count > 0 || !di.waveform.is_empty();
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("DI Riff Looper:").strong().size(12.0).color(theme::TEXT));

                let is_rec = matches!(di.mode, LooperMode::Armed | LooperMode::Recording);
                if is_rec && is_pedal {
                    let source = match di.input {
                        Some(crate::di_looper::DiInput::DedicatedThird) => "USB input 3 · Dry DI",
                        Some(crate::di_looper::DiInput::SplitRight) => "USB input 2 · L=Wet / R=Dry",
                        None => "Checking USB inputs...",
                    };
                    inline_label(ui, RichText::new(source).size(11.0).color(theme::CYAN));
                }
                let rec_lbl = match di.mode {
                    LooperMode::Armed => "■ Cancel Arm",
                    LooperMode::Recording => "■ Stop & Loop",
                    _ => "● Rec DI",
                };
                let rec_col = if is_rec { theme::ERR } else { Color32::from_rgb(240, 110, 110) };
                let rec_btn = ui
                    .add(egui::Button::new(RichText::new(rec_lbl).strong().size(11.5).color(rec_col)))
                    .on_hover_text(format!("Record your raw dry guitar DI (before amps/FX), then auto-loop it into {pedal} so you can tweak hands-free! · right-click: Map Key / MIDI"));
                if rec_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::DiLoopToggleRecord));
                }
                midi_menu::attach(&rec_btn, Target::TonexDiRec, midi, out);

                let is_play = di.mode == LooperMode::Playing;
                let play_lbl = if is_play { "■ Stop Loop" } else { "▶ Loop DI" };
                let play_col = if is_play { theme::OK } else { theme::TEXT };
                let play_btn = ui
                    .add_enabled(di.sample_count > 0 || is_play, egui::Button::new(RichText::new(play_lbl).strong().size(11.5).color(play_col)))
                    .on_hover_text(format!("Loop the recorded/loaded Dry DI straight into {pedal} Stage 0 · right-click: Map Key / MIDI"));
                if play_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::DiLoopTogglePlay));
                }
                midi_menu::attach(&play_btn, Target::TonexDiPlay, midi, out);

                let mut auto_s = di.auto_start;
                if ui
                    .checkbox(&mut auto_s, RichText::new("Auto-Start on Strum").size(11.5).color(theme::MUTED))
                    .on_hover_text("Wait until you strum your guitar before starting the DI recording (includes 25 ms pre-roll so pick attacks are never cut)")
                    .changed()
                {
                    out.push(Intent::Tonex(TonexIntent::DiLoopSetAutoStart(auto_s)));
                }

                ui.separator();
                ui.menu_button(
                    RichText::new(format!("My DI Riffs ({}) ▾", saved_riffs.len())).size(11.5).color(theme::MUTED),
                    |ui| {
                        ui.set_min_width(190.0);
                        if saved_riffs.is_empty() {
                            ui.label(RichText::new("No saved DI riffs yet").size(11.0).color(theme::MUTED));
                        } else {
                            for riff in &saved_riffs {
                                adaptive::row(ui, |ui| {
                                    if ui.button(&riff.name).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::DiLoopLoadPath(riff.path.clone())));
                                        ui.close_menu();
                                    }
                                    if ui.small_button("×").on_hover_text("Delete saved DI riff").clicked() {
                                        out.push(Intent::Tonex(TonexIntent::DiLoopDeleteSaved(riff.path.clone())));
                                    }
                                });
                            }
                        }
                        ui.separator();
                        if ui.button("Import .wav DI file…").clicked() {
                            out.push(Intent::Tonex(TonexIntent::DiLoopImportWav));
                            ui.close_menu();
                        }
                    },
                );

                if has_loop {
                    // Save / clear sit in the toolbar while a loop exists; the status moves to the trim row.
                    ui.separator();
                    let enter = TextField::singleline(&mut tonex.di_save_name)
                        .title("Riff name")
                        .hint("Save riff name…")
                        .with(|te| te.desired_width(120.0))
                        .show(ui)
                        .submitted;
                    if (ui.small_button("Save Riff").clicked() || enter) && !tonex.di_save_name.trim().is_empty() {
                        let nm = tonex.di_save_name.trim().to_string();
                        out.push(Intent::Tonex(TonexIntent::DiLoopSaveAs(nm)));
                    }
                    if ui.small_button("Clear").on_hover_text("Clear current DI loop buffer").clicked() {
                        out.push(Intent::Tonex(TonexIntent::DiLoopClear));
                    }
                } else if let Some(note) = &di.note {
                    ui.label(RichText::new(note).size(11.0).color(color));
                }
            });

            // Clean mini-waveform + trim row + status (only shown when a loop is recorded or loaded!)
            if has_loop {
                ui.add_space(6.0);
                let wf_w = ui.available_width().max(200.0);
                let (wf_rect, _) = ui.allocate_exact_size(vec2(wf_w, 38.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(wf_rect, CornerRadius::same(6), Color32::from_rgb(16, 18, 24));

                let x_s = wf_rect.left() + wf_rect.width() * di.trim_start;
                let x_e = wf_rect.left() + wf_rect.width() * di.trim_end;
                let active_rect = egui::Rect::from_min_max(pos2(x_s, wf_rect.top()), pos2(x_e, wf_rect.bottom()));
                p.rect_filled(active_rect, CornerRadius::same(2), Color32::from_rgb(24, 34, 38));

                if !di.waveform.is_empty() {
                    let n = di.waveform.len() as f32;
                    let cy = wf_rect.center().y;
                    let max_h = wf_rect.height() * 0.44;
                    for (i, &amp) in di.waveform.iter().enumerate() {
                        let frac = (i as f32 + 0.5) / n;
                        let x = wf_rect.left() + frac * wf_rect.width();
                        let h = (amp * max_h).max(1.0);
                        let in_range = frac >= di.trim_start && frac <= di.trim_end;
                        let col = if di.mode == LooperMode::Recording {
                            theme::ERR
                        } else if in_range {
                            Color32::from_rgb(80, 200, 215)
                        } else {
                            Color32::from_rgb(60, 64, 74)
                        };
                        p.line_segment([pos2(x, cy - h), pos2(x, cy + h)], Stroke::new(1.8_f32, col));
                    }
                }
                // Trim boundaries + live moving playhead
                p.line_segment([pos2(x_s, wf_rect.top()), pos2(x_s, wf_rect.bottom())], Stroke::new(1.5_f32, theme::WARN));
                p.line_segment([pos2(x_e, wf_rect.top()), pos2(x_e, wf_rect.bottom())], Stroke::new(1.5_f32, theme::WARN));
                if di.mode == LooperMode::Playing {
                    let px = wf_rect.left() + wf_rect.width() * di.playhead;
                    p.line_segment([pos2(px, wf_rect.top()), pos2(px, wf_rect.bottom())], Stroke::new(2.0_f32, theme::OK));
                }
                p.rect_stroke(wf_rect, CornerRadius::same(6), Stroke::new(1.0_f32, Color32::from_rgb(50, 54, 64)), egui::StrokeKind::Inside);
                if !di.active_name.is_empty() {
                    p.text(
                        pos2(wf_rect.left() + 6.0, wf_rect.top() + 3.0),
                        egui::Align2::LEFT_TOP,
                        &di.active_name,
                        egui::FontId::proportional(9.5),
                        theme::TEXT.gamma_multiply(0.75),
                    );
                }

                ui.add_space(4.0);
                os_volume_row(ui, di.os_volume, di.os_volume_absent_note, out);

                let total_secs = di.sample_count as f32 / SAMPLE_RATE as f32;
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let mut ts = di.trim_start;
                    let mut te = di.trim_end;
                    let di_step = (0.01 / total_secs.max(0.01)).clamp(0.0005, 0.05);
                    ui.label(RichText::new(format!("Start {:.2}s", ts * total_secs)).monospace().size(11.0).color(theme::MUTED));
                    adaptive::fit_slider(ui, 0.0);
                    let mut r_s = ui.add(rig::primary_slider(ui, &mut ts, 0.0..=0.96).show_value(false).custom_formatter(|_, _| String::new()));
                    rig::reset_on_double_click(ui, &mut r_s, &mut ts, 0.0);
                    apply_wheel_f32(ui, &mut r_s, &mut ts, 0.0..=0.96, di_step);
                    ui.label(RichText::new(format!("End {:.2}s", te * total_secs)).monospace().size(11.0).color(theme::MUTED));
                    adaptive::fit_slider(ui, 0.0);
                    let mut r_e = ui.add(rig::primary_slider(ui, &mut te, 0.04..=1.0).show_value(false).custom_formatter(|_, _| String::new()));
                    rig::reset_on_double_click(ui, &mut r_e, &mut te, 1.0);
                    apply_wheel_f32(ui, &mut r_e, &mut te, 0.04..=1.0, di_step);
                    if r_s.changed() || r_e.changed() {
                        out.push(Intent::Tonex(TonexIntent::DiLoopSetTrim { start: ts, end: te }));
                    }

                    let mut g_db = di.gain_db;
                    ui.separator();
                    ui.label(RichText::new("DI Level:").size(11.0).color(theme::MUTED));
                    let mut g_r = drag_value(ui, &mut g_db, -12.0..=12.0, "DI level (dB)", |d| d.speed(0.2).fixed_decimals(1).suffix(" dB"))
                        .on_hover_text("Adjust looped DI level (-12 to +12 dB · scroll wheel: ±0.1 dB) to test cleaner or hotter pickup response");
                    apply_wheel_f32(ui, &mut g_r, &mut g_db, -12.0..=12.0, 0.1);
                    if g_r.changed() {
                        out.push(Intent::Tonex(TonexIntent::DiLoopSetGainDb(g_db)));
                    }

                    if let Some(note) = &di.note {
                        ui.separator();
                        ui.label(RichText::new(note).size(11.0).color(color));
                    }
                });
            }

            show_env_trig_section(ui, tonex, in_peak, out);
        })
        .response;

    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::FocusCard(TonexSelection::Input)));
    }
    resp
}

fn env_trig_slider(
    ui: &mut egui::Ui,
    id_salt: (&str, &'static str),
    label: &str,
    help: &str,
    enabled: bool,
    disabled_tip: &str,
    val: &mut u8,
    default_val: u8,
    saved: Option<u8>,
    fmt: impl Fn(u8) -> String,
) {
    let tip = if enabled { help } else { disabled_tip };
    let prev = *val;
    let mut typed = false;
    let r = if ui.available_width() < 430.0 {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let lbl_w = (ui.available_width() - 80.0).clamp(72.0, 124.0);
                rig::unsaved::setting_label(ui, lbl_w, label, 12.0, saved.map(&fmt).as_deref());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if enabled {
                        typed = rig::typable_u8(ui, id_salt, 64.0, val, 0..=127, &fmt, |t: String| {
                            RichText::new(t).monospace().size(11.5).color(theme::TEXT)
                        });
                    } else {
                        ui.label(RichText::new(fmt(*val)).monospace().size(11.5).color(theme::TEXT));
                    }
                });
            });
            ui.scope(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                ui.add_enabled_ui(enabled, |ui| {
                    let mut r = ui.add(rig::primary_slider(ui, val, 0..=127).show_value(false)).on_hover_text(tip);
                    if !enabled {
                        r = r.on_disabled_hover_text(tip);
                    } else {
                        if let Some(sv) = saved {
                            rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
                        }
                        rig::reset_on_double_click(ui, &mut r, val, default_val);
                        apply_wheel_u8_distinct(ui, &mut r, val, 0..=127, &fmt);
                        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
                            *val = prev;
                        }
                    }
                    r
                }).inner
            }).inner
        }).inner
    } else {
        adaptive::row(ui, |ui| {
            ui.add_space(4.0);
            rig::unsaved::setting_label(ui, 124.0, label, 12.0, saved.map(&fmt).as_deref());
            ui.add_enabled_ui(enabled, |ui| {
                let mut r = ui.add(rig::primary_slider(ui, val, 0..=127).show_value(false)).on_hover_text(tip);
                if !enabled {
                    r = r.on_disabled_hover_text(tip);
                } else {
                    if let Some(sv) = saved {
                        rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
                    }
                    rig::reset_on_double_click(ui, &mut r, val, default_val);
                    apply_wheel_u8_distinct(ui, &mut r, val, 0..=127, &fmt);
                    if r.changed() && !rig::slider_change_is_primary(ui, &r) {
                        *val = prev;
                    }
                }
                if enabled {
                    typed = rig::typable_u8(ui, id_salt, 64.0, val, 0..=127, &fmt, |t: String| {
                        RichText::new(t).monospace().size(11.5).color(theme::TEXT)
                    });
                } else {
                    ui.label(RichText::new(fmt(*val)).monospace().size(11.5).color(theme::TEXT));
                }
                r
            }).inner
        }).inner
    };
    if !enabled || (!typed && *val != prev && !rig::slider_change_is_primary(ui, &r)) {
        *val = prev;
    }
}

fn show_env_trig_section(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    in_peak: f32,
    out: &mut Vec<Intent>,
) {
    use pod_midi::tonex::{
        ENV_FLAG_ENABLED, ENV_FLAG_INVERT, ENV_FLAG_LATCH, ENV_FLAG_SRC_POST,
        ENV_TGT_BLOCK_ENABLE, ENV_TGT_BLOCK_PARAM, ENV_TGT_SPLIT_BLEND, FX_NUM_BLOCKS,
        TonexEnvTrigCfg,
    };

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(6.0);

    let v144 = tonex.supports_v144();
    let disabled_tip = "Requires OpenRig firmware v1.4.4+ on the pedal.";
    let mut cfg = tonex.v16_extras.env_trig;
    let prev = cfg;
    let saved = unsaved::saved_env_trig(ui.ctx(), &cfg);

    let mut en = cfg.enabled();
    let hdr_text = if saved.is_some_and(|s| s.enabled() != en) {
        RichText::new("Level Trigger (Envelope)").size(13.0).strong().color(rig::unsaved::UNSAVED)
    } else {
        RichText::new("Level Trigger (Envelope)").size(13.0).strong().color(theme::TEXT)
    };
    ui.horizontal_wrapped(|ui| {
        let cb = ui.add_enabled(v144, egui::Checkbox::new(&mut en, hdr_text));
        let cb = if v144 {
            cb.on_hover_text("Trigger a block, parameter, or A/B Split crossfade dynamically from your playing level (per preset, FW v1.4.4+).")
        } else {
            cb.on_disabled_hover_text(disabled_tip)
        };
        if cb.changed() {
            if en && cfg.is_uninitialized() {
                cfg = TonexEnvTrigCfg::with_musical_defaults(tonex.selected_block_or_drive());
            } else {
                cfg.set_flag(ENV_FLAG_ENABLED, en);
            }
        }
        if !v144 {
            ui.label(RichText::new("(FW v1.4.4+)").size(11.0).color(theme::MUTED));
        }
    });

    if !cfg.enabled() {
        if cfg != prev {
            out.push(Intent::Tonex(TonexIntent::SetV16EnvTrig(cfg)));
        }
        return;
    }

    ui.add_enabled_ui(v144, |ui| {
        ui.horizontal_wrapped(|ui| {
            inline_label(ui, RichText::new("Action:").size(11.5).color(theme::MUTED));
            chip_value(ui, &mut cfg.target_kind, ENV_TGT_BLOCK_ENABLE, "Block On / Off", theme::CYAN);
            chip_value(ui, &mut cfg.target_kind, ENV_TGT_BLOCK_PARAM, "Block Parameter", theme::CYAN);
            chip_value(ui, &mut cfg.target_kind, ENV_TGT_SPLIT_BLEND, "Dynamic Split (A/B)", theme::CYAN);
        });

        if cfg.target_kind == ENV_TGT_BLOCK_ENABLE || cfg.target_kind == ENV_TGT_BLOCK_PARAM {
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Target:").size(11.5).color(theme::MUTED));
                let cur_blk = (cfg.target_blk as usize).min(FX_NUM_BLOCKS - 1);
                let cur_eff = fx_effective_block(cur_blk, tonex.fx[cur_blk].model);
                let cur_name = block_category_title(cur_eff);
                egui::ComboBox::from_id_salt("env_trig_target_blk")
                    .selected_text(cur_name)
                    .fit_width(ui, 180.0)
                    .height(260.0)
                    .show_ui(ui, |ui| {
                        for b in 0..FX_NUM_BLOCKS {
                            let eff = fx_effective_block(b, tonex.fx[b].model);
                            let label = format!("{}: {}", b + 1, block_category_title(eff));
                            ui.selectable_value(&mut cfg.target_blk, b as u8, label);
                        }
                    });
            });
        }

        if cfg.target_kind == ENV_TGT_BLOCK_PARAM {
            let blk = (cfg.target_blk as usize).min(FX_NUM_BLOCKS - 1);
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Param:").size(11.5).color(theme::MUTED));
                for p in 0u8..4 {
                    let lbl = knob_menu::setting_name(ui.ctx(), blk, p as usize)
                        .unwrap_or_else(|| format!("Param {}", p + 1));
                    chip_value(ui, &mut cfg.target_param, p, lbl, theme::CYAN);
                }
            });
        }

        ui.horizontal_wrapped(|ui| {
            inline_label(ui, RichText::new("Mode:").size(11.5).color(theme::MUTED));
            if cfg.target_kind == ENV_TGT_BLOCK_ENABLE {
                let mut latch = cfg.latch();
                chip_value(ui, &mut latch, false, "Momentary", theme::CYAN);
                chip_value(ui, &mut latch, true, "Latch", theme::CYAN);
                cfg.set_flag(ENV_FLAG_LATCH, latch);
            }
            let mut inv = cfg.invert();
            let (norm_lbl, inv_lbl) = if cfg.target_kind == ENV_TGT_BLOCK_ENABLE {
                ("Normal (Loud -> ON)", "Inverse (Loud -> OFF)")
            } else {
                ("Normal (Loud -> Max)", "Inverse (Loud -> Min)")
            };
            chip_value(ui, &mut inv, false, norm_lbl, theme::CYAN);
            chip_value(ui, &mut inv, true, inv_lbl, theme::CYAN);
            cfg.set_flag(ENV_FLAG_INVERT, inv);
        });

        ui.horizontal_wrapped(|ui| {
            inline_label(ui, RichText::new("Key Source:").size(11.5).color(theme::MUTED));
            let mut post = cfg.src_post();
            chip_value(ui, &mut post, false, "Guitar In", theme::CYAN);
            chip_value(ui, &mut post, true, "Post-Trim / Pre-Loop", theme::CYAN);
            cfg.set_flag(ENV_FLAG_SRC_POST, post);
        });

        let thr_fmt = |v: u8| format!("{:.0} dB", -60.0 + v as f32 * (60.0 / 127.0));
        let atk_fmt = |v: u8| {
            let ms = 2.0_f32.powf(v as f32 * (7.965784 / 127.0));
            if ms < 10.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
        };
        let rel_fmt = |v: u8| {
            let ms = 20.0 * 2.0_f32.powf(v as f32 * (6.643856 / 127.0));
            if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
        };

        env_trig_slider(
            ui,
            ("env_trig", "thresh"),
            "Threshold",
            "Trigger threshold (-60..0 dBFS).",
            v144,
            disabled_tip,
            &mut cfg.thresh_cc,
            64,
            saved.map(|s| s.thresh_cc).filter(|&s| s != prev.thresh_cc),
            thr_fmt,
        );
        if cfg.target_kind == ENV_TGT_BLOCK_ENABLE && !cfg.latch() {
            env_trig_slider(
                ui,
                ("env_trig", "hold"),
                "Hold",
                "Minimum hold time before releasing (0..500 ms).",
                v144,
                disabled_tip,
                &mut cfg.sens_cc,
                38,
                saved.map(|s| s.sens_cc).filter(|&s| s != prev.sens_cc),
                |v| format!("{:.0} ms", v as f32 * (500.0 / 127.0)),
            );
        } else if cfg.target_kind != ENV_TGT_BLOCK_ENABLE {
            env_trig_slider(
                ui,
                ("env_trig", "range"),
                "Range",
                "Dynamic envelope span above threshold (6..36 dB).",
                v144,
                disabled_tip,
                &mut cfg.sens_cc,
                38,
                saved.map(|s| s.sens_cc).filter(|&s| s != prev.sens_cc),
                |v| format!("{:.0} dB", 6.0 + v as f32 * (30.0 / 127.0)),
            );
        }
        env_trig_slider(
            ui,
            ("env_trig", "attack"),
            "Attack",
            "Envelope rise time (1..250 ms).",
            v144,
            disabled_tip,
            &mut cfg.attack_cc,
            20,
            saved.map(|s| s.attack_cc).filter(|&s| s != prev.attack_cc),
            atk_fmt,
        );
        env_trig_slider(
            ui,
            ("env_trig", "release"),
            "Release",
            "Envelope decay time (20..2000 ms).",
            v144,
            disabled_tip,
            &mut cfg.release_cc,
            55,
            saved.map(|s| s.release_cc).filter(|&s| s != prev.release_cc),
            rel_fmt,
        );
        if cfg.target_kind != ENV_TGT_BLOCK_ENABLE {
            let range_fmt = |v: u8| {
                if cfg.target_kind == ENV_TGT_SPLIT_BLEND {
                    merge_blend_fmt(v)
                } else {
                    pct_fmt(v)
                }
            };
            env_trig_slider(
                ui,
                ("env_trig", "min"),
                "Min",
                "Output value when quiet.",
                v144,
                disabled_tip,
                &mut cfg.min_cc,
                0,
                saved.map(|s| s.min_cc).filter(|&s| s != prev.min_cc),
                range_fmt,
            );
            env_trig_slider(
                ui,
                ("env_trig", "max"),
                "Max",
                "Output value at peak level.",
                v144,
                disabled_tip,
                &mut cfg.max_cc,
                127,
                saved.map(|s| s.max_cc).filter(|&s| s != prev.max_cc),
                range_fmt,
            );
        }

        if tonex.fw_ver.is_some_and(|v| v >= (1, 4, 4)) {
            ui.add_space(4.0);
            let out_frac = Some(tonex.env_trig_meter_cc as f32 / 127.0);
            let key_db = (in_peak > 1e-5).then(|| 20.0 * in_peak.log10());
            let thresh_db = -60.0 + cfg.thresh_cc as f32 * (60.0 / 127.0);
            openrig_core::meters::env_trig_meter(ui, out_frac, key_db, thresh_db);
            if tonex.env_trig_meter_cc > 0 || key_db.is_some() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
            }
        }
    });

    if cfg != prev {
        out.push(Intent::Tonex(TonexIntent::SetV16EnvTrig(cfg)));
    }
}

/// The OS volume slider of the ToneX One's output. The loop is played through the OS mixer,
/// so anything below 100% makes it quieter than it was recorded; shown here so that is visible.
/// Where the OS has no such control (macOS: the ToneX One exposes none), says so in one line.
fn os_volume_row(
    ui: &mut egui::Ui,
    vol: Option<crate::di_looper::OsVolume>,
    absent_note: Option<&str>,
    out: &mut Vec<Intent>,
) {
    if let (None, Some(note)) = (vol, absent_note) {
        ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(crate::di_looper::OS_VOLUME_LABEL).size(11.0).color(theme::MUTED));
        adaptive::fit_slider(ui, 44.0);
        let Some(v) = vol else {
            ui.label(RichText::new("device not found").size(11.0).color(theme::MUTED));
            return;
        };
        let mut pct = (v.level * 100.0).round();
        let mut r = ui.add(rig::primary_slider(ui, &mut pct, 0.0..=100.0).show_value(false));
        rig::reset_on_double_click(ui, &mut r, &mut pct, 100.0);
        apply_wheel_f32(ui, &mut r, &mut pct, 0.0..=100.0, 1.0);
        if rig::typable_f32(ui, "win_vol", 44.0, &mut pct, 0.0..=100.0, |p| format!("{p:.0}%"), |n| n as f32, |t: String| {
            RichText::new(t).monospace().size(11.0).color(theme::TEXT)
        }) {
            r.mark_changed();
        }
        if r.changed() {
            out.push(Intent::Tonex(TonexIntent::DiLoopSetOsVolume(pct / 100.0)));
        }
        let at_full = v.level >= 0.995 && !v.muted;
        if at_full {
            ui.label(RichText::new("Loop plays at the level it was recorded").size(11.0).color(theme::MUTED));
        } else {
            let msg = if v.muted {
                crate::di_looper::OS_VOLUME_MUTED_NOTE.to_string()
            } else {
                format!("Loop plays {:.0} dB quieter than recorded", -v.db)
            };
            ui.label(RichText::new(msg).size(11.0).color(theme::WARN));
            if ui.small_button("Set to 100%").clicked() {
                out.push(Intent::Tonex(TonexIntent::DiLoopSetOsVolume(1.0)));
            }
        }
    });
}

fn output_inspector_card(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    out_peak: f32,
    active: bool,
    midi: Midi,
    out: &mut Vec<Intent>,
) -> egui::Response {
    let color = Color32::from_rgb(75, 215, 130);
    let selected = tonex.selected_node == TonexSelection::Output;
    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, 28.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), color);
                ui.vertical(|ui| {
                    ui.label(RichText::new("OUTPUT · FINAL STAGE").size(10.0).color(theme::MUTED));
                    card_title(ui, "Master Output & Routing", true, &unsaved::node_changes(ui.ctx(), tonex, NodeId::Output));
                });
                ui.add_space(16.0);
                level_meter(ui, "ToneX Out", out_peak, active);
            });

            ui.add_space(10.0);
            let show_pedal_col = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
                egui::Frame::NONE
                    .fill(theme::CARD)
                    .stroke(Stroke::new(1.0_f32, theme::LINE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("PEDAL OUTPUTS")
                                .strong()
                                .size(11.0)
                                .color(color),
                        );
                        ui.add_space(6.0);
                        show_output_modes(ui, tonex, out);
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Split preset:").size(12.0).color(theme::MUTED));
                            #[derive(Copy, Clone, PartialEq, Eq)]
                            enum OutputRouteChoice {
                                StereoWet,
                                WetLeftDryRight,
                                FohCabStageAmp,
                            }
                            let legacy_fw = !tonex.pedal_fw().out_modes();
                            let mut choice = if legacy_fw && tonex.route_mode == 1 {
                                OutputRouteChoice::WetLeftDryRight
                            } else if tonex.is_foh_amp_split() {
                                OutputRouteChoice::FohCabStageAmp
                            } else {
                                OutputRouteChoice::StereoWet
                            };
                            let prev = choice;
                            chip_value(
                                ui,
                                &mut choice,
                                OutputRouteChoice::StereoWet,
                                if legacy_fw { "Stereo Wet" } else { "None" },
                                theme::CYAN,
                            )
                            .on_hover_text("No split: one signal path, in stereo");
                            if legacy_fw {
                                chip_value(ui, &mut choice, OutputRouteChoice::WetLeftDryRight, "L=Wet / R=Dry", theme::CYAN)
                                    .on_hover_text("Left outputs processed rig; Right outputs clean dry guitar DI for simultaneous recording or re-amping");
                            }
                            chip_value(
                                ui,
                                &mut choice,
                                OutputRouteChoice::FohCabStageAmp,
                                "FOH L (Cab) · Stage Amp R (No Cab)",
                                theme::CYAN,
                            )
                            .on_hover_text("Parallel Split: Left output goes through Cab 1 to FOH, Right output bypasses Cab for a stage power amp / cab");
                            if choice != prev {
                                match choice {
                                    OutputRouteChoice::StereoWet => out.push(Intent::Tonex(TonexIntent::SetOutputStereoWet)),
                                    OutputRouteChoice::WetLeftDryRight => out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_ROUTE, value: 64 })),
                                    OutputRouteChoice::FohCabStageAmp => out.push(Intent::Tonex(TonexIntent::ApplyFohAmpSplit)),
                                }
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Volume Mode:").size(12.0).color(theme::MUTED));
                            let mut follow = tonex.vol_follow_knob;
                            let f_prev = follow;
                            chip_value(ui, &mut follow, true, "Follow Knob", theme::CYAN)
                                .on_hover_text("Keep current Master Volume level across preset switches");
                            chip_value(ui, &mut follow, false, "Per-Preset", theme::CYAN)
                                .on_hover_text("Recall each preset's saved output volume on switch");
                            if follow != f_prev {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_VOL_FOLLOW, value: if follow { 127 } else { 0 } }));
                            }
                        });

                        ui.add_space(6.0);
                        cc_slider_fmt(ui, "Master Vol", CC_VOLUME, tonex.volume, |v| format!("{} % · {}", (u32::from(v) * 100) / 127, pod_midi::tonex::master_volume_label(v)), midi, out);

                        let lr_supported = tonex.supports_out_lr_levels();
                        let lr_active = tonex.out_lr_split && lr_supported;
                        let bal_active = tonex.out_bal_mono && tonex.pedal_fw().out_bal_mono();
                        let mut lr_on = lr_active;
                        ui.add_space(2.0);
                        adaptive::row(ui, |ui| {
                            if ui.available_width() >= 430.0 {
                                ui.add_space(132.0);
                            }
                            ui.add_enabled_ui(lr_supported, |ui| {
                                let cb = ui
                                    .checkbox(&mut lr_on, "Separate L / R global levels")
                                    .on_hover_text(
                                        "Optional independent global Left and Right analog output trims (0.0 dB at 96, -36..+6 dB or Mute; global setting, does not modify presets)",
                                    )
                                    .on_disabled_hover_text("Requires OpenRig firmware v1.4.45+");
                                if cb.changed() {
                                    out.push(Intent::Tonex(TonexIntent::SetCc {
                                        cc: tonex_out::PARAM_OUT_LR_SPLIT,
                                        value: if lr_on { 127 } else { 0 },
                                    }));
                                }
                            });
                            if lr_active {
                                let at_unity = tonex.out_level_l_cc == tonex_out::OUT_LR_UNITY_CC
                                    && tonex.out_level_r_cc == tonex_out::OUT_LR_UNITY_CC;
                                if ui
                                    .add_enabled(!bal_active && !at_unity, egui::Button::new("Reset 0 dB").small())
                                    .on_hover_text("Reset both Output Left and Output Right to 0.0 dB (unity)")
                                    .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SetCc {
                                        cc: tonex_out::PARAM_OUT_LEVEL_L,
                                        value: tonex_out::OUT_LR_UNITY_CC,
                                    }));
                                    out.push(Intent::Tonex(TonexIntent::SetCc {
                                        cc: tonex_out::PARAM_OUT_LEVEL_R,
                                        value: tonex_out::OUT_LR_UNITY_CC,
                                    }));
                                }
                            }
                        });
                        if lr_active {
                            if bal_active {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Separate L/R output levels are paused while Balanced Mono is active.")
                                            .size(10.5)
                                            .color(theme::WARN),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_enabled_ui(!bal_active, |ui| {
                                cc_slider_fmt(
                                    ui,
                                    "Output Left",
                                    tonex_out::PARAM_OUT_LEVEL_L,
                                    tonex.out_level_l_cc,
                                    tonex_out::format_out_lr_db,
                                    midi,
                                    out,
                                );
                                cc_slider_fmt(
                                    ui,
                                    "Output Right",
                                    tonex_out::PARAM_OUT_LEVEL_R,
                                    tonex.out_level_r_cc,
                                    tonex_out::format_out_lr_db,
                                    midi,
                                    out,
                                );
                            });
                        }

                        let mut boost_cc = tonex.hp_boost_cc;
                        let b_prev = boost_cc;
                        let boost_fmt = |cc: u8| {
                            let db = ((cc as u32 * 24 + 63) / 127) as f32 * 0.5;
                            format!("+{db:.1} dB")
                        };
                        adaptive::row(ui, |ui| {
                            left_label(ui, 128.0, RichText::new("Headphone Boost").size(12.0));
                            let mut br = ui
                                .add(rig::primary_slider(ui, &mut boost_cc, 0..=127).show_value(false))
                                .on_hover_text("AK4619VN hardware DAC output boost (0.0 to +12.0 dB on 1/4\" stereo headphones · scroll wheel: ±0.5 dB · double-click: 0.0 dB)");
                            rig::reset_on_double_click(ui, &mut br, &mut boost_cc, 0);
                            apply_wheel_u8_distinct(ui, &mut br, &mut boost_cc, 0..=127, boost_fmt);
                            rig::typable_u8(ui, "hp_boost", 64.0, &mut boost_cc, 0..=127, boost_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                            knob_menu::attach(ui, &br, KNOB_BLK_EXT as usize, KNOB_EXT_HP_BOOST as usize, "Headphone Boost", out);
                            if boost_cc != b_prev {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_HP_BOOST, value: boost_cc }));
                            }
                        });
                        if boost_cc > 0 {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Tip: Headphone Boost adds digital gain inside the DAC and can clip loud presets on the 1/4\" out (#53). Keep at +0.0 dB for cleanest headroom and raise Master Vol or your monitor/amp gain instead.")
                                        .size(10.5)
                                        .color(theme::WARN),
                                )
                                .wrap(),
                            );
                        }

                        ui.add_space(6.0);
                        let lim_supported = tonex.pedal_fw().out_limiter();
                        ui.add_enabled_ui(lim_supported, |ui| {
                            let mut lim_en = tonex.out_lim_en;
                            let mut lim_cc = tonex.out_lim_ceil_cc;
                            let lim_prev = lim_cc;
                            let lim_fmt = |cc: u8| format!("{:.1} dB", tonex_out::out_lim_ceil_db(cc));
                            adaptive::row(ui, |ui| {
                                left_label(ui, 128.0, RichText::new("Output Limiter").size(12.0));
                                if ui
                                    .checkbox(&mut lim_en, "Global")
                                    .on_hover_text("Transparent stereo-linked peak limiter after Master Volume (persisted globally across all 16 presets, without using an FX slot)")
                                    .changed()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SetCc {
                                        cc: tonex_out::PARAM_OUT_LIM_EN,
                                        value: if lim_en { 127 } else { 0 },
                                    }));
                                }
                                ui.add_enabled_ui(lim_en, |ui| {
                                    let mut lr = ui
                                        .add(rig::primary_slider(ui, &mut lim_cc, 0..=127).show_value(false))
                                        .on_hover_text("Output Limiter ceiling (-12.7 to 0.0 dBFS in 0.1 dB steps · double-click: -1.0 dB)");
                                    rig::reset_on_double_click(ui, &mut lr, &mut lim_cc, tonex_out::DEFAULT_OUT_LIM_CEIL_CC);
                                    apply_wheel_u8_distinct(ui, &mut lr, &mut lim_cc, 0..=127, lim_fmt);
                                    rig::typable_u8(ui, "out_lim_ceil", 64.0, &mut lim_cc, 0..=127, lim_fmt, |t: String| {
                                        RichText::new(t).monospace().size(11.5).color(theme::MUTED)
                                    });
                                    if lim_cc != lim_prev {
                                        out.push(Intent::Tonex(TonexIntent::SetCc {
                                            cc: tonex_out::PARAM_OUT_LIM_CEIL,
                                            value: lim_cc,
                                        }));
                                    }
                                });
                                if lim_en {
                                    let gr = tonex.out_lim_gr_db;
                                    let (slot, _) = ui.allocate_exact_size(egui::vec2(52.0, 14.0), egui::Sense::hover());
                                    let mrect = egui::Rect::from_center_size(slot.center(), egui::vec2(slot.width(), 6.0));
                                    let p = ui.painter();
                                    p.rect_filled(mrect, 2.0, theme::BG);
                                    let frac = (gr / 12.0).clamp(0.0, 1.0);
                                    if frac > 0.01 {
                                        let w = mrect.width() * frac;
                                        let col = if gr >= 6.0 { theme::ERR } else { theme::WARN };
                                        p.rect_filled(
                                            egui::Rect::from_min_size(egui::pos2(mrect.max.x - w, mrect.min.y), egui::vec2(w, mrect.height())),
                                            2.0,
                                            col,
                                        );
                                    }
                                    let gr_txt = if gr >= 0.2 { format!("GR -{gr:.1} dB") } else { "GR 0.0 dB".to_string() };
                                    ui.label(
                                        RichText::new(gr_txt)
                                            .monospace()
                                            .size(10.5)
                                            .color(if gr >= 0.2 { theme::WARN } else { theme::MUTED }),
                                    );
                                }
                            });
                        });
                        if !lim_supported {
                            ui.label(
                                RichText::new("Needs pedal firmware v1.3.60: update the firmware for the global Output Limiter.")
                                    .size(11.0)
                                    .color(theme::WARN),
                            );
                        }

                        ui.add_space(6.0);
                        let phase_supported = tonex.pedal_fw().out_phase();
                        ui.add_enabled_ui(phase_supported, |ui| {
                            let inv = tonex.v16_extras.out_phase_inv();
                            let saved_phase = unsaved::saved_out_phase_inv(ui.ctx(), inv);
                            adaptive::row(ui, |ui| {
                                let mut lbl = RichText::new("Output Phase").size(12.0);
                                if saved_phase.is_some() {
                                    lbl = lbl.color(rig::unsaved::UNSAVED);
                                }
                                let lbl_r = left_label(ui, 128.0, lbl);
                                if let Some(was_inv) = saved_phase {
                                    lbl_r.on_hover_text(format!(
                                        "Saved: {}",
                                        if was_inv { "Invert 180°" } else { "Normal (0°)" }
                                    ));
                                }
                                let norm_r = openrig_core::widgets::choice_chip(ui, !inv, "Normal (0°)", theme::CYAN)
                                    .on_hover_text("Normal output polarity (0 deg, per-preset)");
                                let inv_r = openrig_core::widgets::choice_chip(ui, inv, "Invert 180°", theme::WARN)
                                    .on_hover_text("Clickless 180 deg output polarity flip to kill acoustic feedback on stage (per-preset, right-click to map MIDI/Key)");
                                midi_menu::attach(&norm_r, Target::TonexOutPhase, midi, out);
                                midi_menu::attach(&inv_r, Target::TonexOutPhase, midi, out);
                                if (norm_r.clicked() && inv) || (inv_r.clicked() && !inv) {
                                    out.push(Intent::Tonex(TonexIntent::SetCc {
                                        cc: tonex_out::PARAM_OUT_PHASE,
                                        value: if inv { 0 } else { 127 },
                                    }));
                                }
                                ui.label(
                                    RichText::new("Per-preset · anti-feedback")
                                        .size(10.5)
                                        .color(theme::MUTED),
                                );
                            });
                        });
                        if !phase_supported {
                            ui.label(
                                RichText::new("Needs pedal firmware v1.4.37 for OUTPUT Phase Invert.")
                                    .size(11.0)
                                    .color(theme::WARN),
                            );
                        }
                    });
            };
            let show_alt_col = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
                egui::Frame::NONE
                    .fill(theme::CARD)
                    .stroke(Stroke::new(1.0_f32, theme::LINE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("ALTERNATIVE OUTPUTS (MIRROR & RE-AMP)")
                                .strong()
                                .size(11.0)
                                .color(theme::CYAN),
                        );
                        ui.add_space(6.0);
                        show_pc_audio_section(ui, tonex, out);
                    });
            };

            show_pedal_col(ui, out);
            ui.add_space(8.0);
            show_alt_col(ui, out);
        })
        .response;

    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::FocusCard(TonexSelection::Output)));
    }
    resp
}

fn out_short(m: OutMode) -> &'static str {
    match m {
        OutMode::StereoAmp => "Wet",
        OutMode::AmpLeftDryRight => "Wet/Dry",
        OutMode::StereoDry => "Dry",
        OutMode::Off => "None",
    }
}

/// OUTPUT card (v1.3.51, tracker #157): what the computer records over USB and what plays on the
/// headphones / line out. Each output follows the shared Global value or keeps this preset's own
/// mode, chosen on its own line under the output's modes so it doesn't read as another mode.
fn show_output_modes(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    let supported = tonex.pedal_fw().out_modes();
    let rows = [
        (Output::Usb, "USB to computer", format!("What your DAW records (Windows: \"{pedal} Line Out\")"),
         tonex_out::PARAM_OUT_USB, tonex_out::PARAM_OUT_USB_OWN),
        (Output::Headphones, "Headphones / line out", "What you hear from the pedal's 1/4\" output".to_string(),
         tonex_out::PARAM_OUT_HP, tonex_out::PARAM_OUT_HP_OWN),
    ];
    // A form: names in one column, every row's choices starting at one x, all on one centre line.
    let label_w = openrig_core::widgets::form_label_width(
        ui,
        &[rows[0].1, rows[1].1, USB_AUDIO_LABEL, DSP_AUDIO_MODE_LABEL],
    ) + 12.0;
    const APPLY: [&str; 2] = ["Apply USB routing:", "Apply headphones routing:"];
    // One width for both "Apply …" texts, so Global / Per preset line up in both rows.
    let apply_w = ui.fonts(|f| APPLY.iter().map(|t| f.layout_no_wrap(t.to_string(), egui::FontId::proportional(11.5), theme::MUTED).size().x).fold(0.0, f32::max));
    ui.add_enabled_ui(supported, |ui| {
        for (o, name, hint, p_mode, p_own) in rows {
            let cur = tonex.out_mode(o);
            let own = tonex_out::is_own(tonex.route_mode, o);
            openrig_core::widgets::form_row(ui, label_w, name, |ui| {
                for &m in OutMode::choices(o) {
                    let detail = if o == Output::Usb && m == OutMode::Off && tonex.has_usb_di() {
                        "Mute inputs 1-2. On High-Speed USB, dry DI remains available on input 3"
                    } else {
                        m.hint(o)
                    };
                    let tip = format!("{hint}. {detail}");
                    if openrig_core::widgets::choice_chip(ui, cur == m, m.label(), theme::CYAN)
                        .on_hover_text(tip)
                        .clicked()
                        && m != cur
                    {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: p_mode, value: m as u8 }));
                    }
                }
            });
            if o == Output::Usb && tonex.has_usb_di() {
                let note = match tonex.usb_audio.map(|r| r.link) {
                    Some(pod_midi::tonex::UsbLink::Uac2) =>
                        "Routing affects USB inputs 1-2 only. Record dry DI on input 3 without changing the stereo mix.",
                    Some(pod_midi::tonex::UsbLink::Uac1) =>
                        "Two USB inputs: the DI looper temporarily uses L=Wet / R=Dry. Use High-Speed USB for dry input 3.",
                    _ => "High-Speed USB adds dry DI on input 3, independent of inputs 1-2.",
                };
                openrig_core::widgets::form_row(ui, label_w, "", |ui| {
                    ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
                });
            }
            let apply = APPLY[if o == Output::Usb { 0 } else { 1 }];
            openrig_core::widgets::form_row(ui, label_w, "", |ui| {
                let h = ui.spacing().interact_size.y;
                ui.add_sized(vec2(apply_w, h), egui::Label::new(RichText::new(apply).size(11.5).color(theme::MUTED)));
                let g = openrig_core::widgets::choice_chip(ui, !own, "Global", theme::CYAN)
                    .on_hover_text("Same on every preset set to Global: a change here changes them all");
                let p = openrig_core::widgets::choice_chip(ui, own, "Per-Preset", theme::CYAN)
                    .on_hover_text("This preset keeps its own mode (saved with the preset)");
                if (g.clicked() && own) || (p.clicked() && !own) {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: p_own, value: if own { 0 } else { 127 } }));
                }
            });
            if o == Output::Headphones {
                let mut mix = tonex.hp_mix_usb;
                openrig_core::widgets::form_row(ui, label_w, "", |ui| {
                    if ui
                        .checkbox(&mut mix, "Mix in computer playback")
                        .on_hover_text("Hear what the computer plays (DAW, plugins, backing tracks) on the headphones / line out. A pedal setting, for every preset")
                        .changed()
                    {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: tonex_out::PARAM_HP_MIX, value: if mix { 127 } else { 0 } }));
                    }
                });
                let bal_supported = tonex.pedal_fw().out_bal_mono();
                let bal_active = tonex.out_bal_mono && bal_supported;
                let mut bal = bal_active;
                let bal_tip = if tonex.is_tonex_pedal() {
                    "Sums output to mono with inverted Right (Tip = +S, Ring = -S) for a direct TRS-to-XLR feed from the stereo Headphones jack. Note: TONEX Pedal's rear Main Out L/R already have dedicated balanced 1/4\" jacks, and this also sums Main Out L/R to mono with Main Out R inverted. USB recording stays stereo. Keep +48V phantom power OFF on your mixer. A global pedal setting"
                } else {
                    "Sums the 1/4\" output to mono with inverted Right (Tip = +S, Ring = -S) for a direct TRS-to-XLR feed into a mixer or PA without a DI box. USB recording stays stereo. Keep +48V phantom power OFF on your mixer. A global pedal setting"
                };
                ui.add_enabled_ui(bal_supported, |ui| {
                    openrig_core::widgets::form_row(ui, label_w, "", |ui| {
                        if ui
                            .checkbox(&mut bal, "Balanced mono (TRS to XLR)")
                            .on_hover_text(bal_tip)
                            .changed()
                        {
                            out.push(Intent::Tonex(TonexIntent::SetCc {
                                cc: tonex_out::PARAM_OUT_BAL_MONO,
                                value: if bal { 127 } else { 0 },
                            }));
                        }
                    });
                });
                if !bal_supported && supported {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Needs pedal firmware v1.4.43 for Balanced mono (TRS to XLR).")
                                .size(11.0)
                                .color(theme::WARN),
                        )
                        .wrap(),
                    );
                } else if bal_active {
                    let mut note = if tonex.is_tonex_pedal() {
                        String::from(
                            "Balanced mono ON: Headphones TRS Tip = +S, Ring = -S (also sums Main Out L/R to mono with Main Out R inverted; USB recording stays stereo). Keep +48V phantom power OFF on your mixer.",
                        )
                    } else {
                        String::from(
                            "Balanced mono ON: Tip = +S, Ring = -S (USB recording stays stereo). Keep +48V phantom power OFF on your mixer.",
                        )
                    };
                    if cur == OutMode::AmpLeftDryRight {
                        note.push_str(
                            " Note: L wet / R dry is currently summed to mono on the 1/4\" jack; switch to Stereo wet (or Stereo dry) to send one signal.",
                        );
                    }
                    ui.add(
                        egui::Label::new(RichText::new(note).size(10.5).color(theme::WARN)).wrap(),
                    );
                }
            }
        }
    });
    if !supported {
        ui.label(RichText::new("Needs pedal firmware v1.3.51: update the firmware to choose these.").size(11.0).color(theme::WARN));
    }
    ui.add_space(6.0);
    show_usb_audio_format(ui, tonex, label_w, out);
    ui.add_space(6.0);
    show_dsp_audio_mode(ui, tonex, label_w, out);
}

const USB_AUDIO_LABEL: &str = "USB audio format";
const DSP_AUDIO_MODE_LABEL: &str = "Audio mode";

/// The USB audio device the pedal offers the computer (firmware v1.3.53): 24-bit UAC2 over
/// High-Speed USB, or the original 16-bit UAC1. A pedal setting; changing it reconnects the pedal.
fn show_usb_audio_format(ui: &mut egui::Ui, tonex: &TonexManager, label_w: f32, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    use pod_midi::tonex::{UsbAudioMode, UsbLink};
    let supported = tonex.pedal_fw().usb_audio_modes();
    let is_ble = tonex.is_ble_transport();
    let report = tonex.usb_audio;
    let cur = report.map(|r| r.mode);
    ui.add_enabled_ui(supported && !is_ble && report.is_some(), |ui| {
        openrig_core::widgets::form_row(ui, label_w, USB_AUDIO_LABEL, |ui| {
            let choices = [
                (UsbAudioMode::Uac2, "24-bit · High-Speed",
                 "USB Audio Class 2: 24-bit / 48 kHz over High-Speed USB. More headroom and a lower noise floor for recording and re-amping. No driver needed on Windows 10 / 11, macOS and Linux"),
                (UsbAudioMode::Uac1, "16-bit · Compatibility",
                 "USB Audio Class 1: 16-bit / 48 kHz over Full-Speed USB, the pedal's audio before firmware v1.3.53. For an older computer, host or hub that doesn't take USB Audio Class 2"),
            ];
            for (m, label, hint) in choices {
                let tip = format!("{hint}. Switching reconnects the pedal (about 2 s); the computer sees it as a new audio device");
                if openrig_core::widgets::choice_chip(ui, cur == Some(m), label, theme::CYAN)
                    .on_hover_text(tip)
                    .clicked()
                    && cur != Some(m)
                {
                    out.push(Intent::Tonex(TonexIntent::SetUsbAudioMode(m)));
                }
            }
        });
    });
    let (text, color) = match report {
        _ if !supported => ("Needs pedal firmware v1.3.53: update the firmware for 24-bit USB audio.".to_string(), theme::WARN),
        _ if is_ble => ("USB audio format can only be viewed or changed over USB-C.".to_string(), theme::MUTED),
        None if !tonex.is_connected() => (format!("Connect {pedal} to view or change its USB audio format."), theme::MUTED),
        None => ("Reading the pedal's USB audio setting…".to_string(), theme::MUTED),
        Some(r) => match (r.link, r.mode) {
            (UsbLink::Uac2, _) => ("Now: 24-bit / 48 kHz over High-Speed USB".to_string(), theme::OK),
            (UsbLink::Uac1, UsbAudioMode::Uac1) => ("Now: 16-bit / 48 kHz over Full-Speed USB".to_string(), theme::MUTED),
            (UsbLink::Uac1, UsbAudioMode::Uac2) if r.uac2_possible => (
                "Now: 16-bit. This USB port or hub runs at Full-Speed only: plug the pedal into a USB 2.0 (or newer) port for 24-bit".to_string(),
                theme::WARN,
            ),
            (UsbLink::Uac1, UsbAudioMode::Uac2) => (
                "Now: 16-bit. The pedal's 24-bit USB code didn't load: power the pedal off and on, and reinstall the firmware if it stays".to_string(),
                theme::WARN,
            ),
            (UsbLink::None, _) => ("The computer hasn't started the pedal's USB audio yet".to_string(), theme::MUTED),
        },
    };
    openrig_core::widgets::form_row(ui, label_w, "", |ui| {
        ui.label(RichText::new(text).size(11.0).color(color));
    });
}

/// Global runtime DSP audio mode (`0x6B 0x0A`): trades ~2-3 ms of extra latency for ~15% more
/// CPU headroom on heavy dual-NAM + reverb presets without reflashing.
fn show_dsp_audio_mode(ui: &mut egui::Ui, tonex: &TonexManager, label_w: f32, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    use pod_midi::tonex::DspAudioMode;
    let report = tonex.audio_mode;
    let switching = tonex.audio_mode_switching();
    let cur = report.map(|r| r.mode);
    let can_switch = tonex.audio_mode_can_switch();
    ui.add_enabled_ui(can_switch, |ui| {
        openrig_core::widgets::form_row(ui, label_w, DSP_AUDIO_MODE_LABEL, |ui| {
            let choices = [
                (
                    DspAudioMode::LowLatency,
                    "Low Latency",
                    "Lowest latency for the snappiest feel, with less headroom for heavy rigs",
                ),
                (
                    DspAudioMode::HighHeadroom,
                    "High Headroom",
                    "Extra headroom (~15% less CPU load) for heavy dual-NAM + reverb rigs, at ~2-3 ms more latency",
                ),
            ];
            for (m, label, hint) in choices {
                let tip = format!(
                    "{hint}.\nGlobal pedal setting: audio mutes briefly only when you change this setting - normal preset switching stays gapless."
                );
                if openrig_core::widgets::choice_chip(ui, cur == Some(m), label, theme::CYAN)
                    .on_hover_text(tip)
                    .clicked()
                    && cur != Some(m)
                {
                    out.push(Intent::Tonex(TonexIntent::SetDspAudioMode(m)));
                }
            }
        });
    });
    let (text, color, tech_tip) = match report {
        Some(_) if switching => ("Switching audio mode…".to_string(), theme::MUTED, None),
        Some(r) => {
            let codec_khz = u32::from(r.codec_osr.max(1)) * 48;
            let buf_ms = f32::from(r.tx_target_frames) / 48.0;
            let tech = format!("{} smp blocks · {codec_khz} kHz codec · {buf_ms:.1} ms buffer", r.block_size);
            if r.can_switch() {
                let summary = match r.mode {
                    DspAudioMode::LowLatency => {
                        "Now: Low Latency - snappiest feel, less headroom for heavy rigs"
                    }
                    DspAudioMode::HighHeadroom => {
                        "Now: High Headroom - extra headroom for heavy rigs (~2-3 ms more latency)"
                    }
                };
                if r.saved == Some(3) {
                    (format!("{summary} · not saved to flash"), theme::WARN, Some(tech))
                } else {
                    let ram_note = if tonex.fw_from_flash == Some(false) {
                        " · until power-off (RAM boot)"
                    } else if r.saved == Some(2) {
                        " · until power-off"
                    } else {
                        ""
                    };
                    (format!("{summary}{ram_note}"), theme::OK, Some(tech))
                }
            } else {
                (
                    format!("Fixed firmware build ({buf_ms:.1} ms buffer, {} smp)", r.block_size),
                    theme::MUTED,
                    Some(tech),
                )
            }
        }
        None if !tonex.is_connected() => (format!("Connect {pedal} to view or change its audio mode."), theme::MUTED, None),
        None if tonex.audio_mode_probing() => ("Reading the pedal's audio mode…".to_string(), theme::MUTED, None),
        None => ("Update pedal firmware to switch between Low Latency and High Headroom.".to_string(), theme::WARN, None),
    };
    openrig_core::widgets::form_row(ui, label_w, "", |ui| {
        let lbl = ui.label(RichText::new(text).size(11.0).color(color));
        if let Some(tip) = tech_tip {
            lbl.on_hover_text(tip);
        }
    });
}

/// The model / capture name a block tile shows.
pub(super) fn block_subtitle(tonex: &TonexManager, blk: usize) -> String {
    let fb = tonex.fx[blk];
    let eff_blk = fx_effective_block(blk, fb.model);
    let sub_m = fx_sub_model(blk, fb.model);
    let (_, name, _) = block_meta(eff_blk);
    match eff_blk {
        FX_GATE => match sub_m {
            1 => "Hard Metal Gate".into(),
            2 => "Downward Expander".into(),
            pod_midi::tonex::FXGATE_SOFT => "Soft Gate".into(),
            _ => "Noise Gate".into(),
        },
        FX_COMP => pod_midi::tonex_comp::comp_model(sub_m).short.into(),
        FX_PITCH => match sub_m {
            1 => "Octave Up (+1)".into(),
            2 => "Organ (-1/+1)".into(),
            3 => "Detune Doubler".into(),
            4 => {
                let st = whammy_semi(fb.p[0]);
                format!("Whammy ({st:+.1} st)")
            }
            5 => {
                let drop = ((fb.p[0] as u32 * 12 + 63) / 127) as i32;
                if drop == 0 { "Drop (Std)".into() } else { format!("Drop (-{drop} st)") }
            }
            6 => {
                const KEYS: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
                const IVS: [&str; 8] = pod_midi::tonex::HARMONY_INTERVALS;
                let k = ((fb.p[0] as usize * 11 + 63) / 127).min(11);
                let iv = ((fb.p[2] as usize * 7 + 63) / 127).min(7);
                match tonex.v16_extras.fx_ext_p[blk][0] {
                    v2 @ 1..=8 => format!("Harmonizer ({} {} {})", KEYS[k], IVS[iv], IVS[(v2 - 1) as usize]),
                    _ => format!("Harmonizer ({} {})", KEYS[k], IVS[iv]),
                }
            }
            pod_midi::tonex::PITCH_GLIDE => {
                let st = (((fb.p[0] as f32 * 48.0 + 63.5) / 127.0) as i32 - 24).clamp(-24, 24);
                format!("Glide ({st:+} st)")
            }
            _ => "Octave Down (-1)".into(),
        },
        FX_FILTER => match sub_m {
            1 => "Funk Wah Down".into(),
            2 => "Classic Wah".into(),
            3 => "Env Bandpass".into(),
            4 => "LFO Filter".into(),
            5 => "Ring Mod".into(),
            _ => "Auto-Wah".into(),
        },
        FX_DRIVE => match sub_m {
            1 => "Mythic Centaur".into(),
            2 => "Rodent Dist".into(),
            3 => "Big Pi Fuzz".into(),
            4 => "Brit Blues OD".into(),
            5 => "Treble Boost".into(),
            6 => "Yellow Super OD".into(),
            _ => "Green 808 OD".into(),
        },
        FX_DRIVE2 => match sub_m {
            1 => "Classic Fuzz Ge".into(),
            2 => "Classic Fuzz Si".into(),
            pod_midi::tonex::FXDRV2_BITCRUSH => "Bitcrusher / SRR".into(),
            pod_midi::tonex::FXDRV2_TAPE => "Tape Cassette".into(),
            pod_midi::tonex::FXDRV2_SAG => "Voltage Sag".into(),
            _ => "Clean RC Boost".into(),
        },
        FX_FEEDBACK => {
            let h = ["Fundamental", "Octave", "Oct + 5th", "2 Octaves"][(sub_m & 3) as usize];
            if sub_m & FEEDBACK_HOLD != 0 { format!("{h} · Hold") } else { h.into() }
        }
        FX_DYNEQ => match sub_m {
            pod_midi::tonex::FXEXT_AW_GALACTIC => "Airwindows Galactic".into(),
            pod_midi::tonex::FXEXT_AW_CYBERCITY => "Airwindows kCyberCity".into(),
            pod_midi::tonex::FXEXT_LOFI_DELAY => "Lo-Fi / Glitch Delay".into(),
            pod_midi::tonex::FXEXT_LOFI_REVERB => "Lo-Fi Reverb".into(),
            pod_midi::tonex::FXEXT_RESONATOR => "String Resonator".into(),
            pod_midi::tonex::FXEXT_FB_LOOPER => "FX Feedback Looper".into(),
            pod_midi::tonex::FXEXT_DOUBLER => "Attack Doubler".into(),
            _ => "Dynamic EQ".into(),
        },
        FX_NAM1 => {
            if fb.model >= 1 {
                amp_short_name(fb.model).to_string()
            } else {
                let n = tonex.nam_in(tonex.selected_slot as usize, 0);
                n.path
                    .as_deref()
                    .and_then(|cp| std::path::Path::new(cp).file_stem().and_then(|s| s.to_str()))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| (!n.name.is_empty()).then(|| n.name.clone()))
                    .unwrap_or_else(|| {
                        if tonex.is_connected() && tonex.nam1_ready {
                            "Loaded on pedal".into()
                        } else {
                            "Factory A2-Lite".into()
                        }
                    })
            }
        }
        FX_NAM2 => {
            if fb.model >= 1 {
                amp_short_name(fb.model).to_string()
            } else {
                let n = tonex.nam_in(tonex.selected_slot as usize, 1);
                if !n.name.is_empty() {
                    n.name
                } else if tonex.nam2_ready {
                    "Loaded on pedal".into()
                } else {
                    "NAM 2 / Amp 2".into()
                }
            }
        }
        FX_CAB1 | FX_CAB2 => {
            let custom_nm = if blk == FX_CAB1 { &tonex.live_cab_ir_name[0] } else { &tonex.live_cab_ir_name[1] };
            if fb.model == 0 {
                if !custom_nm.is_empty() { custom_nm.clone() } else { "Custom .wav IR".into() }
            } else {
                cab_short_name(fb.model).to_string()
            }
        }
        FX_EQ => match sub_m {
            1 => "Mid-Scoop EQ".into(),
            2 => "Warm British".into(),
            3 => "Studio Tilt".into(),
            4 => "3-Band Param".into(),
            5 => "10-Band GEQ".into(),
            6 => "10-Band Param".into(),
            7 => "5-Band Mark GEQ".into(),
            _ => "3-Band EQ".into(),
        },
        FX_MOD => match sub_m {
            1 => "Tri-Chorus".into(),
            2 => "Classic Flanger".into(),
            3 => "Jet Flanger".into(),
            4 => "Pitch Vibrato".into(),
            pod_midi::tonex::FXMOD_MODERN_STEREO => "Modern Widener".into(),
            pod_midi::tonex::FXMOD_CLASSIC_STEREO => "Haas Widener".into(),
            pod_midi::tonex::FXMOD_STEREO_EXPANDER => "Stereo Expander".into(),
            _ => "Stereo Chorus".into(),
        },
        FX_MOD2 => match sub_m {
            1 => "8-Stage Phaser".into(),
            2 => "Optical Vibe".into(),
            3 => "Optical Trem".into(),
            4 => "Harmonic Trem".into(),
            5 => "Rotary Speaker".into(),
            _ => "4-Stage Phaser".into(),
        },
        FX_DELAY => match sub_m {
            1 => "Ping-Pong Dly".into(),
            2 => "Crisp Digital".into(),
            3 => "Analog BBD".into(),
            4 => "Mod Delay".into(),
            5 => "Slapback Dly".into(),
            6 => "4-Tap Mod Dly".into(),
            pod_midi::tonex::DELAY_REVERSE => "Reverse Delay".into(),
            pod_midi::tonex::DELAY_TWIN => "Twin Echo".into(),
            _ => "Tape Delay".into(),
        },
        FX_REVERB => match sub_m {
            1 => "Plate Reverb".into(),
            2 => "Spring Reverb".into(),
            3 => "Studio Room".into(),
            4 => "Shimmer (+1)".into(),
            5 => "Studio Plate".into(),
            6 => "Cloud".into(),
            7 => "Shimmer Plate".into(),
            _ => "Hall Reverb".into(),
        },
        FX_ACOUSTIC => match sub_m {
            1 => "Jumbo".into(),
            2 => "Parlor".into(),
            3 => "Nylon".into(),
            4 => "12-Str Dread".into(),
            5 => "12-Str Jumbo".into(),
            _ => "Dreadnought".into(),
        },
        FX_FREEZE => match sub_m {
            1 => "Momentary Freeze".into(),
            2 => "Auto Swell".into(),
            3 => "Sample Grabber".into(),
            _ => "Latch Freeze".into(),
        },
        _ => name.to_string(),
    }
}

/// Right-click menu of a block tile: copy / paste (overwrite or after) / duplicate, change effect type, map key / MIDI.
fn block_inspector_card(
    ui: &mut egui::Ui,
    tonex: &mut TonexManager,
    blk: usize,
    pos: usize,
    midi: Midi,
    out: &mut Vec<Intent>,
) -> egui::Response {
    // Intents this card adds start here (a link inside it may select another card).
    let first_intent = out.len();
    let is_empty = tonex.empty_blocks.get(blk).copied().unwrap_or(false);
    let fb = tonex.fx[blk];
    let eff_blk = fx_effective_block(blk, fb.model);
    let sub_m = fx_sub_model(blk, fb.model);
    let (_cat, _title, _) = block_meta(eff_blk);
    let raw_color = block_accent_color(eff_blk, sub_m);
    let color = if is_empty { theme::CYAN } else { raw_color };
    let selected = tonex.selected_node == TonexSelection::Block(blk);
    let slot = tonex.selected_slot;
    let bpm = tonex.bpm;
    let sync = tonex.tempo.get(blk);
    let on_pedal = tonex.pedal_fw().tempo();
    let sixteenth = tonex.pedal_fw().tempo_sixteenth();
    let user_favs: Vec<crate::fx_favorites::FxPresetEntry> =
        tonex.fx_favorites.items.iter().filter(|e| e.block == eff_blk).cloned().collect();

    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Card Header - unified across all 14 blocks (Amp/Cab & FX slots share the exact same structure)
            adaptive::row(ui, |ui| {
                if !openrig_core::layout::get(ui.ctx()).touch {
                    ui.spacing_mut().interact_size.y = 26.0;
                }
                let bar_h = 26.0;
                let (bar, bar_resp) = ui.allocate_exact_size(vec2(5.0, bar_h), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), if is_empty || fb.enabled { color } else { theme::MUTED });

                let changes = unsaved::node_changes(ui.ctx(), tonex, NodeId::Block(blk));
                let unsaved_line = if is_empty { None } else { rig::unsaved::hover_line(&changes) };
                if let Some(ref line) = unsaved_line {
                    let _ = bar_resp.on_hover_text(line);
                }

                let et = tonex.v16_extras.env_trig;
                if et.enabled()
                    && (et.target_kind == pod_midi::tonex::ENV_TGT_BLOCK_ENABLE
                        || et.target_kind == pod_midi::tonex::ENV_TGT_BLOCK_PARAM)
                    && et.target_blk as usize == blk
                {
                    if ui
                        .small_button(RichText::new("Level Trigger ->").size(10.5).color(theme::CYAN))
                        .on_hover_text("Jump to Input card to edit Level Trigger")
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Input)));
                    }
                }

                if is_empty {
                    ui.label(RichText::new("Empty Block").size(12.0).strong().color(theme::CYAN));
                } else {
                    let on_lbl = if fb.enabled { "ON" } else { "Bypassed" };
                    let saved_on = unsaved::saved_enabled(ui.ctx(), blk, fb.enabled);
                    let on_col = if saved_on.is_some() { rig::unsaved::UNSAVED } else if fb.enabled { color } else { theme::MUTED };
                    let on_hover = match saved_on {
                        Some(on) => format!("Toggle block On/Off · right-click: Map Keyboard Key / MIDI\n\nSaved: {}", if on { "ON" } else { "Bypassed" }),
                        None => "Toggle block On/Off · right-click: Map Keyboard Key / MIDI".to_string(),
                    };
                    let on_btn = ui
                        .add(egui::Button::new(RichText::new(on_lbl).color(on_col)).min_size(vec2(76.0, 26.0)))
                        .on_hover_text(on_hover);
                    if on_btn.clicked() {
                        out.push(Intent::Tonex(TonexIntent::SetFxEnable { block: blk, enabled: !fb.enabled }));
                    }
                    midi_menu::attach(&on_btn, Target::TonexToggleBlock { block: blk }, midi, out);

                    // Persistent Stomp Lock (#7): keep this block's ON/OFF state across preset switches
                    let stomp_locked = (tonex.stomp_lock_mask & (1u16 << blk)) != 0;
                    let lock_lbl = if stomp_locked { "Locked" } else { "Lock" };
                    if openrig_core::widgets::choice_chip(
                        ui,
                        stomp_locked,
                        RichText::new(lock_lbl).size(11.0),
                        theme::WARN,
                    )
                    .on_hover_text("Stomp Lock: keep this block's live ON/OFF state across preset switches (persisted on pedal)")
                    .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::ToggleStompLock(blk)));
                    }
                }

                // Unified Block Type switcher across Amp/NAM, Cab/IR, and all FX types
                let mut cur_cat: Option<usize> = if is_empty { None } else { Some(eff_blk) };
                let prev_cat = cur_cat;
                let selected_txt = cur_cat
                    .map(block_category_title)
                    .unwrap_or("Choose block type...");
                egui::ComboBox::from_id_salt(("tonex_fx_cat", blk))
                    .selected_text(selected_txt)
                    .fit_width(ui, 175.0)
                    .height(260.0)
                    .show_ui(ui, |ui| {
                        for fixed_blk in [FX_NAM1, FX_NAM2, FX_CAB1, FX_CAB2] {
                            ui.selectable_value(
                                &mut cur_cat,
                                Some(fixed_blk),
                                block_category_title(fixed_blk),
                            );
                        }
                        ui.separator();
                        for cat_blk in tonex.offered_effect_types() {
                            ui.selectable_value(
                                &mut cur_cat,
                                Some(cat_blk),
                                block_category_title(cat_blk),
                            );
                        }
                    });
                if let Some(target_cat) = cur_cat {
                    if cur_cat != prev_cat {
                        out.push(Intent::Tonex(TonexIntent::SwapFlowBlock {
                            block: blk,
                            target_cat_block: target_cat,
                        }));
                    }
                }
                let pos_col = if unsaved_line.is_some() { rig::unsaved::UNSAVED } else { theme::MUTED };
                let pos_resp = ui.label(RichText::new(format!("POS {}", pos + 1)).size(10.5).color(pos_col));
                if let Some(ref line) = unsaved_line {
                    let _ = pos_resp.on_hover_text(line);
                }
                if !tonex.removed_blocks[blk]
                    && ui
                        .button(RichText::new("Delete").color(theme::ERR))
                        .on_hover_text("Delete this block from the active signal flow (Del)")
                        .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::RemoveFlowBlock(blk)));
                }

                // Per-block Studio Presets and My Favorites. Every effect type has the menu: a type
                // without Studio Presets (Dynamic EQ, Acoustic) still saves and recalls favourites.
                if !is_empty {
                    let factory = crate::fx_favorites::factory_presets(eff_blk);
                    let studio: Vec<&str> = factory.iter().map(|p| p.name).collect();
                    let favorites: Vec<&str> = user_favs.iter().map(|f| f.name.as_str()).collect();
                    let intent = match presets_menu(ui, &studio, &favorites, &mut tonex.fav_name_draft) {
                        Some(PresetPick::Studio(i)) => {
                            Some(TonexIntent::ApplyFxPreset { block: blk, model: factory[i].model, p: factory[i].p, extras: None })
                        }
                        Some(PresetPick::Favorite(i)) => {
                            let fav = &user_favs[i];
                            Some(TonexIntent::ApplyFxPreset { block: blk, model: fav.model, p: fav.p, extras: fav.extras.clone() })
                        }
                        Some(PresetPick::DeleteFavorite(i)) => {
                            Some(TonexIntent::DeleteFxFavorite { block: blk, name: user_favs[i].name.clone() })
                        }
                        Some(PresetPick::Save(name)) => Some(TonexIntent::SaveFxFavorite { block: blk, name }),
                        None => None,
                    };
                    out.extend(intent.map(Intent::Tonex));
                }

                // Quick 1-click Path switcher when 2-Path Parallel Split is ON
                if tonex.split.enabled {
                    ui.separator();
                    ui.label(RichText::new("Path:").size(11.0).color(theme::MUTED));
                    let mut ln = tonex.block_lane[blk];
                    let prev_ln = ln;
                    chip_value(ui, &mut ln, LANE_PRE, "Pre", theme::CYAN);
                    chip_value(ui, &mut ln, LANE_A, "A", theme::CYAN);
                    chip_value(ui, &mut ln, LANE_B, "B", theme::CYAN);
                    chip_value(ui, &mut ln, LANE_POST, "Post", theme::CYAN);
                    if ln != prev_ln {
                        out.push(Intent::Tonex(TonexIntent::SetBlockLane { block: blk, lane: ln }));
                    }
                }
            });

            ui.add_space(6.0);

            if is_empty {
                ui.label(
                    RichText::new("Pick what kind of block this slot should be:")
                        .size(12.0)
                        .color(theme::MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    for fixed_blk in [FX_NAM1, FX_NAM2, FX_CAB1, FX_CAB2] {
                        let (_, _, c) = block_meta(fixed_blk);
                        if openrig_core::widgets::choice_chip(
                            ui,
                            false,
                            block_category_title(fixed_blk),
                            c,
                        )
                        .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::SwapFlowBlock {
                                block: blk,
                                target_cat_block: fixed_blk,
                            }));
                        }
                    }
                    for cat_blk in tonex.offered_effect_types() {
                        let (_, _, c) = block_meta(cat_blk);
                        if openrig_core::widgets::choice_chip(
                            ui,
                            false,
                            block_category_title(cat_blk),
                            c,
                        )
                        .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::SwapFlowBlock {
                                block: blk,
                                target_cat_block: cat_blk,
                            }));
                        }
                    }
                });
                return;
            }

            // Block-specific models & 4 full parameters
            match eff_blk {
                FX_GATE => {
                    let has_soft = tonex.soft_gate_supported();
                    let gate_models = if has_soft { &tm::GATE_MODELS[..] } else { &tm::GATE_MODELS[..3] };
                    model_picker_pairs(
                        ui,
                        blk,
                        eff_blk,
                        "Mode:",
                        sub_m,
                        gate_models,
                        out,
                    );
                    if sub_m == pod_midi::tonex::FXGATE_SOFT && !has_soft {
                        rig::note(ui, "The pedal's firmware plays this as Classic Gate: update it to v1.4.34 or newer for Soft Gate.");
                    }
                    adaptive::row(ui, |ui| {
                        let mut tone = tonex.fx_tone;
                        match unsaved::saved_fx_tone(ui.ctx()).filter(|t| t.gate_sidechain() != tone.gate_sidechain()) {
                            Some(saved) => {
                                let was = if saved.gate_sidechain() { "Guitar In (Sidechain)" } else { "Block In" };
                                inline_label(ui, RichText::new("Key Source:").size(11.5).color(rig::unsaved::UNSAVED))
                                    .on_hover_text(format!("Saved: {was}"));
                            }
                            None => {
                                inline_label(ui, RichText::new("Key Source:").size(11.5).color(theme::MUTED));
                            }
                        }
                        let mut sc = tone.gate_sidechain();
                        chip_value(ui, &mut sc, false, "Block In", theme::CYAN)
                            .on_hover_text("Detect gate level right where this block sits in the chain");
                        chip_value(ui, &mut sc, true, "Guitar In (Sidechain)", theme::CYAN)
                            .on_hover_text("Key off the clean pre-chain guitar input (4-cable / Zuul style post-amp gating)");
                        if sc != tone.gate_sidechain() {
                            tone.set_gate_sidechain(sc);
                            out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                        }
                    });
                    let v143 = tonex.supports_v143();
                    let gate_thr_fmt = |v: u8| {
                        if v143 {
                            format!("{:.0} dB", pod_midi::tonex::gate_thresh_db(v))
                        } else {
                            format!("{:.0} dB", -80.0 + v as f32 * (60.0 / 127.0))
                        }
                    };
                    if sub_m == 2 {
                        fx_slider(ui, blk, 0, "Threshold", fb.p[0], gate_thr_fmt, out);
                        fx_slider(ui, blk, 1, "Ratio", fb.p[1], |v| {
                            if v >= 127 {
                                "∞:1".into()
                            } else {
                                let n = v as f32 / 126.0;
                                let r = if v143 { 1.2 + n * n * 18.8 } else { 1.5 + n * n * 18.5 };
                                format!("{r:.1}:1")
                            }
                        }, out);
                        fx_slider(ui, blk, 2, "Soft Knee", fb.p[2], |v| {
                            let max_db = if v143 { 30.0 } else { 20.0 };
                            format!("{:.1} dB", v as f32 * (max_db / 127.0))
                        }, out);
                        fx_slider(ui, blk, 3, "Release (0.2ms Atk)", fb.p[3], |v| {
                            let exp = if v143 { 8.96578 } else { 6.90689 };
                            let ms = 2.0_f32.powf(v as f32 * (exp / 127.0));
                            if ms < 10.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
                        }, out);
                        v143_ext_p_slider(
                            ui,
                            tonex,
                            blk,
                            0,
                            "Caps expander attenuation for smoother low-gain / rolled-back volume sustain (0 = unlimited). Requires FW v1.4.3+.",
                            |v| {
                                if v == 0 {
                                    "Unlimited".into()
                                } else {
                                    format!("-{:.0} dB", 60.0 - (v - 1) as f32 * (54.0 / 126.0))
                                }
                            },
                            out,
                        );
                    } else if sub_m == pod_midi::tonex::FXGATE_SOFT {
                        fx_slider(ui, blk, 0, "Threshold", fb.p[0], gate_thr_fmt, out);
                        fx_slider(ui, blk, 1, "Decay",     fb.p[1], |v| format!("{:.0} ms", 40.0 + v as f32 * (760.0 / 127.0)), out);
                        fx_slider(ui, blk, 2, "Softness",  fb.p[2], pct_fmt, out);
                        fx_slider(ui, blk, 3, "Floor",     fb.p[3], |v| {
                            if v == 0 {
                                "Mute".into()
                            } else {
                                format!("{:.1} dB", 20.0 * (v as f32 * (0.50 / 127.0)).log10())
                            }
                        }, out);
                    } else {
                        fx_slider(ui, blk, 0, "Threshold", fb.p[0], gate_thr_fmt, out);
                        fx_slider(ui, blk, 1, "Release",   fb.p[1], |v| format!("{:.0} ms", 20.0 + v as f32 * (480.0 / 127.0)), out);
                        fx_slider(ui, blk, 2, "Hold",      fb.p[2], |v| format!("{:.0} ms", v as f32 * (148.0 / 127.0)), out);
                        fx_slider(ui, blk, 3, "Floor",     fb.p[3], |v| if v == 0 { "Mute".into() } else { format!("{}%", v as u32 * 100 / 127) }, out);
                    }
                    if tonex.fw_ver.is_some_and(|v| v >= (1, 4, 3)) {
                        ui.add_space(4.0);
                        let m = if fb.enabled {
                            tonex.comp_meter(blk)
                        } else {
                            pod_midi::tonex_comp::CompMeter::default()
                        };
                        openrig_core::meters::gate_meter(
                            ui,
                            fb.enabled.then_some(m.gain_db),
                            if fb.enabled { m.in_db } else { None },
                            pod_midi::tonex::gate_thresh_db(fb.p[0]),
                        );
                        if fb.enabled && (m.gain_db != 0.0 || m.in_db.is_some()) {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
                        }
                    }
                }
                FX_COMP => {
                    super::comp_card::show(
                        ui,
                        blk,
                        eff_blk,
                        sub_m,
                        fb.p,
                        tonex.comp_meter(blk),
                        fb.enabled,
                        tonex.fx_tone,
                        tonex.pedal_fw().comp_hiss_guard(),
                        out,
                    );
                }
                FX_PITCH => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &tm::PITCH_MODELS,
                        out,
                    );
                    match sub_m {
                        2 => {
                            fx_slider(ui, blk, 0, "Sub (-1 Oct)", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Up (+1 Oct)",  fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Dry Signal",   fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tone",         fb.p[3], pct_fmt, out);
                        }
                        3 => {
                            fx_slider(ui, blk, 0, "Detune (±c)",  fb.p[0], |v| format!("±{:.0}c", 5.0 + v as f32 * (30.0 / 127.0)), out);
                            fx_slider(ui, blk, 1, "Wet Mix",      fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Smoothness",   fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tone",         fb.p[3], pct_fmt, out);
                        }
                        4 => {
                            fx_slider(ui, blk, 0, "Pitch",        fb.p[0], |v| {
                                format!("{:+.1} st", whammy_semi(v))
                            }, out);
                            fx_slider(ui, blk, 1, "Wet / Dry",    fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Tone",         fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tracking",     fb.p[3], pct_fmt, out);
                        }
                        5 => {
                            let drop_fmt = |v: u8| {
                                let d = (v as u32 * 12 + 63) / 127;
                                match d {
                                    0 => "Std (0)".into(),
                                    1 => "-1 (Eb)".into(),
                                    2 => "-2 (D)".into(),
                                    3 => "-3 (C#)".into(),
                                    4 => "-4 (C)".into(),
                                    5 => "-5 (B)".into(),
                                    6 => "-6 (Bb)".into(),
                                    7 => "-7 (A)".into(),
                                    12 => "-12 (-Oct)".into(),
                                    n => format!("-{n} st"),
                                }
                            };
                            fx_slider(ui, blk, 0, "Drop Tuning", fb.p[0], drop_fmt, out);
                            let cur_drop = ((fb.p[0] as u32 * 12 + 63) / 127) as u8;
                            adaptive::row(ui, |ui| {
                                if ui.available_width() >= 430.0 {
                                    ui.add_space(132.0);
                                }
                                if ui.small_button("Up (+1 st)").on_hover_text("Raise tuning by 1 semitone toward Standard").clicked() && cur_drop > 0 {
                                    let cc = (((cur_drop - 1) as u32 * 127 + 6) / 12) as u8;
                                    out.push(Intent::Tonex(TonexIntent::SetFxParam { block: blk, pidx: 0, value: cc }));
                                }
                                if ui.small_button("Down (-1 st)").on_hover_text("Drop tuning by 1 semitone").clicked() && cur_drop < 12 {
                                    let cc = (((cur_drop + 1) as u32 * 127 + 6) / 12) as u8;
                                    out.push(Intent::Tonex(TonexIntent::SetFxParam { block: blk, pidx: 0, value: cc }));
                                }
                                if cur_drop != 0 && ui.small_button("Standard").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::SetFxParam { block: blk, pidx: 0, value: 0 }));
                                }
                            });
                            // The longest delay it may use (fx.c drop_tune_block; before v1.4.15 the splice window)
                            let (shortest, range) = if tonex.supports_v1415() { (1100.0, 800.0) } else { (512.0, 1024.0) };
                            fx_slider(ui, blk, 1, "Tracking", fb.p[1], |v| {
                                format!("{:.0} ms", (shortest + v as f32 * (range / 127.0)) / 48.0)
                            }, out);
                            fx_slider(ui, blk, 2, "Tone",     fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix",      fb.p[3], pct_fmt, out);
                        }
                        6 => {
                            const KEYS: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
                            const SCALES: [&str; 6] = ["Major", "Nat Minor", "Harm Minor", "Dorian", "Mixolydian", "Pent Minor"];
                            const IVS: [&str; 8] = pod_midi::tonex::HARMONY_INTERVALS;
                            fx_slider(ui, blk, 0, "Key", fb.p[0], |v| {
                                KEYS[((v as usize * 11 + 63) / 127).min(11)].into()
                            }, out);
                            fx_slider(ui, blk, 1, "Scale", fb.p[1], |v| {
                                SCALES[((v as usize * 5 + 63) / 127).min(5)].into()
                            }, out);
                            fx_slider(ui, blk, 2, "Interval", fb.p[2], |v| {
                                IVS[((v as usize * 7 + 63) / 127).min(7)].into()
                            }, out);
                            fx_slider(ui, blk, 3, "Harmony Mix", fb.p[3], |v| {
                                let pct = (v as u32 * 100 + 63) / 127;
                                if pct == 50 { "50% (Dual)".into() } else { format!("{pct}%") }
                            }, out);
                            harmonizer_rows(ui, tonex, blk, tonex.supports_harmony2(), out);
                        }
                        pod_midi::tonex::PITCH_GLIDE => {
                            // the firmware's curves (fx.c pitch_glide_block)
                            let glide_ms = |v: u8| {
                                let t = v as f32 / 127.0;
                                let ms = 5.0 + 1995.0 * t * t;
                                if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.2} s", ms / 1000.0) }
                            };
                            fx_slider(ui, blk, 0, "Interval", fb.p[0], |v| {
                                let st = (((v as f32 * 48.0 + 63.5) / 127.0) as i32 - 24).clamp(-24, 24);
                                match st {
                                    0 => "0 st".into(),
                                    12 => "+1 Oct".into(),
                                    -12 => "-1 Oct".into(),
                                    24 => "+2 Oct".into(),
                                    -24 => "-2 Oct".into(),
                                    n => format!("{n:+} st"),
                                }
                            }, out);
                            fx_slider(ui, blk, 1, "Rise", fb.p[1], glide_ms, out);
                            fx_slider(ui, blk, 2, "Fall", fb.p[2], glide_ms, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            ui.horizontal_wrapped(|ui| {
                                if ui.available_width() >= 430.0 {
                                    ui.add_space(132.0);
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Switch the block on to glide up, off to glide back down (a stomp or a MIDI switch).")
                                            .size(11.0)
                                            .color(theme::MUTED),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                        _ => {
                            fx_slider(ui, blk, 0, if sub_m == 0 { "Sub Level" } else { "Oct Up Level" }, fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Dry Level",    fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Tone",         fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tracking",     fb.p[3], pct_fmt, out);
                        }
                    }
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                FX_FILTER => {
                    let has_rm = tonex.supports_ring_mod();
                    let filter_models = if has_rm {
                        &tm::FILTER_MODELS[..]
                    } else {
                        &tm::FILTER_MODELS[..pod_midi::tonex::FXFLT_RINGMOD as usize]
                    };
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        filter_models,
                        out,
                    );
                    if sub_m == pod_midi::tonex::FXFLT_RINGMOD {
                        if !has_rm {
                            rig::note(ui, "The pedal's firmware plays this as Auto-Wah: update it to v1.4.22 or newer for Ring Modulator.");
                        }
                        fx_slider(ui, blk, 0, "Frequency", fb.p[0], |v| {
                            format!("{:.0} Hz", 20.0 * 2.0_f32.powf(v as f32 * (7.965784 / 127.0)))
                        }, out);
                        fx_slider(ui, blk, 2, "Level", fb.p[2], centered_12db_fmt, out);
                        fx_slider(ui, blk, 3, "Wet / Dry Mix", fb.p[3], pct_fmt, out);
                        ring_mod_rows(ui, tonex, blk, has_rm, out);
                    } else {
                        let p0_lbl = match sub_m {
                            2 => "Wah Pedal (Heel→Toe)",
                            4 => "LFO Rate",
                            _ => "Sensitivity",
                        };
                        if sub_m == 4 {
                            let flt_fw_needed = (!tonex.filter_tempo_supported()).then_some(tempo::FILTER_TEMPO_FW);
                            let flt_sixteenth = sixteenth || !tonex.filter_tempo_supported();
                            tempo_sync_row(ui, blk, sync, bpm, None, flt_fw_needed, flt_sixteenth, out);
                            fx_slider(ui, blk, 0, p0_lbl, fb.p[0], |v| format!("{:.2} Hz", tempo::filter_lfo_hz(v)), out);
                        } else {
                            fx_slider(ui, blk, 0, p0_lbl, fb.p[0], pct_fmt, out);
                        }
                        fx_slider(ui, blk, 1, "Resonance (Q)", fb.p[1], pct_fmt, out);
                        fx_slider(ui, blk, 2, "Sweep Range",   fb.p[2], pct_fmt, out);
                        fx_slider(ui, blk, 3, "Wet / Dry Mix", fb.p[3], pct_fmt, out);
                    }
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                FX_ACOUSTIC => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Body:",
                        sub_m,
                        &tm::ACOUSTIC_MODELS,
                        out,
                    );
                    let sparkle_lbl = if sub_m >= 4 { "12-String" } else { "Piezo" };
                    fx_slider(ui, blk, 0, "Body", fb.p[0], pct_fmt, out);
                    fx_slider(ui, blk, 1, "Tone", fb.p[1], |v| if v < 64 { "Dark".into() } else if v > 64 { "Bright".into() } else { "Center".into() }, out);
                    fx_slider(ui, blk, 2, sparkle_lbl, fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, "Level", fb.p[3], centered_12db_fmt, out);
                    v16_ext_p_slider(ui, tonex, blk, 0, "AcuSim body chamber resonance size (#77)", pct_fmt, out);
                    v143_ext_p_slider(
                        ui,
                        tonex,
                        blk,
                        1,
                        "Velocity-sensitive pick-attack transient snap (0%..200%, default 100%). Requires FW v1.4.3+ (stronger pick snap on FW v1.4.11+).",
                        |v| format!("{}%", ((v - 1) as u32 * 200 + 63) / 126),
                        out,
                    );
                }
                FX_FREEZE => {
                    let v16 = tonex.supports_v16();
                    let frz_models = if v16 { &tm::FREEZE_MODELS[..] } else { &tm::FREEZE_MODELS[..2] };
                    let shown_sub = if v16 { sub_m.min(3) } else { sub_m & 1 };
                    ui.horizontal_wrapped(|ui| {
                        model_picker(
                            ui,
                            blk,
                            eff_blk,
                            "Mode:",
                            shown_sub,
                            frz_models,
                            out,
                        );
                        let is_grabber_latch = sub_m == pod_midi::tonex::FXFRZ_GRABBER
                            && tonex.v16_extras.fx_ext_p[blk][0] == 2;
                        if sub_m <= 1 || is_grabber_latch {
                            ui.add_space(6.0);
                            let is_mom = sub_m == 1;
                            let is_active = if is_grabber_latch {
                                tonex.freeze_active && !tonex.trigger_owner().holds()
                            } else {
                                tonex.freeze_active
                            };
                            let lbl = if is_grabber_latch {
                                if is_active { "Grabbed (Click to Release)" } else { "Latch Grab" }
                            } else if is_active {
                                if is_mom { "HOLDING FREEZE…" } else { "FROZEN (Click to Release)" }
                            } else if is_mom {
                                "Hold to Freeze"
                            } else {
                                "Freeze Chord"
                            };
                            let col = if is_active { Color32::from_rgb(100, 210, 255) } else { theme::TEXT };
                            let hover = if is_grabber_latch {
                                "Latch or release the current Sample Grabber buffer · right-click: Map Key or MIDI pedal"
                            } else {
                                "Capture and endlessly sustain the current chord while soloing over it · right-click: Map Key or MIDI pedal"
                            };
                            let frz_btn = ui
                                .add(
                                    egui::Button::new(RichText::new(lbl).strong().color(col))
                                        .sense(Sense::click_and_drag()),
                                )
                                .on_hover_text(hover);
                            let id = egui::Id::new(("freeze-hold", blk));
                            if is_mom {
                                let was = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                                let held = frz_btn.is_pointer_button_down_on();
                                if held != was {
                                    ui.ctx().data_mut(|d| d.insert_temp(id, held));
                                    out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(held)));
                                }
                            } else {
                                let was = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                                ui.ctx().data_mut(|d| d.remove::<bool>(id));
                                if was {
                                    out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(false)));
                                }
                                if frz_btn.clicked() {
                                    // Latch mode toggles on press (`true`); `false` is release and ignored.
                                    out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(true)));
                                }
                            }
                            midi_menu::attach(&frz_btn, Target::TonexFreezeTrigger, midi, out);
                        }
                    });
                    match sub_m {
                        pod_midi::tonex::FXFRZ_AUTO_SWELL => {
                            fx_slider(ui, blk, 0, "Sensitivity", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Attack", fb.p[1], |v| {
                                let ms = 20.0 * 2.0_f32.powf(v as f32 * (6.643856 / 127.0));
                                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
                            }, out);
                            fx_slider(ui, blk, 2, "Tone", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Auto swell envelope curve shape",
                                &[(0, "Violin Exp"), (1, "Linear"), (2, "S-Curve")],
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXFRZ_GRABBER => {
                            fx_slider(ui, blk, 0, "Length", fb.p[0], |v| {
                                let ms = 15.0 * 2.0_f32.powf(v as f32 * (6.058894 / 127.0));
                                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
                            }, out);
                            fx_slider(ui, blk, 1, "Clock / Pitch", fb.p[1], |v| {
                                let st = -12.0 + v as f32 * (24.0 / 127.0);
                                format!("{st:+.1} st")
                            }, out);
                            fx_slider(ui, blk, 2, "Scrub / Slip", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Sample grabber trigger behavior",
                                &[(0, "Auto-Grab"), (1, "Continuous Slip"), (2, "Freeze Latch")],
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        _ => {
                            fx_slider(ui, blk, 0, "Pad Level", fb.p[0], |v| format!("{}%", (v as u32 * 150) / 127), out);
                            fx_slider(ui, blk, 1, "Rise (Fade-In)", fb.p[1], |v| {
                                let ms = 5.0 * 2.0_f32.powf(v as f32 * (8.2288 / 127.0));
                                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
                            }, out);
                            fx_slider(ui, blk, 2, "Fall (Fade-Out)", fb.p[2], |v| {
                                let ms = 20.0 * 2.0_f32.powf(v as f32 * (7.2288 / 127.0));
                                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
                            }, out);
                            fx_slider(ui, blk, 3, "Tone (Damping)", fb.p[3], pct_fmt, out);
                            let mut tone = tonex.fx_tone;
                            let saved_motion = unsaved::saved_fx_tone(ui.ctx()).map(|t| t.frz_motion_pct());
                            freeze_motion_row(ui, blk, &mut tone, saved_motion, out);
                            if tone != tonex.fx_tone {
                                out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                            }
                        }
                    }
                }
                FX_DRIVE => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Circuit:",
                        sub_m,
                        &tm::DRIVE_MODELS,
                        out,
                    );
                    fx_slider(ui, blk, 0, "Drive",       fb.p[0], pct_fmt, out);
                    fx_slider(ui, blk, 1, "Tone",        fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Level",       fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, "Clean Blend", fb.p[3], pct_fmt, out);
                    v16_flag_toggle(
                        ui,
                        tonex,
                        pod_midi::tonex::PRESET_V2_FLAG_UNITY_DRIVE,
                        "Unity Output Scale",
                        "Calibrate Drive/Drive2 output to guitar-level apparent unity around 50-60% Level, with +15 dB boost headroom above unity (FW v1.4.12+, #84). Off keeps legacy presets unchanged.",
                        out,
                    );
                }
                FX_DRIVE2 => {
                    let v16 = tonex.supports_v16();
                    let drv2_models = if v16 { &tm::DRIVE2_MODELS[..] } else { &tm::DRIVE2_MODELS[..3] };
                    let shown_sub = if v16 { sub_m.min(5) } else { sub_m.min(2) };
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Circuit:",
                        shown_sub,
                        drv2_models,
                        out,
                    );
                    match sub_m {
                        0 => {
                            fx_slider(ui, blk, 0, "Gain", fb.p[0], rc_gain_fmt, out);
                            fx_slider(ui, blk, 3, "Bass", fb.p[3], centered_15db_fmt, out);
                            fx_slider(ui, blk, 1, "Treble", fb.p[1], centered_15db_fmt, out);
                            fx_slider(ui, blk, 2, "Volume", fb.p[2], pct_fmt, out);
                        }
                        pod_midi::tonex::FXDRV2_BITCRUSH => {
                            fx_slider(ui, blk, 0, "Bit Depth", fb.p[0], |v| {
                                let bits = 16u32.saturating_sub((v as u32 * 14 + 63) / 127).max(2);
                                format!("{bits}-bit")
                            }, out);
                            fx_slider(ui, blk, 1, "Sample Rate", fb.p[1], |v| {
                                let hz = 48_000.0 * 2.0_f32.powf(v as f32 * (-6.321928 / 127.0));
                                if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
                            }, out);
                            fx_slider(ui, blk, 2, "Mix", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Filter", fb.p[3], |v| {
                                let hz = 600.0 * 2.0_f32.powf(v as f32 * (4.736966 / 127.0));
                                if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
                            }, out);
                            v16_ext_p_slider(ui, tonex, blk, 0, "Clock jitter / sample-hold grit (0..100%)", pct_fmt, out);
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXDRV2_TAPE => {
                            fx_slider(ui, blk, 0, "Drive", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Wow & Flutter", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Head Tone", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_slider(ui, tonex, blk, 0, "Tape hiss and crackle level (0..100%)", pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                1,
                                "Tape voicing character",
                                &[(0, "Studio ToTape9"), (1, "Warm Cassette"), (2, "Worn VHS")],
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXDRV2_SAG => {
                            fx_slider(ui, blk, 0, "Trigger", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Sag", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Recovery", fb.p[2], |v| {
                                let ms = 10.0 * 2.0_f32.powf(v as f32 * (6.321928 / 127.0));
                                format!("{ms:.0} ms")
                            }, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Dynamic sag response mode",
                                &[(0, "Voltage Sag"), (1, "Env Filter"), (2, "Blowup Fuzz/Gate")],
                                out,
                            );
                            v143_ext_p_slider(
                                ui,
                                tonex,
                                blk,
                                1,
                                "Dynamic Shields-Blender-style volume drop & recovery on hard attacks (0% = tonal sag only, 100% = extreme brownout). Requires FW v1.4.3+ (deeper brownout range on FW v1.4.11+).",
                                |v| format!("{}%", ((v - 1) as u32 * 100 + 63) / 126),
                                out,
                            );
                            v16_ext_p_slider_gated(
                                ui,
                                tonex,
                                blk,
                                2,
                                "Erratic dying-battery / unstable-rectifier volume sputter and sag variance (0% = steady, 100% = wild sputter, default 30%). Requires FW v1.4.11+.",
                                tonex.supports_v1411(),
                                "Requires FW v1.4.11+ (update in Firmware tab).",
                                |v| format!("{}%", ((v - 1) as u32 * 100 + 63) / 126),
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        _ => {
                            fx_slider(ui, blk, 0, "Fuzz", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Bias", fb.p[1], fuzz_bias_fmt, out);
                            fx_slider(ui, blk, 2, "Volume", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Input (Guitar Vol)", fb.p[3], pct_fmt, out);
                        }
                    }
                    if sub_m <= 2 {
                        v16_flag_toggle(
                            ui,
                            tonex,
                            pod_midi::tonex::PRESET_V2_FLAG_UNITY_DRIVE,
                            "Unity Output Scale",
                            "Calibrate Drive/Drive2 output to guitar-level apparent unity around 50-60% Level, with +15 dB boost headroom above unity (FW v1.4.12+, #84). Off keeps legacy presets unchanged.",
                            out,
                        );
                    }
                }
                FX_FEEDBACK => {
                    let hold = sub_m & FEEDBACK_HOLD;
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Harmonic:").size(12.0).color(theme::MUTED));
                        model_chips(
                            ui,
                            blk,
                            eff_blk,
                            sub_m,
                            tm::FEEDBACK_HARMONICS.iter().enumerate().map(|(h, &n)| (h as u8 | hold, n)),
                            out,
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Mode:").size(12.0).color(theme::MUTED));
                        model_chips(
                            ui,
                            blk,
                            eff_blk,
                            sub_m,
                            [(sub_m & 3, "Auto (blooms on held notes)"), ((sub_m & 3) | FEEDBACK_HOLD, "Hold (only while held)")]
                                .into_iter(),
                            out,
                        );
                        ui.add_space(6.0);
                        // Held like a footswitch: the pedal sings while the button (or CC 33) is down.
                        let id = egui::Id::new(("feedback-hold", blk));
                        let was = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                        let owner = tonex.trigger_owner();
                        let latch_freeze_owns = !owner.holds();
                        if was && latch_freeze_owns {
                            ui.data_mut(|d| d.remove::<bool>(id));
                            out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(false)));
                        }
                        let active = (!latch_freeze_owns && was)
                            || (tonex.freeze_active && owner == TriggerOwner::FeedbackerHold);
                        let lbl = if active { "FEEDING BACK…" } else { "Hold for Feedback" };
                        let col = if active { Color32::from_rgb(240, 90, 90) } else { theme::TEXT };
                        let btn = ui
                            .add_enabled(
                                !latch_freeze_owns,
                                egui::Button::new(RichText::new(lbl).strong().color(col)).sense(Sense::click_and_drag()),
                            )
                            .on_hover_text(
                                "Forces the feedback in while held, on the note you play; the Freeze trigger \
                                 (a mapped key, a MIDI pedal, the pedal's MIDI mappings) does the same · right-click: Map Key or MIDI pedal",
                            )
                            .on_disabled_hover_text(
                                "Freeze is in Latch mode in this preset - switch Freeze to Momentary (or bypass it) to hold Feedbacker",
                            );
                        if !latch_freeze_owns {
                            let held = btn.is_pointer_button_down_on();
                            if held != was {
                                ui.data_mut(|d| d.insert_temp(id, held));
                                out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(held)));
                            }
                        }
                        midi_menu::attach(&btn, Target::TonexFreezeTrigger, midi, out);
                    });
                    fx_slider(ui, blk, 0, "Level", fb.p[0], feedback_level_fmt, out);
                    fx_slider(ui, blk, 1, "Onset", fb.p[1], feedback_onset_fmt, out);
                    fx_slider(ui, blk, 2, "Sensitivity", fb.p[2], feedback_sens_fmt, out);
                    fx_slider(ui, blk, 3, "Drift", fb.p[3], pct_fmt, out);
                    ui.label(
                        RichText::new(
                            "Pick a note and let it ring: after Onset it swells into amp-style feedback and keeps \
                             singing until you mute the string. Put it before the amp for the real thing.",
                        )
                        .size(11.0)
                        .color(theme::MUTED),
                    );
                }
                FX_DYNEQ => {
                    let v16 = tonex.supports_v16();
                    let stereo_ok = tonex.supports_stereo_expanders();
                    let ext_models = if stereo_ok {
                        &tm::EXT_MODELS[..]
                    } else if v16 {
                        &tm::EXT_MODELS[..7]
                    } else {
                        &tm::EXT_MODELS[..1]
                    };
                    let shown_sub = if stereo_ok || sub_m == pod_midi::tonex::FXEXT_DOUBLER {
                        sub_m.min(7)
                    } else if v16 {
                        sub_m.min(6)
                    } else {
                        0
                    };
                    if sub_m == pod_midi::tonex::FXEXT_DOUBLER && !stereo_ok {
                        rig::note(ui, "The pedal's firmware bypasses this block: update it to v1.4.18 or newer for Attack Doubler.");
                    }
                    if matches!(
                        shown_sub,
                        pod_midi::tonex::FXEXT_AW_GALACTIC | pod_midi::tonex::FXEXT_LOFI_REVERB
                    ) {
                        unified_reverb_picker(ui, tonex, blk, eff_blk, shown_sub, out);
                        if v16 {
                            const OTHER_EXT: [u8; 6] = [
                                pod_midi::tonex::FXEXT_DYNEQ,
                                pod_midi::tonex::FXEXT_AW_CYBERCITY,
                                pod_midi::tonex::FXEXT_LOFI_DELAY,
                                pod_midi::tonex::FXEXT_RESONATOR,
                                pod_midi::tonex::FXEXT_FB_LOOPER,
                                pod_midi::tonex::FXEXT_DOUBLER,
                            ];
                            ui.horizontal_wrapped(|ui| {
                                inline_label(ui, RichText::new("Extended FX:").size(11.5).color(theme::MUTED));
                                model_chips(
                                    ui,
                                    blk,
                                    eff_blk,
                                    shown_sub,
                                    OTHER_EXT
                                        .iter()
                                        .filter_map(|&s| ext_models.get(s as usize).map(|&nm| (s, nm))),
                                    out,
                                );
                            });
                        }
                    } else if shown_sub == pod_midi::tonex::FXEXT_DOUBLER {
                        unified_mod_picker(ui, tonex, blk, eff_blk, shown_sub, out);
                        if v16 {
                            const OTHER_EXT: [u8; 7] = [
                                pod_midi::tonex::FXEXT_DYNEQ,
                                pod_midi::tonex::FXEXT_AW_GALACTIC,
                                pod_midi::tonex::FXEXT_AW_CYBERCITY,
                                pod_midi::tonex::FXEXT_LOFI_DELAY,
                                pod_midi::tonex::FXEXT_LOFI_REVERB,
                                pod_midi::tonex::FXEXT_RESONATOR,
                                pod_midi::tonex::FXEXT_FB_LOOPER,
                            ];
                            ui.horizontal_wrapped(|ui| {
                                inline_label(ui, RichText::new("Extended FX:").size(11.5).color(theme::MUTED));
                                model_chips(
                                    ui,
                                    blk,
                                    eff_blk,
                                    shown_sub,
                                    OTHER_EXT
                                        .iter()
                                        .filter_map(|&s| ext_models.get(s as usize).map(|&nm| (s, nm))),
                                    out,
                                );
                            });
                        }
                    } else {
                        model_picker(ui, blk, eff_blk, "Effect:", shown_sub, ext_models, out);
                    }
                    match shown_sub {
                        pod_midi::tonex::FXEXT_AW_GALACTIC => {
                            fx_slider(ui, blk, 0, "Replace / Decay", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Brightness", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Detune", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_slider(ui, tonex, blk, 0, "Galactic tank size (double-click for the default)", pct_fmt, out);
                            v16_flag_toggle(
                                ui,
                                tonex,
                                pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                                "Log Mix Taper",
                                "Use logarithmic wet/dry mix taper (#95)",
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_AW_CYBERCITY => {
                            fx_slider(ui, blk, 0, "Regen / Decay", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Tone / Distance", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Atmosphere", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "kCyberCity / kRockstar voicing",
                                &[(0, "kCyberCity Neon"), (1, "kRockstar Hall")],
                                out,
                            );
                            v16_flag_toggle(
                                ui,
                                tonex,
                                pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                                "Log Mix Taper",
                                "Use logarithmic wet/dry mix taper (#95)",
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_LOFI_DELAY => {
                            tempo_sync_row(ui, blk, sync, bpm, Some(1500.0), (!on_pedal).then_some(tempo::TEMPO_FW), sixteenth, out);
                            fx_slider(ui, blk, 0, "Time", fb.p[0], |v| {
                                let ms = tempo::lofi_delay_ms(v);
                                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
                            }, out);
                            fx_slider(ui, blk, 1, "Feedback", fb.p[1], |v| format!("{}%", (v as u32 * 95) / 127), out);
                            fx_slider(ui, blk, 2, "Glitch / Mode", fb.p[2], |v| {
                                if v <= 42 { "Crush".into() } else if v <= 84 { "Pitch".into() } else { "Stutter".into() }
                            }, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_slider(ui, tonex, blk, 0, "Glitch pitch shift interval (-12..+12 st, 64 = 0)", |v| {
                                let st = ((v as i32 - 64) as f32 * (12.0 / 63.0)).round() as i32;
                                format!("{st:+} st")
                            }, out);
                            v16_ext_p_slider(ui, tonex, blk, 1, "Tape flutter and bit degradation (0..100%)", pct_fmt, out);
                            v16_flag_toggle(
                                ui,
                                tonex,
                                pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                                "Log Mix Taper",
                                "Use logarithmic wet/dry mix taper (#95)",
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_LOFI_REVERB => {
                            fx_slider(ui, blk, 0, "Decay", fb.p[0], |v| format!("{:.2} s", 0.4 + v as f32 * (9.6 / 127.0)), out);
                            fx_slider(ui, blk, 1, "Warp / Flutter", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Crush / Grit", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_slider(ui, tonex, blk, 0, "Reverb pre-delay (0..120 ms)", |v| {
                                format!("{} ms", (v as u32 * 120) / 127)
                            }, out);
                            v16_flag_toggle(
                                ui,
                                tonex,
                                pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                                "Log Mix Taper",
                                "Use logarithmic wet/dry mix taper (#95)",
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_RESONATOR => {
                            fx_slider(ui, blk, 0, "Decay", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Root Note", fb.p[1], |v| {
                                const NOTES: [&str; 24] = [
                                    "C2", "C#2", "D2", "D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2",
                                    "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3",
                                ];
                                NOTES[((v as usize * 23 + 63) / 127).min(23)].into()
                            }, out);
                            fx_slider(ui, blk, 2, "Damping", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Resonator harmonic chord voicing",
                                &[(0, "5ths"), (1, "Major"), (2, "Minor"), (3, "Sus4"), (4, "Octaves"), (5, "Whole-Tone")],
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_FB_LOOPER => {
                            fx_slider(ui, blk, 0, "Feedback", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Loop Time", fb.p[1], |v| {
                                let ms = 2.0 * 2.0_f32.powf(v as f32 * (7.965784 / 127.0));
                                format!("{ms:.0} ms")
                            }, out);
                            fx_slider(ui, blk, 2, "Filter / Drive", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Mix", fb.p[3], pct_fmt, out);
                            v16_ext_p_chips(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Feedback loop polarity and voicing",
                                &[(0, "Warm Tape FB"), (1, "Inverted Hollow"), (2, "Resonant Chaos")],
                                out,
                            );
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        pod_midi::tonex::FXEXT_DOUBLER => {
                            fx_slider(ui, blk, 0, "Spread", fb.p[0], |v| {
                                format!("{:.2} ms", pod_midi::tonex::doubler_spread_ms(v))
                            }, out);
                            fx_slider(ui, blk, 1, "Doubled Lvl", fb.p[1], |v| {
                                format!("{:+.1} dB", pod_midi::tonex::doubler_level_db(v))
                            }, out);
                            fx_slider(ui, blk, 2, "Detector", fb.p[2], |v| {
                                if v < 64 { "Clean In".into() } else { "Block In".into() }
                            }, out);
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                        _ => {
                            let db12_fmt = |v: u8| {
                                let d = if v == 64 {
                                    0.0
                                } else if v < 64 {
                                    (v as i32 - 64) as f32 * (12.0 / 64.0)
                                } else {
                                    (v as i32 - 64) as f32 * (12.0 / 63.0)
                                };
                                if d.abs() < 0.05 { "0.0 dB".into() } else { format!("{d:+.1} dB") }
                            };
                            fx_slider(ui, blk, 0, "Amount", fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Level", fb.p[1], db12_fmt, out);
                            fx_slider(ui, blk, 2, "Threshold", fb.p[2], db12_fmt, out);
                            super::dyneq_editor::show(ui, tonex, blk, out);
                        }
                    }
                }
                FX_NAM1 | FX_NAM2 => {
                    let is_n1 = blk == FX_NAM1;
                    // Categorized Amp Engine Selector: NAM A2-Lite Capture OR 16 Built-in Tube/Bass Amps!
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Engine / Amp Model:").size(12.0).color(theme::MUTED));
                        let mut cur_m = fb.model;
                        let prev_m = cur_m;
                        // Captures starred in the TONE3000 window, listed under Neural Capture.
                        let starred = openrig_tone3000::starred(ui.ctx());
                        let shown = tonex.nam_in(tonex.selected_slot as usize, if is_n1 { 0 } else { 1 });
                        let cur_capture = shown.path.as_deref();
                        let mut picked_star: Option<openrig_tone3000::Local> = None;
                        // The block plays a starred capture: that line is the ticked one, not
                        // the generic "NAM Capture" one too.
                        let star_on = prev_m == 0
                            && starred.iter().any(|l| l.kind == openrig_tone3000::FileKind::Nam && cur_capture.is_some_and(|c| std::path::Path::new(c) == l.path));
                        let amp_combo = egui::ComboBox::from_id_salt(("tonex_amp_model", blk))
                            .selected_text(amp_full_name(cur_m))
                            .fit_width(ui, 340.0)
                            .show_ui(ui, |ui| {
                                let mut last_cat = "";
                                for &&tm::ListedModel { model: id, name: full, group: cat, .. } in &tm::menu_order(&tm::AMP_MODELS) {
                                    if cat != last_cat {
                                        if !last_cat.is_empty() {
                                            ui.separator();
                                        }
                                        let hdr_col = if cat.starts_with("BASS") {
                                            Color32::from_rgb(75, 200, 225)
                                        } else {
                                            theme::MUTED
                                        };
                                        ui.label(RichText::new(cat).size(10.5).strong().color(hdr_col));
                                        last_cat = cat;
                                    }
                                    let on = cur_m == id && !(id == 0 && star_on);
                                    if ui.selectable_label(on, type_label(ui.ctx(), blk, id, full, id == prev_m && !(id == 0 && star_on))).clicked() {
                                        cur_m = id;
                                    }
                                    if id == 0 {
                                        starred_capture_items(ui, &starred, prev_m == 0, cur_capture, &mut picked_star);
                                    }
                                }
                            });
                        if let Some(l) = picked_star {
                            if prev_m != 0 {
                                out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model: 0 }));
                            }
                            let into = openrig_tone3000::Placement { slot: slot as usize, unit: u8::from(!is_n1) };
                            out.push(Intent::Tonex(crate::tone3000::load_intent(&openrig_tone3000::Loaded::from_local(&l, into))));
                        }
                        if unsaved::type_unsaved(ui.ctx(), blk, prev_m) {
                            amp_combo.response.on_hover_text(TYPE_UNSAVED_HOVER);
                        }
                        if cur_m != prev_m {
                            out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model: cur_m }));
                        }
                        // Helpful 1-click Cab reminder when switching to a modeled amp head with Cab bypassed!
                        if fb.model >= 1 && !tonex.fx[FX_CAB1].enabled && !tonex.fx[FX_CAB2].enabled {
                            if ui
                                .small_button("+ Enable Cab & Mics")
                                .on_hover_text("Built-in amp models are amp heads (no baked speaker) — click to turn ON Cabinet & Mics 1!")
                                .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::SetFxEnable { block: FX_CAB1, enabled: true }));
                            }
                        }
                    });
                    ui.add_space(4.0);

                    if fb.model == 0 {
                        // Mode 0: NAM A2-Lite Neural Capture
                        let unit = if is_n1 { 0usize } else { 1usize };
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Load .nam / .namb…").clicked() {
                                out.push(Intent::Tonex(TonexIntent::PickCaptureFile { slot, nam_unit: unit as u8 }));
                            }
                            recent_asset_menu(ui, ("recent_nam", blk), &tonex.nam_history.recent, |path| {
                                out.push(Intent::Tonex(TonexIntent::UploadCaptureFile { slot, nam_unit: unit as u8, path }));
                            });
                            if ui.button("TONE3000 (A2)…").clicked() {
                                out.push(Intent::Tonex(TonexIntent::BrowseTone3000 { slot, nam_unit: unit as u8 }));
                            }
                            if !is_n1 && (tonex.nam2_ready || tonex.nam_in(slot as usize, 1).path.is_some()) {
                                if ui.button("Unload").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::ClearNam2(slot)));
                                }
                            }
                        });
                        ui.add_space(4.0);
                        let (lufs, in_dbu, out_dbu) = tonex.nam_unit_meta(unit);
                        let cal = tonex.nam_cal.units[unit];
                        let shown = tonex.nam_in(tonex.selected_slot as usize, unit as u8);
                        if is_n1 {
                            show_nam_capture_banner(
                                ui,
                                shown.path.as_deref(),
                                &shown.name,
                                &shown.meta_note,
                                tonex.is_connected() && tonex.nam1_ready,
                                true,
                            );
                            show_nam_cal_controls(ui, unit, cal, tonex.level_ref(), lufs, in_dbu, out_dbu, out);
                            cc_slider_fmt(ui, "Input Gain", CC_GAIN, fb.p[0], nam_input_db_fmt, midi, out);
                            fx_slider(ui, blk, 1, "Output Level", fb.p[1], nam_output_db_fmt, out);
                            fx_slider(ui, blk, 2, "Wet / Dry Mix", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Align Delay", fb.p[3], nam_align_ms_fmt, out);
                        } else {
                            show_nam_capture_banner(
                                ui,
                                shown.path.as_deref(),
                                &shown.name,
                                &shown.meta_note,
                                tonex.nam2_ready,
                                false,
                            );
                            show_nam_cal_controls(ui, unit, cal, tonex.level_ref(), lufs, in_dbu, out_dbu, out);
                            fx_slider(ui, blk, 0, "Input Gain",    fb.p[0], nam_input_db_fmt, out);
                            fx_slider(ui, blk, 1, "Output Level",  fb.p[1], nam_output_db_fmt, out);
                            fx_slider(ui, blk, 2, "Wet / Dry Mix", fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Align Delay",   fb.p[3], nam_align_ms_fmt, out);
                        }
                    } else {
                        // Modes 1..16: Built-In 2x-Oversampled Tube/Bass Amp Model (~5% CPU!)
                        if is_n1 {
                            cc_slider(ui, "Preamp Gain", CC_GAIN, fb.p[0], midi, out);
                        } else {
                            fx_slider(ui, blk, 0, "Preamp Gain", fb.p[0], pct_fmt, out);
                        }
                        fx_slider(ui, blk, 1, "Master / Tube Sag", fb.p[1], pct_fmt, out);
                        fx_slider(ui, blk, 2, "Presence / Voice",  fb.p[2], |v| {
                            let c = (v as i32) - 64;
                            if c.abs() <= 2 { "Stock".into() } else if c < 0 { format!("Warm {c}") } else { format!("Bright +{c}") }
                        }, out);
                        fx_slider(ui, blk, 3, "Amp Level",         fb.p[3], centered_12db_fmt, out);
                    }
                    // #56 clarity hint: Bass/Mid/Treble live in the modular EQ block (clickable jump).
                    if is_n1 {
                        if let Some(eq_blk) = tonex
                            .chain_order
                            .iter()
                            .map(|&b| b as usize)
                            .find(|&b| b < tonex.fx.len() && fx_effective_block(b, tonex.fx[b].model) == FX_EQ)
                        {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(
                                    RichText::new("Tone (Bass / Mid / Treble):")
                                        .size(11.5)
                                        .color(theme::MUTED),
                                );
                                let eq_label = if tonex.fx[eq_blk].enabled {
                                    "EQ block ->"
                                } else {
                                    "EQ block (off) ->"
                                };
                                if openrig_core::widgets::action_link(
                                    ui,
                                    RichText::new(eq_label).size(11.5),
                                    block_meta(FX_EQ).2,
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Jump to the EQ block to shape Bass, Mid, Treble, and tone (modular pre/post placement)")
                                .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Block(eq_blk))));
                                }
                            });
                        }
                    }
                }
                FX_CAB1 | FX_CAB2 => {
                    let is_c1 = blk == FX_CAB1;
                    let unit = if is_c1 { 0usize } else { 1usize };
                    let ir_name = &tonex.live_cab_ir_name[unit];
                    let ir_path = &tonex.live_cab_ir[unit];
                    let ir_ready = if is_c1 { tonex.cab1_ir_ready } else { tonex.cab2_ir_ready };
                    let custom_lbl = if !ir_name.is_empty() {
                        format!("Custom .wav IR: {ir_name}")
                    } else if ir_ready {
                        "Custom .wav IR (Loaded)".into()
                    } else {
                        "Custom .wav IR (Load above)".into()
                    };

                    // Categorized 16-Cabinet + Custom IR Picker
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Speaker Cabinet:").size(12.0).color(theme::MUTED));
                        let mut cur_m = fb.model;
                        let prev_m = cur_m;
                        let sel_txt = if cur_m == 0 { custom_lbl.as_str() } else { cab_full_name(cur_m) };
                        let cab_combo = egui::ComboBox::from_id_salt(("tonex_cab_model", blk))
                            .selected_text(sel_txt)
                            .fit_width(ui, 360.0)
                            .show_ui(ui, |ui| {
                                let mut last_cat = "";
                                for &&tm::ListedModel { model: id, name: full, group: cat, .. } in &tm::menu_order(&tm::CAB_MODELS) {
                                    if cat != last_cat {
                                        if !last_cat.is_empty() {
                                            ui.separator();
                                        }
                                        let hdr_col = if cat.starts_with("BASS") {
                                            Color32::from_rgb(75, 200, 225)
                                        } else {
                                            theme::MUTED
                                        };
                                        ui.label(RichText::new(cat).size(10.5).strong().color(hdr_col));
                                        last_cat = cat;
                                    }
                                    let lbl = if id == 0 { custom_lbl.as_str() } else { full };
                                    ui.selectable_value(&mut cur_m, id, type_label(ui.ctx(), blk, id, lbl, id == prev_m));
                                }
                            });
                        type_mapping_menu(ui, &cab_combo.response, blk, prev_m, out);
                        if cur_m != prev_m {
                            out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model: cur_m }));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let has_ir = if unit == 0 {
                            tonex.cab1_ir_ready
                                || tonex.live_cab_ir[0].is_some()
                                || tonex.live_cab1_ac200_slot.is_some()
                        } else {
                            tonex.cab2_ir_ready || tonex.live_cab_ir[1].is_some()
                        };
                        if ui.button("Load .wav IR…").clicked() {
                            out.push(Intent::Tonex(TonexIntent::PickIrFile { slot, cab_unit: unit as u8 }));
                        }
                        starred_ir_menu(ui, ("starred_ir", blk), |path| {
                            out.push(Intent::Tonex(TonexIntent::LoadIrFile { slot, cab_unit: unit as u8, path }));
                        });
                        recent_asset_menu(ui, ("recent_ir", blk), &tonex.ir_history.recent, |path| {
                            out.push(Intent::Tonex(TonexIntent::LoadIrFile { slot, cab_unit: unit as u8, path }));
                        });
                        if has_ir && ui.button("Clear IR").clicked() {
                            out.push(Intent::Tonex(TonexIntent::ClearIr { slot, cab_unit: unit as u8 }));
                        }
                        if let Some(ac_slot) = tonex.cab1_ac200_slot(slot) {
                            let note = if unit == 0 {
                                format!("200 ms Acoustic IR (Slot {}) · Cab 2 off", ac_slot + 1)
                            } else {
                                format!("Off: Cab 1 plays 200 ms Acoustic IR (Slot {})", ac_slot + 1)
                            };
                            ui.label(RichText::new(note).size(11.0).color(theme::CYAN)).on_hover_text(
                                "A 200 ms (9600-sample) Acoustic IR runs on Cab 1 and uses Cab 2's head memory. Load a 1024-sample IR or a built-in cab in Cab 1 to use Cab 2 again.",
                            );
                        } else if tonex.cab1_long(slot) {
                            let note = if unit == 0 { "2048-sample IR · Cab 2 off" } else { "Off: Cab 1 plays a 2048-sample IR" };
                            ui.label(RichText::new(note).size(11.0).color(theme::CYAN)).on_hover_text(
                                "A long IR runs on Cab 1 and uses Cab 2's memory. Load a 1024-sample IR or a built-in cab in Cab 1 to use Cab 2 again.",
                            );
                        }
                    });
                    if unit == 0 {
                        let ac_supported = tonex.pedal_fw().ac200_ir();
                        ui.add_space(4.0);
                        egui::Frame::group(ui.style())
                            .fill(theme::PANEL)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("200 ms Acoustic IR Slots (1-6)")
                                            .size(11.5)
                                            .strong()
                                            .color(theme::CYAN),
                                    );
                                    ui.label(
                                        RichText::new("9600 samples @ 48 kHz · stored in pedal flash")
                                            .size(10.5)
                                            .color(theme::MUTED),
                                    );
                                });
                                ui.add_space(4.0);
                                let active_ac = tonex.cab1_ac200_slot(slot);
                                let avail_w = ui.available_width();
                                let cols = if avail_w < 380.0 {
                                    1
                                } else if avail_w < 560.0 {
                                    2
                                } else {
                                    3
                                };
                                let max_chars = if cols == 1 { 18 } else { 13 };
                                ui.add_enabled_ui(ac_supported, |ui| {
                                    egui::Grid::new(("ac200_slots_grid", slot, cols))
                                        .num_columns(cols)
                                        .spacing(vec2(6.0, 4.0))
                                        .show(ui, |ui| {
                                            for i in 0..pod_midi::tonex::CAB_AC200_SLOTS {
                                                let ac_u8 = i as u8;
                                                let selected = active_ac == Some(ac_u8);
                                                let nm = tonex.ac200_slots[i].as_deref();
                                                let lbl = match nm {
                                                    Some(n) => {
                                                        let short: String = n.chars().take(max_chars).collect();
                                                        if n.chars().count() > max_chars {
                                                            format!("{}: {short}…", i + 1)
                                                        } else {
                                                            format!("{}: {n}", i + 1)
                                                        }
                                                    }
                                                    None => format!("{}: Empty", i + 1),
                                                };
                                                let hover = match nm {
                                                    Some(n) => format!(
                                                        "{n}\nClick to use this 200 ms Acoustic IR on Cab 1 (turns Cab 2 off)"
                                                    ),
                                                    None => "Empty slot - click Load to upload a 200 ms .wav IR into this hardware slot".to_string(),
                                                };
                                                ui.horizontal(|ui| {
                                                    let chip = openrig_core::widgets::choice_chip(
                                                        ui,
                                                        selected,
                                                        &lbl,
                                                        theme::CYAN,
                                                    )
                                                    .on_hover_text(hover);
                                                    if chip.clicked() && !selected && nm.is_some() {
                                                        out.push(Intent::Tonex(TonexIntent::AssignAc200Ir {
                                                            slot,
                                                            ac_slot: Some(ac_u8),
                                                        }));
                                                    }
                                                    if ui
                                                        .small_button("Load…")
                                                        .on_hover_text("Load a .wav IR at full 200 ms (9600 samples) into this slot and assign to Cab 1")
                                                        .clicked()
                                                    {
                                                        out.push(Intent::Tonex(TonexIntent::PickAc200IrFile {
                                                            ac_slot: ac_u8,
                                                            assign_to_slot: Some(slot),
                                                        }));
                                                    }
                                                    if nm.is_some()
                                                        && ui
                                                            .small_button("×")
                                                            .on_hover_text("Clear this 200 ms Acoustic IR slot from pedal flash")
                                                            .clicked()
                                                    {
                                                        out.push(Intent::Tonex(TonexIntent::ClearAc200IrSlot {
                                                            ac_slot: ac_u8,
                                                        }));
                                                    }
                                                });
                                                if (i + 1) % cols == 0 {
                                                    ui.end_row();
                                                }
                                            }
                                        });
                                });
                                if !ac_supported {
                                    ui.label(
                                        RichText::new("Needs pedal firmware v1.4.37 for 200 ms Acoustic IR slots.")
                                            .size(10.5)
                                            .color(theme::WARN),
                                    );
                                }
                            });
                    }
                    if fb.model == 0 {
                        if let Some(p) = ir_path {
                            let smp_lbl = if is_c1 && tonex.cab1_long(slot) {
                                "2048 samples · 42.7 ms @ 48 kHz"
                            } else {
                                "1024 samples · 21.3 ms @ 48 kHz"
                            };
                            ui.label(RichText::new(format!("IR File: {p} ({smp_lbl})")).size(10.5).color(theme::MUTED));
                        }
                        if is_c1 {
                            let mut mic_cfg = tonex.cab_mics[0];
                            let prev_mic = mic_cfg;
                            if tonex.cab1_long(slot) {
                                let msg = if tonex.cab1_ac200_slot(slot).is_some() {
                                    "Dual 1024-sample IR Mix is unavailable while a 200 ms Acoustic IR is loaded."
                                } else {
                                    "Dual 1024-sample IR Mix is unavailable while a 2048-sample long IR is loaded."
                                };
                                ui.label(RichText::new(msg).size(10.5).color(theme::MUTED));
                            } else {
                                ui.add_space(4.0);
                                let mut dual_on = mic_cfg.dual_ir_mix();
                                if ui
                                    .checkbox(
                                        &mut dual_on,
                                        RichText::new("Dual Custom IR Mix (blend IR 1 + IR 2 inside Cab 1)")
                                            .size(11.5)
                                            .strong(),
                                    )
                                    .on_hover_text("Blends this slot's Cab 1 IR and Cab 2 IR into a single 1024-sample convolution with zero extra CPU")
                                    .changed()
                                {
                                    mic_cfg.set_dual_ir_mix(dual_on);
                                }
                                if mic_cfg.dual_ir_mix() {
                                    egui::Frame::group(ui.style())
                                        .fill(theme::PANEL)
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                let ir2_nm = if !tonex.live_cab_ir_name[1].is_empty() {
                                                    tonex.live_cab_ir_name[1].as_str()
                                                } else if tonex.cab2_ir_ready {
                                                    "Loaded on pedal"
                                                } else {
                                                    "None loaded"
                                                };
                                                ui.label(RichText::new("IR 2:").size(11.5).strong().color(theme::CYAN));
                                                ui.label(RichText::new(ir2_nm).size(11.5).color(theme::TEXT));
                                                if ui.small_button("Load IR 2 .wav…").clicked() {
                                                    out.push(Intent::Tonex(TonexIntent::PickIrFile { slot, cab_unit: 1 }));
                                                }
                                                recent_asset_menu(ui, ("recent_ir_dual2", slot), &tonex.ir_history.recent, |path| {
                                                    out.push(Intent::Tonex(TonexIntent::LoadIrFile { slot, cab_unit: 1, path }));
                                                });
                                                if (tonex.cab2_ir_ready || tonex.live_cab_ir[1].is_some())
                                                    && ui.small_button("Clear IR 2").clicked()
                                                {
                                                    out.push(Intent::Tonex(TonexIntent::ClearIr { slot, cab_unit: 1 }));
                                                }
                                            });
                                            ui.add_space(4.0);
                                            adaptive::row(ui, |ui| {
                                                left_label(ui, 118.0, RichText::new("IR 1 ↔ IR 2 Blend").size(11.5));
                                                let mut blend = mic_cfg.mic_blend;
                                                let mut r = ui.add(rig::primary_slider(ui, &mut blend, 0..=127).show_value(false));
                                                rig::reset_on_double_click(ui, &mut r, &mut blend, 64);
                                                apply_wheel_u8(ui, &mut r, &mut blend, 0..=127, 1);
                                                mic_cfg.mic_blend = blend;
                                                let pct2 = if blend == 64 { 50 } else { (blend as u32 * 100 + 63) / 127 };
                                                let pct1 = 100 - pct2;
                                                ui.label(
                                                    RichText::new(format!("{pct1}% / {pct2}%"))
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(theme::MUTED),
                                                );
                                            });
                                            ui.horizontal_wrapped(|ui| {
                                                let mut ph = mic_cfg.mic2_phase != 0;
                                                if ui.checkbox(&mut ph, RichText::new("IR 2 Phase 180°").size(11.5)).changed() {
                                                    mic_cfg.mic2_phase = u8::from(ph);
                                                }
                                                let mut m1 = (mic_cfg.flags & 0x01) != 0;
                                                if ui.checkbox(&mut m1, RichText::new("Mute IR 1").size(11.5)).changed() {
                                                    if m1 { mic_cfg.flags |= 0x01; } else { mic_cfg.flags &= !0x01; }
                                                }
                                                let mut m2 = (mic_cfg.flags & 0x02) != 0;
                                                if ui.checkbox(&mut m2, RichText::new("Mute IR 2").size(11.5)).changed() {
                                                    if m2 { mic_cfg.flags |= 0x02; } else { mic_cfg.flags &= !0x02; }
                                                }
                                            });
                                        });
                                }
                            }
                            if mic_cfg != prev_mic {
                                out.push(Intent::Tonex(TonexIntent::SetCabMic { unit: 0, cfg: mic_cfg }));
                            }
                        }
                    } else {
                        // Built-in Cabinet: Interactive Studio Dual-Mic Positioning Visualizer!
                        ui.add_space(6.0);
                        show_cab_dual_mic_studio(ui, unit, tonex.cab_mics[unit], out);
                    }

                    ui.add_space(6.0);
                    fx_slider(ui, blk, 0, "Low Cut (HPF)", fb.p[0], |v| {
                        if v <= 1 { "Off".into() } else { format!("{:.0} Hz", 20.0 * 15.0_f32.powf(v as f32 / 127.0)) }
                    }, out);
                    fx_slider(ui, blk, 1, "High Cut (LPF)", fb.p[1], |v| {
                        if v >= 126 { "Off".into() } else { format!("{:.1} kHz", 2.0 * 9.0_f32.powf(v as f32 / 127.0)) }
                    }, out);
                    {
                        let mut mic_cfg = tonex.cab_mics[unit];
                        let prev_flags = mic_cfg.flags;
                        adaptive::row(ui, |ui| {
                            left_label(ui, 128.0, RichText::new("Cut Slopes").size(11.5).color(theme::MUTED));
                            ui.label(RichText::new("Low:").size(11.0).color(theme::MUTED));
                            let lo_s = CutSlope::from_bits(mic_cfg.lo_slope());
                            egui::ComboBox::from_id_salt(("cab_lo_slope", blk))
                                .selected_text(lo_s.short_label())
                                .fit_width(ui, 64.0)
                                .show_ui(ui, |ui| {
                                    for s in CutSlope::ALL {
                                        if ui.selectable_label(lo_s == s, s.label()).clicked() {
                                            mic_cfg.set_lo_slope(s.to_bits());
                                        }
                                    }
                                });
                            ui.add_space(8.0);
                            ui.label(RichText::new("High:").size(11.0).color(theme::MUTED));
                            let hi_s = CutSlope::from_bits(mic_cfg.hi_slope());
                            egui::ComboBox::from_id_salt(("cab_hi_slope", blk))
                                .selected_text(hi_s.short_label())
                                .fit_width(ui, 64.0)
                                .show_ui(ui, |ui| {
                                    for s in CutSlope::ALL {
                                        if ui.selectable_label(hi_s == s, s.label()).clicked() {
                                            mic_cfg.set_hi_slope(s.to_bits());
                                        }
                                    }
                                });
                        });
                        if mic_cfg.flags != prev_flags {
                            out.push(Intent::Tonex(TonexIntent::SetCabMic { unit, cfg: mic_cfg }));
                        }
                    }
                    fx_slider(ui, blk, 2, "Cab Level", fb.p[2], centered_12db_fmt, out);
                    fx_slider(ui, blk, 3, "Align Delay", fb.p[3], |v| {
                        if v == 0 { "0.0 ms".into() } else { format!("{:.2} ms", v as f32 * (5.0 / 127.0)) }
                    }, out);
                }
                FX_EQ => {
                    model_picker_grouped(ui, blk, eff_blk, "Voicing:", sub_m, &tm::EQ_VOICING_GROUPS, out);
                    match sub_m {
                        4..=7 => {
                            const EQ_FLAG_PARAM5: u8 = 0x04;
                            let multiband_eq_blocks = (0..pod_midi::tonex::FX_NUM_BLOCKS)
                                .filter(|&b| pod_midi::tonex::fx_is_multiband_eq(&tonex.fx, b))
                                .count();
                            if multiband_eq_blocks > 1 && !tonex.eq_per_block() {
                                ui.label(
                                    RichText::new(
                                        "This firmware plays one EQ setting on every Multiband EQ block. Update to v1.3.77 to give each block its own.",
                                    )
                                    .size(11.0)
                                    .color(theme::WARN),
                                );
                            }
                            let blk_cut = tonex.eq_cut_for_block(blk);
                            let block_eq = tonex.eq_ext.for_block(blk);
                            let mut eq_cfg = block_eq;
                            eq_cfg.low_cut_cc = blk_cut.lo_cc;
                            eq_cfg.high_cut_cc = blk_cut.hi_cc;
                            eq_cfg.low_cut_slope = blk_cut.lo_slope;
                            eq_cfg.high_cut_slope = blk_cut.hi_slope;
                            if sub_m == 6 {
                                adaptive::row(ui, |ui| {
                                    inline_label(ui, RichText::new("Bands:").size(11.5).color(theme::MUTED));
                                    let mut is5 = (eq_cfg.flags & EQ_FLAG_PARAM5) != 0;
                                    let prev5 = is5;
                                    chip_value(ui, &mut is5, true, "5-Band Parametric", theme::CYAN);
                                    chip_value(ui, &mut is5, false, "10-Band Parametric", theme::CYAN);
                                    if is5 != prev5 {
                                        if is5 {
                                            eq_cfg.flags |= EQ_FLAG_PARAM5;
                                        } else {
                                            eq_cfg.flags &= !EQ_FLAG_PARAM5;
                                        }
                                        let mut out_eq = block_eq;
                                        out_eq.flags = eq_cfg.flags;
                                        out.push(Intent::Tonex(TonexIntent::SetEqExt { block: blk, cfg: out_eq }));
                                    }
                                });
                            }
                            let eq_mode = match sub_m {
                                4 => EqPanelMode::Parametric3,
                                5 => EqPanelMode::Graphic10,
                                7 => EqPanelMode::Graphic5Mesa,
                                _ if (eq_cfg.flags & EQ_FLAG_PARAM5) != 0 => EqPanelMode::Parametric5,
                                _ => EqPanelMode::Parametric10,
                            };
                            ui.add_space(4.0);
                            let live = tonex.pedal_fw().spectrum().then(|| tonex.spectrum_feed(blk as u8));
                            if live.is_some() {
                                if eq_spectrum::show(ui.ctx()) != SpectrumShow::Off {
                                    tonex.want_spectrum(blk as u8);
                                } else {
                                    tonex.clear_spectrum_want();
                                }
                            }
                            let mut level_menu = |ui: &mut egui::Ui, r: &egui::Response, part| extra_rows::eq_level_menu(ui, blk, r, part, out);
                            let app = EqPanelApp { live, level_menu: Some(&mut level_menu), ..Default::default() };
                            if show_multiband_eq_panel_with(ui, ("tonex_eq_ext", blk), eq_mode, &mut eq_cfg, color, app) {
                                let lo_cc = eq_cfg.low_cut_cc;
                                let hi_cc = eq_cfg.high_cut_cc;
                                let lo_sl = eq_cfg.low_cut_slope;
                                let hi_sl = eq_cfg.high_cut_slope;
                                if blk == FX_EQ {
                                    if lo_sl != tonex.fx_tone.eq_lo_slope() || hi_sl != tonex.fx_tone.eq_hi_slope() {
                                        let mut next_tone = tonex.fx_tone;
                                        next_tone.set_eq_lo_slope(lo_sl);
                                        next_tone.set_eq_hi_slope(hi_sl);
                                        out.push(Intent::Tonex(TonexIntent::SetFxTone(next_tone)));
                                    }
                                    eq_cfg.low_cut_slope = 0;
                                    eq_cfg.high_cut_slope = 0;
                                    if eq_cfg != block_eq {
                                        out.push(Intent::Tonex(TonexIntent::SetEqExt { block: blk, cfg: eq_cfg }));
                                    }
                                } else {
                                    if lo_cc != blk_cut.lo_cc || hi_cc != blk_cut.hi_cc || lo_sl != blk_cut.lo_slope || hi_sl != blk_cut.hi_slope {
                                        out.push(Intent::Tonex(TonexIntent::SetEqBlockCut { blk, lo_cc, hi_cc, lo_slope: lo_sl, hi_slope: hi_sl }));
                                    }
                                    eq_cfg.low_cut_cc = block_eq.low_cut_cc;
                                    eq_cfg.high_cut_cc = block_eq.high_cut_cc;
                                    eq_cfg.low_cut_slope = 0;
                                    eq_cfg.high_cut_slope = 0;
                                    if eq_cfg != block_eq {
                                        out.push(Intent::Tonex(TonexIntent::SetEqExt { block: blk, cfg: eq_cfg }));
                                    }
                                }
                            }
                        }
                        _ => {
                            if blk == FX_EQ {
                                cc_slider(ui, "Bass",   CC_BASS,   fb.p[0], midi, out);
                                cc_slider(ui, "Mid",    CC_MID,    fb.p[1], midi, out);
                                cc_slider(ui, "Treble", CC_TREBLE, fb.p[2], midi, out);
                            } else {
                                fx_slider(ui, blk, 0, "Bass",   fb.p[0], pct_fmt, out);
                                fx_slider(ui, blk, 1, "Mid",    fb.p[1], pct_fmt, out);
                                fx_slider(ui, blk, 2, "Treble", fb.p[2], pct_fmt, out);
                            }
                            fx_slider(ui, blk, 3, "Presence", fb.p[3], pct_fmt, out);
                            // Per-EQ-instance Low Cut / High Cut + slopes (FW v1.3.62+).
                            let blk_cut = tonex.eq_cut_for_block(blk);
                            let block_eq = tonex.eq_ext.for_block(blk);
                            let mut eq_cfg = block_eq;
                            eq_cfg.low_cut_cc = blk_cut.lo_cc;
                            eq_cfg.high_cut_cc = blk_cut.hi_cc;
                            eq_cfg.low_cut_slope = blk_cut.lo_slope;
                            eq_cfg.high_cut_slope = blk_cut.hi_slope;
                            if cut_sliders(ui, &mut eq_cfg) {
                                let lo_cc = eq_cfg.low_cut_cc;
                                let hi_cc = eq_cfg.high_cut_cc;
                                let lo_sl = eq_cfg.low_cut_slope;
                                let hi_sl = eq_cfg.high_cut_slope;
                                if blk == FX_EQ {
                                    if lo_sl != tonex.fx_tone.eq_lo_slope() || hi_sl != tonex.fx_tone.eq_hi_slope() {
                                        let mut next_tone = tonex.fx_tone;
                                        next_tone.set_eq_lo_slope(lo_sl);
                                        next_tone.set_eq_hi_slope(hi_sl);
                                        out.push(Intent::Tonex(TonexIntent::SetFxTone(next_tone)));
                                    }
                                    eq_cfg.low_cut_slope = 0;
                                    eq_cfg.high_cut_slope = 0;
                                    if eq_cfg != block_eq {
                                        out.push(Intent::Tonex(TonexIntent::SetEqExt { block: blk, cfg: eq_cfg }));
                                    }
                                } else {
                                    out.push(Intent::Tonex(TonexIntent::SetEqBlockCut { blk, lo_cc, hi_cc, lo_slope: lo_sl, hi_slope: hi_sl }));
                                }
                            }
                            v16_out_vol_row(ui, tonex, blk, out);
                        }
                    }
                }
                FX_MOD => {
                    let stereo_ok = tonex.supports_stereo_expanders();
                    let shown_sub = sub_m.min(7);
                    unified_mod_picker(ui, tonex, blk, eff_blk, shown_sub, out);
                    if shown_sub >= pod_midi::tonex::FXMOD_MODERN_STEREO && !stereo_ok {
                        rig::note(ui, "The pedal's firmware plays this as Stereo Chorus: update it to v1.4.18 or newer for Stereo Wideners.");
                    }
                    match shown_sub {
                        pod_midi::tonex::FXMOD_MODERN_STEREO => {
                            fx_slider(ui, blk, 0, "Width", fb.p[0], |v| {
                                let ms = pod_midi::tonex::stereo_delay_ms(true, v);
                                if ms < 10.0 { format!("{ms:.2} ms") } else { format!("{ms:.1} ms") }
                            }, out);
                            fx_slider(ui, blk, 1, "Depth", fb.p[1], |v| format!("{:.0}%", pod_midi::tonex::stereo_unit_cc(v) * 100.0), out);
                            fx_slider(ui, blk, 2, "Low Cut", fb.p[2], |v| format!("{:.0} Hz", 20.0 + 380.0 * pod_midi::tonex::stereo_unit_cc(v)), out);
                            fx_slider(ui, blk, 3, "High Cut", fb.p[3], |v| {
                                let hz = pod_midi::tonex::stereo_hicut_hz(v);
                                if hz >= 10_000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{:.2} kHz", hz / 1000.0) }
                            }, out);
                        }
                        pod_midi::tonex::FXMOD_CLASSIC_STEREO => {
                            fx_slider(ui, blk, 0, "Width", fb.p[0], |v| {
                                let ms = pod_midi::tonex::stereo_delay_ms(false, v);
                                if ms < 10.0 { format!("{ms:.2} ms") } else { format!("{ms:.1} ms") }
                            }, out);
                            fx_slider(ui, blk, 1, "Phase Rev", fb.p[1], |v| {
                                ["None (+/+)", "Left (-/+)", "Right (+/-)", "Both (-/-)"][((v as usize * 3 + 63) / 127).min(3)].into()
                            }, out);
                            fx_slider(ui, blk, 2, "Delayed Lvl", fb.p[2], |v| format!("{:.0}%", pod_midi::tonex::stereo_unit_cc(v) * 100.0), out);
                            fx_slider(ui, blk, 3, "Direct Lvl", fb.p[3], |v| format!("{:.0}%", pod_midi::tonex::stereo_unit_cc(v) * 100.0), out);
                        }
                        pod_midi::tonex::FXMOD_STEREO_EXPANDER => {
                            fx_slider(ui, blk, 0, "Width", fb.p[0], |v| format!("{:.0}%", pod_midi::tonex::stereo_expander_width_pct(v)), out);
                        }
                        _ => {
                            tempo_sync_row(ui, blk, sync, bpm, None, (!on_pedal).then_some(tempo::TEMPO_FW), sixteenth, out);
                            fx_slider(ui, blk, 0, "Rate",     fb.p[0], move |v| format!("{:.2} Hz", tempo::mod_rate_hz(shown_sub, v)), out);
                            fx_slider(ui, blk, 1, "Depth",    fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Feedback", fb.p[3], pct_fmt, out);
                        }
                    }
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                FX_MOD2 => {
                    let v16 = tonex.supports_v16();
                    let mod2_models = if v16 { &tm::MOD2_MODELS[..] } else { &tm::MOD2_MODELS[..6] };
                    let shown_sub = if v16 { sub_m.min(6) } else { sub_m.min(5) };
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        shown_sub,
                        mod2_models,
                        out,
                    );
                    tempo_sync_row(ui, blk, sync, bpm, None, (!on_pedal).then_some(tempo::TEMPO_FW), sixteenth, out);
                    if sub_m == pod_midi::tonex::FXMOD2_SLICER {
                        fx_slider(ui, blk, 0, "Rate", fb.p[0], |v| format!("{:.2} Hz", 0.5 + v as f32 * (11.5 / 127.0)), out);
                        fx_slider(ui, blk, 1, "Depth", fb.p[1], pct_fmt, out);
                        fx_slider(ui, blk, 2, "Mix", fb.p[2], pct_fmt, out);
                        fx_slider(ui, blk, 3, "Pattern", fb.p[3], |v| format!("P{}", ((v as u32 * 15 + 63) / 127).min(15) + 1), out);
                        v16_ext_p_slider(
                            ui,
                            tonex,
                            blk,
                            0,
                            "Slicer gate attack and duty shape, smooth to razor (default 50%)",
                            pct_fmt,
                            out,
                        );
                    } else {
                        fx_slider(ui, blk, 0, if sub_m == 5 { "Rotor Speed" } else { "Rate" }, fb.p[0], move |v| format!("{:.2} Hz", tempo::mod2_rate_hz(sub_m, v)), out);
                        fx_slider(ui, blk, 1, "Depth",    fb.p[1], pct_fmt, out);
                        fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                        let p3_lbl = if sub_m <= 2 { "Feedback" } else { "Stereo Spread" };
                        fx_slider(ui, blk, 3, p3_lbl,     fb.p[3], pct_fmt, out);
                        if sub_m == 3 || sub_m == 4 {
                            v16_ext_p_slider(
                                ui,
                                tonex,
                                blk,
                                0,
                                "Tremolo LFO waveform shape: Triangle - Sine - Square (#64)",
                                |v| if v < 43 { "Triangle".into() } else if v < 85 { "Sine".into() } else { "Square".into() },
                                out,
                            );
                        }
                    }
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                FX_DELAY => {
                    let has_twin = tonex.twin_echo_supported();
                    let delay_models = if has_twin { &tm::DELAY_MODELS[..] } else { &tm::DELAY_MODELS[..pod_midi::tonex::DELAY_TWIN as usize] };
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Mode:",
                        sub_m,
                        delay_models,
                        out,
                    );
                    let twin = sub_m == pod_midi::tonex::DELAY_TWIN;
                    if twin && !has_twin {
                        rig::note(ui, "The pedal's firmware plays this as a Gate: update it to v1.4.16 or newer for Twin Echo.");
                    }
                    let sdram_dly = tonex.sdram_delay_supported();
                    // the longest Time a synced note may need: Slapback 150 ms, Reverse 1 s
                    let max_sync_ms = match sub_m {
                        5 => Some(150.0),
                        pod_midi::tonex::DELAY_REVERSE if sdram_dly => Some(1000.0),
                        _ => None,
                    };
                    tempo_sync_row(ui, blk, sync, bpm, max_sync_ms, (!on_pedal).then_some(tempo::TEMPO_FW), sixteenth, out);
                    let ms = move |v: u8| {
                        if sdram_dly {
                            pod_midi::tonex::delay_time_ms_sdram(sub_m, v)
                        } else {
                            pod_midi::tonex::delay_time_ms(sub_m, v)
                        }
                    };
                    let limit = tonex.delay_time_limit(blk);
                    fx_slider_limited(ui, blk, 0, "Time", fb.p[0], limit.map_or(127, |(m, _)| m), move |v| format!("{:.0} ms", ms(v)), out);
                    if let Some((max, other)) = limit.filter(|&(m, _)| m < 127) {
                        use pod_midi::tonex::{delay_need_samples, delay_plays_ms, delay_split};
                        let o_sub = fx_sub_model(other, tonex.fx[other].model);
                        let o_ms = pod_midi::tonex::delay_time_ms(o_sub, tonex.fx[other].p[0]);
                        let (len, _) = delay_split(delay_need_samples(sub_m, fb.p[0]), delay_need_samples(o_sub, tonex.fx[other].p[0]));
                        let plays = delay_plays_ms(sub_m, fb.p[0], len);
                        let slot = block_category_title(other);
                        let text = if fb.p[0] > max && plays + 0.5 < ms(fb.p[0]) {
                            format!(
                                "Plays at {plays:.0} ms (set to {:.0} ms): the delay in the {slot} slot uses {o_ms:.0} ms of the pedal's 435 ms of delay memory.",
                                ms(fb.p[0])
                            )
                        } else {
                            format!(
                                "Up to {:.0} ms here: the delay in the {slot} slot uses {o_ms:.0} ms of the pedal's 435 ms of delay memory. Shorten it to free more.",
                                ms(max)
                            )
                        };
                        adaptive::row(ui, |ui| {
                            if ui.available_width() >= 430.0 {
                                ui.add_space(132.0);
                            }
                            ui.label(RichText::new(text).size(11.0).color(theme::MUTED));
                        });
                    }
                    fx_slider(ui, blk, 1, "Feedback", fb.p[1], move |v| {
                        format!("{:.0}%", v as f32 * (if sub_m == 5 { 50.0 } else { 96.0 } / 127.0))
                    }, out);
                    fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, if sub_m == 4 || sub_m == 6 || twin { "Mod Depth" } else { "Tone" }, fb.p[3], pct_fmt, out);
                    if sub_m == 6 {
                        super::mtap_editor::show(ui, tonex, blk, ms(fb.p[0]), out);
                    }
                    if twin {
                        twin_echo_rows(ui, tonex, blk, has_twin, out);
                    }
                    let mut tone = tonex.fx_tone;
                    let prev_tone = tone;
                    adaptive::row(ui, |ui| {
                        if ui.available_width() >= 430.0 {
                            ui.add_space(132.0);
                        }
                        let live_ext_p0 = tonex.v16_extras.fx_ext_p.get(blk).map_or(0, |p| p[0]);
                        let mut kd = tonex.delay_kill_dry_for(blk);
                        let saved_kd = unsaved::saved_delay_kill_dry(ui.ctx(), blk, &tone, live_ext_p0, tonex.supports_v148());
                        let kd_text = match saved_kd {
                            Some(_) => RichText::new("Kill Dry (100% Wet)").color(rig::unsaved::UNSAVED),
                            None => RichText::new("Kill Dry (100% Wet)"),
                        };
                        let kd_hover = "Mute dry signal through this Delay block for parallel wet/dry routing · right-click: Map Key / MIDI";
                        let kd_resp = ui.checkbox(&mut kd, kd_text).on_hover_text(match saved_kd {
                            Some(k) => format!("{kd_hover}\n\nSaved: {}", if k { "on" } else { "off" }),
                            None => kd_hover.to_string(),
                        });
                        if kd_resp.changed() {
                            if tonex.supports_v148() {
                                let mut params = tonex.v16_extras.fx_ext_p[blk];
                                params[0] = if kd {
                                    pod_midi::tonex::DLY_KILL_DRY_ON
                                } else {
                                    pod_midi::tonex::DLY_KILL_DRY_OFF
                                };
                                out.push(Intent::Tonex(TonexIntent::SetV16FxExtP { block: blk, params }));
                            } else {
                                tone.set_dly_kill_dry(kd);
                            }
                        }
                        midi_menu::attach(&kd_resp, Target::TonexDelayKillDry, midi, out);
                    });
                    let saved_duck = unsaved::saved_fx_tone(ui.ctx()).map(|t| t.dly_duck_cc);
                    delay_duck_row(ui, blk, &mut tone.dly_duck_cc, saved_duck, out);
                    let saved = unsaved::saved_fx_tone(ui.ctx()).map(|t| [t.dly_lo_cc, t.dly_hi_cc]);
                    wet_cuts_row(ui, blk, &mut tone.dly_lo_cc, &mut tone.dly_hi_cc, saved, out);
                    if tone != prev_tone {
                        out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                    }
                    v16_flag_toggle(
                        ui,
                        tonex,
                        pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                        "Audio Log Mix Taper",
                        "Use logarithmic audio taper for Delay/Reverb Mix (#95)",
                        out,
                    );
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                FX_REVERB => {
                    unified_reverb_picker(ui, tonex, blk, eff_blk, sub_m, out);
                    fx_slider(ui, blk, 0, "Decay",   fb.p[0], pct_fmt, out);
                    fx_slider(ui, blk, 1, "Damping", fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Mix",     fb.p[2], pct_fmt, out);
                    if fb.p[2] > 64 {
                        ui.label(
                            RichText::new("100% = full wet (0% dry, ideal for parallel routing on FW v1.4.3+)")
                                .size(11.0)
                                .color(theme::MUTED),
                        );
                    }
                    let p3 = match sub_m {
                        2 => "Dwell / Width",
                        4 => "Shimmer Amount",
                        7 => "Shimmer",
                        _ => "Stereo Width",
                    };
                    fx_slider(ui, blk, 3, p3, fb.p[3], pct_fmt, out);
                    if sub_m == 2 {
                        v148_ext_p_slider(
                            ui,
                            tonex,
                            blk,
                            1,
                            "Spring surf drip & dispersion intensity (default 75%). Requires FW v1.4.8+ (extreme surf drip range on FW v1.4.11+).",
                            |v| format!("{}%", ((v - 1) as u32 * 100 + 63) / 126),
                            out,
                        );
                    }
                    if sub_m == 2 || sub_m >= 5 {
                        v143_ext_p_slider(
                            ui,
                            tonex,
                            blk,
                            0,
                            "Reverb tank modulation depth (double-click for the default). Requires FW v1.4.3+.",
                            |v| format!("{}%", ((v - 1) as u32 * 100 + 63) / 126),
                            out,
                        );
                    }
                    let mut tone = tonex.fx_tone;
                    let prev_tone = tone;
                    if sub_m == 7 && !tonex.shimmer_plate_supported() {
                        rig::note(ui, "The pedal's firmware plays this as Hall: update it to v1.3.71 or newer for Shimmer Plate.");
                    }
                    if sub_m == 7 {
                        let saved_iv = unsaved::saved_fx_tone(ui.ctx()).map(|t| t.shimmer_interval());
                        shimmer_interval_row(ui, blk, &mut tone, saved_iv, out);
                    }
                    let saved = unsaved::saved_fx_tone(ui.ctx()).map(|t| [t.rev_lo_cc, t.rev_hi_cc]);
                    wet_cuts_row(ui, blk, &mut tone.rev_lo_cc, &mut tone.rev_hi_cc, saved, out);
                    if tone != prev_tone {
                        out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                    }
                    v16_flag_toggle(
                        ui,
                        tonex,
                        pod_midi::tonex::PRESET_V2_FLAG_LOG_MIX,
                        "Audio Log Mix Taper",
                        "Use logarithmic audio taper for Delay/Reverb Mix (#95)",
                        out,
                    );
                    v16_out_vol_row(ui, tonex, blk, out);
                }
                _ => {}
            }
            if !is_empty
                && tonex.supports_v16()
                && tonex.pending_type_switch_block() != Some(blk)
                && !block_shows_out_vol_row(eff_blk, sub_m, tonex.supports_v16(), tonex.supports_stereo_expanders())
            {
                let raw_vol = tonex.v16_extras.fx_out_vol[blk];
                if crate::tonex::norm_fx_out_vol(raw_vol) != 64 {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let db = pod_midi::tonex::fx_out_vol_to_db(raw_vol);
                        ui.label(
                            RichText::new(format!("Output trim ({db:+.1} dB) active on this slot"))
                                .size(11.5)
                                .color(theme::WARN),
                        )
                        .on_hover_text(
                            "A hidden per-block Output Level trim is active on this block (for example from a previous effect type or MIDI mapping) and changes volume whenever the block is enabled.",
                        );
                        if ui.small_button("Reset to 0.0 dB").clicked() {
                            let vol = if tonex.baseline_v16_out_vol_is_zero(blk) { 0 } else { 64 };
                            out.push(Intent::Tonex(TonexIntent::SetV16FxOutVol { block: blk, vol }));
                        }
                    });
                }
            }
        })
        .response;

    // A click in the card focuses it, unless that click was on a link that selects another card
    // (NAM's "EQ block ->"): focusing this card again would undo the jump and scroll back here.
    if !is_empty && rig::unsaved::hover_line(&unsaved::node_changes(ui.ctx(), tonex, NodeId::Block(blk))).is_some() {
        ui.painter().circle_filled(
            egui::pos2(resp.rect.right() - 8.0, resp.rect.top() + 8.0),
            3.0,
            rig::unsaved::UNSAVED,
        );
    }

    let jumped = out[first_intent..].iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SelectNode(_))));
    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) && !jumped {
        out.push(Intent::Tonex(TonexIntent::FocusCard(TonexSelection::Block(blk))));
    }
    resp
}

fn show_cab_dual_mic_studio(
    ui: &mut egui::Ui,
    unit: usize,
    current: TonexCabMicCfg,
    out: &mut Vec<Intent>,
) {
    let mut cfg = current;
    let prev = cfg;
    let c_m1 = Color32::from_rgb(75, 200, 220);
    let c_m2 = Color32::from_rgb(245, 160, 70);

    let pos_fmt = |v: u8| -> String {
        if v < 24 {
            "Cap (Center)".into()
        } else if v < 56 {
            "Cap Edge".into()
        } else if v < 96 {
            "Mid Cone".into()
        } else {
            "Outer Edge".into()
        }
    };
    let dist_fmt = |v: u8| -> String {
        if v < 12 {
            "Close (0\")".into()
        } else {
            let inches = (v as f32 / 127.0).powf(1.6) * 24.0;
            if inches < 10.0 {
                format!("{inches:.1}\"")
            } else {
                format!("Room {inches:.0}\"")
            }
        }
    };

    egui::Frame::default()
        .fill(Color32::from_rgb(22, 24, 30))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 52, 62)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            // Quick Studio Mic Combos bar
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Studio Mics & Positioning:").strong().size(11.5).color(theme::TEXT));
                if ui.small_button("57 + 121").on_hover_text("Classic Studio Combo: 57 Dynamic Cap Edge 0° + 121 Ribbon Cone 45°").clicked() {
                    cfg = TonexCabMicCfg::default_for(0);
                }
                if ui.small_button("57 + 421").on_hover_text("Modern Metal Combo: 57 Dynamic Close 0° + 421 Dynamic Edge 45°").clicked() {
                    cfg = TonexCabMicCfg {
                        mic1_type: 0, mic1_pos: 28, mic1_angle: 0, mic1_dist: 6,
                        mic2_type: 3, mic2_pos: 58, mic2_angle: 1, mic2_dist: 16,
                        mic_blend: 52, mic2_phase: 0, room_mix: 12, flags: 0,
                    };
                }
                if ui.small_button("87 + 160").on_hover_text("Clean / Studio Jazz: 87 Condenser + 160 Ribbon").clicked() {
                    cfg = TonexCabMicCfg {
                        mic1_type: 3, mic1_pos: 46, mic1_angle: 0, mic1_dist: 34,
                        mic2_type: 8, mic2_pos: 68, mic2_angle: 1, mic2_dist: 20,
                        mic_blend: 56, mic2_phase: 0, room_mix: 28, flags: 0,
                    };
                }
                if ui.small_button("Single 57").on_hover_text("Classic single 57 Dynamic at Cap Edge (0° Close)").clicked() {
                    cfg.mic1_type = 0; cfg.mic1_pos = 34; cfg.mic1_angle = 0; cfg.mic1_dist = 8;
                    cfg.mic2_type = 0; cfg.room_mix = 14; cfg.flags = 0;
                }
            });

            ui.add_space(6.0);
            let compact = openrig_core::layout::get(ui.ctx()).compact();
            let visible_w = ui.clip_rect().width();
            let studio_w = if visible_w.is_finite() && visible_w > 0.0 {
                ui.available_width().min(visible_w)
            } else {
                ui.available_width()
            };
            // Stack the mic controls under the speaker cone on phones, tablets, and unfolded
            // foldables (< 680 dp) so sliders never overflow past the right edge.
            let stack_below = compact || studio_w < 680.0;
            let draw_cone = |ui: &mut egui::Ui, cfg: &mut TonexCabMicCfg| {
                // Interactive Speaker Cone + Draggable Dual-Mic Placement (126 x 126 px)
                let (rect, cone_resp) = ui.allocate_exact_size(vec2(126.0, 126.0), Sense::click_and_drag());
                let center = rect.center();
                let r_outer = 54.0_f32;
                let r_cap = 17.0_f32;
                let mic2_on = cfg.mic2_type >= 1 && cfg.mic2_type <= 8;
                let drag_id = ui.id().with(("cab_mic_drag", unit));
                if cone_resp.drag_started() || cone_resp.clicked() {
                    if let Some(ptr) = cone_resp.interact_pointer_pos() {
                        let (m1_pos, _) = cab_mic_visual_pos(center, r_outer, cfg.mic1_pos, cfg.mic1_dist, -1.0);
                        let (m2_pos, _) = cab_mic_visual_pos(center, r_outer, cfg.mic2_pos, cfg.mic2_dist, 1.0);
                        let pick: u8 = if mic2_on && ptr.distance_sq(m2_pos) < ptr.distance_sq(m1_pos) { 2 } else { 1 };
                        let start_dist = if pick == 2 { cfg.mic2_dist as f32 } else { cfg.mic1_dist as f32 };
                        ui.ctx().data_mut(|d| d.insert_temp(drag_id, (pick, start_dist)));
                    }
                }
                if cone_resp.dragged() || cone_resp.clicked() {
                    if let Some(ptr) = cone_resp.interact_pointer_pos() {
                        let (pick, dist_f): (u8, f32) = ui.ctx().data(|d| d.get_temp(drag_id))
                            .unwrap_or((1, cfg.mic1_dist as f32));
                        let delta_y = if cone_resp.dragged() { cone_resp.drag_delta().y } else { 0.0 };
                        if pick == 2 && mic2_on {
                            let (pos_cc, next_dist) = cab_mic_drag_step(
                                center, r_outer, rect.height(), ptr.x, delta_y, 1.0, dist_f,
                            );
                            cfg.mic2_pos = pos_cc;
                            cfg.mic2_dist = next_dist.round() as u8;
                            ui.ctx().data_mut(|d| d.insert_temp(drag_id, (pick, next_dist)));
                        } else {
                            let (pos_cc, next_dist) = cab_mic_drag_step(
                                center, r_outer, rect.height(), ptr.x, delta_y, -1.0, dist_f,
                            );
                            cfg.mic1_pos = pos_cc;
                            cfg.mic1_dist = next_dist.round() as u8;
                            ui.ctx().data_mut(|d| d.insert_temp(drag_id, (pick, next_dist)));
                        }
                    }
                }
                cone_resp.on_hover_text("Drag Mic 1 (cyan, left) or Mic 2 (amber, right) · Left/Right = Cap↔Edge · Drag Up/Down = Close↔Room (mic scales toward you)");

                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(16, 18, 22));

                // Speaker surround + ribbed cone + dust cap
                p.circle_filled(center, r_outer, Color32::from_rgb(30, 32, 38));
                p.circle_stroke(center, r_outer, Stroke::new(2.0_f32, Color32::from_rgb(65, 68, 78)));
                p.circle_stroke(center, r_outer * 0.72, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
                p.circle_stroke(center, r_outer * 0.48, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
                p.circle_filled(center, r_cap, Color32::from_rgb(44, 47, 56));
                p.circle_stroke(center, r_cap, Stroke::new(1.2_f32, Color32::from_rgb(80, 84, 96)));

                let draw_mic = |pos_cc: u8, angle: u8, dist_cc: u8, side: f32, col: Color32, lbl: &str, muted: bool| {
                    let (mpos, scale) = cab_mic_visual_pos(center, r_outer, pos_cc, dist_cc, side);
                    let ang_rad: f32 = match angle {
                        1 => side * 0.78, // 45 deg
                        2 => side * 1.45, // 90 deg off-axis
                        _ => 0.0,
                    };
                    let dx = ang_rad.sin() * 14.0 * scale;
                    let dy = ang_rad.cos() * 14.0 * scale;
                    let c = if muted { Color32::from_rgb(95, 100, 112) } else { col };
                    p.line_segment([mpos, pos2(mpos.x + dx, mpos.y + dy)], Stroke::new(3.5 * scale, c.gamma_multiply(0.8)));
                    p.circle_filled(mpos, 4.5 * scale, c);
                    p.text(
                        pos2(mpos.x, mpos.y - 4.5 * scale - 4.5),
                        egui::Align2::CENTER_BOTTOM,
                        lbl,
                        egui::FontId::monospace(9.0),
                        c,
                    );
                };

                draw_mic(cfg.mic1_pos, cfg.mic1_angle, cfg.mic1_dist, -1.0, c_m1, MIC_SHORT[(cfg.mic1_type as usize) & 7], (cfg.flags & 1) != 0);
                if mic2_on {
                    draw_mic(cfg.mic2_pos, cfg.mic2_angle, cfg.mic2_dist, 1.0, c_m2, MIC_SHORT[(cfg.mic2_type - 1) as usize], (cfg.flags & 2) != 0);
                }
                p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, Color32::from_rgb(50, 54, 64)), egui::StrokeKind::Inside);
            };

            let mut draw_mic_controls = |ui: &mut egui::Ui, cfg: &mut TonexCabMicCfg, controls_w: f32| {
                ui.vertical(|ui| {
                    ui.set_max_width(controls_w.max(200.0));
                    // MIC 1 controls
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Mic 1:").strong().size(11.5).color(c_m1));
                        let m1_muted = (cfg.flags & 1) != 0;
                        if openrig_core::widgets::choice_chip(ui, m1_muted, if m1_muted { "Muted" } else { "Mute" }, theme::WARN)
                            .on_hover_text("Mute Mic 1 to audition Mic 2 solo")
                            .clicked()
                        {
                            cfg.flags ^= 1;
                        }
                        egui::ComboBox::from_id_salt(("cab_mic1_type", unit))
                            .selected_text(MIC_NAMES[(cfg.mic1_type as usize) & 7])
                            .fit_width(ui, 165.0)
                            .show_ui(ui, |ui| {
                                for i in mic_menu_order() {
                                    ui.selectable_value(&mut cfg.mic1_type, i as u8, MIC_NAMES[i]);
                                }
                            });
                        inline_label(ui, RichText::new("Angle:").size(11.0).color(theme::MUTED));
                        chip_value(ui, &mut cfg.mic1_angle, 0, "0° On-Axis", theme::CYAN);
                        chip_value(ui, &mut cfg.mic1_angle, 1, "45°", theme::CYAN);
                        chip_value(ui, &mut cfg.mic1_angle, 2, "90° Off-Axis", theme::CYAN);
                    });
                    let def_mic = TonexCabMicCfg::default();
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Pos:").size(11.0).color(theme::MUTED));
                        let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic1_pos, 0..=127).show_value(false));
                        rig::reset_on_double_click(ui, &mut r, &mut cfg.mic1_pos, def_mic.mic1_pos);
                        apply_wheel_u8(ui, &mut r, &mut cfg.mic1_pos, 0..=127, 1);
                        rig::typable_u8(ui, ("mic1_pos", unit), 74.0, &mut cfg.mic1_pos, 0..=127, pos_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                        let ext_p1 = if unit == 0 { KNOB_EXT_CAB1_MIC1_POS } else { KNOB_EXT_CAB2_MIC1_POS };
                        knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_p1 as usize, "Mic 1 Position", out);
                        inline_label(ui, RichText::new("Dist:").size(11.0).color(theme::MUTED));
                        let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic1_dist, 0..=127).show_value(false));
                        rig::reset_on_double_click(ui, &mut r, &mut cfg.mic1_dist, def_mic.mic1_dist);
                        apply_wheel_u8(ui, &mut r, &mut cfg.mic1_dist, 0..=127, 1);
                        rig::typable_u8(ui, ("mic1_dist", unit), 68.0, &mut cfg.mic1_dist, 0..=127, dist_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                        let ext_d1 = if unit == 0 { KNOB_EXT_CAB1_MIC1_DIST } else { KNOB_EXT_CAB2_MIC1_DIST };
                        knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_d1 as usize, "Mic 1 Distance", out);
                    });

                    ui.add_space(4.0);
                    // MIC 2 controls (Optional Dual-Mic Blend!)
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Mic 2:").strong().size(11.5).color(c_m2));
                        if cfg.mic2_type >= 1 {
                            let m2_muted = (cfg.flags & 2) != 0;
                            if openrig_core::widgets::choice_chip(ui, m2_muted, if m2_muted { "Muted" } else { "Mute" }, theme::WARN)
                                .on_hover_text("Mute Mic 2 to audition Mic 1 solo")
                                .clicked()
                            {
                                cfg.flags ^= 2;
                            }
                        }
                        let m2_txt = if cfg.mic2_type == 0 {
                            "Off (Single Mic)"
                        } else {
                            MIC_NAMES[((cfg.mic2_type - 1) as usize).min(7)]
                        };
                        egui::ComboBox::from_id_salt(("cab_mic2_type", unit))
                            .selected_text(m2_txt)
                            .fit_width(ui, 165.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cfg.mic2_type, 0, "Off (Single Mic)");
                                for i in mic_menu_order() {
                                    ui.selectable_value(&mut cfg.mic2_type, (i + 1) as u8, MIC_NAMES[i]);
                                }
                            });
                        if cfg.mic2_type >= 1 {
                            inline_label(ui, RichText::new("Angle:").size(11.0).color(theme::MUTED));
                            chip_value(ui, &mut cfg.mic2_angle, 0, "0° On-Axis", theme::CYAN);
                            chip_value(ui, &mut cfg.mic2_angle, 1, "45°", theme::CYAN);
                            chip_value(ui, &mut cfg.mic2_angle, 2, "90° Off-Axis", theme::CYAN);
                        }
                    });
                    if cfg.mic2_type >= 1 {
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Pos:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic2_pos, 0..=127).show_value(false));
                            rig::reset_on_double_click(ui, &mut r, &mut cfg.mic2_pos, def_mic.mic2_pos);
                            apply_wheel_u8(ui, &mut r, &mut cfg.mic2_pos, 0..=127, 1);
                            rig::typable_u8(ui, ("mic2_pos", unit), 74.0, &mut cfg.mic2_pos, 0..=127, pos_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                            let ext_p2 = if unit == 0 { KNOB_EXT_CAB1_MIC2_POS } else { KNOB_EXT_CAB2_MIC2_POS };
                            knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_p2 as usize, "Mic 2 Position", out);
                            inline_label(ui, RichText::new("Dist:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic2_dist, 0..=127).show_value(false));
                            rig::reset_on_double_click(ui, &mut r, &mut cfg.mic2_dist, def_mic.mic2_dist);
                            apply_wheel_u8(ui, &mut r, &mut cfg.mic2_dist, 0..=127, 1);
                            rig::typable_u8(ui, ("mic2_dist", unit), 68.0, &mut cfg.mic2_dist, 0..=127, dist_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                            let ext_d2 = if unit == 0 { KNOB_EXT_CAB1_MIC2_DIST } else { KNOB_EXT_CAB2_MIC2_DIST };
                            knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_d2 as usize, "Mic 2 Distance", out);
                        });
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Mic 1↔2 Blend:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic_blend, 0..=127).show_value(false));
                            rig::reset_on_double_click(ui, &mut r, &mut cfg.mic_blend, def_mic.mic_blend);
                            let mic_blend_fmt = |v: u8| {
                                let b2 = (v as u32 * 100) / 127;
                                let b1 = 100u32.saturating_sub(b2);
                                format!("{b1}% / {b2}%")
                            };
                            apply_wheel_u8_distinct(ui, &mut r, &mut cfg.mic_blend, 0..=127, mic_blend_fmt);
                            rig::typable_u8(ui, ("mic_blend", unit), 84.0, &mut cfg.mic_blend, 0..=127, mic_blend_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                            let ext_bl = if unit == 0 { KNOB_EXT_CAB1_MIC_BLEND } else { KNOB_EXT_CAB2_MIC_BLEND };
                            knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_bl as usize, "Mic 1↔2 Blend", out);
                            let mut inv = cfg.mic2_phase != 0;
                            if ui.checkbox(&mut inv, RichText::new("Phase 180°").size(11.0).color(theme::MUTED)).changed() {
                                cfg.mic2_phase = if inv { 1 } else { 0 };
                            }
                        });
                    }

                    // Studio Room Ambience
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Room Ambience:").size(11.0).color(theme::MUTED));
                        let mut r = ui.add(rig::primary_slider(ui, &mut cfg.room_mix, 0..=127).show_value(false));
                        rig::reset_on_double_click(ui, &mut r, &mut cfg.room_mix, def_mic.room_mix);
                        apply_wheel_u8_distinct(ui, &mut r, &mut cfg.room_mix, 0..=127, pct_fmt);
                        rig::typable_u8(ui, ("room_mix", unit), 48.0, &mut cfg.room_mix, 0..=127, pct_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                        let ext_rm = if unit == 0 { KNOB_EXT_CAB1_ROOM } else { KNOB_EXT_CAB2_ROOM };
                        knob_menu::attach(ui, &r, KNOB_BLK_EXT as usize, ext_rm as usize, "Room Ambience", out);
                    });
                });
            };

            if stack_below {
                draw_cone(ui, &mut cfg);
                ui.add_space(6.0);
                draw_mic_controls(ui, &mut cfg, studio_w);
            } else {
                ui.horizontal(|ui| {
                    draw_cone(ui, &mut cfg);
                    ui.add_space(6.0);
                    draw_mic_controls(ui, &mut cfg, studio_w - 138.0);
                });
            }
        });

    if cfg != prev {
        out.push(Intent::Tonex(TonexIntent::SetCabMic { unit, cfg }));
    }
}

/// The captures starred in the TONE3000 window, as items of the Amp Model menu (under Neural
/// Capture): the one this block plays is ticked; picking one loads it here.
fn starred_capture_items(
    ui: &mut egui::Ui,
    starred: &[openrig_tone3000::Local],
    capture_mode: bool,
    current: Option<&str>,
    picked: &mut Option<openrig_tone3000::Local>,
) {
    for l in starred.iter().filter(|l| l.kind == openrig_tone3000::FileKind::Nam) {
        let on = capture_mode && current.is_some_and(|c| std::path::Path::new(c) == l.path);
        let text = RichText::new(format!("    ★ {}", l.name())).size(12.5).color(if on { theme::TEXT } else { theme::MUTED });
        if ui.selectable_label(on, text).on_hover_text(format!("Starred in TONE3000 · {}", openrig_tone3000::credit_line(&l.credit))).clicked() {
            *picked = Some(l.clone());
        }
    }
}

/// "★ Starred ▾": the IRs starred in the TONE3000 window (nothing when none are).
fn starred_ir_menu(ui: &mut egui::Ui, id: impl std::hash::Hash, mut on_pick: impl FnMut(String)) {
    let starred = openrig_tone3000::starred(ui.ctx());
    let irs: Vec<&openrig_tone3000::Local> = starred.iter().filter(|l| l.kind == openrig_tone3000::FileKind::Ir).collect();
    if irs.is_empty() {
        return;
    }
    ui.push_id(id, |ui| {
        ui.menu_button("★ Starred ▾", |ui| {
            for l in irs {
                if ui.button(l.name()).on_hover_text(openrig_tone3000::credit_line(&l.credit)).clicked() {
                    on_pick(l.path.to_string_lossy().into_owned());
                    ui.close_menu();
                }
            }
        });
    })
    .response
    .on_hover_text("IRs starred in the TONE3000 window");
}

fn recent_asset_menu(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    recent: &[String],
    mut on_pick: impl FnMut(String),
) {
    if recent.is_empty() {
        return;
    }
    ui.push_id(id, |ui| {
        ui.menu_button("Recent ▾", |ui| {
            for path in recent {
                let leaf = std::path::Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(path.as_str());
                if ui.button(leaf).on_hover_text(path).clicked() {
                    on_pick(path.clone());
                    ui.close_menu();
                }
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn tempo_sync_row(
    ui: &mut egui::Ui,
    blk: usize,
    current: TempoSubdiv,
    bpm: f32,
    max_ms: Option<f32>,
    fw_needed: Option<(u8, u8, u8)>,
    sixteenth: bool,
    out: &mut Vec<Intent>,
) {
    ui.horizontal_wrapped(|ui| {
        let title = format!("Tempo Sync ({bpm:.0} BPM):");
        match unsaved::saved_tempo(ui.ctx(), blk) {
            // Changed since the save: red, the saved division on hover (as every other setting).
            Some(saved) => {
                inline_label(ui, RichText::new(title).size(11.5).color(rig::unsaved::UNSAVED))
                    .on_hover_text(format!("Saved: {}", saved.label()));
            }
            None => {
                inline_label(ui, RichText::new(title).size(11.5).color(theme::MUTED));
            }
        }
        let mut s = current;
        let prev = s;
        let mut shown = 0usize;
        for opt in TempoSubdiv::MENU {
            // 1/16 only where the pedal can follow it (#36), unless this preset already has it.
            if opt == TempoSubdiv::Sixteenth && !sixteenth && current != opt {
                continue;
            }
            if let Some(cap) = max_ms {
                if opt != TempoSubdiv::Free && opt.delay_ms(bpm) > cap {
                    continue;
                }
            }
            chip_value(ui, &mut s, opt, opt.label(), theme::CYAN);
            if opt != TempoSubdiv::Free {
                shown += 1;
            }
        }
        if let Some(cap) = max_ms.filter(|_| shown == 0) {
            ui.label(RichText::new(format!("(BPM too slow: this delay plays up to {cap:.0} ms)")).size(10.5).color(theme::MUTED));
        }
        if s != prev {
            out.push(Intent::Tonex(TonexIntent::SetTempoSync { block: blk, subdiv: s }));
        }
    });
    if current == TempoSubdiv::Sixteenth && !sixteenth {
        ui.label(
            RichText::new(format!(
                "The pedal's firmware doesn't know 1/16 yet: it plays this block at its own Time / Rate. Update it to v{}.{}.{} (Firmware, Step 3).",
                pod_midi::tonex_tempo::SIXTEENTH_FW.0,
                pod_midi::tonex_tempo::SIXTEENTH_FW.1,
                pod_midi::tonex_tempo::SIXTEENTH_FW.2
            ))
            .size(10.5)
            .color(theme::WARN),
        );
    }
    if let Some((maj, min, pat)) = fw_needed.filter(|_| current != TempoSubdiv::Free) {
        // The rule: what the app shows, the pedal does alone; an exception says so.
        ui.label(
            RichText::new(format!(
                "Follows the tempo only while OpenRig runs: update the pedal's firmware (v{maj}.{min}.{pat}) to keep it on the pedal."
            ))
            .size(10.5)
            .color(theme::WARN),
        );
    }
}

/// A card's big title: red with a `*` (and what changed on hover) when it has unsaved changes.
fn card_title(ui: &mut egui::Ui, title: &str, lit: bool, changes: &[String]) {
    match rig::unsaved::hover_line(changes) {
        Some(line) => {
            ui.label(RichText::new(format!("{title} *")).size(16.5).strong().color(rig::unsaved::UNSAVED)).on_hover_text(line);
        }
        None => {
            ui.label(RichText::new(title).size(16.5).strong().color(if lit { theme::TEXT } else { theme::MUTED }));
        }
    }
}

fn pct_fmt(v: u8) -> String {
    format!("{}%", (v as u32 * 100) / 127)
}

pub(super) fn fx_slider(
    ui: &mut egui::Ui,
    block: usize,
    pidx: usize,
    label: &str,
    value: u8,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    fx_slider_limited(ui, block, pidx, label, value, 127, fmt, out);
}

/// [`fx_slider`] on its full scale that can't go past `limit` (e.g. a delay's Time while another
/// delay uses part of the delay memory): a mark on the slider shows where it stops, and the part
/// beyond is dimmed.
#[allow(clippy::too_many_arguments)]
fn fx_slider_limited(
    ui: &mut egui::Ui,
    block: usize,
    pidx: usize,
    label: &str,
    value: u8,
    limit: u8,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    let mut v = value;
    let saved = unsaved::saved_param(ui.ctx(), block, pidx, value);
    let def_v = pod_midi::tonex::default_fx_blocks()
        .get(block)
        .and_then(|b| b.p.get(pidx))
        .copied()
        .unwrap_or(64);
    let fx_target = Target::TonexFxParam { block, pidx };
    let narrow = ui.available_width() < 430.0;
    if narrow {
        ui.vertical(|ui| {
            let mut typed = false;
            let mut lbl_r_opt = None;
            ui.horizontal(|ui| {
                let lbl_w = (ui.available_width() - 80.0).clamp(72.0, 128.0);
                lbl_r_opt = Some(rig::unsaved::setting_label(ui, lbl_w, label, 12.0, saved.map(&fmt).as_deref()));
                knob_menu::badge(ui, block, pidx, label);
                midi_menu::badge_published(ui, &fx_target);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    typed = rig::typable_u8(ui, ("fx", block, pidx), 64.0, &mut v, 0..=limit, &fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                });
            });
            let mut r = ui.scope(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                ui.add(rig::primary_slider(ui, &mut v, 0..=127).show_value(false))
            }).inner;
            if let Some(sv) = saved {
                rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
            }
            rig::reset_on_double_click(ui, &mut r, &mut v, def_v.min(limit));
            apply_wheel_u8_distinct(ui, &mut r, &mut v, 0..=127, &fmt);
            if r.changed() && !rig::slider_change_is_primary(ui, &r) {
                v = value;
            }
            if limit < 127 {
                if r.changed() && v > limit {
                    v = limit;
                }
                let rect = r.rect;
                let hr = rect.height() / 2.5;
                let x = egui::lerp((rect.left() + hr)..=(rect.right() - hr), limit as f32 / 127.0);
                let p = ui.painter();
                p.rect_filled(
                    egui::Rect::from_min_max(egui::pos2(x, rect.center().y - 3.0), egui::pos2(rect.right() - hr, rect.center().y + 3.0)),
                    2.0,
                    theme::BG.gamma_multiply(0.85),
                );
                p.line_segment([egui::pos2(x, rect.top() + 1.0), egui::pos2(x, rect.bottom() - 1.0)], egui::Stroke::new(2.0_f32, theme::WARN));
                r = r.on_hover_text(format!("Stops at {}: the delay memory the other delay leaves free", fmt(limit)));
            }
            if typed {
                r.mark_changed();
            }
            if typed || (v != value && rig::slider_change_is_primary(ui, &r)) {
                out.push(Intent::Tonex(TonexIntent::SetFxParam { block, pidx, value: v }));
            }
            midi_menu::attach_with_published(&r, fx_target.clone(), out, |ui, out| {
                knob_menu::menu_section(ui, block, pidx, label, out);
                ui.separator();
            });
            if let Some(lbl_r) = lbl_r_opt {
                midi_menu::attach_with_published(&lbl_r, fx_target.clone(), out, |ui, out| {
                    knob_menu::menu_section(ui, block, pidx, label, out);
                    ui.separator();
                });
            }
        });
        return;
    }
    adaptive::row(ui, |ui| {
        let lbl_r = rig::unsaved::setting_label(ui, 128.0, label, 12.0, saved.map(&fmt).as_deref());
        // Right-click on either parameter name or slider opens Pedal knob menu — primary_slider
        // keeps the widget enabled while ignoring non-primary pointer buttons (#9).
        let mut r = ui.add(rig::primary_slider(ui, &mut v, 0..=127).show_value(false));
        if let Some(sv) = saved {
            rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
        }
        rig::reset_on_double_click(ui, &mut r, &mut v, def_v.min(limit));
        apply_wheel_u8_distinct(ui, &mut r, &mut v, 0..=127, &fmt);
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            v = value;
        }
        if limit < 127 {
            if r.changed() && v > limit {
                v = limit;
            }
            let rect = r.rect;
            let hr = rect.height() / 2.5; /* egui's slider handle radius: the rail ends this far in */
            let x = egui::lerp((rect.left() + hr)..=(rect.right() - hr), limit as f32 / 127.0);
            let p = ui.painter();
            p.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x, rect.center().y - 3.0), egui::pos2(rect.right() - hr, rect.center().y + 3.0)),
                2.0,
                theme::BG.gamma_multiply(0.85),
            );
            p.line_segment([egui::pos2(x, rect.top() + 1.0), egui::pos2(x, rect.bottom() - 1.0)], egui::Stroke::new(2.0_f32, theme::WARN));
            r = r.on_hover_text(format!("Stops at {}: the delay memory the other delay leaves free", fmt(limit)));
        }
        let typed = rig::typable_u8(ui, ("fx", block, pidx), 64.0, &mut v, 0..=limit, &fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
        if typed {
            r.mark_changed();
        }
        if typed || (v != value && rig::slider_change_is_primary(ui, &r)) {
            out.push(Intent::Tonex(TonexIntent::SetFxParam { block, pidx, value: v }));
        }
        knob_menu::badge(ui, block, pidx, label);
        midi_menu::badge_published(ui, &fx_target);
        for resp in [&r, &lbl_r] {
            midi_menu::attach_with_published(resp, fx_target.clone(), out, |ui, out| {
                knob_menu::menu_section(ui, block, pidx, label, out);
                ui.separator();
            });
        }
    });
}

/// Exact firmware NAM Align Delay: 0..80 = 0.00..5.00 ms fine phase align (3 samples/step);
/// 81..127 = 5.7..40.0 ms Haas / ADT doubling in SDRAM.
fn nam_align_ms_fmt(cc: u8) -> String {
    if cc == 0 {
        "0.00 ms".into()
    } else if cc <= 80 {
        format!("{:.2} ms", cc as f32 * (5.0 / 80.0))
    } else {
        let ms = 5.0 + ((cc - 80) as f32 * (35.0 / 47.0));
        format!("{ms:.1} ms")
    }
}

/// Exact firmware `input_gain_curve` calibrated in dB (-12.0 dB .. +12.0 dB, 0.0 dB at CC 64).
fn nam_input_db_fmt(cc: u8) -> String {
    if cc == 64 {
        return "0.0 dB".into();
    }
    let norm = cc as f32 / 127.0;
    let gain = if norm <= 0.5 {
        0.25 + norm * 1.5
    } else {
        let t = (norm - 0.5) * 2.0;
        1.0 + t * t * 3.0
    };
    let db = 20.0 * gain.log10();
    if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{db:+.1} dB") }
}

/// Exact firmware NAM block Output Level calibrated in dB (`cc * 2 / 127`, 0.0 dB at CC 64, +6.0 dB at 127).
fn nam_output_db_fmt(cc: u8) -> String {
    if cc == 0 {
        return "Mute".into();
    }
    if cc == 64 {
        return "0.0 dB".into();
    }
    let db = 20.0 * (cc as f32 / 64.0).log10();
    if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{db:+.1} dB") }
}

/// RC Booster tone knobs: ±15 dB, flat at CC 64 (the firmware's `(cc - 64) * 15 / 63`).
fn centered_15db_fmt(cc: u8) -> String {
    let db = (cc as f32 - 64.0) * (15.0 / 63.0);
    if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{db:+.1} dB") }
}

/// RC Booster Gain: 1 + 9 * g^2 (0 .. +20 dB), as the firmware sets it.
fn rc_gain_fmt(cc: u8) -> String {
    let g = cc as f32 / 127.0;
    format!("+{:.1} dB", 20.0 * (1.0 + 9.0 * g * g).log10())
}

/// Fuzz Face Bias: starved (gated, sputtery) below the middle, rounder above it.
fn fuzz_bias_fmt(cc: u8) -> String {
    match cc {
        0..=24 => format!("{}% Starved", pct(cc)),
        25..=52 => format!("{}% Gated", pct(cc)),
        53..=76 => format!("{}% Sweet spot", pct(cc)),
        _ => format!("{}% Round", pct(cc)),
    }
}

/// Feedbacker Level: 1.6 x (cc / 127)^2 of the note's level, as the firmware sets it.
fn feedback_level_fmt(cc: u8) -> String {
    let g = cc as f32 / 127.0;
    format!("{:.0}% of the note", 160.0 * g * g)
}

/// Feedbacker Onset: 100 ms * 2^(cc * 5 / 127), 0.1 .. 3.2 s.
fn feedback_onset_fmt(cc: u8) -> String {
    let ms = 100.0 * 2.0_f32.powf(cc as f32 * (5.0 / 127.0));
    if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
}

/// Feedbacker Sensitivity: the string may fade -12 .. -60 dB below its pick before it lets go.
fn feedback_sens_fmt(cc: u8) -> String {
    format!("until {:.0} dB", -12.0 - 48.0 * cc as f32 / 127.0)
}

fn pct(cc: u8) -> u32 {
    (cc as u32 * 100 + 63) / 127
}

/// Symmetric ±12 dB readout with exact `0.0 dB` at CC 64 (fixes `+0.1 dB` rounding at midpoint).
fn centered_12db_fmt(cc: u8) -> String {
    if cc == 64 {
        return "0.0 dB".into();
    }
    let db = if cc < 64 {
        (cc as f32 - 64.0) * (12.0 / 64.0)
    } else {
        (cc as f32 - 64.0) * (12.0 / 63.0)
    };
    if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{db:+.1} dB") }
}

/// Real-unit formatter for any block parameter `(blk, pidx)` at MIDI value `v`, shared between
/// the main Block Inspector and Modular Stage View.
pub(super) fn format_fx_param(tonex: &TonexManager, blk: usize, pidx: usize, v: u8) -> String {
    let model = tonex.fx.get(blk).map_or(0, |b| b.model);
    let eff = fx_effective_block(blk, model);
    let sub_m = fx_sub_model(blk, model);
    match eff {
        FX_GATE => {
            let v143 = tonex.supports_v143();
            match pidx {
                0 if v143 => format!("{:.0} dB", pod_midi::tonex::gate_thresh_db(v)),
                0 => format!("{:.0} dB", -80.0 + v as f32 * (60.0 / 127.0)),
                1 if sub_m == 2 => {
                    if v >= 127 {
                        "inf:1".into()
                    } else {
                        let n = v as f32 / 126.0;
                        let r = if v143 { 1.2 + n * n * 18.8 } else { 1.5 + n * n * 18.5 };
                        format!("{r:.1}:1")
                    }
                }
                1 if sub_m == pod_midi::tonex::FXGATE_SOFT => format!("{:.0} ms", 40.0 + v as f32 * (760.0 / 127.0)),
                1 => format!("{:.0} ms", 20.0 + v as f32 * (480.0 / 127.0)),
                2 if sub_m == 2 => {
                    let max_db = if v143 { 30.0 } else { 20.0 };
                    format!("{:.1} dB", v as f32 * (max_db / 127.0))
                }
                2 if sub_m == pod_midi::tonex::FXGATE_SOFT => pct_fmt(v),
                2 => format!("{:.0} ms", v as f32 * (148.0 / 127.0)),
                3 if sub_m == 2 => {
                    let exp = if v143 { 8.96578 } else { 6.90689 };
                    let ms = 2.0_f32.powf(v as f32 * (exp / 127.0));
                    if ms < 10.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
                }
                3 if sub_m == pod_midi::tonex::FXGATE_SOFT => {
                    if v == 0 {
                        "Mute".into()
                    } else {
                        format!("{:.1} dB", 20.0 * (v as f32 * (0.50 / 127.0)).log10())
                    }
                }
                3 => if v == 0 { "Mute".into() } else { format!("{}%", pct(v)) },
                _ => pct_fmt(v),
            }
        },
        FX_COMP => pod_midi::tonex_comp::comp_readout(sub_m, pidx, v),
        FX_NAM1 | FX_NAM2 => match (pidx, model) {
            (0, 0) => nam_input_db_fmt(v),
            (1, 0) => nam_output_db_fmt(v),
            (2, 0) => pct_fmt(v),
            (3, 0) => nam_align_ms_fmt(v),
            (2, _) => {
                let c = (v as i32) - 64;
                if c.abs() <= 2 { "Stock".into() } else if c < 0 { format!("Warm {c}") } else { format!("Bright +{c}") }
            }
            (3, _) => centered_12db_fmt(v),
            _ => pct_fmt(v),
        },
        FX_CAB1 | FX_CAB2 => match pidx {
            2 => centered_12db_fmt(v),
            3 => if v == 0 { "0.0 ms".into() } else { format!("{:.2} ms", v as f32 * (5.0 / 127.0)) },
            _ => pct_fmt(v),
        },
        FX_MOD if sub_m == pod_midi::tonex::FXMOD_MODERN_STEREO => match pidx {
            0 => {
                let ms = pod_midi::tonex::stereo_delay_ms(true, v);
                if ms < 10.0 { format!("{ms:.2} ms") } else { format!("{ms:.1} ms") }
            }
            1 => format!("{:.0}%", pod_midi::tonex::stereo_unit_cc(v) * 100.0),
            2 => format!("{:.0} Hz", 20.0 + 380.0 * pod_midi::tonex::stereo_unit_cc(v)),
            3 => {
                let hz = pod_midi::tonex::stereo_hicut_hz(v);
                if hz >= 10_000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{:.2} kHz", hz / 1000.0) }
            }
            _ => pct_fmt(v),
        },
        FX_MOD if sub_m == pod_midi::tonex::FXMOD_CLASSIC_STEREO => match pidx {
            0 => {
                let ms = pod_midi::tonex::stereo_delay_ms(false, v);
                if ms < 10.0 { format!("{ms:.2} ms") } else { format!("{ms:.1} ms") }
            }
            1 => ["None", "Left", "Right", "Both"][((v as usize * 3 + 63) / 127).min(3)].into(),
            2 | 3 => format!("{:.0}%", pod_midi::tonex::stereo_unit_cc(v) * 100.0),
            _ => pct_fmt(v),
        },
        FX_MOD if sub_m == pod_midi::tonex::FXMOD_STEREO_EXPANDER => match pidx {
            0 => format!("{:.0}%", pod_midi::tonex::stereo_expander_width_pct(v)),
            _ => pct_fmt(v),
        },
        FX_MOD if pidx == 0 => format!("{:.2} Hz", tempo::mod_rate_hz(sub_m, v)),
        FX_MOD2 if sub_m == pod_midi::tonex::FXMOD2_SLICER => match pidx {
            0 => format!("{:.2} Hz", tempo::mod2_rate_hz(sub_m, v)),
            3 => format!("P{}", ((v as u32 * 15 + 63) / 127).min(15) + 1),
            _ => pct_fmt(v),
        },
        FX_MOD2 if pidx == 0 => format!("{:.2} Hz", tempo::mod2_rate_hz(sub_m, v)),
        FX_DELAY => match pidx {
            0 => {
                let ms = if tonex.sdram_delay_supported() {
                    pod_midi::tonex::delay_time_ms_sdram(sub_m, v)
                } else {
                    pod_midi::tonex::delay_time_ms(sub_m, v)
                };
                format!("{ms:.0} ms")
            }
            1 => format!("{:.0}%", v as f32 * (if sub_m == 5 { 50.0 } else { 96.0 } / 127.0)),
            _ => pct_fmt(v),
        },
        FX_PITCH => match (sub_m, pidx) {
            (3, 0) => format!("+/-{:.0}c", 5.0 + v as f32 * (30.0 / 127.0)),
            (4, 0) => format!("{:+.1} st", whammy_semi(v)),
            (5, 0) => {
                let d = (v as u32 * 12 + 63) / 127;
                if d == 0 { "Std (0)".into() } else { format!("-{d} st") }
            }
            (5, 1) => format!("{:.0} ms", (512.0 + v as f32 * (1024.0 / 127.0)) / 48.0),
            (6, 0) => ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"]
                [((v as usize * 11 + 63) / 127).min(11)]
                .into(),
            (6, 1) => ["Major", "Nat Minor", "Harm Minor", "Dorian", "Mixolydian", "Pent Minor"]
                [((v as usize * 5 + 63) / 127).min(5)]
                .into(),
            (6, 2) => ["-6th", "-5th", "-4th", "-3rd", "+3rd", "+4th", "+5th", "+6th"]
                [((v as usize * 7 + 63) / 127).min(7)]
                .into(),
            (x, 0) if x == pod_midi::tonex::PITCH_GLIDE => {
                let st = (((v as f32 * 48.0 + 63.5) / 127.0) as i32 - 24).clamp(-24, 24);
                format!("{st:+} st")
            }
            (x, 1 | 2) if x == pod_midi::tonex::PITCH_GLIDE => {
                let t = v as f32 / 127.0;
                let ms = 5.0 + 1995.0 * t * t;
                if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.2} s", ms / 1000.0) }
            }
            _ => pct_fmt(v),
        },
        FX_FILTER => match (sub_m, pidx) {
            (4, 0) => format!("{:.2} Hz", tempo::filter_lfo_hz(v)),
            (5, 0) => format!("{:.0} Hz", 20.0 * 2.0_f32.powf(v as f32 * (7.965784 / 127.0))),
            (5, 2) => centered_12db_fmt(v),
            _ => pct_fmt(v),
        },
        FX_ACOUSTIC => match pidx {
            1 => if v < 64 { "Dark".into() } else if v > 64 { "Bright".into() } else { "Center".into() },
            3 => centered_12db_fmt(v),
            _ => pct_fmt(v),
        },
        FX_FREEZE => match (sub_m, pidx) {
            (pod_midi::tonex::FXFRZ_AUTO_SWELL, 1) => {
                let ms = 20.0 * 2.0_f32.powf(v as f32 * (6.643856 / 127.0));
                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
            }
            (pod_midi::tonex::FXFRZ_GRABBER, 0) => {
                let ms = 15.0 * 2.0_f32.powf(v as f32 * (6.058894 / 127.0));
                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
            }
            (pod_midi::tonex::FXFRZ_GRABBER, 1) => format!("{:+.1} st", -12.0 + v as f32 * (24.0 / 127.0)),
            (0 | 1, 0) => format!("{}%", (v as u32 * 150) / 127),
            (0 | 1, 1) => {
                let ms = 5.0 * 2.0_f32.powf(v as f32 * (8.2288 / 127.0));
                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
            }
            (0 | 1, 2) => {
                let ms = 20.0 * 2.0_f32.powf(v as f32 * (7.2288 / 127.0));
                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
            }
            _ => pct_fmt(v),
        },
        FX_DRIVE2 => match (sub_m, pidx) {
            (0, 0) => rc_gain_fmt(v),
            (0, 1 | 3) => centered_15db_fmt(v),
            (1 | 2, 1) => fuzz_bias_fmt(v),
            (pod_midi::tonex::FXDRV2_BITCRUSH, 0) => format!("{}-bit", 16u32.saturating_sub((v as u32 * 14 + 63) / 127).max(2)),
            (pod_midi::tonex::FXDRV2_BITCRUSH, 1) => {
                let hz = 48_000.0 * 2.0_f32.powf(v as f32 * (-6.321928 / 127.0));
                if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
            }
            (pod_midi::tonex::FXDRV2_BITCRUSH, 3) => {
                let hz = 600.0 * 2.0_f32.powf(v as f32 * (4.736966 / 127.0));
                if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
            }
            (pod_midi::tonex::FXDRV2_SAG, 2) => format!("{:.0} ms", 10.0 * 2.0_f32.powf(v as f32 * (6.321928 / 127.0))),
            _ => pct_fmt(v),
        },
        FX_FEEDBACK => match pidx {
            0 => feedback_level_fmt(v),
            1 => feedback_onset_fmt(v),
            2 => feedback_sens_fmt(v),
            _ => pct_fmt(v),
        },
        FX_DYNEQ => match (sub_m, pidx) {
            (pod_midi::tonex::FXEXT_DYNEQ, 1 | 2) => centered_12db_fmt(v),
            (pod_midi::tonex::FXEXT_LOFI_DELAY, 0) => {
                let ms = tempo::lofi_delay_ms(v);
                if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else { format!("{ms:.0} ms") }
            }
            (pod_midi::tonex::FXEXT_LOFI_DELAY, 1) => format!("{}%", (v as u32 * 95) / 127),
            (pod_midi::tonex::FXEXT_LOFI_DELAY, 2) => {
                if v <= 42 { "Crush".into() } else if v <= 84 { "Pitch".into() } else { "Stutter".into() }
            }
            (pod_midi::tonex::FXEXT_LOFI_REVERB, 0) => format!("{:.2} s", 0.4 + v as f32 * (9.6 / 127.0)),
            (pod_midi::tonex::FXEXT_RESONATOR, 1) => {
                const NOTES: [&str; 24] = [
                    "C2", "C#2", "D2", "D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2",
                    "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3",
                ];
                NOTES[((v as usize * 23 + 63) / 127).min(23)].into()
            }
            (pod_midi::tonex::FXEXT_FB_LOOPER, 1) => format!("{:.0} ms", 2.0 * 2.0_f32.powf(v as f32 * (7.965784 / 127.0))),
            (pod_midi::tonex::FXEXT_DOUBLER, 0) => format!("{:.2} ms", pod_midi::tonex::doubler_spread_ms(v)),
            (pod_midi::tonex::FXEXT_DOUBLER, 1) => format!("{:+.1} dB", pod_midi::tonex::doubler_level_db(v)),
            (pod_midi::tonex::FXEXT_DOUBLER, 2) => if v < 64 { "Clean In".into() } else { "Block In".into() },
            _ => pct_fmt(v),
        },
        _ => pct_fmt(v),
    }
}

fn cc_slider(ui: &mut egui::Ui, label: &str, cc: u8, value: u8, midi: Midi, out: &mut Vec<Intent>) {
    cc_slider_fmt(ui, label, cc, value, pct_fmt, midi, out);
}

fn cc_slider_fmt(
    ui: &mut egui::Ui,
    label: &str,
    cc: u8,
    value: u8,
    fmt: impl Fn(u8) -> String,
    midi: Midi,
    out: &mut Vec<Intent>,
) {
    let mut v = value;
    adaptive::row(ui, |ui| {
        let knob = unsaved::cc_setting(cc)
            .or_else(|| (cc == CC_VOLUME).then_some((KNOB_BLK_EXT as usize, KNOB_EXT_VOLUME as usize)))
            .or_else(|| (cc == tonex_out::PARAM_OUT_LEVEL_L).then_some((KNOB_BLK_EXT as usize, KNOB_EXT_OUT_LEVEL_L as usize)))
            .or_else(|| (cc == tonex_out::PARAM_OUT_LEVEL_R).then_some((KNOB_BLK_EXT as usize, KNOB_EXT_OUT_LEVEL_R as usize)));
        if let Some((block, pidx)) = knob {
            knob_menu::remember_setting_name(ui.ctx(), block, pidx, label);
        }
        let saved = unsaved::saved_cc(ui.ctx(), cc, value);
        let lbl_r = rig::unsaved::setting_label(ui, 128.0, label, 12.0, saved.map(&fmt).as_deref());
        // Right-click on either parameter name or slider opens MIDI / Pedal knob menu — primary_slider
        // keeps the widget enabled while ignoring non-primary pointer buttons (#9).
        let mut r = ui.add(rig::primary_slider(ui, &mut v, 0..=127).show_value(false));
        if cc == CC_VOLUME {
            let tip = if knob_menu::has_exp_pedal(ui.ctx()) {
                "Final Output block Master Volume (default target for TONEX Pedal EXT CONTROL expression pedal)"
            } else {
                "Final Output block Master Volume"
            };
            r = r.on_hover_text(tip);
        }
        if let Some(sv) = saved {
            rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
        }
        let def_cc = match cc {
            CC_HP_BOOST => 0,
            tonex_out::PARAM_OUT_LEVEL_L | tonex_out::PARAM_OUT_LEVEL_R => tonex_out::OUT_LR_UNITY_CC,
            _ => 64,
        };
        rig::reset_on_double_click(ui, &mut r, &mut v, def_cc);
        apply_wheel_u8_distinct(ui, &mut r, &mut v, 0..=127, &fmt);
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            v = value;
        }
        let typed = rig::typable_u8(ui, ("cc", cc), 64.0, &mut v, 0..=127, &fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
        if typed {
            r.mark_changed();
        }
        if typed || (v != value && rig::slider_change_is_primary(ui, &r)) {
            out.push(Intent::Tonex(TonexIntent::SetCc { cc, value: v }));
        }
        if let Some((block, pidx)) = knob {
            knob_menu::badge(ui, block, pidx, label);
        }
        midi_menu::badge_published(ui, &Target::TonexParam { cc });
        for resp in [&r, &lbl_r] {
            midi_menu::attach_with(resp, Target::TonexParam { cc }, midi, out, |ui, out| {
                if let Some((block, pidx)) = knob {
                    knob_menu::menu_section(ui, block, pidx, label, out);
                    ui.separator();
                }
            });
        }
    });
}

/// The knob lock (Pedal Lock) on the play bar, so it's seen at a glance: the pedal's knobs do
/// nothing, for a pedal driven over MIDI. Shows what the pedal reports; a click flips it, a
/// right-click maps a key or MIDI button to it (a toggle, as on the pedal).
fn pedal_lock_button(ui: &mut egui::Ui, tonex: &TonexManager, midi: Midi, out: &mut Vec<Intent>) {
    use pod_midi::tonex::CC_PEDAL_LOCK;
    let fw = tonex.pedal_fw();
    let on = tonex.pedal_lock.is_on();
    let text = RichText::new(if on { "Knobs Locked" } else { "Knob Lock: OFF" }).size(11.5);
    let text = if on { text.strong().color(theme::WARN) } else { text.color(theme::MUTED) };
    // The full-size TONEX Pedal: 5 knobs and the PARAMETER encoder; its PARAMETER push toggles the
    // lock and the display shows it (fw v1.3.74-pedal.7+).
    let is_pedal = tonex.is_tonex_pedal();
    let (what, others, touched, on_pedal) = if is_pedal {
        (
            "the pedal's 5 knobs and the PARAMETER encoder do nothing",
            "The footswitches work as usual",
            "A turned knob shows LOCKED on the display.",
            "On the pedal: hold the PARAMETER push for 3 seconds to lock or unlock.",
        )
    } else if fw.knob_lock() {
        (
            "the pedal's 4 knobs do nothing",
            "ALT and the footswitch work as usual",
            "A turned knob blinks the pedal's lights red.",
            "On the pedal: hold ALT for 3 seconds to lock or unlock (the lights blink red / green).",
        )
    } else {
        // v1.3.70-73: the same value is their "Knobs & ALT" level.
        (
            "the pedal's 4 knobs and ALT do nothing",
            "The footswitch works as usual",
            "A turned knob blinks the pedal's lights red.",
            "On the pedal: hold ALT for 3 seconds to unlock. Firmware v1.3.74 or newer locks only the knobs, \
             and the same hold locks them too.",
        )
    };
    let resp = ui
        .add_enabled(fw.pedal_lock(), egui::Button::new(text))
        .on_hover_text(format!(
            "Knob lock: {what}, so a knob brushed with a foot changes nothing. {others}, \
             and your MIDI controller and this app still change everything. {touched} The pedal keeps \
             it across power cycles. {on_pedal} · right-click: Map Key / MIDI"
        ))
        .on_disabled_hover_text("Knob lock needs pedal firmware v1.3.70 or newer.");
    if resp.clicked() {
        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_PEDAL_LOCK, value: tonex.pedal_lock.flipped().value() }));
    }
    midi_menu::attach(&resp, Target::TonexKnobLock, midi, out);
}

fn level_meter(ui: &mut egui::Ui, label: &str, peak: f32, active: bool) {
    rig::level_meter(ui, label, peak, active);
}

fn show_pc_audio_section(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    crate::mic_permission::note(ui, &format!("hear the {pedal} and re-amp through it"));
    let mut dual_cfg = tonex.audio.to_dual_rig_config();
    let telemetry = tonex.audio_telemetry();
    let labels = AudioPanelLabels {
        rig_name: "ToneX",
        id_salt: "tonex",
        left_mono_label: "Left (Wet) Centered",
        right_mono_label: "Right (Dry) Centered",
        show_reamp_send: true,
        show_engine_controls: true,
    };
    let resp = show_dual_rig_panel(
        ui,
        &labels,
        &mut dual_cfg,
        &telemetry,
        &tonex.output_devices,
        &tonex.input_devices,
    );
    if resp.config_changed {
        let mut next = tonex.audio.clone();
        next.apply_dual_rig_config(&dual_cfg);
        out.push(Intent::Tonex(TonexIntent::SetAudioConfig(next)));
    }
    if resp.refresh_requested {
        out.push(Intent::Tonex(TonexIntent::RefreshAudioDevices));
    }
}

/// Front-view speaker cone mic geometry:
/// - `pos_cc` (0..=127) slides the capsule horizontally outward from dust cap (`0`) to edge (`127`).
/// - `dist_cc` (0..=127) pulls the mic straight back toward the viewer, so `y` stays fixed on the
///   cone (`center.y + side * 10.0`) and only `scale` grows (`1.0` close -> `1.9` far).
fn cab_mic_visual_pos(center: egui::Pos2, r_outer: f32, pos_cc: u8, dist_cc: u8, side: f32) -> (egui::Pos2, f32) {
    let frac = pos_cc as f32 / 127.0;
    let df = dist_cc as f32 / 127.0;
    let scale = 1.0 + 0.9 * df;
    let mx = center.x + side * (frac * (r_outer - 8.0));
    let my = center.y + side * 10.0;
    (pos2(mx, my), scale)
}

/// One pointer step on the front-view speaker cone: horizontal position maps directly to `pos_cc`,
/// while vertical drag delta adjusts `dist_f` relatively so plain clicks never jump distance.
fn cab_mic_drag_step(
    center: egui::Pos2,
    r_outer: f32,
    cone_height: f32,
    ptr_x: f32,
    delta_y: f32,
    side: f32,
    dist_f: f32,
) -> (u8, f32) {
    let pos_cc = (((ptr_x - center.x) * side / (r_outer - 8.0)).clamp(0.0, 1.0) * 127.0).round() as u8;
    let next_dist = if delta_y.abs() > 0.0 {
        (dist_f + (delta_y / cone_height.max(1.0)) * 127.0).clamp(0.0, 127.0)
    } else {
        dist_f.clamp(0.0, 127.0)
    };
    (pos_cc, next_dist)
}

/// Center-anchored continuous Whammy Pitch Shift mapping (FW v1.3.62):
/// `0 -> -12.0 st`, `64 -> 0.0 st`, `127 -> +12.0 st`.
fn whammy_semi(v: u8) -> f32 {
    if v < 64 {
        (v as i32 - 64) as f32 * (12.0 / 64.0)
    } else {
        (v as i32 - 64) as f32 * (12.0 / 63.0)
    }
}

/// Compact per-block NAM metadata calibration controls (FW v1.3.62+):
/// Independent `Input Cal` toggle (`12.0 - input_level_dbu`) and 3-way `Output` mode
/// (`Raw` | `Norm` (-18 - LUFS) | `Cal` (output_level_dbu - 12.0)), running in a separate
/// firmware gain stage so manual Input Gain and Output Level knobs stay untouched.
/// Cached disk lookup for TONE3000 `.tone3000.json` sidecar provenance (#48) so drawing at 60 fps
/// never performs per-frame file I/O.
fn cached_tone3000_provenance(path: &str) -> Option<pod_tone3000::api::Provenance> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<pod_tone3000::api::Provenance>>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().ok()?;
    if let Some(cached) = guard.get(path) {
        return cached.clone();
    }
    let val = pod_tone3000::api::provenance(std::path::Path::new(path));
    if guard.len() > 256 {
        guard.clear();
    }
    guard.insert(path.to_string(), val.clone());
    val
}

/// Full capture name + TONE3000 tone/creator summary for chain-tile hover tooltips (#48).
fn nam_capture_summary(tonex: &TonexManager, is_n1: bool) -> Option<String> {
    let shown = tonex.nam_in(tonex.active_slot as usize, if is_n1 { 0 } else { 1 });
    let (path, stored_name, ready) = if is_n1 {
        (shown.path.as_deref(), shown.name.as_str(), tonex.is_connected() && tonex.nam1_ready)
    } else {
        (shown.path.as_deref(), shown.name.as_str(), tonex.nam2_ready)
    };
    if let Some(p) = path {
        let fname = std::path::Path::new(p).file_name().and_then(|s| s.to_str()).unwrap_or(p);
        let stem = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or(fname);
        if let Some(prov) = cached_tone3000_provenance(p) {
            let creator = prov.creator.trim();
            let title = prov.title.trim();
            let by = if creator.is_empty() { String::new() } else { format!(" by {creator}") };
            if !title.is_empty() && !title.eq_ignore_ascii_case(stem) {
                return Some(format!("Capture: {stem}\nTONE3000: {title}{by}"));
            }
            if !title.is_empty() {
                return Some(format!("Capture: {title}{by}"));
            }
        }
        return Some(format!("Capture: {fname}"));
    }
    if !stored_name.is_empty() {
        return Some(format!("Capture: {stored_name} (on pedal)"));
    }
    if ready && is_n1 {
        return Some("Capture loaded on pedal".into());
    }
    None
}

/// Full capture name + TONE3000 tone/model provenance header inside the Amp/NAM 1 & 2 editor (#48).
fn show_nam_capture_banner(
    ui: &mut egui::Ui,
    path: Option<&str>,
    stored_name: &str,
    meta_note: &str,
    ready: bool,
    is_n1: bool,
) {
    ui.horizontal_wrapped(|ui| {
        if let Some(p) = path {
            let fname = std::path::Path::new(p).file_name().and_then(|s| s.to_str()).unwrap_or(p);
            let stem = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or(fname);
            let prov = cached_tone3000_provenance(p);
            if let Some(ref prov) = prov {
                let title = prov.title.trim();
                let creator = prov.creator.trim();
                if !title.is_empty() {
                    let by = if creator.is_empty() { String::new() } else { format!(" by {creator}") };
                    let headline = if title.eq_ignore_ascii_case(stem) {
                        format!("TONE3000: {title}{by}")
                    } else {
                        format!("TONE3000: {title}{by} · {fname}")
                    };
                    ui.add(egui::Label::new(RichText::new(headline).size(11.5).strong().color(theme::TEXT)).wrap())
                        .on_hover_text(p);
                } else {
                    ui.add(egui::Label::new(RichText::new(format!("Capture: {fname}")).size(11.5).strong().color(theme::TEXT)).wrap())
                        .on_hover_text(p);
                }
            } else {
                let col = if is_n1 { theme::TEXT } else { theme::OK };
                ui.add(egui::Label::new(RichText::new(format!("Capture: {fname}")).size(11.5).strong().color(col)).wrap())
                    .on_hover_text(p);
            }
        } else if !stored_name.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Capture: {stored_name} (on pedal)")).size(11.5).strong().color(theme::OK),
                )
                .wrap(),
            );
        } else if ready {
            let txt = if is_n1 { "Capture loaded on pedal" } else { "NAM 2 loaded in hardware RAM" };
            inline_label(ui, RichText::new(txt).size(11.0).color(theme::OK));
        } else if is_n1 {
            inline_label(ui, RichText::new("Built-in Factory A2-Lite capture").size(11.0).color(theme::MUTED));
        } else {
            ui.add(egui::Label::new(RichText::new("Empty - load a .nam capture above OR pick any of the 16 built-in Amps!").size(11.0).color(theme::MUTED)).wrap());
        }
        if !meta_note.is_empty() {
            inline_label(ui, RichText::new(format!("· {meta_note}")).size(11.0).color(theme::OK));
        }
    });
}

/// Said wherever a pedal's NAM reference levels are the ToneX One's, not its own.
const NOT_MEASURED: &str = "\n\nNot measured on this pedal yet: it uses the ToneX One's levels for now, so the result can be off by a few dB.";

fn show_nam_cal_controls(
    ui: &mut egui::Ui,
    unit: usize,
    cal: pod_midi::tonex::TonexNamCalUnit,
    refs: pod_midi::tonex::LevelRef,
    lufs: Option<f32>,
    in_dbu: Option<f32>,
    out_dbu: Option<f32>,
    out: &mut Vec<Intent>,
) {
    use pod_midi::tonex::{nam_in_cal_db10, nam_out_cal_db10, nam_out_norm_db10, TonexNamOutMode};

    // Two labelled lines (Gear Forum: "[x] Input Cal  Output: Raw Norm Cal" on one line read as
    // one control): the input stage's switch, then the output stage's three modes.
    let label_w = openrig_core::widgets::form_label_width(ui, &["Input level", "Output level"]) + 10.0;
    openrig_core::widgets::form_row(ui, label_w, "Input level", |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let mut in_on = cal.in_cal_on;
        let in_delta = in_dbu.map(|d| nam_in_cal_db10(refs, d) as f32 * 0.1);
        let in_lbl = match (in_on, in_delta) {
            (true, Some(d)) => format!("Input Cal ({d:+.1} dB)"),
            (true, None) => "Input Cal (no meta)".to_string(),
            (false, _) => "Input Cal".to_string(),
        };
        let r_in = refs.input_dbu;
        let mut in_tip = match in_dbu {
            Some(d) => format!(
                "Compensate capture input_level_dbu ({d:+.1} dBu) against the pedal's {r_in:+.1} dBu input reference ({:+.1} dB) in a separate stage without moving Input Gain.",
                nam_in_cal_db10(refs, d) as f32 * 0.1
            ),
            None => format!("Compensate capture input_level_dbu against the pedal's {r_in:+.1} dBu input reference (0.0 dB when capture has no input_level_dbu metadata)."),
        };
        if !refs.measured {
            in_tip.push_str(NOT_MEASURED);
        }
        let in_color = if in_on { theme::OK } else { theme::MUTED };
        if ui
            .checkbox(&mut in_on, RichText::new(in_lbl).size(11.0).color(in_color))
            .on_hover_text(in_tip)
            .changed()
        {
            out.push(Intent::Tonex(TonexIntent::SetNamCalUnit {
                unit,
                in_cal_on: in_on,
                out_mode: cal.out_mode,
            }));
        }
    });
    openrig_core::widgets::form_row(ui, label_w, "Output level", |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let modes = [
            (
                TonexNamOutMode::Raw,
                "Raw (0.0 dB metadata compensation; manual Output Level only).".to_string(),
            ),
            (
                TonexNamOutMode::Normalized,
                match lufs {
                    Some(l) => format!(
                        "Normalized to -18.0 dB LUFS ({:+.1} dB from loudness {l:.1} dB) in a separate stage without moving Output Level.",
                        nam_out_norm_db10(l) as f32 * 0.1
                    ),
                    None => "Normalized to -18.0 dB LUFS (0.0 dB when capture has no loudness metadata).".to_string(),
                },
            ),
            (
                TonexNamOutMode::Calibrated,
                match out_dbu {
                    Some(d) => format!(
                        "Calibrated using output_level_dbu ({d:+.1} dBu vs {:+.1} dBu ref -> {:+.1} dB) in a separate stage without moving Output Level.{}",
                        refs.output_dbu,
                        nam_out_cal_db10(refs, d) as f32 * 0.1,
                        if refs.measured { "" } else { NOT_MEASURED }
                    ),
                    None => format!(
                        "Calibrated using capture output_level_dbu vs {:+.1} dBu reference (0.0 dB when capture has no output_level_dbu metadata).{}",
                        refs.output_dbu,
                        if refs.measured { "" } else { NOT_MEASURED }
                    ),
                },
            ),
        ];
        for (m, tip) in modes {
            let selected = cal.out_mode == m;
            let resp = openrig_core::widgets::choice_chip(ui, selected, RichText::new(m.short_label()).size(11.0), theme::CYAN)
                .on_hover_text(tip);
            if resp.clicked() && !selected {
                out.push(Intent::Tonex(TonexIntent::SetNamCalUnit {
                    unit,
                    in_cal_on: cal.in_cal_on,
                    out_mode: m,
                }));
            }
        }
        if cal.out_mode != TonexNamOutMode::Raw {
            let db = cal.out_db10 as f32 * 0.1;
            inline_label(ui, RichText::new(format!("({db:+.1} dB)")).size(10.5).color(theme::OK));
        }
    });
}

mod extra_rows;
#[cfg(test)]
mod page_tests;

#[cfg(test)]
mod swap_tests;

#[cfg(test)]
mod tests {
    /// The setlist menu opened with `first` setlists, closed, and opened again with `then`: how
    /// many of its rows are inside its visible part (the app's spacing, where a row more doesn't
    /// fit into the slack of the old size).
    fn setlist_rows_shown_after(first: usize, then: usize) -> usize {
        use eframe::egui::{self, pos2, vec2, Event, PointerButton, Rect};
        let ctx = egui::Context::default();
        let mut button = Rect::NOTHING;
        let mut shown = 0usize;
        let frame = |n: usize, events: Vec<Event>, button: &mut Rect, shown: &mut usize| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                ctx.style_mut(|s| {
                    s.spacing.item_spacing = vec2(8.0, 8.0);
                    s.spacing.button_padding = vec2(10.0, 5.0);
                });
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = openrig_core::widgets::dynamic_combo_box(ui, "tonex_setlist_pick", n)
                        .selected_text("x")
                        .show_ui(ui, |ui| {
                            let clip = ui.clip_rect();
                            (0..n)
                                .filter(|i| {
                                    clip.contains_rect(ui.selectable_label(false, format!("Setlist {i}")).rect)
                                })
                                .count()
                        });
                    *button = r.response.rect;
                    *shown = r.inner.unwrap_or(0);
                });
            });
        };
        let click = |at: egui::Pos2| {
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };
        frame(first, vec![], &mut button, &mut shown);
        let at = button.center();
        frame(first, click(at), &mut button, &mut shown);
        for _ in 0..3 {
            frame(first, vec![], &mut button, &mut shown);
        }
        assert_eq!(shown, first, "the menu opens with all its rows");
        frame(first, click(at), &mut button, &mut shown); // closes
        frame(then, vec![], &mut button, &mut shown);
        frame(then, click(at), &mut button, &mut shown);
        for _ in 0..3 {
            frame(then, vec![], &mut button, &mut shown);
        }
        shown
    }

    /// A setlist added after the menu was first opened (a starter pack, "+") shows in it: the
    /// menu is not held to the height it had with fewer setlists.
    #[test]
    fn the_setlist_menu_shows_a_setlist_added_since_it_was_last_open() {
        assert_eq!(setlist_rows_shown_after(2, 3), 3);
        assert_eq!(setlist_rows_shown_after(3, 5), 5);
        assert_eq!(setlist_rows_shown_after(3, 2), 2);
    }
    #[test]
    fn add_block_disables_at_max_16_and_remove_block_menu_frees_slot() {
        use super::*;
        let ctx = egui::Context::default();
        let mut tonex = TonexManager::new(ctx.clone());
        for blk in 0..pod_midi::tonex::FX_NUM_BLOCKS {
            tonex.fx[blk].enabled = true;
            tonex.empty_blocks[blk] = false;
        }
        assert!(!tonex.has_free_flow_slot());

        let flow = TonexFlow {
            tonex: &tonex,
            midi: None,
            out: &mut Vec::new(),
        };
        let ca = flow.chain_actions(pod_midi::tonex::FX_GATE);
        assert!(ca.insert.is_empty(), "Insert After must be hidden at max 16 blocks");
        assert!(ca.remove, "Delete Block must stay available on active blocks");

        // Disabled + Add Block must not emit AddEmptyFlowBlock on click.
        let mut out = Vec::new();
        let next_t = std::cell::Cell::new(0.1_f64);
        let render = |m: &TonexManager, out: &mut Vec<Intent>, events| {
            let t = next_t.get() + 0.05;
            next_t.set(t);
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_add_block_button(ui, m, None, out);
                    });
                },
            )
        };
        let full_frame = render(&tonex, &mut out, vec![]);
        let add_pos = full_frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "+ Add Block" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("+ Add Block button");
        for pressed in [true, false] {
            let _ = render(
                &tonex,
                &mut out,
                vec![
                    egui::Event::PointerMoved(add_pos),
                    egui::Event::PointerButton {
                        pos: add_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(out.is_empty(), "disabled + Add Block must emit nothing (len={})", out.len());

        // Right-clicking a Signal Flow block exposes "Delete Block" which frees a slot.
        let mut flow_out = Vec::new();
        let mut render_flow = |events| {
            let t = next_t.get() + 0.05;
            next_t.set(t);
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 420.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_stage_signal_flow(ui, &tonex, &mut flow_out);
                    });
                },
            )
        };
        let _ = render_flow(vec![]);
        let f0 = render_flow(vec![]);
        let gate_pos = f0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Noise Gate" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Noise Gate tile");
        let _ = render_flow(vec![egui::Event::PointerMoved(gate_pos)]);
        let _ = render_flow(vec![egui::Event::PointerButton {
            pos: gate_pos,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        let _ = render_flow(vec![egui::Event::PointerButton {
            pos: gate_pos,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        let menu_frame = render_flow(vec![]);
        let rm_pos = menu_frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Delete Block" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("right-click menu must show Delete Block");
        let _ = render_flow(vec![
            egui::Event::PointerMoved(rm_pos),
            egui::Event::PointerButton {
                pos: rm_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ]);
        let _ = render_flow(vec![egui::Event::PointerButton {
            pos: rm_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        assert!(
            flow_out
                .iter()
                .any(|i| matches!(i, Intent::Tonex(TonexIntent::RemoveFlowBlock(b)) if *b == pod_midi::tonex::FX_GATE)),
            "clicking Delete Block must emit RemoveFlowBlock(FX_GATE), got len={}",
            flow_out.len()
        );

        tonex.apply(TonexIntent::RemoveFlowBlock(pod_midi::tonex::FX_GATE));
        assert!(tonex.has_free_flow_slot());
        out.clear();
        let f_re = render(&tonex, &mut out, vec![]);
        let add_pos2 = f_re
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "+ Add Block" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        for pressed in [true, false] {
            let _ = render(
                &tonex,
                &mut out,
                vec![
                    egui::Event::PointerMoved(add_pos2),
                    egui::Event::PointerButton {
                        pos: add_pos2,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(matches!(
            out.as_slice(),
            [Intent::Tonex(TonexIntent::AddEmptyFlowBlock { .. })]
        ));

        // Bypassed blocks also expose Delete Block in chain_actions.
        let flow_after = TonexFlow {
            tonex: &tonex,
            midi: None,
            out: &mut Vec::new(),
        };
        assert!(
            !tonex.fx[pod_midi::tonex::FX_GATE].enabled
                && flow_after.chain_actions(pod_midi::tonex::FX_GATE).remove,
            "Delete Block must be available on bypassed blocks too"
        );
    }

    #[test]
    fn signal_flow_delete_menu_on_bypassed_and_inspector_delete_button() {
        use super::*;
        let ctx = egui::Context::default();
        let mut tonex = TonexManager::new(ctx.clone());
        for b in 0..pod_midi::tonex::FX_NUM_BLOCKS {
            tonex.fx[b].enabled = false;
            tonex.empty_blocks[b] = false;
        }
        tonex.fx[pod_midi::tonex::FX_NAM1].enabled = true;
        tonex.selected_node = TonexSelection::Block(pod_midi::tonex::FX_NAM1);
        let next_t = std::cell::Cell::new(0.1_f64);

        // Right-clicking a bypassed block in Signal Flow (All view) still shows "Delete Block".
        let mut flow_out = Vec::new();
        let mut render_flow = |events| {
            let t = next_t.get() + 0.05;
            next_t.set(t);
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 420.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_stage_signal_flow(ui, &tonex, &mut flow_out);
                    });
                },
            )
        };
        let _ = render_flow(vec![]);
        let f0 = render_flow(vec![]);
        let gate_pos = f0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Noise Gate" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("bypassed Noise Gate tile");
        let _ = render_flow(vec![egui::Event::PointerMoved(gate_pos)]);
        let _ = render_flow(vec![egui::Event::PointerButton {
            pos: gate_pos,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        let _ = render_flow(vec![egui::Event::PointerButton {
            pos: gate_pos,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        let menu_frame = render_flow(vec![]);
        let popup_open = ctx.memory(|m| m.any_popup_open());
        let texts: Vec<String> = menu_frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Delete Block"),
            "right-click menu on bypassed block must show Delete Block (popup_open={popup_open}, gate_pos={gate_pos:?}, texts={texts:?})"
        );

        // Active block inspector card header shows "Delete" and emits RemoveFlowBlock.
        let mut card_out = Vec::new();
        let mut render_card = |events| {
            let t = next_t.get() + 0.05;
            next_t.set(t);
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = block_inspector_card(
                            ui,
                            &mut tonex,
                            pod_midi::tonex::FX_NAM1,
                            0,
                            None,
                            &mut card_out,
                        );
                    });
                },
            )
        };
        let c0 = render_card(vec![]);
        let del_pos = c0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Delete" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("active block inspector card must show Delete button");
        for pressed in [true, false] {
            let _ = render_card(vec![
                egui::Event::PointerMoved(del_pos),
                egui::Event::PointerButton {
                    pos: del_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        assert!(
            card_out.iter().any(
                |i| matches!(i, Intent::Tonex(TonexIntent::RemoveFlowBlock(b)) if *b == pod_midi::tonex::FX_NAM1)
            ),
            "clicking Delete in inspector must emit RemoveFlowBlock(FX_NAM1)"
        );
    }

    #[test]
    fn tuner_mute_shows_state_and_sends_cc() {
        use super::*;
        let ctx = egui::Context::default();
        let mut tonex = TonexManager::new(ctx.clone());
        for (muted, label, expected) in [(false, "Mute: OFF", 127), (true, "Mute: ON", 0)] {
            tonex.tuner_mute = muted;
            let mut out = Vec::new();
            let mut render = |events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| show_tuner_bar(ui, &tonex, &mut out));
            });
            let frame = render(vec![]);
            let pos = frame.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(s.shape.visual_bounding_rect().center()),
                _ => None,
            }).expect("mute button");
            for pressed in [true, false] {
                render(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                }]);
            }
            assert!(matches!(out.as_slice(), [Intent::Tonex(TonexIntent::SetCc {
                cc: CC_TUNER_MUTE, value
            })] if *value == expected));
        }
    }

    #[test]
    fn boost_fuzz_readouts_follow_the_firmware() {
        use super::{centered_15db_fmt, fuzz_bias_fmt, rc_gain_fmt};
        assert_eq!(centered_15db_fmt(64), "0.0 dB");
        assert_eq!(centered_15db_fmt(127), "+15.0 dB");
        assert_eq!(centered_15db_fmt(1), "-15.0 dB");
        assert_eq!(rc_gain_fmt(0), "+0.0 dB");
        assert_eq!(rc_gain_fmt(127), "+20.0 dB");
        assert!(fuzz_bias_fmt(0).ends_with("Starved") && fuzz_bias_fmt(64).ends_with("Sweet spot"));
    }

    #[test]
    fn feedbacker_readouts_follow_the_firmware() {
        use super::{feedback_level_fmt, feedback_onset_fmt, feedback_sens_fmt};
        assert_eq!(feedback_level_fmt(127), "160% of the note");
        assert_eq!(feedback_level_fmt(0), "0% of the note");
        assert_eq!(feedback_onset_fmt(0), "100 ms");
        assert_eq!(feedback_onset_fmt(127), "3.20 s");
        assert_eq!(feedback_sens_fmt(0), "until -12 dB");
        assert_eq!(feedback_sens_fmt(127), "until -60 dB");
    }

    use super::*;

    /// PEDAL OUTPUTS (#157): each row's name and its choices share one centre line with the
    /// NAM's "EQ block ->" link selects the EQ card (and scrolls to it); the NAM card's own
    /// click-to-focus must not take the selection back (Gear Forum, v1.5.12).
    #[test]
    fn the_nam_eq_link_selects_the_eq_card() {
        use crate::tonex::{TonexIntent, TonexSelection};
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fx[FX_NAM1].model = 0;
        tonex.selected_node = TonexSelection::Block(FX_NAM1);
        let eq = tonex
            .chain_order
            .iter()
            .map(|&b| b as usize)
            .find(|&b| fx_effective_block(b, tonex.fx[b].model) == FX_EQ)
            .expect("the chain has an EQ block");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 1600.0));
        let frame = |events: Vec<egui::Event>, tonex: &mut crate::tonex::TonexManager| {
            let mut out = Vec::new();
            let shapes = ctx
                .run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        block_inspector_card(ui, tonex, FX_NAM1, 0, None, &mut out);
                    });
                })
                .shapes;
            let link = shapes.iter().find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("EQ block") => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            });
            (out, link)
        };
        let _ = frame(vec![], &mut tonex);
        let (_, link) = frame(vec![], &mut tonex);
        let at = link.expect("the EQ link is drawn");
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let _ = frame(vec![egui::Event::PointerMoved(at)], &mut tonex);
        let _ = frame(vec![press(true)], &mut tonex);
        let (out, _) = frame(vec![press(false)], &mut tonex);
        let picked: Vec<_> = out.iter().filter_map(|i| match i {
            Intent::Tonex(TonexIntent::SelectNode(n)) | Intent::Tonex(TonexIntent::FocusCard(n)) => Some(*n),
            _ => None,
        }).collect();
        assert_eq!(picked, vec![TonexSelection::Block(eq)], "only the EQ card is selected");
    }

    /// shipped theme, and Global sits at the same x in both rows.
    #[test]
    fn output_mode_rows_line_up() {
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let tonex = crate::tonex::TonexManager::new(ctx.clone());
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let mut out = Vec::new();
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| show_output_modes(ui, &tonex, &mut out));
                })
                .shapes;
        }
        let texts: Vec<(String, egui::Pos2)> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            })
            .collect();
        let all = |n: &str| texts.iter().filter(|(t, _)| t == n).map(|(_, p)| *p).collect::<Vec<_>>();
        let (usb, hp) = (all("USB to computer")[0], all("Headphones / line out")[0]);
        for (i, name) in [usb, hp].iter().enumerate() {
            for item in ["Stereo wet", "None"] {
                let p = all(item)[i];
                assert!((p.y - name.y).abs() <= 0.5, "row {i}: {item:?} at {} vs name at {}", p.y, name.y);
            }
            // Global / Per-Preset: their own line under the modes (forum: they read as another mode).
            for item in ["Global", "Per-Preset"] {
                assert!(all(item)[i].y > name.y + 4.0, "row {i}: {item:?} sits under the modes");
            }
        }
        assert_eq!(all("Global")[0].x, all("Global")[1].x, "Global lines up in both rows");
        assert_eq!(all("Stereo wet")[0].x, all("Stereo wet")[1].x, "choices start at one x");
    }

    /// USB audio format (fw v1.3.53): both choices on the row's centre line, the active one
    /// selected, a click on the other sends the switch, and a Full-Speed link with UAC2 saved says why.
    #[test]
    fn usb_audio_format_row_shows_the_link_and_switches() {
        use pod_midi::tonex::{UsbAudioMode, UsbAudioReport, UsbAudioStats, UsbLink};
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fw_ver = Some((1, 3, 53));
        tonex.usb_audio = Some(UsbAudioReport {
            mode: UsbAudioMode::Uac2,
            link: UsbLink::Uac1,
            uac2_possible: true,
            stats: UsbAudioStats::default(),
        });
        let run = |click: Option<egui::Pos2>| {
            let mut out = Vec::new();
            let mut shapes = Vec::new();
            for frame in 0..3 {
                let mut input = egui::RawInput::default();
                if let (Some(p), 1) = (click, frame) {
                    input.events.push(egui::Event::PointerMoved(p));
                    input.events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
                    input.events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
                }
                shapes = ctx
                    .run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| show_output_modes(ui, &tonex, &mut out));
                    })
                    .shapes;
            }
            let texts: Vec<(String, egui::Pos2)> = shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                    _ => None,
                })
                .collect();
            (texts, out)
        };
        let (texts, out) = run(None);
        let at = |n: &str| texts.iter().find(|(t, _)| t == n).map(|(_, p)| *p).unwrap_or_else(|| panic!("{n:?} not drawn"));
        let (name, hs, fs) = (at(USB_AUDIO_LABEL), at("24-bit · High-Speed"), at("16-bit · Compatibility"));
        assert!((hs.y - name.y).abs() <= 0.5 && (fs.y - name.y).abs() <= 0.5, "one centre line");
        assert!(texts.iter().any(|(t, _)| t.contains("Full-Speed only")), "says why it runs 16-bit");
        assert!(out.is_empty());
        let (_, out) = run(Some(fs));
        assert!(
            matches!(out.as_slice(), [Intent::Tonex(TonexIntent::SetUsbAudioMode(UsbAudioMode::Uac1))]),
            "a click on the other format switches"
        );
    }

    #[test]
    fn dsp_audio_mode_row_lines_up_and_switches() {
        use pod_midi::tonex::{DspAudioMode, DspAudioModeReport};
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fw_ver = Some((1, 4, 20));
        tonex.demo_connected = true;
        tonex.audio_mode = Some(DspAudioModeReport {
            mode: DspAudioMode::LowLatency,
            block_size: 12,
            codec_osr: 4,
            tx_target_frames: 48,
            supported_mask: 0x03,
            saved: None,
        });
        let run = |click: Option<egui::Pos2>| {
            let mut out = Vec::new();
            let mut shapes = Vec::new();
            for frame in 0..3 {
                let mut input = egui::RawInput::default();
                if let (Some(p), 1) = (click, frame) {
                    input.events.push(egui::Event::PointerMoved(p));
                    input.events.push(egui::Event::PointerButton {
                        pos: p,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    });
                    input.events.push(egui::Event::PointerButton {
                        pos: p,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    });
                }
                shapes = ctx
                    .run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| show_output_modes(ui, &tonex, &mut out));
                    })
                    .shapes;
            }
            let texts: Vec<(String, egui::Pos2)> = shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                    _ => None,
                })
                .collect();
            (texts, out)
        };
        let (texts, out) = run(None);
        let at = |n: &str| texts.iter().find(|(t, _)| t == n).map(|(_, p)| *p).unwrap_or_else(|| panic!("{n:?} not drawn"));
        let (name, low, high) = (
            at(DSP_AUDIO_MODE_LABEL),
            at("Low Latency"),
            at("High Headroom"),
        );
        assert!((low.y - name.y).abs() <= 0.5 && (high.y - name.y).abs() <= 0.5, "one centre line");
        assert!(
            texts.iter().any(|(t, _)| t.contains("Low Latency - snappiest feel, less headroom for heavy rigs")),
            "shows plain-English active mode summary"
        );
        assert!(out.is_empty());
        let (_, out) = run(Some(high));
        assert!(
            matches!(out.as_slice(), [Intent::Tonex(TonexIntent::SetDspAudioMode(DspAudioMode::HighHeadroom))]),
            "a click on High Headroom emits SetDspAudioMode(HighHeadroom)"
        );
    }

    /// laxu (Gear Forum #43): EQ voicings grouped. Every firmware sub-model 0..7 appears exactly once.
    #[test]
    fn eq_voicing_groups_cover_every_sub_model_once() {
        let mut subs: Vec<u8> = tm::EQ_VOICING_GROUPS.iter().flat_map(|(_, m)| m.iter().map(|(s, _)| *s)).collect();
        subs.sort();
        assert_eq!(subs, (0u8..8).collect::<Vec<_>>());
    }

    /// The grouped picker draws both group titles and every voicing, and a click sends the
    /// voicing's firmware sub-model (not its position on screen).
    #[test]
    fn eq_voicing_picker_shows_groups_and_sends_firmware_sub_models() {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let shapes = ctx
            .run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    model_picker_grouped(ui, FX_EQ, FX_EQ, "Voicing:", 5, &tm::EQ_VOICING_GROUPS, &mut out);
                });
            })
            .shapes;
        let drawn = format!("{shapes:?}");
        for t in ["Tone stacks", "Multi-band", "Studio Tilt", "5-Band Mark Graphic"] {
            assert!(drawn.contains(t), "{t} is drawn");
        }
        assert!(out.is_empty(), "nothing changes without a click");
        let mut out = Vec::new();
        model_chips(&mut egui::Ui::new(ctx.clone(), egui::Id::new("t"), egui::UiBuilder::new()), FX_EQ, FX_EQ, 7, [(7u8, "Mesa")].into_iter(), &mut out);
        assert!(out.is_empty(), "the current voicing sends nothing");
    }

    #[test]
    fn cab_mic_distance_scales_toward_viewer_without_moving_y() {
        let center = pos2(63.0, 63.0);
        let r_outer = 54.0;
        for side in [-1.0_f32, 1.0_f32] {
            let (p_close, s_close) = cab_mic_visual_pos(center, r_outer, 40, 0, side);
            let (p_mid, s_mid) = cab_mic_visual_pos(center, r_outer, 40, 64, side);
            let (p_far, s_far) = cab_mic_visual_pos(center, r_outer, 40, 127, side);
            assert_eq!(p_close.x, p_mid.x);
            assert_eq!(p_close.x, p_far.x);
            assert_eq!(p_close.y, p_mid.y, "Distance must never shift mic vertically");
            assert_eq!(p_close.y, p_far.y, "Distance must never shift mic vertically");
            assert!(s_close < s_mid && s_mid < s_far, "Farther mic must scale larger toward viewer");
            assert!((s_close - 1.0).abs() < 1e-5);
            assert!((s_far - 1.9).abs() < 1e-5);
        }
    }

    #[test]
    fn cab_mic_drag_updates_pos_and_relative_distance_without_click_jump() {
        let center = pos2(63.0, 63.0);
        let r_outer = 54.0;
        // Clicking Mic 1 without vertical drag keeps distance untouched.
        let (pos, d) = cab_mic_drag_step(center, r_outer, 126.0, center.x - 23.0, 0.0, -1.0, 8.0);
        assert_eq!(pos, 64);
        assert_eq!(d.round() as u8, 8);
        // Dragging down pulls mic further back (higher dist); dragging up moves closer (lower dist).
        let (_, d_far) = cab_mic_drag_step(center, r_outer, 126.0, center.x - 23.0, 30.0, -1.0, d);
        assert!(d_far > d);
        let (_, d_close) = cab_mic_drag_step(center, r_outer, 126.0, center.x - 23.0, -40.0, -1.0, d_far);
        assert!(d_close < d_far);
        // Mic 2 sits on the right side (+1.0).
        let (pos2_edge, _) = cab_mic_drag_step(center, r_outer, 126.0, center.x + 50.0, 0.0, 1.0, 16.0);
        assert_eq!(pos2_edge, 127);
    }

    #[test]
    fn nam_cal_row_items_share_one_vertical_centre() {
        use pod_midi::tonex::{TonexNamCalUnit, TonexNamOutMode};
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let cal = TonexNamCalUnit {
            in_cal_on: false,
            out_mode: TonexNamOutMode::Normalized,
            in_db10: 0,
            out_db10: -63,
        };
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let mut out = Vec::new();
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_nam_cal_controls(ui, 0, cal, pod_midi::tonex::Board::ToneXOne.level_ref(), Some(-11.7), Some(12.0), Some(12.0), &mut out);
                    });
                })
                .shapes;
        }
        let texts: Vec<(String, egui::Pos2)> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            })
            .collect();
        let at = |n: &str| {
            texts
                .iter()
                .find(|(t, _)| t == n)
                .map(|(_, p)| *p)
                .unwrap_or_else(|| panic!("{n:?} not drawn in {texts:?}"))
        };
        let input_cal = at("Input Cal");
        assert!((at("Input level").y - input_cal.y).abs() <= 0.5, "Input level label on the Input Cal line");
        // The output modes: their own line under Input Cal, all on one centre line.
        let output = at("Output level");
        assert!(output.y > input_cal.y + 4.0, "Output level sits under Input Cal");
        for item in ["Raw", "Norm", "Cal", "(-6.3 dB)"] {
            let p = at(item);
            assert!((p.y - output.y).abs() <= 0.5, "{item:?} center y={} vs Output level y={}", p.y, output.y);
        }
        assert_eq!(at("Raw").x.round() > output.x, true, "modes after the label");
        // Checkbox icon rect must also share the same vertical centre.
        let icon_rects: Vec<egui::Rect> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if (r.rect.width() - r.rect.height()).abs() <= 1.0 && r.rect.width() >= 10.0 && r.rect.width() <= 24.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        assert!(!icon_rects.is_empty(), "expected checkbox icon rect in painted shapes");
        assert!(
            (icon_rects[0].center().y - input_cal.y).abs() <= 0.5,
            "checkbox icon y={} vs Input Cal text y={}",
            icon_rects[0].center().y,
            input_cal.y
        );
    }

    #[test]
    fn momentary_freeze_button_preserves_external_trigger_and_emits_pointer_transitions() {
        use crate::tonex::TonexIntent;
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        let blk = FX_MOD2;
        tonex.fx[blk].model = fx_encode_model(blk, FX_FREEZE, 1);
        tonex.fx[blk].enabled = true;
        tonex.freeze_active = true; // active via MIDI or keyboard while mouse is idle

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0));
        let run = |events: Vec<egui::Event>, tonex: &mut crate::tonex::TonexManager| {
            let mut out = Vec::new();
            let shapes = ctx
                .run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        block_inspector_card(ui, tonex, blk, 0, None, &mut out);
                    });
                })
                .shapes;
            (out, shapes)
        };

        let triggers = |out: &[Intent]| -> Vec<bool> {
            out.iter()
                .filter_map(|i| match i {
                    Intent::Tonex(TonexIntent::SetFreezeTrigger(v)) => Some(*v),
                    _ => None,
                })
                .collect()
        };

        let (out1, _) = run(vec![], &mut tonex);
        let (out2, shapes) = run(vec![], &mut tonex);
        assert!(triggers(&out1).is_empty() && triggers(&out2).is_empty(), "idle pointer must not cancel external freeze_active");

        let btn = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "HOLDING FREEZE…" => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
            .expect("momentary freeze button drawn");

        tonex.freeze_active = false;
        let _ = run(vec![egui::Event::PointerMoved(btn)], &mut tonex);
        let (press_out, _) = run(
            vec![egui::Event::PointerButton { pos: btn, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
            &mut tonex,
        );
        assert_eq!(triggers(&press_out), vec![true], "pointer press must emit SetFreezeTrigger(true)");
        let (hold_out, _) = run(vec![], &mut tonex);
        assert!(triggers(&hold_out).is_empty(), "holding steady must not re-emit");

        let (release_out, _) = run(
            vec![egui::Event::PointerButton { pos: btn, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            &mut tonex,
        );
        assert_eq!(triggers(&release_out), vec![false], "pointer release must emit SetFreezeTrigger(false)");
    }

    #[test]
    fn freeze_mode_switch_and_feedback_hold_latch_ownership_release_cleanly() {
        use crate::tonex::TonexIntent;
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        let frz_blk = FX_MOD2;
        let fb_blk = FX_MOD;
        tonex.fx[frz_blk].model = fx_encode_model(frz_blk, FX_FREEZE, 1);
        tonex.fx[frz_blk].enabled = true;
        tonex.fx[fb_blk].model = fx_encode_model(fb_blk, FX_FEEDBACK, 0);
        tonex.fx[fb_blk].enabled = true;

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0));
        let run = |blk: usize, events: Vec<egui::Event>, tonex: &mut crate::tonex::TonexManager| {
            let mut out = Vec::new();
            let shapes = ctx
                .run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        block_inspector_card(ui, tonex, blk, 0, None, &mut out);
                    });
                })
                .shapes;
            (out, shapes)
        };
        let triggers = |out: &[Intent]| -> Vec<bool> {
            out.iter()
                .filter_map(|i| match i {
                    Intent::Tonex(TonexIntent::SetFreezeTrigger(v)) => Some(*v),
                    _ => None,
                })
                .collect()
        };

        // 1. Momentary Freeze held, then mode switches to Latch: must emit SetFreezeTrigger(false).
        let (_, shapes) = run(frz_blk, vec![], &mut tonex);
        let frz_pos = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Hold to Freeze" => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
            .expect("freeze button");
        let _ = run(frz_blk, vec![egui::Event::PointerMoved(frz_pos)], &mut tonex);
        let (press_frz, _) = run(
            frz_blk,
            vec![egui::Event::PointerButton { pos: frz_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
            &mut tonex,
        );
        assert_eq!(triggers(&press_frz), vec![true]);

        tonex.fx[frz_blk].model = fx_encode_model(frz_blk, FX_FREEZE, 0); // Latch
        let (switch_out, _) = run(frz_blk, vec![], &mut tonex);
        assert_eq!(triggers(&switch_out), vec![false], "switching Momentary -> Latch mid-hold must release");

        // 2. Feedbacker held while Momentary Freeze is active, then Freeze switches to Latch:
        //    must release feedback-hold and disable the button.
        tonex.fx[frz_blk].model = fx_encode_model(frz_blk, FX_FREEZE, 1); // Momentary
        let (_, fb_shapes) = run(fb_blk, vec![], &mut tonex);
        let fb_pos = fb_shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Hold for Feedback" => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
            .expect("feedback button");
        let _ = run(fb_blk, vec![egui::Event::PointerMoved(fb_pos)], &mut tonex);
        let (press_fb, _) = run(
            fb_blk,
            vec![egui::Event::PointerButton { pos: fb_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
            &mut tonex,
        );
        assert_eq!(triggers(&press_fb), vec![true]);

        tonex.fx[frz_blk].model = fx_encode_model(frz_blk, FX_FREEZE, 0); // Latch Freeze now owns trigger
        let (latch_fb_out, _) = run(fb_blk, vec![], &mut tonex);
        assert_eq!(triggers(&latch_fb_out), vec![false], "Latch Freeze taking ownership must release feedback-hold");
    }

    #[test]
    fn portrait_360dp_all_edit_panels_fit_viewport() {
        let screen_w = 360.0_f32;
        let screen_h = 780.0_f32;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(screen_w, screen_h));
        let max_allowed = screen_w + 0.5;

        // Every Edit block category & sub-model required for #114 regression coverage.
        let mut cases: Vec<(&str, usize, usize, u8)> = vec![
            ("Gate", FX_GATE, FX_GATE, 0),
            ("Comp", FX_COMP, FX_COMP, 0),
            ("Drive", FX_DRIVE, FX_DRIVE, 0),
            ("NAM1", FX_NAM1, FX_NAM1, 0),
            ("NAM2", FX_NAM2, FX_NAM2, 0),
            ("Cab1", FX_CAB1, FX_CAB1, 1),
            ("Cab2", FX_CAB2, FX_CAB2, 1),
            ("EQ ToneStack", FX_EQ, FX_EQ, 0),
            ("EQ 3-Param", FX_EQ, FX_EQ, 4),
            ("EQ 10-GEQ", FX_EQ, FX_EQ, 5),
            ("EQ 10-Param", FX_EQ, FX_EQ, 6),
            ("EQ 5-Mark", FX_EQ, FX_EQ, 7),
            ("Mod1 Chorus", FX_MOD, FX_MOD, 0),
            ("Mod1 Modern Stereo", FX_MOD, FX_MOD, 5),
            ("Mod1 Classic Stereo", FX_MOD, FX_MOD, 6),
            ("Mod1 Stereo Expander", FX_MOD, FX_MOD, 7),
            ("Ext Attack Doubler", FX_MOD, FX_DYNEQ, 7),
            ("Mod2 Phaser", FX_MOD2, FX_MOD2, 0),
            ("Mod2 Slicer", FX_MOD2, FX_MOD2, 6),
            ("Delay Digital", FX_DELAY, FX_DELAY, 0),
            ("Delay 4-Tap", FX_DELAY, FX_DELAY, 6),
            ("Delay Twin Echo", FX_DELAY, FX_DELAY, pod_midi::tonex::DELAY_TWIN),
            ("Reverb", FX_REVERB, FX_REVERB, 0),
            ("Reverb Shimmer Plate", FX_REVERB, FX_REVERB, 7),
            ("Pitch", FX_MOD, FX_PITCH, 0),
            ("Pitch Drop", FX_MOD, FX_PITCH, 5),
            ("Pitch Glide", FX_MOD, FX_PITCH, 7),
            ("Cab1 Custom IR", FX_CAB1, FX_CAB1, 0),
            ("Mod2 Tremolo", FX_MOD2, FX_MOD2, 3),
            ("Gate Expander", FX_GATE, FX_GATE, 2),
            ("Filter", FX_MOD, FX_FILTER, 0),
            ("Acoustic", FX_MOD, FX_ACOUSTIC, 0),
            ("Feedbacker", FX_MOD, FX_FEEDBACK, 0),
        ];
        for sub in 0u8..=5 {
            cases.push((
                match sub {
                    0 => "Drive2 sub 0",
                    1 => "Drive2 sub 1",
                    2 => "Drive2 sub 2",
                    3 => "Drive2 sub 3",
                    4 => "Drive2 sub 4",
                    _ => "Drive2 sub 5",
                },
                FX_MOD,
                FX_DRIVE2,
                sub,
            ));
        }
        for sub in 0u8..=3 {
            cases.push((
                match sub {
                    0 => "Freeze Latch",
                    1 => "Freeze Momentary",
                    2 => "Freeze Auto Swell",
                    _ => "Freeze Grabber",
                },
                FX_MOD2,
                FX_FREEZE,
                sub,
            ));
        }
        for sub in 0u8..=6 {
            cases.push((
                match sub {
                    0 => "Ext DynEQ",
                    1 => "Ext sub 1",
                    2 => "Ext sub 2",
                    3 => "Ext sub 3",
                    4 => "Ext sub 4",
                    5 => "Ext sub 5",
                    _ => "Ext sub 6",
                },
                FX_MOD2,
                FX_DYNEQ,
                sub,
            ));
        }

        let mut overflows = Vec::new();
        for (name, blk, eff_blk, sub) in cases {
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            openrig_core::theme::apply_touch(&ctx);
            let lay = openrig_core::layout::Layout::classify(egui::vec2(screen_w, screen_h), true);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
            // The feature gates of the newest type here, so every card renders in full.
            tonex.fw_ver = Some(pod_midi::tonex::STEREO_EXPANDERS_FW);
            tonex.fx[blk].enabled = true;
            if blk == FX_NAM1 || blk == FX_NAM2 || blk == FX_CAB1 || blk == FX_CAB2 {
                tonex.fx[blk].model = sub;
            } else {
                tonex.fx[blk].model = fx_encode_model(blk, eff_blk, sub);
            }
            let mut out = Vec::new();
            let mut card_right = 0.0_f32;
            let mut min_rect_right = 0.0_f32;
            // Warm-up + measure pass so egui caches settle.
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                let resp = ui.vertical(|ui| {
                                    block_inspector_card(ui, &mut tonex, blk, 0, None, &mut out);
                                });
                                card_right = resp.response.rect.right();
                                min_rect_right = ui.min_rect().right();
                            });
                        });
                    },
                );
            }
            let worst = card_right.max(min_rect_right);
            if worst > max_allowed {
                overflows.push(format!("{name}: width={worst:.1}px (card={card_right:.1}, min_rect={min_rect_right:.1})"));
            }
        }
        for (mode_name, kind) in [
            ("Input Level Trigger Block", pod_midi::tonex::ENV_TGT_BLOCK_ENABLE),
            ("Input Level Trigger Param", pod_midi::tonex::ENV_TGT_BLOCK_PARAM),
            ("Input Level Trigger Split", pod_midi::tonex::ENV_TGT_SPLIT_BLEND),
        ] {
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            openrig_core::theme::apply_touch(&ctx);
            let lay = openrig_core::layout::Layout::classify(egui::vec2(screen_w, screen_h), true);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
            tonex.fw_ver = Some((1, 4, 4));
            let mut et = pod_midi::tonex::TonexEnvTrigCfg::with_musical_defaults(FX_DRIVE as u8);
            et.target_kind = kind;
            tonex.v16_extras.env_trig = et;
            let mut out = Vec::new();
            let mut card_right = 0.0_f32;
            let mut min_rect_right = 0.0_f32;
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                let resp = ui.vertical(|ui| {
                                    input_inspector_card(ui, &mut tonex, 0.25, true, None, &mut out);
                                });
                                card_right = resp.response.rect.right();
                                min_rect_right = ui.min_rect().right();
                            });
                        });
                    },
                );
            }
            let worst = card_right.max(min_rect_right);
            if worst > max_allowed {
                overflows.push(format!("{mode_name}: width={worst:.1}px (card={card_right:.1}, min_rect={min_rect_right:.1})"));
            }
        }
        assert!(
            overflows.is_empty(),
            "Edit panels overflowed {screen_w:.0}px portrait viewport:\n{}",
            overflows.join("\n")
        );
    }

    #[test]
    fn duplicate_dialog_fits_viewport_with_150_slots() {
        for (label, w, h, touch) in [
            ("desktop-1280x720", 1280.0_f32, 720.0_f32, false),
            ("android-360x780", 360.0_f32, 780.0_f32, true),
        ] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            if touch {
                openrig_core::theme::apply_touch(&ctx);
            }
            let lay = openrig_core::layout::Layout::classify(egui::vec2(w, h), touch);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));

            let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
            tonex.fw_ver = Some((1, 4, 1));
            tonex.setlists[0].slots.resize_with(150, Default::default);
            for (i, slot) in tonex.setlists[0].slots.iter_mut().enumerate() {
                slot.name = format!("Preset {}", i + 1);
            }
            tonex.dup_modal = Some(crate::tonex::DuplicateDraft {
                src_slot: 0,
                to: rig::DuplicateTo { name: "Preset Copy".into(), ..Default::default() },
            });

            let mut out = Vec::new();
            let mut modal_rect = egui::Rect::NOTHING;
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ctx| {
                        super::show_duplicate_dialog(ctx, &mut tonex, &mut out);
                        if let Some(layer) = ctx.memory(|m| {
                            m.area_rect(egui::Id::new("tonex-duplicate-dialog"))
                        }) {
                            modal_rect = layer;
                        }
                    },
                );
            }
            assert!(
                modal_rect != egui::Rect::NOTHING,
                "{label}: duplicate modal did not render"
            );
            assert!(
                modal_rect.height() <= h,
                "{label}: duplicate modal height {:.1}px exceeds viewport height {h:.1}px (rect={modal_rect:?})",
                modal_rect.height()
            );
            assert!(
                modal_rect.bottom() <= h + 1.0,
                "{label}: duplicate modal bottom {:.1}px overflows viewport height {h:.1}px (rect={modal_rect:?})",
                modal_rect.bottom()
            );
        }
    }

    #[test]
    fn sidebar_150_slot_heading_and_bank_rows_fit_without_clipping() {
        for (sidebar_w, total_slots, bank_names, touch, filter_text) in [
            (240.0_f32, 150usize, vec!["Clean".to_string()], false, ""),
            (240.0_f32, 150usize, vec!["Clean".to_string()], false, "Clean"),
            (176.0_f32, 150usize, vec![], false, ""),
            (176.0_f32, 150usize, vec![], false, "Clean"),
            (176.0_f32, 16usize, vec![], false, "Clean"),
            (280.0_f32, 150usize, vec!["Clean".to_string()], true, "Clean"),
            (220.0_f32, 16usize, vec![], true, "Clean"),
        ] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(sidebar_w + 24.0, 720.0));
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            let lay = openrig_core::layout::Layout::classify(egui::vec2(if touch { 400.0 } else { 1280.0 }, 720.0), touch);
            openrig_core::layout::set(&ctx, lay);

            let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
            tonex.fw_ver = Some((1, 4, 1));
            tonex.pedal_total_slots = total_slots;
            tonex.setlists[0].slots.resize_with(total_slots, Default::default);
            tonex.setlists[0].bank_names = bank_names.clone();
            tonex.preset_search = filter_text.to_string();
            let mut shell = openrig_core::CoreShell::new(openrig_core::AppMeta::generic(
                env!("CARGO_PKG_VERSION"),
            ));
            let midi: crate::views::midi_menu::Midi = None;
            let mut out = Vec::new();
            let mut max_text_right = 0.0_f32;
            let mut min_prev_left = f32::INFINITY;
            let mut saw_heading = false;
            let mut saw_bank_label = false;
            let mut prev_count = 0usize;
            let mut next_count = 0usize;
            let mut saw_clear = false;

            let panel_left = 12.0_f32;
            let panel_right = 12.0 + sidebar_w;
            let expect_lbl = if bank_names.is_empty() { "Bank 01" } else { "01 Clean" };
            let expect_heading = format!("{total_slots} hardware preset slots");
            for _ in 0..2 {
                let output = ctx.run(
                    egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ctx| {
                        egui::SidePanel::left("test_tonex_sidebar")
                            .exact_width(sidebar_w + 24.0)
                            .frame(egui::Frame::default().inner_margin(12.0))
                            .show(ctx, |ui| {
                                super::library_body(ui, &mut shell, lay, &mut tonex, midi, &mut out);
                            });
                    },
                );
                saw_heading = false;
                saw_bank_label = false;
                max_text_right = 0.0;
                min_prev_left = f32::INFINITY;
                prev_count = 0;
                next_count = 0;
                saw_clear = false;
                let mut preset_arrow_y = 0.0_f32;
                let mut clear_ys: Vec<(f32, f32)> = Vec::new();
                for shape in &output.shapes {
                    if let egui::Shape::Text(t) = &shape.shape {
                        let s = t.galley.job.text.as_str();
                        let rect = t.visual_bounding_rect();
                        if s.to_ascii_lowercase().contains(&expect_heading) {
                            saw_heading = true;
                        }
                        if s.contains(expect_lbl) {
                            saw_bank_label = true;
                        }
                        if s == "<" {
                            prev_count += 1;
                            min_prev_left = min_prev_left.min(rect.left());
                            preset_arrow_y = preset_arrow_y.max(rect.center().y);
                        }
                        if s == ">" {
                            next_count += 1;
                        }
                        if s == "×" {
                            clear_ys.push((rect.center().y, rect.right()));
                        }
                        if s.contains("Main Setlist") || s == "+" || s == "<" || s == ">" || s.contains(expect_lbl) {
                            max_text_right = max_text_right.max(rect.right());
                        }
                    }
                }
                for (cy, cr) in clear_ys {
                    if (cy - preset_arrow_y).abs() <= 12.0 {
                        saw_clear = true;
                        max_text_right = max_text_right.max(cr);
                    }
                }
            }
            let want_arrows = if total_slots > 16 { 2 } else { 1 };
            assert!(saw_heading, "sidebar_w={sidebar_w} slots={total_slots}: missing heading {expect_heading:?}");
            if total_slots > 16 {
                assert!(saw_bank_label, "sidebar_w={sidebar_w}: missing bank label {expect_lbl:?}");
            }
            assert_eq!(prev_count, want_arrows, "sidebar_w={sidebar_w} slots={total_slots}: expected {want_arrows} '<' buttons");
            assert_eq!(next_count, want_arrows, "sidebar_w={sidebar_w} slots={total_slots}: expected {want_arrows} '>' buttons");
            assert_eq!(saw_clear, !filter_text.is_empty(), "sidebar_w={sidebar_w} filter={filter_text:?}: clear button visibility");
            assert!(
                min_prev_left >= panel_left - 1.5,
                "sidebar_w={sidebar_w} touch={touch}: '<' button clipped past left edge: min_prev_left={min_prev_left:.1} < panel_left={panel_left:.1}"
            );
            assert!(
                max_text_right <= panel_right + 1.0,
                "sidebar_w={sidebar_w} touch={touch} filter={filter_text:?}: sidebar row widget clipped past right edge: max_text_right={max_text_right:.1} > panel_right={panel_right:.1}"
            );
        }
    }

    #[test]
    fn duplicate_dialog_ignores_filter_on_16_slot_setlist() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let lay = openrig_core::layout::Layout::classify(egui::vec2(1280.0, 720.0), false);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));

        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fw_ver = Some((1, 4, 1));
        tonex.setlists[0].slots.resize_with(16, Default::default);
        tonex.dup_modal = Some(crate::tonex::DuplicateDraft {
            src_slot: 0,
            to: rig::DuplicateTo { name: "Copy".into(), set_list: 0, filter: "zzz_nonexistent_filter".into() },
        });

        let mut out = Vec::new();
        let mut saw_no_match = false;
        let mut saw_slot_2 = false;
        for _ in 0..2 {
            let output = ctx.run(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ctx| {
                    super::show_duplicate_dialog(ctx, &mut tonex, &mut out);
                },
            );
            saw_no_match = false;
            saw_slot_2 = false;
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    let s = t.galley.job.text.as_str();
                    if s.contains("No matching slots") {
                        saw_no_match = true;
                    }
                    if s.starts_with("02  ") {
                        saw_slot_2 = true;
                    }
                }
            }
        }
        assert!(!saw_no_match, "16-slot setlist must ignore leftover filter string");
        assert!(saw_slot_2, "16-slot setlist must still show slot 02");
    }

    #[test]
    fn v16_sliders_respond_to_mouse_wheel_when_enabled() {
        // Use a compact portrait rect so the slider spans the full available width below the label.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 200.0));
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let lay = openrig_core::layout::Layout::classify(egui::vec2(360.0, 780.0), false);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));

        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fw_ver = Some((1, 4, 2));
        tonex.v16_extras.fx_out_vol[FX_DELAY] = 64;
        tonex.fx[FX_MOD2].model = 3; // Optical Tremolo: Shape
        tonex.v16_extras.fx_ext_p[FX_MOD2][0] = 64;

        let mut out = Vec::new();
        let mut slider_rect = egui::Rect::NOTHING;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let row = ui.vertical(|ui| {
                        super::v16_out_vol_row(ui, &tonex, FX_DELAY, &mut out);
                    });
                    slider_rect = row.response.rect;
                });
            });
        }
        // Slider sits in the bottom half of the narrow 2-row layout.
        let hover_pos = egui::pos2(slider_rect.center().x, slider_rect.bottom() - 8.0);
        // Hover first so egui marks the slider hovered before processing MouseWheel.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(hover_pos)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::v16_out_vol_row(ui, &tonex, FX_DELAY, &mut out);
                });
            },
        );
        let events = vec![
            egui::Event::PointerMoved(hover_pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 2.0),
                modifiers: egui::Modifiers::NONE,
            },
        ];
        out.clear();
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::v16_out_vol_row(ui, &tonex, FX_DELAY, &mut out);
            });
        });
        assert!(
            out.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol }) if *vol > 64)),
            "v16_out_vol_row did not respond to MouseWheel (rect={slider_rect:?}, intents={})",
            out.len()
        );

        // Same check for v16_ext_p_slider.
        out.clear();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let row = ui.vertical(|ui| {
                        super::v16_ext_p_slider(ui, &tonex, FX_MOD2, 0, "Help", |v| format!("{v}"), &mut out);
                    });
                    slider_rect = row.response.rect;
                });
            });
        }
        let hover_pos2 = egui::pos2(slider_rect.center().x, slider_rect.bottom() - 8.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(hover_pos2)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::v16_ext_p_slider(ui, &tonex, FX_MOD2, 0, "Help", |v| format!("{v}"), &mut out);
                });
            },
        );
        let events2 = vec![
            egui::Event::PointerMoved(hover_pos2),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 2.0),
                modifiers: egui::Modifiers::NONE,
            },
        ];
        out.clear();
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), events: events2, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::v16_ext_p_slider(ui, &tonex, FX_MOD2, 0, "Help", |v| format!("{v}"), &mut out);
            });
        });
        assert!(
            out.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetV16FxExtP { block: FX_MOD2, params }) if params[0] > 64)),
            "v16_ext_p_slider did not respond to MouseWheel (rect={slider_rect:?}, intents={})",
            out.len()
        );
    }

    #[test]
    fn unsaved_indicators_never_resize_chips_or_header_on_360dp() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 780.0));
        let run_pass = |dirty: bool| -> (Vec<egui::Rect>, Option<egui::Rect>) {
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            openrig_core::theme::apply_touch(&ctx);
            let lay = openrig_core::layout::Layout::classify(egui::vec2(360.0, 780.0), true);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
            tonex.fw_ver = Some((1, 4, 2));
            tonex.fx[FX_DRIVE].enabled = true;
            tonex.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_DRIVE, 0);
            tonex.capture_test_baseline(0);
            if dirty {
                tonex.fx[FX_DRIVE].p[0] = 99;
                tonex.v16_extras.fx_out_vol[FX_DRIVE] = 90;
            }
            crate::views::unsaved::publish(&ctx, &tonex);
            let mut chip_rects = Vec::new();
            let mut presets_rect = None;
            let mut out = Vec::new();
            for _ in 0..2 {
                chip_rects.clear();
                presets_rect = None;
                let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            super::model_chips(ui, FX_DRIVE, FX_DRIVE, 0, [(0, "TS-9"), (1, "Klon")].into_iter(), &mut out);
                        });
                        super::block_inspector_card(ui, &mut tonex, FX_DRIVE, 0, None, &mut out);
                    });
                });
                for s in &output.shapes {
                    if let egui::Shape::Text(t) = &s.shape {
                        let txt = t.galley.job.text.as_str();
                        if txt == "TS-9" || txt == "Klon" {
                            chip_rects.push(t.visual_bounding_rect());
                        }
                        if txt.starts_with("Presets") {
                            presets_rect = Some(t.visual_bounding_rect());
                        }
                    }
                }
            }
            (chip_rects, presets_rect)
        };

        let (clean_chips, clean_presets) = run_pass(false);
        let (dirty_chips, dirty_presets) = run_pass(true);
        assert_eq!(clean_chips.len(), 2);
        assert_eq!(dirty_chips.len(), 2);
        for (i, (c, d)) in clean_chips.iter().zip(dirty_chips.iter()).enumerate() {
            assert!((c.width() - d.width()).abs() < 0.5 && (c.height() - d.height()).abs() < 0.5, "chip {i} resized: clean={c:?} dirty={d:?}");
        }
        let cp = clean_presets.expect("Presets button missing (clean)");
        let dp = dirty_presets.expect("Presets button missing (dirty)");
        assert!((cp.left() - dp.left()).abs() < 0.5 && (cp.width() - dp.width()).abs() < 0.5, "Presets button shifted/resized: clean={cp:?} dirty={dp:?}");
    }

    #[test]
    fn v16_ext_p_double_click_reset_restores_baseline_raw_zero() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 200.0));
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let lay = openrig_core::layout::Layout::classify(egui::vec2(360.0, 780.0), false);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));

        let mut tonex = crate::tonex::TonexManager::new(ctx.clone());
        tonex.fw_ver = Some((1, 4, 2));
        tonex.fx[FX_MOD2].model = 3; // Optical Tremolo: Shape
        tonex.capture_test_baseline(0); // raw baseline fx_ext_p[FX_MOD2][0] == 0
        tonex.v16_extras.fx_ext_p[FX_MOD2][0] = 65;

        let mut out = Vec::new();
        let mut slider_rect = egui::Rect::NOTHING;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let row = ui.vertical(|ui| {
                        super::v16_ext_p_slider(ui, &tonex, FX_MOD2, 0, "Help", |v| format!("{v}"), &mut out);
                    });
                    slider_rect = row.response.rect;
                });
            });
        }
        let pos = egui::pos2(slider_rect.center().x, slider_rect.bottom() - 8.0);
        out.clear();
        // Simulate double-click on the slider (two quick press+release pairs).
        for t in [0.0, 0.05, 0.12, 0.17] {
            let pressed = t == 0.0 || t == 0.12;
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let _ = ctx.run(
                egui::RawInput { screen_rect: Some(screen), time: Some(t), events, ..Default::default() },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::v16_ext_p_slider(ui, &tonex, FX_MOD2, 0, "Help", |v| format!("{v}"), &mut out);
                    });
                },
            );
        }
        assert!(
            out.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetV16FxExtP { block: FX_MOD2, params }) if params[0] == 0)),
            "double-clicking default-64 slider with raw baseline 0 must emit 0 (intents={})",
            out.len()
        );
    }

    #[test]
    fn ext_cycle_current_bank_led_maps_slot_position_in_bank() {
        let ctx = egui::Context::default();
        let mut tonex = TonexManager::new(ctx);
        tonex.stomp_mode = 2;
        tonex.ext_led_mode = 1;
        tonex.ext_bank_colors = [0, 2, 1, 3];
        tonex.fs_opts_cfg.ext_cycle_bank = pod_midi::tonex::FS_CYCLE_CURRENT_BANK;

        // Bank 02 slot 18 (index 3 in Bank 02) -> step 3, mask 0b1000
        let (_, info18) = super::slot_pedal_led_color(&tonex, 18);
        assert_eq!(info18, Some((3, 1 << 3)));

        // Bank 02 slot 29 (index 14 in Bank 02) -> step 14, mask 0b0100
        let (_, info29) = super::slot_pedal_led_color(&tonex, 29);
        assert_eq!(info29, Some((14, 1 << 2)));

        // Range First 4 Slots -> slot 18 (pos 3) stays mapped; slot 19 (pos 4) falls back to preset color
        tonex.fs_opts_cfg.ext_cycle_bank = 4;
        let (_, info18_r4) = super::slot_pedal_led_color(&tonex, 18);
        assert_eq!(info18_r4, Some((3, 1 << 3)));
        let (col19_r4, info19_r4) = super::slot_pedal_led_color(&tonex, 19);
        assert_eq!(info19_r4, None);
        assert_eq!(col19_r4, super::slot_preset_color(&tonex, 19));
    }

    #[test]
    fn block_shows_out_vol_row_matches_inspector_cards() {
        assert!(!super::block_shows_out_vol_row(FX_COMP, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_DRIVE, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_GATE, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_EQ, 5, true, true));
        assert!(!super::block_shows_out_vol_row(FX_FREEZE, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_DRIVE2, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_DYNEQ, 0, true, true));
        assert!(!super::block_shows_out_vol_row(FX_DYNEQ, pod_midi::tonex::FXEXT_LOFI_DELAY, false, false));

        assert!(super::block_shows_out_vol_row(FX_DELAY, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_REVERB, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_MOD, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_MOD2, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_PITCH, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_FILTER, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_EQ, 0, true, true));
        assert!(super::block_shows_out_vol_row(FX_FREEZE, pod_midi::tonex::FXFRZ_AUTO_SWELL, true, true));
        assert!(super::block_shows_out_vol_row(FX_DRIVE2, pod_midi::tonex::FXDRV2_TAPE, true, true));
        assert!(super::block_shows_out_vol_row(FX_DYNEQ, pod_midi::tonex::FXEXT_DOUBLER, false, false));
    }

    #[test]
    fn hidden_out_vol_trim_row_shows_and_resets_on_comp_card() {
        let render = |baseline_vol: u8, live_vol: u8, click_reset: bool| -> (bool, Vec<Intent>) {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.fw_ver = Some((1, 4, 19));
            tonex.presets_mut()[0].v16_extras.fx_out_vol[FX_COMP] = baseline_vol;
            tonex.capture_test_baseline(0);
            tonex.v16_extras.fx_out_vol[FX_COMP] = live_vol;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 500.0));
            let midi = None;
            let mut out = Vec::new();
            let mut draw = |events: Vec<egui::Event>| -> (bool, Option<egui::Pos2>) {
                let mut saw_label = false;
                let mut btn_pos = None;
                let full = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::block_inspector_card(ui, &mut tonex, FX_COMP, 1, midi, &mut out);
                    });
                });
                for clipped in full.shapes {
                    if let egui::Shape::Text(t) = clipped.shape {
                        let s = t.galley.job.text.as_str();
                        if s.contains("Output trim (") {
                            saw_label = true;
                        }
                        if s == "Reset to 0.0 dB" {
                            btn_pos = Some(t.pos + t.galley.rect.center().to_vec2());
                        }
                    }
                }
                (saw_label, btn_pos)
            };
            let (saw_label, btn_pos) = draw(Vec::new());
            if click_reset {
                let pos = btn_pos.expect("expected Reset to 0.0 dB button");
                let _ = draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                let _ = draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            (saw_label, out)
        };

        assert!(!render(0, 0, false).0, "unity raw 0 must hide warning row");
        assert!(!render(0, 64, false).0, "unity 64 must hide warning row");

        let (shown_zero, intents_zero) = render(0, 90, true);
        assert!(shown_zero, "non-unity trim must show warning row");
        assert!(
            intents_zero.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetV16FxOutVol { block: FX_COMP, vol: 0 }))),
            "reset with baseline 0 must emit vol=0 (count={})",
            intents_zero.len()
        );

        let (shown_nz, intents_nz) = render(90, 90, true);
        assert!(shown_nz, "non-unity baseline trim must show warning row");
        assert!(
            intents_nz.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetV16FxOutVol { block: FX_COMP, vol: 64 }))),
            "reset with baseline 90 must emit vol=64 (count={})",
            intents_nz.len()
        );

        // Suppressed while a type switch on this block is still awaiting the pedal's 0x1C reply.
        let ctx = egui::Context::default();
        let mut pending = TonexManager::new(ctx.clone());
        pending.fw_ver = Some((1, 4, 19));
        pending.v16_extras.fx_out_vol[FX_COMP] = 90;
        pending.set_test_pending_type_switch(FX_COMP, pod_midi::tonex::fx_encode_model(FX_COMP, FX_COMP, 0));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 500.0));
        let mut out = Vec::new();
        let full = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::block_inspector_card(ui, &mut pending, FX_COMP, 1, None, &mut out);
            });
        });
        let saw_pending_banner = full.shapes.iter().any(|c| {
            matches!(&c.shape, egui::Shape::Text(t) if t.galley.job.text.contains("Output trim ("))
        });
        assert!(!saw_pending_banner, "warning row must not flash while 0x1C type switch is pending");
    }

    #[test]
    fn scene_tab_menu_and_footswitch_options_gate_by_hardware() {
        use pod_midi::tonex::{
            Board, TonexKnobTarget, EXT_JACK_EXP_PEDAL, EXT_JACK_SW1_NO, EXT_JACK_SW2_NO,
            KNOB_BLK_EXT, KNOB_EXT_SCENE,
        };

        struct MenuCase {
            board: Option<Board>,
            last_board: Option<Board>,
            connected: bool,
            fw_ver: Option<(u8, u8, u8)>,
            ext_mode: u8,
            stale_scene_exp: bool,
        }

        let render_menu = |case: &MenuCase, open_submenu: Option<&str>| -> Vec<String> {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.board = case.board;
            tonex.last_board = case.last_board;
            tonex.demo_connected = case.connected;
            tonex.fw_ver = case.fw_ver;
            tonex.fs_opts_supported = case.fw_ver.is_some();
            tonex.fs_opts_cfg.ext_ctrl_mode = case.ext_mode;
            if case.stale_scene_exp {
                tonex.knob_mode = crate::tonex::KnobMode::Custom;
                tonex.knobs.ext_ctrl = Some(TonexKnobTarget { block: KNOB_BLK_EXT, pidx: KNOB_EXT_SCENE });
            }
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 760.0));
            let mut events = Vec::new();
            let mut time = 0.0;
            let mut run = |ev: Vec<egui::Event>| {
                time += 0.1;
                ctx.run(
                    egui::RawInput { screen_rect: Some(screen), time: Some(time), events: ev, ..Default::default() },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            egui::menu::bar(ui, |ui| {
                                ui.vertical(|ui| {
                                    super::show_scene_tab_menu(ui, &tonex, None, 0, &mut events);
                                });
                            });
                        });
                    },
                )
            };
            let mut full = run(vec![]);
            if let Some(sub) = open_submenu {
                let pos = full
                    .shapes
                    .iter()
                    .find_map(|c| match &c.shape {
                        egui::Shape::Text(t) if t.galley.job.text == sub => {
                            Some(t.pos + t.galley.rect.center().to_vec2())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing submenu button {sub:?}"));
                let _ = run(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                let _ = run(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                full = run(vec![egui::Event::PointerMoved(pos)]);
            }
            full.shapes
                .into_iter()
                .filter_map(|c| match c.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };

        let render_fs_opts = |board: Option<Board>, last_board: Option<Board>, fw_ver: Option<(u8, u8, u8)>| -> Vec<String> {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.board = board;
            tonex.last_board = last_board;
            tonex.fw_ver = fw_ver;
            tonex.fs_opts_supported = fw_ver.is_some();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 500.0));
            let mut out = Vec::new();
            let full = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::footswitch_options(ui, &tonex, &mut out);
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

        // ToneX One, TONEX ONE+, ToneX One after TONEX Pedal, and fresh offline (fw_ver=None):
        // no Pedal Footswitch, no EXT CONTROL (even with stale ext_ctrl = Scene).
        for (board, last_board, connected, fw_ver) in [
            (Some(Board::ToneXOne), Some(Board::ToneXOne), true, Some((1, 4, 41))),
            (Some(Board::ToneXOnePlus), Some(Board::ToneXOnePlus), true, Some((1, 4, 41))),
            (Some(Board::ToneXOne), Some(Board::ToneXPedal), true, Some((1, 4, 41))),
            (None, None, false, None),
        ] {
            let case = MenuCase {
                board,
                last_board,
                connected,
                fw_ver,
                ext_mode: EXT_JACK_EXP_PEDAL,
                stale_scene_exp: true,
            };
            let top = render_menu(&case, None);
            assert!(
                top.iter().any(|t| t == "Assign Scene to Pedal Knob"),
                "({board:?}, {last_board:?}) must offer Assign Scene to Pedal Knob, got: {top:?}"
            );
            assert!(
                !top.iter().any(|t| t.contains("Pedal Footswitch") || t.contains("/ Exp") || t.contains("EXT CONTROL")),
                "({board:?}, {last_board:?}) must not show Pedal Footswitch or Exp/EXT CONTROL, got: {top:?}"
            );
            let sub = render_menu(&case, Some("Assign Scene to Pedal Knob"));
            assert!(
                sub.iter().any(|t| t == "Main knob"),
                "({board:?}, {last_board:?}) knob submenu must show Main knob, got: {sub:?}"
            );
            assert!(
                !sub.iter().any(|t| t.contains("EXT CONTROL")),
                "({board:?}, {last_board:?}) knob submenu must never show EXT CONTROL or Remove from EXT CONTROL, got: {sub:?}"
            );
            let fs = render_fs_opts(board, last_board, fw_ver);
            assert!(
                fs.iter().any(|t| t == "On press"),
                "({board:?}, {last_board:?}) footswitch_options must offer single-switch 'On press', got: {fs:?}"
            );
            assert!(
                !fs.iter().any(|t| t.contains("Active preset's switch") || t.contains("EXT CONTROL jack") || t.contains("A+B")),
                "({board:?}, {last_board:?}) footswitch_options must not show TONEX Pedal controls, got: {fs:?}"
            );
        }

        // TONEX Pedal (Expression Pedal mode): shows Pedal Footswitch + Knob / Exp + EXT CONTROL.
        let pedal_exp = MenuCase {
            board: Some(Board::ToneXPedal),
            last_board: Some(Board::ToneXPedal),
            connected: true,
            fw_ver: Some((1, 4, 41)),
            ext_mode: EXT_JACK_EXP_PEDAL,
            stale_scene_exp: false,
        };
        let pedal_top = render_menu(&pedal_exp, None);
        assert!(pedal_top.iter().any(|t| t == "Assign to Pedal Footswitch"), "{pedal_top:?}");
        assert!(pedal_top.iter().any(|t| t == "Assign Scene to Pedal Knob / Exp"), "{pedal_top:?}");
        let pedal_sub = render_menu(&pedal_exp, Some("Assign Scene to Pedal Knob / Exp"));
        assert!(
            pedal_sub.iter().any(|t| t == "EXT CONTROL (Expression Pedal)"),
            "TONEX Pedal in Exp mode must offer EXT CONTROL, got: {pedal_sub:?}"
        );
        let pedal_fs = render_fs_opts(Some(Board::ToneXPedal), Some(Board::ToneXPedal), Some((1, 4, 41)));
        assert!(pedal_fs.iter().any(|t| t.contains("Active preset's switch")), "{pedal_fs:?}");
        assert!(pedal_fs.iter().any(|t| t.contains("EXT CONTROL jack")), "{pedal_fs:?}");

        // TONEX Pedal on older connected FW v1.4.38: Pedal Footswitch menu stays disabled (cannot open).
        let pedal_old_fw = MenuCase {
            board: Some(Board::ToneXPedal),
            last_board: Some(Board::ToneXPedal),
            connected: true,
            fw_ver: Some((1, 4, 38)),
            ext_mode: EXT_JACK_EXP_PEDAL,
            stale_scene_exp: false,
        };
        let pedal_old_sub = render_menu(&pedal_old_fw, Some("Assign to Pedal Footswitch"));
        assert!(
            !pedal_old_sub.iter().any(|t| t == "FS A -> Scene 1"),
            "TONEX Pedal on FW v1.4.38 must keep Assign to Pedal Footswitch disabled, got: {pedal_old_sub:?}"
        );

        // TONEX Pedal (Single External Footswitch mode) with stale ext_ctrl = Scene:
        // shows Ext FS 1 under Pedal Footswitch, hides '/ Exp' & 'EXT CONTROL (Expression Pedal)',
        // and still offers 'Remove from EXT CONTROL' to clear the stale assignment.
        let pedal_sw1 = MenuCase {
            board: Some(Board::ToneXPedal),
            last_board: Some(Board::ToneXPedal),
            connected: true,
            fw_ver: Some((1, 4, 41)),
            ext_mode: EXT_JACK_SW1_NO,
            stale_scene_exp: true,
        };
        let pedal_sw_top = render_menu(&pedal_sw1, None);
        assert!(pedal_sw_top.iter().any(|t| t == "Assign to Pedal Footswitch"), "{pedal_sw_top:?}");
        assert!(pedal_sw_top.iter().any(|t| t == "Assign Scene to Pedal Knob"), "{pedal_sw_top:?}");
        assert!(!pedal_sw_top.iter().any(|t| t.contains("/ Exp")), "{pedal_sw_top:?}");
        let pedal_sw_fs = render_menu(&pedal_sw1, Some("Assign to Pedal Footswitch"));
        assert!(
            pedal_sw_fs.iter().any(|t| t == "Ext FS 1 (Tip) -> Scene 1"),
            "TONEX Pedal in SW1 mode must offer Ext FS 1 -> Scene 1, got: {pedal_sw_fs:?}"
        );
        let pedal_sw_knob = render_menu(&pedal_sw1, Some("Assign Scene to Pedal Knob"));
        assert!(
            !pedal_sw_knob.iter().any(|t| t == "EXT CONTROL (Expression Pedal)"),
            "TONEX Pedal in SW1 mode must hide EXT CONTROL (Expression Pedal), got: {pedal_sw_knob:?}"
        );
        assert!(
            pedal_sw_knob.iter().any(|t| t == "Remove from EXT CONTROL"),
            "TONEX Pedal in SW1 mode with stale Scene exp must offer Remove from EXT CONTROL, got: {pedal_sw_knob:?}"
        );

        // TONEX Pedal (Dual External Footswitch mode): offers both Ext FS 1 and Ext FS 2.
        let pedal_sw2 = MenuCase {
            board: Some(Board::ToneXPedal),
            last_board: Some(Board::ToneXPedal),
            connected: true,
            fw_ver: Some((1, 4, 41)),
            ext_mode: EXT_JACK_SW2_NO,
            stale_scene_exp: false,
        };
        let pedal_sw2_fs = render_menu(&pedal_sw2, Some("Assign to Pedal Footswitch"));
        assert!(
            pedal_sw2_fs.iter().any(|t| t == "Ext FS 1 (Tip) -> Scene 1")
                && pedal_sw2_fs.iter().any(|t| t == "Ext FS 2 (Ring) -> Scene 1"),
            "TONEX Pedal in SW2 mode must offer both Ext FS 1 and Ext FS 2, got: {pedal_sw2_fs:?}"
        );
    }

    #[test]
    fn output_card_balanced_mono_renders_warning_and_gates_old_fw() {
        let collect_texts = |fw: (u8, u8, u8), bal_on: bool, hp_mode: OutMode, width: f32| -> Vec<String> {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.fw_ver = Some(fw);
            tonex.out_bal_mono = bal_on;
            tonex.out_hp_g = hp_mode;
            let mut intents = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 900.0))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                openrig_core::layout::set(
                    ctx,
                    openrig_core::layout::Layout::classify(egui::vec2(width, 900.0), width < 600.0),
                );
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_output_modes(ui, &tonex, &mut intents);
                });
            });
            let mut texts = Vec::new();
            for shape in out.shapes {
                if let egui::epaint::Shape::Text(ts) = shape.shape {
                    texts.push(ts.galley.text().to_string());
                }
            }
            texts
        };

        // FW v1.4.43 with Balanced Mono ON on desktop & compact 360dp phone shows +48V warning.
        for width in [960.0_f32, 360.0_f32] {
            let texts = collect_texts((1, 4, 43), true, OutMode::StereoAmp, width);
            assert!(
                texts.iter().any(|t| t.contains("Balanced mono (TRS to XLR)")),
                "width={width}: missing Balanced mono checkbox, got: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("+48V phantom power OFF")),
                "width={width}: missing +48V phantom power warning, got: {texts:?}"
            );
            assert!(
                !texts.iter().any(|t| t.contains("L wet / R dry is currently summed")),
                "width={width}: unexpected L wet / R dry warning in StereoAmp mode"
            );
        }

        // AmpLeftDryRight + Balanced Mono ON shows the extra mono-sum note.
        let wd = collect_texts((1, 4, 43), true, OutMode::AmpLeftDryRight, 960.0);
        assert!(
            wd.iter().any(|t| t.contains("L wet / R dry is currently summed")),
            "expected AmpLeftDryRight mono-sum note, got: {wd:?}"
        );

        // Older FW v1.4.42 shows the firmware-update hint and hides active warning.
        let old = collect_texts((1, 4, 42), true, OutMode::StereoAmp, 960.0);
        assert!(
            old.iter().any(|t| t.contains("Needs pedal firmware v1.4.43")),
            "older FW must show v1.4.43 requirement, got: {old:?}"
        );
        assert!(
            !old.iter().any(|t| t.contains("+48V phantom power OFF")),
            "older FW must not claim Balanced mono is active"
        );

        // TONEX Pedal (ik129) clarifies Main Out L/R inversion caveat in active warning.
        let ctx = egui::Context::default();
        let mut pedal = TonexManager::new(ctx.clone());
        pedal.fw_ver = Some((1, 4, 43));
        pedal.board = Some(pod_midi::tonex::Board::ToneXPedal);
        pedal.out_bal_mono = true;
        pedal.out_hp_g = OutMode::StereoAmp;
        let mut intents = Vec::new();
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(960.0, 900.0))),
                ..Default::default()
            },
            |ctx| {
                openrig_core::layout::set(ctx, openrig_core::layout::Layout::classify(egui::vec2(960.0, 900.0), false));
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_output_modes(ui, &pedal, &mut intents);
                });
            },
        );
        let pedal_texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::epaint::Shape::Text(ts) => Some(ts.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            pedal_texts.iter().any(|t| t.contains("Main Out R inverted")),
            "TONEX Pedal must clarify Main Out R inversion caveat, got: {pedal_texts:?}"
        );
    }

    #[test]
    fn harmonizer_tile_names_both_voices_and_needs_the_firmware_that_has_them() {
        use pod_midi::tonex::{FXCAT_PITCH, FX_PITCH, PITCH_HARMONIZER};
        let mut tonex = crate::tonex::TonexManager::new(egui::Context::default());
        tonex.fx[FX_PITCH].model = (FXCAT_PITCH << 3) | PITCH_HARMONIZER;
        tonex.fx[FX_PITCH].p = [104, 0, 73, 64]; // A, Major, +3rd
        assert_eq!(super::block_subtitle(&tonex, FX_PITCH), "Harmonizer (A +3rd)");
        tonex.v16_extras.fx_ext_p[FX_PITCH][0] = 3;
        assert_eq!(super::block_subtitle(&tonex, FX_PITCH), "Harmonizer (A +3rd -4th)");
        tonex.v16_extras.fx_ext_p[FX_PITCH][0] = 8;
        assert_eq!(super::block_subtitle(&tonex, FX_PITCH), "Harmonizer (A +3rd +6th)");
        tonex.v16_extras.fx_ext_p[FX_PITCH][0] = 9;
        assert_eq!(super::block_subtitle(&tonex, FX_PITCH), "Harmonizer (A +3rd)");
        tonex.fw_ver = Some((1, 4, 44));
        assert!(!tonex.supports_harmony2());
        tonex.fw_ver = Some((1, 4, 45));
        assert!(tonex.supports_harmony2());
    }

    #[test]
    fn output_card_lr_levels_opt_in_and_balanced_mono_pause() {
        let render = |fw: (u8, u8, u8), lr_on: bool, bal_on: bool| -> Vec<String> {
            let ctx = egui::Context::default();
            let mut tonex = TonexManager::new(ctx.clone());
            tonex.fw_ver = Some(fw);
            tonex.out_lr_split = lr_on;
            tonex.out_bal_mono = bal_on;
            let mut intents = Vec::new();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(960.0, 900.0))),
                    ..Default::default()
                },
                |ctx| {
                    openrig_core::layout::set(ctx, openrig_core::layout::Layout::classify(egui::vec2(960.0, 900.0), false));
                    egui::CentralPanel::default().show(ctx, |ui| {
                        output_inspector_card(ui, &tonex, 0.0, false, None, &mut intents);
                    });
                },
            );
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::epaint::Shape::Text(ts) => Some(ts.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };

        // Default OFF: checkbox present, zero extra L/R sliders.
        let off = render((1, 4, 45), false, false);
        assert!(off.iter().any(|t| t == "Separate L / R global levels"), "{off:?}");
        assert!(!off.iter().any(|t| t == "Output Left" || t == "Output Right"));

        // Opted IN: both sliders and Reset 0 dB visible.
        let on = render((1, 4, 45), true, false);
        assert!(on.iter().any(|t| t == "Output Left"), "{on:?}");
        assert!(on.iter().any(|t| t == "Output Right"), "{on:?}");
        assert!(on.iter().any(|t| t == "Reset 0 dB"), "{on:?}");
        assert!(!on.iter().any(|t| t.contains("paused while Balanced Mono")));

        // Opted IN + Balanced Mono active: pause note shown.
        let paused = render((1, 4, 45), true, true);
        assert!(
            paused.iter().any(|t| t.contains("Separate L/R output levels are paused while Balanced Mono is active.")),
            "{paused:?}"
        );

        // Older FW v1.4.44: hides L/R sliders even if flag were set.
        let old = render((1, 4, 44), true, false);
        assert!(!old.iter().any(|t| t == "Output Left" || t == "Output Right"));
    }
}

/// True when `block_inspector_card` renders the full `v16_out_vol_row` slider for `(eff_blk, sub_m)`.
pub(super) fn block_shows_out_vol_row(eff_blk: usize, sub_m: u8, v16: bool, stereo_ok: bool) -> bool {
    match eff_blk {
        FX_PITCH | FX_FILTER | FX_MOD | FX_MOD2 | FX_DELAY | FX_REVERB => true,
        FX_EQ => sub_m < 4,
        FX_FREEZE => matches!(
            sub_m,
            pod_midi::tonex::FXFRZ_AUTO_SWELL | pod_midi::tonex::FXFRZ_GRABBER
        ),
        FX_DRIVE2 => matches!(
            sub_m,
            pod_midi::tonex::FXDRV2_BITCRUSH | pod_midi::tonex::FXDRV2_TAPE | pod_midi::tonex::FXDRV2_SAG
        ),
        FX_DYNEQ => {
            let shown_sub = if stereo_ok || sub_m == pod_midi::tonex::FXEXT_DOUBLER {
                sub_m.min(7)
            } else if v16 {
                sub_m.min(6)
            } else {
                0
            };
            shown_sub != pod_midi::tonex::FXEXT_DYNEQ
        }
        _ => false,
    }
}

/// The "not on the pedal" card's pulse, 0..0.6: three slow breaths over 6 s when the card appears
/// for a (viewed setlist, pedal setlist) pair, then 0. Keeps the frames coming while it beats.
fn push_card_pulse(ctx: &egui::Context, key: (usize, Option<usize>)) -> f32 {
    const BEATS: f64 = 3.0;
    const BEAT_S: f64 = 2.0;
    let id = egui::Id::new("tonex_push_card_since");
    let now = ctx.input(|i| i.time);
    let since = ctx.data_mut(|d| {
        let e = d.get_temp_mut_or_insert_with(id, || (key, now));
        if e.0 != key {
            *e = (key, now);
        }
        e.1
    });
    let t = now - since;
    if !(0.0..BEATS * BEAT_S).contains(&t) {
        return 0.0;
    }
    ctx.request_repaint();
    (0.3 - 0.3 * (t / BEAT_S * std::f64::consts::TAU).cos()) as f32
}

/// `name` cut to `max` characters with an ellipsis, for a button.
fn short_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_string()
    } else {
        format!("{}…", name.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}
