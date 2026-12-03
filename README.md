# OpenRig for ToneX One

Open-source desktop rig editor and bare-metal **Neural Amp Modeler (NAM) A2-Lite** firmware for the **IK Multimedia TONEX ONE** pedal, by **[askit.fun](https://askit.fun)**.

> [!CAUTION]
> **USE ENTIRELY AT YOUR OWN RISK — NO WARRANTY, NO LIABILITY**
>
> This repository contains unofficial, third-party desktop software and custom bare-metal hardware firmware. By downloading, building, flashing, or running anything from this repository, **you assume 100% of the risk**:
>
> - **Hardware & Flash Risk**: Flashing custom firmware to your pedal can fail, corrupt flash memory, cause loss of presets/settings, void your manufacturer warranty, or render your device inoperable ("bricked"). Always make and safely store a full factory flash backup (Step 2 in the app's Firmware tab) before writing to flash.
> - **Audio & Equipment Safety**: Real-time DSP, software bugs, or misconfigured levels can produce unexpected loud audio spikes. Always check output, headphone, and monitor volume levels before connecting headphones, studio monitors, or amplifiers.
> - **No Warranty & Zero Liability**: All software, firmware, source code, binaries, and documentation in this repository are provided **"AS IS"**, without warranty of any kind, express or implied (including merchantability, fitness for a particular purpose, or non-infringement). In no event shall **askit.fun**, the repository owner, or any contributors be liable for any claim, hardware damage, bricked devices, data/preset loss, voided warranties, hearing or equipment damage, or any other direct, indirect, incidental, special, or consequential damages arising out of or in connection with the use or inability to use this repository.
> - **No Affiliation**: This is an independent open-source project and is **not** affiliated with, endorsed by, or supported by IK Multimedia. All product names and trademarks are the property of their respective owners.

## Download (Windows)

Download the latest Windows executable and checksum from **[Releases](https://github.com/askitcommv-bit/openrig-tonex-one/releases/latest)**:

- `OpenRig-for-ToneX-One-v1.2.31.exe`
- `OpenRig-for-ToneX-One-v1.2.31.exe.sha256`

The Windows app also includes a built-in GitHub updater that checks `askitcommv-bit/openrig-tonex-one` releases and verifies SHA-256 checksums before updating.

## Highlights

- **14-Block Freely Reorderable Signal Chain** — Drag & drop any block, right-click to **Copy / Paste** effects across presets, and freely **reassign any of the 10 FX slots** to Dynamics, Pitch/Octave, Filter/Wah, Drive, EQ, Mod 1, Mod 2/Rotary, Delay, or Reverb.
- **Dual Amp & Dual Cab Studio** — Run real-time **NAM A2-Lite** neural captures (`.nam` / `.namb`) or **16 built-in 2×-oversampled tube & bass amp models**, paired with custom `.wav` IRs or **16 cabinets with an interactive Dual-Mic Studio**.
- **2-Path Parallel Split & Merge** — Y-Split or Frequency Crossover routing with Path A/B Level, Stereo Pan, Phase 180°, and Blend.
- **Gapless Trails & Extended Footswitch Cycle** — Delay/reverb trails across preset switches, A/B, Stomp, and 2–16 slot Extended Cycle with 4-LED bank colors and long-press chromatic tuner.
- **Low-Latency PC Audio Mirroring & Dry DI Looper (Windows)** — WASAPI Exclusive / `IAudioClient3` Shared monitoring with live Monitor Volume (`-24` to `+24 dB` soft-limited), USB Re-Amp send, and built-in PC Dry DI Riff Looper.
- **Built-In TONE3000 Browser & 3-Step Reversible Firmware Installer** — Try the firmware in RAM first, back up your factory flash before writing, and restore anytime.
- **Precision Controls** — Mouse-wheel smallest-step fine-tuning on every hovered slider, plus keyboard & MIDI CC/footswitch mapping.

## Repository Layout

- [`tonex-one/software/`](tonex-one/software/) — Rust / `egui` desktop editor (`OpenRig for ToneX One`)
- [`tonex-one/nam-a2/`](tonex-one/nam-a2/) — Bare-metal Cortex-M7 (`i.MX RT1061`) NAM A2-Lite DSP, USB Audio & USB-MIDI firmware (`FW v1.2.14`)
- [`core/`](core/) — Shared hardware-agnostic Rust crates (`openrig-core` and `openrig-audio`)

## Build from Source

### Windows

```bash
cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
```

Optional: set `TONE3000_PUBLISHABLE_KEY=t3k_pub_...` at build time to pre-configure the TONE3000 community browser.

### Linux (Experimental / Untested — Build from Source)

> [!WARNING]
> **Linux support is experimental and UNTESTED on real Linux desktop hardware.** It has been compile-checked on `x86_64-unknown-linux-gnu`, but runtime behavior (including Wayland/X11 UI, ALSA USB-MIDI, and `/dev/hidraw*` NXP SDP firmware booting) has **not** been tested on a physical Linux system. Build and run entirely at your own risk, and always back up your factory flash before flashing.

Because Linux distributions vary widely, prebuilt Linux binaries are not provided—compile natively for your distro instead:

1. **Install Rust and minimal build dependencies** (uses `xdg-portal` for native file dialogs and `curl` for HTTPS, so no GTK3 or OpenSSL dev headers are required):
   - **Debian / Ubuntu**:
     ```bash
     sudo apt install build-essential pkg-config libasound2-dev curl
     ```
   - **Fedora**:
     ```bash
     sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel curl
     ```
   - **Arch Linux**:
     ```bash
     sudo pacman -S base-devel pkgconf alsa-lib curl
     ```
2. **Build and run**:
   ```bash
   cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
   ./tonex-one/software/target/release/tonex-one-software
   ```
3. **Optional `udev` rule for Firmware Step 1 (NXP SDP RAM boot without `sudo`)**:
   Create `/etc/udev/rules.d/99-openrig-tonex-one.rules`:
   ```udev
   SUBSYSTEM=="hidraw", ATTRS{idVendor}=="1fc9", ATTRS{idProduct}=="0135", MODE="0666"
   ```
   Then reload:
   ```bash
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```

**Current Linux feature notes:**
- **Included (untested)**: Full `egui` Wayland/X11 editor, ALSA USB-MIDI pedal control (`midir`), `.nam` / `.wav` IR uploads, preset/setlist management, TONE3000 browser & update check (`curl`), Step 1 RAM boot (`/dev/hidraw*`), and Step 2/3 Backup & Install (USB-MIDI SysEx).
- **Windows-only for now**: Built-in PC Audio Mirroring (`openrig-audio` WASAPI) and PC Dry DI Looper. Once flashed, the ToneX One pedal itself is a class-compliant USB Audio + USB MIDI device and can be routed directly via PipeWire, JACK, or ALSA.

### macOS (Apple Silicon & Intel — Build from Source)

> [!WARNING]
> **macOS support is experimental.** Always make and safely store a full factory flash backup (Step 2 in the app's Firmware tab) before writing custom firmware to flash.

1. **Install Rust & Xcode Command Line Tools**:
   ```bash
   xcode-select --install
   ```
2. **Build and run directly**:
   ```bash
   cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
   ./tonex-one/software/target/release/tonex-one-software
   ```
3. **Or package a native `.app` bundle** (`dist/OpenRig for ToneX One.app` with `Info.plist` and `AppIcon.icns`):
   ```bash
   ./scripts/package-macos.sh
   open "dist/OpenRig for ToneX One.app"
   ```
4. **macOS Permissions for Firmware Step 1 (NXP SDP RAM boot via USB HID)**:
   If macOS blocks opening the ToneX One SDP bootloader (`VID 1FC9:PID 0135`), allow `OpenRig for ToneX One` (or your Terminal app) under **System Settings → Privacy & Security → Input Monitoring** (and **USB Accessories / USB Access** if prompted), then reconnect USB-C.

**Current macOS feature notes:**
- **Included**: Native Cocoa `egui` editor & file dialogs (`rfd`), CoreMIDI USB-MIDI pedal control (`midir`), `.nam` / `.wav` IR uploads, preset/setlist management, TONE3000 OAuth PKCE & community browser (`curl` + `open`), per-user storage in `~/Library/Application Support/OpenRig for ToneX One`, Step 1 RAM boot (`hidapi` IOKit), and Step 2/3 Backup & Install (USB-MIDI SysEx).
- **Audio (CoreAudio)**: Built-in Windows WASAPI audio mirroring (`openrig-audio`) and PC Dry DI Looper remain Windows-only for now. Once running Open Firmware, the ToneX One pedal enumerates natively as a class-compliant **CoreAudio** USB audio & MIDI device in macOS Audio MIDI Setup and any DAW.

### Core Unit Tests

```bash
cargo test --manifest-path core/Cargo.toml -p openrig-audio -p openrig-core
```

## Credits & License

- **Neural Amp Modeler (NAM)** — Steven Atkinson ([github.com/sdatkinson/neural-amp-modeler](https://github.com/sdatkinson/neural-amp-modeler), MIT)
- **TONE3000 Embedded** — Embedded A2 engines & community tone library ([github.com/tone-3000/embedded](https://github.com/tone-3000/embedded), MIT)
- **egui / eframe**, **midir**, **rfd**, **serde**, **windows-rs**, **anyhow**, and **Teensyduino `imxrt.h`**

Released under the [MIT License](LICENSE) — provided **"AS IS"** with no warranty or liability of any kind. Use entirely at your own risk.
