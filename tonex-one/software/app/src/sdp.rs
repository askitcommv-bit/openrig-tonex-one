//! Firmware view state for Step 1 (RAM boot) on top of the `tonex-sdp` crate, which holds the
//! NXP SDP protocol, the per-OS USB HID transports and the bundled firmware images.
//!
//! SAFETY: Step 1 only ever uploads to volatile OCRAM and jumps. Zero QSPI flash or OTP fuse
//! writes!

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use tonex_sdp::{
    boot_ram_firmware_with_timeout, is_sdp_present, BUNDLED_BOOT_STUB, BUNDLED_COLD_BIN, BUNDLED_FW_BIN,
    BUNDLED_FW_VER, BUNDLED_FW_VERSION, BUNDLED_NAMB_BIN,
};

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
