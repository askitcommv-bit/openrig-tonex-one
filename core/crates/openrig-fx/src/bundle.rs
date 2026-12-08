//! Portable bundles every OpenRig app reads and writes: one preset (`.orpreset`), one setlist
//! (`.orsetlist`) or a whole backup (`.orbackup`).
//!
//! A bundle is JSON: the payload (chains in the `"openrig-chain"` format) plus every file those
//! chains play (NAM captures, impulse responses), embedded once each and keyed by their SHA-256.
//! On import the files are checked against their hash and unpacked next to the app's data, so a
//! shared preset works out of the box on another computer. App-specific data (hardware settings,
//! UI state) rides along in namespaced `settings` objects that other apps keep but ignore.

use crate::chain::{AssetRef, Chain, ChainBlock};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "openrig-bundle";
pub const VERSION: u32 = 1;

/// File extensions (without the dot).
pub const EXT_PRESET: &str = "orpreset";
pub const EXT_SETLIST: &str = "orsetlist";
pub const EXT_BACKUP: &str = "orbackup";

/// An ordered list of presets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setlist {
    pub name: String,
    pub presets: Vec<Chain>,
    /// Namespaced app data (e.g. `{"tonex-one": {"slot_colors": [...]}}`).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub ext: Map<String, Value>,
}

/// One saved block setting ("FX favourite"): a single block with a name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Favorite {
    pub name: String,
    pub block: ChainBlock,
}

/// Everything a user would lose with their data folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backup {
    pub setlists: Vec<Setlist>,
    pub active_setlist: usize,
    pub favorites: Vec<Favorite>,
    /// App settings, one object per app id (`"standalone"`, `"tonex-one"`, ...).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Payload {
    Preset { preset: Chain },
    Setlist { setlist: Setlist },
    Backup { backup: Backup },
}

impl Payload {
    /// The file extension this payload is saved with.
    pub fn extension(&self) -> &'static str {
        match self {
            Payload::Preset { .. } => EXT_PRESET,
            Payload::Setlist { .. } => EXT_SETLIST,
            Payload::Backup { .. } => EXT_BACKUP,
        }
    }

    fn chains(&self) -> Vec<&Chain> {
        match self {
            Payload::Preset { preset } => vec![preset],
            Payload::Setlist { setlist } => setlist.presets.iter().collect(),
            Payload::Backup { backup } => backup.setlists.iter().flat_map(|s| s.presets.iter()).collect(),
        }
    }

    /// Every asset reference in the payload (chains and favourites).
    fn assets_mut(&mut self) -> Vec<&mut AssetRef> {
        let (chains, favs): (Vec<&mut Chain>, Vec<&mut Favorite>) = match self {
            Payload::Preset { preset } => (vec![preset], vec![]),
            Payload::Setlist { setlist } => (setlist.presets.iter_mut().collect(), vec![]),
            Payload::Backup { backup } => (
                backup.setlists.iter_mut().flat_map(|s| s.presets.iter_mut()).collect(),
                backup.favorites.iter_mut().collect(),
            ),
        };
        let mut out = Vec::new();
        for c in chains {
            for b in &mut c.blocks {
                out.extend(b.assets.iter_mut());
            }
        }
        for f in favs {
            out.extend(f.block.assets.iter_mut());
        }
        out
    }
}

/// One embedded file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedFile {
    /// Original file name with its extension.
    pub filename: String,
    pub data_b64: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub format: String,
    pub version: u32,
    /// Which app wrote it, e.g. "OpenRig Standalone 1.1.0" (shown on import, never interpreted).
    #[serde(default)]
    pub app: String,
    #[serde(flatten)]
    pub payload: Payload,
    /// Embedded files keyed by lowercase hex SHA-256.
    #[serde(default)]
    pub files: BTreeMap<String, EmbeddedFile>,
}

/// What [`Bundle::embed`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmbedReport {
    /// Distinct files now in the bundle.
    pub files: usize,
    /// Assets whose file could not be read (name, path); the bundle keeps their hash and name.
    pub missing: Vec<(String, String)>,
}

/// What [`Bundle::unpack`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnpackReport {
    /// Files written to the output folder (already present ones are reused, not counted).
    pub written: usize,
    /// Embedded files whose bytes did not match their hash; they were not used.
    pub damaged: Vec<String>,
    /// Assets the bundle refers to but does not carry (the app may find them by hash).
    pub not_included: Vec<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// A file name that is safe on every OS, keeping the extension.
pub fn safe_file_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '(' | ')') { c } else { '_' })
        .collect();
    let s = s.trim().trim_start_matches('.').to_string();
    // Keep it short but keep the extension.
    let s = if s.chars().count() > 80 {
        let ext = Path::new(&s).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
        let stem: String = s.chars().take(70).collect();
        if ext.is_empty() { stem } else { format!("{stem}.{ext}") }
    } else {
        s
    };
    if s.is_empty() { "file.bin".into() } else { s }
}

impl Bundle {
    pub fn new(app: impl Into<String>, payload: Payload) -> Self {
        Self { format: FORMAT.into(), version: VERSION, app: app.into(), payload, files: BTreeMap::new() }
    }

    /// Reads every asset with a local path, stores it once under its hash, and makes the payload
    /// portable (hash and name kept, local path dropped).
    pub fn embed(&mut self, mut read: impl FnMut(&Path) -> std::io::Result<Vec<u8>>) -> EmbedReport {
        let mut report = EmbedReport::default();
        let mut new_files: Vec<(String, EmbeddedFile)> = Vec::new();
        let mut by_path: BTreeMap<String, String> = BTreeMap::new();
        for a in self.payload.assets_mut() {
            if a.path.is_empty() {
                continue;
            }
            let sha = if let Some(sha) = by_path.get(&a.path) {
                Some(sha.clone())
            } else {
                match read(Path::new(&a.path)) {
                    Ok(bytes) => {
                        let sha = sha256_hex(&bytes);
                        let filename = Path::new(&a.path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{}.bin", a.name));
                        new_files.push((
                            sha.clone(),
                            EmbeddedFile { filename, data_b64: base64::engine::general_purpose::STANDARD.encode(&bytes) },
                        ));
                        by_path.insert(a.path.clone(), sha.clone());
                        Some(sha)
                    }
                    Err(_) => None,
                }
            };
            match sha {
                Some(sha) => {
                    a.sha256 = sha;
                    a.path.clear();
                }
                None => {
                    report.missing.push((a.name.clone(), std::mem::take(&mut a.path)));
                }
            }
        }
        for (k, f) in new_files {
            self.files.entry(k).or_insert(f);
        }
        report.files = self.files.len();
        report
    }

    /// Writes the embedded files into `out_dir` (as `<hash8>_<name>`, reusing ones already there)
    /// and points every asset at its unpacked file. Files that fail their hash check are skipped.
    pub fn unpack(&mut self, out_dir: &Path) -> std::io::Result<UnpackReport> {
        let mut report = UnpackReport::default();
        let mut placed: BTreeMap<String, PathBuf> = BTreeMap::new();
        for (sha, f) in &self.files {
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(f.data_b64.as_bytes()) else {
                report.damaged.push(f.filename.clone());
                continue;
            };
            if sha256_hex(&bytes) != *sha {
                report.damaged.push(f.filename.clone());
                continue;
            }
            let dst = out_dir.join(format!("{}_{}", &sha[..sha.len().min(8)], safe_file_name(&f.filename)));
            let same = std::fs::read(&dst).map(|b| sha256_hex(&b) == *sha).unwrap_or(false);
            if !same {
                std::fs::create_dir_all(out_dir)?;
                write_atomic(&dst, &bytes)?;
                report.written += 1;
            }
            placed.insert(sha.clone(), dst);
        }
        for a in self.payload.assets_mut() {
            if a.sha256.is_empty() {
                continue;
            }
            match placed.get(&a.sha256) {
                Some(p) => a.path = p.to_string_lossy().into_owned(),
                None => {
                    if !report.not_included.contains(&a.name) {
                        report.not_included.push(a.name.clone());
                    }
                }
            }
        }
        Ok(report)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("bundle serializes")
    }

    /// Parses a bundle, refusing other formats and newer versions (of the bundle or its chains).
    pub fn from_json(text: &str) -> Result<Self, String> {
        let head: Value = serde_json::from_str(text).map_err(|e| format!("not a bundle: {e}"))?;
        let format = head.get("format").and_then(Value::as_str).unwrap_or("");
        if format != FORMAT {
            return Err(format!("not an OpenRig bundle (format \"{format}\")"));
        }
        let version = head.get("version").and_then(Value::as_u64).unwrap_or(0);
        if version > VERSION as u64 {
            return Err(format!("made by a newer OpenRig (bundle version {version}); update to open it"));
        }
        let b: Bundle = serde_json::from_value(head).map_err(|e| format!("damaged bundle: {e}"))?;
        for c in b.payload.chains() {
            if c.format != crate::chain::FORMAT {
                return Err(format!("preset \"{}\" is not an OpenRig chain", c.name));
            }
            if c.version > crate::chain::VERSION {
                return Err(format!("preset \"{}\" was made by a newer OpenRig; update to open it", c.name));
            }
        }
        Ok(b)
    }

    /// Embeds the assets and writes the bundle atomically.
    pub fn save(mut self, path: &Path) -> std::io::Result<EmbedReport> {
        let report = self.embed(|p| std::fs::read(p));
        write_atomic(path, self.to_json().as_bytes())?;
        Ok(report)
    }

    /// Reads a bundle and unpacks its files into `assets_dir`.
    pub fn open(path: &Path, assets_dir: &Path) -> Result<(Self, UnpackReport), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
        let mut b = Self::from_json(&text)?;
        let report = b.unpack(assets_dir).map_err(|e| format!("can't unpack files: {e}"))?;
        Ok((b, report))
    }
}

/// Write to a temp file next to `path`, then rename over it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let tmp = path.with_extension(format!(
        "{}.tmp{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or(""),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::ChainBlock;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openrig_bundle_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn chain_with(path: &Path, name: &str) -> Chain {
        let mut c = Chain { name: name.into(), ..Chain::default() };
        let mut b = ChainBlock::new(1, "nam", [64; 4]);
        b.assets.push(AssetRef { role: "nam".into(), name: "Capture".into(), sha256: String::new(), path: path.to_string_lossy().into() });
        c.blocks.push(b);
        c
    }

    #[test]
    fn round_trip_embeds_once_and_unpacks_verified() {
        let d = tmp("rt");
        let f = d.join("My Amp.nam");
        std::fs::write(&f, b"capture-bytes").unwrap();
        let sl = Setlist { name: "Gig".into(), presets: vec![chain_with(&f, "A"), chain_with(&f, "B")], ext: Map::new() };
        let mut b = Bundle::new("test", Payload::Setlist { setlist: sl });
        let rep = b.embed(|p| std::fs::read(p));
        assert_eq!(rep.files, 1, "same file embedded once");
        assert!(rep.missing.is_empty());
        let json = b.to_json();
        assert!(!json.contains(&*d.to_string_lossy().replace('\\', "\\\\")), "no local paths in the bundle");

        let out = d.join("imported");
        let mut back = Bundle::from_json(&json).unwrap();
        let rep = back.unpack(&out).unwrap();
        assert_eq!(rep.written, 1);
        let Payload::Setlist { setlist } = &back.payload else { panic!() };
        let p = &setlist.presets[1].blocks[0].assets[0].path;
        assert_eq!(std::fs::read(p).unwrap(), b"capture-bytes");
        // Second unpack reuses the file.
        assert_eq!(Bundle::from_json(&json).unwrap().unpack(&out).unwrap().written, 0);
    }

    #[test]
    fn damaged_and_missing_files_are_reported() {
        let d = tmp("dmg");
        let mut b = Bundle::new("test", Payload::Preset { preset: chain_with(&d.join("gone.nam"), "X") });
        let rep = b.embed(|p| std::fs::read(p));
        assert_eq!(rep.missing.len(), 1);
        let mut b2 = Bundle::new("test", Payload::Preset { preset: chain_with(&d.join("x.wav"), "Y") });
        std::fs::write(d.join("x.wav"), b"ir").unwrap();
        b2.embed(|p| std::fs::read(p));
        let key = b2.files.keys().next().unwrap().clone();
        b2.files.get_mut(&key).unwrap().data_b64 = base64::engine::general_purpose::STANDARD.encode(b"tampered");
        let rep = b2.unpack(&d.join("out")).unwrap();
        assert_eq!(rep.damaged, vec!["x.wav".to_string()]);
        assert_eq!(rep.not_included, vec!["Capture".to_string()]);
    }

    #[test]
    fn refuses_foreign_and_newer() {
        assert!(Bundle::from_json(r#"{"format":"tonex-one-open-bundle","version":1}"#).is_err());
        let mut b = Bundle::new("t", Payload::Preset { preset: Chain { name: "n".into(), ..Chain::default() } });
        b.version = VERSION + 1;
        assert!(Bundle::from_json(&b.to_json()).unwrap_err().contains("newer"));
        let mut b = Bundle::new("t", Payload::Preset { preset: Chain { name: "n".into(), ..Chain::default() } });
        if let Payload::Preset { preset } = &mut b.payload {
            preset.version = crate::chain::VERSION + 1;
        }
        assert!(Bundle::from_json(&b.to_json()).is_err());
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_name(""), "file.bin");
        assert!(safe_file_name(&format!("{}.nam", "x".repeat(200))).ends_with(".nam"));
    }
}
