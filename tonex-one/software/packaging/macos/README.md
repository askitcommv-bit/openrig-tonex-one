# macOS build

OpenRig for ToneX One runs on macOS 11 or later as one universal app (Apple Silicon + Intel).
The pedal needs no driver: its firmware is a class-compliant USB Audio 1.0 + USB-MIDI device.

## Files

| File | What it is |
|---|---|
| `../../scripts/package-macos.sh` | Builds both architectures, merges them with `lipo`, assembles `OpenRig for ToneX One.app`, signs it, and writes `dist/OpenRig-for-ToneX-One-v<version>-macOS.{dmg,zip}` with a `.sha256` for each. Run it on a Mac or a macOS runner. |
| `Info.plist.in` | Bundle metadata (`fun.askit.openrig.tonexone`, microphone usage text, macOS 11 minimum). `@VERSION@` / `@BUILD@` are filled in from `Cargo.toml` and the git commit count. |
| `entitlements.plist` | Hardened-runtime entitlement for Developer ID builds: audio input (the pedal's USB input counts as a microphone). |
| `Read Me First.txt` | Shipped inside the `.dmg`: install and first-launch steps for testers. |
| `github-workflow-macos.yml` | GitHub Actions job. Belongs at `.github/workflows/macos.yml` in the public `openrig-tonex-one` repository, whose root holds `core/` and `tonex-one/software/`. Copy it there when publishing. |

## Building without a Mac

1. Publish the source to the public repository as usual, with the workflow at `.github/workflows/macos.yml`.
2. Run **Actions → macOS build → Run workflow**, or push a `v<version>` tag.
3. The run tests `openrig-audio`, `openrig-core` and the app on macOS, then uploads
   `OpenRig-for-ToneX-One-macOS` (dmg, zip, sha256) as an artifact. On a tag that already has a
   GitHub release, it also attaches those files to the release. That is what the in-app updater
   installs from: on macOS it looks for the `-macOS.zip` asset and its `.sha256`.

The macOS code can be type-checked from Windows without a Mac:

```powershell
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo check --target aarch64-apple-darwin -p tonex-one-software
```

## Signing

- **Default (free):** ad-hoc signed. On first launch macOS refuses to open it; testers click
  **System Settings → Privacy & Security → Open Anyway** once (see `Read Me First.txt`).
  Each new version has a new ad-hoc signature, so macOS asks once more for Keychain access to the
  saved TONE3000 sign-in after an update.
- **Developer ID (Apple Developer Program):** add these repository secrets, and the same workflow
  signs with the hardened runtime, notarizes, and staples. The app then opens with a double-click.
  - `MACOS_CERT_P12_BASE64`
  - `MACOS_CERT_PASSWORD`
  - `MACOS_SIGN_IDENTITY`
  - `APPLE_ID`
  - `APPLE_TEAM_ID`
  - `APPLE_APP_PASSWORD`

`TONE3000_PUBLISHABLE_KEY` as a secret bakes in the TONE3000 key, as `tone3000.key` does for
the Windows build.

## How each platform piece maps

| Feature | Windows | macOS |
|---|---|---|
| Monitor / re-amp audio | WASAPI (`openrig-audio/backend/wasapi.rs`) | Core Audio HAL IOProcs (`openrig-audio/backend/coreaudio/`) |
| DI looper I/O | `pod-device` WASAPI | Core Audio streams via `app/src/di_looper/io.rs` |
| Looper volume row | Windows volume of Speakers (ToneX One) | Hidden: the ToneX One gives macOS no volume control, so the loop plays at the recorded level |
| MIDI | midir → WinMM | midir → CoreMIDI (first client created on the main thread so hot-plug is seen) |
| SDP RAM boot | hid.dll (`sdp/transport/windows.rs`) | IOKit `IOHIDDevice` (`sdp/transport/macos.rs`) |
| HTTP (TONE3000, updater, support wall) | WinHTTP | system `curl` (headers passed through a private file) |
| TONE3000 sign-in vault | DPAPI | login Keychain |
| Self-update | `.exe` swap | `.app` swap from the `-macOS.zip` |
| Data folder | `%APPDATA%\pod-hd-open` | `~/Library/Application Support/pod-hd-open` |
