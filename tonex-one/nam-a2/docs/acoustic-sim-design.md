# Acoustic Sim (experimental)

Status: **in the exp RAM image v1.3.23 and OpenRig v1.4.35-beta.** RAM boot only. Not merged to master.

Turns an electric-guitar signal into an acoustic guitar body (6-string and 12-string). It is a new effect **category** (`FXCAT_ACOUSTIC = 11`), not a new chain slot, so the 14-block preset layout stays unchanged. Any of the 10 assignable slots can run it.

## Signal stages (v1.3.23)

1. **De-Pickup + 8-Band Modal Body EQ:** Cuts magnetic low-mid boxiness (~410–680 Hz) and magnetic coil resonance (~2.15–2.45 kHz), restores rolled-off top-end string air (5.4–9.8 kHz), and shapes Helmholtz cavity (A0), top plate (T1), and bridge/bracing peaks.
2. **Pick-Attack Transient Shaper:** Fast vs. slow envelope follower boosts a >2.2 kHz tap on each pluck so electric sustain gets crisp wooden/bronze string attack (gentler on Nylon).
3. **3-Tap Wood Micro-Chamber:** Prime-spaced damped delays (~1.65 / 2.85 / 4.65 ms in `.noinit_itcm`, stereo complementary signs) give a hollow wooden soundbox feel without sounding like reverb.
4. **Band-Split 12-String Course Generator (Voices 4 & 5):** Low courses (<~620 Hz, E2–G3) feed a dual-tap Hann +1 octave companion-string shifter (high-passed & brightened like thin bronze octave strings); upper courses feed a stereo micro-detuned unison chorus (~7.2 / 11.8 ms).

## Voices (`sub_model` 0..5)

| Voice | Body |
| --- | --- |
| 0 | Dreadnought |
| 1 | Jumbo |
| 2 | Parlor |
| 3 | Nylon |
| 4 | 12-String Dread |
| 5 | 12-String Jumbo |

## Knobs (`p[0..3]`, 0..127)

| Knob | Job | Centre |
| --- | --- | --- |
| Body | Dry electric ↔ full acoustic body + wood chamber (steep curve; default 110 ≈ 95% acoustic). | — |
| Tone | Darker (more low body) ↔ brighter (more bronze string). | 64 |
| Piezo / 12-String | On 6-string voices (0–3): piezo sparkle & pick snap. On 12-string voices (4–5): blends octave companion courses + stereo unison shimmer. | — |
| Level | Output trim, −12..+12 dB. | 64 |
