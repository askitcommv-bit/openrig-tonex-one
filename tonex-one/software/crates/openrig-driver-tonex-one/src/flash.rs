//! Verified ToneX One QSPI flash backup, Open Firmware install, and factory stock restore.
//!
//! Pure protocol layer with zero UI dependencies: runs on a dedicated background worker thread
//! borrowing `TonexMidi` exclusively for full-speed USB-MIDI transfers with per-chunk / per-sector
//! IEEE CRC32 verification and full hardware SHA-256 readback checks.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pod_midi::tonex::{
    crc32_ieee, sha256_bytes, sha256_hex, TonexEvent, TonexFlashInfo, TonexMidi,
};
use tonex_sdp::{
    BUNDLED_BOOT_STUB, BUNDLED_COLD_BIN, BUNDLED_FW_BIN, BUNDLED_FW_VERSION, BUNDLED_NAMB_BIN,
};

const CHUNK_SIZE: usize = 512;
const BURST_CHUNKS: usize = 4;
const SECTOR_SIZE: usize = 4096;
const FW_SLOT_OFFSET: usize = 0x3000;
const FW_SLOT_SIZE: usize = 0x2_2000;
const FW_MAX_LEN: usize = FW_SLOT_SIZE - 0x40;
const NAMB_OFFSET: usize = FW_SLOT_OFFSET + FW_SLOT_SIZE; // 0x2_5000
const NAMB_MAX_LEN: usize = 12 * 1024;
const COLD_OFFSET: usize = NAMB_OFFSET + NAMB_MAX_LEN; // 0x2_8000
const COLD_MAX_LEN: usize = 128 * 1024;
const OPENRIG_IMAGE_SIZE: usize = COLD_OFFSET + COLD_MAX_LEN; // 288 KB (72 x 4 KB sectors)
const MAX_SECTOR_RETRIES: u8 = 3;

const FLASH_CANCEL_MSG: &str = "Cancelled - sectors already committed stay on flash. If the pedal no \
longer boots, hold the stomp switch while plugging USB (SDP), run Step 1 RAM Boot, and run Restore Stock Backup.";

/// Progress snapshot emitted during flash backup, install, or stock restore.
pub struct FlashProgress<'a> {
    pub fraction: f32,
    pub stage: &'a str,
    pub detail: &'a str,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
}

/// Outcome of a flash worker run.
pub struct FlashOutcome {
    pub message: String,
    pub saved_file: Option<PathBuf>,
    pub rebooted: bool,
}

fn poll_flash(dev: &TonexMidi, timeout: Duration) -> Result<Option<TonexEvent>, String> {
    Ok(dev.poll_timeout(timeout))
}

pub fn transfer_detail(done_bytes: usize, total_bytes: usize, elapsed_s: f32) -> String {
    let done_kb = done_bytes / 1024;
    let total_kb = (total_bytes / 1024).max(1);
    let secs = elapsed_s.max(0.05);
    let rate_kbs = (done_bytes as f32 / 1024.0) / secs;
    if rate_kbs > 1.0 && done_bytes < total_bytes {
        let rem_s = ((total_bytes - done_bytes) as f32 / 1024.0) / rate_kbs;
        format!("{done_kb} / {total_kb} KB · {rate_kbs:.0} KB/s · ~{rem_s:.0}s left")
    } else {
        format!("{done_kb} / {total_kb} KB · {rate_kbs:.0} KB/s")
    }
}

/// Boot-critical sectors (FCB @ 0x0, IVT @ 0x1000) are written last so an interrupted write
/// leaves the pedal recoverable.
fn sector_write_order(total_sectors: usize) -> Vec<usize> {
    if total_sectors <= 2 {
        return (0..total_sectors).collect();
    }
    let mut order: Vec<usize> = (2..total_sectors).collect();
    order.push(1);
    order.push(0);
    order
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

/// Find the newest verified stock backup `.bin` (with matching `.sha256` sidecar) under `backups_dir`.
pub fn find_latest_verified_backup(backups_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(backups_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("bin")
            && path.with_extension("sha256").is_file()
        {
            if let Ok(meta) = entry.metadata() {
                if let Ok(mod_t) = meta.modified() {
                    candidates.push((mod_t, path));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates
        .into_iter()
        .map(|(_, p)| p)
        .find(|p| validate_stock_backup_file(p).is_ok())
}

/// Step 2: Read-only double-SHA-256 verified stock QSPI flash backup.
pub fn run_backup(
    dev: &mut TonexMidi,
    backups_dir: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    while dev.poll().is_some() {}

    on_progress(FlashProgress {
        fraction: 0.02,
        stage: "Detecting QSPI flash chip...",
        detail: "Reading JEDEC ID (read-only)",
        bytes_done: None,
        bytes_total: None,
    });

    let mut info: Option<TonexFlashInfo> = None;
    for _ in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Backup cancelled (read-only - nothing written to flash).".into());
        }
        dev.request_flash_info()
            .map_err(|e| format!("Failed to query flash chip: {e}"))?;
        let deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < deadline {
            if let Some(TonexEvent::FlashInfo(fi)) = poll_flash(dev, Duration::from_millis(80))? {
                info = Some(fi);
                break;
            }
        }
        if info.is_some() {
            break;
        }
    }
    let info = info.ok_or_else(|| {
        format!(
            "No response from flash driver - run Step 1 (RAM Boot Open Firmware {BUNDLED_FW_VERSION}) first."
        )
    })?;
    if !info.ok || info.flash_size < 512 * 1024 || info.flash_size > 64 * 1024 * 1024 {
        return Err(format!(
            "Could not detect QSPI flash (ok={}, size={}, JEDEC={}).",
            info.ok,
            info.flash_size,
            info.jedec_hex()
        ));
    }

    let summary = info.summary();
    on_progress(FlashProgress {
        fraction: 0.05,
        stage: &format!("Verifying {summary}..."),
        detail: "Double-read hardware SHA-256 check (watch the pedal LEDs)",
        bytes_done: None,
        bytes_total: Some(info.flash_size as u64),
    });
    dev.request_flash_sha256()
        .map_err(|e| format!("Failed to request hardware SHA-256: {e}"))?;

    let sha_deadline = Instant::now() + Duration::from_secs(300);
    let mut hw_sha256: Option<[u8; 32]> = None;
    while Instant::now() < sha_deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("Backup cancelled (read-only - nothing written to flash).".into());
        }
        if let Some(TonexEvent::FlashSha256 { status, sha256 }) =
            poll_flash(dev, Duration::from_millis(100))?
        {
            if status != 0 {
                return Err(format!(
                    "Hardware SHA-256 check failed (status {status}) on {summary}."
                ));
            }
            hw_sha256 = Some(sha256);
            break;
        }
    }
    let hw_sha256 = hw_sha256.ok_or_else(|| {
        "Timed out waiting for hardware SHA-256 reply. Try Step 1 RAM Boot again and retry Step 2."
            .to_string()
    })?;

    let total_bytes = info.flash_size as usize;
    let total_chunks = total_bytes.div_ceil(CHUNK_SIZE);
    let mut buf = vec![0u8; total_bytes];
    let mut got = vec![false; total_chunks];
    let mut chunks_done = 0usize;
    let mut window_start = 0usize;
    let dl_started = Instant::now();

    let first_cnt = total_chunks.min(BURST_CHUNKS) as u8;
    dev.request_flash_burst(0, first_cnt)
        .map_err(|e| format!("Failed to start backup transfer: {e}"))?;
    let mut last_rx = Instant::now();
    let mut retries_in_window = 0u8;
    let mut last_ui = Instant::now() - Duration::from_secs(1);

    while chunks_done < total_chunks {
        if cancel.load(Ordering::Relaxed) {
            let _ = dev.send_flash_backup_done(false);
            return Err("Backup cancelled (read-only - nothing written to flash).".into());
        }
        if let Some(ev) = poll_flash(dev, Duration::from_millis(60))? {
            if let TonexEvent::FlashChunk {
                ok,
                offset,
                len,
                crc32,
                data,
            } = ev
            {
                if ok && data.len() == len as usize && !data.is_empty() && crc32_ieee(&data) == crc32
                {
                    let off = offset as usize;
                    let cidx = off / CHUNK_SIZE;
                    if cidx < total_chunks && off + data.len() <= buf.len() {
                        buf[off..off + data.len()].copy_from_slice(&data);
                        if !got[cidx] {
                            got[cidx] = true;
                            chunks_done += 1;
                        }
                        last_rx = Instant::now();

                        let mut advanced = false;
                        while window_start < total_chunks {
                            let w_end = (window_start + BURST_CHUNKS).min(total_chunks);
                            if got[window_start..w_end].iter().all(|&g| g) {
                                window_start = w_end;
                                retries_in_window = 0;
                                advanced = true;
                            } else {
                                break;
                            }
                        }
                        if advanced && window_start < total_chunks {
                            let cnt = (total_chunks - window_start).min(BURST_CHUNKS) as u8;
                            dev.request_flash_burst((window_start * CHUNK_SIZE) as u32, cnt)
                                .map_err(|e| format!("USB MIDI error during backup: {e}"))?;
                        }
                        if last_ui.elapsed() >= Duration::from_millis(50)
                            || chunks_done == total_chunks
                        {
                            last_ui = Instant::now();
                            let pct = chunks_done as f32 / total_chunks.max(1) as f32;
                            let done_b = (chunks_done * CHUNK_SIZE).min(total_bytes);
                            let det = transfer_detail(
                                done_b,
                                total_bytes,
                                dl_started.elapsed().as_secs_f32(),
                            );
                            on_progress(FlashProgress {
                                fraction: 0.08 + 0.90 * pct,
                                stage: &format!("Backing up {summary} ({:.0}%)", pct * 100.0),
                                detail: &det,
                                bytes_done: Some(done_b as u64),
                                bytes_total: Some(total_bytes as u64),
                            });
                        }
                    }
                }
            }
        } else if last_rx.elapsed() >= Duration::from_millis(160) {
            if retries_in_window >= 25 {
                let _ = dev.send_flash_backup_done(false);
                return Err("USB MIDI stalled during backup. Reconnect USB-C and try again.".into());
            }
            retries_in_window += 1;
            last_rx = Instant::now();
            let w_end = (window_start + BURST_CHUNKS).min(total_chunks);
            for cidx in window_start..w_end {
                if !got[cidx] {
                    let off = cidx * CHUNK_SIZE;
                    let len = (total_bytes - off).min(CHUNK_SIZE) as u16;
                    let _ = dev.request_flash_chunk(off as u32, len);
                }
            }
        }
    }

    on_progress(FlashProgress {
        fraction: 0.99,
        stage: "Verifying SHA-256 checksum...",
        detail: "Comparing PC digest against hardware",
        bytes_done: Some(total_bytes as u64),
        bytes_total: Some(total_bytes as u64),
    });

    let pc_sha = sha256_bytes(&buf);
    if pc_sha != hw_sha256 {
        let _ = dev.send_flash_backup_done(false);
        return Err(format!(
            "SHA-256 mismatch!\nMCU: {}\nPC:  {}",
            sha256_hex(&hw_sha256),
            sha256_hex(&pc_sha)
        ));
    }
    let hex = sha256_hex(&pc_sha);
    let path = save_verified_backup(backups_dir, info, &buf, &hex)
        .map_err(|e| format!("Failed to save backup file: {e}"))?;
    let _ = dev.send_flash_backup_done(true);

    let elapsed_s = dl_started.elapsed().as_secs_f32().max(0.1);
    Ok(FlashOutcome {
        message: format!(
            "Verified {summary} stock backup saved ({elapsed_s:.1}s, SHA-256 {}...).",
            &hex[..12]
        ),
        saved_file: Some(path),
        rebooted: false,
    })
}

fn save_verified_backup(
    dir: &Path,
    info: TonexFlashInfo,
    data: &[u8],
    sha_hex: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mb = info.flash_size / (1024 * 1024);
    let stem = format!(
        "tonex_one_stock_{}_{}MB_{}",
        info.jedec_hex(),
        mb,
        &sha_hex[..8]
    );
    let bin_path = dir.join(format!("{stem}.bin"));
    let sha_path = dir.join(format!("{stem}.sha256"));

    let tmp = bin_path.with_extension("bin.tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, &bin_path)?;

    let sha_text = format!(
        "{sha_hex}  {stem}.bin\n\
         # Device: ToneX One (MIMXRT1061)\n\
         # Flash: {}\n\
         # Size: {} bytes\n\
         # ROM API: 0x{:08X}\n\
         # Verified: MCU double-pass SHA-256 == PC SHA-256\n",
        info.summary(),
        info.flash_size,
        info.rom_version,
    );
    std::fs::write(&sha_path, sha_text)?;
    Ok(bin_path)
}

fn fetch_fcb_512(dev: &mut TonexMidi, cancel: &AtomicBool) -> Result<[u8; 512], String> {
    let mut part0: Option<Vec<u8>> = None;
    let mut part1: Option<Vec<u8>> = None;

    for _ in 0..4 {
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
            "No FCB response from pedal - run Step 1 (RAM Boot Open Firmware {BUNDLED_FW_VERSION}) first."
        ));
    };

    let mut fcb = [0u8; 512];
    fcb[..256].copy_from_slice(&p0);
    fcb[256..512].copy_from_slice(&p1);
    if &fcb[0..4] != b"FCFB" {
        return Err(format!(
            "Invalid FlexSPI Configuration Block signature ({:02X} {:02X} {:02X} {:02X}) - aborted safely.",
            fcb[0], fcb[1], fcb[2], fcb[3]
        ));
    }
    Ok(fcb)
}

pub fn build_openrig_qspi_image(fcb: &[u8; 512]) -> Result<Vec<u8>, String> {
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
    img[0x0000..0x0200].copy_from_slice(fcb);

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

    let boot_data: [u32; 3] = [0x6000_0000, OPENRIG_IMAGE_SIZE as u32, 0];
    for (i, &w) in boot_data.iter().enumerate() {
        write_u32_le(&mut img, 0x1020 + i * 4, w);
    }

    img[0x2000..0x2000 + BUNDLED_BOOT_STUB.len()].copy_from_slice(BUNDLED_BOOT_STUB);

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

    img[FW_SLOT_OFFSET..FW_SLOT_OFFSET + BUNDLED_FW_BIN.len()].copy_from_slice(BUNDLED_FW_BIN);
    img[NAMB_OFFSET..NAMB_OFFSET + BUNDLED_NAMB_BIN.len()].copy_from_slice(BUNDLED_NAMB_BIN);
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
            }
            return Err(format!(
                "Pedal rejected flash write unlock (check flash size / fw {BUNDLED_FW_VERSION})."
            ));
        }
    }
    Err(format!(
        "Timed out waiting for flash writer unlock - run Step 1 (RAM Boot Open Firmware {BUNDLED_FW_VERSION}) first."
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
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<StreamStats, String> {
    let total_bytes = data.len();
    let started = Instant::now();
    let mut written_sectors = 0usize;
    let mut skipped_sectors = 0usize;

    let sectors: Vec<&[u8]> = data.chunks(SECTOR_SIZE).collect();
    let total_sectors = sectors.len();
    let order = sector_write_order(total_sectors);
    let mut sectors_committed = 0usize;
    let mut last_ui = Instant::now() - Duration::from_secs(1);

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
                }
                Some(2) => {
                    return Err(format!(
                        "Flash write/verify error at 0x{flash_off:06X} - aborted safely."
                    ));
                }
                Some(3) => return Err("Flash writer session not unlocked on pedal.".into()),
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
                }
            }
        }

        if !committed {
            return Err(format!("{last_err}. {FLASH_CANCEL_MSG}"));
        }

        sectors_committed += 1;
        if last_ui.elapsed() >= Duration::from_millis(50) || sectors_committed == total_sectors {
            last_ui = Instant::now();
            let done_bytes = (sectors_committed * SECTOR_SIZE).min(total_bytes);
            let pct = sectors_committed as f32 / total_sectors.max(1) as f32;
            let det = format!(
                "{} ({written_sectors} written, {skipped_sectors} identical)",
                transfer_detail(done_bytes, total_bytes, started.elapsed().as_secs_f32())
            );
            on_progress(FlashProgress {
                fraction: frac_start + frac_span * pct,
                stage: &format!("{label} ({:.0}%)", pct * 100.0),
                detail: &det,
                bytes_done: Some(done_bytes as u64),
                bytes_total: Some(total_bytes as u64),
            });
        }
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
) -> Result<[u8; 32], String> {
    while dev.poll().is_some() {}
    dev.flash_write_end(action)
        .map_err(|e| format!("Failed to finalize flash verification: {e}"))?;
    *unlocked = false;

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(TonexEvent::FlashWriteEndAck { ok, sha256 }) =
            poll_flash(dev, Duration::from_millis(100))?
        {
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
    }
    Err("Timed out waiting for post-flash SHA-256 verification.".into())
}

/// Step 3: Install bundled OpenRig firmware permanently to QSPI flash (preserving saved presets).
pub fn run_install(
    dev: &mut TonexMidi,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    let mut unlocked = false;
    let res = (|| -> Result<FlashOutcome, String> {
        while dev.poll().is_some() {}
        on_progress(FlashProgress {
            fraction: 0.04,
            stage: "Reading QSPI Flash Configuration Block...",
            detail: "Verifying FCFB header from pedal ROM",
            bytes_done: None,
            bytes_total: None,
        });
        let fcb = fetch_fcb_512(dev, cancel)?;

        on_progress(FlashProgress {
            fraction: 0.08,
            stage: &format!("Building OpenRig {BUNDLED_FW_VERSION} boot image..."),
            detail: "288 KB (FCB + IVT + Boot Stub + FW + Default NAM + Cold Blob)",
            bytes_done: None,
            bytes_total: Some(OPENRIG_IMAGE_SIZE as u64),
        });
        let image = build_openrig_qspi_image(&fcb)?;
        let expected_sha = sha256_bytes(&image);

        begin_flash_write(dev, 0, image.len() as u32, cancel, &mut unlocked)?;
        let stats = stream_sectors(
            dev,
            &image,
            &format!("Installing OpenRig {BUNDLED_FW_VERSION}"),
            0.10,
            0.82,
            cancel,
            on_progress,
        )?;

        on_progress(FlashProgress {
            fraction: 0.95,
            stage: "Verifying SHA-256 & preserving presets...",
            detail: "Checking firmware integrity on pedal flash",
            bytes_done: Some(image.len() as u64),
            bytes_total: Some(image.len() as u64),
        });
        let verified_sha =
            wait_write_end(dev, 1, Duration::from_secs(15), &expected_sha, &mut unlocked)?;
        let hex = sha256_hex(&verified_sha);
        Ok(FlashOutcome {
            message: format!(
                "Installed OpenRig {BUNDLED_FW_VERSION} ({:.1}s, {} written / {} identical, SHA-256 {}...) - ready to play!",
                stats.elapsed_s,
                stats.written_sectors,
                stats.skipped_sectors,
                &hex[..12]
            ),
            saved_file: None,
            rebooted: false,
        })
    })();
    if res.is_err() && unlocked {
        let _ = dev.flash_write_end(3);
    }
    res
}

fn parse_openrig_sidecar(text: &str) -> Result<String, String> {
    let token = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if token.len() < 64 || !token[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid .sha256 sidecar format - refused.".into());
    }
    let has_device = text.contains("# Device: ToneX One (MIMXRT1061)");
    let has_verified = text.contains("# Verified: MCU double-pass SHA-256 == PC SHA-256");
    if !has_device || !has_verified {
        return Err(
            "The .sha256 file was not created by OpenRig's verified ToneX One backup - refused."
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
            "Invalid backup size ({} bytes; expected a 16 MB QSPI flash dump) - refused.",
            data.len()
        ));
    }
    if &data[0..4] != b"FCFB" {
        return Err(
            "Not a ToneX One firmware backup (missing NXP FCB 'FCFB' header at 0x000000) - refused."
                .into(),
        );
    }
    if data[0x1000] != 0xD1 || !matches!(data[0x1003], 0x40 | 0x41) {
        return Err(
            "Not a bootable i.MX RT106x firmware backup (missing NXP IVT header at 0x001000) - refused."
                .into(),
        );
    }
    if &data[0x2080..0x2084] == b"ORBG" {
        return Err(
            "This dump already has OpenRig installed, not factory stock firmware - refused.".into(),
        );
    }
    Ok(())
}

pub fn validate_stock_backup_file(bin_path: &Path) -> Result<(Vec<u8>, [u8; 32], String), String> {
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
    let sha_hex = sha256_hex(&sha256);
    if sha_hex != expected_hex {
        return Err(format!(
            "Stock backup file is CORRUPTED or modified (SHA-256 mismatch) - refused!\nExpected: {}\nActual:   {}",
            &expected_hex[..16],
            &sha_hex[..16]
        ));
    }
    Ok((data, sha256, sha_hex))
}

/// Restore factory stock firmware from a 5-layer verified OpenRig backup `.bin` + `.sha256`.
pub fn run_restore(
    dev: &mut TonexMidi,
    bin_path: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    let mut unlocked = false;
    let res = (|| -> Result<FlashOutcome, String> {
        on_progress(FlashProgress {
            fraction: 0.02,
            stage: "Verifying stock backup integrity...",
            detail: "Checking FCB, IVT, OpenRig signature & SHA-256 before flashing",
            bytes_done: None,
            bytes_total: None,
        });
        let (data, file_sha, _) = validate_stock_backup_file(bin_path)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Restore cancelled before writing flash.".into());
        }

        on_progress(FlashProgress {
            fraction: 0.05,
            stage: "Starting factory stock restore...",
            detail: "Unlocking verified QSPI flash writer",
            bytes_done: None,
            bytes_total: Some(data.len() as u64),
        });
        begin_flash_write(dev, 0, data.len() as u32, cancel, &mut unlocked)?;

        let stats = stream_sectors(
            dev,
            &data,
            "Restoring Stock Firmware",
            0.06,
            0.86,
            cancel,
            on_progress,
        )?;

        on_progress(FlashProgress {
            fraction: 0.95,
            stage: "Verifying full-chip SHA-256...",
            detail: "Confirming bit-exact factory restore before rebooting to stock",
            bytes_done: Some(data.len() as u64),
            bytes_total: Some(data.len() as u64),
        });
        let verified_sha =
            wait_write_end(dev, 2, Duration::from_secs(25), &file_sha, &mut unlocked)?;
        let hex = sha256_hex(&verified_sha);
        Ok(FlashOutcome {
            message: format!(
                "Factory stock firmware restored ({:.1}s, {} written / {} identical skipped, SHA-256 {}...) - rebooting to stock IK firmware.",
                stats.elapsed_s,
                stats.written_sectors,
                stats.skipped_sectors,
                &hex[..12]
            ),
            saved_file: None,
            rebooted: true,
        })
    })();
    if res.is_err() && unlocked {
        let _ = dev.flash_write_end(3);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_image_layout_matches_boot_meta() {
        let mut fcb = [0u8; 512];
        fcb[..4].copy_from_slice(b"FCFB");
        let img = build_openrig_qspi_image(&fcb).expect("bundled firmware fits");
        assert_eq!(img.len(), OPENRIG_IMAGE_SIZE);
        let u32_at = |o: usize| u32::from_le_bytes(img[o..o + 4].try_into().unwrap());
        assert_eq!(u32_at(0x2080), 0x4742_524F);
        assert_eq!(u32_at(0x2084), 0x6000_3000);
        assert_eq!(u32_at(0x2088), 0x2022_0040);
        assert_eq!(&img[0..4], b"FCFB");
    }

    #[test]
    fn sector_write_order_puts_boot_sectors_last() {
        let order = sector_write_order(6);
        assert_eq!(order, vec![2, 3, 4, 5, 1, 0]);
    }

    #[test]
    fn stock_backup_validation_rejects_openrig_and_corrupt_sidecar() {
        let mut fake = vec![0xFFu8; 1024 * 1024];
        fake[..4].copy_from_slice(b"FCFB");
        fake[0x1000] = 0xD1;
        fake[0x1003] = 0x40;
        assert!(validate_stock_backup_bytes(&fake).is_ok());

        fake[0x2080..0x2084].copy_from_slice(b"ORBG");
        assert!(validate_stock_backup_bytes(&fake).is_err());

        assert!(parse_openrig_sidecar("bad").is_err());
        let valid_sidecar = format!(
            "{}  test.bin\n# Device: ToneX One (MIMXRT1061)\n# Verified: MCU double-pass SHA-256 == PC SHA-256\n",
            "a".repeat(64)
        );
        assert_eq!(parse_openrig_sidecar(&valid_sidecar).unwrap(), "a".repeat(64));
    }
}
