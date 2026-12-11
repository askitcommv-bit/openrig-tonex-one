# Android proof of concept: report (2026-12-09)

**Verdict: feasible. The pedal link works on Android with the unchanged protocol code and the
unchanged OpenRig UI stack, and the tablet powers the pedal on its own.** Recommended: a
tablet-first port, plan at the end.

Tested on a HONOR Pad 8 (HEY-W09, MagicUI 6.1, Android 12 / API 31, 2000 x 1200, arm64) with the
ToneX One on firmware v1.3.49 (USB `1209:a201`, "OpenToneX ToneX One"), APK
v1.4.77-android-poc.3. Two sessions: the pedal plugged straight into the tablet, then through a
USB hub.

## What was built

- **Android MIDI in core** (`openrig-midi` 0.4.0): on Android, `OsBackend` is Android's MIDI
  API (`android.media.midi`) through JNI plus a 200-line generic Java helper. `MidiFramer`
  rebuilds whole messages from the pieces Android delivers. Desktop is unchanged (midir).
- **The ToneX link over any port layer** (`pod-midi`): `TonexMidi::connect_via`. On Android,
  `TonexMidi::connect` goes through it, so app code calling `connect` doesn't change. The
  protocol code isn't forked.
- **The app** (`android/`): eframe 0.31 / glow on NativeActivity, OpenRig theme. Presets as 16
  touch tiles, footswitch follow, link checks, a session record on the tablet.
- **APK** (`scripts/build-android.ps1`): no Gradle, 2.3 MB, local-path scans clean, versioned,
  never overwrites a build.

## Results

| | Direct to tablet | Through the USB hub |
|---|---|---|
| Pedal found, ports open | 20 ms | 18 ms |
| Firmware + 16-preset list in, after connecting | 3 ms + 5 ms | 4 ms + 7 ms |
| Connected / link drops | 2 min 23 s, 0 drops | 29 s, 0 drops (ended by the unplug) |
| Pedal silent > 2.5 s while connected | never | never |
| **Setlist read** (all 16 stored presets, 886 B in 16 messages per run, byte-compared) | 100 runs: **0 corrupt**, 99 complete, 1 run missing 1 reply; median 5.0 ms, p95 8.5 ms | 100 runs: **0 corrupt**, 99 complete, 1 run missing 1 reply; median 3.4 ms, p95 5.2 ms |
| **Flash read** (604 B SysEx, the largest message the app receives, pedal CRC32 + repeat compare) | 1000 chunks: **1000 intact**; median 5.8 ms, p95 7.4 ms, max 12 ms; 92 KB/s | 1000 chunks: **1000 intact**; median 5.7 ms, p95 7.1 ms, max 14 ms; 95 KB/s |
| **Preset switching** (app → pedal → confirmed by its preset list) | 40/40; median 4.8 ms, p95 8.5 ms, max 8.8 ms | 40/40; median 4.6 ms, p95 9.7 ms, max 10.4 ms |
| **Footswitch → screen** | 10/10 changes shown, in footswitch mode and in cycle mode | not tried |

Also measured:
- App cold start to first frame: 221-258 ms (3 runs). The installed APK is 2.3 MB.
- The tablet's battery stayed at 25% over both sessions. The pedal was powered only by the tablet
  for 2.5 minutes, running audio and every check, with no brownout.

The poc.3 build labelled every flash chunk "corrupt". That was a bug in the check, not the link:
it expected 1 KB, and firmware 1.3.49 serves at most 512 B a chunk even when asked for 1 KB. Every
chunk's data matched the pedal's CRC32, and repeat reads of an offset were identical (2000 of
2000 log lines). poc.4 asks for 512 B and checks what the pedal says it sent. poc.4 has not been
run against the pedal yet.

## The two open questions

**1. Does the tablet's USB port power the pedal reliably? Yes, on this tablet.** Plugged straight
in, the HONOR Pad 8 powered the pedal (audio running) for 2.5 minutes: one full check (about
2,700 requests and replies) plus footswitch use, with no drop and no silence over 2.5 s. Through
the hub, likewise, for one more full check. Which hub it was, and whether it had its own power
supply, wasn't recorded. Not covered: hours-long sessions,
phones (often 100-500 mA less), and a battery near empty, where Android may cut USB power. The
real app should show "the pedal disconnected: power?" on a drop. It already counts drops and
silences.

**2. Does Android's MIDI stack pass the large SysEx intact? Yes.** 2000 of 2000 largest replies
(604 B) arrived bit-exact against the pedal's CRC32. 198 of 200 setlist runs were byte-identical
to the first, and the other two each lacked one whole reply, with no corruption anywhere. Android
delivers SysEx in pieces, and the framer rebuilt every one. Throughput was 92-95 KB/s, and a
request and its reply took 5-6 ms. Desktop wasn't measured the same way in this round.

The one missing reply per 100 setlist runs is most likely the pedal, not Android. The firmware's
`usb_midi_send_sysex` (`nam-a2/fw/usb_dev.c`) drops a whole reply, silently, when its 504-packet
USB transmit buffer can't fit it. The check fires 16 SLOT_STATE requests back to back, about 300
USB packets of answers, which the desktop app never does: it reads one slot at a time. To confirm,
run the same burst on Windows. Either way, a port should keep at most a few requests in flight,
or the firmware could hold a reply until there's room instead of dropping it.

Outgoing large SysEx (uploads) wasn't measured: the largest outgoing messages all write to the
pedal, which the PoC must not do. The app's uploads send 201-byte chunks with barriers, far smaller
than the 604-byte replies that arrived intact, so no problem is expected. A pedal "echo" command would let the next round verify it without writing.

## Surprises

- **MagicUI has no Wireless debugging, and turns `adb tcpip` off when the USB port switches to
  host.** With the pedal in the only port, nothing could reach the tablet. The app was made to
  run its checks by itself and keep a record on the tablet (`poc-log.txt`,
  `poc-results.jsonl`), pulled afterwards. A USB-C hub with power and data pass-through wouldn't
  help: the tablet is host to the pedal and can't be a device to the PC at the same time.
- **MagicUI froze the app for 135 s behind the lock screen.** It now keeps the screen on while
  it's open. A port should keep the pedal session alive in a foreground service.
- **Android takes the pedal as a sound card too** ("USB-Audio - ToneX One" in Android's audio
  policy). System sounds can play through the pedal's output. It also means the pedal can be
  Android's audio interface: the PC-audio features (DI looper, monitor) could later run on
  AAudio.
- The ToneX One shows as "OpenToneX ToneX One" (manufacturer + product), so the existing
  `"ToneX One"` port match works unchanged.
- Firmware 1.3.49 caps a flash read at 512 B. The desktop backup already reads 512 B chunks.
- Without the Android font fallback, arrows rendered as boxes. Core's theme now loads Roboto and
  Noto Symbols on Android. The navigation bar covers the window's bottom 58 px, so the app keeps
  out of it.

## Recommendation: a tablet-first port

Go ahead, tablet first (10"+, landscape, Android 10+). The link, the protocol, the UI toolkit and
the theme carry over. What's left is platform plumbing and touch, not rewriting.

1. **Pedal link (about 2 days).** Move the desktop link onto `connect_via` too, with a midir
   backend that keeps SysEx, so all OSes take one path. Run the session from a foreground service
   (survives screen-off and MagicUI). Handle replug and power-loss states in the UI. Cap requests
   in flight. Port pod-midi's controller surface to openrig-midi's service, which already runs on
   Android.
2. **App shell on Android (about 3 days).** Build the real `app` crate for Android: put `rfd`,
   the updater, the single-instance guard, `windows-sys` and the WASAPI pieces behind
   `cfg(not(target_os = "android"))`. Storage goes to the app's files folder. Touch: long-press
   for the right-click menus, bigger hit targets, no hover-only affordances. Soft keyboard for
   preset names (eframe on NativeActivity has none: needs a small JNI `InputMethodManager`
   bridge, or GameActivity).
3. **Presets and setlists (about 2 days).** The existing views at tablet layout. Read, push and
   rename over the same link. The burst finding above applies to setlist pushes and backups.
4. **Stage view (about 1 day).** It fits a tablet on a music stand well. Keep screen on,
   full-screen, large footswitch-mirror tiles. That is mostly done in this PoC.
5. **File imports through Android's file picker (about 2 days).** `ACTION_OPEN_DOCUMENT` through
   a small Java helper (the same pattern as the MIDI one), with content URIs read into the
   existing import code (bundles, NAM, IR). Exports through `ACTION_CREATE_DOCUMENT`.
6. **Build and release (about 1 day).** Move the generic APK steps of `build-android.ps1` into
   `core/packaging/`, a release keystore, and the CI draft
   (`packaging/android/github-workflow-android.yml`). Distribute as an APK on GitHub releases
   first; the Play Store later.

Later: firmware install (USB HID through `UsbManager`, with a permission prompt), audio
(AAudio/Oboe in openrig-audio, the pedal as the interface), TONE3000 sign-in (Android Keystore +
Custom Tabs), updates (download the APK and hand it to the package installer). A phone needs its
own layout: one column, a preset list instead of the grid.

Estimate for steps 1-6: about 2 weeks to a usable tablet beta.
