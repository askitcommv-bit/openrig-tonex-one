//! High-speed, 100% Read-Only Verified Stock QSPI Flash Backup runner (Open Firmware v2.3+).
//!
//! Runs on a dedicated zero-frame-wait background thread (temporarily borrowing `TonexMidi` and
//! returning it cleanly on finish/cancel) so USB Bulk MIDI streams at wire speed (~500-750 KB/s)
//! with 1 KB chunks & 32 KB bursts — zero 16.7 ms UI frame stalls!
//!
//! Safety guarantees:
//! - Strictly read-only (`cmd 0x40..0x44` -> NXP ROM `flexspi_nor_read` only).
//! - MCU computes TWO full-chip SHA-256 passes (`Pass 1 == Pass 2`) with a Rainbow LED wave.
//! - Every 1024-byte chunk is verified with IEEE CRC32; dropped/corrupt chunks auto-retry.
//! - PC computes SHA-256 over the full image and requires exact match against MCU SHA-256
//!   before saving `.bin` + `.sha256` and triggering the pedal's Victory Rainbow LED celebration!

use crate::pedal_session::poll_flash;
use pod_midi::tonex::{crc32_ieee, sha256_bytes, sha256_hex, TonexEvent, TonexFlashInfo, TonexMidi};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CHUNK_SIZE: usize = 512; // 604B SysEx — safely under Windows midir's 1024B SysEx buffer!
const BURST_CHUNKS: usize = 4; // Matches midir's 4 WinMM SysEx buffers 1-to-1 -> zero drops!

#[derive(Debug, Clone)]
pub enum BackupStatus {
    Idle,
    Running {
        fraction: f32,
        headline: String,
        detail: String,
    },
    Verified {
        #[allow(dead_code)]
        path: PathBuf,
        sha256_hex: String,
        chip_summary: String,
        #[allow(dead_code)]
        size_bytes: u32,
        elapsed_s: f32,
    },
    Failed(String),
}

pub struct StockBackupJob {
    shared: Arc<Mutex<BackupStatus>>,
    cancel: Arc<AtomicBool>,
    return_rx: Receiver<TonexMidi>,
    finished: bool,
}

impl StockBackupJob {
    pub fn start(mut dev: TonexMidi, running_fw: Option<(u8, u8, u8)>, ctx: eframe::egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(BackupStatus::Running {
            fraction: 0.02,
            headline: "Detecting flash chip…".into(),
            detail: "Reading JEDEC ID (read-only)".into(),
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (return_tx, return_rx) = mpsc::channel();

        let shared_bg = Arc::clone(&shared);
        let cancel_bg = Arc::clone(&cancel);

        std::thread::spawn(move || {
            let mut last_ui = Instant::now() - Duration::from_secs(1);
            let set_status = |st: BackupStatus, force_repaint: bool| {
                if let Ok(mut s) = shared_bg.lock() {
                    *s = st;
                }
                if force_repaint {
                    ctx.request_repaint();
                }
            };

            let result = run_backup_worker(&mut dev, running_fw, &cancel_bg, &mut |frac, headline, detail| {
                let now = Instant::now();
                if now.duration_since(last_ui) >= Duration::from_millis(40) || frac >= 0.99 {
                    last_ui = now;
                    set_status(
                        BackupStatus::Running {
                            fraction: frac,
                            headline: headline.to_string(),
                            detail: detail.to_string(),
                        },
                        true,
                    );
                }
            });

            match result {
                Ok(done_status) => {
                    let _ = dev.send_flash_backup_done(true); // Victory Rainbow Celebration!
                    set_status(done_status, true);
                }
                Err(msg) => {
                    let _ = dev.send_flash_backup_done(false); // Restore normal pedal LEDs
                    set_status(BackupStatus::Failed(msg), true);
                }
            }

            let _ = return_tx.send(dev);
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
        !self.finished && matches!(self.status(), BackupStatus::Running { .. })
    }

    pub fn status(&self) -> BackupStatus {
        self.shared.lock().map(|s| s.clone()).unwrap_or(BackupStatus::Idle)
    }

    pub fn demo_running(fraction: f32, headline: &str, detail: &str) -> Self {
        let (_, return_rx) = mpsc::channel();
        Self {
            shared: Arc::new(Mutex::new(BackupStatus::Running {
                fraction,
                headline: headline.to_string(),
                detail: detail.to_string(),
            })),
            cancel: Arc::new(AtomicBool::new(false)),
            return_rx,
            finished: false,
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Returns the `TonexMidi` handle back to `TonexManager` as soon as the worker finishes.
    pub fn try_reclaim_device(&mut self) -> Option<TonexMidi> {
        if self.finished {
            return None;
        }
        if let Ok(dev) = self.return_rx.try_recv() {
            self.finished = true;
            return Some(dev);
        }
        None
    }
}

fn run_backup_worker(
    dev: &mut TonexMidi,
    running_fw: Option<(u8, u8, u8)>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(f32, &str, &str),
) -> Result<BackupStatus, String> {
    // Drain any stale telemetry/meter events queued before backup began
    while dev.poll().is_some() {}

    // ── Phase 1: FLASH_INFO (JEDEC ID + Size) ─────────────────────────────────
    let mut info: Option<TonexFlashInfo> = None;
    for _attempt in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Backup cancelled (read-only — nothing written to flash).".into());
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
            "No response from flash driver — reload Open Firmware {} in Step 1 first.",
            crate::sdp::BUNDLED_FW_VERSION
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
    if info.openrig_installed {
        return Err(
            "OpenRig is already installed in flash (not factory stock firmware), so a stock \
             backup cannot be created now. To enable Restore Stock on this device, use Load... \
             to import the stock backup (.bin + .sha256) saved before installing OpenRig."
                .into(),
        );
    }

    // ── Phase 2: Hardware Double-Read SHA-256 (Pass 1 == Pass 2) ──────────────
    let summary = info.summary();
    let verify_started = Instant::now();
    on_progress(
        0.02,
        &format!("Verifying {summary} · Pass 1/2 (0%)"),
        "Double-read hardware SHA-256 check (steady blue ALT LED)",
    );
    dev.request_flash_sha256()
        .map_err(|e| format!("Failed to request hardware SHA-256: {e}"))?;

    /* Stable per-sector SHA on 16 MB + mode escalation can exceed a minute on EF7018. */
    let sha_deadline = Instant::now() + Duration::from_secs(300);
    let mut hw_sha256: Option<[u8; 32]> = None;
    let mut saw_any_midi = false;
    let mut saw_verify_prog = false;
    let mut last_tick_sec = 0u64;
    while Instant::now() < sha_deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err("Backup cancelled (read-only - nothing written to flash).".into());
        }
        match poll_flash(dev, Duration::from_millis(100))? {
            Some(TonexEvent::FlashVerifyProgress { pass, mode, pct }) => {
                saw_any_midi = true;
                saw_verify_prog = true;
                let pass_n = pass.clamp(1, 2);
                let pct_c = pct.min(100);
                let frac = ((pass_n as f32 - 1.0) * 0.5 + (pct_c as f32 / 200.0)).clamp(0.02, 0.99);
                let secs = verify_started.elapsed().as_secs();
                on_progress(
                    frac,
                    &format!("Verifying {summary} · Pass {pass_n}/2 ({pct_c}%)"),
                    &format!("Double-read hardware SHA-256 check (mode {mode} · {secs}s)"),
                );
            }
            Some(TonexEvent::FlashSha256 { status, sha256 }) => {
                if status == 2 {
                    return Err(format_sha_mismatch_error(&info, running_fw, &sha256));
                }
                if status != 0 {
                    return Err(format!(
                        "Hardware SHA-256 failed (status {status}).\n{}",
                        format_qspi_diag_line(&info, running_fw, &sha256)
                    ));
                }
                hw_sha256 = Some(sha256);
                break;
            }
            Some(_) => {
                saw_any_midi = true;
            }
            None => {
                // On older firmware without 0x67 progress ticks, keep elapsed seconds alive.
                let secs = verify_started.elapsed().as_secs();
                if !saw_verify_prog && secs > last_tick_sec {
                    last_tick_sec = secs;
                    on_progress(
                        0.05,
                        &format!("Verifying {summary} ({secs}s)…"),
                        "Double-read hardware SHA-256 check in progress",
                    );
                }
            }
        }
    }
    let hw_sha256 = hw_sha256.ok_or_else(|| {
        if !saw_any_midi {
            "Timed out waiting for hardware SHA-256 (USB went quiet - pedal may have dropped). \
             Try Step 1 again, then Step 2. If it keeps dropping, open an issue on the OpenRig for \
             ToneX One GitHub page with the time-to-fail and JEDEC."
                .to_string()
        } else {
            "Timed out waiting for hardware SHA-256 (pedal still talking, but the hash reply never arrived). \
             Step 2 can take several minutes on some Winbond EF7018 units - wait for the pedal LEDs, \
             or retry after Step 1."
                .to_string()
        }
    })?;

    // ── Phase 3: Wire-Speed 32 KB Burst Download (1 KB CRC32 chunks) ──────────
    let total_bytes = info.flash_size as usize;
    let total_chunks = (total_bytes + CHUNK_SIZE - 1) / CHUNK_SIZE;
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

    while chunks_done < total_chunks {
        if cancel.load(Ordering::Relaxed) {
            return Err("Backup cancelled (read-only — nothing written to flash).".into());
        }

        if let Some(ev) = poll_flash(dev, Duration::from_millis(60))? {
            if let TonexEvent::FlashChunk { ok, offset, len, crc32, data } = ev {
                if ok && data.len() == len as usize && !data.is_empty() && crc32_ieee(&data) == crc32 {
                    let off = offset as usize;
                    let cidx = off / CHUNK_SIZE;
                    if cidx < total_chunks && off + data.len() <= buf.len() {
                        buf[off..off + data.len()].copy_from_slice(&data);
                        if !got[cidx] {
                            got[cidx] = true;
                            chunks_done += 1;
                        }
                        last_rx = Instant::now();

                        // Advance window immediately on zero-latency wakeup!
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

                        let pct = chunks_done as f32 / total_chunks.max(1) as f32;
                        let done_b = (chunks_done * CHUNK_SIZE).min(total_bytes);
                        on_progress(
                            0.02 + 0.96 * pct,
                            &format!("Downloading {summary} · {:.0}%", pct * 100.0),
                            &transfer_detail(done_b, total_bytes, dl_started.elapsed().as_secs_f32()),
                        );
                    }
                }
            }
        } else if last_rx.elapsed() >= Duration::from_millis(160) {
            if retries_in_window >= 25 {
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

    // ── Phase 4: PC SHA-256 == MCU SHA-256 Verification & Atomic Save ─────────
    on_progress(0.99, "Verifying SHA-256 checksum…", "Comparing PC digest against hardware");
    let elapsed_s = dl_started.elapsed().as_secs_f32().max(0.1);
    let pc_sha = sha256_bytes(&buf);
    if pc_sha != hw_sha256 {
        return Err(format!(
            "SHA-256 mismatch!\nMCU: {}\nPC:  {}",
            sha256_hex(&hw_sha256),
            sha256_hex(&pc_sha)
        ));
    }
    let hex = sha256_hex(&pc_sha);
    let path = save_verified_backup(info, &buf, &hex)
        .map_err(|e| format!("Failed to save backup file: {e}"))?;

    Ok(BackupStatus::Verified {
        path,
        sha256_hex: hex,
        chip_summary: summary,
        size_bytes: info.flash_size,
        elapsed_s,
    })
}

fn save_verified_backup(info: TonexFlashInfo, data: &[u8], sha_hex: &str) -> std::io::Result<PathBuf> {
    let dir = pod_store::data_dir().join("backups");
    std::fs::create_dir_all(&dir)?;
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

fn format_qspi_diag_line(
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    raw32: &[u8; 32],
) -> String {
    let fw_str = running_fw
        .map(|(a, b, c)| format!("v{a}.{b}.{c}"))
        .unwrap_or_else(|| "unknown".into());
    if &raw32[0..4] == b"QDBG" {
        let fw = format!("v{}.{}.{}", raw32[4], raw32[5], raw32[6]);
        let tried = raw32[7];
        let sr1 = raw32[8];
        let sr2 = raw32[9];
        let sr3 = raw32[10];
        let stage = raw32[11];
        let diff_off = u32::from_le_bytes([raw32[12], raw32[13], raw32[14], raw32[15]]);
        let w1 = u32::from_le_bytes([raw32[16], raw32[17], raw32[18], raw32[19]]);
        let w2 = u32::from_le_bytes([raw32[20], raw32[21], raw32[22], raw32[23]]);
        let cscmr1 = u32::from_le_bytes([raw32[24], raw32[25], raw32[26], raw32[27]]);
        let ahbcr = u32::from_le_bytes([raw32[28], raw32[29], raw32[30], raw32[31]]);
        let qe = (sr2 >> 1) & 1;
        format!(
            "Diag: JEDEC={} size={} fw={} sr={:02X}/{:02X}/{:02X}(QE={}) tried=0x{:02X} stage=0x{:02X} diff=0x{:08X}({:08X}^={:08X}) cscmr1=0x{:08X} ahbcr=0x{:08X}",
            info.jedec_hex(),
            info.flash_size,
            fw,
            sr1,
            sr2,
            sr3,
            qe,
            tried,
            stage,
            diff_off,
            w1,
            w2,
            cscmr1,
            ahbcr
        )
    } else {
        format!(
            "Diag: JEDEC={} size={} fw={} (no QDBG payload — load {} in Step 1)",
            info.jedec_hex(),
            info.flash_size,
            fw_str,
            crate::sdp::BUNDLED_FW_VERSION
        )
    }
}

fn format_sha_mismatch_error(
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    raw32: &[u8; 32],
) -> String {
    let diag = format_qspi_diag_line(info, running_fw, raw32);
    let outdated = running_fw.is_some_and(|v| v < crate::sdp::BUNDLED_FW_VER);
    if outdated {
        let (a, b, c) = running_fw.unwrap();
        format!(
            "Hardware double-read SHA-256 mismatch — aborted safely (read-only; flash unchanged).\n\n\
             Your pedal is running Open Firmware v{a}.{b}.{c}, not {}. Click Step 1 to load {} in RAM, \
             then retry Step 2.\n\n{diag}",
            crate::sdp::BUNDLED_FW_VERSION,
            crate::sdp::BUNDLED_FW_VERSION
        )
    } else {
        format!(
            "Hardware double-read SHA-256 mismatch - aborted safely (read-only; flash unchanged).\n\n\
             Every FlexSPI read mode tried for this run saw differing bytes between two read passes \
             (Quad may be skipped on some chips, e.g. Winbond EF7018). \
             Please open an issue on the OpenRig for ToneX One GitHub page and paste the line below:\n\n{diag}"
        )
    }
}

/// The progress line under a flash transfer: KB done so far, speed and time left, e.g.
/// "8,612 / 16,384 KB · 101 KB/s · ~78s left". KB, not MB, so it visibly counts up even
/// through a slow stretch.
pub(crate) fn transfer_detail(done_bytes: usize, total_bytes: usize, elapsed_s: f32) -> String {
    let kbps = (done_bytes as f32 / 1024.0) / elapsed_s.max(0.05);
    let rem_kb = total_bytes.saturating_sub(done_bytes) as f32 / 1024.0;
    let eta = if kbps > 1.0 { rem_kb / kbps } else { 0.0 };
    format!("{} / {} KB · {kbps:.0} KB/s · ~{eta:.0}s left", kb(done_bytes), kb(total_bytes))
}

/// Whole KB with thousands separators: 8818688 bytes -> "8,612".
fn kb(bytes: usize) -> String {
    let digits = (bytes / 1024).to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod diag_tests {
    use super::*;

    /// The backup shows KB done so it visibly counts up while it advances.
    #[test]
    fn transfer_detail_counts_kb_done() {
        let total = 16 * 1024 * 1024;
        assert_eq!(transfer_detail(8_818_688, total, 85.0), "8,612 / 16,384 KB · 101 KB/s · ~77s left");
        assert_eq!(transfer_detail(0, total, 0.0), "0 / 16,384 KB · 0 KB/s · ~0s left");
        assert_eq!(transfer_detail(999 * 1024, total, 1.0), "999 / 16,384 KB · 999 KB/s · ~15s left");
        assert_eq!(transfer_detail(total, total, 30.0), "16,384 / 16,384 KB · 546 KB/s · ~0s left");
        assert_eq!(kb(1_000_000 * 1024), "1,000,000");
    }

    fn sample_info() -> TonexFlashInfo {
        TonexFlashInfo {
            ok: true,
            jedec_mfg: 0xEF,
            jedec_type: 0x70,
            jedec_cap: 0x18,
            rom_version: 0x0001_0000,
            flash_size: 16 * 1024 * 1024,
            page_size: 256,
            openrig_installed: false,
        }
    }

    #[test]
    fn decodes_qdbg_diagnostic_payload() {
        let mut raw = [0u8; 32];
        raw[0..4].copy_from_slice(b"QDBG");
        raw[4..7].copy_from_slice(&[1, 3, 11]);
        raw[7] = 0x0E; // tried modes 1..3 (skipped Quad because QE=0)
        raw[8] = 0x00;
        raw[9] = 0x00; // QE=0
        raw[10] = 0x60;
        raw[11] = 0x0E;
        raw[12..16].copy_from_slice(&0x0000_1234u32.to_le_bytes());
        raw[16..20].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        raw[20..24].copy_from_slice(&0xDEAD_BEEEu32.to_le_bytes());
        raw[24..28].copy_from_slice(&0x6380_0040u32.to_le_bytes());
        raw[28..32].copy_from_slice(&0xFFFF_8010u32.to_le_bytes());

        let msg = format_sha_mismatch_error(&sample_info(), Some((1, 3, 11)), &raw);
        assert!(msg.contains("JEDEC=EF7018"));
        assert!(msg.contains("fw=v1.3.11"));
        assert!(msg.contains("sr=00/00/60(QE=0)"));
        assert!(msg.contains("diff=0x00001234(DEADBEEF^=DEADBEEE)"));
        assert!(msg.contains("cscmr1=0x63800040"));
    }

    #[test]
    fn flags_older_firmware_clearly() {
        let raw = [0u8; 32];
        let msg = format_sha_mismatch_error(&sample_info(), Some((1, 3, 8)), &raw);
        assert!(msg.contains("Open Firmware v1.3.8"));
        assert!(msg.contains("Step 1"));
    }
}
