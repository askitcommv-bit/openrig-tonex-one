//! The Android updater: the desktop flow (GitHub's latest release, checked at start), with this
//! app's APK (`apk.rs`) in place of the desktop package and Android's `PackageInstaller` in place
//! of the swap-and-relaunch.
//!
//! 1. **Check** at start, and again when the app comes back to the foreground if the last check
//!    is more than 24 h old. The installed build is the app's version plus the build number of its
//!    versionCode; a release counts when its APK for this app is a higher build.
//! 2. **Download** (after the app's `before_app_update`) into `<cache>/updates/`, with progress and
//!    cancel (`platform::http::download_to_file`, on this updater's worker thread). If Android
//!    doesn't allow the app to install packages yet, the window explains it meanwhile and opens the
//!    exact settings screen.
//! 3. **Verify**: the release's `<apk>.sha256` must exist and match (no checksum, no install), and
//!    Android reads the APK first: this app's package, a higher versionCode, the same signing key
//!    (else a plain "signed with a different key" message before Android's own dialog).
//! 4. **Install** through a `PackageInstaller` session; silent on Android 12+ once the app is its
//!    own installer of record (`USER_ACTION_NOT_REQUIRED`), else Android's confirm dialog. Its
//!    answer comes back through the activity. On success Android replaces the app and its process
//!    ends; the next start says "Updated to …" and clears the cache.
//!
//! The verified APK is kept with a record (`verified.json`) until it's installed, so an install
//! goes on after a restart: Android 11 restarts the app when "Install unknown apps" is granted, and
//! the next start offers "Ready to install".

use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::apk::{self, status, AndroidVersion, CachedApk, Decision, Names};
use super::{fetch_latest_body, local_time_hhmm, parse_sha256_text, GhRelease, ReleaseInfo, UpdateStatus, UpdaterConfig};
use crate::android::installer::{self, InstallEvent, Permission, Signer};
use crate::platform::http::{download_to_file, DownloadProgress, HttpRequest, CANCELLED};

/// Check again on return to the foreground after this long.
const RECHECK_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const RECORD: &str = "verified.json";
/// Present while an install waits for "Install unknown apps": the next start (Android 11 restarts
/// the app when it's granted) opens the window on "Ready to install".
const AWAITING: &str = "awaiting-permission";

// `Inner::permission`: 0 until first read, then one of these.
const PERMISSION_GRANTED: u8 = 1;
const PERMISSION_NOT_GRANTED: u8 = 2;
const PERMISSION_NOT_DECLARED: u8 = 3;

/// State shared by the updater and its worker threads.
#[derive(Default)]
struct Inner {
    cancel: AtomicBool,
    permission: AtomicU8,
    /// Install as soon as "Install unknown apps" is granted (the user asked for the update).
    install_when_allowed: AtomicBool,
    /// The start-up look at the cache ran.
    started: AtomicBool,
    /// Open the window at the next frame (a failure, or an install waiting after a restart).
    open: AtomicBool,
    notice: Mutex<Option<String>>,
    backup_hint: Mutex<Option<String>>,
    /// The installed versionCode and package name, read once.
    installed: OnceLock<(Option<i64>, String)>,
    /// When the last check started.
    last_check: Mutex<Option<Instant>>,
}

/// The Android half of [`super::Updater`].
#[derive(Default)]
pub(super) struct Runner {
    inner: Arc<Inner>,
}

/// What a frame brings for the shell.
pub(super) struct FrameOut {
    pub notice: Option<String>,
    pub open: bool,
}

impl Runner {
    pub(super) fn start_check(&mut self, job: Job, silent: bool) {
        if job.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.inner.last_check.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        if !silent {
            job.set(UpdateStatus::Checking);
        }
        let job = job.with(&self.inner);
        spawn("openrig-update-check", move || {
            job.check(silent);
            job.release();
        });
    }

    /// Downloads (or takes from the cache), verifies and installs `info`. The caller took `busy`.
    pub(super) fn install(&mut self, job: Job, info: ReleaseInfo) {
        self.inner.cancel.store(false, Ordering::SeqCst);
        self.inner.install_when_allowed.store(true, Ordering::SeqCst);
        let job = job.with(&self.inner);
        spawn("openrig-update-install", move || {
            job.run_install(info);
            job.release();
        });
    }

    /// Stops the download, or the wait for "Install unknown apps" (the downloaded APK is then
    /// dropped, off the UI thread: "Download & Install" starts over).
    pub(super) fn cancel(&mut self, shared: &Arc<Mutex<UpdateStatus>>) {
        self.inner.cancel.store(true, Ordering::SeqCst);
        self.inner.install_when_allowed.store(false, Ordering::SeqCst);
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let UpdateStatus::ReadyToInstall { info, .. } = &*st {
            *st = UpdateStatus::Available(info.clone());
            spawn("openrig-update-clear", clear_cache);
        }
    }

    pub(super) fn open_settings(&self) {
        installer::open_settings();
    }

    pub(super) fn needs_permission(&self) -> bool {
        matches!(self.inner.permission.load(Ordering::Relaxed), PERMISSION_NOT_GRANTED | PERMISSION_NOT_DECLARED)
    }

    pub(super) fn set_backup_hint(&mut self, hint: Option<String>) {
        *self.inner.backup_hint.lock().unwrap_or_else(|e| e.into_inner()) = hint;
    }

    /// The installer's answers and the return to the foreground. Cheap when nothing happened (two
    /// atomics and a lock); `make_job` only runs when there is work.
    pub(super) fn frame(&mut self, make_job: impl FnOnce() -> Job) -> FrameOut {
        let event = installer::take_event();
        let resumed = installer::take_resumed();
        if event.is_some() || resumed {
            let job = make_job();
            if let Some(event) = event {
                job.clone().with(&self.inner).apply(event);
            }
            if resumed {
                self.on_resumed(job);
            }
        }
        FrameOut {
            notice: self.inner.notice.lock().unwrap_or_else(|e| e.into_inner()).take(),
            open: self.inner.open.swap(false, Ordering::AcqRel),
        }
    }

    /// Back in the foreground: re-read "Install unknown apps" (and install if that's what we were
    /// waiting for), and check for an update if the last check is old.
    fn on_resumed(&mut self, job: Job) {
        let status = job.status();
        let stale = self
            .inner
            .last_check
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() >= RECHECK_AFTER);
        if stale && quiet(&status) {
            self.start_check(job, true);
            return;
        }
        if let UpdateStatus::ReadyToInstall { info, .. } = status {
            let job = job.with(&self.inner);
            spawn("openrig-update-resume", move || {
                // Installs by itself only when the user asked for it and then went to grant the
                // permission (not after they cancelled Android's dialog, nor at a fresh start).
                if job.refresh_permission() == Permission::Granted
                    && job.inner().install_when_allowed.load(Ordering::SeqCst)
                    && !job.busy.swap(true, Ordering::SeqCst)
                {
                    job.run_install(info);
                    job.release();
                }
            });
        } else if matches!(status, UpdateStatus::Downloading { .. }) {
            let job = job.with(&self.inner);
            spawn("openrig-update-permission", move || {
                job.refresh_permission();
            });
        }
    }
}

/// States a background check may replace (nothing in progress, nothing waiting).
fn quiet(status: &UpdateStatus) -> bool {
    matches!(
        status,
        UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::UpToDate { .. } | UpdateStatus::Error(_) | UpdateStatus::Available(_)
    )
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log::error!("{name}: {e}");
    }
}

/// Why an install stopped.
enum Stop {
    Cancelled,
    Failed { title: String, detail: String },
}

fn failed(title: impl Into<String>, detail: impl Into<String>) -> Stop {
    Stop::Failed { title: title.into(), detail: detail.into() }
}

/// What a worker thread needs: the updater's shared status and the app's identity.
#[derive(Clone)]
pub(super) struct Job {
    config: UpdaterConfig,
    shared: Arc<Mutex<UpdateStatus>>,
    busy: Arc<AtomicBool>,
    ctx: egui::Context,
    inner: Option<Arc<Inner>>,
}

impl Job {
    pub(super) fn new(config: UpdaterConfig, shared: Arc<Mutex<UpdateStatus>>, busy: Arc<AtomicBool>, ctx: egui::Context) -> Self {
        Self { config, shared, busy, ctx, inner: None }
    }

    fn with(mut self, inner: &Arc<Inner>) -> Self {
        self.inner = Some(Arc::clone(inner));
        self
    }

    fn inner(&self) -> &Inner {
        self.inner.as_deref().expect("Job::with before use")
    }

    fn status(&self) -> UpdateStatus {
        self.shared.lock().map(|s| s.clone()).unwrap_or(UpdateStatus::Idle)
    }

    fn set(&self, status: UpdateStatus) {
        *self.shared.lock().unwrap_or_else(|e| e.into_inner()) = status;
        self.ctx.request_repaint();
    }

    /// Sets `status` unless something started meanwhile (a download, an install, a waiting APK).
    fn set_if_quiet(&self, status: UpdateStatus) {
        let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if quiet(&st) {
            *st = status;
        }
        drop(st);
        self.ctx.request_repaint();
    }

    fn release(&self) {
        self.busy.store(false, Ordering::SeqCst);
        self.ctx.request_repaint();
    }

    fn open_window(&self) {
        self.inner().open.store(true, Ordering::Release);
        self.ctx.request_repaint();
    }

    /// The installed versionCode (if Android said) and package name. Asks Java once.
    fn installed_raw(&self) -> &(Option<i64>, String) {
        self.inner().installed.get_or_init(|| match installer::installed() {
            Ok((code, package)) => (Some(code), package),
            Err(e) => {
                log::warn!("updater: installed version: {e}");
                (None, String::new())
            }
        })
    }

    fn installed(&self) -> AndroidVersion {
        apk::installed(&self.config.current_version_str, self.installed_raw().0)
    }

    fn names(&self) -> Names {
        Names {
            product: self.config.product_name.clone(),
            package: self.installed_raw().1.clone(),
            backup_hint: self.inner().backup_hint.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    fn refresh_permission(&self) -> Permission {
        let p = installer::permission().unwrap_or_else(|e| {
            log::warn!("updater: install permission: {e}");
            Permission::NotGranted
        });
        let code = match p {
            Permission::Granted => PERMISSION_GRANTED,
            Permission::NotGranted => PERMISSION_NOT_GRANTED,
            Permission::NotDeclared => PERMISSION_NOT_DECLARED,
        };
        if self.inner().permission.swap(code, Ordering::SeqCst) != code {
            self.ctx.request_repaint();
        }
        p
    }

    // --- check ------------------------------------------------------------------------------

    fn check(&self, silent: bool) {
        let installed = self.installed();
        let (cached, awaiting) =
            if self.inner().started.swap(true, Ordering::SeqCst) { (None, false) } else { self.startup(installed) };
        let slug = self.config.repo_slug();
        let checked_at = local_time_hhmm();
        let outcome = fetch_latest_body(&slug, &self.config.user_agent).and_then(|body| {
            let Some(body) = body else { return Ok(None) };
            let rel: GhRelease =
                serde_json::from_slice(&body).map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;
            apk::decide(rel, &slug, &self.config.exe_prefix, installed).map(Some)
        });
        let next = match outcome {
            Ok(Some(Decision::Available(info))) => match cached {
                Some(c) if c.asset_name == info.asset_name => UpdateStatus::ReadyToInstall { info, note: None },
                stale => {
                    if stale.is_some() {
                        clear_cache();
                    }
                    UpdateStatus::Available(info)
                }
            },
            Ok(decision) => {
                if cached.is_some() {
                    clear_cache();
                }
                let note = match decision {
                    None => Some("No GitHub releases published yet.".to_string()),
                    Some(Decision::UpToDate { note }) => note,
                    Some(Decision::Available(_)) => None,
                };
                UpdateStatus::UpToDate { checked_at, note }
            }
            // Offline at start with a verified APK waiting: offer it anyway.
            Err(_) if cached.is_some() => {
                UpdateStatus::ReadyToInstall { info: cached.expect("checked").info(), note: None }
            }
            Err(_) if silent => UpdateStatus::Idle,
            Err(e) => UpdateStatus::Error(e),
        };
        let waiting = matches!(next, UpdateStatus::ReadyToInstall { .. });
        self.set_if_quiet(next);
        if waiting && awaiting {
            // Back after granting the permission (Android 11 restarted the app): one tap to go on.
            self.inner().install_when_allowed.store(true, Ordering::SeqCst);
            self.open_window();
        }
    }

    /// Start-up: if the update we installed went in, say so and clear the cache; if a verified
    /// APK is still waiting, return it, and whether it was waiting for "Install unknown apps".
    fn startup(&self, installed: AndroidVersion) -> (Option<CachedApk>, bool) {
        let Some(dir) = updates_dir() else { return (None, false) };
        match read_record(&dir) {
            Some(r) if r.version_code <= installed.version_code() => {
                *self.inner().notice.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("Updated to {}", r.label()));
                clear_cache();
                (None, false)
            }
            Some(r) if apk_file(&dir, &r.asset_name).is_file() => {
                let awaiting = dir.join(AWAITING).exists();
                (Some(r), awaiting)
            }
            _ => {
                // Partial downloads and leftovers.
                clear_cache();
                (None, false)
            }
        }
    }

    // --- install ----------------------------------------------------------------------------

    fn run_install(&self, info: ReleaseInfo) {
        match self.install_steps(&info) {
            Ok(()) => {}
            Err(Stop::Cancelled) => {
                self.inner().install_when_allowed.store(false, Ordering::SeqCst);
                clear_cache();
                self.set(UpdateStatus::Available(info));
            }
            Err(Stop::Failed { title, detail }) => {
                log::warn!("updater: {title}: {detail}");
                self.inner().install_when_allowed.store(false, Ordering::SeqCst);
                self.set(UpdateStatus::InstallFailed { info: Some(info), title, detail });
                self.open_window();
            }
        }
    }

    fn install_steps(&self, info: &ReleaseInfo) -> Result<(), Stop> {
        if info.sha256_url.is_none() {
            return Err(failed(
                "Can't verify this update",
                format!(
                    "Release {} has no SHA-256 checksum file ({}.sha256), so OpenRig won't install it: it only installs updates it can verify. Nothing was changed. You can download the APK from GitHub yourself.",
                    info.tag, info.asset_name
                ),
            ));
        }
        let dir = updates_dir().ok_or_else(|| failed("The update wasn't installed", "The app has no cache folder."))?;
        let apk_path = apk_file(&dir, &info.asset_name);
        let permission = self.refresh_permission();
        if permission == Permission::NotDeclared {
            return Err(failed(
                "This build can't install updates",
                "Its manifest lacks the REQUEST_INSTALL_PACKAGES permission, so Android won't let it install anything. Download the APK from GitHub instead.",
            ));
        }

        let record = read_record(&dir).filter(|r| r.asset_name == info.asset_name && apk_path.is_file());
        let expected = match &record {
            Some(r) => r.sha256.clone(),
            None => {
                let _ = std::fs::remove_file(dir.join(RECORD));
                self.download(info, &apk_path)?;
                self.phase(info, "Verifying SHA-256 checksum…");
                self.expected_sha256(info)?
            }
        };
        if record.is_some() {
            self.phase(info, "Checking the downloaded update…");
        }
        let apk = installer::inspect(&apk_path).map_err(|e| failed("Couldn't read the downloaded update", e))?;
        let reject = |stop: Stop| {
            clear_cache();
            Err(stop)
        };
        if !apk.sha256.eq_ignore_ascii_case(&expected) {
            return reject(failed(
                "The download is damaged",
                format!(
                    "Its SHA-256 doesn't match the release's checksum (expected {}…, got {}…). Nothing was installed; try again.",
                    expected.get(..12).unwrap_or(&expected),
                    apk.sha256.get(..12).unwrap_or(&apk.sha256)
                ),
            ));
        }
        if !apk.same_package {
            return reject(failed(
                "This update is for another app",
                format!("{} is the APK of {}, not of this app. Nothing was installed.", info.asset_name, apk.package),
            ));
        }
        let installed = self.installed();
        if apk.version_code <= installed.version_code() {
            return reject(failed(
                "This update isn't newer",
                format!(
                    "The APK is build {} and the installed app is {}. Nothing was installed.",
                    AndroidVersion::from_version_code(apk.version_code).map_or_else(|| apk.version_code.to_string(), |v| v.label()),
                    installed.label()
                ),
            ));
        }
        if apk.signer == Signer::Different {
            let (title, detail) = apk::signature_mismatch(&self.names());
            return reject(failed(title, detail));
        }
        if record.is_none() {
            let json = serde_json::to_vec_pretty(&CachedApk::new(info, apk.sha256.to_ascii_lowercase(), apk.version_code)).unwrap_or_default();
            if let Err(e) = crate::store::write_atomic(&dir.join(RECORD), &json) {
                log::warn!("updater: {RECORD}: {e}");
            }
        }

        // Cancel tapped while it was being verified: keep the verified APK for later, install nothing.
        if self.inner().cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        if self.refresh_permission() != Permission::Granted {
            // The window explains it; the install starts when the user comes back with it granted.
            let _ = std::fs::write(dir.join(AWAITING), b"");
            self.set(UpdateStatus::ReadyToInstall { info: info.clone(), note: None });
            return Ok(());
        }
        let _ = std::fs::remove_file(dir.join(AWAITING));
        self.set(UpdateStatus::Installing { info: info.clone(), phase: "Installing… Android may ask you to confirm.".into() });
        installer::install(&apk_path).map_err(|e| failed("The update wasn't installed", format!("Android's installer couldn't start: {e}")))
    }

    fn phase(&self, info: &ReleaseInfo, phase: &str) {
        let (done, total) = match self.status() {
            UpdateStatus::Downloading { downloaded, total, .. } => (downloaded, total),
            _ => (info.asset_size, info.asset_size),
        };
        self.set(UpdateStatus::Downloading { info: info.clone(), downloaded: done, total, phase: phase.into() });
    }

    fn download(&self, info: &ReleaseInfo, dest: &Path) -> Result<(), Stop> {
        let phase = "Downloading update…";
        self.set(UpdateStatus::Downloading { info: info.clone(), downloaded: 0, total: info.asset_size, phase: phase.into() });
        let req = HttpRequest::new(&info.asset_url)
            .user_agent(&self.config.user_agent)
            .timeouts(Duration::from_secs(15), Duration::from_secs(30));
        let r = download_to_file(&req, dest, &self.inner().cancel, &mut |p: DownloadProgress| {
            let total = p.total.unwrap_or(info.asset_size).max(p.received);
            self.set(UpdateStatus::Downloading { info: info.clone(), downloaded: p.received, total, phase: phase.into() });
        });
        match r {
            Ok(_) => Ok(()),
            Err(_) if self.inner().cancel.load(Ordering::SeqCst) => {
                let _ = std::fs::remove_file(dest);
                Err(Stop::Cancelled)
            }
            Err(e) if e == CANCELLED => Err(Stop::Cancelled),
            Err(e) => Err(failed("Download failed", format!("{e}. Nothing was installed; check the connection and try again."))),
        }
    }

    fn expected_sha256(&self, info: &ReleaseInfo) -> Result<String, Stop> {
        let url = info.sha256_url.as_deref().unwrap_or_default();
        let fail = |e: String| failed("Can't verify this update", format!("{e}. Nothing was installed."));
        let (code, body) = super::http::get_bytes(url, &self.config.user_agent, None)
            .map_err(|e| fail(format!("The SHA-256 checksum didn't download ({e})")))?;
        if !(200..300).contains(&code) {
            return Err(fail(format!("The SHA-256 checksum download returned HTTP {code}")));
        }
        parse_sha256_text(&String::from_utf8_lossy(&body), &info.asset_name)
            .ok_or_else(|| fail("The release's checksum file holds no SHA-256".into()))
    }

    // --- installer answers --------------------------------------------------------------------

    /// An answer from Android's installer (UI thread; no Java).
    fn apply(&self, event: InstallEvent) {
        let info = match self.status() {
            UpdateStatus::Installing { info, .. } => Some(info),
            _ => None,
        };
        match event.status {
            status::PENDING_USER_ACTION => {
                if let Some(info) = info {
                    self.set(UpdateStatus::Installing { info, phase: "Confirm the update in Android's dialog.".into() });
                }
            }
            status::SUCCESS => {
                // Android ends this process as it replaces the app; the next start says so.
                if let Some(info) = info {
                    self.set(UpdateStatus::Installing { info, phase: "Installed. Android is restarting the app…".into() });
                }
            }
            status::ABORTED => {
                if let Some(info) = info {
                    self.inner().install_when_allowed.store(false, Ordering::SeqCst);
                    self.set(UpdateStatus::ReadyToInstall {
                        info,
                        note: Some("Installation cancelled. Tap Install to try again.".into()),
                    });
                    self.open_window();
                }
            }
            code => {
                let (title, detail) = apk::install_failure(code, event.message.as_deref(), &self.names_cached());
                self.inner().install_when_allowed.store(false, Ordering::SeqCst);
                self.set(UpdateStatus::InstallFailed { info, title, detail });
                self.open_window();
            }
        }
    }

    /// [`Self::names`] without asking Java (UI thread): the package name only if already read.
    fn names_cached(&self) -> Names {
        Names {
            product: self.config.product_name.clone(),
            package: self.inner().installed.get().map(|(_, p)| p.clone()).unwrap_or_default(),
            backup_hint: self.inner().backup_hint.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

fn updates_dir() -> Option<PathBuf> {
    crate::android::dirs::cache().map(|c| c.join("updates"))
}

/// Where the APK named `name` is kept: its name, with anything but letters, digits, `.`, `-` and
/// `_` replaced (it comes from the release).
fn apk_file(dir: &Path, name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    dir.join(safe.trim_start_matches('.'))
}

fn read_record(dir: &Path) -> Option<CachedApk> {
    let text = std::fs::read(dir.join(RECORD)).ok()?;
    serde_json::from_slice(&text).ok()
}

fn clear_cache() {
    if let Some(dir) = updates_dir() {
        if dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                log::warn!("updater: clearing {}: {e}", dir.display());
            }
        }
    }
}
