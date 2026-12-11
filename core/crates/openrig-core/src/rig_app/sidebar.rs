//! ToneX One v1.4.90 baseline Setlists & Presets sidebar, capability-driven for every OpenRig
//! driver (ToneX One, Standalone, POD HD Pro, and future pedals).

use eframe::egui::{self, pos2, vec2, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke};
use openrig_device::{DeviceCommand, PresetSlot, PresetSlots, RigState};

use super::capabilities_ui::VisibleControls;
use super::controls::{UnifiedControls, UnifiedTarget};
use crate::mapping::MappingAction;
use crate::theme;

const ROW_H: f32 = 24.0;

#[derive(Clone, Copy)]
struct DraggedPresetSlot(u16);

/// Action requested by the sidebar that needs a file dialog or host OS folder action.
#[derive(Debug, Clone)]
pub enum SidebarFileAction {
    ExportPreset { slot: u16, suggested_name: String },
    ImportPreset { slot: Option<u16> },
    ExportSetlist { index: usize, suggested_name: String },
    ImportSetlist,
    ExportBackup,
    ImportBackup,
    OpenAutoBackupsFolder,
}

/// Persistent UI state for the Setlists & Presets sidebar and its dialogs.
#[derive(Default)]
pub struct SidebarState {
    pub filter: String,
    pub selected_bank: u16,
    /// `(slot_index, draft, just_opened)`
    pub renaming_slot: Option<(u16, String, bool)>,
    /// `(setlist_index, draft, just_opened)`
    pub renaming_setlist: Option<(usize, String, bool)>,
    /// Notes modal: `(slot_index, slot_name, draft)`
    pub notes_modal: Option<(u16, String, String)>,
    /// Duplicate-to-slot modal (fixed-slot hardware): `(source_slot, target_slot)`
    pub duplicate_modal: Option<(u16, u16)>,
    /// Clear-slot confirmation modal: `(slot_index, slot_name)`
    pub clear_modal: Option<(u16, String)>,
}

impl SidebarState {
    /// Draw the full ToneX One v1.4.90 baseline Setlists & Presets sidebar body.
    #[allow(clippy::too_many_arguments)]
    pub fn show_body(
        &mut self,
        ui: &mut egui::Ui,
        st: &RigState,
        vis: &VisibleControls,
        slots_cap: PresetSlots,
        controls: &UnifiedControls,
        pending_cmds: &mut Vec<DeviceCommand>,
        pending_mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
        pending_files: &mut Vec<SidebarFileAction>,
    ) {
        let panel_w = ui.available_width();
        let touch = crate::layout::get(ui.ctx()).touch;
        let connected = st.connection.is_connected();
        let is_unlimited = matches!(slots_cap, PresetSlots::Unlimited);

        // --- 1. SETLISTS header & picker (when driver supports setlists) ---
        if vis.setlists && !st.presets.setlists.is_empty() {
            let cur_sl = st
                .presets
                .active_setlist
                .min(st.presets.setlists.len().saturating_sub(1));
            let cur_name = st.presets.setlists[cur_sl].name.clone();
            let has_hw_sync = vis.pull_all_from_device;
            let on_device = !has_hw_sync || st.presets.device_setlist == Some(cur_sl);

            ui.horizontal(|ui| {
                ui.set_width(panel_w);
                ui.label(
                    RichText::new("SETLISTS")
                        .size(10.5)
                        .strong()
                        .color(theme::MUTED),
                );
                if connected && has_hw_sync {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (badge_col, badge_txt, tip) = if on_device {
                            (
                                theme::OK,
                                "On pedal",
                                "This setlist is currently loaded on your connected device",
                            )
                        } else {
                            (
                                theme::WARN,
                                "Not on pedal",
                                "This setlist is only selected locally. Click Push to Pedal to send it.",
                            )
                        };
                        ui.label(
                            RichText::new(badge_txt)
                                .size(10.5)
                                .strong()
                                .color(badge_col),
                        )
                        .on_hover_text(tip);
                        let (dot_rect, _) =
                            ui.allocate_exact_size(vec2(8.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.2, badge_col);
                    });
                }
            });
            ui.add_space(4.0);

            self.show_setlist_row(
                ui,
                st,
                vis,
                panel_w,
                cur_sl,
                &cur_name,
                connected,
                pending_cmds,
                pending_files,
            );

            // "Not on pedal" callout banner with Push / Pull / Switch back.
            if connected && has_hw_sync && !on_device {
                ui.add_space(6.0);
                let other = st
                    .presets
                    .device_setlist
                    .and_then(|idx| st.presets.setlists.get(idx).map(|s| (idx, s.name.clone())));
                egui::Frame::NONE
                    .fill(Color32::from_rgb(48, 38, 22))
                    .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.6)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width((panel_w - 18.0).max(80.0));
                        let heading = match &other {
                            Some((_, name)) => format!("Pedal has \"{name}\""),
                            None => "Not loaded on pedal yet".into(),
                        };
                        ui.label(RichText::new(heading).size(11.0).color(theme::WARN));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let push_btn = egui::Button::new(
                                RichText::new("Push to Pedal").size(11.5).color(theme::WARN),
                            )
                            .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.75)));
                            if ui
                                .add(push_btn)
                                .on_hover_text("Upload all presets in this setlist to your pedal")
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::PushSetlistToDevice);
                            }
                            if ui
                                .button(RichText::new("Pull from Pedal").size(11.5))
                                .on_hover_text("Import all stored presets from the pedal")
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::PullAllFromDevice);
                            }
                            if let Some((p_idx, _)) = other {
                                if ui
                                    .button(RichText::new("Switch back").size(11.5))
                                    .on_hover_text("Switch back to the setlist loaded on the pedal")
                                    .clicked()
                                {
                                    pending_cmds.push(DeviceCommand::SelectSetlist(p_idx));
                                }
                            }
                        });
                    });
            }
            ui.add_space(10.0);
        } else {
            ui.label(
                RichText::new(st.presets.setlist_name.as_deref().unwrap_or("Presets"))
                    .size(13.5)
                    .strong()
                    .color(theme::TEXT),
            );
            ui.add_space(6.0);
        }

        // --- 2. Presets header + Search bar + New preset (+) ---
        let presets_title = match slots_cap {
            PresetSlots::Fixed {
                count,
                banks: None,
            } => format!("{count} Hardware Preset Slots"),
            PresetSlots::Fixed {
                count,
                banks: Some(b),
            } => format!("Presets ({b} Banks · {count})"),
            _ => "Presets".into(),
        };
        crate::widgets::section(ui, &presets_title);
        ui.add_space(2.0);

        let search_h = ui.spacing().interact_size.y.max(ROW_H);
        let search_btn_sq = search_h.min(34.0);
        ui.allocate_ui_with_layout(
            vec2(panel_w, search_h),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                if is_unlimited
                    && ui
                        .add_sized(vec2(search_btn_sq, search_h), egui::Button::new("+"))
                        .on_hover_text("New preset at the end of the setlist")
                        .clicked()
                {
                    pending_cmds.push(DeviceCommand::NewPreset);
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("Find a preset...")
                        .desired_width(ui.available_width()),
                );
            },
        );
        ui.add_space(4.0);

        // --- 3. Bank selector (for banked hardware like POD HD Pro) ---
        let (range_start, range_end) = match slots_cap {
            PresetSlots::Fixed {
                count,
                banks: Some(banks),
            } if banks > 1 => {
                let per_bank = (count / banks).max(1);
                ui.horizontal_wrapped(|ui| {
                    for b in 0..banks {
                        if ui
                            .selectable_label(self.selected_bank == b, format!("B{}", b + 1))
                            .clicked()
                        {
                            self.selected_bank = b;
                        }
                    }
                });
                ui.add_space(4.0);
                let s = self.selected_bank * per_bank;
                (s, s + per_bank)
            }
            _ => (0, u16::MAX),
        };

        // --- 4. Preset rows (with inline Unsaved Save/Reset, drag-to-reorder/swap, badges, context menu) ---
        let row_w = (panel_w - 14.0).max(120.0);
        let filter_q = self.filter.trim().to_lowercase();
        let total_slots = st.presets.slots.len();

        egui::ScrollArea::vertical()
            .id_salt("unified_presets_scroll")
            .auto_shrink([true, false])
            .show(ui, |ui| {
                let mut drop_move: Option<(u16, u16)> = None;

                for slot in &st.presets.slots {
                    if slot.index < range_start || slot.index >= range_end {
                        continue;
                    }
                    if !filter_q.is_empty()
                        && !slot.name.to_lowercase().contains(&filter_q)
                        && !slot.notes.to_lowercase().contains(&filter_q)
                    {
                        continue;
                    }

                    let moved = self.show_preset_row(
                        ui,
                        st,
                        slot,
                        range_start,
                        row_w,
                        touch,
                        is_unlimited,
                        total_slots,
                        vis,
                        controls,
                        pending_cmds,
                        pending_mapping_picks,
                        pending_files,
                    );
                    if let Some(m) = moved {
                        drop_move = Some(m);
                    }
                    ui.add_space(2.0);
                }

                if let Some((from, to)) = drop_move {
                    if from != to {
                        pending_cmds.push(DeviceCommand::MovePreset { from, to });
                    }
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_setlist_row(
        &mut self,
        ui: &mut egui::Ui,
        st: &RigState,
        vis: &VisibleControls,
        panel_w: f32,
        cur_sl: usize,
        cur_name: &str,
        connected: bool,
        pending_cmds: &mut Vec<DeviceCommand>,
        pending_files: &mut Vec<SidebarFileAction>,
    ) {
        let row_h = ui.spacing().interact_size.y.max(ROW_H);
        let btn_sq = row_h.min(34.0);
        ui.allocate_ui_with_layout(
            vec2(panel_w, row_h),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let saved_pad = ui.spacing().button_padding;

                if let Some((idx, draft, just_opened)) = self
                    .renaming_setlist
                    .as_mut()
                    .filter(|(i, ..)| *i == cur_sl)
                {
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
                    let r = ui.add_sized(
                        vec2(edit_w, row_h),
                        egui::TextEdit::singleline(draft).hint_text("Setlist name"),
                    );
                    if std::mem::take(just_opened) {
                        r.request_focus();
                    }
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && (r.has_focus() || r.lost_focus());
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if ok || enter {
                        let trimmed = draft.trim().to_string();
                        if !trimmed.is_empty() {
                            pending_cmds.push(DeviceCommand::RenameSetlist {
                                index: *idx,
                                name: trimmed,
                            });
                        }
                        self.renaming_setlist = None;
                    } else if cancel || esc {
                        self.renaming_setlist = None;
                    }
                    return;
                }

                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                let menu_btn = ui
                    .add_sized(vec2(btn_sq, row_h), egui::Button::new("⋯"))
                    .on_hover_text("Rename, delete, import, export, or restore setlists & backups");
                let menu_id = ui.make_persistent_id("unified_setlist_more_menu");
                if menu_btn.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(menu_id));
                }
                egui::popup_below_widget(
                    ui,
                    menu_id,
                    &menu_btn,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(225.0);
                        let mut close = false;
                        if ui.button("Rename setlist...").clicked() {
                            self.renaming_setlist = Some((cur_sl, cur_name.to_string(), true));
                            close = true;
                        }
                        if connected && vis.pull_all_from_device {
                            if ui
                                .button("Import all from pedal")
                                .on_hover_text("Read all stored presets and names from the pedal")
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::PullAllFromDevice);
                                close = true;
                            }
                            if ui
                                .button("Resync to pedal")
                                .on_hover_text("Upload all presets in this setlist to the pedal")
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::PushSetlistToDevice);
                                close = true;
                            }
                        }
                        if st.presets.setlists.len() > 1
                            && ui
                                .button(RichText::new("Delete setlist").color(theme::ERR))
                                .clicked()
                        {
                            pending_cmds.push(DeviceCommand::DeleteSetlist(cur_sl));
                            close = true;
                        }

                        ui.separator();
                        ui.label(
                            RichText::new("Current Setlist")
                                .size(10.5)
                                .strong()
                                .color(theme::MUTED),
                        );
                        if ui
                            .button("Export Setlist... (.orsetlist)")
                            .on_hover_text(
                                "Export this setlist with embedded NAM captures & Cab IRs",
                            )
                            .clicked()
                        {
                            pending_files.push(SidebarFileAction::ExportSetlist {
                                index: cur_sl,
                                suggested_name: cur_name.to_string(),
                            });
                            close = true;
                        }
                        if ui
                            .button("Import Setlist...")
                            .on_hover_text(
                                "Import a shared .orsetlist or legacy .txsetlist file as a new setlist",
                            )
                            .clicked()
                        {
                            pending_files.push(SidebarFileAction::ImportSetlist);
                            close = true;
                        }

                        ui.separator();
                        ui.label(
                            RichText::new("Complete Backup")
                                .size(10.5)
                                .strong()
                                .color(theme::MUTED),
                        );
                        if ui
                            .button("Export Full Backup... (.orbackup)")
                            .on_hover_text(
                                "Export ALL setlists, presets, and embedded NAM/IR files",
                            )
                            .clicked()
                        {
                            pending_files.push(SidebarFileAction::ExportBackup);
                            close = true;
                        }
                        if ui
                            .button("Import Full Backup...")
                            .on_hover_text(
                                "Restore all setlists and presets from a .orbackup or .txbackup file",
                            )
                            .clicked()
                        {
                            pending_files.push(SidebarFileAction::ImportBackup);
                            close = true;
                        }
                        if ui
                            .button("Open Auto-Backups Folder")
                            .on_hover_text("Open the folder where automatic pre-update backups are saved")
                            .clicked()
                        {
                            pending_files.push(SidebarFileAction::OpenAutoBackupsFolder);
                            close = true;
                        }

                        if let Some(factory_name) = &st.presets.factory_setlist_name {
                            ui.separator();
                            ui.label(
                                RichText::new("Factory Bank")
                                    .size(10.5)
                                    .strong()
                                    .color(theme::MUTED),
                            );
                            if ui
                                .button(format!("Restore \"{factory_name}\" Setlist"))
                                .on_hover_text("Reload the built-in curated factory showcase rigs")
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::RestoreFactorySetlist);
                                close = true;
                            }
                        }

                        if close {
                            ui.memory_mut(|m| m.close_popup());
                        }
                    },
                );

                if ui
                    .add_sized(vec2(btn_sq, row_h), egui::Button::new("+"))
                    .on_hover_text("Create a new setlist")
                    .clicked()
                {
                    pending_cmds.push(DeviceCommand::NewSetlist);
                }

                ui.spacing_mut().button_padding = saved_pad;
                ui.spacing_mut().interact_size.y = row_h;
                let combo_w = ui.available_width().max(60.0);
                egui::ComboBox::from_id_salt("unified_setlist_pick")
                    .selected_text(cur_name)
                    .truncate()
                    .width(combo_w)
                    .show_ui(ui, |ui| {
                        for (i, sl) in st.presets.setlists.iter().enumerate() {
                            let txt = if sl.on_device && connected && vis.pull_all_from_device {
                                RichText::new(format!("●  {} ({})", sl.name, sl.preset_count))
                                    .color(theme::OK)
                            } else {
                                RichText::new(format!("{} ({})", sl.name, sl.preset_count))
                            };
                            if ui.selectable_label(i == cur_sl, txt).clicked() && i != cur_sl {
                                pending_cmds.push(DeviceCommand::SelectSetlist(i));
                            }
                        }
                    });
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_preset_row(
        &mut self,
        ui: &mut egui::Ui,
        st: &RigState,
        slot: &PresetSlot,
        range_start: u16,
        row_w: f32,
        touch: bool,
        is_unlimited: bool,
        total_slots: usize,
        vis: &VisibleControls,
        controls: &UnifiedControls,
        pending_cmds: &mut Vec<DeviceCommand>,
        pending_mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
        pending_files: &mut Vec<SidebarFileAction>,
    ) -> Option<(u16, u16)> {
        let mut drop_move = None;
        let active = slot.index == st.presets.active_index;
        let dirty = slot.dirty;
        let is_renaming = self
            .renaming_slot
            .as_ref()
            .is_some_and(|(idx, ..)| *idx == slot.index);
        let display_idx = if range_start > 0 {
            slot.index - range_start + 1
        } else {
            slot.index + 1
        };

        let row_h = match (touch, dirty && vis.preset_save) {
            (false, false) => 28.0,
            (false, true) => 54.0,
            (true, false) => 46.0,
            (true, true) => 86.0,
        };

        let dot_color = if slot.empty {
            Color32::from_rgb(58, 62, 70)
        } else if let Some([r, g, b]) = slot.color {
            Color32::from_rgb(r, g, b)
        } else if active {
            theme::OK
        } else {
            theme::CYAN
        };

        let fill = if dirty {
            Color32::from_rgb(62, 34, 36)
        } else if active {
            Color32::from_rgb(38, 56, 46)
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if dirty {
            Stroke::new(1.3_f32, theme::ERR)
        } else if active {
            Stroke::new(1.2_f32, theme::OK)
        } else {
            Stroke::NONE
        };
        let title_col = if dirty {
            theme::ERR
        } else if slot.empty {
            theme::MUTED
        } else {
            theme::TEXT
        };

        let (rect, _) = ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
        let row_id = ui.make_persistent_id(("unified_slot_row", slot.index));
        let sense = if is_renaming {
            Sense::hover()
        } else if touch || !vis.preset_reorder {
            Sense::click()
        } else {
            Sense::click_and_drag()
        };

        let base_tip = if vis.preset_reorder {
            "Click to play · Double-click to rename · Drag to reorder · Right-click: Notes / Duplicate / Export / Import / Map Key or MIDI"
        } else {
            "Click to play · Right-click: Map Key or MIDI"
        };
        let hover_tip = if slot.notes.trim().is_empty() {
            base_tip.to_string()
        } else {
            format!("{}\n\n{base_tip}", slot.notes.trim())
        };
        let resp = ui.interact(rect, row_id, sense).on_hover_text(hover_tip);

        let top_cy = rect.top() + if touch { 23.0 } else { 14.0 };
        if vis.preset_reorder && !is_renaming {
            resp.dnd_set_drag_payload(DraggedPresetSlot(slot.index));
            if resp.dragged() {
                crate::rig::drag_ghost(ui, display_idx as usize, &slot.name, dot_color);
            }
            if let Some(d) = resp.dnd_release_payload::<DraggedPresetSlot>() {
                if d.0 != slot.index {
                    drop_move = Some((d.0, slot.index));
                }
            }
        }
        let dnd_hover = vis.preset_reorder
            && resp
                .dnd_hover_payload::<DraggedPresetSlot>()
                .is_some_and(|d| d.0 != slot.index);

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
            painter.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.8_f32, theme::TEXT),
                egui::StrokeKind::Inside,
            );
        } else if stroke != Stroke::NONE {
            painter.rect_stroke(rect, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);
        }

        // LED / status dot + slot number
        painter.circle_filled(pos2(rect.left() + 12.0, top_cy), 4.2, dot_color);
        painter.text(
            pos2(rect.left() + 22.0, top_cy),
            egui::Align2::LEFT_CENTER,
            format!("{display_idx:02}"),
            egui::FontId::monospace(11.0),
            if dirty { theme::ERR } else { theme::MUTED },
        );

        let title_left = rect.left() + 42.0;
        let target = UnifiedTarget::Preset(slot.index);
        let map_info = controls.mapping_info(&target);

        if is_renaming {
            let edit_rect = egui::Rect::from_min_max(
                pos2(title_left - 2.0, top_cy - 11.0),
                pos2((rect.right() - 6.0).max(title_left + 20.0), top_cy + 11.0),
            );
            let mut commit = None;
            let mut cancel = false;
            if let Some((_, draft, just_opened)) = self.renaming_slot.as_mut() {
                let r = ui.put(
                    edit_rect,
                    egui::TextEdit::singleline(draft)
                        .font(egui::FontId::proportional(12.5))
                        .char_limit(48),
                );
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                if *just_opened {
                    r.request_focus();
                    *just_opened = false;
                } else if esc {
                    cancel = true;
                } else if enter || r.lost_focus() {
                    commit = Some(draft.trim().to_string());
                }
            }
            if let Some(new_name) = commit {
                if !new_name.is_empty() {
                    pending_cmds.push(DeviceCommand::RenamePreset {
                        slot: slot.index,
                        name: new_name,
                    });
                }
                self.renaming_slot = None;
            } else if cancel {
                self.renaming_slot = None;
            }
        } else {
            let mut title_right = rect.right() - if touch { 42.0 } else { 8.0 };
            let used = crate::widgets::paint_mapping_badges(
                painter,
                pos2(title_right, top_cy),
                true,
                map_info.key.as_deref(),
                map_info.midi.as_deref(),
            );
            if used > 0.0 {
                title_right = (title_right - used - 4.0).max(title_left);
            }
            if !slot.notes.trim().is_empty() {
                painter.text(
                    pos2(title_right, top_cy),
                    egui::Align2::RIGHT_CENTER,
                    "✎",
                    egui::FontId::proportional(11.5),
                    theme::MUTED,
                );
                title_right = (title_right - 14.0).max(title_left);
            }
            let display_title = if slot.empty {
                format!("Slot {display_idx} (Empty)")
            } else if dirty {
                format!("{} *", slot.name)
            } else if slot.name.trim().is_empty() {
                format!("Preset {display_idx}")
            } else {
                slot.name.clone()
            };
            let title_rect = egui::Rect::from_min_max(
                pos2(title_left, top_cy - 11.0),
                pos2(title_right, top_cy + 11.0),
            );
            let mut job = egui::text::LayoutJob::simple_singleline(
                display_title,
                egui::FontId::proportional(12.5),
                title_col,
            );
            job.wrap.max_width = title_rect.width().max(10.0);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            job.wrap.overflow_character = Some('…');
            let galley = painter.layout_job(job);
            painter.galley(
                pos2(title_rect.left(), top_cy - galley.size().y * 0.5),
                galley,
                title_col,
            );
        }

        // Inline Unsaved Save / Reset strip directly inside the dirty row (exact ToneX One v1.4.90 style).
        let mut row_action_clicked = false;
        if dirty && vis.preset_save {
            let bot_cy = rect.bottom() - if touch { 22.0 } else { 14.0 };
            ui.painter().text(
                pos2(rect.left() + 10.0, bot_cy),
                egui::Align2::LEFT_CENTER,
                "Unsaved",
                egui::FontId::proportional(10.5),
                theme::ERR,
            );
            let (btn_h, reset_w, save_w, btn_text) = if touch {
                (34.0, 76.0, 72.0, 13.5)
            } else {
                (20.0, 52.0, 48.0, 11.0)
            };
            let reset_rect = egui::Rect::from_min_size(
                pos2(rect.right() - 8.0 - reset_w, bot_cy - btn_h * 0.5),
                vec2(reset_w, btn_h),
            );
            let save_rect = egui::Rect::from_min_size(
                pos2(reset_rect.left() - 6.0 - save_w, bot_cy - btn_h * 0.5),
                vec2(save_w, btn_h),
            );
            if ui
                .put(
                    save_rect,
                    egui::Button::new(
                        RichText::new("Save")
                            .size(btn_text)
                            .strong()
                            .color(theme::OK),
                    )
                    .small(),
                )
                .on_hover_text("Save current edits to this preset (Ctrl+S)")
                .clicked()
            {
                pending_cmds.push(DeviceCommand::SavePreset(slot.index));
                row_action_clicked = true;
            }
            if ui
                .put(
                    reset_rect,
                    egui::Button::new(
                        RichText::new("Reset").size(btn_text).color(theme::WARN),
                    )
                    .small(),
                )
                .on_hover_text("Discard unsaved edits and revert to saved preset")
                .clicked()
            {
                pending_cmds.push(DeviceCommand::RevertPreset);
                row_action_clicked = true;
            }
        }

        if touch && !is_renaming {
            let more_rect = egui::Rect::from_center_size(
                pos2(rect.right() - 20.0, top_cy),
                vec2(36.0, 40.0),
            );
            let more = crate::adaptive::more_button_over(ui, more_rect, ("u_slot_more", slot.index));
            if more.clicked() {
                crate::adaptive::open_context_menu(&resp, more.rect.left_bottom());
                row_action_clicked = true;
            }
        }

        if !is_renaming && !row_action_clicked {
            if vis.preset_rename && resp.double_clicked() {
                self.renaming_slot = Some((slot.index, slot.name.clone(), true));
            } else if resp.clicked() && !active {
                pending_cmds.push(DeviceCommand::SelectPreset(slot.index));
            }
        }

        // Right-click / long-press / touch ⋯ context menu
        if let Some(act) = crate::mapping::attach_mapping_menu(&resp, &map_info, |ui| {
            ui.set_min_width(205.0);
            if vis.preset_rename && ui.button("Rename").clicked() {
                self.renaming_slot = Some((slot.index, slot.name.clone(), true));
                ui.close_menu();
            }
            if vis.preset_notes
                && ui
                    .button("Notes...")
                    .on_hover_text("Song, pickup, capo, or live cues (shown in Stage view)")
                    .clicked()
            {
                self.notes_modal = Some((slot.index, slot.name.clone(), slot.notes.clone()));
                ui.close_menu();
            }
            if is_unlimited {
                if ui
                    .button("Duplicate")
                    .on_hover_text("Insert a copy right after this preset")
                    .clicked()
                {
                    pending_cmds.push(DeviceCommand::DuplicatePreset {
                        from: slot.index,
                        to: None,
                    });
                    ui.close_menu();
                }
            } else if vis.preset_save
                && ui
                    .button("Duplicate to Slot...")
                    .on_hover_text("Copy this preset into another slot")
                    .clicked()
            {
                let next_slot = ((slot.index as usize + 1) % total_slots.max(1)) as u16;
                self.duplicate_modal = Some((slot.index, next_slot));
                ui.close_menu();
            }
            if vis.preset_save && ui.button("Save Current Rig Here").clicked() {
                pending_cmds.push(DeviceCommand::SavePreset(slot.index));
                ui.close_menu();
            }
            if is_unlimited {
                if ui
                    .add_enabled(
                        total_slots > 1,
                        egui::Button::new(RichText::new("Delete").color(theme::ERR)),
                    )
                    .on_disabled_hover_text("The last preset in a setlist stays")
                    .clicked()
                {
                    pending_cmds.push(DeviceCommand::ClearPreset(slot.index));
                    ui.close_menu();
                }
            } else if vis.preset_clear_slot {
                let can_clear = slot.index > 0 && !slot.empty;
                let btn = ui
                    .add_enabled(can_clear, egui::Button::new("Clear Preset..."))
                    .on_hover_text("Empty this slot so footswitch stepping skips it");
                if btn.clicked() {
                    self.clear_modal = Some((slot.index, slot.name.clone()));
                    ui.close_menu();
                }
            }

            ui.separator();
            if ui
                .button("Export Preset... (.orpreset)")
                .on_hover_text("Export this preset with embedded NAM captures & Cab IRs")
                .clicked()
            {
                pending_files.push(SidebarFileAction::ExportPreset {
                    slot: slot.index,
                    suggested_name: if slot.name.trim().is_empty() {
                        format!("Preset_{:02}", slot.index + 1)
                    } else {
                        slot.name.clone()
                    },
                });
                ui.close_menu();
            }
            if ui
                .button("Import Preset Here...")
                .on_hover_text("Import a shared .orpreset or legacy .txpreset into this slot")
                .clicked()
            {
                pending_files.push(SidebarFileAction::ImportPreset {
                    slot: Some(slot.index),
                });
                ui.close_menu();
            }
            ui.separator();
        }) {
            let lbl = target.label(Some(st));
            pending_mapping_picks.push((target, lbl, act));
        }

        drop_move
    }

    /// Draw centered Notes, Duplicate-to-Slot, and Clear-Slot modals.
    pub fn show_modals(
        &mut self,
        ctx: &egui::Context,
        st: &RigState,
        pending_cmds: &mut Vec<DeviceCommand>,
    ) {
        // 1. Notes modal
        if let Some((slot_idx, slot_name, mut draft)) = self.notes_modal.take() {
            let mut open = true;
            let mut keep = true;
            let title = if slot_name.trim().is_empty() {
                format!("Notes · Slot {:02}", slot_idx + 1)
            } else {
                format!("Notes · {:02} {slot_name}", slot_idx + 1)
            };
            egui::Window::new(title)
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .default_width(crate::adaptive::dialog_width(ctx, 420.0))
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(
                            "Song title, tuning, capo, pickup position, or cues (shown large in Stage view):",
                        )
                        .size(11.5)
                        .color(theme::MUTED),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut draft)
                            .desired_rows(6)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("Save Notes").strong().color(theme::OK))
                            .clicked()
                        {
                            pending_cmds.push(DeviceCommand::SetPresetNotes {
                                slot: slot_idx,
                                notes: draft.clone(),
                            });
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if open && keep {
                self.notes_modal = Some((slot_idx, slot_name, draft));
            }
        }

        // 2. Duplicate-to-Slot modal
        if let Some((from_slot, mut target_slot)) = self.duplicate_modal.take() {
            let mut open = true;
            let mut keep = true;
            egui::Window::new(format!("Duplicate Slot {:02}", from_slot + 1))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .default_width(crate::adaptive::dialog_width(ctx, 340.0))
                .show(ctx, |ui| {
                    ui.label("Choose the destination slot:");
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for s in &st.presets.slots {
                                if s.index == from_slot {
                                    continue;
                                }
                                let lbl = if s.empty {
                                    format!("{:02}  (Empty)", s.index + 1)
                                } else {
                                    format!("{:02}  {}", s.index + 1, s.name)
                                };
                                ui.selectable_value(&mut target_slot, s.index, lbl);
                            }
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("Duplicate").strong().color(theme::OK))
                            .clicked()
                        {
                            pending_cmds.push(DeviceCommand::DuplicatePreset {
                                from: from_slot,
                                to: Some(target_slot),
                            });
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if open && keep {
                self.duplicate_modal = Some((from_slot, target_slot));
            }
        }

        // 3. Clear-Slot confirmation modal
        if let Some((slot_idx, slot_name)) = self.clear_modal.take() {
            let mut open = true;
            let mut keep = true;
            egui::Window::new(format!("Clear Slot {:02}?", slot_idx + 1))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .default_width(crate::adaptive::dialog_width(ctx, 360.0))
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Empty slot {:02} (\"{}\")? The footswitch will skip it until you save or import a preset there.",
                        slot_idx + 1,
                        if slot_name.trim().is_empty() { "Unnamed" } else { slot_name.as_str() }
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("Clear Slot").strong().color(theme::ERR))
                            .clicked()
                        {
                            pending_cmds.push(DeviceCommand::ClearPreset(slot_idx));
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if open && keep {
                self.clear_modal = Some((slot_idx, slot_name));
            }
        }
    }
}
