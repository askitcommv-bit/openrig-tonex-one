//! Self-contained portable Export / Import bundles for ToneX One:
//!   - Single Preset (`.txpreset`)
//!   - Single 16-Slot Setlist (`.txsetlist`)
//!   - Complete Backup (`.txbackup` — all Setlists + FX Favorites + Hardware Settings)
//!
//! Every referenced `.nam` / `.namb` capture and `.wav` Cab IR is embedded (base64, deduplicated)
//! inside the bundle and unpacked into `pod_store::data_dir()/imported/<hash>/<original name>` on
//! import, so any shared preset, setlist, or backup works on another PC and every capture keeps its
//! own name (the Amp / NAM card shows the capture's file name).

use crate::fx_favorites::FxPresetEntry;
use crate::tonex::{TonexPreset, TonexSetlist};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedFile {
    pub filename: String,
    pub data_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BundlePayload {
    Preset {
        preset: TonexPreset,
    },
    Setlist {
        setlist: TonexSetlist,
    },
    FullBackup {
        setlists: Vec<TonexSetlist>,
        active_setlist: usize,
        #[serde(default)]
        fx_favorites: Vec<FxPresetEntry>,
        #[serde(default)]
        vol_follow_knob: bool,
        #[serde(default)]
        hp_boost_cc: u8,
        #[serde(default)]
        input_trim_cc: u8,
        #[serde(default)]
        stomp_mode: u8,
        #[serde(default)]
        ab_slot_a: u8,
        #[serde(default)]
        ab_slot_b: u8,
        #[serde(default)]
        ext_count: u8,
        #[serde(default)]
        ext_led_mode: u8,
        #[serde(default)]
        ext_bank_colors: [u8; 4],
        #[serde(default)]
        ext_slots: [u8; 16],
        #[serde(default)]
        trails_enabled: bool,
        #[serde(default)]
        tuner_hold_enabled: bool,
        #[serde(default)]
        tuner_mute: bool,
        #[serde(default)]
        auto_level_nam: bool,
        #[serde(default)]
        stomp_hold_action: u8,
        #[serde(default)]
        stomp_lock_mask: u16,
        #[serde(default)]
        global_knobs: pod_midi::tonex::TonexKnobMap,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TonexBundle {
    pub format: String,
    pub version: u32,
    #[serde(flatten)]
    pub payload: BundlePayload,
    #[serde(default)]
    pub files: BTreeMap<String, EmbeddedFile>,
}

const BUNDLE_FORMAT: &str = "tonex-one-open-bundle";
const BUNDLE_VERSION: u32 = 1;
const EMBED_PREFIX: &str = "embedded://";

/// Where imported bundles unpack their NAM / IR files.
fn imported_dir() -> PathBuf {
    pod_store::data_dir().join("imported")
}

/// `name` without the prefix a pre-v1.4.75 import gave it. That import wrote each file as
/// `<first 8 hex digits of its content hash>_<name>`, so a prefix equal to the file's own hash
/// (`hash`, [`fnv1a_64`] of its bytes) is always ours: dropping it on export and on import gives
/// the capture its name back and never stacks prefixes. Any other name is kept as it is.
fn without_import_prefix(name: &str, hash: u64) -> &str {
    name.strip_prefix(&format!("{:08x}_", hash >> 32)).filter(|n| !n.is_empty()).unwrap_or(name)
}

/// `name` as a file on any OS: only what Windows, macOS or Linux can't store is replaced
/// (`\ / : * ? " < > |` and control characters; no trailing dot or space), at most 120 characters.
/// Accents and other letters stay, so the capture's name reads as its maker wrote it.
fn disk_file_name(name: &str) -> String {
    let s: String = name
        .chars()
        .take(120)
        .map(|c| if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    let s = s.trim_end_matches(['.', ' ']).trim_start();
    if s.is_empty() { "file.bin".into() } else { s.to_string() }
}

fn embed_path(opt: &mut Option<String>, files: &mut BTreeMap<String, EmbeddedFile>) {
    let Some(raw_path) = opt.clone() else { return };
    if raw_path.starts_with(EMBED_PREFIX) {
        return;
    }
    let p = Path::new(&raw_path);
    let Ok(bytes) = std::fs::read(p) else { return };
    let hash = fnv1a_64(&bytes);
    let fname = without_import_prefix(p.file_name().and_then(|s| s.to_str()).unwrap_or("asset.bin"), hash).to_string();
    let key = format!("{hash:016x}_{}", sanitize_filename(&fname));
    files.entry(key.clone()).or_insert_with(|| EmbeddedFile {
        filename: fname,
        data_b64: b64_encode(&bytes),
    });
    *opt = Some(format!("{EMBED_PREFIX}{key}"));
}

fn embed_preset_assets(preset: &mut TonexPreset, files: &mut BTreeMap<String, EmbeddedFile>) {
    embed_path(&mut preset.capture_path, files);
    embed_path(&mut preset.nam2_capture_path, files);
    embed_path(&mut preset.cab1_ir_path, files);
    embed_path(&mut preset.cab2_ir_path, files);
}

fn unpack_path(opt: &mut Option<String>, files: &BTreeMap<String, EmbeddedFile>, out_dir: &Path) {
    let Some(raw) = opt.clone() else { return };
    let Some(key) = raw.strip_prefix(EMBED_PREFIX) else { return };
    let Some(ef) = files.get(key) else {
        *opt = None;
        return;
    };
    let Ok(bytes) = b64_decode(&ef.data_b64) else {
        *opt = None;
        return;
    };
    // One folder per file content, the file under its own name: no clashes, and the name the
    // app shows (the file name) is the capture's, not a hash.
    let short_hash = key.split('_').next().unwrap_or("asset");
    let dir = out_dir.join(&short_hash[..short_hash.len().min(16)]);
    // A bundle exported from files an older import unpacked still carries their prefix.
    let name = u64::from_str_radix(short_hash, 16).map_or(ef.filename.as_str(), |h| without_import_prefix(&ef.filename, h));
    let dst: PathBuf = dir.join(disk_file_name(name));
    if !dst.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = pod_store::write_atomic(&dst, &bytes);
    }
    *opt = Some(dst.to_string_lossy().into_owned());
}

/// Keeps a copy of `src`, a NAM capture or IR the user picked, in the import folder, laid out as
/// bundle imports lay theirs out (one folder per file content, the file under its own name), and
/// returns where it is. Android: a picked file is a cache copy the system may delete.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn keep_imported_copy(src: &Path) -> std::io::Result<PathBuf> {
    keep_copy_in(&imported_dir(), src)
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn keep_copy_in(out_dir: &Path, src: &Path) -> std::io::Result<PathBuf> {
    let bytes = std::fs::read(src)?;
    let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("asset.bin");
    let dst = out_dir.join(format!("{:016x}", fnv1a_64(&bytes))).join(disk_file_name(name));
    if !dst.exists() {
        pod_store::write_atomic(&dst, &bytes)?;
    }
    Ok(dst)
}

fn unpack_preset_assets(preset: &mut TonexPreset, files: &BTreeMap<String, EmbeddedFile>, out_dir: &Path) {
    unpack_path(&mut preset.capture_path, files, out_dir);
    unpack_path(&mut preset.nam2_capture_path, files, out_dir);
    unpack_path(&mut preset.cab1_ir_path, files, out_dir);
    unpack_path(&mut preset.cab2_ir_path, files, out_dir);
}

pub fn export_preset(path: &Path, mut preset: TonexPreset) -> Result<usize> {
    let mut files = BTreeMap::new();
    embed_preset_assets(&mut preset, &mut files);
    let n_files = files.len();
    let bundle = TonexBundle {
        format: BUNDLE_FORMAT.into(),
        version: BUNDLE_VERSION,
        payload: BundlePayload::Preset { preset },
        files,
    };
    let json = serde_json::to_string_pretty(&bundle)?;
    pod_store::write_atomic(path, json.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    Ok(n_files)
}

pub fn export_setlist(path: &Path, mut setlist: TonexSetlist) -> Result<usize> {
    let mut files = BTreeMap::new();
    for p in &mut setlist.slots {
        embed_preset_assets(p, &mut files);
    }
    let n_files = files.len();
    let bundle = TonexBundle {
        format: BUNDLE_FORMAT.into(),
        version: BUNDLE_VERSION,
        payload: BundlePayload::Setlist { setlist },
        files,
    };
    let json = serde_json::to_string_pretty(&bundle)?;
    pod_store::write_atomic(path, json.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    Ok(n_files)
}

pub fn export_full_backup(path: &Path, mut payload: BundlePayload) -> Result<usize> {
    let mut files = BTreeMap::new();
    if let BundlePayload::FullBackup { setlists, .. } = &mut payload {
        for sl in setlists {
            for p in &mut sl.slots {
                embed_preset_assets(p, &mut files);
            }
        }
    }
    let n_files = files.len();
    let bundle = TonexBundle {
        format: BUNDLE_FORMAT.into(),
        version: BUNDLE_VERSION,
        payload,
        files,
    };
    let json = serde_json::to_string_pretty(&bundle)?;
    pod_store::write_atomic(path, json.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    Ok(n_files)
}

pub fn import_bundle(path: &Path) -> Result<(BundlePayload, usize)> {
    import_bundle_into(path, &imported_dir())
}

/// [`import_bundle`], unpacking the embedded files into `out_dir`.
fn import_bundle_into(path: &Path, out_dir: &Path) -> Result<(BundlePayload, usize)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut bundle: TonexBundle =
        serde_json::from_str(&text).with_context(|| format!("parsing {} as ToneX bundle", path.display()))?;
    if bundle.format != BUNDLE_FORMAT {
        bail!("Unrecognized bundle format \"{}\"", bundle.format);
    }
    let n_files = bundle.files.len();
    match &mut bundle.payload {
        BundlePayload::Preset { preset } => {
            unpack_preset_assets(preset, &bundle.files, out_dir);
        }
        BundlePayload::Setlist { setlist } => {
            for p in &mut setlist.slots {
                unpack_preset_assets(p, &bundle.files, out_dir);
            }
        }
        BundlePayload::FullBackup { setlists, .. } => {
            for sl in setlists {
                for p in &mut sl.slots {
                    unpack_preset_assets(p, &bundle.files, out_dir);
                }
            }
        }
    }
    Ok((bundle.payload, n_files))
}

fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.trim().is_empty() { "file.bin".into() } else { s }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

const B64_TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TBL[((n >> 18) & 63) as usize] as char);
        out.push(B64_TBL[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { B64_TBL[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_TBL[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn b64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as u32),
        b'a'..=b'z' => Some((b - b'a' + 26) as u32),
        b'0'..=b'9' => Some((b - b'0' + 52) as u32),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn b64_decode(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = [0u32; 4];
    let mut n = 0usize;
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            buf[n] = 0;
            n += 1;
            pad += 1;
        } else if let Some(v) = b64_val(b) {
            buf[n] = v;
            n += 1;
        } else {
            bail!("invalid base64 byte");
        }
        if n == 4 {
            let v = (buf[0] << 18) | (buf[1] << 12) | (buf[2] << 6) | buf[3];
            out.push(((v >> 16) & 0xFF) as u8);
            if pad < 2 {
                out.push(((v >> 8) & 0xFF) as u8);
            }
            if pad < 1 {
                out.push((v & 0xFF) as u8);
            }
            n = 0;
            pad = 0;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openrig-bundle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_kept_copy_sits_in_its_content_folder_under_its_own_name() {
        let d = scratch("keep");
        let src = d.join("My Cab.wav");
        std::fs::write(&src, b"RIFF cab").unwrap();
        let out = d.join("imported");
        let kept = keep_copy_in(&out, &src).unwrap();
        assert_eq!(kept, out.join(format!("{:016x}", fnv1a_64(b"RIFF cab"))).join("My Cab.wav"));
        assert_eq!(std::fs::read(&kept).unwrap(), b"RIFF cab");
        // The same file again: the same copy. Another file of that name: its own folder.
        assert_eq!(keep_copy_in(&out, &src).unwrap(), kept);
        std::fs::write(&src, b"RIFF other").unwrap();
        let other = keep_copy_in(&out, &src).unwrap();
        assert_ne!(other, kept);
        assert_eq!(std::fs::read(&kept).unwrap(), b"RIFF cab");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn stem(p: &Option<String>) -> String {
        Path::new(p.as_deref().unwrap()).file_stem().unwrap().to_string_lossy().into_owned()
    }

    /// A full restore lost the NAM's name: files came back as `<hash>_<name>` and the Amp / NAM
    /// card shows the file name. Export, import, and the capture is called what it was.
    #[test]
    fn a_restored_backup_keeps_every_capture_and_ir_name() {
        let src = scratch("src");
        let (nam, ir) = (src.join("3_Plexi Crunch \u{e9}t\u{e9}.nam"), src.join("V30 SM57.wav"));
        std::fs::write(&nam, b"nam bytes").unwrap();
        std::fs::write(&ir, b"ir bytes").unwrap();
        let preset = TonexPreset {
            capture_path: Some(nam.to_string_lossy().into_owned()),
            cab1_ir_path: Some(ir.to_string_lossy().into_owned()),
            ..TonexPreset::default()
        };
        let file = src.join("one.txpreset");
        export_preset(&file, preset).unwrap();

        let out = scratch("out");
        let (payload, n) = import_bundle_into(&file, &out).unwrap();
        assert_eq!(n, 2);
        let BundlePayload::Preset { preset } = payload else { panic!("not a preset bundle") };
        assert_eq!(stem(&preset.capture_path), "3_Plexi Crunch \u{e9}t\u{e9}");
        assert_eq!(stem(&preset.cab1_ir_path), "V30 SM57");
        assert_eq!(std::fs::read(preset.capture_path.as_deref().unwrap()).unwrap(), b"nam bytes");

        // Importing it again reuses the same files.
        let (again, _) = import_bundle_into(&file, &out).unwrap();
        let BundlePayload::Preset { preset: p2 } = again else { panic!("not a preset bundle") };
        assert_eq!(p2.capture_path, preset.capture_path);
    }

    /// Files a pre-v1.4.75 import left as `<8 hex of their hash>_<name>` lose that prefix: on
    /// export, and on import of a backup that was made from them. Restoring fixes the name instead
    /// of stacking another prefix.
    #[test]
    fn an_old_import_prefix_is_dropped_on_export_and_import() {
        let bytes = b"capture bytes";
        let h = fnv1a_64(bytes);
        let old_name = format!("{:08x}_3_Plexi Crunch.nam", h >> 32);
        assert_eq!(without_import_prefix(&old_name, h), "3_Plexi Crunch.nam");
        // A name that only looks like it (another hash) is the user's: it stays.
        assert_eq!(without_import_prefix("deadbeef_3_Plexi Crunch.nam", h), "deadbeef_3_Plexi Crunch.nam");

        // Export from an old-style file: the bundle stores the capture's own name.
        let dir = scratch("old");
        let old = dir.join(&old_name);
        std::fs::write(&old, bytes).unwrap();
        let mut files = BTreeMap::new();
        let mut path = Some(old.to_string_lossy().into_owned());
        embed_path(&mut path, &mut files);
        assert_eq!(files.values().next().unwrap().filename, "3_Plexi Crunch.nam");

        // Import a bundle an older version made from that file (prefix inside): own name again.
        let key = format!("{h:016x}_{}", sanitize_filename(&old_name));
        let mut legacy = BTreeMap::new();
        legacy.insert(key.clone(), EmbeddedFile { filename: old_name.clone(), data_b64: b64_encode(bytes) });
        let mut p = Some(format!("{EMBED_PREFIX}{key}"));
        unpack_path(&mut p, &legacy, &scratch("old-out"));
        assert_eq!(stem(&p), "3_Plexi Crunch");
    }

    #[test]
    fn disk_names_keep_letters_and_drop_only_what_no_os_stores() {
        assert_eq!(disk_file_name("Fender Twin \u{e9}t\u{e9}.nam"), "Fender Twin \u{e9}t\u{e9}.nam");
        assert_eq!(disk_file_name("a/b:c*d?.nam"), "a_b_c_d_.nam");
        assert_eq!(disk_file_name("name. "), "name");
        assert_eq!(disk_file_name(""), "file.bin");
    }
}
