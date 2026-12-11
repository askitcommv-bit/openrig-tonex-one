# `openrig-audio`

Modular ultra-low-latency cross-device audio router built for **OpenRig for ToneX One** and **OpenRig for POD HD Pro**.

Routes audio between a USB guitar processor and **any** audio output/input device connected to the computer at ASIO4ALL-class latency — with zero third-party audio drivers and zero proprietary SDK dependencies (`MIT OR Apache-2.0`).

## Architecture

- **`backend::wasapi`** — Native Windows low-latency engine supporting:
  - **WASAPI Exclusive (Event-Driven):** Direct hardware DMA buffers (`32–128` samples), automatic PCM/Float format negotiation (`F32`, `I24In32`, `I32`, `I24Packed`, `I16`), and `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` recovery.
  - **WASAPI Low-Latency Shared (`IAudioClient3`):** Minimum hardware engine period on Windows 10/11 while keeping YouTube/Spotify/DAWs audible.
  - **MMCSS `"Pro Audio"`** real-time scheduling on dedicated capture & render threads.
- **`backend::coreaudio`** — macOS Core Audio HAL IOProcs with per-process buffer sizes, Mach real-time threads and the device's IO workgroup.
- **`backend::alsa`** — Linux (feature `alsa`, on by default):
  - **Direct `hw:` devices:** 64-frame periods (2 periods in *Direct hardware*, 3 in *Low-Latency*), mmap access where offered, native `F32` / `S32` / `S24_3LE` / `S16` with an automatic `plughw:` fallback for anything else, poll-driven worker threads (no extra callback thread), and in-place xrun recovery that never sleeps.
  - **PipeWire / PulseAudio** through ALSA's plugins (`default`, `pipewire`, `pulse` endpoints) for desktop use. When the sound server holds a card (`EBUSY`), the stream goes through PipeWire, else PulseAudio, aimed at the same device (found with `pactl`), and the status note says so.
  - **Loopback** of what Linux plays, through the server's monitor of the output.
  - **`SCHED_FIFO`** worker threads: directly (root, `CAP_SYS_NICE`, an `rtprio` limit), else through **rtkit** over D-Bus (feature `rtkit`, on by default); without either, a status note explains the `audio` group / `limits.conf` fix.
  - Endpoint ids are stable across reboots and replugging (`hw:CARD=<id>,DEV=<n>`); listing never opens a device, so it takes milliseconds.
  - Testing in WSL (PulseAudio null sink) and on real USB hardware (`usbipd`): [`docs/linux-audio-testing.md`](docs/linux-audio-testing.md).
- **`backend::aaudio`** — Android (API 29+ builds; AAudio exists from API 26):
  - **AAudio in callback mode**, directly from the NDK (`libaaudio.so`, no Oboe, no C++ build): the time-critical copy runs on AAudio's own thread (the one Android raises to `SCHED_FIFO`; an app can't do that for its own threads), and the worker threads (nice -19, "urgent audio") keep a lock-free ring topped up.
  - **Low-latency performance mode**, and **exclusive (MMAP) access** when Exclusive is picked and Android grants it. What was really granted is read back and shown, because Android quietly gives less.
  - **A latency tuner** like Oboe's: "Auto (Lowest)" starts with two bursts in AAudio's buffer and one callback's worth in our ring, and grows either only when a glitch shows it's needed (AAudio's xrun count, or a callback that found the ring short).
  - **Devices from `AudioManager`** through JNI on system classes (no Java helper), with **stable endpoint ids** (`usb:ToneX One`, `speaker`, ...) that survive replugging, unlike AAudio's ids. USB devices are named after the device (`ToneX One (USB)`), Bluetooth ones are flagged, voice-only devices are left out.
  - **Unplugging or re-routing** arrives on AAudio's error callback: the stream reports `StreamLost` and the router reopens it.
  - **Microphone permission**: `openrig_audio::android::{record_permission, request_record_permission, open_app_settings}`. Every capture needs it, also from a USB interface. Live counters per stream: `CaptureStream::stats()` / `RenderStream::stats()`.
  - Measured with [`tools/android-audio-probe`](../../tools/android-audio-probe/README.md).
- **`ringbuf`** — Lock-free SPSC stereo ring buffer (zero mutexes, zero allocations in audio callbacks).
- **`resampler`** — 4-point Catmull-Rom cubic fractional resampler + PI clock-drift controller (~0.04 ms algorithmic latency), handling both nominal rate conversion (`44.1 <-> 48 <-> 96 kHz`) and quartz crystal drift (`±ppm`) seamlessly.
- **`router` / `bridge`** — Generic `AudioRouteHandle` (`Source -> Destination`) and high-level `DualRigBridge` parameterized by `RigAudioProfile`.

## Drop-in Usage in OpenRig for POD HD Pro

1. Copy `crates/openrig-audio` into your workspace (or reference it via path/git in `Cargo.toml`).
2. Start a `DualRigBridge` with `RigAudioProfile::pod_hd_pro()`:

```rust
use openrig_audio::{
    DualRigBridge, DualRigConfig, LatencyMode, BufferPreference, RigAudioProfile,
};

let profile = RigAudioProfile::pod_hd_pro();
let outputs = DualRigBridge::list_pc_outputs(&profile);

let mut cfg = DualRigConfig::default();
cfg.listen_enabled = true;
cfg.output_device_id = outputs.first().map(|d| d.id.clone());
cfg.latency_mode = LatencyMode::Exclusive; // or LatencyMode::SharedLowLatency
cfg.buffer_preference = BufferPreference::AutoLowest;

let bridge = DualRigBridge::start(profile, cfg);

// Read live telemetry & lock-free peak meters in your UI loop:
let tel = bridge.telemetry();
println!("Monitor: {}", tel.monitor.summary_line());
let (in_peak, out_peak) = bridge.peaks();
```

## Generic Route Usage (Any Input -> Any Output)

For arbitrary audio routing outside a rig profile, use `AudioRouteHandle` directly:

```rust
use openrig_audio::{
    AudioRouteHandle, EndpointSelector, LatencyMode, RouteConfig, RoutePolicy,
};

let route = AudioRouteHandle::start(
    RouteConfig {
        enabled: true,
        source: Some(EndpointSelector::MatchName(vec!["POD HD Pro".into()])),
        destination: Some(EndpointSelector::DefaultDevice),
        mode: LatencyMode::SharedLowLatency,
        ..Default::default()
    },
    RoutePolicy::default(),
);
```

## Using it in an Android app

The API is the same as on desktop. What an Android app adds:

1. **Manifest:** `<uses-permission android:name="android.permission.RECORD_AUDIO" />` (and
   `<uses-feature android:name="android.hardware.microphone" android:required="false" />`, so
   tablets without a mic can install it). Every capture needs it, also from a USB interface.
2. **Asking for it:** the first capture that finds the permission missing shows Android's prompt
   (once per run) and fails with a message saying so; the app's next attempt opens. To ask
   earlier (at launch, say), call `openrig_audio::android::request_record_permission()` from a
   background thread once the window is up, and poll `record_permission_granted()`. Under
   android-activity the prompt goes through its activity; elsewhere, register one first with
   `unsafe { openrig_audio::android::set_activity(app.activity_as_ptr()) }`.
   For a note next to the audio features, `record_permission()` says `Granted`, `NotAsked` or
   `Declined` (asked this run, not granted); after two refusals Android stops prompting, so offer
   `open_app_settings()` (the app's page in Android's settings).
3. **Off the UI thread:** opening streams goes through AAudio and can take 50–150 ms; do it on a
   worker thread, as on desktop. Listing devices is one quick JNI call.
4. **Endpoint ids** are stable keys (`usb:<device name>`, `speaker`, `wired`, `bt:<name>`). A
   saved id finds the device again after replugging. USB devices are named `<device name> (USB)`,
   so `EndpointSelector::MatchName` and `RigAudioProfile` needles keep working.
5. **In the background** Android silences capture unless the app runs a foreground service of
   type `microphone` (Android 14+: also the `FOREGROUND_SERVICE_MICROPHONE` permission).
6. **Exclusive** (`LatencyMode::Exclusive`) asks for AAudio's MMAP path. Where Android grants it,
   no other app (system sounds included) can use the device meanwhile. Where it doesn't, the
   stream runs shared, and `StreamInfo::fallback_reason` says so.

Measuring a device: [`tools/android-audio-probe`](../../tools/android-audio-probe/README.md).

## Cargo features

| Feature | Default | What it does |
|---|---|---|
| `alsa` | on | The Linux ALSA backend. Needs `libasound2-dev` (Debian/Ubuntu), `alsa-lib-devel` (Fedora) or `alsa-lib` (Arch) and `pkg-config` to build. Without it, Linux builds get a stub that lists no devices and says why. |
| `rtkit` | on | Real-time priority through rtkit when `SCHED_FIFO` isn't allowed directly. Needs `libdbus-1-dev` / `dbus-devel` / `dbus` to build. Implies `alsa`. |

Both only affect Linux; Windows, macOS and Android builds ignore them. Android needs no feature: AAudio is a system library. A Linux CI machine without the ALSA and D-Bus headers builds and tests with `cargo test -p openrig-audio --no-default-features`.

## Checking a machine

```text
cargo run --release -p openrig-audio --example audio_check -- list
cargo run --release -p openrig-audio --example audio_check -- tone [OUT]
cargo run --release -p openrig-audio --example audio_check -- loop IN OUT
cargo run --release -p openrig-audio --example audio_check -- roundtrip [OUT] [--in IN]
```

`roundtrip` plays noise bursts and finds them again in the recording by cross-correlation, so it measures the real app-to-app latency (with `--in`, through a loop cable; without, through the sound server's monitor of the output). The hardware tests run with `cargo test -p openrig-audio -- --ignored --nocapture` on Windows and Linux.
