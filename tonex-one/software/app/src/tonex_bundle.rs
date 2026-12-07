//! Self-contained portable Export / Import bundles for ToneX One:
//!   - Single Preset (`.txpreset`)
//!   - Single 16-Slot Setlist (`.txsetlist`)
//!   - Complete Backup (`.txbackup` — all Setlists + FX Favorites + Hardware Settings)
//!
//! Every referenced `.nam` / `.namb` capture and `.wav` Cab IR is embedded (base64, deduplicated)
//! inside the bundle and unpacked cleanly into `pod_store::data_dir()/imported/` on import so any
//! shared preset, setlist, or backup works out-of-the-box on another PC!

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

fn embed_path(opt: &mut Option<String>, files: &mut BTreeMap<String, EmbeddedFile>) {
    let Some(raw_path) = opt.clone() else { return };
    if raw_path.starts_with(EMBED_PREFIX) {
        return;
    }
    let p = Path::new(&raw_path);
    let Ok(bytes) = std::fs::read(p) else { return };
    let fname = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("asset.bin")
        .to_string();
    let key = format!("{:016x}_{}", fnv1a_64(&bytes), sanitize_filename(&fname));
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
    let safe_name = sanitize_filename(&ef.filename);
    let short_hash = key.split('_').next().unwrap_or("asset");
    let dst_name = format!("{}_{}", &short_hash[..short_hash.len().min(8)], safe_name);
    let dst: PathBuf = out_dir.join(dst_name);
    if !dst.exists() {
        let _ = std::fs::create_dir_all(out_dir);
        let _ = pod_store::write_atomic(&dst, &bytes);
    }
    *opt = Some(dst.to_string_lossy().into_owned());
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
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut bundle: TonexBundle =
        serde_json::from_str(&text).with_context(|| format!("parsing {} as ToneX bundle", path.display()))?;
    if bundle.format != BUNDLE_FORMAT {
        bail!("Unrecognized bundle format \"{}\"", bundle.format);
    }
    let out_dir = pod_store::data_dir().join("imported");
    let n_files = bundle.files.len();
    match &mut bundle.payload {
        BundlePayload::Preset { preset } => {
            unpack_preset_assets(preset, &bundle.files, &out_dir);
        }
        BundlePayload::Setlist { setlist } => {
            for p in &mut setlist.slots {
                unpack_preset_assets(p, &bundle.files, &out_dir);
            }
        }
        BundlePayload::FullBackup { setlists, .. } => {
            for sl in setlists {
                for p in &mut sl.slots {
                    unpack_preset_assets(p, &bundle.files, &out_dir);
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
