# OpenRig for ToneX One

Open-source desktop rig editor and bare-metal **Neural Amp Modeler (NAM) A2-Lite** firmware for the **IK Multimedia TONEX ONE** pedal, by **[askit.fun](https://askit.fun)**.

> **Independent open-source software (MIT)** — not affiliated with or endorsed by IK Multimedia.

## Download

Download the latest signed-checksum Windows executable from **[Releases](https://github.com/askitcommv-bit/openrig-tonex-one/releases/latest)**:

- `OpenRig-for-ToneX-One-v1.2.14.exe`
- `OpenRig-for-ToneX-One-v1.2.14.exe.sha256`

The app also includes a built-in GitHub updater that checks `askitcommv-bit/openrig-tonex-one` releases and verifies SHA-256 checksums before updating.

## Highlights

- **14-Block Freely Reorderable Signal Chain** — Drag & drop any block, right-click to **Copy / Paste** effects across presets, and freely **reassign any of the 10 FX slots** to Dynamics, Pitch/Octave, Filter/Wah, Drive, EQ, Mod 1, Mod 2/Rotary, Delay, or Reverb.
- **Dual Amp & Dual Cab Studio** — Run real-time **NAM A2-Lite** neural captures (`.nam` / `.namb`) or **16 built-in 2×-oversampled tube & bass amp models**, paired with custom `.wav` IRs or **16 cabinets with an interactive Dual-Mic Studio**.
- **2-Path Parallel Split & Merge** — Y-Split or Frequency Crossover routing with Path A/B Level, Stereo Pan, Phase 180°, and Blend.
- **Gapless Trails & Extended Footswitch Cycle** — Delay/reverb trails across preset switches, A/B, Stomp, and 2–16 slot Extended Cycle with 4-LED bank colors and long-press chromatic tuner.
- **Low-Latency PC Audio Mirroring & Dry DI Looper** — WASAPI Exclusive / `IAudioClient3` Shared monitoring with live Monitor Volume (`-24` to `+24 dB` soft-limited), USB Re-Amp send, and built-in PC Dry DI Riff Looper.
- **Built-In TONE3000 Browser & 3-Step Reversible Firmware Installer** — Try the firmware in RAM first, back up your factory flash before writing, and restore anytime.
- **Precision Controls** — Mouse-wheel smallest-step fine-tuning on every hovered slider, plus keyboard & MIDI CC/footswitch mapping.

## Repository Layout

- [`tonex-one/software/`](tonex-one/software/) — Rust / `egui` desktop editor (`OpenRig for ToneX One`, currently `v1.2.14`)
- [`tonex-one/nam-a2/`](tonex-one/nam-a2/) — Bare-metal Cortex-M7 (`i.MX RT1061`) NAM A2-Lite DSP, USB Audio & USB-MIDI firmware (`FW v1.2.6`)
- [`core/`](core/) — Shared hardware-agnostic Rust crates (`openrig-core` and `openrig-audio`)

## Build from Source

### Desktop App (Windows)

```bash
cargo build --release --manifest-path tonex-one/software/Cargo.toml -p tonex-one-software
```

Optional: set `TONE3000_PUBLISHABLE_KEY=t3k_pub_...` at build time to pre-configure the TONE3000 community browser.

### Core Unit Tests

```bash
cargo test --manifest-path core/Cargo.toml -p openrig-audio -p openrig-core
```

## Credits & Licenses

- **Neural Amp Modeler (NAM)** — Steven Atkinson ([github.com/sdatkinson/neural-amp-modeler](https://github.com/sdatkinson/neural-amp-modeler), MIT)
- **TONE3000 Embedded** — Embedded A2 engines & community tone library ([github.com/tone-3000/embedded](https://github.com/tone-3000/embedded), MIT)
- **egui / eframe**, **midir**, **rfd**, **serde**, **windows-rs**, **anyhow**, and **Teensyduino `imxrt.h`**

Released under the [MIT License](LICENSE).
