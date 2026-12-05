//! Linux side of the updater. OpenRig ships no Linux binaries: people build from source, so an
//! update means "move the checkout to the release tag, rebuild, swap, relaunch".
//!
//! - Nothing in the source folder is ever overwritten or discarded. Local edits to tracked
//!   files, a checkout that has diverged from the release, a missing tag or missing tools all
//!   stop the update before anything changes, and the window shows the exact commands to run
//!   by hand. For local edits it also offers to go on anyway: first "keep my edits" (update
//!   around them; git refuses if the release touches one), then "set my edits aside" (`git
//!   stash`, recoverable with `git stash pop`).
//! - The checkout only ever fast-forwards (`git merge --ff-only`, or `checkout --detach` when
//!   it's already detached), so no commit is lost.
//! - `cargo build` runs at low priority in the background while the app stays usable, with
//!   progress from Cargo's JSON messages; it can be cancelled.
//! - "Restart to update" hands a tiny shell script the swap: it waits for this process to exit,
//!   copies the new binary over the running one if they differ (e.g. an install in
//!   `~/.local/bin`), and relaunches. If that step fails, the next launch says why.

use super::{failure_log, LocalEdits, ReleaseInfo, SourceBuild, UpdateAnyway, UpdateStatus};
use eframe::egui;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Shared state between the UI thread and the background update thread.
#[derive(Default)]
pub(super) struct Runner {
    /// The built binary and the running one, once the build finished.
    prepared: Arc<Mutex<Option<Prepared>>>,
    /// Process group of the running `cargo build`, for Cancel.
    build_pgid: Arc<Mutex<Option<i32>>>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
struct Prepared {
    built: PathBuf,
    current_exe: PathBuf,
}

/// The update can't continue by itself; nothing was changed.
struct Manual {
    reason: String,
    details: Vec<String>,
    /// The safe way to go on anyway, if there is one.
    anyway: Option<LocalEdits>,
}

impl Manual {
    fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), details: Vec::new(), anyway: None }
    }
}

const KEEP_LABEL: &str = "Update anyway";
const KEEP_HINT: &str = "Keeps your edits and updates around them, so the new build includes them. If the release changes one of those files, git stops before anything changes.";
const SET_ASIDE_LABEL: &str = "Set my edits aside & update";
const SET_ASIDE_HINT: &str = "Saves your edits with git stash (get them back any time with git stash pop), then updates to the clean release.";

/// What the source checkout looks like, found before anything is touched.
struct Checkout {
    root: PathBuf,
    manifest: PathBuf,
    package: String,
    cargo: PathBuf,
    /// Where `cargo build --release` puts this package's binary.
    built: PathBuf,
    /// Packages in `Cargo.lock`: a rough total for the progress bar.
    lock_packages: u32,
    /// Tracked files with local edits (empty when clean).
    changed: Vec<String>,
}

impl Runner {
    pub(super) fn start(
        &self,
        info: ReleaseInfo,
        source: Option<SourceBuild>,
        edits: LocalEdits,
        shared: Arc<Mutex<UpdateStatus>>,
        busy: Arc<AtomicBool>,
        ctx: egui::Context,
    ) {
        let set = {
            let shared = Arc::clone(&shared);
            let ctx = ctx.clone();
            move |status: UpdateStatus| {
                if let Ok(mut st) = shared.lock() {
                    *st = status;
                }
                ctx.request_repaint();
            }
        };
        let Some(source) = source else {
            set(UpdateStatus::ManualSteps {
                reason: "This copy can't update itself: it was built without its source location. Update it from your source folder:".into(),
                details: Vec::new(),
                commands: format!("git pull && cargo build --release   # then restart the app (release {})", info.tag),
                anyway: None,
            });
            busy.store(false, Ordering::SeqCst);
            return;
        };

        // The running binary, captured now: once cargo replaces it, /proc/self/exe says "(deleted)".
        let current_exe = std::env::current_exe().map(|p| strip_deleted(&p)).unwrap_or_default();
        let _ = std::fs::remove_file(failure_log());
        self.cancelled.store(false, Ordering::SeqCst);
        if let Ok(mut p) = self.prepared.lock() {
            *p = None;
        }
        let prepared = Arc::clone(&self.prepared);
        let pgid = Arc::clone(&self.build_pgid);
        let cancelled = Arc::clone(&self.cancelled);

        std::thread::spawn(move || {
            let building = |done: u32, total: u32, phase: String| UpdateStatus::Building {
                info: info.clone(),
                done,
                total,
                phase,
            };
            set(building(0, 0, "Checking the source folder…".into()));

            let checkout = match inspect(&source, edits) {
                Ok(c) => c,
                Err(m) => {
                    set(manual(m, &fallback_commands(&source, &info.tag), &info));
                    busy.store(false, Ordering::SeqCst);
                    return;
                }
            };
            let commands = manual_commands(&checkout, &info.tag, &current_exe);

            set(building(0, 0, format!("Getting {} from GitHub…", info.tag)));
            let note = match move_to_tag(&checkout.root, &info.tag, edits, &checkout.changed) {
                Ok(note) => note,
                Err(m) => {
                    set(manual(m, &commands, &info));
                    busy.store(false, Ordering::SeqCst);
                    return;
                }
            };

            let total = checkout.lock_packages.max(1);
            set(building(0, total, "Starting the build…".into()));
            let result = build(&checkout, &pgid, |done, name| {
                set(building(done.min(total), total, format!("Compiling {name}")));
            });
            if cancelled.load(Ordering::SeqCst) {
                set(UpdateStatus::Available(info.clone()));
                busy.store(false, Ordering::SeqCst);
                return;
            }
            match result {
                Ok(built) => {
                    if let Ok(mut p) = prepared.lock() {
                        *p = Some(Prepared { built, current_exe });
                    }
                    set(UpdateStatus::Built { info: info.clone(), note });
                }
                Err(e) => set(UpdateStatus::Error(e)),
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    /// Stops a running build; the thread then puts the update back to "available".
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(pgid) = self.build_pgid.lock().ok().and_then(|g| *g) {
            // SAFETY: plain syscall; a negative pid signals the build's whole process group.
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
        }
    }

    /// Starts the detached swap-and-relaunch step; the caller then quits the app.
    pub(super) fn spawn_swap(&self) -> Result<(), String> {
        let prepared = self
            .prepared
            .lock()
            .ok()
            .and_then(|p| p.clone())
            .ok_or("The new build is gone; run the update again.")?;
        if !is_executable(&prepared.built) {
            return Err(format!("The new build is missing: {}", prepared.built.display()));
        }
        use std::os::unix::process::CommandExt;
        Command::new("/bin/sh")
            .arg("-c")
            .arg(SWAP_SCRIPT)
            .arg("openrig-update")
            .arg(std::process::id().to_string())
            .arg(&prepared.built)
            .arg(&prepared.current_exe)
            .arg(failure_log())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not start the update step: {e}"))
    }
}

fn manual(m: Manual, commands: &str, info: &ReleaseInfo) -> UpdateStatus {
    let anyway = m.anyway.map(|edits| {
        let (label, hint) = match edits {
            LocalEdits::SetAside => (SET_ASIDE_LABEL, SET_ASIDE_HINT),
            LocalEdits::Keep | LocalEdits::Stop => (KEEP_LABEL, KEEP_HINT),
        };
        UpdateAnyway { info: info.clone(), edits, label: label.into(), hint: hint.into() }
    });
    UpdateStatus::ManualSteps { reason: m.reason, details: m.details, commands: commands.to_string(), anyway }
}

/// Waits (up to 60 s) for the app to exit, never swapping under a running app; copies the new
/// binary over the old one through a temp file when they differ; relaunches either way. Paths
/// travel as arguments, never inside the script text. An exited app that its parent hasn't
/// reaped yet (a zombie, state `Z` in /proc) counts as gone: `kill -0` alone still sees it.
const SWAP_SCRIPT: &str = r#"pid="$1"; built="$2"; cur="$3"; log="$4"
alive() { kill -0 "$1" 2>/dev/null || return 1; s=$(sed 's/.*) //' "/proc/$1/stat" 2>/dev/null | cut -c1); [ "$s" != Z ]; }
i=0
while alive "$pid"; do
  if [ "$i" -ge 600 ]; then echo "the app was still running, so the new version wasn't put in place." >"$log"; exit 1; fi
  sleep 0.1; i=$((i+1))
done
if [ "$built" != "$cur" ]; then
  tmp="$cur.update-$$"
  if cp "$built" "$tmp" 2>>"$log" && chmod 755 "$tmp" && mv -f "$tmp" "$cur" 2>>"$log"; then
    rm -f "$log"
  else
    rm -f "$tmp"; echo "the new build couldn't be copied over $cur; the old version was kept." >>"$log"
  fi
else
  rm -f "$log"
fi
exec "$cur" </dev/null >/dev/null 2>&1
"#;

/// Finds the checkout, stops on local edits unless told what to do with them, and asks Cargo
/// where the binary will land.
fn inspect(source: &SourceBuild, edits: LocalEdits) -> Result<Checkout, Manual> {
    let manifest_dir = Path::new(source.manifest_dir);
    if !manifest_dir.join("Cargo.toml").is_file() {
        return Err(Manual::new(format!(
            "The source folder this copy was built from is gone ({}).",
            manifest_dir.display()
        )));
    }
    let root = git(manifest_dir, &["rev-parse", "--show-toplevel"])
        .map_err(|_| Manual::new("The source folder isn't a git checkout (or git isn't installed), so it can't be updated automatically."))?;
    let root = PathBuf::from(root.trim());

    // Tracked files only: untracked files are left alone, and git itself refuses a
    // fast-forward that would overwrite one.
    let status = git(&root, &["status", "--porcelain", "--untracked-files=no"])
        .map_err(|e| Manual::new(format!("git couldn't read the source folder: {e}")))?;
    let changed = changed_files(&status);
    if !changed.is_empty() && edits == LocalEdits::Stop {
        let mut m = Manual::new(format!(
            "Your source folder has local changes ({} file{}). Update anyway, or commit or stash them and run:",
            changed.len(),
            if changed.len() == 1 { "" } else { "s" }
        ));
        m.details = changed;
        m.anyway = Some(LocalEdits::Keep);
        return Err(m);
    }

    let cargo = find_cargo().ok_or_else(|| {
        Manual::new("Cargo wasn't found (looked in $CARGO_HOME, ~/.cargo/bin and PATH). Install Rust from rustup.rs, then run:")
    })?;
    let manifest = manifest_dir.join("Cargo.toml");
    let meta = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"])
        .arg(&manifest)
        .env("PATH", path_with(&cargo))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Manual::new(format!("Couldn't run cargo: {e}")))?;
    if !meta.status.success() {
        let err = String::from_utf8_lossy(&meta.stderr).trim().to_string();
        return Err(Manual::new(format!("cargo couldn't read the project: {err}")));
    }
    let (target_dir, workspace_root, bin) = parse_metadata(&meta.stdout, source.package)
        .ok_or_else(|| Manual::new(format!("Package {} has no binary in this checkout.", source.package)))?;
    let lock_packages = std::fs::read_to_string(workspace_root.join("Cargo.lock"))
        .map(|t| t.matches("[[package]]").count() as u32)
        .unwrap_or(0);
    Ok(Checkout {
        root,
        manifest,
        package: source.package.to_string(),
        cargo,
        built: target_dir.join("release").join(bin),
        lock_packages,
        changed,
    })
}

/// Fetches tags and fast-forwards to `tag`; refuses anything that would lose a commit or an
/// edit. Returns a note about local edits for the "built" screen.
fn move_to_tag(root: &Path, tag: &str, edits: LocalEdits, changed: &[String]) -> Result<Option<String>, Manual> {
    let dirty = !changed.is_empty();
    git(root, &["fetch", "--quiet", "--tags", "origin"])
        .map_err(|e| Manual::new(format!("Couldn't fetch {tag} from GitHub: {e}")))?;
    let target = git(root, &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}^{{commit}}")])
        .map_err(|_| Manual::new(format!("This checkout's origin has no tag {tag}. Is it a clone of the public repo?")))?;
    let head = git(root, &["rev-parse", "HEAD"]).map_err(|e| Manual::new(format!("git: {e}")))?;
    if head.trim() == target.trim() {
        // Already there (e.g. pulled by hand); just build, edits and all.
        return Ok(dirty.then(|| "Built with your local edits kept.".to_string()));
    }
    if git(root, &["merge-base", "--is-ancestor", "HEAD", tag]).is_err() {
        return Err(Manual::new(format!(
            "Your checkout has commits that aren't in {tag}, so it can't simply move forward. Merge or rebase by hand:"
        )));
    }
    let stashed = dirty && edits == LocalEdits::SetAside;
    if stashed {
        let msg = format!("OpenRig update to {tag}: your local edits");
        git(root, &["stash", "push", "--quiet", "--message", &msg])
            .map_err(|e| Manual::new(format!("git couldn't set your edits aside: {e}")))?;
    }
    let on_branch = git(root, &["symbolic-ref", "--quiet", "HEAD"]).is_ok();
    let moved = if on_branch {
        git(root, &["merge", "--ff-only", "--quiet", tag])
    } else {
        git(root, &["checkout", "--quiet", "--detach", tag])
    };
    match moved {
        Ok(_) if stashed => Ok(Some(format!(
            "Your local edits are set aside in git stash. To get them back: cd {} && git stash pop",
            sh_quote(root)
        ))),
        Ok(_) => Ok(dirty.then(|| "Built with your local edits kept.".to_string())),
        Err(e) => {
            if stashed {
                // Put the edits back exactly where they were before reporting.
                let _ = git(root, &["stash", "pop", "--quiet"]);
            }
            if dirty && edits == LocalEdits::Keep {
                let mut m = Manual::new(format!(
                    "{tag} changes files you've edited, so git stopped before changing anything. Set your edits aside, or commit them and run:"
                ));
                m.details = changed.to_vec();
                m.anyway = Some(LocalEdits::SetAside);
                return Err(m);
            }
            Err(Manual::new(format!("git couldn't move to {tag}: {e}")))
        }
    }
}

/// Runs `cargo build --release` at low priority, reporting each compiled crate. Returns the
/// built binary.
fn build(
    checkout: &Checkout,
    pgid: &Arc<Mutex<Option<i32>>>,
    mut on_progress: impl FnMut(u32, &str),
) -> Result<PathBuf, String> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(&checkout.cargo);
    cmd.args(["build", "--release", "--message-format=json-render-diagnostics", "--manifest-path"])
        .arg(&checkout.manifest)
        .args(["-p", &checkout.package])
        .current_dir(&checkout.root)
        .env("PATH", path_with(&checkout.cargo))
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: `nice` is async-signal-safe; lowering our own priority keeps the UI responsive.
    unsafe {
        cmd.pre_exec(|| {
            libc::nice(10);
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start cargo: {e}"))?;
    if let Ok(mut g) = pgid.lock() {
        *g = Some(child.id() as i32);
    }

    // Keep the tail of stderr (rendered compiler errors) for the error message.
    let stderr = child.stderr.take();
    let tail = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut e) = stderr {
            let _ = e.read_to_string(&mut text);
        }
        text
    });

    let mut done = 0u32;
    let mut built = None;
    let mut ok = false;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            match parse_cargo_line(&line, &checkout.package) {
                CargoLine::Artifact { name, executable } => {
                    done += 1;
                    on_progress(done, &name);
                    if executable.is_some() {
                        built = executable;
                    }
                }
                CargoLine::Finished { success } => ok = success,
                CargoLine::Other => {}
            }
        }
    }
    let status = child.wait().map_err(|e| format!("cargo: {e}"))?;
    if let Ok(mut g) = pgid.lock() {
        *g = None;
    }
    let stderr = tail.join().unwrap_or_default();
    if !(ok && status.success()) {
        let last: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        let last = last[last.len().saturating_sub(12)..].join("\n");
        return Err(format!(
            "The build failed, so nothing was changed in the running app. The source folder is already at the new version; fix the error and build again.\n\n{last}"
        ));
    }
    let built = built.unwrap_or_else(|| checkout.built.clone());
    if !is_executable(&built) {
        return Err(format!("The build finished but the binary isn't there: {}", built.display()));
    }
    Ok(built)
}

#[derive(Debug, PartialEq)]
enum CargoLine {
    /// A crate finished compiling; `executable` is set for our package's binary.
    Artifact { name: String, executable: Option<PathBuf> },
    Finished { success: bool },
    Other,
}

fn parse_cargo_line(line: &str, package: &str) -> CargoLine {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return CargoLine::Other };
    match v["reason"].as_str() {
        Some("compiler-artifact") => {
            let name = v["target"]["name"].as_str().unwrap_or("").to_string();
            let ours = v["package_id"].as_str().is_some_and(|id| package_id_is(id, package));
            let executable = v["executable"].as_str().filter(|_| ours).map(PathBuf::from);
            CargoLine::Artifact { name, executable }
        }
        Some("build-finished") => CargoLine::Finished { success: v["success"].as_bool().unwrap_or(false) },
        _ => CargoLine::Other,
    }
}

/// Matches both Cargo package-id formats: `name 1.2.3 (path+file:///…)` and
/// `path+file:///…/dir#name@1.2.3` (or `…/name#1.2.3` when the folder is the package name).
fn package_id_is(id: &str, package: &str) -> bool {
    if id.split_whitespace().next() == Some(package) && id.contains(" (") {
        return true;
    }
    match id.rsplit_once('#') {
        Some((url, frag)) => {
            frag.split('@').next() == Some(package)
                || (!frag.contains('@') && url.rsplit('/').next() == Some(package))
        }
        None => false,
    }
}

/// `(target_directory, workspace_root, bin name)` for `package` from `cargo metadata`.
fn parse_metadata(json: &[u8], package: &str) -> Option<(PathBuf, PathBuf, String)> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let target_dir = PathBuf::from(v["target_directory"].as_str()?);
    let workspace_root = PathBuf::from(v["workspace_root"].as_str()?);
    let pkg = v["packages"].as_array()?.iter().find(|p| p["name"].as_str() == Some(package))?;
    let bin = pkg["targets"].as_array()?.iter().find(|t| {
        t["kind"].as_array().is_some_and(|k| k.iter().any(|k| k.as_str() == Some("bin")))
    })?;
    Some((target_dir, workspace_root, bin["name"].as_str()?.to_string()))
}

/// Paths from `git status --porcelain` (at most 8, then "… and N more").
fn changed_files(porcelain: &str) -> Vec<String> {
    let files: Vec<String> = porcelain
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| l[3..].to_string())
        .collect();
    if files.len() <= 8 {
        return files;
    }
    let more = files.len() - 7;
    files.into_iter().take(7).chain(std::iter::once(format!("… and {more} more"))).collect()
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("git exited with {}", out.status) } else { err })
    }
}

/// Cargo for a GUI-launched app, whose PATH often lacks `~/.cargo/bin`.
fn find_cargo() -> Option<PathBuf> {
    let from_env = std::env::var_os("CARGO").map(PathBuf::from);
    let cargo_home = std::env::var_os("CARGO_HOME").map(|h| PathBuf::from(h).join("bin/cargo"));
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo/bin/cargo"));
    let on_path = std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|d| d.join("cargo")).find(|c| is_executable(c)));
    [from_env, cargo_home, home, on_path].into_iter().flatten().find(|c| is_executable(c))
}

/// PATH with cargo's folder first, so rustup's proxies and rustc are found too.
fn path_with(cargo: &Path) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = cargo.parent().map(Path::to_path_buf).into_iter().collect();
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `/proc/self/exe` reads `… (deleted)` once the file was replaced.
fn strip_deleted(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(&s).to_string())
}

fn sh_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"))
}

/// What to run by hand once the checkout is known.
fn manual_commands(c: &Checkout, tag: &str, current_exe: &Path) -> String {
    let mut cmd = format!(
        "cd {} && git fetch --tags origin && git merge --ff-only {tag} && cargo build --release --manifest-path {} -p {}",
        sh_quote(&c.root),
        sh_quote(&c.manifest),
        c.package
    );
    if !current_exe.as_os_str().is_empty() && current_exe != c.built {
        cmd.push_str(&format!(" && install -m755 {} {}", sh_quote(&c.built), sh_quote(current_exe)));
    }
    cmd
}

/// What to run by hand when the checkout couldn't be inspected.
fn fallback_commands(source: &SourceBuild, tag: &str) -> String {
    format!(
        "cd {} && git fetch --tags origin && git merge --ff-only {tag} && cargo build --release -p {}",
        sh_quote(Path::new(source.manifest_dir)),
        source.package
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_lists_paths_and_caps_at_eight() {
        assert_eq!(changed_files(" M README.md\nM  core/x.rs\n"), vec!["README.md", "core/x.rs"]);
        let many: String = (0..12).map(|i| format!(" M f{i}.rs\n")).collect();
        let out = changed_files(&many);
        assert_eq!(out.len(), 8);
        assert_eq!(out[7], "… and 5 more");
    }

    #[test]
    fn package_ids_in_both_cargo_formats() {
        assert!(package_id_is("tonex-one-software 1.4.5 (path+file:///home/u/r/tonex-one/software/app)", "tonex-one-software"));
        assert!(package_id_is("path+file:///home/u/r/tonex-one/software/app#tonex-one-software@1.4.5", "tonex-one-software"));
        assert!(package_id_is("path+file:///home/u/r/hello#0.2.0", "hello"));
        assert!(!package_id_is("registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0", "tonex-one-software"));
        assert!(!package_id_is("serde 1.0.0 (registry+https://github.com/rust-lang/crates.io-index)", "tonex-one-software"));
    }

    #[test]
    fn cargo_json_lines() {
        let ours = r#"{"reason":"compiler-artifact","package_id":"path+file:///r/app#tonex-one-software@1.4.5","target":{"kind":["bin"],"name":"tonex-one-software"},"executable":"/r/target/release/tonex-one-software","fresh":false}"#;
        assert_eq!(
            parse_cargo_line(ours, "tonex-one-software"),
            CargoLine::Artifact {
                name: "tonex-one-software".into(),
                executable: Some(PathBuf::from("/r/target/release/tonex-one-software"))
            }
        );
        let dep = r#"{"reason":"compiler-artifact","package_id":"registry+https://x#serde@1.0.0","target":{"kind":["lib"],"name":"serde"},"executable":null}"#;
        assert_eq!(parse_cargo_line(dep, "tonex-one-software"), CargoLine::Artifact { name: "serde".into(), executable: None });
        assert_eq!(parse_cargo_line(r#"{"reason":"build-finished","success":true}"#, "x"), CargoLine::Finished { success: true });
        assert_eq!(parse_cargo_line("   Compiling serde v1.0.0", "x"), CargoLine::Other);
    }

    #[test]
    fn metadata_finds_the_bin() {
        let json = br#"{"packages":[{"name":"tonex-one-software","targets":[{"kind":["lib"],"name":"tonex_lib"},{"kind":["bin"],"name":"tonex-one-software"}]}],"target_directory":"/r/target","workspace_root":"/r"}"#;
        let (t, w, b) = parse_metadata(json, "tonex-one-software").unwrap();
        assert_eq!((t, w, b.as_str()), (PathBuf::from("/r/target"), PathBuf::from("/r"), "tonex-one-software"));
        assert!(parse_metadata(json, "missing").is_none());
    }

    #[test]
    fn quoting_and_deleted_suffix() {
        assert_eq!(sh_quote(Path::new("/a b/it's")), r"'/a b/it'\''s'");
        assert_eq!(strip_deleted(Path::new("/r/app (deleted)")), PathBuf::from("/r/app"));
        assert_eq!(strip_deleted(Path::new("/r/app")), PathBuf::from("/r/app"));
    }

    /// End to end against throwaway repos: a bare "origin" with tags v0.1.0 and v0.2.0, a clone
    /// at v0.1.0, then refuse local edits, fast-forward, build, and swap + relaunch. Needs git
    /// and cargo, so it's opt-in: `cargo test -p openrig-core -- --ignored linux_source_update`.
    #[test]
    #[ignore]
    fn linux_source_update_end_to_end() {
        let base = std::env::temp_dir().join(format!("openrig-update-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (work, origin, clone) = (base.join("work"), base.join("origin.git"), base.join("clone"));
        let sh = |dir: &Path, script: &str| {
            let out = Command::new("sh").arg("-c").arg(script).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        std::fs::create_dir_all(work.join("app/src")).unwrap();
        let write_version = |v: &str| {
            std::fs::write(
                work.join("app/Cargo.toml"),
                format!("[package]\nname = \"hello\"\nversion = \"{v}\"\nedition = \"2021\"\n\n[workspace]\n"),
            )
            .unwrap();
            std::fs::write(
                work.join("app/src/main.rs"),
                format!("fn main() {{ std::fs::write(std::env::var(\"MARK\").unwrap_or(\"/dev/null\".into()), \"{v}\").ok(); println!(\"{v}\"); }}\n"),
            )
            .unwrap();
        };
        let g = "git -c user.email=t@t -c user.name=t";
        write_version("0.1.0");
        sh(&work, &format!("git init -q && echo target > .gitignore && echo Cargo.lock >> .gitignore && git add -A && {g} commit -qm v1 && git tag v0.1.0"));
        write_version("0.2.0");
        sh(&work, &format!("git add -A && {g} commit -qm v2 && git tag v0.2.0"));
        sh(&base, &format!("git clone -q --bare {} {}", work.display(), origin.display()));
        sh(&base, &format!("git clone -q {} {} && cd clone && git reset -q --hard v0.1.0", origin.display(), clone.display()));

        let manifest_dir: &'static str = Box::leak(clone.join("app").to_string_lossy().into_owned().into_boxed_str());
        let source = SourceBuild { manifest_dir, package: "hello" };

        // Local edits stop it before anything changes.
        std::fs::write(clone.join("app/src/main.rs"), "fn main() {}\n").unwrap();
        let m = inspect(&source, LocalEdits::Stop).err().expect("local edits must stop the update");
        assert!(m.reason.contains("local changes"), "{}", m.reason);
        assert_eq!(m.details, vec!["app/src/main.rs"]);
        assert_eq!(m.anyway, Some(LocalEdits::Keep), "offers to update anyway");

        // "Update anyway" keeps the edits, but v0.2.0 changes that very file: git refuses, nothing
        // changes, and setting the edits aside is offered.
        let dirty = inspect(&source, LocalEdits::Keep).unwrap_or_else(|m| panic!("{}", m.reason));
        let m = move_to_tag(&dirty.root, "v0.2.0", LocalEdits::Keep, &dirty.changed).err().expect("conflicting edit must stop");
        assert_eq!(m.anyway, Some(LocalEdits::SetAside), "{}", m.reason);
        assert_eq!(sh(&clone, "git describe --tags").trim(), "v0.1.0", "nothing moved");
        assert_eq!(std::fs::read_to_string(clone.join("app/src/main.rs")).unwrap(), "fn main() {}\n", "edit untouched");

        // "Set my edits aside" stashes them, updates, and says how to get them back.
        let note = move_to_tag(&dirty.root, "v0.2.0", LocalEdits::SetAside, &dirty.changed).unwrap_or_else(|m| panic!("{}", m.reason));
        assert!(note.unwrap().contains("git stash pop"));
        assert_eq!(sh(&clone, "git describe --tags").trim(), "v0.2.0");
        assert!(sh(&clone, "git stash list").contains("OpenRig update to v0.2.0"), "edits kept in the stash");
        sh(&clone, &format!("git reset -q --hard v0.1.0 && {g} stash drop -q"));

        // An edit the release doesn't touch is kept, and the build includes it.
        std::fs::write(clone.join(".gitignore"), "target\nCargo.lock\n# mine\n").unwrap();
        let kept = inspect(&source, LocalEdits::Keep).unwrap_or_else(|m| panic!("{}", m.reason));
        let note = move_to_tag(&kept.root, "v0.2.0", LocalEdits::Keep, &kept.changed).unwrap_or_else(|m| panic!("{}", m.reason));
        assert_eq!(note.as_deref(), Some("Built with your local edits kept."));
        assert!(std::fs::read_to_string(clone.join(".gitignore")).unwrap().contains("# mine"));
        sh(&clone, "git checkout -q -- . && git reset -q --hard v0.1.0");

        // Clean: fast-forward to v0.2.0 and build it.
        let checkout = inspect(&source, LocalEdits::Stop).unwrap_or_else(|m| panic!("{}", m.reason));
        assert_eq!(move_to_tag(&checkout.root, "v0.2.0", LocalEdits::Stop, &checkout.changed).ok(), Some(None));
        assert_eq!(sh(&clone, "git describe --tags").trim(), "v0.2.0");
        let mut steps = 0;
        let built = build(&checkout, &Arc::new(Mutex::new(None)), |n, _| steps = n).unwrap();
        assert!(steps >= 1);
        assert_eq!(built, checkout.built);
        assert_eq!(sh(&base, &format!("{}", sh_quote(&built))).trim(), "0.2.0");

        // Swap over an "installed" copy once a stand-in for the app exits, then relaunch it.
        let installed = base.join("installed-hello");
        std::fs::write(&installed, "#!/bin/sh\necho old\n").unwrap();
        sh(&base, &format!("chmod 755 {}", sh_quote(&installed)));
        let mut app = Command::new("sleep").arg("1").spawn().unwrap();
        let mark = base.join("relaunched");
        let log = base.join("failed.log");
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(SWAP_SCRIPT)
            .arg("openrig-update")
            .arg(app.id().to_string())
            .arg(&built)
            .arg(&installed)
            .arg(&log)
            .env("MARK", &mark)
            .status()
            .unwrap();
        let _ = app.wait();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "0.2.0", "relaunched the new build");
        assert_eq!(sh(&base, &format!("{}", sh_quote(&installed))).trim(), "0.2.0", "installed copy replaced");
        assert!(!log.exists(), "no failure note");

        // A checkout with commits of its own is refused, not merged.
        sh(&clone, &format!("git checkout -q -b mine v0.1.0 && {g} commit -q --allow-empty -m mine"));
        let m = move_to_tag(&checkout.root, "v0.2.0", LocalEdits::Stop, &[]).err().expect("diverged checkout must be refused");
        assert!(m.reason.contains("can't simply move forward"), "{}", m.reason);

        let _ = std::fs::remove_dir_all(&base);
    }
}
