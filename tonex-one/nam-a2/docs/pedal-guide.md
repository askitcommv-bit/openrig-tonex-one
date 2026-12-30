# OpenRig for ToneX One: how the pedal works

Reference for the user guide (askit website, `website/includes/openrig_pedal_guide.php`) and support answers. Written from the firmware source (`fw/main.c`, `fw/pedal_ui.c`, `fw/looper.c`, `fw/freeze.c`, `fw/dsp.c`, `fw/fx.c`, `fw/usb_role.c`, `fw/usb_host.c`), so it describes what the pedal really does. Keep it in step with the firmware: when a behaviour changes, change this file in the same commit, and the website guide with it.

Versions: this describes firmware **v1.4.15**, which OpenRig **v1.6.1** installs. A version in the text ("v1.3.6") marks the firmware that added a feature; an older firmware doesn't have it.

## Footswitch (stomp)

The footswitch has five modes (Looper and Pedalboard added in **v1.3.27**). **To change the mode on the pedal, hold ALT and tap the stomp switch**: each tap steps A/B Dual → Stomp Bypass → Extended Cycle → Looper → Pedalboard → A/B Dual (that tap does nothing else). While ALT is held, the knob lights show the mode in white: **Bass** = A/B Dual, **Mid** = Stomp Bypass, **Treble** = Extended Cycle, **all three** = Looper, **none** = Pedalboard. The mode is saved when you let go of ALT. Which presets Cycle steps through (and its light display) is set in OpenRig.

| Mode | Tap | Hold 0.6 s | Hold 3 s |
|---|---|---|---|
| **A/B** (default) | switch between preset A and preset B (if bypassed: un-bypass) | bypass on/off | 3-second action* |
| **Stomp** | bypass on/off | next preset (previous with the ALT layer on) | 3-second action* |
| **Cycle** (2 to 16 presets, any order) | next preset in the list (if bypassed: un-bypass) | bypass on/off | 3-second action* |
| **Looper** | record / play / mute the selected loop, **on press** (see "Looper") | hold 1 s, let go before 3 s: clear the selected loop | 3-second action* |
| **Pedalboard** | focus the next block in the chain; previous with the ALT layer on (if bypassed: un-bypass only) | focused block on/off | 3-second action* |

\* **v1.3.27, Stomp Hold choice:** the 3-second hold opens the **tuner** (default) or turns **bypass** on/off, set in OpenRig (Footswitch ▾ → "Hold Stomp 3s: Tuner · Bypass · Off"; kept through power-off; a mapped controller can set it, which before v1.3.46 was CC 34). "Off" means there is no 3-second action: any hold past 0.6 s does the 0.6 s action. In Looper mode, letting go after 3 s then does nothing (clearing a loop is a hold of 1 to 3 s). There is no gesture on the pedal for this choice.

**Nothing happens while you hold the footswitch: the action runs when you let go** (firmware v1.3.2), picked by how long you held it. The exception is Looper mode, where a press acts at once. While you hold, Bass / Mid / Treble show what letting go will do:
- a white light running **Bass → Mid → Treble** (80 ms each) = next preset (Stomp mode, 0.6 s); running **Treble → Mid → Bass** = previous preset (Stomp mode with ALT blinking: tap ALT first, tap it again afterwards to get the main knobs back);
- all three **blinking white** (120 ms on / 120 ms off) = bypass on/off (A/B and Cycle, 0.6 s). In Pedalboard mode the same blink means the focused block on/off;
- all three **steady cyan** = tuner (3 s). With the 3-second hold set to Bypass, the lights blink as for bypass instead;
- Looper mode shows no cue: the selected loop blinks red from 1 s (see "Looper").

In the tuner, letting go of the footswitch (after a tap or a hold) closes it.

**On press instead (v1.4.15).** In OpenRig, Footswitch ▾ → "Footswitch reacts: On release · On press". **On press** runs the tap action the moment you press, so a preset changes right on the beat. Holding the footswitch then does nothing extra: use ALT + footswitch for the mode, and the ALT button or a mapped controller for the tuner or bypass. The Looper keeps its own holds. The choice is kept through power-off.

**Cycle through the bank you're in (v1.4.15).** Extended Cycle steps through its list of 2 to 16 presets, or through the bank of 15 slots that's playing: Footswitch ▾ → "Cycle through: My list · The bank I'm in". For a bank, "Slots" picks all 15 or only the first 2 to 14 of it. Empty slots are skipped. A preset picked from another bank, in OpenRig or over MIDI, makes the footswitch cycle that bank. When the preset that's playing is outside the picked slots, the next tap goes to the first filled one, and the lights show the level instead of a step.

**Empty slots (v1.3.49).** The footswitch, Extended Cycle and next / previous preset only step through slots that hold a preset. To take a preset out of the way, right-click it in OpenRig and pick **Clear Preset…**: after a confirmation the slot is empty in OpenRig and on the pedal, and the footswitch skips it like a slot that was never filled. Clearing the preset that's playing moves to the next one first. Slot 1 can't be cleared (OpenRig copies it into the slots it fills). The capture and IR files stay on the computer. With older firmware the preset is cleared in OpenRig only and stays on the pedal until another one goes in its slot.

**Stomp Locks (v1.3.27).** In OpenRig, "Lock" on a block's card keeps that block's on/off state when you change presets, instead of taking the new preset's state. Locks apply to every preset (one list for the pedal, kept through power-off), any of the 14 blocks can be locked, and the first preset loaded at power-up is not affected. There is no light and no pedal gesture for locks.

## Looper (v1.3.27 installed; RAM-only from v1.3.20)

Three stereo loops, shown on **Bass, Mid and Treble** (loop 1, 2, 3). Each has its own record and playback level and, **v1.3.41**, its own Bass / Mid / Treble.

| On the pedal | What it does |
|---|---|
| **Tap stomp** on an empty loop | starts recording |
| **Tap stomp** while recording | closes the loop; it plays at once |
| **Tap stomp** on a playing loop | mutes that loop only (it keeps running, in time) |
| **Tap stomp** on a muted loop | unmutes it when you let go (within 1 s) |
| **Double-tap** (within 0.5 s, first tap on a playing or muted loop) | stops every loop and rewinds; the next tap restarts together, from the top, every loop that was playing (muted loops stay muted) |
| **Hold 1 s, let go before 3 s** | clears the selected loop (its light blinks red from 1 s; a recording that press started is discarded). **v1.3.40:** with **All loops** selected, clears every loop |
| **Hold 3 s** | 3-second action (tuner or bypass) |
| **Tap ALT** | selects the next loop (1 → 2 → 3 → 1). **v1.3.40:** 1 → 2 → 3 → **All loops** → 1 (with All, all three lights alternate with white). **v1.3.38:** tapping ALT while the selected loop is recording closes it first (as a stomp tap would), so only one loop ever records |
| **Tap stomp** with **All loops** selected (**v1.3.40**) | stops every loop if any is playing; the next tap starts them again together from the top (the ones that were playing). With nothing playing, a tap starts every loop that holds audio. Starting waits for you to let go, so a hold to clear never plays them first |
| **Bass / Mid / Treble knobs** | **v1.3.41:** the selected loop's own bass, mid and treble, -12 to +12 dB (noon = flat). With **All loops** selected, they turn that band on every loop that holds audio by the same amount. **v1.3.42:** a knob always does something and nothing jumps: until it meets the selected loop's stored setting, turning it moves that setting toward the end you turn to, so knob and setting arrive there together; from where they meet, the knob sets it directly. The same happens after selecting another loop (ALT) or changing the setting in OpenRig. (v1.3.41: a knob did nothing until you turned it past the stored setting.) v1.3.38 to v1.3.40: loop 1 / 2 / 3's playback level |
| **Hold ALT + turn Bass / Mid** (**v1.3.46**) | the selected loop plays **backwards** (Bass turned down) or forwards again (Bass turned up), at **half speed** (Mid turned down) or normal speed (Mid turned up). A small turn is enough, and turning back and forth flips it back and forth. With **All loops** selected it sets every loop that holds audio. Holding ALT for this isn't an ALT tap (the selected loop stays), and the knobs' tone settings don't jump afterwards. Also in OpenRig's loop cards, or from a key or MIDI button |
| **Volume knob** | **v1.3.40:** the selected loop's playback level, taken over the same way (v1.3.42: a loop at 100% turns down as soon as you turn Volume down, wherever the knob sits). With **All loops** selected, it turns every loop that holds audio up or down by the same amount, so their balance stays. Before v1.3.40: master volume. In Looper mode the master volume stays where it was; it follows the Volume knob again in the other modes |

- **Loops 2 and 3 follow loop 1.** Loop 1 sets the length; loops 2 and 3 round to a whole number of loop-1 cycles (at least one). Close early and recording carries on to the next cycle (the light stays red); close late and the take is trimmed back. **v1.3.51:** every layer plays exactly where you played it against loop 1, also after a late close, after stop all and start again, and reversed or at half speed. Every new or re-recorded loop starts forward, at normal speed, with flat tone and full level, whatever was set on any loop before. The length is forgotten once all three loops are empty.
- Each loop's **record level** is set in OpenRig (the Looper card's In slider); the default is full level.
- **v1.3.41 loop tone:** Bass is a shelf below about 120 Hz, Mid a wide bell at 800 Hz, Treble a shelf above about 3.5 kHz. It changes how the loop plays back, never what was recorded, so it can be changed (or undone) while the loop plays. OpenRig's Looper card has the same three sliders per loop, in dB (double-click: flat). **v1.3.51:** every new or re-recorded loop starts at full level and flat, and clearing a loop resets them too (before, a loop kept its level and tone when it was cleared); power-off resets them.
- **What it records:** the pedal's final stereo output (after the whole rig, bypass and master volume), never the other loops. Playback is added after master volume, so the master volume doesn't change loop levels.
- Loops keep playing and recording while bypassed, across preset changes, and after you leave Looper mode. In the tuner with "mute while tuning" on, the loops **pause** and carry on where they were when the tuner closes.
- The ALT knob layer can't be changed in Looper mode (ALT selects loops here).
- **Limits:** about **82 seconds** of stereo loop time, shared by the three loops. A recording that reaches the end of memory closes by itself. With memory full, a tap on an empty loop does nothing. Clearing a loop gives its memory back only if it was the last one recorded; all of it comes back when all three are empty. No overdub.
- **v1.3.40 keys and MIDI:** in OpenRig's Looper card, right-click a loop's Record / Play / Mute, Stop or Clear button, its Out slider, or (**v1.3.41**) its Bass / Mid / Treble slider, to map a key or MIDI control to it (sliders take a knob or fader); "Play all / Stop all" and "Clear all" can be mapped too. A mapped button acts like the stomp on that loop (it selects it; two quick presses stop all, as a double-tap does). These looper mappings are stored on the pedal and work in any footswitch mode, so a MIDI footswitch can run the looper while the stomp switches presets.
- **Loops are lost when the pedal loses power.**

**Lights in Looper mode** (no level meter, no cyan knob flashes):

| Light | Meaning |
|---|---|
| off | empty |
| red | recording |
| green (a short white blip at each restart) | playing; **v1.3.46:** magenta = reversed, cyan = half speed, blue = both |
| yellow | muted |
| alternating with white every 250 ms | the selected loop (not while recording); all three with **All loops** selected (v1.3.40) |
| fast red blink (80 ms) | holding to clear the selected loop |
| ALT: preset colour, off when bypassed | as in the other modes |

## Pedalboard mode (v1.3.27)

The footswitch walks the signal chain like a pedalboard, one block at a time.

- **Tap:** focus the next block, in chain order (with the ALT layer on: the previous block). If the pedal is bypassed, the tap only un-bypasses it.
- **Hold 0.6 s and let go:** switch the focused block on or off. Mid flashes cyan for 120 ms.
- **Knobs:** Bass, Mid, Treble and Volume set the focused block's first four settings, overriding every knob assignment. On the ALT layer, Volume is the master volume instead. Turning a knob doesn't switch the block on.
- The focus isn't saved: it starts on Drive at power-up. A mapped controller can move it (block 0 to 13; before v1.3.46 this was CC 35).

**Lights in Pedalboard mode:**

| Light | Meaning |
|---|---|
| Bass / Mid / Treble | **v1.3.45:** where the focused block is in the chain, counted in fours: Bass, Mid, Treble, then all three. The colour says which four: **green** blocks 1-4, **yellow** 5-8, **magenta** 9-12, **blue** 13-14 (Bass, Mid). So Mid yellow = block 6. They blink (240 ms) while the focused block is off. OpenRig's Footswitch drawer shows each block's lights under it |
| Bass / Mid / Treble, before v1.3.45 | Mid = the focused block (green on, red off); Bass / Treble = the previous / next block (green on, unlit off) |
| ALT | the focused block's colour: solid = on, blinking (240 ms) = off, off = pedal bypassed. A short white flash when the focus moves |

Block colours: **yellow** amp, drive, Boost / Fuzz, Acoustic Sim · **blue** cab, Freeze · **red** gate, Feedbacker · **green** compressor, filter · **white** EQ · **cyan** modulation, delay · **magenta** pitch, reverb.

## ALT button

| Action | What it does |
|---|---|
| Tap | switches the knobs between the main layer (Volume, Bass, Mid, Treble) and the ALT layer (Gain, Gate, Comp, Reverb). While the ALT layer is on, the ALT light blinks. **In Looper mode:** selects the next loop. **In Pedalboard mode:** the ALT layer also reverses the tap direction and makes Volume the master volume; no light shows the layer in this mode (the ALT light shows the focused block). |
| Hold | shows the footswitch mode in white (Bass = A/B Dual, Mid = Stomp Bypass, Treble = Extended Cycle, all three = Looper, none = Pedalboard). With a controller plugged into the pedal, Bass / Mid / Treble flash green instead (learn mode) until a stomp tap shows the mode. |
| Hold + tap the stomp switch | next footswitch mode (A/B Dual → Stomp Bypass → Extended Cycle → Looper → Pedalboard); the lights move with it. Saved when ALT is released. |
| **v1.3.0**, with a controller plugged into the pedal: hold + press a controller button | binds that button to the current preset (see "Learn a preset button on the pedal"). |
| **v1.3.74** Hold 3 seconds, nothing else pressed or turned | knob lock on / off (see "Knob lock"): red blink = locked, green = unlocked. |
| **v1.3.6** Tap 5 times quickly (each tap within 0.6 s of the last) | auto-save on / off (see "Auto-save"). The knob layer ends where it was before the first tap. **v1.3.44:** also in Looper mode, where the selected loop ends where it was too (the taps step through the loops on the way; a tap on a loop that is recording still closes it). Before v1.3.44, five taps in Looper mode left the knobs on the other layer once you left Looper mode, and a different loop selected. |

(Before firmware v1.3.1, holding ALT for 1.2 s toggled A/B ⇄ Stomp and couldn't get back to Extended Cycle.)

**Knob lock (Pedal Lock, v1.3.70; knobs only from v1.3.74).** For a pedal you play over MIDI, the
4 knobs can be locked, so a knob brushed with a foot or a cable changes nothing. ALT and the
footswitch always work, and MIDI, the pedal's MIDI mappings and OpenRig still change everything.
- **On the pedal: hold ALT for 3 seconds** (without pressing or turning anything else) to lock or
  unlock. The four lights blink **red** when it locks, **green** when it unlocks.
- **In OpenRig:** the **Knob Lock** button on the play bar, next to Tuner. It reads "Knob Lock: OFF"
  or, in amber, "Knobs Locked"; click it to flip it. Right-click it to map a key or a button on your
  MIDI controller to it: each press flips it, on the pedal too when the controller is plugged into
  the pedal. A plain CC 44 does nothing unless you map it (controller makers can send OpenRig's
  SysEx parameter 44, see the SysEx protocol).
- While locked, a turned knob does nothing and the four lights blink red. Unlocked, a knob only
  takes over once you turn it, so nothing jumps to where the knobs happen to sit.
- Every change shows on the lights, wherever it came from, and a pedal that powers up locked blinks
  red once.

The pedal keeps the lock across power cycles (OpenRig shows what the pedal reports and never sends
an old value back when it connects). A firmware test running from RAM can't save it. Firmware
v1.3.70–v1.3.73 had two levels that also locked ALT ("Knobs & ALT") or ALT and the footswitch
("Everything"), and holding ALT only unlocked.

Knobs on each layer (OpenRig's defaults):

| Knob | Main layer | ALT layer |
|---|---|---|
| Volume | volume | amp gain |
| Bass | bass | noise gate threshold |
| Mid | mid | **v1.3.43:** compressor amount (Compression / Sustain / Squeeze, whichever compressor the preset has), as printed on the pedal (COMP) and as on the stock firmware. Before v1.3.43: delay mix |
| Treble | treble | reverb mix |

On the ALT layer, turning the gate, compressor or reverb knob all the way down switches that effect off; turning it up switches it on. These knobs work on blocks, not effect types: Bass on the Gate block's threshold, Mid on the Compressor block's first setting, Treble on the Reverb block's mix. If a preset puts another effect type in one of those blocks (Change effect type), the knob sets that effect's setting in the same place and switches that block. A knob on Acoustic Sim's Body does the same (v1.3.27).

All four knobs (Main, Bass, Mid and Treble; Main knob added in **v1.3.10**) can be reassigned per preset — or globally — in OpenRig, on either layer. A knob only takes over once you actually turn it, so loading a preset or a MIDI change isn't overwritten by where the knob happens to sit.

**Extended knobs (v1.3.27).** Besides any effect setting, a knob can take settings outside the effects: master volume, input trim and headphone boost (both pedal-wide), the A/B split's blend, crossover, path levels and pans, and on each cab: mic 1 and mic 2 position and distance, the mic blend and room. Pedalboard mode overrides all assignments while it's on.

**Multi-band EQs (v1.3.7).** With the EQ block set to 3-Band Parametric, 10-Band Graphic or 10-Band Parametric, Bass / Mid / Treble work on its bands:
- **3-Band Parametric:** each knob sets its band's gain (Bass the lowest band, Mid the middle, Treble the highest): fully left −12 dB, noon 0 dB, fully right +12 dB.
- **10-Band Graphic and Parametric:** Bass moves the 3 lowest bands, Mid the 4 middle ones and Treble the 3 highest (by frequency). They move together from where they were, so the curve keeps its shape.
- The **5-Band Mesa Mark GEQ** (v1.3.28) is not covered: the main-layer Bass / Mid / Treble change nothing on it.

## Auto-save (v1.3.6)

With auto-save on, edits made on the pedal are saved to the preset by themselves: its knobs (both layers, knobs assigned per preset included, Pedalboard-mode knobs included), and effect settings, effect on/off and the split changed from a MIDI controller plugged into the pedal. Stepping on bypass, the tuner, and switching a block on or off in Pedalboard mode aren't edits.

- **When:** once the knobs have settled (3 s) and the guitar has been quiet for about 1.5 s. Writing the pedal's memory stops the sound for about 0.1 s, so it never saves mid-note: the output fades out over 8 ms, the preset is saved, and it fades back in.
- **Switching presets before then keeps the edit:** the pedal holds it for that preset and saves it at the next quiet moment.
- **On / off on the pedal: tap ALT 5 times quickly.** A green light runs Treble → Mid → Bass five times for on (counterclockwise, unlocking), a red one Bass → Mid → Treble for off (clockwise, locking). Also the **Auto-save** switch in OpenRig's toolbar. Off by default; the setting survives power-off.
- **While OpenRig is connected, OpenRig does the saving** (Save and Reset work as usual) and the pedal doesn't auto-save. When OpenRig next connects, it reads back every preset the pedal saved on its own, even after power-off, and says which. A controller's **Save preset** button pressed on the pedal is taken in the same way.
- **v1.3.30:** live changes to a multi-band EQ (the knobs on it included), the EQ cuts and the delay / reverb wet cuts behave like every other unsaved edit: with auto-save off, switching presets brings back the saved values (they used to stick to the preset until power-off). Loading a capture into the current preset keeps its other unsaved edits without saving them (v1.3.28).
- **v1.3.72: a capture or IR loaded into the current preset is an unsaved edit too.** Saving any preset (in OpenRig, a name change, auto-save, a controller's Save preset button) keeps the saved version of every other preset with unsaved edits: its capture and IR, 4-Tap, tempo sync, Dynamic EQ, NAM calibration, cuts and reverb extras are no longer saved along by accident. OpenRig keeps unsaved edits on the computer too, so closing it, unplugging or powering off the pedal doesn't lose them: the next time the pedal plays that preset with OpenRig connected, OpenRig sends them again and shows the preset as unsaved.
- A firmware test loaded into RAM (OpenRig's Step 1) never writes the pedal's memory, so auto-save is off there (OpenRig's Auto-save button says so and how to get it: install with Step 3, or go back to the installed OpenRig).

## Lights

**ALT light**

| ALT light | Meaning |
|---|---|
| preset colour | the active preset (each preset has its own colour, set in OpenRig) |
| off | bypassed |
| blinking | knobs are on the ALT layer (not in Pedalboard mode, where a blinking ALT means the focused block is off and no light shows the layer; in Looper mode ALT selects loops and has no layer). **v1.3.7:** also in Extended Cycle mode with the position lights on: in the step's colour when ALT marks the step, white otherwise |
| slow pulsing cyan | tuner is on |
| short white flash (100 ms) | the Volume knob was turned, or a MIDI mapping changed gain / volume; an ALT tap; Pedalboard mode: the focus moved. A capture upload flashes it for 150 ms. Not in Looper mode |
| **v1.3.0** three blue blinks | a controller plugged into the pedal is ready |
| **v1.3.27** block colour (solid / blinking) | Pedalboard mode: the focused block is on / off (see "Pedalboard mode") |

**Bass / Mid / Treble lights**

| Lights | Meaning |
|---|---|
| green / yellow / red | output level meter (above about 3 %, 25 %, 85 %) |
| cyan flash | the knob under it was turned (or a MIDI message changed that knob); Mid also flashes for a mapped Freeze or Kill Dry |
| **v1.3.0** flashing green (while ALT is held) | learn mode: press a controller button to bind it to this preset |
| running Bass → Mid → Treble / all blinking / steady cyan (while the footswitch is held) | letting go now = next preset / bypass (or the focused block) / tuner (v1.3.2) |
| green running Treble → Mid → Bass, or red running Bass → Mid → Treble, five times (after 5 quick ALT taps) | auto-save turned on / off (v1.3.6) |
| **v1.3.27** off / red / green / yellow, the selected one alternating with white | Looper mode: empty / recording / playing / muted loop (see "Looper") |
| **v1.3.45** one light or all three, green / yellow / magenta / blue (blinking = block off) | Pedalboard mode: where the focused block is in the chain (see "Pedalboard mode"; before v1.3.45: Mid green or red, Bass and Treble green or unlit = the focused block and its neighbours) |

**Cycle mode position display** (optional, set in OpenRig): instead of the level meter, the four lights show where you are in the cycle list:
- 4 per bank: one light per position (Bass, Mid, Treble, ALT), next bank in the next colour;
- 5 per bank: the same, with all four lit for the 5th;
- binary: positions 1 to 15 as a 4-bit pattern, 16 = all four in the second colour;
- **v1.3.46** three lights + preset colour: Bass, Mid, Treble, then all three for the 4th, next bank in the next colour, while **ALT shows the preset's own colour** (set in OpenRig, in the Cycle row's ALT swatches). With the ALT knob layer on, ALT blinks in that colour.

**Tuner**: Mid green = in tune (within 4 cents). Bass yellow + Mid green = slightly flat (5 to 15 cents), Bass red = flat (tune up). Mid green + Treble yellow = slightly sharp, Treble red = sharp (tune down). Nothing lit = no stable note yet.

**While ALT is held**: white lights = the footswitch mode (Bass A/B Dual, Mid Stomp Bypass, Treble Extended Cycle, all three Looper, none Pedalboard); all three flashing green = learn mode (a controller is plugged into the pedal).

**Short whole-pedal flashes**: solid green = controller button bound; red = the pedal's MIDI memory (64 mappings) is full, nothing was bound.

No light shows: Freeze on or off, Kill Dry, Stomp Locks, or the 3-second hold choice.

## Effects: how many of each

Each of the ten effect slots can hold any effect type. Some effects keep their own memory on the pedal, so a preset can hold only so many of them (firmware v1.3.3, delays changed in v1.3.28):

| Effect | Per preset | Why |
|---|---|---|
| Delay | 2 | **v1.3.28:** each has its own 2000 ms (20 ms to 2 s; Slapback 35 to 150 ms). Before that the two shared 435 ms |
| Reverb | 2 | each has its own ~30 KB tank |
| Pitch / Octave (Drop Tune included) | 2 | each has its own 8 KB buffer |
| Mod 1 (chorus, flanger, vibrato) | 2 | two buffers |
| Rotary Speaker (Mod 2) | 2 | two buffers; the other Mod 2 effects have no limit |
| Audio Freeze | 1 | one freeze engine; a second Freeze block shares it |
| Acoustic Sim | 1 | two share their buffers and don't work properly |
| Gate, Compressor, Drive, EQ, Filter / Wah, other Mod 2 | all ten slots | only a few numbers of state each |

OpenRig says so when a preset is at a limit, and changes nothing. A third delay, reverb or pitch reaching the pedal anyway is passed through silently. Before v1.3.3: one Delay, one Reverb and one Pitch per preset.

**v1.3.55: every type keeps its own settings, in each preset.** Switch a reverb from Hall to Plate, and Plate starts from its own settings, not Hall's knobs; switch back, and Hall is exactly as you left it. That goes for every block with types: the effect types of the ten slots (a Delay slot that became a Reverb and back is its old delay again), the sub-types within one (Hall, Plate, Spring...), the amps and the cabs. A type keeps its four knobs, its Tempo Sync division and the settings besides the knobs that belong to it: the delay and reverb wet cuts, Kill Dry, the gate's sidechain, the EQ's Low / High Cut with their slopes and its bands, and a built-in cab's mic setup. A type the block has never played in that preset starts from that type's own defaults. In OpenRig, a type with changes you haven't saved shows a red * next to its name, even while another type plays. The memory is per preset and is saved with it (Save, auto-save), in its own place in flash, so presets and backups made before keep working. Settings two blocks of the same kind share (two delays share their wet cuts, two EQs their bands) stay as they are while both are in the preset. The pedal itself does the switching, so OpenRig's type menus, a computer key and a MIDI controller all give the same result, also without the computer.

**v1.3.55: a button for a type.** Right-click any type in OpenRig's type menus (or the Cab picker) and learn a MIDI button or a computer key for it: a press switches that block to that type, with its own settings, and leaves it on or off as it was. It counts as an edit (Save or auto-save keeps it). A type the preset can't hold (a third delay, reverb, pitch or Mod 1, a third rotary) is left alone. In the stored mapping, action 25 is Set Block Type: `arg0` is the type's model byte and bits 3 to 6 of `arg1` the block.

**Effects added from v1.3.19** (what the player controls; the website's Effects tabs carry the full list):
- **Audio Freeze** (v1.3.26): captures the last 150 ms at its place in the chain and holds it as a pad under the playing (Pad Level 0–150 %, Rise 5–1500 ms, Fall 20–3000 ms, Tone). **Latch:** each press freezes a new chord, the next press fades it. **Momentary:** holds while the trigger is held. Triggered from MIDI only (a mapped button; before v1.3.46 also CC 33 unmapped; no footswitch gesture). A preset change clears the pad when Trails is off.
- **Downward Expander** gate (v1.3.25): threshold −80 to −20 dB, ratio 1.5:1 to ∞, soft knee 0–20 dB, release 1–120 ms; it closes smoothly instead of switching. Every gate type can listen to the clean guitar input instead of its own input: **Key Source: Guitar In (Sidechain)** (v1.3.28).
- **v1.3.43: the gate stays closed through a preset switch.** The new preset's gate (its first one in the chain) carries on from the old preset's, so a gate that was closed on the hiss stays closed instead of reopening at the switch and being heard closing again (GitHub #24; measured: the burst after a switch went from up to -9 dBFS to under -59 dBFS). With no gate on in either preset, nothing changes.
- **NAM Align Delay** (v1.3.25): 0 to 5 ms in fine steps to line up two amps' phase, then 5.7 to 40 ms for doubling (heard only with the amp's mix below 100 %).
- **Drop Tune** (v1.3.25, steadier on chords since v1.4.15; pitch type): 0 to −12 semitones in whole steps, mono out; counts as a pitch effect. It is made for full chords: one reading tap plays at a time and its splices line up the whole chord, so held chords stay steady instead of chorusing, and a new strum is played right away. Tracking sets the longest delay it may use, 23 to 40 ms: higher is steadier, lower keeps the delay shorter between strums.
- **Delay and reverb wet cuts** (v1.3.28): Low Cut off or 20–1000 Hz, High Cut off or 800 Hz–16 kHz, gentle 6 dB/octave; inside the delay they shape every repeat. **Kill Dry (100% Wet)**: each delay outputs only its repeats (for a parallel wet rig). A mapped button switches it (before v1.3.46 also CC 36 unmapped).
- **SD-1** overdrive, **5-Band Mesa Mark GEQ** (80, 240, 750, 2200, 6600 Hz) and a 5-band parametric EQ (v1.3.28). **Per-mic mute** on a built-in cab: the other mic stays at full level.
- **v1.3.46: 4-Tap delay** with its own time, level, pan and feedback on every tap, set in OpenRig (a timeline of the four taps; Sync or Free). Saved with the preset.
- **v1.3.46: Boost / Fuzz**: an RC Booster style clean boost (gain, bass, treble) and a Fuzz Face style fuzz in germanium and silicon (fuzz, bias, volume, and Input, which cleans up like a guitar's volume knob).
- **v1.3.46: Feedbacker**: amp-style feedback that blooms out of a held note, at the fundamental, an octave, an octave and a fifth or two octaves, by itself (Auto) or while a mapped button is held (Hold), with level, onset, sensitivity and drift.
- **v1.3.71: Shimmer Plate reverb** (reverb type 7): a plate whose tail climbs, each pass round the tank adding a copy at the preset's **Interval**: +1 octave, +5th, +1 octave & +5th, or -1 octave (set in OpenRig, saved with the preset). The Shimmer knob sets how much each pass adds. Firmware older than v1.3.71 plays it as Hall. (#63)
- **v1.4.16: Twin Echo delay** (delay type 8): two echoes in a row, the second repeating the first, so a few notes bloom into a pattern as dense as a reverb. Time, Feedback, Mix and Mod Depth on the knobs; **Mod Rate** (0.1 to 10 Hz), **Saturation** and **Spacing** (where the first echo falls: 3/4, 2/3, 1/2 or 0.62 of the way to the second) in OpenRig, saved with the preset. Firmware older than v1.4.16 plays it as a Gate.
- **IR Reverb** (Extended type 8, any effect slot): convolution with an impulse response you load in OpenRig (**Load reverb WAV...**, a mono or stereo WAV at any sample rate, resampled to 48 kHz, up to 4 s on the TONEX Pedal, 2 s on the ToneX One). The impulse stays in the pedal's RAM, shared by every preset: load it again after a power cycle. **Pre-delay** (0 to 250 ms), **Tone**, **Level** and **Mix** on the knobs, saved with the preset. On the TONEX Pedal it runs in stereo at the full 48 kHz, in both audio modes; the wet signal starts at least 16 ms late (pre-delays below that read as 16 ms; the dry signal is not delayed). It is part of the installed firmware: **Try** (a RAM boot) has no room for it, so it needs **Install**. Firmware without it plays the type as a Gate.
- **v1.3.73: every Dynamic EQ block has its own settings.** Two Dynamic EQ blocks in one preset each keep their own four bands, say one tightening the low end before the amp and another taming harsh highs after the cab. A block keeps its settings when you move it in the chain, or switch it to another effect and back. Presets saved before start with every block on the preset's one setting; firmware older than v1.3.73 plays the first Dynamic EQ block's settings on all of them. In OpenRig, a graph shows what the bands do: the curve below the thresholds, the curve playing right now and, shaded, how far each band can move; drag a band's point to set its frequency and gain, scroll on it for its width. (#79, #33)
- **Acoustic Sim v2** (v1.3.19, installed from v1.3.24): Dreadnought, Jumbo, Parlor, Nylon, 12-String Dread, 12-String Jumbo; Body, Tone, Piezo (blends the octave and unison strings on the 12-strings), Level ±12 dB.

## Outputs: what the computer records and what you hear (v1.3.51)

The pedal sends its sound two ways: over **USB to the computer** (what a DAW records; on Windows the "ToneX One Line Out" device) and to the **headphones / line out** jack. From v1.3.51 each one has its own setting, in OpenRig's OUTPUT card under **Pedal outputs**:
- **Stereo wet:** your full rig (amp, cab and effects) on both sides (the default for both). *Wet* is your rig, *dry* is the clean guitar (DI).
- **L wet · R dry:** left your rig, right the clean guitar (DI). On USB it records both at once, to re-amp or use plugins later.
- **Stereo dry:** the clean guitar on both sides. On USB it feeds amp plugins in the DAW.
- **None:** silence on that output.

**Global or Per preset.** Under each output's modes, **Apply USB routing** / **Apply headphones routing** sets it to **Global** or **Per preset**. All presets on Global share one value: change it on any of them and every Global preset follows, at once, and the pedal keeps it through power-off. A preset on **Per preset** keeps its own choice, which starts from what was playing when you switched it; it's part of the preset, so save the preset to keep it. Switching a preset back to Global makes it play the shared value again. Preset changes from the footswitch, a MIDI controller or OpenRig all follow the setting, and a change fades over about 5 ms, so it doesn't click.

**Hear the computer on the headphones.** **Mix in computer playback** (on by default, under the Headphones row) adds what the computer plays (the DAW, plugins, backing tracks) to the headphones / line out. It's one setting for the whole pedal. While USB re-amp is on, the computer's sound goes into the amp instead and isn't mixed in. The rig takes one signal, so left and right are mixed half and half; a recording on the left side alone comes through at full level.

**Direct monitoring off (monitor through your plugins):** set **Headphones / line out** to **None** and leave **Mix in computer playback** on. You then hear only what the computer plays back, your plugins included, while **USB to computer** still sends the guitar (Stereo dry for amp plugins). Listening through the computer adds its round trip: about 50 ms measured on Windows, nearly all of it in the computer's USB audio driver (at most about 8 ms is in the pedal).

**Your presets sound as before.** Presets made before v1.3.51 load unchanged: stereo-wet presets start on Global (Stereo wet), and wet-left / dry-right presets keep that on both outputs as their own setting. The choices live in each preset's existing output byte, so the preset layout is unchanged. OpenRig greys the rows out with older firmware and says which version to install. For controller builders: SysEx SET_PARAM 37 (USB mode), 38 (Headphones mode), 39 / 40 (their Per preset flags) and 41 (playback mix); see `docs/sysex-protocol.md`.

## MIDI mappings on the pedal

OpenRig maps MIDI notes, CCs and program changes to pedal functions (right-click an effect, knob or preset, then press the controller button). Up to **64 mappings are stored on the pedal** and work without the computer. What a mapping can do: select a preset, next / previous preset, bypass, tuner, trails, an effect on or off, an effect parameter or knob value (continuous, e.g. a fader or expression pedal), footswitch mode, A/B split on or off and its blend, save the preset, and **v1.3.26** Freeze (follows press and release, so it holds in Momentary mode), **v1.3.29** Kill Dry on/off, and **v1.3.40** the looper (each loop's record / play / mute, stop, clear and volume, **v1.3.41** its bass / mid / treble, and all loops' play / stop and clear; a mapped loop button lights while that loop records or plays) and auto-save on/off (right-click the Auto-save button; lit while on).

**Every slider on an effect's card (v1.4.15).** Besides its four knobs, a knob, fader or expression pedal can move an effect's Output Level, the wet Low / High Cut of a delay or reverb, a delay's Ducking, and what a type adds of its own: the Tape's Hiss, a Tremolo's Shape, the Spring's Drip, Galactic's Bigness, the Shimmer Plate's Interval and so on. Right-click the slider or its name. A setting with a few choices steps through them over the travel. One controller can move several settings of the same effect at once. If the block plays another type that doesn't have the setting, the controller does nothing there. Not mappable yet: an EQ's bands and cuts, the cab's mics (a pedal knob can take those), and the 4-Tap and Dynamic EQ editors.

**On/off mappings and latching switches.** A note or CC mapped to an on/off function (an effect, bypass, tuner, trails, the A/B split, Kill Dry, auto-save) flips it each time the value is 64 or more, and ignores values below 64, which it reads as the button being let go. So set the controller's switch to **momentary** (127 on press, 0 on release), or have it send **127 on every press**. A latching switch that alternates 127 and 0 needs two presses per change, because its 0 press does nothing. (A mapping can also **follow the value** instead, v1.3.46: 64 or more on, below 64 off, for latching switches and hold-to-engage buttons; set per mapping in OpenRig.)

Mappings that only the app can do (A/B compare, the DI looper, showing panels, for example; tap tempo before v1.3.52), or that don't fit in the 64, work while the controller is connected to the computer with OpenRig running. **App v1.2.32:** OpenRig marks them "app only" and shows how many of the 64 places are used.

**v1.3.46: nothing is built in any more, and one button can do several things.** The pedal does only what is mapped: a controller that isn't set up does nothing, on any channel. OpenRig talks to the pedal in SysEx only, so every note, CC and Program Change on every channel is free to map (before, channel 1's program changes 0–15 and CC 14–36 were OpenRig's own and stayed app only). One note, CC or Program Change can run several functions, and they all run; a mapping on "any channel" and one on the exact channel both fire. When you learn or assign a button that already does something, OpenRig asks first: replace it (the default), add the new function so both run, or tap one and hold the other. A real Note Off counts as a release (hold and follow-the-value mappings), like Note On with velocity 0. ALT + controller button (binding a preset on the pedal) changes only that button's preset mapping, and leaves its other functions alone.

**v1.3.46: tap or hold on one button.** A controller button can run one function on a tap and another on a hold, timed by the pedal itself, so it works without the computer: the hold runs once the button has been down **0.6 s** (the footswitch's hold time) while it's still held, and the tap runs on the release of a shorter press. For example: hold for the tuner, tap for tap tempo (both run on the pedal itself from v1.3.52). Set it in OpenRig with **Learn MIDI for Hold…** (**Map Key for Hold…** for a computer key), or "Runs on: Tap / Hold (0.6 s)" in Assign MIDI manually; a function already on that button "on press" becomes its tap. The button has to send a release (a momentary switch: 127 then 0, or Note On then Note Off). A mapping "on press" on the same button still runs at once, next to the tap or the hold. In the stored mapping, bits 1 and 2 of `arg1` hold the timing on button functions (0 on press, 1 tap, 2 hold); bit 0 is still "follow the value".

**v1.3.52: tap tempo on the pedal.** Tap tempo works without the computer: map a controller button to **Tap** (right-click the Tap button next to the BPM in OpenRig and press the button), and the pedal counts the taps itself. It keeps the last five taps; a pause of more than 2 s starts a new count; taps closer than 0.15 s or further than 2 s apart don't count; the average gives a whole BPM between 40 and 240. Every tap flashes the pedal's lights briefly, so you know it landed. A switch that sends 127 then 0 on each press taps once per press. The BPM is one value for the whole pedal and is kept in flash about 2 s after the last tap (installed firmware only), so it's still there after a power cycle.

Which blocks follow the tempo is part of each preset: in a Delay, Mod or Mod 2 block, **Tempo Sync** picks a division (1/4, dotted 1/8, 1/8, triplet 1/8, 1/2) or Free, per block, so a preset can sync its delay and leave its chorus free. The pedal turns the BPM and the division into that block's Time (Delay) or Rate (Mod, Mod 2; the Rotary's horn speed), also on a preset change. Turning that Time or Rate by hand (a knob, a fader, OpenRig's slider) puts the block back on Free. A tap also sets each Delay on Free to one beat (a quarter note) of the tapped tempo; its Time stays free to turn afterwards, and a Mod on Free keeps its own Rate. A synced block's Time moving with the tempo doesn't count as an unsaved edit. With OpenRig connected, its Tap button and BPM field set the pedal's tempo; the app shows the BPM the pedal has. With firmware older than v1.3.52, OpenRig counts the taps and sets the times itself while it runs, says so next to Tempo Sync, and marks a Tap mapping app only. In the stored mapping, action 24 is Tap Tempo.

**v1.3.47: MMC transport buttons.** Controllers whose buttons send MIDI Machine Control (Play, Stop, Rewind, Fast Forward, Record…) can be mapped like any other button: Learn MIDI picks them up, and Assign MIDI manually has an "MMC" kind with the command list. A factory-fresh Line 6 FBV Shortboard MkII works out of the box this way: A sends CC 64, and B, C, D and Tap send Play, Stop, Rewind and Fast Forward. An MMC command is a press with no release, so it works like a Program Change: it flips on/off functions each time, and has no tap or hold. Any device id counts. It works plugged into the pedal and from the computer (a DAW's transport), and ALT + an MMC button binds it to the current preset. With firmware older than v1.3.47, OpenRig runs MMC mappings itself while it is open and marks them app only. In the stored mapping, `msg_type` 4 is MMC (1 note, 2 CC, 3 Program Change), with the command in `number`.

**Controller displays (OpenRig v1.4.66).** OpenRig can send the preset name, its number, the setlist name and the on/off state of mapped buttons to any MIDI output, for controllers with a display or lights: MIDI pill → "Send to controller displays…". Each message is written the way the controller's manual describes it, so nothing is built in for one brand. This runs in OpenRig on the computer: the pedal doesn't send names to a controller plugged into it.

**Controllers in the pedal's USB port (v1.3.46).** A controller that acts as a USB host, plugged into the pedal's USB-C port in place of the computer (for example an ESP32 touchscreen board from the TonexOneController project), speaks the pedal's public SysEx controller protocol: it picks presets and shows their names, sets the 28 parameters, switches effect blocks and sets their four settings, and can show the tuner, meters and looper. Its edits count as edits made on the pedal, so auto-save keeps them when it's on. The pedal refuses OpenRig's own commands (firmware install, backups, uploads) from anything that hasn't declared itself the editor. OpenRig writes preset names to the pedal on save and rename, which is what a controller shows. The protocol, for people building controllers: `docs/sysex-protocol.md` and `docs/sysex-catalog.json`.

Before v1.3.46 the pedal answered MIDI by itself, without a mapping: program change 0 to 15 = preset 1 to 16, and this chart on any channel. OpenRig's MIDI pill has two **Quick setup** rows that bring either back as ordinary mappings on the channel you pick ("Map presets to Program Change 0–15", "Restore the classic CC chart"), each with a "What it maps" list; a function you already mapped keeps its mapping. The pedal also used to send these CCs (and a program change on a preset switch) to the computer when something changed on it; from v1.3.46 it reports to OpenRig in SysEx only.

| CC | Function (the classic chart, built in before v1.3.46) |
|---|---|
| 14 / 15 / 16 / 17 | gain / bass / mid / treble |
| 18 | volume |
| 19 | bypass (≥ 64 on) |
| 20 | output: stereo wet (< 32), wet left / dry right (32–95); 96+ is an internal test riff into the amp (developer use) |
| 21 | preset light colour (0–7) |
| 22 | USB re-amp on/off |
| 23 | volume follows the knob on/off |
| 24 | headphone boost |
| 25 | input trim |
| 26 | footswitch mode: 0–29 A/B, 30–59 Stomp, 60–87 Cycle, 88–113 Looper, 114–127 Pedalboard (**v1.3.27**; before, 64 meant Stomp and 127 Cycle) |
| 27 / 28 | A slot / B slot (0–15) |
| 29 | trails on/off |
| 30 | tuner on/off |
| 31 | 3-second hold on/off |
| 32 | mute while tuning on/off |
| **33** | **v1.3.26** Freeze trigger (≥ 64 pressed, < 64 released) |
| **34** | **v1.3.27** 3-second hold: tuner (< 64) / bypass (≥ 64), saved |
| **35** | **v1.3.27** Pedalboard focus (block 0–13) |
| **36** | **v1.3.29** Kill Dry on/off |

**Switching presets (v1.4.15):** a switch no longer clicks or drops out. When both presets use the same capture it simply plays on, and only what differs changes around it. When they use different captures, the new one is warmed up first while the old preset keeps playing, then the two cross over in 10 ms, so its sound starts 50 to 130 ms after the switch. That works for presets that keep the same signal path (the amp, cab and split in the same places); other switches fade the old preset out over 5 to 8 ms and the new one in over 10 ms, as before. With Trails on the delay and reverb tails ring on across the switch. With Trails off they fade out with the old preset and start clean, and the sound may dip for about 10 ms. Quick program changes a few milliseconds apart land on the last one.

**Blocks and bypass (v1.4.15):** turning a block on or off, and bypass, cross over in 5 to 10 ms, with no click.

**Expression pedals and knobs (v1.4.15):** a knob that is swept, by hand, from OpenRig or with an expression pedal, glides to its new value in about 20 ms instead of jumping there, so the sweep has no clicks or zipper noise. A new Delay Time crosses over in 10 ms; the echoes already playing keep their pitch.

## Controllers plugged into the pedal (v1.3.0)

The pedal's USB port works both ways:
- **Computer plugged in:** the pedal is a USB audio + MIDI device, exactly as before (OpenRig, DAW, firmware updates).
- **Controller, hub or powered adapter plugged in:** the pedal reads the controller itself. Its messages go through the same 64 mappings (from v1.3.46 nothing else: an unmapped controller does nothing), so a controller behaves exactly as it does when plugged into the computer: faders, pads, footswitches, program changes.

The pedal decides by itself, within about 2 seconds, with no setting. A computer always gets the normal device mode.

**Power.** The pedal can't power a controller. The controller needs 5 V from elsewhere:
- a **powered USB hub**, or a **USB-C OTG adapter with a charging port** (charger plugged into it), or
- a **Y cable** that feeds 5 V from a USB charger into the controller.

Keep the pedal on its 9 V adapter. A plain OTG adapter without power doesn't work, nor does a hub without its own power. A controller with its own battery or power supply may still need the powered adapter: most controllers only connect when they see 5 V on the USB cable, and the pedal never supplies it. **Never let injected 5 V reach a computer.**

What works:
- Class-compliant USB-MIDI controllers (the kind that work on a phone or iPad without a driver), full speed. Verified: Akai APC mini, behind a powered USB-C adapter that has two hub chips and a network chip inside.
- **Up to 4 controllers at once**, through hubs **chained up to 5 deep**, as the USB standard allows (some adapters contain several hub chips).
- Other devices in the adapter (network, card reader) are ignored.

Not supported: low-speed USB devices behind a hub (almost every MIDI controller is full speed). SysEx from a controller is ignored on purpose: a controller can never save, update or reboot the pedal.

**Learn a preset button on the pedal.** Pick a preset on the pedal, then hold ALT: Bass, Mid and Treble flash green. Press a button on the controller. All lights flash solid green once: from now on that button selects this preset. A button that was already mapped moves to the current preset. The binding is saved on the pedal (installed firmware only) and shows in OpenRig as "learned on the pedal". Anything other than presets is mapped in OpenRig as usual.

**Controller lights (LED feedback).** On controllers with lit pads (the APC mini, for example), each mapping can light its pad: one colour while the function is on (that preset is active, the effect is on, the tuner is on, frozen, Kill Dry on, that footswitch mode; for bypass: the pedal is playing, like a stompbox LED), another while it's off. The pedal sends the mapping's note or CC back with the colour as the value. A pad bound on the pedal lights up automatically; for app-made mappings the colours are chosen in OpenRig (app support for this comes with the release that bundles firmware v1.3.0).

## Firmware notes for support

### SDP mode (recovery when flash is bad or Step 3 was interrupted)

OpenRig's Step 1 and Restore need the pedal in **NXP Serial Download Mode** (USB **VID 1FC9 / PID 0135**). That entry is **forced in hardware**, not by our firmware image:

1. Unplug USB-C.
2. Hold the stomp footswitch.
3. Plug USB-C back in (keep holding).
4. Release the footswitch once the ALT light turns blue.

The stomp switch's **GPIO_AD_B0_04** line is also the MIMXRT1061 **BOOT_MODE0** pin (`GPIO_AD_B0_05` is BOOT_MODE1 and sits low at power-on). Holding stomp at plug-in sets `BOOT_MODE[1:0] = 0b01` at reset, so the **mask ROM** starts Serial Download Mode **even if QSPI flash is empty, half-written, or corrupt**. Re-running Step 3 or Restore after a cancelled install uses the same path — already-written sectors are not rolled back, but the pedal remains recoverable through SDP + Step 1.

- A firmware test loaded into RAM (OpenRig's Step 1, or developer tests) **v1.3.35:** reads the saved bank from flash, read-only: the 16 presets, footswitch mode, cycle list, MIDI mappings, Stomp Locks, the 3-second hold choice, input trim and headphone boost. It never writes flash (auto-save stays off). Before v1.3.35 it started with built-in defaults. **v1.3.41:** OpenRig's Firmware window, Step 1, shows "Back to the installed OpenRig" (or "... stock ToneX firmware") while a firmware runs from RAM, which restarts the pedal into what is installed; with older RAM firmware, unplug and replug. The next normal power-up also brings the installed firmware back.
- **v1.3.41: going back without unplugging.** While OpenRig runs from RAM, the Firmware window's Step 1 has **Back to the installed OpenRig** (or **Back to the stock ToneX firmware**): the pedal leaves RAM and restarts with the firmware in its memory, exactly as a replug would. It writes nothing. Older RAM firmware: unplug and plug back in (the window says so).
- **v1.3.74: flash writes only on a ToneX One.** At start-up the firmware checks that its own audio chip answers (the AK4619 the ToneX One has). If it doesn't, for example because the ToneX One firmware was RAM-booted onto a full-size TONEX Pedal, nothing it does can write that pedal's flash: saves, auto-save, installs (Step 3) and imports all fail instead, and a power cycle brings back what was installed. The check uses the same pins and address the firmware always set its audio chip up on, so it drives nothing new.
- **Firmware v1.2.15:** MIDI mappings (and, v1.3.0, their LED colours) are saved on their own, without saving presets. Before that, a newly learned mapping was kept only until power-off unless a preset was saved.

### Step 2: the stock backup (v1.3.70, #31)

Step 2 reads the pedal's whole flash (16 MB) and saves it on the computer, so Restore can put the
stock ToneX firmware back. It only reads; nothing on the pedal changes.

- **How it checks:** the pedal reads the chip once and keeps a CRC-32 of every 4 KB sector (the
  check pass). It then sends each sector from two more reads that must agree with each other and
  with the check pass. OpenRig checks each 512-byte piece's CRC on arrival and, at the end, every
  sector of the saved image against the check pass. A piece lost or damaged on the USB cable is
  simply asked for again.
- **Weak bits:** some pedals have a few flash cells that read differently from one read to the
  next, always in the same spot. Where the reads disagree, the pedal reads that 512-byte piece 17
  times and each bit takes the majority, and reports every bit that wavered. Such a backup is saved
  but **waits for your OK**: Step 2 lists the bits (address, what was saved, how many of 17 reads
  gave 1) with **Keep backup** and **Discard**. Restore and Install ignore it until you keep it.
  Before v1.3.70 these pedals failed Step 2 every time ("hash the chip twice, must match").
- **Speed** (measured on a 16 MB pedal): about **1 min 20 s**, was about 5 min (check pass ~18 s,
  download ~63 s at ~260 KB/s). Erased parts of the chip travel as one byte per piece.
- **Older firmware** (before v1.3.70) answers that it doesn't know the command, and OpenRig uses the
  old way: hash the chip twice, download, compare SHA-256 (about 5 min).

### SDRAM code (v1.3.24+)

From v1.3.24 the installed image keeps part of its code (looper, freeze, the 2-second delays, Acoustic Sim, NAM align) in a second flash region that is copied into SDRAM at start-up. If that region is missing or SDRAM fails, the pedal still passes audio, but saved presets don't load, presets can't be switched, there are no factory captures, and OpenRig's edits are ignored (except the SDP-reboot recovery command). Fix: reinstall with OpenRig (Step 1, then Step 3), which writes both regions. Looper mode still appears in this state but does nothing.
