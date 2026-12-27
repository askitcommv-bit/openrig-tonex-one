# TONEX ONE+ Opt-In Dual-Role CYBT-343026-01 BLE-MIDI Central Firmware

This directory contains clean-room C firmware and build tooling for the **CYBT-343026-01 (`CYW20706A2`)** Bluetooth module inside the **IK Multimedia TONEX ONE+**, enabling **direct standalone wireless BLE-MIDI foot-controller support** (e.g., M-VAVE Chocolate, WIDI, AIRSTEP, standard BLE-MIDI pedals) alongside the **OpenRig desktop/mobile GATT bridge** with no computer, phone, or external USB host dongle in the loop.

---

## Why This Is Source-Only and Opt-In

Official OpenRig builds and releases **do not build, require, or ship** `openrig_cybt.hcd`:

- Compiling a `CYW20706A2` `.hcd` image links against Infineon's public ModusToolbox BT SDK static libraries (`20706A2`) and packs the image with Infineon's `cgs` utility (`btsdk-tools`).
- Infineon's SDK license allows developers to download and build locally, but does **not** permit redistributing compiled Infineon SDK binaries inside an open-source repository or release asset.
- Therefore:
  - **Default builds** (`build_and_boot.py --board tonex-one-plus` and `cargo build`) compile **zero** BLE-MIDI Central code into `tonex_one_plus.{bin,cold.bin}` or `openrig-tonex-one` and keep the TONEX ONE+ strictly on IK's untouched stock CYBT BLE FW v2.0.2.
  - **Local opt-in builds** let any user clone Infineon's public repos under Infineon's terms, build `openrig_cybt.hcd` locally, and enable `--cybt-central` / `--features cybt-ble-central` without dirtying any git-tracked firmware binaries.

All locally built opt-in outputs (`openrig_cybt.hcd`, `tonex_one_plus_cybt.{bin,cold.bin}`, `cybt/_build/`) are listed in the repository `.gitignore` so they cannot be committed accidentally.

---

## Safety Guarantees (Strictly RAM-Only, Never Touches CYBT SFLASH)

The CYBT-343026-01's internal SFLASH holds IK Multimedia's factory Bluetooth firmware (`v2.0.2`). **This toolchain never erases or writes CYBT SFLASH:**

- `build_cybt.py` builds with `DIRECT_LOAD=1` and `DLConfigTargeting:RAM runtime`, emitting only `0xFC4C` (`WRITE_RAM` below `0x01000000`) records and a single final `0xFC4E` (`LAUNCH_RAM` below `0x01000000` or the `0xFFFFFFFF` ROM default-entry sentinel) record.
- **Four independent runtime/build auditors** reject any `.hcd` containing any non-RAM write range or any other HCI opcode (such as SFLASH erase/program):
  1. `tonex-one/nam-a2/fw/cybt/build_cybt.py` (`audit_hcd`) at build time.
  2. `tonex-one/nam-a2/fw/build_and_boot.py` (`_audit_cybt_hcd`) and `tonex-sdp` (`audit_cybt_hcd_ram_only`) before SDP RAM boot.
  3. `pod-midi::tonex_flash` (`audit_cybt_hcd_ram_only`) before building a Step 3 QSPI flash image.
  4. `tonex-one/nam-a2/fw/bt_cybt.c` (`bt_hcd_validate_cold`, plus IEEE CRC-32 check) on the pedal itself before putting CYBT into ROM HCI download mode.
- **Automatic stock fallback:** If no valid `.hcd` is staged in OCRAM/QSPI, or if CYBT ROM download fails after 2 retries, `bt_cybt.c` automatically falls back to booting IK's factory CYBT BLE FW v2.0.2 over `LPUART3`/`LPUART7`.
- Power cycling back into stock IK firmware (or running Step 2 Restore Stock) always returns the CYBT module untouched to factory Bluetooth.

---

## What It Does (Simultaneous Dual-Role)

1. **BLE-MIDI Central (Direct Foot Controller Link):**
   - Active-scans (with duty cycling while idle) for:
     - Standard **BLE-MIDI 1.0** service UUID `03B80E5A-EDE8-4B33-A751-6CE34EC4C700`
     - **M-VAVE / Sinco** and common BLE-MIDI controllers that omit the standard BLE-MIDI UUID from primary advertising packets (Sinco service UUID `75F2370B-B752-4C38-92F0-D9D7F4FB984B`, manufacturer data tag `"sinco"`, or firmware scanner name keywords `footctrl`, `chocolate`, `m-vave`, `mvave`, `cuvave`, `sinco`, `midi`, `airstep`, `xsonic`, `widi`, `blueboard`, `ampero`, `fs-1-wl`, `openrig`, excluding `"tonex"` so another pedal is never mistaken for a controller)
   - Connects directly, discovers the BLE-MIDI I/O characteristic (`7772E5DB-3868-4112-A1A9-F2669D106BF3`), enables notifications, decodes BLE-MIDI 1.0 timestamped packets (including running status and MMC), and forwards raw MIDI straight into OpenRig's on-pedal controller path (`on_controller_midi`).
   - Triggers the pedal's **3-blink blue ALT ready cue** on connect, supports **ALT + controller button** preset learning on the pedal, and runs the same **64-entry onboard flash MIDI map** as USB Host controllers.
   - Reconnects automatically when the controller or pedal is power-cycled.
   - **Outbound LED feedback:** allowlisted for bidirectional controllers (`widi` / `openrig`) and suppressed by default for RX-only controllers (such as M-VAVE Chocolate) to prevent GATT write congestion or link drops.
2. **OpenRig App GATT Peripheral (Simultaneous):**
   - Advertises `ToneX One+ <UID4> (Data)` (MAC prefix `D0:4F:52` + chip UID) with service `19438AC1-3F08-4E1A-86B8-8B4E9B6D0DB5` (write `9A47E9D3`, notify `7C600189`) up to 247-byte MTU, carrying native OpenRig SysEx and live meters concurrently with an active foot controller.

---

## Step-by-Step Local Build Guide

### Prerequisites

- **ARM GCC toolchain:** `arm-none-eabi-gcc` on `PATH` (or `ARM_GCC_BASE` set, or PlatformIO's `toolchain-gccarmnoneeabi`)
- **Python 3** (plus `hidapi` and `pyserial` if using `build_and_boot.py` for direct RAM boot)
- **Perl** (`perl` on `PATH`, or Git for Windows' `C:\Program Files\Git\usr\bin\perl.exe`)
- **Rust stable toolchain** (only needed if building the desktop OpenRig app with `--features cybt-ble-central`)

### 1. Clone Infineon's Public ModusToolbox BT SDK Repos

Create a local SDK directory **outside** this repository (for example `~/cybt_sdk`) and clone the four required public Infineon repositories at the tested tags:

```bash
mkdir -p ~/cybt_sdk && cd ~/cybt_sdk
git clone --depth 1 --branch release-v4.9.5 https://github.com/Infineon/20706A2.git
git clone --depth 1 --branch release-v4.7.0 https://github.com/Infineon/TARGET_CYBT-343026-EVAL.git
git clone --depth 1 --branch release-v4.9.3 https://github.com/Infineon/btsdk-include.git
git clone --depth 1 --branch release-v3.3.0 https://github.com/Infineon/btsdk-tools.git
```

*(Note: `build_cybt.py` patches a temporary copy of `20703A2_wiced_uart.cgs` during build to disable 2-pin/3-pin Wi-Fi coexistence on the TONEX ONE+ PCB so floating coex pins never mute the 2.4 GHz radio. Your SDK checkout is not modified.)*

### 2. Build the RAM-Only CYBT Firmware (`openrig_cybt.hcd`)

From the root of the OpenRig repository:

```bash
python tonex-one/nam-a2/fw/cybt/build_cybt.py --sdk-dir ~/cybt_sdk
```

*(Or set `CYBT_SDK_DIR=~/cybt_sdk` and omit `--sdk-dir`.)*

This compiles `openrig_cybt.c` + `app_bt_cfg.c`, packs the RAM-only HCD, verifies every record is strictly `0xFC4C` (RAM `< 0x01000000`) + 1 final `0xFC4E` (`LAUNCH_RAM` `< 0x01000000` or `0xFFFFFFFF` ROM default-entry sentinel), and writes the gitignored output to:

```text
tonex-one/software/assets/firmware/openrig_cybt.hcd
```

### 3A. Quick RAM-Only Test Boot on TONEX ONE+ (Zero Flash Writes)

Build the opt-in `--cybt-central` i.MX RT1061 firmware and boot both images straight into volatile RAM via NXP SDP:

```bash
python tonex-one/nam-a2/fw/build_and_boot.py --board tonex-one-plus --cybt-central
```

To verify stock IK BLE fallback on the exact same build without staging the `.hcd`, set `OPENRIG_CYBT_STOCK=1`.

### 3B. Build the Desktop App with Opt-In Bundling (Step 1 RAM Boot & Step 3 QSPI Install)

1. Build and stage the opt-in i.MX RT1061 firmware into gitignored `tonex_one_plus_cybt.{bin,cold.bin}`:

   ```bash
   python tonex-one/nam-a2/fw/build_and_boot.py --board tonex-one-plus --cybt-central --build-only
   ```

2. Build (or test) the desktop app with `--features cybt-ble-central`:

   ```bash
   cd tonex-one/software
   cargo build --release -p tonex-one-software --features cybt-ble-central
   ```

   *(Optional verification: `cargo test --locked -p tonex-sdp -p tonex-one-software --features cybt-ble-central`)*

`tonex-sdp/build.rs` verifies that all three gitignored artifacts (`openrig_cybt.hcd`, `tonex_one_plus_cybt.bin`, `tonex_one_plus_cybt.cold.bin`) exist and that `tonex_one_plus_cybt.cold.bin` contains the `OR_CYBT_CENTRAL` compile marker, preventing any accidental mismatch with stock-BLE firmware.

With this locally built app:
- **Step 1 (Run in RAM)** stages `openrig_cybt.hcd` into OCRAM `0x2020_8000` (zero flash writes).
- **Step 3 (Install to Flash)** writes a `512 KB` QSPI boot image (`0x00_0000..0x07_FFFF`) containing the audited `BDCH` header + `.hcd` in the `96 KB` slot at `0x06_8000..0x07_FFFF` (well below persisted preset storage at `0x10_0000`), so the TONEX ONE+ boots directly into dual-role BLE-MIDI Central standalone on 9 V DC or USB wall power with no PC involved.

---

## Standalone Setup (Mapping Your BLE Foot Controller)

OpenRig `v1.3.46+` has no hardcoded default PC/CC actions; unmapped controllers do nothing until mapped into the pedal's onboard flash table:

1. Connect the TONEX ONE+ to your PC via **USB-C** (with installed Step 3 firmware).
2. Map presets/controls on the **wired/pedal map** (for example: **MIDI pill -> Quick setup -> Map presets to Program Change 0-15** (channel 1) -> **Apply**). Wait for the status bar to confirm the mappings synced to pedal onboard memory.
   *(Note: mappings learned while a Bluetooth controller is connected to the PC app stay app-only and are not written to the pedal.)*
3. Alternatively, once your BLE controller connects standalone (ALT LED blinks blue 3 times), you can bind any preset directly on the pedal by selecting a preset, holding **ALT**, and pressing the desired footswitch button.
4. Unplug USB-C and power the TONEX ONE+ from 9 V DC (or a USB wall adapter). Turn on your BLE-MIDI foot controller; the pedal connects automatically within a couple of seconds.

---

## Hardware & RF Notes (Metal Enclosures / M-VAVE Chocolate)

Bench RF walk-tests with the TONEX ONE+ and an original **M-VAVE Chocolate (`Chocolate V07`)** uncovered a physical RF bottleneck worth knowing up front:

- Both the TONEX ONE+ and the M-VAVE Chocolate have **all-metal enclosures**. On the M-VAVE Chocolate, the PCB meander trace antenna (`U1`) sits right behind the solid metal bottom plate with almost no clearance.
- Sealed in stock metal-on-metal enclosures, two low-power embedded BLE modules can see `-85` to `-95 dBm` RSSI with severe multipath fades even at 6 inches (phones and laptops mask this with larger antennas and higher-sensitivity front-ends).
- **Verified fix:** Replacing the M-VAVE Chocolate's metal bottom cover with a **3D-printed (PLA/PETG) or other non-metallic bottom cover** immediately eliminates the enclosure shielding and yields reliable floor-to-desk range.

---

## Architecture Reference (For Future Contributors)

### Hardware Pinout & Boot Strapping (`bt_cybt.c`)

| i.MX RT1061 Pin | Function | Role in RAM-Only HCD Boot |
|---|---|---|
| `GPIO_B0_07` | CYBT VDDIN P-FET (active-LOW) | Cut to Hi-Z (60 ms off) before every cycle; all UART/strap pins set Hi-Z first to prevent ESD back-powering |
| `GPIO_B1_02` | CYBT `XRES` (active-LOW) | Held LOW across power ramp, released Hi-Z to start ROM HCI download mode |
| `GPIO_B1_12` | CYBT Recovery / Download strap | Held LOW across `XRES` release (20 ms latch), then released Hi-Z |
| `GPIO_SD_B1_06` | CYBT HCI `UART_RTS` (input) | Active-LOW = CYBT ready to receive; strictly honored in TX pump |
| `GPIO_SD_B1_07` | CYBT HCI `UART_CTS` (output) | Held LOW across `XRES` release; raised above 768 B RX ring fill for backpressure |
| `GPIO_SD_B1_08` / `09` | `LPUART7` TX / RX | `115,200` bps (`114,942`) during ROM HCI `.hcd` download, then `919,540` bps (`0.22%` from `921,600`) for multiplexed runtime frames |

### Memory Map (`sdram.h`, `tonex_flash.rs`)

- **SDP RAM-boot staging (OCRAM2):** `0x2020_8000..0x2021_FFFF` (`96 KB` max: 16-byte header `[magic="BDCH", len, crc32, 0]` + `.hcd`). Copied to SDRAM inside `sdram_init()` before `dsp_init()` claims FXRAM at `0x2020_0000`.
- **QSPI Flash slot (Step 3):** `0x06_8000..0x07_FFFF` (`96 KB`, right after the `256 KB` `.cold.bin` at `0x02_8000..0x06_7FFF`). Total installed boot image grows from `416 KB` (`0x6_8000`) to `512 KB` (`0x8_0000`), leaving `512 KB` of margin before persisted presets at `0x10_0000`.

### Multiplexed `LPUART7` Frame Format (`bt_cybt.c` <-> `openrig_cybt.c`)

```text
[0xAA, 0x55, channel, len_lo, len_hi, payload[len]]   (len <= 252)
```

- `0x01` (`CH_APP_DATA`): Raw OpenRig App GATT peripheral byte stream (bidirectional)
- `0x02` (`CH_CTRL_MIDI`): Decoded raw MIDI messages from/to the connected BLE-MIDI controller
- `0x03` (`CH_CONTROL`): Host->CYBT commands (`0x01 SET_CONFIG`, `0x02 CTRL_SCAN_MODE`, `0x03 CTRL_CONNECT`, `0x04 CTRL_DISCONNECT`, `0x05 PING`, `0x06 RADAR_SCAN`) and CYBT->Host events (`0x80 READY`, `0x81 APP_STATE`, `0x82 CTRL_STATE`, `0x83 APP_FLOW`, `0x84 CTRL_DIAG`, `0x85 RADAR_ENTRY`)

### On-Device Diagnostics (`0x6B 0x0B` SysEx, Editor Role Over USB Only)

When compiled with `-DTONEX_ONE_PLUS_BLE_CENTRAL`, `main.c` exposes diagnostic/control subcommand `0x0B` under `0x6B` (`SYSEX_V16_CMD`, enforced to editor role over USB only):

| Request | Action |
|---|---|
| `F0 7D 4E 32 6B 0B 00 F7` | Read 7-bit-packed `bt_cybt_get_diag` telemetry (mode, state machine, app/ctrl link state, BDA, 16-byte CYBT counters, radar count, controller name) |
| `F0 7D 4E 32 6B 0B 01 F7` | Clear connect cooldowns and trigger a fresh BLE radar scan |
| `F0 7D 4E 32 6B 0B 02 <idx> F7` | Read 7-bit-packed radar entry `<idx>` (`addr_type`, `bda[6]`, `rssi`, `flags`, `name`) |
| `F0 7D 4E 32 6B 0B 03 F7` | Send `CTL_PING` to CYBT (refreshes `EVT_CTRL_DIAG` telemetry) |
