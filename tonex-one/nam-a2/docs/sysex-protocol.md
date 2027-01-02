# OpenRig ToneX One: SysEx Controller Protocol, v1

**Version 1.0 (2026-12-08).** Implemented by OpenRig firmware **v1.3.46** and later (bundled with the
OpenRig app v1.4.66).

This document is the public, stable contract for hardware and software that controls a ToneX One
running OpenRig firmware: footswitch boards, touchscreen controllers (for example
[TonexOneController](https://github.com/Builty/TonexOneController) boards), phone apps and
scripts. Everything it describes keeps working across firmware updates within protocol major
version 1.

The pedal understands many more SysEx commands than this. They are private to the OpenRig app and
firmware (capture and IR upload, firmware install, flash backup, diagnostics, full preset editing)
and may change in any firmware release. **Every command not listed in this document is private.** A
controller must not send them: the pedal refuses them from anything but an editor session (see [Roles](#3-sessions-and-roles)).

---

## 1. Connecting

| | |
|---|---|
| USB identity | VID `0x1209`, PID `0xA201` (product string "OpenRig…") |
| Speed | Full speed (12 Mbit/s); ESP32-S3 USB OTG hosts work |
| Interfaces | Composite: USB Audio Class 1 (two streaming interfaces) + USB-MIDI 1.0 (MIDIStreaming) |
| MIDI endpoints | Bulk OUT `0x02`, bulk IN `0x82`, 64-byte packets, standard USB-MIDI event packets (CIN `0x4`–`0x7` for SysEx) |
| Power | The pedal runs from its own 9 V supply; the host provides VBUS like any USB host |

A controller only needs to claim the MIDIStreaming interface. Leave the audio interfaces alone.

The pedal has **one** USB device port, so one host at a time: the computer running OpenRig *or* a
controller acting as USB host. The pedal is also a USB host itself, for class-compliant MIDI
controllers plugged *into* it through a powered hub. Those controllers are limited to notes, CCs,
Program Change and (firmware v1.3.47+) MIDI Machine Control transport commands
(`F0 7F <device> 06 <01..3F> F7`, e.g. a Line 6 FBV MkII's B/C/D/Tap buttons) through the user's
on-pedal mappings; the pedal ignores any other SysEx they send. An MMC command from the computer
also goes through the mappings, like a note or CC, and never reaches this command set.
The port is either a device (to a host) or a host (to controllers), never both at once, so a controller
acting as USB host and a controller plugged into the pedal never meet. This protocol is for devices
that act as the USB host.

## 2. Message format

```
F0 7D 4E 32 <cmd> <payload...> F7
```

- `7D` is the MIDI "non-commercial" manufacturer ID; `4E 32` ("N2") marks OpenRig. Ignore any
  SysEx that doesn't start with these four bytes.
- Every payload byte is 7-bit (`0x00`–`0x7F`).
- Commands from the host and replies from the pedal have separate number spaces: the direction
  tells them apart.
- **Extension rule:** a later minor version may append bytes to any message. Receivers on both
  sides must ignore bytes after the fields they know, and must not reject a message for being
  longer than expected. A command shorter than its required fields gets `ERROR` code 3 from the
  pedal; a host ignores a pedal message shorter than its fields.
- Encodings used below:
  - **slot**: preset number `0`–`15`, shown to users as 1–16.
  - **u14**: two bytes, low 7 bits first (`lo | hi << 7`).
  - **name**: 7-bit ASCII (`0x20`–`0x7E`), no terminator, length given by a prefix byte.
  - **dB7**: a level in 0.5 dB steps: `0` = −63.5 dBFS or below, `127` = 0 dBFS.
  - **bool**: `0` off, `1` on. Parameters that take a 0–127 value read `64`–`127` as on.
- Send the pedal messages of at most 320 bytes (its receive buffer). Its largest public reply
  (`PRESETS`, 16 names of 19 characters) is 344 bytes.

## 3. Sessions and roles

A session starts when the USB host configures the device and ends at USB reset, unplug or
suspend.

| Role | How it's entered | May send |
|---|---|---|
| none | Session start | The public messages in this document |
| controller | `HELLO` with role 0 | The public messages; may subscribe to streams |
| editor | `HELLO` with role 1, or the legacy `PING` (`0x01`) the OpenRig app sends | Everything, including private commands |

A host may send `SUBSCRIBE` without `HELLO`; it then stays in role none.

Rules:

1. **Controllers send `HELLO` first.** Any message from the host keeps its subscriptions alive;
   when it has nothing else to send, it sends `SUBSCRIBE` at least every 2 s. Subscriptions stop
   when nothing arrives for 5 s.
2. **Controllers never send `PING` (`0x01`) or `HELLO` role 1.** Both declare an editor session:
   the pedal then leaves saving to the app (on-pedal autosave pauses) and starts the editor's
   meter streams.
3. Edits from a controller count as **edits made on the pedal**, the same as its own knobs and
   footswitches: autosave (when the user has it on) keeps them, and the pedal reports them to an
   editor later.
4. A private command from a non-editor session is not executed; the pedal answers `ERROR` code 2.
   The pedal checks the role before the payload length.
5. A later `HELLO` changes the role within the session (a `HELLO` with role 0 turns an editor
   session into a controller session). While a firmware install or flash backup runs, a `HELLO`
   that would change the role answers `ERROR` code 4.
6. The roles guard against mistakes, not attacks: anything with USB access could declare itself
   an editor. Don't treat the role as security.

**Firmware before v1.3.46** doesn't answer `HELLO`; it used plain CC 14–36 and Program Change
instead and is out of scope. When no `HELLO_REPLY` arrives within 500 ms, show "update the pedal's
OpenRig firmware".

## 4. Message reference

### Host → pedal

| Cmd | Name | Payload | Pedal answers with | Since |
|---|---|---|---|---|
| `0x28` | HELLO | `<proto_major=1> <proto_minor> <role> <streams> <name_len> <name>` (at least the first 5 bytes) | `HELLO_REPLY` | v1.3.46 |
| `0x29` | SUBSCRIBE | `<streams>` | (nothing; streams start or stop) | v1.3.46 |
| `0x26` | SET_PARAM | `<param> <value>` | (nothing) | v1.3.46 |
| `0x27` | SELECT_PRESET | `<slot>` | (nothing) | v1.3.46 |
| `0x2D` | PARAMS_GET | (none) | `PARAMS` | v1.3.46 |
| `0x2A` | PRESETS_GET | (none) | `PRESETS` | v1.3.46 |
| `0x2C` | BLOCKS_GET | (none) | `BLOCKS` | v1.3.46 |
| `0x50` | CHAIN_GET | (none) | `CHAIN` | v1.3.77 |
| `0x31` | BLOCK_SET_ENABLE | `<block 0..13> <bool>` | (nothing) | v1.3.46 |
| `0x30` | BLOCK_SET_PARAM | `<block 0..13> <index 0..3> <value>` | (nothing) | v1.3.46 |
| `0x0B` | LOOPER | `<op> [a] [b]` | `LOOPER_STATE` (except op 6: state only) | v1.3.46 |

Editor only (listed because it feeds what controllers show):

| Cmd | Name | Payload | Pedal answers with | Since |
|---|---|---|---|---|
| `0x2B` | PRESET_SET_NAME | `<slot> <name_len 0..19> <name>` | `PRESET_NAME_ACK` | v1.3.46 |

### Pedal → host

| Cmd | Name | Payload | Sent when | Since |
|---|---|---|---|---|
| `0x65` | HELLO_REPLY | see below | after `HELLO` | v1.3.46 |
| `0x5D` | PARAM | `<param> <value>` | a parameter changed on the pedal | v1.3.46 |
| `0x5E` | PRESET | `<slot>` | a preset was selected on the pedal | v1.3.46 |
| `0x77` | PARAMS | `<first=14> <count=31> <values...>` (23 before v1.3.51, 28 to v1.3.59, 30 to v1.3.69) | after `PARAMS_GET`, and after a preset change | v1.3.46 |
| `0x66` | PRESETS | see below | after `PRESETS_GET`, and after a preset is renamed or cleared | v1.3.46 |
| `0x70` | BLOCKS | see below | after `BLOCKS_GET`, and after a preset change | v1.3.46 |
| `0x71` | BLOCK | one block record (8 bytes, below) | a block changed on the pedal | v1.3.46 |
| `0x4F` | CHAIN | see below | after `CHAIN_GET` | v1.3.77 |
| `0x49` | TUNER | `<active> <note> <cents+64> <locked>` | stream, 25 per second while the tuner is on | v1.3.46 |
| `0x42` | METERS | `<in dB7> <out dB7> [private bytes]` | stream, 25 per second | v1.3.46 |
| `0x5C` | LOOPER_STATE | see below | after `LOOPER`, and on looper changes | v1.3.46 |
| `0x67` | PRESET_NAME_ACK | `<slot> <status>` | after `PRESET_SET_NAME` | v1.3.46 |
| `0x5F` | ERROR | `<cmd> <code>` | a command was refused | v1.3.46 |

"On the pedal" means the pedal's own knobs and footswitches. A change the host makes itself is
**not** echoed back (no `PARAM`, `BLOCK` or `PRESET` for it). Keep your own state.

The exception is a preset change, whoever made it: the new preset brings its own values, so the
pedal always follows it with `PARAMS` and `BLOCKS` (after `PRESET` when it was selected on the
pedal). In an editor session the OpenRig app gets its own private replies instead.

### 4.1 HELLO (`0x28`) and HELLO_REPLY (`0x65`)

```
F0 7D 4E 32 28 01 00 <role> <streams> <name_len> <name...> F7
```

- `role`: `0` controller, `1` editor. A controller always sends 0.
- `streams` (bit field): bit 0 tuner, bit 1 meters, bit 2 looper state. `0` for none.
- `name`: up to 16 characters naming the controller ("ToneX Ctrl 2.6"). The pedal reads past it;
  it may use it later.

Reply:

```
F0 7D 4E 32 65 <proto_major> <proto_minor> <role> <fw_major> <fw_minor> <fw_patch>
               <slots=16> <active_slot> <blocks=14> <features_lo7> <features_hi7> <installed> F7
```

- `role`: the role granted (always the one asked for in v1).
- `fw_*`: the firmware version, for example `1 3 46`.
- `installed`: `1` running from flash, `0` loaded into RAM for a test (it won't survive power off).
- `features` (u14 bit field): bit 0 looper, bit 1 tuner stream, bit 2 meters, bit 3 preset names,
  bit 4 blocks, bit 5 chain topology (`CHAIN_GET`), bit 6 150-slot paged directory (`PRESETS_PAGE_GET`),
  bit 7 exact beat clock (`0x4F 04`), bit 8 per-preset 180-deg output phase invert (`PARAM 47`),
  bit 9 TONEX Pedal Stomp Mode FS A/B/C (`0x6B 0x0D`), bit 10 per-preset gapless Scenes 1-4 (`0x6B 0x0E`),
  bit 11 global TRS balanced mono (`PARAM 48`), bit 12 256-entry scoped MIDI map (`0x6B 0x0F`),
  bit 13 (`PROTO_FEAT_USB_DI = 0x2000`) TONEX Pedal dry guitar DI on UAC2 capture channel 3.
  Check a bit before using its messages; other bits are reserved and read as 0.

A controller with a newer `proto_minor` than the pedal's uses only what the pedal's minor version
supports. A different `proto_major` means incompatible: show "update the pedal / controller" and
send nothing else.

### 4.2 SUBSCRIBE (`0x29`)

`<streams>`, same bits as in `HELLO`. It replaces the current set, and it also works as the 2 s
keep-alive.

### 4.3 Parameters: SET_PARAM (`0x26`), PARAM (`0x5D`), PARAMS_GET / PARAMS (`0x2D` / `0x77`)

The pedal parameters below (31 from firmware v1.3.70). Ids are the CC numbers older firmware used,
so mappings and old charts read the same. Values are `0`–`127`.

| Id | Parameter | Value |
|---|---|---|
| 14 | Gain | 0–127 |
| 15 | Bass | 0–127 |
| 16 | Mid | 0–127 |
| 17 | Treble | 0–127 |
| 18 | Volume | 0–127 |
| 19 | Bypass | 64–127 bypassed |
| 20 | Output routing (before v1.3.51) | 0–31 stereo wet, 32–95 wet left / dry right, 96–127 test riff (private). From v1.3.51: 96–127 test riff on, below turns it off; with the riff already off, 0–31 / 32–95 set both outputs (ids 37 / 38) to Stereo amp / L amp · R dry |
| 21 | Preset colour | 0–7 |
| 22 | USB reamp | 64–127 on |
| 23 | Volume follows the knob | 64–127 on |
| 24 | Headphone boost | 0–127 |
| 25 | Input trim | 0–127 |
| 26 | Footswitch mode | 0–29 A/B, 30–59 Stomp, 60–87 Extended Cycle, 88–113 Looper, 114–127 Pedalboard |
| 27 | A/B preset A | slot 0–15 |
| 28 | A/B preset B | slot 0–15 |
| 29 | Trails | 64–127 on |
| 30 | Tuner | 64–127 on |
| 31 | Tuner 3-second hold | 64–127 on |
| 32 | Mute while tuning | 64–127 on |
| 33 | Audio Freeze trigger | 64–127 pressed (momentary: send 127, then 0) |
| 34 | 3-second hold does | 0–63 tuner, 64–127 bypass |
| 35 | Pedalboard focus | block 0–13 |
| 36 | Delay Kill Dry | 64–127 on |
| 37 | USB output (v1.3.51) | 0 Stereo amp, 1 L amp · R dry, 2 Stereo dry, 3 Off |
| 38 | Headphones / line out (v1.3.51) | 0 Stereo amp, 1 L amp · R dry, 2 Stereo dry, 3 Off |
| 39 | USB output per preset (v1.3.51) | 64–127 this preset keeps its own mode, 0–63 Global |
| 40 | Headphones per preset (v1.3.51) | 64–127 this preset keeps its own mode, 0–63 Global |
| 41 | Mix in computer playback (v1.3.51) | 64–127 on (default): what the computer plays is heard on the headphones / line out |
| 42 | Output Limiter (v1.3.60) | 64–127 on: a stereo-linked peak limiter after the master volume, for all presets |
| 43 | Output Limiter ceiling (v1.3.60) | 0–127 = −12.7 to 0.0 dBFS in 0.1 dB steps (117 = −1.0 dB, the default) |
| 44 | Knob lock (Pedal Lock, v1.3.70; knobs only from v1.3.74) | 0–42 off, 43–127 the 4 knobs do nothing. Reported as 0 / 64. Kept in flash. Toggling it on the pedal (hold ALT 3 s) reports the new value. v1.3.70–v1.3.73 also locked ALT at 43–85 and the footswitch at 86–127: send 64 for on |
| 45 | Knob Soft Takeover / Pickup (v1.4.6) | 64-127 on (global, persisted) |
| 46 | Hardware Analog Input Pad (v1.4.6) | 64-127 on (global, persisted) |
| 47 | Output 180-deg Phase Invert (v1.4.37) | 64-127 inverted (per preset) |
| 48 | TRS Balanced Mono Output (v1.4.43) | 64-127 on: Tip = +S, Ring = -S on analog out (global, persisted) |
| 49 | Separate Global L/R Output Levels (v1.4.45) | 64-127 on: independent L/R analog trim active unless Balanced Mono is on (global, persisted) |
| 50 | Global Output Level Left (v1.4.45) | 0 = Mute, 1-95 = -36..0 dB, 96 = 0.0 dB unity (default), 97-127 = 0..+6 dB (global, persisted; also `KNOB_EXT` 34) |
| 51 | Global Output Level Right (v1.4.45) | 0 = Mute, 1-95 = -36..0 dB, 96 = 0.0 dB unity (default), 97-127 = 0..+6 dB (global, persisted; also `KNOB_EXT` 35) |

**Output modes (v1.3.51).** Each preset, per output, follows one shared **Global** value or keeps
its **own** mode. Setting 37 / 38 while the preset follows Global changes the Global value (every
Global preset plays it); while it is Per preset, only that preset. Turning 39 / 40 on starts the
own mode at what plays now; off makes the preset play the Global value. The Global values and 41
are pedal settings, kept in flash; a preset's choice is saved with the preset (its output byte in
`0x35` / `0x63`: bit 6 set = this format, bits 0–1 USB mode, 2–3 Headphones mode, bit 4 USB per
preset, bit 5 Headphones per preset; 0 / 1 = an older preset, stereo wet / wet left · dry right).

```
F0 7D 4E 32 26 12 50 F7      Volume (18) to 80
F0 7D 4E 32 5D 0F 40 F7      pedal: Bass (15) is now 64
F0 7D 4E 32 77 0E 17 <23 values, id 14 first> F7
```

Unknown ids are ignored. Coalesce knob and fader moves: send at most one `SET_PARAM` per parameter
every 10 ms, and always send the final value.

**Knob lock (Pedal Lock, v1.3.70; v1.3.74 knobs only).** For a pedal played over MIDI: your own
commands (and the editor, and the pedal's own MIDI mappings) still change everything; only the
pedal's 4 knobs stop. ALT and the footswitch work. A turned locked knob blinks the four lights red.
Holding ALT for 3 seconds (with nothing else pressed or turned) toggles it on the pedal and sends
`PARAM 44 64` or `PARAM 44 0`. Every change of the value (yours, a mapping, the hold, the saved
value at power-up) blinks the lights: red when it locks, green when it unlocks. The pedal's own MIDI
mappings can flip it (map action 26). The pedal keeps the value across power cycles; read it from
`PARAMS` rather than storing it yourself. v1.3.70–v1.3.73 also locked ALT (43–85) and the
footswitch (86–127), and the 3 s hold only unlocked.

### 4.4 Presets: SELECT_PRESET (`0x27`), PRESET (`0x5E`), PRESETS_GET / PRESETS (`0x2A` / `0x66`), PRESETS_PAGE_GET / PRESETS_PAGE (`0x52` / `0x0F`)

`SELECT_PRESET <slot_lo7> [slot_hi7]` loads a preset (`slot = (hi7 << 7) | lo7` when 2 bytes are sent; legacy 1-byte `<slot>` addresses 0-127); selecting an empty slot, or a slot above `total - 1`, does nothing (no reply). The pedal sends `PRESET <slot_lo7> F7` (7 bytes for slots 0-127) or `PRESET <slot_lo7> <slot_hi7> F7` (8 bytes for slots >= 128) when one is selected on the pedal, and `PARAMS` then `BLOCKS` after any preset change.

Legacy `PRESETS_GET` (`0x2A`) replies with the first 16 slots:

```
F0 7D 4E 32 66 <active_slot> <count=16>
               16 x ( <flags> <name_len 0..19> <name...> )
            F7
```

When `HELLO_REPLY` advertises `PROTO_FEAT_SLOTS_150` (`0x40`, bit 6), hosts should use paged presets:

```
Host -> pedal:  F0 7D 4E 32 52 <start_lo7> <start_hi7> <count 1..16> F7
Pedal -> host:  F0 7D 4E 32 0F <active_lo7> <active_hi7> <total_lo7> <total_hi7>
                               <start_lo7> <start_hi7> <count>
                               count x ( <flags> <name_len 0..19> <name...> )
                            F7
```

- `total`: total number of preset slots on the device (150 on `FW v1.4.0+`).
- `flags`: bit 0 filled (holds a capture), bit 1 unsaved edits (the live preset differs from the stored one; only meaningful for the active slot).
- `name`: the preset's display name as the OpenRig app shows it; the app writes it with `PRESET_SET_NAME` on save and rename. Before an app that does this has saved the preset, it is the name the capture was uploaded with. Empty for empty slots.

**Extended Slot Envelope (`0x6A`, editor only).** For editor commands whose legacy wire layout carries a 4-bit or 7-bit slot byte, hosts targeting slots >= 16 (up to 149) wrap the command in a stateless single-call envelope:

```
F0 7D 4E 32 6A <slot_lo7> <slot_hi7> <inner_cmd> <inner_payload...> F7
```

The firmware decodes `slot = ((hi7 & 0x7F) << 7) | (lo7 & 0x7F)`, validates `inner_cmd` (nested `0x6A` is rejected), and overrides the target slot for that single dispatch only. Replies carrying a slot byte preserve the exact legacy layout for `slot < 128` (and live `0x7F`) and append a trailing `<slot_hi7>` byte immediately before `F7` only when `slot >= 128`.

### 4.5 Effect blocks: BLOCKS_GET / BLOCKS (`0x2C` / `0x70`), BLOCK (`0x71`), BLOCK_SET_ENABLE (`0x31`), BLOCK_SET_PARAM (`0x30`)

A preset is a chain of 14 blocks. A block's **id** (0–13) is a fixed slot in the preset; its
**category** says what effect it currently runs, because the 10 general slots can each hold any
general effect.

```
F0 7D 4E 32 70 <active_slot> <count=14> 14 x <block record, in signal-chain order> F7
F0 7D 4E 32 71 <block record> F7

block record (8 bytes):
  <id 0..13> <flags> <category> <model> <p0> <p1> <p2> <p3>
  flags: bit 0 on,
         bit 1 loaded (Amp / Cab blocks on model 0: the capture or IR is ready; always 1 otherwise),
         bit 2 long IR (2048 samples; Cab 1, model 0 only)
```

`BLOCK_SET_ENABLE <id> <bool>` turns a block on or off. `BLOCK_SET_PARAM <id> <index> <value>`
sets one of its four parameters (`value` 0–127). Block ids above 13 are ignored. Changing a block's
category or model, the chain order and everything else about a preset is editor-only.

Block ids:

| Id | Slot | Id | Slot |
|---|---|---|---|
| 0 | General 1 (default Gate) | 7 | General 6 (default Delay) |
| 1 | General 2 (default Comp) | 8 | General 7 (default Reverb) |
| 2 | General 3 (default Drive) | 9 | General 8 (default Pitch) |
| 3 | Amp 1 (NAM capture) | 10 | General 9 (default Filter) |
| 4 | Amp 2 (NAM capture) | 11 | General 10 (default Mod 2) |
| 5 | General 4 (default EQ) | 12 | Cab 1 (IR) |
| 6 | General 5 (default Mod 1) | 13 | Cab 2 (IR) |

Categories and models (`model` is the variant within the category). Full names and the four
parameter names of every model are in `sysex-catalog.json`, next to this document:

| Cat | Category | Models |
|---|---|---|
| 1 | Gate | 0 Classic Gate, 1 Hard Metal Gate, 2 Downward Expander |
| 2 | Compressor | 0 Opto, 1 VCA Studio, 2 Dyna, 3 Ross, 4 Blend, 5 CS-3, 6 FET, 7 Squeezer |
| 3 | Drive | 0 TS808 Overdrive, 1 Klon Centaur, 2 ProCo RAT, 3 Big Muff Fuzz, 4 Bluesbreaker, 5 Treble Booster, 6 Boss SD-1 |
| 4 | EQ | 0 3-Band Amp Stack, 1 Modern Mid-Scoop, 2 Warm British, 3 Studio Tilt, 4 3-Band Parametric, 5 10-Band Graphic, 6 5 / 10-Band Parametric, 7 5-Band Mesa Mark GEQ |
| 5 | Filter | 0 Auto-Wah (Env Up), 1 Funk Wah (Env Down), 2 CryBaby Manual Wah, 3 Q-Tron Bandpass, 4 LFO Filter |
| 6 | Mod 1 | 0 Stereo Chorus, 1 Tri-Chorus, 2 Classic Flanger, 3 Jet Thru-Zero Flanger, 4 Pitch Vibrato |
| 7 | Mod 2 | 0 4-Stage Phaser, 1 8-Stage Phaser, 2 Uni-Vibe, 3 Optical Tremolo, 4 Harmonic Tremolo, 5 Rotary Speaker |
| 8 | Pitch | 0 Octave Down (-1), 1 Octave Up, 2 Organ (-1 & +1), 3 Detune Doubler, 4 Whammy Pitch, 5 Drop Tune, 6 Harmonizer |
| 9 | Delay | 0 Tape Stereo, 1 Ping-Pong, 2 Crisp Digital, 3 Analog BBD, 4 Modulated Delay, 5 Slapback, 6 4-Tap, 7 Reverse, 8 Twin Echo |
| 10 | Reverb | 0 Hall, 1 Plate, 2 Spring, 3 Studio Room, 4 Ambient Shimmer (+1 Oct) |
| 11 | Acoustic Sim | 0 Dreadnought, 1 Jumbo, 2 Parlor, 3 Nylon, 4 12-String Dread, 5 12-String Jumbo |
| 12 | Audio Freeze | 0 Latch (Tap to Hold), 1 Momentary (Hold to Sustain) |
| 13 | Boost / Fuzz | 0 RC Booster, 1 Fuzz Face (Germanium), 2 Fuzz Face (Silicon) |
| 14 | Feedbacker | bits 0–1 harmonic (fundamental, octave, octave + fifth, two octaves), bit 2 Hold |
| 32 | Amp | 0 NAM capture, 1–16 built-in amps |
| 33 | Cab | 0 custom IR, 1–16 built-in cabs |

Some messages pack both into one byte, `category << 3 | model` (the type switches `0x18`-`0x1A` and MIDI map
action 25). A category has room for eight models there, so the Twin Echo goes by a number no Gate uses: **11**
(not `9 << 3 | 8` = 80, which is the Hall reverb).

`sysex-catalog.json` is generated from OpenRig's effect catalog by a test that fails when the file
is stale, so the two can't drift. A controller that meets a category or model it
doesn't know shows its number and labels the parameters "Param 1–4". New firmware may add
categories and models within protocol v1; it won't renumber existing ones.

### 4.6 Tuner (`0x49`) and meters (`0x42`)

```
F0 7D 4E 32 49 <active bool> <note> <cents+64> <locked bool> F7
F0 7D 4E 32 42 <in dB7> <out dB7> [private bytes] F7
```

- `note`: MIDI note number (69 = A4); `cents+64`: 64 is in tune, 0–127 = −64…+63 cents.
- Turn the tuner on and off with parameter 30. While on, the pedal streams `TUNER` at 25 per second
  to a subscribed controller, and sends one `TUNER` with `active` 0 when it turns off.
- `METERS`: guitar input and pedal output peak since the last message. Bytes after `out` are
  private (compressor and looper meters) and may change.

### 4.7 Looper: LOOPER (`0x0B`), LOOPER_STATE (`0x5C`)

`LOOPER <op> [a] [b]`. Loop `a`: `0`–`2` = loop 1–3, `3` = all loops, above 3 = the selected loop.

| Op | Does | a | b |
|---|---|---|---|
| 1 | Select loop | loop | |
| 2 | Footswitch tap on the selected loop: empty → record, recording → play, playing → mute, muted → unmute | | |
| 3 | Clear the selected loop | | |
| 4 | Stop all | | |
| 5 | Loop level | loop | 0–127 |
| 6 | Request `LOOPER_STATE` | | |
| 7 | Stop loop | loop | |
| 8 | Loop input level | loop | 0–127 |
| 9 | Tap loop (select it, then a press) | loop | |
| 10 | Clear loop | loop | |
| 11 / 12 / 13 | Loop bass / mid / treble | loop | 0–127, 64 flat (±12 dB) |
| 14 | Reverse | loop | 0 off, 1 on, 2 flip |
| 15 | Half speed | loop | 0 off, 1 on, 2 flip |

```
F0 7D 4E 32 5C <selected 0..3> <memory used %> <restart>
               3 x ( <state> <level> <length u14, tenths of a second> )
               [private bytes]
            F7
state: 0 empty, 1 recording, 2 playing, 3 muted
```

There is no overdub: layers go on the three loops, and loops 2 and 3 lock to loop 1's length (see
the pedal guide). Ops work in any footswitch mode once the looper's memory is ready; before that
only op 6 answers. Loops are not kept at power off.

### 4.8 PRESET_SET_NAME (`0x2B`, editor) and PRESET_NAME_ACK (`0x67`)

`<slot> <name_len 0..19> <name>`. Stored with the preset in flash. Ack `status`: `0` stored,
`1` slot empty, `2` flash write failed, `3` not installed (RAM test boot: shown until power off,
not written to flash). The pedal then sends `PRESETS`. Uploading a capture with a name replaces
the display name; the OpenRig app writes its own name again afterwards.

### 4.9 ERROR (`0x5F`)

`<cmd> <code>`: `1` unknown command, `2` not allowed in this role, `3` payload too short,
`4` busy (a firmware install, flash backup or install check is running; try again later). Busy
refuses `PRESET_SET_NAME` in every role, and a non-editor's `SET_PARAM`, `SELECT_PRESET`,
`LOOPER` and `BLOCK_SET_*`; reads, `HELLO`, `SUBSCRIBE` and `PING` still work. The pedal never
answers an `ERROR` it receives (so a MIDI loop can't ping-pong).

### 4.10 Chain topology: CHAIN_GET (`0x50`) and CHAIN (`0x4F`)

Read-only query for the active preset's signal-chain order, parallel split lanes, and split/merge
settings (requires feature bit 5, `PROTO_FEAT_CHAIN = 0x20`).

```
host  F0 7D 4E 32 50 F7
pedal F0 7D 4E 32 4F <active_slot> <count=14>
                     <order[0..13]> <lanes[0..13]>
                     <split_enabled> <split_type> <xover_cc>
                     <level_a> <level_b> <pan_a> <pan_b> <split_flags> <blend_cc>
                  F7
```

- `order[0..13]`: block ids (`0..13`) in signal-chain execution order.
- `lanes[id]`: routing lane for block id `id` (`0..13`): `0` pre-split (PRE), `1` Path A, `2` Path B, `3` post-merge (POST).
- `split_enabled`: `0` serial (all blocks run in `order`), `1` parallel split (`PRE -> A // B -> POST`).
- `split_type`: `0` Y-split, `1` crossover.
- `xover_cc`: `0..127` crossover frequency (80 Hz - 4000 Hz).
- `level_a`, `level_b`: `0..127` Path A / Path B output level (96 = 0 dB, 127 = +6 dB).
- `pan_a`, `pan_b`: `0..127` Path A / Path B stereo pan (0 = left, 64 = center, 127 = right).
- `split_flags`: bit 0 = invert Path B phase (180 degrees).
- `blend_cc`: `0..127` A/B blend (0 = 100% A, 64 = 100% A + 100% B, 127 = 100% B).

## 5. A typical controller session

```
host  F0 7D 4E 32 28 01 00 00 05 0B 54 6F 6E 65 78 43 74 72 6C 20 32 F7   HELLO, controller, tuner+looper, "TonexCtrl 2"
pedal F0 7D 4E 32 65 01 00 00 01 03 2E 10 03 0E 1F 00 01 F7               v1.0, fw 1.3.46, 16 slots, preset 4, 14 blocks
host  F0 7D 4E 32 2A F7                                                   PRESETS_GET
pedal F0 7D 4E 32 66 03 10 ... F7                                         16 names
host  F0 7D 4E 32 2C F7                                                   BLOCKS_GET
pedal F0 7D 4E 32 70 03 0E ... F7
host  F0 7D 4E 32 2D F7                                                   PARAMS_GET
pedal F0 7D 4E 32 77 0E 17 ... F7
...   footswitch 2 pressed:
host  F0 7D 4E 32 27 05 F7                                                SELECT_PRESET 6
pedal F0 7D 4E 32 77 0E 17 ... F7                                         the new preset's values
pedal F0 7D 4E 32 70 05 0E ... F7                                         and its chain
...   every 2 s:
host  F0 7D 4E 32 29 05 F7                                                SUBSCRIBE keep-alive
```

## 6. Versioning

- `proto_major` changes only for a change that breaks existing controllers. Version 1 is the
  contract in this document.
- `proto_minor` grows when messages or trailing fields are added. Controllers check `features`
  bits, not firmware numbers.
- Every change to this document lands in the same commit as the firmware that implements it, with
  a line in the changelog below.

### Changelog

- **1.0** (2026-12-08, firmware v1.3.46): first public profile: sessions and roles, parameters,
  presets with names, effect blocks, tuner / meter / looper streams on subscription, errors.
- firmware v1.3.49 (still 1.0): the editor can empty a preset slot; `PRESETS` is sent then too, with
  that slot empty. Nothing new for controllers to send.
- firmware v1.3.55 (still 1.0): each block remembers, per preset, the settings of every type it
  played, and the pedal's own MIDI mappings can switch a block's type (MIDI map action 25). A
  controller sees such a switch as a `BLOCK` record (`0x71`) with the new model and its settings.
  The type switch and the memory itself (`0x18`–`0x1A`, answers `0x1B`–`0x1D`) are editor only
  (`ERROR` 2 from other roles). Nothing new for controllers to send.
- firmware v1.3.60 (still 1.0): parameters 42 / 43, the Output Limiter and its ceiling; `PARAMS`
  carries 30 values.
- firmware v1.3.70 (still 1.0): parameter 44, Pedal Lock; `PARAMS` carries 31 values. Read
  `count`, as always, rather than assuming it.
- firmware v1.3.74 (still 1.0): parameter 44 is a knob lock, on (43–127, reported 64) or off; ALT
  and the footswitch are never locked. Holding ALT 3 s toggles it on the pedal, every change blinks
  the lights, and MIDI map action 26 flips it. Nothing new for controllers to send.
- firmware v1.3.78 (still 1.0): added read-only `CHAIN_GET` (`0x50`) returning `CHAIN` (`0x4F`) with
  chain order, per-block routing lanes, and parallel split/merge settings (advertised via feature bit 5,
  `0x20`).
- firmware v1.6.0 (still 1.0): added multiplexed v1.6 channel `SYSEX_V16_CMD` (`0x6B`) replying
  with `SYSEX_V16_REP` (`0x53`). GET operations and bulk GET `0x07` are allowed for controller and
  editor roles; SET operations (`op = 1`) require the editor role (`ERROR` code 2 otherwise). Stored
  slots `>= 127` use the stateless `0x6A <lo7> <hi7>` envelope (editor role required) on send and append trailing
  `<slot_hi7>` on reply (`0x7F` unwrapped = live preset; `0x7F` with `hi7 = 0` = stored slot 127).
- firmware v1.4.15 (still 1.0): `0x6B 0x09`, the footswitch options. A program change or a value sent
  by a controller plays without a click: presets cross over, knobs glide for about 20 ms. The pedal's
  own MIDI mappings can move a block's settings besides its four knobs (MIDI map action 28,
  `MM_ACT_SET_FX_EXTRA`: `arg0` = block, `arg1` = 0-3 the type's own extra settings, 4 Output Level,
  5 Wet Low Cut, 6 Wet High Cut, 7 Ducking, 8 Freeze Motion, 9 Shimmer Interval; ignored when the type
  has no such setting). Nothing new for controllers to send.

## 5. v1.6 Multiplexed Channel (`0x6B` -> `0x53`)

All messages use the standard header `F0 7D 4E 32 6B <sub> ... F7` and reply with
`F0 7D 4E 32 53 <sub> ... [<slot_hi7>] F7`. Every byte is 7-bit clean (`0x00`-`0x7F`).

| Sub | Name | Request payload | Reply payload (`0x53 <sub> ...`) |
|---|---|---|---|
| `0x01` | `preset_v2_flags` | `<op 0=get\|1=set> <slot\|0x7F> [<lo7> <hi7>]` | `<slot_lo7> <flags_lo7> <flags_hi7> [<slot_hi7>]` |
| `0x02` | `fx_out_vol` (#93) | `<op 0=get\|1=set> <slot\|0x7F> <blk 0..13 \| 0x7F=all> [<vol 0..127>]` (or 14 bytes when `blk=0x7F`) | `<slot_lo7> <14 x vol> [<slot_hi7>]` |
| `0x03` | `fx_ext_p` (#64, #77, #76, #90) | `<op 0=get\|1=set> <slot\|0x7F> <blk 0..13> [<p0> <p1> <p2> <p3>]` | `<slot_lo7> <blk> <p0> <p1> <p2> <p3> [<slot_hi7>]` |
| `0x04` | `looper_pos` | `<op 0=get\|1=set> <slot\|0x7F> [<pos 0=post\|1=pre>]` | `<slot_lo7> <pos> [<slot_hi7>]` |
| `0x05` | Footswitch Mode Order & Mask (global) | `<op 0=get\|1=set> [<mask 1..0x1F> <ord0..ord4>]` | `<mask> <ord0..ord4>` |
| `0x06` | Footswitch Hold Action & Arg (global) | `<op 0=get\|1=set> [<action 0..7> <arg0 0..127>]` | `<action> <arg0>` |
| `0x07` | Bulk GET all v1.6 preset extras | `<slot\|0x7F>` | `<slot_lo7> <flags_lo7> <flags_hi7> <looper_pos> <14 x fx_out_vol> <56 B fx_ext_p[14][4]> [<slot_hi7>]` |
| `0x08` | Envelope trigger (firmware v1.4.4) | `<op 0=get\|1=set> <slot\|0x7F> [<11 B env_trig_cfg_t>]` | `<slot_lo7> <11 B env_trig_cfg_t> [<slot_hi7>]` |
| `0x09` | Footswitch options (global, firmware v1.4.15) | `<op 0=get\|1=set> [<trigger 0..2> <active 0..2> <cycle 0..15> [ext_ctrl_mode]]` | `<trigger> <active> <cycle> <ext_ctrl_mode>` |
| `0x0D` | TONEX Pedal Stomp & Ext FS (v1.4.39/v1.4.45) | `<op 0=get\|1=set> <slot\|0x7F> [<6 B FS A/B/C> [4 B Ext FS 1/2]]` or `<op=2> <4 B Ext FS 1/2>` (`SET_ALL_EXT_FS`, editor only) | `<slot_lo7> <6 B FS A/B/C> <4 B Ext FS 1/2> [<slot_hi7>]` or `<0x02> <4 B Ext FS 1/2>` |
| `0x0E` | Per-preset Scenes 1-4 (v1.4.40) | `<op 0..8> ...` | `<op> ...` |
| `0x0F` | 256-entry Scoped MIDI Map (v1.4.44) | `<op 0..4> ...` | `<op> ...` |
| `0x11` | TONEX ONE+ BLE-MIDI Central diag/radar (opt-in `--cybt-central`, USB editor only, v1.4.45) | `<op 0=diag\|1=radar_scan\|2=radar_entry <idx>\|3=ping>` | `<op> ...` (7-bit packed telemetry/radar) |

Flag bits (`preset_v2_flags`):
- `0x01`: `PRESET_V2_FLAG_LOG_MIX` (audio log wet mix taper on Delay/Reverb/Plate)
- `0x02`: `PRESET_V2_FLAG_UNITY_DRIVE` (calibrated per-model unity output taper on Drive/Drive2)
- `0x04`: `PRESET_V2_FLAG_MTAP_LOUD` (4-Tap loud ceiling with feedback normalization)

- `fx_ext_p[blk][0]` on `FXCAT_DELAY` (`v1.4.8`, `#90`): per-block Kill Dry (`0`=inherit preset
  `FX_TONE_FLAG_KILL_DRY`, `1`=explicit OFF, `2`=explicit ON).
- `fx_ext_p[blk][1]` on `FX_REVERB` Spring (`v1.4.8`, `#76`): surf drip intensity (`0`=default 75%,
  `1..127`=0..100%).
- `fx_ext_p[blk][1..3]` on the Twin Echo (Delay type 8, `v1.4.16`): `[1]` Mod Rate (`0`=default 0.5 Hz,
  `1..127`=0.1..10 Hz), `[2]` Saturation (`0`=default 30%, `1..127`=0..100%), `[3]` Spacing, the first echo's
  place in the second's time (`0`=3/4, `1`=2/3, `2`=1/2, `3`=0.62; anything higher plays 3/4).
- `fx_ext_p[blk][0..2]` on the Harmonizer (Pitch type 6, `v1.4.45`, PR #168): second harmony voice shifted from
  the dry guitar using the same tracked pitch: `[0]` Voice 2 Interval (`0`=Off, `1..8`=`-6th..-3rd, +3rd..+6th`),
  `[1]` Balance (`0` or `64`=both full, `1`=Voice 1 only, `127`=Voice 2 only), `[2]` Stereo Spread (`0`=both
  centered, `127`=Voice 1 left / Voice 2 right).
- TONEX Pedal Stomp & Ext FS action `16` (`PEDAL_FS_TOGGLE_STOMP_MODE`, `v1.4.45`, `#200`): toggles between
  Preset Mode (0) and Stomp Mode (1), exiting Looper Mode cleanly back to Preset Mode.
- TONEX Pedal bulk `SET_ALL_EXT_FS` (`0x6B 0x0D 0x02 <e0_act> <e0_arg> <e1_act> <e1_arg>`, editor only, `v1.4.45`):
  atomically sanitizes and writes the 2 external footswitch pairs to live `g_dsp.ext_fs` and every occupied preset slot
  in SDRAM `preset_store` (leaving each slot's `pedal_fs[0..2]`, scenes, effects, and name untouched), marking each
  updated slot dirty for persistence, and replies `0x53 0x0D 0x02 <e0_act> <e0_arg> <e1_act> <e1_arg>`.

Footswitch options (`0x09`); older firmware answers `ERROR` code 1 (unknown command):
- `trigger`: `0`=when a footswitch is let go, `1`=on press, after the 40 ms in which A+B or B+C can still come
  together (TONEX Pedal; on a ToneX One the same as `2`), `2`=on press, at once. With `1` and `2` the hold
  actions are off, but for the Looper's.
- `active` (TONEX Pedal), what the switch of the preset that plays does: `0`=bypass on/off, `1`=nothing (it only
  ends a bypass), `2`=play the saved preset again, unsaved edits gone.
- `cycle`, what Extended Cycle steps through on a ToneX One: `0`=its list, `1` (or `15`)=the filled presets of the
  bank of 15 that plays, `2..14`=those in the first 2..14 slots of that bank.

Hold actions (`0x06`): `0`=Tuner (3 s), `1`=Bypass (3 s), `2`=Clear Looper (3 s), `3`=Freeze
momentary (>=250 ms), `4`=Tap Tempo (>=250 ms), `5`=Toggle Block (`arg0` = `0..13`, >=250 ms),
`6`=Momentary Stutter Looper (>=250 ms, 100-500 ms BPM-synced slice), `7`=Off.

## 6. Exact Beat Clock and Beat One (`v1.4.7`, `#141`)

- `HELLO_REPLY` advertises `PROTO_FEAT_BEAT` (`0x80`, bit 7) when the firmware supports the exact
  beat clock.
- `TEMPO` (`0x4F`) sub-op `0x04` (editor-only): `F0 7D 4E 32 4F 04 <what> [<bpm_x10 hi7> <bpm_x10 lo7>] F7`
  - `<what>`: `0` = tempo only, `1` = reset beat clock to Beat One (holds phase locked for synced Tremolo and Slicer
    and flashes all LEDs briefly), `2` = release Beat One lock (free-running exact tempo speed).
  - Optional `<bpm_x10 hi7> <bpm_x10 lo7>` updates the BPM live/volatile only (not saved to QSPI
    flash) so controllers can update tempo per song without flash wear; when BPM changes, synced
    blocks update and the pedal sends `0x73` FX state.
- MIDI map action `MM_ACT_BEAT_ONE` (`27`) triggers Beat One directly from a mapped controller.
- **LFO Auto-Filter tempo sync and 24-PPQN external MIDI Clock (`v1.4.45`, `#193`):**
  - Filter sub-model 4 (LFO Auto-Filter) supports beat divisions (`TEMPO_KIND_FILTER`) and locks phase to the
    exact beat clock / Beat One.
  - Incoming MIDI System Real-Time bytes (`0xF8` Clock, `0xFA` Start, `0xFB` Continue, `0xFC` Stop) are
    accepted on all four transports (USB Device MIDI, USB Host Controller MIDI, 5-pin DIN MIDI, and BLE-MIDI).
    `0xF8` updates the live volatile BPM (40.0-240.0 BPM, no flash writes or preset dirtying), and `0xFA` Start
    locks Beat One immediately.

### Changelog (v1.4.45)

- firmware v1.4.45 (still 1.0):
  - `PROTO_FEAT_USB_DI` (`0x2000`, bit 13) advertises the TONEX Pedal's dedicated UAC2 capture channel 3 dry DI.
  - `PARAMS` carries 38 values (ids 14-51), adding global separate L/R analog output levels (`PARAM 49..51`) and
    assignable knob targets `KNOB_EXT` 34 (`OUTL`) and 35 (`OUTR`).
  - LFO Auto-Filter (Filter sub 4) tempo sync plus 24-PPQN external MIDI Clock (`0xF8`/`0xFA`/`0xFB`/`0xFC`)
    across USB Device, USB Host, DIN MIDI, and BLE-MIDI.
  - Harmonizer (Pitch sub 6) dual-voice `fx_ext_p[0..2]` (Voice 2 interval, balance, stereo spread).
  - TONEX Pedal Stomp/Ext FS action `PEDAL_FS_TOGGLE_STOMP_MODE = 16` and atomic bulk Ext FS op `0x6B 0x0D 0x02`
    (`SET_ALL_EXT_FS`).
  - Opt-in TONEX ONE+ `--cybt-central` diagnostics/radar under `0x6B 0x11` (USB editor only).
