# Where the ToneX app's tables and the firmware disagree

Found while building the catalogue (2026-12-08). The catalogue follows the **firmware**: what the
pedal (and `openrig-fx`) actually does. When ToneX adopts the catalogue (ledger row "Effect
catalogue"), each of these readouts changes in the app.

## Readouts

- **Gate**
  - Hard Gate uses the Classic ranges in the app; really release 8–188 ms and hold 0–63.5 ms, p3 unused.
  - Floor shown 0–100 %; it is a 0–0.35 gain: Mute, then −51 to −9.1 dB.
  - Expander at 127 shown ∞:1; effectively 31:1.
- **Comp**
  - Dyna and Ross Tone at 0 labelled "stock"; it is the bottom of the sweep (4.50 kHz, 6.00 kHz).
  - The app's Opto default differs from the firmware's [56,48,20,56].
- **Drive:** Level, Tone and Blend shown as %; really dB (Mute to +6.8 dB), Hz, and the true clean
  share (TS808 starts at 14 %, Bluesbreaker 22 %, Treble 10 %).
- **Boost / Fuzz** (fw v1.3.46)
  - RC Booster Volume shown as %; really dB, Mute to +6.8 dB. 64 is +0.9 dB; unity is about 58.
  - Fuzz Face Volume shown as %; really dB of `p2 * 2.2 / 127 * 0.8` on the clipped stage, Mute to +4.9 dB.
  - Fuzz Face Input shown as %; it is an audio taper `t³`: Mute at 0, -17.9 dB at 64, 0 dB at 127.
  - Fuzz Face Bias shown as "50% Sweet spot" with zone words (Starved 0–24, Gated 25–52, Sweet spot
    53–76, Round 77+): the firmware has no zones, and the readout is 14 characters (limit 9). The
    catalogue shows a plain 0–100 % and explains the zones in the blurb.
  - Agree: RC Gain (`1 + 9 g²`, 0 to +20 dB), Bass / Treble (`(v - 64) * 15 / 63` on both sides, so 0 is
    -15.2 dB), Fuzz as 0–100 % (kept as % on purpose: its stage gain in dB reads like an output level).
- **Feedbacker** (fw v1.3.46)
  - Level shown as "160% of the note" (16 characters, limit 9): the catalogue shows 0–160 % (`1.6 t²`,
    41 % at 64) and says "of the note" in the blurb.
  - Sensitivity shown as "until -60 dB" (12 characters): the catalogue shows -12.0 to -60.0 dB.
  - Agree: Onset 100 ms to 3.20 s (`100 * 2^(5 t)` with the firmware's `fast_exp2`, 573 ms at 64),
    Drift as 0–100 %.
- **EQ**
  - Tone-stack bands shown as %; they run −12 to +8 dB, 64 is +0.1 dB.
  - Presence is ±6 dB but 64 is +2.0 dB; flat is about 42.
  - Mesa (sub 7) with the 5-band flag: the firmware runs a 5-band parametric, the app shows the Mesa graphic.
- **Mod 1:** Vibrato's rate spans 0.12–8.62 Hz, not 5.5 Hz wide. Tri-Chorus and Vibrato p3 unused but shown.
- **Mod 2:** Rotary is 0.8–8.0 Hz, not 0.15–6.65 Hz; its p3 is unused but shown as "Stereo Spread".
  The two tremolos span 10.5 Hz.
- **Delay**
  - Feedback tops out at 85 % (Slapback 35 %), not 100 %. Mix is the echo level, 0–85 %.
  - Mod Delay p3 sets depth and tone; Tape p3 sets tone and wow.
  - Time at 64 is 622 ms (the firmware comment says 619).
- **Reverb:** Mix tops out at 78 %. Kill Dry exists only on the Delay.
- **Levels:** amp and cab level at 64 is +0.1 dB, NAM output at 64 is +0.07 dB; the app shows 0.0 dB.
- **Mic distance:** the app uses (v/127)^1.6 × 24″, the firmware is linear (at 64: 8.0″ vs 12.1″).
- **Pitch:** "Tracking" / "Smoothness" in the app is a pitch window in ms. Octave levels reach
  135 %, Organ Sub 125 %, Up and Dry 115 %. Several app readouts exceed 9 characters.
- **Acoustic:** Tone reaches −102 % at 0, from the firmware's (v−64)/63.
- **2^x approximations:** amp, cab and Freeze each use their own; `Pow2` matches each module
  exactly (the standard one put 7 amp-level readouts 0.1 dB off).

## Labels, defaults, sync

- `default_param_labels` is wrong for NAM ("Bass / Trim"), Acoustic and Freeze.
- The app's category defaults differ from the firmware's for Pitch, Drive, Filter, Mod, Mod 2, Reverb.
- App bugs the catalogue fixes: SD-1 shown as "TS808"; the Mesa EQ shown as "3-Band EQ";
  double-click resetting to the slot default instead of the model's own (`default_block()`).
- Tempo sync: Mod 1 assumes 0.12 + 5.5 Hz for every model (wrong for Vibrato); Mod 2 assumes
  0.15–6.65 Hz (wrong for Rotary and the tremolos); the app offers 5 note values, the catalogue 11.
  The app's delay sync falls back to the short 40–435 ms curve without the long delay memory: that
  is pedal-specific, so the catalogue covers only the long-memory curve.
- The Freeze `&1` is confirmed not a bug.

- Boost / Fuzz defaults: the firmware has none; the catalogue uses the app's `drive2_circuit_defaults`
  (RC Booster [40,64,64,64], Fuzz Face [100,64,60,127]) and its six factory presets. Switching RC
  Booster <-> Fuzz Face loads the other circuit's defaults, as in the app (`ModelSpec::circuit`,
  `catalog::knobs_carry_over`, `Chain::set_model`); Germanium <-> Silicon keeps the knobs.

- Feedbacker defaults: the firmware has none; the Auto models use the app's family default
  [96,64,90,30], and the Hold models its Hold preset [100,10,127,25] (the app has one default for all,
  and a 2 s Onset makes a held trigger feel late). The six presets are the app's; "On-Demand Feedback
  (Hold, CC 33)" drops "CC 33", a pedal mapping. All eight models are one circuit: switching keeps the
  knobs.

## Defaults chosen (no firmware or app default existed)

drive.sd1 [48,64,72,0]; eq.param3 / graphic10 / param10 / mesa5 [64,64,64,64] (knobs unused);
pitch.harmonizer [0,0,73,64]; delay.four_tap [72,40,40,64]; delay.reverse [74,30,70,90];
reverb.studio_plate [64,40,44,100], cloud [90,50,60,127]; pitch.glide [95,34,49,127] (the app's
PITCH_GLIDE_DEFAULTS: +12 st, 150 ms rise, 300 ms fall, all glide); delay.plain is retired (catalog
`RETIRED`: it loads as delay.digital);
Jumbo, Parlor, Nylon, both 12-strings [110,64,28,64]; amp.jc120 [40,48,72,64], dumble
[70,64,64,64], rockerverb [72,70,62,64], mark [80,60,68,64], be100 [78,66,68,64], vh4
[80,58,70,64], b7k [64,64,70,64]; cab.custom [0,127,64,0]; cabs 4, 6, 7, 10–14, 16 the firmware
cab default [36,98,64,0].

## Firmware quirks

Firmware behaviours (fw v1.3.46) the ports keep bit-exact so the parity harness stays at -inf.
**Likely firmware bugs**, worth fixing in the firmware and then here (update the parity cases too):

- **Likely bug: stale half-speed phase after a clear / re-record.** `sub` (the half-speed
  in-between flag) is reset only by `restart_all` and by switching half speed itself, not by
  `start_rec`, `clear_loop` or `finish_rec`. A loop cleared on an in-between frame and recorded again
  with half speed on starts its first post-seam frame as an in-between frame (half a frame late).
  Parity case `looper_modes_stale_sub`.
- **Likely bug: the ALT anchor is never cleared.** `looper_alt_begin` sets it at an ALT press in
  Looper mode, nothing resets it at release, so `looper_alt_turn` keeps comparing against the last
  ALT press's knob position. Harmless on the pedal (only called with ALT held), but a stale anchor
  from a previous press decides the first step. Parity case `looper_modes_alt`.

Kept as designed (listed so nobody "fixes" one side only):

- `set_mode(all loops)` also sets the mode on empty loops, while `looper_mode_on(all loops)` counts
  only loops holding audio (a flip with every loop empty turns the mode on for all three).
- A loop closed with reverse already on plays forward through the 8 ms seam bake, then turns around
  (modes wait for the bake).
- Boost / Fuzz: the RC Booster and the Fuzz Faces share the slot's `drv_lp` / `drv_lp2` with different
  meanings (RC: Bass / Treble split low-passes; Fuzz: input / output low-passes), so a switch between
  them starts from the other circuit's filter state (a short transient), and `drv_env` keeps the
  value of the last Fuzz Face stretch across an RC Booster stretch. A category change clears it all.
- Boost / Fuzz: the RC Booster's headroom stage (`1.6 * fast_tanh(y / 1.6)`) is slightly non-linear
  even at Gain 0.
- Feedbacker: holding the trigger before any note was read does nothing (no pitch yet, `f0 = 0`).
- Feedbacker: in Auto, holding the trigger forces the bloom in even on a note that was never picked
  (no fresh `armed`), as long as a pitch was read.
- Feedbacker: a new block starts counting tuner readings from the one current when it was made
  (`feedback_reset_slot` reads `seq` between blocks), so a reading that lands in its first block is
  taken. openrig takes it at the block's first run (`PitchRead::seq0`), the same reading.
- Feedbacker: the pitch tracking runs on for 3 blocks after the last Feedbacker block (`tuner_track`
  sets 3, `tuner_process_48` counts down before the chain), and the first block of a new Feedbacker
  gets no level (the tracking starts the block after). While nothing tracks, the tuner's level reads 0
  and its YIN window goes stale; a muting tuner skips the chain, so the Feedbacker pauses with it.
- Feedbacker: Hold mode ignores Onset as a delay (the press brings it in at once); Onset only sets
  how fast it swells (`0.6 * Onset`, at least 80 ms). A switched-off Feedbacker still ringing runs
  with `on = 0` and fades over about 40 ms whatever the trails setting; once silent it is skipped
  with its state kept.
