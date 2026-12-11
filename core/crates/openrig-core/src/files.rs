//! Non-blocking file dialogs for every OS (core feature `files`).
//!
//! The app asks with [`request`], which returns at once, and drains the answers with
//! [`take_results`] each frame, matching them to its question by [`FileRequest::tag`]:
//!
//! ```ignore
//! // On a button:
//! files::request(FileRequest {
//!     tag: "export-preset".into(),
//!     kind: FileKind::Save { default_name: "Clean.txpreset".into() },
//!     title: "Export preset".into(),
//!     filters: vec![("Preset bundle".into(), vec!["txpreset".into()])],
//!     start_dir: None,
//! });
//! // Each frame:
//! for r in files::take_results() {
//!     match (r.tag.as_str(), r.outcome) {
//!         ("export-preset", FileOutcome::Picked(paths)) => {
//!             write_bundle(&paths[0])?;
//!             files::finish_save(&paths[0])?; // Android: copies it into the chosen document
//!         }
//!         (_, FileOutcome::Failed(e)) => show_error(e),
//!         _ => {}
//!     }
//! }
//! ```
//!
//! **Windows, macOS, Linux:** [`request`] shows rfd's native dialog right away and waits for it,
//! on the calling thread (macOS needs its dialogs on the main thread), exactly as calling rfd
//! directly did; the answer is in the very next [`take_results`]. [`finish_save`] does nothing.
//!
//! **Android** (Storage Access Framework; needs `OpenRigActivity` as the app's activity, see
//! [`crate::android`]):
//! - [`FileKind::Open`] shows the system picker (`ACTION_OPEN_DOCUMENT`). Each chosen document is
//!   copied into the app's cache under its own display name, so the app gets ordinary paths
//!   (`<cache>/openrig-files/<run>-<n>/<name>`). The copies are removed at the next start.
//! - [`FileKind::Save`] shows "save as" (`ACTION_CREATE_DOCUMENT`) with `default_name` and answers
//!   with a cache path under the name the user chose. The app writes its file there and then
//!   calls [`finish_save`], which copies it into the chosen document **in the background** and
//!   returns at once (see [`finish_save`]).
//! - [`FileKind::Folder`] answers [`FileOutcome::Failed`]: Android hands out a folder as a document
//!   tree, which no `PathBuf` can stand for. The app's own files are browsable in the Files app
//!   instead ([`crate::platform::open_folder`]).
//! - Filters become MIME types where Android knows the extension (`json`, `wav`, ...); any
//!   extension it doesn't know (`.nam`, `.txpreset`) shows every file, so the app checks what it
//!   gets as it already does. [`FileRequest::title`] and [`FileRequest::start_dir`] are ignored
//!   (the system picker has no title, and starts from content URIs, not paths).
//! - One dialog at a time: a request while the picker is up answers
//!   `Failed("a file dialog is already open")`.
//!
//! Every answer wakes the UI ([`egui::Context::request_repaint`]), so it's seen even when the app
//! is otherwise idle.
//!
//! [`egui::Context::request_repaint`]: eframe::egui::Context::request_repaint

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What to ask the user for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKind {
    /// One file, or several with `multiple`.
    Open { multiple: bool },
    /// A file to write, suggesting `default_name`.
    Save { default_name: String },
    /// A folder (desktop only; see the [module docs](self)).
    Folder,
}

/// One file dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    /// The app's name for this question, handed back with its answer.
    pub tag: String,
    pub kind: FileKind,
    /// Dialog title; empty leaves the OS default. Ignored on Android.
    pub title: String,
    /// `(name, extensions without the dot)`, e.g. `("Preset bundle", ["txpreset", "json"])`.
    pub filters: Vec<(String, Vec<String>)>,
    /// Folder to start in (desktop). Ignored on Android.
    pub start_dir: Option<PathBuf>,
}

/// How a dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOutcome {
    /// The chosen paths: one for Save, Folder and a single Open; one or more for a multiple Open.
    Picked(Vec<PathBuf>),
    Cancelled,
    /// It couldn't be shown or finished; the message says why, for the user. Also the late
    /// answer to a failed Android [`finish_save`], under the Save request's tag.
    Failed(String),
}

/// The answer to the [`FileRequest`] with the same `tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    pub tag: String,
    pub outcome: FileOutcome,
}

static RESULTS: Mutex<Vec<FileResult>> = Mutex::new(Vec::new());

/// Queues an answer and wakes the UI.
pub(crate) fn push(tag: impl Into<String>, outcome: FileOutcome) {
    RESULTS.lock().unwrap_or_else(|e| e.into_inner()).push(FileResult { tag: tag.into(), outcome });
    crate::wake::wake();
}

/// Shows a file dialog. Returns once it's up (Android) or once it's answered (desktop, as rfd
/// does); either way the answer comes from [`take_results`].
pub fn request(req: FileRequest) {
    imp::request(req)
}

/// The answers that came in since the last call, oldest first. Call it every frame.
pub fn take_results() -> Vec<FileResult> {
    std::mem::take(&mut *RESULTS.lock().unwrap_or_else(|e| e.into_inner()))
}

static OPENED: Mutex<Vec<Result<PathBuf, String>>> = Mutex::new(Vec::new());

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn push_opened(item: Result<PathBuf, String>) {
    OPENED.lock().unwrap_or_else(|e| e.into_inner()).push(item);
    crate::wake::wake();
}

/// Files opened or shared with the app from other apps since the last call (Android, when the
/// manifest has an intent filter for them; see [`crate::android`]): a readable copy in the app's
/// cache, or why it couldn't be read. Never anything on desktop (the app reads its command line).
pub fn take_opened() -> Vec<Result<PathBuf, String>> {
    std::mem::take(&mut *OPENED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Call after writing the path a [`FileKind::Save`] answered with.
///
/// - **Desktop:** does nothing (the app wrote the file where the user chose); always `Ok`.
/// - **Android:** checks at once that `path` is a pending save path (`Err` if it isn't, or was
///   finished already), then copies the file into the document the user chose **on a worker
///   thread** (a cloud provider can take a while) and returns `Ok` without waiting. If that copy
///   fails, the failure arrives later from [`take_results`] as [`FileOutcome::Failed`] under the
///   original Save request's tag, so handle `Failed` for a Save tag even after its `Picked`.
///   Success sends nothing more. The cache file is removed either way.
///
/// Not calling it on Android leaves the chosen document empty (Android creates it when the user
/// picks the name).
pub fn finish_save(path: &Path) -> Result<(), String> {
    imp::finish_save(path)
}

#[cfg(not(target_os = "android"))]
mod imp {
    use super::{push, FileKind, FileOutcome, FileRequest};
    use std::path::Path;

    pub fn request(req: FileRequest) {
        let mut dialog = rfd::FileDialog::new();
        if !req.title.is_empty() {
            dialog = dialog.set_title(&req.title);
        }
        for (name, exts) in &req.filters {
            dialog = dialog.add_filter(name, exts.as_slice());
        }
        if let Some(dir) = &req.start_dir {
            dialog = dialog.set_directory(dir);
        }
        let picked = match &req.kind {
            FileKind::Open { multiple: false } => dialog.pick_file().map(|p| vec![p]),
            FileKind::Open { multiple: true } => dialog.pick_files().filter(|v| !v.is_empty()),
            FileKind::Save { default_name } => {
                if !default_name.is_empty() {
                    dialog = dialog.set_file_name(default_name);
                }
                dialog.save_file().map(|p| vec![p])
            }
            FileKind::Folder => dialog.pick_folder().map(|p| vec![p]),
        };
        push(req.tag, picked.map_or(FileOutcome::Cancelled, FileOutcome::Picked));
    }

    pub fn finish_save(_path: &Path) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "android")]
mod imp {
    pub use crate::android::files::{finish_save, request};
}

/// MIME types for a picker from the filters' extensions: `["*/*"]` when there are no filters or
/// any extension has no well-known type (better to show every file than hide the one wanted).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn mime_types(filters: &[(String, Vec<String>)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ext in filters.iter().flat_map(|(_, exts)| exts) {
        let Some(types) = mime_for_ext(ext) else { return vec!["*/*".into()] };
        for t in types {
            if !out.iter().any(|o| o == t) {
                out.push((*t).to_string());
            }
        }
    }
    if out.is_empty() {
        out.push("*/*".into());
    }
    out
}

/// The MIME type to create a document `name` with: its extension's own type, or
/// `application/octet-stream`, which providers never add an extension for (a known type that
/// doesn't match the name makes some providers append theirs: `x.txpreset.json`).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn save_mime_type(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(mime_for_ext)
        .map_or("application/octet-stream", |t| t[0])
        .to_string()
}

/// Types Android's providers report for an extension (the first is the canonical one).
fn mime_for_ext(ext: &str) -> Option<&'static [&'static str]> {
    Some(match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "json" => &["application/json"],
        "wav" | "wave" => &["audio/x-wav", "audio/wav", "audio/wave", "audio/vnd.wave"],
        "txt" => &["text/plain"],
        "csv" => &["text/csv", "text/comma-separated-values"],
        "xml" => &["text/xml", "application/xml"],
        "zip" => &["application/zip", "application/x-zip-compressed"],
        "pdf" => &["application/pdf"],
        "png" => &["image/png"],
        "jpg" | "jpeg" => &["image/jpeg"],
        "mp3" => &["audio/mpeg"],
        "flac" => &["audio/flac", "audio/x-flac"],
        "mid" | "midi" => &["audio/midi", "audio/x-midi"],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, exts: &[&str]) -> (String, Vec<String>) {
        (name.into(), exts.iter().map(|e| e.to_string()).collect())
    }

    #[test]
    fn known_extensions_become_mime_types_and_unknown_ones_show_every_file() {
        assert_eq!(mime_types(&[f("MIDI mappings", &["json"])]), vec!["application/json"]);
        assert_eq!(mime_types(&[f("IR", &["wav", "WAV"])]), vec!["audio/x-wav", "audio/wav", "audio/wave", "audio/vnd.wave"]);
        assert_eq!(mime_types(&[f("NAM", &["nam", "namb"])]), vec!["*/*"]);
        assert_eq!(mime_types(&[f("Bundle", &["txpreset", "json"])]), vec!["*/*"], "one unknown shows all");
        assert_eq!(mime_types(&[]), vec!["*/*"]);
    }

    #[test]
    fn a_save_never_gets_a_type_that_would_change_its_name() {
        assert_eq!(save_mime_type("mappings.json"), "application/json");
        assert_eq!(save_mime_type("Clean.txpreset"), "application/octet-stream");
        assert_eq!(save_mime_type("Stock.bin"), "application/octet-stream");
        assert_eq!(save_mime_type("no extension"), "application/octet-stream");
    }

    #[test]
    fn results_are_drained_once_in_order() {
        let _ = take_results();
        push("a", FileOutcome::Cancelled);
        push("b", FileOutcome::Failed("x".into()));
        let got = take_results();
        assert_eq!(got.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(take_results().is_empty());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn finish_save_is_a_no_op_on_desktop() {
        assert_eq!(finish_save(Path::new("anything.json")), Ok(()));
    }
}
