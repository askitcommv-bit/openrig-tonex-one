//! Live and offline/demo [`openrig_device::Session`] for ToneX One.
//!
//! - Live mode connects via [`pod_midi::tonex::TonexMidi`], never blocks on `send` or `poll`, and
//!   detaches WinMM MIDI teardown on `close` (meeting `SHUTDOWN_BUDGET` <= 400 ms).
//! - Offline/demo mode simulates all 16 slots, 14-block chain, per-type settings, A/B, undo/redo,
//!   tempo sync, looper, output routing, and UAC2 state in-memory so CI conformance tests and
//!   headless screenshot renders run identically without a physical pedal.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use openrig_audio::{
    BufferPreference, ChannelMix, DualRigBridge, DualRigConfig, LatencyMode, RigAudioProfile,
};
use openrig_device::{
    AbSlot, Capabilities, ConnectionState, DeviceCommand, DeviceEvent, DevicePrompt,
    DevicePromptChoice, DiLooperCmd, DiLooperMode, FootswitchState, HardwareKnobOption,
    HardwareKnobSlot, HardwareKnobTarget, HardwareKnobsState, IoState, LooperCmd, LooperState,
    LooperTrackState, Maintenance, MaintenanceWizard, MeterFrame, ModelRef, OnDeviceMidiQuickSetup,
    OnDeviceMidiRow, OnDeviceMidiState, PcAudioEndpoint, PcMirrorConfig, PcMirrorState,
    PcMirrorTelemetry, PresetBlob, PresetSlot, PresetTable, RigSnapshot, RigState, Session,
    SetlistSummary, SpectrumFrame, StateDelta, Translation, TunerReading, UsbAudioFormat, WakeFn,
    WizardBtnStyle, WizardButton, WizardCardTone, WizardConfirm, WizardFileStrip, WizardStep,
    WizardTone, SPECTRUM_BANDS,
};
use pod_midi::map::{Control as PmControl, MidiMap as PmMidiMap, ANY_CHANNEL};
use pod_midi::quick_setup::QuickSetup;
use pod_midi::tonex::{
    delay_time_ms, fx_is_assignable, knob_builtin_job, knob_ext_label, nam_level_cc_for_db,
    spectrum_byte_to_db, InstalledFirmware, PedalMapEntry, TonexEvent, TonexFxState, TonexKnobMap,
    TonexKnobTarget, TonexMidi, TonexTelemetry, UsbAudioMode, ALL_LOOPS, CC_AB_SLOT_A,
    CC_AB_SLOT_B, CC_BASS,
    CC_BYPASS, CC_COLOR, CC_FREEZE, CC_GAIN, CC_HP_BOOST, CC_INPUT_TRIM, CC_MID, CC_PB_FOCUS,
    CC_ROUTE, CC_STOMP_HOLD_ACT, CC_STOMP_MODE, CC_TRAILS, CC_TREBLE, CC_TUNER, CC_TUNER_HOLD,
    CC_TUNER_MUTE, CC_USB_REAMP, CC_VOLUME, CC_VOL_FOLLOW, FX_CAB1, FX_CAB2, FX_DELAY, FX_MOD,
    FX_NAM1, FX_NAM2, FX_NUM_BLOCKS, FX_PITCH, FX_REVERB, KNOB_BLK_EXT, KNOB_EXT_COUNT,
    KNOB_LAYER_NAMES, KNOB_NAMES, LOOPER_CLEAR_LOOP, LOOPER_CLEAR_SELECTED, LOOPER_HALF,
    LOOPER_LEVEL, LOOPER_PRESS, LOOPER_REVERSE, LOOPER_SELECT, LOOPER_STOP_ALL, LOOPER_STOP_ONE,
    LOOP_MODE_HALF, LOOP_MODE_REVERSE, NUM_SLOTS, TYPE_FW,
};
use pod_midi::tonex_out::{
    self, OutMode, Output as TonexOutput, PARAM_HP_MIX, PARAM_OUT_HP, PARAM_OUT_HP_OWN,
    PARAM_OUT_USB, PARAM_OUT_USB_OWN,
};
use pod_midi::tonex_tempo::{bpm_x10, clamp_bpm, TapCounter, TonexTempoCfg, TonexTempoState};

use crate::caps::{fw_at_least, tonex_capabilities};
use crate::convert::{
    block_cat_and_sub, build_cpu_budget, build_globals, db7_to_linear, encode_catalog_id_for_slot,
    from_device_lane, from_device_out_mode, from_device_split, from_device_tempo,
    fx_cab_mic_to_tonex, fx_eq_ext_to_tonex, fx_lane_to_tonex, fx_mtap_to_tonex,
    fx_state_to_chain, fx_tone_to_tonex, route_byte_to_device, sync_str_to_tonex_tempo,
    translate_snapshot_to_tonex, usb_audio_to_device, GLOBAL_BASS, GLOBAL_GAIN, GLOBAL_HP_BOOST,
    GLOBAL_INPUT_TRIM, GLOBAL_MID, GLOBAL_TREBLE, GLOBAL_VOLUME,
};
use crate::di_looper::DiLooper;
use crate::flash;
use crate::maintenance::{
    FlashJobReq, TonexMaintenance, JOB_FLASH_BACKUP, JOB_FLASH_INSTALL, JOB_FLASH_RESTORE,
    JOB_RAM_BOOT, JOB_RUN_INSTALLED,
};
use crate::setlists::{
    self, ImportedTonex, SlotBackup, TonexSetlistBank, SLOT_PALETTE,
};

const UNDO_LIMIT: usize = 64;
const UNDO_MERGE_WINDOW: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UndoMergeKey {
    FxBlockDrag(u32),
    ParamDrag { block: u32, param: u32 },
    GlobalDrag(u32),
}

#[derive(Clone)]
struct UndoSnap {
    fx: TonexFxState,
    telem: TonexTelemetry,
    input_trim: u8,
    hp_boost: u8,
}

#[derive(Debug, Clone)]
enum PendingPrompt {
    LongIr {
        cab_unit: u8,
        path: String,
    },
    MemoryFull {
        then_load_path: Option<String>,
    },
    DelayCap {
        enable_block: usize,
        shorten: Vec<(usize, u8)>,
    },
    InfoOnly,
}

pub struct TonexSession {
    midi: Option<TonexMidi>,
    sdp_only: bool,
    fw: Option<(u8, u8, u8)>,
    caps: Capabilities,
    state: RigState,
    live_fx: TonexFxState,
    saved_fx: TonexFxState,
    live_telem: TonexTelemetry,
    saved_telem: TonexTelemetry,
    input_trim: u8,
    saved_input_trim: u8,
    hp_boost: u8,
    saved_hp_boost: u8,
    global_usb_out: OutMode,
    global_hp_out: OutMode,
    mix_computer_playback: bool,
    usb_audio_fmt: UsbAudioFormat,
    store_dir: Option<PathBuf>,
    setlists: Vec<TonexSetlistBank>,
    active_setlist: usize,
    device_setlist: Option<usize>,
    slots: Vec<SlotBackup>,
    active_slot: usize,
    ab_slot: AbSlot,
    ab_other: Option<UndoSnap>,
    trails: bool,
    autosave: Option<(bool, bool)>,
    footswitch: FootswitchState,
    test_riff: bool,
    vol_follow_knob: bool,
    auto_level_nam: bool,
    slot_auto_level_nam: [Option<bool>; NUM_SLOTS],
    nam_loudness_db: HashMap<usize, f32>,
    nam_input_dbu: HashMap<usize, f32>,
    asset_notes: HashMap<usize, String>,
    audio_bridge: Option<DualRigBridge>,
    pc_mirror_cfg: PcMirrorConfig,
    pc_audio_lists: Arc<Mutex<(Vec<PcAudioEndpoint>, Vec<PcAudioEndpoint>, bool)>>,
    last_mirror_poll: Instant,
    di_looper: DiLooper,
    di_prev_usb_out: Option<OutMode>,
    last_di_poll: Instant,
    /// Physical pedal knob mode: 0 = Factory, 1 = Global, 2 = Custom (per preset).
    knob_mode: u8,
    saved_knob_mode: u8,
    global_knobs: TonexKnobMap,
    custom_knobs: TonexKnobMap,
    saved_custom_knobs: TonexKnobMap,
    /// On-device flash MIDI map (for standalone USB-host controllers plugged directly into ToneX One).
    pedal_midi_map: PmMidiMap,
    pedal_midi_hw_rows: Option<Vec<PedalMapEntry>>,
    pedal_midi_pulling: Option<Vec<PedalMapEntry>>,
    /// Long-IR (2048-sample) tracking on Cab 1 + pending modal prompt.
    cab1_long_ir: bool,
    cab1_ir_path: Option<String>,
    active_prompt: Option<(DevicePrompt, PendingPrompt)>,
    undo: VecDeque<UndoSnap>,
    redo: Vec<UndoSnap>,
    last_undo_merge: Option<(UndoMergeKey, Instant)>,
    type_mem: HashMap<(usize, u8), [u8; 4]>,
    unsaved_types: HashMap<usize, Vec<String>>,
    asset_names: HashMap<usize, String>,
    asset_paths: HashMap<usize, String>,
    tap_counter: TapCounter,
    boot_instant: Instant,
    events_tx: Sender<DeviceEvent>,
    events_rx: Receiver<DeviceEvent>,
    flash_req_rx: Receiver<FlashJobReq>,
    flash_return_tx: Sender<Option<TonexMidi>>,
    flash_return_rx: Receiver<Option<TonexMidi>>,
    maintenance: TonexMaintenance,
    wake: WakeFn,
    last_spectrum_keepalive: Option<(u8, Instant)>,
    demo_spectrum_tick: Instant,
    last_ping: Instant,
    hw_in_peak: f32,
    hw_out_peak: f32,
    comp_meters: [pod_midi::tonex_comp::CompMeter; 10],
    stomp_lock_mask: u16,
    looper_state: Option<LooperState>,
    /// Active sequential 16-slot pull from hardware: `(next_slot, pulled_count, asked_at)`.
    pull_all: Option<(u8, u8, Instant)>,
    /// Waiting for hardware to report the initial / newly selected slot's FX state so `saved_fx`
    /// snaps to the pedal's real stored preset instead of flagging a false "Unsaved" diff.
    awaiting_fx_baseline: bool,
    /// Waiting for hardware to report the initial / newly selected slot's telemetry baseline.
    awaiting_telem_baseline: bool,
    /// Boot source reported by firmware v1.2.13+ (`Some(true)` = flash, `Some(false)` = RAM).
    fw_from_flash: Option<bool>,
    /// Whether the firmware currently installed in flash matches what is running (v1.2.14+).
    fw_installed: Option<InstalledFirmware>,
    /// Newest verified stock backup `.bin` found or created under `backups/`.
    verified_backup_path: Option<PathBuf>,
    /// Optional inline callout message for Step 1 / 2 / 3 in the Firmware Wizard.
    fw_step_callout: HashMap<u8, (WizardTone, String)>,
}

impl TonexSession {
    /// Open a live hardware ToneX One session over USB MIDI (`TonexMidi::connect`).
    /// Must be called on a background worker thread (AGENTS rule 5).
    pub fn connect_live(wake: WakeFn, editor_name: &str) -> Result<Self> {
        Self::connect_live_with_storage(wake, editor_name, None)
    }

    pub fn connect_live_with_storage(
        wake: WakeFn,
        editor_name: &str,
        store_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let waker_midi = Arc::clone(&wake);
        let mut midi = TonexMidi::connect(waker_midi, editor_name)?;
        midi.set_firmware(Some(tonex_sdp::BUNDLED_FW_VER));
        let _ = midi.ping();
        let _ = midi.request_presets();
        let _ = midi.request_params();
        let _ = midi.request_fx_state();
        let _ = midi.request_usb_audio();
        let _ = midi.request_installed_match();

        let mut sess = Self::build_base(
            Some(midi),
            Some(tonex_sdp::BUNDLED_FW_VER),
            false,
            store_dir,
            wake,
        );
        sess.state.connection = ConnectionState::Connected {
            firmware: Some(tonex_sdp::BUNDLED_FW_VERSION.into()),
        };
        Ok(sess)
    }

    /// Open a maintenance-only session when the pedal is detected in NXP SDP Loader Mode.
    pub fn connect_sdp_only(wake: WakeFn) -> Self {
        let mut sess = Self::build_base(None, None, true, None, wake);
        sess.state.connection = ConnectionState::Connected {
            firmware: Some("NXP SDP Loader".into()),
        };
        sess
    }

    /// Build a deterministic offline/demo session for headless UI previews and CI conformance tests.
    pub fn new_offline(fw: (u8, u8, u8), wake: WakeFn) -> Self {
        let mut sess = Self::build_base(None, Some(fw), false, None, wake);
        sess.state.connection = ConnectionState::Connected {
            firmware: Some(format!("v{}.{}.{} (demo)", fw.0, fw.1, fw.2)),
        };
        sess
    }

    fn build_base(
        midi: Option<TonexMidi>,
        fw: Option<(u8, u8, u8)>,
        sdp_only: bool,
        store_dir: Option<PathBuf>,
        wake: WakeFn,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let (flash_req_tx, flash_req_rx) = mpsc::channel();
        let (flash_return_tx, flash_return_rx) = mpsc::channel();
        let maintenance = TonexMaintenance::new(events_tx.clone(), flash_req_tx, Arc::clone(&wake));
        let caps = tonex_capabilities(fw, sdp_only);

        let (setlists, active_setlist) = store_dir
            .as_deref()
            .and_then(|d| setlists::load_banks(d, fw))
            .unwrap_or_else(|| {
                let mut my_bank = setlists::showcase_bank(fw);
                my_bank.name = "My Pedal".into();
                let showcase = setlists::showcase_bank(fw);
                (vec![my_bank, showcase], 0)
            });
        let slots = setlists[active_setlist].slots.clone();
        let live_fx = slots[0].fx;
        let saved_fx = slots[0].fx;
        let live_telem = slots[0].telem;
        let saved_telem = slots[0].telem;

        let mut fs_modes = vec![
            "A/B Dual".into(),
            "Stomp Bypass".into(),
            "Extended Cycle".into(),
        ];
        if fw.is_none_or(|v| v >= (1, 3, 20)) {
            fs_modes.push("Looper".into());
        }
        if fw.is_none_or(|v| v >= (1, 3, 27)) {
            fs_modes.push("Pedalboard".into());
        }
        let footswitch = FootswitchState {
            mode: 0,
            modes: fs_modes,
            ab_slot_a: 0,
            ab_slot_b: 1,
            cycle_count: 4,
            cycle_slots: (0..NUM_SLOTS as u16).collect(),
            cycle_led_mode: 1,
            cycle_bank_colors: [0, 1, 2, 3],
            pedalboard_focus: Some(FX_NAM1 as u32),
            hold_action: 0,
            tuner_mute: true,
        };

        let has_looper = caps.live.looper.is_some();
        let has_hw = midi.is_some();
        let pc_mirror_cfg: PcMirrorConfig = store_dir
            .as_deref()
            .and_then(|d| std::fs::read_to_string(d.join("audio_monitor.json")).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let audio_bridge = if !sdp_only && store_dir.is_some() {
            Some(DualRigBridge::start(
                RigAudioProfile::tonex_one(),
                pc_mirror_to_dual(&pc_mirror_cfg),
            ))
        } else {
            None
        };
        let pc_audio_lists = Arc::new(Mutex::new((Vec::new(), Vec::new(), false)));
        if !sdp_only && store_dir.is_some() {
            spawn_audio_device_scan(Arc::clone(&pc_audio_lists), Arc::clone(&wake));
        }
        let di_looper = if !sdp_only && store_dir.is_some() {
            DiLooper::start(store_dir.as_deref())
        } else {
            DiLooper::new_offline_demo()
        };
        let pedal_midi_map: PmMidiMap = store_dir
            .as_deref()
            .and_then(|d| std::fs::read_to_string(d.join("pedal_midi_map.json")).ok())
            .and_then(|s| PmMidiMap::from_json(&s))
            .unwrap_or_default();
        let verified_backup_path = store_dir
            .as_deref()
            .and_then(|d| flash::find_latest_verified_backup(&d.join("backups")));
        let mut sess = Self {
            midi,
            sdp_only,
            fw,
            caps,
            state: RigState::default(),
            live_fx,
            saved_fx,
            live_telem,
            saved_telem,
            input_trim: 64,
            saved_input_trim: 64,
            hp_boost: 0,
            saved_hp_boost: 0,
            global_usb_out: OutMode::StereoAmp,
            global_hp_out: OutMode::StereoAmp,
            mix_computer_playback: true,
            usb_audio_fmt: UsbAudioFormat {
                high_speed_24bit: true,
                active_description: "24-bit · High-Speed (UAC2)".into(),
            },
            store_dir,
            setlists,
            active_setlist,
            device_setlist: Some(active_setlist),
            slots,
            active_slot: 0,
            ab_slot: AbSlot::A,
            ab_other: None,
            trails: true,
            autosave: Some((false, has_hw || !sdp_only)),
            footswitch,
            test_riff: false,
            vol_follow_knob: true,
            auto_level_nam: true,
            slot_auto_level_nam: [None; NUM_SLOTS],
            nam_loudness_db: HashMap::new(),
            nam_input_dbu: HashMap::new(),
            asset_notes: HashMap::new(),
            audio_bridge,
            pc_mirror_cfg,
            pc_audio_lists,
            last_mirror_poll: Instant::now(),
            di_looper,
            di_prev_usb_out: None,
            last_di_poll: Instant::now(),
            knob_mode: 0,
            saved_knob_mode: 0,
            global_knobs: TonexKnobMap::default(),
            custom_knobs: TonexKnobMap::default(),
            saved_custom_knobs: TonexKnobMap::default(),
            pedal_midi_map,
            pedal_midi_hw_rows: None,
            pedal_midi_pulling: None,
            cab1_long_ir: false,
            cab1_ir_path: None,
            active_prompt: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            last_undo_merge: None,
            type_mem: HashMap::new(),
            unsaved_types: HashMap::new(),
            asset_names: HashMap::new(),
            asset_paths: HashMap::new(),
            tap_counter: TapCounter::default(),
            boot_instant: Instant::now(),
            events_tx,
            events_rx,
            flash_req_rx,
            flash_return_tx,
            flash_return_rx,
            maintenance,
            wake,
            last_spectrum_keepalive: None,
            demo_spectrum_tick: Instant::now(),
            last_ping: Instant::now(),
            hw_in_peak: 0.0,
            hw_out_peak: 0.0,
            comp_meters: Default::default(),
            stomp_lock_mask: 0,
            looper_state: has_looper.then(LooperState::default),
            pull_all: None,
            awaiting_fx_baseline: has_hw,
            awaiting_telem_baseline: has_hw,
            fw_from_flash: None,
            fw_installed: None,
            verified_backup_path,
            fw_step_callout: HashMap::new(),
        };
        sess.load_active_slot_assets();
        sess.rebuild_rig_state();
        sess
    }

    fn load_active_slot_assets(&mut self) {
        for (i, s) in self.slots.iter().enumerate().take(NUM_SLOTS) {
            self.slot_auto_level_nam[i] = s.auto_level_nam;
        }
        if let Some(s) = self.slots.get(self.active_slot) {
            self.asset_names = s.asset_names.clone();
            self.asset_paths = s.asset_paths.clone();
            self.asset_notes = s.asset_notes.clone();
            self.nam_loudness_db = s.nam_loudness_db.clone();
            self.nam_input_dbu = s.nam_input_dbu.clone();
            self.cab1_long_ir = s.cab1_ir_long;
            self.cab1_ir_path = s.asset_paths.get(&FX_CAB1).cloned();
        } else {
            self.asset_names.clear();
            self.asset_paths.clear();
            self.asset_notes.clear();
            self.nam_loudness_db.clear();
            self.nam_input_dbu.clear();
            self.cab1_long_ir = false;
            self.cab1_ir_path = None;
        }
    }

    fn save_active_slot_assets(&mut self) {
        if let Some(s) = self.slots.get_mut(self.active_slot) {
            s.asset_names = self.asset_names.clone();
            s.asset_paths = self.asset_paths.clone();
            s.asset_notes = self.asset_notes.clone();
            s.nam_loudness_db = self.nam_loudness_db.clone();
            s.nam_input_dbu = self.nam_input_dbu.clone();
            s.cab1_ir_long = self.cab1_long_ir;
            s.auto_level_nam = self
                .slot_auto_level_nam
                .get(self.active_slot)
                .copied()
                .flatten();
        }
    }

    fn sync_active_bank_and_persist(&mut self) {
        if let Some(bank) = self.setlists.get_mut(self.active_setlist) {
            bank.slots = self.slots.clone();
        }
        if let Some(dir) = &self.store_dir {
            let _ = setlists::save_banks(dir, &self.setlists, self.active_setlist);
        }
    }

    fn emit(&self, ev: DeviceEvent) {
        let _ = self.events_tx.send(ev);
        (self.wake)();
    }

    fn push_undo(&mut self) {
        if self.undo.len() >= UNDO_LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(UndoSnap {
            fx: self.live_fx,
            telem: self.live_telem,
            input_trim: self.input_trim,
            hp_boost: self.hp_boost,
        });
        self.redo.clear();
        self.last_undo_merge = None;
    }

    /// Coalesce continuous fader/slider drags on the same control into ONE undo snapshot.
    fn push_undo_merged(&mut self, key: UndoMergeKey) {
        let now = Instant::now();
        if let Some((prev, at)) = self.last_undo_merge {
            if prev == key && now.saturating_duration_since(at) < UNDO_MERGE_WINDOW {
                self.last_undo_merge = Some((key, now));
                return;
            }
        }
        self.push_undo();
        self.last_undo_merge = Some((key, now));
    }

    fn preset_auto_level_nam(&self) -> bool {
        self.slot_auto_level_nam
            .get(self.active_slot)
            .copied()
            .flatten()
            .unwrap_or(self.auto_level_nam)
    }

    fn is_foh_amp_split(&self) -> bool {
        let sp = &self.live_fx.split;
        sp.enabled
            && self.live_fx.blocks[FX_CAB1].enabled
            && self.live_fx.lanes[FX_CAB1] == 1
            && !self.live_fx.blocks[FX_CAB2].enabled
            && sp.pan_a <= 20
            && sp.pan_b >= 108
    }

    fn rebuild_nam_note(&mut self, blk: usize) {
        let auto_on = self.preset_auto_level_nam();
        let lufs = self.nam_loudness_db.get(&blk).copied();
        let dbu = self.nam_input_dbu.get(&blk).copied();
        let mut parts = Vec::new();
        if let Some(l) = lufs {
            parts.push(format!("Loudness {l:.1} dB"));
            if auto_on {
                let (_, applied_db) = nam_level_cc_for_db((-18.0 - l).clamp(-9.0, 9.0));
                parts.push(format!("Auto-Match {applied_db:+.1} dB"));
            }
        }
        if let Some(c) = dbu {
            parts.push(format!("Cal {c:+.1} dBu"));
        }
        if parts.is_empty() {
            self.asset_notes.remove(&blk);
        } else {
            self.asset_notes.insert(blk, parts.join(" · "));
        }
    }

    fn build_pc_mirror_state(&self) -> Option<PcMirrorState> {
        if !self.caps.audio.pc_mirror_reamp {
            return None;
        }
        let (outputs, inputs) = self
            .pc_audio_lists
            .lock()
            .map(|g| (g.0.clone(), g.1.clone()))
            .unwrap_or_default();
        let telemetry = if let Some(br) = &self.audio_bridge {
            let t = br.telemetry();
            PcMirrorTelemetry {
                monitor_active: t.monitor.active,
                monitor_peak: t.monitor.peak,
                monitor_summary: if t.monitor.active {
                    t.monitor.summary_line()
                } else {
                    String::new()
                },
                monitor_is_bt: t.monitor.destination_is_bluetooth,
                input_send_active: t.input_send.active,
                input_send_summary: if t.input_send.active {
                    t.input_send.summary_line()
                } else {
                    String::new()
                },
                monitor_status_note: t.monitor.status_note,
                input_send_status_note: t.input_send.status_note,
            }
        } else {
            PcMirrorTelemetry::default()
        };
        Some(PcMirrorState {
            rig_name: "ToneX".into(),
            show_reamp_send: true,
            show_engine_controls: true,
            config: self.pc_mirror_cfg.clone(),
            telemetry,
            outputs,
            inputs,
        })
    }

    fn effective_knobs(&self) -> TonexKnobMap {
        match self.knob_mode {
            1 => self.global_knobs,
            2 => self.custom_knobs,
            _ => TonexKnobMap::default(),
        }
    }

    fn push_effective_knobs_to_pedal(&mut self) {
        let wire = self.effective_knobs().to_wire();
        if let Some(midi) = &mut self.midi {
            let _ = midi.set_knob_map(0x7F, &wire);
        }
    }

    fn build_hardware_knobs_state(&self) -> Option<HardwareKnobsState> {
        if self.sdp_only {
            return None;
        }
        let main_knob_ok = self.fw.is_none_or(|v| v >= (1, 3, 10));
        let map = self.effective_knobs();
        let mut options = Vec::new();
        for &raw_b in &self.live_fx.order {
            let blk = raw_b as usize;
            if blk >= FX_NUM_BLOCKS {
                continue;
            }
            let (cat, sub) = block_cat_and_sub(blk, self.live_fx.blocks[blk].model);
            let group = pod_midi::tonex_models::category_name(cat)
                .unwrap_or("FX")
                .to_string();
            let cid = pod_midi::tonex_models::catalog_id(cat, sub);
            let spec = cid.and_then(openrig_fx::catalog::model);
            for pidx in 0..4usize {
                if spec.and_then(|m| m.params.get(pidx)).is_some_and(|p| p.hidden) {
                    continue;
                }
                let lbl = spec
                    .and_then(|m| m.params.get(pidx))
                    .map(|p| p.label.to_string())
                    .unwrap_or_else(|| format!("Param {}", pidx + 1));
                options.push(HardwareKnobOption {
                    group: group.clone(),
                    block: blk as u8,
                    param: pidx as u8,
                    label: lbl,
                });
            }
        }
        for pidx in 0..KNOB_EXT_COUNT {
            options.push(HardwareKnobOption {
                group: "Extended (Output · Split · Mics · EQ)".into(),
                block: KNOB_BLK_EXT,
                param: pidx,
                label: knob_ext_label(pidx).to_string(),
            });
        }

        let target_label = |t: TonexKnobTarget| -> String {
            if t.block == KNOB_BLK_EXT {
                return knob_ext_label(t.pidx).to_string();
            }
            options
                .iter()
                .find(|o| o.block == t.block && o.param == t.pidx)
                .map(|o| format!("{} · {}", o.group, o.label))
                .unwrap_or_else(|| format!("Block {} · Param {}", t.block, t.pidx + 1))
        };

        let mut slots = Vec::with_capacity(8);
        for layer in 0..2usize {
            for knob in [3usize, 0, 1, 2] {
                let name = if layer == 0 && knob == 3 {
                    "Main knob".to_string()
                } else {
                    format!("{} {}", KNOB_LAYER_NAMES[layer], KNOB_NAMES[knob])
                };
                let badge = if layer == 0 && knob == 3 {
                    "Main".to_string()
                } else {
                    format!("{}·{}", KNOB_LAYER_NAMES[layer], KNOB_NAMES[knob])
                };
                let assigned = map.layers[layer][knob].map(|t| HardwareKnobTarget {
                    block: t.block,
                    param: t.pidx,
                    label: target_label(t),
                });
                let enabled = main_knob_ok || knob != 3;
                slots.push(HardwareKnobSlot {
                    layer: layer as u8,
                    knob: knob as u8,
                    layer_name: KNOB_LAYER_NAMES[layer].to_string(),
                    name,
                    badge,
                    builtin_job: knob_builtin_job(layer, knob, self.fw).to_string(),
                    assigned,
                    enabled,
                    disabled_hint: (!enabled).then(|| {
                        "Main knob and ALT Main reassignment requires firmware v1.3.10+".into()
                    }),
                });
            }
        }
        let dirty = self.knob_mode != self.saved_knob_mode
            || (self.knob_mode == 2 && self.custom_knobs != self.saved_custom_knobs);
        Some(HardwareKnobsState {
            mode: self.knob_mode,
            modes: vec!["Factory".into(), "Global".into(), "Custom".into()],
            global_users: 1,
            dirty,
            slots,
            options,
        })
    }

    fn build_on_device_midi_state(&self) -> Option<OnDeviceMidiState> {
        let cap = self.caps.control.on_device_midi_map?;
        let rows: Vec<OnDeviceMidiRow> = if let Some(hw) = &self.pedal_midi_hw_rows {
            hw.iter()
                .enumerate()
                .map(|(i, e)| OnDeviceMidiRow {
                    index: i,
                    trigger_label: format_pedal_entry_trigger(e),
                    action_label: format_pedal_entry_action(e),
                })
                .collect()
        } else {
            self.pedal_midi_map
                .mappings
                .iter()
                .enumerate()
                .map(|(i, m)| OnDeviceMidiRow {
                    index: i,
                    trigger_label: format_pm_control(m.control),
                    action_label: m.target.label(),
                })
                .collect()
        };
        let mut quick_setups = vec![
            OnDeviceMidiQuickSetup {
                id: "pc_0_15".into(),
                label: "Map presets to Program Change 0-15".into(),
                detail: QuickSetup::PresetsOnProgramChange.detail().join("\n"),
            },
        ];
        if cap.max_entries >= 128 {
            quick_setups.push(OnDeviceMidiQuickSetup {
                id: "pc_0_127".into(),
                label: QuickSetup::PresetsOnProgramChange128.label().into(),
                detail: QuickSetup::PresetsOnProgramChange128.detail().join("\n"),
            });
        }
        quick_setups.push(OnDeviceMidiQuickSetup {
            id: "classic_cc".into(),
            label: "Restore classic CC chart (CC 14-36)".into(),
            detail: QuickSetup::ClassicCcChart.detail().join("\n"),
        });
        Some(OnDeviceMidiState {
            used: rows.len(),
            max: cap.max_entries as usize,
            rows,
            quick_setups,
        })
    }

    fn persist_pedal_midi_map(&self) {
        if let Some(dir) = &self.store_dir {
            let _ = std::fs::create_dir_all(dir);
            let json = self.pedal_midi_map.to_json();
            let _ = std::fs::write(dir.join("pedal_midi_map.json"), json);
        }
    }

    fn check_fx_category_limit(&self, changing_blk: usize, new_eff: usize, new_sub: u8) -> Option<String> {
        let (max_allowed, label, mod1_pool_only) = match new_eff {
            FX_DELAY => (2usize, "delays", false),
            FX_REVERB => (2, "reverbs", false),
            FX_PITCH => (2, "pitch blocks", false),
            FX_MOD if pod_midi::tonex::mod1_uses_pool(new_sub) => (pod_midi::tonex::MOD1_POOL_LIMIT, "Mod 1 chorus/flanger/vibrato blocks", true),
            _ => return None,
        };
        let cur_count = (0..FX_NUM_BLOCKS)
            .filter(|&b| {
                b != changing_blk
                    && pod_midi::tonex::fx_effective_block(b, self.live_fx.blocks[b].model) == new_eff
                    && (!mod1_pool_only || pod_midi::tonex::mod1_uses_pool(pod_midi::tonex::fx_sub_model(b, self.live_fx.blocks[b].model)))
            })
            .count();
        if cur_count >= max_allowed {
            Some(format!(
                "This preset already has {max_allowed} {label}. ToneX One supports at most {max_allowed} simultaneously.",
            ))
        } else {
            None
        }
    }

    fn upload_ir_resolved(&mut self, blk: usize, path: &str, use_long: bool) -> Result<()> {
        let unit = if blk == FX_CAB2 { 1u8 } else { 0u8 };
        let ir = pod_midi::tonex::extract_wav_ir_full(Path::new(path))?;
        let name = ir.name.clone();
        if use_long {
            if let Some((pcm_long, scale_long)) = &ir.long {
                if let Some(midi) = &mut self.midi {
                    midi.upload_ir_long(self.active_slot as u8, &name, pcm_long, *scale_long, false)?;
                }
                self.live_fx.blocks[FX_CAB1].model = 0;
                self.live_fx.blocks[FX_CAB1].enabled = true;
                self.live_fx.cab1_ir_ready = true;
                self.live_fx.blocks[FX_CAB2].enabled = false;
                self.cab1_long_ir = true;
                self.cab1_ir_path = Some(path.to_string());
                self.asset_names.insert(FX_CAB1, name.clone());
                self.asset_paths.insert(FX_CAB1, path.to_string());
                self.save_active_slot_assets();
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(format!(
                    "Loaded 2048-sample long IR '{name}' into Cab 1 (Cab 2 turned off)"
                )));
                self.emit(DeviceEvent::StateChanged(StateDelta::Chain));
                return Ok(());
            }
        }
        if let Some(midi) = &mut self.midi {
            midi.upload_ir_unit(
                self.active_slot as u8,
                unit,
                &name,
                &ir.short,
                ir.short_scale,
                false,
            )?;
        }
        self.live_fx.blocks[blk].model = 0;
        self.live_fx.blocks[blk].enabled = true;
        if unit == 0 {
            self.live_fx.cab1_ir_ready = true;
            self.cab1_long_ir = false;
            self.cab1_ir_path = Some(path.to_string());
        } else {
            self.live_fx.cab2_ir_ready = true;
        }
        self.asset_names.insert(blk, name.clone());
        self.asset_paths.insert(blk, path.to_string());
        self.save_active_slot_assets();
        self.sync_active_bank_and_persist();
        self.rebuild_rig_state();
        self.emit(DeviceEvent::Notice(format!("Loaded Cab IR '{name}' (1024 samples)")));
        self.emit(DeviceEvent::StateChanged(StateDelta::Block(blk as u32)));
        Ok(())
    }

    fn rebuild_rig_state(&mut self) {
        if self.sdp_only {
            self.state.presets = PresetTable::default();
            self.state.chain.blocks.clear();
            self.state.globals.clear();
            self.state.cpu = None;
            self.state.io = IoState::default();
            self.state.maintenance_wizard = Some(self.build_firmware_wizard());
            return;
        }

        let chain = fx_state_to_chain(
            &self.live_fx,
            &self.saved_fx,
            &self.asset_names,
            &self.asset_paths,
            &self.asset_notes,
            &self.unsaved_types,
            self.stomp_lock_mask,
        );
        let globals = build_globals(
            &self.live_telem,
            &self.saved_telem,
            self.input_trim,
            self.saved_input_trim,
            self.hp_boost,
            self.saved_hp_boost,
        );
        let dirty_active = if self.awaiting_fx_baseline || self.awaiting_telem_baseline {
            false
        } else {
            chain.blocks.iter().any(|b| b.is_dirty()) || globals.iter().any(|g| g.is_dirty())
        };

        let preset_slots = self
            .slots
            .iter()
            .enumerate()
            .map(|(i, s)| PresetSlot {
                index: i as u16,
                name: s.name.clone(),
                empty: s.empty,
                color: Some(SLOT_PALETTE[(s.color_idx as usize) % SLOT_PALETTE.len()]),
                notes: s.notes.clone(),
                dirty: i == self.active_slot && dirty_active,
            })
            .collect();

        let active_sl_name = self
            .setlists
            .get(self.active_setlist)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "ToneX One".into());
        let setlist_summaries: Vec<SetlistSummary> = self
            .setlists
            .iter()
            .enumerate()
            .map(|(i, sl)| SetlistSummary {
                name: sl.name.clone(),
                preset_count: sl.slots.iter().filter(|s| !s.empty).count() as u16,
                on_device: self.device_setlist == Some(i),
            })
            .collect();

        self.state.presets = PresetTable {
            setlist_name: Some(active_sl_name),
            setlists: setlist_summaries,
            active_setlist: self.active_setlist,
            device_setlist: self.device_setlist,
            factory_setlist_name: Some("Showcase".into()),
            active_index: self.active_slot as u16,
            slots: preset_slots,
        };
        self.state.chain = chain;
        self.state.globals = globals;
        self.state.bypass = self.live_telem.bypass;
        self.state.ab_slot = self.ab_slot;
        self.state.ab_active = self.ab_other.is_some();
        self.state.trails = Some(self.trails);
        self.state.autosave = self.autosave;
        self.state.footswitch = self
            .caps
            .control
            .footswitch_config
            .then(|| self.footswitch.clone());
        self.state.hardware_knobs = self.build_hardware_knobs_state();
        self.state.on_device_midi = self.build_on_device_midi_state();
        self.state.prompt = self.active_prompt.as_ref().map(|(p, _)| p.clone());
        self.state.test_riff = self.test_riff;
        self.state.auto_level_nam = Some(self.preset_auto_level_nam());
        self.state.undo_label = (!self.undo.is_empty()).then(|| "Last edit".into());
        self.state.redo_label = (!self.redo.is_empty()).then(|| "Next edit".into());
        self.state.tempo_bpm = self.live_fx.tempo.as_ref().map(|t| t.bpm());
        let live_cpu = if self.midi.is_some() {
            Some(self.live_telem.cpu_pct)
        } else {
            None
        };
        self.state.cpu = Some(build_cpu_budget(&self.live_fx, live_cpu, self.midi.is_none()));
        self.state.io = IoState {
            audio_engine: None,
            output_routing: self.caps.audio.output_routing.then(|| {
                route_byte_to_device(
                    self.live_telem.route_mode,
                    self.global_usb_out,
                    self.global_hp_out,
                    self.mix_computer_playback,
                )
            }),
            usb_audio_format: self
                .caps
                .audio
                .usb_audio_format
                .then(|| self.usb_audio_fmt.clone()),
            has_test_riff: true,
            vol_follow_knob: Some(self.vol_follow_knob),
            foh_amp_split_active: self.is_foh_amp_split(),
            pc_mirror: self.build_pc_mirror_state(),
            di_looper: Some(self.di_looper.snapshot()),
        };
        self.state.looper = self.looper_state.clone();
        self.state.maintenance_wizard = Some(self.build_firmware_wizard());
    }

    fn backups_dir(&self) -> PathBuf {
        self.store_dir
            .as_ref()
            .map(|d| d.join("backups"))
            .unwrap_or_else(|| std::env::temp_dir().join("openrig_tonex_backups"))
    }

    fn build_firmware_wizard(&self) -> MaintenanceWizard {
        let bundled = tonex_sdp::BUNDLED_FW_VERSION;
        let bundled_ver = tonex_sdp::BUNDLED_FW_VER;
        let live_midi = self.midi.is_some();
        let demo_connected = !self.sdp_only && !live_midi && self.fw.is_some();
        let connected = live_midi || demo_connected;
        let fw_cur = self.fw;
        let fw_ready = connected && fw_cur == Some(bundled_ver);
        let fw_newer = connected && fw_cur.is_some_and(|v| v > bundled_ver);
        let needs_update = connected && fw_cur.is_some_and(|v| v < bundled_ver);
        let fw_label = fw_cur
            .map(|(a, b, c)| format!("v{a}.{b}.{c}"))
            .unwrap_or_else(|| "older".into());
        let has_backup = self.verified_backup_path.is_some();
        let installed_same = self.fw_installed == Some(InstalledFirmware::Same);
        let already_installed = self.fw_from_flash == Some(true) || installed_same;
        let openrig_installed = matches!(
            self.fw_installed,
            Some(InstalledFirmware::Same | InstalledFirmware::Different)
        ) || self.fw_from_flash == Some(true);

        // --- Top Status Banner ---
        let status_pill = if !connected {
            None
        } else {
            match (self.fw_from_flash, self.fw_installed) {
                (Some(true), _) => Some(("INSTALLED ON FLASH".into(), WizardTone::Ok)),
                (Some(false), Some(InstalledFirmware::Same)) => {
                    Some((format!("RAM · FLASH: {bundled}"), WizardTone::Ok))
                }
                (Some(false), Some(InstalledFirmware::Different)) => {
                    Some(("RAM · FLASH: OTHER VER".into(), WizardTone::Warn))
                }
                (Some(false), Some(InstalledFirmware::NotInstalled)) => {
                    Some(("RAM · FLASH: STOCK".into(), WizardTone::Cyan))
                }
                (Some(false), _) => Some(("RUNNING FROM RAM".into(), WizardTone::Cyan)),
                (None, _) => None,
            }
        };

        let (status_tone, status_headline, status_subline) = if fw_ready {
            (WizardTone::Ok, format!("OpenRig {fw_label} connected"), None)
        } else if fw_newer {
            (
                WizardTone::Ok,
                format!("OpenRig {fw_label} connected"),
                Some(format!("Newer than this app's {bundled} - nothing to update.")),
            )
        } else if needs_update {
            (
                WizardTone::Warn,
                format!("OpenRig {fw_label} -> {bundled} update available"),
                Some("Run Step 1 to test in RAM, or install permanently in Step 3.".into()),
            )
        } else if self.sdp_only {
            (
                WizardTone::Cyan,
                "Pedal detected in SDP recovery mode".into(),
                Some("Click Step 1 below to boot OpenRig into RAM.".into()),
            )
        } else {
            (
                WizardTone::Warn,
                "Waiting for ToneX One".into(),
                Some("Unplug USB-C, hold the stomp switch, and plug USB-C back in.".into()),
            )
        };

        // --- Step 1: Test Firmware in RAM ---
        let s1_tone = if fw_ready || fw_newer {
            WizardCardTone::Done
        } else if needs_update {
            WizardCardTone::ActiveWarn
        } else {
            WizardCardTone::ActiveCyan
        };
        let (s1_badge, s1_badge_tone) = if fw_ready {
            ("READY", WizardTone::Ok)
        } else if fw_newer {
            ("NEWER ON PEDAL", WizardTone::Ok)
        } else if needs_update {
            ("UPDATE NEEDED", WizardTone::Warn)
        } else {
            ("ZERO RISK", WizardTone::Cyan)
        };
        let s1_desc = if already_installed {
            "Loads into RAM for testing or reflashing - does not write to flash."
        } else if openrig_installed {
            "Runs in RAM only. Unplugging returns to the installed OpenRig; PC presets stay safe."
        } else {
            "Runs in RAM only. Unplugging returns to stock firmware; PC presets stay safe."
        };
        let s1_can_click = self.sdp_only || connected;
        let s1_btn_lbl = if fw_newer {
            format!("Load this app's older {bundled} in RAM")
        } else if needs_update {
            format!("Load {bundled} in RAM (Required First)")
        } else if fw_ready {
            format!("Reload {bundled} in RAM")
        } else if self.sdp_only {
            format!("Boot {bundled} to RAM")
        } else {
            "Hold Stomp + Plug USB-C to Enable".into()
        };
        let s1_btn_style = if fw_ready || fw_newer {
            WizardBtnStyle::Secondary
        } else if needs_update {
            WizardBtnStyle::PrimaryWarn
        } else {
            WizardBtnStyle::PrimaryCyan
        };
        let s1_extra = if connected && self.fw_from_flash == Some(false) {
            let what = if openrig_installed {
                "installed OpenRig"
            } else {
                "stock firmware"
            };
            Some(WizardButton {
                job_id: JOB_RUN_INSTALLED.into(),
                label: format!("Back to {what}"),
                enabled: live_midi,
                style: WizardBtnStyle::Secondary,
                disabled_hint: None,
                hover_hint: Some(
                    "Leaves the firmware in RAM and restarts the pedal with the firmware in flash, as unplugging would. Nothing is written.".into(),
                ),
                confirm: None,
            })
        } else {
            None
        };

        let step1 = WizardStep {
            number: "1".into(),
            title: "Test Firmware in RAM".into(),
            description: s1_desc.into(),
            badge: s1_badge.into(),
            badge_tone: s1_badge_tone,
            tone: s1_tone,
            connector_done: fw_ready || fw_newer,
            file_strip: None,
            buttons: vec![WizardButton {
                job_id: JOB_RAM_BOOT.into(),
                label: s1_btn_lbl,
                enabled: s1_can_click,
                style: s1_btn_style,
                disabled_hint: Some(
                    "Unplug USB-C, hold the stomp switch, and plug USB-C back in.".into(),
                ),
                hover_hint: None,
                confirm: None,
            }],
            extra_button: s1_extra,
            callout: self.fw_step_callout.get(&1).cloned(),
            progress_job_ids: vec![JOB_RAM_BOOT.into(), JOB_RUN_INSTALLED.into()],
        };

        // --- Step 2: Stock Firmware Backup & Restore ---
        let s2_tone = if has_backup {
            WizardCardTone::Done
        } else if fw_ready {
            WizardCardTone::ActiveWarn
        } else {
            WizardCardTone::Locked
        };
        let (s2_badge, s2_badge_tone) = if has_backup {
            ("VERIFIED", WizardTone::Ok)
        } else {
            ("REQUIRED", WizardTone::Warn)
        };
        let file_strip = if let Some(path) = &self.verified_backup_path {
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("stock_backup.bin")
                .to_string();
            WizardFileStrip {
                verified: true,
                label: fname.clone(),
                monospace: true,
                tone: WizardTone::Muted,
                hover_tip: Some(path.display().to_string()),
                reveal_path: Some(path.display().to_string()),
                import_label: Some("Load...".into()),
                export_label: Some("Save Copy...".into()),
                export_suggested_name: Some(fname),
            }
        } else {
            WizardFileStrip {
                verified: false,
                label: "No local backup yet - run Backup Now or load a saved one.".into(),
                monospace: false,
                tone: WizardTone::Muted,
                hover_tip: None,
                reveal_path: None,
                import_label: Some("Load...".into()),
                export_label: None,
                export_suggested_name: None,
            }
        };

        let restore_confirm = WizardConfirm {
            title: "Confirm Restore Stock Firmware".into(),
            summary: "This writes your verified stock firmware backup back to the pedal's internal QSPI flash.".into(),
            warning_heading: "PROCEED AT YOUR OWN RISK".into(),
            warning_body: "Flashing firmware modifies your pedal's internal memory and may void the manufacturer's warranty. This free open-source software is provided \"AS IS\" without warranty of any kind. To the maximum extent permitted by applicable law, askit.fun / OpenRig and its contributors are not responsible or liable for any hardware damage, bricked device, or data loss.".into(),
            license_note: Some("Independent open-source software (MIT License) - not affiliated with IK Multimedia.".into()),
            checkbox_label: "I understand this is at my own risk and accept full responsibility for my device.".into(),
            confirm_label: "Confirm & Restore".into(),
            confirm_style: WizardBtnStyle::PrimaryWarn,
        };

        let step2 = WizardStep {
            number: "2".into(),
            title: "Stock Firmware Backup".into(),
            description: "Read-only, verified backup so you can restore factory stock firmware anytime.".into(),
            badge: s2_badge.into(),
            badge_tone: s2_badge_tone,
            tone: s2_tone,
            connector_done: has_backup && (fw_ready || fw_newer),
            file_strip: Some(file_strip),
            buttons: vec![
                WizardButton {
                    job_id: JOB_FLASH_BACKUP.into(),
                    label: "Backup Now".into(),
                    enabled: connected,
                    style: if !has_backup && connected {
                        WizardBtnStyle::PrimaryWarn
                    } else {
                        WizardBtnStyle::Secondary
                    },
                    disabled_hint: Some("Connect ToneX One (or complete Step 1) first.".into()),
                    hover_hint: None,
                    confirm: None,
                },
                WizardButton {
                    job_id: JOB_FLASH_RESTORE.into(),
                    label: "Restore Stock".into(),
                    enabled: fw_ready && has_backup,
                    style: WizardBtnStyle::WarmCaution,
                    disabled_hint: Some(if !has_backup {
                        "Create or load a verified stock backup first.".into()
                    } else {
                        format!("Load OpenRig {bundled} in Step 1 first.")
                    }),
                    hover_hint: None,
                    confirm: Some(restore_confirm),
                },
            ],
            extra_button: None,
            callout: self.fw_step_callout.get(&2).cloned(),
            progress_job_ids: vec![JOB_FLASH_BACKUP.into(), JOB_FLASH_RESTORE.into()],
        };

        // --- Step 3: Install OpenRig to Pedal ---
        let s3_tone = if already_installed && fw_ready {
            WizardCardTone::Done
        } else if has_backup && fw_ready {
            WizardCardTone::ActiveCyan
        } else {
            WizardCardTone::Locked
        };
        let (s3_badge, s3_badge_tone) = if already_installed && fw_ready {
            ("INSTALLED", WizardTone::Ok)
        } else if has_backup {
            ("REVERSIBLE", WizardTone::Cyan)
        } else {
            ("LOCKED", WizardTone::Muted)
        };
        let s3_enabled = fw_ready && has_backup;
        let s3_lbl = if !has_backup {
            "Complete Step 2 Backup First".into()
        } else if !fw_ready {
            format!("Complete Step 1 ({bundled}) First")
        } else if already_installed {
            format!("Reinstall OpenRig {bundled}")
        } else if self.fw_installed == Some(InstalledFirmware::Different) {
            format!("Update Flash to OpenRig {bundled}")
        } else {
            format!("Install OpenRig {bundled} to Pedal")
        };
        let install_confirm = WizardConfirm {
            title: format!("Confirm Install OpenRig {bundled}"),
            summary: format!("This writes OpenRig {bundled} and your current 16 slots to the pedal's internal QSPI flash."),
            warning_heading: "PROCEED AT YOUR OWN RISK".into(),
            warning_body: "Flashing firmware modifies your pedal's internal memory and may void the manufacturer's warranty. This free open-source software is provided \"AS IS\" without warranty of any kind. To the maximum extent permitted by applicable law, askit.fun / OpenRig and its contributors are not responsible or liable for any hardware damage, bricked device, or data loss.".into(),
            license_note: Some("Independent open-source software (MIT License) - not affiliated with IK Multimedia.".into()),
            checkbox_label: "I understand this is at my own risk and accept full responsibility for my device.".into(),
            confirm_label: "Confirm & Flash".into(),
            confirm_style: WizardBtnStyle::PrimaryCyan,
        };

        let step3 = WizardStep {
            number: "3".into(),
            title: "Install OpenRig to Pedal".into(),
            description: "Boot standalone without a PC and keep presets on pedal. Reversible anytime via Step 2.".into(),
            badge: s3_badge.into(),
            badge_tone: s3_badge_tone,
            tone: s3_tone,
            connector_done: false,
            file_strip: None,
            buttons: vec![WizardButton {
                job_id: JOB_FLASH_INSTALL.into(),
                label: s3_lbl,
                enabled: s3_enabled,
                style: if already_installed {
                    WizardBtnStyle::Secondary
                } else {
                    WizardBtnStyle::PrimaryCyan
                },
                disabled_hint: Some(if !has_backup {
                    "Complete Step 2 stock backup first to unlock.".into()
                } else {
                    format!("Load OpenRig {bundled} in Step 1 first.")
                }),
                hover_hint: None,
                confirm: Some(install_confirm),
            }],
            extra_button: None,
            callout: self.fw_step_callout.get(&3).cloned(),
            progress_job_ids: vec![JOB_FLASH_INSTALL.into()],
        };

        MaintenanceWizard {
            window_title: format!("OpenRig Firmware ({bundled})"),
            status_tone,
            status_headline,
            status_subline,
            status_pill,
            steps: vec![step1, step2, step3],
            footer_note: format!("Bundled FW {bundled}"),
        }
    }

    fn drain_midi_events(&mut self) {
        // Reclaim TonexMidi when a background flash backup / install / restore thread completes.
        while let Ok(maybe_dev) = self.flash_return_rx.try_recv() {
            if let Some(dev) = maybe_dev {
                self.midi = Some(dev);
                self.awaiting_fx_baseline = true;
                self.awaiting_telem_baseline = true;
                if let Some(m) = &mut self.midi {
                    let _ = m.request_fx_state();
                    let _ = m.request_installed_match();
                }
            }
            self.verified_backup_path = flash::find_latest_verified_backup(&self.backups_dir());
            self.rebuild_rig_state();
            let _ = self.events_tx.send(DeviceEvent::StateChanged(StateDelta::Full));
        }

        // Launch any queued firmware / QSPI flash job on a dedicated worker thread.
        while let Ok(req) = self.flash_req_rx.try_recv() {
            let job_id = match req {
                FlashJobReq::RamBoot => JOB_RAM_BOOT,
                FlashJobReq::Backup => JOB_FLASH_BACKUP,
                FlashJobReq::Install => JOB_FLASH_INSTALL,
                FlashJobReq::Restore => JOB_FLASH_RESTORE,
                FlashJobReq::RunInstalled => JOB_RUN_INSTALLED,
            };
            let running = self.maintenance.running_flag();
            let cancel = self.maintenance.cancel_flag();

            if req == FlashJobReq::RamBoot {
                let mut prev_dev = self.midi.take();
                let tx = self.events_tx.clone();
                let ret_tx = self.flash_return_tx.clone();
                let wake = Arc::clone(&self.wake);
                let id = job_id.to_string();
                let running_bg = Arc::clone(&running);
                let _ = std::thread::Builder::new()
                    .name("tonex-sdp-ram-boot".into())
                    .spawn(move || {
                        if let Some(dev) = prev_dev.take() {
                            let _ = tx.send(DeviceEvent::JobProgress(openrig_device::JobProgress {
                                job_id: id.clone(),
                                stage: "Rebooting pedal into SDP recovery mode...".into(),
                                fraction: Some(0.08),
                                bytes_done: None,
                                bytes_total: None,
                                detail: None,
                            }));
                            (wake)();
                            dev.reboot_to_sdp_and_close();
                            std::thread::sleep(Duration::from_millis(750));
                        }
                        let tx_p = tx.clone();
                        let wake_p = Arc::clone(&wake);
                        let id_p = id.clone();
                        let res = tonex_sdp::boot_ram_firmware_with_timeout(
                            &tonex_sdp::TONEX_ONE_FW,
                            Duration::from_secs(12),
                            &move |frac, stage| {
                                let _ = tx_p.send(DeviceEvent::JobProgress(openrig_device::JobProgress {
                                    job_id: id_p.clone(),
                                    stage: stage.to_string(),
                                    fraction: Some(frac.clamp(0.0, 1.0)),
                                    bytes_done: None,
                                    bytes_total: None,
                                    detail: None,
                                }));
                                (wake_p)();
                            },
                        );
                        let outcome = match res {
                            Ok(hab) => openrig_device::JobOutcome::Succeeded {
                                message: format!(
                                    "Booted OpenRig {} to RAM (HAB 0x{hab:08X}). Waiting for USB MIDI...",
                                    tonex_sdp::BUNDLED_FW_VERSION
                                ),
                                saved_file: None,
                            },
                            Err(e) => openrig_device::JobOutcome::Failed {
                                message: e.to_string(),
                            },
                        };
                        let _ = ret_tx.send(None);
                        running_bg.store(false, std::sync::atomic::Ordering::SeqCst);
                        let _ = tx.send(DeviceEvent::JobFinished { job_id: id, outcome });
                        (wake)();
                    });
                continue;
            }

            if req == FlashJobReq::RunInstalled {
                if let Some(dev) = self.midi.take() {
                    dev.reboot_to_installed_and_close();
                    running.store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ = self.events_tx.send(DeviceEvent::JobFinished {
                        job_id: job_id.into(),
                        outcome: openrig_device::JobOutcome::Succeeded {
                            message: "Restarting ToneX One with installed flash firmware...".into(),
                            saved_file: None,
                        },
                    });
                } else {
                    running.store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ = self.events_tx.send(DeviceEvent::JobFinished {
                        job_id: job_id.into(),
                        outcome: openrig_device::JobOutcome::Failed {
                            message: "No live ToneX One MIDI connection.".into(),
                        },
                    });
                }
                (self.wake)();
                continue;
            }

            let Some(mut dev) = self.midi.take() else {
                running.store(false, std::sync::atomic::Ordering::SeqCst);
                let _ = self.events_tx.send(DeviceEvent::JobFinished {
                    job_id: job_id.into(),
                    outcome: openrig_device::JobOutcome::Failed {
                        message: "No live ToneX One MIDI connection - connect the pedal running Open Firmware (or run Step 1 RAM Boot) first.".into(),
                    },
                });
                (self.wake)();
                continue;
            };
            let backups_dir = self.backups_dir();
            let tx = self.events_tx.clone();
            let ret_tx = self.flash_return_tx.clone();
            let wake = Arc::clone(&self.wake);
            let id = job_id.to_string();

            let running_bg = Arc::clone(&running);
            let spawn_res = std::thread::Builder::new()
                .name(format!("tonex-flash-{job_id}"))
                .spawn(move || {
                    let tx_p = tx.clone();
                    let wake_p = Arc::clone(&wake);
                    let id_p = id.clone();
                    let mut on_prog = move |fp: flash::FlashProgress<'_>| {
                        let _ = tx_p.send(DeviceEvent::JobProgress(openrig_device::JobProgress {
                            job_id: id_p.clone(),
                            stage: fp.stage.to_string(),
                            fraction: Some(fp.fraction.clamp(0.0, 1.0)),
                            bytes_done: fp.bytes_done,
                            bytes_total: fp.bytes_total,
                            detail: Some(fp.detail.to_string()),
                        }));
                        (wake_p)();
                    };

                    let res = match req {
                        FlashJobReq::Backup => {
                            flash::run_backup(&mut dev, &backups_dir, &cancel, &mut on_prog)
                        }
                        FlashJobReq::Install => flash::run_install(&mut dev, &cancel, &mut on_prog),
                        FlashJobReq::Restore => match flash::find_latest_verified_backup(&backups_dir) {
                            Some(bin_path) => {
                                flash::run_restore(&mut dev, &bin_path, &cancel, &mut on_prog)
                            }
                            None => Err(format!(
                                "No verified stock backup found in {}. Run Step 2 (Back Up Stock Flash) first.",
                                backups_dir.display()
                            )),
                        },
                        FlashJobReq::RamBoot | FlashJobReq::RunInstalled => {
                            Err("Handled on dedicated path".into())
                        }
                    };

                    let (outcome, return_dev) = match res {
                        Ok(out) => (
                            openrig_device::JobOutcome::Succeeded {
                                message: out.message,
                                saved_file: out
                                    .saved_file
                                    .map(|p| p.to_string_lossy().into_owned()),
                            },
                            if out.rebooted { None } else { Some(dev) },
                        ),
                        Err(e) => (
                            openrig_device::JobOutcome::Failed { message: e },
                            Some(dev),
                        ),
                    };
                    let _ = ret_tx.send(return_dev);
                    running_bg.store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ = tx.send(DeviceEvent::JobFinished { job_id: id, outcome });
                    (wake)();
                });

            if let Err(e) = spawn_res {
                running.store(false, std::sync::atomic::Ordering::SeqCst);
                let _ = self.events_tx.send(DeviceEvent::JobFinished {
                    job_id: job_id.into(),
                    outcome: openrig_device::JobOutcome::Failed {
                        message: format!("Failed to start flash worker thread: {e}"),
                    },
                });
                (self.wake)();
            }
        }

        // Check if background PC audio device scan finished or PC mirror telemetry updated.
        let mut audio_list_ready = false;
        if let Ok(mut guard) = self.pc_audio_lists.try_lock() {
            if guard.2 {
                guard.2 = false;
                audio_list_ready = true;
            }
        }
        if audio_list_ready {
            self.state.io.pc_mirror = self.build_pc_mirror_state();
            let _ = self.events_tx.send(DeviceEvent::StateChanged(StateDelta::Io));
        } else if self.audio_bridge.is_some()
            && (self.pc_mirror_cfg.listen_enabled || self.pc_mirror_cfg.input_send_enabled)
            && self.last_mirror_poll.elapsed() >= Duration::from_millis(200)
        {
            self.last_mirror_poll = Instant::now();
            self.state.io.pc_mirror = self.build_pc_mirror_state();
            if let Some(br) = &self.audio_bridge {
                let (b_in, b_out) = br.peaks();
                if b_in > 0.001 || b_out > 0.001 {
                    self.hw_in_peak = b_in.max(self.hw_in_peak * 0.72);
                    self.hw_out_peak = b_out.max(self.hw_out_peak * 0.72);
                    let _ = self.events_tx.send(DeviceEvent::Meters(MeterFrame {
                        input_peak: [self.hw_in_peak, self.hw_in_peak],
                        output_peak: [self.hw_out_peak, self.hw_out_peak],
                        ..Default::default()
                    }));
                }
            }
        }

        // Update DI Riff Looper live waveform/playhead while active and auto-switch USB Re-Amp on auto-finish.
        if self.di_looper.take_auto_finished_rec() {
            if let Some(midi) = &mut self.midi {
                let _ = midi.set_param(CC_USB_REAMP, 127);
            }
            self.state.io.di_looper = Some(self.di_looper.snapshot());
            let _ = self.events_tx.send(DeviceEvent::StateChanged(StateDelta::Io));
        } else if self.di_looper.mode() != DiLooperMode::Idle
            && self.last_di_poll.elapsed() >= Duration::from_millis(60)
        {
            self.last_di_poll = Instant::now();
            self.state.io.di_looper = Some(self.di_looper.snapshot());
            let _ = self.events_tx.send(DeviceEvent::StateChanged(StateDelta::Io));
        }

        let mut incoming = Vec::new();
        if let Some(midi) = &mut self.midi {
            // Keep the pedal's editor session & 25 fps live meter/tuner stream alive.
            if self.last_ping.elapsed() >= Duration::from_millis(1500) {
                self.last_ping = Instant::now();
                let _ = midi.ping();
            }
            while let Some(ev) = midi.poll() {
                incoming.push(ev);
            }
            if midi.is_stalled() && self.state.connection.is_connected() {
                let offline = ConnectionState::Offline {
                    reason: "USB MIDI connection stalled".into(),
                };
                self.state.connection = offline.clone();
                let _ = self.events_tx.send(DeviceEvent::ConnectionChanged(offline));
            }
        }

        // Refresh live EQ spectrum keepalive every 2s while subscribed (firmware stops after 3s).
        if let Some((blk, at)) = self.last_spectrum_keepalive {
            if self.midi.is_some() {
                if at.elapsed() >= Duration::from_secs(2) {
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.request_spectrum(Some(blk));
                    }
                    self.last_spectrum_keepalive = Some((blk, Instant::now()));
                }
            } else if self.demo_spectrum_tick.elapsed() >= Duration::from_millis(40) {
                // Offline demo mode: synthesize a realistic guitar spectrum shaped by the live EQ
                // so the live In / Out curve can be previewed and screenshot-verified without hardware.
                self.demo_spectrum_tick = Instant::now();
                let t = self.boot_instant.elapsed().as_secs_f32();
                let mut in_db = [-96.0f32; SPECTRUM_BANDS];
                let mut out_db = [-96.0f32; SPECTRUM_BANDS];
                let eq_ext = self
                    .live_fx
                    .eq_ext
                    .as_ref()
                    .map(crate::convert::tonex_eq_ext_to_fx)
                    .unwrap_or_default();
                for k in 0..SPECTRUM_BANDS {
                    let frac = (k as f32 + 0.5) / SPECTRUM_BANDS as f32;
                    let hz = 20.0 * 1000.0f32.powf(frac);
                    // Guitar body resonance (~110-400 Hz) + harmonic roll-off above 4.5 kHz.
                    let body = -22.0
                        - ((hz.ln() - 320.0f32.ln()) / 1.35).powi(2) * 14.0
                        + 3.0 * (t * 2.4 + frac * 11.0).sin()
                        + 1.8 * (t * 4.1 - frac * 17.0).cos();
                    let rolloff = if hz > 4500.0 {
                        -((hz / 4500.0).log2() * 14.0)
                    } else if hz < 75.0 {
                        -((75.0 / hz).log2() * 18.0)
                    } else {
                        0.0
                    };
                    let input_lvl = (body + rolloff).clamp(-90.0, -6.0);
                    in_db[k] = input_lvl;
                    // Approximate EQ gain delta from active bands + level trim.
                    let mut delta_db = (eq_ext.level_cc as f32 - 64.0) * (12.0 / 63.0);
                    for band in &eq_ext.bands {
                        let g = (band.gain_cc as f32 - 64.0) * (12.0 / 63.0);
                        if g.abs() < 0.05 {
                            continue;
                        }
                        let fc = 20.0 * 1000.0f32.powf(band.freq_cc as f32 / 127.0);
                        let oct = (hz / fc).log2();
                        delta_db += g * (-oct * oct * 3.5).exp();
                    }
                    out_db[k] = (input_lvl + delta_db).clamp(-90.0, -2.0);
                }
                let _ = self.events_tx.send(DeviceEvent::Spectrum(SpectrumFrame {
                    block: blk as u32,
                    in_db,
                    out_db,
                }));
            }
        }

        let mut state_dirty = false;
        let mut caps_dirty = false;

        for ev in incoming {
            match ev {
                TonexEvent::Telemetry(t) => {
                    let ver = (t.fw_major, t.fw_minor, t.fw_patch);
                    if let Some(midi) = &mut self.midi {
                        midi.set_firmware(Some(ver));
                    }
                    if self.fw != Some(ver) {
                        self.fw = Some(ver);
                        let new_caps = tonex_capabilities(Some(ver), false);
                        if new_caps != self.caps {
                            self.caps = new_caps;
                            caps_dirty = true;
                        }
                        self.state.connection = ConnectionState::Connected {
                            firmware: Some(format!("v{}.{}.{}", ver.0, ver.1, ver.2)),
                        };
                    }
                    let idx = (t.active_slot as usize).min(NUM_SLOTS - 1);
                    if idx != self.active_slot {
                        self.active_slot = idx;
                        self.load_active_slot_assets();
                        self.awaiting_fx_baseline = true;
                        self.awaiting_telem_baseline = true;
                        self.unsaved_types.clear();
                    }
                    self.live_telem = t;
                    if let Some(from_flash) = t.booted_from_flash {
                        self.fw_from_flash = Some(from_flash);
                    }
                    if self.awaiting_telem_baseline {
                        self.saved_telem = t;
                        self.awaiting_telem_baseline = false;
                    }
                    state_dirty = true;
                }
                TonexEvent::InstalledFirmware(inst) => {
                    self.fw_installed = Some(inst);
                    state_dirty = true;
                }
                TonexEvent::FxState(fx) => {
                    let slot = (fx.slot as usize).min(NUM_SLOTS - 1);
                    let snap_baseline = slot != self.active_slot || self.awaiting_fx_baseline;
                    self.live_fx = fx;
                    if snap_baseline {
                        let slot_changed = slot != self.active_slot;
                        self.active_slot = slot;
                        if slot_changed {
                            self.load_active_slot_assets();
                        }
                        self.saved_fx = fx;
                        self.awaiting_fx_baseline = false;
                        self.unsaved_types.clear();
                        if let Some(s) = self.slots.get_mut(slot) {
                            s.fx = fx;
                        }
                    }
                    state_dirty = true;
                }
                TonexEvent::Presets { active_slot, slots } => {
                    self.active_slot = (active_slot as usize).min(NUM_SLOTS - 1);
                    for (i, entry) in slots.into_iter().enumerate() {
                        if let Some(s) = self.slots.get_mut(i) {
                            if !entry.name.is_empty() {
                                s.name = entry.name;
                            }
                            s.empty = !entry.filled;
                        }
                    }
                    self.load_active_slot_assets();
                    state_dirty = true;
                }
                TonexEvent::SlotState { slot, state } => {
                    let idx = (slot as usize).min(NUM_SLOTS - 1);
                    let filled = state.is_some();
                    if let Some(sp) = state {
                        if let Some(s) = self.slots.get_mut(idx) {
                            s.empty = false;
                            s.color_idx = sp.color_idx;
                            s.fx = sp.fx;
                            s.telem.gain = sp.fx.blocks[FX_NAM1].p[0];
                            s.telem.bass = sp.fx.blocks[pod_midi::tonex::FX_EQ].p[0];
                            s.telem.mid = sp.fx.blocks[pod_midi::tonex::FX_EQ].p[1];
                            s.telem.treble = sp.fx.blocks[pod_midi::tonex::FX_EQ].p[2];
                            s.telem.volume = sp.volume;
                            s.telem.color_idx = sp.color_idx;
                            s.telem.route_mode = sp.route_mode;
                        }
                        if idx == self.active_slot {
                            self.saved_fx = sp.fx;
                            self.saved_telem = self.slots[idx].telem;
                            if self.awaiting_fx_baseline {
                                self.live_fx = sp.fx;
                                self.awaiting_fx_baseline = false;
                            }
                            if self.awaiting_telem_baseline {
                                self.live_telem = self.slots[idx].telem;
                                self.awaiting_telem_baseline = false;
                            }
                        }
                        if fw_at_least(self.fw, TYPE_FW) {
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.request_type_mem(Some(slot));
                            }
                        }
                    } else if let Some(s) = self.slots.get_mut(idx) {
                        s.empty = true;
                    }
                    if let Some((expected, pulled, _)) = self.pull_all {
                        if expected == (slot & 0x0F) {
                            let next_pulled = if filled { pulled + 1 } else { pulled };
                            let next_slot = expected + 1;
                            if (next_slot as usize) < NUM_SLOTS {
                                self.pull_all = Some((next_slot, next_pulled, Instant::now()));
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.request_slot_state(next_slot);
                                }
                            } else {
                                self.pull_all = None;
                                if let Some(s) = self.slots.get(self.active_slot) {
                                    self.live_fx = s.fx;
                                    self.saved_fx = s.fx;
                                    self.live_telem = s.telem;
                                    self.saved_telem = s.telem;
                                }
                                let _ = self.events_tx.send(DeviceEvent::Notice(format!(
                                    "Imported {} from ToneX One",
                                    if next_pulled == 1 {
                                        "1 preset".to_string()
                                    } else {
                                        format!("{next_pulled} presets")
                                    }
                                )));
                            }
                        }
                    }
                    state_dirty = true;
                }
                TonexEvent::SlotSelected(slot) => {
                    self.active_slot = (slot as usize).min(NUM_SLOTS - 1);
                    self.load_active_slot_assets();
                    self.awaiting_fx_baseline = true;
                    self.awaiting_telem_baseline = true;
                    self.unsaved_types.clear();
                    state_dirty = true;
                }
                TonexEvent::SaveAck { slot, ok } => {
                    if ok {
                        self.saved_fx = self.live_fx;
                        self.saved_telem = self.live_telem;
                        self.saved_input_trim = self.input_trim;
                        self.saved_hp_boost = self.hp_boost;
                        self.unsaved_types.clear();
                        let _ = self.events_tx.send(DeviceEvent::Notice(format!(
                            "Saved ToneX One preset {:02}",
                            slot + 1
                        )));
                        state_dirty = true;
                    }
                }
                TonexEvent::ClearAck { slot, status } => {
                    if status == 0 || status == 2 {
                        if let Some(s) = self.slots.get_mut(slot as usize) {
                            s.empty = true;
                        }
                        state_dirty = true;
                    }
                }
                TonexEvent::Meters {
                    in_db7,
                    out_db7,
                    comp,
                    looper,
                    ..
                } => {
                    self.hw_in_peak = db7_to_linear(in_db7).max(self.hw_in_peak * 0.72);
                    self.hw_out_peak = db7_to_linear(out_db7).max(self.hw_out_peak * 0.72);
                    let mut block_gain_db = Vec::new();
                    let mut comp_io_db = None;
                    for (m, &[g, i_b, o_b]) in self.comp_meters.iter_mut().zip(comp.iter()) {
                        m.follow(&pod_midi::tonex_comp::CompMeter::from_wire(g, i_b, o_b));
                    }
                    for blk in 0..FX_NUM_BLOCKS {
                        if let Some(slot_i) = pod_midi::tonex::fx_slot_index(blk) {
                            let m = self.comp_meters[slot_i];
                            if m.in_db.is_some() || m.out_db.is_some() || m.gain_db.abs() > 0.05 {
                                block_gain_db.push((blk as u32, m.gain_db));
                                if let (Some(i), Some(o)) = (m.in_db, m.out_db) {
                                    comp_io_db = Some((i, o));
                                }
                            }
                        }
                    }
                    if let Some(lp) = &mut self.looper_state {
                        for (t, &pk) in lp.tracks.iter_mut().zip(looper.iter()) {
                            t.peak = db7_to_linear(pk).max(t.peak * 0.72);
                        }
                    }
                    let _ = self.events_tx.send(DeviceEvent::Meters(MeterFrame {
                        input_peak: [self.hw_in_peak, self.hw_in_peak],
                        output_peak: [self.hw_out_peak, self.hw_out_peak],
                        block_gain_db,
                        gate_open: Some(self.hw_in_peak > 0.015),
                        comp_io_db,
                        frozen: false,
                    }));
                }
                TonexEvent::LooperState {
                    selected,
                    mem_pct,
                    restart,
                    loops,
                    tone,
                    modes,
                } => {
                    let prev_peaks = self
                        .looper_state
                        .as_ref()
                        .map(|l| [l.tracks[0].peak, l.tracks[1].peak, l.tracks[2].peak])
                        .unwrap_or([0.0; 3]);
                    let mut tracks = [LooperTrackState::default(); 3];
                    for i in 0..3 {
                        let (st, lvl, in_lvl, tenths) = loops[i];
                        let mb = modes.map(|m| m[i]).unwrap_or(0);
                        tracks[i] = LooperTrackState {
                            state: st,
                            level: lvl,
                            in_level: in_lvl,
                            tenths,
                            peak: prev_peaks[i],
                            tone: tone[i],
                            reverse: (mb & LOOP_MODE_REVERSE) != 0,
                            half_speed: (mb & LOOP_MODE_HALF) != 0,
                        };
                    }
                    self.looper_state = Some(LooperState {
                        selected,
                        mem_pct,
                        restart,
                        tracks,
                        tone_db: Some(12.0),
                        modes_available: modes.is_some(),
                    });
                    state_dirty = true;
                }
                TonexEvent::Tuner {
                    active,
                    note,
                    cents,
                    locked,
                } => {
                    if self.state.tuner_on != active {
                        self.state.tuner_on = active;
                        state_dirty = true;
                    }
                    let freq = 440.0 * 2.0f32.powf((note as f32 - 69.0) / 12.0);
                    let _ = self.events_tx.send(DeviceEvent::Tuner(TunerReading {
                        detected: locked && active,
                        freq_hz: freq,
                        midi_note: note,
                        cents: cents as f32,
                    }));
                }
                TonexEvent::Spectrum {
                    block,
                    input,
                    output,
                } => {
                    let mut in_db = [-100.0f32; SPECTRUM_BANDS];
                    let mut out_db = [-100.0f32; SPECTRUM_BANDS];
                    for i in 0..SPECTRUM_BANDS {
                        in_db[i] = spectrum_byte_to_db(input[i]);
                        out_db[i] = spectrum_byte_to_db(output[i]);
                    }
                    let _ = self.events_tx.send(DeviceEvent::Spectrum(SpectrumFrame {
                        block: block as u32,
                        in_db,
                        out_db,
                    }));
                }
                TonexEvent::UsbAudio(rep) => {
                    self.usb_audio_fmt = usb_audio_to_device(&rep);
                    state_dirty = true;
                }
                TonexEvent::Param { id, value } => {
                    match id {
                        CC_GAIN => self.live_telem.gain = value,
                        CC_BASS => self.live_telem.bass = value,
                        CC_MID => self.live_telem.mid = value,
                        CC_TREBLE => self.live_telem.treble = value,
                        CC_VOLUME => self.live_telem.volume = value,
                        CC_BYPASS => self.live_telem.bypass = value >= 64,
                        CC_INPUT_TRIM => {
                            self.input_trim = value;
                            self.saved_input_trim = value;
                        }
                        CC_HP_BOOST => {
                            self.hp_boost = value;
                            self.saved_hp_boost = value;
                        }
                        CC_TUNER => self.state.tuner_on = value >= 64,
                        PARAM_OUT_USB => self.global_usb_out = OutMode::from_u8(value),
                        PARAM_OUT_HP => self.global_hp_out = OutMode::from_u8(value),
                        PARAM_HP_MIX => self.mix_computer_playback = value >= 64,
                        _ => {}
                    }
                    state_dirty = true;
                }
                TonexEvent::MidiMapEntry {
                    index,
                    count,
                    entry,
                } => {
                    let list = self.pedal_midi_pulling.get_or_insert_with(Vec::new);
                    if let Some(e) = entry {
                        list.push(e);
                    }
                    let max_entries = self
                        .caps
                        .control
                        .on_device_midi_map
                        .map_or(pod_midi::tonex::PEDAL_MIDI_MAP_MAX, |c| c.max_entries as usize);
                    let next = index.saturating_add(1);
                    if next < count && (next as usize) < max_entries {
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.request_midi_map_entry(next);
                        }
                    } else {
                        self.pedal_midi_hw_rows = self.pedal_midi_pulling.take();
                        state_dirty = true;
                    }
                }
                TonexEvent::MidiMapSaved(outcome) => {
                    let msg = match outcome {
                        pod_midi::tonex::MidiMapSave::Saved => {
                            "Saved on-device MIDI map to ToneX One flash"
                        }
                        pod_midi::tonex::MidiMapSave::Unchanged => {
                            "ToneX One flash already holds this MIDI map"
                        }
                        pod_midi::tonex::MidiMapSave::NotHere => {
                            "MIDI map active in RAM (install firmware to flash to persist)"
                        }
                        pod_midi::tonex::MidiMapSave::Failed => {
                            "Failed to save MIDI map to ToneX One flash"
                        }
                    };
                    let _ = self.events_tx.send(DeviceEvent::Notice(msg.into()));
                }
                _ => {}
            }
        }

        if let Some((expected, pulled, asked)) = self.pull_all {
            if asked.elapsed() >= Duration::from_millis(900) {
                let next_slot = expected + 1;
                if (next_slot as usize) < NUM_SLOTS {
                    self.pull_all = Some((next_slot, pulled, Instant::now()));
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.request_slot_state(next_slot);
                    }
                } else {
                    self.pull_all = None;
                    let _ = self.events_tx.send(DeviceEvent::Notice(format!(
                        "Imported {} from ToneX One",
                        if pulled == 1 {
                            "1 preset".to_string()
                        } else {
                            format!("{pulled} presets")
                        }
                    )));
                    state_dirty = true;
                }
            }
        }

        if state_dirty {
            self.rebuild_rig_state();
            let _ = self
                .events_tx
                .send(DeviceEvent::StateChanged(StateDelta::Full));
        }
        if caps_dirty {
            let _ = self.events_tx.send(DeviceEvent::CapabilitiesChanged);
        }
    }

    fn apply_undo_snap(&mut self, snap: UndoSnap) {
        self.live_fx = snap.fx;
        self.live_telem = snap.telem;
        self.input_trim = snap.input_trim;
        self.hp_boost = snap.hp_boost;
        if let Some(midi) = &mut self.midi {
            for blk in 0..FX_NUM_BLOCKS {
                let b = &self.live_fx.blocks[blk];
                let _ = midi.set_fx_enable(blk as u8, b.enabled);
                let _ = midi.set_fx_model(blk as u8, b.model);
                for (pidx, &val) in b.p.iter().enumerate() {
                    let _ = midi.set_fx_param(blk as u8, pidx as u8, val);
                }
            }
            let _ = midi.set_fx_order(&self.live_fx.order);
            let _ = midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes);
        }
        self.rebuild_rig_state();
        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
    }
}

impl Session for TonexSession {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn state(&self) -> &RigState {
        &self.state
    }

    fn send(&mut self, cmd: DeviceCommand) -> Result<()> {
        if self.sdp_only {
            return Ok(());
        }
        match cmd {
            DeviceCommand::SelectPreset(slot) => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                self.active_slot = idx;
                self.load_active_slot_assets();
                self.ab_slot = AbSlot::A;
                self.ab_other = None;
                self.undo.clear();
                self.redo.clear();
                self.last_undo_merge = None;
                self.unsaved_types.clear();
                if let Some(midi) = &mut self.midi {
                    // Mark baseline pending BEFORE emitting the state change so clicking a
                    // preset never flashes "Unsaved" while the pedal replies with FxState.
                    self.saved_fx = self.live_fx;
                    self.saved_telem = self.live_telem;
                    self.awaiting_fx_baseline = true;
                    self.awaiting_telem_baseline = true;
                    midi.select_slot(idx as u8)?;
                    let _ = midi.request_fx_state();
                } else {
                    let s = &self.slots[idx];
                    self.live_fx = s.fx;
                    self.saved_fx = s.fx;
                    self.live_telem = s.telem;
                    self.saved_telem = s.telem;
                    self.input_trim = s.input_trim;
                    self.saved_input_trim = s.input_trim;
                    self.hp_boost = s.hp_boost;
                    self.saved_hp_boost = s.hp_boost;
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::SavePreset(slot) => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(midi) = &mut self.midi {
                    midi.save_slot_params(idx as u8)?;
                }
                self.saved_fx = self.live_fx;
                self.saved_telem = self.live_telem;
                self.saved_input_trim = self.input_trim;
                self.saved_hp_boost = self.hp_boost;
                self.unsaved_types.clear();
                if let Some(s) = self.slots.get_mut(idx) {
                    s.fx = self.live_fx;
                    s.telem = self.live_telem;
                    s.input_trim = self.input_trim;
                    s.hp_boost = self.hp_boost;
                    s.empty = false;
                }
                if idx == self.active_slot {
                    self.save_active_slot_assets();
                }
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(format!("Saved preset {:02}", idx + 1)));
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::RevertPreset => {
                self.push_undo();
                self.live_fx = self.saved_fx;
                self.live_telem = self.saved_telem;
                self.input_trim = self.saved_input_trim;
                self.hp_boost = self.saved_hp_boost;
                self.unsaved_types.clear();
                if let Some(midi) = &mut self.midi {
                    self.awaiting_fx_baseline = true;
                    self.awaiting_telem_baseline = true;
                    let _ = midi.select_slot(self.active_slot as u8);
                    let _ = midi.request_fx_state();
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::RenamePreset { slot, name } => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(s) = self.slots.get_mut(idx) {
                    s.name = name.clone();
                }
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_preset_name(idx as u8, &name);
                }
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::MovePreset { from, to } => {
                let f = (from as usize).min(NUM_SLOTS - 1);
                let t = (to as usize).min(NUM_SLOTS - 1);
                if f != t {
                    self.slots.swap(f, t);
                    if self.active_slot == f {
                        self.active_slot = t;
                    } else if self.active_slot == t {
                        self.active_slot = f;
                    }
                    self.sync_active_bank_and_persist();
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
                }
            }
            DeviceCommand::ClearPreset(slot) => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(midi) = &mut self.midi {
                    midi.clear_slot(idx as u8)?;
                }
                if let Some(s) = self.slots.get_mut(idx) {
                    s.empty = true;
                    s.asset_names.clear();
                    s.asset_paths.clear();
                    s.asset_notes.clear();
                    s.nam_loudness_db.clear();
                    s.nam_input_dbu.clear();
                    s.cab1_ir_long = false;
                }
                if idx == self.active_slot {
                    self.load_active_slot_assets();
                }
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::SetPresetNotes { slot, notes } => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(s) = self.slots.get_mut(idx) {
                    s.notes = notes;
                }
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::SetPresetColor { slot, color } => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                let c_idx = color
                    .and_then(|rgb| SLOT_PALETTE.iter().position(|p| *p == rgb))
                    .unwrap_or(0) as u8;
                if let Some(s) = self.slots.get_mut(idx) {
                    s.color_idx = c_idx;
                }
                if idx == self.active_slot {
                    self.live_telem.color_idx = c_idx;
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.set_param(CC_COLOR, c_idx);
                    }
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::SetAb(slot) => {
                if slot != self.ab_slot {
                    let cur = UndoSnap {
                        fx: self.live_fx,
                        telem: self.live_telem,
                        input_trim: self.input_trim,
                        hp_boost: self.hp_boost,
                    };
                    let next = self.ab_other.replace(cur).unwrap_or_else(|| UndoSnap {
                        fx: self.saved_fx,
                        telem: self.saved_telem,
                        input_trim: self.saved_input_trim,
                        hp_boost: self.saved_hp_boost,
                    });
                    self.ab_slot = slot;
                    self.apply_undo_snap(next);
                }
            }
            DeviceCommand::ClearAb => {
                self.ab_other = None;
                self.ab_slot = AbSlot::A;
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::NewPreset => {}
            DeviceCommand::DuplicatePreset { from, to } => {
                let f = (from as usize).min(NUM_SLOTS - 1);
                let dst = to
                    .map(|t| (t as usize).min(NUM_SLOTS - 1))
                    .unwrap_or_else(|| {
                        self.slots
                            .iter()
                            .position(|s| s.empty)
                            .unwrap_or((f + 1) % NUM_SLOTS)
                    });
                let mut copy = self.slots[f].clone();
                copy.empty = false;
                if dst != f {
                    self.slots[dst] = copy;
                }
                self.active_slot = dst;
                self.load_active_slot_assets();
                self.live_fx = self.slots[dst].fx;
                self.saved_fx = self.slots[dst].fx;
                self.live_telem = self.slots[dst].telem;
                self.saved_telem = self.slots[dst].telem;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.select_slot(dst as u8);
                    let _ = midi.set_preset_name(dst as u8, &self.slots[dst].name);
                }
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(format!(
                    "Duplicated slot {:02} -> {:02}",
                    f + 1,
                    dst + 1
                )));
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SelectSetlist(idx) => {
                if idx < self.setlists.len() && idx != self.active_setlist {
                    if let Some(cur) = self.setlists.get_mut(self.active_setlist) {
                        cur.slots = self.slots.clone();
                    }
                    self.active_setlist = idx;
                    self.slots = self.setlists[idx].slots.clone();
                    self.active_slot = 0;
                    self.load_active_slot_assets();
                    self.live_fx = self.slots[0].fx;
                    self.saved_fx = self.slots[0].fx;
                    self.live_telem = self.slots[0].telem;
                    self.saved_telem = self.slots[0].telem;
                    self.sync_active_bank_and_persist();
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                }
            }
            DeviceCommand::NewSetlist => {
                if let Some(cur) = self.setlists.get_mut(self.active_setlist) {
                    cur.slots = self.slots.clone();
                }
                let n = self.setlists.len() + 1;
                let bank = TonexSetlistBank::empty_named(format!("Setlist {n}"), self.fw);
                self.slots = bank.slots.clone();
                self.setlists.push(bank);
                self.active_setlist = self.setlists.len() - 1;
                self.active_slot = 0;
                self.load_active_slot_assets();
                self.live_fx = self.slots[0].fx;
                self.saved_fx = self.slots[0].fx;
                self.live_telem = self.slots[0].telem;
                self.saved_telem = self.slots[0].telem;
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::RenameSetlist { index, name } => {
                let trimmed = name.trim();
                if index < self.setlists.len() && !trimmed.is_empty() {
                    self.setlists[index].name = trimmed.to_string();
                    self.sync_active_bank_and_persist();
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
                }
            }
            DeviceCommand::DeleteSetlist(index) => {
                if self.setlists.len() > 1 && index < self.setlists.len() {
                    self.setlists.remove(index);
                    if self.device_setlist == Some(index) {
                        self.device_setlist = None;
                    } else if let Some(d) = self.device_setlist {
                        if d > index {
                            self.device_setlist = Some(d - 1);
                        }
                    }
                    if self.active_setlist >= self.setlists.len() {
                        self.active_setlist = self.setlists.len() - 1;
                    }
                    self.slots = self.setlists[self.active_setlist].slots.clone();
                    self.active_slot = 0;
                    self.load_active_slot_assets();
                    self.live_fx = self.slots[0].fx;
                    self.saved_fx = self.slots[0].fx;
                    self.sync_active_bank_and_persist();
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                }
            }
            DeviceCommand::RestoreFactorySetlist => {
                let bank = setlists::showcase_bank(self.fw);
                if let Some(pos) = self.setlists.iter().position(|s| s.name == "Showcase") {
                    self.setlists[pos] = bank.clone();
                    self.active_setlist = pos;
                } else {
                    self.setlists.push(bank.clone());
                    self.active_setlist = self.setlists.len() - 1;
                }
                self.slots = bank.slots;
                self.active_slot = 0;
                self.load_active_slot_assets();
                self.live_fx = self.slots[0].fx;
                self.saved_fx = self.slots[0].fx;
                self.live_telem = self.slots[0].telem;
                self.saved_telem = self.slots[0].telem;
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice("Restored \"Showcase\" setlist".into()));
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::PushSetlistToDevice => {
                if let Some(midi) = &mut self.midi {
                    for (idx, s) in self.slots.iter().enumerate() {
                        if s.empty {
                            continue;
                        }
                        let _ = midi.select_slot(idx as u8);
                        let _ = midi.set_preset_name(idx as u8, &s.name);
                        for blk in 0..FX_NUM_BLOCKS {
                            let b = &s.fx.blocks[blk];
                            let _ = midi.set_fx_enable(blk as u8, b.enabled);
                            let _ = midi.set_fx_model(blk as u8, b.model);
                            for (pidx, &val) in b.p.iter().enumerate() {
                                let _ = midi.set_fx_param(blk as u8, pidx as u8, val);
                            }
                        }
                        let _ = midi.set_fx_order(&s.fx.order);
                        let _ = midi.set_split_cfg(&s.fx.split, &s.fx.lanes);
                        let _ = midi.save_slot_params(idx as u8);
                    }
                    let _ = midi.select_slot(self.active_slot as u8);
                }
                self.device_setlist = Some(self.active_setlist);
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice("Pushed setlist to ToneX One".into()));
                self.emit(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::ExportPresetFile { slot, path } => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(s) = self.slots.get(idx) {
                    match setlists::export_preset_file(s, Path::new(&path)) {
                        Ok(n) => self.emit(DeviceEvent::Notice(format!(
                            "Exported \"{}\" ({n} embedded asset{})",
                            s.name,
                            if n == 1 { "" } else { "s" }
                        ))),
                        Err(e) => self.emit(DeviceEvent::Error(format!("Export failed: {e}"))),
                    }
                }
            }
            DeviceCommand::ImportPresetFile { slot, path } => {
                match setlists::import_file(Path::new(&path), self.store_dir.as_deref(), self.fw) {
                    Ok(ImportedTonex::Preset(imported)) => {
                        let idx = slot
                            .map(|s| (s as usize).min(NUM_SLOTS - 1))
                            .unwrap_or(self.active_slot);
                        let name = imported.name.clone();
                        self.slots[idx] = imported;
                        self.active_slot = idx;
                        self.load_active_slot_assets();
                        self.live_fx = self.slots[idx].fx;
                        self.saved_fx = self.slots[idx].fx;
                        self.live_telem = self.slots[idx].telem;
                        self.saved_telem = self.slots[idx].telem;
                        self.sync_active_bank_and_persist();
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::Notice(format!(
                            "Imported \"{name}\" into slot {:02}",
                            idx + 1
                        )));
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    }
                    Ok(ImportedTonex::Setlist(bank)) => {
                        let name = bank.name.clone();
                        self.slots = bank.slots.clone();
                        self.setlists.push(bank);
                        self.active_setlist = self.setlists.len() - 1;
                        self.active_slot = 0;
                        self.load_active_slot_assets();
                        self.live_fx = self.slots[0].fx;
                        self.saved_fx = self.slots[0].fx;
                        self.sync_active_bank_and_persist();
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::Notice(format!("Imported setlist \"{name}\"")));
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    }
                    Ok(ImportedTonex::Backup { banks, active }) => {
                        if !banks.is_empty() {
                            let count = banks.len();
                            self.setlists = banks;
                            self.active_setlist = active.min(self.setlists.len() - 1);
                            self.slots = self.setlists[self.active_setlist].slots.clone();
                            self.active_slot = 0;
                            self.load_active_slot_assets();
                            self.live_fx = self.slots[0].fx;
                            self.saved_fx = self.slots[0].fx;
                            self.sync_active_bank_and_persist();
                            self.rebuild_rig_state();
                            self.emit(DeviceEvent::Notice(format!(
                                "Restored backup ({count} setlist{})",
                                if count == 1 { "" } else { "s" }
                            )));
                            self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                        }
                    }
                    Err(e) => self.emit(DeviceEvent::Error(format!("Import failed: {e}"))),
                }
            }
            DeviceCommand::ExportSetlistFile { index, path } => {
                if let Some(cur) = self.setlists.get_mut(self.active_setlist) {
                    cur.slots = self.slots.clone();
                }
                if let Some(bank) = self.setlists.get(index) {
                    match setlists::export_setlist_file(bank, Path::new(&path)) {
                        Ok(n) => self.emit(DeviceEvent::Notice(format!(
                            "Exported setlist \"{}\" ({n} embedded asset{})",
                            bank.name,
                            if n == 1 { "" } else { "s" }
                        ))),
                        Err(e) => self.emit(DeviceEvent::Error(format!("Export failed: {e}"))),
                    }
                }
            }
            DeviceCommand::ImportSetlistFile { path } => {
                return self.send(DeviceCommand::ImportPresetFile { slot: None, path });
            }
            DeviceCommand::ExportBackupFile { path } => {
                if let Some(cur) = self.setlists.get_mut(self.active_setlist) {
                    cur.slots = self.slots.clone();
                }
                match setlists::export_backup_file(
                    &self.setlists,
                    self.active_setlist,
                    Path::new(&path),
                ) {
                    Ok(n) => self.emit(DeviceEvent::Notice(format!(
                        "Exported full backup ({} setlists, {n} assets)",
                        self.setlists.len()
                    ))),
                    Err(e) => self.emit(DeviceEvent::Error(format!("Backup failed: {e}"))),
                }
            }
            DeviceCommand::ImportBackupFile { path } => {
                return self.send(DeviceCommand::ImportPresetFile { slot: None, path });
            }
            DeviceCommand::PasteBlock {
                target_block,
                fx_block,
            } => {
                return self.send(DeviceCommand::ApplyFxBlock {
                    block: target_block,
                    fx_block,
                });
            }
            DeviceCommand::SetTrails(on) => {
                self.trails = on;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_TRAILS, if on { 127 } else { 0 });
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetAutosave(on) => {
                if let Some((ref mut en, writable)) = self.autosave {
                    if writable {
                        *en = on;
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_autosave(on);
                        }
                    }
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetTunerMute(mute) => {
                self.footswitch.tuner_mute = mute;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_TUNER_MUTE, if mute { 127 } else { 0 });
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetTestRiff(on) => {
                self.test_riff = on;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_ROUTE, if on { 127 } else { 0 });
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetAutoLevelNam(on) => {
                self.auto_level_nam = on;
                if let Some(slot_opt) = self.slot_auto_level_nam.get_mut(self.active_slot) {
                    *slot_opt = Some(on);
                }
                let mut updated = Vec::new();
                for (blk, label) in [(FX_NAM1, "NAM 1"), (FX_NAM2, "NAM 2")] {
                    if self.live_fx.blocks[blk].model == 0 {
                        if let Some(lufs) = self.nam_loudness_db.get(&blk).copied() {
                            let cc = if on {
                                nam_level_cc_for_db((-18.0 - lufs).clamp(-9.0, 9.0)).0
                            } else {
                                64
                            };
                            self.live_fx.blocks[blk].p[1] = cc;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_fx_param(blk as u8, 1, cc);
                            }
                            updated.push(label);
                        }
                        self.rebuild_nam_note(blk);
                    }
                }
                self.save_active_slot_assets();
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                if !updated.is_empty() {
                    let mode_s = if on { "matched dB" } else { "0.0 dB" };
                    self.emit(DeviceEvent::Notice(format!(
                        "Auto-Level Match ({}): set {} to {mode_s}",
                        if on { "ON" } else { "OFF" },
                        updated.join(" & ")
                    )));
                }
                self.emit(DeviceEvent::StateChanged(StateDelta::Chain));
            }
            DeviceCommand::SetVolFollowKnob(on) => {
                self.vol_follow_knob = on;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_VOL_FOLLOW, if on { 127 } else { 0 });
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Io));
            }
            DeviceCommand::ApplyFohAmpSplit => {
                self.push_undo();
                self.live_fx.split.enabled = true;
                self.live_fx.split.split_type = 0; // Y-Split
                self.live_fx.split.pan_a = 12; // Hard Left (FOH)
                self.live_fx.split.pan_b = 115; // Hard Right (Stage Amp)
                self.live_fx.split.blend_cc = 64; // A + B
                self.live_fx.lanes[FX_CAB1] = 1; // Path A
                self.live_fx.blocks[FX_CAB1].enabled = true;
                self.live_fx.blocks[FX_CAB2].enabled = false;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes);
                    let _ = midi.set_fx_enable(FX_CAB1 as u8, true);
                    let _ = midi.set_fx_enable(FX_CAB2 as u8, false);
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(
                    "Applied FOH L (Cab 1) / Stage Amp R (No Cab) split".into(),
                ));
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetOutputStereoWet => {
                self.push_undo();
                self.live_fx.split.enabled = false;
                self.live_fx.split.pan_a = 64;
                self.live_fx.split.pan_b = 64;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes);
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetFootswitchMode(mode) => {
                self.footswitch.mode = mode;
                if let Some(midi) = &mut self.midi {
                    let cc_val = match mode {
                        0 => 0,
                        1 => 45,
                        2 => 75,
                        3 => 100,
                        _ => 127,
                    };
                    let _ = midi.set_param(CC_STOMP_MODE, cc_val);
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetFootswitchAbSlots { slot_a, slot_b } => {
                self.footswitch.ab_slot_a = slot_a.min(15);
                self.footswitch.ab_slot_b = slot_b.min(15);
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_AB_SLOT_A, self.footswitch.ab_slot_a as u8);
                    let _ = midi.set_param(CC_AB_SLOT_B, self.footswitch.ab_slot_b as u8);
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetFootswitchHoldAction(act) => {
                self.footswitch.hold_action = act.min(2);
                if let Some(midi) = &mut self.midi {
                    match self.footswitch.hold_action {
                        0 => {
                            let _ = midi.set_param(CC_TUNER_HOLD, 127);
                            let _ = midi.set_param(CC_STOMP_HOLD_ACT, 0);
                        }
                        1 => {
                            let _ = midi.set_param(CC_TUNER_HOLD, 127);
                            let _ = midi.set_param(CC_STOMP_HOLD_ACT, 127);
                        }
                        _ => {
                            let _ = midi.set_param(CC_TUNER_HOLD, 0);
                        }
                    }
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetCycleConfig {
                count,
                led_mode,
                bank_colors,
                slots,
            } => {
                let c = count.clamp(2, NUM_SLOTS as u8);
                let mut arr = [0u8; NUM_SLOTS];
                for (i, v) in slots.iter().take(NUM_SLOTS).enumerate() {
                    arr[i] = (*v as u8).min(15);
                }
                self.footswitch.cycle_count = c;
                self.footswitch.cycle_led_mode = led_mode.min(4);
                self.footswitch.cycle_bank_colors = bank_colors;
                self.footswitch.cycle_slots = arr.iter().map(|&v| v as u16).collect();
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_ext_stomp_cfg(c, led_mode, &bank_colors, &arr);
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetPedalboardFocus(blk) => {
                self.footswitch.pedalboard_focus = Some(blk);
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_PB_FOCUS, (blk as u8).min(FX_NUM_BLOCKS as u8 - 1));
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::Undo => {
                self.last_undo_merge = None;
                if let Some(prev) = self.undo.pop_back() {
                    self.redo.push(UndoSnap {
                        fx: self.live_fx,
                        telem: self.live_telem,
                        input_trim: self.input_trim,
                        hp_boost: self.hp_boost,
                    });
                    self.apply_undo_snap(prev);
                }
            }
            DeviceCommand::Redo => {
                self.last_undo_merge = None;
                if let Some(next) = self.redo.pop() {
                    self.undo.push_back(UndoSnap {
                        fx: self.live_fx,
                        telem: self.live_telem,
                        input_trim: self.input_trim,
                        hp_boost: self.hp_boost,
                    });
                    self.apply_undo_snap(next);
                }
            }
            DeviceCommand::PullAllFromDevice => {
                if let Some(midi) = &mut self.midi {
                    let _ = midi.request_presets();
                    let _ = midi.request_slot_state(0);
                    self.pull_all = Some((0, 0, Instant::now()));
                    self.emit(DeviceEvent::Notice(
                        "Importing presets from ToneX Oneâ€¦".into(),
                    ));
                } else {
                    let count = self.slots.iter().filter(|s| !s.empty).count();
                    if let Some(s) = self.slots.get(self.active_slot) {
                        self.live_fx = s.fx;
                        self.saved_fx = s.fx;
                        self.live_telem = s.telem;
                        self.saved_telem = s.telem;
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    self.emit(DeviceEvent::Notice(format!(
                        "Imported {} from ToneX One",
                        if count == 1 {
                            "1 preset".to_string()
                        } else {
                            format!("{count} presets")
                        }
                    )));
                }
            }
            DeviceCommand::SetBlockOn { block, on } => {
                let blk = block as usize;
                if blk < FX_NUM_BLOCKS {
                    // Long-IR memory guard: enabling Cab 2 while Cab 1 holds a 2048-sample IR asks to shorten Cab 1.
                    if blk == FX_CAB2 && on && self.cab1_long_ir {
                        self.active_prompt = Some((
                            DevicePrompt {
                                id: "ir_memory_full".into(),
                                title: "IR memory full".into(),
                                body: "Cab 1 plays a 2048-sample IR, which uses Cab 2's memory. To switch Cab 2 on, Cab 1's IR has to be shortened to 1024 samples.".into(),
                                warn: true,
                                choices: vec![
                                    DevicePromptChoice {
                                        id: "shorten_cab1".into(),
                                        label: "Shorten Cab 1's IR and continue".into(),
                                        primary: true,
                                    },
                                    DevicePromptChoice {
                                        id: "cancel".into(),
                                        label: "Cancel".into(),
                                        primary: false,
                                    },
                                ],
                            },
                            PendingPrompt::MemoryFull {
                                then_load_path: None,
                            },
                        ));
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                        return Ok(());
                    }
                    // Two-delay shared 435 ms RAM guard.
                    if on
                        && pod_midi::tonex::fx_effective_block(blk, self.live_fx.blocks[blk].model)
                            == FX_DELAY
                    {
                        let (_, my_sub) = block_cat_and_sub(blk, self.live_fx.blocks[blk].model);
                        let my_ms = delay_time_ms(my_sub, self.live_fx.blocks[blk].p[0]);
                        if let Some(other) = (0..FX_NUM_BLOCKS).find(|&ob| {
                            ob != blk
                                && self.live_fx.blocks[ob].enabled
                                && pod_midi::tonex::fx_effective_block(
                                    ob,
                                    self.live_fx.blocks[ob].model,
                                ) == FX_DELAY
                        }) {
                            let (_, o_sub) =
                                block_cat_and_sub(other, self.live_fx.blocks[other].model);
                            let o_ms = delay_time_ms(o_sub, self.live_fx.blocks[other].p[0]);
                            if my_ms + o_ms > 435.5 {
                                let cap_cc = |sub: u8| -> u8 {
                                    let mut best = 0u8;
                                    for cc in 0..=127u8 {
                                        if delay_time_ms(sub, cc) <= 217.5 {
                                            best = cc;
                                        }
                                    }
                                    best
                                };
                                let mut shorten = Vec::new();
                                if my_ms > 217.5 {
                                    shorten.push((blk, cap_cc(my_sub)));
                                }
                                if o_ms > 217.5 {
                                    shorten.push((other, cap_cc(o_sub)));
                                }
                                self.active_prompt = Some((
                                    DevicePrompt {
                                        id: "delay_ram_cap".into(),
                                        title: "Two delays on: 435 ms of delay memory in all".into(),
                                        body: format!(
                                            "Two delays share ToneX One's 435 ms delay RAM (currently {my_ms:.0} ms + {o_ms:.0} ms). Shorten long delay times to <= 217 ms and turn both on?"
                                        ),
                                        warn: true,
                                        choices: vec![
                                            DevicePromptChoice {
                                                id: "shorten".into(),
                                                label: "Shorten & Turn On".into(),
                                                primary: true,
                                            },
                                            DevicePromptChoice {
                                                id: "cancel".into(),
                                                label: "Cancel".into(),
                                                primary: false,
                                            },
                                        ],
                                    },
                                    PendingPrompt::DelayCap {
                                        enable_block: blk,
                                        shorten,
                                    },
                                ));
                                self.rebuild_rig_state();
                                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                                return Ok(());
                            }
                        }
                    }
                    self.push_undo();
                    self.live_fx.blocks[blk].enabled = on;
                    if let Some(midi) = &mut self.midi {
                        midi.set_fx_enable(blk as u8, on)?;
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                }
            }
            DeviceCommand::SetParam {
                block,
                param,
                value,
            } => {
                let blk = block as usize;
                let pidx = param as usize;
                if blk < FX_NUM_BLOCKS && pidx < 4 {
                    let v = value.round().clamp(0.0, 127.0) as u8;
                    if self.live_fx.blocks[blk].p[pidx] != v {
                        self.push_undo_merged(UndoMergeKey::ParamDrag { block, param });
                        self.live_fx.blocks[blk].p[pidx] = v;
                        // Editing Time/Rate by hand frees tempo sync on that block.
                        if pidx == 0 {
                            if let Some(t) = &mut self.live_fx.tempo {
                                if t.cfg.get(blk) != pod_midi::tonex_tempo::TempoSubdiv::Free {
                                    t.cfg.set(blk, pod_midi::tonex_tempo::TempoSubdiv::Free);
                                    if let Some(midi) = &mut self.midi {
                                        let _ = midi.set_tempo_sync(0x7F, &t.cfg);
                                    }
                                }
                            }
                        }
                        if let Some(midi) = &mut self.midi {
                            midi.set_fx_param(blk as u8, pidx as u8, v)?;
                        }
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                    }
                }
            }
            DeviceCommand::ChangeModel { block, model } => {
                let blk = block as usize;
                if blk < FX_NUM_BLOCKS {
                    let encoded = match &model {
                        ModelRef::Fx { id } => encode_catalog_id_for_slot(blk, id),
                        ModelRef::Generic { .. } => None,
                    };
                    let Some(new_model) = encoded else {
                        bail!("Model {model:?} is not valid for ToneX slot {blk}");
                    };
                    let prev_model = self.live_fx.blocks[blk].model;
                    if prev_model != new_model {
                        let new_eff = pod_midi::tonex::fx_effective_block(blk, new_model);
                        let new_sub = pod_midi::tonex::fx_sub_model(blk, new_model);
                        let needs_stereo_fw = (new_eff == FX_MOD
                            && new_sub >= pod_midi::tonex::FXMOD_MODERN_STEREO)
                            || (new_eff == pod_midi::tonex::FX_DYNEQ
                                && new_sub == pod_midi::tonex::FXEXT_DOUBLER);
                        if needs_stereo_fw
                            && self.fw.is_some_and(|v| v < pod_midi::tonex::STEREO_EXPANDERS_FW)
                        {
                            bail!("Model {model:?} requires pedal firmware v1.4.18 or newer");
                        }
                        let old_eff = pod_midi::tonex::fx_effective_block(blk, prev_model);
                        if new_eff != old_eff || new_eff == FX_MOD {
                            if let Some(reason) = self.check_fx_category_limit(blk, new_eff, new_sub) {
                                self.active_prompt = Some((
                                    DevicePrompt {
                                        id: "fx_limit".into(),
                                        title: "Effect slot limit reached".into(),
                                        body: reason,
                                        warn: true,
                                        choices: vec![DevicePromptChoice {
                                            id: "ok".into(),
                                            label: "OK".into(),
                                            primary: true,
                                        }],
                                    },
                                    PendingPrompt::InfoOnly,
                                ));
                                self.rebuild_rig_state();
                                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                                return Ok(());
                            }
                        }
                        self.push_undo();
                        // Remember previous type's parameters in per-type memory.
                        if self.caps.chain.per_type_settings {
                            self.type_mem
                                .insert((blk, prev_model), self.live_fx.blocks[blk].p);
                            let saved_blk = &self.saved_fx.blocks[blk];
                            if saved_blk.model == prev_model
                                && saved_blk.p != self.live_fx.blocks[blk].p
                            {
                                let prev_name = pod_midi::tonex_models::type_name(blk, prev_model);
                                let entry = self.unsaved_types.entry(blk).or_default();
                                if !entry.contains(&prev_name) {
                                    entry.push(prev_name);
                                }
                            }
                        }
                        self.live_fx.blocks[blk].model = new_model;
                        if let Some(mem_p) = self.type_mem.get(&(blk, new_model)).copied() {
                            self.live_fx.blocks[blk].p = mem_p;
                        } else if let ModelRef::Fx { id } = &model {
                            if let Some(spec) = openrig_fx::catalog::model(id) {
                                self.live_fx.blocks[blk].p = spec.default_params();
                            }
                        }
                        if let Some(midi) = &mut self.midi {
                            if fw_at_least(self.fw, TYPE_FW) {
                                midi.set_block_type(blk as u8, new_model, fx_is_assignable(blk))?;
                            } else {
                                midi.set_fx_model(blk as u8, new_model)?;
                            }
                        }
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                    }
                }
            }
            DeviceCommand::MoveBlock { block, lane, index } => {
                let blk = block as u8;
                if (blk as usize) < FX_NUM_BLOCKS {
                    self.push_undo();
                    let mut ord: Vec<u8> = self
                        .live_fx
                        .order
                        .iter()
                        .copied()
                        .filter(|&b| b != blk)
                        .collect();
                    let dst = index.min(ord.len());
                    ord.insert(dst, blk);
                    for (i, b) in ord.into_iter().take(FX_NUM_BLOCKS).enumerate() {
                        self.live_fx.order[i] = b;
                    }
                    self.live_fx.lanes[blk as usize] = from_device_lane(lane);
                    if let Some(midi) = &mut self.midi {
                        midi.set_fx_order(&self.live_fx.order)?;
                        midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes)?;
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Chain));
                }
            }
            DeviceCommand::SetSplit(split) => {
                self.push_undo();
                self.live_fx.split = from_device_split(&split);
                if let Some(midi) = &mut self.midi {
                    midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes)?;
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Chain));
            }
            DeviceCommand::SetBlockTempoDiv { block, div } => {
                let blk = block as usize;
                if blk < FX_NUM_BLOCKS {
                    let t = self.live_fx.tempo.get_or_insert(TonexTempoState {
                        cfg: TonexTempoCfg::default(),
                        bpm_x10: 1200,
                    });
                    t.cfg.set(blk, from_device_tempo(div));
                    if let Some(midi) = &mut self.midi {
                        midi.set_tempo_sync(0x7F, &t.cfg)?;
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                }
            }
            DeviceCommand::ApplyFxBlock { block, fx_block } => {
                let blk = block as usize;
                if blk < FX_NUM_BLOCKS {
                    let cb: openrig_fx::chain::ChainBlock = serde_json::from_value(fx_block)?;
                    let encoded_model = encode_catalog_id_for_slot(blk, &cb.model);
                    if let Some(new_model) = encoded_model {
                        let new_eff = pod_midi::tonex::fx_effective_block(blk, new_model);
                        let new_sub = pod_midi::tonex::fx_sub_model(blk, new_model);
                        let unsupported_stereo = ((new_eff == FX_MOD
                            && new_sub >= pod_midi::tonex::FXMOD_MODERN_STEREO)
                            || (new_eff == pod_midi::tonex::FX_DYNEQ
                                && new_sub == pod_midi::tonex::FXEXT_DOUBLER))
                            && self.fw.is_some_and(|v| v < pod_midi::tonex::STEREO_EXPANDERS_FW);
                        if unsupported_stereo {
                            bail!(
                                "Model {:?} requires pedal firmware v1.4.18 or newer",
                                cb.model
                            );
                        }
                        if self.live_fx.blocks[blk].model != new_model {
                            if let Some(reason) =
                                self.check_fx_category_limit(blk, new_eff, new_sub)
                            {
                                bail!("{reason}");
                            }
                        }
                    }
                    let model_changed = encoded_model
                        .is_some_and(|m| self.live_fx.blocks[blk].model != m);
                    let enable_changed = self.live_fx.blocks[blk].enabled != cb.enabled;
                    if model_changed || enable_changed {
                        self.push_undo();
                    } else {
                        self.push_undo_merged(UndoMergeKey::FxBlockDrag(block));
                    }

                    // 1. Enable/disable
                    if self.live_fx.blocks[blk].enabled != cb.enabled {
                        self.live_fx.blocks[blk].enabled = cb.enabled;
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_fx_enable(blk as u8, cb.enabled);
                        }
                    }

                    // 2. Model / effect family switch
                    if let Some(new_model) = encoded_model {
                        if self.live_fx.blocks[blk].model != new_model {
                            let prev_model = self.live_fx.blocks[blk].model;
                            if self.caps.chain.per_type_settings {
                                self.type_mem
                                    .insert((blk, prev_model), self.live_fx.blocks[blk].p);
                            }
                            self.live_fx.blocks[blk].model = new_model;
                            if let Some(midi) = &mut self.midi {
                                if fw_at_least(self.fw, TYPE_FW) {
                                    let _ = midi.set_block_type(
                                        blk as u8,
                                        new_model,
                                        fx_is_assignable(blk),
                                    );
                                } else {
                                    let _ = midi.set_fx_model(blk as u8, new_model);
                                }
                            }
                        }
                    }

                    // 3. Knobs p[0..4]
                    for pidx in 0..4 {
                        let v = cb.p[pidx] & 0x7F;
                        if self.live_fx.blocks[blk].p[pidx] != v {
                            self.live_fx.blocks[blk].p[pidx] = v;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_fx_param(blk as u8, pidx as u8, v);
                            }
                        }
                    }

                    // 4. Lane change
                    let new_lane = fx_lane_to_tonex(cb.lane);
                    if self.live_fx.lanes[blk] != new_lane {
                        self.live_fx.lanes[blk] = new_lane;
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_split_cfg(&self.live_fx.split, &self.live_fx.lanes);
                        }
                    }

                    // 5. Multi-band EQ & Low/High Cuts
                    if cb.eq.is_some() || cb.eq_cut.is_some() {
                        let eq_bytes = cb
                            .eq
                            .as_ref()
                            .map(fx_eq_ext_to_tonex)
                            .or(self.live_fx.eq_ext_blocks[blk])
                            .or(self.live_fx.eq_ext)
                            .unwrap_or_else(|| {
                                fx_eq_ext_to_tonex(&openrig_fx::block::EqExtCfg::default())
                            });
                        let cuts = cb
                            .eq_cut
                            .map(|c| [c.lo_cc & 0x7F, c.hi_cc & 0x7F])
                            .or(self.live_fx.eq_cuts)
                            .unwrap_or([0, 127]);
                        let cur_eq = self.live_fx.eq_ext_blocks[blk].or(self.live_fx.eq_ext);
                        if cur_eq != Some(eq_bytes) || self.live_fx.eq_cuts != Some(cuts) {
                            self.live_fx.eq_ext_blocks[blk] = Some(eq_bytes);
                            if blk == pod_midi::tonex::FX_EQ {
                                self.live_fx.eq_ext = Some(eq_bytes);
                            }
                            self.live_fx.eq_cuts = Some(cuts);
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_eq_ext_block(0x7F, Some(blk), &eq_bytes, cuts);
                            }
                        }
                    }

                    // 6. ToneCfg (Delay/Reverb wet cuts, Kill Dry, Gate sidechain, EQ cut slopes)
                    if let Some(t) = cb.tone.as_ref() {
                        let nt = fx_tone_to_tonex(t);
                        if self.live_fx.fx_tone != Some(nt) {
                            self.live_fx.fx_tone = Some(nt);
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_fx_tone(0x7F, &nt);
                            }
                        }
                    }

                    // 7. Cab dual-mic / room mix / dual-IR blend
                    if (blk == FX_CAB1 || blk == FX_CAB2) && cb.cab_mic.is_some() {
                        let unit = if blk == FX_CAB2 { 1 } else { 0 };
                        let nm = fx_cab_mic_to_tonex(cb.cab_mic.as_ref().unwrap());
                        if self.live_fx.cab_mics[unit] != nm {
                            self.live_fx.cab_mics[unit] = nm;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_cab_mic(unit as u8, &nm);
                            }
                        }
                    }

                    // 8. 4-Tap Multi-Tap Delay
                    if let Some(mu) = cb.mtap.as_ref() {
                        let nu = fx_mtap_to_tonex(blk as u8, mu);
                        let mtap = self.live_fx.mtap.get_or_insert_with(Default::default);
                        if mtap.for_block(blk as u8) != Some(&nu) {
                            mtap.set_for_block(blk as u8, Some(nu));
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_mtap(0x7F, mtap);
                            }
                        }
                    }

                    // 9. Tempo sync subdivision
                    let new_div = sync_str_to_tonex_tempo(cb.sync.as_deref());
                    let cur_div = self
                        .live_fx
                        .tempo
                        .as_ref()
                        .map(|t| t.cfg.get(blk))
                        .unwrap_or(pod_midi::tonex_tempo::TempoSubdiv::Free);
                    if new_div != cur_div {
                        let t = self.live_fx.tempo.get_or_insert(TonexTempoState {
                            cfg: TonexTempoCfg::default(),
                            bpm_x10: 1200,
                        });
                        t.cfg.set(blk, new_div);
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_tempo_sync(0x7F, &t.cfg);
                        }
                    }

                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                }
            }
            DeviceCommand::ToggleBlockLock(block) => {
                let blk = block as usize;
                if blk < FX_NUM_BLOCKS {
                    self.stomp_lock_mask ^= 1u16 << blk;
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.set_stomp_lock_mask(self.stomp_lock_mask);
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
                }
            }
            DeviceCommand::FreezeTrigger { pressed, .. } => {
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(CC_FREEZE, if pressed { 127 } else { 0 });
                }
            }
            DeviceCommand::LoadIr2 { block, path } => {
                let blk = block as usize;
                let (name, pcm, scale) = pod_midi::tonex::extract_wav_ir(Path::new(&path))?;
                if let Some(midi) = &mut self.midi {
                    midi.upload_ir_unit(self.active_slot as u8, 1, &name, &pcm, scale, false)?;
                }
                self.live_fx.cab2_ir_ready = true;
                self.asset_names.insert(FX_CAB2, name.clone());
                self.asset_paths.insert(FX_CAB2, path.clone());
                self.save_active_slot_assets();
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(format!("Loaded Dual IR 2 '{name}'")));
                self.emit(DeviceEvent::StateChanged(StateDelta::Block(blk as u32)));
            }
            DeviceCommand::ClearAsset { block, role } => {
                let blk = block as usize;
                if role == "ir" || role == "ir2" {
                    let unit = if role == "ir2" || blk == FX_CAB2 { 1 } else { 0 };
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.clear_ir_unit(self.active_slot as u8, unit);
                    }
                    if unit == 0 {
                        self.live_fx.cab1_ir_ready = false;
                        self.cab1_long_ir = false;
                        self.cab1_ir_path = None;
                    } else {
                        self.live_fx.cab2_ir_ready = false;
                    }
                    self.asset_names.remove(&blk);
                    self.asset_paths.remove(&blk);
                } else if role == "nam" {
                    if blk == FX_NAM1 {
                        self.live_fx.nam1_ready = false;
                    } else if blk == FX_NAM2 {
                        self.live_fx.nam2_ready = false;
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.clear_nam2(self.active_slot as u8);
                        }
                    }
                    self.asset_names.remove(&blk);
                    self.asset_paths.remove(&blk);
                    self.asset_notes.remove(&blk);
                    self.nam_loudness_db.remove(&blk);
                    self.nam_input_dbu.remove(&blk);
                }
                self.save_active_slot_assets();
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
            }
            DeviceCommand::LoadNam { block, path } => {
                let blk = block as usize;
                let unit = if blk == FX_NAM2 { 1 } else { 0 };
                let parsed = pod_midi::tonex::extract_a2lite_with_meta(Path::new(&path))?;
                let name = parsed.name.clone();
                if let Some(midi) = &mut self.midi {
                    midi.upload_capture_unit(
                        self.active_slot as u8,
                        unit,
                        &name,
                        &parsed.weights,
                        self.live_telem.gain,
                        self.live_telem.bass,
                        self.live_telem.mid,
                        self.live_telem.treble,
                        self.live_telem.volume,
                        self.live_telem.color_idx,
                    )?;
                }
                self.live_fx.blocks[blk].model = 0;
                self.live_fx.blocks[blk].enabled = true;
                if unit == 0 {
                    self.live_fx.nam1_ready = true;
                } else {
                    self.live_fx.nam2_ready = true;
                }
                if let Some(lufs) = parsed.loudness_db {
                    self.nam_loudness_db.insert(blk, lufs);
                    if self.preset_auto_level_nam() {
                        let (cc, _) = nam_level_cc_for_db((-18.0 - lufs).clamp(-9.0, 9.0));
                        self.live_fx.blocks[blk].p[1] = cc;
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_fx_param(blk as u8, 1, cc);
                        }
                    }
                } else {
                    self.nam_loudness_db.remove(&blk);
                }
                if let Some(dbu) = parsed.input_level_dbu {
                    self.nam_input_dbu.insert(blk, dbu);
                } else {
                    self.nam_input_dbu.remove(&blk);
                }
                self.rebuild_nam_note(blk);
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_fx_enable(blk as u8, true);
                }
                self.asset_names.insert(blk, name.clone());
                self.asset_paths.insert(blk, path.clone());
                self.save_active_slot_assets();
                self.sync_active_bank_and_persist();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice(format!("Loaded NAM capture '{name}'")));
                self.emit(DeviceEvent::StateChanged(StateDelta::Block(block)));
            }
            DeviceCommand::LoadIr { block, path } => {
                let blk = block as usize;
                let unit = if blk == FX_CAB2 { 1u8 } else { 0u8 };
                let ir = pod_midi::tonex::extract_wav_ir_full(Path::new(&path))?;
                // Case 1: Loading into Cab 2 while Cab 1 holds a 2048-sample long IR.
                if unit == 1 && self.cab1_long_ir {
                    self.active_prompt = Some((
                        DevicePrompt {
                            id: "ir_memory_full".into(),
                            title: "IR memory full".into(),
                            body: format!(
                                "Cab 1 plays a 2048-sample IR, which uses Cab 2's memory. To load \"{}\" into Cab 2, Cab 1's IR has to be shortened to 1024 samples.",
                                ir.name
                            ),
                            warn: true,
                            choices: vec![
                                DevicePromptChoice {
                                    id: "shorten_cab1".into(),
                                    label: "Shorten Cab 1's IR and continue".into(),
                                    primary: true,
                                },
                                DevicePromptChoice {
                                    id: "cancel".into(),
                                    label: "Cancel".into(),
                                    primary: false,
                                },
                            ],
                        },
                        PendingPrompt::MemoryFull {
                            then_load_path: Some(path),
                        },
                    ));
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    return Ok(());
                }
                // Case 2: Long IR (>1024 samples) while Cab 2 is ON or targeting Cab 2 -> ask user.
                if ir.long.is_some() && (unit == 1 || self.live_fx.blocks[FX_CAB2].enabled) {
                    let (long_lbl, short_lbl) = if unit == 0 {
                        (
                            "Turn off Cab 2 and load the full 2048-sample IR",
                            "Load shortened to 1024 samples",
                        )
                    } else {
                        (
                            "Load the full 2048-sample IR into Cab 1 (Cab 2 turns off)",
                            "Load shortened (1024 samples) into Cab 2",
                        )
                    };
                    self.active_prompt = Some((
                        DevicePrompt {
                            id: "long_ir".into(),
                            title: "Long IR (2048 samples)".into(),
                            body: format!(
                                "\"{}\" rings on past 1024 samples (21 ms). Long IRs run on Cab 1 and use Cab 2's memory too, so Cab 2 has to be off while it's loaded.",
                                ir.name
                            ),
                            warn: false,
                            choices: vec![
                                DevicePromptChoice {
                                    id: "load_long".into(),
                                    label: long_lbl.into(),
                                    primary: true,
                                },
                                DevicePromptChoice {
                                    id: "load_short".into(),
                                    label: short_lbl.into(),
                                    primary: false,
                                },
                                DevicePromptChoice {
                                    id: "cancel".into(),
                                    label: "Cancel".into(),
                                    primary: false,
                                },
                            ],
                        },
                        PendingPrompt::LongIr {
                            cab_unit: unit,
                            path,
                        },
                    ));
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    return Ok(());
                }
                let use_long = unit == 0 && ir.long.is_some() && !self.live_fx.blocks[FX_CAB2].enabled;
                self.upload_ir_resolved(blk, &path, use_long)?;
            }
            DeviceCommand::SetGlobal { param, value } => {
                let v = if param == GLOBAL_INPUT_TRIM {
                    let db = value.clamp(-15.0, 15.0);
                    let raw = if db <= 0.0 {
                        64.0 + db * (64.0 / 15.0)
                    } else {
                        64.0 + db * (63.0 / 15.0)
                    };
                    raw.round().clamp(0.0, 127.0) as u8
                } else if param == GLOBAL_VOLUME {
                    (value.clamp(0.0, 100.0) / 100.0 * 127.0).round() as u8
                } else if param == GLOBAL_HP_BOOST {
                    (value.clamp(0.0, 12.0) / 12.0 * 127.0).round() as u8
                } else {
                    value.round().clamp(0.0, 127.0) as u8
                };
                let cc = match param {
                    GLOBAL_INPUT_TRIM => {
                        self.input_trim = v;
                        self.saved_input_trim = v;
                        Some(CC_INPUT_TRIM)
                    }
                    GLOBAL_GAIN => {
                        if self.live_telem.gain != v {
                            self.push_undo_merged(UndoMergeKey::GlobalDrag(param));
                            self.live_telem.gain = v;
                        }
                        Some(CC_GAIN)
                    }
                    GLOBAL_BASS => {
                        if self.live_telem.bass != v {
                            self.push_undo_merged(UndoMergeKey::GlobalDrag(param));
                            self.live_telem.bass = v;
                        }
                        Some(CC_BASS)
                    }
                    GLOBAL_MID => {
                        if self.live_telem.mid != v {
                            self.push_undo_merged(UndoMergeKey::GlobalDrag(param));
                            self.live_telem.mid = v;
                        }
                        Some(CC_MID)
                    }
                    GLOBAL_TREBLE => {
                        if self.live_telem.treble != v {
                            self.push_undo_merged(UndoMergeKey::GlobalDrag(param));
                            self.live_telem.treble = v;
                        }
                        Some(CC_TREBLE)
                    }
                    GLOBAL_VOLUME => {
                        if self.live_telem.volume != v {
                            self.push_undo_merged(UndoMergeKey::GlobalDrag(param));
                            self.live_telem.volume = v;
                        }
                        Some(CC_VOLUME)
                    }
                    GLOBAL_HP_BOOST => {
                        self.hp_boost = v;
                        self.saved_hp_boost = v;
                        Some(CC_HP_BOOST)
                    }
                    _ => None,
                };
                if let (Some(midi), Some(cc_id)) = (&mut self.midi, cc) {
                    midi.set_param(cc_id, v)?;
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Globals));
            }
            DeviceCommand::SetBypass(on) => {
                self.live_telem.bypass = on;
                if let Some(midi) = &mut self.midi {
                    midi.set_param(CC_BYPASS, if on { 127 } else { 0 })?;
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetTuner(on) => {
                self.state.tuner_on = on;
                if let Some(midi) = &mut self.midi {
                    midi.set_param(CC_TUNER, if on { 127 } else { 0 })?;
                }
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetTempoBpm(bpm) => {
                let clamped = clamp_bpm(bpm);
                let t = self.live_fx.tempo.get_or_insert(TonexTempoState {
                    cfg: TonexTempoCfg::default(),
                    bpm_x10: 1200,
                });
                t.bpm_x10 = bpm_x10(clamped);
                if let Some(midi) = &mut self.midi {
                    midi.set_bpm(clamped)?;
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::TapTempo => {
                if let Some(midi) = &mut self.midi {
                    midi.tap_tempo()?;
                } else {
                    let now_ms = self.boot_instant.elapsed().as_millis() as u64;
                    if let Some(bpm) = self.tap_counter.tap(now_ms) {
                        let t = self.live_fx.tempo.get_or_insert(TonexTempoState {
                            cfg: TonexTempoCfg::default(),
                            bpm_x10: 1200,
                        });
                        t.bpm_x10 = bpm_x10(bpm);
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    }
                }
            }
            DeviceCommand::Looper(lcmd) => {
                if let Some(midi) = &mut self.midi {
                    match lcmd {
                        LooperCmd::SelectTrack(t) => midi.looper_cmd(LOOPER_SELECT, t, 0)?,
                        LooperCmd::TapTrack(t) => midi.looper_cmd(pod_midi::tonex::LOOPER_TAP, t, 0)?,
                        LooperCmd::RecordOrOverdub => midi.looper_cmd(LOOPER_PRESS, 0, 0)?,
                        LooperCmd::PlayStop => midi.looper_cmd(LOOPER_STOP_ONE, 0, 0)?,
                        LooperCmd::StopTrack(t) => midi.looper_cmd(LOOPER_STOP_ONE, t, 0)?,
                        LooperCmd::StopAll => midi.looper_cmd(LOOPER_STOP_ALL, 0, 0)?,
                        LooperCmd::ClearTrack(t) => midi.looper_cmd(LOOPER_CLEAR_LOOP, t, 0)?,
                        LooperCmd::ClearAll => midi.looper_cmd(LOOPER_CLEAR_SELECTED, ALL_LOOPS, 0)?,
                        LooperCmd::Undo => {}
                        LooperCmd::SetReverse { track, enabled } => midi.looper_cmd(
                            LOOPER_REVERSE,
                            track.unwrap_or(ALL_LOOPS),
                            u8::from(enabled),
                        )?,
                        LooperCmd::SetHalfSpeed { track, enabled } => midi.looper_cmd(
                            LOOPER_HALF,
                            track.unwrap_or(ALL_LOOPS),
                            u8::from(enabled),
                        )?,
                        LooperCmd::SetLevel { track, value } => midi.looper_cmd(
                            LOOPER_LEVEL,
                            track,
                            (value.clamp(0.0, 1.0) * 127.0).round() as u8,
                        )?,
                        LooperCmd::SetInLevel { track, value } => midi.looper_cmd(
                            pod_midi::tonex::LOOPER_IN_LEVEL,
                            track,
                            (value.clamp(0.0, 1.0) * 127.0).round() as u8,
                        )?,
                        LooperCmd::SetTone { track, band, value } => {
                            let op = pod_midi::tonex::LOOPER_TONE_BASS + band.min(2);
                            midi.looper_cmd(op, track, value & 0x7F)?;
                        }
                    }
                }
            }
            DeviceCommand::SubscribeSpectrum(block) => {
                self.last_spectrum_keepalive = block.map(|b| (b as u8, Instant::now()));
                if let Some(midi) = &mut self.midi {
                    midi.request_spectrum(block.map(|b| b as u8))?;
                }
            }
            DeviceCommand::SetOutputRouting(routing) => {
                let usb = from_device_out_mode(routing.usb_mode);
                let hp = from_device_out_mode(routing.phones_mode);
                self.live_telem.route_mode = tonex_out::set_own(
                    self.live_telem.route_mode,
                    TonexOutput::Usb,
                    routing.usb_per_preset,
                    self.global_usb_out,
                );
                self.live_telem.route_mode = tonex_out::set_own(
                    self.live_telem.route_mode,
                    TonexOutput::Headphones,
                    routing.phones_per_preset,
                    self.global_hp_out,
                );
                self.live_telem.route_mode = tonex_out::set_mode(
                    self.live_telem.route_mode,
                    TonexOutput::Usb,
                    usb,
                    &mut self.global_usb_out,
                );
                self.live_telem.route_mode = tonex_out::set_mode(
                    self.live_telem.route_mode,
                    TonexOutput::Headphones,
                    hp,
                    &mut self.global_hp_out,
                );
                self.mix_computer_playback = routing.mix_computer_playback;
                if let Some(midi) = &mut self.midi {
                    let _ = midi.set_param(PARAM_OUT_USB, usb as u8);
                    let _ = midi.set_param(PARAM_OUT_HP, hp as u8);
                    let _ = midi.set_param(
                        PARAM_OUT_USB_OWN,
                        if routing.usb_per_preset { 127 } else { 0 },
                    );
                    let _ = midi.set_param(
                        PARAM_OUT_HP_OWN,
                        if routing.phones_per_preset { 127 } else { 0 },
                    );
                    let _ = midi.set_param(
                        PARAM_HP_MIX,
                        if routing.mix_computer_playback { 127 } else { 0 },
                    );
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Io));
            }
            DeviceCommand::SetPcMirrorConfig(cfg) => {
                let prev_send = self.pc_mirror_cfg.input_send_enabled;
                self.pc_mirror_cfg = cfg.clone();
                if let Some(dir) = &self.store_dir {
                    let _ = std::fs::create_dir_all(dir);
                    if let Ok(json) = serde_json::to_string_pretty(&self.pc_mirror_cfg) {
                        let _ = std::fs::write(dir.join("audio_monitor.json"), json);
                    }
                }
                if let Some(br) = &self.audio_bridge {
                    br.update_config(&pc_mirror_to_dual(&self.pc_mirror_cfg));
                }
                if self.pc_mirror_cfg.input_send_enabled != prev_send {
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.set_param(
                            CC_USB_REAMP,
                            if self.pc_mirror_cfg.input_send_enabled {
                                127
                            } else {
                                0
                            },
                        );
                    }
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Io));
            }
            DeviceCommand::RefreshPcMirrorDevices => {
                spawn_audio_device_scan(Arc::clone(&self.pc_audio_lists), Arc::clone(&self.wake));
            }
            DeviceCommand::SetHardwareKnobMode(mode) => {
                self.knob_mode = mode.min(2);
                self.push_effective_knobs_to_pedal();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetHardwareKnob {
                layer,
                knob,
                target,
            } => {
                let l = (layer as usize).min(1);
                let k = (knob as usize).min(3);
                if self.knob_mode == 0 {
                    self.knob_mode = 2; // Factory -> Custom on first assignment
                }
                let map = if self.knob_mode == 1 {
                    &mut self.global_knobs
                } else {
                    &mut self.custom_knobs
                };
                map.layers[l][k] = target.map(|(block, pidx)| TonexKnobTarget { block, pidx });
                self.push_effective_knobs_to_pedal();
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::OnDeviceMidiSync => {
                if let Some(midi) = &mut self.midi {
                    self.pedal_midi_pulling = Some(Vec::new());
                    let _ = midi.request_midi_map_entry(0);
                    self.emit(DeviceEvent::Notice("Syncing on-device MIDI map from ToneX One...".into()));
                } else {
                    self.emit(DeviceEvent::Notice("Connect a ToneX One to sync its flash MIDI map".into()));
                }
            }
            DeviceCommand::OnDeviceMidiDelete(idx) => {
                self.pedal_midi_hw_rows = None;
                if idx < self.pedal_midi_map.mappings.len() {
                    self.pedal_midi_map.mappings.remove(idx);
                    self.persist_pedal_midi_map();
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.sync_midi_map(&self.pedal_midi_map, false, 0);
                        let _ = midi.save_midi_map();
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                }
            }
            DeviceCommand::OnDeviceMidiClearAll => {
                self.pedal_midi_hw_rows = None;
                self.pedal_midi_map.mappings.clear();
                self.persist_pedal_midi_map();
                if let Some(midi) = &mut self.midi {
                    let _ = midi.sync_midi_map(&self.pedal_midi_map, false, 0);
                    let _ = midi.save_midi_map();
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::Notice("Cleared on-device MIDI map".into()));
                self.emit(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::OnDeviceMidiQuickSetup { id, channel } => {
                let setup = match id.as_str() {
                    "pc_0_15" => Some(QuickSetup::PresetsOnProgramChange),
                    "pc_0_127" => Some(QuickSetup::PresetsOnProgramChange128),
                    "classic_cc" => Some(QuickSetup::ClassicCcChart),
                    _ => None,
                };
                if let Some(s) = setup {
                    let ch = if channel == 0 { ANY_CHANNEL } else { (channel - 1).min(15) };
                    self.pedal_midi_hw_rows = None;
                    let mut added = 0usize;
                    for (ctrl, target) in s.mappings(ch) {
                        if !self
                            .pedal_midi_map
                            .mappings
                            .iter()
                            .any(|m| m.target == target && m.preset_slot.is_none())
                        {
                            self.pedal_midi_map.assign(ctrl, target);
                            added += 1;
                        }
                    }
                    self.persist_pedal_midi_map();
                    if let Some(midi) = &mut self.midi {
                        let _ = midi.sync_midi_map(&self.pedal_midi_map, false, 0);
                        let _ = midi.save_midi_map();
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::Notice(format!(
                        "Applied Quick Setup '{}' ({added} mapping(s) added)",
                        s.label()
                    )));
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                }
            }
            DeviceCommand::AnswerPrompt { choice_id, .. } => {
                if let Some((_, pending)) = self.active_prompt.take() {
                    match (pending, choice_id.as_str()) {
                        (PendingPrompt::LongIr { path, .. }, "load_long") => {
                            self.upload_ir_resolved(FX_CAB1, &path, true)?;
                        }
                        (PendingPrompt::LongIr { cab_unit, path }, "load_short") => {
                            let blk = if cab_unit == 1 { FX_CAB2 } else { FX_CAB1 };
                            self.upload_ir_resolved(blk, &path, false)?;
                        }
                        (PendingPrompt::MemoryFull { then_load_path }, "shorten_cab1") => {
                            if let Some(p1) = self.cab1_ir_path.clone() {
                                let _ = self.upload_ir_resolved(FX_CAB1, &p1, false);
                            } else {
                                self.cab1_long_ir = false;
                            }
                            if let Some(p2) = then_load_path {
                                self.upload_ir_resolved(FX_CAB2, &p2, false)?;
                            } else {
                                self.live_fx.blocks[FX_CAB2].enabled = true;
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.set_fx_enable(FX_CAB2 as u8, true);
                                }
                            }
                        }
                        (
                            PendingPrompt::DelayCap {
                                enable_block,
                                shorten,
                            },
                            "shorten",
                        ) => {
                            self.push_undo();
                            for (b, cc) in shorten {
                                self.live_fx.blocks[b].p[0] = cc;
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.set_fx_param(b as u8, 0, cc);
                                }
                            }
                            self.live_fx.blocks[enable_block].enabled = true;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_fx_enable(enable_block as u8, true);
                            }
                        }
                        _ => {}
                    }
                    self.rebuild_rig_state();
                    self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                }
            }
            DeviceCommand::ImportMaintenanceBackup(src) => {
                let src_path = PathBuf::from(&src);
                match flash::validate_stock_backup_file(&src_path) {
                    Ok((_, _, sha)) => {
                        let backups_dir = self.backups_dir();
                        let _ = std::fs::create_dir_all(&backups_dir);
                        let fname = src_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("tonex_one_stock_imported.bin");
                        let dst_bin = backups_dir.join(fname);
                        if dst_bin != src_path {
                            let _ = std::fs::copy(&src_path, &dst_bin);
                            let src_sha = src_path.with_extension("sha256");
                            let dst_sha = dst_bin.with_extension("sha256");
                            if src_sha.is_file() {
                                let _ = std::fs::copy(&src_sha, &dst_sha);
                            } else {
                                let _ = std::fs::write(&dst_sha, format!("{sha}  {fname}\n"));
                            }
                        }
                        self.verified_backup_path = Some(dst_bin);
                        let short_sha = &sha[..sha.len().min(12)];
                        self.fw_step_callout.insert(
                            2,
                            (
                                WizardTone::Ok,
                                format!("Verified stock backup loaded · SHA {short_sha}"),
                            ),
                        );
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::Notice(format!(
                            "Loaded verified stock backup ({fname})"
                        )));
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    }
                    Err(e) => {
                        self.fw_step_callout.insert(2, (WizardTone::Err, e.clone()));
                        self.rebuild_rig_state();
                        self.emit(DeviceEvent::Error(e));
                        self.emit(DeviceEvent::StateChanged(StateDelta::Full));
                    }
                }
            }
            DeviceCommand::ExportMaintenanceBackup(dst) => {
                let Some(src_bin) = self.verified_backup_path.clone() else {
                    bail!("No verified stock backup available to export");
                };
                let dst_bin = PathBuf::from(&dst);
                std::fs::copy(&src_bin, &dst_bin)?;
                let src_sha = src_bin.with_extension("sha256");
                if src_sha.is_file() {
                    let _ = std::fs::copy(&src_sha, dst_bin.with_extension("sha256"));
                }
                self.emit(DeviceEvent::Notice(format!(
                    "Saved copy of stock backup to {}",
                    dst_bin.display()
                )));
            }
            DeviceCommand::DiLooper(dcmd) => {
                match dcmd {
                    DiLooperCmd::ToggleRecord => match self.di_looper.mode() {
                        DiLooperMode::Armed => {
                            self.di_looper.stop();
                            if let Some(prev) = self.di_prev_usb_out.take() {
                                self.global_usb_out = prev;
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.set_param(PARAM_OUT_USB, prev as u8);
                                }
                            }
                        }
                        DiLooperMode::Recording => {
                            if let Some(prev) = self.di_prev_usb_out.take() {
                                self.global_usb_out = prev;
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.set_param(PARAM_OUT_USB, prev as u8);
                                }
                            }
                            if self.di_looper.stop_record_and_play() {
                                if let Some(midi) = &mut self.midi {
                                    let _ = midi.set_param(CC_USB_REAMP, 127);
                                }
                            }
                        }
                        _ => {
                            self.test_riff = false;
                            if self.di_prev_usb_out.is_none() {
                                self.di_prev_usb_out = Some(self.global_usb_out);
                            }
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_param(CC_ROUTE, 0);
                                let _ = midi.set_param(CC_USB_REAMP, 0);
                                let _ = midi.set_param(
                                    PARAM_OUT_USB,
                                    OutMode::AmpLeftDryRight as u8,
                                );
                            }
                            self.di_looper.start_record();
                        }
                    },
                    DiLooperCmd::TogglePlay => {
                        if self.di_looper.mode() == DiLooperMode::Playing {
                            self.di_looper.stop();
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_param(CC_USB_REAMP, 0);
                            }
                        } else if self.di_looper.start_play() {
                            self.test_riff = false;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_param(CC_ROUTE, 0);
                                let _ = midi.set_param(CC_USB_REAMP, 127);
                            }
                        }
                    }
                    DiLooperCmd::Stop => {
                        self.di_looper.stop();
                        if let Some(prev) = self.di_prev_usb_out.take() {
                            self.global_usb_out = prev;
                            if let Some(midi) = &mut self.midi {
                                let _ = midi.set_param(PARAM_OUT_USB, prev as u8);
                            }
                        }
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_param(CC_USB_REAMP, 0);
                        }
                    }
                    DiLooperCmd::SetAutoStart(on) => self.di_looper.set_auto_start(on),
                    DiLooperCmd::SetTrim { start, end } => self.di_looper.set_trim(start, end),
                    DiLooperCmd::SetGainDb(db) => self.di_looper.set_gain_db(db),
                    DiLooperCmd::SetOsVolume(_) => {}
                    DiLooperCmd::SaveAs(name) => {
                        if let Err(e) = self.di_looper.save_current_as(&name) {
                            self.emit(DeviceEvent::Error(e.to_string()));
                        }
                    }
                    DiLooperCmd::LoadPath(path) => {
                        if let Err(e) = self.di_looper.load_wav(Path::new(&path)) {
                            self.emit(DeviceEvent::Error(e.to_string()));
                        }
                    }
                    DiLooperCmd::DeleteSaved(path) => {
                        let _ = self.di_looper.delete_saved(Path::new(&path));
                    }
                    DiLooperCmd::Clear => {
                        self.di_looper.clear();
                        if let Some(midi) = &mut self.midi {
                            let _ = midi.set_param(CC_USB_REAMP, 0);
                        }
                    }
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Io));
            }
            DeviceCommand::SetUsbAudioHighSpeed24Bit(high_speed) => {
                let mode = if high_speed {
                    UsbAudioMode::Uac2
                } else {
                    UsbAudioMode::Uac1
                };
                self.usb_audio_fmt.high_speed_24bit = high_speed;
                self.usb_audio_fmt.active_description = if high_speed {
                    "24-bit Â· High-Speed (UAC2)".into()
                } else {
                    "16-bit Â· Compatibility (UAC1)".into()
                };
                if let Some(midi) = self.midi.take() {
                    // Close MIDI IN first, send 0x51, then close MIDI OUT off the UI thread before
                    // the pedal detaches (1.5 s later) so WinMM never wedges this process.
                    midi.set_usb_audio_mode_and_close(mode);
                    self.state.connection = ConnectionState::Offline {
                        reason: "Re-enumerating USB audio mode...".into(),
                    };
                    self.emit(DeviceEvent::Notice(
                        "USB audio mode updated; pedal is re-enumerating (reconnects in ~2 s)."
                            .into(),
                    ));
                }
                self.rebuild_rig_state();
                self.emit(DeviceEvent::StateChanged(StateDelta::Io));
            }
            DeviceCommand::AddBlock { .. }
            | DeviceCommand::RemoveBlock(_)
            | DeviceCommand::AudioEngine(_)
            | DeviceCommand::Raw(_) => {}
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<DeviceEvent> {
        self.drain_midi_events();
        self.events_rx.try_recv().ok()
    }

    fn close(mut self: Box<Self>) {
        // Detach audio bridge, DI looper, and MIDI teardown onto background threads so close finishes inside 400 ms.
        self.di_looper.stop();
        if let Some(br) = self.audio_bridge.take() {
            let _ = std::thread::Builder::new()
                .name("tonex-audio-drop".into())
                .spawn(move || drop(br));
        }
        drop(self.midi.take());
    }

    fn maintenance(&mut self) -> Option<&mut dyn Maintenance> {
        Some(&mut self.maintenance)
    }

    fn export_preset(&self, slot: u16) -> Option<PresetBlob> {
        let idx = (slot as usize).min(NUM_SLOTS - 1);
        let s = self.slots.get(idx)?;
        let payload = serde_json::json!({
            "name": s.name,
            "notes": s.notes,
            "color_idx": s.color_idx,
            "blocks": s.fx.blocks,
            "order": s.fx.order,
            "lanes": s.fx.lanes,
        });
        Some(PresetBlob {
            driver_id: "tonex-one".into(),
            format: "tonex-slot".into(),
            version: 1,
            bytes: serde_json::to_vec(&payload).ok()?,
        })
    }

    fn import_snapshot(&self, snapshot: &RigSnapshot) -> Option<Translation> {
        let _ = TonexTempoCfg::default();
        Some(translate_snapshot_to_tonex(snapshot))
    }
}

fn pc_mirror_to_dual(c: &PcMirrorConfig) -> DualRigConfig {
    DualRigConfig {
        listen_enabled: c.listen_enabled,
        output_device_id: c.output_device_id.clone(),
        monitor_mix: match c.monitor_mix {
            1 => ChannelMix::LeftMono,
            2 => ChannelMix::RightMono,
            _ => ChannelMix::Stereo,
        },
        latency_mode: if c.latency_mode == 1 {
            LatencyMode::Exclusive
        } else {
            LatencyMode::SharedLowLatency
        },
        buffer_preference: match c.buffer_preference {
            1 => BufferPreference::Samples32,
            2 => BufferPreference::Samples64,
            3 => BufferPreference::Samples128,
            4 => BufferPreference::Samples256,
            5 => BufferPreference::Samples512,
            _ => BufferPreference::AutoLowest,
        },
        keep_rig_daw_shareable: c.keep_rig_daw_shareable,
        monitor_gain_db: c.monitor_gain_db,
        input_send_enabled: c.input_send_enabled,
        input_device_id: c.input_device_id.clone(),
    }
}

fn spawn_audio_device_scan(
    dest: Arc<Mutex<(Vec<PcAudioEndpoint>, Vec<PcAudioEndpoint>, bool)>>,
    wake: WakeFn,
) {
    let _ = std::thread::Builder::new()
        .name("tonex-audio-scan".into())
        .spawn(move || {
            let profile = RigAudioProfile::tonex_one();
            let outputs: Vec<PcAudioEndpoint> = DualRigBridge::list_pc_outputs(&profile)
                .into_iter()
                .map(|e| PcAudioEndpoint {
                    id: e.id,
                    name: e.name,
                    likely_bluetooth: e.likely_bluetooth,
                })
                .collect();
            let inputs: Vec<PcAudioEndpoint> = DualRigBridge::list_pc_inputs(&profile)
                .into_iter()
                .map(|e| PcAudioEndpoint {
                    id: e.id,
                    name: e.name,
                    likely_bluetooth: e.likely_bluetooth,
                })
                .collect();
            if let Ok(mut guard) = dest.lock() {
                guard.0 = outputs;
                guard.1 = inputs;
                guard.2 = true;
            }
            wake();
        });
}

fn format_pm_control(c: PmControl) -> String {
    let ch = |ch: u8| {
        if ch == ANY_CHANNEL {
            String::new()
        } else {
            format!(" ch{}", ch + 1)
        }
    };
    match c {
        PmControl::Cc { channel, cc } => format!("CC {cc}{}", ch(channel)),
        PmControl::Note { channel, note } => format!("Note {note}{}", ch(channel)),
        PmControl::Pc { channel, program } => format!("PC {program}{}", ch(channel)),
        PmControl::Mmc { cmd } => format!("MMC 0x{cmd:02X}"),
    }
}

fn format_pedal_entry_trigger(e: &PedalMapEntry) -> String {
    let ch = if e.channel >= 16 {
        String::new()
    } else {
        format!(" ch{}", e.channel + 1)
    };
    match e.msg_type {
        1 => format!("Note {}{ch}", e.number),
        2 => format!("CC {}{ch}", e.number),
        3 => format!("PC {}{ch}", e.number),
        4 => format!("MMC 0x{:02X}", e.number),
        _ => format!("Msg {} #{}{ch}", e.msg_type, e.number),
    }
}

fn format_pedal_entry_action(e: &PedalMapEntry) -> String {
    if let Some(m) = pod_midi::tonex::pedal_entry_mapping(e) {
        return m.target.label();
    }
    format!("Action {} ({}, {})", e.action, e.arg0, e.arg1)
}
