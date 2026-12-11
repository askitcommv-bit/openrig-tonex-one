//! [`crate::files`] on Android: the Storage Access Framework through `OpenRigActivity`.
//!
//! [`request`] asks the activity to start the picker (posted to Android's main thread, returns at
//! once). The activity's `onActivityResult` copies opened documents into
//! `<cache>/openrig-files/<run>-<n>/` on a Java worker thread, or names the cache path for a save,
//! and calls [`native_file_result`]. [`finish_save`] copies a written save file into its document
//! on a Rust worker thread.

use crate::files::{push, FileKind, FileOutcome, FileRequest};
use jni::objects::{JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong};
use jni::JNIEnv;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

const MODE_OPEN: i32 = 0;
const MODE_SAVE: i32 = 1;

/// The file dialog that's up.
struct Pending {
    id: i64,
    tag: String,
    save: bool,
}

/// A save the user named, waiting for the app to write the cache file and call `finish_save`.
struct SaveTarget {
    tag: String,
    uri: String,
}

#[derive(Default)]
struct State {
    pending: Option<Pending>,
    saves: HashMap<PathBuf, SaveTarget>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static CACHE: OnceLock<PathBuf> = OnceLock::new();

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// This run's prefix for its cache folders (the process start time), so the start-up purge
/// never removes a folder of this run.
fn run_prefix() -> &'static str {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(|| {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        format!("{ms}")
    })
}

fn root() -> PathBuf {
    CACHE.get().cloned().unwrap_or_else(std::env::temp_dir).join("openrig-files")
}

/// Remembers the cache folder (at start, before any request).
pub(crate) fn set_cache(cache: &Path) {
    let _ = CACHE.set(cache.to_path_buf());
    let _ = run_prefix();
}

/// Removes earlier runs' copies (call off the UI thread).
pub(crate) fn purge_old() {
    let Ok(rd) = std::fs::read_dir(root()) else { return };
    let mine = format!("{}-", run_prefix());
    for e in rd.flatten() {
        if !e.file_name().to_string_lossy().starts_with(&mine) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn request(req: FileRequest) {
    let (mode, multiple, default_name) = match &req.kind {
        FileKind::Open { multiple } => (MODE_OPEN, *multiple, String::new()),
        FileKind::Save { default_name } => (MODE_SAVE, false, default_name.clone()),
        FileKind::Folder => {
            push(
                req.tag,
                FileOutcome::Failed(
                    "Choosing a folder isn't available on Android. The app's own files are in the Files app, under the app's name."
                        .into(),
                ),
            );
            return;
        }
    };
    let activity = match super::jvm::activity() {
        Some((a, true)) => a,
        Some((_, false)) => {
            push(req.tag, FileOutcome::Failed(format!(
                "File dialogs need the app's activity to be {} (AndroidManifest.xml).",
                super::jvm::ACTIVITY_CLASS
            )));
            return;
        }
        None => {
            let why = super::jvm::get().err().unwrap_or_else(|| "No activity yet.".into());
            push(req.tag, FileOutcome::Failed(format!("File dialogs aren't available: {why}")));
            return;
        }
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let busy = with_state(|s| {
        if s.pending.is_some() {
            return true;
        }
        s.pending = Some(Pending { id, tag: req.tag.clone(), save: mode == MODE_SAVE });
        false
    });
    if busy {
        push(req.tag, FileOutcome::Failed("a file dialog is already open".into()));
        return;
    }
    let dir = root().join(format!("{}-{id}", run_prefix()));
    let mimes = crate::files::mime_types(&req.filters);
    let save_mime = crate::files::save_mime_type(&default_name);
    let started = super::jvm::with_env(|env, j| {
        let arr = env.new_object_array(mimes.len() as i32, "java/lang/String", JObject::null())?;
        for (i, m) in mimes.iter().enumerate() {
            let s = env.new_string(m)?;
            env.set_object_array_element(&arr, i as i32, s)?;
        }
        let name = env.new_string(&default_name)?;
        let smime = env.new_string(&save_mime)?;
        let jdir = env.new_string(dir.to_string_lossy())?;
        env.call_static_method(
            super::jvm::class(&j.activity_class),
            "pick",
            "(Landroid/app/Activity;JIZ[Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z",
            &[
                JValue::Object(activity.as_obj()),
                JValue::Long(id),
                JValue::Int(mode),
                JValue::Bool(multiple as u8),
                JValue::Object(&arr),
                JValue::Object(&name),
                JValue::Object(&smime),
                JValue::Object(&jdir),
            ],
        )?
        .z()
    });
    let failure = match started {
        Ok(true) => return,
        Ok(false) => format!("File dialogs need the app's activity to be {}.", super::jvm::ACTIVITY_CLASS),
        Err(e) => format!("Couldn't show the file dialog: {e}"),
    };
    with_state(|s| s.pending = None);
    push(req.tag, FileOutcome::Failed(failure));
}

/// `OpenRigActivity.nativeFileResult(id, code, items, error)`: `code` 0 = picked (`items` are the
/// paths; for a save `[path, document uri]`), 1 = cancelled, 2 = failed (`error`).
pub(crate) extern "system" fn native_file_result<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    id: jlong,
    code: jint,
    items: JObjectArray<'l>,
    error: JString<'l>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut list: Vec<String> = Vec::new();
        if !items.is_null() {
            let n = env.get_array_length(&items).unwrap_or(0);
            for i in 0..n {
                let Ok(o) = env.get_object_array_element(&items, i) else { continue };
                if let Ok(s) = env.get_string(&JString::from(o)) {
                    list.push(s.into());
                }
            }
        }
        let error: String = if error.is_null() { String::new() } else { env.get_string(&error).map(Into::into).unwrap_or_default() };
        let Some(p) = with_state(|s| match &s.pending {
            Some(p) if p.id == id => s.pending.take(),
            _ => None,
        }) else {
            return; // a dialog from before a restart of android_main
        };
        let outcome = match code {
            0 if p.save => match <[String; 2]>::try_from(list) {
                Ok([path, uri]) => {
                    let path = PathBuf::from(path);
                    with_state(|s| s.saves.insert(path.clone(), SaveTarget { tag: p.tag.clone(), uri }));
                    FileOutcome::Picked(vec![path])
                }
                Err(_) => FileOutcome::Failed("The save dialog gave no document.".into()),
            },
            0 if !list.is_empty() => FileOutcome::Picked(list.into_iter().map(PathBuf::from).collect()),
            0 => FileOutcome::Cancelled,
            1 => FileOutcome::Cancelled,
            _ => FileOutcome::Failed(if error.is_empty() { "The file dialog failed.".into() } else { error }),
        };
        push(p.tag, outcome);
    }));
}

pub fn finish_save(path: &Path) -> Result<(), String> {
    let Some(target) = with_state(|s| s.saves.remove(path)) else {
        return Err(format!("{} isn't a file the save dialog gave (or it was finished already)", path.display()));
    };
    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("openrig-save".into())
        .spawn(move || {
            let r = super::jvm::with_env(|env, j| {
                let p = env.new_string(path.to_string_lossy())?;
                let u = env.new_string(&target.uri)?;
                let e = env
                    .call_static_method(
                        super::jvm::class(&j.files),
                        "copyToUri",
                        "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                        &[JValue::Object(j.app_context.as_obj()), JValue::Object(&p), JValue::Object(&u)],
                    )?
                    .l()?;
                if e.is_null() {
                    return Ok(None);
                }
                Ok(Some(String::from(env.get_string(&JString::from(e))?)))
            });
            let _ = std::fs::remove_file(&path);
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir(dir);
            }
            match r {
                Ok(None) => {}
                Ok(Some(e)) | Err(e) => {
                    log::warn!("save to {}: {e}", target.uri);
                    push(target.tag, FileOutcome::Failed(format!("Couldn't save the file: {e}")));
                }
            }
        })
        .map(|_| ())
        .map_err(|e| format!("can't start saving: {e}"))
}

// --- Files opened with the app (ACTION_VIEW / ACTION_SEND), see `files::take_opened` ---------

/// Tells `OpenRigShare` where to copy opened files (this run's folder, so the start-up purge
/// spares it) and that the native is registered; it then hands over what came before.
pub(crate) fn opened_ready() {
    let dir = root().join(format!("{}-opened", run_prefix()));
    let r = super::jvm::with_env(|env, j| {
        let Some(c) = &j.share else { return Ok(()) };
        let d = env.new_string(dir.to_string_lossy())?;
        env.call_static_method(
            super::jvm::class(c),
            "ready",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[jni::objects::JValue::Object(j.app_context.as_obj()), jni::objects::JValue::Object(&d)],
        )?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("opened files: {e}");
    }
}

/// `OpenRigShare.nativeOpened`, on a worker thread: the copy's path, or why it failed.
pub(crate) extern "system" fn native_opened<'l>(
    mut env: jni::JNIEnv<'l>,
    _class: jni::objects::JClass<'l>,
    path: jni::objects::JString<'l>,
    error: jni::objects::JString<'l>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut read = |s: &jni::objects::JString| if s.is_null() { None } else { env.get_string(s).ok().map(String::from) };
        let item = match (read(&path), read(&error)) {
            (Some(p), _) => Ok(PathBuf::from(p)),
            (None, e) => Err(e.unwrap_or_else(|| "Couldn't open the file.".into())),
        };
        crate::files::push_opened(item);
    }));
}
