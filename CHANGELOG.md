# Changelog

All notable changes to **OpenRig for ToneX One** (and its bundled ARM NAM A2-Lite firmware) are documented in this file.

## [v1.6.5-rc.2] - 2027-01-02

Test build with bundled firmware **v1.4.46** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Fixed
- **Same-Slot MIDI Program Change Parity (`#206`, FW `v1.4.46`):**
  - Sending a MIDI Program Change (or CC/Note slot select, including Bank Select `CC 32` + PC for slots 129-150) for the **already-active preset** on the pedal now preserves live MIDI CC states (such as an un-bypassed Delay or parameter tweak) instead of reloading the saved preset and wiping live changes, matching the OpenRig app's behavior whether running standalone or connected.
  - Also routes banked `CC 32` + PC switches through `select_slot_and_notify` so the editor receives slot-change reports consistently for slots 129-150.
  - Explicit reload paths are unchanged: TONEX Pedal's `Active preset's switch -> Reload` (`reload_slot_and_notify`) and the app's Reset / Reload actions (`SysEx 0x27`) still reload the saved preset as expected.

## [v1.6.5-rc.1] - 2027-01-02

Test build with bundled firmware **v1.4.45** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta). Every addition is strictly opt-in or additive so existing presets and daily setups behave identically out of the box.

### Added & Improved
- **TONEX Pedal 3rd USB Capture Channel for Dry Guitar DI (`PR #198` by `@kevinlong206`, FW `v1.4.45`):**
  - Upgrades full-size TONEX Pedal High-Speed USB (UAC2, `-U3`) to 3 capture channels: USB inputs 1-2 carry stereo wet audio while USB input 3 carries a dedicated pre-trim dry guitar DI (kept active even when USB 1-2 routing is set to `None`; silenced on tuner mute and flash hold).
  - Adds hardware-agnostic `CaptureStream::select_right_channel` to `openrig-audio` (Windows WASAPI + macOS CoreAudio) so the built-in DI Looper automatically records dry guitar from input 3 on TONEX Pedal without switching stereo outputs (with 65 ms settle hardening and clean save/slot-switch teardown for 2-channel `SplitRight` capture).
- **Harmonizer Optional 2nd Voice (`PR #168` by `@highway11`, FW `v1.4.45`):**
  - Adds `Voice 2` (`Off`, `-6th` to `+6th`), `Balance` (center-equal crossfade between Voice 1 and Voice 2), and `Spread` (mono-to-full-stereo L/R placement) on the Intelligent Diatonic Harmonizer, sharing the single 12 kHz pitch tracker so both voices shift dry guitar independently. Existing 1-voice presets (`Voice 2 = Off`) stay bit-identical at zero extra CPU.
- **LFO Auto-Filter Tempo Sync & Hardware 24-PPQN External MIDI Clock (`#193`, FW `v1.4.45`):**
  - Adds BPM / Tap Tempo / Beat One synchronization (`Free`, `1/4`, `1/8d`, `1/8`, `1/8t`, `1/2`, `1/16`) to LFO Auto-Filter (retaining `Free` by default and falling back cleanly from the app on older firmware).
  - Adds a hardware 24-PPQN external MIDI Clock follower (`0xF8` Clock, `0xFA` Start Beat One reset, `0xFB` Continue, `0xFC` Stop) across USB Device MIDI (CIN `0x0F`/`0x05`), USB Host MIDI, DIN MIDI, and BLE-MIDI with directional 0.3 BPM hysteresis and rate-limited editor updates so external loopers/clock masters (e.g. Boss RC-600, Helix) stay rock-solid without delay wobble.
- **Optional Separate Global Left & Right Analog Output Levels (`#197`, FW `v1.4.45`):**
  - Adds an opt-in **Separate L / R global levels** checkbox in the **Output** card (Linked / OFF by default with zero CPU overhead) giving independent global `Output Left` and `Output Right` trims (`Mute`, `-36.0` to `+6.0 dB`, unity `0.0 dB` at CC 96 with clickless 5 ms ramp and C1 soft-clip boost guard), auto-paused while Balanced Mono is active, persisted globally with zero flash migration, and assignable to MIDI CC, physical pedal knobs, and TONEX Pedal `EXT CONTROL` (`OUTL` / `OUTR`).
- **TONEX Pedal `Preset / Stomp Mode` Footswitch Action & Atomic Bulk Ext FS Apply (`#200`, FW `v1.4.45`):**
  - Adds `Preset / Stomp Mode` (`PEDAL_FS_TOGGLE_STOMP_MODE = 16`) for TONEX Pedal `EXT CONTROL` external footswitches and Stomp Mode `FS A/B/C`, toggling cleanly between Preset Mode and Stomp Mode (skipping Looper Mode, or exiting Looper straight to Preset Mode).
  - Adds an **Apply Ext FS to all presets** button backed by an atomic 12-byte `0x6B 0x0D 0x02` firmware command that updates only `EXT CONTROL` switches across occupied presets while preserving every preset's custom `FS A/B/C` stomp assignments.
- **TONEX Pedal OLED Real Effect Parameter Names (`#192`, FW `v1.4.45`):**
  - Replaces generic `DRVP1` / `DLYP2` labels on the full-size TONEX Pedal 8-character display with real 4-character parameter names (`DRIV  42`, `FDBK  54`, `MIX  100`, `TIME  48`, etc.) auto-generated from the `openrig-fx` catalog in `COLD_RODATA` (0 B OCRAM).
- **+24 KB RAM-Boot Cold Staging Unlock & TONEX ONE+ Opt-In Source-Only RAM-Only BLE-MIDI Central (`PR #179` by `@AgenticElemental`, FW `v1.4.45`):**
  - Moves `COLD_STAGING_ADDR` down 24 KB (`0x20248000` -> `0x20242000`, reclaiming boot-only `.usbdma` prior to codec/USB init), expanding RAM-boot Cold capacity from `213,024 B` to `237,600 B` across all 3 boards with zero flash-layout change.
  - Integrates opt-in source-only, RAM-only CYBT BLE-MIDI Central support (`--cybt-central` / `cybt-ble-central`, zero delta when off, 256-entry SDRAM scoped LED feedback, `0x6B 0x11` diagnostics) for direct wireless foot controllers on TONEX ONE+.

## [v1.6.4] - 2027-01-02

Production release with bundled firmware **v1.4.44** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta). Consolidates `v1.6.4-rc.1` through `v1.6.4-rc.9`.

### Added
- **Standalone On-Pedal Per-Preset MIDI Overrides, Bank MIDI Switching & 256-Slot MIDI Memory (`#178`, FW `v1.4.44`):**
  - Assign MIDI controls either **Global** or **Per-Preset** (via right-click Learn/Assign or inline scope dropdowns in **Controllers -> MIDI** with combinable `All / Global / Per-preset` + Preset filters and aligned tabular layout). Per-preset mappings automatically shadow Global mappings on the active preset while un-overridden controls fall back to Global.
  - Expanded onboard standalone pedal MIDI capacity from 64 Global entries to **256 Global + Per-Preset entries** (persisted in a CRC32-protected QSPI sector with legacy 64-entry Global mirroring), running directly on the pedal with no computer or phone connected across ToneX One, TONEX Pedal, and TONEX ONE+ (including Tap/Hold, On/Off by value, and controller pad LED feedback).
  - Added standalone on-pedal **Bank MIDI switching** (`Previous bank`, `Next bank`, `Bank 1..10`) matching in-app bank switching.
- **150-Slot Quick MIDI Setup (`Program Change 0-127` + Bank Select `CC 32`) & Host-Router `CC 32` Parity:**
  - Added **Map presets to Program Change 0-127 (+ CC 32)** under **Controllers -> MIDI -> Quick setup** (available offline and on 150-slot pedals, storing all 128 standalone in `FW v1.4.44`'s 256-slot table) plus host-router per-channel Bank Select `CC 32` (`CC 32 = 1` + `PC 0-21` -> presets `129-150`) matching standalone firmware.
- **Global Balanced Mono Output (`TRS to XLR`, `#202`, FW `v1.4.43`):**
  - Added an opt-in, clickless (5 ms crossfade) differential balanced mono output mode on the physical 1/4" TRS jack (`Tip = +Mono`, `Ring = -Mono`) under the **Output** card (`Balanced mono (TRS to XLR)`) with an inline `+48V phantom power OFF` reminder and `Bal` badge, while keeping USB DAW recording true stereo.
- **Sidebar `<` / `>` Previous & Next Preset Buttons & Standalone Pedal MIDI Stepping (`#200`):**
  - Added mappable `<` / `>` preset-stepping buttons directly beside `Filter slots...` and synced `Previous Preset` / `Next Preset` into the standalone pedal MIDI map.

### Fixed & Improved
- **Split A/B Spillover Pops (`#195`, FW `v1.4.42`):** Preserved Split A/B lane gain, pan, and polarity on orphaned Delay/Reverb spillover tails so toggling or switching presets with a lane below 100% level no longer pops.
- **DSP Audio Polish (`PR #196` by `@AgenticElemental`, FW `v1.4.42`):** Zero-overshoot C1 soft-knee brickwall output limiter, smooth 10 s Reverb trails fadeout with background tank clear, Tape/BBD delay LPF saturation fix (removing dark-BBD LF boost), and smoother Pade `fast_tanh` saturation clamp.
- **Dynamic Dropdown Menu Resizing (`PR #203` by `@FatherYamal`):** Added shared `openrig_core::widgets::dynamic_combo_box` across Setlist, Bank, Stage Layout, Auto-Push, MIDI preset filter, and wired MIDI port dropdowns so newly added items never clip below an earlier cached popup height.
- **150-Slot Setlist Auto-Expansion (`PR #204` by `@FatherYamal`):** Any setlist created or opened on a connected 150-slot pedal (Starter Pack, `+`, existing shorter setlist, import, Showcase, backup restore, or reconnect jump) automatically expands to 150 slots and keeps the sidebar bank aligned.

## [v1.6.4-rc.9] - 2027-01-01

Test build with bundled firmware **v1.4.44** (unchanged from `v1.6.4-rc.6`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added & Improved
- **150-slot Quick MIDI Setup (`Program Change 0-127` + Bank Select `CC 32`) & host-router `CC 32` parity:**
  - Added **Map presets to Program Change 0-127 (+ CC 32)** under **Controllers -> MIDI -> Quick setup** (available offline and on 150-slot pedals; hidden on legacy 16-slot firmware), mapping `PC 0-127` to presets `1-128` in one click while preserving any existing custom preset mappings (and fitting all 128 standalone on the pedal with `FW v1.4.44`'s 256-slot MIDI memory).
  - Brought the host app MIDI router (`pod-midi`) into full parity with standalone firmware for per-channel MIDI Bank Select (`CC 32 = 1` + `PC 0-21` selects presets `129-150`, respecting per-preset overrides and shared non-preset PC targets).
  - Keyed Quick setup channel and detail fold-out UI state by item label in `openrig-core` so conditional Quick setup rows never shift channel selections, and kept bulk quick-setup notices concise when many presets already have custom mappings.

## [v1.6.4-rc.8] - 2027-01-01

Test build with bundled firmware **v1.4.44** (unchanged from `v1.6.4-rc.6`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Fixed
- **Setlists opened on a connected 150-slot pedal now get all 150 slots (`PR #204` by `@FatherYamal`):**
  - Installing the Starter Pack as its own setlist (18 slots), creating a new setlist via `+` (16 slots), switching to an older shorter setlist, loading Showcase, restoring a 16-slot backup, or jumping to the pedal's setlist on reconnect now automatically expands the opened setlist to 150 slots (keeping existing presets intact with empty trailing slots) so all banks 01-10 are immediately reachable without restarting the app.
  - Also expands the active setlist before clamping `t.active_slot` on 150-slot telemetry so slots > 16 are never clamped down to slot 16 if telemetry arrives before `HelloReply` or switches setlists.
  - Legacy 16-slot firmware and offline editing keep each setlist's original length unchanged.

## [v1.6.4-rc.7] - 2027-01-01

Test build with bundled firmware **v1.4.44** (unchanged from `v1.6.4-rc.6`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Fixed
- **Setlist & dynamic dropdown menus clipping newly added items (`PR #203` by `@FatherYamal`):**
  - Added shared `openrig_core::widgets::dynamic_combo_box` so dynamic dropdown menus resize cleanly when items are added or removed (e.g. creating a new setlist via `+` or installing the Starter Pack as its own setlist) instead of clamping to a previously cached shorter height, and safely migrate open popup state without leaking `any_popup_open()` if counts change while open.
  - Applied across the Setlist picker, Duplicate-to-Slot setlist picker, Stage View setlist & layout pickers, Bank selector, Firmware Auto-Push setlist picker, Controllers MIDI preset filter, and wired MIDI input selector.

## [v1.6.4-rc.6] - 2027-01-01

Test build with bundled firmware **v1.4.44** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added & Improved
- **Standalone on-pedal Per-Preset MIDI overrides & 256-entry MIDI table (`#178`, firmware `v1.4.44`):**
  - Per-preset MIDI overrides now sync to and run directly on the pedal with no computer or phone connected across all 3 boards (ToneX One, full-size TONEX Pedal, and TONEX ONE+).
  - Expanded onboard standalone MIDI capacity from 64 Global-only entries to **256 Global + Per-Preset entries** (stored in SDRAM to free 640 B DTCM, persisted in a dedicated CRC32-protected QSPI flash sector `OMM2`, synced via `0x6B 0x0F` / `PROTO_FEAT_MIDI_MAP_V2`, and mirrored back to the legacy 64-entry Global table for seamless downgrade compatibility).
  - Full standalone parity on the pedal: active-preset mappings automatically shadow Global mappings on the same control (including Tap/Hold with preset-switch safety guard, On/Off by value, and USB-host controller pad LED feedback with automatic orphaned-pad turn-off on preset switch), and pulling mappings back from the pedal preserves per-preset scopes.
- **Standalone Bank MIDI switching (`Previous bank`, `Next bank`, `Bank 1..10`, firmware `v1.4.44`):**
  - Added onboard firmware actions `MM_ACT_NEXT_BANK` (34), `MM_ACT_PREV_BANK` (35), and `MM_ACT_SELECT_BANK` (36) with active-bank controller LED feedback, aligned with in-app MIDI/keyboard bank switching (`pick_bank_slot`) so stepping or jumping across 15-slot banks selects the matching valid preset slot identically both with and without OpenRig running.

## [v1.6.4-rc.5] - 2027-01-01

Test build with bundled firmware **v1.4.43** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added
- **Global Balanced Mono output (`TRS to XLR`, `#202`, firmware `v1.4.43`):**
  - Added a clickless (5 ms crossfade) differential balanced mono output mode on the physical 1/4" TRS jack (`Tip = +S, Ring = -S`, where `S = 0.5 * (L + R)`), letting you run a direct TRS-to-XLR cable straight into a mixer or PA without a DI box.
  - Applied strictly to the physical analog output stage (after USB computer playback mixing and before mute hold), so USB recording to your DAW stays true stereo and any USB backing tracks mixed into the 1/4" jack do not phase-cancel at a balanced XLR input.
  - Persisted globally on the pedal (zero flash layout migration, advertised via `PROTO_FEAT_OUT_BAL_MONO` / `PARAM_OUT_BAL_MONO = 48`) and toggled from the **Output** card under **Headphones / line out** (`Balanced mono (TRS to XLR)`) with an inline `+48V phantom power OFF` safety reminder and a `Bal` indicator on the OUTPUT signal-flow tile.

## [v1.6.4-rc.4] - 2026-12-31

Test build with bundled firmware **v1.4.42** (unchanged from `v1.6.4-rc.1`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added & Improved
- **Sidebar Previous / Next Preset buttons (`<` `>`) & standalone pedal MIDI stepping (`#200`):**
  - Added compact square `<` and `>` preset-stepping buttons directly to the left of `Filter slots...` in the main preset sidebar (matching the Bank row buttons, available on both 16-slot and 150-slot setlists, with `Filter slots...` and its `×` clear button sized cleanly across desktop and touch widths).
  - Right-click either `<` or `>` to map **Previous preset** / **Next preset** to any keyboard shortcut or MIDI control (CC, Note, Program Change, or MMC, including Tap/Hold).
  - Wired **Previous preset** (`MM_ACT_PREV_SLOT = 10`) and **Next preset** (`MM_ACT_NEXT_SLOT = 9`) into the pedal's 64-entry standalone MIDI map so external MIDI foot controllers step presets directly on the pedal with no computer or phone connected (no firmware reflash required).
  - Aligned in-app stepping (`step_all_presets`, sidebar `<` / `>`, Stage View Prev/Next action tiles) with the pedal firmware's full-setlist stepping, respected non-pedal browsed setlists while connected, and auto-followed the active 15-slot sidebar bank page on successful slot changes.

## [v1.6.4-rc.3] - 2026-12-31

Test build with bundled firmware **v1.4.42** (unchanged from `v1.6.4-rc.1`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added & Improved
- **Controllers -> MIDI inline Global / Per-Preset scope switcher (`#178`):** Every mappable row in **Controllers -> MIDI** now lets you switch its scope in place between **Global** and any preset (with the active preset pinned right under Global for one-click conversion of existing Global mappings). Global-only navigation and panel controls remain read-only `Global`.
- **Controllers -> MIDI full horizontal & vertical alignment polish:** Replaced loose inline rows with an aligned tabular grid (`Trigger | Action | Scope | Light | Press | by value | Remove`) with subtle zebra shading, left-aligned truncating action labels, full-width live MIDI input strip, and matched vertical centerlines across the `Show:` / `Preset` filter bar, `Default light`, and `Quick setup` controls (touch phones and tablets use a clean wrapped layout).

## [v1.6.4-rc.2] - 2026-12-31

Test build with bundled firmware **v1.4.42** (unchanged from `v1.6.4-rc.1`) for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Added
- **Per-preset MIDI overrides with Global fallback (`#178`):** Every existing MIDI mapping remains Global by default, and any block bypass, parameter, scene, or rig control can now also be mapped per preset without affecting other presets:
  - Right-click any supported control for **Learn MIDI for Preset XX...**, **Learn MIDI for Hold (Preset XX)...**, and **Forget MIDI (Preset XX)** alongside the existing Global actions.
  - **Assign MIDI manually...** adds a **Scope** selector (**Global (all presets)** vs **This preset (Preset XX)**) with live conflict and override notes.
  - Active preset overrides automatically shadow any Global mapping on the same MIDI control (zero double-triggers, with shadowed Global badges and pad LEDs cleanly suppressed on that preset and restored when switching away).
  - **Controllers -> MIDI** adds combinable **Show** (`All | Global | Per-preset`) and **Preset** (`All presets | Preset XX (current) | ...`) filters plus inline `Global` / `Preset XX` / `overridden` badges.
  - Preset/bank switching and panel toggle targets stay Global-only so navigation controls never get stranded. Per-preset overrides work while OpenRig is running and do not consume the pedal's 64-entry standalone MIDI map.

## [v1.6.4-rc.1] - 2026-12-30

Test build with bundled firmware **v1.4.42** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta).

### Fixed
- **Split A/B spillover pop & cross-output bleed at <100% Path Level (`#195`):** Delay and Reverb spillover tails now capture and preserve their split lane's stereo merge gain, pan, 180 deg phase invert, envelope blend, and block output volume (`fw/spillover.h`, `fw/dsp.c`) and render orphaned tails onto zeroed temporary buffers in `spillover_finish_tails()`. Also aligned Reverb `!input_en` dry-cut release (`fw/fx.c`) to the exact 5 ms `FX_ONOFF_STEP` handoff window so Mix > 50% / Kill Dry reverbs toggle off with zero step discontinuity across Serial and Split A/B rigs.
- **Zero-overshoot brickwall C1 soft-knee output limiter (`PR #196` by `@AgenticElemental`):** Replaced the 1-pole output limiter attack in `fw/dsp.c` with `fw/out_lim.h` (strictly linear below `0.85 * ceil`, C1 soft knee, instant sample-0 attack, 4 ms peak hold reloaded within 0.2% of active gain to prevent >=125 Hz sawtooth pumping, exact unity release snap, and `bad_float` reset).
- **Reverb 10 s trails smooth fadeout & clean tank clearing (`PR #196` by `@AgenticElemental`):** Added a 200 ms smoothstep fadeout (`9800..10000 ms`) with unfaded peak tracking, exact 10 s cap `clear_req` + cooperative background clear promotion (`fx_background_step()`), and preservation of active reverb tanks across 12 <-> 48 sample audio mode switches in both firmware and `openrig-fx`.
- **Tape & BBD Analog Delay LPF-state saturation fix (`PR #196` by `@AgenticElemental`):** Moved Tape (`mode 0`) and BBD Analog (`mode 3`) saturation off the 48 kHz 1-pole LPF state onto the wet/feedback path in firmware and `openrig-fx`, eliminating the +5.7 dB dark-BBD low-frequency boost and keeping max 96% feedback clean.
- **Smooth Pade `[3/2]` `fast_tanh` / `v16_tanh` clamp (`PR #196` by `@AgenticElemental`):** Widened the clamp from `+/-2.5` to `+/-2.98` (exact `+/-1.0f` at the endpoint, strictly inside `[-1, 1]`) and moved `v16_tanh` to `V16_HELPER` (`.coldtext`), reclaiming Cold code headroom across all 3 ARM boards.

## [v1.6.3] - 2026-12-30

Full release with bundled firmware **v1.4.41** for **ToneX One**, **TONEX Pedal** (full-size 3-footswitch), and **TONEX ONE+** (beta BLE + USB).

### Added
- **Per-Preset Gapless Scenes (up to 4 per preset):** Clickless (< 0.1 ms) switching sharing loaded NAM 1/2 captures and Cab 1/2 IRs with Delay/Reverb trails preserved, attached Scene Tab Bar (`Scene 1..4` + `+`), inline double-click rename, Startup Scene pre-selection (`Set as Startup Scene` and sidebar `Scenes` submenu without switching away), direct `Slot + Scene` MIDI/Key jump (`SELECT_SLOT_SCENE` and onboard pedal MIDI), and TONEX Pedal 8-character OLED scene names (`S2 LEAD` flash + idle scroll).
- **TONEX Pedal Stompbox Mode (`FS A / B / C`) & EXT CONTROL Single/Dual External Footswitches:** Hold `MODEL` 0.8 s to cycle `Preset -> Stomp -> Looper`; assign `FS A / B / C` per preset to any block, Scene 1..4, Next/Prev Scene, Tap Tempo, momentary Freeze, Bypass, Tuner, Trails, Split, Delay Kill Dry, Output Phase Invert, or Preset step. Rear `EXT CONTROL` jack supports both continuous Expression Pedals (default Output Master Volume `MVOL`, reassignable per preset, shorted-plug guard + Roland/Boss/IK & Yamaha/M-Audio auto-polarity) and Single (TS) / Dual (TRS) External Footswitches (Momentary NO/NC or Latching) active in all modes.
- **OUTPUT Phase Invert (180 deg) & 6 x 200 ms Acoustic IR Slots:** Clickless per-preset output polarity flip (mappable to MIDI/keyboard/footswitch with trails preserved) and 6 persistent 200 ms Cab 1 acoustic IR slots (`0x6B 0x0C`).
- **New DSP Effects:** Soft Gate (`gate.soft`, C1 soft knee with fast 5..800 ms exponential Decay and opening-focused Softness), Ring Modulator (`filter.ringmod`, newest-anchored fast YIN pitch tracking or manual 20 Hz..5 kHz carrier), and four Stereo Wideners & Attack Doubler (`Modern Stereo`, `Classic Haas`, `Stereo Expander`, `Attack Doubler`).
- **Global Runtime Audio Mode Switch:** Switch live between **Low Latency** (12-sample) and **High Headroom** (48-sample) in the Output block without reflashing.
- **Editor Workflow & MIDI Reliability:** Right-click `Copy` / `Paste (Overwrite)` / `Paste After` / `Duplicate Block` on the signal chain, one-click outside-menu pass-through on desktop, live MIDI input monitor in Controllers -> MIDI (including unmapped controls), stale WinMM/OS MIDI handle recovery across sleep/resume, Windows BLE-MIDI discovery for M-VAVE / Sinco controllers, TONEX ONE+ raw GATT BLE transport (Windows), and smoother Left/Right keyboard focus in the TONE3000 browser.

### Changed & Fixed
- **Hardware-capability UI gating:** ToneX One, TONEX ONE+, and fresh offline sessions hide TONEX Pedal-only `FS A/B/C` and `EXT CONTROL` options; TONEX Pedal automatically switches between Expression Pedal and External Footswitch UI based on the `EXT CONTROL jack` mode.
- **Twin Echo stereo calibration:** Matched Keeley Halo stereo cross-feed, loop darkening, input low-pass, modulation swing, and output level.
- **Click-free volume/level smoothing & gate/meter polish:** 2-stage per-sample smoothing on Input Trim, per-block Output Level, NAM gain, Built-in Amp, Drive, Reverb, EQ, and v1.6 FX mixes; closed-on-boot Noise Gate + smooth Classic Gate / Downward Expander envelopes; -96..0 dBFS frame-integrated Compressor meters; 20 dB more sensitive YIN tuner; exact Cab trig fixing 160 Hz bass resonance; AK4619VN `SDOPH=1` at 192 kHz TDM128; HDR ADC pre-pad handover; hardened Low Latency preset/IR switching; 4-Tap Delay prefetch fix; Compressor 100% Clean Blend pass-through guard; stock backup self-overwrite and empty-chunk pull guards.

## [v1.6.3-rc.20] - 2026-12-28

Test build with firmware **v1.4.35**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Changed
- **Twin Echo stereo calibration (Keeley Halo comparison):** Tuned `fw/fx_twin.{h,c}` and `openrig-fx` `dsp/twin.rs` using stereo A/B measurements from `Guitarcal` on the gear forum:
  - Halved line 1 -> line 2 cross-feed (`TWIN_XFEED = 0.5`).
  - Darkened loop low-pass to ~3.1 kHz (`TWIN_LP = 0.3300`, ~4.5 dB roll-off per feedback pass at 4-5.5 kHz vs mids).
  - Lowered input low-pass range to 6.0..2.0 kHz across Saturation (`TWIN_IN_LP0 = 0.5266`; combined first-repeat `-3 dB` ~2.29 kHz and ~`-8.5 dB` at 4.75 kHz at default Sat 30%).
  - Halved modulation swings (`4.5 / 7.5 ms` end-to-end, `216 / 360` samples).
  - Re-normalized `TWIN_OUT` to `0.53` to match the other delays' loudness after halving cross-feed.
  - Per-line feedback, stereo panning, and line 2 polarity inversion remain unchanged.

## [v1.6.3-rc.19] - 2026-12-28

Test build with firmware **v1.4.34**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Added
- **Soft Gate noise gate mode (`#190`):** Added a fourth Noise Gate model (`gate.soft`, `FXGATE_SOFT = 4`, skipping sub `3` which is reserved for Twin Echo) tailored for clean/low-gain tones and rolling back the guitar volume knob. Uses a wide C1 soft knee (`12..36 dB`, slope `3.0:1..1.6:1`) with smooth envelope/gain tracking (`atk_c = 0.006f`, `rel_c <= 0.004f`) and Decay (`40..800 ms`), Softness (`0..100%`), and Floor (`Mute..-6.0 dB`). Classic Gate, Hard Metal Gate, and Downward Expander remain unchanged. Mirrored in `openrig-fx`.

### CI
- **2-Mac-runner + Linux-`publish` macOS workflow:** Collapsed `macos.yml` from 5 Mac runner acquisitions down to 2 parallel `macos-latest` jobs (`test` + `build`) plus an `ubuntu-24.04-arm` `publish` job, and hardened `macos-guard.yml` and `macos-watchdog.sh` with `--failed || full` fallback and `startup_failure` fresh dispatch.

## [v1.6.3-rc.18] - 2026-12-27

Test build with firmware **v1.4.33**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **TONEX Pedal EXT CONTROL shorted-floor guard and auto-polarity (`#183`):** Updated `exp_pedal.h` and `exp_pedal_ik129.c` with `@AgenticElemental`'s second-board (`0x2C`) measurements confirming `AD_B1_01` is physical Tip and `AD_B1_00` is physical Ring, and that PCB series resistors (~3.3-3.5 kOhm) lift a 0-Ohm short to ~551-577 under the 22 kOhm pull-up (`0xF000`). Raised `EXP_RING_MIN` (`350 -> 800`) and `EXP_RING_LOST_MIN` (`250 -> 700`) so TS mono plugs and momentary footswitches never false-trigger expression takeover or mute Master Volume. Added symmetric non-blocking dual-polarity probing so both Roland/Boss/IK (Ring = supply, Tip = wiper) and Yamaha/M-Audio (Tip = supply, Ring = wiper) expression pedals work out of the box, with automatic toe-tie recovery. Compiled only into `ik129`; ToneX One and TONEX ONE+ are untouched.

## [v1.6.3-rc.17] - 2026-12-27

Test build with firmware **v1.4.32**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Added
- **Full-size TONEX Pedal EXT CONTROL expression pedal (`#183`):** Added non-blocking RT1061 EXT CONTROL jack support (`GPIO_AD_B1_00` Tip / ADC1 IN5, `GPIO_AD_B1_01` Ring / ADC1 IN6 with 22 kOhm pull-up `0xF000`, `GPIO_B1_11` plug detect) with ratiometric `tip / ring` normalization, auto-widening toe range for 10k to 100k+ pedals, 300 ms plug debounce, and ring-loss hysteresis (based on hardware measurements and patch from `@baumgarte`). Compiled only into the `ik129` build; ToneX One and TONEX ONE+ are untouched.
- **Assignability and clear Master Volume labeling (`#183`):** EXT CONTROL defaults to **Master Volume** on the final **Output** block and can be reassigned per preset to any block or extended parameter via right-click ("EXT CONTROL (Expression Pedal)") or the Pedal knobs drawer (`0x6B 0x0B` SysEx). Relabeled the pedal OLED readout from `VOL ` to **`MVOL`** and added an `EXT` badge and tooltip on Output **Master Vol** so there is no ambiguity that it controls the final Output block master volume.

## [v1.6.3-rc.16] - 2026-12-27

Test build with firmware **v1.4.31**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Classic Gate abrupt opening and Downward Expander transition crackle (`#190`):** Softened Classic Gate attack (`atk_c = 0.010f`, ~2.1 ms tau, also used during hold) so opening is smooth instead of jumping near full scale in 1 ms. Smoothed Downward Expander envelope and gain tracking (`env` attack `0.02f`, release `0.00018f..0.00012f`, `atk_c = 0.005f`, `rel_c <= 0.008f`) so low-string waveform cycles no longer modulate the transition knee (reported by `@danielrigler`). Mirrored in `openrig-fx` `dsp/gate.rs`.

## [v1.6.3-rc.15] - 2026-12-27

Test build with firmware **v1.4.30**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Frame-integrated Compressor Gain meter (`#187`):** Accumulates `in_e` and `out_e` across the full 40 ms meter frame in `fx_process_comp` / `fx_take_comp_meters` instead of latching the single worst 12-sample or 48-sample block energy ratio. Eliminates filter phase-shift zero-crossing spikes on Squeezer (150 Hz HPF) and Dyna/Ross (LPF) in both Low Latency and High Headroom modes, and removes a per-block `fast_log2` from the audio path (reported by `@danielrigler`).
- **Noise gate initializes closed on load/boot (`#188`):** Changed initial `gate_gain` from `1.0f` to `0.0f` in `fx_reset_slot_state` and `openrig-fx` `GateState::default()` so unhanded preset loads and boot never spike hiss/amp noise before closing, while preset-to-preset gate handover continues to preserve live state (reported by `@danielrigler`).
- **Stock backup self-overwrite guard (PR `#185`):** `copy_backup` compares canonical paths before copying so saving a backup over itself in the backups folder never truncates it to 0 bytes (contributed by `@FatherYamal`).
- **Import from pedal empty-chunk guard (PR `#186`):** `run_pedal_pull` treats an `ok` empty chunk as a failed attempt instead of resetting retries and looping forever (contributed by `@FatherYamal`).

## [v1.6.3-rc.14] - 2026-12-27

Test build with firmware **v1.4.29**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Changed
- **Higher tuner sensitivity (`#184`):** Lowered the YIN pitch detector energy gate by 20 dB (from ~`-54 dBFS` to ~`-74 dBFS RMS`) in both visual active and background tracking modes (`fw/tuner.c` and `openrig-fx` `dsp/tuner.rs`) so quiet single-coil and decaying notes lock cleanly while ambient noise floor stays unlocked (reported by `@danielrigler`).
- **Wide-range Compressor In/Out and Gain meters (`#184`):** Lowered the Compressor Gain meter gate from `-70 dBFS` to `-90 dBFS` (with `1e-14f` log denominator bias), appended 20 backward-compatible wide-range In/Out peak bytes (`0` = silent, `1..127` = `-94.5..0.0 dBFS` at `0.75 dB/step`) to the `0x42` Meters SysEx (`101 -> 121` bytes while keeping `env_trig_cc` at `len - 2` for older apps), added `openrig_core::meters::level_row_range` displaying `-96..0 dBFS` in the Compressor card, and lowered `CompMeter::follow()` decay floor to `-96 dBFS`. Older firmware (`< v1.4.29`) falls back cleanly to the legacy `-63.5..0 dBFS` bytes.

## [v1.6.3-rc.13] - 2026-12-27

Test build with firmware **v1.4.28**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **4-Tap Delay 127% CPU spike and chirp on preset switch (`#182`):** Fixed an unbounded silence-zeroing loop in the 4-Tap Delay prefetch path (`fw/fx.c`) that iterated `mt_off[k] - heard` times per tap per audio block whenever a newly switched 4-Tap preset had `heard < mt_off[k]` (spinning 60,000-120,000+ iterations per block and starving the DAC with both Trails ON and Trails OFF). The prefetch path now skips SDRAM fetches and uses `memset` when the entire window predates `heard`, and only loops over `[0..zero_end]` otherwise. Added `test_prefetch_zero_heard_exact()` in `fw/tests/test_multitap.c` (reported by `@danielrigler`).
- **Inline High DSP CPU banner grace window (`#182`):** Gated the inline High DSP CPU banner (`views/tonex.rs`) with `cpu_warn_suppressed()` so it shares the same 1500 ms preset-switch grace window as the popup modal.

## [v1.6.3-rc.12] - 2026-12-27

Test build with firmware **v1.4.27**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Built-in cab 160 Hz bass resonance (`#181`):** Extended `cab_sin` to degree 11 and replaced `cab_cos(x)` with a direct degree-12 even cosine polynomial in both firmware (`fw/cab_ir.c`) and `openrig-fx` (`dsp/cab.rs`), fixing `cab_cos(0) = 0.999843` which skewed low-frequency HPF/shelf/peak filters by `+17 to +30 dB` near 160 Hz across all 16 built-in cabs and the Low Cut knob (reported by `@baumgarte`). `amp_sim` was intentionally left untouched so existing amp voices stay unchanged. Added `test_cab_bass.c` (48-sample and 12-sample) and Rust regression test.
- **Low Latency preset loading CPU spikes and chirpy audio (`#182`):** Sliced custom IR partition loading (single 1024, dual mix, long 2048) via `cab_ir_switch_begin_custom_*`, raised Low Latency `bg_min_tx` from `blk + 8` to `2 * blk + 4` (`28` frames), halved `SW_REST_COLS` to `128`, tightened Low Latency `TAIL_FITS` to `80%`, gated `nam_blend` out in Low Latency when spillover tails are active or peak+NAM exceeds `7/8` budget, averaged `cpu_pct_x10` over the 4-block NUPC cycle in Low Latency, and added a `1500 ms` preset-switch CPU warning grace window in the desktop/mobile app (reported by `@danielrigler`). Added sliced custom IR bit-exact host tests in `test_runtime_audio_mode.c`.

### Added
- **Windows BLE-MIDI controller discovery for non-standard advertisers (PR `#180`):** Discovers M-VAVE / Sinco and other known BLE-MIDI foot controllers that omit the standard BLE-MIDI UUID from primary advertisements, while keeping connect-time GATT discovery strictly gated on `MIDI_SERVICE` + `MIDI_IO` (contributed by `@AgenticElemental`).

### Changed
- **Faster GitHub Actions CI workflows:** Switched Linux tests and `macos-guard.yml` to `ubuntu-24.04-arm` with `mold` and cached `.deb` packages, sharded Linux and Windows into 4 parallel test shards and macOS into 2 workspace test shards (4 concurrent Mac jobs) running alongside parallel release build legs, added pruned mtime-aware caching (`ci_cache_prep.py`), disabled test debuginfo/tracing in CI, and made `AudioRouteHandle` spawn lazily.

## [v1.6.3-rc.11] - 2026-12-27

Test build with firmware **v1.4.26**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Volume, level, and mix sweep clicks (`#170`):** Smoothed all remaining volume/level/mix paths that still jumped or had sharp slope corners under expression pedal sweeps (reported by `@bassyonke42`):
  - **Global Input Trim (`CC 25`):** Added 2-stage per-sample `0.008f` slew (matching Master Volume) and removed the redundant `dsp_set_input_pad()` call on every Input Trim CC update.
  - **Per-block Output Level (`fx_out_vol`, including Reverb Output Level):** Upgraded from 1-stage `0.01f` to 2-stage `0.008f` slew in both settled and crossfading paths.
  - **NAM Input Gain, Output Level, and Mix:** Switched `run_nam()` to use 2-stage glided `fb->k[0..2]` (`nam_gain_of_k()`) instead of raw jumping `fb->set.p[0..2]`.
  - **Built-in Amp Sim Gain, Master, and Level:** Added per-sample linear ramping across each DSP block instead of block-stepped gain changes.
  - **Reverb Mix > 50% dry cut (`dry_cut_slew`):** Replaced the fixed linear step ramp (which hit the target in ~2 samples and stair-stepped) with smooth exponential slew matching `mix_slew`.
  - **Multi-band EQ Output Level:** Upgraded from 1-stage to 2-stage `0.008f` slew.
  - **Drive and Drive 2 Level / Volume:** Added per-sample linear ramping for output level.
  - **Extended Reverbs and Lo-Fi Delay (`Galactic`, `CyberCity`, `Lo-Fi Delay`, `Lo-Fi Reverb`):** Added per-sample `mix_slew` (zero ITCM/DTCM overhead).

## [v1.6.3-rc.10] - 2026-12-27

Test build with firmware **v1.4.25**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Changed
- **Faster background YIN pitch tracking for Ring Modulator and Feedbacker (PR `#159` follow-up):** Anchored background tracking (`!active`) to the newest `320` samples (`26.7 ms`, `TUNER_SNAP_TRACK = 640`), stayed armed during silence with a `2 ms` noise-gate re-check instead of sleeping `60 ms`, and increased background lag step from `4` to `12` lags/ms (~half the visual tuner's MAC budget in zero-wait ITCM). Cuts Drop C note-change latency ~3x (from `82-194 ms` down to `~36-71 ms`) with zero intermediate bogus frequencies, while leaving visual tuner mode (`active == 1`) bit-identical for `parity/`. Mirrored in `openrig-fx` Standalone DSP.

## [v1.6.3-rc.9] - 2026-12-27

Test build with firmware **v1.4.24**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Changed
- **Ring Modulator direct pitch tracking (PR `#159` feedback from `@sleeping-curse`):** Removed the extra 10 ms carrier glide on accepted YIN pitch updates so tracked notes switch directly with continuous phase, while keeping 10 ms smoothing on live Ratio sweeps, Manual Frequency knob changes, Mix, and Level. Mirrored in `openrig-fx` Standalone DSP.

## [v1.6.3-rc.8] - 2026-12-27

Test build with firmware **v1.4.23**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Tape Cassette pulsing/phasing at low Mix with Wow & Flutter (`#177`):** Blended the dry signal with the zero-delay tape electronics (head bump, drive, slew limiting, HF rolloff) before the modulated wow/flutter transport delay instead of summing un-delayed dry against a moving delay tap. Upgraded the Tape Cassette ring buffers to `float32` (+20 KB SDRAM, 0 B DTCM/ITCM/OCRAM) so dry pass-through stays clean even above 0 dBFS, and scaled wow, flutter, L/R azimuth skew, and hiss by `mix` so partial Mix has zero comb-filter pulsing and `Mix = 0%` is clean dry unity. Reported by `@danielrigler`.

## [v1.6.3-rc.7] - 2026-12-26

Test build with firmware **v1.4.22**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### New
- **Ring Modulator (`FILTER/5`, PR #159 by `@sleeping-curse`):** Sine ring modulator with smooth 10 ms pitch tracking (continuous `x0.05` to `x4.00` carrier ratio slider or manual `20 Hz` to `5 kHz` frequency), Level (`-12` to `+12 dB`), Mix, and input DC blocker. Runs from SDRAM `COLD_TEXT` (0 B ITCM/OCRAM cost), resets cleanly on silent handover (click-free Filter <-> Ring Mod switches), handles `12`/`48`-sample runtime Audio mode and NaN/overload clamping cleanly, is gated on firmware `v1.4.22+` in the app (including copy/paste and Stage/Pedal Knob labels), and includes `openrig-fx` Standalone DSP (default `x0.5` pitch tracking; Ratio/Manual `Settings` wiring pending next Standalone build).

## [v1.6.3-rc.6] - 2026-12-26

Test build with firmware **v1.4.21**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### New
- **Global runtime DSP Audio mode switch (PR #176, #157):** Switch between **Low Latency** (12-sample blocks, 192 kHz codec oversampling) and **High Headroom** (48-sample blocks, 48 kHz codec, ~15% extra CPU headroom for heavy dual-NAM + reverb rigs at ~2-3 ms extra latency) right from the **Output** card without reflashing, persisted across power cycles via SysEx `0x6B 0x0A`. Contributed by `@AgenticElemental`, with `@highway11`'s `TWIN_WINDOW` stack-buffer fix for 24/48-sample blocks.

### Fixed
- **Post-Reverb/Delay nonlinear block bypass noise-floor shift (#171):** Made `volume_before_time_fx()` (`fw/vol_split.h`) depend strictly on chain layout rather than block enable state, so bypassing a post-Reverb nonlinear block (such as Tape Cassette) no longer flips the pre/post preset volume split and momentarily boosts the Reverb tank noise floor/tails over ~0.5 s. Full-pedal bypass continues to honor block enable state for trails.
- **Audio mode probe & codec safety polish (PR #176):** Added proper AK4619VN `RSTN=0` ordering and bounded eDMA drain polls (`codec.c`, `codec_ik129.c`), nested `usb_uac2` hold depth counter, `DSP_BLK_INV` reciprocal optimization, zero block/OSR wire validation, and premature firmware-warning guards while probing.

## [v1.6.3-rc.5] - 2026-12-26

Test build with firmware **v1.4.20**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **AK4619VN `SDOPH=1` timing margin at 192 kHz TDM128 (`#175`):** Set AK4619VN register `0x01` to `0xAD` (`SDOPH=1`) when `CODEC_OSR == 4u` (`24.576 MHz` BICK > `12.288 MHz`), keeping `0xAC` at 96/48 kHz, restoring full SDOUT setup margin with zero bit shift on ToneX One and TONEX ONE+ (`ik129` uses PCM186x/PCM1789 and is unaffected). Reported by `@Dezmond2`; datasheet and live hardware verified by `@AgenticElemental`.
- **Bundled firmware version constant (`tonex-sdp`):** Updated `BUNDLED_FW_VER` / `BUNDLED_FW_VERSION` to `(1, 4, 20)` / `"v1.4.20"` (was left at `v1.4.18` in `v1.6.3-rc.4`, which blocked Step 3 Install to Flash / Restore Stock and update prompts after RAM-booting the newer firmware).

## [v1.6.3-rc.4] - 2026-12-26

Test build with firmware **v1.4.19**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Compressor 100% Clean Blend level difference (#171):** Reusing a slot whose previous effect had a non-unity per-block Output Level (`fx_out_vol`) silently carried that trim onto Compressor (and other blocks without a full Output Level slider), causing a volume jump between OFF and ON even at 100% Clean Blend. Switching a block's category now clears `fx_out_vol` in both firmware (`dsp_set_fx_model`) and the app (`clear_v16_extras_on_category_change`, `apply_fx_state`, `on_type_switched`, and legacy block pastes without `fx_out_vol`). Presets that already have a hidden non-unity `fx_out_vol` on Comp or other cards without `v16_out_vol_row` now show a warning line with a one-click `Reset to 0.0 dB` button.
- **Bit-exact dry pass-through in Compressor DSP:** `comp_process` (`fw/comp.c`) and `comp_process_ex` (`openrig-fx`) now guard output buffer writes with `wet_g > 0` while keeping detector, envelope, and colour filter states warm so `Clean Blend = 127` leaves samples untouched bit-for-bit and sweeping down stays click-free.

## [v1.6.3-rc.3] - 2026-12-26

Test build with firmware **v1.4.18**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### Fixed
- **Desktop right-click context menus switch and click through in one click:** Clicking outside an open context menu with a mouse now closes the old menu and passes the click straight through to the underlying control (right-clicking another item opens its menu immediately; left-clicking activates it immediately). Touch screens (Android) keep the `#41` swallow behavior so an outside tap only closes the menu.
- **Right-click Copy / Paste (Overwrite) / Paste After / Duplicate Block:** Renamed block menu items to `Copy <block>`, `Paste <block> (Overwrite)`, and `Duplicate Block`, and added `Paste <block> After` so you can either overwrite an existing block or insert a copy into a free slot without losing the clipboard on Duplicate.
- **150-slot sidebar bank `<` button clipping:** Switched the bank selector row to left-to-right layout (`<`, bank dropdown, `>`, `...`) with tighter combo clipping and 2 px child clip padding so the `<` button is never pushed off or clipped at the left edge.
- **Resetting an inactive dirty preset slot:** `Reset` on a slot other than the active one now restores that slot's saved RAM state, per-type memory, captures/IRs, and clears the pedal's draft flag (`0x3E`) so switching back no longer shows it as unsaved.
- Includes everything from `v1.6.3-rc.2` (bundled FW `v1.4.18`, PRs `#153`/`#164`/`#173`/`#174`, `#172` backup hardening, `#171` Clean Blend unity test, CPU popup debounce).

## [v1.6.3-rc.2] - 2026-12-25

Test build with firmware **v1.4.18**, for the ToneX One, TONEX Pedal, and TONEX ONE+.

### New
- **Stereo Expanders and Attack Doubler (PR #153):** added Classic Haas Widener, Modern Stereo Widener, M/S Stereo Width, and Attack Doubler, gated on firmware v1.4.18 or newer.
- **TONEX ONE+ BLE & hardware support (PR #174):** added hardware-agnostic `WireMode::RawMidi` / `RawGattProfile` BLE support on Windows (WinRT) and the `tonex-one-plus` firmware target, with safety guards for original ToneX One boards and an OCRAM-only recovery ping reply.

### Fixed
- **Looper recording ceiling (PR #173):** reset `max_end` cleanly on normal `finish_rec()` so later recordings are not stuck at an earlier limit.
- **DSP CPU headroom & Split-mode efficiency (PR #164, #157):** kept `-ffast-math` enabled on `O2` DSP/FX hot functions (`dsp.c`, `fx.c`), skipped resting blocks across Split-mode lanes (`block_rests()`), outlined cold UI/control paths, and debounced the app's high-CPU popup to require two consecutive pings >= 90%.
- **Windows TONEX Pedal Step 2 check-pass hardening (#172):** validated `0x2E 0x10` reply framing and CRC lengths, narrowed check-table windowing to 2 parts with 6 retry attempts, and added simulator tests for shortened/oversized part retries.
- **BLE stall timeout & FX limit guards:** raised `AsyncMidiOut::is_stalled` threshold to 3500 ms for slow low-MTU BLE writes, enforced category limits in `ApplyFxBlock` on model change, reset tempo sync to `Free` when switching to a non-synced model, and gated stereo expander models on old firmware in both UI and `SetFxModel`.
- **Compressor Clean Blend verification (#171):** added host test confirming `Clean Blend = 127` (100% dry) is bit-exact unity (`max_diff == 0.0f`) across Opto, Blend, and Squeezer even at max Drive/Level.

## [v1.6.3-rc.1] - 2026-12-25

Test build with firmware **v1.4.17**, for the ToneX One and the full-size TONEX Pedal.

### Fixed
- **The Input Pad no longer distorts medium playing** with a hot guitar. With the pad on, the pedal judged how hard you play by the quieter level behind the pad, and kept using its sensitive input while that was already overloaded. (prog n roll on The Gear Forum)

### New on the full-size TONEX Pedal
- **Everything v1.6.2 brought to the ToneX One:** preset changes, blocks and knobs without clicks, Twin Echo, every slider on MIDI, and the footswitch options.

## [v1.6.2] - 2026-12-24 (Bundled Firmware v1.4.16 for the ToneX One, v1.4.14 for the TONEX Pedal)

Everything since v1.6.0 (bundled firmware v1.4.14). v1.6.1 was a local test build and was not published.

### New: on the pedal
- **Preset changes without a click.** Two presets with the same capture change around it while the capture plays on. With different captures the new one warms up first, then the two cross over; with two captures in both presets, or with Trails off, a dip of about 10 ms is left. Turning a block or bypass on and off no longer clicks either. (highway11 #157, aaronflynt #160)
- **Expression pedals and knobs sweep smoothly.** A knob that moves glides to its new value, without clicks or zipper noise. Drop Tune's Drop, the String Resonator's root, Galactic's Bigness, the Wet High Cut, a reverb's Modulation, the 10-band EQ's level, and the modes of Tape, Voltage Sag and the Micro Looper change quietly too. (bassyonke42 #170)
- **Every slider on an effect can be mapped to MIDI or an expression pedal,** not only its four knobs: Output Level, the wet Low / High Cut, Ducking, and extras like Hiss, Shape or Drip. Right-click the slider. The pedal runs these without the computer too. (aaronflynt #158)
- **One controller can move several settings of the same effect.** On the pedal, only the last one you mapped counted.
- **The footswitch can react on press** instead of on release, so a preset changes right on the beat. Holding it then does nothing extra; the Looper keeps its own holds. (SeRo75 #162, AgenticElemental #165)
- **Cycle through the bank you're in**, all 15 slots or only the first few. Empty slots are skipped. (aaronflynt #163, AgenticElemental #165)

### New: effects and sound
- **Twin Echo, a new Delay.** Two echoes in a row, the second repeating the first, so a few notes bloom into a pattern as dense as a reverb. Time, Feedback, Mix and Mod Depth are on the knobs; Mod Rate, Saturation and Spacing (3/4, 2/3, 1/2 or 0.62) on the card. It works with trails, tempo sync, ducking, Kill Dry and the wet cuts like the other delays. For players after that dual-echo sound. (Guitarcal on The Gear Forum)
- **Drop Tune stays steady on full chords,** without the warble. (highway11 #169)
- **Output Level on the effects that had no level yet:** Delay, Pitch, Filter / Wah and the simple EQs.

### New: in the app
- **Swap a preset with any slot of any setlist:** "Swap with..." in a preset's menu.
- **Unsaved edits are named** where the app asks about them, so you know what you'd lose.

### Fixed
- **Changing the type of a Delay while it rings no longer clicks,** a tail that reaches its 10-second limit fades out, and sweeping the Wet Low Cut is quiet.
- **Swapping presets:** the preset that's playing keeps all its unsaved edits, and a swap in a setlist the pedal isn't playing no longer changes the pedal.
- **Reset, Undo and A/B play the capture they bring back.** After loading another capture, they put the old settings back while the new capture kept playing, often much louder, until you changed presets. An unsaved capture also comes back at its own level after a preset change or a restart, and a block you saved as off stays off.
- **A cab IR loaded over a built-in cab is heard at once,** not only after a preset change, and changing a cab no longer clicks.
- **"Save Current Rig Here" takes the captures and cabs along.** It stored only the settings, so an empty slot played without its NAM and cab. A slot that already holds a preset asks first. Duplicating a preset keeps its unsaved edits now. (splisp #167)
- **Stereo sound from the computer no longer crackles in the rig.** With USB re-amp on, a stereo track or recording got a tiny burst at double level each time its right side passed zero. That was there from the first version.
- **Edits are safe on a busy computer.** A computer that stalls for a moment no longer takes an old answer from the pedal for the preset you just picked.
- **A knob in the EQ or NAM block no longer jumps back.** Now and then the app put the old value back right after you turned it, and could save that.
- **The Micro Looper's Scrub no longer pops** when it jumps to another place in the loop or turns round.
- **"Saved to pedal"** shows only once the pedal has confirmed it.
- **Import Full Backup asks first:** it says what comes in and what goes, and keeps a copy of what was there.
- **A button that needs the pedal's presets** reads them when they aren't in yet, and says how far it is.

### Changed
- **The compressors' "Blend" is called "Clean Blend":** turned up, more of the uncompressed sound comes through. Only the name changed. (danielrigler #171)
- **Presets with Drop Tune sound a little different:** steadier on chords, with a new way of shifting. Play them once before a gig.
- **The looper's longest loop is about 3 seconds shorter** on the ToneX One: Twin Echo needed the memory.

## [v1.6.0] - 2026-12-22 (Bundled Firmware v1.4.14)

Everything since v1.5.20 (bundled firmware v1.3.83), tested in the pre-releases v1.6.0-rc.1 to rc.17.

### New: on the pedal
- **Much lower latency.** The converters now run at 192 kHz and the effects in blocks of 12 samples, on both the ToneX One and the TONEX Pedal. A ToneX One measured 1.0 ms from input to output with one NAM capture playing; it was 3.9 ms. (AgenticElemental #146 #147; danielrigler #74 #129, who also measured it; FatherYamal, who tested the Rev 1 TONEX Pedal)
- **150 presets.** 50 banks of three (A / B / C) instead of 16 presets, with a bank selector, a search field, and bank names you can change. Previous / next bank can be mapped to a key or a MIDI button. The presets you have now move over by themselves the first time the new firmware starts.
- **More room on the processor.** NAM captures, pitch effects, reverbs and preset switches cost less, so heavier presets fit. (AgenticElemental #118 #119 #120 #144 #145)
- **Preset changes without gaps or stutters**, also on presets that use 86 to 90 % of the CPU, and on the TONEX Pedal. (highway11 #143, SeRo75 #150)
- **Tails ring out.** Delay and reverb tails carry on into the next preset, also when that preset has no matching effect. (sleeping-curse #100)
- **More for the footswitch.** Pick which footswitch modes the pedal offers and in what order, and choose what a hold does: clear the looper or a momentary stutter, for example.
- **Looper before or after the effects.** Record dry and change the sound under the loop, or record what you hear.
- **Knob pickup (off by default).** A pedal knob does nothing until it passes the value that's set, so sounds don't jump after a preset change. (The Gear Forum)
- **Input Pad (off by default).** Turns the input down before the converter, for very hot pickups: 6 dB on the ToneX One, 12 dB on the TONEX Pedal. (The Gear Forum)
- **Level trigger.** Per preset, how hard you play can switch or move an effect.
- **Beat 1 button.** Puts tempo-synced Tremolo and Pattern Slicer back on the first beat, also from a MIDI button. The beat no longer drifts. (highway11 #141)

### New: effects and sound
- **12 new effects.** Pattern Slicer, Bitcrusher, Tape Cassette (Airwindows ToTape9), Dynamic Voltage Sag, Auto Swell, Sample Grabber, Lo-Fi / Glitch Delay, Lo-Fi Reverb, String Resonator, FX Feedback Looper, Airwindows Galactic, and Airwindows kCyberCity with a kRockstar voicing. (danielrigler #107, FernandoBertino #112, The Gear Forum)
- **Spring reverb that sounds like a spring,** with a Drip control. (FernandoBertino #76)
- **Better reverbs.** A longer, richer Ambient Shimmer, modulation on the plates, and all reverbs together in one list. (danielrigler #116 #122)
- **Drive at a sensible level.** "Unity Output Scale" (per preset) makes 50 % on a Drive's level match bypass. (splisp #84)
- **Log Mix Taper** (per preset) for Delay and Reverb, so the usable part of the Mix slider is no longer all at the bottom. (thuneau #95)
- **Output Level on every effect block,** the reverbs included. (aaronflynt #93)
- **4-Tap delay:** louder taps, and Kill Dry per delay block. (highway11 #90)
- **Smoother noise gate,** down to -96 dB, with a live meter. (danielrigler #126)
- **Acoustic Sim:** richer body and a Pick Attack control. (FernandoBertino #77)
- **Tremolo wave shape:** one slider from triangle through sine to square. (steve-sander #64)

### New: in the app
- **TONEX Pedal banks.** The app shows slots as 01A to 50C, like the pedal does. (FatherYamal #142)
- **Bigger Starter Pack:** 18 presets in six banks of three, with two bass amps. (FatherYamal #142)
- **EQ drag handles.** Drag a band's side handles to make it wider or narrower; in the Dynamic EQ, drag the diamond to set its range.
- **TONE3000: find a creator.** Type a name and matching creators show above the results; one click lists their tones. "Browse on tone3000.com" stays on offer after a search. (splisp #154 #155)
- **The version number in Android's status bar.** (splisp #50)
- **Start the firmware from RAM on its own (off by default):** when a pedal shows up in loader mode, OpenRig starts the firmware and can send a setlist to it. (sturanb92 #101)
- **Pedal over Bluetooth MIDI (beta),** with an adapter such as the WIDI UHost. Installing firmware still needs USB-C.
- **Effects sorted like a signal chain** in the list. (danielrigler #127)
- **New effects show without a pedal connected** too. (danielrigler #136)

### Fixed
- **Android: signing in to TONE3000 returns to the app.** Android could freeze OpenRig while you were in the browser, so the sign-in never finished. The browser now hands you straight back. (danielrigler, splisp #110)
- **No more false "unsaved" marks.** Opened without a pedal, the app took its own start-up settings for an edit of your first preset, and kept that for the next start (since v1.5.14). A false edit left by an older version is cleaned up.
- **Saving the 4-Tap and the new effects' settings** works every time. (danielrigler #124)
- **Importing a preset, setlist or backup** with EQ settings in it no longer fails. (sleeping-curse #135)
- **No stutter while the EQ spectrum shows.** (sleeping-curse #138)
- **Phones:** every Edit panel fits a narrow screen, scrolling no longer moves sliders, lists scroll inside their own popup, and unsaved marks don't resize buttons. (danielrigler #114 #128 #130, FernandoBertino #77)
- **Smaller ones:** "Duplicate to slot..." scrolls and has a filter (sleeping-curse #121), the mouse wheel works on the new sliders (#123), 4-Tap pan reads L 100 to R 100 (#125), the CPU estimate without a pedal is right again (#117), a 2048-sample cab IR shows its real length (#134), Tape Cassette no longer adds 2 ms (#133, all danielrigler), and the CPU read-out lines up with the name.

## [v1.5.20] - 2026-12-19 (Bundled Firmware v1.3.83)

Everything since v1.5.16 (bundled firmware v1.3.75). Versions v1.5.17 to v1.5.19 were local test builds and were not published.

### New: on the pedal & firmware (v1.3.83)
- **DSP CPU optimization pass (PR #81, PR #113, AgenticElemental, FatherYamal):** Enables the Cortex-M7 32 KB L1 D-cache via a 4-region MPU (with clean `sdram_dcache_disable()` ROM/reset handoff), bit-exact 4-bin register-tiled `cab_ir` complex-MAC, block-level looper dispatch, and `ik129` Pitch SOLA copy + 4-lag Harmonizer tracker eliminating one-block CPU spikes. Verified on both ToneX One and full-size TONEX Pedal hardware.
- **ALT LED colour order detected automatically at power-up (#25, PeeWee2023):** Reads the LED forward-voltage fingerprint at boot so units with swapped green/blue dies display the right colours automatically. An order saved by the user's LED check still wins, and only explicit user saves ("LED2") persist.
- **More resilient Step 2 backup + probe diagnostics (#101, sturanb92):** Probes `0x00140000` with `alt=0/1`, steps down QSPI read modes automatically on unstable backup sectors, adds a 5th strictly read-only ROM IP FIFO mode (`mode=4`, bypassing FlexSPI AHB with IRQs enabled and per-sector keepalives), and surfaces `Diag: JEDEC=... size=... fw=... mode=... tried=... sr=... diff=...` in backup error details.
- **Non-blocking die temperature readout (TEMPMON):** Reads the MCU's `TEMPMON` sensor in `PING 0x41` and displays it next to the rightmost clock in matching font size; click to toggle C/F (or right-click).
- **Live level meters while tuning:** Staggers tuner and level-meter SysEx at 25 Hz so all active block meters stay live when tuning unmuted, and only Guitar In moves when muted.
- **Per-block Multiband EQ settings (#92, danielrigler):** Every EQ block keeps its own bands, level, and flags independently without mirroring across copies.
- **Optional Compressor Hiss Guard (#72, danielrigler):** Per-block flag lets you disable the compressor's `-60 dB` low-level boost pullback for full natural sustain (default ON for backwards compatibility).
- **Freeze / Feedbacker MIDI pulse & public chain query (#42, #75, buzzyc, highway11):** Pulses trigger-only PC/MMC Freeze triggers so state never sticks, and exposes read-only public SysEx `0x50 CHAIN_GET -> 0x4F CHAIN` for external controllers.
- **Reliability & safety hardening:** `flash_owner_t` ownership checks, GPIO/NAMB/`UPLOAD_COMMIT` validation, OCRAM reclamation, and stricter memory/stack gates.

### New: in the app
- **Modular free-canvas Stage View (#66, #80, mima1919-bot, robbah99):** Drag, resize (`0.5`-step snapping), combine (`Shift+drag`), scale, switch horizontal/vertical faders, toggle labels and optional inline block level meters, rename/delete/save custom layouts with Undo/Redo/Reset and unsaved-change markers, run windowed or fullscreen (`F`/`F11`), pick panels visually (`Panels` / `N` for Notes), switch setlists, and add `Tempo`, `Clock`, `CPU`, and `CPU Temp` monitor tiles.
- **Stage & Main View tuner upgrades:** `Tuner: ON (T)` / `Tuner: OFF (T)` button, green/red `Mute: ON` / `Mute: OFF` in both Main and Stage View, fixed-width note slot so sharp notes never shift the cents bar, and full-width 60 Hz Stage tuner.
- **Signal Flow Add / Delete / Undo (#82, #32, danielrigler):** `+ Add Block` inserts an empty block after the selected block (or after Input), respects visible bypassed blocks at the 16-block cap in `All` view, supports right-click/touch-hold `Delete Block`, inspector `Delete`, and `Del` key, hides only the deleted block without switching `All -> Active Only`, and supports `Ctrl+Z` / `Ctrl+Y` for add/empty/swap/delete.
- **Dynamic EQ live In/Out spectrum, drag-to-enable & +/-24 dB range (#104, #32, ikaridubwarrior-prog):** Shows live In/Out FFT spectrum behind the graph, auto-enables disabled bands when dragged, widens the display range to `+/-26 dB` (`+24`/`+12`/`0`/`-12`/`-24` labels and GR bar), and keeps drag clamping at `+/-12 dB` Static Gain.
- **Unified block headers & UI consistency sweep (#105, #106, #108, splisp, danielrigler):** Amp, Cab, and FX blocks share one top header structure, `choice_chip` styling makes interactive buttons clearer, `Output Level` naming is unified on NAM 1/NAM 2 (#108), and Merge `Pan L / R` sets hard `0 / 127` (#106).
- **Starter Pack (PR #98, FatherYamal):** Optional 16-preset TONE3000 starter setlist installer downloaded using your own TONE3000 sign-in.
- **Wired MIDI selector & DAW meter pause:** Choose wired MIDI input ports explicitly, pause 25 Hz live meter/spectrum streaming (`DAW mode`) while keeping preset editing active, and clearer USB-C vs wireless Bluetooth MIDI controller wording.
- **Prerelease-aware auto-updater (desktop & Android):** Prerelease installs now see newer RCs and final releases automatically, while stable installs stay strictly on stable releases, with monotonic Android `versionCode` mapping for `-rc.N` builds.

### Fixed
- **Input calibration mismatch (#109, mima1919-bot):** Full Backup keeps live `nam_cal` paired with its live capture, and A/B Compare resolves missing reference capture files before sending `0x59` calibration so a no-metadata capture can never inherit another capture's `+15 dB` boost.
- **TONE3000 browser first login (#110, danielrigler):** Signing in from Favorites or Download history now switches immediately to Search and focuses the query field without restarting.
- **Signal Flow extended FX type swap (#32):** Changing/swapping block types now supports all extended FX categories (`14..=18`: Acoustic, Audio Freeze, Boost/Fuzz, Feedbacker, Dynamic EQ) with `cab1_long` / `delay_fit_plan` guards and safe deferred live-pedal `0x1C -> 0x73 -> 0x1B` handling.
- **Stage View polish:** Fixed layout dropdown width loop, gated layout Save/Delete to Edit Layout mode, preserved unsaved layout drafts when switching layouts, vertically centered modal text inputs, auto-focused/selected `+ Add Item` search text, and Edit Mode double-click shortcuts.
- **MIDI Learn & UI stability:** Discrete targets ignore CC release `< 64` during MIDI Learn (#42), failed flash saves restore the previous baseline, and Rule 5 clippy checks disallow blocking WinMM MIDI open/close and unbounded `JoinHandle::join()`.

## [v1.5.16] - 2026-12-17 (Bundled Firmware v1.3.75)

### New: the full-size TONEX Pedal (#32)
- **OpenRig runs on the full-size TONEX Pedal.** Its own firmware build plays the pedal's 5 knobs, PARAMETER encoder, display, both footswitches and DIN MIDI, with the same app, presets and effects as the ToneX One. Tested on both board versions (with and without the volume chip at I2C 0x2C). Thanks AgenticElemental, balmendra-f, FatherYamal, ikaridubwarrior-prog, mikostep and PeeWee2023!
- **One click from IK's firmware.** A TONEX Pedal still on IK's firmware is found by its USB ID, and Step 1 boots OpenRig into RAM from there: nothing is written until you install. (balmendra-f)
- **Install and Restore on the TONEX Pedal.** Backup, Install and Restore Stock work as on the ToneX One, with backups kept per pedal. Footswitch B held at power-up always starts the pedal's loader mode (it's wired in hardware), so Step 1 and Restore Stock can always bring your backup back. (FatherYamal, ikaridubwarrior-prog, mikostep)
- **One OpenRig window per pedal.** Start OpenRig twice with two pedals plugged in: each window takes its own pedal (by its chip ID), shows it in its title and keeps its own presets. Every pedal also has its own USB ID now.
- **Your pedal's name everywhere.** The status bar, messages and tooltips name the pedal you connected ("ToneX Pedal connected"), and the display shows OPENRIG at start-up. (mikostep, #94)
- **Which board do you have?** The Firmware window shows a TONEX Pedal's board version.
- **Lighter 4-Tap delay on the TONEX Pedal.** Each tap reads its stretch of the delay line once per block instead of once per sample: it sounds exactly the same and leaves more room for the rest of the chain. (#103, FatherYamal)

### New
- **Knob lock on the pedal: hold ALT for 3 seconds.** It locks or unlocks the pedal's 4 knobs: the lights blink red when they lock, green when they unlock. Needs firmware v1.3.74. (Reddit, chadt927)
- **Knob Lock button on the play bar.** Next to Tuner, it reads "Knob Lock: OFF", or "Knobs Locked" in amber, so you see at a glance whether the knobs are locked. Click it to flip it; right-click it to map a key or a MIDI controller button, and each press flips it (also on the pedal alone, with the controller plugged into it).
- **The pedal shows every lock change.** Locked from the app, a MIDI button or the ALT hold: red blink; unlocked: green. A pedal that powers up locked blinks red once, so you know before you turn anything.
- **The setlist card says what Push does.** Viewing another setlist than the pedal's, the card names both and pulses, and says that an empty slot leaves the pedal's preset as it is. (#99, FatherYamal)
- **Master Volume in dB.** The Master Volume slider and the amp's volume knob show the level in dB next to the percentage (0.0 dB at noon), following the firmware's curve. (#99, FatherYamal)

### Fixed
- **FX favourites keep the whole block.** A saved favourite brings back everything the block was set to: the 4-Tap delay's taps, a delay's wet cuts, ducking and Kill Dry, a reverb's wet cuts and Shimmer interval, the Freeze's Motion, the gate's key source, EQ bands and cuts, the Dynamic EQ, tempo sync and cab mics. Before, only the type and the 4 knobs came back. Favourites saved before keep working as they were; save them again to store everything. Copy / Paste of a block now carries the taps and wet settings too. (#102, thuneau)
- **Paste is one undo step,** and the steps before it stay (it used to clear the preset's undo history). Pasting a NAM or Cab block still clears it: the history can't put back a capture or IR file.
- **Browsing another setlist leaves the pedal alone,** also for Cab mic, EQ band, 4-Tap and tempo sync edits and for Paste. Before, those reached the pedal, which was playing a preset from another setlist.
- **Dynamic EQ and Acoustic blocks have the Presets menu** too, so you can save them as favourites.
- **Install and Restore check which pedal is connected** and refuse firmware or a backup made for the other pedal.
- **Copy buttons work on Android** (the hardware report, backup error details, the updater's commands). (ikaridubwarrior-prog)
- **Clickless block switching** on and off (#96), and **smoother drawing on Windows** with fewer wake-ups while the pedal streams (#97). (AgenticElemental)

### Changed
- **Pedal Lock is now a knob lock, on or off.** ALT and the footswitch always work, and MIDI and the app still change everything. The two levels from v1.5.12 ("Knobs & ALT", "Everything") are gone; a pedal set to either is simply locked. Before, holding ALT for 3 seconds could only unlock.
- **Tooltips and labels no longer show CC numbers** ("Trails (CC 29)", "Bass (CC 15)"…). These were the pedal's internal setting numbers, not MIDI CCs a controller can send: since firmware v1.3.46 the pedal only answers MIDI you mapped. Right-click a control to map a key or MIDI control to it.

### Firmware v1.3.75
- One release build for both pedals: the ToneX One and the full-size TONEX Pedal (`TONEX_PEDAL_IK129`: PCM1863 input, MCP4451 output trim where fitted, display, PARAMETER encoder, both footswitches, DIN MIDI on LPUART8 with an IRQ ring, #91). The TONEX Pedal's test builds were v1.3.74-pedal.1 to pedal.9.
- Hardware report (SysEx 0x0E, #25): silicon revision, boot mode, non-secret fuses, GPIO levels, I2C devices on both buses, LED forward-voltage fingerprint; LED colour order per light, saved in the persist header.
- PING reports the board, its board version, its test build and the chip's unique ID (bytes 24..41).
- Parameter 44 is a knob lock: 0-42 off, 43-127 on (reported 0 / 64); a saved v1.3.70-73 level reads as on. Only the knobs are filtered (`pedal_lock_filter`); ALT and the footswitch pass through.
- Holding ALT 300 ticks (3 s) with no footswitch mode change, no learned controller button and no knob turned flips it (`pedal_lock_toggle`), reports it and saves it.
- Every change of the lock starts the cue: red on, green off, red at a locked power-up.
- MIDI map action 26 (`MM_ACT_TOGGLE_KNOB_LOCK`) flips it, by value too, and lights its controller button. Host tests in `fw/tests/test_pedal_lock.c`.

## [v1.5.15] - 2026-12-15 (Bundled Firmware v1.3.73)

### New
- **Dynamic EQ graph.** The Dynamic EQ editor shows what the bands do: a grey curve for the sound below the thresholds, a live curve for what plays right now, and a shaded area for how far each band can move. Drag a band's point left and right for its frequency and up and down for its gain, scroll on it for its width (Q), double-click for 0 dB. (#33, requested by @ikaridubwarrior-prog)

### Fixed
- **Two Dynamic EQ blocks in one preset no longer share their settings.** Each block now has its own four bands, its own live meters and its own graph. A block keeps its settings when you move it in the chain, or switch it to another effect and back. Presets saved before start with every block on the preset's settings. Needs firmware v1.3.73; with older firmware the blocks still share one setting, and the editor says so. (#79, reported by @danielrigler)

### Firmware v1.3.73
- Dynamic EQ settings per block (#79): one config and its coefficients per assignable slot (SDRAM), each preset's in SDRAM and two flash sectors at 0x102000 (`dyneq_store.c`; a save keeps flash's records for presets with unsaved edits). The preset's own setting (`DYNEQ_SLOTS`) stays: blocks without their own play it, a save sets it to the first Dynamic EQ block's in chain order (what older firmware plays). SysEx 0x57 / 0x58 / 0x4C take an optional block (without one: every block, as before), the preset dump (0x73 / 0x63) lists each Dynamic EQ block's own settings before the scalars, and the meters (0x42) add every block's band gains.

## [v1.5.14] - 2026-12-15 (Bundled Firmware v1.3.72)

### New
- **TONE3000 browser in the app.** Search, Favorites and Download history from your TONE3000 account, and the files on this computer, in one window (Amp Model menu: "TONE3000 (A2)…"). Click a tone or file to load it, Up / Down loads the next one, Left / Right moves between the lists. The one playing has a green border and a "Loaded" chip, and a spinner shows while it loads or downloads. Files that aren't A2-Lite captures are greyed out. (#67)
- **Stars and Remove for downloaded files.** Star a capture or IR in "On this computer": starred captures are listed in the Amp Model menu under Neural Capture, starred IRs under "★ Starred" in the Cab menu. Remove sends a file to the Recycle Bin (Trash on macOS / Linux).
- **Shimmer Plate reverb** (reverb type 7) with a per-preset interval: what each pass round the tank adds. Needs firmware v1.3.71 or newer; older firmware plays it as Hall. (#63)

### Improved
- **Loading a NAM capture is one undo step.** Undo loads the previous capture back, redo the new one, and your edits around it keep their order. Before, a capture load cleared the preset's undo history.
- **A/B Compare keeps each side's NAM captures.** A capture loaded while listening to B is B's; flipping back to A plays A's again.

### Fixed
- **Unsaved changes stay unsaved, also after you close the app.** Loading a NAM capture into the preset that's playing saved it straight away, and closing the app with unsaved edits forgot them, so on the next start the app took what the pedal was still playing for the saved preset. Now a capture or IR load (and Clear NAM 2) is an edit like a knob: **Save** keeps it, **Reset** loads the saved one back. Unsaved edits are kept on this computer, so after a restart the preset still shows as unsaved and the pedal gets them again (also after it was powered off). On the pedal itself, saving any preset no longer saves another preset's unsaved capture, IR, 4-Tap, tempo sync, Dynamic EQ, NAM calibration, cut or reverb settings. Needs firmware v1.3.72.
- **Duplicate and Export take the preset as it plays,** its loaded captures and IRs included (before, only the knobs and blocks). Copying a Cab block copies the IR it plays.
- **Menus:** Back closes an open menu, and a tap outside a menu only closes it, without also clicking what's under it. (#41)
- **Toolbar buttons sit on one line** (A/B and the first buttons of a row were a few pixels higher).

### Firmware v1.3.72
- A capture or IR loaded into (or an IR cleared from) the active preset marks it unsaved (`g_draft_mask`), like `SLOT_DRAFT`. A flash save keeps the saved bytes of every unsaved preset from flash: all its records (also 4-Tap, tempo, Dynamic EQ, NAM calibration, extra cuts and reverb extras, which were written as they were in RAM) and the capture and IR pool entries its saved record plays (`pool_keep.h`, `dsp_saved_slot_ranges`). The pool checksum is taken over the bytes written.

### Firmware v1.3.71
- Shimmer Plate: reverb type 7, its interval per preset (`REV_EXT_SLOTS`, `FX_SET_TONE` last byte).

## [v1.5.13] - 2026-12-15 (Bundled Firmware v1.3.70)

### Security
- **Imported presets, setlists and backups can't touch files outside OpenRig's import folder.** A specially made `.txpreset`, `.txsetlist` or `.txbackup` could create a file elsewhere in your user folder (on macOS or Linux, for example a shell startup file that runs commands), or crash the app on import. Every file a bundle carries now goes into its own folder named after its content, under a plain file name. Reported privately by Richard_G on The Gear Forum, thanks!
- **A bundle can't point a preset at another file on your computer.** On import, any capture or IR path that isn't one of the bundle's own files is dropped. Before, a crafted bundle could keep a path to any local file, and exporting that preset later copied the file into the export. On Windows, a path to a network share could make the app contact that server and reveal a fingerprint of your Windows login (the NTLM hash).
- **Exports only carry captures and IRs.** A file is embedded only if its content is a NAM capture (`.nam`, `.namb`) or a WAV IR, and a path that can't be embedded is left out instead of putting your folder names in a file you share.

## [v1.5.12] - 2026-12-15 (Bundled Firmware v1.3.70)

### New
- **Pedal Lock.** For a pedal you play only over MIDI: a new **Pedal Lock** row in the Footswitch drawer locks the pedal's own controls. **Knobs & ALT** stops the knobs and the ALT button from changing anything; **Everything** locks the footswitch too. A locked control blinks the LEDs red. To unlock on the pedal itself, hold ALT for 3 seconds (green blink). The pedal remembers the setting. To set it from a MIDI controller, right-click the row and map one of the controller's buttons to it. Needs firmware v1.3.70. (Reddit, chadt927)
- **1/16 tempo sync.** Delay times and modulation rates can follow the tempo in sixteenth notes, after 1/8t in the menu. Needs firmware v1.3.69 or newer. (#36)
- **One Controllers panel.** MIDI controllers, Bluetooth controllers and keyboard keys now live in one panel, opened from one **Controllers** button that shows what's connected ("Controllers · APC MINI (5) · BT 1 · Keys 3"). On a phone it's one Controllers row in the ⋯ menu. Before, the MIDI list could open behind the ⋯ menu, and "BT" didn't look like a button. (Gear Forum)

### Improved
- **The stock firmware backup (Firmware page, Step 2) is verified and about 4 times faster.** Some pedals have a few flash cells that read differently from one read to the next, which made the backup fail its check now and then (#31). The pedal now checks every 4 KB piece three times. If a piece still reads differently, it reads it 17 more times and keeps the value most reads agree on, then tells you how many bits were uncertain and asks whether to keep the backup. Measured on a pedal: about 1 min 20 s, down from about 5 minutes. It only reads, never writes. Needs firmware v1.3.70; older firmware backs up the old way. (#31)
- **Output modes say wet and dry.** "Stereo wet", "L wet · R dry", "Stereo dry" and "None" (were "Stereo amp" and "L amp · R dry"). "Apply USB routing:" and "Apply headphones routing:" (Global / Per preset) sit on their own line. (Gear Forum)
- **NAM calibration on two labelled lines.** "Input level: Input Cal" and "Output level: Raw / Norm / Cal". Input Cal turns on by itself when you load a capture that has an input level, and off when it has none; existing presets are unchanged. (Gear Forum)
- **Stage view groups Bass / Mid / Treble in an "EQ" frame** in the EQ block's colour, since those knobs turn the EQ block, not the capture. NAM's "EQ block ->" link now opens the EQ card. (Gear Forum)
- **Active Only hides a block that was already off when you picked it.** A block you turn off while editing it still stays on screen. (#60)

### Fixed
- **Picking a stock preset no longer shows it Unsaved.** In v1.5.11, choosing a stock preset other than the first (in the app or with the footswitch) could mark it Unsaved, depending on the order the pedal answered in. (#50, Gear Forum)
- **MIDI no longer freezes after the pedal reboots into a RAM firmware.** On Windows the app could stay "disconnected" until restarted. If Windows' MIDI driver still stops answering, the status line says so and asks you to restart OpenRig.

### Under the hood
- The Windows program file is now `openrig-tonex-one.exe` inside the build (#71). Windows MIDI input has 64 receive buffers (was 16), so long bursts of pedal replies are no longer cut short.

### Firmware v1.3.70
- Verified read-only backup: `0x2E` runs a check pass (one CRC-32 per 4 KB sector, sent as a windowed table) and `0x2F` serves each sector from two more reads that must match it; on a mismatch a 512-byte chunk is read 17 times and every bit takes the majority. Uniform chunks go as one byte. Runs from SDRAM.
- USB MIDI: the transmit-complete is taken before incoming commands are handled, so queued replies no longer wait 200 ms each or get dropped. Pipelined requests all get their replies.
- Pedal Lock: parameter 44 in OpenRig's SysEx (`SET_PARAM`; a plain CC 44 does nothing unless mapped) (0-42 off, 43-85 knobs and ALT, 86-127 everything), stored in the pedal's settings; older firmware reads it as unlocked. PARAMS now carries 31 values (14-44).

### Firmware v1.3.69
- Tempo sync division 1/16 (`TEMPO_SIXTEENTH` = 6); older firmware reads it as Free.

## [v1.5.11] - 2026-12-14 (Bundled Firmware v1.3.68)

### Fixed
- **A new setlist starts empty.** The **+** button next to the setlist menu used to fill slots 1-4 of every new setlist with the demo presets (Factory A2-Lite, Lead Boost, Ambient Stereo, Crunch Rhythm). A new setlist now has 16 empty slots, ready for your own presets. The Main Setlist on first start keeps its demo presets.

## [v1.5.10] - 2026-12-14 (Bundled Firmware v1.3.68)

### New
- **Audio Freeze sounds like a chord that keeps ringing.** Freeze no longer repeats one short snapshot, which made a fast, robotic throb. It now skips the pick attack and keeps replaying overlapping pieces of the ringing chord at an even level, the way the freeze pedals players call natural do. It also ends the "DSP CPU 127%" warning v1.5.9's freeze could cause. Install firmware v1.3.68 from the Firmware page.
- **Motion control on the Audio Freeze card.** Sets how much the frozen chord moves: 0% is still, like a held chord; 100% is lush and chorus-like, with left and right moving apart. Saved with each preset, default 25%. Presets saved with older firmware play at 25%.

### Fixed
- **Import from pedal can no longer leave a half-empty setlist.** Nothing changes until every slot has been read. If the pedal is unplugged or stops answering partway, the import stops with "Nothing was changed; your setlists are as they were" and the app reconnects. In v1.5.8 and v1.5.9 an unplug mid-import saved a half-empty setlist and reported success.
- **Import is refused during a firmware backup or install.** Before, starting one cleared the setlist and then waited forever.
- **Pedal messages during an import are no longer lost.** Level meters, auto-save notices and name changes that arrive while importing are handled once it finishes.
- **A failed automatic backup is retried.** If the full backup can't be written, the copied settings files are kept in a folder ending `_incomplete`, the app says the backup didn't finish, and it tries again next time. Failed attempts never push a good backup out of the 20 kept.

### Firmware v1.3.68
- Grain-cloud Audio Freeze: the input is always recorded (mono, 2.7 s); on trigger the last strum is found, its first 100 ms skipped, and up to 1 s of the ringing part replayed as long Hann grains at random places and times with the decay flattened. Pad ready 5 ms after the press; a new trigger crossfades over 50 ms.
- Motion (`frz_motion_cc`): 0% = 2 long waveform-aligned grains, mono; 100% = 8 short random grains, independent left/right. On the wire after `dly_duck_cc` and as `FX_SET_TONE`'s 8th byte (older apps keep the pedal's value).
- Measured on the pedal: +2 / +6 / +10% average CPU at Motion 0 / 25 / 100%, down from +12% average (+17% peak) for v1.3.67's spectral freeze.

## [v1.5.9] - 2026-12-13 (Bundled Firmware v1.3.67)

### New
- **Delay Ducking.** A new **Ducking** control on the Delay block turns the repeats down while you play and lets them bloom when you stop. Off by default, saved per preset, and marked red when changed and not saved like every other setting. Needs firmware v1.3.67. (#61)
- **Dual Delay in one click.** The 4-Tap Modulated editor has a **Dual Delay (2-Tap)** starter: two stereo taps (75% left, 100% right) with taps 3 and 4 muted. The pedal skips muted taps, so it costs about half the CPU of a full 4-tap. (#61)
- **Load several TONE3000 captures in a row.** The TONE3000 browser now stays open after a load and keeps your search. A line confirms what went where (`Loaded "…" -> 03 · Preset name · NAM 1`), the slot picker shows preset names with < / > buttons, and **Next slot after load** moves to the next slot by itself, so you can fill a setlist without reopening the browser. (#65)

### Improved
- **Audio Freeze holds a smooth, continuous sustain.** Freeze no longer repeats a short loop: it holds the chord as one steady sound, with no loop start or end to hear, widened to stereo.
- **Wider delay ranges and shorter defaults.** Feedback now goes up to 96% (Slapback up to 50%) and Mix to fully wet. Very high feedback is softly limited, so self-oscillation stays warm instead of harsh. New delays start at about 370 ms instead of almost a second. Existing presets keep their knob positions, so their Feedback and Mix land slightly higher on the new scale. (#61)
- **Stage View fits phones and tablets.** On narrow screens the top bar takes two rows with shorter labels (Exit, SETLIST ?, short footswitch names), the Notes box only shows when the preset has notes, and nothing scrolls sideways anymore. (#62)

### Firmware v1.3.67
- Audio Freeze rebuilt as a phase-locked spectral freeze: two overlapping 2048-point frames captured on trigger, peak phase-locking keeps every partial coherent, and one frame is resynthesised every 512 samples, spread across 8 slices per hop. The FFT workspace and cosine table sit in ITCM, followed by a 3-stage allpass diffuser that is cleared between freezes.
- Delay: Feedback scale 0.85 -> 0.96 (Slapback 0.35 -> 0.50), Mix scale 0.85 -> 1.00, and a tanh ceiling above 85% feedback. Default Time for most types drops to about 370 ms (Ping-Pong `p[0]` 84 -> 46), in the defaults and in `type_table.h`.
- Wet ducking per preset: one byte appended to `0x3F` (0 = Off). It follows the dry input level and lowers only the wet mix, never the feedback loop.
- 4-Tap Modulated: muted taps are dropped, the LFO is computed once per block, and integer-sample taps skip the second SDRAM read.

## [v1.5.8] - 2026-12-12 (Bundled Firmware v1.3.66)

### Improved
- **Faster startup.** Checking your stock firmware backup (a 16 MB file) and looking for the pedal in loader mode now run in the background, so the window appears straight away.
- **Import from pedal runs in the background.** Importing all presets or pulling a single slot no longer runs on the window's thread; progress shows in the status line (`Importing presets from ToneX One (3 / 16)...`).

### Fixed
- Fewer false red * marks: a type you only clicked through stays clean even after the pedal reports that type's default settings, and 4-Tap and EQ cut settings are compared by what they do, not by the order they're stored in.
- The CPU estimate no longer counts a third Mod or Rotary block that the pedal doesn't run.
- A `.nam` / `.namb` capture with broken (NaN or infinite) weights is refused with an error instead of being sent to the pedal.

### Under the hood
- On Windows, messages to the pedal no longer wait on the 15.6 ms system timer between them, and loader detection skips unrelated USB HID devices. Settings files are written through a temporary file that is cleaned up on failure. The old Android proof-of-concept was removed.

## [v1.5.7] - 2026-12-12 (Bundled Firmware v1.3.66)

### Improved
- **Stage View shows where each knob lives.** Under GAIN, BASS, MID, TREBLE and VOLUME a small label names the block each one controls: NAM 1 or Amp 1, EQ (or "EQ (off)"), Output. (#56)
- **Go from the amp to its tone controls.** The NAM 1 / Amp 1 editor has a **Tone (Bass / Mid / Treble): EQ block ->** link that opens the EQ block, where Bass, Mid and Treble live. (#56)

### Fixed
- **No click when you trigger Audio Freeze**, and nothing from the previous freeze carries over into the next one.

### Firmware v1.3.66
- Freeze analysis now works on a decimated copy in DTCM, spread over 12 blocks (decimate, coarse lag search, fine search, RMS scan). This removes the 1 ms SAI1 TX underrun on trigger. The diffuser and low-pass state are cleared between freezes.

## [v1.5.6] - 2026-12-12 (Bundled Firmware v1.3.65)

### Improved
- **Generic names for the built-in models.** The built-in amps, cabs, mics and effects now use descriptive names instead of brand and product names: "Brit Plexi '59", "Cali Dual Recto", "57 Dynamic", "Green 808 Overdrive", "Classic Manual Wah", "Optical Vibe", "Pitch Pedal" and so on. Only the names changed; the sounds and your presets stay the same. (Gear Forum #127)
- **Auditioning types stays clean.** Clicking through a block's Mode/Type options to listen no longer puts a red * on them. A type is marked only when you change one of its own settings.
- **Better layouts on tablets and foldables.** On narrow tablets and unfolded foldables, MIDI, Keys and Bluetooth move into the ⋯ menu (with a compact BT button when there's room), so nothing overlaps Undo/Redo. The bottom bar uses shorter text so its two sides don't collide. Cab mic settings stack under the speaker below 680 dp. Output rows wrap instead of running off the edge, and the 10-band EQ stays on one row with a taller curve.
- **Phone Edit pane:** the Previous / Next block bar can sit at the top or the bottom (one tap), and starts at the bottom on touch phones for easier thumb reach.
- **On Android,** the system status bar stays visible and the app keeps clear of the camera cutout, also after the app comes back from the background.

## [v1.5.5] - 2026-12-12 (Bundled Firmware v1.3.65)

### New
- **See exactly which capture is loaded.** The Amp / NAM 1 and NAM 2 editors show the full capture file name at the top, plus the TONE3000 tone and its creator when it came from the TONE3000 browser. Hovering the block in the chain shows the same. (#48)

### Fixed
- **Selecting a preset no longer marks it Unsaved** right away, including presets saved by versions before v1.4.91. (#50)
- **The active preset stays highlighted when it has unsaved edits** in the preset list. (#51, PR #57 by robbah99)
- **The chain view is no longer cut off on the right** in portrait on phones. (#52)
- **The 1/4" right output no longer loses treble.** The two balanced legs of the right channel were one sample apart, which rolled off the highs on that side. (#53)
- **More clean input headroom.** The pedal's high-headroom input converter now runs at 0 dB analog gain. Full scale stays at about +12 dBu, so captures are driven as before, but hot signals have more room before the converter clips. (#53)
- **No pop when you leave a preset that runs two NAMs in a Y-split** (one in path A, one in path B). (#58)
- **Switching the USB audio format on Windows** no longer risks hanging OpenRig while the pedal reconnects.
- The OUT card warns that Headphone Boost adds digital gain and can clip loud presets on the 1/4" out, and suggests keeping it at +0.0 dB. Without a pedal connected, the USB audio format line says to connect ToneX One. (#53)

### Firmware v1.3.65
- SAI1 slot 0 (the right channel's minus leg) is delayed by one sample so both right differential legs carry the same frame.
- AK4619VN ADC1 PGA changed from +6 dB to 0 dB (`0x44` -> `0x22`). The HDR stitch ratio was re-measured at 11.947 (+21.545 dB) and `HDR_ADC_REF_DB` is now 0.0 (about +12.3 dBu at 0 dBFS).
- On a preset change, both NAM units always take the warm-up path that seeds the DC blocker. This fixes the Y-split pop.
- The live spectrum and the backup LED pause while the pedal re-enumerates USB.

## [v1.5.4] - 2026-12-12 (Bundled Firmware v1.3.64)

### Fixed
- **Dynamic EQ fixes.** It shows as "Dynamic EQ" in the Type menu instead of "FX Block", starts from the right defaults (Amount 100%, Level 0 dB, Threshold 0 dB), keeps its band settings through Copy / Paste, and counts in the CPU estimate.

## [v1.5.3] - 2026-12-12 (Bundled Firmware v1.3.64)

### Fixed
- The NAM calibration row (Input Cal, Output: Raw / Norm / Cal) lines up on one line again.

## [v1.5.2] - 2026-12-12 (Bundled Firmware v1.3.64)

### Fixed
- **Firmware steps and Run Installed on Windows no longer risk hanging OpenRig when the pedal reboots.** OpenRig now closes its MIDI connection in a safe order, off the window's thread, while the pedal waits before dropping off USB. It also stops trying to reconnect while the pedal is rebooting or loading in Step 1.
- If the USB MIDI connection drops before a flash write starts, the message now says that nothing on the pedal was changed, and to replug USB-C or reopen OpenRig and try again.

### Firmware v1.3.64
- Reboot to loader, Run Installed and Restore Stock keep USB connected and quiet for 350 ms before detaching, so Windows can close its MIDI handles first.

## [v1.5.1] - 2026-12-12 (Bundled Firmware v1.3.63)

### Fixed
- **Saving on the pedal is more robust.** The firmware could run short of stack memory while saving presets or settings to flash; v1.3.63 frees that memory. Install it from the Firmware page.

### Firmware v1.3.63
- Moved large buffers out of DTCM to protect the stack during flash saves: one shared 48-frame audio buffer for the main loop and the save path, the persist sector staging buffer in `.usbdma`, and the two 4 KB QSPI scratch/verify buffers in SDRAM.
- The build now fails if DTCM stack headroom is below 12 KB.

## [v1.5.0] - 2026-12-12 (Bundled Firmware v1.3.62)

### New
- **Pull or push a single preset.** Right-click any preset in the list for **Pull Slot from Pedal…** (replaces that slot with what's on the pedal, including its NAM capture and cab IR, after you confirm) and **Push Slot to Pedal** (sends just that preset). (#45)

### Improved
- **Pull from Pedal asks first.** Before pulling the pedal's 16 presets, OpenRig asks whether to overwrite your current setlist in place or import them as a new setlist. (#45)
- **On Android, more Bluetooth MIDI foot controllers are found,** including the M-Vave Chocolate Plus and others that announce themselves with their own maker ID. Standard BLE MIDI devices are listed first. (#43)
- **Touch screens: dragging and the block menu no longer get in each other's way.** Holding a block picks it up for reordering; its menu opens only if you keep holding still for about 0.8 s, and small finger tremor doesn't cancel that. Moving further starts the drag and cancels the menu. (#41)

## [v1.4.99] - 2026-12-12 (Bundled Firmware v1.3.62)

### New
- **NAM calibration from the capture's own data.** Each NAM block has an **Input Cal** switch, which matches the capture's recorded input level to the ToneX One's +12 dBu input, and an **Output** choice: **Raw**, **Norm** (loudness normalised to -18 LUFS) or **Cal** (the capture's recorded output level). The amount applied is shown in dB. This runs as its own gain stage, so your Input Gain and Block Level knobs stay where you set them. Saved per preset, for NAM 1 and NAM 2. This replaces Auto-Level Match.
- **Every EQ block has its own Low Cut and High Cut.** With more than one EQ block in a preset, each one now keeps its own cuts and slopes instead of sharing one pair.

### Improved
- **Whammy sweeps smoothly.** The Pitch Shift Whammy is now continuous from -12 to +12 semitones (shown to 0.1 st) and glides between positions, so an expression pedal sweeps it smoothly instead of in semitone steps.
- **Clearer reverbs.** Every reverb type gets a short natural pre-delay (8 to 20 ms), so your pick attack stays clear in front of the tail, and the wet level was trimmed so reverbs sit more transparently behind the dry signal.
- **Steeper delay and reverb cuts.** Wet Low Cut and Wet High Cut are now 12 dB/oct instead of 6 dB/oct.

### Firmware v1.3.62
- SysEx `0x59` / `0x5A` set and read the per-block NAM calibration of a slot or the live preset (answer `0x4D`). `0x5B` / `0x5C` set and read the per-EQ-block cuts (answer `0x4E`). Both are stored per slot in the persisted pool, and older flash falls back to Raw / Off and no extra cuts.
- Up to 3 EQ blocks beyond the primary EQ get their own Low / High Cut records. The primary EQ keeps its old storage, so older presets and backups still work.
- Delay and reverb wet cuts are now 2nd-order Butterworth (Q 0.707) instead of one-pole.
- Reverb: per-type pre-delay (Hall 18 ms, Studio Plate 15 ms, Cloud 20 ms), max wet mix 0.78 -> 0.72, lower plate output gain.
- Whammy (Pitch model 4): centre-anchored curve (0 = -12, 64 = 0, 127 = +12 st) with about 16 ms slew.

## [v1.4.98] - 2026-12-12 (Bundled Firmware v1.3.61)

### New
- **Dynamic EQ.** A new effect type for the end of the chain: up to 4 bands, each of which cuts (or lifts) its frequency range only while that range gets too loud. Use it to tighten palm mutes, tame a resonance or calm fizz without dulling the rest. Each band has Frequency, Q, Static Gain, Dynamic Range, Threshold, Knee, Attack and Release, plus a live meter of how much it's working right now. Three starters to begin from: **Palm-Mute Low Tighten**, **Cab Fizz Tame** and **Midrange Resonance**. The block's own knobs set Amount (how much of each band's range is used), output Level and a Threshold shift for all bands together. Saved per preset. Needs firmware v1.3.61. (#33, DSP by ikaridubwarrior-prog)

### Improved
- **Feedbacker uses less CPU.** Its pitch tracking now does lighter, less frequent work when the tuner isn't open, and stops early once it has found the note. (#42)
- **Smoother Audio Freeze sustain.** Freeze picks a loop length that lines up with the waveform, evens out the decay across the loop, and smooths the seams, so the held sound pulses less. (#42)
- **Quieter status bar.** Notices in the bottom bar disappear after 5 seconds and have an × to close them right away. Connecting a Bluetooth controller no longer posts a notice.

### Firmware v1.3.61
- New effect category `FXCAT_EXT`, sub-model 0 = Dynamic EQ. Each band is a constant-peak band-pass that both detects the level and applies the gain change, with the band's gain gliding over each 48-sample block. Each preset stores its own band settings (34 B per slot); flash saved by older firmware uses the built-in defaults.
- SysEx `0x57` / `0x58` set and read a slot's or the live preset's Dynamic EQ (answer `0x4C`). Meters carry each band's live gain.
- Freeze: two double-buffered capture rings swapped on trigger (no copy), a correlation search for the loop length (about 179 to 221 ms), an 8-segment level flattening, and a 4-stage allpass diffuser.
- Tuner YIN: when only Feedbacker is tracking, it computes 4 lags per block every 60 ms (the open tuner uses 14 every 35 ms) and stops at the first valley.

## [v1.4.97] - 2026-12-12 (Bundled Firmware v1.3.60)

### New
- **Choose which MIDI controllers OpenRig uses.** The MIDI menu lists the MIDI devices on your computer with a checkbox each. Uncheck one to ignore it: OpenRig leaves it closed (free for your DAW or other apps) and remembers that across restarts. Each device shows Active or Ignored, unplugged ignored devices stay listed with an × to forget them, and **Allow all** brings every device back. Controllers plugged into the pedal's own USB port are handled by the pedal and aren't affected. (#37)

## [v1.4.96] - 2026-12-12 (Bundled Firmware v1.3.60)

Published on GitHub. v1.4.91 to v1.4.95 were local test builds rolled into this release.

### New on the pedal (firmware v1.3.58 - v1.3.60)
- **Global Output Limiter** (firmware v1.3.60, #46). Optional transparent stereo-linked peak limiter running right after Master Volume and trails sum across all 16 presets without using an FX slot (~0.08% CPU, fast transparent attack, 2 ms peak hold, smooth release). Toggle it globally on the **OUTPUT** card, dial the ceiling from `-12.7` to `0.0 dBFS` in `0.1 dB` steps (persisted in flash), and watch the live Gain Reduction (GR) meter.
- **Persistent Push to Pedal and full pedal-to-PC capture/IR readback** (firmware v1.3.60, #45). Push to Pedal now flushes pushed presets and assets to QSPI flash (and clearly reports flash save vs RAM-only boot). Pull from Pedal now reads compiled NAM A2-Lite captures (`.namb`), Cab IRs (`.wav`), and stored asset names directly off the pedal into content-deduplicated local files under `imported/` so switching computers or tablets brings your actual tones along.
- **+12.0 dBu asymmetric Dual-ADC HDR and Short-Delay ADC** (firmware v1.3.58). Raises ADC1 analog PGA by +6 dB while keeping ADC2 at 0 dB for ~+6 dB cleaner low-level noise floor and exact industry-standard `+12.0 dBu` headroom at `0 dB` Input Trim (zero hard-clipping on hot humbuckers, flat within +/-0.003 dB across 200 Hz - 20 kHz), plus Short-Delay Sharp Roll-off ADC filtering (-0.29 ms latency, zero pre-ringing) and an Input Trim calibration helper note on the **INPUT** card.
- **Per-block output level meters and live SHA-256 verify progress** (firmware v1.3.59). Every active effect block streams its post-block output peak to the signal chain tiles so you can immediately spot hot or clipping blocks, full-chip Backup and Restore verification reports live pass 1/2 percentage progress, and flash/backup progress uses quiet steady DC LEDs (#31).

### New in the app
- **Standalone Bluetooth LE MIDI modal with live signal bars.** Open Bluetooth directly from the top bar, MIDI menu, or touch `...` More sheet (centered modal on desktop, bottom sheet with 40 pt Close button and Android Back dismissal on touch), with live 4-bar BLE RSSI signal quality indicators and automatic reconnect across rotated phone BLE addresses and GATT server restarts.
- **Browse-first setlists, Push unsaved-draft guard, and reliable in-session drafts.** Switching the setlist dropdown previews that setlist in OpenRig without automatically overwriting the connected pedal (showing an amber banner with Push to Pedal / Switch back). Pushing checks for unsaved drafts before replacing the pedal's 16 slots, and unsaved edits now survive preset switches reliably during a session.
- **Active block inline VU meters and `Ctrl + Scroll` UI zoom.** Active signal chain blocks show inline output level bars matching Guitar In and Output (replacing the drag-grip dots), and `Ctrl + Scroll` zooms the UI in 10% steps.
- **Local clock (`HH:MM`) and battery indicator.** Shows local time and device battery percentage / charging status in the status bar, upright tablet app bar, phone `...` sheet, and fullscreen Stage View (automatically hidden on AC-only desktops).
- **Clean Android APK naming and Android build instructions** (#44). Android builds now ship as `OpenRig-for-ToneX-One-vX.Y.Z.apk` matching desktop naming 1-to-1, and `README.md` now includes Android build instructions alongside Windows, macOS, and Linux.

### Fixed
- **Crisp Android font rendering on Mali / MediaTek GPUs** (#38). Patched `egui_glow` GLES shaders to use `precision highp float` when supported, eliminating glyph clipping and stray vertical slivers across high-DPI font atlases.
- **Smooth touch scrolling and hold-to-drag chain reordering on Android** (#41). Swiping anywhere on the signal chain now scrolls smoothly on phones and tablets; holding a block for ~320 ms arms drag-to-reorder cleanly.
- **Android TONE3000 sheet width, Back dismissal, and post-sign-in DNS retry** (#40). Clamped the TONE3000 modal width on portrait phones, wired Android Back to dismiss it cleanly, and added automatic DNS retry after returning from browser OAuth on Samsung One UI / Android.
- **Foldable and narrow tablet layout polish.** Fixed dimmed-scrim z-order when reopening sheets/drawers, wrapped Amp/Cab headers on narrow tablets, aligned setlist `[...]` / `[+]` and `[A/B]` + `[x]` buttons, decluttered narrow touch top bars, added `< Prev` / `Next >` block stepping in phone Edit view, and fixed false unsaved flags on Main Setlist slots.
- **Android microphone permission prompt and AAudio mirror routing.** Fixed the "Allow microphone" button doing nothing (now runs on Android's UI thread and reports any errors), switched USB capture to `UNPROCESSED` (avoiding voice-call audio routing hijacks), opened Bluetooth outputs in Shared Standard mode, verified AAudio output device IDs with automatic fallback when Android misroutes speaker/BT output onto USB, and updated Output card labels to be device-agnostic.
- **Step 2 stock backup guard and multi-device firmware upgrades.** Prevented dumping an already-installed OpenRig flash chip as a fake stock backup, unlocked Step 3 OpenRig-to-OpenRig firmware upgrades on second devices without requiring a local 16 MB stock `.bin`, and changed Step 2 to a quiet `OPTIONAL (UPGRADE)` badge when OpenRig is already in flash (first-time installs over stock IK firmware still strictly require a verified stock backup).
- **Honest pedal capture/IR names and Push safety** (#45). Pulled slots show their stored capture name or `"Loaded on pedal"` instead of `"Factory A2-Lite"`, and Push never overwrites custom pedal slots with Slot 0 when no local capture path is attached.
- **Zoom-safe window size persistence.** Fixed window geometry growing across restarts when using non-100% UI zoom.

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
