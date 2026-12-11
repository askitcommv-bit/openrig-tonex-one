//! Atomic per-user file storage and pure-Rust SHA-256 helpers shared by all OpenRig apps.

use std::io;
use std::path::{Path, PathBuf};

fn join_rel(base: PathBuf, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .fold(base, |p, seg| p.join(seg))
}

/// Returns `<APPDATA | XDG_DATA_HOME | ~/.local/share>/<app_dir_name>`, or
/// `~/Library/Application Support/<app_dir_name>` on macOS.
/// Forward slashes in `app_dir_name` (e.g. `"openrig/tonex-one"`) become native path separators.
#[cfg(target_os = "macos")]
pub fn data_dir_for(app_dir_name: &str) -> PathBuf {
    let base = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support"))
        .unwrap_or_else(std::env::temp_dir);
    join_rel(base, app_dir_name)
}

/// Returns `<APPDATA | XDG_DATA_HOME | ~/.local/share>/<app_dir_name>`, or
/// `~/Library/Application Support/<app_dir_name>` on macOS.
/// Forward slashes in `app_dir_name` (e.g. `"openrig/tonex-one"`) become native path separators.
#[cfg(not(target_os = "macos"))]
pub fn data_dir_for(app_dir_name: &str) -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    join_rel(base, app_dir_name)
}

/// Screenshot mode: points this process's per-user data folder ([`data_dir_for`]) at an empty
/// folder `name` in the temp folder, emptied first. Nothing the user saved (setlists, key and MIDI
/// maps, downloads, sign-ins, window size) shows up in a screenshot, and nothing of theirs is
/// written over. Call it first thing in `main`, before any other thread starts. Returns the folder.
pub fn use_empty_data_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::create_dir_all(&root);
    std::env::set_var("APPDATA", &root);
    std::env::set_var("XDG_DATA_HOME", &root);
    #[cfg(target_os = "macos")]
    std::env::set_var("HOME", &root);
    root
}

const MIGRATION_MARKER: &str = ".migrated_from_legacy";

fn copy_dir_missing(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_missing(&src_path, &dst_path)?;
        } else if ty.is_file() && !dst_path.exists() {
            let _ = std::fs::copy(&src_path, &dst_path);
        }
    }
    Ok(())
}

fn rewrite_json_dir_prefix(path: &Path, legacy_dir: &Path, dst_dir: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let old_s = legacy_dir.to_string_lossy();
    let new_s = dst_dir.to_string_lossy();
    if old_s.is_empty() || old_s == new_s {
        return;
    }
    let old_esc = old_s.replace('\\', "\\\\");
    let new_esc = new_s.replace('\\', "\\\\");
    let old_fwd = old_s.replace('\\', "/");
    let new_fwd = new_s.replace('\\', "/");

    let mut updated = text.replace(&old_esc, &new_esc);
    if old_fwd != old_esc {
        updated = updated.replace(&old_fwd, &new_fwd);
    }
    if old_s != old_esc && old_s != old_fwd {
        updated = updated.replace(old_s.as_ref(), new_s.as_ref());
    }
    if updated != text {
        let _ = write_atomic(path, updated.as_bytes());
    }
}

/// One-time non-destructive migration of selected files and subdirectories from a legacy
/// data directory into a per-target OpenRig directory (e.g. `openrig/tonex-one`).
///
/// - Guarded by `<dst_dir>/.migrated_from_legacy`, so it runs at most once.
/// - Never overwrites files that already exist in `dst_dir`.
/// - Never modifies or removes anything in `legacy_dir` (kept intact as an extra safety net).
/// - Rewrites embedded `legacy_dir` path prefixes inside newly copied `rewrite_json_paths` files.
pub fn migrate_legacy_dir(
    legacy_dir: &Path,
    dst_dir: &Path,
    files: &[&str],
    dirs: &[&str],
    rewrite_json_paths: &[&str],
) -> io::Result<bool> {
    if legacy_dir == dst_dir {
        return Ok(false);
    }
    let marker = dst_dir.join(MIGRATION_MARKER);
    if marker.exists() {
        return Ok(false);
    }
    if !legacy_dir.is_dir() {
        return Ok(false);
    }

    let mut copied_any = false;
    let mut copied_files: Vec<&str> = Vec::new();
    for &fname in files {
        let src = legacy_dir.join(fname);
        if src.is_file() {
            std::fs::create_dir_all(dst_dir)?;
            let dst = dst_dir.join(fname);
            if !dst.exists() {
                std::fs::copy(&src, &dst)?;
                copied_any = true;
                copied_files.push(fname);
            }
        }
    }
    for &dname in dirs {
        let src = legacy_dir.join(dname);
        if src.is_dir() {
            std::fs::create_dir_all(dst_dir)?;
            copy_dir_missing(&src, &dst_dir.join(dname))?;
            copied_any = true;
        }
    }
    for &jname in rewrite_json_paths {
        if copied_files.contains(&jname) {
            rewrite_json_dir_prefix(&dst_dir.join(jname), legacy_dir, dst_dir);
        }
    }

    std::fs::create_dir_all(dst_dir)?;
    let _ = write_atomic(
        &marker,
        format!("migrated_from={}\n", legacy_dir.display()).as_bytes(),
    );
    Ok(copied_any)
}

/// Path to a per-controller MIDI mapping JSON file inside `data_dir/midi/`.
pub fn midi_map_path(data_dir: &Path, controller: &str) -> PathBuf {
    data_dir
        .join("midi")
        .join(format!("{}.json", safe_file_name(controller)))
}

/// Reads a UTF-8 text file if present and readable.
pub fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Files [`read_json_or_set_aside`] moved out of the way this run, for [`take_set_aside`].
static SET_ASIDE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Renames `path` to `<stem>.unreadable-<unix time>.json` beside it, so whatever the app saves next
/// can't overwrite it, and returns the new path.
pub fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("settings");
    let mut to = path.with_file_name(format!("{stem}.unreadable-{secs}.json"));
    for n in 1.. {
        if !to.exists() {
            break;
        }
        to = path.with_file_name(format!("{stem}.unreadable-{secs}-{n}.json"));
    }
    std::fs::rename(path, &to)?;
    Ok(to)
}

/// A JSON file the app saves: `None` when there is none yet. A file that is there but can't be read
/// or parsed (damaged, hand-edited, from a newer version) is set aside ([`set_aside`]) and `None`
/// returned, so the app starts fresh without losing it; [`take_set_aside`] lists it for a message.
/// If it can't even be renamed, the app is better off not starting fresh: the error is returned.
pub fn read_json_or_set_aside<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let text = match std::fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(bytes) => bytes,
    };
    if let Ok(v) = serde_json::from_slice(&text) {
        return Ok(Some(v));
    }
    let to = set_aside(path)?;
    SET_ASIDE.lock().unwrap_or_else(|e| e.into_inner()).push(to);
    Ok(None)
}

/// The files set aside since the last call (see [`read_json_or_set_aside`]), oldest first.
pub fn take_set_aside() -> Vec<PathBuf> {
    std::mem::take(&mut *SET_ASIDE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The user-facing line for files [`take_set_aside`] returned, or `None` when there are none.
pub fn set_aside_note(files: &[PathBuf]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let names: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
    Some(format!(
        "Some settings couldn't be read, so they start fresh. The old files are kept, never saved over: {}",
        names.join(", ")
    ))
}

/// Atomically writes `bytes` to `path` via a sibling `.tmp` file + rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Sanitizes an arbitrary label into a cross-platform filename stem.
pub fn safe_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Pure-Rust FIPS 180-4 SHA-256 digest (zero external crypto crate dependencies).
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// Formats a 32-byte SHA-256 digest as lowercase 64-character hex.
pub fn sha256_hex(d: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// How the system file manager is asked to show `file` selected in its folder: Explorer's
/// `/select,"<file>"` (one raw argument, quoted for paths with spaces), Finder's `open -R`, and
/// on Linux, where no file manager option is standard, the folder through `xdg-open`.
pub fn show_in_folder_command(file: &Path) -> (&'static str, String) {
    if cfg!(target_os = "windows") {
        ("explorer.exe", format!("/select,\"{}\"", file.display()))
    } else if cfg!(target_os = "macos") {
        ("open", format!("-R {}", file.display()))
    } else {
        ("xdg-open", file.parent().unwrap_or(file).display().to_string())
    }
}

/// Opens the system file manager on the folder `file` is in, with the file selected where the
/// platform can. Returns at once (the file manager is spawned, not waited for).
pub fn show_in_folder(file: &Path) -> Result<(), String> {
    if !file.exists() {
        return Err(format!("{} isn't there any more", file.display()));
    }
    // The file manager resolves a relative path against its own folder, not ours.
    let abs = std::path::absolute(file).map_err(|e| e.to_string())?;
    let file = abs.as_path();
    // Android has no file manager to spawn: the app's folder opens in Files (core's documents provider).
    if cfg!(target_os = "android") {
        return crate::platform::open_folder(file.parent().unwrap_or(file));
    }
    let (cmd, _) = show_in_folder_command(file);
    let mut c = std::process::Command::new(cmd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        c.raw_arg(show_in_folder_command(file).1);
    }
    #[cfg(target_os = "macos")]
    c.arg("-R").arg(file);
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    c.arg(file.parent().unwrap_or(file));
    c.spawn().map(|_| ()).map_err(|e| format!("couldn't open the folder: {e}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unreadable_settings_file_is_set_aside_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("openrig-store-aside-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("favourites.json");
        assert!(matches!(read_json_or_set_aside::<Vec<u32>>(&path), Ok(None)), "no file yet");
        std::fs::write(&path, "[1, 2, 3]").unwrap();
        assert_eq!(read_json_or_set_aside::<Vec<u32>>(&path).unwrap(), Some(vec![1, 2, 3]));
        std::fs::write(&path, "[1, 2,").unwrap();
        let _ = take_set_aside();
        assert!(matches!(read_json_or_set_aside::<Vec<u32>>(&path), Ok(None)));
        assert!(!path.exists(), "moved out of the way of the next save");
        let kept = take_set_aside();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "[1, 2,");
        assert!(set_aside_note(&kept).unwrap().contains("favourites.unreadable-"));
        assert!(take_set_aside().is_empty() && set_aside_note(&[]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    /// The backup's file name opens its folder with the file selected; a path with spaces stays
    /// one argument on Windows.
    #[test]
    fn show_in_folder_selects_the_file() {
        let file = Path::new("C:/Users/A B/backups/stock.bin");
        let (cmd, arg) = show_in_folder_command(file);
        if cfg!(target_os = "windows") {
            assert_eq!((cmd, arg.as_str()), ("explorer.exe", "/select,\"C:/Users/A B/backups/stock.bin\""));
        } else if cfg!(target_os = "macos") {
            assert_eq!(cmd, "open");
        } else {
            assert_eq!((cmd, arg.as_str()), ("xdg-open", "C:/Users/A B/backups"));
        }
        assert!(show_in_folder(Path::new("no/such/dir/stock.bin")).is_err());
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(&sha256_bytes(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(&sha256_bytes(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn safe_file_name_sanitizes() {
        assert_eq!(safe_file_name("APC mini mk2 / Ch 1"), "APC_mini_mk2___Ch_1");
    }

    #[test]
    fn data_dir_for_supports_nested_target_subfolders() {
        let p = data_dir_for("openrig/tonex-one");
        let comps: Vec<String> = p
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let n = comps.len();
        assert!(n >= 2);
        assert_eq!(comps[n - 2], "openrig");
        assert_eq!(comps[n - 1], "tonex-one");
    }

    #[test]
    fn migrate_legacy_dir_copies_selected_files_rewrites_json_paths_and_leaves_legacy_intact() {
        let root = std::env::temp_dir().join(format!("openrig_mig_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let legacy = root.join("pod-hd-open");
        let dst = root.join("openrig").join("tonex-one");
        std::fs::create_dir_all(legacy.join("tone3000").join("amp1")).unwrap();
        std::fs::create_dir_all(legacy.join("backups").join("auto")).unwrap();

        let cap_in_legacy = legacy.join("tone3000").join("amp1").join("clean.nam");
        std::fs::write(&cap_in_legacy, b"NAM_DATA").unwrap();
        std::fs::write(legacy.join("backups").join("stock.bin"), b"STOCK").unwrap();
        std::fs::write(legacy.join("library.bin"), b"POD_ONLY_DATA").unwrap();

        let presets_json = serde_json::json!({
            "nam_path": cap_in_legacy.to_string_lossy(),
            "external_path": "D:\\External\\cab.wav"
        })
        .to_string();
        std::fs::write(legacy.join("tonex_presets.json"), &presets_json).unwrap();

        let migrated = migrate_legacy_dir(
            &legacy,
            &dst,
            &["tonex_presets.json"],
            &["tone3000", "backups"],
            &["tonex_presets.json"],
        )
        .unwrap();
        assert!(migrated);

        // Selected files and subdirs copied; POD-only file skipped; legacy kept intact.
        assert!(dst.join("tonex_presets.json").is_file());
        assert!(dst.join("tone3000").join("amp1").join("clean.nam").is_file());
        assert!(dst.join("backups").join("stock.bin").is_file());
        assert!(!dst.join("library.bin").exists());
        assert!(legacy.join("tonex_presets.json").is_file());
        assert!(legacy.join("library.bin").is_file());

        // Embedded path inside copied JSON points to the new `openrig/tonex-one` folder; external path untouched.
        let new_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dst.join("tonex_presets.json")).unwrap())
                .unwrap();
        let expected_cap = dst.join("tone3000").join("amp1").join("clean.nam");
        assert_eq!(new_json["nam_path"].as_str().unwrap(), expected_cap.to_string_lossy());
        assert_eq!(new_json["external_path"].as_str().unwrap(), "D:\\External\\cab.wav");

        // Second call is idempotent and never overwrites newer edits in `dst`.
        std::fs::write(dst.join("tonex_presets.json"), r#"{"edited":true}"#).unwrap();
        let second = migrate_legacy_dir(
            &legacy,
            &dst,
            &["tonex_presets.json"],
            &["tone3000", "backups"],
            &["tonex_presets.json"],
        )
        .unwrap();
        assert!(!second);
        assert_eq!(
            std::fs::read_to_string(dst.join("tonex_presets.json")).unwrap(),
            r#"{"edited":true}"#
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
