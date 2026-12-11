# Changelog

All notable changes to **OpenRig for ToneX One** (and its bundled ARM NAM A2-Lite firmware) are documented in this file.

## [v1.4.90] - 2026-12-11 (Bundled Firmware v1.3.57)

### New
- **Import all presets, names, per-type settings, and MIDI mappings from the pedal.** Connect a fresh phone, tablet, or second computer to a ToneX One and pull everything stored on the pedal in one click: all 16 slots, preset names, per-type saved settings, custom pedal knob assignments, and onboard MIDI mappings (captures and IRs already in pedal flash keep playing as stored). Fresh installs show a one-click import banner automatically; existing installs can use **Import all from pedal** in the Setlist `...` menu or **Pull from Pedal** next to Push to Pedal without overwriting existing setlists.
- **Unified Android package ID (`com.askit.openrig`, `OpenRig-for-ToneX-One-v1.4.90-android.1.apk`).** Switched the Android APK package ID from `fun.askit.openrig.tonexone` to `com.askit.openrig` so Android installs upgrade seamlessly into the upcoming unified multi-driver OpenRig app. (If you installed `v1.4.89-android.1`, uninstall the old package before or after installing `v1.4.90-android.1`.)

## [v1.4.89] - 2026-12-11 (Bundled Firmware v1.3.57)

### New
- **Android app release (`OpenRig-for-ToneX-One-v1.4.89-android.1.apk`, arm64-v8a, Android 10+):** Full OpenRig for ToneX One on Android with adaptive phone and tablet layouts (`openrig-core 1.31.0`), native Android text dialogs and number pad, USB-OTG pedal link, Bluetooth LE MIDI controllers in the MIDI menu, TONE3000 cloud browser with built-in key, AAudio low-latency DI looper/monitor (`openrig-audio 1.8.0`), USB firmware Step 1 RAM boot (`tonex-sdp` over `openrig-usb`) + Steps 2/3 over USB MIDI, and SHA-256 verified in-app updates signed with the persistent OpenRig release key (16 KB page-aligned, `targetSdk 35`).

### Improved
- **Cleaner Studio Plate and Cloud reverbs with 32-bit float tank and anti-aliasing.** Upgraded the Dattorro figure-of-eight reverb tank (`Studio Plate` and `Cloud`) from 16-bit half-float (`fp16`) with boxcar/linear resampling to a 32-bit `float` tank with 2nd-order 8.5 kHz Butterworth anti-aliasing and reconstruction filters, cutting 48 kHz high-frequency quantization hiss and ultrasonic mirror images by 58 dB (`-61.5 dB` -> `-119.5 dB`). Lifted internal tank headroom to `+/-4.0` (+12 dB) so hot amp/NAM signals no longer clip inside the feedback loop, trimmed output gain, and refined input bandwidth, damping, and modulation depth.

### Firmware v1.3.57
- Hybrid zero-wait TCM + SDRAM 32-bit `float` Dattorro tank (`fx_plate.c`, `fx_plate.h`, `fx.c`, `test_plate_reverb.c`): keeps all short, high-touch lines (`in_ap[0..3]`, `ap1..4`, `d4`, 27.6 KB) inside existing `rev_tank_t` in zero-wait DTCM/OCRAM and places only the 3 long delays (`d1..d3`, 32.8 KB) in SDRAM (`~7-8%` CPU overhead, matching classic reverbs closely).
- Matched bit-for-bit in `openrig-fx` (`dsp/plate.rs`).

## [v1.4.88] - 2026-12-11 (Bundled Firmware v1.3.56)

### Fixed
- **Clean input headroom and proper NAM gain staging (dual-ADC HDR stitching).** The ToneX One digitizes its 1/4" guitar input through two parallel AK4619VN channels: a high-gain low-noise path (`ADC1L`, +21.54 dB hotter) and a high-headroom path (`ADC1R`, ~+12 dBu full scale). Earlier firmware averaged the two channels, which added ~+16 dB of unintended gain and passed `ADC1L` hard-clipping straight into the signal chain on hot bridge humbuckers even with all blocks off and Input Trim turned down. Firmware v1.3.56 stitches both ADCs onto the true `ADC1R` reference scale (with 1-sample TDM128 phase alignment): quiet passages and sustain tails use the low-noise `ADC1L` path (~123 dB dynamic range), while loud pick attacks crossfade seamlessly to `ADC1R` with full headroom and zero clipping, matching standard DAW / HX Stomp / NAM capture calibration at `0 dB` Input Trim. Install firmware v1.3.56 from the Firmware page.
- **No USB audio glitches or noise artifacts when saving presets on macOS (GitHub #35).** Saving a preset or global setting now smoothly fades both the 1/4" output and USB Audio IN to digital silence over 8 ms, keeps the UAC2 High-Speed interrupt streaming exact constant-rate 48.000 kHz silence with frozen clock/feedback servos while flash writes run (`0` missed microframes, `0` short packets, `0` feedback swings), and fades cleanly back in over 8 ms when the save finishes.

### Firmware v1.3.56
- Dual-ADC HDR input stitcher (`hdr_adc.h`, host tests `test_hdr_adc.c`): aligns `ADC1R` by 1 sample to match SAI1 TDM128 `ADC1L` timing, normalizes `ADC1L` by measured ratio `11.944` (+21.543 dB, in-phase), and drives a C1 smoothstep crossfade (`0.40..0.75` FS, well below the `0.95` clip knee) from a zero-attack, ~42 ms-release peak envelope.
- Glitch-free USB audio across flash writes (`out_hold.h`, `test_out_hold.c`, `dsp.c`, `usb_uac2.c`, `qspi_ro.c`, `main.c`): unifies the 8 ms hold fade across both 1/4" DAC and USB Audio IN, keeps ITCM `u2_isr` and `sai1_isr` enabled during QSPI sector erase/program (with mandatory 4096-byte read-back verification) and pin reclaim without re-running `qspi_ro_init()`, and freezes UAC2 IN/OUT clock servos while emitting nominal 48.000 kHz silence during saves.

## [v1.4.87] - 2026-12-10 (Bundled Firmware v1.3.55)

### New
- **Every effect type keeps its own settings, in each preset.** Switch a reverb from Hall to Plate and Plate starts from its own settings, not Hall's knobs; switch back and Hall is exactly as you left it. It works for every block with types: the effect slots (a Delay slot you turned into a Reverb and back is your delay again), the types within an effect, the amps and the cabs. A type keeps its knobs, its Tempo Sync division and its own extras (delay and reverb wet cuts, Kill Dry, the gate's sidechain, the EQ's cuts and bands, a cab's mics). A type you never used in that preset starts from its own defaults. The settings are saved with the preset and go with it into backups, exports, copy and paste, undo and A/B. A type with changes you haven't saved shows a red * next to its name, even while another type plays, so you can see where an unsaved change is.
- **A button or key for any type.** Right-click a type (or the Cab picker) and learn a MIDI button or a computer key for it: a press switches that block to that type, with its own settings, and leaves it on or off as it was. With a controller plugged into the pedal, it works without the computer.
- The pedal now does the type switching itself, so OpenRig, your keys and a MIDI controller always give the same result. Needs firmware v1.3.55 (install it from the Firmware page); with older firmware OpenRig switches types as before.

### Fixed
- A delay's or reverb's Wet Low Cut and Wet High Cut, Kill Dry and the gate's Key Source turn red when changed and not saved, like every other setting, with the saved value shown.
- Removing mappings from the MIDI or Keys list in the top bar keeps the list open, so you can remove several in a row. A click outside it or Esc closes it.

### Firmware v1.3.55
- Each preset keeps a memory of what each of its blocks' types was set to, in its own 4 KB of flash next to the presets; the preset format is unchanged, so presets and backups made before keep working.
- SysEx `0x18` switches a block's type with the type rules (2 delays, reverbs, pitches and Mod 1 effects, 2 rotary speakers, Freeze Momentary lets go, Cab 1's long IR turns Cab 2 off); `0x19` / `0x1A` read and write a preset's memory (answers `0x1C`, `0x1B`, `0x1D`). Editor only.
- MIDI map action 25 Set Block Type: `arg0` the type, bits 3 to 6 of `arg1` the block. Its light is lit while the block plays that type.
- The SDRAM code window grows from 64 to 128 KB.

## [v1.4.86] - 2026-12-10 (Bundled Firmware v1.3.54)

### New
- **See your signal live on the EQ.** While you play, the EQ block shows what goes into it and what comes out. On the parametric EQs, the input is a grey area and the output a light line behind the EQ curve, so you can see each band at work. On the 10-band graphic and the 5-band Mesa EQ, each fader has two level columns behind it, in on the left and out on the right. A **Live signal** choice above the graph picks Off, In, Out or In + Out, and OpenRig remembers it. The pedal analyses the EQ block itself, only while the EQ is on screen. Needs firmware v1.3.54 (install it from the Firmware page); with older firmware the EQ shows as before.

### Firmware v1.3.54
- SysEx `0x53 <block>` starts the live spectrum of that block's input and output (or keeps it going for 3 s; `0x7F` stops it). The pedal answers `0x7A <block> <64 in> <64 out>` about 25 times a second, only while USB MIDI is idle: 64 log bands from 20 Hz to 20 kHz, energy per band, one byte each (0 = -96 dBFS, 127 = 0 dBFS).
- A 2048-point real FFT (Hann window) of the block's input and output, run from ITCM in the main loop; the audio path only copies samples into two rings, and only for the block being shown.

## [v1.4.85] - 2026-12-10 (Bundled Firmware v1.3.53)

### New
- **Four new effects.** **Reverse Delay** plays each echo backwards (Time 20 ms to 1 s). **Studio Plate** is a bright, smooth plate, and **Cloud** a deep, slowly moving reverb that rings almost forever at full Decay. **Pitch Glide** is a momentary whammy: switched on, it glides to its Interval (up to 24 semitones up or down) over Rise; switched off, it glides back over Fall. Each has factory presets and shows on its block's tile.
- **24-bit USB audio.** The pedal now streams 24-bit over High-Speed USB (UAC2), with no driver to install on Windows 10/11, macOS and Linux. The OUT card has a **USB audio format** setting, saved on the pedal: *24-bit · High-Speed* (the default) or *16-bit · Compatibility* (the old mode). Its "Now:" line says what the link really runs, and why it is 16-bit on a USB port that only does Full-Speed. Switching makes the pedal reconnect for about a second.

### Fixed
- **The tuner reads true pitch.** G strings read 7 cents sharp, and low and high E 3 cents sharp, so tuning to the pedal left them flat.
- The CPU readout for Feedbacker and Harmonizer matches what they cost while you play (their pitch tracking runs only on signal).

### Firmware v1.3.53
- Delay model 7 Reverse: each chunk of Time played backwards by two raised-cosine read heads half a chunk apart; the line holds twice the Time, so the knob spans 20 ms to 1 s.
- Reverb models 5 Studio Plate and 6 Cloud: a figure-of-eight tank after Dattorro (1997) at 24 kHz. Reverb sub 7 runs the Hall settings, as before.
- Pitch model 7 Pitch Glide: it keeps running while switched off, so it can glide back.
- USB audio: UAC2 over High-Speed with 24-bit in and out (feedback served from the SOF interrupt), UAC1 kept as a saved setting; SysEx `0x51` sets it, `0x58` reports the setting and the link. The cold code slot grows from 64 to 128 KB.
- Hot code is carried in the cold blob and copied into free ITCM at boot; the tuner's and Feedbacker's YIN buffers moved to zero-wait ITCM.
- Tuner: exact log2 (worst error 0.0003 cents from 38 to 1350 Hz).
- Built on v1.3.52: tap tempo and tempo sync per preset are included.

## [v1.4.84] - 2026-12-10 (Bundled Firmware v1.3.52)

### New
- **Tap tempo works on the pedal alone.** Map a controller button to Tap (right-click Tap next to the BPM) and it sets the tempo with the controller plugged straight into the pedal, no computer needed. Every tap flashes the pedal's lights (except in Looper mode and the tuner), a delay on Free jumps to one beat of the new tempo (an edit to the preset, like turning its Time knob), and the pedal keeps the BPM after a power cycle. Install firmware v1.3.52 from the Firmware page to get it. (MIDI Captain user, YouTube)
- **Tempo Sync is saved with each preset, per block.** A preset can sync its delay to 1/8 dotted and leave its chorus free, and the next preset brings its own. Before, one setting covered every preset and was lost when the app closed.
- A delay or modulation that follows the tempo no longer marks the preset as edited when the BPM changes.
- On older firmware, OpenRig says next to Tempo Sync and on the Tap button that they work only while OpenRig runs.

### Fixed
- **Pitch Vibrato and Rotary show their real speed, and sync to the right one.** Pitch Vibrato's Rate reaches 8.62 Hz and the Rotary's horn 0.8 to 8 Hz; the readouts and Tempo Sync used other models' ranges.

### Firmware v1.3.52
- Tap tempo (`tempo.h`): MIDI map action 24 counts taps on the press (last 5, gaps over 2 s restart, 0.15 to 2 s count, whole BPM 40 to 240) with a 1 ms clock from the cycle counter, and flashes the LEDs on each tap. The BPM is kept in flash ("TMP1", after the output modes) 2 s after it last changed.
- Tempo sync per preset and block: 16 x 16 B after the 4-Tap settings in the persisted pool (no magic = all Free). Each tick re-derives the p0 of synced Delay / Mod / Mod 2 blocks from the BPM, so model changes and the SDRAM delays are followed; a preset change applies it at once. A p0 set by hand frees the block; a synced p0 is not an unsaved edit.
- SysEx `0x4F` TEMPO: 00 set BPM (x10, 14 bit), 01 tap, 02 one block's division, 03 every block's, for a slot or the live preset. The `0x73` / `0x63` dumps carry the 14 divisions and the BPM after the 4-Tap settings.
- The Delay Time and Mod / Mod 2 / Rotary Rate curves moved to `fx_curves.h`, shared by the DSP and tempo sync (same values).

## [v1.4.83] - 2026-12-09 (Bundled Firmware v1.3.51)

### Changed
- **Backups count up in KB.** Stock Firmware Backup, Restore Stock and Install show how much is done, e.g. **8,612 / 16,384 KB · 101 KB/s · ~78s left**, so a slow stretch still visibly moves.
- **Click the backup's file name to see it in its folder.** It opens Explorer (Finder on macOS, the folder on Linux) with the file selected.

### Fixed
- **Backup errors no longer point to a closed GitHub issue.** They ask you to open a new issue and paste the line shown.

## [v1.4.82] - 2026-12-09 (Bundled Firmware v1.3.51)

### Fixed
- **A cab IR downloaded from TONE3000 loads into the cab.** Before, a file dialog opened instead and the download wasn't used. In the TONE3000 window's **On this computer** list, an IR's button now reads **Load -> S1 Cab1** and loads it into that cab, not into a NAM block as a capture. The target buttons read **NAM 1 / Cab 1** and **NAM 2 / Cab 2**: a capture goes into the NAM block, an IR into the cab. The **Download** button says which one it fills. Long IRs still ask how to load them, and a download finishing while that question is open waits for your answer. (robbah99, #30)

## [v1.4.81] - 2026-12-09 (Bundled Firmware v1.3.51)

### New
- **Choose what goes to the computer and what you hear, separately** (OUTPUT card; Gear Forum, hubula and Sascha Franck). Install firmware v1.3.51 from the Firmware page to get it.
  - **USB to computer** (what your DAW records, Windows' "ToneX One Line Out"): Stereo amp, L amp · R dry, Stereo dry, or None. Stereo dry sends the clean guitar to amp plugins.
  - **Headphones / line out** (what you hear): the same four. None with "Mix in computer playback" on is direct monitoring off: you hear only what the computer plays back, your plugins included.
  - Each row has **Global / Per preset**. Presets on Global share one value: change it on any of them and they all follow. A Per preset preset keeps its own, saved with the preset. Footswitch and MIDI preset changes follow it too.
  - Your presets sound as before: stereo wet presets start on Global (Stereo amp), and wet left / dry right presets keep that on both outputs as their own.

### Fixed
- **Looper layers stay in time with loop 1** (r/tonex, mirapibe). Install firmware v1.3.51 from the Firmware page to get it.
  - Closing loop 2 or 3 a little late trims the take back to the cycle, as before, but the layer was then heard late by as much as you were late. Now it plays exactly where you played it.
  - After stop all, starting the loops again put a layer recorded part-way into loop 1 back at its own start, out of time. Now every loop comes back where it belongs.
  - Reverse and half speed now keep a loop on loop 1's beat. Turned on at any moment, the loop turns over in time, with a short crossfade so it doesn't click. A loop set to reverse while it records lines up too.
  - The white flash on a playing loop now marks its top in time with loop 1.
- **A new loop no longer takes on another loop's reverse, half speed, tone or level.** Every new or re-recorded loop starts forward, at normal speed, flat and at full level. With all loops selected, reverse and half speed only turn loops that hold audio. And a quick ALT + knob flick no longer also steps to the next loop, which could make the knobs set a different loop than the one you meant.
- **The OUTPUT card lines up.** Every label sits on the same line as its buttons and menus, and each row's controls start at the same place. "Alternative PC outputs" is always below the pedal outputs.

### Firmware v1.3.51
- Looper sync (#151): a cycle-phase counter and a per-loop top frame keep every loop that is a whole number of cycles in time, also reversed or at half speed. A late close carries on from where the take ran to, stop all and restart starts every loop from its own top, and a mode change moves the read head to the nearest in-time place with an 8 ms crossfade from the old head. A take starts with fresh playback settings (record level kept), clear resets them, all-loops modes skip empty loops, and an ALT + knob mode flip ends the ALT tap at once.
- Output modes: separate USB and headphone mixes of amp and dry, or off (per channel, ~5 ms crossfade, no clicks), each Global or per preset. SysEx SET_PARAM 37–41 (USB mode, Headphones mode, their per-preset flags, playback mix), PARAMS now carries ids 14–41. The Global values are kept in flash next to the MIDI-map LED block; a preset's choice uses its existing output byte, so the preset layout is unchanged. The internal test riff is a live switch (SET_PARAM 20 ≥ 96).

## [v1.4.80] - 2026-12-09 (Bundled Firmware v1.3.50)

### Fixed
- **No more thump or click when switching presets.** Install firmware v1.3.50 from the Firmware page to get it. (#25)
  - Switching into a preset with a NAM capture (a loud high-gain one most of all) could thump, because the capture played while it was still settling. Now it warms up out of earshot and comes in once it's ready. The second NAM block of a preset joins the same way when you turn it on.
  - With a note ringing, switching could click when a preset had Chorus, Flanger, Rotary or Pitch on. Those effects replayed a few milliseconds of the old preset's sound before catching up. Now they start clean, and with trails on, effects placed after the Delay / Reverb keep ringing through the switch.
  - The guitar signal fades down and back up with the output during a switch, so the new preset's amp and effects aren't hit by a full-level note.

### Firmware v1.3.50
- Preset switches warm a NAM capture up in the spare engine before it's heard, and seed the capture's DC filter, so it comes in without a step. A NAM turned on while its engine still warms up waits until it's ready. The modulation and pitch delay lines are cleared in the background during a switch, except the ones trails keep. The chain input fades with the output, and a switch takes about as long to set up as in v1.3.49.

## [v1.4.79] - 2026-12-09 (Bundled Firmware v1.3.49)

### Changed
- **Undo, Redo and Panels in the top bar are icons.** Undo and Redo are curved arrows (the hover names the step, "Undo: Gain"), and Panels is a window-layout icon that turns amber while a section is hidden (the hover says how many are shown). They're drawn by OpenRig, so they look the same on Windows, macOS and Linux.

## [v1.4.78] - 2026-12-09 (Bundled Firmware v1.3.49)

### New
- **Stage view: a full-screen screen for playing live.** Press **Stage** in the top bar (Esc leaves, and the window goes back to how it was). The playing preset's number and name in very large text, what the tone is made of (amp or NAM capture, cab or IR, and the tempo when a Delay or Mod is synced to it), big Gain / Bass / Mid / Treble / Volume sliders, every effect as a big on/off switch (keys 1-9 switch the first nine, and its ⚙ opens its four main settings), and the preset's notes. The big buttons along the bottom do what the pedal's footswitch does in its current mode: A/B, Cycle, Stomp Bypass, Looper or Pedalboard. Space taps, ← / → and Page Up / Page Down step (page-turner pedals work), B bypasses and T shows a big tuner. Changes work as in the editor: the preset shows UNSAVED and nothing is written until you Save. (robbah99, #27)
- **Preset notes.** Right-click a preset > **Notes…** to write the song, capo, cues or which pickup. A preset with notes shows ✎ in the list, hovering it shows them, and Stage view shows them in large text. They're saved with the preset and its exports; nothing goes to the pedal. (robbah99, #27)
- **Undo / redo for preset edits.** **Undo** and **Redo** next to Reconnect, or Ctrl+Z and Ctrl+Shift+Z / Ctrl+Y (Cmd on macOS). Each preset keeps its own history of up to 100 steps for the session, a whole slider drag is one step, and the hover text names the step ("Undo: Gain"). Undo takes back only what that step changed, so a knob turned on the pedal afterwards stays. Loading a capture or IR, importing, swapping presets or switching setlists clears the history, because those can't be replayed. (robbah99, #28)

## [v1.4.77] - 2026-12-08 (Bundled Firmware v1.3.49)

### Fixed
- **MIDI mappings made without a controller on the computer reach the pedal, also after OpenRig restarts.** With the controller plugged into the pedal, mappings set up in OpenRig (Quick setup's "Map presets to Program Change 0-15", say) went to the pedal only if it was connected before OpenRig was closed; after an update or a firmware install they stayed in the app, and since firmware v1.3.46 has no MIDI built in, the controller did nothing. Now they wait for the pedal across restarts, and a pedal whose MIDI table is empty (a fresh firmware install) gets OpenRig's mappings as soon as it connects. A table set up elsewhere is still never replaced unless you change the mappings, and mappings made on the pedal (ALT + controller button) show up in OpenRig on every connect. (#25)
- **Clicking an empty slot no longer fills it.** Clicking a slot you cleared (or one never filled) wrote a default preset there, so it showed "(Loaded)" and the footswitch stopped skipping it. Now nothing changes, like on the pedal, and the status says how to fill it: right-click > Save Current Rig Here. (#26)

## [v1.4.76] - 2026-12-08 (Bundled Firmware v1.3.49)

### New
- **Clear Preset… empties a slot** (right-click a preset, under Save Current Rig Here). After a confirmation, the slot goes back to empty in OpenRig (no name, capture, IR or effect settings, so pushing a setlist skips it) and on the pedal, where the footswitch, Extended Cycle and next / previous skip it like a slot that was never filled. Clearing the preset that's playing moves to the next one first. Slot 1 stays, because OpenRig copies it into the slots it fills. Your capture and IR files stay on your computer. With firmware older than v1.3.49 the preset is cleared in OpenRig only and stays on the pedal until another one goes in its slot. (#26)

### Firmware v1.3.49
- A new editor command empties a preset slot (SysEx `0x4D`, answered with `0x5B`): its captures and IRs are freed and its EQ, knob, tone and 4-Tap settings go back to defaults, so a preset put there later starts clean. The installed firmware saves the change; a firmware test from RAM keeps it until power-off and writes nothing. Controllers plugged into the pedal get the preset list again, with that slot empty.
- (v1.3.48 was withdrawn and never released.)

## [v1.4.75] - 2026-12-08 (Bundled Firmware v1.3.47)

### Fixed
- **A full restore keeps every NAM capture's name.** Importing a full backup (or a shared preset or setlist) unpacked each capture as "881f6d59_3_…", so the Amp / NAM card showed a code instead of the capture's name, and accents turned into "_". Files now come back under their own names (one folder per file, so two captures with the same name never clash). Import your backup again and captures restored the old way get their names back, even when that backup was made from already-restored files.

### Changed
- **ALT colour is back in Extended Cycle's 3-light mode**, after a divider: "Cycle A: ● ● ● ● | ALT: ● ● ● …". In that mode ALT shows the preset's own colour, so you set it right there. The other Cycle modes show only the step lights.

## [v1.4.74] - 2026-12-08 (Bundled Firmware v1.3.47)

### Changed
- **The toolbar's coloured dots are all one size, and the Extended Cycle row shows only the pedal's lights.** "Cycle A: ● ● ● ●" now uses the same dot and spacing as the colour swatches. The preset-colour control next to it is gone in every Extended Cycle mode (the row of eight ALT swatches in 3-light mode, the colour button in the others): beside the step lights it read as if it set them. The preset colour is set in A/B or Stomp mode, where the LED swatches are; in 3-light mode ALT still shows it on the pedal.

## [v1.4.73] - 2026-12-08 (Bundled Firmware v1.3.47)

### Fixed
- **The toolbar's Cycle and LED rows line up with the buttons beside them.** In Extended Cycle, "Cycle A:" and its four lights sat about 5 px above the middle of the Footswitch button and the preset-colour dot sat 2 px below it; the LED swatches in the other modes sat slightly high too. All of them now sit on the buttons' centre line.

## [v1.4.72] - 2026-12-08 (Bundled Firmware v1.3.47)

### Fixed
- **Choosing Boost / Fuzz or Feedbacker in a block's Type menu now works.** Both were in the menu (in the block's card and in the signal flow's right-click menu) since v1.4.66, but picking them did nothing. A test now picks every type the menu offers on every slot, so a menu entry that does nothing can't ship again.

## [v1.4.71] - 2026-12-08 (Bundled Firmware v1.3.47)

### Changed
- **Menus list their entries A to Z.** The effect Type menu (in the block's card and in the signal flow's right-click menu) runs from Acoustic Sim to Stereo Reverb, and the mic menus from AKG C414 to Shure SM7B. The amp and cabinet menus keep their groups (Clean & Blues, British Crunch, High-Gain & Metal, Bass, 4x12, 2x12 & 1x12…), with the NAM capture and the custom IR still on top, and list the models A to Z within each group.

## [v1.4.70] - 2026-12-08 (Bundled Firmware v1.3.47)

### Changed
- **"Blocks: Active Only · All" moved to its own line above the signal flow**, left, in the empty strip under the toolbar. The title row ("Split A/B · SIGNAL FLOW") stays uncluttered, and the switch no longer shifts when the window gets narrower. The signal flow sits only a few pixels lower than before.

(v1.4.69 was withdrawn the same day and never released.)

## [v1.4.68] - 2026-12-08 (Bundled Firmware v1.3.47)

### New
- **MMC transport buttons can be mapped, so a Line 6 FBV MkII works out of the box.** Some controllers send MIDI Machine Control (Play, Stop, Rewind, Fast Forward…) instead of notes or CCs. A factory-fresh FBV Shortboard MkII sends CC 64 on A, but Play, Stop, Rewind and Fast Forward on B, C, D and Tap, and before, those four did nothing. Now **Learn MIDI** picks them up, **Assign MIDI manually** has an "MMC" kind with the command list, and the mapping is stored on the pedal (firmware v1.3.47) so it works without the computer, plugged into the pedal or from the computer. An MMC command is a press with no release, so it works like a Program Change: it flips on/off functions, no tap or hold. ALT + an MMC button on the pedal binds it to the current preset. With older firmware OpenRig runs these mappings itself and marks them app only.

### Firmware v1.3.47
- MMC commands from a controller plugged into the pedal or from the computer go through the MIDI map (map entry type 4).
- Safer early boot: while the memory code is still starting, only OpenRig's exact "reboot to SDP" message (`F0 7D 4E 32 7F 53 44 50 F7`) restarts the pedal into firmware update mode. Before, any SysEx with the same 4 bytes at the same place did, whoever sent it.

## [v1.4.67] - 2026-12-08 (Bundled Firmware v1.3.46)

### New
- **Learning a button that's already assigned asks what to do.** Before, Learn MIDI on a button or CC that already ran something added the new function next to it, and to swap it you had to clear the old mapping first. Now OpenRig asks: **Replace** (the default, Enter), **Add: run both**, **Tap: new · Hold: old** (when the button runs one thing), or Cancel. Nothing changes until you pick. **Assign MIDI manually** asks the same way: **Replace** or **Add: both run**.
- **Signal flow: "Blocks: Active Only · All".** A switch on the right of the signal flow title hides the blocks that are off, so the chain shows only what you hear. The block you have selected stays, and "All (7 off)" says how many are hidden. OpenRig remembers your choice.

### Fixed
- Screenshot runs (`OPENRIG_SHOT`) never write your saved window layout (zoom, divider, folded panels).

## [v1.4.66] - 2026-12-08 (Bundled Firmware v1.3.46)

### ⚠ Breaking change: MIDI does nothing until you map it
With firmware v1.3.46 the pedal no longer has any MIDI built in. Before, any MIDI controller (on the computer or plugged into the pedal) could control it without being set up, on any channel: Program Change 0-15 picked presets 1-16, and a fixed chart of CC 14-36 set the knobs and settings. That chart also clashed with mappings people made themselves (#121). Now a controller does only what you map, and every mapping shows its tag in the app. OpenRig itself talks to the pedal in SysEx only, so every CC, note and Program Change on every channel is yours to use.

**If you used the old chart or Program Changes, map them again** in one of three ways:
- **Quick setup**, in the MIDI pill at the top: "Map presets to Program Change 0-15" and "Restore the classic CC chart (CC 14-36)", on the channel you pick. "What it maps" lists every mapping before you apply it. A function you already mapped keeps its mapping.
- **Learn MIDI…** or **Assign MIDI manually…** on any preset, knob, block or button (right-click).

What used to be built in, so you can check it or set it up by hand:

| Message | Did |
|---|---|
| Program Change 0-15 | Preset 1-16 |
| CC 14 | Gain (0-127) |
| CC 15 | Bass (0-127) |
| CC 16 | Mid (0-127) |
| CC 17 | Treble (0-127) |
| CC 18 | Volume (0-127) |
| CC 19 | Bypass (64-127 bypassed, 0-63 playing) |
| CC 20 | Output (0-31 stereo wet, 32-95 wet left / dry right) |
| CC 21 | Preset colour (0-7) |
| CC 22 | USB reamp (64-127 on) |
| CC 23 | Volume follows the knob (64-127 on) |
| CC 24 | Headphone boost (0-127) |
| CC 25 | Input trim (0-127) |
| CC 26 | Footswitch mode (0-29 A/B, 30-59 Stomp, 60-87 Extended Cycle, 88-113 Looper, 114-127 Pedalboard) |
| CC 27 | A/B preset A (0-15 = preset 1-16) |
| CC 28 | A/B preset B (0-15 = preset 1-16) |
| CC 29 | Trails (64-127 on) |
| CC 30 | Tuner (64-127 on) |
| CC 31 | 3-second hold (64-127 on) |
| CC 32 | Mute while tuning (64-127 on) |
| CC 33 | Audio Freeze trigger (64-127 pressed) |
| CC 34 | 3-second hold does (0-63 tuner, 64-127 bypass) |
| CC 35 | Pedalboard focus (block 0-13) |
| CC 36 | Delay Kill Dry (64-127 on) |

The pedal also stopped sending CCs and Program Changes to the computer when you change something on it: software that listened to those (a DAW, a script) will hear nothing from v1.3.46 on. OpenRig v1.4.66 still works with older firmware the old way, until you update it.

### New: MIDI
- **Assign MIDI manually…** in every right-click menu, also with no controller connected: CC, note or Program Change, channel 1-16 or any channel, toggle or follow the value (latching and momentary switches), and what your controller has to send. (r/tonex)
- **One button, several functions**: map the same CC, note or Program Change to more than one function and they all run, on the computer and on the pedal. The dialog warns "Also runs Tuner: both will run", and "Replace it instead" makes it run only the new one. A mapping on "any channel" and one on the exact channel both fire. MIDI Learn adds the same way and says what else the button runs.
- **Quick setup** in the MIDI pill: presets on Program Change 0-15, or the classic CC chart, on any channel (see above).
- **Tap or hold on one button**: a key or MIDI button can do one thing on a tap and another when you hold it 0.6 s, the same hold time as the footswitch. For example, hold a MIDI stomp for the tuner and tap it for tap tempo (tap tempo is app-only, so that half needs OpenRig running). Right-click anything and pick **Map Key for Hold…** or **Learn MIDI for Hold…**, or choose "Runs on: Tap / Hold" in Assign MIDI manually. The tap runs when you let go, the hold runs while you're still holding. It works for computer keys, controllers on the computer and controllers plugged into the pedal (the pedal times those itself).
- **Send to controller displays**, in the MIDI pill: sends the preset name, its number, the setlist name and the on/off state of mapped buttons to any MIDI output, for controllers with a little display or lights. Nothing is built in for one brand: you write each message the way your controller's manual describes it (hex bytes with `{name:16}`, `{num}`, `{num1}`, `{setlist:12}`), see the exact bytes as you type, and press Test. Only changes are sent, and everything is sent again when the controller comes back. Note that some controllers only send MIDI over USB and ignore what they receive.
- **An open protocol for controllers that plug into the pedal's USB port**, like the ESP32 touchscreen boards from the TonexOneController project: they can now pick presets with their names, set the knobs and settings, switch effect blocks and their settings, and show the tuner, meters and looper, all in SysEx. The protocol is documented and stays stable across firmware updates (`docs/sysex-protocol.md`, with every effect and its settings in `sysex-catalog.json`). OpenRig writes your preset names to the pedal when you save or rename, so a controller shows the same names. (r/tonex, The Gear Forum)
- **Controllers plugged in while OpenRig runs are picked up** within 2 seconds, and an unplugged controller is noticed. The app no longer waits for a slow USB MIDI driver when it opens a controller.

### New: effects and sound
- **4-Tap delay with its own time, level, pan and feedback on every tap**: a timeline of the four taps against the delay time, drag a tap sideways for its time and up or down for its level, its colour shows the pan; Sync or Free, and back to the original taps in one click. Saved with the preset. (u/this_is_me_drunk)
- **Boost / Fuzz effect type**: an RC Booster style clean boost (gain, bass, treble) and a Fuzz Face style fuzz in germanium and silicon (fuzz, bias, volume, and Input, which cleans up like a guitar's volume knob). Six new factory presets. (u/rvsrene)
- **Feedbacker effect type**: amp-style feedback that blooms out of a held note, at the fundamental, an octave, an octave and a fifth or two octaves, on its own (Auto) or on a button (Hold), with level, onset, sensitivity and drift. Six new factory presets. (r/tonex)

### New: looper and pedal
- **Looper: reverse and half speed** per loop, from the loop cards, a key or a MIDI button (also following a latching switch), and on the pedal: hold ALT and turn Bass / Mid, for the selected loop or every loop with All selected. (r/tonex)
- **Extended Cycle: three lights plus the preset's colour on ALT**, and the preset colour is always one click away in the other cycle modes.

### New: in the app
- **CPU estimate without the pedal**: offline, the top bar shows what the chain on screen would cost on the pedal ("~54% CPU (Offline)"), with each block's share on hover, so you can build presets that fit before you plug in. (r/tonex)

### Fixed
- **The app's own commands are refused from anything that doesn't say it's OpenRig**, so a controller or a stray script can't start a firmware install, a flash backup or a preset upload by mistake. OpenRig and its scripts declare themselves as before.
- **A pedal button mapped on the pedal (ALT + button) no longer overwrites other functions on that button**: it now changes only that button's preset.
- **A real Note Off now counts as a release** on the pedal, so hold and "follow the value" mappings work with controllers that send Note Off instead of Note On with velocity 0.
- **Noise at power-on, and a burst when switching into a preset with a delay**: the long delay lines now start silent instead of playing whatever the pedal's memory held after power-up, which then died away through the feedback. (#25, r/tonex)
- **Less reverb hiss, and true delay and reverb tails**: the reverb tanks and delay lines keep their signal in higher precision, so the reverb's noise floor drops from about -80 to -89 dBFS.

## [v1.4.65] - 2026-12-07 (Bundled Firmware v1.3.45)

Everything since the last published release, v1.4.33 (firmware v1.3.18). v1.4.34 to v1.4.64 were test builds and were not published. Names in brackets asked for it: GitHub issue numbers, r/tonex users (u/) and The Gear Forum thread #43 (laxu).

### New: on the pedal
- **Looper footswitch mode with three loops**: record, play and mute each loop, or all three at once (no overdub); about 82 s of stereo loop time shared between them. The knobs set the selected loop's level and its own Bass / Mid / Treble. Loops cross over seamlessly with no click at the seam. Every looper action can go on a key or a MIDI button. (u/mirapibe)
- **Pedalboard footswitch mode**: the footswitch walks the signal chain one block at a time, tap to move, hold to switch the block on or off, and the knobs set that block's first four settings. In the app, the Footswitch drawer has a picker for the focused block, and the block shows a "PB" badge in the signal flow. Bass, Mid and Treble show where you are in the chain, counted in fours: Bass, Mid, Treble, all three, in green for blocks 1-4, then yellow, magenta and blue; they blink while the block is off. The picker shows each block's lights under it. (#22 @Castoneduck, u/Ismoketobaccoinabong)
- **Choose what the 3-second stomp hold does**: Tuner (as before), Bypass or nothing. (#22, u/Ismoketobaccoinabong)
- **Stomp Locks**: "Lock" on a block keeps it on or off when you change presets, so a delay stays on when you flip from clean to dirty. (u/quinistardust)
- **Pedal knobs can take any setting**, also master volume, input trim, headphone boost and the A/B split's blend. A picker in the knob drawer shows what each knob does and lets you click to reassign it. (laxu, u/Ismoketobaccoinabong)
- **ALT Mid sets the compressor**, as printed on the stock pedal (was delay mix). (laxu)

### New: effects and sound
- **Audio Freeze**: holds the last moment as a pad under your playing, latching or momentary, on a key, a MIDI button or CC 33. (u/Haunting-Low-1161)
- **Intelligent harmonizer** that follows a key and scale. (u/Haunting-Low-1161)
- **Two 2-second stereo delays**, each with its own memory (before: 435 ms shared). (hubula)
- **4-Tap Modulated Stereo Delay**. (u/this_is_me_drunk)
- **Low Cut and High Cut on delay and reverb**, and **Kill Dry (100% wet)** on the delay, which can go on a key, a MIDI button or CC 36. (laxu)
- **Downward Expander gate** (ratio, soft knee, smooth closing). Every gate can listen to the guitar input instead of its own place in the chain. (u/Routine_Web2699, laxu)
- **Drop Tune**: 0 to -12 semitones for alternate tunings. (u/mirapibe)
- **SD-1 overdrive**. (laxu)
- **EQ**: 5-Band Mesa Mark graphic EQ, a 5-band parametric EQ, low/high cut slopes from 6 to 24 dB/oct, and voicings picked from two rows, Tone stacks and Multi-band. Low/high cuts sit apart from the bands, and the mouse wheel only moves a band you clicked first. (laxu)
- **Cab**: mix two custom IRs, mute one mic of a built-in cab, low/high cut slopes, and the IR folder and recent IRs are remembered. (laxu)
- **Acoustic Simulator v2**: Dreadnought, Jumbo, Parlor, Nylon and two 12-strings, with a 12-string that no longer warbles like a chorus. (u/mirapibe)
- **NAM**: input and output shown in dB, Auto-Level Match per preset and on NAM 2, and a 0-40 ms align delay to line up or double two amps. (u/rvsrene)
- **Output Mode**: left side with the cab for front of house, right side without it for a stage amp. (u/howcoolwas69)

### New: in the app
- **MIDI Learn on every effect setting**, with a badge showing which CC controls it; mappings are kept on the pedal.
- **Double-click any slider to reset it**. (laxu)
- **A full backup is made by itself before every firmware update**.
- **Pedal / PC banner**: says when what is on the pedal differs from what is on the PC, and lets you choose which to keep.
- **Firmware window, Step 1**: "Back to the installed firmware" while a firmware runs from RAM.
- **Auto-save** can go on a key or a MIDI button; the pedal's lights show it switching when you toggle it in the app.

### Fixed
- **Long values show in full** next to their sliders, for example Pent Minor and 50% (Dual) on the Intelligent Harmonizer. They were cut off.
- **Preset switches no longer click**, also when scrolling quickly through presets and on the USB audio. Delay and reverb tails follow the Trails setting.
- **The noise gate no longer restarts on a preset switch**: it stays closed instead of letting a burst of hiss through. ([#24](https://github.com/askitcommv-bit/openrig-tonex-one/issues/24) @jbrydges)
- **Connecting no longer overwrites the pedal's presets** with the PC's setlist; unsaved edits survive preset switches and unplugging; saved presets survive running a firmware from RAM and firmware updates. ([#21](https://github.com/askitcommv-bit/openrig-tonex-one/issues/21) @ikaridubwarrior-prog)
- **Block Settings no longer jumps back** when you click inside it while it has a scroll bar. ([#20](https://github.com/askitcommv-bit/openrig-tonex-one/issues/20) @jbrydges)
- **Loading a TONE3000 capture keeps the rest of the preset** (cab, A/B split). (laxu)
- **Level settings can be exactly 0.0 dB** (they stopped at +0.1). (laxu)
- **Changing a custom IR marks the preset unsaved**. (laxu)
- **Tempo sync on Slapback** offers only divisions that fit. (laxu)
- **"Change effect type" says "Equalizer (EQ)"** instead of "Tone Stack EQ". (laxu)
- **No pop when the pedal powers up or down** (the output fades in and out). ([#18](https://github.com/askitcommv-bit/openrig-tonex-one/issues/18) @robbah99)
- **The pedal's looper knobs work from any position** (Volume did nothing on a loop at 100%).
- **Keys for footswitch modes** send the right values, and Pedalboard mode is no longer stored as A/B Dual.
- **Releasing a latched Audio Freeze** from a key or button works.
- **The cab's mic distance preview** scales correctly in the front view.
- **The firmware status** no longer shows a stale RAM / installed state.
- **Five quick ALT taps (auto-save on / off) in Looper mode** leave the knob layer and the selected loop where they were (the knobs used to end up on the ALT layer).

### Changed
- **Your data and backups** move to `%APPDATA%\openrig\tonex-one` (macOS: `~/Library/Application Support/openrig/tonex-one`), copied over once from the old folder, which is left as it was.
- **Looper card**: Loop 1 / 2 / 3 / All in its header, three aligned loop cards with meters, and each loop's tone; on older firmware a note says which version it needs.
- **Firmware install**: the installed firmware now has a second part, copied into the pedal's SDRAM at start-up, which holds the looper, freeze, long delays, Acoustic Sim and NAM align.

### Security
- **The TONE3000 sign-in token only goes to tone3000.com over HTTPS**, never to another host a capture link names; the macOS build keeps signing secrets away from the build. (Richard_G, The Gear Forum #63)
- **Release builds no longer contain paths from the build machine.**

## [v1.4.33] - 2026-12-06 (Bundled Firmware v1.3.18)

### Added
- **Top-bar `Panels ▾` visibility menu with Keyboard & MIDI mapping:** Show/hide **Setlists & Presets**, **Rig Controls**, **Signal Flow**, and **Block Settings** from one top-bar menu (replaces the floating `«` sidebar collapse button). Right-click any section row to map a keyboard shortcut or MIDI control.
- **Setlist-on-pedal tracking & single-row setlist header:** Automatically switches to the setlist currently loaded on the pedal when plugging in, shows live **On pedal / Not on pedal** status, compacts setlist controls into one aligned row (`[Setlist ▾] [+] [⋯]` with Rename, Resync, Delete, Export/Import, and Backup inside `⋯`), and surfaces **Push to Pedal / Switch back** when viewing a new or imported setlist.
- **Firmware update indicator:** Shows an amber dot inside the **Firmware** button whenever a newer bundled firmware is available for the connected pedal.

### Fixed
- **Reverb & Delay enable noise burst (Firmware v1.3.18):** Clears internal reverb and delay lines when enabling those blocks so stale buffer residue cannot pop or burst on activation.
- **`CLONE_SLOT` BusFault / all-LEDs-blue crash (Firmware v1.3.18, [#16](https://github.com/askitcommv-bit/openrig-tonex-one/issues/16)):** Snapshots source NAM 2 / CAB 2 pool indices before allocating and excludes the source slot from eviction (reported by @robbah99).
- **Power-on loud pop/hit (Firmware v1.3.18, [#18](https://github.com/askitcommv-bit/openrig-tonex-one/issues/18)):** `codec_init()` stays muted until persisted HP Boost and Input Trim are applied before unmuting (reported by @robbah99).
- **Right-click sliders moving handle & missing context menu ([#9](https://github.com/askitcommv-bit/openrig-tonex-one/issues/9)):** Shared `rig::primary_slider` (`from_get_set`) keeps sliders enabled so right-click MIDI / Pedal Knob menus open reliably while ignoring non-primary pointer buttons (zero handle jump or value change).
- **Auto-Level Match preserved across slot reload ([#14](https://github.com/askitcommv-bit/openrig-tonex-one/issues/14), [PR #17](https://github.com/askitcommv-bit/openrig-tonex-one/pull/17) by @robbah99):** Sends NAM block Level with `UPLOAD_COMMIT` so reloading a slot keeps its matched level.
- **NAM import A2-Lite layout checks & `.namb` metadata ([PR #10](https://github.com/askitcommv-bit/openrig-tonex-one/pull/10) by @robbah99):** Validates A2-Lite layer layout, reads `.namb` metadata, and fixes Auto-Match level calculation.
- **Linux MIDI upload flow control ([PR #11](https://github.com/askitcommv-bit/openrig-tonex-one/pull/11) by @robbah99):** Adds upload flow-control barriers so a busy pedal never drops capture chunks during setlist pushes or uploads on Linux ALSA.
- **Built-in Amp → NAM Level & Mix reset ([PR #12](https://github.com/askitcommv-bit/openrig-tonex-one/pull/12) by @robbah99):** Resets NAM Level and Mix to sensible defaults when switching from a Built-in Amp back to a NAM capture.
- **Linux MIDI controller auto-pick ([PR #13](https://github.com/askitcommv-bit/openrig-tonex-one/pull/13) by @robbah99):** Skips ALSA `Midi Through` and OpenRig's own ports when auto-selecting a controller.
- **Preset bank data safety & setlist delete sync ([PR #15](https://github.com/askitcommv-bit/openrig-tonex-one/pull/15) by @robbah99):** Preserves damaged bank files as `.broken-*` instead of overwriting, validates migrated chain orders, and pushes the neighbouring setlist when deleting the active setlist.
- **Step 2 SHA wait margin ([#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)):** App waits up to **300 s** for hardware double-SHA verification (was 240 s).
- **Top bar single-line alignment:** Brand title, subtitle, CPU readout, heart icon, MIDI/Keys pills, and action buttons align on one shared 26 px centerline; removed redundant top-bar `Save to ToneX` button.

## [v1.4.28] - 2026-12-06 (Bundled Firmware v1.3.17)

### Fixed
- **Step 2 SHA wait margin** ([#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): app waits up to **300 s** for the hardware double-SHA reply (was 240 s). Reporter confirmed v1.4.27 / FW v1.3.17 succeeds but finished near the old cap.

## [v1.4.27] - 2026-12-06 (Bundled Firmware v1.3.17)

### Fixed
- **Step 2 USB drop / SHA timeout on EF7018** (Firmware v1.3.17, [#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): AHB sector reads no longer mask IRQs or MDIS-toggle FlexSPI every burst (that starved USB mid-hash); keepalive every 4 KB; app waits up to 240 s for the hardware SHA reply and distinguishes quiet-USB vs still-talking timeouts. v1.4.25/v1.4.26 remain yanked.

## [v1.4.26] - 2026-12-06 (Bundled Firmware v1.3.16) — YANKED

### Fixed
- **Step 2 AHB path harden after v1.3.15 ruled out SAI/I2C** (Firmware v1.3.16, [#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): wait FlexSPI idle, clear AHB RX buffers via MDIS edge + `CLRAHBBUFOPT`, disable per-buffer prefetch, use aligned 32-byte/word AHB bursts (not byte-at-a-time), alternate `READADDROPT` between sector passes. Diag line reports `ahbcr` instead of `mcr0`. **Yanked** after reporter confirmation.

## [v1.4.25] - 2026-12-06 (Bundled Firmware v1.3.15) — YANKED

### Fixed
- **Step 2 on Winbond EF7018 after AHB still mismatched** (Firmware v1.3.15, [#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): pause SAI and block codec I2C for the whole Step 2 hash so shared `SD_B1_10/11` cannot glitch `/HOLD` mid-read; skip Quad on EF7018 and spend time on 1-bit modes with HOLD high; settle delay + up to 32 retries between the two per-sector reads. Still fails closed if two reads disagree - no synthesized bytes. **Yanked:** did not fix reporter's EF7018 band.

## [v1.4.24] - 2026-12-06 (Bundled Firmware v1.3.14)

### Fixed
- **Step 2 / flash reads via FlexSPI AHB** (Firmware v1.3.14, [#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): data reads use the memory-mapped AHB window (`0x60000000`) with prefetch disabled, after reporter evidence that ROM IP-command reads were non-repeatable at a fixed address band (`0x00140520..0x001405D5`) while the pedal works on stock IK. Still fails closed if two reads disagree - no synthesized bytes.

## [v1.4.23] - 2026-12-06 (Bundled Firmware v1.3.13)

### Fixed
- **Step 2 stock backup on flaky EF7018 reads** (Firmware v1.3.13, [#3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)): full-chip SHA-256 now **double-reads every 4 KB sector** (with retries) before hashing, so regions outside the 256 KB quick probe cannot silently disagree across two blind passes. QDBG packer reports the real firmware patch (no longer hardcoded v1.3.11).

## [v1.4.22] - 2026-12-05 (Bundled Firmware v1.3.12)

### Fixed
- **Meter / tuner SysEx only while the OpenRig app is present** (Firmware v1.3.12, [#8](https://github.com/askitcommv-bit/openrig-tonex-one/issues/8)). Pedal <-> USB-MIDI host with the editor closed no longer streams ~25 Hz meter traffic (e.g. CME H4MIDI TX lights / bus load). Reuses the existing host PING window (`autosave_host_present`).

## [v1.4.21] — 2026-12-05 (Bundled Firmware v1.3.11)

### Fixed
- **Right-click on effect / CC sliders no longer moves the value** ([#9](https://github.com/askitcommv-bit/openrig-tonex-one/issues/9)). Pedal knob / MIDI context menus open without treating the secondary click as a drag. Shared helper `rig::slider_change_is_primary` in openrig-core 1.17.1.

## [v1.4.20] — 2026-12-05 (Bundled Firmware v1.3.11)

### Changed
- **Linux TONE3000 SHA-256 is shared and tested on every OS.** The pure-Rust SHA-256 used for Linux PKCE lives in `crypto/sha256_soft.rs` and is checked with FIPS 180 + RFC 7636 vectors on Windows builds too (WSL was down), so the Linux sign-in path from PR #6 is verified before merge.

## [v1.4.19] — 2026-12-05 (Bundled Firmware v1.3.11)

### Fixed
- **Linux TONE3000 sign-in** ([PR #6](https://github.com/askitcommv-bit/openrig-tonex-one/pull/6) by @robbah99): pure-Rust SHA-256 + /dev/urandom, open the browser with xdg-open, store the sign-in in the freedesktop Secret Service when available, and catch panics in TONE3000 jobs so the panel cannot stick on a spinner. Windows and macOS paths unchanged.

## [v1.4.18] — 2026-12-05 (Bundled Firmware v1.3.11)

### Changed
- **Toolbar layout.** Removed the duplicated preset-name field from the top bar (rename in the left slot list / double-click). Footswitch, Cycle LED / preset LED, and Pedal knobs sit on their own row under Rig Active / Trails / Tuner / Tap.

## [v1.4.17] — 2026-12-05 (Bundled Firmware v1.3.11)

### Fixed
- **Input Gain / Bass / Mid / Treble right-click menu.** Pedal knob now sits in the same menu as Learn MIDI (not a second nested popup). The Pedal knob section scrolls when the OpenRig window is short — egui menus are drawn inside the window and cannot spill outside it like native Windows menus.

## [v1.4.16] — 2026-12-05 (Bundled Firmware v1.3.11)

### Added
- **Main knob needs v1.3.10.** When the connected pedal is older than firmware v1.3.10, the Pedal knobs drawer and the right-click Pedal knob menu say so, and the Main / ALT Main rows stay unavailable. Bass, Mid, and Treble still assign. On v1.3.10 or newer (or before a pedal has reported its version) those rows work as before.

## [v1.4.15] — 2026-12-05 (Bundled Firmware v1.3.11)

### Fixed
- **Pedal knob menu on the legacy CC sliders.** Right-clicking **Input Gain (CC 14)**, **Preamp Gain (CC 14)**, **Bass (CC 15)**, **Mid (CC 16)**, or **Treble (CC 17)** now offers the same **Pedal knob** section (Main, Bass, Mid, Treble × Main / ALT) as every other block setting, above the Keyboard / MIDI options. The pedal already maps these to the same block settings (`FX_NAM1` param 0, `FX_EQ` params 0..2), so assignments take effect live.

## [v1.4.14] — 2026-12-05 (Bundled Firmware v1.3.11)

### Fixed
- **Step 2 Stock Backup reliability on Winbond `EF7018` (`W25Q128JV-IM`) and tight-margin QSPI chips** (Firmware v1.3.11, [Issue #3](https://github.com/askitcommv-bit/openrig-tonex-one/issues/3)):
  - Masks IRQs during `qspi_ro_init()` (`get_config` + `init`) and reads flash Status Registers (`SR1`/`SR2`/`SR3`) read-only at init.
  - When a Winbond (`0xEF`) or GigaDevice (`0xC8`) chip reports `SR2.QE == 0` (the factory default on `W25Q128JV-IM` `EF7018`), skips Quad mode completely and re-initializes FlexSPI cleanly in true 1-1-1 SPI mode (`sflashPadType = 1`, `LUT[0]`) with `SD_B1_10` (`/WP`) and `SD_B1_11` (`/HOLD`|`/RESET`, shared with AK4619VN I2C) held solidly HIGH.
  - Progressive 4-mode auto-escalation in `FLASH_RO_SHA256` with a ~0.2 s 256 KB quick double-read probe before each full-chip pass: Mode 0 (ROM Quad) → Mode 1 (1-1-1 Fast Read `0x0B`, DQS) → Mode 2 (1-1-1 Standard Read `0x03`, internal loopback, `FLEXSPI_PODF = /8`) → Mode 3 (1-1-1 Standard Read `0x03`, DQS loopback, `FLEXSPI_PODF = /8`). The verified working FCB is also returned by `FLASH_GET_FCB` so Step 3 installs a guaranteed-bootable FCB.
  - If all 4 modes still mismatch, returns a compact `"QDBG"` diagnostic summary (running FW version, JEDEC ID, `SR1`/`SR2`/`SR3` + `QE`, tried/failed modes, first differing offset & words, `CCM_CSCMR1`, `FLEXSPI_MCR0`) directly in the Step 2 error dialog.

## [v1.4.13] — 2026-12-05 (Bundled Firmware v1.3.10)

### Added
- **Main knob reassignment on both Main and ALT layers** (Firmware v1.3.10). The big Main knob (normally Volume on Main / Amp gain on ALT) can now be reassigned to any block setting per preset or globally — just like Bass, Mid, and Treble (right-click any slider → **Pedal knob**, or inspect all 8 assignments in the **Pedal knobs** drawer). Existing saved presets on disk and on pedal flash stay 100% compatible with zero migration.

## [v1.4.12] — 2026-12-05 (Bundled Firmware v1.3.9)

v1.4.11 was built but not released: the Step 2 backup file strip used `right_to_left` directly in a vertical frame and stretched vertically.

### Changed
- **Redesigned Firmware dialog** (`views/firmware.rs`):
  - Locked uniform widths across the status banner, all three step cards, connectors, and footer (no more overflow from long status lines or right-margin mismatch).
  - Replaced heavy green borders on every card with clear state hierarchy: calm completed cards, accent-highlighted next step, and muted locked steps.
  - Replaced the colliding backup filename row with a compact recessed backup strip (`Load…` / `Save Copy…` anchored on the right, clean monospace truncated filename on the left with full path on hover).
  - Centered button labels consistently across all full-width and half-width action buttons, with cleaner `Restore Stock` styling and context-aware Step 1/Step 3 copy and badges (`INSTALLED`).

## [v1.4.10] — 2026-12-05 (Bundled Firmware v1.3.9)

v1.4.9 was built but not released: `scripts/package.ps1` ignored `CARGO_TARGET_DIR` and copied the previous `v1.4.8` executable into `dist/`.

### Fixed
- **Step 2 stock backup failing with “Hardware double-read SHA-256 mismatch”** on some pedals (Firmware v1.3.9). Quad-mode QSPI reads could disagree when the audio engine preempted FlexSPI or when DATA2/DATA3 shared pins with the codec bus. The RAM firmware now masks interrupts during each read burst, uses smaller 128-byte transfers, and **automatically retries** the hardware SHA-256 check in universal 1-1-1 SPI Fast Read mode before aborting. If mismatch still appears, the error text tells you to reload **Step 1** so this firmware is running in RAM, then retry Step 2.

### Changed
- **Safer flash install** (issue #1): Step 3 only unlocks when the stock backup passes full validation (FCB/IVT headers and SHA-256 sidecar), not merely when a `.bin` file exists. Boot-critical flash sectors (FCB and IVT) are written **last** during install. Cancelling an install or restore now warns that already-written sectors are **not** rolled back.

## [v1.4.8] — 2026-12-05 (Bundled Firmware v1.3.8)

### Fixed
- Bug fixes.

## [v1.4.7] — 2026-12-05 (Bundled Firmware v1.3.8)

### Fixed
- Bug fixes.

## [v1.4.6] — 2026-12-05 (Bundled Firmware v1.3.8)

### Changed
- **More room for an effect's settings on smaller screens** (`openrig-core 1.15.0`). On a 1920×1080 screen with Windows scaling at 125–150 %, the effect chain used to take most of the window and leave the settings a strip of 200–450 px.
  - **The chain gets compact tiles when space is short:** same width, so it wraps the same way, but shorter. The tiles go back to full size when the window is big enough.
  - **Drag the line under the chain** to give the chain or the settings more room. A chain taller than its space scrolls. Double-click the line to go back to automatic. Remembered.
  - **The settings show the block you clicked** (View: Focused) by default, using the whole height. All and Active Only are still one click away.
  - **Fold the setlist and preset panel away** with « at its top right, so the rig gets the full width. Click the strip to bring it back. Remembered.
  - **Zoom:** Ctrl − / Ctrl + / Ctrl 0 make everything smaller or larger, on top of Windows' scaling. The level is remembered, and **Zoom 100%** in the status bar does the same with the mouse.
- **No second DSP read-out in the toolbar.** The load is already shown next to "OpenRig" at the top.

### Added
- **One-click updates for Linux source builds** (`openrig-core 1.16.0`). On Linux the update button reads **Update & Rebuild**: it fetches the release into your source folder (never discarding local edits), rebuilds it in the background while the app stays usable, then **Restart to update** swaps in the new binary. Nothing changes on Windows or macOS.

## [v1.4.5] — 2026-12-05 (Bundled Firmware v1.3.8)

### Changed
- **Eight compressor models voiced after the classic pedals** (Firmware v1.3.8). The old ones barely did anything: measured on the pedal at a typical picking level, the default compressor applied 0 dB of gain reduction, and turned up it just got 8 to 15 dB quieter while soft notes got no lift.
  - **Opto** (Demeter Compulator style): smooth optical. Gain comes back quickly, then slowly. Knobs: Compression, Speed, Blend, Level.
  - **VCA Studio**: precise studio VCA with automatic makeup gain, Attack 0.3 to 60 ms (slow lets the pick punch through). Ratio fully right is a limiter with a slow tail, for endless lead sustain. Knobs: Threshold, Ratio, Attack, Level.
  - **Dyna** (MXR Dyna Comp style): the CA3080 feedback loop. The pick pops through, clamps, and the note swells back over about a second, with the OTA's grit on hard picks and a dark stock tone. Knobs: Sensitivity, Attack, Tone (0 = stock), Output.
  - **Ross** (Ross Compressor style): the same loop, smoother and fuller, with less treble loss. Knobs: Sustain, Attack, Tone (0 = stock), Level.
  - **Blend** (Keeley Compressor Plus / Wampler Ego / Xotic SP style): clean Ross-type squash with a dry Blend and a treble Tone. Knobs: Sustain, Blend, Tone, Level.
  - **CS-3** (Boss CS-3 style): heavy VCA sustain. A fast Attack gives its pick "tick". Knobs: Sustain, Attack, Tone, Level.
  - **FET** (Origin Cali76 style, the 1176 in a pedal): fast and punchy, with grit as it squeezes. Ratio buttons 4, 8, 12, 20 and All. Knobs: Input, Ratio, Release, Output.
  - **Squeezer** (Dan Armstrong Orange Squeezer style): gentle JFET compression, mid-forward, with a little warm bloom. Knobs: Squeeze, Tone, Blend, Level.
- **They work like the pedals:** the first knob drives the circuit (more squash, more sustain, louder soft notes) and Output / Level sets the volume. With both at noon, each model plays at the bypassed level for a typical pick. Measured on the pedal at noon, Dyna lifts a soft note by 14 dB and pulls a hard pick down 2.7 dB, so every note sits at about the same level and sustains: a held note stays level for about 3.5 s.
- **Hiss guard:** between notes, the gain a model adds is withdrawn, so it doesn't lift the noise floor. It never cuts below the bypassed level, so it isn't a gate. At full Sustain, the noise right after a note still rises by about 10 dB, as on the originals.
- **Your presets keep their compressors.** Optical, VCA Punch and Dyna-Squish become Opto, VCA Studio and Dyna in the same places, and their first and last knobs keep their meaning. The middle knobs follow the new layouts. Old Attack values now land on Blend or Tone, near their stock positions.
- **Picking another model starts from that model's own settings**, since its knobs mean different things. The built-in favourites are new (Nashville Chicken Pickin', Gilmour Lead Sustain, Funk Parallel Squash, CS-3 Country Tick, Cali76 Punch, All-Buttons Crush, Orange Squeezer Jangle, Endless Lead Limiter and more).
- **Knob readouts show the real values**: drive and output in dB, ms or s, kHz, ratio. Before, Dyna-Squish showed the Optical ranges, and Attack showed 1 to 50 ms where the pedal used other ranges.

### Added
- **Live meters on the compressor card** (`openrig-core 1.14.0`, `meters`):
  - **Gain** is a centre-zero bar. Orange to the left when the compressor turns a pick down, green to the right when it lifts a fading note (the sustain). Marks every 6 dB, with the value in dB.
  - **In** and **Out** bars show the level going in and coming out: uneven picking in, even level out.
  - Firmware v1.3.8 sends them with the level meters, 25 times a second.

### Fixed
- **A crackle ("fireworks") on held notes with a lot of sustain**, found while testing these models. A shared maths helper misread levels by up to 1.85 dB whenever they crossed a power of two (for example −30 dBFS), and a steep compressor turned that into gain flicker of about 3 dB from one millisecond to the next. Fixed, the gain on a held vibrato note moves at most 0.3 dB per millisecond.

### Performance
- A compressor costs about 1.4% DSP (Opto, VCA, CS-3, FET, Squeezer) to 2% (Dyna, Ross, Blend). Ten Dyna compressors in one preset measured 22%. The gain is worked out every 4 samples and smoothed between them, and the mono guitar signal before the amp is processed once instead of per side.

## [v1.4.4] — 2026-12-04 (Bundled Firmware v1.3.7)

### Fixed
- **The pedal's Bass / Mid / Treble knobs work on the multi-band EQs** (Firmware v1.3.7). With the EQ block set to 3-Band Parametric, 10-Band Graphic or 10-Band Parametric, the knobs used to change nothing.
  - **3-Band Parametric:** each knob sets its band's gain: Bass the lowest band, Mid the middle, Treble the highest; fully left −12 dB, noon 0 dB, fully right +12 dB.
  - **10-Band Graphic and Parametric:** Bass moves the 3 lowest bands, Mid the 4 middle ones and Treble the 3 highest (by frequency). They move together from where they were, so the curve keeps its shape.
  - The EQ curve in OpenRig follows. The **Pedal knobs** drawer names the job ("EQ low bands"), and the EQ tile shows the change as unsaved until you save.
- **ALT shows the ALT layer in Extended Cycle mode with the position lights on** (Firmware v1.3.7). ALT used to blink only while it was the lit step, so most of the time there was no sign of the ALT layer. Now ALT always blinks on the ALT layer: in the step's colour when it marks the step, white otherwise.

## [v1.4.3] — 2026-12-04 (Bundled Firmware v1.3.6)

### Added
- **The rig screen shows what's unsaved, block by block and setting by setting** (`openrig-core 1.13.0`), in the same red as "• unsaved":
  - A tile in the signal flow whose block differs from the saved preset shows its name in red with a red `*`. Its hover says what changed ("Unsaved: Treble, Position").
  - The same goes for IN / OUT and the SPLIT / MERGE tiles, the card titles, and the **Pedal knobs** button when the knob assignments changed.
  - In the cards, a changed setting's name turns red, and a red tick on its slider marks the saved value, so you see how far it moved. Hover the name for the saved value ("Saved: 50%").
  - A block switched on or off shows its ON / Bypassed button in red.
  - Edits made with the pedal's knobs while OpenRig is connected show up the same way.

## [v1.4.2] — 2026-12-04 (Bundled Firmware v1.3.6)

v1.4.1 was built but not released: it bundled Firmware v1.3.6 but still took v1.3.5 for the current version, so the Firmware window offered **Reinstall** instead of **Upgrade v1.3.5 → v1.3.6**.

### Added
- **Auto-save on the pedal** (Firmware v1.3.6): with it on, edits made on the pedal are saved to the preset by themselves. That covers its knobs (both layers, knobs assigned per preset included), and effect settings, effect on/off and the split changed from a MIDI controller plugged into the pedal. Stepping on bypass and the tuner aren't edits. Until now an edit made on the pedal alone (9 V, no computer) was lost at the next preset switch or power-off.
- **When it saves**: once the knobs have settled (3 s) and the guitar has been quiet for about 1.5 s. Writing the pedal's memory stops the sound for about 0.1 s, so it never saves mid-note: the output fades out over 8 ms, the preset is saved, and it fades back in. Switching presets before then keeps the edit: the pedal holds it for that preset and saves it at the next quiet moment.
- **Turn it on or off on the pedal: tap ALT 5 times quickly** (each tap within 0.6 s of the last). A green light runs Treble → Mid → Bass five times for on (counterclockwise, unlocking), a red one Bass → Mid → Treble for off (clockwise, locking). The knob layer ends where it was before the first tap. Off by default; the setting survives power-off.
- **Auto-save switch in the toolbar** next to Trails, in step with the pedal. It's greyed out while the firmware runs from RAM (Step 1 test), which never writes the pedal's memory.
- **OpenRig takes in what the pedal saved on its own**: while OpenRig is connected, the pedal doesn't auto-save (Save and Reset work as usual). When OpenRig next connects, it reads back every preset the pedal auto-saved, even after power-off, and updates its copy. The status line says which ("Took in 2 presets saved on the pedal: 3 Crunch, 7 Lead"), so Reset, restores and duplicates keep them. A controller's **Save preset** button pressed on the pedal is taken in the same way.

## [v1.4.0] — 2026-12-04 (Bundled Firmware v1.3.5)

### Added
- **First macOS build**: one universal app for Apple Silicon and Intel, macOS 11 or later, as a `-macOS.dmg` (drag to Applications) and a `-macOS.zip` (used by the in-app updater), each with a `.sha256`. Built on GitHub's Mac runners; not yet tested on a real Mac with the pedal.
  - Everything the Windows app does, on macOS's own services: Core Audio for monitoring, re-amp and the DI looper, CoreMIDI (the pedal is seen when plugged in later), IOKit for the firmware's Step 1 RAM boot, the login Keychain for the TONE3000 sign-in, and the `.app` swapped in place for updates.
  - The ToneX One gives macOS no volume control, so the DI looper's loop plays at the recorded level.
  - Not notarized yet: the first launch needs **System Settings → Privacy & Security → Open Anyway** once.

## [v1.3.9] — 2026-12-04 (Bundled Firmware v1.3.5)

### Fixed
- **The active preset's colour dot in the slot list now matches the pedal**: it shows the colour the pedal is lighting (the live preset, unsaved colour changes included), the same one the LED row shows. Before, it showed the setlist's copy of that slot, which differs from the pedal for a slot the setlist doesn't hold (shown as "Slot N (Loaded)"): the pedal lit magenta while the dot was yellow.

## [v1.3.8] — 2026-12-04 (Bundled Firmware v1.3.5)

### Changed
- **Two delays share 435 ms between them, however you split it** (Firmware v1.3.5): the pedal's delay memory holds 435 ms, and two delays that are on now share it freely (100 ms + 330 ms, for example), instead of 217 ms each. Delay A uses the memory from one end and delay B from the other, each exactly what its own Time needs, so turning one delay's Time never disturbs the other. A delay that is off and silent frees its part.
- **The delay Time knob keeps its full 40–435 ms scale and stops at what's free**, marked with an orange line (the part beyond is dimmed), with a note underneath: "Up to 332 ms here: the delay in the Mod 2 slot uses 99 ms of the pedal's 435 ms of delay memory. Shorten it to free more." Typed values stop there too.
- **Turning on a second delay that doesn't fit asks first** and shows exactly what changes ("301 ms → 134 ms"): Shorten or Cancel. A slot that becomes a delay starts within what's free by itself.

## [v1.3.7] — 2026-12-04 (Bundled Firmware v1.3.4)

### Added
- **Type any value**: click a slider's value (an effect's Time, a gain in dB, an EQ frequency, a pan, the input trim, mic position, monitor volume...) and type a number in the unit it shows: "300" for 300 ms, "-6" for −6.0 dB, "L 20" for a pan. Enter sets the nearest step, Esc or clicking away cancels (`openrig-core 1.11.0`: `rig::typable_u8` / `typable_f32`).
- **"Two delays on: each up to 217 ms" asks first**: turning on a second delay (or turning a slot into one) while a delay is set longer than 217 ms opens a message naming the delays and their times, with **Shorten to 217 ms** (sets them to 217 ms and goes ahead) or **Cancel** (nothing changes, so you can set the times yourself). A slot that becomes the second delay starts within 217 ms by itself. Footswitch and MIDI toggles never open a dialog mid-song: the pedal then plays both at up to 217 ms, and the Time knob's note says so.

## [v1.3.6] — 2026-12-04 (Bundled Firmware v1.3.4)

### Changed
- **A delay gets its full 435 ms back when the other delay is off** (Firmware v1.3.4): two delays now share the delay line only while both play (on, or still ringing out); when one is off and silent, the other has the whole line again. Before, the 217 ms cap held whenever the preset had two delay slots, even with one of them off.
- **The delay Time knob stops at 217 ms while two delays are on, and says why** underneath ("Max 217 ms: two delays are on, and they share the pedal's delay line. Turn the other one off for up to 435 ms."; for a preset saved with a longer time it says it plays at 217 ms). Before, the knob went further without effect and the cut-off label read "217 ms (…".

## [v1.3.5] — 2026-12-04 (Bundled Firmware v1.3.3)

### Added
- **Two delays, two reverbs and two pitch effects in one preset** (Firmware v1.3.3): Delay, Reverb and Pitch / Octave keep their own memory on the pedal, and there was room for only one of each. Now each has two independent copies, so any two effect slots can be a delay (or a reverb, or a pitch effect). The two delays share the pedal's delay line, so with two delays each goes up to 217 ms (the Time knob says so); one delay alone keeps its full 435 ms, so existing presets sound exactly as before. Measured with two delays, two reverbs and two pitch effects all on: 57% DSP load (33% for the default preset), well under the ~90% safe limit. Tails keep ringing per copy when you switch presets or bypass.

### Changed
- **No more silent swaps between effect slots**: turning a slot into an effect the preset already has as often as the pedal allows used to quietly change another slot into something else. Now nothing changes and a message says why, e.g. "This preset already has 2 delays", with what to do. The limits: 2 Delay, 2 Reverb, 2 Pitch, 2 Mod 1 (chorus, flanger, vibrato), 2 Rotary Speakers; every other effect type can fill all ten slots.

## [v1.3.4] — 2026-12-04 (Bundled Firmware v1.3.2)

### Changed
- **The footswitch acts when you let go, not while you hold it** (Firmware v1.3.2): holding it no longer switches presets or bypass halfway to the tuner. The action is picked by how long you held it: a tap = the mode's tap action, 0.6 s = next preset (Stomp) or bypass (A/B, Cycle), 3 s = tuner (when "hold for tuner" is on). While you hold, Bass / Mid / Treble show what letting go will do: a light running Bass → Mid → Treble = next preset, all three blinking = bypass, steady cyan = tuner.
- **Previous preset from the footswitch** (Firmware v1.3.2): in Stomp mode, tap ALT (it blinks) and hold the footswitch: the light runs Treble → Mid → Bass, and letting go goes back one preset (02 → 01). Before, the 0.6 s action fired while you held on and was undone again at 3 s when the tuner came on.

## [v1.3.3] — 2026-12-04 (Bundled Firmware v1.3.1)

### Changed
- **Change the footswitch mode on the pedal: hold ALT and tap the stomp switch** (Firmware v1.3.1): each tap steps A/B Dual → Stomp Bypass → Extended Cycle, and that tap does nothing else. While ALT is held, a white light shows the mode: **Bass** = A/B Dual, **Mid** = Stomp Bypass, **Treble** = Extended Cycle (without a controller connected, holding ALT shows the current mode right away). With a controller plugged into the pedal, holding ALT is still learn mode (the lights flash green); a stomp tap switches to changing the mode. The mode is saved on the pedal when ALT is released. This replaces the 1.2 s ALT hold, which only toggled A/B ⇄ Stomp and couldn't get back to Extended Cycle.
- **The Footswitch drawer explains it**: a short note above the modes, and next to each mode three dots with its light shown white, like on the pedal.
- **Footswitch, View and Cycle rows line up**: one label and button style for every choice row (`openrig-core 1.10.1`: `widgets::choice_label` / `choice`); the Extended Cycle step cards are all the same width and height, long preset names are shortened (full name on hover), and unlit LED dots are visible.

### Fixed
- **"Update needed" with newer firmware on the pedal**: when the pedal runs a newer OpenRig firmware than the one in this app, the Firmware window said to update and offered to load the older one as "required". It now says the pedal's firmware is newer and that nothing needs updating.

## [v1.3.2] — 2026-12-04 (Bundled Firmware v1.3.0)

### Added
- **Default light per controller**: the MIDI list starts with "Default light · on / off": the values every mapping uses unless you gave it its own (e.g. 2 = blinking green when on, 3 = red when off on the APC mini). **Apply to all** puts every mapping back on the default. Saved with the controller's mappings, synced to the pedal, and used for buttons bound on the pedal (`openrig-core 1.10.0`).

## [v1.3.1] — 2026-12-04 (Bundled Firmware v1.3.0)

### Added
- **The MIDI list shows what you just pressed**: pressing a pad or moving a fader on the controller highlights its mapping in the MIDI list for a moment; an unmapped control shows as "Just pressed: pad 60 (ch 1) · not mapped" (`openrig-core 1.9.0`: `MidiRows`).

### Fixed
- **The MIDI list showed "External target · app only" rows**: the controller's mapping file is shared with OpenRig for POD HD Pro, and its mappings showed up here, where they do nothing. They are no longer listed or counted; they stay in the file, so the POD app keeps them.
- **A pad bound on the pedal came in with light value 127**: the pedal's default for any controller. OpenRig now gives it the controller's own "lit" value (1 on the APC mini).

## [v1.3.0] — 2026-12-04 (Bundled Firmware v1.3.0)

### Added
- **Plug a USB MIDI controller straight into the pedal** (Firmware v1.3.0): the pedal's USB port works both ways. With a computer plugged in it is the USB audio + MIDI device it always was; with a controller, hub or powered adapter plugged in, the pedal reads the controller itself, no computer needed. It decides by itself within about 2 seconds, and ALT blinks blue three times when a controller is ready. The controller's notes, CCs and program changes go through the same onboard MIDI mappings and built-in CCs as MIDI from the computer, so faders, pads and footswitches behave exactly as they do in OpenRig. SysEx from a controller is ignored, so a controller can never save, update or reboot the pedal.
- **Powering the controller**: the pedal can't supply 5 V, so the controller needs a powered USB hub, a USB-C OTG adapter with a charging port, or a Y cable that injects 5 V from a USB charger. Keep the pedal on its 9 V adapter.
- **Up to 4 controllers at once, through up to 5 USB hubs chained, as the USB standard allows**: some hubs and powered adapters contain several hub chips (the adapter we tested has two hubs and a network chip inside), others just one. The pedal finds the controllers behind all of them and ignores other devices. Full-speed controllers work behind hubs; nearly all MIDI controllers are full speed.
- **Bind a preset to a controller button on the pedal**: hold ALT (Bass, Mid and Treble flash green) and press a button on the controller: from then on it selects the current preset. The lights flash solid green to confirm (red: the 64-mapping memory is full). While a controller is connected, the A/B ⇄ Stomp switch happens when you release ALT after 1.2 s, so looking for a pad can't trigger it. OpenRig takes these bindings in the next time it connects with that controller, instead of overwriting them.
- **Controller pad lights for every mapping with an on/off state**: presets, bypass, tuner, trails, effects on or off, footswitch mode, A/B split. Each mapping lights its pad in one colour while its function is on (bypass: while the pedal plays, like a stompbox LED) and another while it is off. The same lights show whether the controller is plugged into the computer or into the pedal. The values are set per mapping in the MIDI list ("light", two numbers; hover for what they mean on the connected controller: APC mini 1 green, 3 red, 5 yellow). By default a pad lights in the controller's usual colour when on and goes dark when off. Before, only presets and bypass lit, and only on the computer. (`openrig-core 1.8.0`: `mapping_pills_with_lights`.)

### Changed
- **Controllers on the pedal are read once per millisecond**, the way USB intends, instead of nonstop: far less traffic on the USB lines.
- **26 KB smaller firmware, same sound** (Firmware v1.3.0): unused code is no longer linked in, and the 21 KB capture weight loader is now a 0.7 KB table read from the NAM engine at build time (proven byte-identical; the audio code compiles to the same instructions). This made room for USB host mode.
- **SDP mode instructions** say when to let go of the footswitch: once the ALT light turns blue.

## [v1.2.33] — 2026-12-03 (Bundled Firmware v1.2.16)

### Fixed
- **Step 1 / Upgrade can switch an installed pedal to SDP mode by itself** (Firmware v1.2.16): "reboot to SDP" was a plain reset, which only lands in SDP mode when the pedal was powered up in SDP mode (stomp held). A pedal started from flash booted OpenRig again, and Step 1 failed with "not detected in SDP Loader mode". The firmware now enters the boot ROM's USB serial downloader directly. With older installed firmware the app no longer tries and fails: it says to hold the stomp switch while plugging in.
- **Long IR prompt text** had a run of spaces in the middle of a sentence.

## [v1.2.32] — 2026-12-03 (Bundled Firmware v1.2.15)

### Added
- **The MIDI pill shows the pedal's MIDI memory**: "MIDI · <controller> (n) · 12/64 on pedal". The pedal stores up to 64 MIDI mappings and runs them without the computer; the list marks mappings that aren't stored there as **app only** (memory full, or something only the app can do, like tap tempo), and the pill turns orange when the memory is full.
- **"The pedal's MIDI memory is full" prompt**: learning a new mapping when all 64 places are used asks first: **Learn it anyway (app only)** or **Cancel**. Importing a mappings file says how many don't fit. Before, mappings past 64 were silently left off the pedal (`openrig-core 1.7.0`: `DeviceMidiMemory`, `mapping_pills_with_memory`, `device_memory_full_prompt`).

### Fixed
- **MIDI mappings survive unplugging without a preset save** (Firmware v1.2.15): the pedal used to keep a learned mapping in RAM until the next preset save. The app now saves the mapping table to the pedal's flash whenever it changes (only the table: presets and unsaved edits are untouched, and nothing is written when the table is the same). Only firmware started from flash does this, never a Step 1 test in RAM.

## [v1.2.31] — 2026-12-03 (Bundled Firmware v1.2.14)

### Fixed
- **Step 3 says Reinstall right after a successful install.** Installing keeps the pedal running without a reboot, so the window still showed the answer from before the install ("a different version is installed") and offered **Install** again. A verified install now marks the installed copy as the same version: the status line reads "running from RAM · same version installed" and the button **Reinstall OpenRig v1.2.14**.

## [v1.2.30] — 2026-12-03 (Bundled Firmware v1.2.14)

### Changed
- **The Firmware window knows what's installed even after a RAM test** (Firmware v1.2.14): when the firmware runs from RAM, the pedal compares it with the one installed in flash (in small slices, so audio keeps running). The status line then says "running from RAM · same version installed", "· a different version is installed" or "· stock firmware installed", and Step 3 shows **Reinstall** only when the installed copy is identical.

## [v1.2.29] — 2026-12-03 (Bundled Firmware v1.2.13)

### Changed
- **Firmware window: one status line, clearer install button.** The separate "Pedal firmware" card is gone; the top line says where the firmware runs from, e.g. "Ready · OpenRig v1.2.13 connected (installed)" or "(running from RAM)", and with older firmware "Connected · OpenRig v1.2.11 (installed) → v1.2.13 available". Step 3's button says **Reinstall OpenRig v1.2.13** when that version is already installed, **Upgrade v1.2.11 → v1.2.13** when an older one is (loads the new one in RAM, then asks to install), and **Install OpenRig v1.2.13 to Pedal** otherwise.

## [v1.2.28] — 2026-12-03 (Bundled Firmware v1.2.13)

### Added
- **Firmware window shows the pedal's firmware and offers an upgrade**: a line at the top reads e.g. **Pedal firmware: v1.2.11 (installed) → v1.2.13 [Upgrade]**. Upgrade loads the new firmware in RAM (Step 1) and then opens the install confirmation (Step 3; a stock backup from Step 2 is still required). After a Step 1 test it shows "(in RAM, not installed)" with an **Install** button; when current it says "up to date". Firmware v1.2.13 reports whether it was started from flash (installed) or loaded into RAM; for older firmware only the version is shown.

## [v1.2.27] — 2026-12-03 (Bundled Firmware v1.2.12)

### Changed
- **Switching to a preset with unsaved edits loads them on the pedal before the switch** (replaces v1.2.26's hold-the-screen workaround): the app writes the edits into the preset's slot (RAM only) and then switches, so the pedal switches straight to the edited sound, every report it sends shows the edits, and nothing is streamed after the switch.
- **Saving never saves another preset's unsaved edits** (Firmware v1.2.12): presets holding unsaved edits are marked on the pedal, and when it saves to flash it keeps their saved copies. Saving, reverting ("Reset unsaved changes") and pushing saved presets clear the mark and put the saved version back where needed.

## [v1.2.26] — 2026-12-03 (Bundled Firmware v1.2.11)

### Fixed
- **Returning to a preset with unsaved edits showed the saved values** while the pedal played the edits: the app re-sends the edits after the switch, but the pedal could still send a report made before it got them, which put the sliders back to the saved values. For a moment after restoring edits, such reports no longer overwrite them (until the pedal reports the edits back, or 1.5 s); anything you change in that moment is kept.

## [v1.2.25] — 2026-12-03 (Bundled Firmware v1.2.11)

### Changed
- **The editor cards stay put when switching presets** (`openrig-core 1.6.1`): the card you're looking at (the selected block, or the top card in view) keeps its place on screen even when the new preset has other blocks on or off above it. Your own scrolling is never changed.

## [v1.2.24] — 2026-12-03 (Bundled Firmware v1.2.11)

### Added
- **2048-sample cab IRs** (Firmware v1.2.11): an IR that rings on past 1024 samples (21 ms) can now load at full length. It runs on **Cab 1** and uses Cab 2's memory, so Cab 2 is off while it's loaded (same CPU as two cabs). The app detects long IRs automatically (when cutting at 1024 would lose more than −35 dB of the IR's energy) and asks when there's a conflict:
  - loading a long IR while Cab 2 is on: **Turn off Cab 2 and load the full IR**, or **Load it shortened to 1024 samples** (picked for Cab 2: load it into Cab 1 instead, or shortened into Cab 2);
  - loading an IR into Cab 2, or switching Cab 2 on, while Cab 1 plays a long IR: **IR memory full** → **Shorten Cab 1's IR and continue**.
  The second half of a long IR is stored in that preset's Cab 2 IR slot on the pedal (4 slots are shared by all presets), so a few presets can hold long IRs at once. Cab cards show "2048-sample IR · Cab 2 off".
- **EQ Low Cut / High Cut** (Firmware v1.2.11, `openrig-core 1.6.0`): 12 dB/oct Low Cut (20–600 Hz) and High Cut (1.5–20 kHz) on the EQ block, in every voicing; drawn in the response curve of the multi-band EQs. Double-click a slider for Off. Measured on the pedal: −31.6 dB at 100 Hz with the Low Cut at 600 Hz, −26.8 dB at 6 kHz with the High Cut at 1.5 kHz.

### Changed
- **Install image grows to 160 KB** (firmware slot 136 KB, default capture moves to 0x25000) to make room for the new firmware.

## [v1.2.23] — 2026-12-03 (Bundled Firmware v1.2.10)

### Changed
- **Pedal knobs moved to the toolbar**: a **Pedal knobs: Factory / Global / Custom ▾** button next to Footswitch opens a drawer where each preset picks **Factory** (the knobs' usual jobs), **Global** (one shared set of assignments for every preset set to Global) or **Custom** (this preset's own), and lists what the six knobs (Main and ALT × Bass / Mid / Treble) do, with × to put one back on its usual job. The right-click **Pedal knob** menu says which set it edits; assigning on a Factory preset switches it to Custom. Presets saved by v1.2.22 keep their assignments (as Custom). The knob list is gone from the Output card.
- **Signal-flow header** (`openrig-core 1.5.0`): Split A/B sits before the "Signal Flow" title, and **View: Focused / Active Only / All** moved down to sit right above the editor cards it filters.

## [v1.2.22] — 2026-12-03 (Bundled Firmware v1.2.10)

### Added
- **Assignable pedal knobs, per preset** (Firmware v1.2.10): each preset can put the pedal's **Bass, Mid and Treble** knobs on any block setting, separately for the **Main** layer and the **ALT** layer (press ALT, and the same three knobs control a second set). Right-click any block setting → **Pedal knob** → pick the knob; the menu says what it replaces (e.g. "ALT Mid: replaces Delay mix"). Assigned settings show a badge such as **ALT·Mid**, and the Output card lists the preset's six knobs with "Back to …" to restore each one's usual job. Volume always stays Volume (Main) and Amp gain (ALT). A knob on a mix setting also switches its block on and off, like the built-in ALT delay/reverb knobs. Saved with the preset on the pedal, so it works without the PC.

## [v1.2.21] — 2026-12-03 (Bundled Firmware v1.2.9)

### Fixed
- **Preset switches no longer make delay/reverb tails jump in level** (Firmware v1.2.9): the preset volume was applied after Delay/Reverb, so a tail ringing over a switch took the new preset's volume — measured +20 dB going from a quiet preset with delay/reverb to a loud one. The volume is now applied just before the first Delay/Reverb (with a fixed boost at the output) whenever only linear blocks (EQ, mod, cab, delay, reverb) follow them, so tails keep the volume of the preset that made them; the steady sound is unchanged. Measured after the fix: tails cross a switch within ~1 dB in both directions.
- **The TONE3000 sign-in page said "Back to POD HD Pro Edit"**; it now says "Back to OpenRig for ToneX One".
- **Cab mic distance preview**: changing distance no longer moves the mic up; the mic stays where it is on the cone and draws larger the further back it goes (the extra ring is gone).
- **EQ response curve** is drawn at 2 px resolution (`openrig-core 1.4.1`), so narrow high-Q bands draw as curves instead of corners. The values were already exact.

### Added
- **Windows volume bar under the DI loop**: shows the Windows volume of Speakers (ToneX One), which the loop is played through, warns how many dB quieter the loop plays when it's below 100%, and sets it (also "Set to 100%").

### Changed
- **DI Riff Looper**: the riff name, Save Riff and Clear sit in the looper's top row while a loop exists; the looper status moves to the trim row.

## [v1.2.20] — 2026-12-03 (Bundled Firmware v1.2.8)

### Fixed
- **Custom cab IRs at other sample rates are now resampled band-limited**: `.wav` IRs that aren't 48 kHz used plain linear interpolation with no anti-alias filter, so a 96 kHz IR could fold content above 24 kHz back into the top end (a 2:1 file was simply decimated). They now go through a Kaiser-windowed sinc resampler (`pod_midi::resample`): content above the output Nyquist is removed (>70 dB down in tests) and the passband stays flat (±0.05 dB up to 18 kHz). 48 kHz IRs are unchanged.

## [v1.2.19] — 2026-12-03 (Bundled Firmware v1.2.8)

### Changed
- **Keyboard and MIDI mappings are handled by `openrig-core v1.4.0`**, identically in every OpenRig app: the right-click Keyboard / MIDI section, the "MIDI · <controller> (n)" and "Keys (n)" pills with their mapping lists, and badges showing the mapped key **and** MIDI control on preset slots and flow tiles.
- **The block right-click menu (Copy Settings / Paste Here / Change Effect Type) is the shared core menu**; ToneX One only supplies what applies to its blocks.
- **Split / merge arrows** in the 2-path parallel flow (from `openrig-core v1.3.0`).

## [v1.2.18] — 2026-12-03 (Bundled Firmware v1.2.8)

### Changed
- **The rig screen now comes from `openrig-core v1.2.0` (`openrig_core::rig`)**, shared with OpenRig for POD HD Pro and future pedals: signal flow (serial wrap and PRE / PATH A / PATH B / POST lanes), IN / OUT tiles with level meters, drag and drop, the All / Active Only / Focused inspector stack, card frames and the toolbar pieces. It looks and works as before; ToneX One now only describes its chain and draws its own card contents.

## [v1.2.17] — 2026-12-03 (Bundled Firmware v1.2.8)

### Fixed
- **"Install OpenRig to Pedal" failed with `Failed to request QSPI FCB` on Firmware v1.2.7**: the pedal froze inside the NXP ROM FlexSPI transfer used to read the flash JEDEC ID. The firmware's `flexspi_xfer_t` mirror was byte-packed (28 bytes) instead of NXP's 36-byte layout, so the ROM took its receive buffer and size from stack memory past the struct. v1.2.6 happened to have harmless values there; v1.2.7's EQ changes shifted the stack and exposed it. Fixed layout with compile-time size/offset checks; verified on hardware (FCB + JEDEC `EF 70 18` read back from RAM boot, pedal stays responsive).
- **10-band EQ start values lost at boot**: output gain / cached mode / dirty flag were placed in the zero-filled `.dtcm` section, so their initializers never applied. Moved to `.data` (still DTCM).

### Changed
- **Visible fault halt**: CPU faults now halt with all 4 LEDs **blue** and unhandled interrupts with all 4 LEDs **magenta**, instead of an empty handler that looped silently and looked like a hang.

## [v1.2.16] — 2026-12-03 (Bundled Firmware v1.2.7)

### Added
- **Shared Multi-Band Graphic & Parametric EQ (`openrig-core v1.1.6`)**:
  - **10-Band Graphic EQ**: Standard ISO guitar bands (`31, 62, 125, 250, 500, 1k, 2k, 4k, 8k, 16k Hz`), live frequency-response curve preview, 10 vertical studio faders with mouse-wheel fine-tuning and double-click `0.0 dB` reset, `Output Level`, and `Flat All`.
  - **3-Band & 10-Band Parametric EQ**: Interactive `20 Hz – 20 kHz` log frequency-response canvas with draggable numbered band nodes (drag for Frequency/Gain, scroll wheel on node for Q bandwidth, double-click to reset `0.0 dB`), optional Low Shelf (Band 1) and High Shelf (top band), fine sliders, and `Output Level`.
- **Firmware `v1.2.7` Unified 10-Band Stereo RBJ Biquad Engine**:
  - Extended `FX_EQ` modes `4` (`3-Band Parametric`), `5` (`10-Band Graphic`), and `6` (`10-Band Parametric`) alongside classic modes `0..3`.
  - Per-preset 32-byte 7-bit clean EQ config persisted inside existing QSPI slot storage with zero breaking changes to existing slots, synced live via SysEx `0x3B` and state dump `0x73`, and included in presets, setlists, A/B compare, and right-click Copy/Paste FX.

## [v1.2.15] — 2026-12-02 (Bundled Firmware v1.2.6)

### Added
- **Experimental Linux build-from-source support (untested on real Linux hardware)**:
  - `openrig-core v1.1.5`: Unix `flock` single-instance guard, Debian/Ubuntu/Fedora/Arch symbol fallback fonts, and `curl`-based HTTPS for Support modal & GitHub update checks.
  - `tonex-one`: target-gated `rfd` (`xdg-portal` on Linux, no GTK3 dev headers), `curl`-based TONE3000 HTTPS client, and native Linux `/dev/hidraw*` NXP SDP Step 1 RAM-boot loader with `udev` permission hints.
  - Added Linux build instructions and explicit untested-on-Linux + limitation-of-liability disclaimers to `README.md`.

## [v1.2.14] — 2026-12-02 (Bundled Firmware v1.2.6)

### Added
- **Mouse-wheel smallest-step fine-tuning** (`openrig-core v1.1.4`): Hover over any slider and roll the mouse wheel to step by the smallest unit (`±0.1 dB` on Monitor Vol, `1%` / `0.5 dB` / `1 st` / `1 ms` on FX & routing controls) while locking the enclosing inspector scroll area in place.
- **UI Alignment & Inspector Polish** (`v1.2.13` / `openrig-core v1.1.3`): Removed redundant title stacks on assignable FX block headers (`ON`, type picker, and `Presets` aligned beside the accent bar), vertically centered picker/option rows, and flush-left slider labels.
- **Flexible Signal Flow, Copy/Paste FX & SOLA Pitch** (`v1.2.12` / `FW v1.2.6`): Display `.nam` capture filename stem on `AMP / NAM 1`, right-click Copy/Paste for any block across presets, reassignable effect categories across all 10 FX slots, and waveform-matched phase-locked SOLA Pitch / Octave / 12-String DSP.
- **Glitch-Free Mirrored WASAPI Audio** (`v1.2.11` / `openrig-audio v1.2.1`): Shared double-buffer queue sizing, exact sawtooth ring midpoint + live USB burst tracking, decoupled `ToneX Out` meter from Monitor Vol boost, and clean Monitor Vol controls.
