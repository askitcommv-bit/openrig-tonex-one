//! Firmware view state for Step 1 (RAM boot) on top of the `tonex-sdp` crate, which holds the
//! NXP SDP protocol, the per-OS USB HID transports and the bundled firmware images: one per pedal
//! ([`bundled_image`]). Both pedals' loaders look the same over USB, so in loader mode the user
//! says which pedal it is ([`FirmwareBootState::loader_board`], the last one seen preselected),
//! unless OpenRig found it on IK's firmware and switched it to the loader itself
//! ([`FirmwareBootState::stock`]).
//!
//! SAFETY: Step 1 only ever uploads to volatile OCRAM and jumps. Zero QSPI flash or OTP fuse
//! writes!

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use pod_midi::tonex::Board;
use tonex_sdp::stock::{StockPedal, STOCK_PEDALS};
pub use tonex_sdp::{
    boot_ram_firmware_with_timeout, is_sdp_present, FirmwareImage, BUNDLED_BOOT_STUB, BUNDLED_FW_VER,
    BUNDLED_FW_VERSION, TONEX_ONE_FW, TONEX_ONE_PLUS_FW, TONEX_PEDAL_FW,
};

/// The firmware this app carries for `board`; `None` for an unknown board.
pub fn bundled_image(board: Board) -> Option<&'static FirmwareImage> {
    match board {
        Board::ToneXOne => Some(&TONEX_ONE_FW),
        Board::ToneXPedal => Some(&TONEX_PEDAL_FW),
        Board::ToneXOnePlus => Some(&TONEX_ONE_PLUS_FW),
        Board::Other(_) => None,
    }
}

/// Typed auto-push target avoiding any sentinel collision with user setlist names.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoPushTarget {
    Active,
    Named(String),
}

/// Continuous absence duration required before a failed/completed auto-boot resets its latch.
pub const AUTO_BOOT_UNPLUG_COOLDOWN: Duration = Duration::from_secs(2);

static PREFS_PENDING: Mutex<Option<RamBootPrefs>> = Mutex::new(None);
static PREFS_WRITING: AtomicBool = AtomicBool::new(false);

/// Opt-in preferences for automatically booting OpenRig into volatile RAM when a ToneX pedal
/// connects in Loader or Stock mode (zero flash writes).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RamBootPrefs {
    #[serde(default)]
    pub auto_boot_on_connect: bool,
    #[serde(default)]
    pub auto_push_setlist: Option<AutoPushTarget>,
}

impl RamBootPrefs {
    pub fn path() -> PathBuf {
        pod_store::data_dir().join("ram_boot_prefs.json")
    }

    pub fn load() -> Self {
        pod_store::read_text(&Self::path())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Persists the latest prefs on a single serialized background writer thread so concurrent
    /// saves never collide on the temp file or overwrite newer settings with stale snapshots.
    pub fn save_async(&self) {
        if let Ok(mut slot) = PREFS_PENDING.lock() {
            *slot = Some(self.clone());
        }
        if PREFS_WRITING.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(|| {
            loop {
                let next = PREFS_PENDING.lock().ok().and_then(|mut g| g.take());
                match next {
                    Some(prefs) => {
                        if let Ok(bytes) = serde_json::to_vec_pretty(&prefs) {
                            let _ = pod_store::write_atomic(&Self::path(), &bytes);
                        }
                    }
                    None => {
                        PREFS_WRITING.store(false, Ordering::Release);
                        // Re-check in case another save arrived just before clearing PREFS_WRITING.
                        let more = PREFS_PENDING.lock().ok().is_some_and(|g| g.is_some());
                        if !more || PREFS_WRITING.swap(true, Ordering::AcqRel) {
                            break;
                        }
                    }
                }
            }
        });
    }
}

/// Error returned when resolving an auto-push setlist target against the loaded bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoPushResolveError {
    NotFound(String),
    Ambiguous(String),
}

/// Setlist push target captured at the exact moment an auto RAM boot starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAutoPush {
    /// `Some(name)` for a named setlist, `None` when targeting `fallback_idx` directly.
    pub target_name: Option<String>,
    /// Active setlist index captured when auto-boot started.
    pub fallback_idx: usize,
    /// Board that was booted into RAM; auto-push only runs once the pedal confirms this board.
    pub expected_board: Board,
}

/// Resolves an auto-push setlist preference against the loaded setlist names.
/// Returns `Err(Ambiguous)` when multiple setlists share the same exact name.
pub fn resolve_auto_push_setlist(
    target: &AutoPushTarget,
    active_setlist: usize,
    setlist_names: &[&str],
) -> Result<usize, AutoPushResolveError> {
    match target {
        AutoPushTarget::Active => {
            if active_setlist < setlist_names.len() {
                Ok(active_setlist)
            } else {
                Err(AutoPushResolveError::NotFound("Active Setlist".to_string()))
            }
        }
        AutoPushTarget::Named(target_name) => {
            let mut matches = setlist_names
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| (name == target_name.as_str()).then_some(i));
            let Some(first) = matches.next() else {
                return Err(AutoPushResolveError::NotFound(target_name.clone()));
            };
            if matches.next().is_some() {
                return Err(AutoPushResolveError::Ambiguous(target_name.clone()));
            }
            Ok(first)
        }
    }
}

/// The pedal a loader-mode boot is for, else the last pedal OpenRig saw.
pub const LOADER_BOARDS: [Board; 3] = [Board::ToneXOne, Board::ToneXPedal, Board::ToneXOnePlus];

/// The file keeping the last pedal OpenRig saw (`ToneX One` / `ToneX Pedal`), for the loader picker.
fn last_board_path() -> std::path::PathBuf {
    pod_store::data_dir().join("last_pedal.txt")
}

/// Persists the last seen/selected loader board on a single ordered background writer thread so
/// rapid radio-button clicks never write out of order.
fn persist_last_board(board: Board) {
    static BOARD_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Board>> = std::sync::OnceLock::new();
    let tx = BOARD_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Board>();
        std::thread::spawn(move || {
            for b in rx {
                let _ = pod_store::write_atomic(&last_board_path(), b.usb_name().as_bytes());
            }
        });
        tx
    });
    let _ = tx.send(board);
}

fn read_last_board() -> Option<Board> {
    board_named(&pod_store::read_text(&last_board_path())?)
}

/// The loader-capable pedal whose USB name is `name` (`ToneX One` / `ToneX Pedal`).
fn board_named(name: &str) -> Option<Board> {
    LOADER_BOARDS.into_iter().find(|b| b.usb_name() == name.trim())
}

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
    /// A pedal on IK's firmware that OpenRig can switch to the loader itself (one-click boot).
    pub stock: Option<&'static StockPedal>,
    pub last_sdp_check: Instant,
    sdp_bg_snapshot: Arc<Mutex<Option<(bool, usize)>>>,
    sdp_bg_busy: Arc<AtomicBool>,
    /// True only once the first async USB SDP/stock probe has completed.
    pub initial_usb_poll_done: bool,
    backup_bg_result: Arc<Mutex<Option<BackupScan>>>,
    backup_bg_busy: Arc<AtomicBool>,
    pub progress: Arc<Mutex<BootProgress>>,
    /// The newest verified stock backup of each pedal (its sidecar names it): Step 3 and 4 only
    /// ever use the connected pedal's own ([`Self::verified_backup`]).
    pub verified_backups: HashMap<Board, PathBuf>,
    /// A backup newer than each pedal's verified one, waiting for the user's OK (weak flash bits, #31).
    pub pending_backups: HashMap<Board, PathBuf>,
    pub backup_notice: Option<String>,
    pub confirm_install: bool,
    pub confirm_restore: bool,
    pub risk_accepted: bool,
    /// "Upgrade" was clicked: once the new firmware runs from RAM (Step 1), open the install
    /// confirmation (Step 3).
    pub pending_upgrade: bool,
    /// The pedal a loader-mode boot is for: the user's pick, else the last pedal OpenRig saw.
    pub loader_board: Board,
    /// True only when `loader_board` came from persisted `last_pedal.txt`, a connected pedal, or
    /// an explicit user choice (never from the compiled-in default).
    pub last_board_persisted: bool,
    /// The Hardware check card's own state (#25).
    pub hw_ui: crate::views::firmware::HwCheckUi,
    /// Opt-in auto RAM boot and post-boot setlist push preferences (#101).
    pub prefs: RamBootPrefs,
    /// Latch preventing retry loops after an auto-boot attempt until the pedal is unplugged for 2s.
    pub auto_boot_attempted: bool,
    /// Timestamp when pedal/loader/stock first became continuously absent.
    pub disconnected_since: Option<Instant>,
    /// True while a boot initiated by the auto-boot rising edge is running.
    pub auto_boot_in_flight: bool,
    /// Previous frame's candidate-present state for strict false -> true rising-edge detection.
    prev_candidate_present: bool,
    /// Previous frame's `auto_boot_on_connect` state so toggling ON while plugged in does not fire.
    prev_auto_boot_enabled: bool,
    /// Setlist target captured when auto RAM boot started, pushed once confirmed in RAM mode.
    pub pending_auto_push: Option<PendingAutoPush>,
}

/// The stock backups found in the backups folder, and the last pedal seen (read on the same
/// background pass, so start-up never waits on the disk).
struct BackupScan {
    verified: HashMap<Board, PathBuf>,
    pending: HashMap<Board, PathBuf>,
    last_board: Option<Board>,
}

impl FirmwareBootState {
    pub fn new() -> Self {
        let prefs = RamBootPrefs::load();
        let prev_auto_boot_enabled = prefs.auto_boot_on_connect;
        let mut s = Self {
            open: false,
            sdp_present: false,
            stock: None,
            last_sdp_check: Instant::now() - Duration::from_secs(10),
            sdp_bg_snapshot: Arc::new(Mutex::new(None)),
            sdp_bg_busy: Arc::new(AtomicBool::new(false)),
            initial_usb_poll_done: false,
            backup_bg_result: Arc::new(Mutex::new(None)),
            backup_bg_busy: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(BootProgress::default())),
            verified_backups: HashMap::new(),
            pending_backups: HashMap::new(),
            backup_notice: None,
            confirm_install: false,
            confirm_restore: false,
            risk_accepted: false,
            pending_upgrade: false,
            loader_board: Board::ToneXOne,
            last_board_persisted: false,
            hw_ui: Default::default(),
            prefs,
            auto_boot_attempted: false,
            disconnected_since: None,
            auto_boot_in_flight: false,
            prev_candidate_present: false,
            prev_auto_boot_enabled,
            pending_auto_push: None,
        };
        // Hash 16 MB stock backups on a background thread so startup renders immediately.
        s.refresh_backup_status_async();
        s
    }

    fn scan_backups() -> BackupScan {
        let dir = pod_store::data_dir().join("backups");
        let modified = |p: &std::path::PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let mut verified: HashMap<Board, PathBuf> = HashMap::new();
        let bins = std::fs::read_dir(&dir).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path());
        for p in bins.filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))) {
            // The sidecar names the pedal before anything is hashed: each file is read once.
            let Ok((board, _)) = crate::flash_ops::backup_board(&p) else { continue };
            if verified.get(&board).is_none_or(|v| modified(&p) > modified(v)) {
                verified.insert(board, p);
            }
        }
        let mut pending: HashMap<Board, PathBuf> = HashMap::new();
        for b in LOADER_BOARDS {
            let newest = verified.get(&b).and_then(modified);
            if let Some(p) = pod_midi::tonex_flash::find_pending_backup_for(&dir, b)
                .filter(|p| newest.is_none_or(|v| modified(p) > Some(v)))
            {
                pending.insert(b, p);
            }
        }
        BackupScan { verified, pending, last_board: read_last_board() }
    }

    pub fn refresh_backup_status_async(&mut self) {
        if self.backup_bg_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let slot = Arc::clone(&self.backup_bg_result);
        let busy = Arc::clone(&self.backup_bg_busy);
        std::thread::spawn(move || {
            let found = Self::scan_backups();
            if let Ok(mut g) = slot.lock() {
                *g = Some(found);
            }
            busy.store(false, Ordering::Release);
        });
    }

    pub fn refresh_backup_status(&mut self) {
        self.set_scan(Self::scan_backups());
    }

    /// The newest verified stock backup of `board`, if there is one.
    pub fn verified_backup(&self, board: Board) -> Option<&PathBuf> {
        self.verified_backups.get(&board)
    }

    /// The newest pending (weak-bit) backup of `board`, if there is one.
    pub fn pending_backup(&self, board: Board) -> Option<&PathBuf> {
        self.pending_backups.get(&board)
    }

    fn set_scan(&mut self, scan: BackupScan) {
        self.verified_backups = scan.verified;
        self.pending_backups = scan.pending;
        if let Some(b) = scan.last_board {
            self.loader_board = b;
            self.last_board_persisted = true;
        }
    }

    /// The pedal OpenRig is connected to now: preselects it for the next loader-mode boot and keeps
    /// it for the next start (written only when it changes or has never been persisted, off the UI thread).
    pub fn note_board(&mut self, board: Option<Board>) {
        let Some(board) = board.filter(|b| LOADER_BOARDS.contains(b)) else { return };
        if board == self.loader_board && self.last_board_persisted {
            return;
        }
        self.loader_board = board;
        self.last_board_persisted = true;
        persist_last_board(board);
    }

    /// Explicit user selection of the loader-mode pedal (persists `last_pedal.txt` in order).
    pub fn select_loader_board(&mut self, board: Board) {
        if !LOADER_BOARDS.contains(&board) {
            return;
        }
        self.loader_board = board;
        self.last_board_persisted = true;
        persist_last_board(board);
    }

    pub fn poll_sdp(&mut self, connected_open_fw: bool) {
        let found = self.backup_bg_result.try_lock().ok().and_then(|mut g| g.take());
        if let Some(found) = found {
            self.set_scan(found);
        }
        if let Some((present, stock_idx)) = self.sdp_bg_snapshot.try_lock().ok().and_then(|g| *g) {
            self.sdp_present = present;
            self.stock = stock_idx.checked_sub(1).and_then(|i| STOCK_PEDALS.get(i));
            if !self.initial_usb_poll_done {
                self.initial_usb_poll_done = true;
                self.prev_candidate_present = self.sdp_present || self.stock.is_some();
            }
        }
        // A pedal found on IK's firmware says which one it is: no need to ask.
        if let Some(b) = self.stock.and_then(|p| board_named(p.name)) {
            self.loader_board = b;
        }
        let interval = if self.open {
            Duration::from_millis(600)
        } else if !connected_open_fw {
            Duration::from_millis(1200)
        } else {
            Duration::from_secs(4)
        };
        if self.last_sdp_check.elapsed() >= interval && !self.sdp_bg_busy.swap(true, Ordering::AcqRel) {
            self.last_sdp_check = Instant::now();
            let snapshot = Arc::clone(&self.sdp_bg_snapshot);
            let busy = Arc::clone(&self.sdp_bg_busy);
            let look_for_stock = !connected_open_fw;
            std::thread::spawn(move || {
                let present = is_sdp_present();
                let found = if present || !look_for_stock {
                    0
                } else {
                    tonex_sdp::stock::find()
                        .and_then(|p| STOCK_PEDALS.iter().position(|q| std::ptr::eq(p, q)))
                        .map_or(0, |i| i + 1)
                };
                if let Ok(mut g) = snapshot.lock() {
                    *g = Some((present, found));
                }
                busy.store(false, Ordering::Release);
            });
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

    pub fn is_running(&self) -> bool {
        self.progress.lock().map(|p| p.running).unwrap_or(false)
    }

    /// Steps the opt-in auto RAM boot rising-edge state machine.
    /// Returns `true` exactly once on a true `false -> true` connect edge when a RAM boot should
    /// be triggered. Enabling `auto_boot_on_connect` while a pedal is already present does NOT
    /// trigger an immediate boot.
    #[allow(clippy::too_many_arguments)]
    pub fn update_auto_boot_state(
        &mut self,
        now: Instant,
        connected: bool,
        is_ble: bool,
        busy_op: bool,
        board: Board,
        is_primary_window: bool,
        active_setlist: usize,
        active_setlist_name: &str,
    ) -> bool {
        let running = self.is_running();
        let candidate_present = self.sdp_present || self.stock.is_some();

        // Wait until the first async USB probe completes before arming any rising edge.
        if !self.initial_usb_poll_done {
            self.prev_candidate_present = candidate_present;
            self.prev_auto_boot_enabled = self.prefs.auto_boot_on_connect;
            return false;
        }

        // Disabling auto-boot or clearing the auto-push pref cancels any stale pending push.
        if !self.prefs.auto_boot_on_connect || self.prefs.auto_push_setlist.is_none() {
            self.pending_auto_push = None;
        }

        if self.auto_boot_in_flight && !running {
            let failed = self.progress.lock().ok().is_some_and(|p| p.last_err.is_some());
            if failed {
                self.pending_auto_push = None;
            }
            self.auto_boot_in_flight = false;
        }

        let absent = !candidate_present && !connected && !running;
        if absent {
            let since = *self.disconnected_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= AUTO_BOOT_UNPLUG_COOLDOWN {
                self.auto_boot_attempted = false;
                self.auto_boot_in_flight = false;
                self.pending_auto_push = None;
            }
        } else {
            self.disconnected_since = None;
        }

        // Strict rising edge: only fire when already enabled and candidate transitions false -> true.
        let just_enabled = self.prefs.auto_boot_on_connect && !self.prev_auto_boot_enabled;
        let rising_edge = candidate_present && !self.prev_candidate_present;
        self.prev_candidate_present = candidate_present;
        self.prev_auto_boot_enabled = self.prefs.auto_boot_on_connect;

        if just_enabled {
            return false;
        }

        // Anonymous SDP loader mode requires primary window + persisted/explicit board identity.
        let board_safe = self.stock.is_some() || (is_primary_window && self.last_board_persisted);

        if self.prefs.auto_boot_on_connect
            && rising_edge
            && !connected
            && !is_ble
            && !running
            && !busy_op
            && !self.auto_boot_attempted
            && board_safe
            && bundled_image(board).is_some()
        {
            self.auto_boot_attempted = true;
            self.auto_boot_in_flight = true;
            self.pending_auto_push = self.prefs.auto_push_setlist.as_ref().map(|target| match target {
                AutoPushTarget::Active => PendingAutoPush {
                    target_name: Some(active_setlist_name.to_string()),
                    fallback_idx: active_setlist,
                    expected_board: board,
                },
                AutoPushTarget::Named(name) => PendingAutoPush {
                    target_name: Some(name.clone()),
                    fallback_idx: active_setlist,
                    expected_board: board,
                },
            });
            return true;
        }
        false
    }

    /// Consumes the armed auto-push target once the pedal is connected strictly in RAM mode,
    /// confirms the expected board, and no boot/transfer/backup/flash operation is running.
    pub fn take_auto_push_target(
        &mut self,
        connected: bool,
        fw_from_flash: Option<bool>,
        board_confirmed: Option<bool>,
        connected_board: Option<Board>,
        is_ble: bool,
        busy: bool,
    ) -> Option<PendingAutoPush> {
        let pending = self.pending_auto_push.as_ref()?;
        if !connected
            || fw_from_flash != Some(false)
            || board_confirmed != Some(true)
            || connected_board != Some(pending.expected_board)
            || is_ble
            || self.is_running()
            || busy
        {
            return None;
        }
        self.pending_auto_push.take()
    }

    /// Boots `image` into RAM: through the running Open Firmware's reboot to the loader when
    /// `already_running_open_fw`, through IK's firmware's own switch when `stock` is a pedal on it,
    /// else on a pedal already in loader mode.
    pub fn start_ram_boot(
        &mut self,
        ctx: eframe::egui::Context,
        already_running_open_fw: bool,
        stock: Option<&'static StockPedal>,
        image: &'static FirmwareImage,
    ) {
        {
            let Ok(mut p) = self.progress.lock() else { return };
            if p.running {
                return;
            }
            p.running = true;
            p.fraction = 0.02;
            p.message = if already_running_open_fw {
                format!("Rebooting the {} into SDP loader mode…", image.pedal)
            } else if stock.is_some() {
                format!("Switching the {} from IK's firmware to loader mode…", image.pedal)
            } else {
                format!("Looking for the {} in NXP SDP mode (1FC9:0135)…", image.pedal)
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
            let timeout = if already_running_open_fw || stock.is_some() {
                Duration::from_secs(6)
            } else {
                Duration::from_secs(3)
            };
            let res = match stock {
                Some(p) => tonex_sdp::stock::enter_loader(p),
                None => Ok(()),
            }
            .and_then(|()| boot_ram_firmware_with_timeout(image, timeout, &update));
            if let Ok(mut p) = shared.lock() {
                p.running = false;
                match res {
                    Ok(hab) => {
                        p.fraction = 1.0;
                        p.message = "Booted into RAM! Waiting for USB Audio + MIDI…".into();
                        p.last_ok = Some(format!(
                            "Open Firmware {} for the {} booted to RAM (HAB 0x{hab:08X}, zero flash writes).",
                            image.version, image.pedal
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(prefs: RamBootPrefs) -> FirmwareBootState {
        FirmwareBootState {
            open: false,
            sdp_present: false,
            stock: None,
            last_sdp_check: Instant::now(),
            sdp_bg_snapshot: Arc::new(Mutex::new(Some((false, 0)))),
            sdp_bg_busy: Arc::new(AtomicBool::new(false)),
            initial_usb_poll_done: true,
            backup_bg_result: Arc::new(Mutex::new(None)),
            backup_bg_busy: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(BootProgress::default())),
            verified_backups: HashMap::new(),
            pending_backups: HashMap::new(),
            backup_notice: None,
            confirm_install: false,
            confirm_restore: false,
            risk_accepted: false,
            pending_upgrade: false,
            loader_board: Board::ToneXOne,
            last_board_persisted: true,
            hw_ui: Default::default(),
            prefs,
            auto_boot_attempted: false,
            disconnected_since: None,
            auto_boot_in_flight: false,
            prev_candidate_present: false,
            prev_auto_boot_enabled: true,
            pending_auto_push: None,
        }
    }

    #[test]
    fn auto_boot_rising_edge_fires_once_and_does_not_retry_on_failure() {
        let prefs = RamBootPrefs {
            auto_boot_on_connect: true,
            auto_push_setlist: Some(AutoPushTarget::Active),
        };
        let mut s = test_state(prefs);
        let t0 = Instant::now();

        // No pedal present -> no trigger.
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 1, "Live"));

        // Pedal arrives in SDP mode -> triggers once and captures active setlist + board.
        s.sdp_present = true;
        assert!(s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 1, "Live"));
        assert!(s.auto_boot_attempted);
        assert!(s.auto_boot_in_flight);
        assert_eq!(
            s.pending_auto_push,
            Some(PendingAutoPush {
                target_name: Some("Live".to_string()),
                fallback_idx: 1,
                expected_board: Board::ToneXOne,
            })
        );

        // Simulate start_ram_boot setting progress.running = true.
        s.progress.lock().unwrap().running = true;

        // Second frame while boot is running -> must not re-trigger or clear in-flight.
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(50), false, false, false, Board::ToneXOne, true, 1, "Live"));
        assert!(s.auto_boot_in_flight);

        // Boot finishes with error -> clears pending auto-push and in-flight, keeps latch.
        s.fail("SDP transfer failed");
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(100), false, false, false, Board::ToneXOne, true, 1, "Live"));
        assert!(s.auto_boot_attempted);
        assert!(!s.auto_boot_in_flight);
        assert!(s.pending_auto_push.is_none());

        // Still in SDP mode after error -> must not retry-loop.
        assert!(!s.update_auto_boot_state(t0 + Duration::from_secs(5), false, false, false, Board::ToneXOne, true, 1, "Live"));
    }

    #[test]
    fn auto_boot_waits_for_first_usb_poll_and_note_board_persists_default() {
        let mut s = test_state(RamBootPrefs {
            auto_boot_on_connect: true,
            auto_push_setlist: Some(AutoPushTarget::Named("Live".to_string())),
        });
        s.initial_usb_poll_done = false;
        s.last_board_persisted = false;
        let t0 = Instant::now();

        // Even if sdp_present flips true before first async poll finishes, do NOT fire.
        s.sdp_present = true;
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 0, "Main"));

        // note_board with default ToneXOne while !last_board_persisted must mark it persisted.
        s.note_board(Some(Board::ToneXOne));
        assert!(s.last_board_persisted);

        // Completing the first probe seeds prev_candidate_present = true from the atomic snapshot,
        // so still no false rising-edge trigger.
        *s.sdp_bg_snapshot.lock().unwrap() = Some((true, 0));
        s.poll_sdp(false);
        assert!(s.initial_usb_poll_done);
        assert!(s.sdp_present);
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(50), false, false, false, Board::ToneXOne, true, 0, "Main"));

        // Unplug for 2s+ and replug -> now fires once.
        s.sdp_present = false;
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(100), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(2200), false, false, false, Board::ToneXOne, true, 0, "Main"));
        s.sdp_present = true;
        assert!(s.update_auto_boot_state(t0 + Duration::from_millis(2300), false, false, false, Board::ToneXOne, true, 0, "Main"));
    }

    #[test]
    fn select_loader_board_updates_and_marks_persisted() {
        let mut s = test_state(RamBootPrefs::default());
        s.loader_board = Board::ToneXOne;
        s.last_board_persisted = false;

        s.select_loader_board(Board::ToneXPedal);
        assert_eq!(s.loader_board, Board::ToneXPedal);
        assert!(s.last_board_persisted);

        // Switching back from a previously persisted board still updates cleanly.
        s.select_loader_board(Board::ToneXOne);
        assert_eq!(s.loader_board, Board::ToneXOne);
        assert!(s.last_board_persisted);
    }

    #[test]
    fn auto_boot_enabling_while_plugged_in_does_not_fire_until_replug() {
        let mut s = test_state(RamBootPrefs::default());
        s.prev_auto_boot_enabled = false;
        let t0 = Instant::now();
        s.sdp_present = true;

        // Pedal already present while auto-boot is off -> no trigger.
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 0, "Main"));

        // User enables auto-boot while pedal is already present -> MUST NOT fire immediately.
        s.prefs.auto_boot_on_connect = true;
        s.prefs.auto_push_setlist = Some(AutoPushTarget::Named("Live".to_string()));
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(50), false, false, false, Board::ToneXOne, true, 0, "Main"));

        // Unplug for 2s+ -> resets edge/cooldown.
        s.sdp_present = false;
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(100), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(2200), false, false, false, Board::ToneXOne, true, 0, "Main"));

        // Replug in SDP mode -> NOW fires once!
        s.sdp_present = true;
        assert!(s.update_auto_boot_state(t0 + Duration::from_millis(2300), false, false, false, Board::ToneXOne, true, 0, "Main"));
    }

    #[test]
    fn auto_boot_resets_only_after_2s_unplug_cooldown_and_clears_pending() {
        let prefs = RamBootPrefs {
            auto_boot_on_connect: true,
            auto_push_setlist: Some(AutoPushTarget::Named("Live".to_string())),
        };
        let mut s = test_state(prefs);
        let t0 = Instant::now();
        s.sdp_present = true;
        assert!(s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(s.pending_auto_push.is_some());

        // Pedal disappears before connecting -> still latched & pending until 2s cooldown.
        s.sdp_present = false;
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(100), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(s.auto_boot_attempted);
        assert!(s.pending_auto_push.is_some());

        // 1.5s absent -> still latched.
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(1600), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(s.auto_boot_attempted);

        // 2.0s+ absent -> latch resets AND pending_auto_push clears.
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(2100), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(!s.auto_boot_attempted);
        assert!(s.pending_auto_push.is_none());

        // Reconnect in SDP mode -> triggers again!
        s.sdp_present = true;
        assert!(s.update_auto_boot_state(t0 + Duration::from_millis(2200), false, false, false, Board::ToneXOne, true, 0, "Main"));

        // Toggling auto_boot_on_connect OFF clears pending_auto_push immediately.
        s.prefs.auto_boot_on_connect = false;
        assert!(!s.update_auto_boot_state(t0 + Duration::from_millis(2300), false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(s.pending_auto_push.is_none());
    }

    #[test]
    fn auto_boot_respects_ble_busy_connected_board_and_ram_guards() {
        let prefs = RamBootPrefs {
            auto_boot_on_connect: true,
            auto_push_setlist: Some(AutoPushTarget::Named("Live".to_string())),
        };
        let mut s = test_state(prefs);
        let t0 = Instant::now();
        s.sdp_present = true;

        // Connected -> blocked.
        assert!(!s.update_auto_boot_state(t0, true, false, false, Board::ToneXOne, true, 0, "Main"));
        // Reset edge for next check.
        s.prev_candidate_present = false;
        // BLE -> blocked.
        assert!(!s.update_auto_boot_state(t0, false, true, false, Board::ToneXOne, true, 0, "Main"));
        s.prev_candidate_present = false;
        // Busy op -> blocked.
        assert!(!s.update_auto_boot_state(t0, false, false, true, Board::ToneXOne, true, 0, "Main"));
        s.prev_candidate_present = false;
        // Unsupported board -> blocked.
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::Other(99), true, 0, "Main"));
        s.prev_candidate_present = false;
        // Non-primary window for anonymous SDP -> blocked.
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, false, 0, "Main"));
        s.prev_candidate_present = false;
        // Unpersisted default board for anonymous SDP -> blocked.
        s.last_board_persisted = false;
        assert!(!s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 0, "Main"));
        s.prev_candidate_present = false;
        s.last_board_persisted = true;

        // Now valid trigger.
        assert!(s.update_auto_boot_state(t0, false, false, false, Board::ToneXOne, true, 0, "Main"));
        assert!(s.pending_auto_push.is_some());

        // Flash mode / unknown / unconfirmed board / wrong board / BLE / busy -> blocked.
        assert_eq!(s.take_auto_push_target(true, Some(true), Some(true), Some(Board::ToneXOne), false, false), None);
        assert_eq!(s.take_auto_push_target(true, None, Some(true), Some(Board::ToneXOne), false, false), None);
        assert_eq!(s.take_auto_push_target(true, Some(false), Some(false), Some(Board::ToneXOne), false, false), None);
        assert_eq!(s.take_auto_push_target(true, Some(false), Some(true), Some(Board::ToneXPedal), false, false), None);
        assert_eq!(s.take_auto_push_target(true, Some(false), Some(true), Some(Board::ToneXOne), true, false), None);
        assert_eq!(s.take_auto_push_target(true, Some(false), Some(true), Some(Board::ToneXOne), false, true), None);
        assert!(s.pending_auto_push.is_some());

        // Strictly RAM + confirmed matching board + USB + idle -> consumes once.
        assert_eq!(
            s.take_auto_push_target(true, Some(false), Some(true), Some(Board::ToneXOne), false, false)
                .and_then(|p| p.target_name),
            Some("Live".to_string())
        );
        assert_eq!(s.take_auto_push_target(true, Some(false), Some(true), Some(Board::ToneXOne), false, false), None);
    }

    #[test]
    fn resolve_auto_push_setlist_handles_all_modes_and_ambiguity() {
        let names = ["Main", "__active__", "Studio"];
        assert_eq!(resolve_auto_push_setlist(&AutoPushTarget::Active, 0, &names), Ok(0));
        assert_eq!(
            resolve_auto_push_setlist(&AutoPushTarget::Named("__active__".to_string()), 0, &names),
            Ok(1),
            "literal setlist named __active__ must not collide with Active target"
        );
        assert_eq!(
            resolve_auto_push_setlist(&AutoPushTarget::Active, 5, &names),
            Err(AutoPushResolveError::NotFound("Active Setlist".to_string()))
        );
        assert_eq!(resolve_auto_push_setlist(&AutoPushTarget::Named("Studio".to_string()), 0, &names), Ok(2));
        assert_eq!(
            resolve_auto_push_setlist(&AutoPushTarget::Named("Missing".to_string()), 0, &names),
            Err(AutoPushResolveError::NotFound("Missing".to_string()))
        );
        let dup_names = ["Main", "Live", "Live"];
        assert_eq!(
            resolve_auto_push_setlist(&AutoPushTarget::Named("Live".to_string()), 0, &dup_names),
            Err(AutoPushResolveError::Ambiguous("Live".to_string()))
        );
    }
}
