//! ToneX One maintenance jobs (`openrig_device::Maintenance`) running strictly off the UI thread.
//!
//! Exposes the full 3-step ToneX One firmware lifecycle (RAM Boot, Verified Stock QSPI Backup,
//! Permanent Open Firmware Install, Stock Firmware Restore, and SDP Loader Status).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use anyhow::{bail, Result};
use openrig_device::{DangerLevel, DeviceEvent, Maintenance, MaintenanceJob, WakeFn};

pub const JOB_RAM_BOOT: &str = "tonex.ram_boot";
pub const JOB_FLASH_BACKUP: &str = "tonex.flash_backup";
pub const JOB_FLASH_INSTALL: &str = "tonex.flash_install";
pub const JOB_FLASH_RESTORE: &str = "tonex.flash_restore";
pub const JOB_RUN_INSTALLED: &str = "tonex.run_installed";

/// Firmware job queued to `TonexSession` so it can safely coordinate `TonexMidi` and `tonex_sdp`
/// on a dedicated zero-stall background transfer thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashJobReq {
    RamBoot,
    Backup,
    Install,
    Restore,
    RunInstalled,
}

/// Background maintenance runner for ToneX One (SDP RAM boot, QSPI backup/install/restore, loader status).
pub struct TonexMaintenance {
    _events_tx: Sender<DeviceEvent>,
    flash_req_tx: Sender<FlashJobReq>,
    wake: WakeFn,
    running: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
}

impl TonexMaintenance {
    pub fn new(
        events_tx: Sender<DeviceEvent>,
        flash_req_tx: Sender<FlashJobReq>,
        wake: WakeFn,
    ) -> Self {
        Self {
            _events_tx: events_tx,
            flash_req_tx,
            wake,
            running: Arc::new(AtomicBool::new(false)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn running_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.running)
    }

    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }
}

impl Maintenance for TonexMaintenance {
    fn jobs(&self) -> Vec<MaintenanceJob> {
        vec![
            MaintenanceJob {
                id: JOB_RAM_BOOT.into(),
                label: format!("Step 1: RAM Boot Open Firmware {}", tonex_sdp::BUNDLED_FW_VERSION),
                description: "Boots the bundled OpenRig NAM A2-Lite firmware directly into volatile RAM via NXP SDP loader (zero flash writes; power-cycle restores stock firmware).".into(),
                danger: DangerLevel::Safe,
                needs_confirm: true,
                running_warning: Some("Do not unplug the ToneX One while uploading to RAM.".into()),
            },
            MaintenanceJob {
                id: JOB_FLASH_BACKUP.into(),
                label: "Step 2: Back Up Stock Flash (Read-Only)".into(),
                description: "Reads the full 16 MB QSPI flash with double-pass MCU SHA-256 verification and saves a verified .bin + .sha256 backup into your OpenRig backups folder. Zero flash writes.".into(),
                danger: DangerLevel::Safe,
                needs_confirm: false,
                running_warning: Some("Keep USB-C plugged in during the read-only backup (watch the pedal LEDs).".into()),
            },
            MaintenanceJob {
                id: JOB_FLASH_INSTALL.into(),
                label: format!("Step 3: Install Open Firmware {} to Flash", tonex_sdp::BUNDLED_FW_VERSION),
                description: "Permanently installs OpenRig Open Firmware into QSPI flash with per-sector CRC32 and full SHA-256 verification while preserving existing saved presets. Run Step 2 Backup first.".into(),
                danger: DangerLevel::Caution,
                needs_confirm: true,
                running_warning: Some("Do not unplug power or USB-C while writing QSPI flash.".into()),
            },
            MaintenanceJob {
                id: JOB_FLASH_RESTORE.into(),
                label: "Restore Factory Stock Firmware from Backup".into(),
                description: "Restores the newest 5-layer SHA-256 verified stock backup from your OpenRig backups folder and reboots back into factory IK stock firmware.".into(),
                danger: DangerLevel::Critical,
                needs_confirm: true,
                running_warning: Some("Do not unplug USB-C while restoring factory QSPI flash.".into()),
            },
        ]
    }

    fn start(&mut self, job_id: &str) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            bail!("Another ToneX One maintenance job is already running");
        }
        self.cancel_flag.store(false, Ordering::SeqCst);

        match job_id {
            JOB_RAM_BOOT => {
                let _ = self.flash_req_tx.send(FlashJobReq::RamBoot);
                (self.wake)();
            }
            JOB_FLASH_BACKUP => {
                let _ = self.flash_req_tx.send(FlashJobReq::Backup);
                (self.wake)();
            }
            JOB_FLASH_INSTALL => {
                let _ = self.flash_req_tx.send(FlashJobReq::Install);
                (self.wake)();
            }
            JOB_FLASH_RESTORE => {
                let _ = self.flash_req_tx.send(FlashJobReq::Restore);
                (self.wake)();
            }
            JOB_RUN_INSTALLED => {
                let _ = self.flash_req_tx.send(FlashJobReq::RunInstalled);
                (self.wake)();
            }
            _ => {
                self.running.store(false, Ordering::SeqCst);
                bail!("Unknown ToneX maintenance job '{job_id}'");
            }
        }
        Ok(())
    }

    fn cancel(&mut self) -> Result<()> {
        self.cancel_flag.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}
