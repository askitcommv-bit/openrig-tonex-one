//! Verified ToneX One QSPI flash backup, Open Firmware install, and factory stock restore.
//!
//! Thin adapter over [`pod_midi::tonex_flash`] supplying the bundled `tonex-sdp` firmware images.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use pod_midi::tonex::TonexMidi;
pub use pod_midi::tonex_flash::{
    find_latest_verified_backup, FlashProgress, ValidatedStockBackup,
};
use pod_midi::tonex_flash::{self as shared, BundledImages};
use tonex_sdp::{
    BUNDLED_BOOT_STUB, BUNDLED_COLD_BIN, BUNDLED_FW_BIN, BUNDLED_FW_VER, BUNDLED_FW_VERSION,
    BUNDLED_NAMB_BIN,
};

/// Outcome of a flash worker run.
pub struct FlashOutcome {
    pub message: String,
    pub saved_file: Option<PathBuf>,
    pub rebooted: bool,
}

fn bundled_images() -> BundledImages<'static> {
    BundledImages {
        board: pod_midi::tonex::Board::ToneXOne,
        boot_stub: BUNDLED_BOOT_STUB,
        fw_bin: BUNDLED_FW_BIN,
        cold_bin: BUNDLED_COLD_BIN,
        namb_bin: BUNDLED_NAMB_BIN,
        cybt_hcd: None,
        fw_version: BUNDLED_FW_VERSION,
        fw_ver: BUNDLED_FW_VER,
    }
}

pub fn build_openrig_qspi_image(fcb: &[u8; 512]) -> Result<Vec<u8>, String> {
    shared::build_openrig_qspi_image(fcb, &bundled_images())
}

pub fn validate_stock_backup_file(bin_path: &Path) -> Result<(Vec<u8>, [u8; 32], String), String> {
    let v = shared::validate_stock_backup_file(bin_path)?;
    Ok((v.data, v.sha256, v.sha256_hex))
}

/// Step 2: Read-only double-SHA-256 verified stock QSPI flash backup.
pub fn run_backup(
    dev: &mut TonexMidi,
    backups_dir: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    let out = shared::run_backup(
        dev,
        pod_midi::tonex::Board::ToneXOne,
        backups_dir,
        None,
        BUNDLED_FW_VERSION,
        BUNDLED_FW_VER,
        cancel,
        on_progress,
    )?;
    let message = if out.weak.is_empty() {
        format!(
            "Verified {} stock backup saved ({:.1}s, SHA-256 {}...).",
            out.chip_summary,
            out.elapsed_s,
            &out.sha256_hex[..12]
        )
    } else {
        // Ask first (#31): this host has no keep / discard step, so the backup waits for the
        // user's OK in OpenRig for ToneX One, and Restore doesn't use it until then.
        format!(
            "{} stock backup saved ({:.1}s), but {} flash bit{} read differently from one read to the next. \
             Each was saved as most of the pedal's reads gave it. Open Step 2 in OpenRig for ToneX One to \
             keep or discard this backup; Restore won't use it until you do.",
            out.chip_summary,
            out.elapsed_s,
            out.weak.len(),
            if out.weak.len() == 1 { "" } else { "s" }
        )
    };
    Ok(FlashOutcome {
        message,
        saved_file: Some(out.path),
        rebooted: false,
    })
}

/// Step 3: Install bundled OpenRig firmware permanently to QSPI flash (preserving saved presets).
pub fn run_install(
    dev: &mut TonexMidi,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    let out = shared::run_install(dev, &bundled_images(), cancel, on_progress)?;
    Ok(FlashOutcome {
        message: format!(
            "Installed OpenRig {BUNDLED_FW_VERSION} ({:.1}s, {} written / {} identical, SHA-256 {}...) - ready to play!",
            out.elapsed_s,
            out.written_sectors,
            out.skipped_sectors,
            &out.sha256_hex[..12]
        ),
        saved_file: None,
        rebooted: out.rebooted,
    })
}

/// Restore factory stock firmware from a 5-layer verified OpenRig backup `.bin` + `.sha256`.
pub fn run_restore(
    dev: &mut TonexMidi,
    bin_path: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<FlashOutcome, String> {
    let out = shared::run_restore(dev, bin_path, pod_midi::tonex::Board::ToneXOne, BUNDLED_FW_VERSION, cancel, on_progress)?;
    Ok(FlashOutcome {
        message: format!(
            "Factory stock firmware restored ({:.1}s, {} written / {} identical skipped, SHA-256 {}...) - rebooting to stock IK firmware.",
            out.elapsed_s,
            out.written_sectors,
            out.skipped_sectors,
            &out.sha256_hex[..12]
        ),
        saved_file: None,
        rebooted: out.rebooted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_image_layout_matches_boot_meta() {
        let mut fcb = [0u8; 512];
        fcb[..4].copy_from_slice(b"FCFB");
        let img = build_openrig_qspi_image(&fcb).expect("bundled firmware fits");
        assert_eq!(img.len(), shared::OPENRIG_IMAGE_SIZE);
        let u32_at = |o: usize| u32::from_le_bytes(img[o..o + 4].try_into().unwrap());
        assert_eq!(u32_at(0x2080), 0x4742_524F);
        assert_eq!(u32_at(0x2084), 0x6000_3000);
        assert_eq!(u32_at(0x2088), 0x2022_0040);
        assert_eq!(&img[0..4], b"FCFB");
    }
}
