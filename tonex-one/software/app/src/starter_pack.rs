//! The starter pack: eighteen well-known full-rig A2 captures from TONE3000, made into a setlist
//! of their own ("Starter pack") that goes to the pedal with Push to Pedal, as any setlist does.
//! Six banks of three on the TONEX Pedal (clean, edge, crunch, rock, high gain, bass); the first
//! sixteen keep their slots, so firmware with 16 slots (and the ToneX One's A/B on 1-2) gets the
//! same presets as before and Push to Pedal skips 17-18 there.
//! The app downloads them with the user's own TONE3000 sign-in (their licences allow use, not
//! redistribution), so neither the app nor the firmware carries them: the app holds only the
//! list, `starter_pack.json`. A file of that name in the app's data folder replaces it, so the
//! pack can change without a new build.

use crate::tonex::{TonexPreset, TonexSetlist};
use pod_midi::tonex::{
    self as tonex, TonexFxBlock, TonexNamOutMode, DEFAULT_CHAIN_ORDER, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_EQ, FX_FILTER, FX_GATE,
    FX_MOD, FX_MOD2, FX_NAM1, FX_PITCH, FX_REVERB, LEGACY_NUM_SLOTS, MAX_NUM_SLOTS,
};
use serde::Deserialize;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

const BUILT_IN: &str = include_str!("starter_pack.json");

/// The setlist's name (an install again replaces the setlist of this name).
/// Shown with each pack capture: the cab and mic are in the capture.
pub const FULL_RIG: &str = "Full rig (cab in capture)";
/// The first line of each pack preset's notes.
pub const FULL_RIG_NOTE: &str = "Full rig: amp, cab and mic are in the capture, so Cab 1 and Cab 2 stay off.";

pub const SETLIST_NAME: &str = "Starter pack";

/// One preset of the pack.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackItem {
    /// The tone on TONE3000 (the number at the end of its page address).
    pub tone_id: u64,
    /// The preset name.
    pub name: String,
    pub style: String,
    pub gear: String,
    pub creator: String,
    /// Picks the model of a tone that has several: a part of its name (any case).
    #[serde(default)]
    pub model: Option<String>,
    /// The effects the preset has on besides the capture. Missing: the style's ([`effects`]);
    /// `[]`: none.
    #[serde(default)]
    pub fx: Option<Vec<PackFx>>,
    /// dB on top of Auto-Match for a capture whose peaks stand out at the matched loudness (a
    /// bass). 0 when missing.
    #[serde(default)]
    pub level_trim_db: i8,
}

/// One effect block a pack preset has on: the block ("gate", "comp", "drive", "eq", "mod1",
/// "mod2", "delay", "reverb", "pitch", "filter"), its model in that block's category (OpenRig's
/// catalogue) and p0..p3.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackFx {
    pub block: String,
    pub model: u8,
    pub p: [u8; 4],
}

impl PackFx {
    fn new(block: &str, model: u8, p: [u8; 4]) -> Self {
        Self { block: block.into(), model, p }
    }

    /// The block's index in a preset (`pod_midi::tonex::FX_*`).
    pub fn index(&self) -> Option<usize> {
        Some(match self.block.as_str() {
            "gate" => FX_GATE,
            "comp" => FX_COMP,
            "drive" => FX_DRIVE,
            "eq" => FX_EQ,
            "mod1" => FX_MOD,
            "mod2" => FX_MOD2,
            "delay" => FX_DELAY,
            "reverb" => FX_REVERB,
            "pitch" => FX_PITCH,
            "filter" => FX_FILTER,
            _ => return None,
        })
    }
}

/// What a pack preset has on besides the capture: its own list, else its style's. Light, so the
/// presets don't sound dry: a little reverb of the amp's kind, a gate on high gain. The captures
/// are full rigs, so the cabs stay off. Reverb p = Decay, Damping, Mix, Width; delay p = Time,
/// Feedback, Mix, Tone; gate p = Threshold, Release, Hold, Floor; chorus p = Rate, Depth, Mix,
/// Feedback.
pub fn effects(item: &PackItem) -> Vec<PackFx> {
    if let Some(fx) = &item.fx {
        return fx.clone();
    }
    let spring = || PackFx::new("reverb", 2, [64, 40, 40, 72]);
    let plate = || PackFx::new("reverb", 1, [58, 36, 30, 90]);
    let room = || PackFx::new("reverb", 3, [46, 56, 28, 76]);
    let small_room = || PackFx::new("reverb", 3, [36, 60, 20, 70]);
    let gate = || PackFx::new("gate", 0, [44, 32, 24, 0]);
    let gear = item.gear.to_ascii_lowercase();
    match item.style.to_ascii_lowercase().as_str() {
        "clean" if gear.contains("jazz chorus") => vec![PackFx::new("mod1", 0, [24, 48, 44, 24]), plate()],
        "clean" | "edge of breakup" if gear.contains("fender") => vec![spring()],
        "clean" => vec![plate()],
        "edge of breakup" | "crunch" | "rock" | "modern rock" => vec![room()],
        // Time 52: ~200 ms on the short delay line, ~450 ms on the long one; quiet either way.
        "lead" => vec![plate(), PackFx::new("delay", 0, [52, 30, 22, 48])],
        "high gain" | "metal" => vec![gate(), small_room()],
        _ => Vec::new(),
    }
}

/// Slots of the pack's setlist: one per preset, and never under a setlist's usual 16.
fn setlist_len(items: usize) -> usize {
    items.clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS)
}

fn override_path() -> PathBuf {
    pod_store::data_dir().join("starter_pack.json")
}

/// The pack: the data folder's list when it reads, else the built-in one.
pub fn items() -> Vec<PackItem> {
    std::fs::read_to_string(override_path())
        .ok()
        .and_then(|t| parse(&t).ok())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| parse(BUILT_IN).expect("built-in starter pack parses"))
}

/// [`items`] on a worker thread (it reads a file): the answer comes on the returned channel.
pub fn items_in_background(ctx: egui::Context) -> Receiver<Vec<PackItem>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(items());
        ctx.request_repaint();
    });
    rx
}

fn parse(text: &str) -> Result<Vec<PackItem>, serde_json::Error> {
    let mut v: Vec<PackItem> = serde_json::from_str(text)?;
    v.truncate(MAX_NUM_SLOTS);
    Ok(v)
}

/// Where one preset of a download stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Waiting,
    /// Downloaded; not read yet.
    Downloaded(PathBuf),
    /// Downloaded and read: it is a preset of the pack.
    Done(PathBuf),
    Failed(String),
    /// The download was stopped (or broke off) before this one.
    Skipped,
}

/// The setlist an install goes into, as the user confirmed it when the download started. At the
/// end it is found by these contents, not by its name: a setlist renamed "Starter pack" meanwhile
/// is not it, and one edited meanwhile is left alone.
#[derive(Debug, Clone)]
pub struct Target {
    pub index: usize,
    pub before: TonexSetlist,
    /// `None`: the pack replaces the whole setlist (its own, "Starter pack"). `Some(first)`: the
    /// pack's presets go into slots `first..` of it, and its other slots stay as they are.
    pub first: Option<usize>,
    /// Slots occupied (saved, draft, or dirty live edit) when the target was confirmed.
    pub occupied_slots: Vec<usize>,
    /// Exact destination fingerprint (saved + drafts + dirty live edits) at confirm time.
    pub dest_snapshot: Option<Vec<u8>>,
}

impl Target {
    /// Whether an install of `n` presets replaces presets (then only the whole pack is taken, see
    /// [`takes`]); presets into empty slots take what came.
    pub fn replaces(&self, n: usize) -> bool {
        match self.first {
            None => true,
            Some(first) => {
                used_in(&self.before, first, n) > 0
                    || self
                        .occupied_slots
                        .iter()
                        .any(|&s| s >= first && s < first.saturating_add(n))
            }
        }
    }
}

/// Presets in a bank of the TONEX Pedal (footswitches A, B, C; its display numbers the banks from 01).
pub const BANK_SLOTS: usize = 3;

/// How many of `setlist`'s slots `first..first + n` hold a preset.
pub fn used_in(setlist: &TonexSetlist, first: usize, n: usize) -> usize {
    setlist.slots.iter().skip(first).take(n).filter(|p| crate::tonex::preset_holds_something(p)).count()
}

/// The banks an install of `n` presets can start at in a setlist of `total` slots: whole banks
/// that leave room for the pack.
pub fn start_banks(n: usize, total: usize) -> std::ops::Range<usize> {
    let last = total.saturating_sub(n) / BANK_SLOTS;
    0..if n == 0 || n > total { 0 } else { last + 1 }
}

/// The bank offered first: the first one whose slots for the pack are all empty.
#[cfg(test)]
pub fn free_bank(setlist: &TonexSetlist, n: usize, total: usize) -> Option<usize> {
    start_banks(n, total).find(|&b| used_in(setlist, b * BANK_SLOTS, n) == 0)
}

/// Where an install stands.
#[derive(Debug)]
pub enum Phase {
    Downloading,
    /// The downloads came; a worker reads the captures (off the UI thread).
    Reading(Receiver<Vec<Result<TonexPreset, String>>>),
    /// Over: what the window says about it.
    Over(Outcome),
}

/// How an install ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The setlist was made or replaced with `loaded` of the pack's presets.
    Installed { loaded: usize, setlist: String },
    /// Nothing changed (stopped, broken off, or not every preset came for a replace).
    Unchanged(String),
}

/// What to do with the presets that came (see [`Install::read`]).
#[derive(Debug, Clone)]
pub enum Decision {
    /// Make (or, with a target, replace) the setlist.
    Commit(TonexSetlist),
    /// Keep every setlist as it is, and why.
    Keep(String),
}

/// A download in progress (or finished): the presets, where each stands, and the setlist it
/// replaces (none: it makes a new one).
#[derive(Debug)]
pub struct Install {
    pub items: Vec<PackItem>,
    pub steps: Vec<Step>,
    pub target: Option<Target>,
    pub phase: Phase,
    /// Where the files come in, and where they go when the pack is taken (see [`Self::read_in_background`]).
    pub dirs: openrig_tone3000::Dirs,
}

impl Install {
    pub fn new(items: Vec<PackItem>, target: Option<Target>, dirs: openrig_tone3000::Dirs) -> Self {
        let steps = vec![Step::Waiting; items.len()];
        Self { items, steps, target, phase: Phase::Downloading, dirs }
    }

    /// Whether the install replaces presets ([`Target::replaces`]).
    fn replaces(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.replaces(self.items.len()))
    }

    /// A download's answer for preset `i`.
    pub fn downloaded(&mut self, i: usize, result: Result<PathBuf, String>) {
        if let Some(s) = self.steps.get_mut(i) {
            *s = match result {
                Ok(path) => Step::Downloaded(path),
                Err(e) => Step::Failed(e),
            };
        }
    }

    /// The downloads ended without reaching the end of the list (Stop, or the run broke off):
    /// nothing changes, whatever came. The files stay in the downloads folder.
    pub fn stopped(&mut self, why: &str) {
        for s in &mut self.steps {
            if *s == Step::Waiting {
                *s = Step::Skipped;
            }
        }
        let note = match &self.target {
            Some(t) => format!("{why} - the \"{}\" setlist is as it was.", t.before.name),
            None => format!("{why} - no setlist was made."),
        };
        self.phase = Phase::Over(Outcome::Unchanged(note));
        // What came is not used: its staging folder goes (off the UI thread).
        let staging = self.dirs.pack_staging();
        std::thread::spawn(move || {
            let _ = std::fs::remove_dir_all(staging);
        });
    }

    /// The downloads ran to the end: read the captures on a worker thread (a slow disk must not
    /// freeze the window). `cal_fw`: see [`presets`]. The files came into the staging folder, so
    /// nothing a setlist uses has changed yet: only when the pack is taken ([`takes`], the rule
    /// [`Self::read`] goes by) do they move to the downloads, replacing older copies; else they
    /// are dropped.
    pub fn read_in_background(&mut self, ctx: Option<egui::Context>, cal_fw: bool, level: tonex::LevelRef) {
        let (tx, rx) = channel();
        let items = self.items.clone();
        let paths = self.paths();
        let has_target = self.replaces();
        let (staging, downloads) = (self.dirs.pack_staging(), self.dirs.downloads());
        self.phase = Phase::Reading(rx);
        std::thread::spawn(move || {
            let mut read = presets(&items, &paths, cal_fw, level);
            let loaded = read.iter().filter(|r| r.is_ok()).count();
            if takes(has_target, loaded, items.len()) {
                unstage_all(&mut read, &staging, &downloads, has_target);
            }
            let _ = std::fs::remove_dir_all(&staging);
            let _ = tx.send(read);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// The presets the worker read, once it has: what to do with them.
    pub fn poll(&mut self) -> Option<Decision> {
        let Phase::Reading(rx) = &self.phase else { return None };
        match rx.try_recv() {
            Ok(read) => Some(self.read(read)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.stopped("Reading the captures failed");
                None
            }
        }
    }

    /// The downloaded files, by preset (`None`: none came).
    fn paths(&self) -> Vec<Option<PathBuf>> {
        self.steps.iter().map(|s| if let Step::Downloaded(p) = s { Some(p.clone()) } else { None }).collect()
    }

    /// Takes in what the captures read as: a file that doesn't load fails its preset (it is not
    /// counted as installed). A replace happens only with the whole pack, so a setlist the user
    /// has is never traded for one with empty slots; a new setlist takes what came.
    pub fn read(&mut self, read: Vec<Result<TonexPreset, String>>) -> Decision {
        // Into slots of a setlist: just the pack's (the rest of the setlist stays); else a setlist.
        let len = if self.target.as_ref().is_some_and(|t| t.first.is_some()) { self.items.len() } else { setlist_len(self.items.len()) };
        let mut slots = vec![TonexPreset::default(); len];
        for (i, r) in read.into_iter().enumerate().take(self.steps.len()) {
            let path = match &self.steps[i] {
                Step::Downloaded(p) => p.clone(),
                _ => continue,
            };
            self.steps[i] = match r {
                Ok(p) => {
                    let path = p.capture_path.clone().map(PathBuf::from).unwrap_or(path);
                    if let Some(slot) = slots.get_mut(i) {
                        *slot = p;
                    }
                    Step::Done(path)
                }
                Err(e) => Step::Failed(e),
            };
        }
        let loaded = self.done_count();
        let decision = match (&self.target, loaded) {
            (_, 0) => Decision::Keep("Nothing was downloaded - no setlist changed.".into()),
            (Some(t), _) if self.replaces() && !takes(true, loaded, self.items.len()) => Decision::Keep(format!(
                "{loaded} of {} presets came, so the \"{}\" setlist is as it was (a replace needs the whole pack). Try Download again.",
                self.items.len(),
                t.before.name
            )),
            _ => Decision::Commit(TonexSetlist { name: SETLIST_NAME.into(), slots, bank_names: Vec::new() }),
        };
        if let Decision::Keep(why) = &decision {
            self.phase = Phase::Over(Outcome::Unchanged(why.clone()));
        }
        decision
    }

    /// The setlist was made or replaced (under the name `setlist`).
    pub fn installed(&mut self, setlist: String) {
        self.phase = Phase::Over(Outcome::Installed { loaded: self.done_count(), setlist });
    }

    pub fn running(&self) -> bool {
        !matches!(self.phase, Phase::Over(_))
    }

    pub fn outcome(&self) -> Option<&Outcome> {
        match &self.phase {
            Phase::Over(o) => Some(o),
            _ => None,
        }
    }

    pub fn done_count(&self) -> usize {
        self.steps.iter().filter(|s| matches!(s, Step::Done(_))).count()
    }

    /// What the worker downloads: each preset's tone and model choice.
    pub fn jobs(&self) -> Vec<(u64, Option<String>)> {
        self.items.iter().map(|it| (it.tone_id, it.model.clone())).collect()
    }
}

/// Whether an install takes what came: a replace only the whole pack, a new setlist anything.
pub fn takes(has_target: bool, loaded: usize, total: usize) -> bool {
    loaded > 0 && (!has_target || loaded == total)
}

struct StagedBackup {
    to: PathBuf,
    note_to: PathBuf,
    existed_note: bool,
    bak_file: Option<PathBuf>,
    bak_note: Option<PathBuf>,
}

fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            if !dst.exists() {
                std::fs::copy(src, dst)?;
                let _ = std::fs::remove_file(src);
                return Ok(());
            }
            let tmp = dst.with_extension("openrig-tmp");
            std::fs::copy(src, &tmp)?;
            if let Err(e) = std::fs::remove_file(dst) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            if let Err(e) = std::fs::rename(&tmp, dst) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

/// The presets read from the staging folder, moved with their files to the downloads (where
/// their capture paths then point). A file that can't be moved fails its preset. When replacing
/// an existing setlist (`rollback_on_failure`), pre-existing destination files and provenance notes
/// are backed up first and restored if any capture fails `unstage`.
fn unstage_all(read: &mut [Result<TonexPreset, String>], staging: &Path, downloads: &Path, rollback_on_failure: bool) {
    static BACKUP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = BACKUP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let backup_dir = downloads
        .parent()
        .unwrap_or(downloads)
        .join(format!(".starter-pack-backup-{}-{seq}", std::process::id()));
    let mut backups: Vec<StagedBackup> = Vec::new();
    let mut failed = false;

    for (i, r) in read.iter_mut().enumerate() {
        let Ok(p) = r else { continue };
        let Some(from) = p.capture_path.clone() else { continue };
        if rollback_on_failure {
            if let Ok(rel) = Path::new(&from).strip_prefix(staging) {
                let to = downloads.join(rel);
                let note_to = pod_tone3000::api::provenance_path(&to);
                if !backups.iter().any(|b| b.to == to) {
                    let existed_note = note_to.exists();
                    let bak_file = if to.exists() {
                        let dst = backup_dir.join(format!("{i}.capture"));
                        if let Err(e) = move_file(&to, &dst) {
                            *r = Err(format!("couldn't back up existing file: {e}"));
                            failed = true;
                            break;
                        }
                        Some(dst)
                    } else {
                        None
                    };
                    backups.push(StagedBackup {
                        to: to.clone(),
                        note_to: note_to.clone(),
                        existed_note,
                        bak_file,
                        bak_note: None,
                    });
                    if existed_note {
                        let dst = backup_dir.join(format!("{i}.note"));
                        if let Err(e) = move_file(&note_to, &dst) {
                            *r = Err(format!("couldn't back up existing credit note: {e}"));
                            failed = true;
                            break;
                        }
                        if let Some(last) = backups.last_mut() {
                            last.bak_note = Some(dst);
                        }
                    }
                }
            }
        }
        match openrig_tone3000::unstage(Path::new(&from), staging, downloads) {
            Ok(to) => p.capture_path = Some(to.to_string_lossy().into_owned()),
            Err(e) => {
                *r = Err(format!("couldn't keep the file: {e}"));
                if rollback_on_failure {
                    failed = true;
                    break;
                }
            }
        }
    }

    if rollback_on_failure {
        let restore_failed = if failed { restore_backups(backups, downloads) } else { false };
        if !restore_failed {
            let _ = std::fs::remove_dir_all(&backup_dir);
        }
    }
}

fn restore_backups(backups: Vec<StagedBackup>, downloads: &Path) -> bool {
    let mut restore_failed = false;
    for b in backups.into_iter().rev() {
        match b.bak_file {
            Some(ref bak) => {
                if let Err(e) = move_file(bak, &b.to) {
                    eprintln!("starter_pack: failed to restore {}: {e}", b.to.display());
                    restore_failed = true;
                }
            }
            None => {
                let _ = std::fs::remove_file(&b.to);
            }
        }
        match b.bak_note {
            Some(ref bak_note) => {
                if let Err(e) = move_file(bak_note, &b.note_to) {
                    eprintln!("starter_pack: failed to restore {}: {e}", b.note_to.display());
                    restore_failed = true;
                }
            }
            None if !b.existed_note => {
                let _ = std::fs::remove_file(&b.note_to);
            }
            None => {}
        }
        if b.bak_file.is_none() && b.bak_note.is_none() && !b.existed_note {
            if let Some(dir) = b.to.parent() {
                if dir != downloads {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
    }
    restore_failed
}

/// Each downloaded capture as its pack preset (the pack's order): `Err` for a file that isn't an
/// A2 capture, and for a preset that wasn't downloaded. `cal_fw`: the firmware has NAM calibration
/// (Normalized output from the capture's loudness), else the Level knob carries Auto-Match. Reads
/// the files: call it off the UI thread. `level`: the pedal's reference levels (Input Cal).
pub fn presets(items: &[PackItem], paths: &[Option<PathBuf>], cal_fw: bool, level: tonex::LevelRef) -> Vec<Result<TonexPreset, String>> {
    items
        .iter()
        .zip(paths)
        .map(|(it, path)| match path {
            Some(path) => preset(it, path, cal_fw, level).ok_or_else(|| "the file isn't an A2 capture this pedal loads".to_string()),
            None => Err("not downloaded".into()),
        })
        .collect()
}

/// One pack preset: the capture in NAM 1 at Auto-Match loudness (plus the item's trim), no cabs
/// (the captures are full rigs), the item's effects, and the tone credited in the notes. `None`
/// for a file that isn't an A2 capture.
pub fn preset(item: &PackItem, path: &Path, cal_fw: bool, level: tonex::LevelRef) -> Option<TonexPreset> {
    let ex = tonex::extract_a2lite_with_meta(path).ok()?;
    let mut p = TonexPreset { name: item.name.clone(), ..TonexPreset::default() };
    p.capture_path = Some(path.to_string_lossy().into_owned());
    p.nam1_name = ex.name.clone();
    p.nam1_loudness_db = ex.loudness_db;
    p.nam1_input_dbu = ex.input_level_dbu;
    p.nam1_output_dbu = ex.output_level_dbu;
    // Every pack item is a full rig: say so where the capture is shown, since the Cab blocks
    // being off would otherwise read as "no cab at all".
    let mut meta = vec![FULL_RIG.to_string()];
    if let Some(l) = ex.loudness_db {
        meta.push(format!("Loudness {l:.1} dB"));
    }
    if let Some(d) = ex.input_level_dbu {
        meta.push(format!("In {d:+.1} dBu"));
    }
    if let Some(d) = ex.output_level_dbu {
        meta.push(format!("Out {d:+.1} dBu"));
    }
    p.nam1_meta_note = meta.join(" · ");

    let defaults = tonex::default_fx_blocks();
    for (i, b) in p.fx.iter_mut().enumerate() {
        *b = TonexFxBlock { enabled: false, ..defaults[i] };
    }
    p.fx[FX_NAM1].enabled = true;
    p.fx[FX_CAB1].enabled = false;
    p.fx[FX_CAB2].enabled = false;
    let trim = f32::from(item.level_trim_db);
    if let Some(lufs) = ex.loudness_db {
        if cal_fw {
            let u = &mut p.nam_cal.units[0];
            u.out_mode = TonexNamOutMode::Normalized;
            u.out_db10 = tonex::nam_out_norm_db10(lufs);
            u.in_cal_on = ex.input_level_dbu.is_some();
            u.in_db10 = ex.input_level_dbu.map(|d| tonex::nam_in_cal_db10(level, d)).unwrap_or(0);
            p.fx[FX_NAM1].p[1] = tonex::nam_level_cc_for_db(trim).0;
        } else {
            // Older firmware: the Level knob matches the loudness (as a load does there).
            p.fx[FX_NAM1].p[1] = tonex::nam_level_cc_for_db((-18.0 - lufs + trim).clamp(-9.0, 9.0)).0;
        }
    } else if item.level_trim_db != 0 {
        p.fx[FX_NAM1].p[1] = tonex::nam_level_cc_for_db(trim).0;
    }
    p.chain_order = DEFAULT_CHAIN_ORDER;
    for fx in effects(item) {
        if let Some(i) = fx.index() {
            p.fx[i] = TonexFxBlock { enabled: true, model: tonex::fx_encode_model(i, i, fx.model), p: fx.p.map(|v| v & 0x7F) };
        }
    }
    p.notes = format!("{FULL_RIG_NOTE}\n{}", credit(item, path));
    Some(p)
}

/// The tone's credit for the preset's notes: from the note TONE3000's download left next to the
/// file (title, licence), else from the pack's list.
fn credit(item: &PackItem, path: &Path) -> String {
    let from_note = std::fs::read(pod_tone3000::api::provenance_path(path))
        .ok()
        .and_then(|b| serde_json::from_slice::<pod_tone3000::Provenance>(&b).ok());
    let c = from_note.unwrap_or_else(|| pod_tone3000::Provenance {
        tone_id: item.tone_id,
        model_id: 0,
        title: item.gear.clone(),
        creator: item.creator.clone(),
        license: None,
        url: format!("https://www.tone3000.com/tones/{}", item.tone_id),
    });
    openrig_tone3000::credit_note(&c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_tone3000::pick::named_a2;
    use pod_tone3000::Model;

    fn model(name: &str, arch: serde_json::Value) -> Model {
        Model { id: 1, name: name.into(), model_url: String::new(), size: serde_json::Value::Null, tone_id: 1, architecture_version: arch }
    }

    #[test]
    fn the_built_in_pack_fills_a_setlist_with_names_the_pedal_keeps() {
        let v = parse(BUILT_IN).unwrap();
        assert_eq!(v.len(), 18);
        for it in &v {
            assert!(!it.name.is_empty() && it.name.len() <= pod_midi::tonex_proto::PRESET_NAME_MAX, "{}", it.name);
            assert!(it.name.is_ascii());
            // The TONEX Pedal's panel font has no > < = #.
            assert!(!it.name.contains(['>', '<', '=', '#']), "{}", it.name);
        }
        let mut ids: Vec<u64> = v.iter().map(|i| i.tone_id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), v.len(), "no tone twice");
    }

    /// The TONEX Pedal plays presets in banks of three (A, B, C): the pack fills six of them, one
    /// style each, and keeps the first sixteen where they were, for 16-slot firmware.
    #[test]
    fn the_built_in_pack_fills_six_banks_of_three_and_keeps_the_first_sixteen() {
        let v = parse(BUILT_IN).unwrap();
        assert_eq!(v.len() % 3, 0, "whole banks");
        let first16: Vec<u64> = v[..LEGACY_NUM_SLOTS].iter().map(|i| i.tone_id).collect();
        assert_eq!(
            first16,
            [65227, 89797, 10912, 104093, 88775, 82521, 77706, 65578, 87735, 117833, 108393, 28956, 32868, 106343, 87919, 28202]
        );
        assert!(v[15..18].iter().all(|i| i.style == "Bass"), "the last bank is the basses");
        assert!(v[..15].iter().all(|i| i.style != "Bass"));
        // Measured on a TONEX Pedal (DI take by USB reamp): at Auto-Match the B-15 peaked 6 dB and
        // the GK 8 dB over the SVT (itself 6 dB under); with these trims all three peak alike.
        let trims: Vec<i8> = v[15..18].iter().map(|i| i.level_trim_db).collect();
        assert_eq!(trims, [-6, -6, -8]);
        assert_eq!((setlist_len(v.len()), setlist_len(3), setlist_len(500)), (18, LEGACY_NUM_SLOTS, MAX_NUM_SLOTS));
    }

    #[test]
    fn only_a2_models_are_picked_and_the_name_part_chooses_among_them() {
        let ms = vec![
            model("Twin_2x12_BRIGHT_SM", serde_json::json!(2)),
            model("Twin_2x12_CLEAN_SM", serde_json::json!("2")),
            model("Twin_2x12_CLEAN_SM", serde_json::json!(1)),
        ];
        assert_eq!(named_a2(&ms, Some("_clean_")).map(|m| &m.architecture_version), Some(&serde_json::json!("2")));
        assert_eq!(named_a2(&ms, None).map(|m| m.name.as_str()), Some("Twin_2x12_BRIGHT_SM"));
        assert!(named_a2(&ms, Some("warm")).is_none());
        assert!(named_a2(&[model("Old", serde_json::json!(1))], None).is_none());
    }

    fn test_dirs(name: &str) -> openrig_tone3000::Dirs {
        openrig_tone3000::Dirs { data: std::env::temp_dir().join(format!("openrig-pack-dirs-{}-{name}", std::process::id())) }
    }

    fn target() -> Target {
        Target { index: 2, before: TonexSetlist { name: SETLIST_NAME.into(), slots: vec![TonexPreset::default(); LEGACY_NUM_SLOTS], bank_names: Vec::new() }, first: None, occupied_slots: Vec::new(), dest_snapshot: None }
    }

    /// Stop (or a run that broke off) changes nothing, whatever came before it.
    #[test]
    fn a_stopped_download_changes_nothing() {
        let items = parse(BUILT_IN).unwrap()[..3].to_vec();
        let mut inst = Install::new(items, Some(target()), test_dirs("a"));
        inst.downloaded(1, Ok("b.nam".into()));
        inst.downloaded(0, Err("no A2 model".into()));
        assert!(inst.running());
        inst.stopped("Stopped");
        assert!(!inst.running());
        assert_eq!(inst.steps[2], Step::Skipped);
        assert_eq!(inst.done_count(), 0, "downloaded is not installed");
        assert!(matches!(inst.outcome(), Some(Outcome::Unchanged(w)) if w.contains("as it was")), "{:?}", inst.outcome());
        assert!(inst.poll().is_none(), "nothing to commit");
        assert_eq!(inst.jobs()[1].0, 89797);
    }

    /// A file that doesn't read as a capture fails its preset; a replace needs every preset, a new
    /// setlist takes what came.
    #[test]
    fn only_presets_that_load_count_and_a_replace_needs_them_all() {
        let items = parse(BUILT_IN).unwrap()[..3].to_vec();
        let p = |name: &str| TonexPreset { name: name.into(), ..TonexPreset::default() };
        let came = |inst: &mut Install| {
            for i in 0..3 {
                inst.downloaded(i, Ok(format!("{i}.nam").into()));
            }
        };

        let mut replace = Install::new(items.clone(), Some(target()), test_dirs("b"));
        came(&mut replace);
        let d = replace.read(vec![Ok(p("a")), Err("not an A2 capture".into()), Ok(p("c"))]);
        assert!(matches!(d, Decision::Keep(ref w) if w.contains("2 of 3")), "{d:?}");
        assert_eq!(replace.done_count(), 2);
        assert!(matches!(replace.steps[1], Step::Failed(_)), "not shown as installed");
        assert!(matches!(replace.outcome(), Some(Outcome::Unchanged(_))));

        let mut new = Install::new(items.clone(), None, test_dirs("c"));
        came(&mut new);
        match new.read(vec![Ok(p("a")), Err("not an A2 capture".into()), Ok(p("c"))]) {
            Decision::Commit(sl) => {
                assert_eq!((sl.slots[0].name.as_str(), sl.slots[1].name.as_str(), sl.slots[2].name.as_str()), ("a", "", "c"));
            }
            d => panic!("{d:?}"),
        }
        new.installed(SETLIST_NAME.into());
        assert_eq!(new.outcome(), Some(&Outcome::Installed { loaded: 2, setlist: SETLIST_NAME.into() }));

        let mut whole = Install::new(items, Some(target()), test_dirs("a"));
        came(&mut whole);
        assert!(matches!(whole.read(vec![Ok(p("a")), Ok(p("b")), Ok(p("c"))]), Decision::Commit(_)), "the whole pack replaces");
    }

    /// Into banks of a setlist: the pack's presets alone (the setlist keeps the rest); into empty
    /// slots what came is taken, over presets only the whole pack.
    #[test]
    fn into_banks_empty_slots_take_what_came_and_a_replace_needs_the_whole_pack() {
        let items = parse(BUILT_IN).unwrap()[..3].to_vec();
        let p = |name: &str| TonexPreset { name: name.into(), ..TonexPreset::default() };
        let mut mine = TonexSetlist { name: "Mine".into(), slots: vec![TonexPreset::default(); MAX_NUM_SLOTS], bank_names: Vec::new() };
        mine.slots[0] = p("kept");
        mine.slots[7] = p("in BANK 03");
        let at = |bank: usize| Target { index: 0, before: mine.clone(), first: Some(bank * BANK_SLOTS), occupied_slots: Vec::new(), dest_snapshot: None };
        assert!(!at(1).replaces(3) && at(2).replaces(3) && at(0).replaces(3));
        let came = |inst: &mut Install| {
            for i in 0..3 {
                inst.downloaded(i, Ok(format!("{i}.nam").into()));
            }
        };

        let mut empty = Install::new(items.clone(), Some(at(1)), test_dirs("d"));
        came(&mut empty);
        match empty.read(vec![Ok(p("a")), Err("not an A2 capture".into()), Ok(p("c"))]) {
            Decision::Commit(sl) => assert_eq!(sl.slots.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["a", "", "c"], "just the pack's slots"),
            d => panic!("{d:?}"),
        }

        let mut over = Install::new(items, Some(at(2)), test_dirs("e"));
        came(&mut over);
        let d = over.read(vec![Ok(p("a")), Err("not an A2 capture".into()), Ok(p("c"))]);
        assert!(matches!(d, Decision::Keep(ref w) if w.contains("2 of 3") && w.contains("Mine")), "{d:?}");
    }

    /// The banks a pack can start at: whole banks of three with room for it, and the first one
    /// whose slots are all empty is offered.
    #[test]
    fn the_pack_starts_at_a_whole_bank_with_room_and_the_first_empty_one_is_offered() {
        assert_eq!(start_banks(18, MAX_NUM_SLOTS), 0..45, "start indexes 0-44 (BANK 01-45): the last six end at BANK 50");
        assert_eq!(start_banks(18, LEGACY_NUM_SLOTS), 0..0, "no room in 16 slots");
        assert_eq!(start_banks(0, MAX_NUM_SLOTS), 0..0);
        let mut sl = TonexSetlist { name: "Mine".into(), slots: vec![TonexPreset::default(); LEGACY_NUM_SLOTS], bank_names: Vec::new() };
        for s in &mut sl.slots {
            s.name = "x".into();
        }
        assert_eq!(used_in(&sl, 15, 18), 1, "slots past the setlist's end are empty");
        assert_eq!(free_bank(&sl, 18, MAX_NUM_SLOTS), Some(6), "after the sixteen: the pedal's banks 07-12");
        sl.ensure_slot_count(MAX_NUM_SLOTS);
        sl.slots[25].name = "y".into();
        assert_eq!(free_bank(&sl, 18, MAX_NUM_SLOTS), Some(9), "slot 26 is in BANK 09 (index 8)");
        assert_eq!(free_bank(&sl, 18, LEGACY_NUM_SLOTS), None);
    }

    /// The pack downloads into the staging folder: a replace that doesn't take (a capture that
    /// doesn't read) leaves the files the old setlist uses as they were; one that takes moves the
    /// files and their notes to the downloads, where the presets then point.
    #[test]
    fn files_reach_the_downloads_only_when_the_pack_is_taken() {
        let dirs = test_dirs("staging");
        let _ = std::fs::remove_dir_all(&dirs.data);
        let (staging, downloads) = (dirs.pack_staging(), dirs.downloads());
        let items = parse(BUILT_IN).unwrap()[..2].to_vec();
        let level = tonex::Board::ToneXOne.level_ref();
        // What the old setlist uses, and what came this time (the second file isn't a capture).
        let old = downloads.join("65227-Deluxe");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("deluxe.nam"), b"old file").unwrap();
        let stage = |bad: bool| {
            let a = staging.join("65227-Deluxe");
            let b = staging.join("89797-Twin");
            std::fs::create_dir_all(&a).unwrap();
            std::fs::create_dir_all(&b).unwrap();
            let pa = capture(&a, "deluxe", -20.0);
            std::fs::write(pod_tone3000::api::provenance_path(&pa), b"{}").unwrap();
            let pb = capture(&b, "twin", -18.0);
            if bad {
                std::fs::write(&pb, b"junk").unwrap();
            }
            [pa, pb]
        };
        let run = |inst: &mut Install| -> Decision {
            inst.read_in_background(None, true, level);
            let mut answer = None;
            crate::eventually("the worker answers", || {
                answer = inst.poll();
                answer.is_some()
            });
            answer.expect("eventually waited for it")
        };

        let files = stage(true);
        let mut replace = Install::new(items.clone(), Some(target()), dirs.clone());
        for (i, f) in files.iter().enumerate() {
            replace.downloaded(i, Ok(f.clone()));
        }
        assert!(matches!(run(&mut replace), Decision::Keep(_)));
        assert_eq!(std::fs::read(old.join("deluxe.nam")).unwrap(), b"old file", "the old setlist's file is untouched");
        assert!(!staging.exists(), "what came is dropped");

        let files = stage(false);
        let mut whole = Install::new(items, Some(target()), dirs.clone());
        for (i, f) in files.iter().enumerate() {
            whole.downloaded(i, Ok(f.clone()));
        }
        match run(&mut whole) {
            Decision::Commit(sl) => {
                let p = sl.slots[0].capture_path.clone().unwrap();
                assert_eq!(Path::new(&p), old.join("deluxe.nam"), "the preset points into the downloads");
                assert_ne!(std::fs::read(&p).unwrap(), b"old file", "the new file replaced the old");
                assert!(pod_tone3000::api::provenance_path(Path::new(&p)).exists(), "its credit note came along");
                assert!(matches!(&whole.steps[0], Step::Done(d) if d == Path::new(&p)));
            }
            d => panic!("{d:?}"),
        }
        assert!(!staging.exists());
        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    #[test]
    fn partial_unstage_failure_rolls_back_replaced_downloads_and_notes() {
        let dirs = test_dirs("unstage-rollback");
        let _ = std::fs::remove_dir_all(&dirs.data);
        let (staging, downloads) = (dirs.pack_staging(), dirs.downloads());

        // Pre-existing file + provenance note for item 0, and nothing prior for item 1.
        let old_dir = downloads.join("65227-Deluxe");
        std::fs::create_dir_all(&old_dir).unwrap();
        let old_file = old_dir.join("deluxe.nam");
        let old_note = pod_tone3000::api::provenance_path(&old_file);
        std::fs::write(&old_file, b"old deluxe").unwrap();
        std::fs::write(&old_note, b"{\"title\":\"old\"}").unwrap();

        // Staged files: item 0 and item 1 (newly added) succeed unstage; item 2 fails unstage.
        let stage_0 = staging.join("65227-Deluxe");
        let stage_1 = staging.join("11111-NewOnly");
        std::fs::create_dir_all(&stage_0).unwrap();
        std::fs::create_dir_all(&stage_1).unwrap();
        let p0 = stage_0.join("deluxe.nam");
        let n0 = pod_tone3000::api::provenance_path(&p0);
        std::fs::write(&p0, b"new deluxe").unwrap();
        std::fs::write(&n0, b"{\"title\":\"new\"}").unwrap();
        let p1 = stage_1.join("newonly.nam");
        let n1 = pod_tone3000::api::provenance_path(&p1);
        std::fs::write(&p1, b"new only").unwrap();
        std::fs::write(&n1, b"{\"title\":\"newonly\"}").unwrap();
        let missing_2 = staging.join("89797-Twin").join("twin.nam");

        let mut read = vec![
            Ok(TonexPreset { name: "Deluxe".into(), capture_path: Some(p0.to_string_lossy().into_owned()), ..TonexPreset::default() }),
            Ok(TonexPreset { name: "NewOnly".into(), capture_path: Some(p1.to_string_lossy().into_owned()), ..TonexPreset::default() }),
            Ok(TonexPreset { name: "Twin".into(), capture_path: Some(missing_2.to_string_lossy().into_owned()), ..TonexPreset::default() }),
        ];

        unstage_all(&mut read, &staging, &downloads, true);

        assert!(read[2].is_err(), "missing staged file fails unstage");
        assert_eq!(std::fs::read(&old_file).unwrap(), b"old deluxe", "pre-existing capture restored");
        assert_eq!(std::fs::read(&old_note).unwrap(), b"{\"title\":\"old\"}", "pre-existing provenance note restored");
        let new_dst = downloads.join("11111-NewOnly").join("newonly.nam");
        assert!(!new_dst.exists(), "newly unstaged capture removed on rollback");
        assert!(!pod_tone3000::api::provenance_path(&new_dst).exists(), "newly unstaged note removed on rollback");
        assert!(!downloads.join("11111-NewOnly").exists(), "newly created empty subdir removed on rollback");

        // If restoration of a backup fails, `restore_backups` reports failure so backup_dir is preserved.
        let blocked_dst = downloads.join("blocked-dst");
        std::fs::create_dir_all(blocked_dst.join("nonempty")).unwrap();
        std::fs::write(blocked_dst.join("nonempty").join("keep"), b"x").unwrap();
        let bak_src = dirs.data.join("keep.capture");
        std::fs::write(&bak_src, b"backup bytes").unwrap();
        let restore_failed = restore_backups(
            vec![StagedBackup {
                to: blocked_dst,
                note_to: downloads.join("existing.note"),
                existed_note: true,
                bak_file: Some(bak_src.clone()),
                bak_note: None,
            }],
            &downloads,
        );
        assert!(restore_failed, "failed restore must keep backups rather than deleting backup_dir");
        assert!(bak_src.exists(), "backup file must remain intact after failed restore");

        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    #[test]
    fn pack_presets_get_light_effects_by_style() {
        let items = parse(BUILT_IN).unwrap();
        let fx = |name: &str| effects(items.iter().find(|i| i.name == name).unwrap());
        let blocks = |name: &str| fx(name).iter().map(|f| (f.block.clone(), f.model)).collect::<Vec<_>>();
        let s = |b: &str, m: u8| (b.to_string(), m);
        assert_eq!(blocks("Deluxe Reverb"), [s("reverb", 2)], "Fender: spring");
        assert_eq!(blocks("Super Reverb Edge"), [s("reverb", 2)]);
        assert_eq!(blocks("JC-120 Clean"), [s("mod1", 0), s("reverb", 1)], "chorus and plate");
        assert_eq!(blocks("Two-Rock Clean"), [s("reverb", 1)]);
        assert_eq!(blocks("AC30 Edge"), [s("reverb", 3)]);
        assert_eq!(blocks("Soldano SLO"), [s("reverb", 1), s("delay", 0)]);
        assert_eq!(blocks("5150 Mesa"), [s("gate", 0), s("reverb", 3)]);
        assert!(fx("Ampeg SVT").is_empty(), "bass stays dry");
        for it in &items {
            assert!(effects(it).iter().all(|f| f.index().is_some() && f.model < 8 && f.p.iter().all(|&v| v < 128)), "{}", it.name);
            assert!(effects(it).iter().filter(|f| f.block == "reverb").all(|f| f.p[2] <= 40), "{}: a light mix", it.name);
        }
        let own: Vec<PackItem> = serde_json::from_str(r#"[{"tone_id": 1, "name": "A", "style": "Clean", "gear": "Fender", "creator": "x", "fx": [{"block": "delay", "model": 5, "p": [20, 10, 30, 60]}]},
            {"tone_id": 2, "name": "B", "style": "Clean", "gear": "Fender", "creator": "x", "fx": []}]"#).unwrap();
        assert_eq!(effects(&own[0]), [PackFx::new("delay", 5, [20, 10, 30, 60])], "a pack file's own list wins");
        assert!(effects(&own[1]).is_empty());
    }

    /// A tiny A2 capture with loudness metadata, written to a temp folder.
    /// The layout is TONE3000's A2-Lite export (pod-midi's own tests build the same).
    fn capture(dir: &Path, name: &str, loudness: f64) -> PathBuf {
        let dilations = [1, 3, 7, 17, 41, 101, 239, 1, 3, 7, 17, 41, 101, 239, 1, 13, 1, 3, 7, 17, 41, 101, 239];
        let kernels = [6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 15, 15, 6, 6, 6, 6, 6, 6, 6];
        let layer = serde_json::json!({
            "input_size": 1, "condition_size": 1, "channels": 3, "bottleneck": 3,
            "head": {"out_channels": 1, "kernel_size": 16, "bias": true},
            "dilations": dilations, "kernel_sizes": kernels,
            "activation": vec![serde_json::json!({"type": "LeakyReLU", "negative_slope": 0.01}); 23],
            "gating_mode": vec!["none"; 23],
            "head1x1": {"active": false, "out_channels": 1, "groups": 1},
            "layer1x1": {"active": true, "groups": 1},
        });
        let wavenet = serde_json::json!({
            "architecture": "WaveNet", "sample_rate": 48000.0,
            "config": {"layers": [layer], "head": null, "head_scale": 0.01},
            "weights": vec![0.5; pod_midi::tonex::A2LITE_WEIGHT_COUNT],
        });
        let nam = serde_json::json!({
            "architecture": "SlimmableContainer", "sample_rate": 48000.0,
            "metadata": { "name": name, "loudness": loudness },
            "config": {"submodels": [{"max_value": 0.5, "model": wavenet}]},
        });
        let path = dir.join(format!("{name}.nam"));
        std::fs::write(&path, serde_json::to_vec(&nam).unwrap()).unwrap();
        path
    }

    #[test]
    fn the_setlist_holds_each_capture_normalized_with_its_effects_and_credit() {
        let dir = std::env::temp_dir().join(format!("openrig-starter-pack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let items = parse(BUILT_IN).unwrap();
        let level = tonex::Board::ToneXOne.level_ref();
        let svt = items.iter().position(|i| i.name == "Ampeg SVT").unwrap();
        let mut paths = vec![None; items.len()];
        paths[0] = Some(capture(&dir, "deluxe", -20.0));
        paths[svt] = Some(capture(&dir, "svt", -14.0));
        paths[2] = Some(dir.join("missing.nam"));
        let setlist = |cal_fw: bool| {
            let mut inst = Install::new(items.clone(), None, test_dirs("c"));
            for (i, p) in paths.iter().enumerate() {
                if let Some(p) = p {
                    inst.downloaded(i, Ok(p.clone()));
                }
            }
            match inst.read(presets(&items, &paths, cal_fw, level)) {
                Decision::Commit(sl) => (sl, inst),
                d => panic!("{d:?}"),
            }
        };
        let (sl, inst) = setlist(true);
        assert_eq!(inst.done_count(), 2, "a file that doesn't read isn't counted");
        assert!(matches!(inst.steps[2], Step::Failed(_)));
        assert_eq!((sl.name.as_str(), sl.slots.len()), (SETLIST_NAME, items.len()));
        let p = &sl.slots[0];
        assert_eq!(p.name, "Deluxe Reverb");
        assert!(p.capture_path.as_deref().is_some_and(|c| c.ends_with("deluxe.nam")));
        assert_eq!(p.nam_cal.units[0].out_mode, TonexNamOutMode::Normalized);
        assert_eq!(p.nam_cal.units[0].out_db10, tonex::nam_out_norm_db10(-20.0));
        assert_eq!(p.fx[FX_NAM1].p[1], 64, "Level at 0 dB: the calibration matches the loudness");
        assert!(p.fx[FX_NAM1].enabled && !p.fx[FX_CAB1].enabled && !p.fx[FX_CAB2].enabled && !p.fx[FX_EQ].enabled);
        assert!(p.fx[FX_REVERB].enabled && p.fx[FX_REVERB].model == 2, "a Fender gets the spring");
        let (rig, credit) = p.notes.split_once('\n').expect("two lines");
        assert_eq!(rig, FULL_RIG_NOTE);
        assert!(p.nam1_meta_note.starts_with(FULL_RIG), "{}", p.nam1_meta_note);
        assert!(credit.starts_with("TONE3000: Fender Deluxe Reverb by sdatkinson") && credit.ends_with("/tones/65227"), "{}", p.notes);
        assert!(crate::tonex::preset_holds_something(p));

        assert!(!crate::tonex::preset_holds_something(&sl.slots[1]), "a preset that didn't come stays empty");
        assert!(!crate::tonex::preset_holds_something(&sl.slots[2]));
        assert_eq!(sl.slots[svt].fx[FX_NAM1].p[1], tonex::nam_level_cc_for_db(-6.0).0, "the bass 6 dB under");
        // Measured on a TONEX Pedal (guitar, hardest strumming): the JC-120 capture is quiet
        // (-29 LUFS), so Normalized lifts it 11 dB and its clean peaks hit 0 dBFS at Level 0 dB.
        let jc = items.iter().find(|i| i.name == "JC-120 Clean").unwrap();
        assert_eq!(jc.level_trim_db, -8, "JC-120 under Auto-Match, not over");
        assert!(!sl.slots[svt].fx[FX_REVERB].enabled);

        // Firmware without NAM calibration: the Level knob carries Auto-Match.
        let (old, _) = setlist(false);
        assert_eq!(old.slots[0].nam_cal.units[0].out_mode, TonexNamOutMode::Raw);
        assert_eq!(old.slots[0].fx[FX_NAM1].p[1], tonex::nam_level_cc_for_db(2.0).0, "-18 - (-20)");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
