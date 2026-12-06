# OpenRig for ToneX One: how the pedal works

Reference for the user guide (askit website) and support answers. Written from the firmware source (`fw/main.c`, `fw/usb_role.c`, `fw/usb_host.c`), so it describes what the pedal really does. Keep it in step with the firmware: when a behaviour changes, change this file in the same commit.

Versions: this describes firmware **v1.3.18** (reverb enable clear; draft pending ship). OpenRig **v1.4.27** still installs **v1.3.17**. A version in the text ("v1.3.6") marks the firmware that added a feature; an older firmware doesn't have it.

## Footswitch (stomp)

The footswitch has three modes. **To change the mode on the pedal, hold ALT and tap the stomp switch**: each tap steps A/B Dual → Stomp Bypass → Extended Cycle (that tap does nothing else). While ALT is held, a white light shows the mode: **Bass** = A/B Dual, **Mid** = Stomp Bypass, **Treble** = Extended Cycle. The mode is saved when you let go of ALT. Which presets Cycle steps through (and its light display) is set in OpenRig.

| Mode | Tap | Hold 0.6 s | Hold 3 s |
|---|---|---|---|
| **A/B** (default) | switch between preset A and preset B (if bypassed: un-bypass) | bypass on/off | tuner on/off* |
| **Stomp** | bypass on/off | next preset | tuner on/off* |
| **Cycle** (2 to 16 presets, any order) | next preset in the list (if bypassed: un-bypass) | bypass on/off | tuner on/off* |

\* Only when "hold for tuner" is turned on in OpenRig.

**Nothing happens while you hold the footswitch: the action runs when you let go**, picked by how long you held it (firmware v1.3.2). While you hold, Bass / Mid / Treble show what letting go will do:
- a light running **Bass → Mid → Treble** = next preset (Stomp mode, 0.6 s); running **Treble → Mid → Bass** = previous preset (Stomp mode with ALT blinking: tap ALT first, tap it again afterwards to get the main knobs back);
- all three **blinking** = bypass on/off (A/B and Cycle, 0.6 s);
- all three **steady cyan** = tuner (3 s).

In the tuner, letting go of the footswitch (after a tap or a hold) closes it.

## ALT button

| Action | What it does |
|---|---|
| Tap | switches the knobs between the main layer (Volume, Bass, Mid, Treble) and the ALT layer (Gain, Gate, Delay, Reverb). While the ALT layer is on, the ALT light blinks. |
| Hold | shows the footswitch mode in white (Bass = A/B Dual, Mid = Stomp Bypass, Treble = Extended Cycle). With a controller plugged into the pedal, Bass / Mid / Treble flash green instead (learn mode). |
| Hold + tap the stomp switch | next footswitch mode (A/B Dual → Stomp Bypass → Extended Cycle); the white light moves with it. Saved when ALT is released. |
| **v1.3.0**, with a controller plugged into the pedal: hold + press a controller button | binds that button to the current preset (see "Learn a preset button on the pedal"). |
| **v1.3.6** Tap 5 times quickly (each tap within 0.6 s of the last) | auto-save on / off (see "Auto-save"). The knob layer ends where it was before the first tap. |

(Before firmware v1.3.1, holding ALT for 1.2 s toggled A/B ⇄ Stomp and couldn't get back to Extended Cycle.)

Knobs on each layer (OpenRig's defaults):

| Knob | Main layer | ALT layer |
|---|---|---|
| Volume | volume | amp gain |
| Bass | bass | noise gate threshold |
| Mid | mid | **delay** mix (the pedal is printed COMP: that is the stock IK firmware's function; OpenRig puts the delay here) |
| Treble | treble | reverb mix |

On the ALT layer, turning the gate, delay or reverb knob all the way down switches that effect off; turning it up switches it on.

All four knobs (Main, Bass, Mid and Treble; Main knob added in **v1.3.10**) can be reassigned per preset — or globally — in OpenRig, on either layer. A knob only takes over once you actually turn it, so loading a preset or a MIDI change isn't overwritten by where the knob happens to sit.

**Multi-band EQs (v1.3.7).** With the EQ block set to 3-Band Parametric, 10-Band Graphic or 10-Band Parametric, Bass / Mid / Treble work on its bands:
- **3-Band Parametric:** each knob sets its band's gain (Bass the lowest band, Mid the middle, Treble the highest): fully left −12 dB, noon 0 dB, fully right +12 dB.
- **10-Band Graphic and Parametric:** Bass moves the 3 lowest bands, Mid the 4 middle ones and Treble the 3 highest (by frequency). They move together from where they were, so the curve keeps its shape.

## Auto-save (v1.3.6)

With auto-save on, edits made on the pedal are saved to the preset by themselves: its knobs (both layers, knobs assigned per preset included), and effect settings, effect on/off and the split changed from a MIDI controller plugged into the pedal. Stepping on bypass and the tuner aren't edits.

- **When:** once the knobs have settled (3 s) and the guitar has been quiet for about 1.5 s. Writing the pedal's memory stops the sound for about 0.1 s, so it never saves mid-note: the output fades out over 8 ms, the preset is saved, and it fades back in.
- **Switching presets before then keeps the edit:** the pedal holds it for that preset and saves it at the next quiet moment.
- **On / off on the pedal: tap ALT 5 times quickly.** A green light runs Treble → Mid → Bass five times for on (counterclockwise, unlocking), a red one Bass → Mid → Treble for off (clockwise, locking). Also the **Auto-save** switch in OpenRig's toolbar. Off by default; the setting survives power-off.
- **While OpenRig is connected, OpenRig does the saving** (Save and Reset work as usual) and the pedal doesn't auto-save. When OpenRig next connects, it reads back every preset the pedal saved on its own, even after power-off, and says which. A controller's **Save preset** button pressed on the pedal is taken in the same way.
- A firmware test loaded into RAM (OpenRig's Step 1) never writes the pedal's memory, so auto-save is off there.

## Lights

**ALT light**

| ALT light | Meaning |
|---|---|
| preset colour | the active preset (each preset has its own colour, set in OpenRig) |
| off | bypassed |
| blinking | knobs are on the ALT layer. **v1.3.7:** also in Extended Cycle mode with the position lights on: in the step's colour when ALT marks the step, white otherwise |
| slow pulsing cyan | tuner is on |
| **v1.3.0** three blue blinks | a controller plugged into the pedal is ready |

**Bass / Mid / Treble lights**

| Lights | Meaning |
|---|---|
| green / yellow / red | output level meter (above about 3 %, 25 %, 85 %) |
| cyan flash | the knob under it was turned (or a MIDI message changed that knob) |
| **v1.3.0** flashing green (while ALT is held) | learn mode: press a controller button to bind it to this preset |
| running Bass → Mid → Treble / all blinking / steady cyan (while the footswitch is held) | letting go now = next preset / bypass / tuner (v1.3.2) |
| green running Treble → Mid → Bass, or red running Bass → Mid → Treble, five times (after 5 quick ALT taps) | auto-save turned on / off (v1.3.6) |

**Cycle mode position display** (optional, set in OpenRig): instead of the level meter, the four lights show where you are in the cycle list:
- 4 per bank: one light per position (Bass, Mid, Treble, ALT), next bank in the next colour;
- 5 per bank: the same, with all four lit for the 5th;
- binary: positions 1 to 15 as a 4-bit pattern, 16 = all four in the second colour.

**Tuner**: Mid green = in tune (within 4 cents). Bass yellow + Mid green = slightly flat (5 to 15 cents), Bass red = flat (tune up). Mid green + Treble yellow = slightly sharp, Treble red = sharp (tune down). Nothing lit = no stable note yet.

**While ALT is held**: one white light = the footswitch mode (Bass A/B Dual, Mid Stomp Bypass, Treble Extended Cycle); all three flashing green = learn mode (a controller is plugged into the pedal).

**Short whole-pedal flashes**: solid green = controller button bound; red = the pedal's MIDI memory (64 mappings) is full, nothing was bound.

## Effects: how many of each

Each of the ten effect slots can hold any effect type. Some effects keep their own memory on the pedal, so a preset can hold only so many of them (firmware v1.3.3):

| Effect | Per preset | Why |
|---|---|---|
| Delay | 2 | the two share the pedal's 435 ms of delay memory, split any way (e.g. 100 + 330 ms); a delay playing alone gets all 435 ms (firmware v1.3.5). OpenRig's Time knob stops at what the other delay leaves, marked on the slider |
| Reverb | 2 | each has its own ~30 KB tank |
| Pitch / Octave | 2 | each has its own 8 KB buffer |
| Mod 1 (chorus, flanger, vibrato) | 2 | two buffers |
| Rotary Speaker (Mod 2) | 2 | two buffers; the other Mod 2 effects have no limit |
| Gate, Compressor, Drive, EQ, Filter / Wah, other Mod 2 | all ten slots | only a few numbers of state each |

OpenRig says so when a preset is at a limit, and changes nothing. Before v1.3.3: one Delay, one Reverb and one Pitch per preset.

## MIDI mappings on the pedal

OpenRig maps MIDI notes, CCs and program changes to pedal functions (right-click an effect, knob or preset, then press the controller button). Up to **64 mappings are stored on the pedal** and work without the computer. What a mapping can do: select a preset, next / previous preset, bypass, tuner, trails, an effect on or off, an effect parameter or knob value (continuous, e.g. a fader or expression pedal), footswitch mode, A/B split on or off and its blend, save the preset.

Mappings that only the app can do (tap tempo, for example), or that don't fit in the 64, work while the controller is connected to the computer with OpenRig running. **App v1.2.32:** OpenRig marks them "app only" and shows how many of the 64 places are used.

Without a mapping, the pedal still answers MIDI directly: program change 0 to 15 = preset 1 to 16, and its built-in CCs (14 to 32: gain, bass, mid, treble, volume, bypass, and so on).

## Controllers plugged into the pedal (v1.3.0)

The pedal's USB port works both ways:
- **Computer plugged in:** the pedal is a USB audio + MIDI device, exactly as before (OpenRig, DAW, firmware updates).
- **Controller, hub or powered adapter plugged in:** the pedal reads the controller itself. Its messages go through the same 64 mappings and built-in CCs, so a controller behaves exactly as it does when plugged into the computer: faders, pads, footswitches, program changes.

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

**Controller lights (LED feedback).** On controllers with lit pads (the APC mini, for example), each mapping can light its pad: one colour while the function is on (that preset is active, the effect is on, the tuner is on; for bypass: the pedal is playing, like a stompbox LED), another while it's off. The pedal sends the mapping's note or CC back with the colour as the value. A pad bound on the pedal lights up automatically; for app-made mappings the colours are chosen in OpenRig (app support for this comes with the release that bundles firmware v1.3.0).

## Firmware notes for support

### SDP mode (recovery when flash is bad or Step 3 was interrupted)

OpenRig's Step 1 and Restore need the pedal in **NXP Serial Download Mode** (USB **VID 1FC9 / PID 0135**). That entry is **forced in hardware**, not by our firmware image:

1. Unplug USB-C.
2. Hold the stomp footswitch.
3. Plug USB-C back in (keep holding).
4. Release the footswitch once the ALT light turns blue.

The stomp switch's **GPIO_AD_B0_04** line is also the MIMXRT1061 **BOOT_MODE0** pin (`GPIO_AD_B0_05` is BOOT_MODE1 and sits low at power-on). Holding stomp at plug-in sets `BOOT_MODE[1:0] = 0b01` at reset, so the **mask ROM** starts Serial Download Mode **even if QSPI flash is empty, half-written, or corrupt**. Re-running Step 3 or Restore after a cancelled install uses the same path — already-written sectors are not rolled back, but the pedal remains recoverable through SDP + Step 1.

- A firmware test loaded into RAM (OpenRig's Step 1, or developer tests) doesn't load the saved presets, footswitch mode or cycle list from flash: it starts with built-in defaults. The next normal power-up brings everything back.
- **Firmware v1.2.15:** MIDI mappings (and, v1.3.0, their LED colours) are saved on their own, without saving presets. Before that, a newly learned mapping was kept only until power-off unless a preset was saved.
