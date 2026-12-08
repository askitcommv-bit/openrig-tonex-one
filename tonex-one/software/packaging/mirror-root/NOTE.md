# Files for the public repo root

The public repo `askitcommv-bit/openrig-tonex-one` is published as snapshots with `core/` and
`tonex-one/` inside. Files in this folder belong at **the root of that repo**, so copy them there on
every publish:

| Here | In the public repo |
|---|---|
| `README.md` | `README.md` |
| `../macos/github-workflow-macos.yml` | `.github/workflows/macos.yml` |
| `../linux/github-workflow-linux-tests.yml` | `.github/workflows/linux-tests.yml` |
| `core-Cargo.toml` | `core/Cargo.toml` (the public workspace: the local one also lists crates the ToneX app doesn't use) |

Edit the README **here**, never only in a clone of the public repo, or the next publish loses it.

## Publishing a release (as done for v1.4.65)

1. Export clean LF snapshots with `git -c core.autocrlf=false archive`:
   - `core`: `crates/openrig-core`, `crates/openrig-audio`, `crates/openrig-midi`, `crates/openrig-fx`,
     `crates/openrig-nam` (openrig-core needs openrig-midi, and its `fx` card needs openrig-fx, which
     needs openrig-nam: public since v1.4.76), `packaging` (all of it: `package.ps1` and
     `package-macos.sh` load `release-hygiene.*` from there), `ADOPTION.md`, `Cargo.lock`
   - this repo (all tracked files) as `tonex-one/software/`
   - `nam-a2`: `fw`, `docs/pedal-guide.md`, `docs/sysex-protocol.md`, `docs/sysex-catalog.json` (pod-midi's
     `sysex_catalog` test reads it: without it the Linux CI fails), `LICENSE`, `.gitignore`
2. Stage them in an empty folder with this folder's `core-Cargo.toml` as `core/Cargo.toml`, the
   public repo's own `LICENSE` and `.gitignore`, this folder's `README.md` at the root, the two workflows under `.github/workflows/`,
   and `tonex-one/CHANGELOG.md` (also copied to the root `CHANGELOG.md`).
3. Before committing, scan the staged tree: no local paths (workspace, user folder), no `*.key`,
   `.env`, `.pem` or `.p12`, and `cargo check --workspace` plus the core tests pass on Linux.
   Archive with `core.autocrlf=false` or every file comes out CRLF; a few files are committed with
   CRLF anyway (TONE3000 views and crypto, openrig-nam `nn/activation.rs`): strip it in the stage.
4. Replace the clone's tree with the staged one (keep `.git`), commit, push `main`.
5. `gh release create vX.Y.Z --target <full commit SHA> --latest` with the `.exe` and `.exe.sha256`
   (a short SHA is refused). Creating the release creates the tag, which starts the macOS workflow;
   it attaches the `.dmg` / `.zip` to the release when done.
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
6. Check that the release's `.exe` digest matches the local `.sha256`.
