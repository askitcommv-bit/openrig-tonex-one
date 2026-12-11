# OpenRig for ToneX One on Android (proof of concept)

An APK that runs the OpenRig egui app on an Android tablet, connects to the ToneX One over USB,
shows and switches its presets, follows the footswitch, and checks the link. It is a feasibility
check, not a release: no editing, firmware, audio or TONE3000. Results: [POC-REPORT.md](POC-REPORT.md).

## How it is put together

| Piece | Where | What it does |
|---|---|---|
| Android MIDI port layer | core `openrig-midi` (`src/android.rs`, `android/java/…/OpenRigMidi.java`) | `OsBackend` on Android: `android.media.midi` through JNI and a small Java helper. Generic. |
| Stream framer | core `openrig-midi/src/framer.rs` | Rebuilds whole messages from Android's byte pieces (SysEx split across deliveries). |
| ToneX link | `crates/pod-midi` `TonexMidi::connect_via` | Opens the pedal over any port layer; `connect()` uses it on Android. Protocol unchanged. |
| App | `android/` (`openrig-tonex-android`, `libopenrig_tonex_one.so`) | eframe on `android.app.NativeActivity`: presets, link, link checks, session record. |
| APK | `scripts/build-android.ps1`, `android/AndroidManifest.xml`, `android/res/` | No Gradle: cargo-ndk + aapt2 + javac + d8 + zipalign + apksigner. |

Desktop builds are unchanged: midir stays the port layer on Windows, macOS and Linux, and the
ToneX desktop link still opens its ports through midir directly.

## Build

Needs: Android SDK (build-tools, a platform 29+), NDK r26+, JDK 17+,
`cargo install cargo-ndk`, `rustup target add aarch64-linux-android`. The script finds the SDK
(`ANDROID_HOME`, else `%LOCALAPPDATA%\Android\Sdk`) and the newest NDK r26+ itself.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-android.ps1
```

- Output: `dist\android-poc\OpenRig-for-ToneX-One-v<version>-android-poc.<N>.apk` + `.sha256` in
  the main checkout. `N` is the next free build number (also the APK's `versionCode`); an
  existing build is never overwritten. `-Build N` picks one.
- `-Install [-Device <serial>]` installs it with adb and starts it.
- Release hygiene as on desktop: `--remap-path-prefix` for the workspace, cargo and rustup
  homes; the `.so` and `classes.dex` are scanned for local paths before packaging.
- Signed with the SDK's debug key unless `OPENRIG_ANDROID_KEYSTORE` (+ `_PASS`,
  `OPENRIG_ANDROID_KEY_ALIAS`) is set.
- minSdk 29 (Android 10), targetSdk 34, arm64-v8a, 16 KB page aligned. About 2.3 MB.

A CI draft is in [github-workflow-android.yml](github-workflow-android.yml) (manual runs, not
published).

## Testing with the pedal

The pedal takes the tablet's only USB-C port, so adb over USB is gone while it's plugged in. On
devices with Android 11+ Wireless debugging, use that. MagicUI (HONOR) has no Wireless debugging
and turns `adb tcpip` off when the port switches to host, so the app records everything itself:

1. With the tablet on the PC: install, then arm the automatic run:
   `adb shell "echo 1 > /sdcard/Android/data/fun.askit.openrig.tonexone/files/autorun"`
2. Unplug the PC, plug in the pedal. About 3 s after connecting, the full link check runs
   (setlist x100, flash x1000, switching x40, back to the preset it started on), about 20 s.
3. Press the footswitch: each change shows on screen and in the record.
4. Plug the tablet back into the PC and pull the record:
   `adb pull /sdcard/Android/data/fun.askit.openrig.tonexone/files/poc-log.txt`
   `adb pull /sdcard/Android/data/fun.askit.openrig.tonexone/files/poc-results.jsonl`
5. Remove `autorun` when done.

The link checks only read, apart from selecting presets; the switching check refuses to run while
a preset holds unsaved edits made on the pedal, so the pedal's auto-save never writes.
