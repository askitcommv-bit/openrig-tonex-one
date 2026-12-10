//! Native USB HID FastSDP RAM bootloader for ToneX One Software.
//!
//! Speaks NXP i.MX RT106x Serial Download Protocol (VID 0x1FC9, PID 0x0135) with zero external
//! tools: the commands live once in `sdp/protocol.rs`, over a per-OS HID transport in
//! `sdp/transport/` (Windows hid.dll, Linux hidraw, macOS IOKit).
//!
//! SAFETY: Only ever uploads to volatile OCRAM (`0x2022_0000` & `0x2027_D000`) and jumps.
//! Zero QSPI flash or OTP fuse writes!

mod protocol;
mod transport;

use anyhow::{bail, Result};
use protocol::Sdp;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SDP_VID: u16 = 0x1FC9;
pub const SDP_PID: u16 = 0x0135;

pub const FW_BASE_ADDR: u32 = 0x2022_0000;
pub const NAMB_ADDR: u32 = 0x2027_D000;
/// OCRAM image must stay inside this window (fw link_fw.ld; v1.3.53+ uses its whole 136 KB flash
/// slot). Past it is the USB DMA region.
const OCRAM_IMAGE_MAX: usize = 0x2_2000;
pub const BUNDLED_FW_VER: (u8, u8, u8) = (1, 3, 55);
pub const BUNDLED_FW_VERSION: &str = "v1.3.55";

/// Compiled ToneX One Open Firmware binary (`nam-a2/fw/build/tonex_nam_a2.bin`) bundled in RAM.
pub const BUNDLED_FW_BIN: &[u8] = include_bytes!("../../assets/firmware/tonex_nam_a2.bin");
/// SDRAM cold-code blob (`nam-a2/fw/build/tonex_nam_a2.cold.bin`), staged in OCRAM on RAM boot
/// and written to QSPI `0x2_8000` on Step 3 install so cold flash boots load it directly via AHB.
pub const BUNDLED_COLD_BIN: &[u8] = include_bytes!("../../assets/firmware/tonex_nam_a2.cold.bin");
/// Default NAM A2-Lite capture weights loaded into OCRAM alongside the firmware.
pub const BUNDLED_NAMB_BIN: &[u8] = include_bytes!("../../assets/firmware/a2lite.namb");
/// NXP i.MX RT1061 XIP ARM Thumb RAM-copy boot stub (`nam-a2/fw/build/boot_stub.bin`).
pub const BUNDLED_BOOT_STUB: &[u8] = include_bytes!("../../assets/firmware/boot_stub.bin");

#[derive(Debug, Clone)]
pub struct BootProgress {
    pub running: bool,
    pub fraction: f32,
    pub message: String,
    pub last_ok: Option<String>,
    pub last_err: Option<String>,
    pub finished_ok_at: Option<Instant>,
}

impl Default for BootProgress {
    fn default() -> Self {
        Self {
            running: false,
            fraction: 0.0,
            message: String::new(),
            last_ok: None,
            last_err: None,
            finished_ok_at: None,
        }
    }
}

pub struct FirmwareBootState {
    pub open: bool,
    pub sdp_present: bool,
    pub last_sdp_check: Instant,
    pub progress: Arc<Mutex<BootProgress>>,
    pub verified_backup_path: Option<std::path::PathBuf>,
    pub backup_notice: Option<String>,
    pub confirm_install: bool,
    pub confirm_restore: bool,
    pub risk_accepted: bool,
    /// "Upgrade" was clicked: once the new firmware runs from RAM (Step 1), open the install
    /// confirmation (Step 3).
    pub pending_upgrade: bool,
}

impl FirmwareBootState {
    pub fn new() -> Self {
        let mut s = Self {
            open: false,
            sdp_present: false,
            last_sdp_check: Instant::now() - Duration::from_secs(10),
            progress: Arc::new(Mutex::new(BootProgress::default())),
            verified_backup_path: None,
            backup_notice: None,
            confirm_install: false,
            confirm_restore: false,
            risk_accepted: false,
            pending_upgrade: false,
        };
        s.refresh_backup_status();
        s
    }

    pub fn refresh_backup_status(&mut self) {
        let dir = pod_store::data_dir().join("backups");
        let found = std::fs::read_dir(&dir).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bin")))
                .filter(|p| crate::flash_ops::validate_stock_backup_file(p).is_ok())
                .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        });
        self.verified_backup_path = found;
    }

    pub fn poll_sdp(&mut self, connected_open_fw: bool) {
        let interval = if self.open {
            Duration::from_millis(600)
        } else if !connected_open_fw {
            Duration::from_millis(1200)
        } else {
            Duration::from_secs(4)
        };
        if self.last_sdp_check.elapsed() >= interval {
            self.last_sdp_check = Instant::now();
            self.sdp_present = is_sdp_present();
        }
    }

    /// Shows `msg` as Step 1's error without starting a boot.
    pub fn fail(&self, msg: impl Into<String>) {
        if let Ok(mut p) = self.progress.lock() {
            p.running = false;
            p.fraction = 0.0;
            p.message.clear();
            p.last_err = Some(msg.into());
            p.finished_ok_at = None;
        }
    }

    pub fn snapshot(&self) -> BootProgress {
        self.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }

    pub fn start_ram_boot(&mut self, ctx: eframe::egui::Context, already_running_open_fw: bool) {
        {
            let Ok(mut p) = self.progress.lock() else { return };
            if p.running {
                return;
            }
            p.running = true;
            p.fraction = 0.02;
            p.message = if already_running_open_fw {
                "Rebooting ToneX One into SDP loader mode…".into()
            } else {
                "Looking for ToneX One in NXP SDP mode (1FC9:0135)…".into()
            };
            p.last_ok = None;
            p.last_err = None;
            p.finished_ok_at = None;
        }
        let shared = Arc::clone(&self.progress);
        std::thread::spawn(move || {
            let update = |frac: f32, msg: &str| {
                if let Ok(mut p) = shared.lock() {
                    p.fraction = frac;
                    p.message = msg.to_string();
                }
                ctx.request_repaint();
            };
            let timeout = if already_running_open_fw {
                Duration::from_secs(6)
            } else {
                Duration::from_secs(3)
            };
            let res = boot_ram_firmware_with_timeout(BUNDLED_FW_BIN, BUNDLED_NAMB_BIN, timeout, &update);
            if let Ok(mut p) = shared.lock() {
                p.running = false;
                match res {
                    Ok(hab) => {
                        p.fraction = 1.0;
                        p.message = "Booted into RAM! Waiting for USB Audio + MIDI…".into();
                        p.last_ok = Some(format!(
                            "Open Firmware {BUNDLED_FW_VERSION} booted to RAM (HAB 0x{hab:08X}, zero flash writes)."
                        ));
                        p.finished_ok_at = Some(Instant::now());
                    }
                    Err(e) => {
                        p.fraction = 0.0;
                        p.message.clear();
                        p.last_err = Some(format!("{e}"));
                        p.finished_ok_at = None;
                    }
                }
            }
            ctx.request_repaint();
        });
    }
}

/// Builds the 256-byte-aligned NXP i.MX RT IVT + Boot Data + firmware image (identical to `build_and_boot.py`).
fn build_ivt(code: &[u8]) -> Vec<u8> {
    let sz = ((0x40 + code.len() + 0xFF) / 0x100) * 0x100;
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

/// Checks if a ToneX One in NXP SDP Loader Mode (`VID 1FC9:PID 0135`) is currently plugged in.
pub fn is_sdp_present() -> bool {
    transport::is_present()
}

/// Opens SDP (waiting up to `timeout`), uploads `a2lite.namb` + IVT-wrapped `fw_bin` to OCRAM,
/// and jumps to `FW_BASE_ADDR`. Returns the HAB status word (`0x56787856` on open chips).
pub fn boot_ram_firmware_with_timeout(
    fw_bin: &[u8],
    namb_bin: &[u8],
    timeout: Duration,
    on_progress: &dyn Fn(f32, &str),
) -> Result<u32> {
    let deadline = Instant::now() + timeout;
    let mut dev = loop {
        match transport::open() {
            Some(Ok(d)) => break Sdp::new(d),
            Some(Err(_)) if Instant::now() < deadline => {}
            Some(Err(e)) => return Err(e),
            None => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "ToneX One not detected in SDP Loader mode (VID 1FC9:0135).\n\
                 Unplug USB-C, press and hold the stomp footswitch, plug USB-C back in, release the footswitch once the ALT light turns blue, then try again."
            );
        }
        std::thread::sleep(Duration::from_millis(120));
    };

    on_progress(0.08, "Connected to NXP SDP loader — reading HAB status…");
    let hab = dev.read_status()?;

    let img = build_ivt(fw_bin);
    if img.len() > OCRAM_IMAGE_MAX {
        bail!(
            "Refusing RAM boot: firmware image is {} bytes and the OCRAM slot is {OCRAM_IMAGE_MAX}.",
            img.len()
        );
    }
    if !BUNDLED_COLD_BIN.is_empty() {
        // The RAM-boot staging area 0x2026_0000..0x2027_D000 (the firmware's COLD_STAGING_MAX).
        if BUNDLED_COLD_BIN.len() > 0x1_D000 {
            bail!("Cold blob ({} B) exceeds the 116 KB RAM-boot staging area.", BUNDLED_COLD_BIN.len());
        }
        if fw_bin.windows(BUNDLED_COLD_BIN.len()).any(|w| w == BUNDLED_COLD_BIN) {
            bail!("Refusing RAM boot: the cold-code bytes are still inside the OCRAM image.");
        }
        // Park in OCRAM staging (0x2026_0000). The firmware copies it into SDRAM after SEMC init.
        on_progress(0.10, "Parking SDRAM cold code in RAM staging…");
        dev.write_file(0x2026_0000, BUNDLED_COLD_BIN, |_| {})?;
    }
    let total_bytes = (namb_bin.len() + img.len()).max(1) as f32;

    on_progress(0.12, &format!("Uploading default NAM weights ({} B) to RAM…", namb_bin.len()));
    dev.write_file(NAMB_ADDR, namb_bin, |sent| {
        let frac = 0.12 + 0.10 * (sent as f32 / namb_bin.len().max(1) as f32);
        on_progress(frac, "Uploading default NAM weights to RAM…");
    })?;

    on_progress(
        0.22,
        &format!("Uploading Open Firmware {BUNDLED_FW_VERSION} ({} KB) to RAM…", img.len() / 1024),
    );
    dev.write_file(FW_BASE_ADDR, &img, |sent| {
        let frac = 0.22 + 0.72 * ((namb_bin.len() + sent) as f32 / total_bytes);
        on_progress(
            frac.min(0.95),
            &format!("Uploading Open Firmware {BUNDLED_FW_VERSION} to RAM ({}/{} KB)…", sent / 1024, img.len() / 1024),
        );
    })?;

    if !BUNDLED_COLD_BIN.is_empty() {
        dev.write_file(0x2027_C020, &0x444C_4F43u32.to_le_bytes(), |_| {})?;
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
    }
}
