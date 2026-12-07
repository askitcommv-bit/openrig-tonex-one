//! Automatic pre-update full backups of all ToneX One setlists, presets, and settings.
//!
//! Snapshots live under `<data_dir>/backups/auto/<YYYYMMDD-HHMMSS>_v<ver>_<reason>/` and include:
//!   - `ToneX-One-Full-Backup.txbackup`: complete portable bundle (all setlists, FX favorites,
//!     hardware settings, and embedded `.nam`/`.namb`/`.wav` assets), 1-click restorable via
//!     `Import Full Backup…`.
//!   - Verbatim copies of all user settings files (`tonex_presets.json`, `tonex_fx_favorites.json`,
//!     `key_mappings.json`, `tonex_window_state.ui.json`, `tonex_window_state.json`, `midi/*.json`).
//!   - `manifest.txt`: human-readable summary of what was backed up and why.
//!
//! Consecutive identical states are deduplicated via content fingerprint, and the newest
//! [`MAX_AUTO_BACKUPS`] snapshots are retained automatically.

use crate::tonex_bundle::{export_full_backup, BundlePayload};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_AUTO_BACKUPS: usize = 20;
const LAST_VERSION_FILE: &str = ".last_version";
const LAST_FINGERPRINT_FILE: &str = ".last_fingerprint";
const TXBACKUP_NAME: &str = "ToneX-One-Full-Backup.txbackup";

/// Top-level JSON settings files inside `data_dir` copied verbatim into every auto-backup.
const SETTINGS_FILES: &[&str] = &[
    "tonex_presets.json",
    "tonex_fx_favorites.json",
    "key_mappings.json",
    "tonex_window_state.ui.json",
    "tonex_window_state.json",
];

pub fn auto_backup_root(data_dir: &Path) -> PathBuf {
    data_dir.join("backups").join("auto")
}

/// Runs once on startup before any bank migration/save: if `tonex_presets.json` exists and the
/// app version changed since the last recorded run, writes a `pre-app-upgrade` full backup.
pub fn snapshot_on_app_version_change(
    data_dir: &Path,
    current_ver: &str,
    payload: Option<BundlePayload>,
) -> Result<Option<PathBuf>> {
    let root = auto_backup_root(data_dir);
    let ver_file = root.join(LAST_VERSION_FILE);
    let prev_ver = std::fs::read_to_string(&ver_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut created = None;
    let has_bank = data_dir.join("tonex_presets.json").exists();
    if has_bank && prev_ver.as_deref() != Some(current_ver) {
        let tag = match prev_ver.as_deref() {
            Some(old) => format!("from-{old}-to-{current_ver}"),
            None => format!("before-{current_ver}"),
        };
        created = create_snapshot(data_dir, current_ver, &format!("app-upgrade-{tag}"), payload)?;
    }

    std::fs::create_dir_all(&root)
        .with_context(|| format!("create auto-backup dir {}", root.display()))?;
    let _ = pod_store::write_atomic(&ver_file, current_ver.as_bytes());
    Ok(created)
}

/// Creates a full timestamped backup of all setlists and settings under `<data_dir>/backups/auto/`.
/// Returns `Ok(None)` when the exact same content was already backed up in the most recent snapshot.
pub fn create_snapshot(
    data_dir: &Path,
    app_ver: &str,
    reason: &str,
    payload: Option<BundlePayload>,
) -> Result<Option<PathBuf>> {
    let root = auto_backup_root(data_dir);
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create auto-backup dir {}", root.display()))?;

    let fp = compute_fingerprint(data_dir, payload.as_ref());
    let fp_hex = format!("{fp:016x}");
    let fp_file = root.join(LAST_FINGERPRINT_FILE);
    if let Ok(prev) = std::fs::read_to_string(&fp_file) {
        if prev.trim() == fp_hex && !list_snapshot_dirs(&root).is_empty() {
            return Ok(None);
        }
    }

    let ts = utc_timestamp_compact();
    let safe_reason = sanitize_tag(reason);
    let safe_ver = sanitize_tag(app_ver);
    let base_name = format!("{ts}_v{safe_ver}_{safe_reason}");
    let mut snap_dir = root.join(&base_name);
    let mut suffix = 1u32;
    while snap_dir.exists() {
        snap_dir = root.join(format!("{base_name}_{suffix}"));
        suffix += 1;
    }
    std::fs::create_dir_all(&snap_dir)
        .with_context(|| format!("create snapshot dir {}", snap_dir.display()))?;

    let mut copied_files: Vec<String> = Vec::new();
    for &fname in SETTINGS_FILES {
        let src = data_dir.join(fname);
        if src.is_file() {
            let dst = snap_dir.join(fname);
            if std::fs::copy(&src, &dst).is_ok() {
                copied_files.push(fname.to_string());
            }
        }
    }

    // Copy all MIDI controller mapping JSON files under `data_dir/midi/`.
    let midi_src = data_dir.join("midi");
    if midi_src.is_dir() {
        let midi_dst = snap_dir.join("midi");
        let mut midi_dir_ready = false;
        if let Ok(entries) = std::fs::read_dir(&midi_src) {
            let mut names: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            names.sort();
            for src in names {
                if let Some(name) = src.file_name().and_then(|s| s.to_str()) {
                    if !midi_dir_ready {
                        if std::fs::create_dir_all(&midi_dst).is_err() {
                            break;
                        }
                        midi_dir_ready = true;
                    }
                    if std::fs::copy(&src, midi_dst.join(name)).is_ok() {
                        copied_files.push(format!("midi/{name}"));
                    }
                }
            }
        }
    }

    let mut embedded_assets = 0usize;
    let mut setlist_count = 0usize;
    if let Some(p) = payload {
        if let BundlePayload::FullBackup { ref setlists, .. } = p {
            setlist_count = setlists.len();
        }
        let bundle_path = snap_dir.join(TXBACKUP_NAME);
        embedded_assets = export_full_backup(&bundle_path, p)?;
        copied_files.push(TXBACKUP_NAME.to_string());
    }

    let manifest = format!(
        "OpenRig Automatic Pre-Update Backup\n\
         Timestamp (UTC): {ts}\n\
         App Version:     v{app_ver}\n\
         Trigger:         {reason}\n\
         Setlists:        {setlist_count}\n\
         Embedded Assets: {embedded_assets}\n\
         Fingerprint:     {fp_hex}\n\
         Files:\n{}\n",
        copied_files
            .iter()
            .map(|f| format!("  - {f}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let _ = pod_store::write_atomic(&snap_dir.join("manifest.txt"), manifest.as_bytes());
    let _ = pod_store::write_atomic(&fp_file, fp_hex.as_bytes());

    prune_old_snapshots(&root, MAX_AUTO_BACKUPS);
    Ok(Some(snap_dir))
}

/// Opens `<data_dir>/backups/auto/` in the OS file manager.
pub fn open_folder(data_dir: &Path) -> Result<PathBuf> {
    let dir = auto_backup_root(data_dir);
    std::fs::create_dir_all(&dir)?;
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
    Ok(dir)
}

fn list_snapshot_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    dirs.sort();
    dirs
}

fn prune_old_snapshots(root: &Path, keep: usize) {
    let dirs = list_snapshot_dirs(root);
    if dirs.len() <= keep {
        return;
    }
    let remove_count = dirs.len() - keep;
    for old in &dirs[..remove_count] {
        let _ = std::fs::remove_dir_all(old);
    }
}

fn fnv1a_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn compute_fingerprint(data_dir: &Path, payload: Option<&BundlePayload>) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for &fname in SETTINGS_FILES {
        h = fnv1a_update(h, fname.as_bytes());
        h = fnv1a_update(h, &[0]);
        if let Ok(bytes) = std::fs::read(data_dir.join(fname)) {
            h = fnv1a_update(h, &bytes);
        }
        h = fnv1a_update(h, &[0xFF]);
    }
    let midi_dir = data_dir.join("midi");
    if midi_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&midi_dir) {
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            paths.sort();
            for p in paths {
                if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
                    h = fnv1a_update(h, n.as_bytes());
                }
                if let Ok(bytes) = std::fs::read(&p) {
                    h = fnv1a_update(h, &bytes);
                }
                h = fnv1a_update(h, &[0xFE]);
            }
        }
    }
    if let Some(p) = payload {
        if let Ok(json) = serde_json::to_vec(p) {
            h = fnv1a_update(h, &json);
        }
    }
    h
}

fn sanitize_tag(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "backup".into()
    } else {
        out
    }
}

/// UTC `YYYYMMDD-HHMMSS` using Howard Hinnant's civil-from-days algorithm (zero external deps).
fn utc_timestamp_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::TonexSetlist;
    use crate::tonex_bundle::import_bundle;
    use pod_midi::tonex::{TonexKnobMap, TonexKnobTarget};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openrig_auto_backup_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_payload(nam_path: Option<String>) -> BundlePayload {
        let mut slots = vec![crate::tonex::TonexPreset::default(); 16];
        slots[0].name = "Clean 12-Str".into();
        slots[0].capture_path = nam_path;
        let sl = TonexSetlist {
            name: "Live Rig".into(),
            slots,
        };
        let mut gk = TonexKnobMap::default();
        gk.layers[0][0] = Some(TonexKnobTarget { block: 2, pidx: 0 });
        BundlePayload::FullBackup {
            setlists: vec![sl],
            active_setlist: 0,
            fx_favorites: Vec::new(),
            vol_follow_knob: true,
            hp_boost_cc: 42,
            input_trim_cc: 68,
            stomp_mode: 2,
            ab_slot_a: 0,
            ab_slot_b: 3,
            ext_count: 6,
            ext_led_mode: 1,
            ext_bank_colors: [0, 1, 2, 3],
            ext_slots: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
            trails_enabled: true,
            tuner_hold_enabled: true,
            tuner_mute: true,
            auto_level_nam: true,
            stomp_hold_action: 1,
            stomp_lock_mask: 0x0080,
            global_knobs: gk,
        }
    }

    #[test]
    fn snapshot_backs_up_all_setlists_settings_midi_and_restorable_txbackup() {
        let dir = make_temp_dir("full");
        std::fs::write(dir.join("tonex_presets.json"), r#"{"active_setlist":0}"#).unwrap();
        std::fs::write(dir.join("tonex_fx_favorites.json"), "[]").unwrap();
        std::fs::write(dir.join("key_mappings.json"), r#"{"keys":[]}"#).unwrap();
        std::fs::write(dir.join("tonex_window_state.ui.json"), r#"{"zoom":1.0}"#).unwrap();
        std::fs::create_dir_all(dir.join("midi")).unwrap();
        std::fs::write(dir.join("midi").join("apc_mini.json"), r#"{"entries":[1]}"#).unwrap();
        let fake_nam = dir.join("test_amp.nam");
        std::fs::write(&fake_nam, b"NAM_CAPTURE_BYTES_12345").unwrap();

        let snap = create_snapshot(
            &dir,
            "1.4.48",
            "pre-fw-install",
            Some(sample_payload(Some(fake_nam.to_string_lossy().into_owned()))),
        )
        .unwrap()
        .expect("expected snapshot dir");

        assert!(snap.join("tonex_presets.json").is_file());
        assert!(snap.join("tonex_fx_favorites.json").is_file());
        assert!(snap.join("key_mappings.json").is_file());
        assert!(snap.join("tonex_window_state.ui.json").is_file());
        assert!(snap.join("midi").join("apc_mini.json").is_file());
        assert!(snap.join("manifest.txt").is_file());

        let bundle_path = snap.join(TXBACKUP_NAME);
        assert!(bundle_path.is_file());
        let (restored, unpacked) = import_bundle(&bundle_path).unwrap();
        assert_eq!(unpacked, 1, "embedded NAM asset should unpack cleanly");
        match restored {
            BundlePayload::FullBackup {
                setlists,
                hp_boost_cc,
                stomp_hold_action,
                stomp_lock_mask,
                global_knobs,
                ..
            } => {
                assert_eq!(setlists.len(), 1);
                assert_eq!(setlists[0].name, "Live Rig");
                assert_eq!(setlists[0].slots[0].name, "Clean 12-Str");
                assert_eq!(hp_boost_cc, 42);
                assert_eq!(stomp_hold_action, 1);
                assert_eq!(stomp_lock_mask, 0x0080);
                assert_eq!(
                    global_knobs.layers[0][0],
                    Some(TonexKnobTarget { block: 2, pidx: 0 })
                );
            }
            _ => panic!("expected FullBackup payload"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_deduplicates_identical_state_and_creates_new_on_change() {
        let dir = make_temp_dir("dedup");
        std::fs::write(dir.join("tonex_presets.json"), r#"{"v":1}"#).unwrap();

        let first = create_snapshot(&dir, "1.4.48", "pre-fw-boot", Some(sample_payload(None))).unwrap();
        assert!(first.is_some());

        // Identical content immediately afterwards skips duplicate creation.
        let second = create_snapshot(&dir, "1.4.48", "pre-fw-install", Some(sample_payload(None))).unwrap();
        assert!(second.is_none());

        // Changing a setting produces a fresh snapshot.
        std::fs::write(dir.join("tonex_presets.json"), r#"{"v":2}"#).unwrap();
        let third = create_snapshot(&dir, "1.4.48", "pre-fw-install", Some(sample_payload(None))).unwrap();
        assert!(third.is_some());
        assert_eq!(list_snapshot_dirs(&auto_backup_root(&dir)).len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_version_change_triggers_once_per_version() {
        let dir = make_temp_dir("ver");
        std::fs::write(dir.join("tonex_presets.json"), r#"{"bank":"old"}"#).unwrap();

        let s1 = snapshot_on_app_version_change(&dir, "1.4.48", Some(sample_payload(None))).unwrap();
        assert!(s1.is_some(), "first launch on new version should auto-backup");

        // Same version relaunch does nothing.
        let s2 = snapshot_on_app_version_change(&dir, "1.4.48", Some(sample_payload(None))).unwrap();
        assert!(s2.is_none(), "same version relaunch must not create another backup");

        // Next version with modified presets triggers a new backup.
        std::fs::write(dir.join("tonex_presets.json"), r#"{"bank":"updated"}"#).unwrap();
        let s3 = snapshot_on_app_version_change(&dir, "1.4.49", Some(sample_payload(None))).unwrap();
        assert!(s3.is_some(), "upgrading to v1.4.49 should auto-backup");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_newest_twenty_snapshots() {
        let dir = make_temp_dir("prune");
        let root = auto_backup_root(&dir);
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..25u32 {
            let p = root.join(format!("20261207-1200{i:02}_v1.4.48_test"));
            std::fs::create_dir_all(&p).unwrap();
        }
        prune_old_snapshots(&root, MAX_AUTO_BACKUPS);
        let kept = list_snapshot_dirs(&root);
        assert_eq!(kept.len(), MAX_AUTO_BACKUPS);
        assert!(kept[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("20261207-120005"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
