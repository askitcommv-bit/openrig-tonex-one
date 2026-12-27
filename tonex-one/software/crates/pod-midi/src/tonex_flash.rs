//! Shared ToneX One QSPI flash protocol layer (read-only stock backup, OpenRig install,
//! and factory stock restore).
//!
//! Pure protocol + image builder with zero UI dependencies: used by both the ToneX One app
//! (`app/src/flash_backup.rs`, `app/src/flash_ops.rs`) and `openrig-driver-tonex-one`.

use crate::tonex::{
    crc32_ieee, sha256_bytes, sha256_hex, Board, PedalErrorCode, TonexEvent, TonexFlashInfo, TonexMidi,
};
use crate::tonex_backup::{self, WeakBit};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const CHUNK_SIZE: usize = 512; // 604B SysEx - safely under Windows midir's 1024B buffer
pub const BURST_CHUNKS: usize = 4; // Matches midir's 4 WinMM SysEx buffers 1-to-1
pub const SECTOR_SIZE: usize = 4096;
pub const FW_SLOT_OFFSET: usize = 0x3000;
pub const FW_SLOT_SIZE: usize = 0x2_2000; // 136 KB
pub const FW_MAX_LEN: usize = FW_SLOT_SIZE - 0x40; // slot minus 64-byte IVT gap
pub const NAMB_OFFSET: usize = FW_SLOT_OFFSET + FW_SLOT_SIZE; // 0x2_5000
pub const NAMB_MAX_LEN: usize = 12 * 1024;
pub const COLD_OFFSET: usize = NAMB_OFFSET + NAMB_MAX_LEN; // 0x2_8000
pub const COLD_MAX_LEN: usize = 256 * 1024;
pub const OPENRIG_IMAGE_SIZE: usize = COLD_OFFSET + COLD_MAX_LEN; // 416 KB (104 x 4 KB sectors)
pub const CYBT_HCD_OFFSET: usize = COLD_OFFSET + COLD_MAX_LEN; // 0x6_8000
pub const CYBT_HCD_MAX_LEN: usize = 96 * 1024; // 0x1_8000 (16 B BDCH header + RAM-only .hcd)
pub const CYBT_HCD_MAGIC: u32 = 0x4843_4442; // "BDCH"
pub const OPENRIG_IMAGE_SIZE_CYBT: usize = CYBT_HCD_OFFSET + CYBT_HCD_MAX_LEN; // 512 KB (128 x 4 KB sectors)
const MAX_SECTOR_RETRIES: u8 = 3;

const FLASH_CANCEL_MSG: &str = "Cancelled - sectors already committed stay on flash. If the pedal no \
longer boots, hold the stomp switch while plugging USB (SDP), reload Step 1, and use Step 2 Restore.";

/// Bundled OpenRig firmware images supplied by the caller (`tonex-sdp`).
#[derive(Debug, Clone, Copy)]
pub struct BundledImages<'a> {
    /// The pedal these images are built for: Step 3 asks the connected pedal which it is first.
    pub board: Board,
    pub boot_stub: &'a [u8],
    pub fw_bin: &'a [u8],
    pub cold_bin: &'a [u8],
    pub namb_bin: &'a [u8],
    pub cybt_hcd: Option<&'a [u8]>,
    pub fw_version: &'a str,
    pub fw_ver: (u8, u8, u8),
}

/// Validates that a CYW20706A2 `.hcd` image contains strictly volatile RAM downloads (`0xFC4C`
/// below `0x0100_0000`) and a single final `0xFC4E` RAM launch (`< 0x0100_0000` or the
/// `0xFFFF_FFFF` ROM default-entry sentinel) -- never any SFLASH write opcode.
pub fn audit_cybt_hcd_ram_only(data: &[u8]) -> Result<(), String> {
    let mut off = 0usize;
    let mut launches = 0usize;
    while off < data.len() {
        if off + 3 > data.len() {
            return Err("Truncated CYBT HCD record header.".into());
        }
        let op = u16::from_le_bytes([data[off], data[off + 1]]);
        let plen = data[off + 2] as usize;
        if off + 3 + plen > data.len() {
            return Err("Truncated CYBT HCD record payload.".into());
        }
        let payload = &data[off + 3..off + 3 + plen];
        off += 3 + plen;
        match op {
            0xFC4C => {
                if plen < 4 {
                    return Err("Short CYBT WRITE_RAM record.".into());
                }
                let addr = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let dlen = (plen - 4) as u32;
                if addr >= 0x0100_0000 || dlen > 0x0100_0000 - addr {
                    return Err(format!("Forbidden non-RAM CYBT WRITE_RAM range 0x{addr:08X}+{dlen}."));
                }
            }
            0xFC4E => {
                if plen != 4 || off != data.len() {
                    return Err("CYBT LAUNCH_RAM must be a 4-byte final record.".into());
                }
                let addr = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                if addr >= 0x0100_0000 && addr != 0xFFFF_FFFF {
                    return Err(format!("Forbidden non-RAM CYBT LAUNCH_RAM address 0x{addr:08X}."));
                }
                launches += 1;
            }
            _ => return Err(format!("Forbidden CYBT HCD opcode 0x{op:04X}.")),
        }
    }
    if launches != 1 {
        return Err(format!("Expected 1 CYBT LAUNCH_RAM record, got {launches}."));
    }
    Ok(())
}

/// Progress snapshot emitted during flash backup, install, or stock restore.
pub struct FlashProgress<'a> {
    pub fraction: f32,
    pub stage: &'a str,
    pub detail: &'a str,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
}

/// Outcome of a verified read-only stock flash backup.
#[derive(Debug, Clone)]
pub struct BackupOutcome {
    pub path: PathBuf,
    pub sha256_hex: String,
    pub chip_summary: String,
    pub size_bytes: u32,
    pub elapsed_s: f32,
    /// Bits the pedal's reads disagreed on (FW v1.3.70+). When there are any, the backup is saved
    /// waiting for the user's OK ([`keep_backup`] / [`discard_backup`]) and isn't used until then.
    pub weak: Vec<WeakBit>,
}

/// Outcome of a verified flash install or stock restore.
#[derive(Debug, Clone)]
pub struct FlashWriteOutcome {
    pub summary: String,
    pub sha256_hex: String,
    pub written_sectors: usize,
    pub skipped_sectors: usize,
    pub elapsed_s: f32,
    pub rebooted: bool,
}

/// Result of 5-layer validation of an OpenRig ToneX One stock QSPI flash backup.
pub struct ValidatedStockBackup {
    pub data: Vec<u8>,
    pub sha256: [u8; 32],
    pub sha256_hex: String,
    pub sidecar_text: String,
}

/// The error a flash backup, install or restore stops with when the pedal refused one of its
/// commands (`0x40..=0x4B`, the verified backup's `0x2E`/`0x2F`), or `None` for any other event.
pub fn flash_refusal(ev: &TonexEvent) -> Option<String> {
    let TonexEvent::PedalError { cmd, code } = *ev else {
        return None;
    };
    if !(0x40..=0x4B).contains(&cmd) && !matches!(cmd, 0x2E | 0x2F) {
        return None;
    }
    Some(match code {
        PedalErrorCode::Busy => "The pedal is busy with another firmware install or backup. Wait for it to finish, then try again.".into(),
        PedalErrorCode::NotAllowed => {
            "The pedal refused the flash command: it didn't count this connection as its editor. OpenRig has registered again; please try once more.".into()
        }
        other => {
            let reason = match other {
                PedalErrorCode::UnknownCommand => "unknown command".into(),
                PedalErrorCode::NotAllowed => "not allowed in this session's role".into(),
                PedalErrorCode::TooShort => "payload too short".into(),
                PedalErrorCode::Busy => "busy (firmware install or backup running)".into(),
                PedalErrorCode::Other(c) => format!("code {c}"),
            };
            format!("The pedal refused flash command 0x{cmd:02X} ({reason}). Reload the firmware in Step 1 and try again.")
        }
    })
}

/// Next event for a flash job's wait loop; `Err` when the pedal refused one of the job's
/// commands ([`flash_refusal`]), so the job stops at once instead of timing out.
pub fn poll_flash(dev: &TonexMidi, timeout: Duration) -> Result<Option<TonexEvent>, String> {
    match dev.poll_timeout(timeout) {
        Some(ev) => flash_refusal(&ev).map_or(Ok(Some(ev)), Err),
        None => Ok(None),
    }
}

/// Progress line under a flash transfer: KB done so far, speed and ETA, e.g.
/// `"8,612 / 16,384 KB · 101 KB/s · ~77s left"`.
pub fn transfer_detail(done_bytes: usize, total_bytes: usize, elapsed_s: f32) -> String {
    let kbps = (done_bytes as f32 / 1024.0) / elapsed_s.max(0.05);
    let rem_kb = total_bytes.saturating_sub(done_bytes) as f32 / 1024.0;
    let eta = if kbps > 1.0 { rem_kb / kbps } else { 0.0 };
    format!(
        "{} / {} KB · {kbps:.0} KB/s · ~{eta:.0}s left",
        kb_grouped(done_bytes),
        kb_grouped(total_bytes)
    )
}

/// Whole KB with thousands separators: 8818688 bytes -> "8,612".
pub fn kb_grouped(bytes: usize) -> String {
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

/// The order sectors are written in, so an interrupted write leaves the pedal bootable as long
/// as it can be:
/// 1. everything past the largest OpenRig image ([`OPENRIG_IMAGE_SIZE_CYBT`]): on a Restore after
///    an Install, OpenRig (including any opt-in ToneX One+ CYBT HCD) stays intact for ~97% of the transfer;
/// 2. the rest of the image, from its end down to the boot stub at 0x2000 (so payload sectors
///    land before the `BDCH` header at 0x68000 and before the boot stub);
/// 3. the IVT (0x1000), then the FCB (0x0): boot-critical, last.
///
/// An Install (the image alone, 104 or 128 sectors) is steps 2 and 3.
pub fn sector_write_order(total_sectors: usize) -> Vec<usize> {
    if total_sectors <= 2 {
        return (0..total_sectors).collect();
    }
    let image_end = (OPENRIG_IMAGE_SIZE_CYBT / SECTOR_SIZE).clamp(2, total_sectors);
    let mut order: Vec<usize> = (image_end..total_sectors).collect();
    order.extend((2..image_end).rev());
    order.push(1);
    order.push(0);
    order
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

/// Find the newest verified stock backup `.bin` (with matching `.sha256` sidecar) under `backups_dir`.
pub fn find_latest_verified_backup(backups_dir: &Path) -> Option<PathBuf> {
    find_latest_verified_backup_for(backups_dir, Board::ToneXOne)
}

/// The newest backup in `backups_dir` that passes [`validate_stock_backup_file_for`] `board`.
pub fn find_latest_verified_backup_for(backups_dir: &Path, board: Board) -> Option<PathBuf> {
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
        .find(|p| validate_stock_backup_file_for(p, board).is_ok())
}

pub fn format_qspi_diag_line(
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    bundled_fw_version: &str,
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
            "Diag: JEDEC={} size={} fw={} (no QDBG payload - load {bundled_fw_version} in Step 1)",
            info.jedec_hex(),
            info.flash_size,
            fw_str
        )
    }
}

pub fn format_sha_mismatch_error(
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    bundled_fw_version: &str,
    bundled_fw_ver: (u8, u8, u8),
    raw32: &[u8; 32],
) -> String {
    let diag = format_qspi_diag_line(info, running_fw, bundled_fw_version, raw32);
    let outdated = running_fw.is_some_and(|v| v < bundled_fw_ver);
    if outdated {
        let (a, b, c) = running_fw.unwrap();
        format!(
            "Hardware double-read SHA-256 mismatch - aborted safely (read-only; flash unchanged).\n\n\
             Your pedal is running Open Firmware v{a}.{b}.{c}, not {bundled_fw_version}. Click Step 1 to load {bundled_fw_version} in RAM, \
             then retry Step 2.\n\n{diag}"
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

/// The `# Verified:` line of a backup read the SHA-256 way (before FW v1.3.70).
pub const VERIFIED_SHA: &str = "# Verified: MCU double-pass SHA-256 == PC SHA-256";
/// The `# Verified:` line of a backup read the verified way (FW v1.3.70+, #31).
pub const VERIFIED_SECTORS: &str =
    "# Verified: every 4 KB sector read 3 times by the pedal (check pass + double read) == PC CRC-32 per sector";
/// In the `.sha256` of a backup with weak bits until the user keeps it; such a backup is refused.
const AWAITING_OK: &str = "# Awaiting your OK:";
const WEAK_LIST_MAX: usize = 64;

/// Writes the backup and its sidecar. The sidecar's `# Device:` line names the pedal: a backup
/// passes [`parse_openrig_sidecar_for`] only its own pedal, so no restore, scan or import can ever
/// take another pedal's backup.
fn save_verified_backup(
    dir: &Path,
    board: Board,
    info: TonexFlashInfo,
    data: &[u8],
    sha_hex: &str,
    verified_line: &str,
    weak: &[WeakBit],
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mb = info.flash_size / (1024 * 1024);
    let stem = format!(
        "{}_stock_{}_{}MB_{}",
        board.backup_stem(),
        info.jedec_hex(),
        mb,
        &sha_hex[..8]
    );
    let bin_path = dir.join(format!("{stem}.bin"));
    let sha_path = dir.join(format!("{stem}.sha256"));

    let tmp = bin_path.with_extension(format!("bin.{}.tmp", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, &bin_path)?;

    let mut sha_text = format!(
        "{sha_hex}  {stem}.bin\n\
         # Device: {} (MIMXRT1061)\n\
         # Flash: {}\n\
         # Size: {} bytes\n\
         # ROM API: 0x{:08X}\n\
         {verified_line}\n",
        board.usb_name(),
        info.summary(),
        info.flash_size,
        info.rom_version,
    );
    if !weak.is_empty() {
        sha_text.push_str(&format!(
            "# Weak bits: {}, each saved as most of {} reads gave it:\n",
            weak.len(),
            tonex_backup::VOTES
        ));
        for w in weak.iter().take(WEAK_LIST_MAX) {
            sha_text.push_str(&format!("#   {}\n", w.describe()));
        }
        if weak.len() > WEAK_LIST_MAX {
            sha_text.push_str(&format!("#   ... and {} more\n", weak.len() - WEAK_LIST_MAX));
        }
        sha_text.push_str(&format!("{AWAITING_OK} keep or discard this backup in Step 2\n"));
    }
    let sha_tmp = sha_path.with_extension(format!("sha256.{}.tmp", std::process::id()));
    std::fs::write(&sha_tmp, sha_text)?;
    std::fs::rename(&sha_tmp, &sha_path)?;
    Ok(bin_path)
}

/// Step 2: Read-only double-SHA-256 verified stock QSPI flash backup.
/// Sends `send_flash_backup_done(true)` on success and `send_flash_backup_done(false)` on failure.
pub fn run_backup(
    dev: &mut TonexMidi,
    board: Board,
    backups_dir: &Path,
    running_fw: Option<(u8, u8, u8)>,
    bundled_fw_version: &str,
    bundled_fw_ver: (u8, u8, u8),
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<BackupOutcome, String> {
    let res = run_backup_inner(
        dev,
        board,
        backups_dir,
        running_fw,
        bundled_fw_version,
        bundled_fw_ver,
        cancel,
        on_progress,
    );
    let _ = dev.send_flash_backup_done(res.is_ok());
    res
}

fn run_backup_inner(
    dev: &mut TonexMidi,
    board: Board,
    backups_dir: &Path,
    running_fw: Option<(u8, u8, u8)>,
    bundled_fw_version: &str,
    bundled_fw_ver: (u8, u8, u8),
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<BackupOutcome, String> {
    let started = Instant::now();
    let info = read_flash_info(dev, bundled_fw_version, cancel, on_progress)?;
    if info.openrig_installed {
        return Err(
            "OpenRig is already installed in flash (not factory stock firmware), so a stock \
             backup cannot be created now. To enable Restore Stock on this device, use Load... \
             to import the stock backup (.bin + .sha256) saved before installing OpenRig."
                .into(),
        );
    }
    let (data, weak, verified_line) = match tonex_backup::read_verified(dev, &info, running_fw, cancel, on_progress)? {
        Some(r) => (r.data, r.weak, VERIFIED_SECTORS),
        None => (
            read_legacy(dev, &info, running_fw, bundled_fw_version, bundled_fw_ver, cancel, on_progress)?,
            Vec::new(),
            VERIFIED_SHA,
        ),
    };
    let hex = sha256_hex(&sha256_bytes(&data));
    let path = save_verified_backup(backups_dir, board, info, &data, &hex, verified_line, &weak)
        .map_err(|e| format!("Failed to save backup file: {e}"))?;
    Ok(BackupOutcome {
        path,
        sha256_hex: hex,
        chip_summary: info.summary(),
        size_bytes: info.flash_size,
        elapsed_s: started.elapsed().as_secs_f32().max(0.1),
        weak,
    })
}

/// Step 2, first phase: the flash chip's JEDEC ID and size (`FLASH_INFO`), checked.
pub fn read_flash_info(
    dev: &mut TonexMidi,
    bundled_fw_version: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<TonexFlashInfo, String> {
    while dev.poll().is_some() {}

    on_progress(FlashProgress {
        fraction: 0.02,
        stage: "Detecting flash chip...",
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
            "No response from flash driver - reload Open Firmware {bundled_fw_version} in Step 1 first."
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
    Ok(info)
}

/// Step 2 the SHA-256 way (firmware before v1.3.70): the pedal hashes the chip twice, the app
/// downloads it and its SHA-256 must match the pedal's.
pub fn read_legacy(
    dev: &mut TonexMidi,
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    bundled_fw_version: &str,
    bundled_fw_ver: (u8, u8, u8),
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<Vec<u8>, String> {
    let info = *info;
    let summary = info.summary();
    let verify_started = Instant::now();
    on_progress(FlashProgress {
        fraction: 0.02,
        stage: &format!("Verifying {summary} · Pass 1/2 (0%)"),
        detail: "Double-read hardware SHA-256 check (steady blue ALT LED)",
        bytes_done: None,
        bytes_total: Some(info.flash_size as u64),
    });
    dev.request_flash_sha256()
        .map_err(|e| format!("Failed to request hardware SHA-256: {e}"))?;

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
                let frac =
                    ((pass_n as f32 - 1.0) * 0.5 + (pct_c as f32 / 200.0)).clamp(0.02, 0.99);
                let secs = verify_started.elapsed().as_secs();
                on_progress(FlashProgress {
                    fraction: frac,
                    stage: &format!("Verifying {summary} · Pass {pass_n}/2 ({pct_c}%)"),
                    detail: &format!("Double-read hardware SHA-256 check (mode {mode} · {secs}s)"),
                    bytes_done: None,
                    bytes_total: Some(info.flash_size as u64),
                });
            }
            Some(TonexEvent::FlashSha256 { status, sha256 }) => {
                if status == 2 {
                    return Err(format_sha_mismatch_error(
                        &info,
                        running_fw,
                        bundled_fw_version,
                        bundled_fw_ver,
                        &sha256,
                    ));
                }
                if status != 0 {
                    return Err(format!(
                        "Hardware SHA-256 failed (status {status}).\n{}",
                        format_qspi_diag_line(&info, running_fw, bundled_fw_version, &sha256)
                    ));
                }
                hw_sha256 = Some(sha256);
                break;
            }
            Some(_) => {
                saw_any_midi = true;
            }
            None => {
                let secs = verify_started.elapsed().as_secs();
                if !saw_verify_prog && secs > last_tick_sec {
                    last_tick_sec = secs;
                    on_progress(FlashProgress {
                        fraction: 0.05,
                        stage: &format!("Verifying {summary} ({secs}s)..."),
                        detail: "Double-read hardware SHA-256 check in progress",
                        bytes_done: None,
                        bytes_total: Some(info.flash_size as u64),
                    });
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

    // The download, in 512-byte CRC-32 chunks.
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

    while chunks_done < total_chunks {
        if cancel.load(Ordering::Relaxed) {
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
                        if chunks_done == total_chunks || chunks_done % 16 == 0 {
                            let pct = chunks_done as f32 / total_chunks.max(1) as f32;
                            let done_b = (chunks_done * CHUNK_SIZE).min(total_bytes);
                            let det = transfer_detail(
                                done_b,
                                total_bytes,
                                dl_started.elapsed().as_secs_f32(),
                            );
                            on_progress(FlashProgress {
                                fraction: 0.02 + 0.96 * pct,
                                stage: &format!("Downloading {summary} · {:.0}%", pct * 100.0),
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
                return Err(
                    "USB MIDI stalled during backup. Reconnect USB-C and try again.".into(),
                );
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

    // PC SHA-256 == the pedal's.
    on_progress(FlashProgress {
        fraction: 0.99,
        stage: "Verifying SHA-256 checksum...",
        detail: "Comparing PC digest against hardware",
        bytes_done: Some(total_bytes as u64),
        bytes_total: Some(total_bytes as u64),
    });
    let pc_sha = sha256_bytes(&buf);
    if pc_sha != hw_sha256 {
        return Err(format!(
            "SHA-256 mismatch!\nMCU: {}\nPC:  {}",
            sha256_hex(&hw_sha256),
            sha256_hex(&pc_sha)
        ));
    }
    Ok(buf)
}

/// Asks the connected pedal which board it is (PING) and refuses a flash write meant for another
/// one: an image or backup for the ToneX One must never land on a TONEX Pedal, or the other way
/// round. Firmware without the board bytes is a ToneX One (every release before v1.3.74).
fn confirm_board(dev: &mut TonexMidi, want: Board, cancel: &AtomicBool) -> Result<(), String> {
    if matches!(want, Board::Other(_)) {
        return Err("This OpenRig carries no firmware for that pedal. Nothing was written.".into());
    }
    for _ in 0..3 {
        dev.ping().map_err(|_| {
            "USB MIDI connection was interrupted before writing flash (nothing on the pedal was modified). Replug USB-C or reopen OpenRig and try again.".to_string()
        })?;
        let deadline = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled before writing flash.".into());
            }
            if let Some(TonexEvent::Telemetry(t)) = poll_flash(dev, Duration::from_millis(80))? {
                return if t.board == want {
                    Ok(())
                } else {
                    Err(format!(
                        "This is meant for the {}, but the connected pedal is a {}. Nothing was written.",
                        want.usb_name(),
                        t.board.usb_name()
                    ))
                };
            }
        }
    }
    Err("The pedal didn't say which pedal it is (no PING reply). Nothing was written: replug USB-C and try again.".into())
}

fn fetch_fcb_512(
    dev: &mut TonexMidi,
    bundled_fw_version: &str,
    cancel: &AtomicBool,
) -> Result<[u8; 512], String> {
    let mut part0: Option<Vec<u8>> = None;
    let mut part1: Option<Vec<u8>> = None;

    for _ in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Install cancelled before writing flash.".into());
        }
        dev.request_flash_fcb().map_err(|_| {
            "USB MIDI connection was interrupted before writing flash (nothing on the pedal was modified). Replug USB-C or reopen OpenRig and try Step 3 again.".to_string()
        })?;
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
            "No FCB response from pedal - click Step 1 ('Reload {bundled_fw_version} in RAM') first."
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

/// Builds the 416 KB bootable i.MX RT1061 QSPI image from a verified 512-byte FCB and bundled blobs.
pub fn build_openrig_qspi_image(
    fcb: &[u8; 512],
    imgs: &BundledImages<'_>,
) -> Result<Vec<u8>, String> {
    if imgs.boot_stub.len() > 128 {
        return Err(format!(
            "Bundled boot stub too large ({} B > 128 B).",
            imgs.boot_stub.len()
        ));
    }
    if imgs.fw_bin.len() > FW_MAX_LEN {
        return Err(format!(
            "Bundled firmware too large ({} B > {FW_MAX_LEN} B).",
            imgs.fw_bin.len()
        ));
    }
    if imgs.namb_bin.len() > NAMB_MAX_LEN {
        return Err(format!(
            "Bundled default NAMB too large ({} B > 12 KB).",
            imgs.namb_bin.len()
        ));
    }
    if imgs.cold_bin.len() > COLD_MAX_LEN {
        return Err(format!(
            "Bundled SDRAM cold blob too large ({} B > 256 KB).",
            imgs.cold_bin.len()
        ));
    }
    if !imgs.cold_bin.is_empty() && imgs.cold_bin.get(0..4) != Some(b"COLD") {
        return Err("Bundled SDRAM cold blob is missing its 'COLD' magic header.".into());
    }
    if let Some(hcd) = imgs.cybt_hcd {
        audit_cybt_hcd_ram_only(hcd)?;
        if 16 + hcd.len() > CYBT_HCD_MAX_LEN {
            return Err(format!(
                "Bundled CYBT HCD too large ({} B > {} B).",
                16 + hcd.len(),
                CYBT_HCD_MAX_LEN
            ));
        }
    }

    let image_size = if imgs.cybt_hcd.is_some() {
        OPENRIG_IMAGE_SIZE_CYBT
    } else {
        OPENRIG_IMAGE_SIZE
    };
    let mut img = vec![0xFFu8; image_size];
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

    let boot_data: [u32; 3] = [0x6000_0000, image_size as u32, 0];
    for (i, &w) in boot_data.iter().enumerate() {
        write_u32_le(&mut img, 0x1020 + i * 4, w);
    }

    img[0x2000..0x2000 + imgs.boot_stub.len()].copy_from_slice(imgs.boot_stub);

    let fw_len_aligned4 = ((imgs.fw_bin.len() + 3) & !3) as u32;
    let namb_len_aligned4 = ((imgs.namb_bin.len() + 3) & !3) as u32;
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

    img[FW_SLOT_OFFSET..FW_SLOT_OFFSET + imgs.fw_bin.len()].copy_from_slice(imgs.fw_bin);
    img[NAMB_OFFSET..NAMB_OFFSET + imgs.namb_bin.len()].copy_from_slice(imgs.namb_bin);
    if !imgs.cold_bin.is_empty() {
        img[COLD_OFFSET..COLD_OFFSET + imgs.cold_bin.len()].copy_from_slice(imgs.cold_bin);
    }
    if let Some(hcd) = imgs.cybt_hcd {
        write_u32_le(&mut img, CYBT_HCD_OFFSET, CYBT_HCD_MAGIC);
        write_u32_le(&mut img, CYBT_HCD_OFFSET + 4, hcd.len() as u32);
        write_u32_le(&mut img, CYBT_HCD_OFFSET + 8, crc32_ieee(hcd));
        write_u32_le(&mut img, CYBT_HCD_OFFSET + 12, 0);
        img[CYBT_HCD_OFFSET + 16..CYBT_HCD_OFFSET + 16 + hcd.len()].copy_from_slice(hcd);
    }
    Ok(img)
}

fn begin_flash_write(
    dev: &mut TonexMidi,
    start: u32,
    total: u32,
    bundled_fw_version: &str,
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
                "Pedal rejected flash write unlock (check flash size / fw {bundled_fw_version})."
            ));
        }
    }
    Err(format!(
        "Timed out waiting for flash writer unlock - click Step 1 ('Reload {bundled_fw_version} in RAM') first."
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
        let done_bytes = (sectors_committed * SECTOR_SIZE).min(total_bytes);
        let pct = sectors_committed as f32 / total_sectors.max(1) as f32;
        let detail = format!(
            "{} ({written_sectors} written, {skipped_sectors} identical)",
            transfer_detail(done_bytes, total_bytes, started.elapsed().as_secs_f32())
        );
        on_progress(FlashProgress {
            fraction: frac_start + frac_span * pct,
            stage: &format!("{label} · {:.0}%", pct * 100.0),
            detail: &detail,
            bytes_done: Some(done_bytes as u64),
            bytes_total: Some(total_bytes as u64),
        });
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

/// Step 3: Install bundled OpenRig firmware permanently to QSPI flash (preserving saved presets).
/// Automatically relocks flash (`flash_write_end(3)`) if an error occurs after unlock.
pub fn run_install(
    dev: &mut TonexMidi,
    imgs: &BundledImages<'_>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashWriteOutcome, String> {
    let mut unlocked = false;
    let res = (|| -> Result<FlashWriteOutcome, String> {
        while dev.poll().is_some() {}
        confirm_board(dev, imgs.board, cancel)?;
        on_progress(FlashProgress {
            fraction: 0.04,
            stage: "Reading QSPI Flash Configuration Block...",
            detail: "Verifying FCFB header from pedal ROM",
            bytes_done: None,
            bytes_total: None,
        });
        let fcb = fetch_fcb_512(dev, imgs.fw_version, cancel)?;

        let img_kb = if imgs.cybt_hcd.is_some() {
            OPENRIG_IMAGE_SIZE_CYBT / 1024
        } else {
            OPENRIG_IMAGE_SIZE / 1024
        };
        let img_detail = if imgs.cybt_hcd.is_some() {
            format!("{img_kb} KB (FCB + IVT + Boot Stub + FW + Default NAM + Cold Blob + RAM-only BLE)")
        } else {
            format!("{img_kb} KB (FCB + IVT + Boot Stub + FW + Default NAM + Cold Blob)")
        };
        on_progress(FlashProgress {
            fraction: 0.08,
            stage: &format!("Building OpenRig {} boot image...", imgs.fw_version),
            detail: &img_detail,
            bytes_done: None,
            bytes_total: Some((img_kb * 1024) as u64),
        });
        let image = build_openrig_qspi_image(&fcb, imgs)?;
        let expected_sha = sha256_bytes(&image);

        begin_flash_write(dev, 0, image.len() as u32, imgs.fw_version, cancel, &mut unlocked)?;
        let stats = stream_sectors(
            dev,
            &image,
            &format!("Installing OpenRig {}", imgs.fw_version),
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
            wait_write_end(dev, 1, Duration::from_secs(15), &expected_sha, &mut unlocked, None)?;
        let hex = sha256_hex(&verified_sha);
        let summary = format!(
            "Installed OpenRig {} ({:.1}s, {} written / {} skipped) - ready to play!",
            imgs.fw_version, stats.elapsed_s, stats.written_sectors, stats.skipped_sectors
        );
        Ok(FlashWriteOutcome {
            summary,
            sha256_hex: hex,
            written_sectors: stats.written_sectors,
            skipped_sectors: stats.skipped_sectors,
            elapsed_s: stats.elapsed_s,
            rebooted: false,
        })
    })();
    if res.is_err() && unlocked {
        let _ = dev.flash_write_end(3);
    }
    res
}

pub fn parse_openrig_sidecar(text: &str) -> Result<String, String> {
    parse_openrig_sidecar_for(text, Board::ToneXOne)
}

/// The SHA-256 a verified backup of `board` declares; refused when the sidecar names another pedal
/// (its `# Device:` line), isn't OpenRig's verified backup, or waits for the user's OK.
pub fn parse_openrig_sidecar_for(text: &str, board: Board) -> Result<String, String> {
    let token = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if token.len() < 64 || !token[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid .sha256 sidecar format - refused.".into());
    }
    let has_device = text.contains(&format!("# Device: {} (MIMXRT1061)", board.usb_name()));
    let has_verified = text.lines().any(|l| l.trim_end() == VERIFIED_SHA || l.trim_end() == VERIFIED_SECTORS);
    if !has_device || !has_verified {
        return Err(format!(
            "The .sha256 file was not created by OpenRig's verified {} backup - refused.",
            board.usb_name()
        ));
    }
    if text.contains(AWAITING_OK) {
        return Err(
            "This backup is waiting for your OK: some flash bits read differently from one read to the \
             next. Keep or discard it in Step 2 first."
                .into(),
        );
    }
    Ok(token[..64].to_string())
}

/// The weak-bit lines of a backup waiting for the user's OK, or `None` when `bin_path` isn't one.
pub fn pending_backup_notes(bin_path: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(bin_path.with_extension("sha256")).ok()?;
    if !text.contains(AWAITING_OK) {
        return None;
    }
    Some(text.lines().filter_map(|l| l.strip_prefix("#   ")).map(str::to_string).collect())
}

/// The newest backup in `backups_dir` waiting for the user's OK (ToneX One).
pub fn find_pending_backup(backups_dir: &Path) -> Option<PathBuf> {
    find_pending_backup_for(backups_dir, Board::ToneXOne)
}

/// The newest backup of `board` in `backups_dir` waiting for the user's OK.
pub fn find_pending_backup_for(backups_dir: &Path, board: Board) -> Option<PathBuf> {
    let device_tag = format!("# Device: {} (MIMXRT1061)", board.usb_name());
    std::fs::read_dir(backups_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|e| e == "bin")
                && std::fs::read_to_string(p.with_extension("sha256"))
                    .is_ok_and(|t| t.contains(AWAITING_OK) && t.contains(&device_tag))
        })
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

/// The user keeps a ToneX One backup that was waiting for their OK.
pub fn keep_backup(bin_path: &Path) -> Result<(), String> {
    keep_backup_for(bin_path, Board::ToneXOne)
}

/// The user keeps a backup of `board` that was waiting for their OK: from now on Restore uses it,
/// the weak bits as saved (each the value most of the pedal's reads gave).
pub fn keep_backup_for(bin_path: &Path, board: Board) -> Result<(), String> {
    let sha_path = bin_path.with_extension("sha256");
    let text = std::fs::read_to_string(&sha_path).map_err(|e| format!("Couldn't read {}: {e}", sha_path.display()))?;
    let device_tag = format!("# Device: {} (MIMXRT1061)", board.usb_name());
    if !text.contains(&device_tag) {
        return Err(format!(
            "The .sha256 file was not created by OpenRig's verified {} backup - refused.",
            board.usb_name()
        ));
    }
    if !text.contains(AWAITING_OK) {
        return Ok(());
    }
    let kept: String = text
        .lines()
        .map(|l| if l.starts_with(AWAITING_OK) { "# Kept by you: the weak bits as saved above" } else { l })
        .flat_map(|l| [l, "\n"])
        .collect();
    let tmp = sha_path.with_extension(format!("sha256.{}.tmp", std::process::id()));
    std::fs::write(&tmp, kept)
        .and_then(|_| std::fs::rename(&tmp, &sha_path))
        .map_err(|e| format!("Couldn't update {}: {e}", sha_path.display()))?;
    validate_stock_backup_file_for(bin_path, board).map(|_| ())
}

/// Deletes a backup that was waiting for the user's OK (never a kept one).
pub fn discard_backup(bin_path: &Path) -> Result<(), String> {
    if pending_backup_notes(bin_path).is_none() {
        return Err("Only a backup waiting for your OK can be discarded here.".into());
    }
    std::fs::remove_file(bin_path).map_err(|e| format!("Couldn't delete {}: {e}", bin_path.display()))?;
    let _ = std::fs::remove_file(bin_path.with_extension("sha256"));
    Ok(())
}

pub fn validate_stock_backup_bytes(data: &[u8]) -> Result<(), String> {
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

/// Validates a `.bin` stock backup and its companion OpenRig `.sha256` sidecar using 5 layers:
/// 1) OpenRig `.sha256` sidecar metadata, 2) power-of-2 QSPI flash size, 3) NXP FCB `"FCFB"`,
/// 4) NXP IVT header at `0x1000`, 5) not an OpenRig `"ORBG"` dump + bit-exact SHA-256 match.
pub fn validate_stock_backup_file(bin_path: &Path) -> Result<ValidatedStockBackup, String> {
    validate_stock_backup_file_for(bin_path, Board::ToneXOne)
}

/// A verified stock backup of `board`, checked end to end (sidecar, layout, SHA-256).
pub fn validate_stock_backup_file_for(bin_path: &Path, board: Board) -> Result<ValidatedStockBackup, String> {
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
    let expected_hex = parse_openrig_sidecar_for(&sidecar_text, board)?;

    let data = std::fs::read(bin_path)
        .map_err(|e| format!("Failed to read stock backup ({}): {e}", bin_path.display()))?;
    validate_stock_backup_bytes(&data)?;

    let sha256 = sha256_bytes(&data);
    let sha256_hex = sha256_hex(&sha256);
    if sha256_hex != expected_hex {
        return Err(format!(
            "Stock backup file is CORRUPTED or modified (SHA-256 mismatch) - refused!\nExpected: {}\nActual:   {}",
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

/// Restore factory stock firmware from a 5-layer verified OpenRig backup `.bin` + `.sha256`.
/// Automatically relocks flash (`flash_write_end(3)`) if an error occurs after unlock.
pub fn run_restore(
    dev: &mut TonexMidi,
    bin_path: &Path,
    board: Board,
    bundled_fw_version: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashWriteOutcome, String> {
    let mut unlocked = false;
    let res = (|| -> Result<FlashWriteOutcome, String> {
        while dev.poll().is_some() {}
        confirm_board(dev, board, cancel)?;
        on_progress(FlashProgress {
            fraction: 0.02,
            stage: "Verifying stock backup integrity...",
            detail: "Checking FCB, IVT, OpenRig signature & SHA-256 before flashing",
            bytes_done: None,
            bytes_total: None,
        });
        let valid = validate_stock_backup_file_for(bin_path, board)?;
        let data = valid.data;
        let file_sha = valid.sha256;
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
        begin_flash_write(dev, 0, data.len() as u32, bundled_fw_version, cancel, &mut unlocked)?;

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
        let verify_started = Instant::now();
        let data_len = data.len() as u64;
        let mut on_verify_pct = |pct: u8| {
            let secs = verify_started.elapsed().as_secs();
            on_progress(FlashProgress {
                fraction: 0.90 + 0.09 * (pct as f32 / 100.0),
                stage: &format!("Verifying full-chip SHA-256 ({pct}%)..."),
                detail: &format!("Confirming bit-exact factory restore ({secs}s)"),
                bytes_done: Some(data_len),
                bytes_total: Some(data_len),
            });
        };
        let verified_sha = wait_write_end(
            dev,
            2,
            Duration::from_secs(60),
            &file_sha,
            &mut unlocked,
            Some(&mut on_verify_pct),
        )?;
        let hex = sha256_hex(&verified_sha);
        let summary = format!(
            "Factory stock firmware restored ({:.1}s, {} written / {} identical skipped) · Rebooting to stock IK firmware... \
             If the pedal stays dark, unplug it and plug it back in (without holding any switch).",
            stats.elapsed_s, stats.written_sectors, stats.skipped_sectors
        );
        Ok(FlashWriteOutcome {
            summary,
            sha256_hex: hex,
            written_sectors: stats.written_sectors,
            skipped_sectors: stats.skipped_sectors,
            elapsed_s: stats.elapsed_s,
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
    fn transfer_detail_counts_kb_done() {
        let total = 16 * 1024 * 1024;
        assert_eq!(
            transfer_detail(8_818_688, total, 85.0),
            "8,612 / 16,384 KB · 101 KB/s · ~77s left"
        );
        assert_eq!(
            transfer_detail(0, total, 0.0),
            "0 / 16,384 KB · 0 KB/s · ~0s left"
        );
        assert_eq!(
            transfer_detail(999 * 1024, total, 1.0),
            "999 / 16,384 KB · 999 KB/s · ~15s left"
        );
        assert_eq!(
            transfer_detail(total, total, 30.0),
            "16,384 / 16,384 KB · 546 KB/s · ~0s left"
        );
        assert_eq!(kb_grouped(1_000_000 * 1024), "1,000,000");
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
        raw[7] = 0x0E;
        raw[8] = 0x00;
        raw[9] = 0x00;
        raw[10] = 0x60;
        raw[11] = 0x0E;
        raw[12..16].copy_from_slice(&0x0000_1234u32.to_le_bytes());
        raw[16..20].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        raw[20..24].copy_from_slice(&0xDEAD_BEEEu32.to_le_bytes());
        raw[24..28].copy_from_slice(&0x6380_0040u32.to_le_bytes());
        raw[28..32].copy_from_slice(&0xFFFF_8010u32.to_le_bytes());

        let msg = format_sha_mismatch_error(&sample_info(), Some((1, 3, 11)), "v1.3.66", (1, 3, 66), &raw);
        assert!(msg.contains("JEDEC=EF7018"));
        assert!(msg.contains("fw=v1.3.11"));
        assert!(msg.contains("sr=00/00/60(QE=0)"));
        assert!(msg.contains("diff=0x00001234(DEADBEEF^=DEADBEEE)"));
        assert!(msg.contains("cscmr1=0x63800040"));
    }

    #[test]
    fn flags_older_firmware_clearly() {
        let raw = [0u8; 32];
        let msg = format_sha_mismatch_error(&sample_info(), Some((1, 3, 8)), "v1.3.66", (1, 3, 66), &raw);
        assert!(msg.contains("Open Firmware v1.3.8"));
        assert!(msg.contains("Step 1"));
    }

    #[test]
    fn sector_order_writes_boot_headers_last() {
        let order = sector_write_order(40);
        assert_eq!(order.len(), 40);
        assert_eq!(order[0], 39, "an install's image, top down");
        assert_eq!(order[order.len() - 3], 2);
        assert_eq!(order[order.len() - 2], 1);
        assert_eq!(order[order.len() - 1], 0);
        // A whole-chip Restore: everything past the largest OpenRig image first, so an installed
        // OpenRig (including any opt-in CYBT HCD) keeps booting for ~97% of it; then the image down
        // to the stub; IVT and FCB last.
        let order = sector_write_order(4096);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..4096).collect::<Vec<_>>(), "every sector once");
        let image_end = OPENRIG_IMAGE_SIZE_CYBT / SECTOR_SIZE;
        assert_eq!(&order[..2], &[image_end, image_end + 1]);
        assert_eq!(order[4096 - (image_end - 2) - 2], image_end - 1, "then the image from its end");
        assert_eq!(&order[4096 - 3..], &[2, 1, 0]);
    }

    #[test]
    fn install_image_never_overlaps_persisted_preset_storage() {
        const QSPI_PERSIST_HDR_OFF: usize = 0x10_0000;
        assert!(OPENRIG_IMAGE_SIZE <= QSPI_PERSIST_HDR_OFF);
        const { assert!(OPENRIG_IMAGE_SIZE_CYBT <= QSPI_PERSIST_HDR_OFF); }
    }

    #[test]
    fn cybt_hcd_qspi_image_packs_bdch_header_and_rejects_flash_opcodes() {
        let mut valid_hcd = Vec::new();
        valid_hcd.extend_from_slice(&0xFC4Cu16.to_le_bytes());
        valid_hcd.push(6);
        valid_hcd.extend_from_slice(&0x0020_0000u32.to_le_bytes());
        valid_hcd.extend_from_slice(&[0x12, 0x34]);
        valid_hcd.extend_from_slice(&0xFC4Eu16.to_le_bytes());
        valid_hcd.push(4);
        valid_hcd.extend_from_slice(&0x0024_04F0u32.to_le_bytes());

        let fcb = [0u8; 512];
        let mut cold = vec![0u8; 64];
        cold[0..4].copy_from_slice(b"COLD");
        let imgs = BundledImages {
            board: Board::ToneXOnePlus,
            boot_stub: &[0u8; 64],
            fw_bin: &[0u8; 64],
            cold_bin: &cold,
            namb_bin: &[0u8; 64],
            cybt_hcd: Some(&valid_hcd),
            fw_version: "v1.4.25",
            fw_ver: (1, 4, 25),
        };
        let img = build_openrig_qspi_image(&fcb, &imgs).expect("512 KB CYBT image");
        assert_eq!(img.len(), OPENRIG_IMAGE_SIZE_CYBT);
        assert_eq!(
            u32::from_le_bytes(img[0x1024..0x1028].try_into().unwrap()) as usize,
            OPENRIG_IMAGE_SIZE_CYBT
        );
        assert_eq!(
            u32::from_le_bytes(img[CYBT_HCD_OFFSET..CYBT_HCD_OFFSET + 4].try_into().unwrap()),
            CYBT_HCD_MAGIC
        );
        assert_eq!(
            u32::from_le_bytes(img[CYBT_HCD_OFFSET + 4..CYBT_HCD_OFFSET + 8].try_into().unwrap()) as usize,
            valid_hcd.len()
        );
        assert_eq!(
            u32::from_le_bytes(img[CYBT_HCD_OFFSET + 8..CYBT_HCD_OFFSET + 12].try_into().unwrap()),
            crc32_ieee(&valid_hcd)
        );
        assert_eq!(&img[CYBT_HCD_OFFSET + 16..CYBT_HCD_OFFSET + 16 + valid_hcd.len()], &valid_hcd);

        let mut bad_hcd = valid_hcd.clone();
        bad_hcd[3..7].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        let bad_imgs = BundledImages { cybt_hcd: Some(&bad_hcd), ..imgs };
        assert!(build_openrig_qspi_image(&fcb, &bad_imgs).is_err());

        let mut sentinel_hcd = valid_hcd.clone();
        let launch_off = sentinel_hcd.len() - 4;
        sentinel_hcd[launch_off..].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let sentinel_imgs = BundledImages { cybt_hcd: Some(&sentinel_hcd), ..imgs };
        assert!(build_openrig_qspi_image(&fcb, &sentinel_imgs).is_ok());

        let mut bad_launch = valid_hcd.clone();
        bad_launch[launch_off..].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        let bad_launch_imgs = BundledImages { cybt_hcd: Some(&bad_launch), ..imgs };
        assert!(build_openrig_qspi_image(&fcb, &bad_launch_imgs).is_err());
    }

    pub(super) fn synthetic_stock_dump() -> Vec<u8> {
        let mut data = vec![0xFFu8; 1024 * 1024];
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

        let good = synthetic_stock_dump();
        std::fs::write(&bin, &good).unwrap();
        std::fs::write(&sha, sidecar_for(&good)).unwrap();
        assert!(validate_stock_backup_file(&bin).is_ok());

        let mut flipped = good.clone();
        flipped[0x5000] ^= 0x01;
        std::fs::write(&bin, &flipped).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("SHA-256 mismatch"));

        std::fs::write(&bin, &good).unwrap();
        let hex = sha256_hex(&sha256_bytes(&good));
        std::fs::write(&sha, format!("{hex}  random.bin\n")).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("not created by OpenRig"));

        let mut openrig = good.clone();
        openrig[0x2080..0x2084].copy_from_slice(b"ORBG");
        std::fs::write(&bin, &openrig).unwrap();
        std::fs::write(&sha, sidecar_for(&openrig)).unwrap();
        assert!(validate_stock_backup_file(&bin)
            .err()
            .unwrap()
            .contains("already has OpenRig installed"));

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
}

#[cfg(test)]
mod backup_file_tests {
    use super::*;

    fn info() -> TonexFlashInfo {
        TonexFlashInfo {
            ok: true,
            rom_version: 0x0102_0304,
            flash_size: 1024 * 1024,
            page_size: 256,
            jedec_mfg: 0xEF,
            jedec_type: 0x40,
            jedec_cap: 0x18,
            openrig_installed: false,
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openrig-bk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn image() -> Vec<u8> {
        super::tests::synthetic_stock_dump()
    }

    #[test]
    fn a_backup_is_only_ever_taken_for_its_own_pedal() {
        let d = dir("pedal");
        let data = image();
        let hex = sha256_hex(&sha256_bytes(&data));
        let p = save_verified_backup(&d, Board::ToneXPedal, info(), &data, &hex, VERIFIED_SECTORS, &[]).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("tonex_pedal_stock_"), "{name}");
        let sidecar = std::fs::read_to_string(p.with_extension("sha256")).unwrap();
        assert!(sidecar.contains("# Device: ToneX Pedal (MIMXRT1061)"));
        assert!(validate_stock_backup_file(&p).is_err(), "a ToneX One restore must refuse it");
        assert_eq!(find_latest_verified_backup(&d), None, "nor may the ToneX One's scan pick it");
        // The TONEX Pedal's own restore and scan take it, and only it.
        assert!(validate_stock_backup_file_for(&p, Board::ToneXPedal).is_ok());
        assert_eq!(find_latest_verified_backup_for(&d, Board::ToneXPedal), Some(p.clone()));
        let one = save_verified_backup(&dir("pedal-one"), Board::ToneXOne, info(), &data, &hex, VERIFIED_SECTORS, &[]).unwrap();
        let err = validate_stock_backup_file_for(&one, Board::ToneXPedal).err().unwrap();
        assert!(err.contains("verified ToneX Pedal backup"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(one.parent().unwrap());
    }

    #[test]
    fn a_clean_verified_backup_is_usable_at_once_and_older_backups_still_are() {
        let d = dir("clean");
        let data = image();
        let hex = sha256_hex(&sha256_bytes(&data));
        let p = save_verified_backup(&d, Board::ToneXOne, info(), &data, &hex, VERIFIED_SECTORS, &[]).unwrap();
        assert!(validate_stock_backup_file(&p).is_ok());
        assert!(pending_backup_notes(&p).is_none());
        assert_eq!(find_latest_verified_backup(&d), Some(p.clone()));
        let old = save_verified_backup(&dir("legacy"), Board::ToneXOne, info(), &data, &hex, VERIFIED_SHA, &[]).unwrap();
        assert!(validate_stock_backup_file(&old).is_ok(), "a backup made the SHA-256 way");
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(old.parent().unwrap());
    }

    /// Ask first (#31): a backup with weak bits isn't used until the user keeps it.
    #[test]
    fn a_backup_with_weak_bits_waits_for_the_users_ok() {
        let d = dir("weak");
        let data = image();
        let hex = sha256_hex(&sha256_bytes(&data));
        let weak = vec![
            WeakBit { offset: 0x2748C8, bit: Some(3), ones: 5 },
            WeakBit { offset: 0x274000, bit: None, ones: 0 },
        ];
        let p = save_verified_backup(&d, Board::ToneXOne, info(), &data, &hex, VERIFIED_SECTORS, &weak).unwrap();
        let err = validate_stock_backup_file(&p).err().unwrap();
        assert!(err.contains("waiting for your OK"), "{err}");
        assert_eq!(find_latest_verified_backup(&d), None, "Restore doesn't pick it");
        assert_eq!(find_pending_backup(&d), Some(p.clone()));
        let notes = pending_backup_notes(&p).unwrap();
        assert_eq!(notes[0], "0x002748C8 bit 3: saved 0 (5 of 17 reads gave 1)");
        assert!(notes[1].starts_with("sector 0x00274000"));

        keep_backup(&p).unwrap();
        assert!(validate_stock_backup_file(&p).is_ok());
        assert_eq!(find_latest_verified_backup(&d), Some(p.clone()));
        assert_eq!(find_pending_backup(&d), None);
        let text = std::fs::read_to_string(p.with_extension("sha256")).unwrap();
        assert!(text.contains("# Kept by you") && text.contains("0x002748C8 bit 3"), "{text}");
        assert!(discard_backup(&p).is_err(), "a kept backup is never deleted here");
        assert!(p.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn discarding_a_waiting_backup_deletes_both_files() {
        let d = dir("discard");
        let data = image();
        let hex = sha256_hex(&sha256_bytes(&data));
        let weak = vec![WeakBit { offset: 16, bit: Some(0), ones: 9 }];
        let p = save_verified_backup(&d, Board::ToneXOne, info(), &data, &hex, VERIFIED_SECTORS, &weak).unwrap();
        discard_backup(&p).unwrap();
        assert!(!p.exists() && !p.with_extension("sha256").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
