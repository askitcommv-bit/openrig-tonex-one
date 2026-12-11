# Cold code in SDRAM (groundwork, exp branch)

Status: **real cold code running on the pedal (2026-12-06), `exp/sdram-acoustic-looper`.** SysEx, QSPI backup, NAM load, and preset save/select execute from SDRAM. `.text.boot` is about 65 KB. After the Acoustic Sim, the OCRAM boot image is about 115 KB, with roughly 22 KB free in the 134 KB slot. The 64 KB cold window still holds about 25 KB. Audio ISR, DSP block, and the NAM engine stayed in OCRAM/ITCM. The Acoustic Sim is a chain category (`docs/acoustic-sim-design.md`), not in the app yet. The looper is not built yet.

## Why not “just split footswitch.c” first

`main.c`’s 100 Hz pedal UI (ALT, stomp modes, LED cues, tuner display, extended-cycle LEDs) calls into persist, autosave, MIDI map learn, slot select, and SysEx. A file split without a real `pedal_ui` module would be a pile of `extern`s and would **not** free OCRAM (new `.c` files still land in `.text.boot`).

Do the split when we introduce Looper mode, as a proper UI state machine. Free space first with cold code.

## Current OCRAM budget (exp build, ~2026-12-06)

| Region | Size | Used (approx) |
|--------|------|----------------|
| OCRAM load (`0x20220000`, 0x21800) | 134 KB | `.text.boot` ~88 KB + `.itcm` LMA ~47 KB ≈ **full** (~1–2 KB free) |
| Flash install slot `0x3000..0x25000` | 136 KB | Matches that image |

Acoustic Sim / looper code cannot fit without moving cold bytes out.

## Plan

### 1. Grow the install image (nam-a2 + software, same version)

- Raise the firmware flash slot (today 136 KB) enough for a `.cold` LMA blob (start with **+64 KB**, revisit after measuring).
- Touch: `boot_stub.c`, `link_fw.ld`, `build_and_boot.py` / IVT size, app `flash_ops.rs` `build_openrig_qspi_image`, any size checks in Firmware UI.
- RAM-boot path: do **not** run the stock DCD. That image writes `PLL_USB1`, `PFD_480` and `CBCDR` (`AHB_PODF=3`, `IPG_PODF=1`). A normal RAM boot does not, and that mismatch is what made Windows USB audio sound distorted on the 2026-12-06 test. The host parks the cold blob at `0x20260000` (capture pool, copied out before `dsp_init`) and sets the flag at `0x2027FF00`. `sdram_init()` starts SEMC itself (PFD2 and the SEMC bits of `CBCDR` only), copies the blob to `0x80000000`, then arms the MPU.
- Still later: (B) a flash image that carries the cold blob for an installed boot. Not part of this RAM experiment.

### 2. Linker (in place)

```
SDRAM (rwx): ORIGIN = 0x80000000, LENGTH = 0x10000  /* 64 KB cold window; bump allocator starts after it */
```

- Input sections are `.coldtext` / `.coldrodata` (`COLD_TEXT` / `COLD_RODATA` in `fw/cold.h`). Names must not match `.text*` / `.rodata*`, or the OCRAM catch-all takes them.
- Output `.text.cold` is VMA `0x80000000` with an OCRAM LMA so the blob can be extracted. `build_and_boot.py` deletes it from the OCRAM image.
- First word is `COLD_MAGIC`. SysEx `0x0A` calls `cold_ping_token` only when that magic is present and the symbol sits in the window.
- If `!sdram_ok()`, cold symbols stay unusable.

### 3. What goes in `.coldtext` (candidates)

Mark with `COLD_TEXT` / `COLD_RODATA`:

- USB descriptor tables and enumeration helpers (not the ISO audio IRQ path)
- SysEx handlers that are not in the audio block (`handle_sysex` and flash backup path)
- Persist / QSPI backup / MIDI-map edit
- LED patterns that are not per-sample (backup rainbow, chase) — optional

Keep in OCRAM/ITCM: `dsp_*`, codec ISR path, `usb_role_poll` hot parts, NAM engine (already ITCM).

### 4. Measure before/after

- `arm-none-eabi-size -A` OCRAM `.text.boot`
- Boot time to first audio
- SysEx ping latency
- DSP CPU % unchanged

### 5. Then footswitch module

With OCRAM headroom, extract `fw/leds.c` + `fw/footswitch.c` (or one `pedal_ui.c`) behind:

`void pedal_ui_tick(const board_controls_t *cur, uint32_t tick);`

Behaviour vs `docs/pedal-guide.md`. Add Looper mode only after that.

## Out of scope here

- Shipping a public version from this branch
- Acoustic Sim DSP algorithm (needs a short design note once space exists)
- Mixing with software `main` v1.4.28 triage package
