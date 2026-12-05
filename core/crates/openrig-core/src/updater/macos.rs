//! macOS side of the updater: the release package is `<Product>-vX.Y.Z-macOS.zip` holding the
//! `.app` bundle. Installing downloads it next to nothing the user sees (a private temp folder),
//! insists on the published SHA-256, unpacks with `ditto`, checks the new bundle is this app
//! (same bundle identifier, intact code signature), and hands a tiny shell script the swap so
//! it happens after we exit, then relaunches with `open`. Files the app downloads itself carry
//! no quarantine flag, so Gatekeeper lets the relaunch through.

use super::{failure_log, http, verify_sha256, ReleaseInfo, UpdateStatus};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Release assets this platform installs from.
pub(super) fn is_package_asset(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".zip") && low.contains("macos")
}

pub(super) const MISSING_PACKAGE: &str = "has no macOS (.zip) package";

/// A zip smaller than this can't hold the app; catches error pages saved as the download.
const MIN_PACKAGE_BYTES: usize = 512 * 1024;

/// The running `.app` bundle (`…/X.app/Contents/MacOS/<exe>` → `…/X.app`).
fn current_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Could not locate the running app: {e}"))?;
    let exe = exe.canonicalize().unwrap_or(exe);
    exe.ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| "Updating in place needs the app to run from its .app bundle; download the new version from the release page instead.".into())
}

/// Reads one key of a bundle's Info.plist (XML or binary) with the system's PlistBuddy.
fn plist_value(app: &Path, key: &str) -> Option<String> {
    let out = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", &format!("Print :{key}")])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty())
}

fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{what}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("{what} failed{}", if err.is_empty() { String::new() } else { format!(": {err}") }))
    }
}

pub(super) fn download_and_install(
    info: &ReleaseInfo,
    user_agent: &str,
    shared: &Arc<Mutex<UpdateStatus>>,
    ctx: &egui::Context,
) -> Result<(), String> {
    let bundle = current_bundle()?;
    let install_dir = bundle.parent().ok_or("The app has no parent folder.")?.to_path_buf();
    let probe = install_dir.join(format!(".openrig-update-probe-{}", std::process::id()));
    std::fs::write(&probe, b"").map_err(|_| {
        format!(
            "Can't write to {}; move the app to your Applications folder (or download the new version from the release page).",
            install_dir.display()
        )
    })?;
    let _ = std::fs::remove_file(&probe);

    let staging = std::env::temp_dir().join(format!("openrig-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("Could not create a staging folder: {e}"))?;
    let result = stage(info, user_agent, shared, ctx, &bundle, &staging);
    match result {
        Ok(new_app) => spawn_swap(&new_app, &bundle, &staging),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        }
    }
}

/// Downloads, verifies and unpacks the package; returns the new `.app` inside `staging`.
fn stage(
    info: &ReleaseInfo,
    user_agent: &str,
    shared: &Arc<Mutex<UpdateStatus>>,
    ctx: &egui::Context,
    bundle: &Path,
    staging: &Path,
) -> Result<PathBuf, String> {
    let set_phase = |downloaded: u64, total: u64, phase: &str| {
        if let Ok(mut st) = shared.lock() {
            *st = UpdateStatus::Downloading { info: info.clone(), downloaded, total, phase: phase.to_string() };
        }
        ctx.request_repaint();
    };

    if info.sha256_url.is_none() {
        return Err("This release has no SHA-256 checksum, so it can't be installed automatically.".into());
    }
    let zip = staging.join("package.zip");
    let mut last_ui = Instant::now() - Duration::from_secs(1);
    let total = http::download_to_file(&info.asset_url, user_agent, &zip, info.asset_size, |done, total| {
        if last_ui.elapsed() >= Duration::from_millis(40) || (total > 0 && done >= total) {
            last_ui = Instant::now();
            set_phase(done, total, "Downloading update…");
        }
    })?;

    set_phase(total, total, "Verifying package…");
    let bytes = std::fs::read(&zip).map_err(|e| format!("Could not read the downloaded update: {e}"))?;
    if bytes.len() < MIN_PACKAGE_BYTES || !bytes.starts_with(b"PK\x03\x04") {
        return Err("The download is not a valid macOS app package (zip check failed).".into());
    }
    set_phase(total, total, "Verifying SHA-256 checksum…");
    verify_sha256(info, user_agent, &bytes)?;
    drop(bytes);

    set_phase(total, total, "Unpacking…");
    let unpacked = staging.join("unpacked");
    run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(&unpacked), "Unpacking the update")?;
    let new_app = std::fs::read_dir(&unpacked)
        .map_err(|e| format!("Could not read the unpacked update: {e}"))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("The update package holds no .app bundle.")?;

    set_phase(total, total, "Checking the new app…");
    match (plist_value(&new_app, "CFBundleIdentifier"), plist_value(bundle, "CFBundleIdentifier")) {
        (Some(new), Some(cur)) if new == cur => {}
        (new, cur) => {
            return Err(format!(
                "The update is a different app ({}), expected {}; not installed.",
                new.unwrap_or_else(|| "unknown".into()),
                cur.unwrap_or_else(|| "this app".into())
            ))
        }
    }
    let (major, minor, patch) = info.version;
    let expected = format!("{major}.{minor}.{patch}");
    let found = plist_value(&new_app, "CFBundleShortVersionString").unwrap_or_default();
    if found != expected {
        return Err(format!("The update package holds version {found}, not {expected}; not installed."));
    }
    run(
        Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&new_app),
        "Checking the new app's signature",
    )?;
    // Nothing the app downloads is quarantined, but never let a stray flag block the relaunch.
    let _ = Command::new("/usr/bin/xattr").args(["-dr", "com.apple.quarantine"]).arg(&new_app).output();
    let _ = std::fs::remove_file(failure_log());
    set_phase(total, total, "Preparing restart…");
    Ok(new_app)
}

/// Waits (up to 60 s) for this process to exit and never swaps under a running app; swaps the
/// bundles with a clean rollback if the move fails part-way; relaunches; and leaves a note in
/// the failure log for the next launch when anything went wrong. Paths travel as arguments,
/// never inside the script text.
const SWAP_SCRIPT: &str = r#"pid="$1"; new="$2"; cur="$3"; staging="$4"; log="$5"
i=0
while kill -0 "$pid" 2>/dev/null; do
  if [ "$i" -ge 600 ]; then echo "the app was still running, so the new version wasn't put in place." >"$log"; rm -rf "$staging"; exit 1; fi
  sleep 0.1; i=$((i+1))
done
old="$cur.replaced-$$"
if mv "$cur" "$old" 2>>"$log"; then
  if mv "$new" "$cur" 2>>"$log"; then
    rm -rf "$old"; rm -f "$log"
  else
    rm -rf "$cur"; mv "$old" "$cur"; echo "the new version couldn't be moved into place; the old one was kept." >>"$log"
  fi
else
  echo "macOS didn't allow replacing the app in its folder." >>"$log"
fi
/usr/bin/open "$cur"
rm -rf "$staging"
"#;

fn spawn_swap(new_app: &Path, bundle: &Path, staging: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(SWAP_SCRIPT)
        .arg("openrig-update")
        .arg(std::process::id().to_string())
        .arg(new_app)
        .arg(bundle)
        .arg(staging)
        .arg(failure_log())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the update step: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_only_the_macos_zip() {
        assert!(is_package_asset("OpenRig-for-ToneX-One-v1.4.0-macOS.zip"));
        assert!(!is_package_asset("OpenRig-for-ToneX-One-v1.4.0.exe"));
        assert!(!is_package_asset("OpenRig-for-ToneX-One-v1.4.0-macOS.dmg"));
        assert!(!is_package_asset("OpenRig-for-ToneX-One-v1.4.0-macOS.zip.sha256"));
    }
}
