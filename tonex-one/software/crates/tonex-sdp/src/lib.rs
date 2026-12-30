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
/// Where a RAM boot parks the cold blob, and the word after it that tells the firmware it's there.
const COLD_PRELOAD_FLAG_ADDR: u32 = 0x2027_C020;
/// The cold blob's 256 KB flash slot (fw/cold.h COLD_FLASH_MAX): the firmware never copies more.
const COLD_FLASH_MAX: usize = 0x4_0000;
/// OCRAM image must stay inside this window (fw link_fw.ld; v1.3.53+ uses its whole 136 KB flash
/// slot). Past it is the USB DMA region.
const OCRAM_IMAGE_MAX: usize = 0x2_2000;
/// The version of both pedals' firmware.
pub const BUNDLED_FW_VER: (u8, u8, u8) = (1, 4, 41);
pub const BUNDLED_FW_VERSION: &str = "v1.4.41";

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
    cold_staging: 0x2024_8000,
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
    // Shared cold staging start for v1.4.0+: room for the expanded cold slot.
    cold_staging: 0x2024_8000,
};

/// The ToneX One+ firmware (`nam-a2/fw/build_tonex_one_plus/tonex_one_plus.bin`), running with
/// IK's untouched stock CYBT-343026-01 Bluetooth module firmware (never written to CYBT SFLASH).
pub const TONEX_ONE_PLUS_FW: FirmwareImage = FirmwareImage {
    pedal: "ToneX One+",
    ver: BUNDLED_FW_VER,
    board_build: 0,
    version: BUNDLED_FW_VERSION,
    fw_bin: include_bytes!("../../../assets/firmware/tonex_one_plus.bin"),
    cold_bin: include_bytes!("../../../assets/firmware/tonex_one_plus.cold.bin"),
    namb_bin: BUNDLED_NAMB_BIN,
    cold_staging: 0x2024_8000,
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
                    on_progress(0.05, "Allow OpenRig to use the pedal's loader in the USB prompt…");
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

/// Opens SDP (waiting up to `timeout`), parks `fw`'s cold code, uploads its `a2lite.namb` and
/// IVT-wrapped image to OCRAM, and jumps to `FW_BASE_ADDR`. Returns the HAB status word
/// (`0x56787856` on open chips).
pub fn boot_ram_firmware_with_timeout(
    fw: &FirmwareImage,
    timeout: Duration,
    on_progress: &dyn Fn(f32, &str),
) -> Result<u32> {
    let FirmwareImage { fw_bin, cold_bin, namb_bin, version, cold_staging, .. } = *fw;
    let staging_max = fw.cold_staging_max();
    let mut dev = open_loader(timeout, on_progress)?;

    on_progress(0.08, "Connected to NXP SDP loader — reading HAB status…");
    let hab = dev.read_status()?;

    let img = build_ivt(fw_bin);
    if img.len() > OCRAM_IMAGE_MAX {
        bail!(
            "Refusing RAM boot: firmware image is {} bytes and the OCRAM slot is {OCRAM_IMAGE_MAX}.",
            img.len()
        );
    }
    if !cold_bin.is_empty() {
        // The image's RAM-boot staging area up to the preload flag at 0x2027_C020 (the
        // firmware's COLD_STAGING_MAX): a longer blob would be overwritten by the flag (#32).
        // Only the blob's trailing .ext_ocram (the IR Reverb engine) may fall outside (the build
        // checks it): the firmware then loads without it, and gets it once installed (fw/cold.h).
        let cold_bin = &cold_bin[..cold_bin.len().min(staging_max)];
        if fw_bin.windows(cold_bin.len()).any(|w| w == cold_bin) {
            bail!("Refusing RAM boot: the cold-code bytes are still inside the OCRAM image.");
        }
        // Park in OCRAM staging. The firmware copies it into SDRAM after SEMC init.
        on_progress(0.10, "Parking SDRAM cold code in RAM staging…");
        dev.write_file(cold_staging, cold_bin, |_| {})?;
    }
    let total_bytes = (namb_bin.len() + img.len()).max(1) as f32;

    on_progress(0.12, &format!("Uploading default NAM weights ({} B) to RAM…", namb_bin.len()));
    dev.write_file(NAMB_ADDR, namb_bin, |sent| {
        let frac = 0.12 + 0.10 * (sent as f32 / namb_bin.len().max(1) as f32);
        on_progress(frac, "Uploading default NAM weights to RAM…");
    })?;

    on_progress(
        0.22,
        &format!("Uploading Open Firmware {version} ({} KB) to RAM…", img.len() / 1024),
    );
    dev.write_file(FW_BASE_ADDR, &img, |sent| {
        let frac = 0.22 + 0.72 * ((namb_bin.len() + sent) as f32 / total_bytes);
        on_progress(
            frac.min(0.95),
            &format!("Uploading Open Firmware {version} to RAM ({}/{} KB)…", sent / 1024, img.len() / 1024),
        );
    })?;

    if !cold_bin.is_empty() {
        dev.write_file(COLD_PRELOAD_FLAG_ADDR, &0x444C_4F43u32.to_le_bytes(), |_| {})?;
    }
    on_progress(0.97, "Jumping to Open Firmware in RAM (zero flash writes)…");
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

    /// Every image fits the RAM boot's slots (a cold blob longer than the staging area is cut at the
    /// preload flag: only its IR Reverb engine is left for the installed firmware, as the firmware
    /// build checks), neither carries its cold code inside the OCRAM image, and each enumerates under
    /// its own pedal's USB name.
    #[test]
    fn every_image_fits_the_ram_boot() {
        let has = |hay: &[u8], s: &str| hay.windows(s.len()).any(|w| w == s.as_bytes());
        for fw in [TONEX_ONE_FW, TONEX_PEDAL_FW, TONEX_ONE_PLUS_FW] {
            assert!(build_ivt(fw.fw_bin).len() <= OCRAM_IMAGE_MAX, "{}", fw.pedal);
            assert!(!fw.cold_bin.is_empty() && fw.cold_bin.len() <= COLD_FLASH_MAX, "{} cold blob overflows its flash slot", fw.pedal);
            let parked = &fw.cold_bin[..fw.cold_bin.len().min(fw.cold_staging_max())];
            assert!(!fw.fw_bin.windows(parked.len()).any(|w| w == parked), "{}", fw.pedal);
            assert!(has(fw.fw_bin, fw.pedal), "{} image doesn't name its pedal", fw.pedal);
        }
        assert!(!has(TONEX_PEDAL_FW.fw_bin, "ToneX One") && !has(TONEX_ONE_FW.fw_bin, "ToneX Pedal"));
        assert!(!has(TONEX_ONE_FW.fw_bin, "ToneX One+") && !has(TONEX_PEDAL_FW.fw_bin, "ToneX One+"));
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
