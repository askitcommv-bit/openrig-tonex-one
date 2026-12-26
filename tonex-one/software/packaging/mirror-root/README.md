# OpenRig for ToneX One

Open-source desktop rig editor and bare-metal **Neural Amp Modeler (NAM) A2-Lite** firmware for the **IK Multimedia TONEX ONE** and the full-size **TONEX Pedal**, by **[askit.fun](https://askit.fun)**.

**❤️ [Support OpenRig](https://askit.fun/openrig/support/)**: OpenRig is free, with no ads and no tracking. If it's useful to you, a contribution keeps the app and the firmware going.

**📖 [User guide and manual](https://askit.fun/openrig/tonex-one/#pedal-guide)**: footswitch modes, ALT functions, what the lights mean, the looper, Pedalboard mode, MIDI and the app, with a page for each ([Footswitch](https://askit.fun/openrig/tonex-one/#pg-footswitch) · [Lights](https://askit.fun/openrig/tonex-one/#pg-lights) · [Looper](https://askit.fun/openrig/tonex-one/#pg-looper) · [Pedalboard](https://askit.fun/openrig/tonex-one/#pg-pedalboard) · [MIDI](https://askit.fun/openrig/tonex-one/#pg-midi) · [The app](https://askit.fun/openrig/tonex-one/#pg-app)).

**🎛️ [SysEx controller protocol](tonex-one/nam-a2/docs/sysex-protocol.md)**: for building controllers that plug into the pedal's USB port (footswitch boards, touchscreens, scripts): presets with names, parameters, effect blocks, tuner, meters and looper, stable across firmware updates. Every effect and its settings are in [`sysex-catalog.json`](tonex-one/nam-a2/docs/sysex-catalog.json).

> [!CAUTION]
> **USE ENTIRELY AT YOUR OWN RISK — NO WARRANTY, NO LIABILITY**
>
> This repository contains unofficial, third-party desktop software and custom bare-metal hardware firmware. By downloading, building, flashing, or running anything from this repository, **you assume 100% of the risk**:
>
> - **Hardware & Flash Risk**: Flashing custom firmware to your pedal can fail, corrupt flash memory, cause loss of presets/settings, void your manufacturer warranty, or render your device inoperable ("bricked"). Always make and safely store a full factory flash backup (Step 2 in the app's Firmware tab) before writing to flash.
> - **Audio & Equipment Safety**: Real-time DSP, software bugs, or misconfigured levels can produce unexpected loud audio spikes. Always check output, headphone, and monitor volume levels before connecting headphones, studio monitors, or amplifiers.
> - **No Warranty & Zero Liability**: All software, firmware, source code, binaries, and documentation in this repository are provided **"AS IS"**, without warranty of any kind, express or implied (including merchantability, fitness for a particular purpose, or non-infringement). In no event shall **askit.fun**, the repository owner, or any contributors be liable for any claim, hardware damage, bricked devices, data/preset loss, voided warranties, hearing or equipment damage, or any other direct, indirect, incidental, special, or consequential damages arising out of or in connection with the use or inability to use this repository.
> - **No Affiliation**: This is an independent open-source project and is **not** affiliated with, endorsed by, or supported by IK Multimedia. All product names and trademarks are the property of their respective owners.

## Supported pedals

- **TONEX ONE**: everything below.
- **TONEX Pedal (full-size)**, new in v1.5.16: the same app, presets and effects, played from its 5 knobs, PARAMETER encoder, display, both footswitches and DIN MIDI. Step 1 boots OpenRig from IK's firmware in one click, and Install and Restore Stock work as on the ONE. Hold footswitch B while powering up to reach the pedal's loader mode at any time (wired in hardware), so your own backup can always go back. Tested on both board versions; thanks to the testers in [#32](https://github.com/askitcommv-bit/openrig-tonex-one/issues/32).
- **TONEX ONE Plus** and other models: not supported.

Two pedals at once: start OpenRig twice, and each window takes its own pedal.

## Download

Get the latest version from **[Releases](https://github.com/askitcommv-bit/openrig-tonex-one/releases/latest)**.

**Windows**
- `OpenRig-for-ToneX-One-v1.6.2.exe`
- `OpenRig-for-ToneX-One-v1.6.2.exe.sha256`

**macOS 11 or later (experimental)**: one universal app for Apple Silicon and Intel, built on GitHub's Mac runners. It is attached to the release a few minutes after it's published.
- `OpenRig-for-ToneX-One-v1.6.2-macOS.dmg` (or `.zip`), each with a `.sha256`
- The app isn't notarized yet, so macOS refuses it the first time: open **System Settings -> Privacy & Security** and click **Open Anyway** once. The `.dmg` has a "Read Me First" with the steps.

You might also need to run this command after you have allowed it in security settings;

```bash
xattr -cr "/Applications/OpenRig for ToneX One.app"
```

**Android 10 or later (arm64-v8a)**: full app with phone and tablet layouts, USB-C / USB-OTG connection to the ToneX One pedal, Bluetooth LE MIDI for wireless controllers (such as M-VAVE Chocolate or OpenRig BT Midi on another device - USB-C still connects the pedal to the app), TONE3000 browser, AAudio DI looper/monitor, USB firmware Step 1 RAM boot + Steps 2/3 over USB MIDI, and in-app SHA-256 verified updates.
- `OpenRig-for-ToneX-One-v1.6.2.apk`
- `OpenRig-for-ToneX-One-v1.6.2.apk.sha256`

**Linux**: build from source (below).

The app has a built-in updater: it checks this repository's releases and verifies the SHA-256 checksum before it installs anything. On Linux it fetches the release and rebuilds from your source folder.

### Build Provenance & Code Signing

The Windows and macOS files (`.exe`, `.dmg` and `.zip`) are built by GitHub Actions and carry cryptographic SLSA build provenance attestations (`actions/attest-build-provenance`). Releases before v1.6.0 may not carry them. Verify an asset with the GitHub CLI:

```sh
gh attestation verify <file> --repo askitcommv-bit/openrig-tonex-one
```

The Windows file has no Authenticode signature yet, so SmartScreen or Smart App Control may show a prompt or block it. See the [Code signing policy](CODE_SIGNING_POLICY.md) for scope, roles, and verification details.

## Highlights

- **150 Presets, 1 ms** — 50 banks of three presets with names and search, and about 1.0 ms from input to output with one NAM capture playing (measured on a TONEX ONE, new in v1.6.0).
- **14-Block Freely Reorderable Signal Chain** — Drag & drop any block, right-click to **Copy / Paste** effects across presets, and freely **reassign any of the 10 FX slots** to Dynamics, Pitch/Octave, Filter/Wah, Drive, EQ, Mod 1, Mod 2/Rotary, Delay, or Reverb.
- **Dual Amp & Dual Cab Studio** — Run real-time **NAM A2-Lite** neural captures (`.nam` / `.namb`) or **16 built-in 2×-oversampled tube & bass amp models**, paired with custom `.wav` IRs or **16 cabinets with an interactive Dual-Mic Studio**.
- **2-Path Parallel Split & Merge** — Y-Split or Frequency Crossover routing with Path A/B Level, Stereo Pan, Phase 180°, and Blend.
- **Click-Free Preset Changes and Knob Sweeps** — Presets that share a capture change around it while it plays on; others cross over once the new capture is ready. Knobs and expression pedals glide without zipper noise (new in v1.6.2).
- **Nine Delays, Twin Echo Included** — Two echoes in a row, the second repeating the first, so a few notes bloom into a dense, reverb-like pattern (new in v1.6.2; on the TONEX Pedal from firmware v1.4.17).
- **Gapless Trails & Extended Footswitch Cycle** — Delay/reverb trails across preset switches, A/B, Stomp, and 2–16 slot Extended Cycle with 4-LED bank colors and long-press chromatic tuner.
- **Low-Latency PC Audio Mirroring & Dry DI Looper (Windows)** — WASAPI Exclusive / `IAudioClient3` Shared monitoring with live Monitor Volume (`-24` to `+24 dB` soft-limited), USB Re-Amp send, and built-in PC Dry DI Riff Looper.
- **Starter Pack: a Ready Setlist of NAM Captures** - Eighteen well-known full-rig captures from TONE3000, clean to metal and bass (six banks of three on the TONEX Pedal), with fitting effects and levels matched: as a setlist of their own, or, on firmware with 150 slots, into free banks of the setlist you have open. Find it in the **TONEX Setlists** panel: **... menu -> Starter pack... (TONE3000)**. It downloads with your own TONE3000 sign-in (nothing is shipped with the app); then **Push to Pedal**.
- **Built-In TONE3000 Browser & 3-Step Reversible Firmware Installer** — Try the firmware in RAM first, back up your factory flash before writing, and restore anytime.
- **Precision Controls** — Mouse-wheel smallest-step fine-tuning on every hovered slider, plus keyboard & MIDI CC/footswitch mapping.
- **Eight Classic-Pedal Compressors with Live Meters** — Opto, VCA Studio, Dyna, Ross, Blend, CS-3, FET and Squeezer, voiced after the pedals they're named for, with a live Gain bar and In / Out meters on the card.
- **Auto-Save on the Pedal** — Edits made with the pedal's knobs or a controller plugged into it are saved on their own at the next quiet moment (tap ALT 5 times to turn it on or off). OpenRig takes them in when it next connects.
- **See What's Unsaved** — Changed blocks and settings are marked in red, with the saved value shown on each slider.
- **Fits Smaller Screens** — On short screens the chain switches to compact tiles. Drag the line under the chain to share the height, fold the preset panel away, and zoom with Ctrl − / + / 0.
- **Pedal Knobs Everywhere** — Bass / Mid / Treble also drive the 3-band and 10-band EQs.

## Repository Layout

- [`tonex-one/software/`](tonex-one/software/) - Rust / `egui` desktop & Android editor (`OpenRig for ToneX One`)
- [`tonex-one/nam-a2/`](tonex-one/nam-a2/) - Bare-metal Cortex-M7 (`i.MX RT1061`) NAM A2-Lite DSP, USB Audio & USB-MIDI firmware (`FW v1.4.18` for ToneX One, TONEX Pedal & TONEX ONE+)
- [`core/`](core/) - Shared hardware-agnostic Rust crates (`openrig-core`, `openrig-audio`, `openrig-midi`, `openrig-usb`, `openrig-fx`, `openrig-nam`, `pod-tone3000`)

## Build from Source

### Windows

```bash
cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
```

Optional: set `TONE3000_PUBLISHABLE_KEY=t3k_pub_...` at build time to pre-configure the TONE3000 community browser.

### macOS

The release build comes from the **macOS build** workflow (`.github/workflows/macos.yml`), which runs on every `v*` tag and can be started by hand under **Actions**. To build on your own Mac:

```bash
sh tonex-one/software/scripts/package-macos.sh
```

It builds both architectures, merges them into one universal `OpenRig for ToneX One.app`, and writes the `.dmg` / `.zip` with checksums to `tonex-one/software/dist/`. Details: [`tonex-one/software/packaging/macos/README.md`](tonex-one/software/packaging/macos/README.md).

### Linux (Experimental / Untested — Build from Source)

> [!WARNING]
> **Linux support is experimental and UNTESTED on real Linux desktop hardware.** It has been compile-checked on `x86_64-unknown-linux-gnu`, but runtime behavior (including Wayland/X11 UI, ALSA USB-MIDI, and `/dev/hidraw*` NXP SDP firmware booting) has **not** been tested on a physical Linux system. Build and run entirely at your own risk, and always back up your factory flash before flashing.

Because Linux distributions vary widely, prebuilt Linux binaries are not provided—compile natively for your distro instead:

1. **Install Rust and minimal build dependencies** (uses `xdg-portal` for native file dialogs and `curl` for HTTPS, so no GTK3 or OpenSSL dev headers are required; D-Bus headers are for the optional Secret Service keyring used by TONE3000 sign-in):
   - **Debian / Ubuntu**:
     ```bash
     sudo apt install build-essential pkg-config libasound2-dev libdbus-1-dev curl
     ```
   - **Fedora**:
     ```bash
     sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel dbus-devel curl
     ```
   - **Arch Linux**:
     ```bash
     sudo pacman -S base-devel pkgconf alsa-lib dbus curl
     ```
2. **Build** (optional smoke: `cargo test --manifest-path core/Cargo.toml -p pod-tone3000` first):
   ```bash
   cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
   ```
3. **Add it to your applications menu** (optional). `cargo build` only compiles the binary, so the desktop menu doesn't list it yet. Run this from the repo root to install the binary, icon and menu entry for your user (no `sudo` needed). Run it again after each rebuild:
   ```bash
   sh core/packaging/linux/install.sh --binary tonex-one/software/target/release/tonex-one-software --id openrig-tonex-one --name "OpenRig for ToneX One" --comment "Editor for the ToneX One pedal, by askit.fun" --icon tonex-one/software/assets/logo/icon-512.png
   ```
   To remove it later: `sh core/packaging/linux/install.sh --id openrig-tonex-one --uninstall`.
4. **Launch the app**: open **OpenRig for ToneX One** from your applications menu, or run it from a terminal:
   ```bash
   ~/.local/bin/openrig-tonex-one
   ```
   Skipped step 3? Run the build directly from the repo root instead: `./tonex-one/software/target/release/tonex-one-software`.
   Later updates are one click: when the app shows a new version, **Update & Rebuild** rebuilds it from this folder in the background, then **Restart to update**.
5. **Optional `udev` rule for Firmware Step 1 (NXP SDP RAM boot without `sudo`)**. One command writes the rule and reloads udev (asks for your password once):
   ```bash
   sh core/packaging/linux/install.sh --id openrig-tonex-one --udev 1fc9:0135
   ```

**Current Linux feature notes:**
- **Included (untested on real hardware)**: Full `egui` Wayland/X11 editor, ALSA USB-MIDI pedal control (`midir`), `.nam` / `.wav` IR uploads, preset/setlist management, TONE3000 community browser (sign-in via `xdg-open` + PKCE; token in freedesktop Secret Service when available), update check (`curl`), Step 1 RAM boot (`/dev/hidraw*`), and Step 2/3 Backup & Install (USB-MIDI SysEx).
- **Firmware recovery**: if Step 3 is interrupted, hold the stomp while plugging USB-C to force mask-ROM Serial Download Mode (VID `1fc9:0135`) and use Step 1 / Restore — see `tonex-one/nam-a2/docs/pedal-guide.md` (SDP mode).
- **WSL2**: the editor builds and runs under WSLg. With the pedal attached through `usbipd-win`, the stock WSL kernel (6.6.x) has USB audio and `/dev/hidraw*`, but it is built without the ALSA sequencer (`CONFIG_SND_SEQUENCER`), so `midir` finds no MIDI ports and the editor can't talk to the pedal. Use the Windows build for hardware, or a custom WSL kernel with the sequencer enabled.
- **Windows and macOS only for now**: Built-in PC Audio Mirroring (`openrig-audio` WASAPI) and PC Dry DI Looper. Once flashed, the ToneX One pedal itself is a class-compliant USB Audio + USB MIDI device and can be routed directly via PipeWire, JACK, or ALSA.

### Android

The Android APK is built without Gradle using the Android SDK tools and `cargo-ndk` (Windows PowerShell, PowerShell 7 on macOS/Linux):

1. Install the Android SDK (build-tools, platform 35+), NDK r26+, JDK 17+ (21 recommended), `rustup target add aarch64-linux-android`, and `cargo install cargo-ndk`.
2. From the repository root, run:
   ```powershell
   pwsh core/packaging/android/build-apk.ps1 -App tonex-one/software/app -AllowNoKey
   ```
   Add `-Install` to install directly onto a connected ADB device, or drop `-AllowNoKey` with `TONE3000_PUBLISHABLE_KEY` set to pre-configure TONE3000. Full signing and setup details: [`core/packaging/android/README.md`](core/packaging/android/README.md).

### Core Unit Tests

```bash
cargo test --manifest-path core/Cargo.toml -p openrig-audio -p openrig-core -p openrig-midi -p openrig-fx -p openrig-nam
```

## Credits & License

- **Neural Amp Modeler (NAM)** — Steven Atkinson ([github.com/sdatkinson/neural-amp-modeler](https://github.com/sdatkinson/neural-amp-modeler), MIT)
- **TONE3000 Embedded** — Embedded A2 engines & community tone library ([github.com/tone-3000/embedded](https://github.com/tone-3000/embedded), MIT)
- **egui / eframe**, **midir**, **rfd**, **serde**, **windows-rs**, **anyhow**, and **Teensyduino `imxrt.h`**

Released under the [MIT License](LICENSE) — provided **"AS IS"** with no warranty or liability of any kind. Use entirely at your own risk.
