# `openrig-audio`

Modular ultra-low-latency cross-device audio router built for **OpenRig for ToneX One** and **OpenRig for POD HD Pro**.

Routes audio between a USB guitar processor and **any** audio output/input device connected to the computer at ASIO4ALL-class latency — with zero third-party audio drivers and zero proprietary SDK dependencies (`MIT OR Apache-2.0`).

## Architecture

- **`backend::wasapi`** — Native Windows low-latency engine supporting:
  - **WASAPI Exclusive (Event-Driven):** Direct hardware DMA buffers (`32–128` samples), automatic PCM/Float format negotiation (`F32`, `I24In32`, `I32`, `I24Packed`, `I16`), and `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` recovery.
  - **WASAPI Low-Latency Shared (`IAudioClient3`):** Minimum hardware engine period on Windows 10/11 while keeping YouTube/Spotify/DAWs audible.
  - **MMCSS `"Pro Audio"`** real-time scheduling on dedicated capture & render threads.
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
