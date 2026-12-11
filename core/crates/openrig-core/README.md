# `openrig-core`

Hardware-agnostic desktop core for **OpenRig** applications (**OpenRig for ToneX One**, **OpenRig for POD HD Pro**, and future guitar processor editors).

Contains **zero** hardware- or pedal-specific logic. When you improve the shared platform (audio engine, updater, theme, support wall, window state, keyboard shortcuts), every OpenRig app gets the update automatically — each target app only adds its pedal-specific modules.

## Architecture

```text
openrig-audio  (WASAPI Exclusive / IAudioClient3 + lock-free SPSC + PI Catmull-Rom resampler)
      ▲
openrig-core   (RigModule shell, dark theme, Audio Panel UI, GitHub auto-updater, askit.fun support wall,
      ▲         single-instance guard, window state, atomic storage + SHA-256, generic KeyMap<T>)
      │
      ├── OpenRig for ToneX One  (adds ToneX MIDI/DSP, NAM/IR, SDP flasher, TONE3000)
      ├── OpenRig for POD HD Pro (adds POD HD USB protocol, amp/cab/FX blocks, Variax)
      └── Any future pedal       (implement `RigModule` + supply `AppMeta` & `RigAudioProfile`)
```

## Included Modules

| Module | Purpose |
| :--- | :--- |
| `meta` | `AppMeta`, `CreditEntry`, `WelcomeCreditLink` — product name, repo slug, credits, storage paths |
| `shell` | `RigModule` trait, `CoreShell` services, `run_app<R>()` entry point, top-bar & footer chrome |
| `theme` | Shared OpenRig dark palette (`BG`, `PANEL`, `CARD`, `CYAN`, `OK`, `WARN`, `ERR`, `HEART`) |
| `widgets` | `section`, `card`, `status_badge`, `paint_heart`, `paint_scrolling_text`, `row` / `row_with` |
| `views::audio_panel` | Drop-in PC Audio Monitor & USB Re-Amp Routing UI backed by `openrig-audio` |
| `updater` + `views::updater` | Zero-dep GitHub Releases auto-updater with SHA-256 verification: self-swap on Windows, `.app` install on macOS, source rebuild on Linux, `PackageInstaller` on Android |
| `support` + `views::support` | One-time welcome card, top-bar heart button, askit.fun shout-outs wall & About/Credits |
| `key_map` | Generic `KeyMap<T>` keyboard shortcut learning, persistence, and egui context lookup |
| `store` | Atomic per-user storage helpers + pure-Rust SHA-256 (`sha256_bytes`, `sha256_hex`) |
| `single_instance` | Windows named-mutex guard + focus-existing-window helper |
| `window_state` | Persisted window geometry (`x`, `y`, `width`, `height`, `maximized`) |
| `platform` | `open_url`, `open_folder` for every OS; `platform::http` (`http_get`, `download_to_file`, `Download`) on Android |
| `files` (feature `files`) | Non-blocking file dialogs: `request` / `take_results` / `finish_save`; rfd on desktop, the Storage Access Framework on Android |
| `android` (Android only) | `run_app_android<R>(app)`: the same `RigModule` on Android (storage, logcat + `crash.log`, system-bar insets, Back, keep-screen-on, the app's files in the Files app); module docs list the manifest entries and Java sources the APK needs |

## Building a New OpenRig App (Zero ToneX Code)

See [`examples/minimal_rig.rs`](examples/minimal_rig.rs) for a complete runnable standalone OpenRig Core app (~100 lines) with no pedal-specific dependencies.
