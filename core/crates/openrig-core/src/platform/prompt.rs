//! A text prompt in the platform's own dialog. On Android that's the only way every keyboard,
//! language and input method works (NativeActivity hands egui raw key events only), so ask for
//! any typed text here (a preset name, a note) until a real IME bridge exists.
//!
//! Like [`crate::files`]: [`request`] returns once the dialog is up; its answer comes later from
//! [`take_answers`] under the request's `tag`. On desktop [`request`] says it can't, and the app
//! shows an egui text field instead ([`available`] tells which ahead of time).
//!
//! ```ignore
//! if platform::prompt::request(TextPrompt::new("rename", "Preset name", &name)).is_err() {
//!     self.inline_rename = Some(name.clone()); // an egui field
//! }
//! // every frame:
//! for a in platform::prompt::take_answers() {
//!     if let ("rename", Some(text)) = (a.tag.as_str(), a.text) { self.rename(text) }
//! }
//! ```

use std::sync::Mutex;

/// What the prompt asks for, which picks the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PromptKind {
    /// Any text (the normal keyboard).
    #[default]
    Text,
    /// A number, signed and with decimals (the number pad). The answer is still text: parse it.
    Number,
}

/// One prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPrompt {
    /// The app's name for this question, handed back with its answer.
    pub tag: String,
    pub title: String,
    /// The text the field starts with (selected, single-line).
    pub initial: String,
    /// Grey text while the field is empty.
    pub hint: String,
    /// Several lines (Enter makes a new line) instead of one (Enter answers).
    pub multiline: bool,
    /// Most characters accepted; 0 for no limit.
    pub max_len: u32,
    /// Text or a number (the keyboard shown).
    pub kind: PromptKind,
}

impl TextPrompt {
    /// A single-line prompt with no hint or limit.
    pub fn new(tag: impl Into<String>, title: impl Into<String>, initial: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            title: title.into(),
            initial: initial.into(),
            hint: String::new(),
            multiline: false,
            max_len: 0,
            kind: PromptKind::Text,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    pub fn max_len(mut self, max_len: u32) -> Self {
        self.max_len = max_len;
        self
    }

    pub fn kind(mut self, kind: PromptKind) -> Self {
        self.kind = kind;
        self
    }
}

/// The answer to the [`TextPrompt`] with the same `tag`: the text as typed (untrimmed), or `None`
/// when the user cancelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextAnswer {
    pub tag: String,
    pub text: Option<String>,
}

static ANSWERS: Mutex<Vec<TextAnswer>> = Mutex::new(Vec::new());

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn push(tag: String, text: Option<String>) {
    ANSWERS.lock().unwrap_or_else(|e| e.into_inner()).push(TextAnswer { tag, text });
    crate::wake::wake();
}

/// Whether [`request`] can show a dialog here (Android, core's activity, the Java helper there).
pub fn available() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::prompt::available();
    #[cfg(not(target_os = "android"))]
    false
}

/// Shows the prompt. `Err` (with why) when it can't: show an egui field instead.
pub fn request(p: TextPrompt) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return crate::android::prompt::request(p);
    #[cfg(not(target_os = "android"))]
    {
        let _ = p;
        Err("no native text prompt on this platform".into())
    }
}

/// The answers that came in since the last call, oldest first. Call it every frame. Answers to
/// [`crate::text_field`]'s prompts never show up here: core's shell hands those to their fields.
pub fn take_answers() -> Vec<TextAnswer> {
    take_where(|tag| !crate::text_field::owns_tag(tag))
}

/// Takes the answers whose tag passes `keep`, leaving the others queued.
pub(crate) fn take_where(keep: impl Fn(&str) -> bool) -> Vec<TextAnswer> {
    let mut all = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    let (taken, left): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|a| keep(&a.tag));
    *all = left;
    taken
}
