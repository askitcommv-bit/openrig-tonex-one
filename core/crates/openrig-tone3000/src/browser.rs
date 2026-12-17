//! What the TONE3000 window shows, and the worker thread behind it: sign-in, search, the user's
//! lists, opening a tone, downloading a file. Nothing here blocks the UI thread: the worker does
//! the network calls (and the Keychain / keyring unlock), a short-lived thread lists the files
//! already on this computer, and [`Browser::poll`] takes in what they finished.

use openrig_core::eframe::egui;
use pod_tone3000::{key, AppInfo, Client, Error, Filter, Format, Model, Provenance, Search, TokenStore, Tone};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::SystemTime;

/// The path of the link that brings the app back after signing in (`<package>://tone3000`).
pub const RETURN_LINK_PATH: &str = "tone3000";

/// Who calls TONE3000: the app's name (the "Back to …" page) and user agent, with the link back
/// into the app on Android. The vault stays the generic one (`fun.askit.openrig.tone3000`), so
/// a sign-in saved by an earlier version still works.
pub fn app_info(meta: &openrig_core::AppMeta) -> AppInfo {
    AppInfo::new(meta.product_name.clone(), meta.user_agent.clone(), AppInfo::GENERIC_VAULT_ID).with_return_link(openrig_core::platform::app_link(RETURN_LINK_PATH))
}

/// Whether an app link (Android) is the one TONE3000's page opens after signing in.
pub fn is_return_link(link: &str) -> bool {
    link.split_once("://").is_some_and(|(_, rest)| rest.trim_end_matches('/') == RETURN_LINK_PATH)
}

/// Where the browser keeps its files: the app's data folder. The names are the ones the ToneX
/// One editor used before this crate, so nothing moves and nobody signs in again.
#[derive(Debug, Clone)]
pub struct Dirs {
    pub data: PathBuf,
}

impl Dirs {
    fn key_file(&self) -> PathBuf {
        self.data.join("tone3000-key.txt")
    }

    fn session_file(&self) -> PathBuf {
        self.data.join("tone3000-session.bin")
    }

    /// Downloads: one folder per tone, each file next to its credit note.
    pub fn downloads(&self) -> PathBuf {
        self.data.join("tone3000")
    }

    /// Where a [`Request::DownloadPack`] puts its files: beside the downloads, not in them, so a
    /// download again never replaces a file something already uses until the app takes the
    /// pack (it moves the files to [`Dirs::downloads`], see [`unstage`]). Emptied when a pack
    /// starts.
    pub fn pack_staging(&self) -> PathBuf {
        self.data.join("tone3000-pack-staging")
    }

    /// The files starred on this computer, by their path under [`Dirs::downloads`].
    fn stars_file(&self) -> PathBuf {
        self.data.join("tone3000-stars.json")
    }

    fn store(&self, app: &AppInfo) -> TokenStore {
        TokenStore::for_app(self.session_file(), app)
    }
}

/// What a file is: a NAM capture or an impulse response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Nam,
    Ir,
}

impl FileKind {
    fn of(path: &Path) -> Option<FileKind> {
        match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("nam") => Some(FileKind::Nam),
            Some("wav") => Some(FileKind::Ir),
            _ => None,
        }
    }

    pub fn format(self) -> Format {
        match self {
            FileKind::Nam => Format::Nam,
            FileKind::Ir => Format::Ir,
        }
    }
}

/// Whether the device plays a file: `None` if it does, else why not, in a few words ("Not an A2
/// capture"). Runs on the listing thread (it may read the whole file), never on the UI thread.
pub type Check = fn(&Path, FileKind) -> Option<String>;

/// A file from TONE3000 on this computer.
#[derive(Debug, Clone)]
pub struct Local {
    pub path: PathBuf,
    pub kind: FileKind,
    pub credit: Provenance,
    pub modified: SystemTime,
    /// Why the device can't play it (the app's [`Check`]); `None`: it can, or not checked yet.
    pub unplayable: Option<String>,
}

impl Local {
    /// The file's own name, without the extension.
    pub fn name(&self) -> String {
        self.path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    }
}

/// Where the app puts a file: a preset slot and a unit in it (ToneX One: NAM 1 / Cab 1 or
/// NAM 2 / Cab 2). Apps without slots leave it at zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Placement {
    pub slot: usize,
    pub unit: u8,
}

/// A file to load now: downloaded just now, or already on this computer.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub path: PathBuf,
    pub kind: FileKind,
    pub credit: Provenance,
    /// Where it was asked to go (the target when Load was clicked, not when the download ended).
    pub into: Placement,
}

impl Loaded {
    pub fn from_local(l: &Local, into: Placement) -> Loaded {
        Loaded { path: l.path.clone(), kind: l.kind, credit: l.credit.clone(), into }
    }
}

/// The window's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Search,
    Favorites,
    Downloads,
    /// The files on this computer.
    Local,
}

impl Tab {
    /// The TONE3000 list behind a tab (`/tones/<list>`).
    fn list(self) -> Option<&'static str> {
        match self {
            Tab::Favorites => Some("favorited"),
            Tab::Downloads => Some("downloaded"),
            _ => None,
        }
    }
}

/// What a list of tones came from, to fetch its next page.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Search(Search),
    List(&'static str),
}

/// A list of tones: search results, or the user's favorites or downloads.
#[derive(Debug, Clone)]
pub struct Listing {
    pub source: Source,
    pub tones: Vec<Tone>,
    /// The last page fetched (from 1).
    pub page: u32,
    pub total: u64,
    pub total_pages: u32,
}

impl Listing {
    pub fn has_more(&self) -> bool {
        self.page < self.total_pages && !self.tones.is_empty()
    }

    fn tab(&self) -> Tab {
        match self.source {
            Source::Search(_) => Tab::Search,
            Source::List("favorited") => Tab::Favorites,
            Source::List(_) => Tab::Downloads,
        }
    }
}

/// What the window asks for.
#[derive(Debug, Clone)]
pub enum Request {
    SetKey(String),
    /// Sign in (or up) in the browser, nothing else.
    SignIn,
    /// Sign in (or up) in the browser, and pick a tone there (TONE3000's own picker, with previews).
    Pick(Filter),
    /// A new search (replaces the results).
    Search(Search),
    /// The next page of a tab's list.
    More(Tab),
    /// Fetch (again) the user's favorites or downloads.
    List(Tab),
    Open(u64),
    /// Download a file of the open tone, then load it there.
    Download { model: Box<Model>, into: Placement },
    /// Search, open the first result with a file this app loads, take its suggested file
    /// ([`crate::pick::best`]) and load it there.
    TopMatch { search: Search, into: Placement },
    /// Download a list of files (tone, part of the model's name), in order; their answers come from
    /// [`Browser::take_pack`], and nothing loads by itself.
    DownloadPack(Vec<(u64, Option<String>)>),
    /// Stop waiting for the browser.
    Cancel,
    SignOut,
    /// Star or unstar a file on this computer.
    Star(PathBuf),
    /// Move a file on this computer (and its credit note) to the system's bin.
    Remove(PathBuf),
}

/// Moves a file a pack downloaded (under `staging`, [`Dirs::pack_staging`]) and its credit note
/// to the same place under `downloads`, replacing what is there. Returns its new path.
pub fn unstage(file: &Path, staging: &Path, downloads: &Path) -> std::io::Result<PathBuf> {
    let rel = file.strip_prefix(staging).map_err(|_| std::io::Error::other("not a staged file"))?;
    let to = downloads.join(rel);
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let note = pod_tone3000::api::provenance_path(file);
    let note_to = pod_tone3000::api::provenance_path(&to);
    // A rename onto an existing file fails on Windows: the old one goes first.
    let _ = std::fs::remove_file(&to);
    std::fs::rename(file, &to).or_else(|_| std::fs::copy(file, &to).map(|_| ()))?;
    if note.exists() {
        let _ = std::fs::remove_file(&note_to);
        let _ = std::fs::rename(&note, &note_to).or_else(|_| std::fs::copy(&note, &note_to).map(|_| ()));
    }
    Ok(to)
}

/// What a [`Request::DownloadPack`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackEvent {
    /// One file: its index in the list, and the file or why not.
    Item(usize, Result<PathBuf, String>),
    /// The downloads ended, and how.
    Over(PackEnd),
}

/// How a [`Request::DownloadPack`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackEnd {
    /// Every file has an answer (some may be errors).
    Complete,
    /// Stop was clicked: the files after it have no answer.
    Stopped,
    /// The run broke off (signed out, an internal error): the files after it have no answer.
    Failed(String),
}

enum Job {
    /// Sign in only: no tone picker (a pack needs the account, not a pick).
    SignIn,
    Pack(Vec<(u64, Option<String>)>),
    Pick(Filter),
    Page { source: Source, page: u32, append: bool },
    Open(u64),
    Download(Box<(Tone, Model)>, Placement),
    TopMatch(Search, Placement, HashMap<u64, Local>),
}

enum Event {
    /// The browser is on TONE3000's page (its address, to open it again).
    Waiting(String),
    SignedIn,
    /// Signed in, but the picker was closed without choosing a capture.
    NothingPicked,
    SignedOut,
    Listing(Listing, bool),
    Opened(Box<(Tone, Vec<Model>)>),
    Loaded(Loaded),
    Info(String),
    Pack(PackEvent),
    Failed(Error),
    Done,
}

/// A finished Remove: the file's name, or why it failed.
type Removal = Result<String, String>;

/// The browser: what the window shows, and the worker behind it.
pub struct Browser {
    pub key: Option<String>,
    pub signed_in: bool,
    /// What the worker is doing ("Searching…").
    pub busy: Option<String>,
    /// The file (TONE3000 model id) being downloaded: its row spins.
    pub downloading: Option<u64>,
    /// Waiting on TONE3000's page in the browser: its address.
    pub waiting: Option<String>,
    /// That page is TONE3000's tone picker (it comes back with a tone), not a sign-in alone.
    pub picking: bool,
    pub error: Option<String>,
    /// A note that isn't an error ("signed in, nothing picked").
    pub info: Option<String>,
    pub search: Option<Listing>,
    pub favorites: Option<Listing>,
    pub downloads: Option<Listing>,
    /// The tone open in the right pane, with its files.
    pub opened: Option<(Tone, Vec<Model>)>,
    /// The files on this computer, by title.
    pub local: Vec<Local>,
    /// Whether `local` has been listed yet.
    pub scanned: bool,
    /// Starred files, by their path under the downloads folder ([`Browser::is_starred`]).
    stars: BTreeSet<String>,
    /// The starred files the device plays, for the apps' model lists ([`starred`]); rebuilt when
    /// the stars or the files change.
    starred: Arc<[Local]>,
    check: Option<Check>,
    scan: Option<Receiver<(Vec<Local>, BTreeSet<String>)>>,
    /// Results of Remove (the bin runs on a thread): the file's name, or why it failed.
    removals: (Sender<Removal>, Receiver<Removal>),
    /// Orders the stars' writes: a write runs only if it is still the newest.
    stars_seq: Arc<std::sync::Mutex<u64>>,
    /// Pack answers not taken yet ([`Browser::take_pack`]).
    pack: Vec<PackEvent>,
    jobs: Option<Sender<Job>>,
    events: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
    app: AppInfo,
    dirs: Dirs,
}

/// Checks a pasted key: only publishable keys belong in an app (`pod_tone3000::key::check`).
pub fn check_key(k: &str) -> Result<String, String> {
    key::check(k).map(str::to_string).map_err(|e| e.to_string())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The starred files the device plays, as the app last published them ([`Browser::publish`]):
/// what a model list shows under "Starred".
pub fn starred(ctx: &egui::Context) -> Arc<[Local]> {
    ctx.data(|d| d.get_temp::<Arc<[Local]>>(egui::Id::new(STARRED_ID))).unwrap_or_else(|| Arc::from(Vec::new()))
}

const STARRED_ID: &str = "openrig_tone3000_starred";

/// A file's key in the stars: its path under the downloads folder, with `/`.
fn star_key(downloads: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(downloads).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn read_stars(file: &Path) -> BTreeSet<String> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<BTreeSet<String>>(&b).ok()).unwrap_or_default()
}

/// Lists the downloaded files (those with a TONE3000 note), by title, each checked with `check`.
pub fn scan(downloads: &Path, check: Option<Check>) -> Vec<Local> {
    let mut local = Vec::new();
    for dir in std::fs::read_dir(downloads).into_iter().flatten().flatten() {
        for file in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let path = file.path();
            let Some(kind) = FileKind::of(&path) else { continue };
            if let Some(credit) = pod_tone3000::api::provenance(&path) {
                let modified = file.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                let unplayable = check.and_then(|c| c(&path, kind));
                local.push(Local { path, kind, credit, modified, unplayable });
            }
        }
    }
    local.sort_by(|a, b| a.credit.title.to_lowercase().cmp(&b.credit.title.to_lowercase()).then(a.path.cmp(&b.path)));
    local
}

impl Browser {
    /// Reads the key; checks for a saved sign-in without unlocking it (that can prompt on macOS);
    /// lists the files on this computer on a thread of its own.
    /// `check` says which files the device plays (others are listed greyed out).
    pub fn new(ctx: egui::Context, app: AppInfo, dirs: Dirs, check: Option<Check>) -> Browser {
        let key = key::built_in().map(str::to_string).or_else(|| std::fs::read_to_string(dirs.key_file()).ok().and_then(|k| check_key(&k).ok()));
        let signed_in = dirs.store(&app).is_saved();
        let mut b = Browser {
            key,
            signed_in,
            busy: None,
            downloading: None,
            waiting: None,
            picking: false,
            error: None,
            info: None,
            search: None,
            favorites: None,
            downloads: None,
            opened: None,
            local: Vec::new(),
            scanned: false,
            stars: BTreeSet::new(),
            starred: Arc::from(Vec::new()),
            check,
            scan: None,
            removals: channel(),
            stars_seq: Arc::new(std::sync::Mutex::new(0)),
            pack: Vec::new(),
            jobs: None,
            events: None,
            cancel: Arc::new(AtomicBool::new(false)),
            ctx,
            app,
            dirs,
        };
        b.rescan();
        b
    }

    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    /// Lists the files on this computer again, on a thread; `poll` takes the result.
    pub fn rescan(&mut self) {
        let (tx, rx) = channel();
        let dir = self.dirs.downloads();
        let stars = self.dirs.stars_file();
        let check = self.check;
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new().name("tone3000-scan".into()).spawn(move || {
            let _ = tx.send((scan(&dir, check), read_stars(&stars)));
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.scan = Some(rx);
        }
    }

    /// Sets the files on this computer (screenshots, tests), dropping a listing under way.
    pub fn replace_local(&mut self, local: Vec<Local>) {
        self.scan = None;
        self.local = local;
        self.scanned = true;
        self.rebuild_starred();
    }

    /// Sets the starred files (screenshots, tests), without saving them.
    pub fn replace_stars(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let downloads = self.dirs.downloads();
        self.stars = paths.into_iter().map(|p| star_key(&downloads, &p)).collect();
        self.rebuild_starred();
    }

    /// Whether a file is starred on this computer.
    pub fn is_starred(&self, path: &Path) -> bool {
        self.stars.contains(&star_key(&self.dirs.downloads(), path))
    }

    /// Puts the starred files where the app's views find them ([`starred`]); call once a frame.
    pub fn publish(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(STARRED_ID), self.starred.clone()));
    }

    fn rebuild_starred(&mut self) {
        let v: Vec<Local> = self.local.iter().filter(|l| l.unplayable.is_none() && self.is_starred(&l.path)).cloned().collect();
        self.starred = Arc::from(v);
    }

    fn toggle_star(&mut self, path: &Path) {
        let k = star_key(&self.dirs.downloads(), path);
        if !self.stars.remove(&k) {
            self.stars.insert(k);
        }
        self.rebuild_starred();
        self.save_stars();
    }

    /// Writes the stars on a thread; a slower, older write never lands after a newer one.
    fn save_stars(&self) {
        let bytes = serde_json::to_vec_pretty(&self.stars).unwrap_or_default();
        let file = self.dirs.stars_file();
        let seq = self.stars_seq.clone();
        let mine = {
            let mut s = seq.lock().unwrap_or_else(|e| e.into_inner());
            *s += 1;
            *s
        };
        let _ = std::thread::Builder::new().name("tone3000-stars".into()).spawn(move || {
            let s = seq.lock().unwrap_or_else(|e| e.into_inner());
            if *s == mine {
                let _ = write_atomic(&file, &bytes);
            }
        });
    }

    /// Takes the file off the list at once; the bin runs on a thread ([`crate::trash`]).
    fn remove(&mut self, path: &Path) {
        let name = self.local.iter().find(|l| l.path == path).map_or_else(|| path.display().to_string(), |l| l.name());
        self.local.retain(|l| l.path != path);
        if self.stars.remove(&star_key(&self.dirs.downloads(), path)) {
            self.save_stars();
        }
        self.rebuild_starred();
        let tx = self.removals.0.clone();
        let ctx = self.ctx.clone();
        let path = path.to_path_buf();
        let _ = std::thread::Builder::new().name("tone3000-remove".into()).spawn(move || {
            let note = pod_tone3000::api::provenance_path(&path);
            let r = crate::trash::to_bin(&path).map_err(|e| format!("Couldn't remove \"{name}\": {e}"));
            if r.is_ok() && note.exists() {
                let _ = crate::trash::to_bin(&note);
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir(dir); // only if that was the tone's last file
            }
            let _ = tx.send(r.map(|_| name));
            ctx.request_repaint();
        });
    }

    /// The list a tab shows.
    pub fn listing(&self, tab: Tab) -> Option<&Listing> {
        match tab {
            Tab::Search => self.search.as_ref(),
            Tab::Favorites => self.favorites.as_ref(),
            Tab::Downloads => self.downloads.as_ref(),
            Tab::Local => None,
        }
    }

    fn listing_mut(&mut self, tab: Tab) -> &mut Option<Listing> {
        match tab {
            Tab::Favorites => &mut self.favorites,
            Tab::Downloads => &mut self.downloads,
            _ => &mut self.search,
        }
    }

    /// The files of a tone on this computer, newest first.
    pub fn local_of(&self, tone_id: u64) -> Vec<&Local> {
        let mut v: Vec<&Local> = self.local.iter().filter(|l| l.credit.tone_id == tone_id).collect();
        v.sort_by_key(|l| std::cmp::Reverse(l.modified));
        v
    }

    /// A file on this computer, by its TONE3000 model.
    pub fn local_model(&self, model_id: u64) -> Option<&Local> {
        self.local.iter().find(|l| l.credit.model_id == model_id)
    }

    fn worker(&mut self) -> Option<&Sender<Job>> {
        let key = self.key.clone()?;
        if self.jobs.is_none() {
            let (jobs, rx) = channel();
            let (tx, events) = channel();
            let cancel = self.cancel.clone();
            let ctx = self.ctx.clone();
            let app = self.app.clone();
            let dirs = self.dirs.clone();
            let spawned = std::thread::Builder::new().name("tone3000".into()).spawn(move || run(app, dirs, key, rx, tx, cancel, ctx));
            if spawned.is_err() {
                self.error = Some("couldn't start TONE3000's worker".into());
                return None;
            }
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
                    if let Err(e) = write_atomic(&self.dirs.key_file(), k.as_bytes()) {
                        self.info = Some(format!("Key kept for this session only (couldn't save it: {e})."));
                    }
                    self.key = Some(k);
                    self.jobs = None; // a new worker with the new key
                    self.events = None;
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            },
            Request::SignIn => {
                self.picking = false;
                self.start("Waiting for the TONE3000 sign-in in your browser…", Job::SignIn)
            }
            Request::DownloadPack(items) => self.start("Downloading the pack…", Job::Pack(items)),
            Request::Pick(filter) => {
                self.picking = true;
                self.start("Opening TONE3000 in your browser…", Job::Pick(filter))
            }
            Request::Search(s) => {
                let page = s.page.max(1);
                self.start("Searching…", Job::Page { source: Source::Search(s), page, append: false });
            }
            Request::More(tab) => {
                if let Some(l) = self.listing(tab).filter(|l| l.has_more()) {
                    let job = Job::Page { source: l.source.clone(), page: l.page + 1, append: true };
                    self.start("Loading more…", job);
                }
            }
            Request::List(tab) => {
                if let Some(list) = tab.list() {
                    self.start("Loading your list…", Job::Page { source: Source::List(list), page: 1, append: false });
                }
            }
            Request::Open(id) => self.start("Opening the tone…", Job::Open(id)),
            Request::Download { model, into } => {
                if let Some((tone, _)) = &self.opened {
                    let tone = tone.clone();
                    let id = model.id;
                    let idle = self.busy.is_none();
                    self.start("Downloading…", Job::Download(Box::new((tone, *model)), into));
                    if idle && self.busy.is_some() {
                        self.downloading = Some(id);
                    }
                }
            }
            Request::TopMatch { search, into } => {
                let local = self.local.iter().map(|l| (l.credit.model_id, l.clone())).collect();
                self.start("Finding the best match…", Job::TopMatch(search, into, local));
            }
            Request::Cancel => self.cancel.store(true, Ordering::Relaxed),
            Request::Star(path) => self.toggle_star(&path),
            Request::Remove(path) => self.remove(&path),
            Request::SignOut => {
                self.dirs.store(&self.app).clear();
                self.signed_in = false;
                self.search = None;
                self.favorites = None;
                self.downloads = None;
                self.opened = None;
            }
        }
    }

    /// Pack answers since the last call.
    pub fn take_pack(&mut self) -> Vec<PackEvent> {
        std::mem::take(&mut self.pack)
    }

    /// Takes in what the worker and the file listing finished; returns the files to load now.
    pub fn poll(&mut self) -> Vec<Loaded> {
        if let Some((local, stars)) = self.scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.local = local;
            self.stars = stars;
            self.scanned = true;
            self.scan = None;
            self.rebuild_starred();
        }
        for r in self.removals.1.try_iter().collect::<Vec<_>>() {
            match r {
                Ok(name) => self.info = Some(format!("Removed \"{name}\" from this computer (it's in the bin).")),
                Err(e) => {
                    self.error = Some(e);
                    self.rescan(); // it may still be there
                }
            }
        }
        let mut loads = Vec::new();
        let Some(events) = &self.events else { return loads };
        for e in events.try_iter().collect::<Vec<_>>() {
            match e {
                Event::Waiting(url) => self.waiting = Some(url),
                Event::SignedIn => self.signed_in = true,
                Event::NothingPicked => self.info = Some("Signed in. No tone was picked there: search here, or browse again.".into()),
                Event::SignedOut => {
                    self.signed_in = false;
                    self.error = Some(Error::SignedOut.to_string());
                }
                Event::Listing(l, append) => {
                    let slot = self.listing_mut(l.tab());
                    match slot {
                        Some(old) if append && old.source == l.source => {
                            for t in l.tones {
                                if !old.tones.iter().any(|o| o.id == t.id) {
                                    old.tones.push(t);
                                }
                            }
                            old.page = l.page;
                            old.total = l.total;
                            old.total_pages = l.total_pages;
                        }
                        _ => *slot = Some(l),
                    }
                }
                Event::Opened(o) => self.opened = Some(*o),
                Event::Loaded(l) => {
                    // Shown at once, before the listing thread has looked again.
                    if !self.local.iter().any(|x| x.path == l.path) {
                        self.local.push(Local { path: l.path.clone(), kind: l.kind, credit: l.credit.clone(), modified: SystemTime::now(), unplayable: None });
                    }
                    loads.push(l);
                    self.rescan();
                }
                Event::Info(i) => self.info = Some(i),
                Event::Pack(p) => {
                    if matches!(p, PackEvent::Over(_)) {
                        self.rescan();
                    }
                    self.pack.push(p);
                }
                Event::Failed(Error::Canceled) => {}
                Event::Failed(e) => self.error = Some(e.to_string()),
                Event::Done => {
                    self.busy = None;
                    self.downloading = None;
                    self.waiting = None;
                }
            }
        }
        loads
    }
}

/// The worker: one job at a time, each followed by `Done`.
fn run(app: AppInfo, dirs: Dirs, key: String, jobs: Receiver<Job>, events: Sender<Event>, cancel: Arc<AtomicBool>, ctx: egui::Context) {
    let mut client = dirs.store(&app).load().map(|t| Client::with_app(app.clone(), key.clone(), t, dirs.store(&app)));
    let send = |e: Event| {
        let _ = events.send(e);
        ctx.request_repaint();
    };
    for job in jobs {
        let is_pack = matches!(job, Job::Pack(_));
        // A panic in a job must not leave the window "busy" for good: report it, then `Done`.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), Error> {
            if let Job::SignIn = job {
                let tokens = pod_tone3000::oauth::sign_in_for(&app, &key, &cancel, |url| send(Event::Waiting(url.to_string())))?;
                if let Err(e) = dirs.store(&app).save(&tokens) {
                    send(Event::Failed(Error::Other(format!("Signed in for this session only ({e}). You'll be asked to sign in again next time."))));
                }
                client = Some(Client::with_app(app.clone(), key.clone(), tokens, dirs.store(&app)));
                send(Event::SignedIn);
                return Ok(());
            }
            if let Job::Pick(filter) = job {
                let picked = pod_tone3000::oauth::select_tone_for(&app, &key, filter, &cancel, |url| send(Event::Waiting(url.to_string())))?;
                if let Err(e) = dirs.store(&app).save(&picked.tokens) {
                    // E.g. no desktop keyring: signed in for this session, and say why it won't last.
                    send(Event::Failed(Error::Other(format!("Signed in for this session only ({e}). You'll be asked to sign in again next time."))));
                }
                client = Some(Client::with_app(app.clone(), key.clone(), picked.tokens, dirs.store(&app)));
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
                Job::Pick(_) | Job::SignIn => unreachable!(),
                Job::Pack(items) => {
                    let staging = dirs.pack_staging();
                    let _ = std::fs::remove_dir_all(&staging);
                    // A failed file doesn't stop the rest; a lost sign-in does.
                    for (i, (tone_id, wanted)) in items.iter().enumerate() {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let one = (|| -> Result<PathBuf, Error> {
                            let tone = c.tone(*tone_id)?;
                            let models = c.models(*tone_id)?;
                            let m = crate::pick::named_a2(&models, wanted.as_deref())
                                .ok_or_else(|| Error::Other(format!("no matching A2 model in “{}”", tone.title)))?;
                            c.download(&tone, m, &staging)
                        })();
                        match one {
                            Err(Error::SignedOut) => return Err(Error::SignedOut),
                            r => send(Event::Pack(PackEvent::Item(i, r.map_err(|e| e.to_string())))),
                        }
                    }
                }
                Job::Page { source, page, append } => {
                    let p = match &source {
                        Source::Search(s) => c.search_with(&Search { page, ..s.clone() })?,
                        Source::List(list) => c.list(list, page)?,
                    };
                    send(Event::Listing(Listing { source, tones: p.data, page: p.page.max(page), total: p.total, total_pages: p.total_pages }, append));
                }
                Job::Open(id) => send(Event::Opened(Box::new((c.tone(id)?, c.models(id)?)))),
                Job::Download(d, into) => {
                    let (tone, model) = *d;
                    let path = c.download(&tone, &model, &dirs.downloads())?;
                    let kind = FileKind::of(&path).unwrap_or(FileKind::Nam);
                    let credit = pod_tone3000::api::provenance(&path).unwrap_or_else(|| credit_of(&tone, &model));
                    send(Event::Loaded(Loaded { path, kind, credit, into }));
                }
                Job::TopMatch(search, into, local) => {
                    let p = c.search_with(&Search { page: 1, ..search.clone() })?;
                    let tones = p.data.clone();
                    send(Event::Listing(Listing { source: Source::Search(search.clone()), tones: p.data, page: 1, total: p.total, total_pages: p.total_pages }, false));
                    // The first few results: the first with a file this app loads.
                    for tone in tones.iter().take(5) {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(Error::Canceled);
                        }
                        let models = c.models(tone.id)?;
                        let Some(best) = crate::pick::best(tone, &models, search.format, search.a2).cloned() else { continue };
                        send(Event::Opened(Box::new((tone.clone(), models))));
                        let loaded = match local.get(&best.id) {
                            Some(l) if l.path.is_file() => Loaded::from_local(l, into),
                            _ => {
                                let path = c.download(tone, &best, &dirs.downloads())?;
                                let kind = FileKind::of(&path).unwrap_or(FileKind::Nam);
                                let credit = pod_tone3000::api::provenance(&path).unwrap_or_else(|| credit_of(tone, &best));
                                Loaded { path, kind, credit, into }
                            }
                        };
                        send(Event::Loaded(loaded));
                        return Ok(());
                    }
                    send(Event::Info(if tones.is_empty() { "Nothing found.".into() } else { "None of the first results has a file this app loads: pick one below.".into() }));
                }
            }
            Ok(())
        }))
        .unwrap_or_else(|panic| {
            let what = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown error".into());
            Err(Error::Other(format!("TONE3000 stopped with an internal error: {what}")))
        });
        if is_pack {
            // Whatever happened, the app must not wait for good, and must know whether the list
            // ran to its end: a stopped or broken-off pack is not a whole one.
            let end = match &result {
                _ if cancel.load(Ordering::Relaxed) => PackEnd::Stopped,
                Ok(()) => PackEnd::Complete,
                Err(e) => PackEnd::Failed(e.to_string()),
            };
            send(Event::Pack(PackEvent::Over(end)));
        }
        if let Err(e) = result {
            if e == Error::SignedOut {
                dirs.store(&app).clear();
                client = None;
                send(Event::SignedOut);
            } else {
                send(Event::Failed(e));
            }
        }
        send(Event::Done);
    }
}

fn credit_of(tone: &Tone, model: &Model) -> Provenance {
    Provenance { tone_id: tone.id, model_id: model.id, title: tone.title.clone(), creator: tone.creator().to_string(), license: tone.license.clone(), url: tone.page() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dirs(name: &str) -> Dirs {
        let data = std::env::temp_dir().join(format!("openrig-t3k-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        Dirs { data }
    }

    #[test]
    fn the_files_on_this_computer_are_listed_by_title_with_their_kind() {
        let dirs = temp_dirs("scan");
        let tone = dirs.downloads().join("7-Plexi");
        std::fs::create_dir_all(&tone).unwrap();
        for (file, title, model) in [("b.nam", "Plexi", 2u64), ("a.wav", "Amp cab", 3), ("stray.nam", "", 0)] {
            std::fs::write(tone.join(file), b"x").unwrap();
            if model != 0 {
                let note = Provenance { tone_id: 7, model_id: model, title: title.into(), creator: "c".into(), license: None, url: "u".into() };
                std::fs::write(pod_tone3000::api::provenance_path(&tone.join(file)), serde_json::to_vec(&note).unwrap()).unwrap();
            }
        }
        let local = scan(&dirs.downloads(), None);
        let got: Vec<(&str, FileKind)> = local.iter().map(|l| (l.credit.title.as_str(), l.kind)).collect();
        // A file without a credit note isn't one of ours.
        assert_eq!(got, [("Amp cab", FileKind::Ir), ("Plexi", FileKind::Nam)]);
        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    #[test]
    fn more_results_are_added_under_the_ones_shown() {
        let dirs = temp_dirs("more");
        let mut b = Browser::new(egui::Context::default(), AppInfo::new("OpenRig", "OpenRig/test", "test"), dirs.clone(), None);
        let tone = |id| Tone { id, ..Tone::default() };
        let s = Source::Search(Search { query: "plexi".into(), ..Search::default() });
        let (tx, rx) = channel();
        b.events = Some(rx);
        tx.send(Event::Listing(Listing { source: s.clone(), tones: vec![tone(1), tone(2)], page: 1, total: 4, total_pages: 2 }, false)).unwrap();
        b.poll();
        assert!(b.search.as_ref().unwrap().has_more());
        // Page 2 repeats one tone (the catalog moved meanwhile): shown once.
        tx.send(Event::Listing(Listing { source: s, tones: vec![tone(2), tone(3), tone(4)], page: 2, total: 4, total_pages: 2 }, true)).unwrap();
        b.poll();
        let l = b.search.as_ref().unwrap();
        assert_eq!(l.tones.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(!l.has_more());
        // Favorites keep their own list.
        tx.send(Event::Listing(Listing { source: Source::List("favorited"), tones: vec![tone(9)], page: 1, total: 1, total_pages: 1 }, false)).unwrap();
        b.poll();
        assert_eq!(b.favorites.as_ref().unwrap().tones.len(), 1);
        assert_eq!(b.search.as_ref().unwrap().tones.len(), 4);
        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    #[test]
    fn a_finished_download_loads_where_load_was_clicked_and_shows_at_once() {
        let dirs = temp_dirs("loaded");
        let mut b = Browser::new(egui::Context::default(), AppInfo::new("OpenRig", "OpenRig/test", "test"), dirs.clone(), None);
        let (tx, rx) = channel();
        b.events = Some(rx);
        let credit = Provenance { tone_id: 5, model_id: 50, title: "Twin".into(), creator: "c".into(), license: None, url: "u".into() };
        let into = Placement { slot: 3, unit: 1 };
        tx.send(Event::Loaded(Loaded { path: dirs.downloads().join("5-Twin/twin.nam"), kind: FileKind::Nam, credit, into })).unwrap();
        tx.send(Event::Done).unwrap();
        let loads = b.poll();
        assert_eq!(loads.len(), 1);
        assert_eq!(loads[0].into, into);
        assert!(b.local_model(50).is_some(), "listed before the rescan");
        assert!(b.busy.is_none());
        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    /// Stars are kept by the file's place under the downloads folder, survive a new listing, and
    /// only files the device plays are offered to the model menus; Remove takes the file (and its
    /// note) off this computer and its star with it.
    #[test]
    fn stars_are_kept_and_remove_takes_the_file_away() {
        let dirs = temp_dirs("stars");
        let tone = dirs.downloads().join("7-Plexi");
        std::fs::create_dir_all(&tone).unwrap();
        for (file, model) in [("a.nam", 1u64), ("old.nam", 2)] {
            std::fs::write(tone.join(file), b"x").unwrap();
            let note = Provenance { tone_id: 7, model_id: model, title: file.into(), creator: "c".into(), license: None, url: "u".into() };
            std::fs::write(pod_tone3000::api::provenance_path(&tone.join(file)), serde_json::to_vec(&note).unwrap()).unwrap();
        }
        fn only_a(p: &Path, _: FileKind) -> Option<String> {
            (p.file_name()? != "a.nam").then(|| "Not an A2 capture".into())
        }
        let ctx = egui::Context::default();
        let mut b = Browser::new(ctx.clone(), AppInfo::new("OpenRig", "OpenRig/test", "test"), dirs.clone(), Some(only_a));
        let wait = |b: &mut Browser| {
            for _ in 0..200 {
                b.poll();
                if b.scan.is_none() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait(&mut b);
        assert_eq!(b.local.iter().filter(|l| l.unplayable.is_some()).count(), 1, "the check runs on the listing");
        let a = tone.join("a.nam");
        let old = tone.join("old.nam");
        b.request(Request::Star(a.clone()));
        b.request(Request::Star(old.clone()));
        assert!(b.is_starred(&a) && b.is_starred(&old));
        b.publish(&ctx);
        let menu = starred(&ctx);
        assert_eq!(menu.iter().map(|l| l.path.clone()).collect::<Vec<_>>(), std::slice::from_ref(&a), "only what the device plays");
        // Kept on disk: a new browser (the next start) has them.
        for _ in 0..100 {
            if std::fs::read_to_string(dirs.stars_file()).is_ok_and(|s| s.contains("old.nam")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut again = Browser::new(egui::Context::default(), AppInfo::new("OpenRig", "OpenRig/test", "test"), dirs.clone(), Some(only_a));
        wait(&mut again);
        assert!(again.is_starred(&a), "stars survive a restart");
        // Remove: off the list at once, its star gone; the file and its note leave the folder.
        b.request(Request::Remove(old.clone()));
        assert!(b.local.iter().all(|l| l.path != old));
        assert!(!b.is_starred(&old));
        for _ in 0..300 {
            b.poll();
            if b.info.is_some() || b.error.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(b.error, None);
        assert!(!old.exists() && !pod_tone3000::api::provenance_path(&old).exists(), "file and note removed");
        assert!(a.exists(), "the other file stays");
        let _ = std::fs::remove_dir_all(&dirs.data);
    }

    #[test]
    fn the_sign_in_link_is_recognised() {
        assert!(is_return_link("fun.askit.openrig.tonexone://tone3000/"));
        assert!(!is_return_link("fun.askit.openrig.tonexone://other"));
    }
}
