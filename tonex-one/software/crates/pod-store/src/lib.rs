//! Atomic per-user file storage for OpenRig for ToneX One.
//! Stores ToneX One setlists, presets, NAM captures, DI loops, favorites, backups, and
//! MIDI/keyboard mappings under `<data_root>/openrig/tonex-one/`.

use std::io;
use std::path::{Path, PathBuf};

const ROOT_DIR: &str = "openrig";
const TARGET_DIR: &str = "tonex-one";
const LEGACY_DIR: &str = "pod-hd-open";

#[cfg(target_os = "macos")]
fn user_data_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support"))
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(not(target_os = "macos"))]
fn user_data_root() -> PathBuf {
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
}

/// `%APPDATA%\openrig\tonex-one` on Windows,
/// `~/Library/Application Support/openrig/tonex-one` on macOS,
/// `~/.local/share/openrig/tonex-one` on Linux.
pub fn data_dir() -> PathBuf {
    user_data_root().join(ROOT_DIR).join(TARGET_DIR)
}

/// Legacy pre-v1.4.50 folder (`pod-hd-open`), used only for one-time non-destructive migration.
pub fn legacy_data_dir() -> PathBuf {
    user_data_root().join(LEGACY_DIR)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_uses_openrig_tonex_one_subfolder() {
        let dir = data_dir();
        let comps: Vec<String> = dir
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let n = comps.len();
        assert!(n >= 2);
        assert_eq!(comps[n - 2], "openrig");
        assert_eq!(comps[n - 1], "tonex-one");
        assert!(!dir.to_string_lossy().contains("pod-hd"));
    }
}
