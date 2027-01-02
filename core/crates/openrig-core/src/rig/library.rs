//! The setlist sidebar's preset rows, the same in every OpenRig app: a colour dot, the number, the
//! name (scrolling on hover when it is long), key / MIDI badges, and, while the preset has unsaved
//! edits, a red second line with Save and Reset. Double-click renames in place. On touch the rows
//! are finger-sized and end in ⋯ (the row's right-click menu) and ⠿ (drags the row, so a swipe on
//! the rest of it scrolls the list).
//!
//! The app owns the list (scrolling, drag and drop, context menus) and the rename draft; a row only
//! draws itself and says what was clicked.

use crate::adaptive;
use crate::icons::{self, Icon};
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

/// What a device can store of a name. Fields hold to it while the player types, so nothing is cut
/// off later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameLimit {
    pub chars: usize,
    /// Only plain letters, digits and signs: no accents, no emoji.
    pub ascii: bool,
}

impl Default for NameLimit {
    fn default() -> Self {
        Self { chars: 64, ascii: false }
    }
}

impl NameLimit {
    /// Takes out of `text` what the device can't store.
    pub fn apply(self, text: &mut String) {
        if self.ascii {
            text.retain(|c| c == ' ' || c.is_ascii_graphic());
        }
        if let Some((end, _)) = text.char_indices().nth(self.chars) {
            text.truncate(end);
        }
    }
}

/// An in-place rename, kept by the app between frames.
#[derive(Debug, Clone, Default)]
pub struct RenameDraft {
    pub text: String,
    /// Set when the rename starts: the field takes focus on the first frame.
    pub just_opened: bool,
    limit: NameLimit,
}

impl RenameDraft {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            just_opened: true,
            limit: NameLimit::default(),
        }
    }

    pub fn within(self, limit: NameLimit) -> Self {
        Self { limit, ..self }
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
    /// Touch: the ⠿ handle, which takes the drag in the row's place.
    grip: Option<egui::Response>,
    pub save: bool,
    pub reset: bool,
    pub rename: Option<RenameOutcome>,
}

impl PresetRowResponse {
    /// What starts a drag of this row: the row itself, or its handle on touch.
    pub fn drag_source(&self) -> &egui::Response {
        self.grip.as_ref().unwrap_or(&self.row)
    }
}

/// The row's sizes for mouse and for finger.
struct Sizes {
    h: f32,
    h_dirty: f32,
    /// From the top edge to the middle of the name.
    name_y: f32,
    /// From the bottom edge to the middle of the Save / Reset line.
    save_y: f32,
    /// What ⋯ and ⠿ take at the right.
    name_right: f32,
    button_h: f32,
    save_w: f32,
    reset_w: f32,
    button_text: f32,
}

const MOUSE: Sizes =
    Sizes { h: 28.0, h_dirty: 56.0, name_y: 14.0, save_y: 15.0, name_right: 8.0, button_h: 20.0, save_w: 50.0, reset_w: 54.0, button_text: 11.0 };
const TOUCH: Sizes =
    Sizes { h: 48.0, h_dirty: 92.0, name_y: 24.0, save_y: 24.0, name_right: 78.0, button_h: 36.0, save_w: 76.0, reset_w: 80.0, button_text: 14.0 };

/// The field over a preset list that filters it, with a button to empty it.
pub fn preset_filter(ui: &mut egui::Ui, filter: &mut String, hint: &str, width: f32) {
    let layout = crate::layout::get(ui.ctx());
    let row_h = if layout.touch { layout.target().max(24.0) } else { 24.0 };
    let gap = 4.0_f32;
    let total_w = width.max(48.0);
    let clear_w = if layout.touch {
        row_h.min((total_w * 0.4).max(24.0))
    } else {
        24.0
    };
    let has_text = !filter.is_empty();
    let field_w = if has_text {
        (total_w - clear_w - gap).max(0.0)
    } else {
        total_w
    };
    ui.allocate_ui_with_layout(
        vec2(total_w, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_max_width(total_w);
            ui.spacing_mut().item_spacing.x = gap;
            crate::text_field::TextField::singleline(filter)
                .title("Filter presets")
                .hint(hint)
                .with(|te| {
                    te.desired_width((field_w - 8.0).max(0.0))
                        .vertical_align(egui::Align::Center)
                })
                .show_sized(ui, vec2(field_w, row_h));
            if has_text {
                let saved_pad = ui.spacing().button_padding;
                ui.spacing_mut().button_padding = vec2(4.0, 2.0);
                let clicked = ui
                    .add_sized(vec2(clear_w, row_h), egui::Button::new("×"))
                    .on_hover_text("Show every preset")
                    .clicked();
                ui.spacing_mut().button_padding = saved_pad;
                if clicked {
                    filter.clear();
                }
            }
        },
    );
}

/// Draws one row `width` wide. `rename` = the draft while this row is being renamed.
pub fn preset_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    row: &PresetRow<'_>,
    rename: Option<&mut RenameDraft>,
) -> PresetRowResponse {
    preset_row_with_notes(ui, id_salt, width, row, "", rename)
}

/// [`preset_row`] for a preset the player wrote `notes` for: a ✎ says so, and the hover shows them.
pub fn preset_row_with_notes(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    row: &PresetRow<'_>,
    notes: &str,
    rename: Option<&mut RenameDraft>,
) -> PresetRowResponse {
    let notes = notes.trim();
    let renaming = rename.is_some();
    let touch = crate::layout::get(ui.ctx()).touch;
    let size = if touch { TOUCH } else { MOUSE };
    let title = if row.name.is_empty() {
        row.placeholder.to_string()
    } else {
        row.name.to_string()
    };
    let fill = if row.dirty {
        Color32::from_rgb(62, 34, 36)
    } else if row.active {
        Color32::from_rgb(38, 56, 46)
    } else if row.selected {
        Color32::from_rgb(42, 46, 56)
    } else {
        Color32::TRANSPARENT
    };
    // The preset that plays keeps its green outline while it has unsaved edits.
    let stroke = if row.dirty && row.active {
        Stroke::new(2.0_f32, theme::OK)
    } else if row.dirty {
        Stroke::new(1.3_f32, theme::ERR)
    } else if row.active {
        Stroke::new(1.2_f32, theme::OK)
    } else if row.selected {
        Stroke::new(1.0_f32, Color32::from_rgb(110, 145, 220))
    } else {
        Stroke::NONE
    };
    let title_col = if row.dirty {
        theme::ERR
    } else if row.empty {
        theme::MUTED
    } else {
        theme::TEXT
    };
    let shown = if row.dirty {
        format!("{title} *")
    } else {
        title
    };
    let h = if row.dirty { size.h_dirty } else { size.h };

    // The row's own sense sits under the Save / Reset buttons and the rename field, so they get the
    // pointer first.
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let id = ui.make_persistent_id(("openrig_preset_row", id_salt));
    let sense = if renaming {
        Sense::hover()
    } else if touch {
        Sense::click()
    } else {
        Sense::click_and_drag()
    };
    let resp = ui.interact(rect, id, sense);
    let hover = match (notes, row.hover) {
        ("", tip) => tip.to_string(),
        (notes, "") => notes.to_string(),
        (notes, tip) => format!("{notes}\n\n{tip}"),
    };
    let resp = if renaming || hover.is_empty() {
        resp
    } else {
        resp.on_hover_text(hover)
    };

    let bg = if fill == Color32::TRANSPARENT && resp.hovered() {
        theme::CARD_HOVER
    } else {
        fill
    };
    let painter = ui.painter().clone();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(
            rect,
            CornerRadius::same(6),
            stroke,
            egui::StrokeKind::Inside,
        );
    }

    let top_cy = rect.top() + size.name_y;
    let grip = (touch && !renaming).then(|| {
        let more = egui::Rect::from_center_size(pos2(rect.right() - 54.0, top_cy), vec2(40.0, 44.0));
        let more = adaptive::more_button_over(ui, more, id.with("more"));
        if more.clicked() {
            adaptive::open_context_menu(&resp, more.rect.left_bottom());
        }
        let grip = egui::Rect::from_center_size(pos2(rect.right() - 17.0, top_cy), vec2(34.0, 44.0));
        let grip = ui.interact(grip, id.with("grip"), Sense::drag());
        let color = if grip.dragged() { theme::TEXT } else { theme::MUTED };
        icons::paint_sized(&painter, grip.rect, Icon::Grip, color, 16.0);
        grip
    });
    painter.circle_filled(
        pos2(rect.left() + 13.0, top_cy),
        4.5,
        if row.empty {
            Color32::from_rgb(55, 58, 64)
        } else {
            row.dot
        },
    );
    painter.text(
        pos2(rect.left() + 24.0, top_cy),
        egui::Align2::LEFT_CENTER,
        format!("{:02}", row.number),
        egui::FontId::monospace(11.0),
        if row.dirty { theme::ERR } else { theme::MUTED },
    );
    let title_left = rect.left() + 44.0;

    let mut out = PresetRowResponse {
        row: resp,
        grip,
        save: false,
        reset: false,
        rename: None,
    };
    if let Some(draft) = rename {
        let edit_rect = egui::Rect::from_min_max(
            pos2(title_left - 2.0, top_cy - 11.0),
            pos2(
                (rect.right() - 6.0).max(title_left + 20.0),
                top_cy + 11.0,
            ),
        );
        let field = crate::text_field::TextField::singleline(&mut draft.text)
            .title("Preset name")
            .hint("Preset name")
            .char_limit(draft.limit.chars)
            .with(|te| {
                te.font(egui::FontId::proportional(12.5))
                    .desired_width((edit_rect.width() - 8.0).max(20.0))
            })
            .show_at(ui, edit_rect);
        draft.limit.apply(&mut draft.text);
        let r = &field.response;
        let (enter, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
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
        let mut title_right = rect.right() - size.name_right;
        let used = crate::widgets::paint_mapping_badges(
            &painter,
            pos2(title_right, top_cy),
            true,
            row.key,
            row.midi,
        );
        if used > 0.0 {
            title_right = (title_right - used - 3.0).max(title_left);
        }
        if !notes.is_empty() {
            painter.text(
                pos2(title_right, top_cy),
                egui::Align2::RIGHT_CENTER,
                "✎",
                egui::FontId::proportional(12.0),
                theme::MUTED,
            );
            title_right = (title_right - 15.0).max(title_left);
        }
        let title_rect = egui::Rect::from_min_max(
            pos2(title_left, top_cy - 11.0),
            pos2(title_right, top_cy + 11.0),
        );
        crate::widgets::paint_scrolling_text(
            ui,
            title_rect,
            &shown,
            egui::FontId::proportional(12.5),
            title_col,
        );
    }

    if row.dirty {
        let bot_cy = rect.bottom() - size.save_y;
        painter.text(
            pos2(rect.left() + 10.0, bot_cy),
            egui::Align2::LEFT_CENTER,
            "Unsaved",
            egui::FontId::proportional(10.5),
            theme::ERR,
        );
        let (btn_h, reset_w, save_w) = (size.button_h, size.reset_w, size.save_w);
        let reset_rect = egui::Rect::from_min_size(
            pos2(rect.right() - 8.0 - reset_w, bot_cy - btn_h * 0.5),
            vec2(reset_w, btn_h),
        );
        let save_rect = egui::Rect::from_min_size(
            pos2(reset_rect.left() - 6.0 - save_w, bot_cy - btn_h * 0.5),
            vec2(save_w, btn_h),
        );
        let save = ui.put(
            save_rect,
            egui::Button::new(RichText::new("Save").size(size.button_text).strong().color(theme::OK))
                .wrap_mode(egui::TextWrapMode::Extend)
                .small(),
        );
        let save = if row.save_hover.is_empty() {
            save
        } else {
            save.on_hover_text(row.save_hover)
        };
        out.save = save.clicked();
        let reset = ui.put(
            reset_rect,
            egui::Button::new(RichText::new("Reset").size(size.button_text).color(theme::WARN))
                .wrap_mode(egui::TextWrapMode::Extend)
                .small(),
        );
        let reset = if row.reset_hover.is_empty() {
            reset
        } else {
            reset.on_hover_text(row.reset_hover)
        };
        out.reset = reset.clicked();
    }
    out
}

/// The floating label that follows the pointer while a row is dragged.
pub fn drag_ghost(ui: &egui::Ui, number: usize, title: &str, color: Color32) {
    let Some(ptr) = ui.ctx().pointer_interact_pos() else {
        return;
    };
    let layer = egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("openrig_preset_drag_ghost"),
    );
    let gp = ui.ctx().layer_painter(layer);
    let g = gp.layout_no_wrap(
        format!("{number:02}  {title}"),
        egui::FontId::proportional(12.0),
        theme::TEXT,
    );
    let r = egui::Rect::from_min_size(ptr + vec2(12.0, 10.0), g.size() + vec2(16.0, 10.0));
    gp.rect_filled(
        r,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(30, 34, 44, 235),
    );
    gp.rect_stroke(
        r,
        CornerRadius::same(6),
        Stroke::new(1.2_f32, color),
        egui::StrokeKind::Inside,
    );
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
                let mut row = PresetRow {
                    number: 1,
                    name: "Clean",
                    placeholder: "",
                    dot: theme::OK,
                    active: true,
                    selected: true,
                    dirty: false,
                    empty: false,
                    key: Some("1"),
                    midi: None,
                    hover: "",
                    save_hover: "",
                    reset_hover: "",
                };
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

    /// One frame with a clean and a dirty row on it, in a window `w` wide with `events`.
    fn frame(ctx: &egui::Context, w: f32, events: Vec<egui::Event>) -> [PresetRowResponse; 2] {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(w, 800.0)));
        let mut rows = None;
        let _ = ctx.run(egui::RawInput { screen_rect, events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let row = PresetRow {
                    number: 1,
                    name: "Clean",
                    placeholder: "",
                    dot: theme::OK,
                    active: true,
                    selected: false,
                    dirty: false,
                    empty: false,
                    key: None,
                    midi: None,
                    hover: "",
                    save_hover: "",
                    reset_hover: "",
                };
                let clean = preset_row(ui, 1, w - 40.0, &row, None);
                clean.row.context_menu(|ui| _ = ui.button("Rename"));
                rows = Some([clean, preset_row(ui, 2, w - 40.0, &PresetRow { dirty: true, ..row }, None)]);
            });
        });
        rows.unwrap()
    }

    fn click(ctx: &egui::Context, w: f32, pos: egui::Pos2) -> [PresetRowResponse; 2] {
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(ctx, w, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, w, vec![button(true)]);
        frame(ctx, w, vec![button(false)])
    }

    #[test]
    fn a_name_keeps_only_what_the_device_can_store() {
        let limit = NameLimit { chars: 6, ascii: true };
        for (typed, stored) in [("Clean", "Clean"), ("Crème brûlée", "Crme b"), ("Lead\t🎸 2", "Lead 2"), ("", "")] {
            let mut text = typed.to_string();
            limit.apply(&mut text);
            assert_eq!(text, stored, "{typed}");
        }
        let mut text = "é".repeat(80);
        NameLimit::default().apply(&mut text);
        assert_eq!(text.chars().count(), 64);
    }

    #[test]
    fn a_row_is_finger_sized_on_touch_and_its_dots_open_the_menu() {
        let ctx = egui::Context::default();
        let [clean, dirty] = frame(&ctx, 400.0, vec![]);
        assert_eq!((clean.row.rect.height(), dirty.row.rect.height()), (28.0, 56.0));
        assert_eq!(clean.drag_source().id, clean.row.id, "a mouse drags the row itself");

        let phone = crate::layout::Layout::classify(vec2(400.0, 800.0), true);
        crate::layout::set(&ctx, phone);
        let [clean, dirty] = frame(&ctx, 400.0, vec![]);
        assert_eq!((clean.row.rect.height(), dirty.row.rect.height()), (48.0, 92.0));
        assert_ne!(clean.drag_source().id, clean.row.id, "a finger drags the handle");
        assert!(!clean.row.context_menu_opened());
        let dots = clean.row.rect.right_center() - vec2(54.0, 0.0);
        let [clean, _] = click(&ctx, 400.0, dots);
        assert!(!clean.row.clicked(), "the dots are not the row");
        assert!(frame(&ctx, 400.0, vec![])[0].row.context_menu_opened());

        let r = dirty.row.rect;
        let ctx = egui::Context::default();
        crate::layout::set(&ctx, phone);
        assert!(click(&ctx, 400.0, pos2(r.right() - 130.0, r.bottom() - 24.0))[1].save);
        assert!(click(&ctx, 400.0, pos2(r.right() - 40.0, r.bottom() - 24.0))[1].reset);
    }

    #[test]
    fn preset_filter_fits_within_width_when_empty_or_filled_on_desktop_and_touch() {
        for (touch, width) in [(false, 112.0_f32), (false, 180.0), (true, 160.0), (true, 76.0)] {
            for initial in ["", "Clean"] {
                let ctx = egui::Context::default();
                crate::theme::apply(&ctx);
                let lay = crate::layout::Layout::classify(vec2(400.0, 800.0), touch);
                crate::layout::set(&ctx, lay);
                let mut filter = initial.to_string();
                let mut outer_rect = egui::Rect::NOTHING;
                let mut used_rect = egui::Rect::NOTHING;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 200.0));
                let out = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let start = ui.cursor().min;
                        let r = ui.horizontal(|ui| {
                            preset_filter(ui, &mut filter, "Filter slots...", width);
                        });
                        used_rect = r.response.rect;
                        outer_rect = egui::Rect::from_min_size(start, vec2(width, if touch { lay.target().max(24.0) } else { 24.0 }));
                    });
                });
                assert!(
                    used_rect.right() <= outer_rect.right() + 0.5,
                    "touch={touch} width={width} initial={initial:?}: used right {:.1} > outer right {:.1}",
                    used_rect.right(),
                    outer_rect.right()
                );
                let mut saw_clear = false;
                for clipped in &out.shapes {
                    if let egui::Shape::Text(t) = &clipped.shape {
                        let vis = t.visual_bounding_rect().intersect(clipped.clip_rect);
                        assert!(
                            vis.right() <= outer_rect.right() + 1.0,
                            "touch={touch} width={width} initial={initial:?}: painted text right {:.1} > outer right {:.1}",
                            vis.right(),
                            outer_rect.right()
                        );
                        if t.galley.job.text == "×" {
                            saw_clear = true;
                            assert!(
                                t.visual_bounding_rect().right() <= outer_rect.right() + 1.0
                                    && t.visual_bounding_rect().right() <= clipped.clip_rect.right() + 1.0,
                                "touch={touch} width={width}: clear button '×' clipped (glyph right {:.1}, outer {:.1}, clip {:.1})",
                                t.visual_bounding_rect().right(),
                                outer_rect.right(),
                                clipped.clip_rect.right()
                            );
                        }
                    }
                }
                assert_eq!(saw_clear, !initial.is_empty(), "touch={touch} width={width}: clear button presence");
            }
        }
    }
}
