//! Automatic backups of an app's user data: before an in-app update, on the first start of a new
//! app version (before any migration touches the files), and before other risky steps.
//!
//! Snapshots live in `<data_dir>/backups/auto/<YYYYMMDD-HHMMSS>_v<ver>_<reason>/` and hold
//! verbatim copies of the app's settings files and folders, an optional portable full backup
//! written by the app (e.g. an `.orbackup` bundle with embedded captures), and `manifest.txt`.
//! A snapshot identical to the previous one is skipped, and the newest [`KEEP`] are kept.
//!
//! The app says what its data is; nothing here knows any app's files.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Snapshots kept per app.
pub const KEEP: usize = 20;
const LAST_VERSION_FILE: &str = ".last_version";
const LAST_FINGERPRINT_FILE: &str = ".last_fingerprint";

/// What to back up.
pub struct Snapshot<'a> {
    pub data_dir: &'a Path,
    pub app_version: &'a str,
    /// Settings files, relative to `data_dir`, copied verbatim when present.
    pub files: &'a [&'a str],
    /// Folders, relative to `data_dir`, whose files (one level) are copied verbatim.
    pub dirs: &'a [&'a str],
    /// Extra content that defines the user's state for "nothing changed" detection, e.g. the
    /// backup payload as JSON (before its files are embedded).
    pub state: &'a [u8],
    /// Writes the app's portable full backup into the given folder and returns the file name it
    /// wrote. Runs only when a snapshot is actually taken.
    pub write_bundle: Option<&'a mut dyn FnMut(&Path) -> Result<String, String>>,
}

pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("backups").join("auto")
}

/// Call once at startup, before loading or migrating anything: if the app version changed since
/// the last run and the app already has user data (`has_user_data`), take an
/// `app-upgrade-from-X-to-Y` snapshot. Records the current version either way.
pub fn on_version_change(s: Snapshot<'_>, has_user_data: bool) -> Result<Option<PathBuf>, String> {
    let root = root(s.data_dir);
    let ver_file = root.join(LAST_VERSION_FILE);
    let prev = std::fs::read_to_string(&ver_file).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let current = s.app_version.to_string();
    let mut created = None;
    if has_user_data && prev.as_deref() != Some(current.as_str()) {
        let reason = match prev.as_deref() {
            Some(old) => format!("app-upgrade-from-{old}-to-{current}"),
            None => format!("app-upgrade-before-{current}"),
        };
        created = create(s, &reason)?;
    }
    std::fs::create_dir_all(&root).map_err(|e| format!("can't create {}: {e}", root.display()))?;
    let _ = crate::store::write_atomic(&ver_file, current.as_bytes());
    Ok(created)
}

/// Takes a snapshot now. `Ok(None)` when nothing changed since the last snapshot.
pub fn create(mut s: Snapshot<'_>, reason: &str) -> Result<Option<PathBuf>, String> {
    let root = root(s.data_dir);
    std::fs::create_dir_all(&root).map_err(|e| format!("can't create {}: {e}", root.display()))?;

    let fp = format!("{:016x}", fingerprint(&s));
    let fp_file = root.join(LAST_FINGERPRINT_FILE);
    if std::fs::read_to_string(&fp_file).is_ok_and(|prev| prev.trim() == fp) && !snapshot_dirs(&root).is_empty() {
        return Ok(None);
    }

    let ts = utc_timestamp_compact();
    let base = format!("{ts}_v{}_{}", tag(s.app_version), tag(reason));
    let mut dir = root.join(&base);
    let mut n = 1;
    while dir.exists() {
        dir = root.join(format!("{base}_{n}"));
        n += 1;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;

    let mut copied = Vec::new();
    for f in s.files {
        let src = s.data_dir.join(f);
        if src.is_file() {
            let dst = dir.join(f);
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&src, &dst).is_ok() {
                copied.push(f.to_string());
            }
        }
    }
    for d in s.dirs {
        for src in files_in(&s.data_dir.join(d)) {
            let Some(name) = src.file_name().and_then(|n| n.to_str()) else { continue };
            let dst_dir = dir.join(d);
            if std::fs::create_dir_all(&dst_dir).is_ok() && std::fs::copy(&src, dst_dir.join(name)).is_ok() {
                copied.push(format!("{d}/{name}"));
            }
        }
    }
    if let Some(write) = s.write_bundle.as_mut() {
        match write(&dir) {
            Ok(name) => copied.push(name),
            Err(e) => copied.push(format!("(full backup failed: {e})")),
        }
    }

    let manifest = format!(
        "OpenRig automatic backup\nTime (UTC):  {ts}\nApp version: v{}\nReason:      {reason}\nFingerprint: {fp}\nFiles:\n{}\n",
        s.app_version,
        copied.iter().map(|f| format!("  - {f}")).collect::<Vec<_>>().join("\n")
    );
    let _ = crate::store::write_atomic(&dir.join("manifest.txt"), manifest.as_bytes());
    let _ = crate::store::write_atomic(&fp_file, fp.as_bytes());
    prune(&root, KEEP);
    Ok(Some(dir))
}

/// Opens the auto-backup folder in the system file manager.
pub fn open_folder(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = root(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    let cmd = "explorer.exe";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd).arg(&dir).spawn().map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Snapshot folders, oldest first.
pub fn snapshot_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| !n.starts_with('.')))
        .collect();
    dirs.sort();
    dirs
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    v.sort();
    v
}

fn prune(root: &Path, keep: usize) {
    let dirs = snapshot_dirs(root);
    if dirs.len() > keep {
        for old in &dirs[..dirs.len() - keep] {
            let _ = std::fs::remove_dir_all(old);
        }
    }
}

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn fingerprint(s: &Snapshot<'_>) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for f in s.files {
        h = fnv(h, f.as_bytes());
        h = fnv(h, &[0]);
        if let Ok(b) = std::fs::read(s.data_dir.join(f)) {
            h = fnv(h, &b);
        }
        h = fnv(h, &[0xFF]);
    }
    for d in s.dirs {
        for p in files_in(&s.data_dir.join(d)) {
            h = fnv(h, p.file_name().and_then(|n| n.to_str()).unwrap_or("").as_bytes());
            if let Ok(b) = std::fs::read(&p) {
                h = fnv(h, &b);
            }
            h = fnv(h, &[0xFE]);
        }
    }
    fnv(h, s.state)
}

fn tag(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    if out.is_empty() { "backup".into() } else { out }
}

/// UTC `YYYYMMDD-HHMMSS` (civil-from-days, no date crate).
fn utc_timestamp_compact() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("openrig_autobk_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("midi")).unwrap();
        d
    }

    #[test]
    fn version_change_snapshots_once_and_dedups() {
        let d = tmp();
        std::fs::write(d.join("presets.json"), b"{}").unwrap();
        std::fs::write(d.join("midi").join("fcb.json"), b"[]").unwrap();
        let snap = |state: &'static [u8]| Snapshot { data_dir: &d, app_version: "1.1.0", files: &["presets.json", "nope.json"], dirs: &["midi"], state, write_bundle: None };
        // First run with data: snapshot.
        let first = on_version_change(snap(b"a"), true).unwrap().expect("snapshot");
        assert!(first.join("presets.json").is_file());
        assert!(first.join("midi").join("fcb.json").is_file());
        assert!(std::fs::read_to_string(first.join("manifest.txt")).unwrap().contains("app-upgrade-before-1.1.0"));
        // Same version again: nothing.
        assert!(on_version_change(snap(b"a"), true).unwrap().is_none());
        // Explicit snapshot with no change: deduplicated.
        assert!(create(snap(b"a"), "before-update").unwrap().is_none());
        // Changed state: new snapshot, with the bundle writer called.
        let mut called = false;
        let mut w = |dir: &Path| {
            called = true;
            std::fs::write(dir.join("Full.orbackup"), b"x").map_err(|e| e.to_string())?;
            Ok("Full.orbackup".to_string())
        };
        let s = Snapshot { data_dir: &d, app_version: "1.1.0", files: &["presets.json"], dirs: &[], state: b"b", write_bundle: Some(&mut w) };
        let second = create(s, "before-update").unwrap().expect("changed");
        assert!(called && second.join("Full.orbackup").is_file());
        assert_eq!(snapshot_dirs(&root(&d)).len(), 2);
    }

    #[test]
    fn timestamp_shape() {
        let t = utc_timestamp_compact();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
    }
}
