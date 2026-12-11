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
    Failed(Error),
    Done,
}

/// A file from TONE3000 on this computer.
pub struct Local {
    pub path: PathBuf,
    pub kind: ChainKind,
    pub credit: Provenance,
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
            Request::Cancel => self.cancel.store(true, Ordering::Relaxed),
            Request::SignOut => {
                store(&self.app).clear();
                self.signed_in = false;
                self.results = None;
                self.opened = None;
            }
            Request::SetFilter(f) => self.filter = f,
        }
    }

    /// Takes in what the worker finished; returns downloaded files to add to the chain.
    pub fn poll(&mut self) -> Vec<(ChainKind, String)> {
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
                    added.push((kind, path.to_string_lossy().into_owned()));
                    self.rescan();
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
