//! Text fields that can be typed into everywhere. On desktop a [`TextField`] is exactly the egui
//! [`TextEdit`](egui::TextEdit) it wraps. On Android, where NativeActivity gives egui no soft
//! keyboard, it still draws that `TextEdit`, but focusing it (a tap, or the app's own
//! `request_focus`) opens Android's text dialog ([`crate::platform::prompt`]) with the current
//! text; the dialog's OK writes the text back and counts as Enter ([`TextFieldOutput::submitted`]),
//! its Cancel as Escape ([`TextFieldOutput::cancelled`]). While the dialog is up the field reports
//! [`TextFieldOutput::prompting`], so an inline editor that commits when it loses focus waits.
//!
//! ```ignore
//! let out = TextField::singleline(&mut name).title("Preset name").hint("Name").char_limit(24)
//!     .with(|te| te.desired_width(220.0))
//!     .show(ui);
//! if out.submitted { save(&name) }
//! ```
//!
//! [`drag_value`] does the same for an egui `DragValue`'s typed entry (the number pad);
//! [`native_edit`] runs a whole editor (a notes dialog) in the prompt, and [`ask`] /
//! [`take_answer`] ask for text with no field on screen at all.
//!
//! The answers come through the prompt queue under tags of their own; core's shell hands them to
//! their fields each frame ([`route`]), so [`crate::platform::prompt::take_answers`] never sees them.

use crate::platform::prompt::{self, PromptKind, TextPrompt};
use eframe::egui;
use std::ops::RangeInclusive;

const TAG_PREFIX: &str = "openrig.text_field:";
/// An answer nobody picked up within this many passes (about a second) is dropped, so a field
/// that shows up later with the same id doesn't take it.
const ANSWER_PASSES: u64 = 60;

/// Whether a prompt answer's `tag` belongs to a text field here.
pub(crate) fn owns_tag(tag: &str) -> bool {
    tag.starts_with(TAG_PREFIX)
}

fn tag_for(id: egui::Id) -> String {
    format!("{TAG_PREFIX}{}", id.value())
}

#[derive(Clone, Default)]
struct Answer {
    text: Option<String>,
    pass: u64,
}

fn answer_key(id_value: u64) -> egui::Id {
    egui::Id::new(("openrig.text_field.answer", id_value))
}

/// Per field, on Android: whether its dialog is up, and whether it should stay quiet (not reopen
/// on the app's own `request_focus`) until it's tapped again.
#[derive(Clone, Copy, Default)]
struct FieldState {
    pending: bool,
    quiet: bool,
    last_pass: u64,
}

fn state_key(id: egui::Id) -> egui::Id {
    id.with("openrig.text_field.state")
}

/// Hands the native prompt's answers to their fields (egui memory). Core's shell calls it at the
/// start of every frame; the calls here call it too, so an app on its own loop needs nothing.
pub fn route(ctx: &egui::Context) {
    let answers = prompt::take_where(owns_tag);
    if answers.is_empty() {
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        for a in answers {
            if let Ok(v) = a.tag[TAG_PREFIX.len()..].parse::<u64>() {
                d.insert_temp(answer_key(v), Answer { text: a.text, pass });
            }
        }
    });
    ctx.request_repaint();
}

/// Whether text fields here type through the native prompt (Android with core's Java).
pub fn native() -> bool {
    prompt::available()
}

/// Shows the native prompt for `id` (`prompt.tag` is replaced). `false` where there is none
/// (desktop): show an egui field instead.
pub fn ask(id: egui::Id, mut prompt: TextPrompt) -> bool {
    prompt.tag = tag_for(id);
    prompt::request(prompt).is_ok()
}

/// The answer to [`ask`] for `id`, once: `Some(Some(text))` for OK, `Some(None)` for Cancel,
/// `None` while there's none.
pub fn take_answer(ctx: &egui::Context, id: egui::Id) -> Option<Option<String>> {
    route(ctx);
    let a = ctx.data_mut(|d| d.remove_temp::<Answer>(answer_key(id.value())))?;
    (ctx.cumulative_pass_nr() <= a.pass + ANSWER_PASSES).then_some(a.text)
}

/// Where a [`native_edit`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeEdit {
    /// No native prompt here (desktop): show the egui editor.
    Unavailable,
    /// The prompt is up: show nothing of the editor meanwhile.
    Waiting,
    /// The prompt's answer: `Some(text)` for OK, `None` for Cancel. The edit is over.
    Done(Option<String>),
}

/// A whole edit in the native prompt, with no egui field: for an editor whose only content is
/// its text (a notes dialog). Call it every frame while the editor is open; `prompt` is built
/// only when the prompt is shown (once per edit).
pub fn native_edit(ctx: &egui::Context, id: egui::Id, prompt: impl FnOnce() -> TextPrompt) -> NativeEdit {
    let asked = id.with("openrig.text_field.asked");
    if let Some(answer) = take_answer(ctx, id) {
        ctx.data_mut(|d| d.remove_temp::<bool>(asked));
        return NativeEdit::Done(answer);
    }
    if ctx.data(|d| d.get_temp::<bool>(asked)).unwrap_or(false) {
        return NativeEdit::Waiting;
    }
    if native() && ask(id, prompt()) {
        ctx.data_mut(|d| d.insert_temp(asked, true));
        NativeEdit::Waiting
    } else {
        NativeEdit::Unavailable
    }
}

/// The text an answer leaves in a field: one line for a single-line field, at most `limit`
/// characters (0: no limit), as the `TextEdit` itself would allow.
fn fit(text: String, multiline: bool, limit: usize) -> String {
    let text = if multiline { text } else { text.replace(['\r', '\n'], " ") };
    if limit > 0 && text.chars().count() > limit {
        text.chars().take(limit).collect()
    } else {
        text
    }
}

/// What a [`TextField`] did this frame.
pub struct TextFieldOutput {
    /// The `TextEdit`'s response (`changed()` also when the native prompt's answer changed it).
    pub response: egui::Response,
    /// Enter in a single-line field (desktop: it lost focus to Enter), or the native prompt's OK.
    pub submitted: bool,
    /// Escape (desktop: it lost focus to Escape), or the native prompt's Cancel.
    pub cancelled: bool,
    /// The native prompt for this field is up (Android): it's being edited, though egui focus is
    /// elsewhere. Always `false` on desktop.
    pub prompting: bool,
}

type Configure<'t> = Box<dyn for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a> + 't>;

enum Place {
    Add,
    Sized(egui::Vec2),
    At(egui::Rect),
}

/// An egui text field that types through Android's own dialog there (see the module docs).
pub struct TextField<'t> {
    text: &'t mut String,
    multiline: bool,
    title: String,
    hint: String,
    char_limit: usize,
    kind: PromptKind,
    configure: Option<Configure<'t>>,
}

impl<'t> TextField<'t> {
    fn new(text: &'t mut String, multiline: bool) -> Self {
        TextField { text, multiline, title: String::new(), hint: String::new(), char_limit: 0, kind: PromptKind::Text, configure: None }
    }

    pub fn singleline(text: &'t mut String) -> Self {
        Self::new(text, false)
    }

    pub fn multiline(text: &'t mut String) -> Self {
        Self::new(text, true)
    }

    /// The native prompt's title ("Setlist name"); the hint when not set.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Grey text while empty: the `TextEdit`'s `hint_text` and the prompt's hint.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// Most characters: the `TextEdit`'s `char_limit` and the prompt's limit.
    pub fn char_limit(mut self, n: usize) -> Self {
        self.char_limit = n;
        self
    }

    /// A number: the prompt shows the number pad. The text is still the caller's to parse.
    pub fn number(mut self) -> Self {
        self.kind = PromptKind::Number;
        self
    }

    /// Anything else on the `TextEdit` (width, font, id, rows…).
    pub fn with(mut self, configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a> + 't) -> Self {
        self.configure = Some(Box::new(configure));
        self
    }

    /// `ui.add` the field.
    pub fn show(self, ui: &mut egui::Ui) -> TextFieldOutput {
        self.place(ui, Place::Add)
    }

    /// `ui.add_sized` the field.
    pub fn show_sized(self, ui: &mut egui::Ui, size: impl Into<egui::Vec2>) -> TextFieldOutput {
        self.place(ui, Place::Sized(size.into()))
    }

    /// `ui.put` the field in `rect`.
    pub fn show_at(self, ui: &mut egui::Ui, rect: egui::Rect) -> TextFieldOutput {
        self.place(ui, Place::At(rect))
    }

    fn place(self, ui: &mut egui::Ui, place: Place) -> TextFieldOutput {
        let TextField { text, multiline, title, hint, char_limit, kind, configure } = self;
        let mut edit = if multiline { egui::TextEdit::multiline(&mut *text) } else { egui::TextEdit::singleline(&mut *text) };
        if !hint.is_empty() {
            edit = edit.hint_text(hint.as_str());
        }
        if char_limit > 0 {
            edit = edit.char_limit(char_limit);
        }
        if let Some(configure) = configure {
            edit = configure(edit);
        }
        let mut response = match place {
            Place::Add => ui.add(edit),
            Place::Sized(size) => ui.add_sized(size, edit),
            Place::At(rect) => ui.put(rect, edit),
        };
        if !native() {
            let lost = response.lost_focus();
            let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            return TextFieldOutput { submitted: lost && enter && !multiline, cancelled: lost && esc, prompting: false, response };
        }
        let ctx = ui.ctx().clone();
        let id = response.id;
        let pass = ctx.cumulative_pass_nr();
        let mut state = ctx.data_mut(|d| d.get_temp::<FieldState>(state_key(id))).unwrap_or_default();
        if state.last_pass + 1 < pass {
            // Not on screen last frame: a fresh field (an inline editor that just opened).
            state = FieldState::default();
        }
        let (mut submitted, mut cancelled) = (false, false);
        if let Some(answer) = take_answer(&ctx, id) {
            state.pending = false;
            state.quiet = true;
            match answer {
                Some(t) => {
                    let t = fit(t, multiline, char_limit);
                    if *text != t {
                        *text = t;
                        response.mark_changed();
                    }
                    submitted = true;
                }
                None => cancelled = true,
            }
        }
        if response.clicked() {
            state.quiet = false;
        }
        if response.has_focus() {
            if state.pending || state.quiet {
                response.surrender_focus();
            } else {
                let p = TextPrompt::new("", if title.is_empty() { hint.as_str() } else { title.as_str() }, text.as_str())
                    .hint(hint.as_str())
                    .multiline(multiline)
                    .max_len(char_limit.min(u32::MAX as usize) as u32)
                    .kind(kind);
                if ask(id, p) {
                    state.pending = true;
                    response.surrender_focus();
                }
                // Else: no dialog after all; the egui field keeps focus (a hardware keyboard works).
            }
        }
        state.last_pass = pass;
        ctx.data_mut(|d| d.insert_temp(state_key(id), state));
        TextFieldOutput { response, submitted, cancelled, prompting: state.pending }
    }
}

/// A number as the prompt starts with it: no trailing zeros, at most 4 decimals.
fn number_text(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// A typed number: `,` as the decimal mark too, spaces ignored.
fn parse_number(s: &str) -> Option<f64> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).map(|c| if c == ',' { '.' } else { c }).collect();
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// An egui `DragValue` on `value` within `range` (`configure` adds speed, suffix…). On desktop
/// it's exactly that. On Android a tap (which would start typing with no keyboard) opens the
/// number prompt titled `title` instead; dragging works as everywhere.
pub fn drag_value<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut N,
    range: RangeInclusive<N>,
    title: &str,
    configure: impl FnOnce(egui::DragValue<'_>) -> egui::DragValue<'_>,
) -> egui::Response {
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    let mut response = ui.add(configure(egui::DragValue::new(value).range(range)));
    if !native() {
        return response;
    }
    let ctx = ui.ctx().clone();
    let id = response.id;
    let key = state_key(id);
    let mut pending = ctx.data_mut(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    if let Some(answer) = take_answer(&ctx, id) {
        pending = false;
        if let Some(v) = answer.as_deref().and_then(parse_number) {
            let v = N::from_f64(v.clamp(lo.min(hi), hi.max(lo)));
            if v != *value {
                *value = v;
                response.mark_changed();
            }
        }
    }
    if response.has_focus() || response.clicked() {
        response.surrender_focus();
        if !pending {
            let p = TextPrompt::new("", title, number_text(value.to_f64())).kind(PromptKind::Number);
            pending = ask(id, p);
        }
    }
    ctx.data_mut(|d| d.insert_temp(key, pending));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_fit_the_field() {
        assert_eq!(fit("a\nb\r\nc".into(), false, 0), "a b  c");
        assert_eq!(fit("a\nb".into(), true, 0), "a\nb");
        assert_eq!(fit("héllo wörld".into(), false, 5), "héllo");
    }

    #[test]
    fn numbers_round_trip_through_text() {
        assert_eq!(number_text(120.0), "120");
        assert_eq!(number_text(-3.5), "-3.5");
        assert_eq!(number_text(0.123456), "0.1235");
        assert_eq!(number_text(-0.00001), "0");
        assert_eq!(parse_number(" 12,5 "), Some(12.5));
        assert_eq!(parse_number("-3"), Some(-3.0));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number("inf"), None);
    }

    #[test]
    fn field_answers_stay_out_of_the_apps_queue() {
        prompt::push(tag_for(egui::Id::new("x")), Some("field".into()));
        prompt::push("rename".into(), Some("app".into()));
        let app = prompt::take_answers();
        assert!(app.iter().all(|a| a.tag == "rename"), "{app:?}");
        let ctx = egui::Context::default();
        assert_eq!(take_answer(&ctx, egui::Id::new("x")), Some(Some("field".into())));
        assert_eq!(take_answer(&ctx, egui::Id::new("x")), None);
    }

    /// On desktop the field is the plain `TextEdit`: typing and Enter behave as before.
    #[test]
    fn desktop_field_types_and_submits_on_enter() {
        let ctx = egui::Context::default();
        let mut text = String::from("ab");
        let id = egui::Id::new("field");
        let run = |events: Vec<egui::Event>, text: &mut String| {
            let mut out = None;
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let o = TextField::singleline(text).char_limit(4).with(move |te| te.id(id)).show(ui);
                    out = Some((o.submitted, o.cancelled, o.prompting));
                });
            });
            out.unwrap()
        };
        ctx.memory_mut(|m| m.request_focus(id));
        run(vec![], &mut text);
        run(vec![egui::Event::Text("cdef".into())], &mut text);
        assert_eq!(text, "abcd", "char_limit applies");
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let (submitted, cancelled, prompting) = run(vec![key(egui::Key::Enter)], &mut text);
        assert!(submitted && !cancelled && !prompting);
    }
}
