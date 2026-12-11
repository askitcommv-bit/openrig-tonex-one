# Handoff: experimental SDRAM → Acoustic Sim → looper

**Start a new Agent chat**, attach this file (`@exp-sdram-acoustic-handoff.md` or open it), and say: *Continue from this handoff on `exp/sdram-acoustic-looper`. Local only — do not push.*

Parent chat also did GitHub triage; that is **not** this line. Triage goal stays separate.

## Branches (local only — do not push)

| Repo | Branch | Notes |
|------|--------|--------|
| `tonex-one/nam-a2` | `exp/sdram-acoustic-looper` | Off `master` @ `6a6b528`. **Active experimental firmware work.** |
| `tonex-one/software` | was also `exp/sdram-acoustic-looper`; later switched to **`main`** for unrelated v1.4.28 SHA-wait bump | Exp `BRANCH.md` may still be untracked on software. For Acoustic/looper UI later, use a fresh exp branch from clean `main` or recreate `exp/sdram-acoustic-looper`. |

See also `BRANCH.md` at nam-a2 (and software) root.

## Agreed order (user 2026-12-05, reconfirmed)

1. **SDRAM groundwork** (SEMC, self-test, allocator; then cold-code / footswitch-LED split)
2. **Acoustic Sim** (experimental; needs OCRAM freed + SDRAM)
3. **On-pedal looper** (design in `docs/looper-design.md`)

Merge to `master`/`main` only when stable. No public release from this line until deliberate.

## Done so far (this session)

### SDRAM bring-up — **works on hardware**
- Added `fw/sdram.c` / `fw/sdram.h`: SEMC clock (PLL2 PFD2 ~164 MHz), EMC pins from stock DCD, SEMC regs, IP init (precharge / refresh / modeset), **BR0 forced to 16 MB** (`0x80000019`), boot self-test, bump allocator.
- Wired `sdram_init()` in `fw_main` after clocks/IO (non-fatal if fail).
- Build: `fw/build_and_boot.py` includes `sdram.c`.
- **RAM-only boots** (zero flash writes). Pedal verified:
  - SysEx `0x09` → reply `0x59`: `ok=1`, 16 MB free, march errs `0` (64 KB base, 1 MB mid, 256 KB top).
- Experimental status SysEx still in `main.c` (`0x09` / `0x59`) — keep for bring-up or strip before merge.

### Cold code — real functions running on the pedal (2026-12-06)
- Do **not** run the stock DCD on RAM boot. It rewrites the USB PLL and the AHB divider, and that is what made Windows audio distorted. Firmware starts SEMC itself (PFD2 and the SEMC bits of `CBCDR` only).
- The host parks the cold blob at `0x20260000` and, **after** the image upload, writes `COLD_MAGIC` at `0x2027C020` (not `0x2027FF00`; that word is the ROM stack during SDP). `sdram_init()` copies it to `0x80000000` and opens one 64 KB MPU window, normal, non-cacheable, executable.
- Moved out of OCRAM: `handle_sysex`, QSPI backup (`qspi_ro.c`), NAM load (`nam_loader.c`, `namb_reader.c`), and the preset load/save/select functions in `dsp.c`. Calls back to OCRAM are linker veneers or `long_call`. Audio ISR, `process_48_frames`, and the NAM engine stayed in OCRAM/ITCM.
- Verified RAM-only: ping patch 18, flash byte 0. SysEx `0x09` ok, 16 MB − 64 KB free, march errors 0. SysEx `0x0A` result 1, PC inside the cold window.
- `.text.boot` is about 65 KB. After the Acoustic Sim the OCRAM image is about 115 KB, with about 22 KB free in the slot. About 40 KB is free in the 64 KB cold window.

### Acoustic Sim and looper — exp RAM image v1.3.20
- Acoustic Sim: `docs/acoustic-sim-design.md`. Category `FXCAT_ACOUSTIC = 11` on any assignable slot. The beta app's Type menu shows it when the pedal reports 1.3.19 or newer.
- Looper: `fw/looper.c`, three loops in the SDRAM pool, mixed after the rig. Footswitch mode 3. The beta card is `openrig-core` `views/looper_panel.rs`. Loops are not kept at power-off.
- Ping patch byte is 20. Power cycle restores the installed firmware. Do not install this image to QSPI.

### Not done yet
- USB device enumeration (`usb_dev.c` / `usb_host.c`) is still in OCRAM. `usb_host_poll` runs on the audio loop, so it was not moved.
- Footswitch/LED module — **after** a real `pedal_ui` API; do not file-split `main.c` without one. Looper mode calls `fw/looper.c` and leaves modes 0–2 in `main.c`.
- Local git commits on the exp branch (changes still uncommitted)
- Push / merge for this line

## Architecture note (2026-12-06)

Cold code is in SDRAM. The Acoustic Sim and the three-loop looper are in the exp RAM image (patch 20) and in OpenRig v1.4.29-beta. Do not file-split `main.c` until there is a real `pedal_ui` API.

## Key files

- `fw/sdram.c`, `fw/sdram.h`, `fw/cold.h`, `fw/cold_stub.c`
- `fw/main.c` — `sdram_init()`, SysEx `0x09` (status) and `0x0A` (call the stub)
- `fw/build_and_boot.py` — RAM boot, no stock DCD, cold blob parked in OCRAM, flag written last, no QSPI writes
- `fw/link_fw.ld` — 64 KB SDRAM window, `.coldtext` not caught by `.text*`
- `docs/looper-design.md` — order + looper UX; notes exp branch
- `BRANCH.md` — local-only policy
- `fw/probe_ef7018_band.py` — unrelated #3 band probe (triage); can ignore for Acoustic
- Claude memory: `~/.claude/projects/C--AIdev-OpenRig/memory/tonex-one-sdram.md`
- Probe results: `probe/sdram_probe_results.json`, `probe/run_sdram_probe.py`

## Safety rules for pedal experiments

- Prefer **RAM boot** via SDP (`build_and_boot.py`) — never install experimental FW to QSPI until stable.
- Power-cycle restores installed flash firmware.
- Do not push `exp/sdram-acoustic-looper` to GitHub.

## Software note (do not confuse)

On **`software` `main`**, uncommitted **v1.4.28** (Step 2 SHA wait 300 s) was packaged locally for GitHub #3 — **not** part of this experimental line. Keep that separate from Acoustic/SDRAM work.

## Suggested next message in the new chat

> Continue experimental OpenRig work from `@tonex-one/nam-a2/docs/exp-sdram-acoustic-handoff.md`. Stay on `exp/sdram-acoustic-looper`, local only. Cold code is in SDRAM and the OCRAM slot has about 25 KB free. Next: Acoustic Sim, then the looper. RAM boot only. Do not run the stock DCD.
