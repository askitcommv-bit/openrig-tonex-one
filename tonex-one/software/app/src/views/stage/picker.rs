//! Visual Stage View pickers: Panels toggle/order overlay AND 2-pane Block -> Parameter browser.

use super::controls::{
    build_catalog, control_display_title, entries_for_block, entries_for_global_and_actions,
    entries_for_split, entries_for_widgets, CatalogEntry, StageControlId,
};
use super::layout::{
    add_focus_id, cancel_rename, fmt_grid_num, open_rename_layout_modal, rename_id, rename_layout,
    RenameState,
    active_layout_label, add_item_to_canvas, add_picker_target, append_member_to_tile,
    apply_layout_preset, available_layouts, close_add_picker, combine_tiles,
    create_new_blank_layout, delete_layout, detach_member_from_tile, edit_layout_mode,
    has_deleted_builtins, layout_is_unsaved, materialize_canvas, move_panel_by, open_add_picker,
    open_add_picker_into_tile, open_save_layout_modal,
    push_layout_undo_snapshot, resolved_order, restore_builtin_layouts,
    save_active_or_named_layout, set_edit_layout_mode, set_save_layout_modal_open,
    set_tile_options_open, split_all_tile_members, restore_factory_layout,
    sync_panel_visibility_on_canvas, AddPickerTarget, LayoutSnapshot, StagePanel,
};
use super::{bold_galley, bold_label, fit_galley, layout_picker_id, CARD_EDGE, STAGE_BG};
use crate::theme;
use crate::tonex::{block_category_title, TonexManager, TonexSelection};
use crate::views::tonex::{block_meta, block_subtitle, model_meta};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use openrig_core::ui_prefs::{self, StageSliderStyle};
use pod_midi::tonex::{fx_effective_block, FX_CAB1, FX_DELAY, FX_EQ, FX_MOD, FX_NAM1, FX_NUM_BLOCKS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddSource {
    Block(usize),
    Split,
    GlobalActions,
    Widgets,
}

impl AddSource {
    fn label(self, tonex: &TonexManager) -> String {
        match self {
            Self::Block(b) if b < FX_NUM_BLOCKS => {
                let eff = fx_effective_block(b, tonex.fx[b].model);
                let title = block_category_title(eff);
                if tonex.fx[b].enabled {
                    title.to_owned()
                } else {
                    format!("{title} (off)")
                }
            }
            Self::Block(b) => format!("Block {}", b + 1),
            Self::Split => "Signal Split / Merge".to_owned(),
            Self::GlobalActions => "Global & Live Actions".to_owned(),
            Self::Widgets => "Stage Widgets".to_owned(),
        }
    }
}

fn stage_modal_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(Color32::from_rgb(13, 15, 21))
        .stroke(Stroke::new(1.5_f32, theme::CYAN.gamma_multiply(0.65)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
}

fn size_modal_controls(ui: &mut egui::Ui) {
    let lay = openrig_core::layout::get(ui.ctx());
    if lay.touch {
        ui.spacing_mut().interact_size.y = lay.target();
    }
}

fn block_meter_checkbox(ui: &mut egui::Ui) {
    let mut on = ui_prefs::stage_block_meters(ui.ctx());
    if ui.checkbox(&mut on, "Show live level meters on blocks")
        .on_hover_text("Show live signal meters on FX blocks and the Signal Flow bar in Stage View.")
        .changed()
    {
        ui_prefs::set_stage_block_meters(ui.ctx(), on);
    }
}

pub fn show_layout_picker(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 24.0).clamp(240.0, 520.0);
    let max_h = (screen.height() - 36.0).clamp(240.0, 660.0);
    let scroll_max = (max_h - 171.0).max(110.0);
    let mut open = true;

    egui::Window::new("Stage Layout")
        .id(egui::Id::new("stage_layout_picker"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .max_width(max_w)
        .default_height(max_h - 32.0)
        .max_height(max_h)
        .frame(stage_modal_frame())
        .show(ctx, |ui| {
            size_modal_controls(ui);
            let inner_w = (max_w - 32.0).max(200.0);
            ui.set_width(inner_w);
            ui.horizontal(|ui| {
                bold_label(ui, "STAGE LAYOUT", 14.0, theme::CYAN);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        super::close_layout_picker(ctx);
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                let editing = edit_layout_mode(ctx);
                let edit_lbl = if editing { "Done Editing" } else { "Edit Layout" };
                if ui.selectable_label(editing, edit_lbl).clicked() {
                    set_edit_layout_mode(ctx, !editing);
                }
                if ui.button("Restore Factory Layout")
                    .on_hover_text("Restore the factory Stage layout and panels")
                    .clicked()
                {
                    restore_factory_layout(ctx);
                    super::close_layout_picker(ctx);
                }
                if ui.button("Show All").clicked() {
                    for p in StagePanel::DEFAULT_ORDER {
                        sync_panel_visibility_on_canvas(ctx, p, true);
                    }
                }
            });
            block_meter_checkbox(ui);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("+ Add Block Parameter / Widget...")
                                .size(12.5)
                                .strong()
                                .color(Color32::BLACK),
                        )
                        .fill(theme::CYAN)
                        .corner_radius(CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    super::close_layout_picker(ctx);
                    set_edit_layout_mode(ctx, true);
                    open_add_picker(ctx, None);
                }
                if ui
                    .button(RichText::new("Manage Layouts").size(12.0))
                    .on_hover_text("Save current layout, overwrite a custom preset, or start a new blank layout")
                    .clicked()
                {
                    super::close_layout_picker(ctx);
                    set_edit_layout_mode(ctx, true);
                    open_save_layout_modal(ctx);
                }
                ui.label(
                    RichText::new("Or tap any built-in widget below to show/hide it.")
                        .size(12.0)
                        .color(theme::MUTED),
                );
            });
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt("stage_layout_scroll")
                .max_height(scroll_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .fill(STAGE_BG)
                        .stroke(Stroke::new(1.0_f32, CARD_EDGE))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let order = resolved_order(ctx);
                            for (i, &panel) in order.iter().enumerate() {
                                layout_picker_tile(ui, ctx, panel, i, order.len());
                                if i + 1 < order.len() {
                                    ui.add_space(5.0);
                                }
                            }
                        });
                });
        });

    if !open {
        ctx.data_mut(|d| d.insert_temp(layout_picker_id(), false));
    }
}

pub fn show_add_item_picker(ctx: &egui::Context, tonex: &TonexManager) {
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 36.0).clamp(220.0, 740.0);
    let max_h = (screen.height() - 40.0).clamp(220.0, 580.0);
    let search_id = egui::Id::new("stage_add_item_search");
    let src_id = egui::Id::new("stage_add_item_source");
    let added_id = egui::Id::new("stage_add_item_last");

    let mut query: String = ctx.data(|d| d.get_temp(search_id)).unwrap_or_default();
    let default_src = match tonex.selected_node {
        TonexSelection::Block(b) if b < FX_NUM_BLOCKS => AddSource::Block(b),
        TonexSelection::Split | TonexSelection::Merge => AddSource::Split,
        _ => tonex
            .chain_order
            .first()
            .map_or(AddSource::Block(FX_NAM1), |&b| AddSource::Block(b as usize)),
    };
    let mut selected_src: AddSource = ctx.data(|d| d.get_temp(src_id)).unwrap_or(default_src);
    let last_added: Option<String> = ctx.data(|d| d.get_temp(added_id)).flatten();
    let target = add_picker_target(ctx);
    let mut open = true;

    egui::Window::new("Add Stage Item")
        .id(egui::Id::new("stage_add_item_window"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .max_width(max_w)
        .default_height(max_h - 32.0)
        .max_height(max_h)
        .frame(stage_modal_frame())
        .show(ctx, |ui| {
            size_modal_controls(ui);
            let inner_w = (max_w - 32.0).max(180.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                let heading = match target {
                    AddPickerTarget::CanvasCell(Some((c, r))) => {
                        format!("ADD PARAMETER AT ({}, {})", fmt_grid_num(c + 1.0), fmt_grid_num(r + 1.0))
                    }
                    AddPickerTarget::CanvasCell(None) => "ADD BLOCK PARAMETER OR WIDGET".to_owned(),
                    AddPickerTarget::IntoTile(_) => "ADD PARAMETER INTO COMBINED TILE".to_owned(),
                };
                let g = fit_galley(ui, &heading, 14.0, theme::CYAN, (inner_w - 72.0).max(80.0));
                let (hr, _) = ui.allocate_exact_size(g.size(), Sense::hover());
                bold_galley(ui.painter(), hr.min, &g, theme::CYAN);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        close_add_picker(ctx);
                    }
                    if let Some(lbl) = &last_added {
                        let ok = fit_galley(ui, &format!("Added: {lbl}"), 11.5, theme::OK, 180.0);
                        let (r, _) = ui.allocate_exact_size(ok.size(), Sense::hover());
                        ui.painter().galley(r.min, ok, theme::OK);
                    }
                });
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let clear_w = 52.0;
                let edit_w = (inner_w - clear_w - 8.0).max(100.0);
                let box_h = ui.spacing().interact_size.y.max(28.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut query)
                        .id(egui::Id::new("stage_add_picker_search"))
                        .desired_width(edit_w)
                        .min_size(vec2(edit_w, box_h))
                        .vertical_align(egui::Align::Center)
                        .hint_text("Search parameter or pick a block..."),
                );
                let frames = ctx.data(|d| d.get_temp::<u8>(add_focus_id())).unwrap_or(0);
                if frames > 0 {
                    resp.request_focus();
                    if !query.is_empty() {
                        if let Some(mut state) = egui::TextEdit::load_state(ctx, resp.id) {
                            let all = egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(query.chars().count()),
                            );
                            state.cursor.set_char_range(Some(all));
                            state.store(ctx, resp.id);
                        }
                    }
                    let left = if resp.has_focus() { 0 } else { frames - 1 };
                    ctx.data_mut(|d| d.insert_temp(add_focus_id(), left));
                }
                if resp.changed() {
                    ctx.data_mut(|d| d.insert_temp(search_id, query.clone()));
                }
                if ui
                    .add_enabled(
                        !query.is_empty(),
                        egui::Button::new("Clear").min_size(vec2(clear_w, 28.0)),
                    )
                    .clicked()
                {
                    query.clear();
                    ctx.data_mut(|d| d.insert_temp(search_id, query.clone()));
                }
            });
            ui.add_space(8.0);

            let body_h = (max_h - 115.0).clamp(110.0, 440.0);
            let needle = query.trim().to_lowercase();
            let mut add_action = |entry: &CatalogEntry| {
                match target {
                    AddPickerTarget::CanvasCell(preferred) => {
                        add_item_to_canvas(ctx, entry.id.encode(), entry.default_size, preferred);
                    }
                    AddPickerTarget::IntoTile(tile_idx) => {
                        append_member_to_tile(ctx, tile_idx, entry.id.encode());
                    }
                }
                ctx.data_mut(|d| {
                    d.insert_temp(added_id, Some(entry.title.clone()));
                });
            };

            if !needle.is_empty() {
                let tokens: Vec<&str> = needle.split_whitespace().collect();
                let matches: Vec<_> = build_catalog(ctx, tonex)
                    .into_iter()
                    .filter(|entry| {
                        tokens.iter().all(|tok| {
                            entry.keywords.contains(tok)
                                || entry.title.to_lowercase().contains(tok)
                                || entry.subtitle.to_lowercase().contains(tok)
                        })
                    })
                    .collect();
                let row_w = (inner_w - 16.0).max(140.0);
                egui::ScrollArea::vertical()
                    .id_salt("stage_add_search_list")
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(row_w);
                        if matches.is_empty() {
                            ui.label(
                                RichText::new("No matching parameters - clear search to browse by block.")
                                    .size(12.5)
                                    .color(theme::MUTED),
                            );
                            return;
                        }
                        for entry in matches.iter().take(120) {
                            draw_catalog_row(ui, entry, row_w, &mut add_action);
                            ui.add_space(4.0);
                        }
                    });
                return;
            }

            if inner_w < 440.0 {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Block:").size(12.0).color(theme::MUTED));
                    egui::ComboBox::from_id_salt("stage_add_block_combo")
                        .width((inner_w - 58.0).max(110.0))
                        .selected_text(selected_src.label(tonex))
                        .show_ui(ui, |ui| {
                            for &blk_u8 in tonex.chain_order.iter() {
                                let src = AddSource::Block(blk_u8 as usize);
                                if ui.selectable_label(selected_src == src, src.label(tonex)).clicked() {
                                    selected_src = src;
                                    ctx.data_mut(|d| d.insert_temp(src_id, selected_src));
                                }
                            }
                            for src in [AddSource::Split, AddSource::GlobalActions, AddSource::Widgets] {
                                if ui.selectable_label(selected_src == src, src.label(tonex)).clicked() {
                                    selected_src = src;
                                    ctx.data_mut(|d| d.insert_temp(src_id, selected_src));
                                }
                            }
                        });
                });
                ui.add_space(6.0);
                let row_w = (inner_w - 14.0).max(140.0);
                egui::ScrollArea::vertical()
                    .id_salt("stage_add_compact_params")
                    .max_height((body_h - 34.0).max(80.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(row_w);
                        ui.set_max_width(row_w);
                        draw_source_parameters(ui, ctx, tonex, selected_src, row_w, &mut add_action);
                    });
                return;
            }

            // Desktop / Tablet / Landscape 2-Pane Block -> Parameter browser
            let left_w = (inner_w * 0.31).clamp(155.0, 210.0);
            let right_w = (inner_w - left_w - 12.0).max(180.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;

                // Left pane: 1. Pick a block
                ui.allocate_ui_with_layout(
                    vec2(left_w, body_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        bold_label(ui, "1. PICK A BLOCK", 11.5, theme::MUTED);
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("stage_add_blocks_pane")
                            .max_height((body_h - 22.0).max(60.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let tile_w = (left_w - 12.0).max(120.0);
                                for &blk_u8 in tonex.chain_order.iter() {
                                    let b = blk_u8 as usize;
                                    if b >= FX_NUM_BLOCKS {
                                        continue;
                                    }
                                    let fb = tonex.fx[b];
                                    let eff = fx_effective_block(b, fb.model);
                                    let (_, _, col) = model_meta(b, fb.model);
                                    let title = block_category_title(eff);
                                    let sub = block_subtitle(tonex, b);
                                    let tag = if fb.enabled { sub } else { format!("{sub} (off)") };
                                    let src = AddSource::Block(b);
                                    if block_list_tile(ui, tile_w, title, &tag, col, selected_src == src)
                                        .clicked()
                                    {
                                        selected_src = src;
                                        ctx.data_mut(|d| d.insert_temp(src_id, selected_src));
                                    }
                                    ui.add_space(3.0);
                                }
                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                let extras = [
                                    (AddSource::Split, "Parallel routing", Color32::from_rgb(235, 175, 75)),
                                    (AddSource::GlobalActions, "Footswitch, Trim, HP", theme::CYAN),
                                    (AddSource::Widgets, "Full Stage panels", Color32::from_rgb(160, 175, 200)),
                                ];
                                for (src, sub, col) in extras {
                                    let lbl = src.label(tonex);
                                    if block_list_tile(ui, tile_w, &lbl, sub, col, selected_src == src)
                                        .clicked()
                                    {
                                        selected_src = src;
                                        ctx.data_mut(|d| d.insert_temp(src_id, selected_src));
                                    }
                                    ui.add_space(3.0);
                                }
                            });
                    },
                );

                // Right pane: 2. Parameters of the chosen block
                ui.allocate_ui_with_layout(
                    vec2(right_w, body_h),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        bold_label(ui, "2. PICK PARAMETERS TO ADD", 11.5, theme::MUTED);
                        ui.add_space(4.0);
                        let row_w = (right_w - 14.0).max(150.0);
                        egui::ScrollArea::vertical()
                            .id_salt("stage_add_params_pane")
                            .max_height((body_h - 22.0).max(60.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                draw_source_parameters(ui, ctx, tonex, selected_src, row_w, &mut add_action);
                            });
                    },
                );
            });
        });

    if !open {
        close_add_picker(ctx);
    }
}

fn block_list_tile(
    ui: &mut egui::Ui,
    w: f32,
    title: &str,
    sub: &str,
    accent: Color32,
    selected: bool,
) -> egui::Response {
    let h = ui.spacing().interact_size.y.max(38.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let hovered = resp.hovered();
    let p = ui.painter();
    let fill = if selected {
        accent.gamma_multiply(0.22)
    } else if hovered {
        Color32::from_rgb(26, 30, 40)
    } else {
        Color32::from_rgb(17, 20, 28)
    };
    let edge = if selected {
        Stroke::new(1.5_f32, accent)
    } else {
        Stroke::new(1.0_f32, CARD_EDGE)
    };
    p.rect_filled(rect, CornerRadius::same(8), fill);
    p.rect_stroke(rect, CornerRadius::same(8), edge, egui::StrokeKind::Inside);

    let bar = egui::Rect::from_min_size(pos2(rect.left() + 5.0, rect.top() + 7.0), vec2(3.5, h - 14.0));
    p.rect_filled(bar, CornerRadius::same(2), accent);

    let text_w = (w - 18.0).max(40.0);
    let tg = fit_galley(ui, title, 12.0, Color32::WHITE, text_w);
    bold_galley(p, pos2(rect.left() + 13.0, rect.top() + 5.0), &tg, Color32::WHITE);
    let sg = fit_galley(ui, sub, 10.0, theme::MUTED, text_w);
    p.galley(pos2(rect.left() + 13.0, rect.top() + 21.0), sg, theme::MUTED);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn draw_source_parameters(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    tonex: &TonexManager,
    src: AddSource,
    row_w: f32,
    on_add: &mut impl FnMut(&CatalogEntry),
) {
    let entries = match src {
        AddSource::Block(b) => entries_for_block(ctx, tonex, b),
        AddSource::Split => entries_for_split(tonex),
        AddSource::GlobalActions => entries_for_global_and_actions(tonex),
        AddSource::Widgets => entries_for_widgets(),
    };

    if entries.is_empty() {
        ui.label(RichText::new("No configurable parameters on this block.").size(12.0).color(theme::MUTED));
        return;
    }

    // Separate flat entries vs grouped multi-band EQ / Dynamic EQ band rows so 10-band EQ doesn't
    // overwhelm scrolling with 30 separate giant cards.
    let mut band_groups: Vec<(usize, Vec<&CatalogEntry>)> = Vec::new();
    let mut flat: Vec<&CatalogEntry> = Vec::new();
    for entry in &entries {
        let band_opt = match entry.id {
            StageControlId::EqBandParam { band, .. } | StageControlId::DynEqBandParam { band, .. } => Some(band),
            _ => None,
        };
        if let Some(band) = band_opt {
            if let Some((_, list)) = band_groups.iter_mut().find(|(b, _)| *b == band) {
                list.push(entry);
            } else {
                band_groups.push((band, vec![entry]));
            }
        } else {
            flat.push(entry);
        }
    }

    for entry in flat {
        draw_catalog_row(ui, entry, row_w, on_add);
        ui.add_space(4.0);
    }

    if !band_groups.is_empty() {
        ui.add_space(4.0);
        ui.label(
            RichText::new("PER-BAND PARAMETERS (CLICK ANY CONTROL TO ADD)")
                .size(10.5)
                .strong()
                .color(theme::MUTED),
        );
        ui.add_space(4.0);
        for (band, list) in band_groups {
            let accent = list[0].accent;
            let header = format!(
                "Band {}  -  {}",
                band + 1,
                list[0]
                    .subtitle
                    .split(" - ")
                    .next()
                    .unwrap_or("")
            );
            egui::Frame::NONE
                .fill(Color32::from_rgb(18, 22, 31))
                .stroke(Stroke::new(1.0_f32, CARD_EDGE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(9, 7))
                .show(ui, |ui| {
                    let card_w = (row_w - 20.0).max(120.0);
                    ui.set_width(card_w);
                    ui.set_max_width(card_w);
                    ui.label(RichText::new(header).size(12.0).strong().color(accent));
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for item in list {
                            let short = match item.id {
                                StageControlId::EqBandParam { kind, .. } => format!("+ {}", kind.label()),
                                StageControlId::DynEqBandParam { kind, .. } => format!("+ {}", kind.label()),
                                _ => format!("+ {}", item.title),
                            };
                            let val_hint = item.subtitle.split("now ").nth(1).unwrap_or("");
                            let btn_txt = if val_hint.is_empty() {
                                short
                            } else {
                                format!("{short} ({val_hint})")
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(btn_txt)
                                            .size(11.0)
                                            .color(Color32::WHITE),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .on_hover_text(format!("Add {} to Stage canvas", item.title))
                                .clicked()
                            {
                                on_add(item);
                            }
                        }
                    });
                });
            ui.add_space(4.0);
        }
    }
}

fn draw_catalog_row(
    ui: &mut egui::Ui,
    entry: &CatalogEntry,
    row_w: f32,
    on_add: &mut impl FnMut(&CatalogEntry),
) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(19, 23, 32))
        .stroke(Stroke::new(1.0_f32, CARD_EDGE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let card_w = (row_w - 18.0).max(120.0);
            ui.set_width(card_w);
            ui.set_max_width(card_w);
            ui.horizontal(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(4.0, 26.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(2), entry.accent);
                let text_w = (card_w - 76.0).max(60.0);
                ui.allocate_ui_with_layout(
                    vec2(text_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(text_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&entry.title)
                                    .size(12.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .wrap(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&entry.subtitle)
                                    .size(10.5)
                                    .color(theme::MUTED),
                            )
                            .wrap(),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+ Add")
                                    .size(11.5)
                                    .strong()
                                    .color(Color32::BLACK),
                            )
                            .fill(entry.accent)
                            .corner_radius(CornerRadius::same(8)),
                        )
                        .clicked()
                    {
                        on_add(entry);
                    }
                });
            });
        });
}

fn layout_picker_tile(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    panel: StagePanel,
    idx: usize,
    total: usize,
) {
    let visible = panel.is_visible(ctx);
    let accent = panel.accent();
    let total_w = ui.available_width().max(160.0);
    let arrow_w = openrig_core::layout::get(ctx).target().max(22.0);
    let move_w = 50.0;
    let tile_w = (total_w - move_w - 6.0).max(110.0);
    let h = (ui.spacing().interact_size.y * 2.0 + 2.0).max(44.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(tile_w, h), Sense::click());
        let hovered = resp.hovered();
        let p = ui.painter();

        let fill = if visible {
            if hovered { Color32::from_rgb(31, 40, 56) } else { Color32::from_rgb(22, 28, 40) }
        } else if hovered {
            Color32::from_rgb(20, 23, 30)
        } else {
            Color32::from_rgb(13, 15, 20)
        };
        let border = if visible {
            Stroke::new(1.5_f32, accent.gamma_multiply(if hovered { 1.0 } else { 0.85 }))
        } else {
            Stroke::new(1.0_f32, CARD_EDGE)
        };
        p.rect_filled(rect, CornerRadius::same(10), fill);
        p.rect_stroke(rect, CornerRadius::same(10), border, egui::StrokeKind::Inside);

        let schematic_rect =
            egui::Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 7.0), vec2(66.0, h - 14.0));
        paint_tile_schematic(p, schematic_rect, panel, visible);

        let badge_w = 40.0;
        let badge_h = 20.0;
        let badge_rect = egui::Rect::from_center_size(
            pos2(rect.right() - 10.0 - badge_w * 0.5, rect.center().y),
            vec2(badge_w, badge_h),
        );
        let (badge_fill, badge_stroke, badge_col, badge_txt) = if visible {
            (
                theme::OK.gamma_multiply(0.18),
                Stroke::new(1.0_f32, theme::OK.gamma_multiply(0.8)),
                theme::OK,
                "ON",
            )
        } else {
            (
                Color32::from_rgb(24, 27, 34),
                Stroke::new(1.0_f32, CARD_EDGE),
                theme::MUTED,
                "OFF",
            )
        };
        p.rect_filled(badge_rect, CornerRadius::same(10), badge_fill);
        p.rect_stroke(badge_rect, CornerRadius::same(10), badge_stroke, egui::StrokeKind::Inside);
        p.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            badge_txt,
            egui::FontId::proportional(10.5),
            badge_col,
        );

        let text_left = schematic_rect.right() + 10.0;
        let text_max_w = (badge_rect.left() - 8.0 - text_left).max(40.0);
        let title_col = if visible { Color32::WHITE } else { theme::MUTED };
        let title_g = fit_galley(ui, panel.title(), 13.0, title_col, text_max_w);
        bold_galley(p, pos2(text_left, rect.center().y - title_g.size().y * 0.5), &title_g, title_col);

        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            sync_panel_visibility_on_canvas(ctx, panel, !visible);
        }

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if ui
                .add_enabled(idx > 0, egui::Button::new(RichText::new("^").size(10.0)).min_size(vec2(arrow_w, 19.0)))
                .clicked()
            {
                move_panel_by(ctx, panel, -1);
            }
            if ui
                .add_enabled(
                    idx + 1 < total,
                    egui::Button::new(RichText::new("v").size(10.0)).min_size(vec2(arrow_w, 19.0)),
                )
                .clicked()
            {
                move_panel_by(ctx, panel, 1);
            }
        });
    });
}

fn paint_tile_schematic(p: &egui::Painter, r: egui::Rect, panel: StagePanel, visible: bool) {
    let dim = |c: Color32| if visible { c } else { c.gamma_multiply(0.35) };
    let box_fill = dim(Color32::from_rgb(12, 14, 19));
    p.rect_filled(r, CornerRadius::same(6), box_fill);
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, dim(CARD_EDGE)), egui::StrokeKind::Inside);

    match panel {
        StagePanel::Tuner => {
            let cy = r.center().y;
            p.line_segment(
                [pos2(r.left() + 8.0, cy), pos2(r.right() - 8.0, cy)],
                Stroke::new(2.0_f32, dim(theme::CYAN.gamma_multiply(0.5))),
            );
            p.circle_filled(r.center(), 4.0, dim(theme::OK));
        }
        StagePanel::Preset => {
            p.rect_filled(
                egui::Rect::from_min_max(pos2(r.left() + 4.0, r.top() + 5.0), pos2(r.left() + 7.0, r.bottom() - 5.0)),
                CornerRadius::same(1),
                dim(theme::CYAN),
            );
            p.text(
                pos2(r.left() + 14.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                "01 Preset",
                egui::FontId::proportional(9.5),
                dim(Color32::WHITE),
            );
        }
        StagePanel::SignalFlow => {
            let bw = (r.width() - 16.0) / 3.0;
            for i in 0..3 {
                let cr = egui::Rect::from_min_size(
                    pos2(r.left() + 5.0 + i as f32 * (bw + 3.0), r.center().y - 6.0),
                    vec2(bw, 12.0),
                );
                p.rect_filled(cr, CornerRadius::same(2), dim(theme::CYAN.gamma_multiply(0.28)));
                p.rect_stroke(cr, CornerRadius::same(2), Stroke::new(1.0_f32, dim(theme::CYAN)), egui::StrokeKind::Inside);
            }
        }
        StagePanel::Tone => {
            let cols = [block_meta(FX_NAM1).2, block_meta(FX_CAB1).2, block_meta(FX_DELAY).2];
            let chip_w = (r.width() - 12.0) / 3.0;
            for i in 0..3 {
                let c = dim(cols[i]);
                let cr = egui::Rect::from_min_size(
                    pos2(r.left() + 4.0 + i as f32 * (chip_w + 2.0), r.center().y - 7.0),
                    vec2(chip_w, 14.0),
                );
                p.rect_filled(cr, CornerRadius::same(3), c.gamma_multiply(0.25));
                p.rect_stroke(cr, CornerRadius::same(3), Stroke::new(1.0_f32, c), egui::StrokeKind::Inside);
            }
        }
        StagePanel::Knobs => {
            let eq = dim(block_meta(FX_EQ).2);
            let xs = [r.left() + 10.0, r.left() + 24.0, r.left() + 38.0, r.left() + 52.0];
            let fracs = [0.65, 0.45, 0.72, 0.35];
            for i in 0..4 {
                let top = r.top() + 7.0;
                let bot = r.bottom() - 7.0;
                p.line_segment([pos2(xs[i], top), pos2(xs[i], bot)], Stroke::new(2.0_f32, eq));
                let y = bot - (bot - top) * fracs[i];
                p.circle_filled(pos2(xs[i], y), 2.3, dim(Color32::WHITE));
            }
        }
        StagePanel::Fx => {
            let cols = [block_meta(FX_MOD).2, block_meta(FX_DELAY).2, block_meta(FX_EQ).2];
            let bw = (r.width() - 12.0) / 3.0;
            for i in 0..3 {
                let c = dim(cols[i]);
                let br = egui::Rect::from_min_size(
                    pos2(r.left() + 4.0 + i as f32 * (bw + 2.0), r.center().y - 7.0),
                    vec2(bw, 14.0),
                );
                p.rect_filled(br, CornerRadius::same(3), c.gamma_multiply(0.32));
                p.rect_stroke(br, CornerRadius::same(3), Stroke::new(1.0_f32, c), egui::StrokeKind::Inside);
            }
        }
        StagePanel::Notes => {
            let line_col = dim(Color32::from_rgb(175, 184, 202));
            for (i, frac) in [0.78, 0.56].into_iter().enumerate() {
                let y = r.top() + 9.0 + i as f32 * 8.0;
                p.line_segment(
                    [pos2(r.left() + 8.0, y), pos2(r.left() + 8.0 + (r.width() - 16.0) * frac, y)],
                    Stroke::new(2.0_f32, line_col),
                );
            }
        }
        StagePanel::Footswitch => {
            let ok = dim(theme::OK);
            let bw = (r.width() - 12.0) / 3.0;
            for i in 0..3 {
                let br = egui::Rect::from_min_size(
                    pos2(r.left() + 4.0 + i as f32 * (bw + 2.0), r.center().y - 7.0),
                    vec2(bw, 14.0),
                );
                p.rect_filled(br, CornerRadius::same(3), if i == 1 { ok.gamma_multiply(0.28) } else { box_fill });
                p.rect_stroke(br, CornerRadius::same(3), Stroke::new(1.0_f32, ok), egui::StrokeKind::Inside);
            }
        }
    }
}

pub fn show_tile_options_window(ctx: &egui::Context, tonex: &TonexManager, tile_idx: usize) {
    let prev_snap = LayoutSnapshot::capture(ctx);
    let mut items = materialize_canvas(ctx);
    if tile_idx >= items.len() {
        set_tile_options_open(ctx, None);
        return;
    }

    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 36.0).clamp(220.0, 380.0);
    let max_h = (screen.height() - 40.0).clamp(220.0, 560.0);
    let def_x = (screen.right() - max_w - 16.0).max(screen.left() + 12.0);
    let def_y = (screen.top() + 88.0).min((screen.bottom() - max_h - 12.0).max(screen.top() + 12.0));
    let mut open = true;
    let mut changed = false;

    egui::Window::new("Tile Options")
        .id(egui::Id::new("stage_tile_options_window"))
        .title_bar(true)
        .collapsible(false)
        .resizable(false)
        .movable(true)
        .constrain(true)
        .open(&mut open)
        .default_pos(pos2(def_x, def_y))
        .max_width(max_w)
        .default_height(max_h - 32.0)
        .max_height(max_h)
        .frame(stage_modal_frame())
        .show(ctx, |ui| {
            size_modal_controls(ui);
            let inner_w = (max_w - 32.0).max(180.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                let primary_lbl = StageControlId::decode(&items[tile_idx].id)
                    .map_or_else(|| items[tile_idx].id.clone(), |id| control_display_title(ctx, tonex, &id));
                let title = if items[tile_idx].members.is_empty() {
                    format!("TILE: {primary_lbl}")
                } else {
                    format!("GROUP ({} ITEMS)", items[tile_idx].members.len() + 1)
                };
                let g = fit_galley(ui, &title, 14.0, theme::CYAN, (inner_w - 64.0).max(80.0));
                let (hr, _) = ui.allocate_exact_size(g.size(), Sense::hover());
                bold_galley(ui.painter(), hr.min, &g, theme::CYAN);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        set_tile_options_open(ctx, None);
                    }
                });
            });
            ui.label(
                RichText::new("Click any tile on the canvas to edit it here.")
                    .size(11.0)
                    .color(theme::MUTED),
            );
            ui.add_space(6.0);

            let scroll_max = (max_h - 114.0).clamp(90.0, 440.0);
            let row_w = (inner_w - 10.0).max(150.0);
            let mut action_combine: Option<usize> = None;
            let mut action_detach: Option<usize> = None;
            let mut action_split_all = false;
            let mut action_open_add_into = false;

            egui::ScrollArea::vertical()
                .id_salt("stage_tile_opts_scroll")
                .max_height(scroll_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(row_w);
                    ui.set_max_width(row_w);
                    ui.push_id(("tile_opts_fields", tile_idx), |ui| {

                    let tile = &items[tile_idx];
                    if std::iter::once(&tile.id).chain(&tile.members).any(|id| matches!(
                        StageControlId::decode(id),
                        Some(StageControlId::Widget(StagePanel::Fx | StagePanel::SignalFlow)
                            | StageControlId::FxToggle(_))
                    )) {
                        block_meter_checkbox(ui);
                    }

                    let other_tiles: Vec<(usize, String)> = items
                        .iter()
                        .enumerate()
                        .filter(|(other_idx, _)| *other_idx != tile_idx)
                        .map(|(other_idx, other)| {
                            let lbl = StageControlId::decode(&other.id).map_or_else(
                                || other.id.clone(),
                                |id| control_display_title(ctx, tonex, &id),
                            );
                            (other_idx, lbl)
                        })
                        .collect();
                    let it = &mut items[tile_idx];
                    ui.label(RichText::new("Fader Orientation:").size(12.0).color(theme::MUTED));
                    ui.add_space(3.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (style, lbl) in [
                            (StageSliderStyle::Auto, "Auto"),
                            (StageSliderStyle::Horizontal, "Horizontal"),
                            (StageSliderStyle::Vertical, "Vertical"),
                        ] {
                            if openrig_core::widgets::choice_chip(
                                ui,
                                it.slider_style == style,
                                lbl,
                                theme::CYAN,
                            )
                            .clicked()
                            {
                                it.slider_style = style;
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(8.0);

                    if ui
                        .checkbox(&mut it.fill_tile, "Resize content to fill tile dimensions")
                        .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        ui.label(RichText::new("Content size:").size(12.0).color(theme::MUTED));
                        let min_s = ui_prefs::STAGE_CONTENT_SCALE_MIN;
                        let max_s = ui_prefs::STAGE_CONTENT_SCALE_MAX;
                        if ui
                            .add_enabled(
                                it.content_scale > min_s + 0.01,
                                egui::Button::new(" - ").min_size(vec2(26.0, 24.0)),
                            )
                            .on_hover_text("Shrink text and controls inside this tile")
                            .clicked()
                        {
                            it.content_scale =
                                (((it.content_scale - 0.1) * 10.0).round() / 10.0).clamp(min_s, max_s);
                            changed = true;
                        }
                        ui.label(
                            RichText::new(format!("{}%", (it.content_scale * 100.0).round() as u32))
                                .monospace()
                                .size(12.0)
                                .color(theme::TEXT),
                        );
                        if ui
                            .add_enabled(
                                it.content_scale < max_s - 0.01,
                                egui::Button::new(" + ").min_size(vec2(26.0, 24.0)),
                            )
                            .on_hover_text("Enlarge text and controls inside this tile")
                            .clicked()
                        {
                            it.content_scale =
                                (((it.content_scale + 0.1) * 10.0).round() / 10.0).clamp(min_s, max_s);
                            changed = true;
                        }
                        if (it.content_scale - 1.0).abs() > 0.01 && ui.button("Reset").clicked() {
                            it.content_scale = 1.0;
                            changed = true;
                        }
                    });
                    ui.add_space(4.0);
                    if ui.checkbox(&mut it.show_label, "Show block / parameter labels").changed() {
                        changed = true;
                    }
                    if ui.checkbox(&mut it.show_value, "Show current values").changed() {
                        changed = true;
                    }
                    ui.add_space(8.0);

                    let mut grp_title = it.title.clone().unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Title:").size(12.0).color(theme::MUTED));
                        let edit_w = (row_w - 52.0).max(90.0);
                        let box_h = ui.spacing().interact_size.y.max(26.0);
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut grp_title)
                                    .desired_width(edit_w)
                                    .min_size(vec2(edit_w, box_h))
                                    .vertical_align(egui::Align::Center)
                                    .hint_text("Optional tile / group heading..."),
                            )
                            .changed()
                        {
                            let t = grp_title.trim().to_owned();
                            it.title = (!t.is_empty()).then_some(t);
                            changed = true;
                        }
                    });
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ui.label(RichText::new("Combine Blocks / Controls:").size(12.0).strong().color(theme::TEXT));
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("+ Add Parameter Into Tile...")
                                        .size(12.0)
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(theme::CYAN)
                                .wrap_mode(egui::TextWrapMode::Extend)
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked()
                        {
                            action_open_add_into = true;
                        }
                        if !it.members.is_empty() && ui.button("Split All").clicked() {
                            action_split_all = true;
                        }
                    });

                    if !other_tiles.is_empty() {
                        ui.add_space(6.0);
                        egui::ComboBox::from_id_salt("stage_combine_with_other")
                            .width(row_w.min(360.0))
                            .selected_text("Merge another existing tile into this one...")
                            .show_ui(ui, |ui| {
                                for (other_idx, lbl) in &other_tiles {
                                    if ui
                                        .selectable_label(false, format!("#{}: {lbl}", other_idx + 1))
                                        .clicked()
                                    {
                                        action_combine = Some(*other_idx);
                                    }
                                }
                            });
                    }

                    let all_ids: Vec<String> = std::iter::once(it.id.clone())
                        .chain(it.members.iter().cloned())
                        .collect();
                    if all_ids.len() > 1 {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Controls in this tile:").size(11.5).color(theme::MUTED));
                        ui.add_space(3.0);
                        for (pos, raw_id) in all_ids.iter().enumerate() {
                            let lbl = StageControlId::decode(raw_id)
                                .map_or_else(|| raw_id.clone(), |id| control_display_title(ctx, tonex, &id));
                            ui.horizontal(|ui| {
                                let txt_w = (row_w - 72.0).max(60.0);
                                ui.allocate_ui_with_layout(
                                    vec2(txt_w, 0.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_width(txt_w);
                                        ui.label(RichText::new(lbl).size(12.0).color(Color32::WHITE));
                                    },
                                );
                                if ui.button("Detach").clicked() {
                                    action_detach = Some(pos);
                                }
                            });
                        }
                    }
                    });
                });

            if changed {
                push_layout_undo_snapshot(ctx, "Tile options", prev_snap);
                ui_prefs::set_stage_canvas(ctx, Some(items));
            }
            if let Some(other) = action_combine {
                combine_tiles(ctx, tile_idx, other);
            }
            if let Some(pos) = action_detach {
                detach_member_from_tile(ctx, tile_idx, pos);
            }
            if action_split_all {
                split_all_tile_members(ctx, tile_idx);
            }
            if action_open_add_into {
                set_tile_options_open(ctx, None);
                open_add_picker_into_tile(ctx, tile_idx);
            }
        });

    if !open {
        set_tile_options_open(ctx, None);
    }
}

fn rename_row(ui: &mut egui::Ui, mut state: RenameState, width: f32) {
    let ctx = ui.ctx().clone();
    let mut save = false;
    let mut cancel = false;
    ui.horizontal_wrapped(|ui| {
        let rename_w = (width - 156.0).max(80.0);
        let rename_h = ui.spacing().interact_size.y.max(26.0);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.text)
                .id(rename_id().with("text"))
                .desired_width(rename_w)
                .min_size(vec2(rename_w, rename_h))
                .vertical_align(egui::Align::Center),
        );
        if state.focus {
            resp.request_focus();
            resp.scroll_to_me(Some(egui::Align::Center));
            if !state.text.is_empty() {
                if let Some(mut ts) = egui::TextEdit::load_state(&ctx, resp.id) {
                    let all = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(state.text.chars().count()),
                    );
                    ts.cursor.set_char_range(Some(all));
                    ts.store(&ctx, resp.id);
                }
            }
            state.focus = false;
        }
        if resp.changed() {
            state.error = None;
        }
        save = ui.button("Save").clicked()
            || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        cancel = ui.button("Cancel").clicked();
    });
    if save {
        match rename_layout(&ctx, &state.target, &state.text) {
            Ok(()) => {
                let name_id = egui::Id::new("stage_save_layout_name");
                ctx.data_mut(|d| {
                    if d.get_temp::<String>(name_id).as_ref() == Some(&state.target) {
                        d.insert_temp(name_id, state.text.trim().to_owned());
                    }
                });
                cancel_rename(&ctx);
                return;
            }
            Err(msg) => {
                state.error = Some(msg);
                state.focus = true;
            }
        }
    }
    if cancel {
        cancel_rename(&ctx);
    } else {
        if let Some(msg) = state.error {
            ui.colored_label(theme::ERR, msg);
        }
        ctx.data_mut(|d| d.insert_temp(rename_id(), state));
    }
}

pub fn show_save_layout_window(ctx: &egui::Context) {
    if ctx.data(|d| d.get_temp::<RenameState>(rename_id()).is_some())
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        cancel_rename(ctx);
    }
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 36.0).clamp(220.0, 440.0);
    let max_h = (screen.height() - 40.0).clamp(200.0, 460.0);
    let name_id = egui::Id::new("stage_save_layout_name");
    let mut name: String = ctx
        .data(|d| d.get_temp(name_id))
        .unwrap_or_else(|| active_layout_label(ctx));
    let mut open = true;

    egui::Window::new("Manage Layouts")
        .id(egui::Id::new("stage_save_layout_window"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .max_width(max_w)
        .default_height(max_h - 32.0)
        .max_height(max_h)
        .frame(stage_modal_frame())
        .show(ctx, |ui| {
            size_modal_controls(ui);
            let inner_w = (max_w - 32.0).max(180.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                bold_label(ui, "Manage Layouts", 14.0, theme::CYAN);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        set_save_layout_modal_open(ctx, false);
                    }
                });
            });
            ui.add_space(8.0);
            let layouts = available_layouts(ctx);
            let trimmed = name.trim().to_owned();
            let exists = layouts.iter().any(|l| l == &trimmed);
            let can_save = !trimmed.is_empty();
            let save_lbl = if exists { "Overwrite" } else { "Save" };

            ui.horizontal(|ui| {
                let btn_w = 84.0;
                let edit_w = (inner_w - btn_w - 8.0).max(100.0);
                let box_h = ui.spacing().interact_size.y.max(28.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .id(name_id)
                        .desired_width(edit_w)
                        .min_size(vec2(edit_w, box_h))
                        .vertical_align(egui::Align::Center)
                        .hint_text("Layout name (e.g. Gig Rig, Acoustic)..."),
                );
                if resp.changed() {
                    ctx.data_mut(|d| d.insert_temp(name_id, name.clone()));
                }
                let enter_save =
                    can_save && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(
                        can_save,
                        egui::Button::new(RichText::new(save_lbl).strong().color(Color32::BLACK))
                            .fill(theme::CYAN)
                            .min_size(vec2(btn_w, 28.0)),
                    )
                    .clicked()
                    || enter_save
                {
                    let items = materialize_canvas(ctx);
                    save_active_or_named_layout(ctx, trimmed.clone(), items);
                    set_save_layout_modal_open(ctx, false);
                }
            });
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("+ New Blank Layout")
                            .size(12.0)
                            .strong()
                            .color(theme::OK),
                    )
                    .fill(theme::OK.gamma_multiply(0.14))
                    .stroke(Stroke::new(1.0_f32, theme::OK.gamma_multiply(0.75)))
                    .min_size(vec2(inner_w, 28.0)),
                )
                .on_hover_text("Start a brand-new empty custom layout in Edit Mode")
                .clicked()
            {
                let req = (!trimmed.is_empty() && !exists).then_some(trimmed.as_str());
                create_new_blank_layout(ctx, req);
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(RichText::new("Layouts:").size(12.0).color(theme::MUTED));
            ui.add_space(4.0);
            let mut delete_name: Option<String> = None;
            let mut update_name: Option<String> = None;
            let active_lbl = active_layout_label(ctx);
            egui::ScrollArea::vertical()
                .id_salt("stage_saved_layouts_scroll")
                .max_height(160.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut rename = ctx.data(|d| d.get_temp::<RenameState>(rename_id()));
                    for preset_name in &layouts {
                        if rename.as_ref().is_some_and(|s| s.target == *preset_name) {
                            rename_row(ui, rename.take().unwrap(), inner_w);
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let is_cur = active_lbl == *preset_name;
                            let row_txt = if layout_is_unsaved(ctx, preset_name) {
                                RichText::new(format!("{preset_name} *"))
                                    .color(openrig_core::rig::unsaved::UNSAVED)
                            } else {
                                RichText::new(preset_name)
                            };
                            let label = egui::Button::new(row_txt).selected(is_cur).frame(false).truncate();
                            if ui.add_sized(vec2((inner_w - 210.0).max(48.0), 24.0), label).clicked() {
                                apply_layout_preset(ctx, preset_name);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("Delete").size(11.0).color(theme::ERR),
                                        )
                                        .min_size(vec2(0.0, 20.0)),
                                    )
                                    .on_hover_text("Delete this layout (clearing Default if none remain)")
                                    .clicked()
                                {
                                    delete_name = Some(preset_name.clone());
                                }
                                if ui
                                    .button("Update")
                                    .on_hover_text("Overwrite this layout with the current canvas")
                                    .clicked()
                                {
                                    update_name = Some(preset_name.clone());
                                }
                                if ui.button("Rename").clicked() {
                                    open_rename_layout_modal(ctx, preset_name);
                                }
                            });
                        });
                    }
                });
            if let Some(u) = update_name {
                let items = materialize_canvas(ctx);
                save_active_or_named_layout(ctx, u, items);
            }
            if let Some(d) = delete_name {
                delete_layout(ctx, &d);
            }
            if has_deleted_builtins(ctx) {
                ui.add_space(8.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Restore Built-in Layouts").size(11.5).color(theme::CYAN),
                        )
                        .min_size(vec2(inner_w, 26.0)),
                    )
                    .clicked()
                {
                    restore_builtin_layouts(ctx);
                }
            }
        });

    if !open {
        set_save_layout_modal_open(ctx, false);
    }
}
