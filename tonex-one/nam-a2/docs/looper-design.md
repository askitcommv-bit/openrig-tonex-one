# Looper on the ToneX One: design

Status: **engine is in the exp RAM image v1.3.22** (branch `exp/sdram-acoustic-looper`, not installed to flash). OpenRig v1.4.34-beta keeps the card folded behind a Looper button on the footswitch row. Open it to use each loop's Stop, record level (In), and playback level (Out). Folding it does not stop the loops. The pedal's Volume knob is that Out level for the selected loop. Loops are not kept at power-off. A power cycle restores the installed firmware.

Work lives on local branch `exp/sdram-acoustic-looper` (see `BRANCH.md`) — not on GitHub until it is stable enough to merge to `master`.

## Why it is possible

The pedal has a **16 MB SDRAM** on SEMC chip-select 0 at `0x80000000`, verified on hardware on 2026-12-05 (`probe/run_sdram_probe.py`): a full 16 MB march found 0 errors, and the address lines and byte lanes pass. The stock boot DCD maps a 32 MB window, but the chip mirrors at 16 MB. OpenRig firmware doesn't use it yet; the 1 MB of on-chip RAM is full.

Measured at the ROM's 96 MHz core with D-cache off (as in OpenRig firmware), SDRAM against OCRAM:

| | SDRAM | OCRAM |
|---|---|---|
| Sequential write | 177 MB/s | 192 MB/s |
| Sequential read | 14 MB/s | 27 MB/s |
| Random single read | 380 ns | 208 ns |
| One test block (48 mono 16-bit frames read + written) | 10.5 µs (~1% of a 1 ms block) | 7.2 µs |
| 16 KB code fetch, uncached / I-cache warm | 223 / 43 µs | 97 / 43 µs |

Three stereo loops playing while one records move about 3× that test block, so at most ~3% of each block at 96 MHz. These are upper bounds: at the firmware's 600 MHz the CPU share shrinks. SDRAM suits loop audio and rarely-run code, not hot DSP code.

## 1. Groundwork release (before the Acoustic Sim)

Only ~5.3 KB of the OCRAM code region is left at FW v1.3.8, and both the Acoustic Sim and the looper need code space. The groundwork frees it and adds no user-facing feature.

- **`fw/sdram.c/.h`**: SEMC bring-up at boot, replaying the stock DCD's SEMC, clock and pin writes (OpenRig's own IVT may carry no DCD). Set `BR0` to 16 MB (MS = 12), so an access past the chip faults instead of silently aliasing. An MPU region for the SDRAM with D-cache still off. Plus a small fixed-block allocator for the big users (looper pool; later, longer delay lines).
- **Cold code moves to SDRAM**: a `.text.cold` / `.rodata.cold` linker section (USB descriptors and setup, sysex handlers, flash/persist code, MIDI-map editing, LED patterns that aren't per-sample), copied from flash into SDRAM at boot after SEMC is up. Audio-path code stays in ITCM/OCRAM. Measure before and after: DSP load, boot time, sysex response time.
- **The flash image grows**: the install image (`build_openrig_qspi_image` in the app's `flash_ops.rs`, the 136 KB slot at flash `0x3000..0x25000`, and `boot_stub.c`) needs a layout with room for the cold section. This is an app change too, so the groundwork ships with a new OpenRig version.
- **Self-test at boot**: a quick pattern check of a few SDRAM rows. If it fails, the firmware runs without SDRAM features (looper hidden) instead of crashing.
- **Footswitch module**: footswitch, ALT and LED handling live in `main.c` (2,588 lines). Before adding a fourth mode, move them into `fw/footswitch.c` (input timing, modes) and `fw/leds.c` (LED states). Behaviour must stay identical, checked against `docs/pedal-guide.md`.

SDP test pitfalls are recorded in `probe/run_sdram_probe.py`. Never read SEMC registers while its clock is gated (it freezes the ROM). The ROM runs `DCD_WRITE` only once per SDP visit.

## 2. Looper: how it plays

### Entering and leaving

- **Hold ALT + tap stomp** steps the footswitch mode: A/B Dual → Stomp Bypass → Extended Cycle → **Looper** → A/B Dual. While ALT is held, **all three lights white** = Looper mode. The mode is saved like the others.
- **Leaving Looper mode, the loops keep playing** in the background. So you can switch to Stomp mode and use the footswitch for presets or bypass over your loops. Back in Looper mode, you pick up where they are.
- In Looper mode a tap on ALT selects the loop, so the ALT knob layer (Gain, Gate, Delay, Reverb) isn't reachable from the pedal; OpenRig and MIDI still reach those settings.

### Three loops

Loop 1, 2 and 3 are shown on the **Bass, Mid and Treble** lights.

- **Tap ALT**: selects the next loop (1 → 2 → 3 → 1). The selected loop's light pulses slowly.
- **Volume knob**: sets the selected loop's level. Each loop keeps its level when you select another one; the knob only takes over once it's turned past the loop's stored level (the same "catch" rule knobs already use). Bass, Mid and Treble keep shaping the live tone.

### Stomp on the selected loop

Presses act **the moment you press**, because loop timing comes from your foot. This is the one mode where the footswitch doesn't wait for release.

| Loop state | Tap |
|---|---|
| empty | start recording |
| recording | close the loop; it plays at once (see Sync for loops 2 and 3) |
| playing | mute (it keeps running silently, in time) |
| muted | unmute |

**Hold** (the press has already acted):

- At **1 s**, the press is taken back: a mute/unmute is reversed, and a recording that this press started is discarded. A loop this press closed stays closed. The selected loop's light then **blinks red** = release now to clear.
- **Release between 1 and 3 s**: the selected loop is cleared (empty). The next tap records it again, so a new take starts where your foot says.
- **Keep holding to 3 s**: the **tuner** opens (steady cyan, as in the other modes); nothing is cleared. In the tuner, **ALT toggles whether loops keep playing**: **green = muted, red = playing**. The choice is remembered. A stomp tap closes the tuner and returns to the looper.

**Double-tap** (second tap within **0.5 s**) = **stop all loops**. It only counts when the first tap was made while loops were playing, not right after a recording was started or closed, so a short loop can never be taken for "stop all". The first tap's mute/unmute is reversed. After stop all, **the next tap restarts together, from the top, every loop that was playing before**; muted loops stay muted.

### Sync

- **Loop 1** (the first loop recorded while all are empty) sets the cycle: its length is exactly from press to press.
- **Loops 2 and 3 are locked to it**: recording starts at the press, and the closing press rounds the length to the **nearest whole multiple** of loop 1 (at least 1×). If the press comes before that point, recording continues to it; if it comes just after, the take is trimmed back to it. So a slightly late press never adds a whole extra cycle. Locked loops never drift.
- **Each layer stays where it was played** (v1.3.51, #151). A cycle-phase counter runs with the cycle, and each locked loop remembers its **top**: the frame recorded on the cycle's top. Its top is always heard on the cycle's top:
  - A late close is trimmed back to the grid, and the loop carries on from where the take ran to, not from its start, so it isn't heard late by the lateness.
  - Stop all, then start: every loop starts from its own top, together, on the cycle's top.
  - **Reverse and half speed stay on the cycle**: reversed, each cycle of the loop plays backwards inside a cycle; at half speed, each cycle of the loop takes two. Turning either on or off moves the read head to the nearest place that is in time, with an 8 ms crossfade from the old place (no click). A loop set to reverse while it records lines up once its 8 ms seam is baked.
  - A loop stopped while recording before reaching one cycle keeps its own length and runs free.
- Muted loops keep running, so they come back in time.
- **Every take starts from scratch** (v1.3.51): forward, normal speed, flat tone, full playback level. Nothing set on that loop before, or on another loop, carries over; clearing a loop resets them too. Its record level (In) stays, as it shapes the recording. With all loops selected, reverse / half speed only turn loops that hold audio, like the knobs.
- Clearing loop 1 while loop 2 or 3 still holds audio keeps the cycle length; a new take on loop 1 is then locked like the others. With all three empty, the next recording sets a new cycle.

### Lights (Bass / Mid / Treble = loop 1 / 2 / 3)

| Light | Meaning |
|---|---|
| off | empty |
| red | recording |
| green, short white flash at its top (in time with the cycle) | playing |
| dim amber | muted (running silently, in time) |
| slow pulse | this loop is selected |
| blinking red (while holding stomp) | release now = clear this loop |
| steady cyan (holding 3 s) | tuner |
| in the tuner, on ALT: green / red | loops muted / playing during the tuner |

The output level meter isn't shown in Looper mode.

### Sound and memory

- **What a loop captures: the final stereo sound**, exactly what you hear, delay and reverb tails included. It captures only your live playing, never the other loops' playback. Changing presets or effects later doesn't change recorded loops, and loops keep playing across preset changes made from OpenRig or MIDI.
- **Playback** is mixed in after the whole chain, with each loop's level.
- **Memory**: 16-bit stereo at 48 kHz = 192,000 bytes/s, so 16 MB gives **about 87 s in total**, shared by the three loops from one pool. If a recording reaches the end of free memory, it closes at the last point that fits (for loops 2 and 3, the last whole multiple of loop 1) and the lights flash.
- **No overdub**: layering is done with the three loops.
- **Clicks**: a short fade (2–5 ms) at the loop seam and on mute/unmute.
- **Not kept at power-off** (the SDRAM is volatile).

### Firmware structure

- **`fw/looper.c/.h`**: the engine, with no GPIO or LED code. A state machine per loop, a shared transport (cycle length, phase), the memory pool on `sdram.h`, capture and mix per 48-frame block. Driven by events (`LOOP_PRESS`, `LOOP_HOLD_1S`, `LOOP_RELEASE_CLEAR`, `LOOP_STOP_ALL`, `LOOP_SELECT`, `LOOP_LEVEL`). It reports a state snapshot for lights and the app. It can be unit-tested on the host.
- **`fw/footswitch.c`**: turns stomp/ALT timing into those events in Looper mode (press-time actions, the 1 s take-back, the 1–3 s clear window, 3 s tuner, the 0.5 s double tap).
- **`fw/leds.c`**: draws the loop lights from the looper snapshot.
- **MIDI mapping actions** (`MM_ACT_LOOP_*`): per loop record/close, mute/unmute, clear, select, level (continuous); and stop all / restart all. They go in the pedal's 64 mappings and work through the app.
- **Sysex**: a looper state message (per loop: state, length, phase, level; plus the cycle length and memory used) and the same commands as the mapping actions, for the app.

## 3. OpenRig app

- **A looper card on the shared rig screen**, built once in `openrig-core` (`openrig_core::looper`): per-loop state, length, position, level and buttons, plus memory used. Each app supplies a `LooperHost` (send commands, read state), so the card is generic. The ToneX app maps it to the sysex above.
- When the core card is built, add a row to `core/ADOPTION.md`: ToneX done; Standalone pending (check: an app-side looper on `openrig-audio`, which is the Phase 3 "DI looper" already planned); POD pending (check: in our Bank A SHARC firmware, or app-side on the hub's audio).
- `docs/pedal-guide.md` gets the Looper sections in the same commit as the firmware that adds them.
