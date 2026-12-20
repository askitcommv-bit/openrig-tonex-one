//! Unified hardware-agnostic [`RigApp`] shell (`RigModule`) built on `openrig-device`.
//!
//! - Probes all compiled-in drivers on a background thread (`AGENTS.md` rule 5: never blocks UI).
//! - Auto-opens the sole free physical device, shows the Device Picker when 2+ free devices are
//!   connected, or falls back automatically to the compiled-in Standalone driver when no hardware
//!   is attached.
//! - Uses cross-process per-device locks ([`claim`]) so multiple OpenRig windows can run side by
//!   side (one device per window) without colliding on USB/MIDI ports.
//! - Strictly hides every UI feature whose capability is `false` or `None` on the live session,
//!   and caches `VisibleControls` + `MaintenanceJob`s across frames for minimal per-frame overhead.

pub mod capabilities_ui;
/// The per-device window locks, also used by apps outside the RigApp shell.
pub use crate::device_claim as claim;
pub mod controls;
pub mod flow;
pub mod inspector;
pub mod library;
pub mod picker;
pub mod prefs;
pub mod sidebar;
pub mod stage;
pub use crate::status_widgets;
pub mod toolbar;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, RichText};
use openrig_device::{
    AudioCmd, Candidate, DeviceCommand, DeviceEntry, DeviceEvent, DriverRegistry, HotplugEvent,
    JobOutcome, JobProgress, LooperCaps, MaintenanceJob, MeterFrame, ModelRef, PortSnapshot,
    PresetSlots, RigSnapshot, Session, StartupDecision, SwitchTarget, Translation, TunerReading,
    WakeFn,
};

use openrig_midi::bluetooth::{
    Bluetooth, BluetoothConfig, BluetoothEvent, LinkState as BtLinkState,
};

use crate::controller_display::{display_window, DisplayFeed, DisplaySettings, DisplayVars};
use crate::meta::AppMeta;
use crate::rig::{self, FlowSplit, NodeId};
use crate::shell::{CoreShell, RigModule};
use crate::theme;

use capabilities_ui::VisibleControls;
use claim::DeviceClaimGuard;
use controls::{UnifiedControls, UnifiedTarget};
use flow::{build_flow_view, map_rig_event, UnifiedFlowHost};
use inspector::{
    show_looper_strip, show_maintenance_modal, show_selected_inspector, show_shared_library_modal,
    show_tuner_strip, InspectorAction, MaintenanceAction, MaintenanceModalState,
    SharedLibraryAction,
};
use library::SharedLibrary;
use picker::{
    show_device_picker, show_device_switcher, show_hotplug_banner, HotplugBannerAction,
    PickerAction, SwitcherAction,
};
use prefs::{import_legacy_drivers, LegacyDriverSource, UnifiedPrefs};
use sidebar::{SidebarFileAction, SidebarState};
use toolbar::ToolbarState;

/// Closure returning a fresh OS port snapshot (runs strictly on the background device thread).
pub type PortScanner = Arc<dyn Fn() -> PortSnapshot + Send + Sync>;

/// Optional in-app TONE3000 cloud browser modal injected by the top-level binary crate
/// (keeps `openrig-core` free of circular dependencies with `pod-tone3000` on Android).
pub trait Tone3000Modal: Send {
    fn open(&mut self, is_ir: bool, target_block: Option<u32>);
    fn close(&mut self);
    fn is_open(&self) -> bool;
    /// Draw the modal and return `(is_ir, target_block, local_file_path)` when the user loads a
    /// downloaded capture or IR into the active rig.
    fn show(&mut self, ctx: &egui::Context) -> Option<(bool, Option<u32>, PathBuf)>;
}

pub type Tone3000Factory = Box<dyn FnOnce(PathBuf, egui::Context) -> Box<dyn Tone3000Modal> + Send>;

/// Static configuration for booting [`RigApp`].
pub struct RigAppConfig {
    pub meta: AppMeta,
    pub registry: Arc<DriverRegistry>,
    pub scanner: PortScanner,
    pub last_claim_key: Option<String>,
    /// Optional explicit device claim key to open directly (e.g. from `--device <key>`).
    pub target_claim_key: Option<String>,
    pub force_standalone: bool,
    /// Acquire OS per-device locks for physical devices (disable in isolated unit tests).
    pub enable_device_locks: bool,
    /// Optional legacy branded app folders to import non-destructively on first launch.
    pub legacy_sources: Vec<LegacyDriverSource>,
    /// Optional factory creating the in-app TONE3000 cloud browser modal.
    pub tone3000_factory: Option<Tone3000Factory>,
    /// Mark `CoreShell::demo_mode = true` (disables window/prefs persistence, enables screenshot mode).
    pub demo_mode: bool,
}

enum WorkerReq {
    Startup {
        last_claim_key: Option<String>,
        target_claim_key: Option<String>,
        force_standalone: bool,
        use_locks: bool,
    },
    Connect {
        candidate: Candidate,
        use_locks: bool,
    },
    Scan {
        current_claim_key: Option<String>,
        previous_candidates: Vec<Candidate>,
        use_locks: bool,
    },
    Shutdown,
}

enum WorkerResp {
    StartupResolved {
        decision: StartupDecision,
        candidates: Vec<Candidate>,
        targets: Vec<SwitchTarget>,
    },
    Connected {
        candidate: Candidate,
        session: Box<dyn Session>,
        claim_guard: Option<DeviceClaimGuard>,
    },
    ConnectFailed {
        candidate: Candidate,
        error: String,
    },
    Scanned {
        candidates: Vec<Candidate>,
        targets: Vec<SwitchTarget>,
        hotplug: Vec<HotplugEvent>,
    },
}

enum ActiveMode {
    Probing,
    Picker {
        devices: Vec<DeviceEntry>,
        fallback: Candidate,
        selected_key: Option<String>,
    },
    Session {
        candidate: Candidate,
        session: Box<dyn Session>,
        _claim_guard: Option<DeviceClaimGuard>,
        /// Cached per-session visibility & maintenance list (refreshed on `CapabilitiesChanged`).
        vis: VisibleControls,
        maint_jobs: Vec<MaintenanceJob>,
        looper_caps: Option<LooperCaps>,
        preset_slots_cap: PresetSlots,
    },
}

fn collect_external_claims(
    candidates: &[Candidate],
    own_claim: Option<&str>,
    use_locks: bool,
) -> HashSet<String> {
    if !use_locks {
        return HashSet::new();
    }
    let mut claimed = HashSet::new();
    for c in candidates {
        if c.is_virtual {
            continue;
        }
        let key = c.claim_key();
        if claim::is_claimed_elsewhere(&key, own_claim) {
            claimed.insert(key);
        }
    }
    claimed
}

/// Unified OpenRig application shell implementing [`RigModule`].
pub struct RigApp {
    registry: Arc<DriverRegistry>,
    wake: WakeFn,
    worker_tx: Sender<WorkerReq>,
    worker_rx: Receiver<WorkerResp>,
    bluetooth: Option<Bluetooth>,
    bluetooth_open: bool,
    display_settings: DisplaySettings,
    display_feed: DisplayFeed,
    display_out: Option<openrig_midi::MidiOut>,
    seen_display_ports: Vec<String>,
    displays_open: bool,
    controls: UnifiedControls,
    shot_open_menu: bool,
    shot_select_cat: Option<String>,
    stage_mode: bool,
    was_fullscreen: bool,
    spectrum_frame: Option<crate::views::eq_spectrum::SpectrumFrame>,
    spectrum_seq: u64,
    spectrum_block: Option<u32>,
    #[cfg(feature = "fx")]
    favorites: Vec<openrig_fx::bundle::Favorite>,
    mode: ActiveMode,
    data_dir: PathBuf,
    use_locks: bool,
    demo_mode: bool,
    prefs: UnifiedPrefs,
    shared_lib: SharedLibrary,
    switch_targets: Vec<SwitchTarget>,
    last_candidates: Vec<Candidate>,
    hotplug_banner: Option<Candidate>,
    selected_node: Option<NodeId>,
    inspector_filter: rig::InspectorFilter,
    sidebar: SidebarState,
    toolbar: ToolbarState,
    presets_drawer_open: bool,
    more_sheet_open: bool,
    copied_block: Option<(String, serde_json::Value)>,
    tone3000_factory: Option<Tone3000Factory>,
    tone3000: Option<Box<dyn Tone3000Modal>>,
    meters: MeterFrame,
    tuner_reading: TunerReading,
    last_scan: Instant,
    library_open: bool,
    pending_translation: Option<(String, Translation)>,
    maintenance_open: bool,
    maintenance_modal: MaintenanceModalState,
    job_progress: Option<JobProgress>,
    status_line: Option<(String, Instant)>,
}

impl RigApp {
    /// Construct a new [`RigApp`] and immediately kick off non-blocking startup device probing on
    /// a background worker thread.
    pub fn start(cfg: RigAppConfig, wake: WakeFn) -> Self {
        let data_dir = cfg.meta.data_dir();
        let prefs = if cfg.demo_mode {
            UnifiedPrefs::default()
        } else {
            UnifiedPrefs::load(&data_dir)
        };
        let last_claim_key = cfg.last_claim_key.or_else(|| prefs.last_claim_key.clone());

        let imported = if !cfg.demo_mode && !cfg.legacy_sources.is_empty() {
            import_legacy_drivers(&data_dir, &cfg.legacy_sources)
        } else {
            Vec::new()
        };
        let initial_status = if imported.is_empty() {
            None
        } else {
            Some((
                format!("Imported existing settings for: {}", imported.join(", ")),
                Instant::now(),
            ))
        };

        let shared_lib = SharedLibrary::open(&data_dir);

        let (req_tx, req_rx) = mpsc::channel::<WorkerReq>();
        let (resp_tx, resp_rx) = mpsc::channel::<WorkerResp>();

        let reg = Arc::clone(&cfg.registry);
        let scanner = Arc::clone(&cfg.scanner);
        let wake_worker = Arc::clone(&wake);

        let _ = std::thread::Builder::new()
            .name("openrig-device-worker".into())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    match req {
                        WorkerReq::Startup {
                            last_claim_key,
                            target_claim_key,
                            force_standalone,
                            use_locks,
                        } => {
                            let ports = (scanner)();
                            let candidates = reg.probe_all(&ports);
                            let claimed = collect_external_claims(&candidates, None, use_locks);

                            // If launched with `--device <claim_key>` (e.g. from hot-plug "Open in new window"),
                            // open that exact device directly if it is present and free.
                            let explicit = target_claim_key.as_deref().and_then(|key| {
                                candidates
                                    .iter()
                                    .find(|c| c.claim_key() == key && !claimed.contains(key))
                                    .cloned()
                            });
                            let decision = if let Some(c) = explicit {
                                Ok(StartupDecision::AutoOpen(c))
                            } else {
                                reg.resolve_startup(
                                    &ports,
                                    &claimed,
                                    last_claim_key.as_deref(),
                                    force_standalone,
                                )
                            };
                            if let Ok(decision) = decision {
                                let targets = reg.switch_targets(&ports, &claimed, None);
                                let _ = resp_tx.send(WorkerResp::StartupResolved {
                                    decision,
                                    candidates,
                                    targets,
                                });
                                (wake_worker)();
                            }
                        }
                        WorkerReq::Connect {
                            candidate,
                            use_locks,
                        } => {
                            let claim_guard = if use_locks && !candidate.is_virtual {
                                match claim::try_claim(&candidate.claim_key()) {
                                    Some(g) => Some(g),
                                    None => {
                                        claim::focus_device_window(&candidate.label);
                                        let _ = resp_tx.send(WorkerResp::ConnectFailed {
                                            candidate,
                                            error:
                                                "Device is already open in another OpenRig window"
                                                    .into(),
                                        });
                                        (wake_worker)();
                                        continue;
                                    }
                                }
                            } else {
                                None
                            };

                            let res = match reg.get(&candidate.driver_id) {
                                Some(drv) => drv.connect(&candidate, Arc::clone(&wake_worker)),
                                None => {
                                    Err(anyhow::anyhow!("unknown driver '{}'", candidate.driver_id))
                                }
                            };
                            match res {
                                Ok(session) => {
                                    let _ = resp_tx.send(WorkerResp::Connected {
                                        candidate,
                                        session,
                                        claim_guard,
                                    });
                                }
                                Err(e) => {
                                    drop(claim_guard);
                                    let _ = resp_tx.send(WorkerResp::ConnectFailed {
                                        candidate,
                                        error: e.to_string(),
                                    });
                                }
                            }
                            (wake_worker)();
                        }
                        WorkerReq::Scan {
                            current_claim_key,
                            previous_candidates,
                            use_locks,
                        } => {
                            let ports = (scanner)();
                            let candidates = reg.probe_all(&ports);
                            let claimed = collect_external_claims(
                                &candidates,
                                current_claim_key.as_deref(),
                                use_locks,
                            );
                            let targets =
                                reg.switch_targets(&ports, &claimed, current_claim_key.as_deref());
                            let hotplug =
                                DriverRegistry::diff_hotplug(&previous_candidates, &candidates);
                            let _ = resp_tx.send(WorkerResp::Scanned {
                                candidates,
                                targets,
                                hotplug,
                            });
                            (wake_worker)();
                        }
                        WorkerReq::Shutdown => break,
                    }
                }
            });

        let _ = req_tx.send(WorkerReq::Startup {
            last_claim_key,
            target_claim_key: cfg.target_claim_key,
            force_standalone: cfg.force_standalone,
            use_locks: cfg.enable_device_locks,
        });

        let bt_store = data_dir.join("bluetooth-controllers.json");
        let bluetooth =
            if !cfg.demo_mode && bt_store.metadata().map(|m| m.len() > 2).unwrap_or(false) {
                Some(Bluetooth::start(
                    BluetoothConfig {
                        store: Some(bt_store),
                        ..Default::default()
                    },
                    Arc::clone(&wake),
                ))
            } else {
                None
            };

        let exclude_ports: Vec<String> = cfg
            .registry
            .drivers()
            .iter()
            .map(|d| d.info())
            .filter(|info| !info.is_fallback)
            .map(|info| info.display_name.to_string())
            .collect();
        let controls =
            UnifiedControls::start(&data_dir, cfg.demo_mode, &exclude_ports, Arc::clone(&wake));

        let shot_modal = if cfg.demo_mode {
            std::env::var("OPENRIG_SHOT_MODAL").ok()
        } else {
            None
        };
        let initial_bt_open = shot_modal.as_deref() == Some("bluetooth");
        let initial_maint_open = shot_modal.as_deref() == Some("firmware");
        let initial_displays_open = shot_modal.as_deref() == Some("displays");
        let shot_open_menu = shot_modal.as_deref() == Some("menu");
        let stage_mode = shot_modal.as_deref() == Some("stage");
        let shot_select_cat = match shot_modal.as_deref() {
            Some("eq") => Some("EQ".to_string()),
            Some("cab") => Some("CAB".to_string()),
            Some("delay") => Some("DELAY".to_string()),
            Some("nam") => Some("__NAM__".to_string()),
            Some("input") => Some("__INPUT__".to_string()),
            Some("output") => Some("__OUTPUT__".to_string()),
            Some("tuner") => Some("__TUNER__".to_string()),
            Some("knobs") => Some("__KNOBS__".to_string()),
            Some("footswitch") => Some("__FOOTSWITCH__".to_string()),
            Some("tone3000") => Some("__TONE3000__".to_string()),
            _ => None,
        };
        let display_settings: DisplaySettings = if cfg.demo_mode {
            DisplaySettings::default()
        } else {
            crate::store::read_json_or_set_aside(&data_dir.join("controller_displays.json"))
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        #[cfg(feature = "fx")]
        let favorites = if cfg.demo_mode {
            Vec::new()
        } else {
            std::fs::read_to_string(data_dir.join("fx_favorites.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        };

        let app_ver = cfg.meta.version.clone();
        if !cfg.demo_mode {
            let has_user_data = data_dir.join("prefs.json").exists()
                || data_dir.join("tonex_setlists.json").exists()
                || data_dir.join("standalone_library.json").exists();
            let _ = crate::auto_backup::on_version_change(
                crate::auto_backup::Snapshot {
                    data_dir: &data_dir,
                    app_version: &app_ver,
                    files: &[
                        "prefs.json",
                        "tonex_setlists.json",
                        "standalone_library.json",
                        "audio_monitor.json",
                        "fx_favorites.json",
                        "controller_displays.json",
                        "bluetooth-controllers.json",
                    ],
                    dirs: &["midi", "di_loops"],
                    state: &[],
                    write_bundle: None,
                },
                has_user_data,
            );
        }
        let mut app = Self {
            registry: cfg.registry,
            wake,
            worker_tx: req_tx,
            worker_rx: resp_rx,
            bluetooth,
            bluetooth_open: initial_bt_open,
            display_settings,
            display_feed: DisplayFeed::default(),
            display_out: None,
            seen_display_ports: Vec::new(),
            displays_open: initial_displays_open,
            controls,
            shot_open_menu,
            shot_select_cat,
            stage_mode,
            was_fullscreen: false,
            spectrum_frame: None,
            spectrum_seq: 0,
            spectrum_block: None,
            #[cfg(feature = "fx")]
            favorites,
            mode: ActiveMode::Probing,
            data_dir,
            use_locks: cfg.enable_device_locks,
            demo_mode: cfg.demo_mode,
            prefs,
            shared_lib,
            switch_targets: Vec::new(),
            last_candidates: Vec::new(),
            hotplug_banner: None,
            selected_node: None,
            inspector_filter: rig::InspectorFilter::SelectedOnly,
            sidebar: SidebarState::default(),
            toolbar: ToolbarState::default(),
            presets_drawer_open: false,
            more_sheet_open: false,
            copied_block: None,
            tone3000_factory: cfg.tone3000_factory,
            tone3000: None,
            meters: MeterFrame::default(),
            tuner_reading: TunerReading::default(),
            last_scan: Instant::now(),
            library_open: false,
            pending_translation: None,
            maintenance_open: initial_maint_open,
            maintenance_modal: MaintenanceModalState::default(),
            job_progress: None,
            status_line: initial_status,
        };
        if initial_bt_open {
            app.ensure_bluetooth();
        }
        app
    }

    /// Lazily start the background Bluetooth LE MIDI worker on first user request (or auto-start
    /// when remembered controllers already exist). Non-blocking on the UI thread.
    fn ensure_bluetooth(&mut self) {
        if self.bluetooth.is_some() {
            return;
        }
        let store = (!self.demo_mode).then(|| self.data_dir.join("bluetooth-controllers.json"));
        self.bluetooth = Some(Bluetooth::start(
            BluetoothConfig {
                store,
                ..Default::default()
            },
            Arc::clone(&self.wake),
        ));
    }

    /// Active driver id, if a session is open (`"standalone"`, `"tonex-one"`, `"pod-hd-pro"`, etc.).
    pub fn active_driver_id(&self) -> Option<&str> {
        match &self.mode {
            ActiveMode::Session { candidate, .. } => Some(&candidate.driver_id),
            _ => None,
        }
    }

    /// True if currently showing the multi-device picker screen.
    pub fn is_showing_picker(&self) -> bool {
        matches!(self.mode, ActiveMode::Picker { .. })
    }

    /// Currently active hot-plug banner candidate (when running Standalone and a pedal plugs in).
    pub fn hotplug_candidate(&self) -> Option<&Candidate> {
        self.hotplug_banner.as_ref()
    }

    /// Cached visible controls for the open session (`None` while probing or in picker).
    pub fn visible_controls(&self) -> Option<VisibleControls> {
        match &self.mode {
            ActiveMode::Session { vis, .. } => Some(vis.clone()),
            _ => None,
        }
    }

    /// Trigger an asynchronous background scan for connected devices.
    pub fn trigger_scan(&mut self) {
        self.last_scan = Instant::now();
        let current_key = match &self.mode {
            ActiveMode::Session { candidate, .. } => Some(candidate.claim_key()),
            _ => None,
        };
        let _ = self.worker_tx.send(WorkerReq::Scan {
            current_claim_key: current_key,
            previous_candidates: self.last_candidates.clone(),
            use_locks: self.use_locks,
        });
    }

    /// Close the current session (detached off the UI thread) and connect to `candidate`.
    pub fn switch_to(&mut self, candidate: Candidate) {
        self.hotplug_banner = None;
        self.selected_node = None;
        self.sidebar.selected_bank = 0;
        self.sidebar.renaming_slot = None;
        self.sidebar.notes_modal = None;
        self.toolbar.looper_open = false;
        self.toolbar.footswitch_open = false;
        self.pending_translation = None;
        self.maintenance_open = false;
        self.maintenance_modal = MaintenanceModalState::default();
        self.job_progress = None;
        self.meters = MeterFrame::default();
        self.tuner_reading = TunerReading::default();
        self.spectrum_frame = None;
        self.spectrum_block = None;
        self.stage_mode = false;

        let prev = std::mem::replace(&mut self.mode, ActiveMode::Probing);
        if let ActiveMode::Session {
            session,
            _claim_guard,
            ..
        } = prev
        {
            // Release device claim immediately, close session off the UI thread (AGENTS rule 5).
            drop(_claim_guard);
            let _ = std::thread::Builder::new()
                .name("openrig-session-close".into())
                .spawn(move || session.close());
        }
        let _ = self.worker_tx.send(WorkerReq::Connect {
            candidate,
            use_locks: self.use_locks,
        });
    }

    /// Drain background worker responses and live session events (never blocks).
    pub fn poll_background(&mut self, shell: &mut CoreShell) {
        while let Ok(msg) = self.worker_rx.try_recv() {
            match msg {
                WorkerResp::StartupResolved {
                    decision,
                    candidates,
                    targets,
                } => {
                    self.last_candidates = candidates;
                    self.switch_targets = targets;
                    match decision {
                        StartupDecision::AutoOpen(c) => {
                            let _ = self.worker_tx.send(WorkerReq::Connect {
                                candidate: c,
                                use_locks: self.use_locks,
                            });
                        }
                        StartupDecision::ShowPicker {
                            devices,
                            fallback,
                            preselected,
                        } => {
                            shell.meta.target_subtitle.clear();
                            self.mode = ActiveMode::Picker {
                                devices,
                                fallback,
                                selected_key: preselected,
                            };
                        }
                    }
                }
                WorkerResp::Connected {
                    candidate,
                    mut session,
                    claim_guard,
                } => {
                    shell.meta.target_subtitle = candidate.label.clone();
                    if !self.demo_mode && !candidate.is_virtual {
                        self.prefs.last_claim_key = Some(candidate.claim_key());
                        self.prefs.save(&self.data_dir);
                    }
                    let blocks = &session.state().chain.blocks;
                    let first_block = blocks
                        .iter()
                        .find(|b| b.on && b.toggleable)
                        .or_else(|| blocks.iter().find(|b| b.toggleable))
                        .or_else(|| blocks.first())
                        .map(|b| NodeId::Block(b.id as usize));
                    self.selected_node = first_block.or(Some(NodeId::Input));

                    let maint_jobs = session.maintenance().map(|m| m.jobs()).unwrap_or_default();
                    let caps = session.capabilities();
                    let vis = VisibleControls::from_caps(caps, !maint_jobs.is_empty());
                    let looper_caps = caps.live.looper;
                    let preset_slots_cap = caps.presets.slots;
                    if let PresetSlots::Fixed {
                        count,
                        banks: Some(b),
                    } = preset_slots_cap
                    {
                        let per_bank = (count / b.max(1)).max(1);
                        self.sidebar.selected_bank =
                            session.state().presets.active_index / per_bank;
                    }

                    let cur_key = candidate.claim_key();
                    for t in &mut self.switch_targets {
                        t.is_current = t.candidate.claim_key() == cur_key;
                    }
                    self.mode = ActiveMode::Session {
                        candidate,
                        session,
                        _claim_guard: claim_guard,
                        vis,
                        maint_jobs,
                        looper_caps,
                        preset_slots_cap,
                    };
                    self.trigger_scan();
                }
                WorkerResp::ConnectFailed { candidate, error } => {
                    shell.error = Some(format!("Could not open {}: {error}", candidate.label));
                    // Fall back to Standalone if a physical device failed to connect.
                    if !candidate.is_virtual {
                        if let Some(fb) = self.registry.fallback_driver() {
                            if let Some(c) = fb.probe(&PortSnapshot::default()).into_iter().next() {
                                let _ = self.worker_tx.send(WorkerReq::Connect {
                                    candidate: c,
                                    use_locks: self.use_locks,
                                });
                            }
                        }
                    }
                }
                WorkerResp::Scanned {
                    candidates,
                    targets,
                    hotplug,
                } => {
                    self.last_candidates = candidates;
                    self.switch_targets = targets;
                    let on_standalone = matches!(
                        &self.mode,
                        ActiveMode::Session { candidate, .. } if candidate.is_virtual
                    );
                    for ev in hotplug {
                        match ev {
                            HotplugEvent::DeviceConnected(c) if on_standalone => {
                                self.hotplug_banner = Some(c);
                            }
                            HotplugEvent::DeviceRemoved { claim_key } => {
                                if self
                                    .hotplug_banner
                                    .as_ref()
                                    .is_some_and(|b| b.claim_key() == claim_key)
                                {
                                    self.hotplug_banner = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // Drain live session events.
        if let ActiveMode::Session {
            session,
            vis,
            maint_jobs,
            looper_caps,
            preset_slots_cap,
            ..
        } = &mut self.mode
        {
            for _ in 0..64 {
                let Some(ev) = session.poll() else { break };
                match ev {
                    DeviceEvent::Meters(m) => self.meters = m,
                    DeviceEvent::Tuner(t) => self.tuner_reading = t,
                    DeviceEvent::CapabilitiesChanged => {
                        *maint_jobs = session.maintenance().map(|m| m.jobs()).unwrap_or_default();
                        let caps = session.capabilities();
                        *vis = VisibleControls::from_caps(caps, !maint_jobs.is_empty());
                        *looper_caps = caps.live.looper;
                        *preset_slots_cap = caps.presets.slots;
                    }
                    DeviceEvent::Notice(n) => {
                        self.status_line = Some((n, Instant::now()));
                    }
                    DeviceEvent::Error(e) => shell.error = Some(e),
                    DeviceEvent::JobProgress(p) => self.job_progress = Some(p),
                    DeviceEvent::JobFinished { outcome, .. } => {
                        self.job_progress = None;
                        match outcome {
                            JobOutcome::Succeeded { message, .. } => {
                                self.status_line = Some((message, Instant::now()));
                            }
                            JobOutcome::Failed { message } => shell.error = Some(message),
                            JobOutcome::Cancelled => {
                                self.status_line = Some(("Job cancelled".into(), Instant::now()));
                            }
                        }
                    }
                    DeviceEvent::Spectrum(sf) => {
                        let mut frame = crate::views::eq_spectrum::SpectrumFrame::default();
                        let n = crate::views::eq_spectrum::BANDS.min(sf.in_db.len());
                        frame.input[..n].copy_from_slice(&sf.in_db[..n]);
                        frame.output[..n].copy_from_slice(&sf.out_db[..n]);
                        self.spectrum_frame = Some(frame);
                        self.spectrum_seq = self.spectrum_seq.wrapping_add(1);
                    }
                    DeviceEvent::ConnectionChanged(_) | DeviceEvent::StateChanged(_) => {}
                }
            }
        }

        let mut bt_rescan = false;
        if let Some(bt) = &mut self.bluetooth {
            while let Some(ev) = bt.poll() {
                match ev {
                    BluetoothEvent::Connected { name, .. } => {
                        let label = if name.trim().is_empty() {
                            "Device"
                        } else {
                            name.as_str()
                        };
                        self.status_line =
                            Some((format!("Bluetooth: {label} connected"), Instant::now()));
                        bt_rescan = true;
                    }
                    BluetoothEvent::Lost { name, .. } => {
                        let label = if name.trim().is_empty() {
                            "Device"
                        } else {
                            name.as_str()
                        };
                        self.status_line = Some((
                            format!("Bluetooth: {label} lost (reconnecting)"),
                            Instant::now(),
                        ));
                        bt_rescan = true;
                    }
                    BluetoothEvent::Failed { name, error, .. } => {
                        let label = if name.trim().is_empty() {
                            "Device"
                        } else {
                            name.as_str()
                        };
                        self.status_line = Some((
                            format!("Bluetooth: {label} failed ({error})"),
                            Instant::now(),
                        ));
                    }
                    BluetoothEvent::Error(e) => shell.error = Some(e),
                    BluetoothEvent::Changed => {}
                }
            }
        }
        if bt_rescan {
            self.controls.rescan_midi();
            self.trigger_scan();
        }
    }

    pub fn set_stage_mode(&mut self, ctx: &egui::Context, on: bool) {
        if on == self.stage_mode {
            return;
        }
        self.stage_mode = on;
        let fullscreen = if on {
            self.was_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            true
        } else {
            self.was_fullscreen
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
        crate::platform::window::set_immersive(on);
    }

    /// Close the topmost in-app view/modal on Android Back. Returns `true` if handled.
    pub fn handle_back(&mut self, ctx: &egui::Context) -> bool {
        if self.stage_mode {
            self.set_stage_mode(ctx, false);
            return true;
        }
        if self.maintenance_modal.confirm_wizard.is_some() {
            self.maintenance_modal.confirm_wizard = None;
            self.maintenance_modal.risk_accepted = false;
            return true;
        }
        if let Some(t3k) = &mut self.tone3000 {
            if t3k.is_open() {
                t3k.close();
                return true;
            }
        }
        if self.displays_open {
            self.displays_open = false;
            return true;
        }
        if self.more_sheet_open {
            self.more_sheet_open = false;
            return true;
        }
        if self.bluetooth_open {
            self.bluetooth_open = false;
            return true;
        }
        if self.maintenance_open {
            self.maintenance_open = false;
            return true;
        }
        if self.library_open {
            self.library_open = false;
            return true;
        }
        if self.presets_drawer_open {
            self.presets_drawer_open = false;
            return true;
        }
        false
    }

    /// Run one complete frame (can be invoked both from `RigModule::update` and headless tests).
    pub fn step_frame(&mut self, ctx: &egui::Context, shell: &mut CoreShell) {
        self.poll_background(shell);

        // Periodic background hot-plug poll every 3 seconds without busy-looping when idle,
        // plus a light 500 ms tick while a live session is active so hardware keepalives & meters stay fresh.
        let since_scan = self.last_scan.elapsed();
        if since_scan >= Duration::from_secs(3) {
            self.trigger_scan();
        } else if matches!(self.mode, ActiveMode::Session { .. }) && !self.demo_mode {
            ctx.request_repaint_after(
                Duration::from_millis(500).min(Duration::from_secs(3) - since_scan),
            );
        } else {
            ctx.request_repaint_after(Duration::from_secs(3) - since_scan);
        }

        let mut pending_cmds: Vec<DeviceCommand> = Vec::new();
        let mut pending_switch: Option<Candidate> = None;
        let mut pending_rescan = false;
        let mut pending_maint_action: Option<MaintenanceAction> = None;
        let mut pending_lib_action: Option<SharedLibraryAction> = None;
        let mut pending_mapping_picks: Vec<(UnifiedTarget, String, crate::mapping::MappingAction)> =
            Vec::new();
        let mut pending_inspector_actions: Vec<InspectorAction> = Vec::new();
        let mut pending_sidebar_files: Vec<SidebarFileAction> = Vec::new();
        #[cfg(feature = "files")]
        let mut pending_finish_saves: Vec<PathBuf> = Vec::new();
        let mut open_t3k: Option<(bool, Option<u32>)> = None;

        // Global desktop shortcuts: Ctrl+S (save preset), Ctrl+Z (undo), Ctrl+Shift+Z / Ctrl+Y (redo).
        if !ctx.wants_keyboard_input() {
            let (save_k, undo_k, redo_k) = ctx.input(|i| {
                let cmd = i.modifiers.command;
                let shift = i.modifiers.shift;
                (
                    cmd && !shift && i.key_pressed(egui::Key::S),
                    cmd && !shift && i.key_pressed(egui::Key::Z),
                    (cmd && shift && i.key_pressed(egui::Key::Z))
                        || (cmd && !shift && i.key_pressed(egui::Key::Y)),
                )
            });
            if let ActiveMode::Session { session, vis, .. } = &self.mode {
                if save_k && vis.preset_save {
                    pending_cmds.push(DeviceCommand::SavePreset(
                        session.state().presets.active_index,
                    ));
                }
                if undo_k && vis.undo_redo {
                    pending_cmds.push(DeviceCommand::Undo);
                }
                if redo_k && vis.undo_redo {
                    pending_cmds.push(DeviceCommand::Redo);
                }
            }
        }

        // Drain completed non-blocking file dialogs (NAM / IR / IR2 + bundle Import / Export).
        #[cfg(feature = "files")]
        for res in crate::files::take_results() {
            match res.outcome {
                crate::files::FileOutcome::Picked(paths) if !paths.is_empty() => {
                    let pb = paths[0].clone();
                    let path = pb.to_string_lossy().to_string();
                    if let Some(id_s) = res.tag.strip_prefix("load_nam:") {
                        if let Ok(block) = id_s.parse::<u32>() {
                            pending_cmds.push(DeviceCommand::LoadNam { block, path });
                        }
                    } else if let Some(id_s) = res.tag.strip_prefix("load_ir:") {
                        if let Ok(block) = id_s.parse::<u32>() {
                            pending_cmds.push(DeviceCommand::LoadIr { block, path });
                        }
                    } else if let Some(id_s) = res.tag.strip_prefix("load_ir2:") {
                        if let Ok(block) = id_s.parse::<u32>() {
                            pending_cmds.push(DeviceCommand::LoadIr2 { block, path });
                        }
                    } else if res.tag == "import_di_wav" {
                        pending_cmds.push(DeviceCommand::DiLooper(
                            openrig_device::DiLooperCmd::LoadPath(path),
                        ));
                    } else if res.tag == "import_fw_backup" {
                        pending_cmds.push(DeviceCommand::ImportMaintenanceBackup(path));
                    } else if res.tag == "export_fw_backup" {
                        pending_cmds.push(DeviceCommand::ExportMaintenanceBackup(path));
                        pending_finish_saves.push(pb);
                    } else if let Some(slot_s) = res.tag.strip_prefix("export_preset:") {
                        if let Ok(slot) = slot_s.parse::<u16>() {
                            pending_cmds.push(DeviceCommand::ExportPresetFile { slot, path });
                            pending_finish_saves.push(pb);
                        }
                    } else if let Some(slot_s) = res.tag.strip_prefix("import_preset:") {
                        let slot = slot_s.parse::<u16>().ok();
                        pending_cmds.push(DeviceCommand::ImportPresetFile { slot, path });
                    } else if let Some(idx_s) = res.tag.strip_prefix("export_setlist:") {
                        if let Ok(index) = idx_s.parse::<usize>() {
                            pending_cmds.push(DeviceCommand::ExportSetlistFile { index, path });
                            pending_finish_saves.push(pb);
                        }
                    } else if res.tag == "import_setlist" {
                        pending_cmds.push(DeviceCommand::ImportSetlistFile { path });
                    } else if res.tag == "export_backup" {
                        pending_cmds.push(DeviceCommand::ExportBackupFile { path });
                        pending_finish_saves.push(pb);
                    } else if res.tag == "import_backup" {
                        pending_cmds.push(DeviceCommand::ImportBackupFile { path });
                    }
                }
                crate::files::FileOutcome::Failed(err) => {
                    shell.error = Some(err);
                }
                _ => {}
            }
        }

        // Poll keyboard shortcuts & USB/Bluetooth MIDI controllers before drawing UI.
        {
            let state_ref = match &self.mode {
                ActiveMode::Session { session, .. } => Some(session.state()),
                _ => None,
            };
            let ctrl_ui = self
                .controls
                .poll_and_dispatch(ctx, state_ref, &mut pending_cmds);
            if ctrl_ui.toggle_looper {
                self.toolbar.looper_open = !self.toolbar.looper_open;
            }
            if let Some(notice) = ctrl_ui.notice {
                self.status_line = Some((notice, Instant::now()));
            }
        }

        // Read cached capabilities & lightweight header flags without per-frame heap copies.
        let (
            vis_opt,
            active_label,
            active_drv_id,
            connected,
            cpu_budget,
            audio_running,
            has_maint,
            undo_lbl,
            redo_lbl,
            device_battery_pct,
        ) = match &self.mode {
            ActiveMode::Session {
                candidate,
                session,
                vis,
                maint_jobs,
                ..
            } => {
                let st = session.state();
                let audio_on = st.io.audio_engine.as_ref().is_some_and(|a| a.running);
                (
                    Some(vis.clone()),
                    candidate.label.clone(),
                    candidate.driver_id.clone(),
                    st.connection.is_connected(),
                    st.cpu.clone(),
                    audio_on,
                    !maint_jobs.is_empty(),
                    st.undo_label.clone(),
                    st.redo_label.clone(),
                    st.battery_pct,
                )
            }
            ActiveMode::Picker { .. } => (
                None,
                "Choose Device".into(),
                String::new(),
                false,
                None,
                false,
                false,
                None,
                None,
                None,
            ),
            ActiveMode::Probing => (
                None,
                "Connecting...".into(),
                String::new(),
                false,
                None,
                false,
                false,
                None,
                None,
                None,
            ),
        };

        let screen_layout = crate::layout::get(ctx);
        let compact_phone = screen_layout.compact();
        let mut toggle_stage: Option<bool> = None;

        // --- Full-screen Stage View (owns the entire screen, zero editor chrome) ---
        let in_stage = self.stage_mode && vis_opt.as_ref().is_some_and(|v| v.stage_view);
        if in_stage {
            if self.spectrum_block.take().is_some() {
                pending_cmds.push(DeviceCommand::SubscribeSpectrum(None));
            }
            if let ActiveMode::Session { session, vis, .. } = &self.mode {
                let st = session.state();
                if !self.controls.is_learning()
                    && !ctx.wants_keyboard_input()
                    && stage::handle_stage_keys(ctx, st, vis, &mut pending_cmds)
                {
                    toggle_stage = Some(false);
                }
                if stage::show_stage_view(
                    ctx,
                    st,
                    vis,
                    &self.meters,
                    &self.tuner_reading,
                    &mut pending_cmds,
                ) {
                    toggle_stage = Some(false);
                }
            }
            if let ActiveMode::Session { session, .. } = &mut self.mode {
                for cmd in pending_cmds {
                    if let Err(e) = session.send(cmd) {
                        shell.error = Some(e.to_string());
                    }
                }
            }
            if let Some(on) = toggle_stage {
                self.set_stage_mode(ctx, on);
            }
            return;
        }

        // --- Top bar ---
        egui::TopBottomPanel::top("unified_top")
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if compact_phone {
                            if !self.stage_mode
                                && vis_opt.as_ref().is_some_and(|v| v.presets_sidebar)
                                && ui
                                    .button(if self.presets_drawer_open { "✕" } else { "☰" })
                                    .on_hover_text("Toggle Presets & Setlists")
                                    .clicked()
                            {
                                self.presets_drawer_open = !self.presets_drawer_open;
                            }
                            let dot_col = if connected { theme::OK } else { theme::MUTED };
                            let (dot_rect, _) =
                                ui.allocate_exact_size(egui::vec2(8.0, 16.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 4.0, dot_col);
                            if let Some(act) =
                                show_device_switcher(ui, &active_label, &self.switch_targets)
                            {
                                match act {
                                    SwitcherAction::SwitchTo(c) => pending_switch = Some(c),
                                    SwitcherAction::Rescan => pending_rescan = true,
                                }
                            }
                            if let Some(v) = &vis_opt {
                                if v.cpu_budget {
                                    if let Some(cpu) = &cpu_budget {
                                        let pct = cpu.total_percent;
                                        let col = if pct >= 88.0 {
                                            theme::ERR
                                        } else if pct >= 72.0 {
                                            theme::WARN
                                        } else {
                                            theme::CYAN
                                        };
                                        ui.label(
                                            RichText::new(format!("{pct:.0}%"))
                                                .monospace()
                                                .size(11.5)
                                                .strong()
                                                .color(col),
                                        );
                                    }
                                }
                            }
                        } else {
                            shell.show_brand_badge(ui, ctx, connected, |ui| {
                                if let Some(act) =
                                    show_device_switcher(ui, &active_label, &self.switch_targets)
                                {
                                    match act {
                                        SwitcherAction::SwitchTo(c) => pending_switch = Some(c),
                                        SwitcherAction::Rescan => pending_rescan = true,
                                    }
                                }
                                if let Some(v) = &vis_opt {
                                    if v.cpu_budget {
                                        if let Some(cpu) = &cpu_budget {
                                            let pct = cpu.total_percent;
                                            let col = if pct >= 88.0 {
                                                theme::ERR
                                            } else if pct >= 72.0 {
                                                theme::WARN
                                            } else {
                                                theme::CYAN
                                            };
                                            let prefix = if cpu.estimated_offline { "≈" } else { "" };
                                            let mut tip = if cpu.estimated_offline {
                                                "Estimated DSP CPU load".to_string()
                                            } else {
                                                "Live DSP CPU load".to_string()
                                            };
                                            for part in &cpu.breakdown {
                                                tip.push_str(&format!(
                                                    "\n{}  {:.0}%",
                                                    part.label, part.percent
                                                ));
                                            }
                                            ui.label(
                                                RichText::new(format!("{prefix}{pct:.0}% CPU"))
                                                    .monospace()
                                                    .size(12.0)
                                                    .strong()
                                                    .color(col),
                                            )
                                            .on_hover_text(tip);
                                        }
                                    }
                                }
                            });
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_phone {
                                let bt_conn = self
                                    .bluetooth
                                    .as_ref()
                                    .map(|b| {
                                        b.state()
                                            .links
                                            .iter()
                                            .filter(|l| l.state == BtLinkState::Connected)
                                            .count()
                                    })
                                    .unwrap_or(0);
                                let more_col = if self.more_sheet_open {
                                    theme::CYAN
                                } else if bt_conn > 0 || self.controls.midi_connected() {
                                    theme::OK
                                } else {
                                    theme::TEXT
                                };
                                if ui
                                    .button(RichText::new("More ⋯").color(more_col))
                                    .clicked()
                                {
                                    self.more_sheet_open = !self.more_sheet_open;
                                }
                                if let Some(v) = &vis_opt {
                                    if v.stage_view {
                                        let st_lbl = if self.stage_mode {
                                            RichText::new("Edit").color(theme::CYAN).strong()
                                        } else {
                                            RichText::new("Stage")
                                        };
                                        if ui.button(st_lbl).clicked() {
                                            toggle_stage = Some(!self.stage_mode);
                                        }
                                    }
                                }
                                return;
                            }
                            shell.show_update_button(ui, ctx);
                            if crate::bluetooth_panel::bluetooth_button(
                                ui,
                                self.bluetooth.as_ref(),
                                self.bluetooth_open,
                            ) {
                                self.bluetooth_open = !self.bluetooth_open;
                                if self.bluetooth_open {
                                    self.ensure_bluetooth();
                                }
                            }
                            {
                                let state_ref = match &self.mode {
                                    ActiveMode::Session { session, .. } => Some(session.state()),
                                    _ => None,
                                };
                                let show_disp = vis_opt
                                    .as_ref()
                                    .map(|v| v.controller_displays)
                                    .unwrap_or(false);
                                if self.controls.show_mappings_menu(
                                    ui,
                                    state_ref,
                                    show_disp,
                                    &mut pending_cmds,
                                ) {
                                    self.displays_open = true;
                                }
                            }
                            if let Some(v) = &vis_opt {
                                if has_maint {
                                    let fw_label = if self.maintenance_open {
                                        RichText::new("Firmware").color(theme::CYAN).strong()
                                    } else {
                                        RichText::new("Firmware")
                                    };
                                    if ui.button(fw_label).clicked() {
                                        self.maintenance_open = !self.maintenance_open;
                                    }
                                }
                                if ui.button("Shared Library").clicked() {
                                    self.shared_lib.reload();
                                    self.library_open = true;
                                }
                                if v.stage_view {
                                    let st_lbl = if self.stage_mode {
                                        RichText::new("Edit Rig").color(theme::CYAN).strong()
                                    } else {
                                        RichText::new("Stage")
                                    };
                                    if ui
                                        .button(st_lbl)
                                        .on_hover_text("Stage view: full-screen live view (Esc to leave)")
                                        .clicked()
                                    {
                                        toggle_stage = Some(!self.stage_mode);
                                    }
                                }
                                if v.undo_redo {
                                    let redo_tip = redo_lbl
                                        .as_deref()
                                        .map(|l| format!("Redo: {l} (Ctrl+Shift+Z)"))
                                        .unwrap_or_else(|| "Nothing to redo".into());
                                    if crate::icons::icon_button(
                                        ui,
                                        crate::icons::Icon::Redo,
                                        redo_lbl.is_some(),
                                    )
                                    .on_hover_text(&redo_tip)
                                    .clicked()
                                    {
                                        pending_cmds.push(DeviceCommand::Redo);
                                    }
                                    let undo_tip = undo_lbl
                                        .as_deref()
                                        .map(|l| format!("Undo: {l} (Ctrl+Z)"))
                                        .unwrap_or_else(|| "Nothing to undo".into());
                                    if crate::icons::icon_button(
                                        ui,
                                        crate::icons::Icon::Undo,
                                        undo_lbl.is_some(),
                                    )
                                    .on_hover_text(&undo_tip)
                                    .clicked()
                                    {
                                        pending_cmds.push(DeviceCommand::Undo);
                                    }
                                }
                                if !compact_phone {
                                    crate::widgets::panels_menu_button(
                                        ui,
                                        "unified_top_panels",
                                        &[
                                            crate::widgets::PanelToggle {
                                                key: "u_library",
                                                label: "Setlists & Presets",
                                                hint: "Left sidebar with setlists, import/export, and preset slots",
                                            },
                                            crate::widgets::PanelToggle {
                                                key: "u_toolbar",
                                                label: "Rig Controls",
                                                hint: "Play bar (Bypass, Trails, Tuner, A/B, Tap Tempo, Footswitch, Looper)",
                                            },
                                            crate::widgets::PanelToggle {
                                                key: "u_flow",
                                                label: "Signal Flow",
                                                hint: "Interactive effect chain diagram",
                                            },
                                            crate::widgets::PanelToggle {
                                                key: "u_inspector",
                                                label: "Block Settings",
                                                hint: "Bottom inspector cards for the selected block(s)",
                                            },
                                        ],
                                    );
                                }
                                if v.host_audio_engine {
                                    let (txt, col) = if audio_running {
                                        ("Stop Audio", theme::MUTED)
                                    } else {
                                        ("Start Audio", theme::CYAN)
                                    };
                                    if ui
                                        .add(egui::Button::new(
                                            RichText::new(txt).strong().color(col),
                                        ))
                                        .clicked()
                                    {
                                        pending_cmds.push(DeviceCommand::AudioEngine(
                                            if audio_running {
                                                AudioCmd::Stop
                                            } else {
                                                AudioCmd::Start
                                            },
                                        ));
                                    }
                                }
                            }
                        });
                    },
                );
            });

        // --- Status bar (status text on left; clock + battery icon + footer links on right) ---
        egui::TopBottomPanel::bottom("unified_status")
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(
                        if compact_phone { 10 } else { 16 },
                        6,
                    )),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if !self.controls.show_learn_banner(ui) {
                        if self
                            .status_line
                            .as_ref()
                            .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(6))
                        {
                            self.status_line = None;
                        }
                        let msg = self
                            .status_line
                            .as_ref()
                            .map(|(s, _)| s.as_str())
                            .unwrap_or("Ready");
                        ui.add(
                            egui::Label::new(RichText::new(msg).size(12.0).color(theme::MUTED))
                                .truncate(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !compact_phone {
                            shell.show_footer_right(ui, ctx, "Unified OpenRig");
                            ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
                        }
                        status_widgets::show_status_clock_and_battery(ui, device_battery_pct);
                    });
                });
            });

        // --- Left Setlists & Presets sidebar (v1.4.90 baseline, collapsible via Panels menu / phone drawer) ---
        let show_sidebar_panel = !self.stage_mode
            && if compact_phone {
                self.presets_drawer_open
            } else {
                crate::widgets::panel_visible(ctx, "u_library")
            };
        if show_sidebar_panel {
            if let ActiveMode::Session {
                session,
                vis,
                preset_slots_cap,
                ..
            } = &self.mode
            {
                if vis.presets_sidebar {
                    let st = session.state();
                    let slots_cap = *preset_slots_cap;
                    egui::SidePanel::left("unified_presets")
                        .default_width(256.0)
                        .width_range(210.0..=400.0)
                        .resizable(!compact_phone)
                        .frame(egui::Frame::default().fill(theme::PANEL).inner_margin(12.0))
                        .show(ctx, |ui| {
                            self.sidebar.show_body(
                                ui,
                                st,
                                vis,
                                slots_cap,
                                &self.controls,
                                &mut pending_cmds,
                                &mut pending_mapping_picks,
                                &mut pending_sidebar_files,
                            );
                        });
                }
            }
        }

        // --- Central panel ---
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                // Hot-plug banner when on Standalone and a pedal connects.
                if let Some(hp) = self.hotplug_banner.clone() {
                    if let Some(act) = show_hotplug_banner(ui, &hp) {
                        match act {
                            HotplugBannerAction::OpenHere => pending_switch = Some(hp),
                            HotplugBannerAction::OpenNewWindow => {
                                if let Ok(exe) = std::env::current_exe() {
                                    let _ = std::process::Command::new(exe)
                                        .arg("--device")
                                        .arg(hp.claim_key())
                                        .spawn();
                                }
                                self.hotplug_banner = None;
                            }
                            HotplugBannerAction::Ignore => self.hotplug_banner = None,
                        }
                    }
                    ui.add_space(8.0);
                }

                match &mut self.mode {
                    ActiveMode::Probing => {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new("Scanning for OpenRig devices...")
                                    .size(15.0)
                                    .color(theme::MUTED),
                            );
                        });
                    }
                    ActiveMode::Picker {
                        devices,
                        fallback,
                        selected_key,
                    } => {
                        if let Some(act) = show_device_picker(ui, devices, fallback, selected_key) {
                            match act {
                                PickerAction::Open(c) => pending_switch = Some(c),
                                PickerAction::ShowWindow(label) => {
                                    claim::focus_device_window(&label);
                                }
                                PickerAction::Rescan => pending_rescan = true,
                            }
                        }
                    }
                    ActiveMode::Session {
                        session,
                        vis,
                        looper_caps,
                        ..
                    } => {
                        let st = session.state();
                        let caps = session.capabilities();

                        if let Some(cat_target) = self.shot_select_cat.take() {
                            if cat_target == "__INPUT__" {
                                self.selected_node = Some(NodeId::Input);
                            } else if cat_target == "__OUTPUT__" {
                                self.selected_node = Some(NodeId::Output);
                            } else if cat_target == "__TUNER__" {
                                pending_cmds.push(DeviceCommand::SetTuner(true));
                            } else if cat_target == "__KNOBS__" {
                                self.toolbar.knobs_open = true;
                                self.toolbar.footswitch_open = false;
                            } else if cat_target == "__FOOTSWITCH__" {
                                self.toolbar.footswitch_open = true;
                                self.toolbar.knobs_open = false;
                                pending_cmds.push(DeviceCommand::SetFootswitchMode(2));
                            } else if cat_target == "__TONE3000__" {
                                open_t3k = Some((false, None));
                            } else if cat_target == "__NAM__" {
                                if let Some(b) = st.chain.blocks.iter().find(|b| {
                                    matches!(&b.model, ModelRef::Fx { id } if id == "nam.capture")
                                }) {
                                    self.selected_node = Some(NodeId::Block(b.id as usize));
                                }
                            } else if let Some(b) = st
                                .chain
                                .blocks
                                .iter()
                                .find(|b| b.category_label.eq_ignore_ascii_case(&cat_target))
                            {
                                self.selected_node = Some(NodeId::Block(b.id as usize));
                                // For EQ demo screenshots, switch to 10-Band Parametric so the full
                                // interactive curve + live spectrum graph is showcased immediately!
                                if cat_target.eq_ignore_ascii_case("EQ") && self.demo_mode {
                                    pending_cmds.push(DeviceCommand::ChangeModel {
                                        block: b.id,
                                        model: ModelRef::Fx {
                                            id: "eq.param10".into(),
                                        },
                                    });
                                }
                            }
                        }

                        {
                            // --- ToneX One v1.4.90 Baseline Rig Toolbar + Hardware Drawers ---
                            if crate::widgets::panel_visible(ctx, "u_toolbar") {
                                self.toolbar.show(
                                    ui,
                                    st,
                                    vis,
                                    &self.controls,
                                    self.shot_open_menu,
                                    &mut pending_cmds,
                                    &mut pending_mapping_picks,
                                );
                            }

                            if vis.tuner && st.tuner_on {
                                ui.add_space(6.0);
                                show_tuner_strip(ui, st, &self.tuner_reading, &mut pending_cmds);
                            }
                            if self.toolbar.looper_open {
                                if let Some(lcaps) = *looper_caps {
                                    ui.add_space(6.0);
                                    show_looper_strip(
                                        ui,
                                        lcaps,
                                        st.looper.as_ref(),
                                        &mut pending_cmds,
                                    );
                                }
                            }

                            ui.add_space(6.0);

                            // Auto-subscribe live EQ FFT spectrum only while an EQ block is selected
                            // and the user's spectrum display choice is not Off.
                            let selected_for_draw = self.selected_node.unwrap_or(NodeId::Input);
                            let spec_shown = crate::views::eq_spectrum::show(ctx)
                                != crate::views::eq_spectrum::SpectrumShow::Off;
                            let wanted_spec_blk = if vis.live_eq_spectrum && spec_shown {
                                match selected_for_draw {
                                    NodeId::Block(id) => st
                                        .chain
                                        .blocks
                                        .iter()
                                        .find(|b| b.id as usize == id)
                                        .filter(|b| b.category_label.eq_ignore_ascii_case("EQ"))
                                        .map(|b| b.id),
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            if wanted_spec_blk != self.spectrum_block {
                                self.spectrum_block = wanted_spec_blk;
                                if wanted_spec_blk.is_none() {
                                    self.spectrum_frame = None;
                                }
                                pending_cmds
                                    .push(DeviceCommand::SubscribeSpectrum(wanted_spec_blk));
                            }
                            let spectrum_feed = if vis.live_eq_spectrum {
                                Some(self.spectrum_frame.as_ref().map(|frame| {
                                    crate::views::eq_spectrum::SpectrumFeed {
                                        frame,
                                        seq: self.spectrum_seq,
                                    }
                                }))
                            } else {
                                None
                            };

                            let show_flow = crate::widgets::panel_visible(ctx, "u_flow");
                            let show_inspector = crate::widgets::panel_visible(ctx, "u_inspector");

                            let flow_view =
                                build_flow_view(st, caps, &self.meters, self.selected_node);
                            let mut host = UnifiedFlowHost {
                                state: st,
                                caps,
                                controls: &self.controls,
                                clipboard_label: self
                                    .copied_block
                                    .as_ref()
                                    .map(|(l, _)| l.as_str()),
                                rig_events: Vec::new(),
                                chain_events: Vec::new(),
                                mapping_picks: Vec::new(),
                            };

                            let mut render_inspector = |ui: &mut egui::Ui| {
                                rig::inspector_view_bar(ui, &mut self.inspector_filter);
                                ui.add_space(4.0);
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    match self.inspector_filter {
                                        rig::InspectorFilter::SelectedOnly => {
                                            show_selected_inspector(
                                                ui,
                                                selected_for_draw,
                                                st,
                                                vis,
                                                &self.meters,
                                                spectrum_feed,
                                                #[cfg(feature = "fx")]
                                                &self.favorites,
                                                &self.controls,
                                                &mut pending_cmds,
                                                &mut pending_mapping_picks,
                                                &mut pending_inspector_actions,
                                            );
                                        }
                                        rig::InspectorFilter::ActiveOnly
                                        | rig::InspectorFilter::All => {
                                            let only_active = self.inspector_filter
                                                == rig::InspectorFilter::ActiveOnly;
                                            for b in &st.chain.blocks {
                                                if only_active && !b.on {
                                                    continue;
                                                }
                                                show_selected_inspector(
                                                    ui,
                                                    NodeId::Block(b.id as usize),
                                                    st,
                                                    vis,
                                                    &self.meters,
                                                    spectrum_feed,
                                                    #[cfg(feature = "fx")]
                                                    &self.favorites,
                                                    &self.controls,
                                                    &mut pending_cmds,
                                                    &mut pending_mapping_picks,
                                                    &mut pending_inspector_actions,
                                                );
                                                ui.add_space(8.0);
                                            }
                                        }
                                    }
                                });
                            };

                            match (show_flow, show_inspector) {
                                (true, true) => {
                                    let split = FlowSplit::begin(ui, "openrig_unified_split");
                                    split.top(ui, |ui, density| {
                                        rig::show_signal_flow_with(
                                            ui, &flow_view, &mut host, density,
                                        )
                                    });
                                    split.bottom(ui, |ui| render_inspector(ui));
                                }
                                (true, false) => {
                                    egui::ScrollArea::vertical()
                                        .id_salt("openrig_unified_flow_only_scroll")
                                        .auto_shrink([false, false])
                                        .enable_scrolling(!rig::touch_drag_active(ui.ctx()))
                                        .show(ui, |ui| {
                                            let _ = rig::show_signal_flow_with(
                                                ui,
                                                &flow_view,
                                                &mut host,
                                                rig::FlowDensity::Full,
                                            );
                                        });
                                }
                                (false, true) => render_inspector(ui),
                                (false, false) => {}
                            }

                            let (rig_events, chain_events, host_picks) =
                                (host.rig_events, host.chain_events, host.mapping_picks);
                            pending_mapping_picks.extend(host_picks);
                            for ev in rig_events {
                                match ev {
                                    rig::RigEvent::Copy(id) => {
                                        if let Some(b) =
                                            st.chain.blocks.iter().find(|b| b.id as usize == id)
                                        {
                                            if let Some(val) = &b.fx_block {
                                                self.copied_block =
                                                    Some((b.category_label.clone(), val.clone()));
                                                self.status_line = Some((
                                                    format!("Copied {} settings", b.category_label),
                                                    Instant::now(),
                                                ));
                                            }
                                        }
                                    }
                                    rig::RigEvent::Paste(id) => {
                                        if let Some((lbl, val)) = &self.copied_block {
                                            pending_cmds.push(DeviceCommand::PasteBlock {
                                                target_block: id as u32,
                                                fx_block: val.clone(),
                                            });
                                            self.status_line = Some((
                                                format!("Pasted {lbl} settings"),
                                                Instant::now(),
                                            ));
                                        }
                                    }
                                    other => {
                                        if let Some(cmd) =
                                            map_rig_event(other, st, &mut self.selected_node)
                                        {
                                            pending_cmds.push(cmd);
                                        }
                                    }
                                }
                            }
                            for cev in chain_events {
                                if let crate::rig::ChainEvent::Remove(id) = cev {
                                    pending_cmds.push(DeviceCommand::RemoveBlock(id as u32));
                                }
                            }
                        }
                    }
                }
            });

        // Handle inspector asset picker, TONE3000, and FX favorites actions.
        for act in pending_inspector_actions {
            match act {
                InspectorAction::LoadNam(block) => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!("load_nam:{block}"),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Load NAM Capture".into(),
                        filters: vec![(
                            "NAM Capture".into(),
                            vec!["nam".into(), "namb".into(), "json".into()],
                        )],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = block;
                        shell.error = Some("File dialogs are not enabled in this build".into());
                    }
                }
                InspectorAction::LoadIr(block) => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!("load_ir:{block}"),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Load Cabinet IR".into(),
                        filters: vec![("Impulse Response (WAV)".into(), vec!["wav".into()])],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = block;
                        shell.error = Some("File dialogs are not enabled in this build".into());
                    }
                }
                InspectorAction::LoadIr2(block) => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!("load_ir2:{block}"),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Load Second Cabinet IR".into(),
                        filters: vec![("Impulse Response (WAV)".into(), vec!["wav".into()])],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = block;
                        shell.error = Some("File dialogs are not enabled in this build".into());
                    }
                }
                InspectorAction::ImportDiWav => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: "import_di_wav".into(),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Import Dry Guitar DI (.wav)".into(),
                        filters: vec![("WAV Audio".into(), vec!["wav".into()])],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        shell.error = Some("File dialogs are not enabled in this build".into());
                    }
                }
                InspectorAction::BrowseTone3000 { block, is_ir } => {
                    if self.tone3000.is_some() || self.tone3000_factory.is_some() {
                        open_t3k = Some((is_ir, Some(block)));
                    } else {
                        let url = if is_ir {
                            "https://www.tone3000.com/tones?gear=ir"
                        } else {
                            "https://www.tone3000.com/tones"
                        };
                        crate::platform::open_url(url);
                    }
                }
                #[cfg(feature = "fx")]
                InspectorAction::SaveFavorite { name, block } => {
                    self.favorites.retain(|f| f.name != name);
                    self.favorites.push(openrig_fx::bundle::Favorite {
                        name: name.clone(),
                        block,
                    });
                    if !self.demo_mode {
                        if let Ok(json) = serde_json::to_string_pretty(&self.favorites) {
                            let _ = crate::store::write_atomic(
                                &self.data_dir.join("fx_favorites.json"),
                                json.as_bytes(),
                            );
                        }
                    }
                    self.status_line = Some((format!("Saved favorite '{name}'"), Instant::now()));
                }
                InspectorAction::DeleteFavorite(name) => {
                    #[cfg(feature = "fx")]
                    {
                        self.favorites.retain(|f| f.name != name);
                        if !self.demo_mode {
                            if let Ok(json) = serde_json::to_string_pretty(&self.favorites) {
                                let _ = crate::store::write_atomic(
                                    &self.data_dir.join("fx_favorites.json"),
                                    json.as_bytes(),
                                );
                            }
                        }
                    }
                    let _ = name;
                }
            }
        }

        // Handle sidebar file import/export and auto-backup folder requests.
        for act in pending_sidebar_files {
            match act {
                SidebarFileAction::OpenAutoBackupsFolder => {
                    let dir = crate::auto_backup::root(&self.data_dir);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = crate::platform::open_folder(&dir);
                }
                SidebarFileAction::ExportPreset {
                    slot,
                    suggested_name,
                } => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!("export_preset:{slot}"),
                        kind: crate::files::FileKind::Save {
                            default_name: format!(
                                "{}.orpreset",
                                crate::store::safe_file_name(&suggested_name)
                            ),
                        },
                        title: "Export Preset".into(),
                        filters: vec![(
                            "OpenRig Preset".into(),
                            vec!["orpreset".into(), "json".into()],
                        )],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = (slot, suggested_name);
                    }
                }
                SidebarFileAction::ImportPreset { slot } => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!(
                            "import_preset:{}",
                            slot.map(|s| s.to_string()).unwrap_or_default()
                        ),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Import Preset / Setlist / Backup".into(),
                        filters: vec![(
                            "OpenRig / ToneX Bundles".into(),
                            vec![
                                "orpreset".into(),
                                "txpreset".into(),
                                "orsetlist".into(),
                                "txsetlist".into(),
                                "orbackup".into(),
                                "txbackup".into(),
                                "json".into(),
                            ],
                        )],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = slot;
                    }
                }
                SidebarFileAction::ExportSetlist {
                    index,
                    suggested_name,
                } => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: format!("export_setlist:{index}"),
                        kind: crate::files::FileKind::Save {
                            default_name: format!(
                                "{}.orsetlist",
                                crate::store::safe_file_name(&suggested_name)
                            ),
                        },
                        title: "Export Setlist".into(),
                        filters: vec![(
                            "OpenRig Setlist".into(),
                            vec!["orsetlist".into(), "json".into()],
                        )],
                        start_dir: None,
                    });
                    #[cfg(not(feature = "files"))]
                    {
                        let _ = (index, suggested_name);
                    }
                }
                SidebarFileAction::ImportSetlist => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: "import_setlist".into(),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Import Setlist".into(),
                        filters: vec![(
                            "OpenRig / ToneX Setlists".into(),
                            vec![
                                "orsetlist".into(),
                                "txsetlist".into(),
                                "orpreset".into(),
                                "txpreset".into(),
                                "orbackup".into(),
                                "txbackup".into(),
                                "json".into(),
                            ],
                        )],
                        start_dir: None,
                    });
                }
                SidebarFileAction::ExportBackup => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: "export_backup".into(),
                        kind: crate::files::FileKind::Save {
                            default_name: "OpenRig-Backup.orbackup".into(),
                        },
                        title: "Export Full Backup".into(),
                        filters: vec![(
                            "OpenRig Backup".into(),
                            vec!["orbackup".into(), "json".into()],
                        )],
                        start_dir: None,
                    });
                }
                SidebarFileAction::ImportBackup => {
                    #[cfg(feature = "files")]
                    crate::files::request(crate::files::FileRequest {
                        tag: "import_backup".into(),
                        kind: crate::files::FileKind::Open { multiple: false },
                        title: "Import Full Backup".into(),
                        filters: vec![(
                            "OpenRig / ToneX Backups".into(),
                            vec!["orbackup".into(), "txbackup".into(), "json".into()],
                        )],
                        start_dir: None,
                    });
                }
            }
        }

        // Open and render the in-app TONE3000 cloud browser modal when requested or open.
        if let Some((is_ir, target_block)) = open_t3k {
            if self.tone3000.is_none() {
                if let Some(factory) = self.tone3000_factory.take() {
                    self.tone3000 = Some(factory(self.data_dir.clone(), ctx.clone()));
                }
            }
            if let Some(t3k) = &mut self.tone3000 {
                t3k.open(is_ir, target_block);
            }
        }
        if let Some(t3k) = &mut self.tone3000 {
            if let Some((is_ir, target_block, path)) = t3k.show(ctx) {
                let path_str = path.to_string_lossy().to_string();
                let resolved_block = target_block.or_else(|| {
                    if let ActiveMode::Session { session, .. } = &self.mode {
                        let st = session.state();
                        let want = if is_ir { "CAB" } else { "AMP" };
                        st.chain
                            .blocks
                            .iter()
                            .find(|b| {
                                b.category_label.to_ascii_uppercase().contains(want)
                                    || (!is_ir
                                        && b.category_label.to_ascii_uppercase().contains("NAM"))
                            })
                            .map(|b| b.id)
                    } else {
                        None
                    }
                });
                if let Some(block) = resolved_block {
                    if is_ir {
                        pending_cmds.push(DeviceCommand::LoadIr {
                            block,
                            path: path_str,
                        });
                    } else {
                        pending_cmds.push(DeviceCommand::LoadNam {
                            block,
                            path: path_str,
                        });
                    }
                }
            }
        }

        // Sidebar Notes, Duplicate-to-Slot, and Clear-Slot confirmation modals.
        if let ActiveMode::Session { session, .. } = &self.mode {
            self.sidebar
                .show_modals(ctx, session.state(), &mut pending_cmds);
        }

        // Handle any Keyboard / MIDI mapping actions picked from right-click / long-press menus.
        for (target, label, act) in pending_mapping_picks {
            self.controls.handle_action(target, label, act);
        }

        // Manual MIDI assignment modal (works even with no controller connected yet).
        {
            let state_ref = match &self.mode {
                ActiveMode::Session { session, .. } => Some(session.state()),
                _ => None,
            };
            if let Some(notice) = self.controls.show_manual_dialog(ctx, state_ref) {
                self.status_line = Some((notice, Instant::now()));
            }
        }

        // Bluetooth LE MIDI devices modal (available on Windows, macOS, Linux, and Android).
        if crate::bluetooth_panel::show_bluetooth_modal(
            ctx,
            &mut self.bluetooth_open,
            self.bluetooth.as_ref(),
        ) {
            self.ensure_bluetooth();
        }

        // Controller Displays feed + configuration window (MIDI controller LCDs / lights).
        {
            let vars = match &self.mode {
                ActiveMode::Session { session, .. } => {
                    let st = session.state();
                    DisplayVars {
                        preset_name: st
                            .presets
                            .active_slot()
                            .map(|s| s.name.clone())
                            .unwrap_or_default(),
                        preset_number: st.presets.active_index.min(127) as u8,
                        setlist_name: st.presets.setlist_name.clone().unwrap_or_default(),
                    }
                }
                _ => DisplayVars::default(),
            };
            let light_msgs = if let ActiveMode::Session { session, .. } = &self.mode {
                self.controls.sync_lights(session.state())
            } else {
                Vec::new()
            };
            let has_active_output = self
                .display_settings
                .outputs
                .iter()
                .any(|o| o.enabled && !o.port.is_empty());
            if !self.demo_mode && (has_active_output || self.displays_open) {
                let wake = self.wake.clone();
                let out = self.display_out.get_or_insert_with(|| {
                    openrig_midi::MidiOut::start(
                        "openrig-displays",
                        openrig_midi::PortFilter::default(),
                        std::sync::Arc::new(move || wake()),
                    )
                });
                let state = out.state();
                let ports: Vec<String> = state
                    .ports
                    .iter()
                    .map(|p| p.profile().to_string())
                    .collect();
                if ports != self.seen_display_ports {
                    self.seen_display_ports = ports.clone();
                    self.display_feed.resend();
                }
                if has_active_output {
                    let sends =
                        self.display_feed
                            .update(&self.display_settings, &vars, &light_msgs);
                    for s in sends {
                        out.send(&s.port, s.bytes);
                    }
                }
                if self.displays_open {
                    let mut open = self.displays_open;
                    let act = display_window(
                        ctx,
                        &mut open,
                        &mut self.display_settings,
                        &ports,
                        &state.errors,
                        &vars,
                    );
                    self.displays_open = open;
                    if act.refresh {
                        out.refresh();
                    }
                    if act.changed {
                        let path = self.data_dir.join("controller_displays.json");
                        if let Ok(json) = serde_json::to_string_pretty(&self.display_settings) {
                            let _ = crate::store::write_atomic(&path, json.as_bytes());
                        }
                        self.display_feed.resend();
                    }
                    if let Some(i) = act.test {
                        for s in DisplayFeed::test(&self.display_settings, i, &vars) {
                            out.send(&s.port, s.bytes);
                        }
                    }
                }
            } else if self.demo_mode && self.displays_open {
                let mut open = self.displays_open;
                let demo_ports = vec!["Floor Board Display".to_string()];
                let _ = display_window(
                    ctx,
                    &mut open,
                    &mut self.display_settings,
                    &demo_ports,
                    &Default::default(),
                    &vars,
                );
                self.displays_open = open;
            }
        }

        // Compact-phone More bottom sheet (holds top-bar tools and footer links cleanly).
        if compact_phone && self.more_sheet_open {
            let mut open = self.more_sheet_open;
            let mut close_sheet = false;
            let mut open_bt_sheet = false;
            let mut open_disp_sheet = false;
            let mut open_lib_sheet = false;
            let mut open_maint_sheet = false;
            let state_ref = match &self.mode {
                ActiveMode::Session { session, .. } => Some(session.state()),
                _ => None,
            };
            let controls = &mut self.controls;
            crate::adaptive::bottom_sheet(ctx, "unified_more_sheet", &mut open, |ui| {
                crate::adaptive::sheet_heading(ui, "OpenRig Tools");
                ui.add_space(4.0);
                if let Some(v) = &vis_opt {
                    if v.host_audio_engine {
                        let txt = if audio_running {
                            "Stop Audio Engine"
                        } else {
                            "Start Audio Engine"
                        };
                        if crate::adaptive::sheet_button(ui, screen_layout, txt).clicked() {
                            pending_cmds.push(DeviceCommand::AudioEngine(if audio_running {
                                AudioCmd::Stop
                            } else {
                                AudioCmd::Start
                            }));
                            close_sheet = true;
                        }
                    }
                    if v.undo_redo {
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(undo_lbl.is_some(), egui::Button::new("Undo"))
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::Undo);
                                close_sheet = true;
                            }
                            if ui
                                .add_enabled(redo_lbl.is_some(), egui::Button::new("Redo"))
                                .clicked()
                            {
                                pending_cmds.push(DeviceCommand::Redo);
                                close_sheet = true;
                            }
                        });
                    }
                    if crate::adaptive::sheet_button(
                        ui,
                        screen_layout,
                        "Shared Cross-Device Library",
                    )
                    .clicked()
                    {
                        open_lib_sheet = true;
                        close_sheet = true;
                    }
                    if has_maint
                        && crate::adaptive::sheet_button(
                            ui,
                            screen_layout,
                            "Firmware & Maintenance",
                        )
                        .clicked()
                    {
                        open_maint_sheet = true;
                        close_sheet = true;
                    }
                }
                if crate::adaptive::sheet_button(ui, screen_layout, "Bluetooth MIDI Controllers")
                    .clicked()
                {
                    open_bt_sheet = true;
                    close_sheet = true;
                }
                ui.add_space(4.0);
                let show_disp = vis_opt
                    .as_ref()
                    .map(|v| v.controller_displays)
                    .unwrap_or(false);
                if controls.show_mappings_menu(ui, state_ref, show_disp, &mut pending_cmds) {
                    open_disp_sheet = true;
                    close_sheet = true;
                }
                ui.separator();
                shell.show_size_row(ui, ctx);
                shell.show_footer_links(ui, ctx);
            });
            self.more_sheet_open = open && !close_sheet;
            if open_lib_sheet {
                self.shared_lib.reload();
                self.library_open = true;
            }
            if open_maint_sheet {
                self.maintenance_open = true;
            }
            if open_bt_sheet {
                self.bluetooth_open = true;
                self.ensure_bluetooth();
            }
            if open_disp_sheet {
                self.displays_open = true;
            }
        }

        // Generic driver confirmation / limit / Long-IR prompt modal (driven by `RigState::prompt`).
        if let Some(prompt) = match &self.mode {
            ActiveMode::Session { session, .. } => session.state().prompt.clone(),
            _ => None,
        } {
            let mut chosen: Option<String> = None;
            let modal = egui::Modal::new(egui::Id::new(("openrig_device_prompt", &prompt.id)))
                .show(ctx, |ui| {
                    ui.set_width(crate::adaptive::dialog_width(ctx, 460.0));
                    let hdr = if prompt.warn {
                        RichText::new(&prompt.title).color(theme::WARN)
                    } else {
                        RichText::new(&prompt.title)
                    };
                    ui.heading(hdr);
                    ui.add_space(6.0);
                    ui.label(&prompt.body);
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        for ch in &prompt.choices {
                            let lbl = if ch.primary {
                                RichText::new(&ch.label).strong()
                            } else {
                                RichText::new(&ch.label)
                            };
                            if ui.button(lbl).clicked() {
                                chosen = Some(ch.id.clone());
                            }
                        }
                    });
                });
            if modal.should_close() && chosen.is_none() {
                chosen = Some("cancel".into());
            }
            if let Some(choice_id) = chosen {
                if let ActiveMode::Session { session, .. } = &mut self.mode {
                    let _ = session.send(DeviceCommand::AnswerPrompt {
                        prompt_id: prompt.id,
                        choice_id,
                    });
                }
            }
        }

        // Maintenance / Firmware modal (only when driver exposes jobs or a guided wizard).
        if let ActiveMode::Session {
            session,
            maint_jobs,
            ..
        } = &self.mode
        {
            let wizard = session.state().maintenance_wizard.as_ref();
            if wizard.is_some() || !maint_jobs.is_empty() {
                pending_maint_action = show_maintenance_modal(
                    ctx,
                    &mut self.maintenance_open,
                    &shell.meta.version,
                    wizard,
                    maint_jobs,
                    self.job_progress.as_ref(),
                    &mut self.maintenance_modal,
                );
            }
        }

        // Shared cross-device preset library modal.
        if self.library_open && !active_drv_id.is_empty() {
            pending_lib_action = show_shared_library_modal(
                ctx,
                &mut self.library_open,
                &active_drv_id,
                self.shared_lib.entries(),
                &mut self.pending_translation,
            );
        }

        // Handle Shared Library actions against the active session.
        if let (
            Some(act),
            ActiveMode::Session {
                candidate, session, ..
            },
        ) = (pending_lib_action, &mut self.mode)
        {
            match act {
                SharedLibraryAction::SaveCurrent => {
                    let st = session.state();
                    let snap = RigSnapshot::from_rig_state(&candidate.driver_id, st);
                    let blob = session.export_preset(st.presets.active_index);
                    match self.shared_lib.save_entry(snap, blob) {
                        Ok(ent) => {
                            self.status_line = Some((
                                format!("Saved '{}' to Shared Library", ent.snapshot.name),
                                Instant::now(),
                            ));
                        }
                        Err(e) => shell.error = Some(e.to_string()),
                    }
                }
                SharedLibraryAction::PreviewImport(idx) => {
                    if let Some(entry) = self.shared_lib.entries().get(idx) {
                        if let Some(tr) = session.import_snapshot(&entry.snapshot) {
                            self.pending_translation = Some((entry.snapshot.name.clone(), tr));
                        } else {
                            shell.error =
                                Some("Active device does not support snapshot import".into());
                        }
                    }
                }
                SharedLibraryAction::ConfirmApplyTranslation => {
                    if let Some((name, tr)) = self.pending_translation.take() {
                        for b in &tr.chain.blocks {
                            let _ = session.send(DeviceCommand::SetBlockOn {
                                block: b.id,
                                on: b.on,
                            });
                            for p in &b.params {
                                let _ = session.send(DeviceCommand::SetParam {
                                    block: b.id,
                                    param: p.id,
                                    value: p.value,
                                });
                            }
                        }
                        self.library_open = false;
                        self.status_line = Some((
                            format!("Applied translated preset '{name}'"),
                            Instant::now(),
                        ));
                    }
                }
                SharedLibraryAction::DeleteEntry(id) => {
                    self.shared_lib.delete_entry(&id);
                }
            }
        }

        // Apply queued commands to the active session.
        if let ActiveMode::Session { session, .. } = &mut self.mode {
            for cmd in pending_cmds {
                if let Err(e) = session.send(cmd) {
                    shell.error = Some(e.to_string());
                }
            }
            #[cfg(feature = "files")]
            for saved_path in pending_finish_saves {
                if let Err(e) = crate::files::finish_save(&saved_path) {
                    shell.error = Some(e);
                }
            }
            if let Some(m_act) = pending_maint_action {
                match m_act {
                    MaintenanceAction::StartJob(job_id) => {
                        if let Some(m) = session.maintenance() {
                            if let Err(e) = m.start(&job_id) {
                                shell.error = Some(e.to_string());
                            }
                        }
                    }
                    MaintenanceAction::CancelJob => {
                        if let Some(m) = session.maintenance() {
                            if let Err(e) = m.cancel() {
                                shell.error = Some(e.to_string());
                            }
                        }
                    }
                    MaintenanceAction::ImportBackup => {
                        #[cfg(feature = "files")]
                        crate::files::request(crate::files::FileRequest {
                            tag: "import_fw_backup".into(),
                            kind: crate::files::FileKind::Open { multiple: false },
                            title: "Load Verified Stock Firmware Backup (.bin)".into(),
                            filters: vec![("Firmware Backup (.bin)".into(), vec!["bin".into()])],
                            start_dir: Some(self.data_dir.join("backups")),
                        });
                        #[cfg(not(feature = "files"))]
                        {
                            shell.error = Some("File dialogs are not enabled in this build".into());
                        }
                    }
                    MaintenanceAction::ExportBackup { suggested_name } => {
                        #[cfg(feature = "files")]
                        crate::files::request(crate::files::FileRequest {
                            tag: "export_fw_backup".into(),
                            kind: crate::files::FileKind::Save {
                                default_name: suggested_name,
                            },
                            title: "Save Copy of Stock Firmware Backup".into(),
                            filters: vec![("Firmware Backup (.bin)".into(), vec!["bin".into()])],
                            start_dir: None,
                        });
                        #[cfg(not(feature = "files"))]
                        {
                            let _ = suggested_name;
                            shell.error = Some("File dialogs are not enabled in this build".into());
                        }
                    }
                    MaintenanceAction::RevealFile(path) => {
                        if let Err(e) = crate::store::show_in_folder(std::path::Path::new(&path)) {
                            shell.error = Some(e);
                        }
                    }
                }
            }
        }

        if let Some(on) = toggle_stage {
            self.set_stage_mode(ctx, on);
        }
        if let Some(c) = pending_switch {
            self.switch_to(c);
        }
        if pending_rescan {
            self.trigger_scan();
        }
    }
}

impl Drop for RigApp {
    fn drop(&mut self) {
        let _ = self.worker_tx.send(WorkerReq::Shutdown);
        let prev = std::mem::replace(&mut self.mode, ActiveMode::Probing);
        if let ActiveMode::Session {
            session,
            _claim_guard,
            ..
        } = prev
        {
            drop(_claim_guard);
            session.close();
        }
    }
}

/// Thin [`RigModule`] wrapper around [`RigApp`] for launching via [`crate::run_app`].
pub struct RigAppHost {
    app: RigApp,
}

static LAUNCH_CFG: std::sync::Mutex<Option<RigAppConfig>> = std::sync::Mutex::new(None);
static LAUNCH_META: std::sync::Mutex<Option<AppMeta>> = std::sync::Mutex::new(None);

fn parse_shot_size_env() -> Option<[f32; 2]> {
    let raw = std::env::var("OPENRIG_SHOT_SIZE").ok()?;
    let (w, h) = raw.split_once('x').or_else(|| raw.split_once('X'))?;
    let wf: f32 = w.trim().parse().ok()?;
    let hf: f32 = h.trim().parse().ok()?;
    (wf >= 100.0 && hf >= 100.0).then_some([wf, hf])
}

/// Launch the unified OpenRig desktop application with the provided [`RigAppConfig`].
pub fn run_unified_app(mut cfg: RigAppConfig) -> eframe::Result<()> {
    let shot_size = parse_shot_size_env();
    if std::env::var_os("OPENRIG_SHOT_PNG").is_some_and(|v| !v.is_empty()) {
        cfg.demo_mode = true;
        cfg.enable_device_locks = false;
    }
    *LAUNCH_META.lock().unwrap() = Some(cfg.meta.clone());
    *LAUNCH_CFG.lock().unwrap() = Some(cfg);
    crate::run_app::<RigAppHost>(shot_size)
}

/// Launch the unified OpenRig Android application (`android_main`) with the provided [`RigAppConfig`].
#[cfg(target_os = "android")]
pub fn run_unified_app_android(
    app: crate::android::AndroidApp,
    mut cfg: RigAppConfig,
) -> eframe::Result<()> {
    // Android runs as a singleTask activity; per-window cross-process locks are not needed.
    cfg.enable_device_locks = false;
    *LAUNCH_META.lock().unwrap() = Some(cfg.meta.clone());
    *LAUNCH_CFG.lock().unwrap() = Some(cfg);
    crate::run_app_android::<RigAppHost>(app)
}

impl RigModule for RigAppHost {
    fn meta() -> AppMeta {
        LAUNCH_META
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(default_unified_meta)
    }

    fn icon() -> Option<egui::IconData> {
        Some(egui::IconData {
            rgba: include_bytes!("../../../../assets/logo/icon-128.rgba").to_vec(),
            width: 128,
            height: 128,
        })
    }

    fn init(cc: &eframe::CreationContext<'_>, shell: &mut CoreShell) -> Self {
        let cfg = LAUNCH_CFG
            .lock()
            .unwrap()
            .take()
            .expect("run_unified_app must set RigAppConfig before init");
        if cfg.demo_mode {
            shell.demo_mode = true;
        }
        let ctx = cc.egui_ctx.clone();
        let wake: WakeFn = Arc::new(move || ctx.request_repaint());
        Self {
            app: RigApp::start(cfg, wake),
        }
    }

    fn update(&mut self, ctx: &egui::Context, shell: &mut CoreShell) {
        self.app.step_frame(ctx, shell);
    }

    fn on_back(&mut self, ctx: &egui::Context, _shell: &mut CoreShell) -> bool {
        self.app.handle_back(ctx)
    }

    fn before_app_update(&mut self, _shell: &mut CoreShell) {
        if self.app.demo_mode {
            return;
        }
        let ver = Self::meta().version;
        let _ = crate::auto_backup::create(
            crate::auto_backup::Snapshot {
                data_dir: &self.app.data_dir,
                app_version: &ver,
                files: &[
                    "prefs.json",
                    "tonex_setlists.json",
                    "standalone_library.json",
                    "audio_monitor.json",
                    "fx_favorites.json",
                    "controller_displays.json",
                    "bluetooth-controllers.json",
                ],
                dirs: &["midi", "di_loops"],
                state: &[],
                write_bundle: None,
            },
            "before-app-update",
        );
    }
}

/// Default hardware-agnostic [`AppMeta`] for the unified OpenRig application.
///
/// Leaves `single_instance_mutex` empty because multi-window unified OpenRig uses per-device
/// cross-process locks ([`claim`]) instead of a single global window lock.
pub fn default_unified_meta() -> AppMeta {
    let ver = env!("CARGO_PKG_VERSION");
    AppMeta {
        product_name: "OpenRig".into(),
        target_subtitle: "Standalone".into(),
        version: ver.into(),
        github_repo: "askitcommv-bit/openrig".into(),
        exe_prefix: "OpenRig-v".into(),
        user_agent: format!("OpenRig/{ver}"),
        single_instance_mutex: String::new(),
        window_title_match: "OpenRig".into(),
        data_dir_name: "openrig".into(),
        window_state_file: "window_state.json".into(),
        min_window_size: [960.0, 600.0],
        default_window_size: [1360.0, 860.0],
        credits: Vec::new(),
        welcome_credits: Vec::new(),
        credits_footer: "Unified OpenRig over openrig-device (MIT open-source, by askit.fun)."
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::driver::noop_wake;
    use openrig_device::testkit::MockDriver;
    use openrig_device::UsbDeviceInfo;
    use std::sync::Mutex;

    fn run_headless_frames(app: &mut RigApp, shell: &mut CoreShell, count: usize) {
        let ctx = egui::Context::default();
        for _ in 0..count {
            std::thread::sleep(Duration::from_millis(15));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                app.step_frame(ctx, shell);
            });
        }
    }

    fn registry_with_two_pedals_and_standalone() -> Arc<DriverRegistry> {
        let mut reg = DriverRegistry::new();
        reg.register(Arc::new(MockDriver::standalone())).unwrap();
        reg.register(Arc::new(MockDriver::usb_pedal(
            "pedal-a", "Pedal A", 0x1111, 0x0001,
        )))
        .unwrap();
        reg.register(Arc::new(MockDriver::usb_pedal(
            "pedal-b", "Pedal B", 0x2222, 0x0002,
        )))
        .unwrap();
        Arc::new(reg)
    }

    fn test_cfg(
        scanner: PortScanner,
        last_claim_key: Option<String>,
        target_claim_key: Option<String>,
    ) -> RigAppConfig {
        RigAppConfig {
            meta: default_unified_meta(),
            registry: registry_with_two_pedals_and_standalone(),
            scanner,
            last_claim_key,
            target_claim_key,
            force_standalone: false,
            enable_device_locks: false,
            legacy_sources: Vec::new(),
            tone3000_factory: None,
            demo_mode: true,
        }
    }

    #[test]
    fn zero_physical_devices_falls_back_to_standalone_and_renders() {
        let cfg = test_cfg(Arc::new(PortSnapshot::default), None, None);
        let mut shell = CoreShell::new(default_unified_meta());
        let mut app = RigApp::start(cfg, noop_wake());

        run_headless_frames(&mut app, &mut shell, 5);
        assert_eq!(app.active_driver_id(), Some("standalone"));
        let vis = app.visible_controls().unwrap();
        assert!(vis.host_audio_engine);
        assert!(vis.add_remove_blocks);
        assert!(!vis.usb_audio_format);
        assert!(!vis.maintenance);
    }

    #[test]
    fn single_physical_device_auto_opens_with_its_own_capabilities() {
        let ports = PortSnapshot {
            usb: vec![UsbDeviceInfo {
                vid: 0x1111,
                pid: 0x0001,
                serial: Some("SN-A".into()),
                path: "usb-1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let cfg = test_cfg(Arc::new(move || ports.clone()), None, None);
        let mut shell = CoreShell::new(default_unified_meta());
        let mut app = RigApp::start(cfg, noop_wake());

        run_headless_frames(&mut app, &mut shell, 5);
        assert_eq!(app.active_driver_id(), Some("pedal-a"));
        let vis = app.visible_controls().unwrap();
        assert!(!vis.host_audio_engine);
        assert!(!vis.add_remove_blocks);
        assert!(vis.reorder_blocks);
        assert!(vis.presets_sidebar);
    }

    #[test]
    fn two_physical_devices_show_picker_and_target_claim_key_opens_directly() {
        let ports = PortSnapshot {
            usb: vec![
                UsbDeviceInfo {
                    vid: 0x1111,
                    pid: 0x0001,
                    serial: Some("SN-A".into()),
                    path: "usb-1".into(),
                    ..Default::default()
                },
                UsbDeviceInfo {
                    vid: 0x2222,
                    pid: 0x0002,
                    serial: Some("SN-B".into()),
                    path: "usb-2".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let ports_clone = ports.clone();
        let cfg = test_cfg(
            Arc::new(move || ports.clone()),
            Some("pedal-b:SN-B".into()),
            None,
        );
        let mut shell = CoreShell::new(default_unified_meta());
        let mut app = RigApp::start(cfg, noop_wake());

        run_headless_frames(&mut app, &mut shell, 5);
        assert!(app.is_showing_picker());

        // Passing target_claim_key opens pedal-b directly without picker!
        let cfg2 = test_cfg(
            Arc::new(move || ports_clone.clone()),
            None,
            Some("pedal-b:SN-B".into()),
        );
        let mut shell2 = CoreShell::new(default_unified_meta());
        let mut app2 = RigApp::start(cfg2, noop_wake());
        run_headless_frames(&mut app2, &mut shell2, 5);
        assert_eq!(app2.active_driver_id(), Some("pedal-b"));
    }

    #[test]
    fn hotplug_while_on_standalone_surfaces_banner() {
        let live_ports = Arc::new(Mutex::new(PortSnapshot::default()));
        let scanner_ports = Arc::clone(&live_ports);

        let cfg = test_cfg(
            Arc::new(move || scanner_ports.lock().unwrap().clone()),
            None,
            None,
        );
        let mut shell = CoreShell::new(default_unified_meta());
        let mut app = RigApp::start(cfg, noop_wake());

        run_headless_frames(&mut app, &mut shell, 5);
        assert_eq!(app.active_driver_id(), Some("standalone"));
        assert!(app.hotplug_candidate().is_none());

        live_ports.lock().unwrap().usb.push(UsbDeviceInfo {
            vid: 0x1111,
            pid: 0x0001,
            serial: Some("SN-HOT".into()),
            path: "usb-hot".into(),
            ..Default::default()
        });
        app.trigger_scan();
        run_headless_frames(&mut app, &mut shell, 4);

        let hp = app
            .hotplug_candidate()
            .expect("hotplug banner should appear");
        assert_eq!(hp.driver_id, "pedal-a");
    }
}
