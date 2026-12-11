//! The session record: every event line and check result, appended to files in the app's
//! external files folder (`/sdcard/Android/data/fun.askit.openrig.tonexone/files/`), so a test
//! run with the pedal in the tablet's only USB port (no adb then) can be read afterwards with
//! `adb pull`. Also where the link check's auto-run marker lives.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Sets the folder (once, at start).
pub fn init(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = DIR.set(dir);
    line(&format!("--- OpenRig for ToneX One v{} started", crate::version()));
}

fn append(file: &str, text: &str) {
    let Some(dir) = DIR.get() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(file)) {
        let _ = writeln!(f, "{text}");
    }
}

/// Seconds since the Unix epoch, with milliseconds (Android's clock; for ordering lines).
fn stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{}.{:03}", t.as_secs(), t.subsec_millis())
}

/// One event line (`poc-log.txt`).
pub fn line(text: &str) {
    append("poc-log.txt", &format!("{} {text}", stamp()));
}

/// One check result as JSON (`poc-results.jsonl`).
pub fn result(json: &str) {
    append("poc-results.jsonl", json);
}

/// Whether `name` exists in the folder (e.g. the `autorun` marker pushed by adb).
pub fn has(name: &str) -> bool {
    DIR.get().is_some_and(|d| d.join(name).exists())
}

/// A small file's text from the folder (e.g. the remembered Bluetooth controller).
pub fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(DIR.get()?.join(name)).ok()
}

/// Replaces a small file in the folder; `None` deletes it.
pub fn write(name: &str, text: Option<&str>) {
    let Some(dir) = DIR.get() else { return };
    let path = dir.join(name);
    match text {
        Some(t) => {
            let _ = std::fs::write(path, t);
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}
