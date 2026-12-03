//! Hardware-agnostic native GitHub Releases auto-updater for any OpenRig desktop app.
//!
//! Zero extra HTTP/TLS crate dependencies: speaks HTTPS directly via Windows WinHTTP
//! (honoring system proxies, TLS store, and HTTPS-to-HTTPS 302 redirects), verifies downloaded
//! executables (`MZ` header, size floor, and optional `.sha256` digest via `openrig_core::store`),
//! and performs a clean self-swap + relaunch on exit.

use eframe::egui;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::meta::AppMeta;
use crate::store;

#[cfg_attr(not(windows), allow(dead_code))]
const MIN_EXE_BYTES: usize = 512 * 1024;
#[cfg(windows)]
const DOWNLOAD_CHUNK_BYTES: usize = 32 * 1024;

/// Configuration binding an [`Updater`] instance to a specific OpenRig product.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub product_name: String,
    pub current_version_str: String,
    pub default_repo_slug: String,
    pub exe_prefix: String,
    pub user_agent: String,
}

impl UpdaterConfig {
    pub fn from_meta(meta: &AppMeta) -> Self {
        Self {
            product_name: meta.product_name.clone(),
            current_version_str: meta.version.clone(),
            default_repo_slug: meta.github_repo.clone(),
            exe_prefix: meta.exe_prefix.clone(),
            user_agent: meta.user_agent.clone(),
        }
    }

    pub fn repo_slug(&self) -> String {
        std::env::var("OPENRIG_UPDATE_REPO")
            .ok()
            .map(|s| s.trim().trim_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_repo_slug.clone())
    }

    pub fn releases_page_url(&self) -> String {
        format!("https://github.com/{}/releases", self.repo_slug())
    }

    pub fn current_version(&self) -> (u32, u32, u32) {
        parse_semver(&self.current_version_str).unwrap_or((0, 0, 0))
    }

    pub fn current_version_tag(&self) -> String {
        if self.current_version_str.starts_with('v') || self.current_version_str.starts_with('V') {
            self.current_version_str.clone()
        } else {
            format!("v{}", self.current_version_str)
        }
    }
}

/// Parses a semver string like `"v1.2.3"`, `"V1.2.3-rc1"`, or `"1.2.0+build42"` into `(major, minor, patch)`.
pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let trimmed = s.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = stripped.split(['-', '+']).next().unwrap_or("").trim();
    let mut parts = core.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    let patch: u32 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: (u32, u32, u32),
    pub notes: String,
    pub html_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
        note: Option<String>,
    },
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: u64,
        phase: String,
    },
    ReadyToRestart {
        version: String,
    },
    Error(String),
}

pub struct Updater {
    pub open: bool,
    config: UpdaterConfig,
    shared: Arc<Mutex<UpdateStatus>>,
    want_exit: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
}

impl Updater {
    pub fn new(config: UpdaterConfig) -> Self {
        Self {
            open: false,
            config,
            shared: Arc::new(Mutex::new(UpdateStatus::Idle)),
            want_exit: Arc::new(AtomicBool::new(false)),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn from_meta(meta: &AppMeta) -> Self {
        Self::new(UpdaterConfig::from_meta(meta))
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.config
    }

    pub fn status(&self) -> UpdateStatus {
        self.shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    pub fn take_want_exit(&self) -> bool {
        self.want_exit.swap(false, Ordering::SeqCst)
    }

    pub fn set_demo_status(&mut self, open: bool, status: UpdateStatus) {
        self.open = open;
        if let Ok(mut st) = self.shared.lock() {
            *st = status;
        }
    }

    /// Checks GitHub `/releases/latest` on a background thread.
    /// When `silent == true` (startup check), network errors remain `Idle` silently.
    pub fn start_check(&mut self, ctx: egui::Context, silent: bool) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        if !silent {
            if let Ok(mut st) = self.shared.lock() {
                *st = UpdateStatus::Checking;
            }
            ctx.request_repaint();
        }

        let shared = Arc::clone(&self.shared);
        let busy = Arc::clone(&self.busy);
        let slug = self.config.repo_slug();
        let ua = self.config.user_agent.clone();
        let cur_ver = self.config.current_version();

        std::thread::spawn(move || {
            let outcome = fetch_latest_release(&slug, &ua);
            let checked_at = local_time_hhmm();
            let next_status = match outcome {
                Ok(LatestRelease::NonePublished) => UpdateStatus::UpToDate {
                    checked_at,
                    note: Some("No GitHub releases published yet.".into()),
                },
                Ok(LatestRelease::Found(info)) => {
                    if info.version > cur_ver {
                        UpdateStatus::Available(info)
                    } else {
                        UpdateStatus::UpToDate {
                            checked_at,
                            note: None,
                        }
                    }
                }
                Err(err) => {
                    if silent {
                        UpdateStatus::Idle
                    } else {
                        UpdateStatus::Error(err)
                    }
                }
            };

            if let Ok(mut st) = shared.lock() {
                *st = next_status;
            }
            busy.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }

    /// Downloads the available release `.exe`, verifies its PE header, size, and optional
    /// SHA-256 digest, stages the swap script, and requests clean app exit for relaunch.
    pub fn start_download_and_install(&mut self, ctx: egui::Context) {
        #[cfg(not(windows))]
        {
            if let Ok(mut st) = self.shared.lock() {
                *st = UpdateStatus::Error(
                    "Automatic .exe self-update is only available on Windows; download or rebuild from GitHub on macOS/Linux.".into(),
                );
            }
            ctx.request_repaint();
            return;
        }
        #[cfg(windows)]
        {
        let info = match self.status() {
            UpdateStatus::Available(info) => info,
            _ => return,
        };
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }

        if let Ok(mut st) = self.shared.lock() {
            *st = UpdateStatus::Downloading {
                info: info.clone(),
                downloaded: 0,
                total: info.asset_size,
                phase: "Downloading update…".into(),
            };
        }
        ctx.request_repaint();

        let shared = Arc::clone(&self.shared);
        let want_exit = Arc::clone(&self.want_exit);
        let busy = Arc::clone(&self.busy);
        let ua = self.config.user_agent.clone();
        let exe_prefix = self.config.exe_prefix.clone();

        std::thread::spawn(move || {
            let res = run_download_and_install(&info, &ua, &exe_prefix, &shared, &ctx);
            match res {
                Ok(()) => {
                    if let Ok(mut st) = shared.lock() {
                        *st = UpdateStatus::ReadyToRestart {
                            version: info.tag.clone(),
                        };
                    }
                    want_exit.store(true, Ordering::SeqCst);
                    ctx.request_repaint();
                }
                Err(msg) => {
                    if let Ok(mut st) = shared.lock() {
                        *st = UpdateStatus::Error(msg);
                    }
                    busy.store(false, Ordering::SeqCst);
                    ctx.request_repaint();
                }
            }
        });
        }
    }
}

enum LatestRelease {
    NonePublished,
    Found(ReleaseInfo),
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

fn fetch_latest_release(slug: &str, user_agent: &str) -> Result<LatestRelease, String> {
    let url = format!("https://api.github.com/repos/{slug}/releases/latest");
    let (status, body) = http::get_bytes(&url, user_agent, Some("application/vnd.github+json"))?;
    if status == 404 {
        return Ok(LatestRelease::NonePublished);
    }
    if status == 403 {
        let text = String::from_utf8_lossy(&body);
        if text.to_ascii_lowercase().contains("rate limit") {
            return Err("GitHub API rate limit reached — please try again later.".into());
        }
        return Err("GitHub API access denied (HTTP 403).".into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("GitHub returned HTTP {status}."));
    }
    let info = parse_release_json(&body, slug)?;
    Ok(LatestRelease::Found(info))
}

fn parse_release_json(body: &[u8], slug: &str) -> Result<ReleaseInfo, String> {
    let rel: GhRelease =
        serde_json::from_slice(body).map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;
    let version = parse_semver(&rel.tag_name)
        .ok_or_else(|| format!("Unrecognized release tag version: {}", rel.tag_name))?;

    let exe_asset = rel
        .assets
        .iter()
        .find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.contains("openrig") && low.ends_with(".exe")
        })
        .or_else(|| {
            rel.assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
        })
        .ok_or_else(|| format!("Release {} has no Windows .exe asset.", rel.tag_name))?;

    let exact_sha_name = format!("{}.sha256", exe_asset.name).to_ascii_lowercase();
    let exe_stem = exe_asset
        .name
        .strip_suffix(".exe")
        .or_else(|| exe_asset.name.strip_suffix(".EXE"))
        .unwrap_or(&exe_asset.name)
        .to_ascii_lowercase();

    let sha256_url = rel
        .assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase() == exact_sha_name)
        .or_else(|| {
            rel.assets.iter().find(|a| {
                let low = a.name.to_ascii_lowercase();
                low.ends_with(".sha256") && low.contains(&exe_stem)
            })
        })
        .or_else(|| {
            rel.assets.iter().find(|a| {
                let low = a.name.to_ascii_lowercase();
                low == "sha256sums.txt" || low == "sha256sums"
            })
        })
        .map(|a| a.browser_download_url.clone());

    let html_url = if rel.html_url.is_empty() {
        format!("https://github.com/{slug}/releases/tag/{}", rel.tag_name)
    } else {
        rel.html_url
    };

    Ok(ReleaseInfo {
        tag: rel.tag_name,
        version,
        notes: rel.body.unwrap_or_default().trim().to_string(),
        html_url,
        asset_name: exe_asset.name.clone(),
        asset_url: exe_asset.browser_download_url.clone(),
        asset_size: exe_asset.size,
        sha256_url,
    })
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_sha256_text(text: &str, asset_name: &str) -> Option<String> {
    let asset_low = asset_name.to_ascii_lowercase();
    let extract_hex = |line: &str| -> Option<String> {
        for tok in line.split(|c: char| c.is_whitespace() || c == '*' || c == ':' || c == '=') {
            if tok.len() == 64 && tok.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(tok.to_ascii_lowercase());
            }
        }
        None
    };

    for line in text.lines() {
        if line.to_ascii_lowercase().contains(&asset_low) {
            if let Some(h) = extract_hex(line) {
                return Some(h);
            }
        }
    }
    for line in text.lines() {
        if let Some(h) = extract_hex(line) {
            return Some(h);
        }
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn resolve_target_path(
    current_exe: &Path,
    exe_dir_writable: bool,
    exe_prefix: &str,
    asset_name: &str,
) -> (PathBuf, bool) {
    let safe_asset_name = Path::new(asset_name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty());
    let cur_name = current_exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    if exe_dir_writable && !exe_prefix.is_empty() && cur_name.starts_with(exe_prefix) {
        if let (Some(dir), Some(asset)) = (current_exe.parent(), safe_asset_name) {
            let target = dir.join(asset);
            let delete_old = target != current_exe;
            return (target, delete_old);
        }
    }
    (current_exe.to_path_buf(), false)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn run_download_and_install(
    info: &ReleaseInfo,
    user_agent: &str,
    exe_prefix: &str,
    shared: &Arc<Mutex<UpdateStatus>>,
    ctx: &egui::Context,
) -> Result<(), String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("Could not locate current executable: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Could not determine executable directory.".to_string())?;

    let candidate_staging = exe_dir.join("OpenRig-update-staging.exe");
    let (staging_path, exe_dir_writable) = match std::fs::File::create(&candidate_staging) {
        Ok(_) => (candidate_staging, true),
        Err(_) => {
            let fallback = std::env::temp_dir().join("OpenRig-update-staging.exe");
            std::fs::File::create(&fallback)
                .map_err(|e| format!("Could not create staging file in temp folder: {e}"))?;
            (fallback, false)
        }
    };

    let set_phase = |downloaded: u64, total: u64, phase: &str| {
        if let Ok(mut st) = shared.lock() {
            *st = UpdateStatus::Downloading {
                info: info.clone(),
                downloaded,
                total,
                phase: phase.to_string(),
            };
        }
        ctx.request_repaint();
    };

    let mut last_ui = Instant::now() - Duration::from_secs(1);
    let dl_result = http::download_to_file(
        &info.asset_url,
        user_agent,
        &staging_path,
        info.asset_size,
        |downloaded, total| {
            let now = Instant::now();
            if now.duration_since(last_ui) >= Duration::from_millis(40)
                || (total > 0 && downloaded >= total)
            {
                last_ui = now;
                set_phase(downloaded, total, "Downloading update…");
            }
        },
    );

    let total_downloaded = match dl_result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&staging_path);
            return Err(e);
        }
    };

    set_phase(total_downloaded, total_downloaded, "Verifying executable…");
    let file_bytes = match std::fs::read(&staging_path) {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&staging_path);
            return Err(format!("Could not read staged update: {e}"));
        }
    };

    if file_bytes.len() < MIN_EXE_BYTES || !file_bytes.starts_with(b"MZ") {
        let _ = std::fs::remove_file(&staging_path);
        return Err(
            "Downloaded file is not a valid Windows executable (size or PE header check failed)."
                .into(),
        );
    }

    if let Some(sha_url) = &info.sha256_url {
        set_phase(
            total_downloaded,
            total_downloaded,
            "Verifying SHA-256 checksum…",
        );
        let (status, sha_body) = match http::get_bytes(sha_url, user_agent, None) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&staging_path);
                return Err(format!("Failed to download SHA-256 checksum: {e}"));
            }
        };
        if !(200..300).contains(&status) {
            let _ = std::fs::remove_file(&staging_path);
            return Err(format!("SHA-256 checksum download returned HTTP {status}."));
        }
        let sha_text = String::from_utf8_lossy(&sha_body);
        let Some(expected) = parse_sha256_text(&sha_text, &info.asset_name) else {
            let _ = std::fs::remove_file(&staging_path);
            return Err("Could not parse expected SHA-256 hash from release checksum file.".into());
        };
        let actual_digest = store::sha256_bytes(&file_bytes);
        let actual = store::sha256_hex(&actual_digest);
        if !actual.eq_ignore_ascii_case(&expected) {
            let _ = std::fs::remove_file(&staging_path);
            return Err(format!(
                "SHA-256 verification failed! Expected {}, got {}.",
                &expected[..12],
                &actual[..12]
            ));
        }
    }

    set_phase(total_downloaded, total_downloaded, "Preparing restart…");
    let (target_exe, delete_old) =
        resolve_target_path(&current_exe, exe_dir_writable, exe_prefix, &info.asset_name);

    spawn_apply_script(&staging_path, &target_exe, &current_exe, delete_old)?;
    Ok(())
}

#[cfg(windows)]
fn spawn_apply_script(
    staging_path: &Path,
    target_exe: &Path,
    current_exe: &Path,
    delete_old: bool,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn sanitize_batch_path(p: &Path) -> Result<String, String> {
        let s = p
            .to_str()
            .ok_or_else(|| "Executable path contains non-UTF-8 characters.".to_string())?;
        if s.contains('"') || s.contains('\r') || s.contains('\n') {
            return Err("Executable path contains unsupported characters.".into());
        }
        Ok(s.replace('%', "%%"))
    }

    let src = sanitize_batch_path(staging_path)?;
    let dst = sanitize_batch_path(target_exe)?;
    let old = sanitize_batch_path(current_exe)?;
    let pid = std::process::id();

    let mut script = String::new();
    script.push_str("@echo off\r\n");
    script.push_str("setlocal EnableExtensions\r\n");
    script.push_str(&format!("set \"PID={pid}\"\r\n"));
    script.push_str(&format!("set \"SRC={src}\"\r\n"));
    script.push_str(&format!("set \"DST={dst}\"\r\n"));
    script.push_str(&format!("set \"OLD={old}\"\r\n"));
    script.push_str("set /a TRIES=0\r\n");
    script.push_str(":wait_loop\r\n");
    script.push_str("tasklist /NH /FI \"PID eq %PID%\" 2>nul | find \"%PID%\" >nul\r\n");
    script.push_str("if %ERRORLEVEL%==0 (\r\n");
    script.push_str("    set /a TRIES+=1\r\n");
    script.push_str("    if %TRIES% GEQ 15 goto apply\r\n");
    script.push_str("    timeout /t 1 /nobreak >nul\r\n");
    script.push_str("    goto wait_loop\r\n");
    script.push_str(")\r\n");
    script.push_str(":apply\r\n");
    script.push_str("set /a MTRIES=0\r\n");
    script.push_str(":move_loop\r\n");
    script.push_str("move /Y \"%SRC%\" \"%DST%\" >nul 2>&1\r\n");
    script.push_str("if not errorlevel 1 goto moved\r\n");
    script.push_str("copy /Y \"%SRC%\" \"%DST%\" >nul 2>&1\r\n");
    script.push_str("if not errorlevel 1 (\r\n");
    script.push_str("    del /F /Q \"%SRC%\" >nul 2>&1\r\n");
    script.push_str("    goto moved\r\n");
    script.push_str(")\r\n");
    script.push_str("set /a MTRIES+=1\r\n");
    script.push_str("if %MTRIES% LSS 5 (\r\n");
    script.push_str("    timeout /t 1 /nobreak >nul\r\n");
    script.push_str("    goto move_loop\r\n");
    script.push_str(")\r\n");
    script.push_str(":moved\r\n");
    if delete_old {
        script.push_str("if /I not \"%OLD%\"==\"%DST%\" (\r\n");
        script.push_str("    del /F /Q \"%OLD%\" >nul 2>&1\r\n");
        script.push_str(")\r\n");
    }
    script.push_str("start \"\" \"%DST%\"\r\n");
    script.push_str("del /F /Q \"%~f0\" >nul 2>&1\r\n");

    let bat_path = std::env::temp_dir().join("openrig_apply_update.cmd");
    std::fs::write(&bat_path, script.as_bytes())
        .map_err(|e| format!("Could not write updater script: {e}"))?;

    std::process::Command::new("cmd.exe")
        .arg("/C")
        .arg(&bat_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Could not launch updater script: {e}"))?;

    Ok(())
}

#[cfg(not(windows))]
#[allow(dead_code)]
fn spawn_apply_script(
    _staging_path: &Path,
    _target_exe: &Path,
    _current_exe: &Path,
    _delete_old: bool,
) -> Result<(), String> {
    Err("Self-updating is only supported on Windows.".into())
}

#[cfg(windows)]
fn local_time_hhmm() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}", st.wHour, st.wMinute)
}

#[cfg(not(windows))]
fn local_time_hhmm() -> String {
    "just now".to_string()
}

mod http {
    #[cfg(windows)]
    use super::DOWNLOAD_CHUNK_BYTES;
    use std::path::Path;

    #[cfg(windows)]
    struct Url {
        secure: bool,
        host: String,
        port: u16,
        path: String,
    }

    #[cfg(windows)]
    impl Url {
        fn parse(url: &str) -> Result<Url, String> {
            let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
                (true, r)
            } else if let Some(r) = url.strip_prefix("http://") {
                (false, r)
            } else {
                return Err(format!("Unsupported URL scheme: {url}"));
            };
            let (authority, path) = rest
                .find(['/', '?'])
                .map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
            let path = if path.starts_with('?') {
                format!("/{path}")
            } else {
                path.to_string()
            };
            let (host, port) = match authority.rsplit_once(':') {
                Some((h, p)) if !h.is_empty() => (
                    h,
                    p.parse().map_err(|_| format!("Invalid port in URL: {url}"))?,
                ),
                _ => (authority, if secure { 443 } else { 80 }),
            };
            if host.is_empty() {
                return Err(format!("Missing host in URL: {url}"));
            }
            Ok(Url {
                secure,
                host: host.to_string(),
                port,
                path,
            })
        }
    }

    #[cfg(windows)]
    mod win {
        use super::{Url, DOWNLOAD_CHUNK_BYTES};
        use std::ffi::c_void;
        use std::fs::File;
        use std::io::{BufWriter, Write};
        use std::path::Path;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
        use windows_sys::Win32::Networking::WinHttp::*;

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(Some(0)).collect()
        }

        struct Handle(*mut c_void);

        impl Drop for Handle {
            fn drop(&mut self) {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }

        fn check(h: *mut c_void, what: &str) -> Result<Handle, String> {
            if h.is_null() {
                Err(last(what))
            } else {
                Ok(Handle(h))
            }
        }

        fn last(what: &str) -> String {
            let e = unsafe { GetLastError() };
            match e {
                12002 => format!("{what}: connection timed out"),
                12007 => format!("{what}: couldn't reach GitHub (offline?)"),
                12029 => format!("{what}: couldn't connect to server"),
                12175 => format!("{what}: TLS/SSL certificate error"),
                _ => format!("{what} failed (WinHTTP error {e})"),
            }
        }

        unsafe fn query_header_string(request: *mut c_void, which: u32) -> Option<String> {
            let mut size = 0u32;
            WinHttpQueryHeaders(request, which, null(), null_mut(), &mut size, null_mut());
            if GetLastError() != ERROR_INSUFFICIENT_BUFFER || size == 0 {
                return None;
            }
            let mut buf = vec![0u16; size as usize / 2 + 1];
            if WinHttpQueryHeaders(
                request,
                which,
                null(),
                buf.as_mut_ptr().cast(),
                &mut size,
                null_mut(),
            ) == 0
            {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..size as usize / 2]))
        }

        fn open_and_send(
            url: &Url,
            user_agent: &str,
            accept: Option<&str>,
        ) -> Result<(Handle, Handle, Handle, u16, u64), String> {
            let agent = wide(user_agent);
            unsafe {
                let session = check(
                    WinHttpOpen(
                        agent.as_ptr(),
                        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                        null(),
                        null(),
                        0,
                    ),
                    "WinHttpOpen",
                )?;
                WinHttpSetTimeouts(session.0, 10_000, 10_000, 30_000, 60_000);
                let host = wide(&url.host);
                let connect = check(
                    WinHttpConnect(session.0, host.as_ptr(), url.port, 0),
                    "connect",
                )?;
                let (verb, path) = (wide("GET"), wide(&url.path));
                let flags = if url.secure { WINHTTP_FLAG_SECURE } else { 0 };
                let request = check(
                    WinHttpOpenRequest(
                        connect.0,
                        verb.as_ptr(),
                        path.as_ptr(),
                        null(),
                        null(),
                        null(),
                        flags,
                    ),
                    "open request",
                )?;

                let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
                WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&policy as *const u32).cast(),
                    4,
                );

                let header_text = match accept {
                    Some(a) => format!("Accept: {a}\r\n"),
                    None => String::new(),
                };
                let header_w = wide(&header_text);
                let (hp, hl) = if header_text.is_empty() {
                    (null(), 0)
                } else {
                    (header_w.as_ptr(), u32::MAX)
                };

                if WinHttpSendRequest(request.0, hp, hl, null(), 0, 0, 0) == 0 {
                    return Err(last("send"));
                }
                if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                    return Err(last("response"));
                }

                let mut status = 0u32;
                let mut size = 4u32;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null(),
                    (&mut status as *mut u32).cast(),
                    &mut size,
                    null_mut(),
                );
                let content_len = query_header_string(request.0, WINHTTP_QUERY_CONTENT_LENGTH)
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);

                Ok((session, connect, request, status as u16, content_len))
            }
        }

        pub fn get_bytes(
            url: &str,
            user_agent: &str,
            accept: Option<&str>,
        ) -> Result<(u16, Vec<u8>), String> {
            let parsed = Url::parse(url)?;
            let (_session, _connect, request, status, _content_len) =
                open_and_send(&parsed, user_agent, accept)?;
            let mut out = Vec::new();
            let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
            loop {
                let mut read = 0u32;
                if unsafe {
                    WinHttpReadData(
                        request.0,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut read,
                    )
                } == 0
                {
                    return Err(last("read"));
                }
                if read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
            }
            Ok((status, out))
        }

        pub fn download_to_file(
            url: &str,
            user_agent: &str,
            dst: &Path,
            expected_size: u64,
            mut on_progress: impl FnMut(u64, u64),
        ) -> Result<u64, String> {
            let parsed = Url::parse(url)?;
            let (_session, _connect, request, status, content_len) =
                open_and_send(&parsed, user_agent, None)?;
            if !(200..300).contains(&status) {
                return Err(format!("Download failed (HTTP {status})."));
            }
            let total = if content_len > 0 {
                content_len
            } else {
                expected_size
            };

            let file = File::create(dst)
                .map_err(|e| format!("Could not open staging file for writing: {e}"))?;
            let mut writer = BufWriter::new(file);
            let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
            let mut downloaded = 0u64;

            on_progress(0, total);
            loop {
                let mut read = 0u32;
                if unsafe {
                    WinHttpReadData(
                        request.0,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut read,
                    )
                } == 0
                {
                    return Err(last("download read"));
                }
                if read == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..read as usize])
                    .map_err(|e| format!("Failed writing staged update: {e}"))?;
                downloaded += read as u64;
                on_progress(downloaded, total.max(downloaded));
            }
            writer
                .flush()
                .map_err(|e| format!("Failed flushing staged update: {e}"))?;
            Ok(downloaded)
        }
    }

    #[cfg(not(windows))]
    mod win {
        use std::path::Path;
        use std::process::Command;

        pub fn get_bytes(
            url: &str,
            user_agent: &str,
            accept: Option<&str>,
        ) -> Result<(u16, Vec<u8>), String> {
            let mut cmd = Command::new("curl");
            cmd.args([
                "-sS",
                "-L",
                "--max-time",
                "20",
                "-A",
                user_agent,
                "-w",
                "\n%{http_code}",
            ]);
            if let Some(a) = accept {
                cmd.arg("-H").arg(format!("Accept: {a}"));
            }
            cmd.arg(url);
            let out = cmd
                .output()
                .map_err(|e| format!("Failed to invoke curl: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if err.is_empty() {
                    format!("curl exited with {}", out.status)
                } else {
                    err
                });
            }
            let bytes = out.stdout;
            let split = bytes
                .iter()
                .rposition(|&b| b == b'\n')
                .ok_or_else(|| "Malformed HTTP status from curl".to_string())?;
            let status: u16 = std::str::from_utf8(&bytes[split + 1..])
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .ok_or_else(|| "Invalid HTTP status code from curl".to_string())?;
            Ok((status, bytes[..split].to_vec()))
        }

        #[allow(dead_code)]
        pub fn download_to_file(
            _url: &str,
            _user_agent: &str,
            _dst: &Path,
            _expected_size: u64,
            _on_progress: impl FnMut(u64, u64),
        ) -> Result<u64, String> {
            Err("Automatic .exe self-update is only available on Windows; download or rebuild from GitHub on macOS/Linux.".into())
        }
    }

    pub fn get_bytes(
        url: &str,
        user_agent: &str,
        accept: Option<&str>,
    ) -> Result<(u16, Vec<u8>), String> {
        win::get_bytes(url, user_agent, accept)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn download_to_file(
        url: &str,
        user_agent: &str,
        dst: &Path,
        expected_size: u64,
        on_progress: impl FnMut(u64, u64),
    ) -> Result<u64, String> {
        win::download_to_file(url, user_agent, dst, expected_size, on_progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing() {
        assert_eq!(parse_semver("v1.2.0"), Some((1, 2, 0)));
        assert_eq!(parse_semver("V2.10.3-beta.1"), Some((2, 10, 3)));
        assert_eq!(parse_semver("1.4.5+build9"), Some((1, 4, 5)));
        assert_eq!(parse_semver("1.3"), Some((1, 3, 0)));
        assert_eq!(parse_semver("bad"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert!(parse_semver("v1.2.1") > parse_semver("v1.2.0"));
    }

    #[test]
    fn release_asset_and_sha_matching() {
        let json = br####"{
            "tag_name": "v1.3.0",
            "body": "### What's New\n- Auto-updater!",
            "html_url": "https://github.com/askitcommv-bit/openrig/releases/tag/v1.3.0",
            "assets": [
                {
                    "name": "helper.exe",
                    "browser_download_url": "https://example.com/helper.exe",
                    "size": 1000
                },
                {
                    "name": "OpenRig-v1.3.0.exe",
                    "browser_download_url": "https://example.com/OpenRig-v1.3.0.exe",
                    "size": 4500000
                },
                {
                    "name": "OpenRig-v1.3.0.exe.sha256",
                    "browser_download_url": "https://example.com/OpenRig-v1.3.0.exe.sha256",
                    "size": 100
                }
            ]
        }"####;
        let info = parse_release_json(json, "askitcommv-bit/openrig").unwrap();
        assert_eq!(info.version, (1, 3, 0));
        assert_eq!(info.asset_name, "OpenRig-v1.3.0.exe");
        assert_eq!(
            info.sha256_url.as_deref(),
            Some("https://example.com/OpenRig-v1.3.0.exe.sha256")
        );
    }

    #[test]
    fn sha256_text_parsing() {
        let h = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let single = format!("{h}  OpenRig-v1.2.0.exe\n");
        assert_eq!(
            parse_sha256_text(&single, "OpenRig-v1.2.0.exe").as_deref(),
            Some(h)
        );
        let other = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        let multi = format!("{other}  other.exe\n{h}  OpenRig-v1.2.0.exe\n");
        assert_eq!(
            parse_sha256_text(&multi, "OpenRig-v1.2.0.exe").as_deref(),
            Some(h)
        );
    }

    #[test]
    fn target_path_resolution() {
        let cur = Path::new("C:/Apps/OpenRig-v1.2.0.exe");
        let (dst, del) = resolve_target_path(cur, true, "OpenRig-v", "OpenRig-v1.2.1.exe");
        assert_eq!(dst, Path::new("C:/Apps/OpenRig-v1.2.1.exe"));
        assert!(del);

        let cur_custom = Path::new("C:/Apps/my-rig.exe");
        let (dst2, del2) =
            resolve_target_path(cur_custom, true, "OpenRig-v", "OpenRig-v1.2.1.exe");
        assert_eq!(dst2, cur_custom);
        assert!(!del2);
    }
}
