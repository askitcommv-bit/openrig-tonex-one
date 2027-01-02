//! Windows over the rig screen that are the same for every pedal: a preset's notes, picking the
//! slot a preset is duplicated to or swapped with, and asking before something is replaced.

use crate::adaptive::{self, FitWidth};
use crate::platform::prompt::TextPrompt;
use crate::text_field::{native_edit, NativeEdit, TextField};
use crate::theme;
use eframe::egui::{self, vec2, Color32, Key, RichText, Stroke};

/// How a dialog was closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<T> {
    Cancel,
    Done(T),
}

const NOTES_LEN: usize = 2000;
const NOTES_HINT: &str = "e.g. Capo 2 · neck pickup · solo after the 2nd chorus";

/// The editor for a preset's notes (`draft`). `preset` names it ("02 \"Clean\""), `about` says
/// where the notes are kept. Call it every frame while it is open; `Some` closes it.
pub fn notes_dialog(ctx: &egui::Context, id: egui::Id, preset: &str, about: &str, draft: &mut String) -> Option<Answer<String>> {
    let title = format!("Notes · {preset}");
    let done = |text: &str| Answer::Done(text.trim_end().to_string());
    // Android: the whole edit in the system's text dialog (every keyboard); no egui window.
    let native = native_edit(ctx, id.with("prompt"), || {
        TextPrompt::new("", title.as_str(), draft.as_str()).hint(NOTES_HINT).multiline(true).max_len(NOTES_LEN as u32)
    });
    match native {
        NativeEdit::Unavailable => {}
        NativeEdit::Waiting => return None,
        NativeEdit::Done(answer) => return Some(answer.map_or(Answer::Cancel, |notes| done(&notes))),
    }
    let mut answer = None;
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width(adaptive::dialog_width(ui.ctx(), 460.0));
        ui.heading(title.as_str());
        ui.add_space(4.0);
        ui.label(RichText::new(about).size(11.5).color(theme::MUTED));
        ui.add_space(6.0);
        // Only reached where there's no native prompt (desktop): there `TextField` is this `TextEdit`.
        let r = TextField::multiline(draft)
            .title(title.as_str())
            .hint(NOTES_HINT)
            .char_limit(NOTES_LEN)
            .with(|te| te.desired_width(f32::INFINITY).desired_rows(8))
            .show(ui)
            .response;
        if !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Save").strong().color(theme::OK)).clicked() {
                answer = Some(done(draft));
            }
            if ui.button("Cancel").clicked() {
                answer = Some(Answer::Cancel);
            }
        });
    });
    // Esc cancels; a stray click beside the dialog doesn't throw the typing away. (Read Esc before
    // `should_close`, which consumes it.)
    let esc = ctx.input(|i| i.key_pressed(Key::Escape));
    answer.or_else(|| (modal.should_close() && esc).then_some(Answer::Cancel))
}

/// Setlists up to this long show whole, without the filter.
const SHORT_SET_LIST: usize = 16;

/// Where a preset is being duplicated to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DuplicateTo {
    pub name: String,
    pub set_list: usize,
    pub filter: String,
}

/// What a [`SlotDialog`] shows: one of the set lists, and the slots that match the filter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotSearch {
    pub set_list: usize,
    pub filter: String,
}

/// One slot to pick in a [`DuplicateDialog`] or [`SlotDialog`].
#[derive(Debug, Clone)]
pub struct SlotChoice {
    /// The slot as the pedal counts it: "02", "1B".
    pub number: String,
    /// What is in it.
    pub shown: String,
    pub outline: Option<Color32>,
    pub muted: bool,
    /// Not the slot the preset comes from.
    pub enabled: bool,
}

impl SlotChoice {
    fn matches(&self, filter: &str) -> bool {
        let q = filter.trim().to_lowercase();
        self.number.to_lowercase().contains(&q) || self.shown.to_lowercase().contains(&q)
    }
}

/// The parts of the duplicate dialog that stay the same while it is open.
pub struct DuplicateDialog<'a> {
    pub id: egui::Id,
    /// "Duplicate Slot 02 \"Clean\" to…"
    pub heading: &'a str,
    pub about: &'a str,
    pub name_len: usize,
    pub set_lists: &'a [String],
}

impl DuplicateDialog<'_> {
    /// Call it every frame while it is open; `Some` closes it, with the picked slot of
    /// `to.set_list`. `slots` lists what is in a set list.
    pub fn show(&self, ctx: &egui::Context, to: &mut DuplicateTo, slots: impl FnOnce(usize) -> Vec<SlotChoice>) -> Option<Answer<usize>> {
        let window = SlotDialog { id: self.id, heading: self.heading, about: self.about, set_lists: self.set_lists };
        window.show_with(ctx, Some((&mut to.name, self.name_len)), &mut to.set_list, &mut to.filter, slots)
    }
}

/// Picks one slot in any set list: "Swap 1B \"Clean\" with…"
pub struct SlotDialog<'a> {
    pub id: egui::Id,
    pub heading: &'a str,
    /// What picking a slot does.
    pub about: &'a str,
    pub set_lists: &'a [String],
}

impl SlotDialog<'_> {
    /// Call it every frame while it is open; `Some` closes it, with the picked slot of
    /// `at.set_list`. `slots` lists what is in a set list.
    pub fn show(&self, ctx: &egui::Context, at: &mut SlotSearch, slots: impl FnOnce(usize) -> Vec<SlotChoice>) -> Option<Answer<usize>> {
        self.show_with(ctx, None, &mut at.set_list, &mut at.filter, slots)
    }

    /// `name`: the new name to ask for, and how long it can be.
    fn show_with(
        &self,
        ctx: &egui::Context,
        name: Option<(&mut String, usize)>,
        set_list: &mut usize,
        filter: &mut String,
        slots: impl FnOnce(usize) -> Vec<SlotChoice>,
    ) -> Option<Answer<usize>> {
        let mut answer = None;
        let modal = egui::Modal::new(self.id).show(ctx, |ui| {
            ui.set_width(adaptive::dialog_width(ui.ctx(), 520.0));
            ui.heading(self.heading);
            ui.add_space(6.0);
            // On a phone two lines, each label beside its field.
            let compact = crate::layout::get(ui.ctx()).compact();
            match name {
                Some((name, len)) if compact => {
                    ui.horizontal(|ui| name_field(ui, name, len));
                    ui.horizontal(|ui| self.pick_set_list(ui, set_list));
                }
                Some((name, len)) => {
                    ui.horizontal(|ui| {
                        name_field(ui, name, len);
                        ui.add_space(8.0);
                        self.pick_set_list(ui, set_list);
                    });
                }
                None => {
                    ui.horizontal(|ui| self.pick_set_list(ui, set_list));
                }
            }
            ui.add_space(8.0);
            ui.label(RichText::new(self.about).size(11.5).color(theme::MUTED));
            ui.add_space(6.0);
            let slots = slots(*set_list);
            let picked = pick_slot(ui, &slots, filter);
            answer = picked.map(Answer::Done);
            ui.add_space(8.0);
            if ui.button("Cancel").clicked() {
                answer = Some(Answer::Cancel);
            }
        });
        answer.or_else(|| modal.should_close().then_some(Answer::Cancel))
    }

    fn pick_set_list(&self, ui: &mut egui::Ui, set_list: &mut usize) {
        ui.label("Setlist:");
        crate::widgets::dynamic_combo_box(ui, "duplicate_set_list", self.set_lists.len())
            .selected_text(self.set_lists.get(*set_list).map_or("", String::as_str))
            .fit_width(ui, 140.0)
            .show_ui(ui, |ui| {
                for (i, name) in self.set_lists.iter().enumerate() {
                    ui.selectable_value(set_list, i, name);
                }
            });
    }
}

fn name_field(ui: &mut egui::Ui, name: &mut String, len: usize) {
    ui.label("New Name:");
    let width = ui.available_width().min(220.0);
    TextField::singleline(name).title("New name").char_limit(len).with(|te| te.desired_width(width)).show(ui);
}

/// Asks before something is replaced.
pub struct ConfirmDialog<'a> {
    pub id: egui::Id,
    /// "Import setlist \"Gig\"?"
    pub heading: &'a str,
    /// What the button does: "Replace 12 presets".
    pub confirm: &'a str,
    /// Why it can't be done yet, if so.
    pub blocked: Option<&'a str>,
}

impl ConfirmDialog<'_> {
    /// Call it every frame while it is open; `Some` closes it. `about` says what happens.
    pub fn show(&self, ctx: &egui::Context, about: impl FnOnce(&mut egui::Ui)) -> Option<Answer<()>> {
        let mut answer = None;
        let modal = egui::Modal::new(self.id).show(ctx, |ui| {
            ui.set_width(adaptive::dialog_width(ui.ctx(), 460.0));
            ui.heading(RichText::new(self.heading).color(theme::WARN));
            ui.add_space(6.0);
            about(ui);
            if let Some(why) = self.blocked {
                ui.add_space(6.0);
                ui.label(RichText::new(why).color(theme::MUTED));
            }
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                let confirm = egui::Button::new(RichText::new(self.confirm).strong().color(theme::WARN));
                if ui.add_enabled(self.blocked.is_none(), confirm).clicked() {
                    answer = Some(Answer::Done(()));
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        answer.or_else(|| modal.should_close().then_some(Answer::Cancel))
    }
}

fn pick_slot(ui: &mut egui::Ui, slots: &[SlotChoice], filter: &mut String) -> Option<usize> {
    if slots.len() > SHORT_SET_LIST {
        let filter_w = ui.available_width();
        TextField::singleline(filter)
            .title("Filter slots")
            .hint("Filter slots (name or number)...")
            .with(|te| te.desired_width(filter_w))
            .show(ui);
        ui.add_space(4.0);
    } else {
        filter.clear();
    }
    let shown: Vec<(usize, &SlotChoice)> = slots.iter().enumerate().filter(|(_, s)| s.matches(filter)).collect();
    // A phone: one column of finger-sized slots that scrolls.
    let compact = crate::layout::get(ui.ctx()).compact();
    let cols = if compact { 1 } else { 2 };
    let slot_w = if compact { ui.available_width() } else { 246.0 };
    // What is around the list needs about 280 points; a phone on its side leaves two rows.
    let max_h = (ui.ctx().screen_rect().height() - 280.0).clamp(96.0, 480.0);
    let mut picked = None;
    let list = egui::ScrollArea::vertical().id_salt("duplicate_slots").max_height(max_h).auto_shrink([false, true]);
    // At its full height at once: it would grow frame by frame, away under the pointer.
    list.min_scrolled_height(max_h).show(ui, |ui| {
        if shown.is_empty() {
            ui.label(RichText::new("No matching slots").color(theme::MUTED));
            return;
        }
        egui::Grid::new("duplicate_grid").num_columns(cols).spacing([8.0, 6.0]).show(ui, |ui| {
            for row in shown.chunks(cols) {
                for (index, slot) in row {
                    let color = if slot.muted || !slot.enabled { theme::MUTED } else { theme::TEXT };
                    let text = RichText::new(format!("{}  {}", slot.number, slot.shown)).color(color);
                    let outline = slot.outline.unwrap_or(Color32::from_rgb(55, 58, 66));
                    let button = egui::Button::new(text).min_size(vec2(slot_w, 26.0)).stroke(Stroke::new(1.0_f32, outline));
                    if ui.add_enabled(slot.enabled, button).clicked() {
                        picked = Some(*index);
                    }
                }
                ui.end_row();
            }
        });
    });
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dialog's place in the window, frame by frame while it opens.
    #[test]
    fn a_long_list_opens_at_its_place_and_size() {
        let ctx = egui::Context::default();
        let set_lists = ["One".to_string()];
        let dialog = SlotDialog { id: egui::Id::new("test"), heading: "Swap", about: "", set_lists: &set_lists };
        let slot = |i: usize| SlotChoice { number: i.to_string(), shown: "Clean".into(), outline: None, muted: false, enabled: true };
        let mut at = SlotSearch::default();
        let mut frame = || {
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let _ = ctx.run(input, |ctx| _ = dialog.show(ctx, &mut at, |_| (0..64).map(slot).collect()));
            ctx.memory(|m| m.area_rect(dialog.id))
        };
        frame();
        let opened = frame();
        assert!(opened.is_some());
        for _ in 0..20 {
            assert_eq!(frame(), opened);
        }
    }

    #[test]
    fn slots_are_found_by_name_or_number() {
        let slot = |number: &str, shown: &str| SlotChoice {
            number: number.into(),
            shown: shown.into(),
            outline: None,
            muted: false,
            enabled: true,
        };
        for filter in ["", "clean", " TWIN ", "42"] {
            assert!(slot("142", "Clean Twin").matches(filter), "{filter:?}");
        }
        assert!(slot("05", "Ambient").matches("05") && slot("05", "Ambient").matches("5"));
        assert!(slot("2B", "Ambient").matches("2b"));
        assert!(!slot("142", "Clean Twin").matches("metal"));
    }
}
