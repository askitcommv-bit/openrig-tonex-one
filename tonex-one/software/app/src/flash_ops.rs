//! Verified QSPI Flash Install (`OpenRig v2.4`) and Stock Restore background runner.
//!
//! Temporarily borrows `TonexMidi` on a dedicated zero-frame-wait worker thread (identical clean
//! ownership model to `flash_backup.rs`) so USB Bulk OUT runs at full speed (~600 KB/s) with
//! per-sector IEEE CRC32 + automatic retries and final hardware SHA-256 verification before
//! cold-rebooting into standalone OpenRig or factory stock IK firmware.

use crate::sdp::{
    BUNDLED_BOOT_STUB, BUNDLED_COLD_BIN, BUNDLED_FW_BIN, BUNDLED_FW_VERSION, BUNDLED_NAMB_BIN,
};
use crate::pedal_session::poll_flash;
use pod_midi::tonex::{crc32_ieee, sha256_bytes, sha256_hex, TonexEvent, TonexMidi};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SECTOR_SIZE: usize = 4096;
/// QSPI layout of the installed image: FCB, IVT, boot stub + boot_meta, then the firmware slot and
/// the default NAM capture. Firmware v1.2.11 grew the slot from 128 KB to 136 KB.
const FW_SLOT_OFFSET: usize = 0x3000;
const FW_SLOT_SIZE: usize = 0x2_2000; // 136 KB
/// Largest firmware binary: the OCRAM code region in link_fw.ld (134 KB from 0x2022_0000) minus
/// the 64-byte IVT gap before 0x2022_0040, where the binary starts.
const FW_MAX_LEN: usize = 0x2_2000 - 0x40; // the whole slot, less the IVT (fw v1.3.53+)
const NAMB_OFFSET: usize = FW_SLOT_OFFSET + FW_SLOT_SIZE; // 0x2_5000
const NAMB_MAX_LEN: usize = 12 * 1024;
/// SDRAM cold-code blob in QSPI flash (128 KB slot at 0x2_8000..0x4_8000 since fw v1.3.53, was
/// 64 KB; AHB 0x6002_8000). Must match COLD_FLASH_MAX in the firmware's cold.h.
/// Loaded directly by `sdram_init()` on cold flash boot before `persist_load_from_flash()`.
const COLD_OFFSET: usize = NAMB_OFFSET + NAMB_MAX_LEN; // 0x2_8000
const COLD_MAX_LEN: usize = 128 * 1024;
const OPENRIG_IMAGE_SIZE: usize = COLD_OFFSET + COLD_MAX_LEN; // 288 KB (72 x 4 KB sectors)
const MAX_SECTOR_RETRIES: u8 = 3;

const FLASH_CANCEL_MSG: &str = "Cancelled — sectors already committed stay on flash. If the pedal no \
longer boots, hold the stomp switch while plugging USB (SDP), reload Step 1, and use Step 2 Restore.";

/// Boot-critical sectors (FCB @ 0x0, IVT @ 0x1000) are written last so an interrupted install is
/// more likely to leave a bootable or ROM-recoverable image.
fn sector_write_order(total_sectors: usize) -> Vec<usize> {
    if total_sectors <= 2 {
        return (0..total_sectors).collect();
    }
    let mut order: Vec<usize> = (2..total_sectors).collect();
    order.push(1);
    order.push(0);
    order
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
        #[allow(dead_code)]
        rebooted: bool,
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

    pub fn start(kind: FlashOpKind, mut dev: TonexMidi, ctx: eframe::egui::Context) -> Self {
        let (init_headline, init_detail) = match &kind {
            FlashOpKind::InstallOpenRig => (
                format!("Preparing OpenRig {BUNDLED_FW_VERSION} install…"),
                "Reading verified QSPI FCB from pedal".to_string(),
            ),
            FlashOpKind::RestoreStock(_) => (
                "Verifying stock backup file…".to_string(),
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
            let set_status = |st: FlashOpStatus, force_repaint: bool| {
                if let Ok(mut s) = shared_bg.lock() {
                    *s = st;
                }
                if force_repaint {
                    ctx.request_repaint();
                }
            };

            let mut unlocked = false;
            let op_res = match &kind {
                FlashOpKind::InstallOpenRig => {
                    run_install_worker(&mut dev, &cancel_bg, &mut unlocked, &mut |frac, headline, detail| {
                        let now = Instant::now();
                        if now.duration_since(last_ui) >= Duration::from_millis(40) || frac >= 0.99 {
                            last_ui = now;
                            set_status(
                                FlashOpStatus::Running {
                                    kind: kind.clone(),
                                    fraction: frac,
                                    headline: headline.to_string(),
                                    detail: detail.to_string(),
                                },
                                true,
                            );
                        }
                    })
                }
                FlashOpKind::RestoreStock(path) => {
                    run_restore_worker(path, &mut dev, &cancel_bg, &mut unlocked, &mut |frac, headline, detail| {
                        let now = Instant::now();
                        if now.duration_since(last_ui) >= Duration::from_millis(40) || frac >= 0.99 {
                            last_ui = now;
                            set_status(
                                FlashOpStatus::Running {
                                    kind: kind.clone(),
                                    fraction: frac,
                                    headline: headline.to_string(),
                                    detail: detail.to_string(),
                                },
                                true,
                            );
                        }
                    })
                }
            };

            match op_res {
                Ok((summary, sha_hex, rebooted)) => {
                    set_status(
                        FlashOpStatus::Done {
                            kind: kind.clone(),
                            summary,
                            sha256_hex: sha_hex,
                            rebooted,
                        },
                        true,
                    );
                    if rebooted {
                        drop(dev);
                        let _ = return_tx.send(None);
                    } else {
                        let _ = return_tx.send(Some(dev));
                    }
                }
                Err(error) => {
                    if unlocked {
                        let _ = dev.flash_write_end(3);
                    }
                    set_status(FlashOpStatus::Failed { kind: kind.clone(), error }, true);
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
        self.shared.lock().map(|s| s.clone()).unwrap_or(FlashOpStatus::Idle)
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

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn fetch_fcb_512(dev: &mut TonexMidi, cancel: &AtomicBool) -> Result<[u8; 512], String> {
    let mut part0: Option<Vec<u8>> = None;
    let mut part1: Option<Vec<u8>> = None;

    for _attempt in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Install cancelled before writing flash.".into());
        }
        dev.request_flash_fcb()
            .map_err(|e| format!("Failed to request QSPI FCB: {e}"))?;
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err("Install cancelled before writing flash.".into());
            }
            if let Some(TonexEvent::FlashFcbPart { part, data }) =
                poll_flash(dev, Duration::from_millis(80))?
            {
                if part == 0x7F {
                    return Err("Pedal could not initialize QSPI flash to read FCB.".into());
                } else if part == 0 && data.len() >= 256 {
                    part0 = Some(data[..256].to_vec());
                } else if part == 1 && data.len() >= 256 {
                    part1 = Some(data[..256].to_vec());
                }
                if part0.is_some() && part1.is_some() {
                    break;
                }
            }
        }
        if part0.is_some() && part1.is_some() {
            break;
        }
    }

    let (Some(p0), Some(p1)) = (part0, part1) else {
        return Err(format!(
            "No FCB response from pedal — click Step 1 ('Reload {BUNDLED_FW_VERSION} in RAM') first."
        ));
    };

    let mut fcb = [0u8; 512];
    fcb[..256].copy_from_slice(&p0);
    fcb[256..512].copy_from_slice(&p1);
    if &fcb[0..4] != b"FCFB" {
        return Err(format!(
            "Invalid FlexSPI Configuration Block signature ({:02X} {:02X} {:02X} {:02X}) — aborted safely.",
            fcb[0], fcb[1], fcb[2], fcb[3]
        ));
    }
    Ok(fcb)
}

fn build_openrig_qspi_image(fcb: &[u8; 512]) -> Result<Vec<u8>, String> {
    if BUNDLED_BOOT_STUB.len() > 128 {
        return Err(format!(
            "Bundled boot stub too large ({} B > 128 B).",
            BUNDLED_BOOT_STUB.len()
        ));
    }
    if BUNDLED_FW_BIN.len() > FW_MAX_LEN {
        return Err(format!(
            "Bundled firmware too large ({} B > {FW_MAX_LEN} B).",
            BUNDLED_FW_BIN.len()
        ));
    }
    if BUNDLED_NAMB_BIN.len() > NAMB_MAX_LEN {
        return Err(format!(
            "Bundled default NAMB too large ({} B > 12 KB).",
            BUNDLED_NAMB_BIN.len()
        ));
    }
    if BUNDLED_COLD_BIN.len() > COLD_MAX_LEN {
        return Err(format!(
            "Bundled SDRAM cold blob too large ({} B > 128 KB).",
            BUNDLED_COLD_BIN.len()
        ));
    }
    if !BUNDLED_COLD_BIN.is_empty() && BUNDLED_COLD_BIN.get(0..4) != Some(b"COLD") {
        return Err("Bundled SDRAM cold blob is missing its 'COLD' magic header.".into());
    }

    let mut img = vec![0xFFu8; OPENRIG_IMAGE_SIZE];

    // 0x0000..0x0200: Verified 512-byte NXP FlexSPI Configuration Block (FCB)
    img[0x0000..0x0200].copy_from_slice(fcb);

    // 0x1000..0x1020: NXP i.MX RT1061 Image Vector Table (IVT)
    let ivt: [u32; 8] = [
        0x4020_00D1,
        0x6000_2000,
        0,
        0,
        0x6000_1020,
        0x6000_1000,
        0,
        0,
    ];
    for (i, &w) in ivt.iter().enumerate() {
        write_u32_le(&mut img, 0x1000 + i * 4, w);
    }

    // 0x1020..0x102C: BootData
    let boot_data: [u32; 3] = [0x6000_0000, OPENRIG_IMAGE_SIZE as u32, 0];
    for (i, &w) in boot_data.iter().enumerate() {
        write_u32_le(&mut img, 0x1020 + i * 4, w);
    }

    // 0x2000..0x2000+stub.len(): XIP ARM Thumb RAM-copy boot stub
    img[0x2000..0x2000 + BUNDLED_BOOT_STUB.len()].copy_from_slice(BUNDLED_BOOT_STUB);

    // 0x2080..0x20A0: boot_meta_t ("ORBG" magic + OCRAM load addresses/lengths)
    let fw_len_aligned4 = ((BUNDLED_FW_BIN.len() + 3) & !3) as u32;
    let namb_len_aligned4 = ((BUNDLED_NAMB_BIN.len() + 3) & !3) as u32;
    let boot_meta: [u32; 8] = [
        0x4742_524F, // "ORBG"
        0x6000_0000 + FW_SLOT_OFFSET as u32,
        0x2022_0040,
        fw_len_aligned4,
        0x6000_0000 + NAMB_OFFSET as u32,
        0x2027_D000,
        namb_len_aligned4,
        0x2022_0041,
    ];
    for (i, &w) in boot_meta.iter().enumerate() {
        write_u32_le(&mut img, 0x2080 + i * 4, w);
    }

    // 0x3000..: OpenRig firmware binary
    img[FW_SLOT_OFFSET..FW_SLOT_OFFSET + BUNDLED_FW_BIN.len()].copy_from_slice(BUNDLED_FW_BIN);

    // 0x25000..: Default NAM A2-Lite weights
    img[NAMB_OFFSET..NAMB_OFFSET + BUNDLED_NAMB_BIN.len()].copy_from_slice(BUNDLED_NAMB_BIN);

    // 0x28000..: SDRAM cold-code blob (loaded via live FlexSPI AHB at 0x6002_8000 on cold boot)
    if !BUNDLED_COLD_BIN.is_empty() {
        img[COLD_OFFSET..COLD_OFFSET + BUNDLED_COLD_BIN.len()].copy_from_slice(BUNDLED_COLD_BIN);
    }

    Ok(img)
}

fn begin_flash_write(
    dev: &mut TonexMidi,
    start: u32,
    total: u32,
    cancel: &AtomicBool,
    unlocked: &mut bool,
) -> Result<(), String> {
    while dev.poll().is_some() {}
    dev.flash_write_begin(start, total)
        .map_err(|e| format!("Failed to start flash writer: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled before writing flash.".into());
        }
        if let Some(TonexEvent::FlashWriteBeginAck { ok }) =
            poll_flash(dev, Duration::from_millis(80))?
        {
            if ok {
                *unlocked = true;
                return Ok(());
            } else {
                return Err(format!(
                    "Pedal rejected flash write unlock (check flash size / fw {BUNDLED_FW_VERSION})."
                ));
            }
        }
    }
    Err(format!(
        "Timed out waiting for flash writer unlock — click Step 1 ('Reload {BUNDLED_FW_VERSION} in RAM') first."
    ))
}

struct StreamStats {
    written_sectors: usize,
    skipped_sectors: usize,
    elapsed_s: f32,
}

fn stream_sectors(
    dev: &mut TonexMidi,
    data: &[u8],
    label: &str,
    frac_start: f32,
    frac_span: f32,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(f32, &str, &str),
) -> Result<StreamStats, String> {
    let total_bytes = data.len();
    let started = Instant::now();
    let mut written_sectors = 0usize;
    let mut skipped_sectors = 0usize;

    let sectors: Vec<&[u8]> = data.chunks(SECTOR_SIZE).collect();
    let total_sectors = sectors.len();
    let order = sector_write_order(total_sectors);
    let mut sectors_committed = 0usize;

    for &sec_idx in &order {
        if cancel.load(Ordering::Relaxed) {
            return Err(FLASH_CANCEL_MSG.into());
        }
        let sector = sectors[sec_idx];
        let flash_off = (sec_idx * SECTOR_SIZE) as u32;
        let crc = crc32_ieee(sector);

        let mut committed = false;
        let mut last_err = String::new();

        for attempt in 0..=MAX_SECTOR_RETRIES {
            if cancel.load(Ordering::Relaxed) {
                return Err(FLASH_CANCEL_MSG.into());
            }
            // Drain stale events before sending sector chunks
            while dev.poll().is_some() {}

            dev.flash_write_chunk(0, sector)
                .map_err(|e| format!("USB MIDI error sending sector {sec_idx}: {e}"))?;
            dev.flash_write_commit_sector(flash_off, sector.len() as u16, crc)
                .map_err(|e| format!("USB MIDI error committing sector {sec_idx}: {e}"))?;

            let deadline = Instant::now() + Duration::from_secs(4);
            let mut ack_status: Option<u8> = None;
            while Instant::now() < deadline {
                if let Some(TonexEvent::FlashSectorAck { status }) =
                    poll_flash(dev, Duration::from_millis(50))?
                {
                    ack_status = Some(status);
                    break;
                }
            }

            match ack_status {
                Some(0) => {
                    written_sectors += 1;
                    committed = true;
                    break;
                }
                Some(5) => {
                    skipped_sectors += 1;
                    committed = true;
                    break;
                }
                Some(1) => {
                    last_err = format!(
                        "Sector 0x{flash_off:06X} CRC32 mismatch (attempt {}/{})",
                        attempt + 1,
                        MAX_SECTOR_RETRIES + 1
                    );
                    continue;
                }
                Some(2) => {
                    return Err(format!(
                        "Flash write/verify error at 0x{flash_off:06X} — aborted safely."
                    ));
                }
                Some(3) => {
                    return Err("Flash writer session not unlocked on pedal.".into());
                }
                Some(4) => {
                    return Err(format!("Pedal rejected sector bounds at 0x{flash_off:06X}."));
                }
                Some(other) => {
                    return Err(format!(
                        "Unexpected flash sector status {other} at 0x{flash_off:06X}."
                    ));
                }
                None => {
                    last_err = format!(
                        "Timed out waiting for sector 0x{flash_off:06X} ack (attempt {}/{})",
                        attempt + 1,
                        MAX_SECTOR_RETRIES + 1
                    );
                    continue;
                }
            }
        }

        if !committed {
            return Err(format!(
                "{last_err}. {FLASH_CANCEL_MSG}"
            ));
        }

        sectors_committed += 1;
        let done_bytes = (sectors_committed * SECTOR_SIZE).min(total_bytes);
        let pct = sectors_committed as f32 / total_sectors.max(1) as f32;
        let detail = crate::flash_backup::transfer_detail(done_bytes, total_bytes, started.elapsed().as_secs_f32());
        on_progress(
            frac_start + frac_span * pct,
            &format!("{label} · {:.0}%", pct * 100.0),
            &format!("{detail} ({written_sectors} written, {skipped_sectors} identical)"),
        );
    }

    Ok(StreamStats {
        written_sectors,
        skipped_sectors,
        elapsed_s: started.elapsed().as_secs_f32().max(0.1),
    })
}

fn wait_write_end(
    dev: &mut TonexMidi,
    action: u8,
    timeout: Duration,
    expected_sha: &[u8; 32],
    unlocked: &mut bool,
    on_verify: Option<&mut dyn FnMut(u8)>,
) -> Result<[u8; 32], String> {
    while dev.poll().is_some() {}
    dev.flash_write_end(action)
        .map_err(|e| format!("Failed to finalize flash verification: {e}"))?;
    *unlocked = false;

    let mut on_verify = on_verify;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match poll_flash(dev, Duration::from_millis(100))? {
            Some(TonexEvent::FlashVerifyProgress { pct, .. }) => {
                if let Some(cb) = on_verify.as_mut() {
                    cb(pct.min(100));
                }
            }
            Some(TonexEvent::FlashWriteEndAck { ok, sha256 }) => {
                if !ok {
                    return Err("Pedal hardware SHA-256 verification failed.".into());
                }
                if &sha256 != expected_sha {
                    return Err(format!(
                        "Post-flash SHA-256 mismatch!\nExpected: {}\nReadback: {}",
                        sha256_hex(expected_sha),
                        sha256_hex(&sha256)
                    ));
                }
                return Ok(sha256);
            }
            _ => {}
        }
    }
    Err("Timed out waiting for post-flash SHA-256 verification.".into())
}

fn run_install_worker(
    dev: &mut TonexMidi,
    cancel: &AtomicBool,
    unlocked: &mut bool,
    on_progress: &mut dyn FnMut(f32, &str, &str),
) -> Result<(String, String, bool), String> {
    while dev.poll().is_some() {}

    // 1. Fetch verified 512-byte FCB from pedal
    on_progress(
        0.04,
        "Reading QSPI Flash Configuration Block…",
        "Verifying FCFB header from pedal ROM",
    );
    let fcb = fetch_fcb_512(dev, cancel)?;

    // 2. Build 160 KB bootable i.MX RT1061 QSPI image + expected SHA-256
    on_progress(
        0.08,
        &format!("Building OpenRig {BUNDLED_FW_VERSION} boot image…"),
        "160 KB (FCB + IVT + Boot Stub + FW + Default NAM)",
    );
    let image = build_openrig_qspi_image(&fcb)?;
    let expected_sha = sha256_bytes(&image);

    // 3. Unlock verified flash writer
    begin_flash_write(dev, 0, image.len() as u32, cancel, unlocked)?;

    // 4. Stream all 40 x 4 KB sectors with per-sector CRC32 + verify
    let stats = stream_sectors(
        dev,
        &image,
        &format!("Installing OpenRig {BUNDLED_FW_VERSION}"),
        0.10,
        0.82,
        cancel,
        on_progress,
    )?;

    // 5. Finalize: verify written range SHA-256 & preserve existing flash presets (or init on first install)
    on_progress(
        0.95,
        "Verifying SHA-256 & preserving presets…",
        "Checking firmware integrity on pedal flash",
    );
    let verified_sha = wait_write_end(dev, 1, Duration::from_secs(15), &expected_sha, unlocked, None)?;
    let hex = sha256_hex(&verified_sha);
    let summary = format!(
        "Installed OpenRig {BUNDLED_FW_VERSION} ({:.1}s, {} written / {} skipped) — ready to play!",
        stats.elapsed_s, stats.written_sectors, stats.skipped_sectors
    );
    Ok((summary, hex, false))
}

/// Result of 5-layer validation of an OpenRig ToneX One stock QSPI flash backup.
pub struct ValidatedStockBackup {
    pub data: Vec<u8>,
    pub sha256: [u8; 32],
    pub sha256_hex: String,
    pub sidecar_text: String,
}

fn parse_openrig_sidecar(text: &str) -> Result<String, String> {
    let token = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if token.len() < 64 || !token[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid .sha256 sidecar format — refused.".into());
    }
    let has_device = text.contains("# Device: ToneX One (MIMXRT1061)");
    let has_verified = text.contains("# Verified: MCU double-pass SHA-256 == PC SHA-256");
    if !has_device || !has_verified {
        return Err(
            "The .sha256 file was not created by OpenRig's verified ToneX One backup — refused."
                .into(),
        );
    }
    Ok(token[..64].to_string())
}

fn validate_stock_backup_bytes(data: &[u8]) -> Result<(), String> {
    if data.len() < 1024 * 1024
        || data.len() > 64 * 1024 * 1024
        || !data.len().is_power_of_two()
        || (data.len() % SECTOR_SIZE) != 0
    {
        return Err(format!(
            "Invalid backup size ({} bytes; expected a 16 MB QSPI flash dump) — refused.",
            data.len()
        ));
    }
    if &data[0..4] != b"FCFB" {
        return Err(
            "Not a ToneX One firmware backup (missing NXP FCB 'FCFB' header at 0x000000) — refused."
                .into(),
        );
    }
    if data[0x1000] != 0xD1 || !matches!(data[0x1003], 0x40 | 0x41) {
        return Err(
            "Not a bootable i.MX RT106x firmware backup (missing NXP IVT header at 0x001000) — refused."
                .into(),
        );
    }
    if &data[0x2080..0x2084] == b"ORBG" {
        return Err(
            "This dump already has OpenRig installed, not factory stock firmware — refused.".into(),
        );
    }
    Ok(())
}

/// Validates a `.bin` stock backup and its companion OpenRig `.sha256` sidecar using 5 layers:
/// 1) OpenRig `.sha256` sidecar metadata, 2) power-of-2 QSPI flash size, 3) NXP FCB `"FCFB"`,
/// 4) NXP IVT header at `0x1000`, 5) not an OpenRig `"ORBG"` dump + bit-exact SHA-256 match.
pub fn validate_stock_backup_file(bin_path: &Path) -> Result<ValidatedStockBackup, String> {
    let sha_path = bin_path.with_extension("sha256");
    let sidecar_text = std::fs::read_to_string(&sha_path).map_err(|_| {
        format!(
            "Missing OpenRig verification file ({}). Keep the .bin and .sha256 files in the same folder.",
            sha_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("backup.sha256")
        )
    })?;
    let expected_hex = parse_openrig_sidecar(&sidecar_text)?;

    let data = std::fs::read(bin_path)
        .map_err(|e| format!("Failed to read stock backup ({}): {e}", bin_path.display()))?;
    validate_stock_backup_bytes(&data)?;

    let sha256 = sha256_bytes(&data);
    let sha256_hex = sha256_hex(&sha256);
    if sha256_hex != expected_hex {
        return Err(format!(
            "Stock backup file is CORRUPTED or modified (SHA-256 mismatch) — refused!\nExpected: {}\nActual:   {}",
            &expected_hex[..16],
            &sha256_hex[..16]
        ));
    }

    Ok(ValidatedStockBackup {
        data,
        sha256,
        sha256_hex,
        sidecar_text,
    })
}

fn run_restore_worker(
    bin_path: &Path,
    dev: &mut TonexMidi,
    cancel: &AtomicBool,
    unlocked: &mut bool,
    on_progress: &mut dyn FnMut(f32, &str, &str),
) -> Result<(String, String, bool), String> {
    // 1. Read and cryptographically verify backup file BEFORE touching flash!
    on_progress(
        0.02,
        "Verifying stock backup integrity…",
        "Checking FCB, IVT, OpenRig signature & SHA-256 before flashing",
    );
    let valid = validate_stock_backup_file(bin_path)?;
    let data = valid.data;
    let file_sha = valid.sha256;
    if cancel.load(Ordering::Relaxed) {
        return Err("Restore cancelled before writing flash.".into());
    }

    // 2. Unlock verified flash writer
    on_progress(
        0.05,
        "Starting factory stock restore…",
        "Unlocking verified QSPI flash writer",
    );
    begin_flash_write(dev, 0, data.len() as u32, cancel, unlocked)?;

    // 3. Stream all 4 KB sectors (MCU automatically skips identical sectors with status 5!)
    let stats = stream_sectors(
        dev,
        &data,
        "Restoring Stock Firmware",
        0.06,
        0.86,
        cancel,
        on_progress,
    )?;

    // 4. Full-chip SHA-256 verify + cold reboot into stock IK firmware!
    on_progress(
        0.95,
        "Verifying full-chip SHA-256…",
        "Confirming bit-exact factory restore before rebooting to stock",
    );
    let verify_started = Instant::now();
    let mut on_verify_pct = |pct: u8| {
        let secs = verify_started.elapsed().as_secs();
        on_progress(
            0.90 + 0.09 * (pct as f32 / 100.0),
            &format!("Verifying full-chip SHA-256 ({pct}%)…"),
            &format!("Confirming bit-exact factory restore ({secs}s)"),
        );
    };
    let verified_sha = wait_write_end(
        dev,
        2,
        Duration::from_secs(60),
        &file_sha,
        unlocked,
        Some(&mut on_verify_pct),
    )?;
    let hex = sha256_hex(&verified_sha);
    let summary = format!(
        "Factory stock firmware restored ({:.1}s, {} written / {} identical skipped) · Rebooting to stock IK firmware…",
        stats.elapsed_s, stats.written_sectors, stats.skipped_sectors
    );
    Ok((summary, hex, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The installed image: boot_meta points at the firmware and default capture where they are,
    /// and the bundled firmware fits the 136 KB slot and the RAM code region.
    #[test]
    fn install_image_layout_matches_boot_meta() {
        let fcb = [0u8; 512];
        let img = build_openrig_qspi_image(&fcb).expect("bundled firmware fits");
        assert_eq!(img.len(), 0x4_8000);
        let u32_at = |o: usize| u32::from_le_bytes(img[o..o + 4].try_into().unwrap());
        assert_eq!(u32_at(0x2080), 0x4742_524F); // "ORBG"
        assert_eq!(u32_at(0x2084), 0x6000_3000); // firmware in flash
        assert_eq!(u32_at(0x2088), 0x2022_0040); // firmware in RAM
        assert_eq!(u32_at(0x208C) as usize, (BUNDLED_FW_BIN.len() + 3) & !3);
        assert_eq!(u32_at(0x2090), 0x6002_5000); // default capture in flash
        assert_eq!(&img[FW_SLOT_OFFSET..FW_SLOT_OFFSET + BUNDLED_FW_BIN.len()], BUNDLED_FW_BIN);
        assert_eq!(&img[NAMB_OFFSET..NAMB_OFFSET + BUNDLED_NAMB_BIN.len()], BUNDLED_NAMB_BIN);
        assert_eq!(&img[COLD_OFFSET..COLD_OFFSET + BUNDLED_COLD_BIN.len()], BUNDLED_COLD_BIN);
        assert!(BUNDLED_FW_BIN.len() <= FW_MAX_LEN && FW_MAX_LEN <= FW_SLOT_SIZE);
        assert!(BUNDLED_COLD_BIN.len() <= COLD_MAX_LEN);
        // Nothing of the firmware spills into the capture's sectors, nor capture into cold blob.
        assert!(FW_SLOT_OFFSET + BUNDLED_FW_BIN.len() <= NAMB_OFFSET);
        assert!(NAMB_OFFSET + BUNDLED_NAMB_BIN.len() <= COLD_OFFSET);
    }

    fn synthetic_stock_dump() -> Vec<u8> {
        let mut data = vec![0xFFu8; 1024 * 1024]; // 1 MB power-of-2 QSPI image
        data[0..4].copy_from_slice(b"FCFB");
        data[0x1000] = 0xD1;
        data[0x1003] = 0x40;
        data
    }

    fn sidecar_for(data: &[u8]) -> String {
        let hex = sha256_hex(&sha256_bytes(data));
        format!(
            "{hex}  tonex_one_stock_test.bin\n\
             # Device: ToneX One (MIMXRT1061)\n\
             # Verified: MCU double-pass SHA-256 == PC SHA-256\n"
        )
    }

    #[test]
    fn stock_backup_validator_enforces_all_five_layers() {
        let tmp = std::env::temp_dir().join(format!(
            "openrig_backup_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let bin = tmp.join("stock.bin");
        let sha = bin.with_extension("sha256");

        // 1. Valid stock dump + OpenRig sidecar passes
        let good = synthetic_stock_dump();
        std::fs::write(&bin, &good).unwrap();
        std::fs::write(&sha, sidecar_for(&good)).unwrap();
        assert!(validate_stock_backup_file(&bin).is_ok());

        // 2. Corrupted byte fails SHA-256 check
        let mut flipped = good.clone();
        flipped[0x5000] ^= 0x01;
        std::fs::write(&bin, &flipped).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("SHA-256 mismatch"));

        // 3. Random non-OpenRig .sha256 sidecar is rejected
        std::fs::write(&bin, &good).unwrap();
        let hex = sha256_hex(&sha256_bytes(&good));
        std::fs::write(&sha, format!("{hex}  random.bin\n")).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("not created by OpenRig"));

        // 4. OpenRig ("ORBG") dump is rejected as not factory stock
        let mut openrig = good.clone();
        openrig[0x2080..0x2084].copy_from_slice(b"ORBG");
        std::fs::write(&bin, &openrig).unwrap();
        std::fs::write(&sha, sidecar_for(&openrig)).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("already has OpenRig installed"));

        // 5. Random non-FCB / non-IVT / wrong-size files are rejected
        assert!(validate_stock_backup_bytes(b"hello world").is_err());
        let mut no_fcb = good.clone();
        no_fcb[0..4].copy_from_slice(b"PDF%");
        assert!(validate_stock_backup_bytes(&no_fcb)
            .err()
            .unwrap()
            .contains("FCFB"));
        let mut no_ivt = good.clone();
        no_ivt[0x1000] = 0x00;
        assert!(validate_stock_backup_bytes(&no_ivt)
            .err()
            .unwrap()
            .contains("IVT"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn install_sector_order_writes_boot_headers_last() {
        let order = sector_write_order(40);
        assert_eq!(order.len(), 40);
        assert_eq!(order[0], 2);
        assert_eq!(order[order.len() - 2], 1);
        assert_eq!(order[order.len() - 1], 0);
    }

    #[test]
    fn install_image_never_overlaps_persisted_preset_storage() {
        // Firmware install writes 0x00000..OPENRIG_IMAGE_SIZE; user presets live at
        // QSPI_PERSIST_HDR_OFF (0x10_0000) and QSPI_PERSIST_POOL_OFF (0x11_0000).
        const QSPI_PERSIST_HDR_OFF: usize = 0x10_0000;
        assert!(
            OPENRIG_IMAGE_SIZE <= QSPI_PERSIST_HDR_OFF,
            "Install image 0x{:X} must never touch persisted preset storage at 0x{:X}",
            OPENRIG_IMAGE_SIZE,
            QSPI_PERSIST_HDR_OFF
        );
    }
}
