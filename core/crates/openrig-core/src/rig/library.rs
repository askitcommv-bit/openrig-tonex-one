//! The setlist sidebar's preset rows, the same in every OpenRig app: a colour dot, the number, the
//! name (scrolling on hover when it is long), key / MIDI badges, and, while the preset has unsaved
//! edits, a red second line with Save and Reset. Double-click renames in place.
//!
//! The app owns the list (scrolling, drag and drop, context menus) and the rename draft; a row only
//! draws itself and says what was clicked.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// One preset row.
pub struct PresetRow<'a> {
    /// Shown as "01", "02"…
    pub number: usize,
    /// The preset's name (empty = `placeholder`).
    pub name: &'a str,
    /// Shown, muted, when `name` is empty, e.g. "Slot 3 (Empty)".
    pub placeholder: &'a str,
    /// The colour dot (the preset's LED colour, or the app's accent).
    pub dot: Color32,
    /// The preset that is playing.
    pub active: bool,
    /// Picked in the list but not playing (apps where those differ).
    pub selected: bool,
    /// Has unsaved edits: the row grows a second line with Save / Reset.
    pub dirty: bool,
    /// Holds nothing yet (muted title, grey dot).
    pub empty: bool,
    /// Keyboard key / MIDI badges, e.g. "1" / "CC 20".
    pub key: Option<&'a str>,
    pub midi: Option<&'a str>,
    pub hover: &'a str,
    pub save_hover: &'a str,
    pub reset_hover: &'a str,
}

/// An in-place rename, kept by the app between frames.
#[derive(Debug, Clone, Default)]
pub struct RenameDraft {
    pub text: String,
    /// Set when the rename starts: the field takes focus on the first frame.
    pub just_opened: bool,
}

impl RenameDraft {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), just_opened: true }
    }
}

/// What happened to a rename this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameOutcome {
    Commit(String),
    Cancel,
}

/// What the user did on a row.
pub struct PresetRowResponse {
    /// The row itself (click, double-click, drag, context menu). Ignore its click when
    /// `save` / `reset` is set.
    pub row: egui::Response,
    pub save: bool,
    pub reset: bool,
    pub rename: Option<RenameOutcome>,
}

const H: f32 = 28.0;
const H_DIRTY: f32 = 56.0;

/// Draws one row `width` wide. `rename` = the draft while this row is being renamed.
pub fn preset_row(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, width: f32, row: &PresetRow<'_>, rename: Option<&mut RenameDraft>) -> PresetRowResponse {
    let renaming = rename.is_some();
    let title = if row.name.is_empty() { row.placeholder.to_string() } else { row.name.to_string() };
    let fill = if row.dirty {
        Color32::from_rgb(62, 34, 36)
    } else if row.active {
        Color32::from_rgb(38, 56, 46)
    } else if row.selected {
        Color32::from_rgb(42, 46, 56)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if row.dirty {
        Stroke::new(1.3_f32, theme::ERR)
    } else if row.active {
        Stroke::new(1.2_f32, theme::OK)
    } else if row.selected {
        Stroke::new(1.0_f32, Color32::from_rgb(110, 145, 220))
    } else {
        Stroke::NONE
    };
    let title_col = if row.dirty { theme::ERR } else if row.empty { theme::MUTED } else { theme::TEXT };
    let shown = if row.dirty { format!("{title} *") } else { title };
    let h = if row.dirty { H_DIRTY } else { H };

    // The row's own sense sits under the Save / Reset buttons and the rename field, so they get the
    // pointer first.
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let id = ui.make_persistent_id(("openrig_preset_row", id_salt));
    let sense = if renaming { Sense::hover() } else { Sense::click_and_drag() };
    let resp = ui.interact(rect, id, sense);
    let resp = if renaming || row.hover.is_empty() { resp } else { resp.on_hover_text(row.hover) };

    let bg = if fill == Color32::TRANSPARENT && resp.hovered() { theme::CARD_HOVER } else { fill };
    let painter = ui.painter().clone();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);
    }

    let top_cy = rect.top() + 14.0;
    painter.circle_filled(pos2(rect.left() + 13.0, top_cy), 4.5, if row.empty { Color32::from_rgb(55, 58, 64) } else { row.dot });
    painter.text(pos2(rect.left() + 24.0, top_cy), egui::Align2::LEFT_CENTER, format!("{:02}", row.number), egui::FontId::monospace(11.0), if row.dirty { theme::ERR } else { theme::MUTED });
    let title_left = rect.left() + 44.0;

    let mut out = PresetRowResponse { row: resp, save: false, reset: false, rename: None };
    if let Some(draft) = rename {
        let edit_rect = egui::Rect::from_min_max(pos2(title_left - 2.0, rect.top() + 3.0), pos2((rect.right() - 6.0).max(title_left + 20.0), rect.top() + 25.0));
        let field = crate::text_field::TextField::singleline(&mut draft.text)
            .title("Preset name")
            .hint("Preset name")
            .char_limit(64)
            .with(|te| te.font(egui::FontId::proportional(12.5)).desired_width((edit_rect.width() - 8.0).max(20.0)))
            .show_at(ui, edit_rect);
        let r = &field.response;
        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if draft.just_opened {
            r.request_focus();
            draft.just_opened = false;
        } else if esc || field.cancelled {
            out.rename = Some(RenameOutcome::Cancel);
        } else if field.prompting {
            // Android's text dialog is up: still renaming.
        } else if enter || field.submitted || r.clicked_elsewhere() || r.lost_focus() {
            out.rename = Some(RenameOutcome::Commit(draft.text.trim().to_string()));
        }
    } else {
        let mut title_right = rect.right() - 8.0;
        let used = crate::widgets::paint_mapping_badges(&painter, pos2(title_right, top_cy), true, row.key, row.midi);
        if used > 0.0 {
            title_right = (title_right - used - 3.0).max(title_left);
        }
        let title_rect = egui::Rect::from_min_max(pos2(title_left, rect.top() + 3.0), pos2(title_right, rect.top() + 25.0));
        crate::widgets::paint_scrolling_text(ui, title_rect, &shown, egui::FontId::proportional(12.5), title_col);
    }

    if row.dirty {
        let bot_cy = rect.bottom() - 15.0;
        painter.text(pos2(rect.left() + 10.0, bot_cy), egui::Align2::LEFT_CENTER, "Unsaved", egui::FontId::proportional(10.5), theme::ERR);
        let (btn_h, reset_w, save_w) = (20.0, 54.0, 50.0);
        let reset_rect = egui::Rect::from_min_size(pos2(rect.right() - 8.0 - reset_w, bot_cy - btn_h * 0.5), vec2(reset_w, btn_h));
        let save_rect = egui::Rect::from_min_size(pos2(reset_rect.left() - 6.0 - save_w, bot_cy - btn_h * 0.5), vec2(save_w, btn_h));
        let save = ui.put(save_rect, egui::Button::new(RichText::new("Save").size(11.0).strong().color(theme::OK)).wrap_mode(egui::TextWrapMode::Extend).small());
        let save = if row.save_hover.is_empty() { save } else { save.on_hover_text(row.save_hover) };
        out.save = save.clicked();
        let reset = ui.put(reset_rect, egui::Button::new(RichText::new("Reset").size(11.0).color(theme::WARN)).wrap_mode(egui::TextWrapMode::Extend).small());
        let reset = if row.reset_hover.is_empty() { reset } else { reset.on_hover_text(row.reset_hover) };
        out.reset = reset.clicked();
    }
    out
}

/// The floating label that follows the pointer while a row is dragged.
pub fn drag_ghost(ui: &egui::Ui, number: usize, title: &str, color: Color32) {
    let Some(ptr) = ui.ctx().pointer_interact_pos() else { return };
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("openrig_preset_drag_ghost"));
    let gp = ui.ctx().layer_painter(layer);
    let g = gp.layout_no_wrap(format!("{number:02}  {title}"), egui::FontId::proportional(12.0), theme::TEXT);
    let r = egui::Rect::from_min_size(ptr + vec2(12.0, 10.0), g.size() + vec2(16.0, 10.0));
    gp.rect_filled(r, CornerRadius::same(6), Color32::from_rgba_unmultiplied(30, 34, 44, 235));
    gp.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.2_f32, color), egui::StrokeKind::Inside);
    gp.galley(r.min + vec2(8.0, 5.0), g, theme::TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dirty_row_is_taller_and_renders_headless() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut row = PresetRow { number: 1, name: "Clean", placeholder: "", dot: theme::OK, active: true, selected: true, dirty: false, empty: false, key: Some("1"), midi: None, hover: "", save_hover: "", reset_hover: "" };
                let a = preset_row(ui, 1, 200.0, &row, None);
                row.dirty = true;
                let b = preset_row(ui, 2, 200.0, &row, None);
                assert!(b.row.rect.height() > a.row.rect.height());
                let mut d = RenameDraft::new("Clean");
                let c = preset_row(ui, 3, 200.0, &row, Some(&mut d));
                assert!(c.rename.is_none() && !d.just_opened);
            });
        });
    }
}
