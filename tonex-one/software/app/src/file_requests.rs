//! The app's file dialogs as requests to core's `files`: each open or save goes out with a unique
//! tag and what to do with the file, and [`take_done`] (each frame, in `TonexOneRig::update`)
//! turns the answers into intents that carry on. On desktop core runs the dialog inside
//! `request`, so the answer is there the same frame, as before; on Android the system picker
//! answers some frames later.
//!
//! ```ignore
//! file_requests::open("Load preset", "ToneX One Preset Bundle", &["txpreset", "json"])
//!     .then(move |path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ImportPreset { slot, path })));
//! ```

use crate::files::{self, FileKind, FileOutcome, FileRequest};
use crate::intent::Intent;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Whether a save can also write files next to the one chosen (a `.sha256` beside a backup). Not
/// on Android: the picker grants exactly the one document the user named.
pub const SIDE_FILES: bool = cfg!(not(target_os = "android"));

type Then = Box<dyn FnOnce(PathBuf) -> Intent + Send>;

struct Pending {
    tag: String,
    /// What the dialog was for, as a failure message starts ("Export preset").
    what: &'static str,
    keep_copy: bool,
    then: Then,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

/// A file dialog being set up; [`Dialog::then`] sends it.
#[must_use = "a dialog is only asked for by `then`"]
pub struct Dialog {
    what: &'static str,
    kind: FileKind,
    title: String,
    filters: Vec<(String, Vec<String>)>,
    start_dir: Option<PathBuf>,
    keep_copy: bool,
}

fn dialog(what: &'static str, kind: FileKind, filter: &str, exts: &[&str]) -> Dialog {
    Dialog {
        what,
        kind,
        title: String::new(),
        filters: vec![(filter.to_string(), exts.iter().map(|e| e.to_string()).collect())],
        start_dir: None,
        keep_copy: false,
    }
}

/// Pick one existing file, offered through `filter` (its name) and `exts`.
pub fn open(what: &'static str, filter: &str, exts: &[&str]) -> Dialog {
    dialog(what, FileKind::Open { multiple: false }, filter, exts)
}

/// Choose where to save a file, `default_name` suggested.
pub fn save(what: &'static str, default_name: impl Into<String>, filter: &str, exts: &[&str]) -> Dialog {
    dialog(what, FileKind::Save { default_name: default_name.into() }, filter, exts)
}

impl Dialog {
    /// The dialog's title (else the OS's own).
    pub fn title(mut self, title: &str) -> Self {
        self.title = title.to_string();
        self
    }

    /// The folder it opens in, when it still exists.
    pub fn start_dir(mut self, dir: Option<impl Into<PathBuf>>) -> Self {
        self.start_dir = dir.map(Into::into).filter(|d: &PathBuf| d.is_dir());
        self
    }

    /// The picked file stays in use after this (a NAM capture or an IR a preset points to). On
    /// Android the picker hands over a cache copy the system may delete, so the file is kept in
    /// the app's import folder first; elsewhere the user's own file is used, as always.
    pub fn keep_copy(mut self) -> Self {
        self.keep_copy = true;
        self
    }

    /// Asks for the file; once picked, `then` makes the intent that carries on with it.
    pub fn then(self, then: impl FnOnce(PathBuf) -> Intent + Send + 'static) {
        let tag = format!("tonex-one/{}#{}", self.what, NEXT_TAG.fetch_add(1, Ordering::Relaxed));
        if let Ok(mut p) = PENDING.lock() {
            p.push(Pending { tag: tag.clone(), what: self.what, keep_copy: self.keep_copy, then: Box::new(then) });
        }
        // After registering: on desktop the answer is queued inside `request`.
        files::request(FileRequest { tag, kind: self.kind, title: self.title, filters: self.filters, start_dir: self.start_dir });
    }
}

/// What came of a file dialog.
pub enum Done {
    /// Carry on with this.
    Then(Intent),
    /// Say this (opening or saving the file failed).
    Failed(String),
}

/// The answers since the last call, in order (a cancelled dialog just ends).
pub fn take_done() -> Vec<Done> {
    let results = files::take_results();
    if results.is_empty() {
        return Vec::new();
    }
    let Ok(mut pending) = PENDING.lock() else { return Vec::new() };
    let mut done = Vec::new();
    for r in results {
        let Some(i) = pending.iter().position(|p| p.tag == r.tag) else { continue };
        let p = pending.remove(i);
        match r.outcome {
            FileOutcome::Picked(paths) => {
                let Some(path) = paths.into_iter().next() else { continue };
                match if p.keep_copy { kept(&path) } else { Ok(path) } {
                    Ok(path) => done.push(Done::Then((p.then)(path))),
                    Err(e) => done.push(Done::Failed(format!("{} failed: {e}", p.what))),
                }
            }
            FileOutcome::Cancelled => {}
            FileOutcome::Failed(e) => done.push(Done::Failed(format!("{} failed: {e}", p.what))),
        }
    }
    done
}

#[cfg(target_os = "android")]
fn kept(path: &Path) -> Result<PathBuf, String> {
    crate::tonex_bundle::keep_imported_copy(path).map_err(|e| format!("couldn't keep a copy of the file: {e}"))
}

#[cfg(not(target_os = "android"))]
fn kept(path: &Path) -> Result<PathBuf, String> {
    Ok(path.to_path_buf())
}

/// After writing a save's file: hands it to where the user chose it to go.
pub fn finish_save(path: &Path) -> Result<(), String> {
    files::finish_save(path)
}

/// A saved file as a message names it: the full path on desktop; on Android only its name (the
/// path is the app's own hand-over copy, not where the user put it).
pub fn shown(path: &Path) -> String {
    if cfg!(target_os = "android") {
        path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
    } else {
        path.display().to_string()
    }
}
