//! Verified QSPI Flash Install and Stock Restore UI job wrapper.
//!
//! Runs [`pod_midi::tonex_flash::run_install`] / [`pod_midi::tonex_flash::run_restore`] on a
//! dedicated zero-frame-wait worker thread, borrowing `TonexMidi` cleanly until finish/cancel.

use crate::sdp::{FirmwareImage, BUNDLED_BOOT_STUB};
use pod_midi::tonex::{Board, TonexMidi};
use pod_midi::tonex_flash::{self, BundledImages};
pub use pod_midi::tonex_flash::validate_stock_backup_file_for;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What Step 3 installs for the pedal `image` is for. The boot stub is the same on every pedal:
/// it only copies the firmware into RAM and starts it. The board comes from the image itself, so
/// the installer's board check compares the connected pedal with what is really being written.
fn bundled_images(image: &'static FirmwareImage) -> BundledImages<'static> {
    let board = crate::sdp::LOADER_BOARDS.into_iter().find(|b| b.usb_name() == image.pedal);
    BundledImages {
        // An image for no known pedal: the installer refuses it before asking the pedal anything.
        board: board.unwrap_or(Board::Other(0x7F)),
        boot_stub: BUNDLED_BOOT_STUB,
        fw_bin: image.fw_bin,
        cold_bin: image.cold_bin,
        namb_bin: image.namb_bin,
        cybt_hcd: image.cybt_hcd,
        fw_version: image.version,
        fw_ver: image.ver,
    }
}

/// The verified stock backup `bin_path` is for: the pedal its sidecar names, of those OpenRig
/// installs on. A backup can only ever be restored to its own pedal.
pub fn backup_board(bin_path: &std::path::Path) -> Result<(Board, tonex_flash::ValidatedStockBackup), String> {
    let mut first_err = None;
    for b in crate::sdp::LOADER_BOARDS {
        match validate_stock_backup_file_for(bin_path, b) {
            Ok(v) => return Ok((b, v)),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap_or_else(|| "Not an OpenRig stock backup.".into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashOpKind {
    InstallOpenRig,
    RestoreStock(PathBuf),
}

#[derive(Debug, Clone)]
pub enum FlashOpStatus {
    Idle,
    Running {
        kind: FlashOpKind,
        fraction: f32,
        headline: String,
        detail: String,
    },
    Done {
        kind: FlashOpKind,
        summary: String,
        sha256_hex: String,
    },
    Failed {
        kind: FlashOpKind,
        error: String,
    },
}

pub struct FlashOpJob {
    shared: Arc<Mutex<FlashOpStatus>>,
    cancel: Arc<AtomicBool>,
    return_rx: Receiver<Option<TonexMidi>>,
    finished: bool,
}

impl FlashOpJob {
    pub fn failed(kind: FlashOpKind, error: String) -> Self {
        let (_, return_rx) = mpsc::channel();
        Self {
            shared: Arc::new(Mutex::new(FlashOpStatus::Failed { kind, error })),
            cancel: Arc::new(AtomicBool::new(false)),
            return_rx,
            finished: true,
        }
    }

    /// Installs `image` or restores a backup of `board` (the connected pedal, whose `image` runs).
    pub fn start(
        kind: FlashOpKind,
        mut dev: TonexMidi,
        board: Board,
        image: &'static FirmwareImage,
        ctx: eframe::egui::Context,
    ) -> Self {
        let (init_headline, init_detail) = match &kind {
            FlashOpKind::InstallOpenRig => (
                format!("Preparing OpenRig {} install...", image.version),
                "Reading verified QSPI FCB from pedal".to_string(),
            ),
            FlashOpKind::RestoreStock(_) => (
                "Verifying stock backup file...".to_string(),
                "Checking SHA-256 before writing flash".to_string(),
            ),
        };
        let shared = Arc::new(Mutex::new(FlashOpStatus::Running {
            kind: kind.clone(),
            fraction: 0.02,
            headline: init_headline,
            detail: init_detail,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (return_tx, return_rx) = mpsc::channel();

        let shared_bg = Arc::clone(&shared);
        let cancel_bg = Arc::clone(&cancel);

        std::thread::spawn(move || {
            let mut last_ui = Instant::now() - Duration::from_secs(1);
            let set_status = |st: FlashOpStatus, wake_delay: Duration| {
                if let Ok(mut s) = shared_bg.lock() {
                    *s = st;
                }
                if wake_delay.is_zero() {
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(wake_delay);
                }
            };

            let mut on_progress = |p: tonex_flash::FlashProgress<'_>| {
                let now = Instant::now();
                if now.duration_since(last_ui) >= Duration::from_millis(40) || p.fraction >= 0.99 {
                    last_ui = now;
                    set_status(
                        FlashOpStatus::Running {
                            kind: kind.clone(),
                            fraction: p.fraction,
                            headline: p.stage.to_string(),
                            detail: p.detail.to_string(),
                        },
                        Duration::from_millis(1),
                    );
                }
            };

            let op_res = match &kind {
                FlashOpKind::InstallOpenRig => {
                    tonex_flash::run_install(&mut dev, &bundled_images(image), &cancel_bg, &mut on_progress)
                }
                FlashOpKind::RestoreStock(path) => tonex_flash::run_restore(
                    &mut dev,
                    path,
                    board,
                    image.version,
                    &cancel_bg,
                    &mut on_progress,
                ),
            };

            match op_res {
                Ok(out) => {
                    set_status(
                        FlashOpStatus::Done {
                            kind: kind.clone(),
                            summary: out.summary,
                            sha256_hex: out.sha256_hex,
                        },
                        Duration::ZERO,
                    );
                    if out.rebooted {
                        drop(dev);
                        let _ = return_tx.send(None);
                    } else {
                        let _ = return_tx.send(Some(dev));
                    }
                }
                Err(error) => {
                    set_status(
                        FlashOpStatus::Failed {
                            kind: kind.clone(),
                            error,
                        },
                        Duration::ZERO,
                    );
                    let _ = return_tx.send(Some(dev));
                }
            }
            ctx.request_repaint();
        });

        Self {
            shared,
            cancel,
            return_rx,
            finished: false,
        }
    }

    pub fn is_running(&self) -> bool {
        !self.finished && matches!(self.status(), FlashOpStatus::Running { .. })
    }

    pub fn status(&self) -> FlashOpStatus {
        self.shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or(FlashOpStatus::Idle)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Returns `Some(Some(dev))` if the worker finished without rebooting, `Some(None)` if the
    /// pedal rebooted cleanly (handle dropped), or `None` if still running or already reclaimed.
    pub fn try_reclaim_device(&mut self) -> Option<Option<TonexMidi>> {
        if self.finished {
            return None;
        }
        if let Ok(maybe_dev) = self.return_rx.try_recv() {
            self.finished = true;
            return Some(maybe_dev);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pod_midi::tonex_flash::{
        build_openrig_qspi_image, COLD_MAX_LEN, COLD_OFFSET, FW_MAX_LEN, FW_SLOT_OFFSET,
        FW_SLOT_SIZE, NAMB_OFFSET,
    };

    /// The installed image: boot_meta points at the firmware and default capture where they are,
    /// and each pedal's bundled firmware fits the 136 KB slot and the RAM code region.
    #[test]
    fn install_image_layout_matches_boot_meta() {
        for image in [&crate::sdp::TONEX_ONE_FW, &crate::sdp::TONEX_PEDAL_FW, &crate::sdp::TONEX_ONE_PLUS_FW] {
            check_install_image(image);
        }
        // The installer's board check gets each image's own pedal.
        assert_eq!(bundled_images(&crate::sdp::TONEX_ONE_FW).board, Board::ToneXOne);
        assert_eq!(bundled_images(&crate::sdp::TONEX_PEDAL_FW).board, Board::ToneXPedal);
        assert_eq!(bundled_images(&crate::sdp::TONEX_ONE_PLUS_FW).board, Board::ToneXOnePlus);
    }

    fn check_install_image(image: &'static FirmwareImage) {
        let (fw, namb, cold) = (image.fw_bin, image.namb_bin, image.cold_bin);
        let fcb = [0u8; 512];
        let img = build_openrig_qspi_image(&fcb, &bundled_images(image)).expect("bundled firmware fits");
        let expected_len = if image.cybt_hcd.is_some() { 0x8_0000 } else { 0x6_8000 };
        assert_eq!(img.len(), expected_len);
        let u32_at = |o: usize| u32::from_le_bytes(img[o..o + 4].try_into().unwrap());
        assert_eq!(u32_at(0x1024) as usize, expected_len);
        assert_eq!(u32_at(0x2080), 0x4742_524F); // "ORBG"
        assert_eq!(u32_at(0x2084), 0x6000_3000); // firmware in flash
        assert_eq!(u32_at(0x2088), 0x2022_0040); // firmware in RAM
        assert_eq!(u32_at(0x208C) as usize, (fw.len() + 3) & !3);
        assert_eq!(u32_at(0x2090), 0x6002_5000); // default capture in flash
        assert_eq!(&img[FW_SLOT_OFFSET..FW_SLOT_OFFSET + fw.len()], fw);
        assert_eq!(&img[NAMB_OFFSET..NAMB_OFFSET + namb.len()], namb);
        assert_eq!(&img[COLD_OFFSET..COLD_OFFSET + cold.len()], cold);
        if let Some(hcd) = image.cybt_hcd {
            assert_eq!(u32_at(pod_midi::tonex_flash::CYBT_HCD_OFFSET), pod_midi::tonex_flash::CYBT_HCD_MAGIC);
            assert_eq!(u32_at(pod_midi::tonex_flash::CYBT_HCD_OFFSET + 4) as usize, hcd.len());
            assert_eq!(&img[pod_midi::tonex_flash::CYBT_HCD_OFFSET + 16..pod_midi::tonex_flash::CYBT_HCD_OFFSET + 16 + hcd.len()], hcd);
        }
        assert!(fw.len() <= FW_MAX_LEN && FW_MAX_LEN <= FW_SLOT_SIZE);
        assert!(cold.len() <= COLD_MAX_LEN);
        assert!(FW_SLOT_OFFSET + fw.len() <= NAMB_OFFSET);
        assert!(NAMB_OFFSET + namb.len() <= COLD_OFFSET);
    }
}
