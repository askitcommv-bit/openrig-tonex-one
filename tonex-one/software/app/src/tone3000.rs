//! TONE3000 in the editor, on core's `pod-tone3000`: a worker thread does the blocking calls
//! (browser sign-in, search, downloads); this side keeps what the window shows. Downloaded files
//! land in `<data>/tone3000/<tone>/` with a note of their creator and licence. On Android the
//! same code runs on core's platform calls (HTTP, Keystore vault, browser), and the browser's page
//! after signing in leads back into the app (the manifest's link filter).

use eframe::egui;
use openrig_core::AppMeta;
use pod_device::hub::ChainKind;
use pod_tone3000::{key, AppInfo, Client, Error, Filter, Format, Model, Provenance, TokenStore, Tone};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// The path of the link that brings the app back after signing in (`<package>://tone3000`).
pub const RETURN_LINK_PATH: &str = "tone3000";

/// Who calls TONE3000: the app's name ("Back to …" page) and user agent. The vault stays the
/// generic one (`fun.askit.openrig.tone3000`), where this app kept its sign-in before it moved to
/// core's crate, so nobody has to sign in again.
pub fn app_info(meta: &AppMeta) -> AppInfo {
    AppInfo::new(meta.product_name.clone(), meta.user_agent.clone(), AppInfo::GENERIC_VAULT_ID).with_return_link(openrig_core::platform::app_link(RETURN_LINK_PATH))
}

/// What the window asks for.
pub enum Request {
    SetKey(String),
    /// Sign in (or up) and pick a tone, in the browser.
    Pick,
    Search(String),
    /// "favorited" or "downloaded".
    List(&'static str),
    Open(u64),
    Download(Box<Model>),
    /// InstaTone: find `query` and load the top pick into NAM block `unit` of `slot`.
    Insta { query: String, slot: u8, unit: u8 },
    /// InstaTone: load the next pick of the last search.
    InstaNext,
    /// Stop waiting for the browser.
    Cancel,
    SignOut,
    SetFilter(Filter),
}

enum Job {
    Pick(Filter),
    Search(String, Filter),
    List(&'static str),
    Open(u64),
    Download(Box<(Tone, Model)>),
    InstaSearch(String),
    /// Load the first usable pick from this index on.
    InstaLoad(Vec<Tone>, usize),
}

enum Event {
    /// The browser is on TONE3000's page (its address, to open it again).
    Waiting(String),
    SignedIn,
    /// Signed in, but the picker was closed without choosing a capture.
    NothingPicked,
    SignedOut,
    Results(String, Vec<Tone>),
    Opened(Box<(Tone, Vec<Model>)>),
    Downloaded(PathBuf),
    /// InstaTone's picks, best first.
    InstaFound(Vec<Tone>),
    /// InstaTone loaded pick `.0`: its capture's name and the file. A first search that had
    /// to widen past amp + cab captures sends its picks again first ([`Event::InstaFound`]).
    InstaLoaded(usize, String, PathBuf),
    /// No pick from the asked one on has an A2 capture.
    InstaNone,
    Failed(Error),
    Done,
}

/// A file from TONE3000 on this computer.
pub struct Local {
    pub path: PathBuf,
    pub kind: ChainKind,
    pub credit: Provenance,
}

/// InstaTone: a search and which of its picks is loaded.
pub struct Insta {
    pub query: String,
    /// Best first (see [`insta_rank`]); empty until the search answers.
    pub picks: Vec<Tone>,
    /// The pick that's loaded, and its capture's name.
    pub loaded: Option<(usize, String)>,
    /// No pick after the loaded one has a capture to load: Next has nothing left.
    pub exhausted: bool,
    pub slot: u8,
    pub unit: u8,
}

/// A finished download and where it goes: `target` is (slot, unit) for InstaTone, else the
/// TONE3000 window's target. `note`: InstaTone's note for the preset (see [`merge_insta_note`]).
pub struct Fetched {
    pub kind: ChainKind,
    pub path: String,
    pub target: Option<(u8, u8)>,
    pub note: Option<String>,
}

pub struct Tone3000 {
    pub key: Option<String>,
    pub signed_in: bool,
    pub filter: Filter,
    /// What the worker is doing ("Waiting for the browser…").
    pub busy: Option<String>,
    /// Waiting on TONE3000's page in the browser: its address.
    pub waiting: Option<String>,
    pub error: Option<String>,
    /// A note that isn't an error ("signed in, nothing picked").
    pub info: Option<String>,
    pub results: Option<(String, Vec<Tone>)>,
    pub opened: Option<(Tone, Vec<Model>)>,
    pub local: Vec<Local>,
    pub insta: Option<Insta>,
    jobs: Option<Sender<Job>>,
    events: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
    app: AppInfo,
}

fn key_path() -> PathBuf {
    pod_store::data_dir().join("tone3000-key.txt")
}

fn store(app: &AppInfo) -> TokenStore {
    TokenStore::for_app(pod_store::data_dir().join("tone3000-session.bin"), app)
}

pub fn downloads_dir() -> PathBuf {
    pod_store::data_dir().join("tone3000")
}

/// Checks a pasted key: only publishable keys belong in an app (core's `key::check`).
pub fn check_key(k: &str) -> Result<String, String> {
    key::check(k).map(str::to_string).map_err(|e| e.to_string())
}

impl Tone3000 {
    pub fn new(ctx: egui::Context, app: AppInfo) -> Tone3000 {
        let key = key::built_in().map(str::to_string).or_else(|| pod_store::read_text(&key_path()).and_then(|k| check_key(&k).ok()));
        let mut t = Tone3000 {
            key,
            // Checked without unlocking the saved sign-in: on macOS that can bring up a Keychain
            // prompt, on Android it's a Keystore call; neither may hold up the window. The
            // worker loads it for real.
            signed_in: store(&app).is_saved(),
            filter: Filter { format: Format::Nam, a2: true },
            busy: None,
            waiting: None,
            error: None,
            info: None,
            results: None,
            opened: None,
            local: Vec::new(),
            insta: None,
            jobs: None,
            events: None,
            cancel: Arc::new(AtomicBool::new(false)),
            ctx,
            app,
        };
        t.rescan();
        t
    }

    /// Lists downloaded files (those with a TONE3000 note).
    pub fn rescan(&mut self) {
        let mut local = Vec::new();
        for dir in std::fs::read_dir(downloads_dir()).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                let path = file.path();
                let kind = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
                    Some("nam") => ChainKind::Nam,
                    Some("wav") => ChainKind::Ir,
                    _ => continue,
                };
                if let Some(credit) = pod_tone3000::api::provenance(&path) {
                    local.push(Local { path, kind, credit });
                }
            }
        }
        local.sort_by(|a, b| a.credit.title.to_lowercase().cmp(&b.credit.title.to_lowercase()).then(a.path.cmp(&b.path)));
        self.local = local;
    }

    fn worker(&mut self) -> Option<&Sender<Job>> {
        let key = self.key.clone()?;
        if self.jobs.is_none() {
            let (jobs, rx) = channel();
            let (tx, events) = channel();
            let cancel = self.cancel.clone();
            let ctx = self.ctx.clone();
            let app = self.app.clone();
            std::thread::Builder::new()
                .name("tone3000".into())
                .spawn(move || run(app, key, rx, tx, cancel, ctx))
                .expect("spawn tone3000 worker");
            self.jobs = Some(jobs);
            self.events = Some(events);
        }
        self.jobs.as_ref()
    }

    fn start(&mut self, busy: &str, job: Job) {
        if self.busy.is_some() {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        if let Some(jobs) = self.worker() {
            if jobs.send(job).is_ok() {
                self.busy = Some(busy.to_string());
                self.error = None;
                self.info = None;
            }
        }
    }

    pub fn request(&mut self, r: Request) {
        match r {
            Request::SetKey(k) => match check_key(&k) {
                Ok(k) => {
                    let _ = pod_store::write_atomic(&key_path(), k.as_bytes());
                    self.key = Some(k);
                    self.jobs = None; // a new worker with the new key
                    self.events = None;
                    // The old worker's `Done` won't arrive any more: nothing is running now. It
                    // keeps its own cancel flag (set), the new worker gets a fresh one.
                    self.cancel.store(true, Ordering::Relaxed);
                    self.cancel = Arc::new(AtomicBool::new(false));
                    self.busy = None;
                    self.waiting = None;
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            },
            Request::Pick => {
                let filter = self.filter;
                self.start("Opening TONE3000 in your browser…", Job::Pick(filter));
            }
            Request::Search(q) => {
                let filter = self.filter;
                self.start("Searching…", Job::Search(q, filter));
            }
            Request::List(l) => self.start("Loading your list…", Job::List(l)),
            Request::Open(id) => self.start("Loading the tone…", Job::Open(id)),
            Request::Download(model) => {
                if let Some((tone, _)) = &self.opened {
                    let tone = tone.clone();
                    self.start("Downloading…", Job::Download(Box::new((tone, *model))));
                }
            }
            Request::Insta { query, slot, unit } => {
                if self.busy.is_none() {
                    self.insta = Some(Insta { query: query.clone(), picks: Vec::new(), loaded: None, exhausted: false, slot, unit: unit & 1 });
                }
                self.start("Finding a tone…", Job::InstaSearch(query));
            }
            Request::InstaNext => {
                let next = self.insta.as_ref().filter(|i| !i.exhausted).map(|i| (i.picks.clone(), i.loaded.as_ref().map_or(0, |(n, _)| n + 1)));
                match next {
                    Some((picks, from)) if from < picks.len() => self.start("Loading the next pick…", Job::InstaLoad(picks, from)),
                    _ => {
                        self.error = None;
                        self.info = Some("No more picks: try other words, or browse TONE3000.".into());
                    }
                }
            }
            Request::Cancel => self.cancel.store(true, Ordering::Relaxed),
            Request::SignOut => {
                store(&self.app).clear();
                self.signed_in = false;
                self.results = None;
                self.opened = None;
                self.insta = None;
            }
            Request::SetFilter(f) => self.filter = f,
        }
    }

    /// Takes in what the worker finished; returns downloaded files to add to the chain.
    pub fn poll(&mut self) -> Vec<Fetched> {
        let mut added = Vec::new();
        let Some(events) = &self.events else {
            return added;
        };
        for e in events.try_iter().collect::<Vec<_>>() {
            match e {
                Event::Waiting(url) => self.waiting = Some(url),
                Event::SignedIn => self.signed_in = true,
                Event::NothingPicked => self.info = Some("Signed in. No capture was picked: Browse again, or search below.".into()),
                Event::SignedOut => {
                    self.signed_in = false;
                    self.error = Some(Error::SignedOut.to_string());
                }
                Event::Results(label, tones) => self.results = Some((label, tones)),
                Event::Opened(o) => self.opened = Some(*o),
                Event::Downloaded(path) => {
                    let kind = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) { ChainKind::Ir } else { ChainKind::Nam };
                    added.push(Fetched { kind, path: path.to_string_lossy().into_owned(), target: None, note: None });
                    self.rescan();
                }
                Event::InstaFound(picks) => {
                    if let Some(i) = &mut self.insta {
                        i.picks = picks;
                    }
                }
                Event::InstaLoaded(n, capture, path) => {
                    if let Some(i) = &mut self.insta {
                        let note = i.picks.get(n).map(|tone| insta_note(tone, &capture));
                        i.loaded = Some((n, capture));
                        added.push(Fetched { kind: ChainKind::Nam, path: path.to_string_lossy().into_owned(), target: Some((i.slot, i.unit)), note });
                    }
                    self.rescan();
                }
                Event::InstaNone => {
                    if let Some(i) = &mut self.insta {
                        i.exhausted = true;
                        let q = &i.query;
                        if i.loaded.is_some() {
                            // The loaded pick still plays: a note, not a failure.
                            self.info = Some(format!("No other pick for “{q}” has a capture to load. Try other words, or browse TONE3000."));
                        } else if i.picks.is_empty() {
                            self.error = Some(format!("Nothing on TONE3000 for “{q}”. Try fewer or other words."));
                        } else {
                            self.error = Some(format!("No A2 capture to load for “{q}”. Try other words, or browse TONE3000."));
                        }
                    }
                }
                Event::Failed(Error::Canceled) => {}
                Event::Failed(e) => self.error = Some(e.to_string()),
                Event::Done => {
                    self.busy = None;
                    self.waiting = None;
                }
            }
        }
        added
    }
}

/// The worker: one job at a time, each followed by `Done`.
fn run(app: AppInfo, key: String, jobs: Receiver<Job>, events: Sender<Event>, cancel: Arc<AtomicBool>, ctx: egui::Context) {
    let mut client = store(&app).load().map(|t| Client::with_app(app.clone(), key.clone(), t, store(&app)));
    let send = |e: Event| {
        let _ = events.send(e);
        ctx.request_repaint();
    };
    for job in jobs {
        // A panic in a job must not leave the panel "busy" for good: report it, then send `Done`.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), Error> {
            if let Job::Pick(filter) = job {
                let picked = pod_tone3000::oauth::select_tone_for(&app, &key, filter, &cancel, |url| send(Event::Waiting(url.to_string())))?;
                if let Err(e) = store(&app).save(&picked.tokens) {
                    // E.g. no desktop keyring, or Android's Keystore refused: stay signed in for
                    // this session, and say why it won't last.
                    send(Event::Failed(Error::Other(format!("Signed in for this session only ({e}). You'll be asked to sign in again next time."))));
                }
                client = Some(Client::with_app(app.clone(), key.clone(), picked.tokens, store(&app)));
                send(Event::SignedIn);
                match picked.tone_id {
                    Some(id) => {
                        let c = client.as_mut().expect("just signed in");
                        send(Event::Opened(Box::new((c.tone(id)?, c.models(id)?))));
                    }
                    None => send(Event::NothingPicked),
                }
                return Ok(());
            }
            let c = client.as_mut().ok_or(Error::SignedOut)?;
            match job {
                Job::Pick(_) => unreachable!(),
                Job::Search(q, f) => {
                    let page = c.search(&q, f.format, f.a2, 1)?;
                    send(Event::Results(format!("“{q}”: {} found", page.total), page.data));
                }
                Job::List(l) => {
                    let page = c.list(l, 1)?;
                    let label = if l == "favorited" { "Your favorites" } else { "Your downloads" };
                    send(Event::Results(label.into(), page.data));
                }
                Job::Open(id) => send(Event::Opened(Box::new((c.tone(id)?, c.models(id)?)))),
                Job::Download(d) => send(Event::Downloaded(c.download(&d.0, &d.1, &downloads_dir())?)),
                Job::InstaSearch(q) => {
                    // A full rig (amp + cab) first: it sounds right without a cab IR. Else any A2 capture.
                    let rigs = insta_rank(&q, c.search_a2(&q, Some("amp-cab"), "best-match", INSTA_POOL as u32)?.data);
                    send(Event::InstaFound(rigs.clone()));
                    // None of them loaded (no A2 capture, or their files failed): try the wider
                    // search before giving up; a failure is the answer only if that loads nothing.
                    let failed = match insta_load(c, &rigs, 0, &cancel, &send) {
                        Ok(true) => return Ok(()),
                        Ok(false) => None,
                        Err(e @ (Error::SignedOut | Error::Canceled)) => return Err(e),
                        Err(e) => Some(e),
                    };
                    let any = insta_rank(&q, c.search_a2(&q, None, "best-match", INSTA_POOL as u32)?.data);
                    let any: Vec<Tone> = any.into_iter().filter(|t| !rigs.iter().any(|r| r.id == t.id)).collect();
                    if !any.is_empty() {
                        send(Event::InstaFound(any.clone()));
                        if insta_load(c, &any, 0, &cancel, &send)? {
                            return Ok(());
                        }
                    }
                    match failed {
                        Some(e) => return Err(e),
                        None => send(Event::InstaNone),
                    }
                }
                Job::InstaLoad(picks, from) => {
                    if !insta_load(c, &picks, from, &cancel, &send)? {
                        send(Event::InstaNone);
                    }
                }
            }
            Ok(())
        }))
        .unwrap_or_else(|panic| {
            let what = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown error".into());
            Err(Error::Other(format!("TONE3000 stopped with an internal error: {what}")))
        });
        if let Err(e) = result {
            if e == Error::SignedOut {
                store(&app).clear();
                client = None;
                send(Event::SignedOut);
            } else {
                send(Event::Failed(e));
            }
        }
        send(Event::Done);
    }
}

/// How many best matches InstaTone weighs: the most downloaded of them is the first pick.
const INSTA_POOL: usize = 5;

/// InstaTone loads the first of `picks` from `from` on that has an A2 capture; false if none has.
/// A pick that fails (gone, a broken file link) is skipped; if none loads, the last failure is
/// the answer. Signing out or Cancel stops at once.
fn insta_load(c: &mut Client, picks: &[Tone], from: usize, cancel: &AtomicBool, send: &dyn Fn(Event)) -> Result<bool, Error> {
    let mut failed = None;
    for (n, tone) in picks.iter().enumerate().skip(from) {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Canceled);
        }
        let fetched = c.models(tone.id).and_then(|models| match insta_model(tone, &models) {
            Some(model) => c.download(tone, &model, &downloads_dir()).map(|path| Some((model, path))),
            None => Ok(None),
        });
        match fetched {
            // Only a .nam goes to a NAM block: the file's contents decide its extension (an
            // IR with no name or URL extension still saves as .wav). Kept on disk, skipped here.
            // Cancel during the download: the file stays on disk, nothing loads.
            _ if cancel.load(Ordering::Relaxed) => return Err(Error::Canceled),
            Ok(Some((model, path))) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("nam")) => {
                send(Event::InstaLoaded(n, model.name.clone(), path));
                return Ok(true);
            }
            Ok(_) => {}
            Err(e @ (Error::SignedOut | Error::Canceled)) => return Err(e),
            Err(e) => failed = Some(e),
        }
    }
    failed.map_or(Ok(false), Err)
}

/// How InstaTone's part of a preset's notes starts and ends.
const INSTA_MARK: &str = "⚡ InstaTone: ";
const INSTA_END: &str = "(InstaTone note ends)";

/// InstaTone's note for a preset: what plays and where it's from, then the creator's
/// description of the tone (kept short).
pub fn insta_note(tone: &Tone, capture: &str) -> String {
    let mut s = format!("{INSTA_MARK}{}", tone.title.trim());
    if !tone.creator().is_empty() {
        s.push_str(&format!(" by {}", tone.creator()));
    }
    s.push_str(&format!("\nCapture: {}\n{}", capture.trim(), tone.page()));
    if let Some(d) = tone.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        s.push_str(&format!("\n\n{}", clip_words(d, 1500)));
    }
    s.push_str(&format!("\n{INSTA_END}"));
    s
}

/// `s` cut to at most `max` characters at a word break, with "…" when cut.
pub fn clip_words(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    let at_break = cut.rfind(char::is_whitespace).filter(|&i| i > cut.len() / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at_break].trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == '-'))
}

/// The preset's notes with InstaTone's `note`: the user's own notes, before and after it, stay;
/// an earlier InstaTone note is replaced, so Next pick doesn't pile them up. (A note without its
/// end line, from before it had one, runs to the end of the notes.)
pub fn merge_insta_note(existing: &str, note: &str) -> String {
    let (before, after) = match existing.find(INSTA_MARK) {
        Some(at) => {
            let rest = &existing[at..];
            let after = rest.find(INSTA_END).map_or("", |end| &rest[end + INSTA_END.len()..]);
            (&existing[..at], after)
        }
        None => (existing, ""),
    };
    [before.trim(), note, after.trim()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n\n")
}

/// InstaTone's order for TONE3000's best name matches (at most [`INSTA_POOL`]): titles holding
/// more of the typed words first, the most downloaded first among those. Downloads alone pick
/// a popular tone that barely matches ("Back in Black" -> a Blackstar amp, not the AC/DC rig).
pub fn insta_rank(query: &str, mut best_matches: Vec<Tone>) -> Vec<Tone> {
    best_matches.truncate(INSTA_POOL);
    let asked = words(query);
    let hits = |t: &Tone| {
        let title = words(&t.title);
        asked.iter().filter(|w| title.contains(w)).count()
    };
    // Stable: ties keep TONE3000's match order.
    best_matches.sort_by_key(|t| (std::cmp::Reverse(hits(t)), std::cmp::Reverse(t.downloads_count.unwrap_or(0))));
    best_matches
}

/// The words of `s`, lower case: "AC/DC back-in-black" -> ac, dc, back, in, black.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The capture InstaTone loads from a tone: an A2 NAM file (never an IR). When every one names
/// a gain or drive level, the middle level (the tone without its clean or its maxed version);
/// else the creator's first.
pub fn insta_model(tone: &Tone, models: &[Model]) -> Option<Model> {
    let usable: Vec<&Model> = models.iter().filter(|m| pod_tone3000::api::is_a2(m) && !pod_tone3000::api::is_ir(tone, m)).collect();
    let mut levels: Vec<(f32, &Model)> = usable.iter().filter_map(|m| gain_level(&m.name).map(|g| (g, *m))).collect();
    if levels.len() >= 3 && levels.len() == usable.len() {
        levels.sort_by(|a, b| a.0.total_cmp(&b.0));
        return Some(levels[(levels.len() - 1) / 2].1.clone());
    }
    usable.first().map(|m| (*m).clone())
}

/// The level in a capture's name: "Gain 5", "gain_7.5", "Drive-3" -> 5, 7.5, 3. The word must
/// start a word ("Pregain" and "Again" don't count) and have a number after it.
fn gain_level(name: &str) -> Option<f32> {
    let lower = name.to_lowercase();
    ["gain", "drive"].iter().find_map(|word| {
        lower.match_indices(word).find_map(|(at, _)| {
            if lower[..at].chars().next_back().is_some_and(char::is_alphanumeric) {
                return None;
            }
            let rest = lower[at + word.len()..].trim_start_matches([' ', '_', '-', '=', '@', ':']);
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            num.trim_end_matches('.').parse().ok()
        })
    })
}

/// What loading a TONE3000 file into a ToneX One preset does: a NAM capture goes into NAM block
/// `unit` (0 = NAM 1, 1 = NAM 2), an IR into cab `unit` (Cab 1 / Cab 2). Used for a finished
/// download and for the Load button of a file already on this computer (#30: an IR used to
/// open a file dialog, or be sent to a NAM block as a capture).
pub fn load_intent(kind: ChainKind, slot: u8, unit: u8, path: String) -> crate::tonex::TonexIntent {
    let unit = unit & 1;
    match kind {
        ChainKind::Nam => crate::tonex::TonexIntent::UploadCaptureFile { slot, nam_unit: unit, path },
        ChainKind::Ir => crate::tonex::TonexIntent::LoadIrFile { slot, cab_unit: unit, path },
    }
}

/// Finished downloads waiting to load, in order. Loading an IR can ask a question (long IR,
/// Cab 2 memory); the next load waits until it's answered, so a download finishing in the
/// background never replaces a question that's on screen.
#[derive(Default)]
pub struct PendingLoads(std::collections::VecDeque<crate::tonex::TonexIntent>);

impl PendingLoads {
    pub fn push(&mut self, load: crate::tonex::TonexIntent) {
        self.0.push_back(load);
    }

    /// The next load to apply, unless a cab-IR question is open.
    pub fn next(&mut self, question_open: bool) -> Option<crate::tonex::TonexIntent> {
        if question_open {
            None
        } else {
            self.0.pop_front()
        }
    }
}

/// The file's credit line: "Title · by Creator · licence".
pub fn credit_line(c: &Provenance) -> String {
    let mut s = c.title.clone();
    if !c.creator.is_empty() {
        s.push_str(&format!(" · by {}", c.creator));
    }
    if let Some(l) = &c.license {
        s.push_str(&format!(" · {l}"));
    }
    s
}

/// The credit for a chain stage's file, if it came from TONE3000.
#[allow(dead_code)]
pub fn credit_for(path: &Path) -> Option<Provenance> {
    pod_tone3000::api::provenance(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::TonexIntent;

    /// #30: a downloaded IR loads into the target cab (no file dialog, never a NAM block); a
    /// capture still goes into the target NAM block.
    #[test]
    fn a_tone3000_file_loads_into_the_block_of_its_kind() {
        let ir = load_intent(ChainKind::Ir, 4, 1, "a/4x12.wav".into());
        assert!(matches!(ir, TonexIntent::LoadIrFile { slot: 4, cab_unit: 1, ref path } if path == "a/4x12.wav"));
        let nam = load_intent(ChainKind::Nam, 4, 0, "a/crunch.nam".into());
        assert!(matches!(nam, TonexIntent::UploadCaptureFile { slot: 4, nam_unit: 0, ref path } if path == "a/crunch.nam"));
        // Only units 0 and 1 exist.
        assert!(matches!(load_intent(ChainKind::Ir, 0, 3, String::new()), TonexIntent::LoadIrFile { cab_unit: 1, .. }));
    }

    fn tone(id: u64, downloads: u64) -> Tone {
        Tone { id, downloads_count: Some(downloads), ..Tone::default() }
    }

    fn titled(id: u64, title: &str, downloads: u64) -> Tone {
        Tone { id, title: title.into(), downloads_count: Some(downloads), ..Tone::default() }
    }

    fn model(name: &str, arch: u64) -> Model {
        Model { id: 1, name: name.into(), model_url: "https://x/m".into(), architecture_version: arch.into(), ..Model::default() }
    }

    /// InstaTone: of the best 5 name matches, the most downloaded comes first when the titles
    /// match equally; ties keep the match order; matches past the 5th are never picked.
    #[test]
    fn insta_picks_the_most_downloaded_of_the_best_matches() {
        let found = vec![tone(1, 10), tone(2, 900), tone(3, 10), tone(4, 50), tone(5, 0), tone(6, 99_999)];
        let ids: Vec<u64> = insta_rank("plexi", found).iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 4, 1, 3, 5]);
        assert!(insta_rank("plexi", Vec::new()).is_empty());
    }

    /// TONE3000's real top 5 for "Back in Black" (amp-cab, best match): the AC/DC rig names every
    /// word, so it wins over the far more downloaded Blackstar ("Blackstar" isn't "black").
    #[test]
    fn insta_prefers_titles_that_name_the_typed_words() {
        let found = vec![
            titled(1, "Marshall JTM45+cab acdc back in black", 300),
            titled(2, "Bogner Ecstasy 101B — Archive", 900),
            titled(3, "JCM800-2204-FULL-RIGS", 2_000),
            titled(4, "Matchless SuperChief 120 (1994), Edge of breakup", 500),
            titled(5, "Blackstar Series One 100 MK II with Series One 412 Pro B MK II Cab", 14_105),
        ];
        assert_eq!(insta_rank("Back in Black", found.clone())[0].id, 1);
        // No title names a word: downloads decide.
        assert_eq!(insta_rank("warm jazz", found)[0].id, 5);
        assert_eq!(words("AC/DC back-in-black"), ["ac", "dc", "back", "in", "black"]);
    }

    /// InstaTone loads an A2 capture: never an A1 file or an IR; the middle of a gain ladder;
    /// else the creator's first.
    #[test]
    fn insta_picks_an_a2_capture_from_the_middle_of_a_gain_ladder() {
        let t = Tone::default();
        let ladder = [model("Plexi Gain 10.nam", 2), model("Plexi Gain 2.nam", 2), model("Plexi Gain 6.nam", 2), model("Plexi Gain 8.nam", 2)];
        assert_eq!(insta_model(&t, &ladder).unwrap().name, "Plexi Gain 6.nam");
        let named = [model("Clean.nam", 2), model("Crunch.nam", 2), model("Lead.nam", 2)];
        assert_eq!(insta_model(&t, &named).unwrap().name, "Clean.nam");
        let mixed = [model("Lead A1.nam", 1), model("4x12.wav", 2), model("Lead.nam", 2)];
        assert_eq!(insta_model(&t, &mixed).unwrap().name, "Lead.nam");
        assert!(insta_model(&t, &[model("Old.nam", 1)]).is_none());
        // Only some name a level: the creator's first.
        let some = [model("Rhythm.nam", 2), model("Gain 3.nam", 2), model("Gain 9.nam", 2)];
        assert_eq!(insta_model(&t, &some).unwrap().name, "Rhythm.nam");
    }

    /// InstaTone writes what plays, its source and the creator's description into the preset's
    /// notes; the user's own notes stay, and a later pick replaces the earlier note.
    #[test]
    fn insta_notes_keep_the_users_notes_and_replace_the_last_pick() {
        let user = pod_tone3000::api::User { username: "amp_guy".into(), ..Default::default() };
        let t = Tone { id: 7, title: "Plexi Lead".into(), user: Some(user), description: Some(" Dimed 1968 Plexi. \n".into()), ..Tone::default() };
        let note = insta_note(&t, "Plexi Gain 6.nam");
        assert_eq!(
            note,
            "⚡ InstaTone: Plexi Lead by amp_guy\nCapture: Plexi Gain 6.nam\nhttps://www.tone3000.com/tones/7\n\nDimed 1968 Plexi.\n(InstaTone note ends)"
        );
        assert_eq!(merge_insta_note("", &note), note);
        let mine = merge_insta_note("Capo 2, use the neck pickup", &note);
        assert_eq!(mine, format!("Capo 2, use the neck pickup\n\n{note}"));
        let next = insta_note(&Tone { id: 8, title: "JCM800".into(), ..Tone::default() }, "Crunch.nam");
        assert_eq!(merge_insta_note(&mine, &next), format!("Capo 2, use the neck pickup\n\n{next}"));
        assert_eq!(merge_insta_note(&note, &next), next);
        // What the user wrote below an earlier InstaTone note stays too.
        let below = format!("Capo 2\n\n{note}\n\nUse the bridge pickup");
        assert_eq!(merge_insta_note(&below, &next), format!("Capo 2\n\n{next}\n\nUse the bridge pickup"));
    }

    #[test]
    fn long_titles_are_cut_at_a_word_break() {
        assert_eq!(clip_words("Plexi Lead", 48), "Plexi Lead");
        assert_eq!(
            clip_words("Blackstar Series One 100 MK II with Series One 412 Pro B MK II Cab", 48),
            "Blackstar Series One 100 MK II with Series One…"
        );
        // One long word: cut inside it.
        assert_eq!(clip_words("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn gain_levels_are_read_from_capture_names() {
        assert_eq!(gain_level("JCM800 Gain 7"), Some(7.0));
        assert_eq!(gain_level("tweed_gain_7.5.nam"), Some(7.5));
        assert_eq!(gain_level("TS Drive-3 Tone 5"), Some(3.0));
        assert_eq!(gain_level("Crunch.nam"), None);
        assert_eq!(gain_level("Gainsborough"), None);
        assert_eq!(gain_level("Pregain Off Gain 5"), Some(5.0));
        assert_eq!(gain_level("Again Gain 2"), Some(2.0));
    }

    /// #30: a download finishing while a cab-IR question is open waits for the answer, and
    /// queued loads keep their order.
    #[test]
    fn downloads_wait_while_a_cab_question_is_open() {
        let mut q = PendingLoads::default();
        q.push(load_intent(ChainKind::Ir, 0, 0, "first.wav".into()));
        q.push(load_intent(ChainKind::Nam, 1, 1, "second.nam".into()));
        assert!(q.next(true).is_none());
        assert!(matches!(q.next(false), Some(TonexIntent::LoadIrFile { ref path, .. }) if path == "first.wav"));
        assert!(q.next(true).is_none());
        assert!(matches!(q.next(false), Some(TonexIntent::UploadCaptureFile { ref path, .. }) if path == "second.nam"));
        assert!(q.next(false).is_none());
    }
}
