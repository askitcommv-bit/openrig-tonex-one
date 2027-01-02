//! Native USB HID FastSDP RAM bootloader for the ToneX One and the full-size TONEX Pedal (no UI:
//! the app's firmware view drives it from `app/src/sdp.rs`). Both pedals use the same chip, ROM
//! loader and RAM addresses; only the firmware image differs ([`FirmwareImage`]).
//!
//! Speaks NXP i.MX RT106x Serial Download Protocol (VID 0x1FC9, PID 0x0135) with zero external
//! tools: the commands live once in `protocol.rs`, over a per-OS HID transport in `transport/`
//! (Windows hid.dll, Linux hidraw, macOS IOKit, Android USB host through `openrig-usb`).
//!
//! SAFETY: Only ever uploads to volatile OCRAM (`0x2022_0000` & `0x2027_D000`) and jumps.
//! Zero QSPI flash or OTP fuse writes!

#[cfg(target_os = "macos")]
mod iokit;
#[cfg(windows)]
mod setupdi;
mod protocol;
pub mod stock;
pub mod units;
mod transport;

use anyhow::{bail, Result};
use protocol::Sdp;
use std::time::{Duration, Instant};

pub const SDP_VID: u16 = 0x1FC9;
pub const SDP_PID: u16 = 0x0135;

pub const FW_BASE_ADDR: u32 = 0x2022_0000;
pub const NAMB_ADDR: u32 = 0x2027_D000;
/// Shared RAM-boot cold staging start across all 3 boards (fw/cold.h COLD_STAGING_ADDR, v1.4.45+):
/// reclaims NOLOAD `.usbdma` (0x2024_2000..0x2024_7FFF, untouched until codec_init/usb_role_init)
/// plus OCRAM2 preset pools (0x2024_8000..0x2027_BFFF), giving +24 KB staging headroom.
pub const COLD_STAGING_ADDR: u32 = 0x2024_2000;
/// Where a RAM boot parks the cold blob, and the word after it that tells the firmware it's there.
const COLD_PRELOAD_FLAG_ADDR: u32 = 0x2027_C020;
/// Maximum cold blob size for a RAM boot (`0x2027_C020 - 0x2024_2000` = 237,600 B = 0x3A020).
pub const COLD_STAGING_MAX: usize = (COLD_PRELOAD_FLAG_ADDR - COLD_STAGING_ADDR) as usize;
/// The cold blob's 256 KB flash slot (fw/cold.h COLD_FLASH_MAX): the firmware never copies more.
const COLD_FLASH_MAX: usize = 0x4_0000;
/// Boot-only OCRAM2 staging window for RAM-only CYW20706A2 dual-role BLE firmware (.hcd).
const CYBT_HCD_STAGING_ADDR: u32 = 0x2020_8000;
const CYBT_HCD_STAGING_MAX: usize = 0x1_8000;
const CYBT_HCD_MAGIC: u32 = 0x4843_4442; // "BDCH"
/// OCRAM image must stay inside this window (fw link_fw.ld; v1.3.53+ uses its whole 136 KB flash
/// slot). Past it is the USB DMA region.
const OCRAM_IMAGE_MAX: usize = 0x2_2000;
/// The version of all pedals' firmware.
pub const BUNDLED_FW_VER: (u8, u8, u8) = (1, 4, 46);
pub const BUNDLED_FW_VERSION: &str = "v1.4.46";

/// Compiled ToneX One Open Firmware binary (`nam-a2/fw/build/tonex_nam_a2.bin`) bundled in RAM.
pub const BUNDLED_FW_BIN: &[u8] = include_bytes!("../../../assets/firmware/tonex_nam_a2.bin");
/// SDRAM cold-code blob (`nam-a2/fw/build/tonex_nam_a2.cold.bin`), staged in OCRAM on RAM boot
/// and written to QSPI `0x2_8000` on Step 3 install so cold flash boots load it directly via AHB.
pub const BUNDLED_COLD_BIN: &[u8] = include_bytes!("../../../assets/firmware/tonex_nam_a2.cold.bin");
/// Default NAM A2-Lite capture weights loaded into OCRAM alongside the firmware.
pub const BUNDLED_NAMB_BIN: &[u8] = include_bytes!("../../../assets/firmware/a2lite.namb");
/// NXP i.MX RT1061 XIP ARM Thumb RAM-copy boot stub (`nam-a2/fw/build/boot_stub.bin`).
pub const BUNDLED_BOOT_STUB: &[u8] = include_bytes!("../../../assets/firmware/boot_stub.bin");

/// One pedal's bundled Open Firmware, as a RAM boot loads it.
#[derive(Debug, Clone, Copy)]
pub struct FirmwareImage {
    /// The pedal it is built for, in messages ("ToneX One", "ToneX Pedal").
    pub pedal: &'static str,
    /// The firmware version it reports (PING bytes 5, 6, 21); the app enables features by it.
    pub ver: (u8, u8, u8),
    /// The board's own test build on top of `ver` (PING byte 24): 0 = a regular release.
    pub board_build: u8,
    /// Its label: "v1.3.73", "v1.3.74-pedal.1".
    pub version: &'static str,
    /// OCRAM image (IVT added at boot).
    pub fw_bin: &'static [u8],
    /// SDRAM cold code, parked in OCRAM staging; the firmware copies it after SEMC init.
    pub cold_bin: &'static [u8],
    /// Default NAM A2-Lite weights.
    pub namb_bin: &'static [u8],
    /// Optional RAM-only CYW20706A2 dual-role BLE firmware (`.hcd`), staged to `0x2020_8000` on
    /// RAM boot and written to QSPI `0x6_8000` on Step 3 install (never flashed to CYBT SFLASH).
    /// `None` in default builds; populated when compiled with `--features cybt-ble-central`.
    pub cybt_hcd: Option<&'static [u8]>,
    /// Where a RAM boot parks `cold_bin` (fw/cold.h COLD_STAGING_ADDR of the build it came from).
    pub cold_staging: u32,
}

impl FirmwareImage {
    /// The firmware's COLD_STAGING_MAX: up to the preload flag, which sits inside the pool (#32),
    /// and never past the flash slot.
    pub const fn cold_staging_max(&self) -> usize {
        let to_flag = (COLD_PRELOAD_FLAG_ADDR - self.cold_staging) as usize;
        if to_flag < COLD_FLASH_MAX { to_flag } else { COLD_FLASH_MAX }
    }
}

/// The ToneX One's firmware: the image Step 3 installs too.
pub const TONEX_ONE_FW: FirmwareImage = FirmwareImage {
    pedal: "ToneX One",
    ver: BUNDLED_FW_VER,
    board_build: 0,
    version: BUNDLED_FW_VERSION,
    fw_bin: BUNDLED_FW_BIN,
    cold_bin: BUNDLED_COLD_BIN,
    namb_bin: BUNDLED_NAMB_BIN,
    cybt_hcd: None,
    cold_staging: COLD_STAGING_ADDR,
};

/// The full-size TONEX Pedal's firmware (`nam-a2/fw/build_ik129/ik129.bin`), the image Step 3
/// installs on it too. It drives nothing
/// pedal-specific, and writes no flash, until its own PCM1863 answered, so a wrong pick in loader
/// mode leaves a ToneX One silent (at most its LEDs flicker during the check).
/// Both pedals get the same version: they share the sound code.
pub const TONEX_PEDAL_FW: FirmwareImage = FirmwareImage {
    pedal: "ToneX Pedal",
    ver: BUNDLED_FW_VER,
    board_build: 0,
    version: BUNDLED_FW_VERSION,
    fw_bin: include_bytes!("../../../assets/firmware/tonex_pedal.bin"),
    cold_bin: include_bytes!("../../../assets/firmware/tonex_pedal.cold.bin"),
    namb_bin: BUNDLED_NAMB_BIN,
    cybt_hcd: None,
    // Shared cold staging start for v1.4.45+ (+24 KB headroom reclaiming NOLOAD .usbdma).
    cold_staging: COLD_STAGING_ADDR,
};

/// The ToneX One+ firmware. Default builds bundle stock-BLE firmware (`cybt_hcd: None`, IK's
/// untouched stock CYBT-343026-01 Bluetooth module firmware). Local opt-in builds with
/// `--features cybt-ble-central` bundle the `--cybt-central` firmware plus the locally compiled
/// RAM-only dual-role CYW20706A2 `.hcd` image (never written to CYBT SFLASH).
#[cfg(not(feature = "cybt-ble-central"))]
pub const TONEX_ONE_PLUS_FW: FirmwareImage = FirmwareImage {
    pedal: "ToneX One+",
    ver: BUNDLED_FW_VER,
    board_build: 0,
    version: BUNDLED_FW_VERSION,
    fw_bin: include_bytes!("../../../assets/firmware/tonex_one_plus.bin"),
    cold_bin: include_bytes!("../../../assets/firmware/tonex_one_plus.cold.bin"),
    namb_bin: BUNDLED_NAMB_BIN,
    cybt_hcd: None,
    cold_staging: COLD_STAGING_ADDR,
};

/// Local opt-in ToneX One+ firmware with RAM-only dual-role CYW20706A2 BLE-MIDI Central support
/// (`--features cybt-ble-central`; see `nam-a2/fw/cybt/README.md`).
#[cfg(feature = "cybt-ble-central")]
pub const TONEX_ONE_PLUS_FW: FirmwareImage = FirmwareImage {
    pedal: "ToneX One+",
    ver: BUNDLED_FW_VER,
    board_build: 0,
    version: BUNDLED_FW_VERSION,
    fw_bin: include_bytes!("../../../assets/firmware/tonex_one_plus_cybt.bin"),
    cold_bin: include_bytes!("../../../assets/firmware/tonex_one_plus_cybt.cold.bin"),
    namb_bin: BUNDLED_NAMB_BIN,
    cybt_hcd: Some(include_bytes!("../../../assets/firmware/openrig_cybt.hcd")),
    cold_staging: COLD_STAGING_ADDR,
};

#[cfg(feature = "cybt-ble-central")]
const _: () = {
    const HAY: &[u8] = TONEX_ONE_PLUS_FW.cold_bin;
    const NEEDLE: &[u8] = b"OR_CYBT_CENTRAL";
    let mut i = 0;
    let mut found = false;
    while i + NEEDLE.len() <= HAY.len() {
        let mut j = 0;
        let mut eq = true;
        while j < NEEDLE.len() {
            if HAY[i + j] != NEEDLE[j] {
                eq = false;
                break;
            }
            j += 1;
        }
        if eq {
            found = true;
            break;
        }
        i += 1;
    }
    assert!(
        found,
        "tonex_one_plus_cybt.cold.bin was not built with --cybt-central (missing OR_CYBT_CENTRAL marker)"
    );
};

/// How long a RAM boot waits for the user to answer the OS's USB permission prompt (Android: the
/// loader is a new USB device each time the pedal enters it). Desktop OSes never prompt.
pub const PERMISSION_WAIT: Duration = Duration::from_secs(60);

/// Builds the 256-byte-aligned NXP i.MX RT IVT + Boot Data + firmware image (identical to `build_and_boot.py`).
fn build_ivt(code: &[u8]) -> Vec<u8> {
    let sz = (0x40 + code.len()).div_ceil(0x100) * 0x100;
    let mut img = vec![0u8; sz];
    let ivt: [u32; 8] = [
        0x4020_00D1,
        FW_BASE_ADDR + 0x41,
        0,
        0,
        FW_BASE_ADDR + 0x20,
        FW_BASE_ADDR,
        0,
        0,
    ];
    for (i, &w) in ivt.iter().enumerate() {
        img[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let boot_data: [u32; 3] = [FW_BASE_ADDR, sz as u32, 0];
    for (i, &w) in boot_data.iter().enumerate() {
        let off = 0x20 + i * 4;
        img[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }
    img[0x40..0x40 + code.len()].copy_from_slice(code);
    img
}

/// Checks if a pedal in NXP SDP Loader Mode (`VID 1FC9:PID 0135`) is currently plugged in (both
/// pedals' ROM loaders look the same).
pub fn is_sdp_present() -> bool {
    transport::is_present()
}

/// Whether the loader is plugged in but the OS is waiting for the user to allow this app to use it
/// (Android's USB permission prompt). Always false on desktop.
pub fn is_waiting_for_permission() -> bool {
    transport::waiting_for_permission()
}

/// What the loader said when asked for its status, without writing anything.
#[derive(Debug, Clone)]
pub struct LoaderInfo {
    /// The HAB status word (`0x56787856` on open chips).
    pub hab: u32,
    /// How the transport reached it (Android: interface, endpoints, report sizes; empty elsewhere).
    pub transport: String,
}

/// Opens the loader (waiting up to `timeout`, longer while a permission prompt is up) and reads
/// its HAB status. Writes nothing to the pedal: the loader stays waiting for a download.
pub fn read_loader_status(timeout: Duration, on_progress: &dyn Fn(f32, &str)) -> Result<LoaderInfo> {
    let mut dev = open_loader(timeout, on_progress)?;
    let hab = dev.read_status()?;
    Ok(LoaderInfo { hab, transport: dev.describe() })
}

/// Waits up to `timeout` for the SDP loader and opens it. While the OS waits for the user to allow
/// the app (Android), the wait extends to [`PERMISSION_WAIT`].
fn open_loader(timeout: Duration, on_progress: &dyn Fn(f32, &str)) -> Result<Sdp<transport::HidSdp>> {
    let mut deadline = Instant::now() + timeout;
    let mut asked = false;
    loop {
        match transport::open() {
            Some(Ok(d)) => return Ok(Sdp::new(d)),
            Some(Err(_)) if transport::waiting_for_permission() => {
                if !asked {
                    asked = true;
                    deadline = deadline.max(Instant::now() + PERMISSION_WAIT);
                    on_progress(0.05, "Allow OpenRig to use the pedal's loader in the USB prompt...");
                }
                if Instant::now() >= deadline {
                    bail!(
                        "No USB permission for the pedal's loader (1FC9:0135): the prompt wasn't answered.\n\
                         Click Step 1 again and tap OK in the prompt. Tick \"Always open\" to skip it next time."
                    );
                }
            }
            Some(Err(_)) if Instant::now() < deadline => {}
            Some(Err(e)) => return Err(e),
            None => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "No pedal in SDP Loader mode (VID 1FC9:0135).\n\
                 ToneX One: unplug USB-C, press and hold the stomp footswitch, plug USB-C back in, release it once the ALT light turns blue.\n\
                 ToneX Pedal: unplug its power, press and hold footswitch B, plug the power back in, then release it.\n\
                 Then try again."
            );
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn audit_cybt_hcd_ram_only(data: &[u8]) -> Result<()> {
    let mut off = 0usize;
    let mut launches = 0usize;
    while off < data.len() {
        if off + 3 > data.len() {
            bail!("Refusing RAM boot: truncated CYBT HCD record header");
        }
        let op = u16::from_le_bytes([data[off], data[off + 1]]);
        let plen = data[off + 2] as usize;
        if off + 3 + plen > data.len() {
            bail!("Refusing RAM boot: truncated CYBT HCD record payload");
        }
        let payload = &data[off + 3..off + 3 + plen];
        off += 3 + plen;
        match op {
            0xFC4C => {
                if plen < 4 {
                    bail!("Refusing RAM boot: short CYBT WRITE_RAM record");
                }
                let addr = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let dlen = (plen - 4) as u32;
                if addr >= 0x0100_0000 || dlen > 0x0100_0000 - addr {
                    bail!("Refusing RAM boot: forbidden non-RAM CYBT WRITE_RAM range 0x{addr:08X}+{dlen}");
                }
            }
            0xFC4E => {
                if plen != 4 || off != data.len() {
                    bail!("Refusing RAM boot: CYBT LAUNCH_RAM must be a 4-byte final record");
                }
                let addr = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                if addr >= 0x0100_0000 && addr != 0xFFFF_FFFF {
                    bail!("Refusing RAM boot: forbidden non-RAM CYBT LAUNCH_RAM address 0x{addr:08X}");
                }
                launches += 1;
            }
            _ => bail!("Refusing RAM boot: forbidden CYBT HCD opcode 0x{op:04X}"),
        }
    }
    if launches != 1 {
        bail!("Refusing RAM boot: expected 1 CYBT LAUNCH_RAM record, got {launches}");
    }
    Ok(())
}

/// Opens SDP (waiting up to `timeout`), parks `fw`'s cold code, uploads its `a2lite.namb` and
/// IVT-wrapped image to OCRAM, and jumps to `FW_BASE_ADDR`. Returns the HAB status word
/// (`0x56787856` on open chips).
pub fn boot_ram_firmware_with_timeout(
    fw: &FirmwareImage,
    timeout: Duration,
    on_progress: &dyn Fn(f32, &str),
) -> Result<u32> {
    let FirmwareImage { fw_bin, cold_bin, namb_bin, cybt_hcd, version, cold_staging, .. } = *fw;
    let staging_max = fw.cold_staging_max();
    let mut dev = open_loader(timeout, on_progress)?;

    on_progress(0.08, "Connected to NXP SDP loader - reading HAB status...");
    let hab = dev.read_status()?;

    let img = build_ivt(fw_bin);
    if img.len() > OCRAM_IMAGE_MAX {
        bail!(
            "Refusing RAM boot: firmware image is {} bytes and the OCRAM slot is {OCRAM_IMAGE_MAX}.",
            img.len()
        );
    }
    if let Some(hcd) = cybt_hcd {
        audit_cybt_hcd_ram_only(hcd)?;
        if 16 + hcd.len() > CYBT_HCD_STAGING_MAX {
            bail!("CYBT HCD ({} B) exceeds OCRAM staging ({CYBT_HCD_STAGING_MAX} B).", 16 + hcd.len());
        }
        on_progress(0.09, "Parking RAM-only Bluetooth firmware in OCRAM staging...");
        let mut staged = Vec::with_capacity(16 + hcd.len());
        staged.extend_from_slice(&CYBT_HCD_MAGIC.to_le_bytes());
        staged.extend_from_slice(&(hcd.len() as u32).to_le_bytes());
        staged.extend_from_slice(&crc32_ieee(hcd).to_le_bytes());
        staged.extend_from_slice(&0u32.to_le_bytes());
        staged.extend_from_slice(hcd);
        dev.write_file(CYBT_HCD_STAGING_ADDR, &staged, |_| {})?;
    }
    if !cold_bin.is_empty() {
        // The image's RAM-boot staging area up to the preload flag at 0x2027_C020 (the
        // firmware's COLD_STAGING_MAX): a longer blob would be overwritten by the flag (#32).
        if cold_bin.len() > staging_max {
            bail!("Cold blob ({} B) exceeds the {staging_max} B RAM-boot staging area.", cold_bin.len());
        }
        if fw_bin.windows(cold_bin.len()).any(|w| w == cold_bin) {
            bail!("Refusing RAM boot: the cold-code bytes are still inside the OCRAM image.");
        }
        // Park in OCRAM staging. The firmware copies it into SDRAM after SEMC init.
        on_progress(0.10, "Parking SDRAM cold code in RAM staging...");
        dev.write_file(cold_staging, cold_bin, |_| {})?;
    }
    let total_bytes = (namb_bin.len() + img.len()).max(1) as f32;

    on_progress(0.12, &format!("Uploading default NAM weights ({} B) to RAM...", namb_bin.len()));
    dev.write_file(NAMB_ADDR, namb_bin, |sent| {
        let frac = 0.12 + 0.10 * (sent as f32 / namb_bin.len().max(1) as f32);
        on_progress(frac, "Uploading default NAM weights to RAM...");
    })?;

    on_progress(
        0.22,
        &format!("Uploading Open Firmware {version} ({} KB) to RAM...", img.len() / 1024),
    );
    dev.write_file(FW_BASE_ADDR, &img, |sent| {
        let frac = 0.22 + 0.72 * ((namb_bin.len() + sent) as f32 / total_bytes);
        on_progress(
            frac.min(0.95),
            &format!("Uploading Open Firmware {version} to RAM ({}/{} KB)...", sent / 1024, img.len() / 1024),
        );
    })?;

    if !cold_bin.is_empty() {
        dev.write_file(COLD_PRELOAD_FLAG_ADDR, &0x444C_4F43u32.to_le_bytes(), |_| {})?;
    }
    on_progress(0.97, "Jumping to Open Firmware in RAM (zero flash writes)...");
    dev.jump_and_run(FW_BASE_ADDR)?;
    drop(dev);
    std::thread::sleep(Duration::from_millis(600));
    Ok(hab)
}

#[cfg(test)]
mod bundled_version_tests {
    use super::*;

    /// The version checks (Upgrade / Reinstall, "newer than this app") use the tuple, the labels the
    /// string: bumping one without the other offered no upgrade in v1.4.1.
    #[test]
    fn bundled_version_string_matches_tuple() {
        let (maj, min, pat) = BUNDLED_FW_VER;
        assert_eq!(BUNDLED_FW_VERSION, format!("v{maj}.{min}.{pat}"));
        for fw in [TONEX_ONE_FW, TONEX_PEDAL_FW, TONEX_ONE_PLUS_FW] {
            let (maj, min, pat) = fw.ver;
            let base = format!("v{maj}.{min}.{pat}");
            let want = if fw.board_build == 0 { base } else { format!("{base}-pedal.{}", fw.board_build) };
            assert_eq!(fw.version, want, "{}", fw.pedal);
        }
    }

    /// Every image fits the RAM boot's slots, neither carries its cold code inside the OCRAM image,
    /// and each enumerates under its own pedal's USB name.
    #[test]
    fn every_image_fits_the_ram_boot() {
        assert_eq!(COLD_STAGING_ADDR, 0x2024_2000);
        assert_eq!(COLD_STAGING_MAX, 237_600);
        let has = |hay: &[u8], s: &str| hay.windows(s.len()).any(|w| w == s.as_bytes());
        for fw in [TONEX_ONE_FW, TONEX_PEDAL_FW, TONEX_ONE_PLUS_FW] {
            assert_eq!(fw.cold_staging, COLD_STAGING_ADDR, "{}", fw.pedal);
            assert_eq!(fw.cold_staging_max(), COLD_STAGING_MAX, "{}", fw.pedal);
            assert!(build_ivt(fw.fw_bin).len() <= OCRAM_IMAGE_MAX, "{}", fw.pedal);
            assert!(!fw.cold_bin.is_empty() && fw.cold_bin.len() <= fw.cold_staging_max(), "{} cold blob reaches the preload flag", fw.pedal);
            assert!(!fw.fw_bin.windows(fw.cold_bin.len()).any(|w| w == fw.cold_bin), "{}", fw.pedal);
            assert!(has(fw.fw_bin, fw.pedal), "{} image doesn't name its pedal", fw.pedal);
            if let Some(hcd) = fw.cybt_hcd {
                audit_cybt_hcd_ram_only(hcd).expect("CYBT HCD must be strictly RAM-only");
                assert!(16 + hcd.len() <= CYBT_HCD_STAGING_MAX);
                assert!(has(fw.cold_bin, "OR_CYBT_CENTRAL"), "CYBT HCD requires --cybt-central cold blob");
            }
        }
        assert!(!has(TONEX_PEDAL_FW.fw_bin, "ToneX One") && !has(TONEX_ONE_FW.fw_bin, "ToneX Pedal"));
        assert!(!has(TONEX_ONE_FW.fw_bin, "ToneX One+") && !has(TONEX_PEDAL_FW.fw_bin, "ToneX One+"));
    }

    #[test]
    fn cybt_hcd_auditor_allows_only_volatile_ram_records() {
        let mut valid = Vec::new();
        // 0xFC4C WRITE_RAM at 0x0020_0000 with 2 payload bytes
        valid.extend_from_slice(&0xFC4Cu16.to_le_bytes());
        valid.push(6);
        valid.extend_from_slice(&0x0020_0000u32.to_le_bytes());
        valid.extend_from_slice(&[0xAA, 0x55]);
        // 0xFC4E LAUNCH_RAM final record
        valid.extend_from_slice(&0xFC4Eu16.to_le_bytes());
        valid.push(4);
        valid.extend_from_slice(&0x0024_04F0u32.to_le_bytes());
        audit_cybt_hcd_ram_only(&valid).expect("valid RAM-only HCD");

        // Reject flash-range write (>= 0x0100_0000)
        let mut flash_write = valid.clone();
        flash_write[3..7].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        assert!(audit_cybt_hcd_ram_only(&flash_write).is_err());

        // Reject forbidden opcode (e.g. 0xFCCE erase)
        let mut bad_op = valid.clone();
        bad_op[0..2].copy_from_slice(&0xFCCEu16.to_le_bytes());
        assert!(audit_cybt_hcd_ram_only(&bad_op).is_err());

        // Accept ROM default-entry sentinel 0xFFFF_FFFF emitted by Infineon cgs
        let mut rom_sentinel = valid.clone();
        let launch_off = rom_sentinel.len() - 4;
        rom_sentinel[launch_off..].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        audit_cybt_hcd_ram_only(&rom_sentinel).expect("0xFFFF_FFFF ROM sentinel LAUNCH_RAM");

        // Reject non-RAM LAUNCH_RAM address (>= 0x0100_0000, excluding 0xFFFF_FFFF)
        let mut bad_launch = valid.clone();
        bad_launch[launch_off..].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        assert!(audit_cybt_hcd_ram_only(&bad_launch).is_err());

        // Reject missing LAUNCH_RAM
        assert!(audit_cybt_hcd_ram_only(&valid[..9]).is_err());
    }
}

/// Real hardware: boots the bundled ToneX One firmware on a ToneX One already in loader mode
/// (`cargo test -p tonex-sdp -- --ignored --nocapture ram_boot_on_hardware`). RAM only.
#[cfg(test)]
mod hardware_tests {
    #[test]
    #[ignore = "needs a ToneX One in loader mode"]
    fn ram_boot_on_hardware() {
        let hab = super::boot_ram_firmware_with_timeout(&super::TONEX_ONE_FW, std::time::Duration::from_secs(5), &|f, m| {
            println!("{:>3.0}% {m}", f * 100.0)
        })
        .expect("RAM boot");
        println!("booted, HAB 0x{hab:08X}");
    }
}
