# Files for the public repo root

The public repo `askitcommv-bit/openrig-tonex-one` is published as snapshots with `core/` and
`tonex-one/` inside. Files in this folder belong at **the root of that repo**, so copy them there on
every publish:

| Here | In the public repo |
|---|---|
| `README.md` | `README.md` |
| `CODE_SIGNING_POLICY.md` | `CODE_SIGNING_POLICY.md` |
| `../windows/github-workflow-windows.yml` | `.github/workflows/windows.yml` |
| `../macos/github-workflow-macos.yml` | `.github/workflows/macos.yml` |
| `../macos/github-workflow-macos-guard.yml` | `.github/workflows/macos-guard.yml` (re-runs a macOS build GitHub never started; needs `macos.yml`) |
| `../linux/github-workflow-linux-tests.yml` | `.github/workflows/linux-tests.yml` |
| `core-Cargo.toml` | `core/Cargo.toml` (the public workspace: the local one also lists crates the ToneX app doesn't use) |

Edit the README **here**, never only in a clone of the public repo, or the next publish loses it.

## Publishing a release (as done for v1.4.65)

**Steps 1, 2 and 4 in one go, from Windows** (used for v1.6.0): `scripts/mirror_snapshot.py <clone>` puts
the committed state of core, this repo and `nam-a2-v16` into a fresh clone of the public repo, keeping
each file's line endings there. Then: scan it (step 3), commit as the public identity (never the
personal e-mail: check `git log -1 --format='%an <%ae>'`), push `main`, wait for **Linux tests** to
pass on that commit, **read the GitHub issues opened since you started** (v1.6.0 went out 42 minutes
after #157 reported a stutter in its firmware), and only then create the release (step 5). The steps below say what goes in and why.

1. Export clean LF snapshots with `git -c core.autocrlf=false archive`:
   - `core`: `crates/openrig-core`, `crates/openrig-audio`, `crates/openrig-midi`, `crates/openrig-fx`,
     `crates/openrig-nam` (openrig-core needs openrig-midi, and its `fx` card needs openrig-fx, which
     needs openrig-nam: public since v1.4.76), `crates/pod-tone3000` (the TONE3000 client: the app
     uses core's since feat/android, its own copy is gone), `crates/openrig-tone3000` (the TONE3000
     browser, v1.5.14), `crates/openrig-device`, `crates/openrig-usb`, `assets`, `vendor`, `packaging` (all of it: `package.ps1` and
     `package-macos.sh` load `release-hygiene.*` from there), `ADOPTION.md`, `Cargo.lock`
   - this repo (all tracked files) as `tonex-one/software/`
   - `nam-a2`: `fw`, `docs/pedal-guide.md`, `docs/sysex-protocol.md`, `docs/sysex-catalog.json` (pod-midi's
     `sysex_catalog` test reads it: without it the Linux CI fails), `LICENSE`, `.gitignore`
2. Stage them in an empty folder with this folder's `core-Cargo.toml` as `core/Cargo.toml`, the
   public repo's own `LICENSE` and `.gitignore`, this folder's `README.md` and `CODE_SIGNING_POLICY.md` at the root, the four workflows under `.github/workflows/`,
   and `tonex-one/CHANGELOG.md` (also copied to the root `CHANGELOG.md`).
3. Before committing, scan the staged tree: no local paths (workspace, user folder), no `*.key`,
   `.env`, `.pem` or `.p12`, and `cargo check --workspace` plus the core tests pass on Linux.
   Type-check macOS too, from Windows, before tagging: `cargo check -p tonex-one-software --tests
   --target aarch64-apple-darwin` (and `--tests` for the core crates). macOS-only code never builds on
   Windows or Android, so a Mac-only break is otherwise first seen by the tag's macOS build: v1.5.14's
   `trash.rs` broke v1.5.15's Mac files, which then had to be built from `main` and uploaded by hand.
   Archive with `core.autocrlf=false` or every file comes out CRLF; a few files are committed with
   CRLF anyway (TONE3000 views and crypto, openrig-nam `nn/activation.rs`): strip it in the stage.
4. Replace the clone's tree with the staged one (keep `.git`), commit, push `main`.
5. `gh release create vX.Y.Z --target <full commit SHA> --latest` (a short SHA is refused). Once
   `.github/workflows/windows.yml` is active in the public repo, GitHub Actions is the **sole**
   Windows `.exe` producer for releases: create the release with the local signed Android `.apk` and
   `.apk.sha256` (if applicable), and do not attach a locally built Windows `.exe` (the workflow
   refuses to overwrite an existing versioned `.exe` / `.exe.sha256`). Creating the release creates
   the tag, which starts `windows.yml` and `macos.yml`; they attach the signed/attested `.exe` and
   attested `-macOS.*` assets when done.
   If GitHub has no Mac runner free, that build is cancelled after 15 minutes without building
   anything (v1.4.77). `macos-guard.yml` then re-runs it on its own (right away, then hourly, up to
   12 attempts) until the `.dmg` is on the release; a build that really fails is reported, not retried.
   The notes bundle **everything since the last published release** in one list, the way v1.4.65 and
   v1.4.76 did, never one section per version: the User guide line, the Windows / macOS download line
   (with the bundled firmware), "Everything since the last published release, vX (firmware vY). vA to
   vB were test builds and were not published. Names in brackets asked for it: ...", then
   `### New: on the pedal`, `### New: effects and sound`, `### New: MIDI`, `### New: in the app`,
   `### Fixed`, `### Changed` (a breaking change first), bold lead + one or two sentences per bullet,
   with who asked in brackets. Copy the previous release's body as the template.
   The notes end with `---` and then the support line (the same one on every release):
   `**❤️ [Support OpenRig](https://askit.fun/openrig/support/)**: OpenRig is free, with no ads and no
   tracking. If it's useful to you, a contribution keeps the app and the firmware going.`
6. Verify the published `.exe` digest against the `windows.yml` workflow summary / `.sha256` and
   run `gh attestation verify` on the downloaded Windows and macOS artifacts once uploaded.
   The `-macOS.dmg` / `.zip` and their `.sha256` should be on the release within the hour; if not, the
   guard's run log says why.
   Right after publishing (pre-releases too: the guard only covers the latest release), start the
   watchdog in the background and leave it until it exits: `bash core/packaging/macos-watchdog.sh
   askitcommv-bit/openrig-tonex-one vX.Y.Z`. It re-runs a build that never got a runner and starts one
   if none began. On a failed build step it logs FAILED STEP (look at the run and fix it) and keeps
   re-running. Every re-run waits a cool-down first (5, 10, 20, 40, then 60 min). It exits only once
   the `.dmg` is on the release.
7. **No release for a single change or fix.** A fix that lands right after a publish ships as the next
   version *in place of* the last release: publish it with the previous release's bundled notes plus the
   fix, then `gh release delete vPREV --cleanup-tag --yes`, delete the tag in the clone too, and point
   every issue comment and tracker draft that linked vPREV at the new release (as v1.4.77 did for v1.4.76).
