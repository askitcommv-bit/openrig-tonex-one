//! Free 2D Open Canvas Stage View: a customizable live performance surface where any built-in
//! widget, amp/global CC, live action, effect toggle/knob, or deep EQ/DynEQ/Delay/Reverb/Cab/Split
//! parameter can be freely positioned, resized in 2D, added, or removed.

pub mod controls;
pub mod layout;
pub mod picker;
pub mod tuner;

#[allow(unused_imports)]
pub use layout::{
    STAGE_PANEL_FOOTSWITCH, STAGE_PANEL_FX, STAGE_PANEL_KNOBS, STAGE_PANEL_NOTES,
    STAGE_PANEL_PRESET, STAGE_PANEL_SIGNAL_FLOW, STAGE_PANEL_TONE, STAGE_PANEL_TUNER,
};

use super::tonex::{looper_fold_label, slot_pedal_led_color};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager, TonexPreset};
use controls::{control_display_title, draw_canvas_tile_content, StageControlId};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use layout::{
    active_layout_label, add_picker_open, apply_layout_preset, available_layouts,
    can_reset_edit_session, close_add_picker, combine_tiles, create_new_blank_layout,
    delete_layout, edit_layout_mode, fmt_grid_num, is_layout_dirty, layout_is_unsaved,
    layout_redo_label, layout_tile_changes, layout_undo_label, layout_unsaved_entries,
    materialize_canvas, open_add_picker, open_add_picker_into_tile, open_save_layout_modal,
    push_layout_undo_snapshot, redo_layout_edit, reset_layout_to_edit_baseline,
    resolved_canvas_items, save_layout_modal_open, set_edit_layout_mode,
    set_save_layout_modal_open, set_tile_options_open, split_all_tile_members, tile_options_open,
    undo_layout_edit, visible_panel_count, LayoutSnapshot, StageMetrics, StagePanel,
};
use openrig_core::icons::{icon_button, Icon};
use openrig_core::rig::unsaved::UNSAVED;
use openrig_core::ui_prefs::{
    self, StageCanvasItem, StageSliderStyle, STAGE_CANVAS_COLS, STAGE_CANVAS_MAX_ROW,
    STAGE_CANVAS_MAX_ROWS, STAGE_CONTENT_SCALE_MAX, STAGE_CONTENT_SCALE_MIN,
};
use pod_midi::map::Target;
use pod_midi::router::TonexAction;
use pod_midi::tonex::{CC_PB_FOCUS, CC_TUNER, NUM_SLOTS};

pub(super) const STAGE_BG: Color32 = Color32::from_rgb(8, 9, 12);
pub(super) const CARD_BG: Color32 = Color32::from_rgb(17, 19, 25);
pub(super) const CARD_EDGE: Color32 = Color32::from_rgb(36, 40, 50);

pub(super) fn layout_picker_id() -> egui::Id {
    egui::Id::new("stage_layout_picker_open")
}

/// True while the Stage View visual layout picker overlay is open.
pub fn layout_picker_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(layout_picker_id())).unwrap_or(false)
}

/// Closes Stage View's modal pickers (Panels, + Add Item, Tile Options, Save Layout).
pub fn close_layout_picker(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(layout_picker_id(), false));
    close_add_picker(ctx);
    set_tile_options_open(ctx, None);
    set_save_layout_modal_open(ctx, false);
}

fn shown_setlist(tonex: &TonexManager) -> (usize, bool) {
    let active = tonex.active_setlist;
    if !tonex.is_connected() || tonex.is_active_setlist_on_pedal() {
        return (active, false);
    }
    match tonex.pedal_setlist.known().filter(|&i| i < tonex.setlists.len()) {
        Some(i) => (i, false),
        None => (active, true),
    }
}

fn shown_presets(tonex: &TonexManager) -> &[TonexPreset] {
    &tonex.setlists[shown_setlist(tonex).0].slots
}

/// The slot Stage View's prev/next buttons step to from the active slot.
pub fn neighbour_slot(tonex: &TonexManager, forward: bool) -> Option<u8> {
    let order: Vec<usize> = match footswitch(tonex) {
        Footswitch::AB => vec![tonex.ab_slot_a as usize, tonex.ab_slot_b as usize],
        Footswitch::Cycle => cycle_slots(tonex),
        Footswitch::Stomp => (0..tonex.slot_count()).collect(),
        Footswitch::Looper | Footswitch::Pedalboard => return None,
    };
    step_in(tonex, order, forward)
}

/// Previous / next valid preset slot across the whole setlist (wrapping cleanly), matching the
/// pedal firmware's standalone `MM_ACT_PREV_SLOT` / `MM_ACT_NEXT_SLOT` (`select_prev/next_valid_slot`).
/// When browsing a non-pedal setlist while connected, steps across the viewed setlist's populated slots.
pub fn step_all_presets(tonex: &TonexManager, forward: bool) -> Option<u8> {
    let count = tonex.slot_count();
    if count == 0 {
        return None;
    }
    let cur = tonex.active_slot as usize;
    let browsing_other = tonex.is_browsing_other_setlist();
    let connected = tonex.is_connected();
    let usable = |s: usize| {
        if browsing_other {
            tonex.presets().get(s).is_some_and(|p| !p.name.trim().is_empty())
        } else {
            slot_usable(tonex, connected, s)
        }
    };
    (1..=count)
        .map(|step| if forward { (cur + step) % count } else { (cur + count - step % count) % count })
        .filter(|&s| s != cur)
        .find(|&s| usable(s))
        .map(|s| s as u8)
}

/// Picks the target bank + active preset slot for a MIDI/keyboard Bank step or direct Bank jump,
/// matching the pedal firmware's standalone `select_bank_valid_slot` (`MM_ACT_NEXT_BANK` /
/// `MM_ACT_PREV_BANK` / `MM_ACT_SELECT_BANK`): prefers the same offset within the target 15-slot
/// bank if populated, else the first populated slot in that bank. Returns `(bank, Option<slot>)`.
pub fn pick_bank_slot(tonex: &TonexManager, target_bank: Option<usize>, forward: bool) -> (usize, Option<u8>) {
    let total = tonex.slot_count().min(tonex.presets().len());
    let nb = crate::tonex::num_banks_for_slots(total);
    if nb == 0 {
        return (0, None);
    }
    let bank_slots = crate::tonex::BANK_SIZE;
    let cur_slot = tonex.active_slot as usize;
    let cur_bank = (cur_slot / bank_slots).min(nb - 1);
    let offset = cur_slot % bank_slots;
    let browsing_other = tonex.is_browsing_other_setlist();
    let connected = tonex.is_connected();
    let usable = |s: usize| {
        if s >= total {
            false
        } else if browsing_other {
            tonex.presets().get(s).is_some_and(|p| !p.name.trim().is_empty())
        } else {
            slot_usable(tonex, connected, s)
        }
    };
    let pick_in_bank = |b: usize| -> Option<u8> {
        let base = b * bank_slots;
        if usable(base + offset) {
            return Some((base + offset) as u8);
        }
        (0..bank_slots)
            .map(|k| base + k)
            .find(|&s| usable(s))
            .map(|s| s as u8)
    };
    if let Some(b) = target_bank {
        let b = b.min(nb - 1);
        return (b, pick_in_bank(b));
    }
    for step in 0..nb {
        let b = if forward {
            (cur_bank + 1 + step) % nb
        } else {
            (cur_bank + nb - 1 - step) % nb
        };
        if let Some(slot) = pick_in_bank(b) {
            return (b, Some(slot));
        }
    }
    let fallback_bank = if forward {
        (tonex.preset_bank.min(nb - 1) + 1) % nb
    } else if tonex.preset_bank.min(nb - 1) == 0 {
        nb - 1
    } else {
        tonex.preset_bank.min(nb - 1) - 1
    };
    (fallback_bank, None)
}

pub(super) fn map_step_button(resp: &egui::Response, forward: bool, out: &mut Vec<Intent>) {
    let target = if forward {
        Target::TonexNextPreset
    } else {
        Target::TonexPreviousPreset
    };
    super::midi_menu::attach_with_published(resp, target, out, |_, _| {});
}

fn step_in(tonex: &TonexManager, order: Vec<usize>, forward: bool) -> Option<u8> {
    let cur = tonex.active_slot as usize;
    let connected = tonex.is_connected();
    let usable = |s: usize| slot_usable(tonex, connected, s);
    let max_idx = tonex.slot_count().saturating_sub(1);
    let order: Vec<usize> = order.into_iter().map(|s| s.min(max_idx)).collect();
    let n = order.len();
    let start = order.iter().position(|&s| s == cur);
    let steps = (1..=n).map(|step| match (start, forward) {
        (Some(i), true) => order[(i + step) % n],
        (Some(i), false) => order[(i + n - step % n) % n],
        (None, true) => order[step - 1],
        (None, false) => order[n - step],
    });
    steps.filter(|&s| s != cur).find(|&s| usable(s)).map(|s| s as u8)
}

pub(super) fn slot_usable(tonex: &TonexManager, connected: bool, s: usize) -> bool {
    if connected {
        s < tonex.slot_count() && tonex.slot_is_loaded(s)
    } else {
        shown_presets(tonex).get(s).is_some_and(|p| !p.name.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Footswitch {
    AB,
    Stomp,
    Cycle,
    Looper,
    Pedalboard,
}

pub fn footswitch(tonex: &TonexManager) -> Footswitch {
    match tonex.stomp_mode {
        0 => Footswitch::AB,
        1 => Footswitch::Stomp,
        2 => Footswitch::Cycle,
        3 => Footswitch::Looper,
        _ => Footswitch::Pedalboard,
    }
}

pub(super) fn cycle_slots(tonex: &TonexManager) -> Vec<usize> {
    if let Some(limit) = tonex.fs_opts_cfg.bank_cycle_limit() {
        let total = tonex.slot_count();
        let bank_start = ((tonex.active_slot as usize) / crate::tonex::BANK_SIZE) * crate::tonex::BANK_SIZE;
        let bank_end = (bank_start + limit).min(total);
        return (bank_start..bank_end).collect();
    }
    let count = (tonex.ext_count as usize).clamp(2, NUM_SLOTS);
    tonex.ext_slots[..count].iter().map(|&s| s as usize).collect()
}

pub(super) fn focus_step(tonex: &TonexManager, forward: bool) -> usize {
    let order = &tonex.chain_order;
    let n = order.len();
    let i = order.iter().position(|&b| b == tonex.pb_focus).unwrap_or(0);
    order[if forward { (i + 1) % n } else { (i + n - 1) % n }] as usize
}

pub fn step_intent(tonex: &TonexManager, forward: bool) -> Option<Intent> {
    match footswitch(tonex) {
        Footswitch::Pedalboard => Some(Intent::Tonex(TonexIntent::SetCc {
            cc: CC_PB_FOCUS,
            value: focus_step(tonex, forward) as u8,
        })),
        Footswitch::Looper => None,
        _ => neighbour_slot(tonex, forward).map(|s| Intent::Tonex(TonexIntent::SelectSlot(s))),
    }
}

pub fn tap_intent(tonex: &TonexManager) -> Option<Intent> {
    match footswitch(tonex) {
        Footswitch::Stomp => Some(Intent::Tonex(TonexIntent::ToggleBypass)),
        Footswitch::Looper => Some(Intent::ControlAction(TonexAction::LooperTap(
            tonex.looper_sel.min(2),
        ))),
        _ => step_intent(tonex, true),
    }
}

pub fn stage_fx_blocks(tonex: &TonexManager) -> Vec<usize> {
    layout::stage_fx_blocks(tonex)
}

pub fn toggle_intent(tonex: &TonexManager, n: usize) -> Option<TonexIntent> {
    let block = *stage_fx_blocks(tonex).get(n.checked_sub(1)?)?;
    Some(TonexIntent::SetFxEnable {
        block,
        enabled: !tonex.fx[block].enabled,
    })
}

pub(super) fn slot_title(tonex: &TonexManager, slot: u8) -> String {
    let name = shown_presets(tonex).get(slot as usize).map_or("", |p| p.name.trim());
    if name.is_empty() {
        format!("Slot {}", slot + 1)
    } else {
        name.to_owned()
    }
}

pub(super) fn fit_galley(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    col: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        egui::FontId::proportional(size),
        col,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(10.0));
    ui.fonts(|f| f.layout_job(job))
}

pub(super) fn bold_galley(
    p: &egui::Painter,
    pos: egui::Pos2,
    g: &std::sync::Arc<egui::Galley>,
    col: Color32,
) {
    p.galley(pos, g.clone(), col);
    p.galley(pos + vec2(0.8, 0.0), g.clone(), col);
}

pub(super) fn bold_label(
    ui: &mut egui::Ui,
    text: &str,
    size: f32,
    col: Color32,
) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), egui::FontId::proportional(size), col);
    let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(1.0, 0.0), Sense::hover());
    bold_galley(ui.painter(), rect.min, &g, col);
    resp
}

fn pill(ui: &mut egui::Ui, text: &str, col: Color32, font_size: f32) -> egui::Response {
    // Allocate the entire badge as one widget so it can wrap before its border.
    let pad = if font_size < 13.0 { vec2(10.0, 4.0) } else { vec2(15.0, 7.0) };
    let galley = fit_galley(ui, text, font_size, col, ui.max_rect().width() - pad.x * 2.0);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
    ui.painter().rect(
        rect, CornerRadius::same(14), col.gamma_multiply(0.14),
        Stroke::new(1.0_f32, col.gamma_multiply(0.7)), egui::StrokeKind::Inside,
    );
    bold_galley(ui.painter(), rect.min + pad, &galley, col);
    resp
}

fn preset_unsaved_tooltip(ctx: &egui::Context, tonex: &TonexManager) -> String {
    let mut lines = Vec::new();
    let mut push_node = |label: String, node: openrig_core::rig::NodeId| {
        let ch = crate::views::unsaved::node_changes(ctx, tonex, node);
        if !ch.is_empty() {
            lines.push(format!("- {label}: {}", ch.join(", ")));
        }
    };
    push_node("Input".to_owned(), openrig_core::rig::NodeId::Input);
    for &raw in &tonex.chain_order {
        let b = raw as usize;
        if b < pod_midi::tonex::FX_NUM_BLOCKS {
            let eff = pod_midi::tonex::fx_effective_block(b, tonex.fx[b].model);
            let cat = crate::tonex::block_category_title(eff);
            push_node(cat.to_owned(), openrig_core::rig::NodeId::Block(b));
        }
    }
    push_node("Split".to_owned(), openrig_core::rig::NodeId::Split);
    push_node("Merge".to_owned(), openrig_core::rig::NodeId::Merge);
    push_node("Output".to_owned(), openrig_core::rig::NodeId::Output);
    if lines.is_empty() {
        "Unsaved preset changes (not saved on pedal yet)".to_owned()
    } else {
        format!("Unsaved preset changes:\n{}", lines.join("\n"))
    }
}

pub fn any_text_modal_open(ctx: &egui::Context) -> bool {
    add_picker_open(ctx) || tile_options_open(ctx).is_some() || save_layout_modal_open(ctx)
}

fn set_inline_readout_editing(ctx: &egui::Context, editing: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("stage_inline_readout_editing"), editing));
}

pub fn inline_readout_editing(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(egui::Id::new("stage_inline_readout_editing"))).unwrap_or(false)
}

pub fn any_text_input_active(ctx: &egui::Context) -> bool {
    any_text_modal_open(ctx) || inline_readout_editing(ctx)
}

pub fn signal_flow_visible(ctx: &egui::Context) -> bool {
    let sf_id = StageControlId::Widget(StagePanel::SignalFlow).encode();
    layout::materialize_canvas(ctx)
        .iter()
        .any(|it| it.id == sf_id || it.members.iter().any(|m| m == &sf_id))
}

pub fn surrender_non_text_focus(ctx: &egui::Context) {
    if !any_text_input_active(ctx) {
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
}

pub fn handle_escape(ctx: &egui::Context, typing: bool, out: &mut Vec<Intent>) {
    if layout::cancel_rename(ctx) {
        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        return;
    }
    if typing || inline_readout_editing(ctx) {
        return;
    }
    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if !dismiss_top_layer(ctx) {
        out.push(Intent::StageView(false));
    }
}

pub fn dismiss_top_layer(ctx: &egui::Context) -> bool {
    if add_picker_open(ctx) {
        close_add_picker(ctx);
    } else if tile_options_open(ctx).is_some() {
        set_tile_options_open(ctx, None);
    } else if save_layout_modal_open(ctx) {
        set_save_layout_modal_open(ctx, false);
    } else if layout_picker_open(ctx) {
        close_layout_picker(ctx);
    } else if edit_layout_mode(ctx) {
        set_edit_layout_mode(ctx, false);
    } else {
        return false;
    }
    true
}

pub fn preset_save_blocker(tonex: &TonexManager) -> Option<&'static str> {
    if !tonex.is_connected() {
        Some("Connect the pedal to save this preset")
    } else if tonex.ram_only_board() {
        Some("Saving is unavailable on a RAM-only pedal")
    } else if tonex.pedal_pull_progress().is_some() {
        Some("Waiting for pedal backup/pull to finish")
    } else if !tonex.is_active_setlist_on_pedal() {
        Some("Select the setlist playing on the pedal to save this preset")
    } else {
        None
    }
}

pub fn show(ctx: &egui::Context, tonex: &TonexManager, out: &mut Vec<Intent>) {
    if edit_layout_mode(ctx) && !ctx.wants_keyboard_input() && !any_text_input_active(ctx) && !layout_picker_open(ctx) {
        let (undo, redo) = ctx.input(|i| {
            let z = i.modifiers.command && i.key_pressed(egui::Key::Z);
            let y = i.modifiers.command && i.key_pressed(egui::Key::Y);
            (z && !i.modifiers.shift, (z && i.modifiers.shift) || y)
        });
        if undo {
            undo_layout_edit(ctx);
        } else if redo {
            redo_layout_edit(ctx);
        }
    }

    set_inline_readout_editing(ctx, false);
    let lay = openrig_core::layout::get(ctx);
    let m = StageMetrics::from_ctx(ctx, lay);
    super::knob_menu::publish(ctx, tonex);

    egui::CentralPanel::default()
        .frame(egui::Frame::default().fill(STAGE_BG).inner_margin(m.margin))
        .show(ctx, |ui| {
            let slot = tonex.active_slot;
            let connected = tonex.is_connected();
            let (setlist, unknown) = shown_setlist(tonex);
            let edit_mode = edit_layout_mode(ctx);

            let mode = match footswitch(tonex) {
                Footswitch::AB => "FOOTSWITCH: A/B".to_owned(),
                Footswitch::Stomp => "FOOTSWITCH: STOMP BYPASS".to_owned(),
                Footswitch::Cycle => format!("FOOTSWITCH: CYCLE ({})", cycle_slots(tonex).len()),
                Footswitch::Looper => "FOOTSWITCH: LOOPER".to_owned(),
                Footswitch::Pedalboard => "FOOTSWITCH: PEDALBOARD".to_owned(),
            };
            let mode_short = match footswitch(tonex) {
                Footswitch::AB => "A/B".to_owned(),
                Footswitch::Stomp => "STOMP".to_owned(),
                Footswitch::Cycle => format!("CYCLE ({})", cycle_slots(tonex).len()),
                Footswitch::Looper => "LOOPER".to_owned(),
                Footswitch::Pedalboard => "PEDALBOARD".to_owned(),
            };
            let (looper_txt, looper_col) = looper_fold_label(tonex, "");
            let exit_label = if m.compact { "Exit" } else { "Exit Stage View" };
            let tun_on = tonex.tuner_active;
            let tun_label = if tun_on { "Tuner: ON" } else { "Tuner" };

            let shortcut = |mods, key| ctx.format_shortcut(&egui::KeyboardShortcut::new(mods, key));
            let save_hint = format!("Save Preset ({})", shortcut(egui::Modifiers::COMMAND, egui::Key::S));
            let show_pills = |ui: &mut egui::Ui, compact_pills: bool| {
                if !connected {
                    pill(ui, "OFFLINE", theme::WARN, m.pill_font);
                }
                if connected && !tonex.is_active_setlist_on_pedal() {
                    let playing = if unknown {
                        "Pedal setlist unknown".to_owned()
                    } else {
                        format!("Pedal plays {}", tonex.setlists[setlist].name)
                    };
                    let label = fit_galley(ui, &playing, m.pill_font, theme::WARN, ui.max_rect().width().min(300.0));
                    ui.label(label).on_hover_text(playing);
                }
                if tonex.bypass {
                    pill(ui, "BYPASS", theme::WARN, m.pill_font);
                }
                pill(
                    ui,
                    if compact_pills { &mode_short } else { &mode },
                    theme::MUTED,
                    m.pill_font,
                );
                if tonex.is_slot_dirty(slot) {
                    pill(ui, "Preset *", UNSAVED, m.pill_font)
                        .on_hover_text(format!("{}\n{save_hint}", preset_unsaved_tooltip(ctx, tonex)));
                }
                if looper_col != theme::TEXT {
                    pill(ui, &looper_txt.trim().to_uppercase(), looper_col, m.pill_font);
                }
            };

            let vis_count = visible_panel_count(ctx);
            let default_vis = StagePanel::DEFAULT_ORDER
                .into_iter()
                .filter(|p| p.default_visible())
                .count();
            let differs_from_default = StagePanel::DEFAULT_ORDER
                .into_iter()
                .any(|p| p.is_visible(ctx) != p.default_visible());
            let picker_open = layout_picker_open(ctx);
            let panels_label = if differs_from_default {
                format!("Panels ({vis_count}/{})", StagePanel::DEFAULT_ORDER.len())
            } else {
                "Panels".to_owned()
            };
            #[cfg(not(target_os = "android"))]
            let fs = openrig_core::ui_prefs::stage_fullscreen(ctx);
            #[cfg(not(target_os = "android"))]
            let fs_label = if fs {
                if m.compact { "Window" } else { "Windowed" }
            } else if m.compact {
                "Full"
            } else {
                "Full screen"
            };

            #[derive(Clone, Copy)]
            enum TopAction {
                Exit,
                #[cfg(not(target_os = "android"))]
                Fullscreen,
                EditLayout,
                Panels,
                Tuner,
                SavePreset,
            }

            const TOP_ACTIONS: &[TopAction] = &[
                TopAction::Exit,
                #[cfg(not(target_os = "android"))]
                TopAction::Fullscreen,
                TopAction::Panels,
                TopAction::EditLayout,
                TopAction::Tuner,
                TopAction::SavePreset,
            ];

            let pill_radius = CornerRadius::same((m.top_btn_h * 0.5) as u8);
            let draw_action = |ui: &mut egui::Ui, action: TopAction, out: &mut Vec<Intent>| match action {
                TopAction::Exit => {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(exit_label).size(m.pill_font))
                                .min_size(vec2(0.0, m.top_btn_h))
                                .corner_radius(pill_radius),
                        )
                        .on_hover_text(if edit_mode {
                            "Exit Stage View".to_owned()
                        } else {
                            let command = |key| shortcut(egui::Modifiers::COMMAND, key);
                            let full = if cfg!(target_os = "android") { "" } else { "F / F11  Full screen\n" };
                            format!("Exit Stage View (Esc)\n\nT  Tuner    B  Bypass    N  Notes\n{full}1-9  Toggle FX\nLeft / Right or Page Up / Down  Preset\nSpace  Tap / Step\n{}  Save Preset\n{}  Undo    {} / {}  Redo\nEsc  Back",
                                command(egui::Key::S), command(egui::Key::Z), command(egui::Key::Y),
                                shortcut(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z))
                        })
                        .clicked()
                    {
                        out.push(Intent::StageView(false));
                    }
                }
                #[cfg(not(target_os = "android"))]
                TopAction::Fullscreen => {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(fs_label).size(m.pill_font))
                                .min_size(vec2(0.0, m.top_btn_h))
                                .corner_radius(pill_radius),
                        )
                        .on_hover_text(
                            format!("Toggle full screen ({} / {})",
                                shortcut(egui::Modifiers::NONE, egui::Key::F),
                                shortcut(egui::Modifiers::NONE, egui::Key::F11)),
                        )
                        .clicked()
                    {
                        out.push(Intent::StageFullscreen(!fs));
                    }
                }
                TopAction::EditLayout => {
                    let lbl = if edit_mode {
                        if m.compact { "Done" } else { "Done Editing" }
                    } else if m.compact {
                        "Edit"
                    } else {
                        "Edit Layout"
                    };
                    let mut btn = egui::Button::new(
                        RichText::new(lbl)
                            .size(m.pill_font)
                            .strong()
                            .color(if edit_mode { Color32::BLACK } else { theme::TEXT }),
                    )
                    .min_size(vec2(0.0, m.top_btn_h))
                    .corner_radius(pill_radius);
                    if edit_mode {
                        btn = btn.fill(theme::CYAN);
                    }
                    if ui
                        .add(btn)
                        .on_hover_text("Add, remove, combine, configure, drag-move, or resize tiles on the open Stage canvas")
                        .clicked()
                    {
                        set_edit_layout_mode(ctx, !edit_mode);
                    }
                }
                TopAction::Panels => {
                    let col = if picker_open {
                        theme::CYAN
                    } else if vis_count < default_vis {
                        theme::WARN
                    } else {
                        theme::TEXT
                    };
                    let mut btn = egui::Button::new(
                        RichText::new(&panels_label).size(m.pill_font).strong().color(col),
                    )
                    .min_size(vec2(0.0, m.top_btn_h))
                    .corner_radius(pill_radius);
                    if picker_open {
                        btn = btn
                            .fill(theme::CYAN.gamma_multiply(0.18))
                            .stroke(Stroke::new(1.5_f32, theme::CYAN));
                    } else if vis_count < default_vis {
                        btn = btn.stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.75)));
                    }
                    if ui
                        .add(btn)
                        .on_hover_text("Show or hide built-in widgets or add any deep control")
                        .clicked()
                    {
                        layout::close_edit_windows(ctx);
                        ctx.data_mut(|d| d.insert_temp(layout_picker_id(), !picker_open));
                    }
                }
                TopAction::Tuner => {
                    let tun_btn = egui::Button::new(
                        RichText::new(tun_label)
                            .size(m.pill_font)
                            .strong()
                            .color(if tun_on { Color32::from_rgb(65, 225, 235) } else { theme::TEXT }),
                    )
                    .min_size(vec2(0.0, m.top_btn_h))
                    .corner_radius(pill_radius);
                    let resp = ui.add_enabled(connected, tun_btn)
                        .on_hover_text(format!("Onboard tuner ({})", shortcut(egui::Modifiers::NONE, egui::Key::T)));
                    if !edit_mode {
                        super::midi_menu::attach_with_published(&resp, Target::TonexTuner, out, |_, _| {});
                    }
                    if resp.clicked() {
                        out.push(Intent::Tonex(TonexIntent::SetCc {
                            cc: CC_TUNER,
                            value: if tun_on { 0 } else { 127 },
                        }));
                    }
                }
                TopAction::SavePreset => {
                    if tonex.is_slot_dirty(slot) {
                        let blocker = preset_save_blocker(tonex);
                        let button = egui::Button::new(RichText::new("Save Preset").size(m.pill_font).strong().color(theme::OK))
                            .min_size(vec2(0.0, m.top_btn_h))
                            .corner_radius(pill_radius);
                        if ui.add_enabled(blocker.is_none(), button)
                            .on_hover_text(&save_hint)
                            .on_disabled_hover_text(blocker.unwrap_or_default())
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::SaveSlot(slot)));
                        }
                    }
                }
            };

            let avail_w = ui.available_width();
            let active_layout_name = active_layout_label(ctx);
            let layout_dirty = is_layout_dirty(ctx);
            let layout_changes = if layout_dirty {
                layout_unsaved_entries(ctx, tonex)
            } else {
                Vec::new()
            };
            let layout_unsaved_tip = if layout_changes.is_empty() {
                "Unsaved layout changes".to_owned()
            } else {
                format!("Unsaved layout changes:\n- {}", layout_changes.join("\n- "))
            };

            let show_setlist_pick = |ui: &mut egui::Ui, max_w: f32, font_sz: f32, out: &mut Vec<Intent>| {
                let mut picked_setlist: Option<usize> = None;
                let cur_name = tonex
                    .setlists
                    .get(tonex.active_setlist)
                    .map(|s| s.name.as_str())
                    .or_else(|| tonex.setlists.get(setlist).map(|s| s.name.as_str()))
                    .unwrap_or("Setlist");
                openrig_core::widgets::dynamic_combo_box(ui, "stage_setlist_pick", tonex.setlists.len())
                    .width(max_w.max(96.0))
                    .truncate()
                    .selected_text(RichText::new(cur_name).size(font_sz).strong().color(theme::TEXT))
                    .show_ui(ui, |ui| {
                        let on_pedal = tonex.pedal_setlist.known();
                        for (i, s) in tonex.setlists.iter().enumerate() {
                            let label = if on_pedal == Some(i) {
                                format!("[Live] {}", s.name)
                            } else {
                                s.name.clone()
                            };
                            if ui.selectable_label(i == tonex.active_setlist, label).clicked() {
                                picked_setlist = Some(i);
                            }
                        }
                    });
                if let Some(i) = picked_setlist {
                    out.push(Intent::Tonex(TonexIntent::SelectSetlist(i)));
                }
                if connected
                    && !tonex.is_active_setlist_on_pedal()
                    && ui
                        .add_enabled(
                            tonex.pedal_pull_progress().is_none(),
                            egui::Button::new(
                                RichText::new("Push to Pedal")
                                    .size(m.pill_font)
                                    .strong()
                                    .color(Color32::BLACK),
                            )
                            .fill(theme::WARN)
                            .min_size(vec2(0.0, m.top_btn_h))
                            .corner_radius(pill_radius),
                        )
                        .on_hover_text("Push the selected setlist to pedal slots")
                        .on_disabled_hover_text("Waiting for pedal backup/pull to finish")
                        .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::PushAllSaved));
                }
            };

            let show_layout_pick = |ui: &mut egui::Ui, max_w: f32, font_sz: f32| {
                enum LayoutMenuPick {
                    Apply(String),
                    Delete(String),
                    OpenSave,
                Rename,
                    NewBlank,
                }
                let mut picked_action: Option<LayoutMenuPick> = None;
                let layouts = available_layouts(ctx);
                let shown_layout = if layout_dirty {
                    format!("{active_layout_name} *")
                } else {
                    active_layout_name.clone()
                };
                openrig_core::widgets::dynamic_combo_box(ui, "stage_layout_preset_pick", (layouts.len(), edit_mode))
                    .width(max_w.max(96.0))
                    .truncate()
                    .selected_text(
                        RichText::new(shown_layout)
                            .size(font_sz)
                            .color(if layout_dirty { UNSAVED } else { theme::CYAN }),
                    )
                    .show_ui(ui, |ui| {
                        let menu_w = max_w.max(195.0);
                        ui.set_min_width(menu_w);
                        ui.set_max_width(menu_w);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        let row_h = lay.target().max(20.0);
                        ui.spacing_mut().interact_size.y = row_h;
                        let delete_w = lay.target().max(22.0);
                        let label_w = if edit_mode {
                            menu_w - delete_w - 10.0
                        } else {
                            (menu_w - 6.0).max(120.0)
                        };
                        ui.label(RichText::new("Layouts").size(10.5).color(theme::MUTED));
                        for name in &layouts {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let is_cur = active_layout_name == *name;
                                let dirty = layout_is_unsaved(ctx, name);
                                let item_txt = if dirty {
                                    RichText::new(format!("{name} *")).color(UNSAVED)
                                } else {
                                    RichText::new(name)
                                };
                                if ui
                                    .add_sized(
                                        vec2(label_w, row_h),
                                        egui::SelectableLabel::new(is_cur, item_txt),
                                    )
                                    .clicked()
                                {
                                    picked_action = Some(LayoutMenuPick::Apply(name.clone()));
                                }
                                if edit_mode
                                    && ui
                                        .add_sized(
                                            vec2(delete_w, row_h),
                                            egui::Button::new(
                                                RichText::new("x").size(if lay.touch { 15.0 } else { 10.5 }).color(theme::ERR),
                                            ),
                                        )
                                        .on_hover_text(format!("Delete layout '{name}'"))
                                        .clicked()
                                {
                                    picked_action = Some(LayoutMenuPick::Delete(name.clone()));
                                }
                            });
                        }
                        if edit_mode {
                            ui.separator();
                            if ui.selectable_label(false, "Rename Current Layout...").clicked() {
                                picked_action = Some(LayoutMenuPick::Rename);
                            }
                            if ui
                                .selectable_label(
                                    false,
                                    RichText::new("+ Save Current Layout...").color(theme::CYAN),
                                )
                                .clicked()
                            {
                                picked_action = Some(LayoutMenuPick::OpenSave);
                            }
                            if ui
                                .selectable_label(
                                    false,
                                    RichText::new("+ New Blank Layout").color(theme::OK),
                                )
                                .clicked()
                            {
                                picked_action = Some(LayoutMenuPick::NewBlank);
                            }
                        }
                    });
                if edit_mode {
                    let mut save_btn = egui::Button::new(
                        RichText::new(if layout_dirty { "Save Layout *" } else { "Save Layout" })
                            .size(m.pill_font)
                            .strong()
                            .color(if layout_dirty { UNSAVED } else { theme::TEXT }),
                    )
                    .min_size(vec2(0.0, m.top_btn_h))
                    .corner_radius(pill_radius);
                    if layout_dirty {
                        save_btn = save_btn
                            .fill(UNSAVED.gamma_multiply(0.18))
                            .stroke(Stroke::new(1.0_f32, UNSAVED.gamma_multiply(0.8)));
                    }
                    let save_tip = if layout_dirty {
                        format!("{layout_unsaved_tip}\n\nClick to save or manage layouts")
                    } else {
                        "Save current Stage layout or manage/delete layouts".to_owned()
                    };
                    if ui.add(save_btn).on_hover_text(save_tip).clicked() {
                        open_save_layout_modal(ctx);
                    }
                }
                match picked_action {
                    Some(LayoutMenuPick::Apply(name)) => {
                        apply_layout_preset(ctx, &name);
                    }
                    Some(LayoutMenuPick::Delete(name)) => {
                        delete_layout(ctx, &name);
                    }
                    Some(LayoutMenuPick::Rename) => {
                        layout::open_rename_layout_modal(ctx, &active_layout_name);
                    }
                    Some(LayoutMenuPick::OpenSave) => {
                        open_save_layout_modal(ctx);
                    }
                    Some(LayoutMenuPick::NewBlank) => {
                        create_new_blank_layout(ctx, None);
                    }
                    None => {}
                }
            };

            // Let egui wrap each action at its measured width, including conditional
            // buttons, the battery indicator and the current temperature.
            ui.allocate_ui_with_layout(
                vec2(avail_w, m.top_btn_h),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                    ui.spacing_mut().interact_size.y = m.top_btn_h;
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    let compact = m.compact || avail_w < 1180.0;
                    let combo_w = ((avail_w - 12.0) / 3.0).clamp(100.0, 175.0);
                    if !compact {
                        ui.label(RichText::new("Setlist").size(12.5).strong().color(theme::MUTED));
                    }
                    show_setlist_pick(ui, combo_w, if m.short { 13.0 } else { 14.5 }, out);
                    if !compact {
                        ui.label(RichText::new("Layout").size(12.5).strong().color(theme::MUTED));
                    }
                    show_layout_pick(ui, combo_w.min(145.0), if compact { 12.0 } else { 13.0 });
                    if !edit_mode {
                        for (icon, action, label, mods, intent) in [
                            (Icon::Undo, "Undo", tonex.undo_label(), egui::Modifiers::COMMAND, TonexIntent::Undo),
                            (Icon::Redo, "Redo", tonex.redo_label(), egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, TonexIntent::Redo),
                        ] {
                            if icon_button(ui, icon, label.is_some())
                                .on_hover_text(format!("{action}: {} ({})", label.unwrap_or_default(), shortcut(mods, egui::Key::Z)))
                                .on_disabled_hover_text(format!("Nothing to {} on this preset", action.to_lowercase()))
                                .clicked()
                            {
                                out.push(Intent::Tonex(intent));
                            }
                        }
                    }
                    for &action in TOP_ACTIONS.iter().rev() {
                        draw_action(ui, action, out);
                    }
                    show_pills(ui, compact);

                    // Reserve the entire cluster on one row, wrapping as a unit.
                    let remaining = ui.available_size_before_wrap().x;
                    let temp = tonex.temp_c.filter(|_| connected);
                    let mut needed = m.pill_font * 3.2;
                    if temp.is_some() {
                        needed += m.pill_font * 3.8 + 2.0 * ui.spacing().item_spacing.x;
                    }
                    if openrig_core::status_widgets::host_battery().is_some() {
                        needed += m.pill_font * 3.2 + 22.0 + 3.0 * ui.spacing().item_spacing.x;
                    }
                    let width = if remaining >= needed { remaining } else { avail_w };
                    let (rect, _) = ui.allocate_exact_size(vec2(width, m.top_btn_h), Sense::hover());
                    let mut status = ui.new_child(egui::UiBuilder::new().max_rect(rect)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)));
                    let ui = &mut status;
                    openrig_core::status_widgets::show_status_clock_and_battery_sized(ui, None, m.pill_font);
                    if let Some(temp_c) = temp {
                        ui.label(RichText::new("·").size(m.pill_font).color(theme::MUTED));
                        openrig_core::status_widgets::show_die_temp(ui, temp_c, m.pill_font, theme::MUTED);
                    }
                },
            );

            if edit_mode {
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(14, 19, 28))
                    .stroke(Stroke::new(1.0_f32, theme::CYAN.gamma_multiply(0.45)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                            if lay.touch {
                                ui.spacing_mut().interact_size.y = lay.target();
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("+ Add Item")
                                            .size(12.5)
                                            .strong()
                                            .color(Color32::BLACK),
                                    )
                                    .fill(theme::CYAN)
                                    .corner_radius(CornerRadius::same(8)),
                                )
                                .on_hover_text("Add any widget, knob, switch, EQ frequency, or deep control onto the canvas")
                                .clicked()
                            {
                                open_add_picker(ctx, None);
                            }
                            let mut save_layout_btn = egui::Button::new(
                                RichText::new(if layout_dirty {
                                    "Manage Layouts *"
                                } else {
                                    "Manage Layouts"
                                })
                                .size(12.0)
                                .color(if layout_dirty { UNSAVED } else { theme::TEXT }),
                            );
                            if layout_dirty {
                                save_layout_btn = save_layout_btn
                                    .fill(UNSAVED.gamma_multiply(0.18))
                                    .stroke(Stroke::new(1.0_f32, UNSAVED.gamma_multiply(0.8)));
                            }
                            if ui
                                .add(save_layout_btn)
                                .on_hover_text(if layout_dirty {
                                    format!("{layout_unsaved_tip}\n\nSave or manage Stage layout presets")
                                } else {
                                    "Save or manage named Stage layout presets".to_owned()
                                })
                                .clicked()
                            {
                                open_save_layout_modal(ctx);
                            }
                            if ui
                                .button(RichText::new("+ New Layout").size(12.0))
                                .on_hover_text("Create a new blank custom Stage layout and start adding items")
                                .clicked()
                            {
                                create_new_blank_layout(ctx, None);
                            }
                            if ui
                                .button(RichText::new("Delete Layout").size(12.0).color(theme::ERR))
                                .on_hover_text("Delete the current layout (leaves cleared Default if none remain)")
                                .clicked()
                            {
                                delete_layout(ctx, &active_layout_name);
                            }
                            let short = |shift: bool| {
                                let mods = if shift {
                                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
                                } else {
                                    egui::Modifiers::COMMAND
                                };
                                shortcut(mods, egui::Key::Z)
                            };
                            let undo_lbl = layout_undo_label(ctx);
                            if icon_button(ui, Icon::Undo, undo_lbl.is_some())
                                .on_hover_text(format!(
                                    "Undo layout change: {} ({})",
                                    undo_lbl.unwrap_or_default(),
                                    short(false)
                                ))
                                .on_disabled_hover_text("Nothing to undo in this layout")
                                .clicked()
                            {
                                undo_layout_edit(ctx);
                            }
                            let redo_lbl = layout_redo_label(ctx);
                            if icon_button(ui, Icon::Redo, redo_lbl.is_some())
                                .on_hover_text(format!(
                                    "Redo layout change: {} ({} / {})",
                                    redo_lbl.unwrap_or_default(),
                                    short(true),
                                    shortcut(egui::Modifiers::COMMAND, egui::Key::Y)
                                ))
                                .on_disabled_hover_text("Nothing to redo in this layout")
                                .clicked()
                            {
                                redo_layout_edit(ctx);
                            }
                            if ui
                                .add_enabled(
                                    can_reset_edit_session(ctx),
                                    egui::Button::new(RichText::new("Revert Layout").size(12.0)),
                                )
                                .on_hover_text("Undo all layout changes made since clicking Edit Layout")
                                .on_disabled_hover_text("No layout changes since entering Edit Layout")
                                .clicked()
                            {
                                reset_layout_to_edit_baseline(ctx);
                            }
                        });
                        ui.add_space(3.0);
                        let hint = if avail_w < 640.0 {
                            "Use < > reorder, - + resize, ... or right-click options, x remove."
                        } else {
                            "Drag to move (Shift+drag onto a tile to combine) - corner drag to resize - right-click tile or click ... for size/fader/labels (click tiles to switch while open)."
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if layout_dirty {
                                pill(ui, "Layout *", UNSAVED, 11.0).on_hover_text(&layout_unsaved_tip);
                            }
                            ui.add(
                                egui::Label::new(RichText::new(hint).size(11.5).color(theme::MUTED))
                                    .wrap(),
                            );
                        });
                    });
            }

            ui.add_space(m.gap * 0.75);
            let rest = ui.available_rect_before_wrap();
            let notes = shown_presets(tonex)
                .get(slot as usize)
                .map_or("", |p| p.notes.trim());
            let notes_non_empty = !notes.is_empty();
            let items = resolved_canvas_items(ctx, notes_non_empty, edit_mode);

            if items.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("The Stage canvas is empty - click Edit Layout -> + Add Item or Panels.")
                                .size(15.0)
                                .color(theme::MUTED),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("+ Add Item").clicked() {
                                set_edit_layout_mode(ctx, true);
                                open_add_picker(ctx, None);
                            }
                            if ui.button("Restore Factory Layout").clicked() {
                                layout::restore_factory_layout(ctx);
                            }
                        });
                    });
                });
                return;
            }

            if avail_w < 640.0 {
                show_compact_canvas(ui, ctx, tonex, m, edit_mode, rest, &items, out);
            } else {
                show_open_grid_canvas(ui, ctx, tonex, m, edit_mode, rest, &items, out);
            }
        });

    if layout_picker_open(ctx) {
        picker::show_layout_picker(ctx);
    }
    if add_picker_open(ctx) {
        picker::show_add_item_picker(ctx, tonex);
    }
    if let Some(tile_idx) = tile_options_open(ctx) {
        picker::show_tile_options_window(ctx, tonex, tile_idx);
    }
    if save_layout_modal_open(ctx) {
        picker::show_save_layout_window(ctx);
    }
}

#[derive(Clone)]
enum CanvasDragState {
    Move {
        idx: usize,
        off_col: f32,
        off_row: f32,
        start_snap: LayoutSnapshot,
    },
    Resize {
        idx: usize,
        start_snap: LayoutSnapshot,
    },
}

fn snap_cell_half_floor(v: f32) -> f32 {
    if v.is_finite() {
        (v * 2.0).floor() * 0.5
    } else {
        0.0
    }
}

#[allow(clippy::too_many_arguments)]
fn show_open_grid_canvas(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    tonex: &TonexManager,
    m: StageMetrics,
    edit_mode: bool,
    rest: egui::Rect,
    rendered_items: &[StageCanvasItem],
    out: &mut Vec<Intent>,
) {
    let custom_mode = ui_prefs::stage_canvas(ctx).is_some();
    let max_row = rendered_items
        .iter()
        .map(|it| (it.row + it.rows).ceil().max(0.0) as u8)
        .max()
        .unwrap_or(1);
    let grid_rows = if edit_mode {
        (max_row + 3).clamp(10, STAGE_CANVAS_MAX_ROW + 1)
    } else {
        max_row.max(1)
    };
    let row_h = m.cell_h;
    let gap = m.gap;

    egui::ScrollArea::vertical()
        .id_salt("stage_open_canvas")
        .max_height(rest.height().max(40.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let canvas_w = (ui.available_width() - 2.0).max(200.0);
            let col_w = ((canvas_w - gap * (STAGE_CANVAS_COLS as f32 - 1.0)) / STAGE_CANVAS_COLS as f32)
                .max(16.0);
            let canvas_h = (grid_rows as f32) * row_h + (grid_rows.saturating_sub(1) as f32) * gap;
            let (canvas_rect, _) =
                ui.allocate_exact_size(vec2(canvas_w, canvas_h.max(row_h)), Sense::hover());
            let canvas_resp = ui.interact(canvas_rect, egui::Id::new("stage_canvas_bg"), Sense::click());
            let clip_parent = ui.clip_rect();
            let step_x = col_w + gap;
            let step_y = row_h + gap;
            let tile_rect = |col: f32, row: f32, cols: f32, rows: f32| -> egui::Rect {
                let x = canvas_rect.left() + col * step_x;
                let y = canvas_rect.top() + row * step_y;
                let w = (cols * step_x - gap).max(16.0);
                let h = (rows * step_y - gap).max(16.0);
                egui::Rect::from_min_size(pos2(x, y), vec2(w, h))
            };
            let cell_at = |pos: egui::Pos2| -> (f32, f32) {
                let col = snap_cell_half_floor((pos.x - canvas_rect.left()) / step_x)
                    .clamp(0.0, STAGE_CANVAS_COLS as f32 - ui_prefs::STAGE_CANVAS_MIN_SPAN);
                let row = snap_cell_half_floor((pos.y - canvas_rect.top()) / step_y)
                    .clamp(0.0, STAGE_CANVAS_MAX_ROW as f32);
                (col, row)
            };

            if edit_mode {
                let p = ui.painter();
                let cell_stroke = Stroke::new(1.0_f32, Color32::from_rgb(24, 28, 39));
                let half_stroke = Stroke::new(0.75_f32, Color32::from_rgb(17, 20, 29));
                for r in 0..grid_rows {
                    for c in 0..STAGE_CANVAS_COLS {
                        let cr = egui::Rect::from_min_size(
                            pos2(canvas_rect.left() + c as f32 * step_x, canvas_rect.top() + r as f32 * step_y),
                            vec2(col_w, row_h),
                        );
                        p.rect_stroke(cr, CornerRadius::same(6), cell_stroke, egui::StrokeKind::Inside);
                        let mx = canvas_rect.left() + (c as f32 + 0.5) * step_x - gap * 0.5;
                        let my = canvas_rect.top() + (r as f32 + 0.5) * step_y - gap * 0.5;
                        p.line_segment([pos2(mx, cr.top() + 4.0), pos2(mx, cr.bottom() - 4.0)], half_stroke);
                        p.line_segment([pos2(cr.left() + 4.0, my), pos2(cr.right() - 4.0, my)], half_stroke);
                    }
                }
                canvas_resp.context_menu(|ui| {
                    let pos = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(canvas_rect.min);
                    let (col, row) = cell_at(pos);
                    if ui
                        .button(format!(
                            "+ Add Item at ({}, {})...",
                            fmt_grid_num(col + 1.0),
                            fmt_grid_num(row + 1.0)
                        ))
                        .clicked()
                    {
                        open_add_picker(ctx, Some((col, row)));
                        ui.close_menu();
                    }
                });
                if canvas_resp.double_clicked() {
                    let pos = canvas_resp
                        .interact_pointer_pos()
                        .or_else(|| ctx.input(|i| i.pointer.latest_pos()))
                        .unwrap_or(canvas_rect.min);
                    open_add_picker(ctx, Some(cell_at(pos)));
                }
            }

            let drag_state_id = egui::Id::new("stage_canvas_drag_state");
            let mut drag_state: Option<CanvasDragState> = ctx.data(|d| d.get_temp(drag_state_id)).flatten();
            let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
            let pointer_down = ctx.input(|i| i.pointer.primary_down());
            let shift_held = ctx.input(|i| i.modifiers.shift);
            let combine_target = match (&drag_state, shift_held, pointer_pos) {
                (Some(CanvasDragState::Move { idx: src_idx, .. }), true, Some(pos)) => {
                    rendered_items.iter().enumerate().find_map(|(j, other)| {
                        if j == *src_idx {
                            return None;
                        }
                        tile_rect(other.col, other.row, other.cols, other.rows)
                            .contains(pos)
                            .then_some(j)
                    })
                }
                _ => None,
            };
            let open_opts = tile_options_open(ctx);
            let materialized = custom_mode.then(|| materialize_canvas(ctx));
            let mut remove_idx: Option<usize> = None;

            for (idx, it) in rendered_items.iter().enumerate() {
                let rect = tile_rect(it.col, it.row, it.cols, it.rows);
                let w = rect.width();
                let h = rect.height();
                let Some(ctrl) = StageControlId::decode(&it.id) else {
                    continue;
                };

                if !edit_mode {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        ui.set_clip_rect(rect.intersect(clip_parent));
                        draw_canvas_tile_content(ui, idx, it, w, h, true, false, tonex, m, out);
                    });
                    continue;
                }

                // Edit mode shell: crisp outline, header bar with title + size badge + "..." options + x remove,
                // body click/drag-to-move (Shift+drag onto another tile to combine, right-click for tile options),
                // bottom-right corner drag-to-resize.
                let is_active = matches!(
                    drag_state,
                    Some(CanvasDragState::Move { idx: i, .. } | CanvasDragState::Resize { idx: i, .. }) if i == idx
                );
                let mapped_idx = materialized
                    .as_deref()
                    .and_then(|list| find_nth_or_matching_item(list, rendered_items, idx))
                    .unwrap_or(idx);
                let is_opts_selected = open_opts.is_some_and(|open_i| mapped_idx == open_i);
                let changes_list = materialized.as_deref().unwrap_or(rendered_items);
                let tile_changes = layout_tile_changes(ctx, changes_list, mapped_idx);
                let tile_unsaved = !tile_changes.is_empty();
                let is_combine_dst = combine_target == Some(idx);
                let p = ui.painter();
                p.rect_filled(
                    rect,
                    CornerRadius::same(10),
                    if is_combine_dst {
                        Color32::from_rgb(38, 30, 14)
                    } else if is_active || is_opts_selected {
                        Color32::from_rgb(24, 34, 48)
                    } else {
                        Color32::from_rgb(17, 21, 30)
                    },
                );
                p.rect_stroke(
                    rect,
                    CornerRadius::same(10),
                    Stroke::new(
                        if is_combine_dst || is_opts_selected { 2.0_f32 } else { 1.5_f32 },
                        if is_combine_dst {
                            theme::WARN
                        } else if is_active || is_opts_selected {
                            theme::CYAN
                        } else if tile_unsaved {
                            UNSAVED.gamma_multiply(0.8)
                        } else {
                            Color32::from_rgb(56, 70, 92)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );

                let header_h = 20.0;
                let base_title = control_display_title(ctx, tonex, &ctrl);
                let title = match &it.title {
                    Some(t) if !t.trim().is_empty() => t.clone(),
                    _ if !it.members.is_empty() => format!("{base_title} (+{})", it.members.len()),
                    _ => base_title,
                };
                let title_shown = if tile_unsaved {
                    format!("{title} *")
                } else {
                    title.clone()
                };
                let title_col = if tile_unsaved { UNSAVED } else { theme::CYAN };
                let g = fit_galley(ui, &title_shown, 10.5, title_col, (w - 86.0).max(20.0));
                bold_galley(p, pos2(rect.left() + 8.0, rect.top() + 3.0), &g, title_col);
                p.text(
                    pos2(rect.right() - 46.0, rect.top() + 10.0),
                    egui::Align2::RIGHT_CENTER,
                    format!("{}x{}", fmt_grid_num(it.cols), fmt_grid_num(it.rows)),
                    egui::FontId::monospace(9.5),
                    theme::MUTED,
                );

                // Register body click+drag first so top-right options/close and bottom-right resize sit on top in hit-testing.
                let body_resp = ui.interact(rect, egui::Id::new(("canvas_body", idx)), Sense::click_and_drag());
                let body_resp = if tile_unsaved {
                    body_resp.on_hover_text(openrig_core::rig::unsaved::with_hover(
                        &title,
                        &tile_changes,
                    ))
                } else {
                    body_resp
                };
                body_resp.context_menu(|ui| {
                    show_tile_context_menu(ui, ctx, custom_mode, rendered_items, idx, it, &mut remove_idx);
                });

                let content_r = egui::Rect::from_min_max(
                    pos2(rect.left() + 6.0, rect.top() + header_h),
                    pos2((rect.right() - 6.0).max(rect.left() + 12.0), (rect.bottom() - 6.0).max(rect.top() + header_h + 4.0)),
                );
                if content_r.is_positive() {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(content_r), |ui| {
                        ui.set_clip_rect(content_r.intersect(clip_parent));
                        draw_canvas_tile_content(
                            ui,
                            idx,
                            it,
                            content_r.width(),
                            content_r.height(),
                            false,
                            true,
                            tonex,
                            m,
                            out,
                        );
                    });
                }

                let opts_r = egui::Rect::from_min_size(pos2(rect.right() - 42.0, rect.top() + 2.0), vec2(18.0, 16.0));
                let opts_resp = ui
                    .interact(opts_r, egui::Id::new(("canvas_opts", idx)), Sense::click())
                    .on_hover_text("Tile options (size, fader orientation, labels, fill, combine)");
                let p = ui.painter();
                p.rect_filled(
                    opts_r,
                    CornerRadius::same(4),
                    if is_opts_selected || opts_resp.hovered() {
                        theme::CYAN.gamma_multiply(0.85)
                    } else {
                        Color32::from_rgb(42, 46, 58)
                    },
                );
                p.text(
                    opts_r.center(),
                    egui::Align2::CENTER_CENTER,
                    "...",
                    egui::FontId::monospace(10.0),
                    if is_opts_selected || opts_resp.hovered() {
                        Color32::BLACK
                    } else {
                        Color32::WHITE
                    },
                );
                if opts_resp.clicked() {
                    let target_idx = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
                    set_tile_options_open(ctx, Some(target_idx));
                }

                let close_r = egui::Rect::from_min_size(pos2(rect.right() - 22.0, rect.top() + 2.0), vec2(18.0, 16.0));
                let close_resp = ui.interact(close_r, egui::Id::new(("canvas_rm", idx)), Sense::click())
                    .on_hover_text("Remove item from canvas");
                let p = ui.painter();
                p.rect_filled(
                    close_r,
                    CornerRadius::same(4),
                    if close_resp.hovered() { theme::ERR } else { Color32::from_rgb(42, 46, 58) },
                );
                p.text(
                    close_r.center(),
                    egui::Align2::CENTER_CENTER,
                    "x",
                    egui::FontId::monospace(10.5),
                    Color32::WHITE,
                );
                if close_resp.clicked() {
                    remove_idx = Some(idx);
                }

                if is_combine_dst {
                    let badge_r = egui::Rect::from_center_size(rect.center(), vec2(126.0, 24.0));
                    p.rect_filled(badge_r, CornerRadius::same(6), Color32::from_rgba_unmultiplied(12, 14, 18, 235));
                    p.rect_stroke(badge_r, CornerRadius::same(6), Stroke::new(1.5_f32, theme::WARN), egui::StrokeKind::Inside);
                    p.text(
                        badge_r.center(),
                        egui::Align2::CENTER_CENTER,
                        "Drop to Combine",
                        egui::FontId::proportional(11.5),
                        theme::WARN,
                    );
                }

                let grip_r = egui::Rect::from_min_max(
                    pos2((rect.right() - 18.0).max(rect.left()), (rect.bottom() - 18.0).max(rect.top())),
                    rect.max,
                );
                let grip_resp = ui.interact(grip_r, egui::Id::new(("canvas_grip", idx)), Sense::click_and_drag())
                    .on_hover_text("Drag corner to resize width & height");
                ui.painter().line_segment(
                    [pos2(grip_r.left() + 5.0, grip_r.bottom() - 3.0), pos2(grip_r.right() - 3.0, grip_r.top() + 5.0)],
                    Stroke::new(1.5_f32, theme::CYAN.gamma_multiply(0.8)),
                );
                ui.painter().line_segment(
                    [pos2(grip_r.left() + 10.0, grip_r.bottom() - 3.0), pos2(grip_r.right() - 3.0, grip_r.top() + 10.0)],
                    Stroke::new(1.5_f32, theme::CYAN.gamma_multiply(0.8)),
                );
                if grip_resp.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                }
                let switched_tile = body_resp.double_clicked()
                    || ((body_resp.clicked() || body_resp.drag_started() || grip_resp.drag_started())
                        && tile_options_open(ctx).is_some());
                if switched_tile {
                    let target_idx = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
                    set_tile_options_open(ctx, Some(target_idx));
                }
                if grip_resp.drag_started() {
                    drag_state = Some(CanvasDragState::Resize {
                        idx,
                        start_snap: LayoutSnapshot::capture(ctx),
                    });
                } else if body_resp.drag_started() {
                    let pos = pointer_pos.unwrap_or(rect.center());
                    let cur_col = (pos.x - canvas_rect.left()) / step_x - it.col;
                    let cur_row = (pos.y - canvas_rect.top()) / step_y - it.row;
                    drag_state = Some(CanvasDragState::Move {
                        idx,
                        off_col: cur_col.max(0.0),
                        off_row: cur_row.max(0.0),
                        start_snap: LayoutSnapshot::capture(ctx),
                    });
                }
            }

            if let Some(rm) = remove_idx {
                remove_canvas_tile(ctx, custom_mode, rendered_items, rm);
            }

            if let Some(state) = drag_state {
                let preview: Option<StageCanvasItem> = match (&state, pointer_pos) {
                    (CanvasDragState::Move { idx, off_col, off_row, .. }, Some(pos))
                        if *idx < rendered_items.len() =>
                    {
                        let orig = &rendered_items[*idx];
                        let ptr_col = (pos.x - canvas_rect.left()) / step_x;
                        let ptr_row = (pos.y - canvas_rect.top()) / step_y;
                        let new_col = ui_prefs::snap_stage_half(ptr_col - *off_col)
                            .clamp(0.0, STAGE_CANVAS_COLS as f32 - orig.cols);
                        let new_row = ui_prefs::snap_stage_half(ptr_row - *off_row)
                            .clamp(0.0, STAGE_CANVAS_MAX_ROW as f32);
                        Some(StageCanvasItem {
                            col: new_col,
                            row: new_row,
                            ..orig.clone()
                        })
                    }
                    (CanvasDragState::Resize { idx, .. }, Some(pos)) if *idx < rendered_items.len() => {
                        let orig = &rendered_items[*idx];
                        let left_px = canvas_rect.left() + orig.col * step_x;
                        let top_px = canvas_rect.top() + orig.row * step_y;
                        let max_cols = STAGE_CANVAS_COLS as f32 - orig.col;
                        let new_cols = ui_prefs::snap_stage_half((pos.x - left_px + gap) / step_x)
                            .clamp(ui_prefs::STAGE_CANVAS_MIN_SPAN, max_cols);
                        let new_rows = ui_prefs::snap_stage_half((pos.y - top_px + gap) / step_y)
                            .clamp(ui_prefs::STAGE_CANVAS_MIN_SPAN, STAGE_CANVAS_MAX_ROWS as f32);
                        Some(StageCanvasItem {
                            cols: new_cols,
                            rows: new_rows,
                            ..orig.clone()
                        })
                    }
                    _ => None,
                };

                if combine_target.is_none() {
                    if let Some(pv) = &preview {
                        let gr = tile_rect(pv.col, pv.row, pv.cols, pv.rows);
                        ui.painter().rect_filled(gr, CornerRadius::same(10), theme::CYAN.gamma_multiply(0.18));
                        ui.painter().rect_stroke(gr, CornerRadius::same(10), Stroke::new(2.0_f32, theme::CYAN), egui::StrokeKind::Inside);
                    }
                }

                if pointer_down {
                    ctx.set_cursor_icon(match &state {
                        CanvasDragState::Move { .. } => egui::CursorIcon::Grabbing,
                        CanvasDragState::Resize { .. } => egui::CursorIcon::ResizeNwSe,
                    });
                    ctx.data_mut(|d| d.insert_temp(drag_state_id, Some(state)));
                } else {
                    match (state, combine_target) {
                        (CanvasDragState::Move { idx: src_idx, .. }, Some(dst_idx)) => {
                            let list = materialize_canvas(ctx);
                            if let (Some(mapped_dst), Some(mapped_src)) = (
                                find_nth_or_matching_item(&list, rendered_items, dst_idx),
                                find_nth_or_matching_item(&list, rendered_items, src_idx),
                            ) {
                                combine_tiles(ctx, mapped_dst, mapped_src);
                            }
                        }
                        (CanvasDragState::Move { idx, start_snap, .. }, None) => {
                            if let Some(pv) = preview {
                                let mut list = if custom_mode {
                                    materialize_canvas(ctx)
                                } else {
                                    rendered_items.to_vec()
                                };
                                if let Some(pos) = find_nth_or_matching_item(&list, rendered_items, idx) {
                                    if list[pos] != pv {
                                        list[pos] = pv;
                                        push_layout_undo_snapshot(ctx, "Move tile", start_snap);
                                        ui_prefs::set_stage_canvas(ctx, Some(list));
                                    }
                                }
                            }
                        }
                        (CanvasDragState::Resize { idx, start_snap }, None) => {
                            if let Some(pv) = preview {
                                let mut list = if custom_mode {
                                    materialize_canvas(ctx)
                                } else {
                                    rendered_items.to_vec()
                                };
                                if let Some(pos) = find_nth_or_matching_item(&list, rendered_items, idx) {
                                    if list[pos] != pv {
                                        list[pos] = pv;
                                        push_layout_undo_snapshot(ctx, "Resize tile", start_snap);
                                        ui_prefs::set_stage_canvas(ctx, Some(list));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    ctx.data_mut(|d| d.remove::<Option<CanvasDragState>>(drag_state_id));
                }
            }
        });
}

fn ensure_mapped_tile_index(
    ctx: &egui::Context,
    custom_mode: bool,
    rendered_items: &[StageCanvasItem],
    rendered_idx: usize,
) -> usize {
    if !custom_mode && ui_prefs::stage_canvas(ctx).is_none() {
        ui_prefs::set_stage_canvas(ctx, Some(rendered_items.to_vec()));
        return rendered_idx;
    }
    find_nth_or_matching_item(&materialize_canvas(ctx), rendered_items, rendered_idx).unwrap_or(rendered_idx)
}

fn mutate_canvas_tile(
    ctx: &egui::Context,
    custom_mode: bool,
    rendered_items: &[StageCanvasItem],
    rendered_idx: usize,
    edit: impl FnOnce(&mut StageCanvasItem),
) {
    let prev = LayoutSnapshot::capture(ctx);
    if !custom_mode && ui_prefs::stage_canvas(ctx).is_none() {
        ui_prefs::set_stage_canvas(ctx, Some(rendered_items.to_vec()));
    }
    let mut list = materialize_canvas(ctx);
    if let Some(pos) = find_nth_or_matching_item(&list, rendered_items, rendered_idx) {
        let before = list[pos].clone();
        edit(&mut list[pos]);
        if list[pos] != before {
            push_layout_undo_snapshot(ctx, "Edit tile", prev);
            ui_prefs::set_stage_canvas(ctx, Some(list));
        }
    }
}

fn remove_canvas_tile(
    ctx: &egui::Context,
    custom_mode: bool,
    rendered_items: &[StageCanvasItem],
    rm: usize,
) {
    let prev = LayoutSnapshot::capture(ctx);
    let mut list = if custom_mode {
        materialize_canvas(ctx)
    } else {
        rendered_items.to_vec()
    };
    if let Some(removed_id) = (rm < rendered_items.len()).then(|| rendered_items[rm].id.clone()) {
        if let Some(pos) = find_nth_or_matching_item(&list, rendered_items, rm) {
            push_layout_undo_snapshot(ctx, "Remove tile", prev);
            list.remove(pos);
            if let Some(StageControlId::Widget(panel)) = StageControlId::decode(&removed_id) {
                if !list.iter().any(|x| x.id == removed_id) {
                    panel.set_visible(ctx, false);
                }
            }
            if let Some(open_i) = tile_options_open(ctx) {
                if open_i == pos {
                    set_tile_options_open(ctx, None);
                } else if pos < open_i {
                    set_tile_options_open(ctx, Some(open_i - 1));
                }
            }
            ui_prefs::set_stage_canvas(ctx, Some(list));
        }
    }
}

fn show_tile_context_menu(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    custom_mode: bool,
    rendered_items: &[StageCanvasItem],
    idx: usize,
    item: &StageCanvasItem,
    remove_idx: &mut Option<usize>,
) {
    if ui.button("Tile Options...").clicked() {
        let target = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
        set_tile_options_open(ctx, Some(target));
        ui.close_menu();
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Size:");
        let cur = item.content_scale;
        if ui
            .add_enabled(cur > STAGE_CONTENT_SCALE_MIN + 0.01, egui::Button::new(" - "))
            .clicked()
        {
            let next = (((cur - 0.1) * 10.0).round() / 10.0)
                .clamp(STAGE_CONTENT_SCALE_MIN, STAGE_CONTENT_SCALE_MAX);
            mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.content_scale = next);
        }
        ui.monospace(format!("{}%", (cur * 100.0).round() as u32));
        if ui
            .add_enabled(cur < STAGE_CONTENT_SCALE_MAX - 0.01, egui::Button::new(" + "))
            .clicked()
        {
            let next = (((cur + 0.1) * 10.0).round() / 10.0)
                .clamp(STAGE_CONTENT_SCALE_MIN, STAGE_CONTENT_SCALE_MAX);
            mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.content_scale = next);
        }
        if (cur - 1.0).abs() > 0.01 && ui.button("Reset").clicked() {
            mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.content_scale = 1.0);
        }
    });
    ui.menu_button(
        format!(
            "Fader: {}",
            match item.slider_style {
                StageSliderStyle::Auto => "Auto",
                StageSliderStyle::Horizontal => "Horizontal",
                StageSliderStyle::Vertical => "Vertical",
            }
        ),
        |ui| {
            for (style, lbl) in [
                (StageSliderStyle::Auto, "Auto"),
                (StageSliderStyle::Horizontal, "Horizontal"),
                (StageSliderStyle::Vertical, "Vertical"),
            ] {
                if ui.selectable_label(item.slider_style == style, lbl).clicked() {
                    mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| {
                        t.slider_style = style;
                    });
                    ui.close_menu();
                }
            }
        },
    );
    let mut fill = item.fill_tile;
    if ui.checkbox(&mut fill, "Resize content to fill tile").changed() {
        mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.fill_tile = fill);
    }
    let mut show_label = item.show_label;
    if ui.checkbox(&mut show_label, "Show labels").changed() {
        mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.show_label = show_label);
    }
    let mut show_value = item.show_value;
    if ui.checkbox(&mut show_value, "Show values").changed() {
        mutate_canvas_tile(ctx, custom_mode, rendered_items, idx, |t| t.show_value = show_value);
    }
    ui.separator();
    if ui.button("+ Add Parameter Into Tile...").clicked() {
        let target = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
        open_add_picker_into_tile(ctx, target);
        ui.close_menu();
    }
    if !item.members.is_empty() && ui.button("Split All").clicked() {
        let target = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
        split_all_tile_members(ctx, target);
        ui.close_menu();
    }
    if ui.button("Remove Tile").clicked() {
        *remove_idx = Some(idx);
        ui.close_menu();
    }
}

fn find_nth_or_matching_item(
    full: &[StageCanvasItem],
    rendered: &[StageCanvasItem],
    rendered_idx: usize,
) -> Option<usize> {
    if rendered.len() == full.len() {
        return Some(rendered_idx);
    }
    let target = rendered.get(rendered_idx)?;
    full.iter()
        .position(|x| x.id == target.id && x.col == target.col && x.row == target.row)
}

#[allow(clippy::too_many_arguments)]
fn show_compact_canvas(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    tonex: &TonexManager,
    m: StageMetrics,
    edit_mode: bool,
    rest: egui::Rect,
    rendered_items: &[StageCanvasItem],
    out: &mut Vec<Intent>,
) {
    let custom_mode = ui_prefs::stage_canvas(ctx).is_some();
    let mut order_indices: Vec<usize> = (0..rendered_items.len()).collect();
    order_indices.sort_by(|&a, &b| {
        rendered_items[a]
            .row
            .total_cmp(&rendered_items[b].row)
            .then_with(|| rendered_items[a].col.total_cmp(&rendered_items[b].col))
            .then_with(|| a.cmp(&b))
    });

    let mut swap_pair: Option<(usize, usize)> = None;
    let mut size_delta: Option<(usize, i8)> = None;
    let mut remove_idx: Option<usize> = None;

    egui::ScrollArea::vertical()
        .id_salt("stage_compact_canvas")
        .max_height(rest.height().max(40.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = (ui.available_width() - 2.0).max(80.0);
            ui.set_width(avail_w);
            let mut row_items: Vec<Vec<usize>> = Vec::new();
            let mut cur_row: Vec<usize> = Vec::new();
            let mut cur_cols = 0.0_f32;
            for &i in &order_indices {
                let cols = rendered_items[i].cols.clamp(3.0, STAGE_CANVAS_COLS as f32);
                if !cur_row.is_empty() && cur_cols + cols > STAGE_CANVAS_COLS as f32 + 1e-3 {
                    row_items.push(cur_row);
                    cur_row = Vec::new();
                    cur_cols = 0.0;
                }
                cur_row.push(i);
                cur_cols += cols;
            }
            if !cur_row.is_empty() {
                row_items.push(cur_row);
            }

            let gap = m.gap.min(8.0);
            for (r_i, group) in row_items.iter().enumerate() {
                let sum_cols: f32 = group
                    .iter()
                    .map(|&i| rendered_items[i].cols.clamp(3.0, STAGE_CANVAS_COLS as f32))
                    .sum::<f32>()
                    .max(1.0);
                let usable_w = (avail_w - gap * (group.len().saturating_sub(1) as f32)).max(60.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (pos_in_group, &idx) in group.iter().enumerate() {
                        let it = &rendered_items[idx];
                        let Some(_ctrl) = StageControlId::decode(&it.id) else {
                            continue;
                        };
                        let w = if group.len() == 1 {
                            avail_w
                        } else {
                            ((usable_w * (it.cols.clamp(3.0, STAGE_CANVAS_COLS as f32) / sum_cols)).floor())
                                .max(68.0)
                        };
                        let h = (it.rows * m.cell_h + (it.rows - 1.0).max(0.0) * gap).max(44.0);
                        ui.allocate_ui_with_layout(
                            vec2(w, 0.0),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                ui.set_width(w);
                                if edit_mode {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        let flat_pos = order_indices.iter().position(|&k| k == idx).unwrap_or(0);
                                        if flat_pos > 0 && ui.small_button("<").clicked() {
                                            swap_pair = Some((idx, order_indices[flat_pos - 1]));
                                        }
                                        if flat_pos + 1 < order_indices.len() && ui.small_button(">").clicked() {
                                            swap_pair = Some((idx, order_indices[flat_pos + 1]));
                                        }
                                        if ui.small_button("-").on_hover_text("Narrower").clicked() {
                                            size_delta = Some((idx, -1));
                                        }
                                        if ui.small_button("+").on_hover_text("Wider").clicked() {
                                            size_delta = Some((idx, 1));
                                        }
                                        if ui.small_button("...").on_hover_text("Tile options").clicked() {
                                            let target = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
                                            set_tile_options_open(ctx, Some(target));
                                        }
                                        if ui.small_button("x").on_hover_text("Remove").clicked() {
                                            remove_idx = Some(idx);
                                        }
                                        let changes_list = ui_prefs::stage_canvas(ctx);
                                        let mapped_i = changes_list
                                            .as_deref()
                                            .and_then(|l| find_nth_or_matching_item(l, rendered_items, idx))
                                            .unwrap_or(idx);
                                        let t_changes = layout_tile_changes(
                                            ctx,
                                            changes_list.as_deref().unwrap_or(rendered_items),
                                            mapped_i,
                                        );
                                        if !t_changes.is_empty() {
                                            ui.label(RichText::new("*").size(12.0).strong().color(UNSAVED))
                                                .on_hover_text(openrig_core::rig::unsaved::with_hover(
                                                    "Unsaved tile",
                                                    &t_changes,
                                                ));
                                        }
                                        let _ = pos_in_group;
                                    });
                                }
                                let content_resp = ui.scope(|ui| {
                                    draw_canvas_tile_content(
                                        ui,
                                        idx,
                                        it,
                                        w,
                                        h,
                                        !edit_mode,
                                        edit_mode,
                                        tonex,
                                        m,
                                        out,
                                    );
                                }).response;
                                if edit_mode {
                                    let hit = ui.interact(
                                        content_resp.rect,
                                        egui::Id::new(("compact_tile_hit", idx)),
                                        Sense::click(),
                                    );
                                    hit.context_menu(|ui| {
                                        show_tile_context_menu(
                                            ui,
                                            ctx,
                                            custom_mode,
                                            rendered_items,
                                            idx,
                                            it,
                                            &mut remove_idx,
                                        );
                                    });
                                    if hit.double_clicked() || (hit.clicked() && tile_options_open(ctx).is_some()) {
                                        let target = ensure_mapped_tile_index(ctx, custom_mode, rendered_items, idx);
                                        set_tile_options_open(ctx, Some(target));
                                    }
                                }
                            },
                        );
                    }
                });
                if r_i + 1 < row_items.len() {
                    ui.add_space(gap);
                }
            }
        });

    if let Some((a, b)) = swap_pair {
        let prev = LayoutSnapshot::capture(ctx);
        let mut list = if ui_prefs::stage_canvas(ctx).is_some() {
            materialize_canvas(ctx)
        } else {
            rendered_items.to_vec()
        };
        if let (Some(pa), Some(pb)) = (
            find_nth_or_matching_item(&list, rendered_items, a),
            find_nth_or_matching_item(&list, rendered_items, b),
        ) {
            push_layout_undo_snapshot(ctx, "Reorder tile", prev);
            let (ca, ra) = (list[pa].col, list[pa].row);
            list[pa].col = list[pb].col;
            list[pa].row = list[pb].row;
            list[pb].col = ca;
            list[pb].row = ra;
            list.swap(pa, pb);
            ui_prefs::set_stage_canvas(ctx, Some(list));
        }
    }
    if let Some((idx, delta)) = size_delta {
        let prev = LayoutSnapshot::capture(ctx);
        let mut list = if ui_prefs::stage_canvas(ctx).is_some() {
            materialize_canvas(ctx)
        } else {
            rendered_items.to_vec()
        };
        if let Some(p) = find_nth_or_matching_item(&list, rendered_items, idx) {
            let before = list[p].clone();
            list[p].cols = ui_prefs::snap_stage_half(list[p].cols + f32::from(delta) * 0.5)
                .clamp(3.0, STAGE_CANVAS_COLS as f32);
            list[p].col = list[p].col.min(STAGE_CANVAS_COLS as f32 - list[p].cols);
            if list[p] != before {
                push_layout_undo_snapshot(ctx, "Resize tile", prev);
                ui_prefs::set_stage_canvas(ctx, Some(list));
            }
        }
    }
    if let Some(rm) = remove_idx {
        remove_canvas_tile(ctx, custom_mode, rendered_items, rm);
    }
}

#[cfg(test)]
mod tests {
    use super::layout::{restore_builtin_layouts, BuiltInStageLayout};
    use super::*;
    use openrig_core::ui_prefs::{self, StageCanvasItem, UiPrefs};

    fn mgr() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        for p in m.presets_mut().iter_mut() {
            p.name.clear();
        }
        m.stomp_mode = 1;
        m
    }

    fn seed_mixer_preset(ctx: &egui::Context) {
        ui_prefs::save_stage_layout_preset(ctx, "Mixer Faders".into(), Vec::new());
        ui_prefs::set_stage_active_layout(ctx, None);
        ui_prefs::set_stage_canvas(ctx, None);
    }

    #[test]
    fn sole_default_is_mixer_canvas() {
        let ctx = egui::Context::default();
        assert_eq!(available_layouts(&ctx), ["Default"]);
        let items = materialize_canvas(&ctx);
        assert_eq!(layout::saved_layout_items(&ctx, "Default"), items);
        let expected = [
            ("widget:preset", 0.0, 0.0, 7.0, 1.0),
            ("widget:tone", 0.0, 1.0, 5.0, 1.0),
            ("act:tap", 9.0, 0.0, 3.0, 2.0),
            ("widget:notes", 0.0, 3.0, 2.0, 5.0),
            ("cc:bass", 3.0, 3.0, 1.0, 5.0),
            ("cc:mid", 4.0, 3.0, 1.0, 5.0),
            ("cc:treble", 5.0, 3.0, 1.0, 5.0),
            ("cc:gain", 7.0, 3.0, 2.0, 5.0),
            ("cc:vol", 10.0, 3.0, 2.0, 5.0),
            ("widget:tuner", 0.0, 9.0, 12.0, 1.0),
            ("widget:fx", 0.0, 11.0, 12.0, 6.0),
            ("widget:footswitch", 0.0, 17.0, 12.0, 2.0),
        ];
        assert_eq!(items.len(), expected.len());
        for (it, tile) in items.iter().zip(expected) {
            assert_eq!((it.id.as_str(), it.col, it.row, it.cols, it.rows), tile);
        }
        assert_eq!(items[3].content_scale, 0.6);
        assert!(items[4..9].iter().all(|it| it.slider_style == StageSliderStyle::Vertical));
        StagePanel::SignalFlow.set_visible(&ctx, true);
        let flow = materialize_canvas(&ctx).pop().unwrap();
        assert_eq!(flow.id, "widget:signal_flow");
        assert!(items.iter().all(|it| !layout::items_overlap(it, &flow)));
    }

    #[test]
    fn rename_preserves_saved_items_and_unsaved_draft() {
        let ctx = egui::Context::default();
        let base = materialize_canvas(&ctx);
        layout::rename_layout(&ctx, "Default", " Studio ").unwrap();
        assert_eq!(available_layouts(&ctx), ["Studio"]);
        assert_eq!(ui_prefs::stage_layout_presets(&ctx)["Studio"], base);
        layout::add_item_to_canvas(&ctx, "mon:clock".into(), (3, 2), None);
        let edited = materialize_canvas(&ctx);
        create_new_blank_layout(&ctx, Some("Mixer Faders"));
        for bad in ["", "  ", " Studio ", "Mixer Faders"] {
            assert!(layout::rename_layout(&ctx, "Studio", bad).is_err());
        }
        layout::rename_layout(&ctx, "Studio", "Live").unwrap();
        assert!(layout_is_unsaved(&ctx, "Live"));
        assert!(!layout_is_unsaved(&ctx, "Studio"));
        apply_layout_preset(&ctx, "Live");
        layout::rename_layout(&ctx, "Live", "Tour").unwrap();
        assert_eq!(active_layout_label(&ctx), "Tour");
        assert_eq!(materialize_canvas(&ctx), edited);
        assert!(is_layout_dirty(&ctx));
        assert_eq!(ui_prefs::stage_layout_presets(&ctx)["Tour"], base);
        assert!(!ui_prefs::stage_layout_presets(&ctx).contains_key("Live"));
    }

    #[test]
    fn picker_focus_and_inline_rename_keys() {
        let ctx = egui::Context::default();
        let m = mgr();
        let render = |events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            show(ctx, &m, &mut Vec::new());
        });
        let key = |key| egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default(),
        };
        set_edit_layout_mode(&ctx, true);
        for into in [false, true] {
            if into {
                open_add_picker_into_tile(&ctx, 0);
            } else {
                open_add_picker(&ctx, None);
            }
            render(vec![]);
            render(vec![]);
            assert!(ctx.memory(|m| m.has_focus(egui::Id::new("stage_add_picker_search"))));
            close_add_picker(&ctx);
            render(vec![]);
        }
        layout::open_rename_layout_modal(&ctx, "Default");
        render(vec![]);
        render(vec![]);
        assert!(ctx.memory(|m| m.has_focus(layout::rename_id().with("text"))));
        render(vec![key(egui::Key::Escape)]);
        assert!(save_layout_modal_open(&ctx));
        assert!(!layout::cancel_rename(&ctx));
        layout::open_rename_layout_modal(&ctx, "Default");
        render(vec![]);
        render(vec![key(egui::Key::End), egui::Event::Text(" Live".into())]);
        render(vec![key(egui::Key::Enter)]);
        assert_eq!(active_layout_label(&ctx), "Default Live");
    }

    #[test]
    fn narrow_stage_status_is_flush_right_and_aligned() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.demo_connected = true;
        m.temp_c = Some(42);
        let size = vec2(540.0, 480.0);
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        }, |ctx| show(ctx, &m, &mut Vec::new()));
        let find = |label: &str| frame.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some((t.galley.rect.translate(t.pos.to_vec2()), t.galley.job.sections[0].format.font_id.size))
            }
            _ => None,
        }).unwrap_or_else(|| panic!("missing {label}"));
        let (clock, font) = find(&openrig_core::status_widgets::local_clock_hhmm());
        let (temp, temp_font) = find("42°C");
        assert_eq!(font, temp_font);
        assert!(temp.right() < clock.left());
        assert!((clock.right() - 530.0).abs() <= 1.0, "{clock:?}");
        assert!((clock.center().y - temp.center().y).abs() <= 1.0);
        for s in frame.shapes {
            let r = s.shape.visual_bounding_rect();
            assert!(!r.is_positive() || (r.left() >= 0.0 && r.right() <= size.x), "{r:?}");
        }
    }

    #[test]
    fn monitors_are_searchable_render_and_toggle_units() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.demo_connected = true;
        m.temp_c = Some(42);
        m.cpu_pct = 89;
        let catalog = controls::build_catalog(&ctx, &m);
        for (encoded, tag, title) in [
            ("mon:tempo", "subdivision", "TEMPO"),
            ("mon:clock", "battery", "CLOCK"),
            ("mon:cpu", "dsp", "CPU"),
            ("mon:temp", "mcu", "CPU TEMP"),
        ] {
            let id = StageControlId::decode(encoded).unwrap();
            assert_eq!(id.encode(), encoded);
            assert!(catalog.iter().any(|e| e.id == id && e.keywords.contains(tag)));
            let render = |events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let metrics = StageMetrics::from_ctx(ctx, openrig_core::layout::get(ctx));
                    controls::draw_single_control(ui, 0, &id, 200.0, 100.0, true,
                        Default::default(), &m, metrics, &mut Vec::new());
                });
            });
            let frame = render(vec![]);
            assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.text() == title)));
            if encoded == "mon:temp" {
                assert!(!ui_prefs::temp_unit_fahrenheit(&ctx));
                let pos = pos2(90.0, 60.0);
                for pressed in [true, false] {
                    render(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                    }]);
                }
                assert!(ui_prefs::temp_unit_fahrenheit(&ctx));
            }
        }
    }

    #[test]
    fn stage_meters_toggle_on_fx_and_signal_flow() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        let block = pod_midi::tonex::FX_DELAY;
        m.demo_connected = true;
        m.fx[block].enabled = true;
        m.set_test_block_peak(block, 1.0);
        assert!(ui_prefs::stage_block_meters(&ctx));
        for id in [StageControlId::FxToggle(block), StageControlId::Widget(StagePanel::SignalFlow)] {
            let count = |enabled| {
                ui_prefs::set_stage_block_meters(&ctx, enabled);
                let frame = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let metrics = StageMetrics::from_ctx(ctx, openrig_core::layout::get(ctx));
                        controls::draw_canvas_item_content(ui, 0, &id, 1280.0, 120.0, true,
                            false, Default::default(), &m, metrics, &mut Vec::new());
                    });
                });
                frame.shapes.iter().filter(|s| matches!(&s.shape,
                    egui::Shape::Rect(r) if r.fill == theme::ERR)).count()
            };
            let off = count(false);
            assert!(count(true) > off, "{id:?}");
            assert_eq!(count(false), off);
        }
    }

    #[test]
    fn tempo_wheel_nudges_in_play_mode_only() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.bpm = 120.0;
        let id = StageControlId::decode("mon:tempo").unwrap();
        let render = |edit, events| {
            let mut out = Vec::new();
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let metrics = StageMetrics::from_ctx(ctx, openrig_core::layout::get(ctx));
                    controls::draw_canvas_item_content(ui, 0, &id, 200.0, 120.0, true,
                        edit, Default::default(), &m, metrics, &mut out);
                });
            });
            out
        };
        render(false, vec![]);
        let wheel = || vec![egui::Event::PointerMoved(pos2(90.0, 55.0)), egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, 1.0), modifiers: Default::default(),
        }];
        assert!(matches!(render(false, wheel()).as_slice(), [Intent::Tonex(TonexIntent::SetBpm(121.0))]));
        assert!(render(true, wheel()).is_empty());
        render(false, vec![]);
        let click = |x, y| {
            let pos = pos2(x, y);
            let pointer = |pressed| vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
            }];
            render(false, pointer(true));
            render(false, pointer(false))
        };
        assert!(matches!(click(41.0, 110.0).as_slice(), [Intent::Tonex(TonexIntent::SetBpm(119.0))]));
        assert!(matches!(click(108.0, 110.0).as_slice(), [Intent::Tonex(TonexIntent::TapTempo)]));
        assert!(matches!(click(175.0, 110.0).as_slice(), [Intent::Tonex(TonexIntent::SetBpm(121.0))]));
        click(100.0, 55.0);
        assert!(inline_readout_editing(&ctx));
    }

    #[test]
    fn dismiss_top_layer_closes_one_layer_at_a_time() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        open_add_picker(&ctx, None);
        assert!(dismiss_top_layer(&ctx));
        assert!(!add_picker_open(&ctx));
        set_tile_options_open(&ctx, Some(1));
        assert_eq!(tile_options_open(&ctx), Some(1));
        assert!(dismiss_top_layer(&ctx));
        assert_eq!(tile_options_open(&ctx), None);
        open_save_layout_modal(&ctx);
        assert!(save_layout_modal_open(&ctx));
        assert!(dismiss_top_layer(&ctx));
        assert!(!save_layout_modal_open(&ctx));
        ctx.data_mut(|d| d.insert_temp(layout_picker_id(), true));
        assert!(layout_picker_open(&ctx));
        assert!(dismiss_top_layer(&ctx));
        assert!(!layout_picker_open(&ctx));
        assert!(edit_layout_mode(&ctx));
        assert!(dismiss_top_layer(&ctx));
        assert!(!edit_layout_mode(&ctx));
        assert!(!dismiss_top_layer(&ctx));
    }

    #[test]
    fn edit_windows_replace_each_other_and_close_on_done() {
        let ctx = egui::Context::default();
        for window in 0..3 {
            set_edit_layout_mode(&ctx, true);
            open_save_layout_modal(&ctx);
            open_add_picker_into_tile(&ctx, 0);
            assert!(!save_layout_modal_open(&ctx));
            if window >= 1 {
                set_tile_options_open(&ctx, Some(0));
                assert!(!add_picker_open(&ctx));
            }
            if window == 2 {
                open_save_layout_modal(&ctx);
                assert_eq!(tile_options_open(&ctx), None);
            }
            assert!(any_text_modal_open(&ctx));
            set_edit_layout_mode(&ctx, false);
            assert!(!any_text_modal_open(&ctx));
        }
    }

    #[test]
    fn deleting_another_layout_preserves_implicit_default_edits_and_history() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        seed_mixer_preset(&ctx);
        let initial = LayoutSnapshot::capture(&ctx);
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        let edited = LayoutSnapshot::capture(&ctx);
        set_tile_options_open(&ctx, Some(0));
        assert_eq!(ui_prefs::stage_active_layout(&ctx), None);
        delete_layout(&ctx, "Mixer Faders");
        assert!(is_layout_dirty(&ctx));
        assert!(edited == LayoutSnapshot::capture(&ctx));
        assert_eq!(tile_options_open(&ctx), Some(0));
        assert!(undo_layout_edit(&ctx));
        assert!(initial == LayoutSnapshot::capture(&ctx));
        assert!(redo_layout_edit(&ctx));
        assert!(edited == LayoutSnapshot::capture(&ctx));
    }

    #[test]
    fn factory_restore_keeps_layout_history() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        StagePanel::Tuner.set_visible(&ctx, false);
        ui_prefs::set_stage_panel_order(&ctx, vec![STAGE_PANEL_FX.into()]);
        let edited = LayoutSnapshot::capture(&ctx);
        layout::restore_factory_layout(&ctx);
        assert_eq!(layout_undo_label(&ctx).as_deref(), Some("Restore Factory Layout"));
        assert!(undo_layout_edit(&ctx));
        assert!(edited == LayoutSnapshot::capture(&ctx));
        assert!(undo_layout_edit(&ctx));
    }

    #[test]
    fn play_mode_surrenders_tab_focused_button() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(ui.button("Tuner").has_focus());
            });
        });
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(ctx.wants_keyboard_input());
            surrender_non_text_focus(ctx);
            assert!(!ctx.wants_keyboard_input());
        });
    }

    #[test]
    fn text_windows_preserve_keyboard_focus_and_layout_history() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        assert!(!any_text_modal_open(&ctx));
        open_add_picker(&ctx, None);
        assert!(any_text_modal_open(&ctx));
        close_add_picker(&ctx);
        set_tile_options_open(&ctx, Some(0));
        assert!(any_text_modal_open(&ctx));
        set_tile_options_open(&ctx, None);
        open_save_layout_modal(&ctx);
        assert!(any_text_modal_open(&ctx));
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        let before = materialize_canvas(&ctx);
        let m = mgr();
        let id = egui::Id::new("stage_save_layout_name");
        // Let the window finish its initial, non-interactive sizing pass.
        let _ = ctx.run(Default::default(), |ctx| show(ctx, &m, &mut Vec::new()));
        let _ = ctx.run(Default::default(), |ctx| {
            show(ctx, &m, &mut Vec::new());
            ctx.memory_mut(|mem| mem.request_focus(id));
        });
        let raw = egui::RawInput {
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key: egui::Key::Z, physical_key: None, pressed: true, repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            assert!(ctx.wants_keyboard_input());
            show(ctx, &m, &mut Vec::new());
            assert!(ctx.memory(|mem| mem.has_focus(id)));
        });
        assert!(materialize_canvas(&ctx) == before);
        assert!(undo_layout_edit(&ctx));
    }

    #[test]
    fn reselecting_active_layout_keeps_work_and_switching_isolates_history() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        let edited = LayoutSnapshot::capture(&ctx);
        apply_layout_preset(&ctx, "Default");
        assert!(edited == LayoutSnapshot::capture(&ctx));
        assert!(can_reset_edit_session(&ctx));
        assert!(undo_layout_edit(&ctx));
        seed_mixer_preset(&ctx);
        apply_layout_preset(&ctx, "Mixer Faders");
        assert!(!redo_layout_edit(&ctx));
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        assert!(layout_undo_label(&ctx).is_some());
        apply_layout_preset(&ctx, "Default");
        assert!(!undo_layout_edit(&ctx));
        assert!(!can_reset_edit_session(&ctx));
        assert_eq!(active_layout_label(&ctx), "Default");
    }

    #[test]
    fn previous_and_next_skip_empty_slots_and_wrap_around() {
        let mut m = mgr();
        m.presets_mut()[2].name = "Verse".into();
        m.presets_mut()[9].name = "Solo".into();
        m.presets_mut()[14].name = "Outro".into();
        m.active_slot = 14;
        assert_eq!(neighbour_slot(&m, true), Some(2));
        assert_eq!(neighbour_slot(&m, false), Some(9));
        m.active_slot = 2;
        assert_eq!(neighbour_slot(&m, false), Some(14));
        assert_eq!(neighbour_slot(&m, true), Some(9));
    }

    #[test]
    fn in_cycle_mode_previous_and_next_follow_the_footswitch_cycle() {
        let mut m = mgr();
        for s in [0, 1, 2, 4, 7] {
            m.presets_mut()[s].name = format!("P{s}");
        }
        m.stomp_mode = 2;
        m.ext_count = 4;
        m.ext_slots[..4].copy_from_slice(&[0, 1, 2, 4]);
        m.active_slot = 2;
        assert_eq!(neighbour_slot(&m, true), Some(4));
        m.active_slot = 4;
        assert_eq!(neighbour_slot(&m, true), Some(0));
        m.active_slot = 0;
        assert_eq!(neighbour_slot(&m, false), Some(4));
        m.active_slot = 7;
        assert_eq!(
            (neighbour_slot(&m, true), neighbour_slot(&m, false)),
            (Some(0), Some(4))
        );
    }

    #[test]
    fn in_a_b_mode_both_ways_go_to_the_other_preset() {
        let mut m = mgr();
        for s in [3, 6, 9] {
            m.presets_mut()[s].name = format!("P{s}");
        }
        m.stomp_mode = 0;
        m.ab_slot_a = 3;
        m.ab_slot_b = 9;
        m.active_slot = 3;
        assert_eq!(
            (neighbour_slot(&m, true), neighbour_slot(&m, false)),
            (Some(9), Some(9))
        );
        m.active_slot = 9;
        assert!(matches!(
            tap_intent(&m),
            Some(Intent::Tonex(TonexIntent::SelectSlot(3)))
        ));
    }

    #[test]
    fn stomp_tap_bypasses_and_looper_tap_taps_the_selected_loop() {
        let mut m = mgr();
        assert!(matches!(
            tap_intent(&m),
            Some(Intent::Tonex(TonexIntent::ToggleBypass))
        ));
        m.stomp_mode = 3;
        m.looper_sel = 1;
        assert!(matches!(
            tap_intent(&m),
            Some(Intent::ControlAction(TonexAction::LooperTap(1)))
        ));
        assert!(step_intent(&m, true).is_none());
    }

    #[test]
    fn previous_and_next_preset_mappings_step_all_valid_slots_matching_firmware() {
        let mut m = mgr();
        for s in [2, 9, 14] {
            m.presets_mut()[s].name = format!("Song {s}");
        }
        m.active_slot = 14;
        assert_eq!((step_all_presets(&m, true), step_all_presets(&m, false)), (Some(2), Some(9)));
        for mode in [0, 1, 2, 3, 4] {
            m.stomp_mode = mode;
            if matches!(mode, 3 | 4) {
                assert_eq!(neighbour_slot(&m, true), None);
            }
            assert_eq!((step_all_presets(&m, true), step_all_presets(&m, false)), (Some(2), Some(9)));
        }
        m.stomp_mode = 0;
        m.ab_slot_a = 2;
        m.ab_slot_b = 9;
        m.active_slot = 9;
        // A/B Dual footswitch alternates 2 <-> 9, while Previous/Next Preset steps across all valid
        // slots (matching firmware MM_ACT_NEXT_SLOT / MM_ACT_PREV_SLOT standalone behavior).
        assert_eq!(neighbour_slot(&m, true), Some(2));
        assert_eq!(step_all_presets(&m, true), Some(14));
        assert_eq!(step_all_presets(&m, false), Some(2));
    }

    #[test]
    fn in_pedalboard_mode_the_arrows_move_the_focus_along_the_chain() {
        let mut m = mgr();
        m.stomp_mode = 4;
        m.pb_focus = m.chain_order[0];
        let next = m.chain_order[1];
        let last = m.chain_order[m.chain_order.len() - 1];
        assert!(matches!(
            step_intent(&m, true),
            Some(Intent::Tonex(TonexIntent::SetCc { cc: CC_PB_FOCUS, value })) if value == next
        ));
        assert!(matches!(
            step_intent(&m, false),
            Some(Intent::Tonex(TonexIntent::SetCc { cc: CC_PB_FOCUS, value })) if value == last
        ));
        assert!(neighbour_slot(&m, true).is_none());
    }

    #[test]
    fn a_lone_preset_has_no_neighbours() {
        let mut m = mgr();
        m.presets_mut()[5].name = "Only".into();
        m.active_slot = 5;
        assert_eq!(neighbour_slot(&m, true), None);
        assert_eq!(neighbour_slot(&m, false), None);
    }

    #[test]
    fn number_keys_switch_the_effects_in_chain_order() {
        let m = mgr();
        let fx = stage_fx_blocks(&m);
        assert!(!fx.is_empty());
        let first = fx[0];
        match toggle_intent(&m, 1) {
            Some(TonexIntent::SetFxEnable { block, enabled }) => {
                assert_eq!(block, first);
                assert_eq!(enabled, !m.fx[first].enabled);
            }
            _ => panic!("key 1 switches the first chip"),
        }
        assert!(toggle_intent(&m, 0).is_none());
        assert!(toggle_intent(&m, fx.len() + 1).is_none());
    }

    #[test]
    fn stage_view_fits_portrait_landscape_and_hides_empty_notes() {
        for (label, w, h, touch) in [
            ("portrait phone", 360.0_f32, 780.0_f32, true),
            ("landscape phone", 780.0_f32, 360.0_f32, true),
            ("desktop", 1280.0_f32, 800.0_f32, false),
        ] {
            let ctx = egui::Context::default();
            let mut m = mgr();
            m.presets_mut()[0].name = "Classy Thump Clean".into();
            m.presets_mut()[0].notes.clear();
            m.active_slot = 0;
            m.stomp_mode = 0;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))),
                ..Default::default()
            };
            let mut out = Vec::new();
            let full = ctx.run(raw, |ctx| {
                let lay = openrig_core::layout::Layout::classify(vec2(w, h), touch);
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                show(ctx, &m, &mut out);
            });
            for clipped in &full.shapes {
                let r = clipped.shape.visual_bounding_rect();
                if r.is_positive() {
                    assert!(r.left() >= -2.0, "{label}: shape overflows left edge");
                    assert!(r.right() <= w + 2.0, "{label}: shape overflows right edge");
                }
            }
            let has_notes_text = full.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("NOTES"))
            });
            assert!(!has_notes_text, "{label}: empty notes box should be hidden");
        }
    }

    #[test]
    fn notes_panel_toggle_hides_non_empty_notes_and_persists_in_ui_prefs() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.presets_mut()[0].name = "Classy Thump Clean".into();
        m.presets_mut()[0].notes = "Capo 2, bridge pickup".into();
        m.active_slot = 0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let has_notes = |full: &egui::FullOutput| {
            full.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("NOTES") || t.galley.text().contains("Capo 2"))
            })
        };

        let mut out = Vec::new();
        let unfolded = ctx.run(raw.clone(), |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(has_notes(&unfolded));

        ui_prefs::set_panel_folded(&ctx, STAGE_PANEL_NOTES, true);
        assert!(!openrig_core::widgets::panel_visible(&ctx, STAGE_PANEL_NOTES));
        let folded = ctx.run(raw, |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(!has_notes(&folded));
    }

    #[test]
    fn layout_picker_renders_tiles_toggles_ui_prefs_and_closes() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.presets_mut()[0].name = "Classy Thump Clean".into();
        m.active_slot = 0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let mut out = Vec::new();
        let closed = ctx.run(raw.clone(), |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(!layout_picker_open(&ctx));

        let panels_pos = closed
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "Panels" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Panels pill button should render");
        let click_at = |pos: egui::Pos2| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run(click_at(panels_pos), |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(layout_picker_open(&ctx));

        let open_frame = ctx.run(raw.clone(), |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        for expected in [
            "STAGE LAYOUT",
            "Tuner Strip",
            "Signal Flow",
            "Amp & Cab Info",
            "Pedal Quick Knobs",
            "Effect Switches",
            "Notes (N)",
            "Footswitch Bar",
        ] {
            let found = open_frame.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains(expected))
            });
            assert!(found, "layout picker should render '{expected}'");
        }

        assert!(openrig_core::widgets::panel_visible(&ctx, STAGE_PANEL_NOTES));
        let notes_pos = open_frame
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "Notes (N)" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Notes (N) tile should render");
        let _ = ctx.run(click_at(notes_pos), |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(!openrig_core::widgets::panel_visible(&ctx, STAGE_PANEL_NOTES));

        close_layout_picker(&ctx);
        assert!(!layout_picker_open(&ctx));
    }

    #[test]
    fn signal_flow_panel_can_be_enabled_and_moved_to_top_without_overflow() {
        let ctx = egui::Context::default();
        StagePanel::SignalFlow.set_visible(&ctx, true);
        ui_prefs::set_stage_panel_order(
            &ctx,
            vec![
                STAGE_PANEL_SIGNAL_FLOW.into(),
                STAGE_PANEL_TUNER.into(),
                STAGE_PANEL_PRESET.into(),
            ],
        );
        let mut m = mgr();
        m.presets_mut()[0].name = "Lead Rig".into();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 768.0))),
            ..Default::default()
        };
        let mut out = Vec::new();
        let frame = ctx.run(raw, |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1024.0, 768.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        let find_y = |needle: &str| {
            frame.shapes.iter().find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    Some(cs.shape.visual_bounding_rect().top())
                }
                _ => None,
            })
        };
        let flow_y = find_y("SIGNAL FLOW").expect("Signal Flow panel should render");
        let preset_y = find_y("Lead Rig").expect("Preset panel should render");
        assert!(flow_y < preset_y, "Signal Flow placed first must render above Preset");
    }

    #[test]
    fn open_canvas_and_deep_controls_round_trip_and_render() {
        let dir = std::env::temp_dir().join(format!("openrig_stage_canvas_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stage.ui.json");

        let ctx = egui::Context::default();
        let m = mgr();
        let catalog = controls::build_catalog(&ctx, &m);
        let freq_entries: Vec<_> = catalog
            .iter()
            .filter(|e| e.keywords.contains("freq"))
            .collect();
        assert!(!freq_entries.is_empty(), "catalog must include frequency controls");

        let nam_entries = controls::entries_for_block(&ctx, &m, pod_midi::tonex::FX_NAM1);
        assert!(
            nam_entries.iter().any(|e| matches!(e.id, StageControlId::FxParam { block: 3, .. })),
            "NAM block must list its own parameters"
        );
        assert!(
            !nam_entries.iter().any(|e| matches!(
                e.id,
                StageControlId::EqBandParam { .. } | StageControlId::EqCutParam { .. }
            )),
            "NAM block must not include EQ parameters"
        );

        let eq_entries = controls::entries_for_block(&ctx, &m, pod_midi::tonex::FX_EQ);
        assert!(
            eq_entries.iter().any(|e| matches!(
                e.id,
                StageControlId::EqBandParam {
                    block: 5,
                    kind: controls::EqBandParamKind::Freq,
                    ..
                }
            )),
            "EQ block must list its band frequency parameters"
        );
        assert!(
            eq_entries
                .iter()
                .any(|e| matches!(e.id, StageControlId::EqCutParam { block: 5, .. })),
            "EQ block must list its Low/High cut filters"
        );
        for e in &catalog {
            let enc = e.id.encode();
            assert_eq!(StageControlId::decode(&enc), Some(e.id.clone()), "codec round-trip failed for {enc}");
        }

        ui_prefs::set_stage_canvas(
            &ctx,
            Some(vec![
                StageCanvasItem::new("eqband:5:1:freq", 0.0, 0.0, 4.0, 2.0),
                StageCanvasItem::new("dyneq:5:0:freq", 4.0, 0.0, 4.0, 2.0),
                StageCanvasItem::new("cabmic:0:room", 8.0, 0.0, 4.0, 2.0),
                StageCanvasItem::new("split:xover", 0.0, 2.0, 4.0, 1.0),
                StageCanvasItem::new("tone:dly_lo", 4.0, 2.0, 4.0, 2.0),
                StageCanvasItem::new("act:tap", 8.0, 2.0, 4.0, 2.0),
            ]),
        );
        ui_prefs::get(&ctx).save(&path);
        let reloaded = UiPrefs::load(&path);
        let items = reloaded.stage_canvas.unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].id, "eqband:5:1:freq");

        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let mut out = Vec::new();
        let full = ctx.run(raw, |ctx| {
            let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
            show(ctx, &m, &mut out);
        });
        assert!(full.shapes.iter().any(|cs| {
            matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("B2 FREQ"))
        }));
        assert!(full.shapes.iter().any(|cs| {
            matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("TAP TEMPO"))
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dragging_deep_eq_and_dyneq_frequency_controls_emits_expected_intents() {
        let ctx = egui::Context::default();
        let m = mgr();
        let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
        let metrics = StageMetrics::from_ctx(&ctx, lay);

        let eq_ctrl = StageControlId::EqBandParam {
            block: pod_midi::tonex::FX_EQ,
            band: 1,
            kind: controls::EqBandParamKind::Freq,
        };
        let dyn_ctrl = StageControlId::DynEqBandParam {
            block: pod_midi::tonex::FX_EQ,
            band: 0,
            kind: controls::DynEqParamKind::Freq,
        };
        let warm = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
            ..Default::default()
        };
        let click = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
            events: vec![
                egui::Event::PointerMoved(pos2(300.0, 50.0)),
                egui::Event::PointerButton {
                    pos: pos2(300.0, 50.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: pos2(300.0, 50.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        let opts = controls::TileRenderOpts::default();
        let mut out = Vec::new();
        let _ = ctx.run(warm.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &eq_ctrl, 340.0, 100.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        out.clear();
        let _ = ctx.run(click.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &eq_ctrl, 340.0, 100.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        assert!(
            out.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetEqExt { block: 5, .. }))),
            "clicking eqband frequency must emit SetEqExt"
        );

        let _ = ctx.run(warm, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &dyn_ctrl, 340.0, 100.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        out.clear();
        // Keep this independent click outside egui's double-click reset window.
        let click = egui::RawInput { time: Some(1.0), ..click };
        let _ = ctx.run(click, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &dyn_ctrl, 340.0, 100.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        assert!(
            out.iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SetDynEq { block: 5, .. }))),
            "dragging dyneq frequency must emit SetDynEq"
        );
    }

    #[test]
    fn narrow_edit_bar_fits_dirty_preset_and_mismatched_setlist() {
        let ctx = egui::Context::default();
        set_edit_layout_mode(&ctx, true);
        layout::add_item_to_canvas(&ctx, "cc:gain".into(), (3, 2), None);
        let mut m = mgr();
        m.demo_connected = true;
        m.temp_c = Some(42);
        m.tuner_active = true;
        m.bypass = true;
        m.active_setlist = 0;
        let mut live = m.setlists[0].clone();
        live.name = "Arena Tour".into();
        m.setlists.insert(1, live);
        m.pedal_setlist = crate::tonex::PedalSetlist::Known(1);
        m.demo_mark_saved();
        m.fx[pod_midi::tonex::FX_DELAY].enabled = !m.fx[pod_midi::tonex::FX_DELAY].enabled;
        assert!(preset_save_blocker(&m).is_some());
        for width in [360.0, 540.0, 640.0, 780.0, 1024.0, 1280.0] {
            let size = vec2(width, 480.0);
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let frame = ctx.run(raw, |ctx| {
                let lay = openrig_core::layout::Layout::classify(size, width == 360.0);
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                show(ctx, &m, &mut Vec::new());
            });
            for label in ["Save Preset", "Preset *", "Save Layout *", "Layout *", "Push to Pedal",
                          "Pedal plays Arena Tour", "Revert Layout", "42"] {
                assert!(frame.shapes.iter().any(|cs| {
                    matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains(label))
                }), "missing {label} at {width}");
            }
            for cs in &frame.shapes {
                let r = cs.shape.visual_bounding_rect();
                assert!(!r.is_positive() || (r.left() >= -2.0 && r.right() <= width + 2.0),
                    "overflow at {width}: {r:?}");
            }
        }
        m.pedal_setlist = crate::tonex::PedalSetlist::Known(0);
        assert!(preset_save_blocker(&m).is_none());
    }

    #[test]
    fn stage_view_fits_all_sizes_with_picker_closed_and_open() {
        for (label, w, h, touch) in [
            ("narrow desktop windowed", 540.0_f32, 480.0_f32, false),
            ("portrait phone", 360.0_f32, 780.0_f32, true),
            ("landscape phone", 780.0_f32, 360.0_f32, true),
            ("desktop", 1280.0_f32, 800.0_f32, false),
        ] {
            for (picker_open, edit_mode, add_open, tile_opts, save_modal) in [
                (false, false, false, false, false),
                (true, false, false, false, false),
                (false, true, false, false, false),
                (false, true, true, false, false),
                (false, true, false, true, false),
                (false, true, false, false, true),
            ] {
                let ctx = egui::Context::default();
                ctx.data_mut(|d| d.insert_temp(layout_picker_id(), picker_open));
                set_edit_layout_mode(&ctx, edit_mode);
                if add_open {
                    open_add_picker(&ctx, None);
                } else {
                    close_add_picker(&ctx);
                }
                if tile_opts {
                    ui_prefs::set_stage_canvas(&ctx, Some(materialize_canvas(&ctx)));
                    set_tile_options_open(&ctx, Some(0));
                } else {
                    set_tile_options_open(&ctx, None);
                }
                set_save_layout_modal_open(&ctx, save_modal);
                ui_prefs::set_panel_folded(&ctx, STAGE_PANEL_NOTES, true);
                let mut m = mgr();
                m.presets_mut()[0].name = "Classy Thump Clean".into();
                m.active_slot = 0;
                m.stomp_mode = 0;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))),
                    ..Default::default()
                };
                let mut out = Vec::new();
                let mut full = egui::FullOutput::default();
                for _ in 0..2 {
                    full = ctx.run(raw.clone(), |ctx| {
                        let lay = openrig_core::layout::Layout::classify(vec2(w, h), touch);
                        ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                        show(ctx, &m, &mut out);
                    });
                }
                let tag = match (picker_open, edit_mode, add_open, tile_opts, save_modal) {
                    (true, _, _, _, _) => "picker open",
                    (_, true, true, _, _) => "add item open",
                    (_, true, false, true, _) => "tile options open",
                    (_, true, false, false, true) => "save layout open",
                    (_, true, false, false, false) => "edit mode",
                    _ => "play mode",
                };
                let bad_right: Vec<String> = full
                    .shapes
                    .iter()
                    .filter_map(|cs| {
                        let r = cs.shape.visual_bounding_rect();
                        (r.is_positive() && r.right() > w).then(|| format!("right={:.1} {:?}", r.right(), cs.shape))
                    })
                    .collect();
                assert!(
                    bad_right.is_empty(),
                    "{label} ({tag}): shapes overflow right edge (> {w:.1}):\n{}",
                    bad_right.join("\n")
                );
                for clipped in &full.shapes {
                    let r = clipped.shape.visual_bounding_rect();
                    if r.is_positive() {
                        assert!(
                            r.left() >= 0.0,
                            "{label} ({tag}): shape overflows left edge (left={:.1}, rect={r:?})",
                            r.left()
                        );
                        let vis = r.intersect(clipped.clip_rect);
                        if vis.is_positive() {
                            assert!(
                                vis.top() >= -2.0,
                                "{label} ({tag}): clipped shape overflows top edge (top={:.1})",
                                vis.top()
                            );
                            assert!(
                                vis.bottom() <= h + 2.0,
                                "{label} ({tag}): clipped shape overflows bottom edge (bottom={:.1} > {h:.1})",
                                vis.bottom()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn vertical_fader_tracks_top_high_bottom_low_and_respects_label_value_toggles() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.gain = 64;
        let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
        let metrics = StageMetrics::from_ctx(&ctx, lay);
        let ctrl = StageControlId::GlobalCc(controls::GlobalCcKind::Gain);
        let opts = controls::TileRenderOpts {
            slider_style: ui_prefs::StageSliderStyle::Vertical,
            show_label: true,
            show_value: true,
            fill_tile: true,
            content_scale: 1.0,
            saved_value: None,
        };
        let click_at = |y: f32, time_s: f64| egui::RawInput {
            time: Some(time_s),
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(120.0, 220.0))),
            events: vec![
                egui::Event::PointerMoved(pos2(60.0, y)),
                egui::Event::PointerButton {
                    pos: pos2(60.0, y),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: pos2(60.0, y),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        let warm = egui::RawInput {
            time: Some(0.1),
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(120.0, 220.0))),
            ..Default::default()
        };
        let mut out = Vec::new();
        let _ = ctx.run(warm, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &ctrl, 110.0, 200.0, true, false, opts, &m, metrics, &mut out);
            });
        });

        out.clear();
        let _ = ctx.run(click_at(45.0, 0.5), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &ctrl, 110.0, 200.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        let top_val = out.iter().find_map(|i| match i {
            Intent::Tonex(TonexIntent::SetCc { cc, value }) if *cc == pod_midi::tonex::CC_GAIN => {
                Some(*value)
            }
            _ => None,
        });
        assert!(top_val.unwrap_or(0) >= 95, "top of vertical fader should be near 127, got {top_val:?}");

        out.clear();
        let _ = ctx.run(click_at(175.0, 5.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                controls::draw_canvas_item_content(ui, 0, &ctrl, 110.0, 200.0, true, false, opts, &m, metrics, &mut out);
            });
        });
        let bot_val = out.iter().find_map(|i| match i {
            Intent::Tonex(TonexIntent::SetCc { cc, value }) if *cc == pod_midi::tonex::CC_GAIN => {
                Some(*value)
            }
            _ => None,
        });
        assert!(bot_val.unwrap_or(127) <= 32, "bottom of vertical fader should be near 0, got {bot_val:?}");

        let hidden = controls::TileRenderOpts {
            slider_style: ui_prefs::StageSliderStyle::Vertical,
            show_label: false,
            show_value: false,
            fill_tile: true,
            content_scale: 1.0,
            saved_value: None,
        };
        let hidden_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(120.0, 220.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::draw_canvas_item_content(ui, 0, &ctrl, 110.0, 200.0, true, false, hidden, &m, metrics, &mut out);
                });
            },
        );
        assert!(
            !hidden_out.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("GAIN"))
            }),
            "show_label=false must hide GAIN label"
        );
    }

    #[test]
    fn tuner_stretches_across_width_and_mute_toggle_switches_state() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.demo_connected = true;
        m.tuner_active = false;
        m.tuner_mute = true;
        let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
        let metrics = StageMetrics::from_ctx(&ctx, lay);

        let mut out = Vec::new();
        let wide = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 140.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tuner::show_tuner_panel(ui, &m, 1160.0, 110.0, true, true, true, 1.0, metrics, &mut out);
                });
            },
        );
        let meter_w = wide
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) if r.rect.width() > 650.0 && r.rect.height() >= 8.0 => Some(r.rect.width()),
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        assert!(meter_w > 840.0, "tuner meter should stretch across full available width (got {meter_w:.1})");
        assert!(
            !wide.shapes.iter().any(|cs| {
                matches!(
                    &cs.shape,
                    egui::Shape::Text(t) if t.galley.text().contains("Live Tune")
                        || t.galley.text().contains("Ready")
                        || t.galley.text().contains("Pluck")
                )
            }),
            "idle tuner must not show Live Tune, Ready, or Pluck..."
        );
        assert!(
            wide.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text() == "Tuner: OFF (T)")
            }),
            "inactive tuner button must read 'Tuner: OFF (T)'"
        );

        let mut mute_on_pos = None;
        let mut mute_on_col = None;
        for cs in &wide.shapes {
            if let egui::Shape::Text(t) = &cs.shape {
                if t.galley.text() == "Mute: ON" {
                    mute_on_pos = Some(cs.shape.visual_bounding_rect().center());
                    mute_on_col = t
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| s.format.color)
                        .filter(|&c| c != Color32::PLACEHOLDER)
                        .or(t.override_text_color);
                }
            }
        }
        let pos = mute_on_pos.expect("Mute: ON button must render");
        assert_eq!(mute_on_col, Some(theme::OK), "Mute: ON text must be green");

        out.clear();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 140.0))),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tuner::show_tuner_panel(ui, &m, 1160.0, 110.0, true, true, true, 1.0, metrics, &mut out);
                });
            },
        );
        assert!(
            out.iter().any(|i| matches!(
                i,
                Intent::Tonex(TonexIntent::SetCc {
                    cc: pod_midi::tonex::CC_TUNER_MUTE,
                    value: 0,
                })
            )),
            "clicking Mute: ON must emit CC 82 = 0"
        );

        m.tuner_mute = false;
        out.clear();
        let unmuted = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 140.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tuner::show_tuner_panel(ui, &m, 1160.0, 110.0, true, true, true, 1.0, metrics, &mut out);
                });
            },
        );
        let mut mute_off_pos = None;
        let mut mute_off_col = None;
        for cs in &unmuted.shapes {
            if let egui::Shape::Text(t) = &cs.shape {
                if t.galley.text() == "Mute: OFF" {
                    mute_off_pos = Some(cs.shape.visual_bounding_rect().center());
                    mute_off_col = t
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| s.format.color)
                        .filter(|&c| c != Color32::PLACEHOLDER)
                        .or(t.override_text_color);
                }
            }
        }
        let off_pos = mute_off_pos.expect("Mute: OFF button must render");
        assert_eq!(mute_off_col, Some(theme::ERR), "Mute: OFF text must be red");

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 140.0))),
                events: vec![
                    egui::Event::PointerMoved(off_pos),
                    egui::Event::PointerButton {
                        pos: off_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                    egui::Event::PointerButton {
                        pos: off_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tuner::show_tuner_panel(ui, &m, 1160.0, 110.0, true, true, true, 1.0, metrics, &mut out);
                });
            },
        );
        assert!(
            out.iter().any(|i| matches!(
                i,
                Intent::Tonex(TonexIntent::SetCc {
                    cc: pod_midi::tonex::CC_TUNER_MUTE,
                    value: 127,
                })
            )),
            "clicking Mute: OFF must emit CC 82 = 127"
        );

        m.tuner_active = true;
        m.tuner_locked = false;
        let active_unlocked = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1160.0, 110.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        tuner::show_tuner_panel(ui, &m, 1160.0, 110.0, true, true, true, 1.0, metrics, &mut out);
                    });
            },
        );
        let tuner_on_right = active_unlocked
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "Tuner: ON (T)" => {
                    Some(cs.shape.visual_bounding_rect().right())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        assert!(
            tuner_on_right > 0.0 && tuner_on_right <= 1160.0,
            "Tuner: ON (T) text must stay inside right edge (right={tuner_on_right:.1})"
        );
        assert!(
            active_unlocked.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text() == "Tuner: ON (T)")
            }),
            "active tuner button must read 'Tuner: ON (T)'"
        );
        assert!(
            !active_unlocked.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("Pluck"))
            }),
            "active unlocked tuner must not show 'Pluck...'"
        );
    }

    #[test]
    fn combine_split_and_layout_presets_and_playlist_switch_work() {
        let ctx = egui::Context::default();
        ui_prefs::set_stage_canvas(
            &ctx,
            Some(vec![
                StageCanvasItem::new("cc:gain", 0.0, 0.0, 3.0, 2.0),
                StageCanvasItem::new("cc:vol", 3.0, 0.0, 3.0, 2.0),
                StageCanvasItem::new("act:tap", 6.0, 0.0, 3.0, 2.0),
            ]),
        );
        combine_tiles(&ctx, 0, 1);
        let combined = ui_prefs::stage_canvas(&ctx).unwrap();
        assert_eq!(combined.len(), 2);
        assert_eq!(combined[0].id, "cc:gain");
        assert_eq!(combined[0].members, vec!["cc:vol".to_owned()]);

        let m = mgr();
        let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
        let metrics = StageMetrics::from_ctx(&ctx, lay);
        let mut out = Vec::new();
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 220.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut named = combined[0].clone();
                    named.title = Some("Amp Pair".into());
                    draw_canvas_tile_content(ui, 0, &named, 460.0, 180.0, true, false, &m, metrics, &mut out);
                });
            },
        );
        assert!(frame.shapes.iter().any(|cs| {
            matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("Amp Pair"))
        }));

        layout::split_all_tile_members(&ctx, 0);
        let split = ui_prefs::stage_canvas(&ctx).unwrap();
        assert_eq!(split.len(), 3);
        assert!(split.iter().all(|it| it.members.is_empty()));

        let mixer_items = materialize_canvas(&egui::Context::default());
        assert!(mixer_items.iter().any(|it| it.slider_style == ui_prefs::StageSliderStyle::Vertical));

        ui_prefs::save_stage_layout_preset(&ctx, "Gig Custom".to_owned(), mixer_items.clone());
        apply_layout_preset(&ctx, BuiltInStageLayout::Default.name());
        apply_layout_preset(&ctx, "Gig Custom");
        assert_eq!(active_layout_label(&ctx), "Gig Custom");

        let mut m2 = mgr();
        m2.setlists = vec![
            crate::tonex::TonexSetlist {
                name: "Main Setlist".into(),
                slots: vec![crate::tonex::TonexPreset::default(); NUM_SLOTS],
                bank_names: Vec::new(),
            },
            crate::tonex::TonexSetlist {
                name: "Arena Tour".into(),
                slots: vec![crate::tonex::TonexPreset::default(); NUM_SLOTS],
                bank_names: Vec::new(),
            },
        ];
        m2.active_setlist = 0;
        let run_stage_input = |time_s: f64, events: Vec<egui::Event>, intents: &mut Vec<Intent>| {
            ctx.run(
                egui::RawInput {
                    time: Some(time_s),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                    show(ctx, &m2, intents);
                },
            )
        };
        let f1 = run_stage_input(10.0, Vec::new(), &mut out);
        let combo_pos = f1
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().contains(&m2.setlists[0].name) => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("setlist dropdown button should render");
        let _ = run_stage_input(
            10.2,
            vec![
                egui::Event::PointerMoved(combo_pos),
                egui::Event::PointerButton {
                    pos: combo_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: combo_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            &mut out,
        );
        let _ = run_stage_input(10.3, Vec::new(), &mut out);
        let f2 = run_stage_input(10.4, Vec::new(), &mut out);
        let arena_pos = f2
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().contains("Arena Tour") => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Arena Tour item should appear in playlist dropdown");
        let _ = run_stage_input(10.6, vec![egui::Event::PointerMoved(arena_pos)], &mut out);
        out.clear();
        let _ = run_stage_input(
            10.8,
            vec![egui::Event::PointerButton {
                pos: arena_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
            &mut out,
        );
        let _ = run_stage_input(
            11.0,
            vec![egui::Event::PointerButton {
                pos: arena_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            &mut out,
        );
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Tonex(TonexIntent::SelectSetlist(1)))),
            "picking setlist in Stage View must emit SelectSetlist(1)"
        );
    }

    #[test]
    fn manual_content_scale_and_live_switching_and_right_click_menu_work() {
        let ctx = egui::Context::default();
        let m = mgr();
        let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
        let metrics = StageMetrics::from_ctx(&ctx, lay);

        // 1. Manual content_scale scales rendered text size up vs down.
        let mut small_item = StageCanvasItem::new("cc:gain", 0.0, 0.0, 4.0, 2.0);
        small_item.content_scale = 0.6;
        let mut large_item = StageCanvasItem::new("cc:gain", 0.0, 0.0, 4.0, 2.0);
        large_item.content_scale = 1.8;

        let max_text_h = |item: &StageCanvasItem| {
            let mut intents = Vec::new();
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        draw_canvas_tile_content(ui, 0, item, 360.0, 160.0, true, false, &m, metrics, &mut intents);
                    });
                },
            );
            frame
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(_) => Some(cs.shape.visual_bounding_rect().height()),
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        assert!(
            max_text_h(&large_item) > max_text_h(&small_item) + 6.0,
            "larger manual content_scale must enlarge rendered tile content"
        );

        // 2. Keeping Tile Options open on tile 0 and clicking tile 1 switches dynamically,
        // and right-clicking tile 0 opens the tile options context menu.
        let live_ctx = egui::Context::default();
        ui_prefs::set_stage_canvas(
            &live_ctx,
            Some(vec![
                StageCanvasItem::new("cc:gain", 0.0, 0.0, 4.0, 2.0),
                StageCanvasItem::new("cc:vol", 4.0, 0.0, 4.0, 2.0),
            ]),
        );
        set_edit_layout_mode(&live_ctx, true);
        set_tile_options_open(&live_ctx, Some(0));

        let run_live = |t: f64, events: Vec<egui::Event>| {
            let mut intents = Vec::new();
            live_ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                    show(ctx, &m, &mut intents);
                },
            )
        };

        let f1 = run_live(1.0, Vec::new());
        let tile1_pos = f1
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "VOLUME" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("VOLUME tile header must render in edit mode");
        let tile0_pos = f1
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "GAIN" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("GAIN tile header must render in edit mode");

        let _ = run_live(1.2, vec![egui::Event::PointerMoved(tile1_pos)]);
        let _ = run_live(
            1.4,
            vec![egui::Event::PointerButton {
                pos: tile1_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
        );
        let f_switched = run_live(
            1.6,
            vec![egui::Event::PointerButton {
                pos: tile1_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        assert_eq!(
            tile_options_open(&live_ctx),
            Some(1),
            "clicking another tile while Tile Options is open must switch selection dynamically"
        );
        assert!(
            f_switched.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("TILE: VOLUME"))
            }),
            "Tile Options window title must update live to TILE: VOLUME"
        );

        // Close Tile Options, then right-click GAIN tile to verify context menu appears.
        set_tile_options_open(&live_ctx, None);
        let _ = run_live(2.0, vec![egui::Event::PointerMoved(tile0_pos)]);
        let _ = run_live(
            2.2,
            vec![egui::Event::PointerButton {
                pos: tile0_pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: Default::default(),
            }],
        );
        let _ = run_live(
            2.4,
            vec![egui::Event::PointerButton {
                pos: tile0_pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let f_ctx = run_live(2.6, Vec::new());
        assert!(
            f_ctx.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text().contains("Tile Options..."))
            }),
            "right-clicking a tile in edit mode must show Tile Options... in its context menu"
        );

        // 3. New Blank Layout & Save modal prefill work as expected.
        apply_layout_preset(&live_ctx, BuiltInStageLayout::Default.name());
        open_save_layout_modal(&live_ctx);
        let prefill_default: String = live_ctx
            .data(|d| d.get_temp(egui::Id::new("stage_save_layout_name")))
            .unwrap_or_default();
        assert_eq!(prefill_default, "Custom 1");

        let created = create_new_blank_layout(&live_ctx, None);
        assert_eq!(created, "Custom 1");
        assert!(edit_layout_mode(&live_ctx));
        assert_eq!(active_layout_label(&live_ctx), "Custom 1");
        assert!(ui_prefs::stage_canvas(&live_ctx).unwrap().is_empty());

        open_save_layout_modal(&live_ctx);
        let prefill_custom: String = live_ctx
            .data(|d| d.get_temp(egui::Id::new("stage_save_layout_name")))
            .unwrap_or_default();
        assert_eq!(prefill_custom, "Custom 1");
    }

    #[test]
    fn deleting_all_layouts_leaves_cleared_default() {
        let ctx = egui::Context::default();
        ui_prefs::save_stage_layout_preset(
            &ctx,
            "Gig".to_owned(),
            vec![StageCanvasItem::new("cc:gain", 0.0, 0.0, 4.0, 2.0)],
        );
        assert_eq!(available_layouts(&ctx), ["Default", "Gig"]);

        for name in available_layouts(&ctx) {
            delete_layout(&ctx, &name);
        }
        assert_eq!(available_layouts(&ctx), vec!["Default".to_owned()]);
        assert_eq!(active_layout_label(&ctx), "Default");
        assert_eq!(ui_prefs::stage_canvas(&ctx), Some(Vec::new()));

        delete_layout(&ctx, "Default");
        assert_eq!(available_layouts(&ctx), vec!["Default".to_owned()]);
        assert_eq!(ui_prefs::stage_canvas(&ctx), Some(Vec::new()));

        restore_builtin_layouts(&ctx);
        assert_eq!(available_layouts(&ctx), ["Default"]);
        assert!(ui_prefs::stage_canvas(&ctx).is_none());
    }

    #[test]
    fn edit_session_undo_redo_reset_and_unsaved_markers() {
        let ctx = egui::Context::default();
        assert!(!is_layout_dirty(&ctx));
        set_edit_layout_mode(&ctx, true);
        assert!(!can_reset_edit_session(&ctx));

        layout::add_item_to_canvas(&ctx, "cc:gain".to_owned(), (3, 2), None);
        assert!(is_layout_dirty(&ctx));
        assert!(can_reset_edit_session(&ctx));
        let list = materialize_canvas(&ctx);
        assert_eq!(layout_tile_changes(&ctx, &list, list.len() - 1), vec!["Added".to_owned()]);

        let rendered = list.clone();
        mutate_canvas_tile(&ctx, true, &rendered, 0, |t| t.cols = 6.0);
        let list2 = materialize_canvas(&ctx);
        assert!(layout_tile_changes(&ctx, &list2, 0).contains(&"Size".to_owned()));

        assert!(undo_layout_edit(&ctx));
        assert_eq!(materialize_canvas(&ctx).len(), list.len());
        assert!(is_layout_dirty(&ctx));

        assert!(undo_layout_edit(&ctx));
        assert!(!is_layout_dirty(&ctx));
        assert!(!can_reset_edit_session(&ctx));

        assert!(redo_layout_edit(&ctx));
        assert!(redo_layout_edit(&ctx));
        assert!(is_layout_dirty(&ctx));
        assert_eq!(materialize_canvas(&ctx)[0].cols, 6.0);

        assert!(reset_layout_to_edit_baseline(&ctx));
        assert!(!is_layout_dirty(&ctx));
        assert!(!can_reset_edit_session(&ctx));
        assert!(undo_layout_edit(&ctx));
        assert!(is_layout_dirty(&ctx));

        // Preset unsaved markers in Stage View (red `*` on dirty FX chip).
        let mut m = mgr();
        m.demo_connected = true;
        m.demo_mark_saved();
        m.fx[pod_midi::tonex::FX_DELAY].enabled =
            !m.fx[pod_midi::tonex::FX_DELAY].enabled;
        crate::views::unsaved::publish(&ctx, &m);
        let tip = preset_unsaved_tooltip(&ctx, &m);
        assert!(tip.contains("Stereo Delay") && tip.contains("On/Off"), "got tip: {tip}");

        let mut intents = Vec::new();
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| {
                let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                show(ctx, &m, &mut intents);
            },
        );
        assert!(
            frame.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text() == "DELAY *")
            }),
            "dirty FX block must render 'DELAY *' in Stage View"
        );
    }

    #[test]
    fn layout_dropdown_popup_width_stays_fixed_across_frames() {
        let ctx = egui::Context::default();
        let m = mgr();
        let mut out = Vec::new();
        let run = |t: f64, events: Vec<egui::Event>, out: &mut Vec<Intent>| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                    show(ctx, &m, out);
                },
            )
        };

        let f0 = run(1.0, Vec::new(), &mut out);
        let btn_pos = f0
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Default") => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Default layout dropdown button should render");

        let _ = run(
            1.2,
            vec![
                egui::Event::PointerMoved(btn_pos),
                egui::Event::PointerButton {
                    pos: btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            &mut out,
        );

        let f_play = run(1.3, Vec::new(), &mut out);
        assert!(
            f_play.shapes.iter().any(|cs| {
                matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text() == "Layouts")
            }),
            "LAYOUT dropdown should open in play mode"
        );
        assert!(
            !f_play.shapes.iter().any(|cs| {
                matches!(
                    &cs.shape,
                    egui::Shape::Text(t)
                        if t.galley.text().starts_with("Save Layout")
                            || t.galley.text() == "x"
                            || t.galley.text().contains("+ Save Current Layout...")
                            || t.galley.text().contains("+ New Blank Layout")
                )
            }),
            "Save and delete layout buttons must be hidden outside Edit Layout mode"
        );

        let edit_ctx = egui::Context::default();
        ui_prefs::set_stage_canvas(&edit_ctx, Some(Vec::new()));
        set_edit_layout_mode(&edit_ctx, true);
        let run_edit = |t: f64, events: Vec<egui::Event>, out: &mut Vec<Intent>| {
            edit_ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let lay = openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false);
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), lay));
                    show(ctx, &m, out);
                },
            )
        };
        let f_edit0 = run_edit(1.0, Vec::new(), &mut out);
        let edit_btn_pos = f_edit0
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Default") => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Default layout dropdown button should render in edit mode");
        let _ = run_edit(
            1.2,
            vec![
                egui::Event::PointerMoved(edit_btn_pos),
                egui::Event::PointerButton {
                    pos: edit_btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: edit_btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
            &mut out,
        );
        let popup_right = |f: &egui::FullOutput| {
            let layouts_y = f
                .shapes
                .iter()
                .find_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Layouts" => {
                        Some(cs.shape.visual_bounding_rect().top())
                    }
                    _ => None,
                })
                .expect("Layouts header should be open in popup");
            let new_blank_y = f
                .shapes
                .iter()
                .find_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) if t.galley.text().contains("+ New Blank Layout") => {
                        Some(cs.shape.visual_bounding_rect().bottom())
                    }
                    _ => None,
                })
                .expect("+ New Blank Layout item should be open in popup");
            f.shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) if t.galley.text() == "x" => {
                        let r = cs.shape.visual_bounding_rect();
                        (r.top() >= layouts_y && r.bottom() <= new_blank_y && r.left() >= edit_btn_pos.x - 40.0)
                            .then_some(r.right())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };

        let mut rights = Vec::new();
        for step in 0..10 {
            let f = run_edit(1.4 + step as f64 * 0.05, Vec::new(), &mut out);
            rights.push(popup_right(&f));
        }
        assert!(
            rights[9] > edit_btn_pos.x && rights[9] <= edit_btn_pos.x + 260.0,
            "popup delete buttons must stay compact near ComboBox: btn_x={:.1}, rights={rights:?}",
            edit_btn_pos.x
        );
        assert!(
            (rights[9] - rights[2]).abs() < 1.0,
            "popup width must not grow over frames: {:?}",
            rights
        );
    }

    #[test]
    fn switching_layouts_preserves_unsaved_drafts_until_saved() {
        let ctx = egui::Context::default();
        seed_mixer_preset(&ctx);
        assert!(!layout_is_unsaved(&ctx, "Default"));

        layout::add_item_to_canvas(&ctx, "cc:gain".to_owned(), (3, 2), None);
        let modified_default = materialize_canvas(&ctx);
        assert!(layout_is_unsaved(&ctx, "Default"));

        apply_layout_preset(&ctx, "Mixer Faders");
        assert_eq!(active_layout_label(&ctx), "Mixer Faders");
        assert!(!is_layout_dirty(&ctx));
        assert!(layout_is_unsaved(&ctx, "Default"));

        layout::add_item_to_canvas(&ctx, "cc:bass".to_owned(), (3, 2), None);
        assert!(layout_is_unsaved(&ctx, "Mixer Faders"));

        apply_layout_preset(&ctx, "Default");
        assert_eq!(active_layout_label(&ctx), "Default");
        assert!(is_layout_dirty(&ctx));
        assert_eq!(materialize_canvas(&ctx), modified_default);
        assert!(layout_is_unsaved(&ctx, "Mixer Faders"));

        layout::save_active_or_named_layout(&ctx, "Default".to_owned(), modified_default);
        assert!(!layout_is_unsaved(&ctx, "Default"));
        assert!(layout_is_unsaved(&ctx, "Mixer Faders"));

        apply_layout_preset(&ctx, "Mixer Faders");
        assert!(is_layout_dirty(&ctx));
    }

    #[test]
    fn add_picker_search_is_centered_and_auto_selects_existing_query() {
        let ctx = egui::Context::default();
        let m = mgr();
        let search_text_id = egui::Id::new("stage_add_picker_search");
        let query_id = egui::Id::new("stage_add_item_search");

        // 1. Hint text sits vertically centered inside the search TextEdit rect.
        open_add_picker(&ctx, None);
        let run = |t: f64, events| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| picker::show_add_item_picker(ctx, &m),
            )
        };
        let _ = run(0.1, vec![]);
        let _ = run(0.15, vec![]);
        let frame = run(0.2, vec![]);
        let search_rect = ctx
            .read_response(search_text_id)
            .expect("search TextEdit response")
            .rect;
        let hint_cy = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains("Search parameter") => {
                    Some(s.shape.visual_bounding_rect().center().y)
                }
                _ => None,
            })
            .expect("search hint text shape");
        assert!(
            (hint_cy - search_rect.center().y).abs() <= 3.0,
            "search hint y={hint_cy:.1} must be vertically centered in box y={:.1}..={:.1}",
            search_rect.top(),
            search_rect.bottom()
        );

        // 2. Re-opening with an existing query selects it so typing replaces it immediately.
        close_add_picker(&ctx);
        ctx.data_mut(|d| d.insert_temp(query_id, "delay".to_owned()));
        open_add_picker(&ctx, None);
        let _ = run(0.3, vec![]);
        let _ = run(0.4, vec![]);
        assert!(ctx.memory(|mem| mem.focused() == Some(search_text_id)));
        let _ = run(0.5, vec![egui::Event::Text("gain".to_owned())]);
        let cur_query: String = ctx.data(|d| d.get_temp(query_id)).unwrap_or_default();
        assert_eq!(cur_query, "gain", "typing on open must replace selected existing query");
    }

    #[test]
    fn edit_mode_double_click_and_half_step_placement_move_resize_work() {
        let ctx = egui::Context::default();
        let m = mgr();
        ui_prefs::set_stage_canvas(
            &ctx,
            Some(vec![StageCanvasItem::new("cc:gain", 0.0, 0.0, 2.0, 2.0)]),
        );
        set_edit_layout_mode(&ctx, true);

        let run = |t: f64, events| {
            let mut out = Vec::new();
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| show(ctx, &m, &mut out),
            )
        };
        let _ = run(0.1, vec![]);
        let f0 = run(0.2, vec![]);

        // Measure GAIN tile center to double-click existing tile -> opens Tile Options.
        let gain_title_pos = f0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "GAIN" => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("GAIN tile text");
        let dbl = |pos: egui::Pos2, t0: f64| {
            let _ = run(t0, vec![egui::Event::PointerMoved(pos)]);
            let _ = run(
                t0 + 0.02,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
            );
            let _ = run(
                t0 + 0.04,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            );
            let _ = run(
                t0 + 0.08,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
            );
            let _ = run(
                t0 + 0.10,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            );
        };
        dbl(gain_title_pos, 0.3);
        assert_eq!(tile_options_open(&ctx), Some(0));
        set_tile_options_open(&ctx, None);
        let _ = run(0.5, vec![]);

        // Double-click empty cell on the right -> opens Add Item with half-step target.
        let empty_pos = pos2(820.0, 220.0);
        dbl(empty_pos, 1.5);
        assert!(add_picker_open(&ctx), "double-clicking empty canvas must open Add Item");
        assert!(matches!(
            layout::add_picker_target(&ctx),
            layout::AddPickerTarget::CanvasCell(Some(_))
        ));
        close_add_picker(&ctx);

        // Half-step direct placement & drag-move/resize snap to 0.5 increments.
        layout::add_item_to_canvas(&ctx, "cc:vol".into(), (2, 2), Some((2.5, 1.5)));
        let list = materialize_canvas(&ctx);
        assert_eq!(list[1].col, 2.5);
        assert_eq!(list[1].row, 1.5);
    }

    #[test]
    fn stage_tuner_note_slot_keeps_cents_meter_fixed_across_sharp_notes() {
        let ctx = egui::Context::default();
        let mut m = mgr();
        m.demo_connected = true;
        m.tuner_active = true;
        let metrics = StageMetrics::from_ctx(&ctx, openrig_core::layout::get(&ctx));

        let meter_rect_for = |m: &TonexManager| {
            let mut out = Vec::new();
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 120.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        tuner::show_tuner_panel(ui, m, 860.0, 56.0, true, true, true, 1.0, metrics, &mut out);
                    });
                },
            );
            frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.rect.width() > 200.0 && r.rect.height() >= 12.0 && r.rect.height() <= 40.0 => Some(r.rect),
                    _ => None,
                })
                .expect("tuner cents meter bar")
        };

        m.tuner_locked = false;
        let r_unlocked = meter_rect_for(&m);
        m.tuner_locked = true;
        m.tuner_note = 40; // E2
        let r_e2 = meter_rect_for(&m);
        m.tuner_note = 70; // A#4
        let r_asharp4 = meter_rect_for(&m);
        m.tuner_note = 1; // C#-1
        let r_csharp_neg1 = meter_rect_for(&m);

        for r in [r_e2, r_asharp4, r_csharp_neg1] {
            assert!(
                (r.left() - r_unlocked.left()).abs() <= 0.5
                    && (r.width() - r_unlocked.width()).abs() <= 0.5,
                "tuner bar moved/resized: baseline={r_unlocked:?}, got={r:?}"
            );
        }
    }

    #[test]
    fn stage_cycle_current_bank_stays_within_active_bank() {
        let ctx = egui::Context::default();
        let mut m = TonexManager::new(ctx);
        m.pedal_total_slots = 150;
        m.stomp_mode = 2;
        m.fs_opts_cfg.ext_cycle_bank = pod_midi::tonex::FS_CYCLE_CURRENT_BANK;
        m.setlists[m.active_setlist].slots.resize_with(150, crate::tonex::TonexPreset::default);
        for s in [0usize, 15, 18, 29, 30] {
            m.setlists[m.active_setlist].slots[s].name = format!("Slot {}", s + 1);
        }
        m.active_slot = 15;
        assert_eq!(super::neighbour_slot(&m, true), Some(18));
        assert_eq!(super::neighbour_slot(&m, false), Some(29));
        m.active_slot = 29;
        assert_eq!(super::neighbour_slot(&m, true), Some(15));

        // First 4 Slots of Bank 02 (slots 15..=18) skips slot 29 and enters at 15 from outside range
        m.fs_opts_cfg.ext_cycle_bank = 4;
        m.active_slot = 15;
        assert_eq!(super::neighbour_slot(&m, true), Some(18));
        assert_eq!(super::neighbour_slot(&m, false), Some(18));
        m.active_slot = 18;
        assert_eq!(super::neighbour_slot(&m, true), Some(15));
        m.active_slot = 29;
        assert_eq!(super::neighbour_slot(&m, true), Some(15));
    }

    #[test]
    fn step_all_presets_steps_across_all_valid_slots_regardless_of_footswitch_mode() {
        let ctx = egui::Context::default();
        let mut m = TonexManager::new(ctx);
        m.pedal_total_slots = 150;
        m.stomp_mode = 0; // A/B Dual
        m.setlists[m.active_setlist].slots = vec![crate::tonex::TonexPreset::default(); 150];
        for s in [0usize, 15, 30] {
            m.setlists[m.active_setlist].slots[s].name = format!("Slot {}", s + 1);
        }
        m.active_slot = 0;
        assert_eq!(super::step_all_presets(&m, true), Some(15));
        assert_eq!(super::step_all_presets(&m, false), Some(30));
        m.active_slot = 30;
        assert_eq!(super::step_all_presets(&m, true), Some(0));

        // Selecting slot 30 from slot 0 auto-follows the sidebar bank page to bank 2 (30 / 15).
        m.active_slot = 0;
        m.preset_bank = 0;
        m.apply(TonexIntent::SelectSlot(30));
        assert_eq!(m.active_slot, 30);
        assert_eq!(m.preset_bank, 2);

        // Re-selecting the active slot after browsing to another bank also re-aligns the bank.
        m.preset_bank = 0;
        m.apply(TonexIntent::SelectSlot(30));
        assert_eq!(m.preset_bank, 2);
    }

    #[test]
    fn pick_bank_slot_matches_firmware_select_bank_valid_slot() {
        let ctx = egui::Context::default();
        let mut m = TonexManager::new(ctx);
        m.pedal_total_slots = 150;
        m.setlists[m.active_setlist].slots = vec![crate::tonex::TonexPreset::default(); 150];
        // Bank 0: slot 3; Bank 1: slots 15, 18 (same offset 3!); Bank 3: slot 46 (offset 1 only).
        for s in [3usize, 15, 18, 46] {
            m.setlists[m.active_setlist].slots[s].name = format!("P{}", s + 1);
        }
        m.active_slot = 3; // bank 0, offset 3
        // Next bank -> bank 1 keeping offset 3 (slot 18)
        assert_eq!(super::pick_bank_slot(&m, None, true), (1, Some(18)));
        // From bank 1 (slot 18) next bank skips empty bank 2 -> bank 3 first valid slot (46)
        m.active_slot = 18;
        assert_eq!(super::pick_bank_slot(&m, None, true), (3, Some(46)));
        // Direct jump to bank 0 from slot 46 (offset 1): falls back to first valid slot 3
        m.active_slot = 46;
        assert_eq!(super::pick_bank_slot(&m, Some(0), true), (0, Some(3)));
        // Direct jump to empty bank 2: switches viewed bank to 2 with no slot change
        assert_eq!(super::pick_bank_slot(&m, Some(2), true), (2, None));
        // Prev bank from bank 0 wraps backward to bank 3
        m.active_slot = 3;
        assert_eq!(super::pick_bank_slot(&m, None, false), (3, Some(46)));
    }
}
