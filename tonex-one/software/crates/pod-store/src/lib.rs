//! Atomic per-user file storage for ToneX One Software.
//! Uses the shared `%APPDATA%\pod-hd-open` data folder so all existing ToneX One setlists,
//! presets, NAM captures, DI loops, favorites, and MIDI/keyboard mappings carry over seamlessly!

use std::io;
use std::path::{Path, PathBuf};

const APP_DIR: &str = "pod-hd-open";

/// `%APPDATA%\pod-hd-open` on Windows, `~/Library/Application Support/pod-hd-open` on macOS.
#[cfg(target_os = "macos")]
pub fn data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support"))
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR)
}

#[cfg(not(target_os = "macos"))]
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join(APP_DIR)
}

pub fn midi_map_path(data_dir: &Path, controller: &str) -> PathBuf {
    data_dir.join("midi").join(format!("{}.json", safe_file_name(controller)))
}

pub fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

pub fn safe_file_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}
