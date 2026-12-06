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
    block_category_title, TempoSubdiv, TonexIntent, TonexManager, TonexSelection,
};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use openrig_core::views::audio_panel::{show_dual_rig_panel, AudioPanelLabels};
use openrig_core::views::eq_panel::{cut_sliders, show_multiband_eq_panel, EqPanelMode};
use openrig_core::widgets::{apply_wheel_f32, apply_wheel_u8, apply_wheel_u8_distinct};
use openrig_core::mapping::{MappingAction, MappingInfo};
use openrig_core::rig::{self, card_frame, inline_label, left_label, BlockActions, BlockTile, BlockType, FlowHost, FlowLayout, FlowView, InspectorHost, IoTile, LaneSpec, NodeId, NodeTile, RigEvent};
use openrig_core::CoreShell;
use pod_midi::map::Target;
use pod_midi::tonex::{
    fx_effective_block, fx_encode_model, fx_is_assignable, fx_sub_model, TonexCabMicCfg,
    ASSIGNABLE_FX_CATEGORIES, CC_AB_SLOT_A, CC_AB_SLOT_B, CC_BASS, CC_COLOR, CC_GAIN, CC_HP_BOOST,
    CC_INPUT_TRIM, CC_MID, CC_ROUTE, CC_STOMP_MODE, CC_TRAILS, CC_TREBLE, CC_TUNER, CC_TUNER_HOLD,
    CC_TUNER_MUTE, CC_VOLUME, CC_VOL_FOLLOW, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_EQ,
    FX_FILTER, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1, FX_NAM2, FX_PITCH, FX_REVERB, LANE_A, LANE_B,
    LANE_POST, LANE_PRE, NUM_SLOTS,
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
        FX_EQ     => ("EQ",       "Tone Stack EQ",  Color32::from_rgb(95, 195, 130)),
        FX_MOD    => ("MOD 1",    "Modulation 1",   Color32::from_rgb(90, 165, 245)),
        FX_MOD2   => ("MOD 2",    "Modulation 2",   Color32::from_rgb(80, 210, 245)),
        FX_DELAY  => ("DELAY",    "Stereo Delay",   Color32::from_rgb(70, 205, 195)),
        FX_REVERB => ("REVERB",   "Stereo Reverb",  Color32::from_rgb(175, 125, 245)),
        _         => ("FX",       "Block",          theme::MUTED),
    }
}

const AMP_MODEL_CATALOG: [(u8, &str, &str, &str); 17] = [
    (0,  "NAM Capture",       "NAM A2-Lite Capture (.nam / .namb)",                  "Neural Capture"),
    (1,  "Twin Reverb '65",   "Fender '65 Twin Reverb (Blackface Clean)",            "Guitar · Clean & Blues"),
    (2,  "Bassman '59",       "Fender '59 Bassman Tweed (Warm Blues Breakup)",       "Guitar · Clean & Blues"),
    (3,  "Roland JC-120",     "Roland JC-120 Jazz Chorus (Pristine Solid-State)",    "Guitar · Clean & Blues"),
    (4,  "Dumble ODS",        "Dumble Overdrive Special (Smooth Fusion Lead)",       "Guitar · Clean & Blues"),
    (5,  "Vox AC30",          "Vox AC30 Top Boost (British Class-A EL84 Chime)",     "Guitar · British Crunch"),
    (6,  "Marshall Plexi",    "Marshall 1959 Super Lead Plexi (Classic Rock)",       "Guitar · British Crunch"),
    (7,  "Marshall JCM800",   "Marshall JCM800 2203 (80s Hard Rock Crunch)",         "Guitar · British Crunch"),
    (8,  "Orange Rockerverb", "Orange Rockerverb 100 (Thick British Crunch)",        "Guitar · British Crunch"),
    (9,  "Dual Rectifier",    "Mesa Boogie Dual Rectifier (Modern High-Gain)",       "Guitar · High-Gain & Metal"),
    (10, "Mesa Mark V",       "Mesa Boogie Mark IIC+ / Mark V (Tight Liquid Lead)",  "Guitar · High-Gain & Metal"),
    (11, "Peavey 5150",       "Peavey 5150 / EVH 5150 III (Blistering Metal)",       "Guitar · High-Gain & Metal"),
    (12, "Soldano SLO-100",   "Soldano SLO-100 (Singing High-Gain Harmonics)",       "Guitar · High-Gain & Metal"),
    (13, "Friedman BE-100",   "Friedman BE-100 (Hot-Rodded British Plexi)",          "Guitar · High-Gain & Metal"),
    (14, "Diezel VH4",        "Diezel VH4 Ch 3 (Percussive Prog Metal)",             "Guitar · High-Gain & Metal"),
    (15, "Ampeg SVT Bass",    "Ampeg SVT Classic (300W Tube Bass Amp)",              "BASS AMPS · All FX & Crossover Split Shared"),
    (16, "Darkglass B7K",     "Darkglass B7K Ultra (Modern Metal Bass Drive)",       "BASS AMPS · All FX & Crossover Split Shared"),
];

const CAB_MODEL_CATALOG: [(u8, &str, &str, &str); 17] = [
    (0,  "Custom .wav IR",    "Custom Uploaded .wav Impulse Response",               "Custom IR"),
    (1,  "Mesa 4x12 V30",     "Mesa Boogie Rectifier 4x12 (Celestion Vintage 30)",   "Guitar · 4x12 Cabinets"),
    (2,  "Marshall 4x12 GB",  "Marshall 1960A 4x12 (Celestion Greenback G12M-25)",   "Guitar · 4x12 Cabinets"),
    (3,  "Marshall 4x12 T75", "Marshall 1960B 4x12 (Celestion G12T-75)",             "Guitar · 4x12 Cabinets"),
    (4,  "EVH 5150 4x12",     "EVH 5150 III 4x12 (Celestion G12EVH)",                "Guitar · 4x12 Cabinets"),
    (5,  "Orange PPC412",     "Orange PPC412 4x12 (Celestion Vintage 30 Dark)",      "Guitar · 4x12 Cabinets"),
    (6,  "Bogner Uberkab",    "Bogner Uberkab 4x12 (Celestion V30 + G12T-75 Mix)",   "Guitar · 4x12 Cabinets"),
    (7,  "Friedman 4x12",     "Friedman 4x12 (Celestion Greenback + V30 Mix)",       "Guitar · 4x12 Cabinets"),
    (8,  "Fender Twin 2x12",  "Fender '65 Twin 2x12 Open-Back (Jensen C12K)",         "Guitar · 2x12 & 1x12 Cabinets"),
    (9,  "Vox AC30 2x12",     "Vox AC30 2x12 Open-Back (Celestion Alnico Blue)",     "Guitar · 2x12 & 1x12 Cabinets"),
    (10, "Mesa 2x12 V30",     "Mesa Boogie 2x12 Horizontal (Celestion Vintage 30)",  "Guitar · 2x12 & 1x12 Cabinets"),
    (11, "Roland JC 2x12",    "Roland JC-120 2x12 Open-Back (Clean Hi-Fi)",          "Guitar · 2x12 & 1x12 Cabinets"),
    (12, "Bassman 4x10",      "Fender '59 Bassman 4x10 Open-Back (Jensen P10R)",     "Guitar · 2x12 & 1x12 Cabinets"),
    (13, "Tweed 1x12",        "Fender Tweed Deluxe 1x12 Open-Back (Jensen P12Q)",    "Guitar · 2x12 & 1x12 Cabinets"),
    (14, "Creamback 1x12",    "Boutique 1x12 (Celestion Creamback G12M-65)",         "Guitar · 2x12 & 1x12 Cabinets"),
    (15, "Ampeg 8x10 Bass",   "Ampeg SVT-810E 8x10 Fridge (Classic Rock Bass)",      "BASS CABINETS"),
    (16, "4x10+Horn Bass",    "Aguilar / Ampeg 4x10 + Tweeter (Modern Bass)",        "BASS CABINETS"),
];

const MIC_NAMES: [&str; 8] = [
    "Shure SM57 (Dynamic)",
    "Royer R-121 (Ribbon)",
    "Sennheiser MD421 (Dynamic)",
    "Neumann U87 (Condenser)",
    "Sennheiser e906 (Dynamic)",
    "AKG C414 (Condenser)",
    "Shure SM7B (Dynamic)",
    "Beyerdynamic M160 (Ribbon)",
];

const MIC_SHORT: [&str; 8] = ["SM57", "R-121", "MD421", "U87", "e906", "C414", "SM7B", "M160"];

fn amp_short_name(model: u8) -> &'static str {
    AMP_MODEL_CATALOG.iter().find(|(id, _, _, _)| *id == model).map(|(_, s, _, _)| *s).unwrap_or("Amp Model")
}

fn amp_full_name(model: u8) -> &'static str {
    AMP_MODEL_CATALOG.iter().find(|(id, _, _, _)| *id == model).map(|(_, _, f, _)| *f).unwrap_or("NAM A2-Lite Capture")
}

fn cab_short_name(model: u8) -> &'static str {
    CAB_MODEL_CATALOG.iter().find(|(id, _, _, _)| *id == model).map(|(_, s, _, _)| *s).unwrap_or("Cab IR")
}

fn cab_full_name(model: u8) -> &'static str {
    CAB_MODEL_CATALOG.iter().find(|(id, _, _, _)| *id == model).map(|(_, _, f, _)| *f).unwrap_or("Custom .wav IR")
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
    ui.horizontal_wrapped(|ui| {
        inline_label(ui, RichText::new(label).size(12.0).color(theme::MUTED));
        let mut m = current_sub;
        let prev = m;
        for (i, &nm) in names.iter().enumerate() {
            ui.selectable_value(&mut m, i as u8, nm);
        }
        if m != prev {
            out.push(Intent::Tonex(TonexIntent::SetFxModel {
                block: blk,
                model: fx_encode_model(blk, eff_blk, m),
            }));
        }
    });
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
        ui.set_width(460.0);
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
            IrPrompt::MemoryFull { then, .. } => {
                ui.heading("IR memory full");
                ui.add_space(6.0);
                let what = match then {
                    Cab2Action::LoadIr(path) => format!("load \"{}\" into Cab 2", file_name(path)),
                    Cab2Action::Enable => "switch Cab 2 on".to_string(),
                };
                ui.label(format!(
                    "Cab 1 plays a 2048-sample IR, which uses Cab 2's memory. To {what}, Cab 1's IR has to be shortened to 1024 samples."
                ));
                ui.add_space(10.0);
                button(ui, "Shorten Cab 1's IR and continue", IrPromptChoice::ShortenCab1, true);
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
        ui.set_width(440.0);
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
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("tonex-delay-cap-popup")).show(ctx, |ui| {
        ui.set_width(470.0);
        ui.heading(RichText::new("Two delays on: 435 ms of delay memory in all").color(theme::WARN));
        ui.add_space(6.0);
        ui.label("The two delays share the pedal's 435 ms of delay memory, and together they're set longer. To fit:");
        ui.add_space(4.0);
        for &(b, ms, p0) in &p.long {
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

pub fn show_cpu_warn_popup(ctx: &egui::Context, tonex: &mut TonexManager) {
    if !tonex.cpu_warn_popup {
        return;
    }
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("tonex-cpu-warn-popup")).show(ctx, |ui| {
        ui.set_width(430.0);
        ui.heading(RichText::new(format!("⚠ High ToneX One DSP CPU ({}%)", tonex.cpu_pct)).color(theme::ERR));
        ui.add_space(6.0);
        ui.label(
            "ToneX One processes audio in 1.0 ms real-time blocks at 600 MHz. \
             Up to ~90–92% CPU is completely safe, but pushing past ~95% can cause occasional audio crackles or dropouts.",
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new("Tip: Bypassed effects cost 0% CPU. To free headroom, bypass an unused effect or disable NAM 2.")
                .size(11.5)
                .color(theme::MUTED),
        );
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
pub fn show_library(
    ctx: &egui::Context,
    shell: &mut CoreShell,
    tonex: &mut TonexManager,
    midi: Midi,
    out: &mut Vec<Intent>,
) {
    if !openrig_core::widgets::panel_visible(ctx, "tonex_library") {
        return;
    }
    let panel = egui::SidePanel::left("tonex_library")
        .default_width(248.0)
        .width_range(200.0..=520.0)
        .resizable(true)
        .frame(egui::Frame::default().fill(theme::PANEL).inner_margin(12.0));
    panel.show(ctx, |ui| {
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
            child.set_clip_rect(panel_body.intersect(ui.clip_rect()));
            let ui = &mut child;
            let panel_w = panel_body.width();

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
                                "This setlist is currently loaded on your connected ToneX One",
                            )
                        } else {
                            (
                                theme::WARN,
                                "Not on pedal",
                                "This setlist is only selected on PC. Click Push to Pedal to send it to ToneX One.",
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
            const ROW_H: f32 = 24.0;
            const BTN_SQ: f32 = 26.0;
            ui.allocate_ui_with_layout(
                vec2(panel_w, ROW_H),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let saved_pad = ui.spacing().button_padding;
                    if let Some(mut draft) = renaming {
                        ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                        let cancel = ui
                            .add_sized(vec2(BTN_SQ, ROW_H), egui::Button::new("✕"))
                            .on_hover_text("Cancel rename")
                            .clicked();
                        let ok = ui
                            .add_sized(vec2(BTN_SQ, ROW_H), egui::Button::new("✓"))
                            .on_hover_text("Save setlist name")
                            .clicked();
                        ui.spacing_mut().button_padding = saved_pad;
                        let edit_w = ui.available_width().max(60.0);
                        let resp = ui.add_sized(
                            vec2(edit_w, ROW_H),
                            egui::TextEdit::singleline(&mut draft).hint_text("Setlist name"),
                        );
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
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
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
                            .add_sized(vec2(BTN_SQ, ROW_H), egui::Button::new("⋯"))
                            .on_hover_text("Rename or delete this setlist");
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
                                    if ui
                                        .button("Resync to pedal")
                                        .on_hover_text("Re-upload all saved captures & FX chains in this setlist to ToneX One")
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
                                if ui.button("Export Setlist… (.txsetlist)").on_hover_text("Export this 16-slot setlist with all embedded NAM captures & Cab IRs").clicked() {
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
                                ui.separator();
                                ui.label(RichText::new("Factory Showcase Bank").size(10.5).strong().color(theme::MUTED));
                                if ui.button("Restore \"Showcase\" Setlist").on_hover_text("Load/reset the 16-slot factory showcase rig bank (clean, crunch, fusion, prog metal, dual-amp stereo, bass bi-amp & more)").clicked() {
                                    out.push(Intent::Tonex(TonexIntent::LoadArtistSetlist));
                                    ui.memory_mut(|m| m.close_popup());
                                }
                            },
                        );

                        if ui
                            .add_sized(vec2(BTN_SQ, ROW_H), egui::Button::new("+"))
                            .on_hover_text("Create a new 16-slot setlist bank on PC")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::NewSetlist));
                        }

                        ui.spacing_mut().button_padding = saved_pad;
                        ui.spacing_mut().interact_size.y = ROW_H;
                        let combo_w = ui.available_width().max(60.0);
                        egui::ComboBox::from_id_salt("tonex_setlist_pick")
                            .selected_text(&cur_name)
                            .truncate()
                            .width(combo_w)
                            .show_ui(ui, |ui| {
                                for (i, sl) in tonex.setlists.iter().enumerate() {
                                    let is_hw = connected && tonex.pedal_setlist == Some(i);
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
                    }
                },
            );

            // If connected and viewing a setlist that is NOT the one loaded on the pedal (e.g.
            // right after + New or Import Setlist), show an unmistakable callout with Push / Switch.
            if connected && !on_pedal {
                ui.add_space(6.0);
                let other = tonex.other_pedal_setlist().map(|(i, n)| (i, n.to_string()));
                egui::Frame::NONE
                    .fill(Color32::from_rgb(48, 38, 22))
                    .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.6)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let inner_w = (panel_w - 18.0).max(80.0);
                        ui.set_width(inner_w);
                        if let Some((_, ref p_name)) = other {
                            ui.label(
                                RichText::new(format!("Pedal has \"{p_name}\""))
                                    .size(11.0)
                                    .color(theme::WARN),
                            );
                        } else {
                            ui.label(
                                RichText::new("Not loaded on pedal yet")
                                    .size(11.0)
                                    .color(theme::WARN),
                            );
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let push_btn = egui::Button::new(
                                RichText::new("Push to Pedal").size(11.5).color(theme::WARN),
                            )
                            .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.75)));
                            if ui
                                .add(push_btn)
                                .on_hover_text("Upload all saved captures & FX chains in this setlist to ToneX One")
                                .clicked()
                            {
                                out.push(Intent::Tonex(TonexIntent::PushAllSaved));
                            }
                            if let Some((p_idx, _)) = other {
                                if ui
                                    .button(RichText::new("Switch back").size(11.5))
                                    .on_hover_text("Switch back to the setlist currently loaded on the pedal")
                                    .clicked()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SelectSetlist(p_idx)));
                                }
                            }
                        });
                    });
            }

            ui.add_space(10.0);
            section(ui, "16 Hardware Preset Slots");
            // Leave 14px on the right for the vertical scrollbar so rows sit cleanly beside it.
            let row_w = (panel_w - 14.0).max(120.0);
            let render_slots = |ui: &mut egui::Ui, tonex: &mut TonexManager, out: &mut Vec<Intent>, max_h: Option<f32>| {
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
                    let mask = if setlist_on_pedal { tonex.valid_mask } else { 0 };
                    let mut start_rename: Option<(u8, String)> = None;
                    for s in 0..NUM_SLOTS {
                        let s_u8 = s as u8;
                        let is_active = setlist_on_pedal && active == s_u8;
                        let is_selected = selected == s_u8;
                        let is_dirty = setlist_on_pedal && tonex.is_slot_dirty(s_u8);
                        let is_renaming = tonex.renaming_slot.as_ref().is_some_and(|(rs, _, _)| *rs == s_u8);
                        let loaded_hw = (mask & (1u16 << s)) != 0;
                        let raw_name = tonex.presets()[s].name.clone();
                        let title = if raw_name.is_empty() {
                            if loaded_hw { format!("Slot {} (Loaded)", s + 1) } else { format!("Slot {} (Empty)", s + 1) }
                        } else {
                            raw_name.clone()
                        };
                        let (dot_color, cycle_step_info) = slot_pedal_led_color(tonex, s_u8);

                        let fill = if is_dirty {
                            Color32::from_rgb(62, 34, 36)
                        } else if is_active {
                            Color32::from_rgb(38, 56, 46)
                        } else if is_selected {
                            Color32::from_rgb(42, 46, 56)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if is_dirty {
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
                        let row_h = if is_dirty { 56.0 } else { 28.0 };

                        // Allocate exact fixed-width row rect and register click+drag UNDERNEATH
                        // the inline Save/Reset buttons & rename field so they receive input first.
                        let (rect, _) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                        let row_id = ui.make_persistent_id(("tonex_slot_row", s));
                        let row_sense = if is_renaming { Sense::hover() } else { Sense::click_and_drag() };
                        let resp = ui
                            .interact(rect, row_id, row_sense)
                            .on_hover_text("Click to select · Double-click to rename · Drag to swap · Right-click: Rename / Duplicate / Save / MIDI");
                        if !is_renaming {
                            resp.dnd_set_drag_payload(DraggedTonexSlot(s_u8));
                        }
                        if let Some(d) = resp.dnd_release_payload::<DraggedTonexSlot>() {
                            if d.0 != s_u8 {
                                out.push(Intent::Tonex(TonexIntent::SwapSlots { a: d.0, b: s_u8 }));
                            }
                        }
                        let dnd_hover = resp.dnd_hover_payload::<DraggedTonexSlot>().is_some_and(|d| d.0 != s_u8);
                        if !is_renaming && resp.dragged() {
                            if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tonex_slot_drag_ghost"));
                                let gp = ui.ctx().layer_painter(layer);
                                let ghost_txt = format!("{:02}  {}", s + 1, display_title);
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

                        // Top line (y centered at rect.top() + 14.0): LED dot + slot num + scrolling name (or inline rename) + optional 2xNAM tag
                        let top_cy = rect.top() + 14.0;
                        let dot_center = pos2(rect.left() + 13.0, top_cy);
                        let effective_dot = if !loaded_hw {
                            Color32::from_rgb(55, 58, 64)
                        } else if tonex.stomp_mode == 2 && tonex.ext_led_mode != 0 && cycle_step_info.is_none() {
                            Color32::from_rgb(72, 76, 86)
                        } else {
                            dot_color
                        };
                        painter.circle_filled(dot_center, 4.5, effective_dot);
                        painter.text(
                            pos2(rect.left() + 24.0, top_cy),
                            egui::Align2::LEFT_CENTER,
                            format!("{:02}", s + 1),
                            egui::FontId::monospace(11.0),
                            if is_dirty { theme::ERR } else { theme::MUTED },
                        );

                        let title_left = rect.left() + 44.0;
                        if is_renaming {
                            let edit_rect = egui::Rect::from_min_max(
                                pos2(title_left - 2.0, rect.top() + 3.0),
                                pos2((rect.right() - 6.0).max(title_left + 20.0), rect.top() + 25.0),
                            );
                            let mut finish_commit: Option<String> = None;
                            let mut finish_cancel = false;
                            if let Some((_, draft, just_opened)) = tonex.renaming_slot.as_mut() {
                                let edit_w = (edit_rect.width() - 8.0).max(20.0);
                                let r = ui.put(
                                    edit_rect,
                                    egui::TextEdit::singleline(draft)
                                        .font(egui::FontId::proportional(12.5))
                                        .char_limit(48)
                                        .desired_width(edit_w)
                                        .hint_text(format!("Slot {} name", s + 1)),
                                );
                                let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                                if *just_opened {
                                    r.request_focus();
                                    *just_opened = false;
                                } else if esc {
                                    finish_cancel = true;
                                } else if enter || r.clicked_elsewhere() || r.lost_focus() {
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
                            let mut title_right = rect.right() - 8.0;
                            // Key and MIDI badges, the same shared widget every OpenRig app uses.
                            let map = midi_menu::info(ui.ctx(), &Target::TonexPreset { slot: s_u8 }, midi);
                            let used = openrig_core::widgets::paint_mapping_badges(painter, pos2(title_right, top_cy), true, map.key.as_deref(), map.midi.as_deref());
                            if used > 0.0 {
                                title_right = (title_right - used - 3.0).max(title_left);
                            }

                            let title_rect = egui::Rect::from_min_max(
                                pos2(title_left, rect.top() + 3.0),
                                pos2(title_right, rect.top() + 25.0),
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
                            let bot_cy = rect.bottom() - 15.0;
                            ui.painter().text(
                                pos2(rect.left() + 10.0, bot_cy),
                                egui::Align2::LEFT_CENTER,
                                "Unsaved",
                                egui::FontId::proportional(10.5),
                                theme::ERR,
                            );

                            let btn_h = 20.0;
                            let reset_w = 54.0;
                            let save_w = 50.0;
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
                                    egui::Button::new(RichText::new("Save").size(11.0).strong().color(theme::OK))
                                        .wrap_mode(egui::TextWrapMode::Extend)
                                        .small(),
                                )
                                .on_hover_text("Save current FX chain, order, and knobs to ToneX One (Ctrl+S)");
                            if save_resp.clicked() {
                                out.push(Intent::Tonex(TonexIntent::SaveSlot(s_u8)));
                                row_action_clicked = true;
                            }

                            let reset_resp = ui
                                .put(
                                    reset_rect,
                                    egui::Button::new(RichText::new("Reset").size(11.0).color(theme::WARN))
                                        .wrap_mode(egui::TextWrapMode::Extend)
                                        .small(),
                                )
                                .on_hover_text("Discard unsaved edits and restore saved preset on ToneX One");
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
                        midi_menu::attach_with(&resp, Target::TonexPreset { slot: s_u8 }, midi, out, |ui, out| {
                            if ui.button("Rename").clicked() {
                                start_rename = Some((s_u8, raw_name.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Duplicate to Slot…").clicked() {
                                out.push(Intent::Tonex(TonexIntent::OpenDuplicateModal(s_u8)));
                                ui.close_menu();
                            }
                            if ui.button("Save Current Rig Here").clicked() {
                                out.push(Intent::Tonex(TonexIntent::SaveSlot(s_u8)));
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
        });
}

/// Modal dialog asking which Setlist & Slot to duplicate a ToneX One preset into.
pub fn show_duplicate_dialog(ctx: &egui::Context, tonex: &mut TonexManager, out: &mut Vec<Intent>) {
    let Some(mut draft) = tonex.dup_modal.clone() else { return };
    let src_idx = (draft.src_slot as usize).min(NUM_SLOTS - 1);
    let src_title = {
        let n = &tonex.presets()[src_idx].name;
        if n.is_empty() { format!("Slot {:02}", src_idx + 1) } else { n.clone() }
    };
    let mut close = false;

    let modal = egui::Modal::new(egui::Id::new("tonex-duplicate-dialog")).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.heading(format!("Duplicate Slot {:02} \"{}\" to…", src_idx + 1, src_title));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("New Name:");
            ui.add(egui::TextEdit::singleline(&mut draft.name).desired_width(220.0).char_limit(24));
            ui.add_space(8.0);
            ui.label("Setlist:");
            let cur_sl_name = tonex.setlists.get(draft.dst_setlist).map(|s| s.name.as_str()).unwrap_or("Main Setlist").to_string();
            egui::ComboBox::from_id_salt("tonex_dup_setlist")
                .selected_text(&cur_sl_name)
                .width(140.0)
                .show_ui(ui, |ui| {
                    for (i, sl) in tonex.setlists.iter().enumerate() {
                        ui.selectable_value(&mut draft.dst_setlist, i, &sl.name);
                    }
                });
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Pick destination preset slot (copies NAM 1, NAM 2, Cab IRs, Split routing, and full 14-block FX chain):").size(11.5).color(theme::MUTED));
        ui.add_space(6.0);

        let same_setlist = draft.dst_setlist == tonex.active_setlist;
        let dst_slots = tonex.setlists.get(draft.dst_setlist).map(|s| s.slots.clone()).unwrap_or_default();
        egui::Grid::new("tonex_dup_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for s in 0..NUM_SLOTS {
                let s_u8 = s as u8;
                let is_same = same_setlist && s_u8 == draft.src_slot;
                let p = &dst_slots[s];
                let loaded_hw = same_setlist && (tonex.valid_mask & (1u16 << s)) != 0;
                let lbl = if p.name.is_empty() {
                    if loaded_hw { format!("{:02}  Slot {} (Loaded)", s + 1, s + 1) } else { format!("{:02}  (Empty)", s + 1) }
                } else {
                    format!("{:02}  {}", s + 1, p.name)
                };
                let dot_col = if same_setlist {
                    slot_pedal_led_color(tonex, s_u8).0
                } else {
                    PALETTE_COLORS[(p.color_idx as usize) & 7]
                };
                let btn = egui::Button::new(
                    RichText::new(lbl).color(if is_same { theme::MUTED } else { theme::TEXT }),
                )
                .min_size(vec2(246.0, 26.0))
                .stroke(Stroke::new(1.0_f32, if loaded_hw { dot_col.gamma_multiply(0.65) } else { Color32::from_rgb(55, 58, 66) }));
                if ui.add_enabled(!is_same, btn).clicked() {
                    out.push(Intent::Tonex(TonexIntent::DuplicateSlot {
                        src_slot: draft.src_slot,
                        dst_setlist: draft.dst_setlist,
                        dst_slot: s_u8,
                        name: draft.name.clone(),
                    }));
                    close = true;
                }
                if s % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        ui.add_space(8.0);
        if ui.button("Cancel").clicked() {
            close = true;
        }
    });

    if close || modal.should_close() {
        tonex.dup_modal = None;
    } else {
        tonex.dup_modal = Some(draft);
    }
}

/// Center workspace: sleek top strip + responsive wrapping Signal Flow (IN -> 12 FX -> OUT) + Inspector stack.
pub fn show_workspace(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    tonex: &mut TonexManager,
    midi: Midi,
    out: &mut Vec<Intent>,
) {
    knob_menu::publish(ctx, tonex);
    unsaved::publish(ctx, tonex);
    let connected = tonex.is_connected();
    let audio_st = tonex.audio_status();
    if connected || audio_st.listen_active || audio_st.input_active {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    if let Some(err) = &tonex.error {
        ui.label(RichText::new(err).color(theme::ERR));
    }

    // Hardware bar: play controls on the first row; Footswitch / Cycle LED / Pedal knobs on the next.
    let (in_peak, out_peak) = tonex.audio_peaks();
    let show_toolbar = openrig_core::widgets::panel_visible(ctx, "tonex_toolbar");
    if show_toolbar {
    rig::toolbar::toolbar(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                // Master Bypass
                let byp_lbl = if tonex.bypass { "Bypass: ON (Clean DI)" } else { "Rig Active" };
                let byp_btn = ui
                    .add(egui::Button::new(RichText::new(byp_lbl).strong().size(12.0).color(if tonex.bypass { theme::WARN } else { theme::OK })))
                    .on_hover_text("Master Bypass for the entire ToneX One chain (CC 19) · right-click: Map Key / MIDI");
                if byp_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleBypass));
                }
                midi_menu::attach(&byp_btn, Target::TonexBypass, midi, out);

                ui.separator();
                let tr_on = tonex.trails_enabled;
                let tr_btn = ui
                    .add(egui::Button::new(RichText::new(if tr_on { "Trails: ON" } else { "Trails: OFF" }).size(11.5).color(if tr_on { theme::OK } else { theme::MUTED })))
                    .on_hover_text("Delay & Reverb Spillover / Trails (CC 29) · right-click: Map Key / MIDI");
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
                         On the pedal: tap ALT 5 times (green = on, red = off)."
                    } else {
                        "Auto-save needs OpenRig installed on the pedal (Firmware → Step 3): \
                         firmware tested in RAM never writes to the pedal's memory."
                    };
                    let btn = ui.add_enabled(auto.writable, egui::Button::new(label)).on_hover_text(hover).on_disabled_hover_text(hover);
                    if btn.clicked() {
                        out.push(Intent::Tonex(TonexIntent::SetAutosave(!on)));
                    }
                }

                let tun_on = tonex.tuner_active;
                let tun_btn = ui
                    .add(egui::Button::new(RichText::new(if tun_on { "Tuner: ON" } else { "Tuner" }).strong().size(11.5).color(if tun_on { Color32::from_rgb(65, 225, 235) } else { theme::TEXT })))
                    .on_hover_text("Onboard Chromatic Guitar Tuner (CC 30) · right-click: Map Key / MIDI");
                if tun_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER, value: if tun_on { 0 } else { 127 } }));
                }
                midi_menu::attach(&tun_btn, Target::TonexTuner, midi, out);

                // A/B Tone Compare (compact pill)
                let (ab_lbl, ab_col) = match &tonex.ab_compare {
                    None => ("A/B", theme::MUTED),
                    Some(ab) if ab.listening_b => ("B · Ref", theme::WARN),
                    Some(_) => ("A · Live", theme::OK),
                };
                let ab_btn = ui
                    .add(egui::Button::new(RichText::new(ab_lbl).strong().size(11.5).color(ab_col)))
                    .on_hover_text("A/B Tone Compare: click once to snapshot Reference B, then tweak your rig and click again to flip A ↔ B · right-click: Map Key / MIDI");
                if ab_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleAbCompare));
                }
                midi_menu::attach(&ab_btn, Target::TonexAbCompare, midi, out);
                if tonex.ab_compare.is_some()
                    && ui.small_button("×").on_hover_text("Exit A/B Compare (keep current tone)").clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::ClearAbCompare));
                }

                // Tap Tempo + editable BPM
                let tap_btn = ui
                    .add(egui::Button::new(RichText::new("Tap").strong().size(11.5).color(theme::TEXT)))
                    .on_hover_text("Tap rhythmically to set BPM for synced Delay / Mod 1 / Mod 2 · right-click: Map Key / MIDI");
                if tap_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::TapTempo));
                }
                midi_menu::attach(&tap_btn, Target::TonexTapTempo, midi, out);
                let mut bpm_val = tonex.bpm;
                let mut bpm_resp = ui
                    .add(
                        egui::DragValue::new(&mut bpm_val)
                            .range(40.0..=240.0)
                            .speed(0.5)
                            .max_decimals(0)
                            .suffix(" BPM"),
                    )
                    .on_hover_text("Drag, scroll wheel (±1 BPM), or double-click to type exact BPM (40–240)");
                apply_wheel_f32(ui, &mut bpm_resp, &mut bpm_val, 40.0..=240.0, 1.0);
                if bpm_resp.changed() {
                    out.push(Intent::Tonex(TonexIntent::SetBpm(bpm_val)));
                }
            });

            ui.horizontal_wrapped(|ui| {
                if tonex.stomp_mode == 2 && tonex.ext_led_mode != 0 {
                    // Extended Cycle: pedal LEDs show the step's bank color & 4-LED pattern.
                    let (led_col, step_info) = slot_pedal_led_color(tonex, tonex.selected_slot);
                    if let Some((step, mask)) = step_info {
                        let letter = (b'A' + step as u8) as char;
                        let resp = ui
                            .horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(RichText::new(format!("Cycle {letter}:")).size(11.5).color(theme::MUTED));
                                for bit in 0..4u8 {
                                    let lit = (mask & (1u8 << bit)) != 0;
                                    let (r, _) = ui.allocate_exact_size(vec2(9.0, 12.0), Sense::click());
                                    ui.painter().circle_filled(
                                        r.center(),
                                        3.8,
                                        if lit { led_col } else { Color32::from_rgb(52, 56, 66) },
                                    );
                                }
                            })
                            .response
                            .interact(Sense::click())
                            .on_hover_text("Pedal LEDs follow the Extended Cycle bank color — click to configure Cycle Steps");
                        if resp.clicked() {
                            tonex.show_hardware_drawer = true;
                            tonex.show_knob_drawer = false;
                        }
                    } else if ui
                        .add(
                            egui::Button::new(RichText::new("Cycle: Not in Cycle").size(11.0).color(theme::MUTED))
                                .frame(false),
                        )
                        .on_hover_text("Assign this slot to a Cycle Step to give it a bank LED color")
                        .clicked()
                    {
                        tonex.show_hardware_drawer = true;
                        tonex.show_knob_drawer = false;
                    }
                } else {
                    ui.label(RichText::new("LED:").size(11.5).color(theme::MUTED));
                    for (ci, &col) in PALETTE_COLORS.iter().enumerate() {
                        let sel = tonex.color_idx as usize == ci;
                        let (rect, resp) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::click());
                        ui.painter().circle_filled(rect.center(), 5.5, col);
                        if sel {
                            ui.painter().circle_stroke(rect.center(), 7.0, Stroke::new(1.5_f32, Color32::WHITE));
                        }
                        if resp.on_hover_text(format!("Preset LED Color: {}", PALETTE_NAMES[ci])).clicked() {
                            out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_COLOR, value: ci as u8 }));
                        }
                    }
                }

                ui.separator();
                let mode_summary = match tonex.stomp_mode {
                    0 => format!("Footswitch: A/B ({:02}↔{:02})", tonex.ab_slot_a + 1, tonex.ab_slot_b + 1),
                    1 => "Footswitch: Stomp Bypass".into(),
                    _ => format!("Footswitch: Cycle ({})", tonex.ext_count),
                };
                let arrow = if tonex.show_hardware_drawer { "▴" } else { "▾" };
                let hw_btn = ui
                    .selectable_label(tonex.show_hardware_drawer, format!("{mode_summary} {arrow}"))
                    .on_hover_text("Configure physical Footswitch mode, Extended Cycle banks, and Tuner stomp options");
                if hw_btn.clicked() {
                    tonex.show_hardware_drawer = !tonex.show_hardware_drawer;
                    if tonex.show_hardware_drawer {
                        tonex.show_knob_drawer = false;
                    }
                }
                knob_menu::toolbar_button(ui, tonex);
            });

            if tonex.tuner_active {
                ui.add_space(6.0);
                show_tuner_bar(ui, tonex, out);
            }

            if tonex.show_hardware_drawer {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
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
                    let ab_r = openrig_core::widgets::choice(ui, &mut mode, 0, "A/B Dual")
                        .on_hover_text("Tap: Slot A <-> Slot B · hold 0.6 s and let go: bypass · right-click: Map Key");
                    midi_menu::attach(&ab_r, Target::TonexStompMode { mode: 0 }, midi, out);
                    footswitch_mode_dots(ui, 1);
                    let st_r = openrig_core::widgets::choice(ui, &mut mode, 1, "Stomp Bypass")
                        .on_hover_text("Tap: bypass · hold 0.6 s and let go: next preset (previous while ALT blinks) · right-click: Map Key");
                    midi_menu::attach(&st_r, Target::TonexStompMode { mode: 1 }, midi, out);
                    footswitch_mode_dots(ui, 2);
                    let ex_r = openrig_core::widgets::choice(ui, &mut mode, 2, "Extended Cycle (A/B/C…)")
                        .on_hover_text("Tap: next step of a 2..16 preset cycle, with 4-LED bank indicator · hold 0.6 s and let go: bypass · right-click: Map Key");
                    midi_menu::attach(&ex_r, Target::TonexStompMode { mode: 2 }, midi, out);
                    if mode != m_prev {
                        let cc_val = match mode { 0 => 0, 1 => 64, _ => 127 };
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_STOMP_MODE, value: cc_val }));
                    }

                    if tonex.stomp_mode == 0 {
                        ui.add_space(4.0);
                        let presets = tonex.presets();
                        let label_for = |s: u8| -> String {
                            let idx = (s as usize).min(NUM_SLOTS - 1);
                            let n = &presets[idx].name;
                            if n.is_empty() { format!("Slot {:02}", idx + 1) } else { format!("{:02}: {}", idx + 1, n) }
                        };
                        ui.label(RichText::new("A:").size(11.5).strong().color(theme::OK));
                        egui::ComboBox::from_id_salt("tonex_ab_a")
                            .selected_text(label_for(tonex.ab_slot_a))
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for s in 0..NUM_SLOTS as u8 {
                                    if ui.selectable_label(tonex.ab_slot_a == s, label_for(s)).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_AB_SLOT_A, value: s }));
                                    }
                                }
                            });
                        ui.label(RichText::new("B:").size(11.5).strong().color(Color32::from_rgb(245, 165, 65)));
                        egui::ComboBox::from_id_salt("tonex_ab_b")
                            .selected_text(label_for(tonex.ab_slot_b))
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for s in 0..NUM_SLOTS as u8 {
                                    if ui.selectable_label(tonex.ab_slot_b == s, label_for(s)).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_AB_SLOT_B, value: s }));
                                    }
                                }
                            });
                    }

                    ui.separator();
                    let mut hold_tuner = tonex.tuner_hold_enabled;
                    if ui
                        .checkbox(&mut hold_tuner, RichText::new("Hold Stomp 3s -> Tuner").size(11.5).color(theme::MUTED))
                        .on_hover_text("Hold physical stomp switch 3 seconds to activate Chromatic Tuner (CC 31)")
                        .changed()
                    {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_HOLD, value: if hold_tuner { 127 } else { 0 } }));
                    }
                    let mut mute_tuner = tonex.tuner_mute;
                    if ui
                        .checkbox(&mut mute_tuner, RichText::new("Mute in Tuner").size(11.5).color(theme::MUTED))
                        .on_hover_text("Mute output while tuning (CC 32)")
                        .changed()
                    {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER_MUTE, value: if mute_tuner { 127 } else { 0 } }));
                    }
                });

                if tonex.stomp_mode == 2 {
                    ui.add_space(6.0);
                    show_ext_cycle_config(ui, tonex, out);
                }
            }

            if tonex.show_knob_drawer {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                knob_menu::drawer(ui, tonex, out);
            }
        });
    } else if tonex.tuner_active {
        rig::toolbar::toolbar(ui, |ui| {
            show_tuner_bar(ui, tonex, out);
        });
    }

    if tonex.cpu_pct >= 90 {
        ui.add_space(6.0);
        rig::toolbar::high_load_banner(
            ui,
            &format!(
                "⚠ High DSP CPU ({}%): approaching ToneX One's 1.0 ms real-time budget — audio may crackle/drop out above ~95%. Bypass an effect or disable NAM 2 for more headroom.",
                tonex.cpu_pct
            ),
        );
    }

    let show_flow = openrig_core::widgets::panel_visible(ctx, "tonex_flow");
    let show_inspector = openrig_core::widgets::panel_visible(ctx, "tonex_inspector");

    if !show_flow && !show_inspector {
        return;
    }

    if show_toolbar || tonex.tuner_active || tonex.cpu_pct >= 90 {
        ui.add_space(8.0);
    }

    // 2. Signal flow and 3. inspector stack: the shared OpenRig rig screen (openrig_core::rig).
    let flow_title = if tonex.split.enabled {
        "Signal Flow · 2-Path Parallel Split (Drag Blocks Across PRE / Path A / Path B / POST)"
    } else {
        "Signal Flow (Click IN / FX / OUT to Edit · Drag Blocks to Reorder)"
    };
    let in_active = connected || audio_st.input_active;
    let out_active = connected || audio_st.listen_active;
    let view = flow_view(tonex, in_peak, out_peak, in_active, out_active);
    let mut filter = tonex.inspector_filter;
    let split_cfg = tonex.split;

    let draw_flow_header = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
        rig::flow_title_row(ui, flow_title, |ui| {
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
        });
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
            rig::inspector_view_bar(ui, &mut filter);
            tonex.inspector_filter = filter;
            ui.add_space(4.0);

            let mut scroll = std::mem::take(&mut tonex.scroll_to_node);
            let mut cards = TonexCards { tonex, midi, out, in_peak, out_peak, in_active, out_active };
            rig::show_inspector_stack(ui, &view, filter, &mut scroll, &mut cards);
            tonex.scroll_to_node = scroll;
        }
        (false, false) => {}
    }
}

/// ToneX One state as the shared rig screen's [`FlowView`].
fn flow_view(tonex: &TonexManager, in_peak: f32, out_peak: f32, in_active: bool, out_active: bool) -> FlowView {
    use crate::di_looper::LooperMode;
    let blocks = tonex
        .chain_order
        .iter()
        .map(|&b| {
            let blk = b as usize;
            let fb = tonex.fx[blk];
            let eff_blk = fx_effective_block(blk, fb.model);
            let (cat, _, color) = block_meta(eff_blk);
            let has_capture = match blk {
                FX_NAM1 => fb.model >= 1 || tonex.nam1_ready,
                FX_NAM2 => fb.model >= 1 || tonex.nam2_ready,
                _ => true,
            };
            BlockTile {
                id: blk,
                lane: tonex.block_lane[blk],
                category: cat.to_string(),
                name: block_subtitle(tonex, blk),
                color,
                enabled: fb.enabled,
                lit: fb.enabled && has_capture && !tonex.bypass,
                toggleable: true,
                draggable: true,
                hover: "Click to edit · Drag onto another block to reorder · Click dot to toggle · Right-click: Copy/Paste, Change Type, Map Key/MIDI".into(),
            }
        })
        .collect();

    let di_mode = tonex.di_looper.snapshot().mode;
    let in_color = match di_mode {
        LooperMode::Recording => theme::ERR,
        LooperMode::Armed => theme::WARN,
        LooperMode::Playing => theme::OK,
        LooperMode::Idle => {
            if tonex.route_mode == 2 { theme::WARN } else { Color32::from_rgb(75, 200, 220) }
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
        LooperMode::Idle => if tonex.route_mode == 2 { "Test Riff" } else { "Guitar In" },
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
    let output = IoTile {
        tag: "OUTPUT".into(),
        title: format!("Out · {}", if tonex.route_mode == 1 { "W/D" } else { "Stereo" }),
        badge: format!("{}%", (tonex.volume as u32 * 100) / 127),
        color: Color32::from_rgb(75, 215, 130),
        fill: Color32::from_rgb(24, 34, 30),
        peak: out_peak,
        active: out_active,
        hover: "Click to adjust Master Output Volume, Stereo Wet / L=Wet R=Dry routing, and Headphone Boost".into(),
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
        let eff_blk = fx_effective_block(blk, t.fx[blk].model);
        let (_, name, _) = block_meta(eff_blk);
        BlockActions {
            copy_name: Some(name.to_string()),
            paste: t.copied_fx.as_ref().filter(|c| c.can_paste_onto(blk)).map(|c| c.label.clone()),
            types: if fx_is_assignable(blk) {
                ASSIGNABLE_FX_CATEGORIES
                    .iter()
                    .map(|&c| BlockType { id: c as u32, label: block_category_title(c).to_string(), current: c == eff_blk })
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

fn midi_note_label(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let name = NAMES[(note % 12) as usize];
    let oct = (note as i32 / 12) - 1;
    format!("{name}{oct}")
}

fn show_tuner_bar(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    egui::Frame::default()
        .fill(Color32::from_rgb(22, 28, 34))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(65, 225, 235)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let tun_hdr = if tonex.tuner_mute { "TUNER (MUTED)" } else { "TUNER (LIVE)" };
                ui.label(RichText::new(tun_hdr).strong().size(11.5).color(Color32::from_rgb(65, 225, 235)));
                ui.add_space(8.0);
                let note_str = if tonex.tuner_locked { midi_note_label(tonex.tuner_note) } else { "--".into() };
                let in_tune = tonex.tuner_locked && tonex.tuner_cents.abs() <= 4;
                let note_col = if in_tune { theme::OK } else if tonex.tuner_locked { theme::TEXT } else { theme::MUTED };
                ui.add_sized([42.0, 20.0], egui::Label::new(RichText::new(note_str).strong().monospace().size(18.0).color(note_col)));

                // Visual 3-LED + cents bar mirroring the physical pedal!
                let (rect, _) = ui.allocate_exact_size(vec2(220.0, 16.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(16, 18, 24));
                let cx = rect.center().x;
                p.line_segment([pos2(cx, rect.top() + 1.0), pos2(cx, rect.bottom() - 1.0)], Stroke::new(1.5_f32, theme::OK));
                if tonex.tuner_locked {
                    let frac = (tonex.tuner_cents as f32 / 50.0).clamp(-1.0, 1.0);
                    let nx = cx + frac * (rect.width() * 0.46);
                    let ncol = if in_tune { theme::OK } else if tonex.tuner_cents.abs() <= 15 { theme::WARN } else { theme::ERR };
                    p.circle_filled(pos2(nx, rect.center().y), 5.5, ncol);
                }
                p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0_f32, Color32::from_rgb(55, 62, 72)), egui::StrokeKind::Inside);

                let cents_txt = if !tonex.tuner_locked {
                    "Pluck a string…".to_string()
                } else if in_tune {
                    format!("{:+}c · IN TUNE", tonex.tuner_cents)
                } else if tonex.tuner_cents < 0 {
                    format!("{:+}c · FLAT (tune up)", tonex.tuner_cents)
                } else {
                    format!("{:+}c · SHARP (tune down)", tonex.tuner_cents)
                };
                ui.label(RichText::new(cents_txt).monospace().size(11.5).color(if in_tune { theme::OK } else { theme::MUTED }));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Exit Tuner").clicked() {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_TUNER, value: 0 }));
                    }
                });
            });
        });
}

/// Returns the LED color actually displayed on the physical ToneX One pedal for `slot`, plus
/// `Some((cycle_step, led_mask))` when Extended Cycle 4-LED indicator mode governs that slot.
fn slot_pedal_led_color(tonex: &TonexManager, slot: u8) -> (Color32, Option<(usize, u8)>) {
    if tonex.stomp_mode == 2 && tonex.ext_led_mode != 0 {
        let count = (tonex.ext_count as usize).clamp(2, NUM_SLOTS);
        if let Some(step) = (0..count).find(|&i| tonex.ext_slots[i] == slot) {
            let (mask, col) = ext_step_leds(step, tonex.ext_led_mode, &tonex.ext_bank_colors);
            return (col, Some((step, mask)));
        }
        return (Color32::from_rgb(72, 76, 86), None);
    }
    // The active slot shows the colour the pedal is lighting now (the live preset, edits included);
    // the others show the setlist's copy, which is what Push -> Pedal / Save put there.
    let ci = if slot == tonex.active_slot {
        (tonex.color_idx as usize) & 7
    } else {
        tonex.presets().get(slot as usize).map(|p| (p.color_idx as usize) & 7).unwrap_or(0)
    };
    (PALETTE_COLORS[ci], None)
}

fn ext_step_leds(step: usize, led_mode: u8, bank_colors: &[u8; 4]) -> (u8, Color32) {
    match led_mode {
        1 => {
            let bank = (step / 4).min(3);
            (1u8 << (step % 4), PALETTE_COLORS[(bank_colors[bank] as usize) & 7])
        }
        2 => {
            let bank = (step / 5).min(3);
            let pos = step % 5;
            let mask = if pos < 4 { 1u8 << pos } else { 0x0F };
            (mask, PALETTE_COLORS[(bank_colors[bank] as usize) & 7])
        }
        3 => {
            let n = step + 1;
            if n <= 15 {
                ((n as u8) & 0x0F, PALETTE_COLORS[(bank_colors[0] as usize) & 7])
            } else {
                (0x0F, PALETTE_COLORS[(bank_colors[1] as usize) & 7])
            }
        }
        _ => (0, theme::MUTED),
    }
}

/// The pedal's Bass · Mid · Treble lights with the one for footswitch mode `mode` lit white: what the
/// pedal shows while ALT is held (Bass = A/B Dual, Mid = Stomp Bypass, Treble = Extended Cycle).
fn footswitch_mode_dots(ui: &mut egui::Ui, mode: usize) {
    let h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, h), Sense::hover());
    let p = ui.painter();
    for i in 0..3 {
        let c = pos2(rect.left() + 5.0 + i as f32 * 8.0, rect.center().y);
        if i == mode {
            p.circle_filled(c, 3.2, Color32::WHITE);
        } else {
            p.circle_filled(c, 2.6, Color32::from_rgb(66, 70, 82));
        }
    }
    let led = ["Bass", "Mid", "Treble"][mode.min(2)];
    resp.on_hover_text(format!("On the pedal, hold ALT: the {led} light is white in this mode. Tap the stomp switch (ALT still held) to change mode."));
}

fn show_ext_cycle_config(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let mut count = tonex.ext_count.clamp(2, NUM_SLOTS as u8);
    let mut led_mode = tonex.ext_led_mode.min(3);
    let mut bank_colors = tonex.ext_bank_colors;
    let mut slots = tonex.ext_slots;
    let mut changed = false;

    egui::Frame::default()
        .fill(Color32::from_rgb(24, 26, 32))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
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

                ui.separator();
                openrig_core::widgets::choice_label(ui, "4-LED Indicator:");
                let led_mode_name = |m: u8| match m {
                    0 => "Off (Level Meter)",
                    1 => "1-of-4 + Bank Color (4/bank)",
                    2 => "1-of-4 + All-4 (5/bank: E=All4)",
                    _ => "4-Bit Binary (1–16)",
                };
                egui::ComboBox::from_id_salt("tonex_ext_led_mode")
                    .selected_text(led_mode_name(led_mode))
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for m in [1u8, 2, 3, 0] {
                            if ui.selectable_label(led_mode == m, led_mode_name(m)).clicked() {
                                led_mode = m;
                                changed = true;
                            }
                        }
                    });

                if led_mode != 0 {
                    let banks_needed = match led_mode {
                        1 => ((count as usize) + 3) / 4,
                        2 => ((count as usize) + 4) / 5,
                        _ => if count >= 16 { 2 } else { 1 },
                    }
                    .clamp(1, 4);
                    ui.separator();
                    for b in 0..banks_needed {
                        let range_lbl = match led_mode {
                            1 => format!("B{} ({}–{}):", b + 1, (b'A' + (b * 4) as u8) as char, (b'A' + ((b * 4 + 3).min(count as usize - 1)) as u8) as char),
                            2 => format!("B{} ({}–{}):", b + 1, (b'A' + (b * 5) as u8) as char, (b'A' + ((b * 5 + 4).min(count as usize - 1)) as u8) as char),
                            _ => if b == 0 { "1–15:".into() } else { "16:".into() },
                        };
                        openrig_core::widgets::choice_label(ui, &range_lbl);
                        let cur_ci = (bank_colors[b] as usize) & 7;
                        egui::ComboBox::from_id_salt(("tonex_bank_col", b))
                            .selected_text(RichText::new(PALETTE_NAMES[cur_ci]).color(PALETTE_COLORS[cur_ci]))
                            .width(74.0)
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

            ui.add_space(6.0);
            let presets = tonex.presets();
            let slot_short = |s: u8| -> String {
                let idx = (s as usize).min(NUM_SLOTS - 1);
                let n = &presets[idx].name;
                if n.is_empty() { format!("{:02}", idx + 1) } else { format!("{:02}: {}", idx + 1, n) }
            };
            let per_row = if led_mode == 1 { 4usize } else { 5usize };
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
                        let slot_loaded = (tonex.valid_mask & (1u16 << target_slot)) != 0;
                        let (mask, col) = ext_step_leds(step, led_mode, &bank_colors);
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
                                            p.circle_filled(pos2(cx, cy), r, if on { col } else { Color32::from_rgb(66, 70, 82) });
                                        }
                                    }
                                    let combo = egui::ComboBox::from_id_salt(("tonex_ext_step", step))
                                        .selected_text(slot_short(slots[step]))
                                        .width(ui.available_width())
                                        .truncate()
                                        .show_ui(ui, |ui| {
                                            for s in 0..NUM_SLOTS as u8 {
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

fn split_inspector_card(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) -> egui::Response {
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
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Split Type:").size(12.0).color(theme::MUTED));
                ui.selectable_value(&mut sp.split_type, 0, "Y-Split (Full Signal to A & B)")
                    .on_hover_text("Sends identical full-range guitar signal to both Path A and Path B (classic dual-amp or dual-cab)");
                ui.selectable_value(&mut sp.split_type, 1, "Crossover (Lows → A · Highs → B)")
                    .on_hover_text("Splits by frequency: low frequencies go to Path A, highs go to Path B (great for bass or tight modern metal!)");
            });
            if sp.split_type == 1 {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    left_label(ui, 128.0, RichText::new("Crossover Freq").size(12.0));
                    let mut r = ui.add(rig::primary_slider(ui, &mut sp.xover_cc, 0..=127).show_value(false));
                    apply_wheel_u8(ui, &mut r, &mut sp.xover_cc, 0..=127, 1);
                    rig::typable_u8(ui, "xover", 64.0, &mut sp.xover_cc, 0..=127, |v| format!("{:.0} Hz", 80.0 * 50.0_f32.powf(v as f32 / 127.0)), |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                });
            }
        })
        .response;

    if sp != prev {
        out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
    }
    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Split)));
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
                    sp.pan_a = 12;
                    sp.pan_b = 115;
                }
                if ui.small_button("Center Both").clicked() {
                    sp.pan_a = 64;
                    sp.pan_b = 64;
                }
            });
            ui.add_space(6.0);
            let blend_fmt = |v: u8| -> String {
                if v == 64 {
                    "A + B".into()
                } else if v < 64 {
                    format!("A + {}% B", (v as u32 * 100) / 64)
                } else {
                    format!("{}% A + B", ((127 - v) as u32 * 100) / 63)
                }
            };
            ui.horizontal(|ui| {
                left_label(ui, 128.0, RichText::new("A / B Blend").size(12.0));
                let mut br = ui
                    .add(rig::primary_slider(ui, &mut sp.blend_cc, 0..=127).show_value(false))
                    .on_hover_text("0 = 100% Path A · 50% = Full A + Full B · 100% = 100% Path B · right-click: Map MIDI / Expression");
                apply_wheel_u8_distinct(ui, &mut br, &mut sp.blend_cc, 0..=127, blend_fmt);
                rig::typable_u8(ui, "blend", 76.0, &mut sp.blend_cc, 0..=127, blend_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                midi_menu::attach(&br, Target::TonexSplitBlend, midi, out);
            });
            ui.horizontal(|ui| {
                left_label(ui, 128.0, RichText::new("Path A Level").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.level_a, 0..=127).show_value(false));
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.level_a, 0..=127, lvl_fmt);
                rig::typable_u8(ui, "level_a", 64.0, &mut sp.level_a, 0..=127, lvl_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
            });
            ui.horizontal(|ui| {
                left_label(ui, 128.0, RichText::new("Path A Pan").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.pan_a, 0..=127).show_value(false));
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.pan_a, 0..=127, pan_fmt);
                rig::typable_u8(ui, "pan_a", 64.0, &mut sp.pan_a, 0..=127, pan_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
            });
            ui.horizontal(|ui| {
                left_label(ui, 128.0, RichText::new("Path B Level").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.level_b, 0..=127).show_value(false));
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.level_b, 0..=127, lvl_fmt);
                rig::typable_u8(ui, "level_b", 64.0, &mut sp.level_b, 0..=127, lvl_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
            });
            ui.horizontal(|ui| {
                left_label(ui, 128.0, RichText::new("Path B Pan").size(12.0));
                let mut r = ui.add(rig::primary_slider(ui, &mut sp.pan_b, 0..=127).show_value(false));
                apply_wheel_u8_distinct(ui, &mut r, &mut sp.pan_b, 0..=127, pan_fmt);
                rig::typable_u8(ui, "pan_b", 64.0, &mut sp.pan_b, 0..=127, pan_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
            });
        })
        .response;

    if sp != prev {
        out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
    }
    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Merge)));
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
    use crate::di_looper::{LooperMode, SAMPLE_RATE};

    let di = tonex.di_looper.snapshot();
    let saved_riffs = tonex.di_looper.saved_riffs.clone();
    let color = match di.mode {
        LooperMode::Recording => theme::ERR,
        LooperMode::Armed => theme::WARN,
        LooperMode::Playing => theme::OK,
        LooperMode::Idle => if tonex.route_mode == 2 { theme::WARN } else { Color32::from_rgb(75, 200, 220) },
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

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Input Source:").size(12.0).color(theme::MUTED));
                let mut is_riff = tonex.route_mode == 2;
                let prev = is_riff;
                ui.selectable_value(&mut is_riff, false, "1/4\" Guitar Jack")
                    .on_hover_text("Process live guitar from ToneX One's 1/4\" instrument input");
                ui.selectable_value(&mut is_riff, true, "Test Riff -> NAM")
                    .on_hover_text("Feed built-in rock guitar DI riff straight into your ToneX One signal chain");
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
            let trim_db = if trim_cc <= 64 {
                (trim_cc as f32 - 64.0) * (15.0 / 64.0)
            } else {
                (trim_cc as f32 - 64.0) * (15.0 / 63.0)
            };
            let analog_step_db = ((trim_db / 3.0).round() * 3.0).clamp(-6.0, 9.0);
            let fine_db = trim_db - analog_step_db;
            ui.horizontal_wrapped(|ui| {
                left_label(ui, 128.0, RichText::new("Input Trim (CC 25)").size(12.0));
                let mut trim_r = ui
                    .add(rig::primary_slider(ui, &mut trim_cc, 0..=127).show_value(false))
                    .on_hover_text("Global Guitar Input Trim (-15.0 to +15.0 dB · uses AK4619VN analog preamp -6..+9 dB before ADC + fine digital trim)");
                apply_wheel_u8(ui, &mut trim_r, &mut trim_cc, 0..=127, 1);
                let trim_fmt = |cc: u8| {
                    let db = if cc <= 64 { (cc as f32 - 64.0) * (15.0 / 64.0) } else { (cc as f32 - 64.0) * (15.0 / 63.0) };
                    format!("{db:+.1} dB")
                };
                rig::typable_u8(ui, "input_trim", 64.0, &mut trim_cc, 0..=127, trim_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::TEXT));
                if trim_cc != 64 && ui.small_button("0 dB").on_hover_text("Reset Input Trim to 0.0 dB").clicked() {
                    trim_cc = 64;
                }
                inline_label(
                    ui,
                    RichText::new(format!("(AK4619 Analog {analog_step_db:+.0} dB · Fine {fine_db:+.1} dB)"))
                        .size(11.0)
                        .color(theme::MUTED),
                );
                if trim_cc != t_prev {
                    out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_INPUT_TRIM, value: trim_cc }));
                }
                midi_menu::attach(&trim_r, Target::TonexParam { cc: CC_INPUT_TRIM }, midi, out);
            });

            // PC Dry DI Riff Looper (record your own guitar DI, loop it hands-free while tweaking amps/IRs/FX!)
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            let has_loop = di.sample_count > 0 || !di.waveform.is_empty();
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("DI Riff Looper:").strong().size(12.0).color(theme::TEXT));

                let is_rec = matches!(di.mode, LooperMode::Armed | LooperMode::Recording);
                let rec_lbl = match di.mode {
                    LooperMode::Armed => "■ Cancel Arm",
                    LooperMode::Recording => "■ Stop & Loop",
                    _ => "● Rec DI",
                };
                let rec_col = if is_rec { theme::ERR } else { Color32::from_rgb(240, 110, 110) };
                let rec_btn = ui
                    .add(egui::Button::new(RichText::new(rec_lbl).strong().size(11.5).color(rec_col)))
                    .on_hover_text("Record your raw dry guitar DI (before amps/FX), then auto-loop it into ToneX One so you can tweak hands-free! · right-click: Map Key / MIDI");
                if rec_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::DiLoopToggleRecord));
                }
                midi_menu::attach(&rec_btn, Target::TonexDiRec, midi, out);

                let is_play = di.mode == LooperMode::Playing;
                let play_lbl = if is_play { "■ Stop Loop" } else { "▶ Loop DI" };
                let play_col = if is_play { theme::OK } else { theme::TEXT };
                let play_btn = ui
                    .add_enabled(di.sample_count > 0 || is_play, egui::Button::new(RichText::new(play_lbl).strong().size(11.5).color(play_col)))
                    .on_hover_text("Loop the recorded/loaded Dry DI straight into ToneX One Stage 0 · right-click: Map Key / MIDI");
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
                                ui.horizontal(|ui| {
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
                    let name_r = ui.add(
                        egui::TextEdit::singleline(&mut tonex.di_save_name)
                            .desired_width(120.0)
                            .hint_text("Save riff name…"),
                    );
                    let enter = name_r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
                    let mut r_s = ui.add(rig::primary_slider(ui, &mut ts, 0.0..=0.96).show_value(false).custom_formatter(|_, _| String::new()));
                    apply_wheel_f32(ui, &mut r_s, &mut ts, 0.0..=0.96, di_step);
                    ui.label(RichText::new(format!("End {:.2}s", te * total_secs)).monospace().size(11.0).color(theme::MUTED));
                    let mut r_e = ui.add(rig::primary_slider(ui, &mut te, 0.04..=1.0).show_value(false).custom_formatter(|_, _| String::new()));
                    apply_wheel_f32(ui, &mut r_e, &mut te, 0.04..=1.0, di_step);
                    if r_s.changed() || r_e.changed() {
                        out.push(Intent::Tonex(TonexIntent::DiLoopSetTrim { start: ts, end: te }));
                    }

                    let mut g_db = di.gain_db;
                    ui.separator();
                    ui.label(RichText::new("DI Level:").size(11.0).color(theme::MUTED));
                    let mut g_r = ui
                        .add(egui::DragValue::new(&mut g_db).range(-12.0..=12.0).speed(0.2).fixed_decimals(1).suffix(" dB"))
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
        })
        .response;

    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Input)));
    }
    resp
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
        let Some(v) = vol else {
            ui.label(RichText::new("device not found").size(11.0).color(theme::MUTED));
            return;
        };
        let mut pct = (v.level * 100.0).round();
        let mut r = ui.add(rig::primary_slider(ui, &mut pct, 0.0..=100.0).show_value(false));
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
                            RichText::new("PEDAL OUTPUT (1/4\" & USB)")
                                .strong()
                                .size(11.0)
                                .color(color),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Output Mode:").size(12.0).color(theme::MUTED));
                            let mut out_mode = if tonex.route_mode == 1 { 1u8 } else { 0u8 };
                            let prev = out_mode;
                            ui.selectable_value(&mut out_mode, 0, "Stereo Wet")
                                .on_hover_text("True stereo wet output on both Left and Right (ideal for headphones, FRFR, or stereo rig)");
                            ui.selectable_value(&mut out_mode, 1, "L=Wet / R=Dry")
                                .on_hover_text("Left outputs processed rig; Right outputs clean dry guitar DI for simultaneous recording or re-amping");
                            if out_mode != prev {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_ROUTE, value: if out_mode == 1 { 64 } else { 0 } }));
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Volume Mode:").size(12.0).color(theme::MUTED));
                            let mut follow = tonex.vol_follow_knob;
                            let f_prev = follow;
                            ui.selectable_value(&mut follow, true, "Follow Knob")
                                .on_hover_text("Keep current Master Volume level across preset switches");
                            ui.selectable_value(&mut follow, false, "Per-Preset")
                                .on_hover_text("Recall each preset's saved output volume on switch");
                            if follow != f_prev {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_VOL_FOLLOW, value: if follow { 127 } else { 0 } }));
                            }
                        });

                        ui.add_space(6.0);
                        cc_slider(ui, "Master Vol (CC 18)", CC_VOLUME, tonex.volume, midi, out);

                        let mut boost_cc = tonex.hp_boost_cc;
                        let b_prev = boost_cc;
                        let boost_fmt = |cc: u8| {
                            let db = ((cc as u32 * 24 + 63) / 127) as f32 * 0.5;
                            format!("+{db:.1} dB")
                        };
                        ui.horizontal(|ui| {
                            left_label(ui, 128.0, RichText::new("Headphone Boost").size(12.0));
                            let mut br = ui
                                .add(rig::primary_slider(ui, &mut boost_cc, 0..=127).show_value(false))
                                .on_hover_text("AK4619VN hardware DAC output boost (0.0 to +12.0 dB on 1/4\" stereo headphones · scroll wheel: ±0.5 dB · CC 24)");
                            apply_wheel_u8_distinct(ui, &mut br, &mut boost_cc, 0..=127, boost_fmt);
                            rig::typable_u8(ui, "hp_boost", 64.0, &mut boost_cc, 0..=127, boost_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
                            if boost_cc != b_prev {
                                out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_HP_BOOST, value: boost_cc }));
                            }
                        });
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
                            RichText::new("ALTERNATIVE PC OUTPUTS (MIRROR & RE-AMP)")
                                .strong()
                                .size(11.0)
                                .color(theme::CYAN),
                        );
                        ui.add_space(6.0);
                        show_pc_audio_section(ui, tonex, out);
                    });
            };

            if ui.available_width() >= 820.0 {
                ui.columns(2, |cols| {
                    show_pedal_col(&mut cols[0], out);
                    show_alt_col(&mut cols[1], out);
                });
            } else {
                show_pedal_col(ui, out);
                ui.add_space(8.0);
                show_alt_col(ui, out);
            }
        })
        .response;

    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Output)));
    }
    resp
}

/// The model / capture name a block tile shows.
fn block_subtitle(tonex: &TonexManager, blk: usize) -> String {
    let fb = tonex.fx[blk];
    let eff_blk = fx_effective_block(blk, fb.model);
    let sub_m = fx_sub_model(blk, fb.model);
    let (_, name, _) = block_meta(eff_blk);
    match eff_blk {
        FX_GATE => match sub_m {
            1 => "Hard Metal Gate".into(),
            _ => "Noise Gate".into(),
        },
        FX_COMP => pod_midi::tonex_comp::comp_model(sub_m).short.into(),
        FX_PITCH => match sub_m {
            1 => "Octave Up (+1)".into(),
            2 => "Organ (-1/+1)".into(),
            3 => "Detune Doubler".into(),
            4 => {
                let st = -12 + ((fb.p[0] as i32 * 24 + 63) / 127);
                format!("Whammy ({st:+} st)")
            }
            _ => "Octave Down (-1)".into(),
        },
        FX_FILTER => match sub_m {
            1 => "Funk Wah Down".into(),
            2 => "CryBaby Wah".into(),
            3 => "Q-Tron BP".into(),
            4 => "LFO Filter".into(),
            _ => "Auto-Wah".into(),
        },
        FX_DRIVE => match sub_m {
            1 => "Klon Centaur".into(),
            2 => "ProCo RAT".into(),
            3 => "Big Muff Fuzz".into(),
            4 => "Bluesbreaker".into(),
            5 => "Treble Boost".into(),
            _ => "TS808 Drive".into(),
        },
        FX_NAM1 => {
            if fb.model >= 1 {
                amp_short_name(fb.model).to_string()
            } else {
                let p = tonex.current_preset();
                p.capture_path
                    .as_deref()
                    .and_then(|cp| std::path::Path::new(cp).file_stem().and_then(|s| s.to_str()))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "Factory A2-Lite".into())
            }
        }
        FX_NAM2 => {
            if fb.model >= 1 {
                amp_short_name(fb.model).to_string()
            } else {
                let p = tonex.current_preset();
                if !p.nam2_name.is_empty() { p.nam2_name.clone() } else if tonex.nam2_ready { "NAM 2 Loaded".into() } else { "NAM 2 / Amp 2".into() }
            }
        }
        FX_CAB1 | FX_CAB2 => {
            let p = tonex.current_preset();
            let custom_nm = if blk == FX_CAB1 { &p.cab1_ir_name } else { &p.cab2_ir_name };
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
            _ => "3-Band EQ".into(),
        },
        FX_MOD => match sub_m {
            1 => "Tri-Chorus".into(),
            2 => "Classic Flanger".into(),
            3 => "Jet Flanger".into(),
            4 => "Pitch Vibrato".into(),
            _ => "Stereo Chorus".into(),
        },
        FX_MOD2 => match sub_m {
            1 => "8-Stage Phaser".into(),
            2 => "Uni-Vibe".into(),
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
            _ => "Tape Delay".into(),
        },
        FX_REVERB => match sub_m {
            1 => "Plate Reverb".into(),
            2 => "Spring Reverb".into(),
            3 => "Studio Room".into(),
            4 => "Shimmer (+1)".into(),
            _ => "Hall Reverb".into(),
        },
        _ => name.to_string(),
    }
}

/// Right-click menu of a block tile: copy / paste settings, change effect type, map key / MIDI.
fn block_inspector_card(
    ui: &mut egui::Ui,
    tonex: &mut TonexManager,
    blk: usize,
    pos: usize,
    midi: Midi,
    out: &mut Vec<Intent>,
) -> egui::Response {
    let fb = tonex.fx[blk];
    let eff_blk = fx_effective_block(blk, fb.model);
    let sub_m = fx_sub_model(blk, fb.model);
    let (cat, title, color) = block_meta(eff_blk);
    let selected = tonex.selected_node == TonexSelection::Block(blk);
    let slot = tonex.selected_slot;
    let preset = tonex.current_preset().clone();
    let bpm = tonex.bpm;
    let mod1_sync = tonex.mod1_sync;
    let mod2_sync = tonex.mod2_sync;
    let delay_sync = tonex.delay_sync;
    let user_favs: Vec<(String, u8, [u8; 4])> = tonex
        .fx_favorites
        .items
        .iter()
        .filter(|e| e.block == eff_blk)
        .map(|e| (e.name.clone(), e.model, e.p))
        .collect();

    let frame = card_frame(selected, color);

    let resp = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Card Header — uniform 26px control height so bar, ON button, Type picker & Presets align cleanly
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 26.0;
                let assignable = fx_is_assignable(blk);
                let bar_h = if assignable { 26.0 } else { 30.0 };
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, bar_h), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), if fb.enabled { color } else { theme::MUTED });

                let changes = unsaved::node_changes(ui.ctx(), tonex, NodeId::Block(blk));
                if !assignable {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("{cat} · POSITION {}", pos + 1)).size(10.0).color(theme::MUTED));
                        card_title(ui, title, fb.enabled, &changes);
                    });
                    ui.add_space(10.0);
                }

                let on_lbl = if fb.enabled { "ON" } else { "Bypassed" };
                let saved_on = unsaved::saved_enabled(ui.ctx(), blk, fb.enabled);
                let on_col = if saved_on.is_some() { rig::unsaved::UNSAVED } else if fb.enabled { color } else { theme::MUTED };
                let on_hover = match saved_on {
                    Some(on) => format!("Toggle block On/Off · right-click: Map Keyboard Key / MIDI

Saved: {}", if on { "ON" } else { "Bypassed" }),
                    None => "Toggle block On/Off · right-click: Map Keyboard Key / MIDI".to_string(),
                };
                let on_btn = ui
                    .add(egui::Button::new(RichText::new(on_lbl).color(on_col)).min_size(vec2(76.0, 26.0)))
                    .on_hover_text(on_hover);
                if on_btn.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetFxEnable { block: blk, enabled: !fb.enabled }));
                }
                midi_menu::attach(&on_btn, Target::TonexToggleBlock { block: blk }, midi, out);

                // Effect Type switcher right next to ON for all 10 assignable FX slots (no redundant title!)
                if assignable {
                    let mut cur_cat = eff_blk;
                    let prev_cat = cur_cat;
                    egui::ComboBox::from_id_salt(("tonex_fx_cat", blk))
                        .selected_text(block_category_title(cur_cat))
                        .width(175.0)
                        .height(260.0)
                        .show_ui(ui, |ui| {
                            for &cat_blk in &ASSIGNABLE_FX_CATEGORIES {
                                ui.selectable_value(
                                    &mut cur_cat,
                                    cat_blk,
                                    block_category_title(cat_blk),
                                );
                            }
                        });
                    if cur_cat != prev_cat {
                        out.push(Intent::Tonex(TonexIntent::SetBlockCategory {
                            block: blk,
                            target_cat_block: cur_cat,
                        }));
                    }
                    // No title on these cards (the type picker names the block): the red `*` stands alone.
                    if let Some(line) = rig::unsaved::hover_line(&changes) {
                        ui.label(RichText::new("*").size(16.5).strong().color(rig::unsaved::UNSAVED)).on_hover_text(line);
                    }
                }

                // Per-block Quick Presets & User Favorites dropdown (for all 10 FX categories!)
                let factory = crate::fx_favorites::factory_presets(eff_blk);
                if !factory.is_empty() {
                    ui.menu_button(RichText::new("Presets ▾").size(11.5).color(theme::MUTED), |ui| {
                        ui.set_min_width(205.0);
                        ui.label(RichText::new("Studio Presets").size(10.5).strong().color(theme::MUTED));
                        for fp in factory {
                            if ui.button(fp.name).clicked() {
                                out.push(Intent::Tonex(TonexIntent::ApplyFxPreset {
                                    block: blk,
                                    model: fp.model,
                                    p: fp.p,
                                }));
                                ui.close_menu();
                            }
                        }
                        if !user_favs.is_empty() {
                            ui.separator();
                            ui.label(RichText::new("My Favorites").size(10.5).strong().color(theme::OK));
                            for (name, m, p) in &user_favs {
                                ui.horizontal(|ui| {
                                    if ui.button(name).clicked() {
                                        out.push(Intent::Tonex(TonexIntent::ApplyFxPreset {
                                            block: blk,
                                            model: *m,
                                            p: *p,
                                        }));
                                        ui.close_menu();
                                    }
                                    if ui.small_button("×").on_hover_text("Delete favorite").clicked() {
                                        out.push(Intent::Tonex(TonexIntent::DeleteFxFavorite {
                                            block: blk,
                                            name: name.clone(),
                                        }));
                                    }
                                });
                            }
                        }
                        ui.separator();
                        ui.label(RichText::new("Save current as Favorite:").size(10.5).color(theme::MUTED));
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut tonex.fav_name_draft)
                                    .desired_width(135.0)
                                    .hint_text("Favorite name…"),
                            );
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui.small_button("Save").clicked() || enter) && !tonex.fav_name_draft.trim().is_empty() {
                                let name = tonex.fav_name_draft.trim().to_string();
                                tonex.fav_name_draft.clear();
                                out.push(Intent::Tonex(TonexIntent::SaveFxFavorite { block: blk, name }));
                                ui.close_menu();
                            }
                        });
                    });
                }

                // NAM capture loaders right in header (only when model == 0 NAM Capture!)
                if (blk == FX_NAM1 || blk == FX_NAM2) && fb.model == 0 {
                    let unit = if blk == FX_NAM1 { 0 } else { 1 };
                    ui.separator();
                    if ui.button("Load .nam / .namb…").clicked() {
                        out.push(Intent::Tonex(TonexIntent::PickCaptureFile { slot, nam_unit: unit }));
                    }
                    if ui.button("TONE3000 (A2)…").clicked() {
                        out.push(Intent::Tonex(TonexIntent::BrowseTone3000 { slot, nam_unit: unit }));
                    }
                    if blk == FX_NAM2 && (tonex.nam2_ready || preset.nam2_capture_path.is_some()) {
                        if ui.button("Unload").clicked() {
                            out.push(Intent::Tonex(TonexIntent::ClearNam2(slot)));
                        }
                    }
                }

                // Cab IR .wav loader right in header
                if blk == FX_CAB1 || blk == FX_CAB2 {
                    let unit = if blk == FX_CAB1 { 0 } else { 1 };
                    let has_ir = if unit == 0 {
                        tonex.cab1_ir_ready || preset.cab1_ir_path.is_some()
                    } else {
                        tonex.cab2_ir_ready || preset.cab2_ir_path.is_some()
                    };
                    ui.separator();
                    if ui.button("Load .wav IR…").clicked() {
                        out.push(Intent::Tonex(TonexIntent::PickIrFile { slot, cab_unit: unit }));
                    }
                    if has_ir && ui.button("Clear IR").clicked() {
                        out.push(Intent::Tonex(TonexIntent::ClearIr { slot, cab_unit: unit }));
                    }
                    if tonex.cab1_long(slot) {
                        let note = if unit == 0 { "2048-sample IR · Cab 2 off" } else { "Off: Cab 1 plays a 2048-sample IR" };
                        ui.label(RichText::new(note).size(11.0).color(theme::CYAN)).on_hover_text(
                            "A long IR runs on Cab 1 and uses Cab 2's memory. Load a 1024-sample IR or a built-in cab in Cab 1 to use Cab 2 again.",
                        );
                    }
                }

                // Quick 1-click Path switcher when 2-Path Parallel Split is ON
                if tonex.split.enabled {
                    ui.separator();
                    ui.label(RichText::new("Path:").size(11.0).color(theme::MUTED));
                    let mut ln = tonex.block_lane[blk];
                    let prev_ln = ln;
                    ui.selectable_value(&mut ln, LANE_PRE, "Pre");
                    ui.selectable_value(&mut ln, LANE_A, "A");
                    ui.selectable_value(&mut ln, LANE_B, "B");
                    ui.selectable_value(&mut ln, LANE_POST, "Post");
                    if ln != prev_ln {
                        out.push(Intent::Tonex(TonexIntent::SetBlockLane { block: blk, lane: ln }));
                    }
                }
            });

            ui.add_space(6.0);

            // Block-specific models & 4 full parameters
            match eff_blk {
                FX_GATE => {
                    model_picker(ui, blk, eff_blk, "Mode:", sub_m, &["Classic Gate", "Hard Metal Gate"], out);
                    fx_slider(ui, blk, 0, "Threshold", fb.p[0], |v| format!("{:.0} dB", -80.0 + v as f32 * (60.0 / 127.0)), out);
                    fx_slider(ui, blk, 1, "Release",   fb.p[1], |v| format!("{:.0} ms", 20.0 + v as f32 * (480.0 / 127.0)), out);
                    fx_slider(ui, blk, 2, "Hold",      fb.p[2], |v| format!("{:.0} ms", v as f32 * (148.0 / 127.0)), out);
                    fx_slider(ui, blk, 3, "Floor",     fb.p[3], |v| if v == 0 { "Mute".into() } else { format!("{}%", v as u32 * 100 / 127) }, out);
                }
                FX_COMP => {
                    super::comp_card::show(ui, blk, eff_blk, sub_m, fb.p, tonex.comp_meter(blk), fb.enabled, out);
                }
                FX_PITCH => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &["Octave Down (-1)", "Octave Up (+1)", "Organ (-1 & +1)", "Detune Doubler", "Whammy Pitch"],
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
                            fx_slider(ui, blk, 0, "Semitones",    fb.p[0], |v| {
                                let st = -12 + ((v as i32 * 24 + 63) / 127);
                                format!("{st:+} st")
                            }, out);
                            fx_slider(ui, blk, 1, "Wet / Dry",    fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Tone",         fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tracking",     fb.p[3], pct_fmt, out);
                        }
                        _ => {
                            fx_slider(ui, blk, 0, if sub_m == 0 { "Sub Level" } else { "Oct Up Level" }, fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Dry Level",    fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Tone",         fb.p[2], pct_fmt, out);
                            fx_slider(ui, blk, 3, "Tracking",     fb.p[3], pct_fmt, out);
                        }
                    }
                }
                FX_FILTER => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &["Auto-Wah (Env Up)", "Funk Wah (Env Down)", "CryBaby Manual Wah", "Q-Tron Bandpass", "LFO Auto-Filter"],
                        out,
                    );
                    let p0_lbl = match sub_m {
                        2 => "Wah Pedal (Heel→Toe)",
                        4 => "LFO Rate",
                        _ => "Sensitivity",
                    };
                    if sub_m == 4 {
                        fx_slider(ui, blk, 0, p0_lbl, fb.p[0], |v| format!("{:.2} Hz", 0.25 + v as f32 * (7.5 / 127.0)), out);
                    } else {
                        fx_slider(ui, blk, 0, p0_lbl, fb.p[0], pct_fmt, out);
                    }
                    fx_slider(ui, blk, 1, "Resonance (Q)", fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Sweep Range",   fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, "Wet / Dry Mix", fb.p[3], pct_fmt, out);
                }
                FX_DRIVE => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Circuit:",
                        sub_m,
                        &["TS808 Overdrive", "Klon Centaur", "ProCo RAT", "Big Muff Fuzz", "Bluesbreaker", "Treble Booster"],
                        out,
                    );
                    fx_slider(ui, blk, 0, "Drive",       fb.p[0], pct_fmt, out);
                    fx_slider(ui, blk, 1, "Tone",        fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Level",       fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, "Clean Blend", fb.p[3], pct_fmt, out);
                }
                FX_NAM1 | FX_NAM2 => {
                    let is_n1 = blk == FX_NAM1;
                    // Categorized Amp Engine Selector: NAM A2-Lite Capture OR 16 Built-in Tube/Bass Amps!
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Engine / Amp Model:").size(12.0).color(theme::MUTED));
                        let mut cur_m = fb.model;
                        let prev_m = cur_m;
                        egui::ComboBox::from_id_salt(("tonex_amp_model", blk))
                            .selected_text(amp_full_name(cur_m))
                            .width(340.0)
                            .show_ui(ui, |ui| {
                                let mut last_cat = "";
                                for &(id, _, full, cat) in &AMP_MODEL_CATALOG {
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
                                    ui.selectable_value(&mut cur_m, id, full);
                                }
                            });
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
                        if is_n1 {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(p) = &preset.capture_path {
                                    let fname = std::path::Path::new(p).file_name().and_then(|s| s.to_str()).unwrap_or(p);
                                    inline_label(ui, RichText::new(format!("Capture: {fname}")).size(11.0).color(theme::MUTED))
                                        .on_hover_text(p);
                                } else {
                                    inline_label(ui, RichText::new("Built-in Factory A2-Lite capture").size(11.0).color(theme::MUTED));
                                }
                                if !preset.nam1_meta_note.is_empty() {
                                    inline_label(ui, RichText::new(format!("· {}", preset.nam1_meta_note)).size(11.0).color(theme::OK));
                                }
                                let mut auto_lvl = tonex.auto_level_nam;
                                if ui
                                    .checkbox(&mut auto_lvl, RichText::new("Auto-Level Match").size(11.0).color(theme::MUTED))
                                    .on_hover_text("Automatically match capture loudness using .nam LUFS metadata on load")
                                    .changed()
                                {
                                    out.push(Intent::Tonex(TonexIntent::SetAutoLevelNam(auto_lvl)));
                                }
                            });
                            cc_slider(ui, "Input Gain (CC 14)", CC_GAIN, fb.p[0], midi, out);
                            fx_slider(ui, blk, 1, "Block Level", fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Wet / Dry Mix", fb.p[2], pct_fmt, out);
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(p) = &preset.nam2_capture_path {
                                    ui.label(RichText::new(format!("Capture: {}", preset.nam2_name)).size(11.0).color(theme::OK))
                                        .on_hover_text(p);
                                } else if tonex.nam2_ready {
                                    ui.label(RichText::new("NAM 2 loaded in hardware RAM").size(11.0).color(theme::OK));
                                } else {
                                    ui.label(RichText::new("Empty — load a .nam capture above OR pick any of the 16 built-in Amps!").size(11.0).color(theme::MUTED));
                                }
                                if !preset.nam2_meta_note.is_empty() {
                                    ui.label(RichText::new(format!("· {}", preset.nam2_meta_note)).size(11.0).color(theme::OK));
                                }
                            });
                            fx_slider(ui, blk, 0, "Input Gain",    fb.p[0], pct_fmt, out);
                            fx_slider(ui, blk, 1, "Output Level",  fb.p[1], pct_fmt, out);
                            fx_slider(ui, blk, 2, "Wet / Dry Mix", fb.p[2], pct_fmt, out);
                        }
                    } else {
                        // Modes 1..16: Built-In 2x-Oversampled Tube/Bass Amp Model (~5% CPU!)
                        if is_n1 {
                            cc_slider(ui, "Preamp Gain (CC 14)", CC_GAIN, fb.p[0], midi, out);
                        } else {
                            fx_slider(ui, blk, 0, "Preamp Gain", fb.p[0], pct_fmt, out);
                        }
                        fx_slider(ui, blk, 1, "Master / Tube Sag", fb.p[1], pct_fmt, out);
                        fx_slider(ui, blk, 2, "Presence / Voice",  fb.p[2], |v| {
                            let c = (v as i32) - 64;
                            if c.abs() <= 2 { "Stock".into() } else if c < 0 { format!("Warm {c}") } else { format!("Bright +{c}") }
                        }, out);
                        fx_slider(ui, blk, 3, "Amp Level",         fb.p[3], |v| {
                            format!("{:+.1} dB", (v as f32 / 127.0 - 0.5) * 24.0)
                        }, out);
                    }
                }
                FX_CAB1 | FX_CAB2 => {
                    let is_c1 = blk == FX_CAB1;
                    let unit = if is_c1 { 0usize } else { 1usize };
                    let ir_name = if is_c1 { &preset.cab1_ir_name } else { &preset.cab2_ir_name };
                    let ir_path = if is_c1 { &preset.cab1_ir_path } else { &preset.cab2_ir_path };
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
                        egui::ComboBox::from_id_salt(("tonex_cab_model", blk))
                            .selected_text(sel_txt)
                            .width(360.0)
                            .show_ui(ui, |ui| {
                                let mut last_cat = "";
                                for &(id, _, full, cat) in &CAB_MODEL_CATALOG {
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
                                    ui.selectable_value(&mut cur_m, id, lbl);
                                }
                            });
                        if cur_m != prev_m {
                            out.push(Intent::Tonex(TonexIntent::SetFxModel { block: blk, model: cur_m }));
                        }
                    });
                    if fb.model == 0 {
                        if let Some(p) = ir_path {
                            ui.label(RichText::new(format!("IR File: {p} (1024 samples · 21.3 ms @ 48 kHz)")).size(10.5).color(theme::MUTED));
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
                    fx_slider(ui, blk, 2, "Cab Level", fb.p[2], |v| {
                        format!("{:+.1} dB", (v as f32 / 127.0 - 0.5) * 24.0)
                    }, out);
                    fx_slider(ui, blk, 3, "Align Delay", fb.p[3], |v| {
                        if v == 0 { "0.0 ms".into() } else { format!("{:.2} ms", v as f32 * (5.0 / 127.0)) }
                    }, out);
                }
                FX_EQ => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Voicing:",
                        sub_m,
                        &[
                            "3-Band Amp Stack",
                            "Modern Mid-Scoop",
                            "Warm British",
                            "Studio Tilt",
                            "3-Band Parametric",
                            "10-Band Graphic",
                            "10-Band Parametric",
                        ],
                        out,
                    );
                    match sub_m {
                        4 | 5 | 6 => {
                            let eq_mode = match sub_m {
                                4 => EqPanelMode::Parametric3,
                                5 => EqPanelMode::Graphic10,
                                _ => EqPanelMode::Parametric10,
                            };
                            ui.add_space(4.0);
                            let mut eq_cfg = tonex.eq_ext;
                            if show_multiband_eq_panel(ui, ("tonex_eq_ext", blk), eq_mode, &mut eq_cfg, color) {
                                out.push(Intent::Tonex(TonexIntent::SetEqExt(eq_cfg)));
                            }
                        }
                        _ => {
                            if blk == FX_EQ {
                                cc_slider(ui, "Bass (CC 15)",   CC_BASS,   fb.p[0], midi, out);
                                cc_slider(ui, "Mid (CC 16)",    CC_MID,    fb.p[1], midi, out);
                                cc_slider(ui, "Treble (CC 17)", CC_TREBLE, fb.p[2], midi, out);
                            } else {
                                fx_slider(ui, blk, 0, "Bass",   fb.p[0], pct_fmt, out);
                                fx_slider(ui, blk, 1, "Mid",    fb.p[1], pct_fmt, out);
                                fx_slider(ui, blk, 2, "Treble", fb.p[2], pct_fmt, out);
                            }
                            fx_slider(ui, blk, 3, "Presence", fb.p[3], pct_fmt, out);
                            // The multi-band panels draw these in their footer; same cuts here.
                            let mut eq_cfg = tonex.eq_ext;
                            if cut_sliders(ui, &mut eq_cfg) {
                                out.push(Intent::Tonex(TonexIntent::SetEqExt(eq_cfg)));
                            }
                        }
                    }
                }
                FX_MOD => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &["Stereo Chorus", "Tri-Chorus", "Classic Flanger", "Jet Thru-Zero Flanger", "Pitch Vibrato"],
                        out,
                    );
                    tempo_sync_row(ui, blk, mod1_sync, bpm, out);
                    fx_slider(ui, blk, 0, "Rate",     fb.p[0], |v| format!("{:.2} Hz", 0.12 + v as f32 * (5.5 / 127.0)), out);
                    fx_slider(ui, blk, 1, "Depth",    fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, "Feedback", fb.p[3], pct_fmt, out);
                }
                FX_MOD2 => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &["4-Stage Phaser", "8-Stage Phaser", "Uni-Vibe", "Optical Tremolo", "Harmonic Tremolo", "Rotary Speaker"],
                        out,
                    );
                    tempo_sync_row(ui, blk, mod2_sync, bpm, out);
                    let max_hz = if sub_m == 3 || sub_m == 4 { 10.5 } else { 6.5 };
                    fx_slider(ui, blk, 0, if sub_m == 5 { "Rotor Speed" } else { "Rate" }, fb.p[0], |v| format!("{:.2} Hz", 0.15 + v as f32 * (max_hz / 127.0)), out);
                    fx_slider(ui, blk, 1, "Depth",    fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                    let p3_lbl = if sub_m <= 2 { "Feedback" } else { "Stereo Spread" };
                    fx_slider(ui, blk, 3, p3_lbl,     fb.p[3], pct_fmt, out);
                }
                FX_DELAY => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Mode:",
                        sub_m,
                        &["Tape Stereo", "Ping-Pong", "Crisp Digital", "Analog BBD", "Modulated Delay", "Slapback"],
                        out,
                    );
                    tempo_sync_row(ui, blk, delay_sync, bpm, out);
                    // Two delays that are on share the pedal's 435 ms of delay memory: the knob keeps its
                    // full scale but stops at what the other one leaves (the mark), and says why.
                    let ms = move |v: u8| pod_midi::tonex::delay_time_ms(sub_m, v);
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
                        ui.horizontal(|ui| {
                            ui.add_space(132.0);
                            ui.label(RichText::new(text).size(11.0).color(theme::MUTED));
                        });
                    }
                    fx_slider(ui, blk, 1, "Feedback", fb.p[1], |v| format!("{:.0}%", v as f32 * (85.0 / 127.0)), out);
                    fx_slider(ui, blk, 2, "Mix",      fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, if sub_m == 4 { "Mod Depth" } else { "Tone" }, fb.p[3], pct_fmt, out);
                }
                FX_REVERB => {
                    model_picker(
                        ui,
                        blk,
                        eff_blk,
                        "Type:",
                        sub_m,
                        &["Hall", "Plate", "Spring", "Studio Room", "Ambient Shimmer (+1 Oct)"],
                        out,
                    );
                    fx_slider(ui, blk, 0, "Decay",   fb.p[0], pct_fmt, out);
                    fx_slider(ui, blk, 1, "Damping", fb.p[1], pct_fmt, out);
                    fx_slider(ui, blk, 2, "Mix",     fb.p[2], pct_fmt, out);
                    fx_slider(ui, blk, 3, if sub_m == 4 { "Shimmer Amount" } else { "Stereo Width" }, fb.p[3], pct_fmt, out);
                }
                _ => {}
            }
        })
        .response;

    if resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked()) {
        out.push(Intent::Tonex(TonexIntent::SelectNode(TonexSelection::Block(blk))));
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
                if ui.small_button("SM57 + R-121").on_hover_text("Classic Studio Combo: SM57 Cap Edge 0° + Royer R-121 Cone 45°").clicked() {
                    cfg = TonexCabMicCfg::default_for(0);
                }
                if ui.small_button("SM57 + MD421").on_hover_text("Modern Metal Combo: SM57 Close 0° + Sennheiser MD421 Edge 45°").clicked() {
                    cfg = TonexCabMicCfg {
                        mic1_type: 0, mic1_pos: 28, mic1_angle: 0, mic1_dist: 6,
                        mic2_type: 3, mic2_pos: 58, mic2_angle: 1, mic2_dist: 16,
                        mic_blend: 52, mic2_phase: 0, room_mix: 12,
                    };
                }
                if ui.small_button("U87 + M160").on_hover_text("Clean / Studio Jazz: Neumann U87 + Beyerdynamic M160 Ribbon").clicked() {
                    cfg = TonexCabMicCfg {
                        mic1_type: 3, mic1_pos: 46, mic1_angle: 0, mic1_dist: 34,
                        mic2_type: 8, mic2_pos: 68, mic2_angle: 1, mic2_dist: 20,
                        mic_blend: 56, mic2_phase: 0, room_mix: 28,
                    };
                }
                if ui.small_button("Single SM57").on_hover_text("Classic single Shure SM57 at Cap Edge (0° Close)").clicked() {
                    cfg.mic1_type = 0; cfg.mic1_pos = 34; cfg.mic1_angle = 0; cfg.mic1_dist = 8;
                    cfg.mic2_type = 0; cfg.room_mix = 14;
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // Visual Speaker Cone + Dual-Mic Live Placement Preview (126 x 126 px)
                let (rect, _) = ui.allocate_exact_size(vec2(126.0, 126.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(16, 18, 22));
                let center = rect.center();
                let r_outer = 54.0_f32;
                let r_cap = 17.0_f32;

                // Speaker surround + ribbed cone + dust cap
                p.circle_filled(center, r_outer, Color32::from_rgb(30, 32, 38));
                p.circle_stroke(center, r_outer, Stroke::new(2.0_f32, Color32::from_rgb(65, 68, 78)));
                p.circle_stroke(center, r_outer * 0.72, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
                p.circle_stroke(center, r_outer * 0.48, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
                p.circle_filled(center, r_cap, Color32::from_rgb(44, 47, 56));
                p.circle_stroke(center, r_cap, Stroke::new(1.2_f32, Color32::from_rgb(80, 84, 96)));

                let draw_mic = |pos_cc: u8, angle: u8, dist_cc: u8, side: f32, col: Color32, lbl: &str| {
                    let frac = pos_cc as f32 / 127.0;
                    let df = dist_cc as f32 / 127.0;
                    // Seen from the front: position on the cone stays put, and a mic pulled
                    // further back from the grille comes towards the viewer, so it draws larger.
                    let scale = 1.0 + 0.9 * df;
                    let mx = center.x + side * (frac * (r_outer - 8.0));
                    let my = center.y + side * 10.0;
                    let ang_rad: f32 = match angle {
                        1 => side * 0.78, // 45 deg
                        2 => side * 1.45, // 90 deg off-axis
                        _ => 0.0,
                    };
                    let dx = ang_rad.sin() * 14.0 * scale;
                    let dy = ang_rad.cos() * 14.0 * scale;
                    // Mic body + capsule tip
                    p.line_segment([pos2(mx, my), pos2(mx + dx, my + dy)], Stroke::new(3.5 * scale, col.gamma_multiply(0.8)));
                    p.circle_filled(pos2(mx, my), 4.5 * scale, col);
                    p.text(
                        pos2(mx, my - 4.5 * scale - 4.5),
                        egui::Align2::CENTER_BOTTOM,
                        lbl,
                        egui::FontId::monospace(9.0),
                        col,
                    );
                };

                draw_mic(cfg.mic1_pos, cfg.mic1_angle, cfg.mic1_dist, -1.0, c_m1, MIC_SHORT[(cfg.mic1_type as usize) & 7]);
                if cfg.mic2_type >= 1 && cfg.mic2_type <= 8 {
                    draw_mic(cfg.mic2_pos, cfg.mic2_angle, cfg.mic2_dist, 1.0, c_m2, MIC_SHORT[(cfg.mic2_type - 1) as usize]);
                }
                p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, Color32::from_rgb(50, 54, 64)), egui::StrokeKind::Inside);

                ui.add_space(6.0);
                ui.vertical(|ui| {
                    // MIC 1 controls
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Mic 1:").strong().size(11.5).color(c_m1));
                        egui::ComboBox::from_id_salt(("cab_mic1_type", unit))
                            .selected_text(MIC_NAMES[(cfg.mic1_type as usize) & 7])
                            .width(185.0)
                            .show_ui(ui, |ui| {
                                for (i, &nm) in MIC_NAMES.iter().enumerate() {
                                    ui.selectable_value(&mut cfg.mic1_type, i as u8, nm);
                                }
                            });
                        inline_label(ui, RichText::new("Angle:").size(11.0).color(theme::MUTED));
                        ui.selectable_value(&mut cfg.mic1_angle, 0, "0° On-Axis");
                        ui.selectable_value(&mut cfg.mic1_angle, 1, "45°");
                        ui.selectable_value(&mut cfg.mic1_angle, 2, "90° Off-Axis");
                    });
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Pos:").size(11.0).color(theme::MUTED));
                        let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic1_pos, 0..=127).show_value(false));
                        apply_wheel_u8(ui, &mut r, &mut cfg.mic1_pos, 0..=127, 1);
                        rig::typable_u8(ui, ("mic1_pos", unit), 74.0, &mut cfg.mic1_pos, 0..=127, pos_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                        inline_label(ui, RichText::new("Dist:").size(11.0).color(theme::MUTED));
                        let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic1_dist, 0..=127).show_value(false));
                        apply_wheel_u8(ui, &mut r, &mut cfg.mic1_dist, 0..=127, 1);
                        rig::typable_u8(ui, ("mic1_dist", unit), 68.0, &mut cfg.mic1_dist, 0..=127, dist_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                    });

                    ui.add_space(4.0);
                    // MIC 2 controls (Optional Dual-Mic Blend!)
                    ui.horizontal_wrapped(|ui| {
                        inline_label(ui, RichText::new("Mic 2:").strong().size(11.5).color(c_m2));
                        let m2_txt = if cfg.mic2_type == 0 {
                            "Off (Single Mic)"
                        } else {
                            MIC_NAMES[((cfg.mic2_type - 1) as usize).min(7)]
                        };
                        egui::ComboBox::from_id_salt(("cab_mic2_type", unit))
                            .selected_text(m2_txt)
                            .width(185.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cfg.mic2_type, 0, "Off (Single Mic)");
                                for (i, &nm) in MIC_NAMES.iter().enumerate() {
                                    ui.selectable_value(&mut cfg.mic2_type, (i + 1) as u8, nm);
                                }
                            });
                        if cfg.mic2_type >= 1 {
                            inline_label(ui, RichText::new("Angle:").size(11.0).color(theme::MUTED));
                            ui.selectable_value(&mut cfg.mic2_angle, 0, "0° On-Axis");
                            ui.selectable_value(&mut cfg.mic2_angle, 1, "45°");
                            ui.selectable_value(&mut cfg.mic2_angle, 2, "90° Off-Axis");
                        }
                    });
                    if cfg.mic2_type >= 1 {
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Pos:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic2_pos, 0..=127).show_value(false));
                            apply_wheel_u8(ui, &mut r, &mut cfg.mic2_pos, 0..=127, 1);
                            rig::typable_u8(ui, ("mic2_pos", unit), 74.0, &mut cfg.mic2_pos, 0..=127, pos_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                            inline_label(ui, RichText::new("Dist:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic2_dist, 0..=127).show_value(false));
                            apply_wheel_u8(ui, &mut r, &mut cfg.mic2_dist, 0..=127, 1);
                            rig::typable_u8(ui, ("mic2_dist", unit), 68.0, &mut cfg.mic2_dist, 0..=127, dist_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                        });
                        ui.horizontal_wrapped(|ui| {
                            inline_label(ui, RichText::new("Mic 1↔2 Blend:").size(11.0).color(theme::MUTED));
                            let mut r = ui.add(rig::primary_slider(ui, &mut cfg.mic_blend, 0..=127).show_value(false));
                            let mic_blend_fmt = |v: u8| {
                                let b2 = (v as u32 * 100) / 127;
                                let b1 = 100u32.saturating_sub(b2);
                                format!("{b1}% / {b2}%")
                            };
                            apply_wheel_u8_distinct(ui, &mut r, &mut cfg.mic_blend, 0..=127, mic_blend_fmt);
                            rig::typable_u8(ui, ("mic_blend", unit), 84.0, &mut cfg.mic_blend, 0..=127, mic_blend_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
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
                        apply_wheel_u8_distinct(ui, &mut r, &mut cfg.room_mix, 0..=127, pct_fmt);
                        rig::typable_u8(ui, ("room_mix", unit), 48.0, &mut cfg.room_mix, 0..=127, pct_fmt, |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
                    });
                });
            });
        });

    if cfg != prev {
        out.push(Intent::Tonex(TonexIntent::SetCabMic { unit, cfg }));
    }
}

fn tempo_sync_row(
    ui: &mut egui::Ui,
    blk: usize,
    current: TempoSubdiv,
    bpm: f32,
    out: &mut Vec<Intent>,
) {
    ui.horizontal_wrapped(|ui| {
        inline_label(ui, RichText::new(format!("Tempo Sync ({bpm:.0} BPM):")).size(11.5).color(theme::MUTED));
        let mut s = current;
        let prev = s;
        for opt in [
            TempoSubdiv::Free,
            TempoSubdiv::Quarter,
            TempoSubdiv::Dotted8th,
            TempoSubdiv::Eighth,
            TempoSubdiv::Triplet8th,
            TempoSubdiv::Half,
        ] {
            ui.selectable_value(&mut s, opt, opt.label());
        }
        if s != prev {
            out.push(Intent::Tonex(TonexIntent::SetTempoSync { block: blk, subdiv: s }));
        }
    });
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
    ui.horizontal(|ui| {
        let saved = unsaved::saved_param(ui.ctx(), block, pidx, value);
        rig::unsaved::setting_label(ui, 128.0, label, 12.0, saved.map(&fmt).as_deref());
        // Right-click opens Pedal knob menu — primary_slider keeps the widget enabled while
        // ignoring non-primary pointer buttons so the handle never moves (#9).
        let mut r = ui.add(rig::primary_slider(ui, &mut v, 0..=127).show_value(false));
        if let Some(sv) = saved {
            rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
        }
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
        knob_menu::attach(ui, &r, block, pidx, label, out);
    });
}

fn cc_slider(ui: &mut egui::Ui, label: &str, cc: u8, value: u8, midi: Midi, out: &mut Vec<Intent>) {
    let mut v = value;
    ui.horizontal(|ui| {
        let knob = unsaved::cc_setting(cc);
        if let Some((block, pidx)) = knob {
            knob_menu::remember_setting_name(ui.ctx(), block, pidx, label);
        }
        let saved = unsaved::saved_cc(ui.ctx(), cc, value);
        rig::unsaved::setting_label(ui, 128.0, label, 12.0, saved.map(pct_fmt).as_deref());
        // Right-click opens MIDI / Pedal knob menu — primary_slider keeps the widget enabled while
        // ignoring non-primary pointer buttons so the handle never moves (#9).
        let mut r = ui.add(rig::primary_slider(ui, &mut v, 0..=127).show_value(false));
        if let Some(sv) = saved {
            rig::unsaved::saved_tick(ui, &r, sv as f32 / 127.0);
        }
        apply_wheel_u8_distinct(ui, &mut r, &mut v, 0..=127, pct_fmt);
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            v = value;
        }
        let typed = rig::typable_u8(ui, ("cc", cc), 64.0, &mut v, 0..=127, pct_fmt, |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
        if typed {
            r.mark_changed();
        }
        if typed || (v != value && rig::slider_change_is_primary(ui, &r)) {
            out.push(Intent::Tonex(TonexIntent::SetCc { cc, value: v }));
        }
        if let Some((block, pidx)) = knob {
            knob_menu::badge(ui, block, pidx, label);
        }
        midi_menu::attach_with(&r, Target::TonexParam { cc }, midi, out, |ui, out| {
            if let Some((block, pidx)) = knob {
                knob_menu::menu_section(ui, block, pidx, label, out);
                ui.separator();
            }
        });
    });
}

fn level_meter(ui: &mut egui::Ui, label: &str, peak: f32, active: bool) {
    let frac = if !active || peak <= 1e-4 {
        0.0
    } else {
        let db = 20.0 * peak.log10();
        ((db + 60.0) / 60.0).clamp(0.0, 1.0)
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.0).color(theme::MUTED));
        let (rect, _) = ui.allocate_exact_size(vec2(104.0, 11.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(28, 30, 36));
        if frac > 0.005 {
            let mut fill = rect;
            fill.max.x = rect.min.x + rect.width() * frac;
            let col = if frac > 0.90 {
                theme::ERR
            } else if frac > 0.72 {
                theme::WARN
            } else {
                theme::OK
            };
            p.rect_filled(fill, CornerRadius::same(3), col);
        }
        p.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0_f32, Color32::from_rgb(55, 58, 66)), egui::StrokeKind::Inside);
    });
}

fn show_pc_audio_section(ui: &mut egui::Ui, tonex: &TonexManager, out: &mut Vec<Intent>) {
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
