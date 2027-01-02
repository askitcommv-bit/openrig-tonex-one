//! Unified hardware-agnostic Keyboard + MIDI mapping controller for [`super::RigApp`].
//!
//! Wraps [`crate::KeyMap`], [`openrig_midi::MidiService`], [`openrig_midi::MidiMaps`], and
//! [`crate::mapping`] so every block tile, preset row, toolbar button, and parameter slider in
//! Unified OpenRig automatically gets right-click (desktop) and tap-and-hold (Android)
//! Map Key / Learn MIDI / Assign MIDI manually menus, badges, and live execution.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use openrig_device::{AbSlot, DeviceCommand, RigState};
use openrig_midi::{
    known_light_hint, known_lit_value, Action, Control, DeviceId, Light, MapOutcome, MidiConfig,
    MidiEvent, MidiMap, MidiMaps, MidiService, MidiTarget, Mode, PortFilter, TargetKind, Waker,
};
use serde::{Deserialize, Serialize};

use crate::key_map::KeyMap;
use crate::mapping::{
    manual_midi_dialog, ManualMidi, ManualMidiDialog, ManualMidiNotes, ManualMidiOutcome,
    MappingAction, MappingInfo, MidiKind, MidiRole,
};
use crate::press::Press;
use crate::store;
use crate::theme;

const KEYMAP_CTX_KEY: &str = "openrig_unified_keymap";
const MANUAL_PROFILE: &str = "__manual__";

/// Any controllable function in Unified OpenRig that can be bound to a keyboard key or MIDI control.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnifiedTarget {
    Preset(u16),
    ToggleBlock(u32),
    Param { block: u32, param: u32 },
    Global(u32),
    Bypass,
    Tuner,
    LooperToggle,
    AbToggle,
    TapTempo,
    SplitToggle,
}

impl MidiTarget for UnifiedTarget {
    fn kind(&self) -> TargetKind {
        match self {
            UnifiedTarget::Preset(_) | UnifiedTarget::LooperToggle | UnifiedTarget::TapTempo => {
                TargetKind::Trigger
            }
            UnifiedTarget::ToggleBlock(_)
            | UnifiedTarget::Bypass
            | UnifiedTarget::Tuner
            | UnifiedTarget::AbToggle
            | UnifiedTarget::SplitToggle => TargetKind::OnOff,
            UnifiedTarget::Param { .. } | UnifiedTarget::Global(_) => TargetKind::Continuous,
        }
    }
}

impl UnifiedTarget {
    pub fn is_key_mappable(&self) -> bool {
        !matches!(self, UnifiedTarget::Param { .. } | UnifiedTarget::Global(_))
    }

    pub fn press_modes(&self) -> bool {
        !matches!(self, UnifiedTarget::Param { .. } | UnifiedTarget::Global(_))
    }

    pub fn midi_role(&self) -> MidiRole {
        match self.kind() {
            TargetKind::Trigger => MidiRole::Button,
            TargetKind::OnOff => MidiRole::Switch,
            TargetKind::Continuous => MidiRole::Knob,
        }
    }

    pub fn manual_midi_kinds(&self) -> Vec<MidiKind> {
        match self.kind() {
            TargetKind::Continuous => vec![MidiKind::Cc],
            TargetKind::Trigger => vec![MidiKind::Program, MidiKind::Cc, MidiKind::Note],
            TargetKind::OnOff => vec![MidiKind::Cc, MidiKind::Note, MidiKind::Program],
        }
    }

    /// Human-readable description for learn banners, dialogs, and mapping lists.
    pub fn label(&self, state: Option<&RigState>) -> String {
        match self {
            UnifiedTarget::Preset(idx) => {
                let name = state
                    .and_then(|s| s.presets.slots.get(*idx as usize))
                    .map(|p| p.name.as_str())
                    .filter(|n| !n.is_empty());
                match name {
                    Some(n) => format!("Preset {:02} ({n})", idx + 1),
                    None => format!("Preset {:02}", idx + 1),
                }
            }
            UnifiedTarget::ToggleBlock(id) => {
                if let Some(b) = state.and_then(|s| s.chain.blocks.iter().find(|b| b.id == *id)) {
                    format!(
                        "{} ({}) On/Off",
                        b.category_label,
                        super::flow::block_display_name(b)
                    )
                } else {
                    format!("Block {id} On/Off")
                }
            }
            UnifiedTarget::Param { block, param } => {
                if let Some(b) = state.and_then(|s| s.chain.blocks.iter().find(|b| b.id == *block))
                {
                    if let Some(p) = b.params.iter().find(|p| p.id == *param) {
                        return format!("{} - {}", b.category_label, p.spec.label);
                    }
                }
                format!("Block {block} Param {param}")
            }
            UnifiedTarget::Global(param) => {
                if let Some(g) = state.and_then(|s| s.globals.iter().find(|g| g.id == *param)) {
                    return g.spec.label.clone();
                }
                format!("Global {param}")
            }
            UnifiedTarget::Bypass => "Bypass".into(),
            UnifiedTarget::Tuner => "Tuner".into(),
            UnifiedTarget::LooperToggle => "Looper".into(),
            UnifiedTarget::AbToggle => "A/B Slot".into(),
            UnifiedTarget::TapTempo => "Tap Tempo".into(),
            UnifiedTarget::SplitToggle => "Split A/B".into(),
        }
    }
}

/// UI-level side effects triggered by a mapped key or MIDI control.
#[derive(Debug, Default)]
pub struct ControlUiActions {
    pub toggle_looper: bool,
    pub notice: Option<String>,
}

/// Owns keyboard shortcuts, USB/Bluetooth MIDI controller service, MIDI Learn, and manual MIDI UI.
pub struct UnifiedControls {
    midi_dir: PathBuf,
    demo_mode: bool,
    base_exclude_ports: Vec<String>,
    /// Exact OS MIDI input port names marked as ignored by the user (persisted across restarts).
    ignored_ports: Vec<String>,
    available_ports: Vec<DeviceId>,
    open_errors: HashMap<String, String>,
    keys: KeyMap<UnifiedTarget>,
    midi: Option<MidiService>,
    midi_maps: MidiMaps<UnifiedTarget>,
    connected_controllers: Vec<String>,
    midi_learn_label: Option<String>,
    midi_learn_hold: bool,
    key_learn_label: Option<String>,
    quick_setup_channel: u8,
    manual_dialog: Option<(UnifiedTarget, ManualMidiDialog)>,
}

impl UnifiedControls {
    /// Start keyboard + MIDI controller handling. Non-blocking on the UI thread (`AGENTS.md` rule 5).
    ///
    /// `exclude_ports` lists non-fallback hardware driver display names so the controller service
    /// never opens an active pedal's own protocol MIDI port.
    pub fn start(data_dir: &Path, demo_mode: bool, exclude_ports: &[String], wake: Waker) -> Self {
        let key_path = if demo_mode {
            data_dir.join("key_map_demo.json")
        } else {
            data_dir.join("key_map.json")
        };
        let keys = KeyMap::load(key_path, KEYMAP_CTX_KEY);

        let midi_dir = data_dir.join("midi");
        let mut midi_maps = MidiMaps::default();
        let ignored_ports = if demo_mode {
            Vec::new()
        } else {
            if let Some(manual) = load_midi_map(&midi_dir, MANUAL_PROFILE) {
                midi_maps.insert(MANUAL_PROFILE, manual);
            }
            load_ignored_controllers(&midi_dir)
        };

        let base_exclude_ports: Vec<String> = exclude_ports
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let midi = if demo_mode {
            None
        } else {
            let filter = build_port_filter(&base_exclude_ports, &ignored_ports);
            let cfg = MidiConfig {
                client_name: "openrig-ctrl".into(),
                filter,
                ..Default::default()
            };
            Some(MidiService::start(cfg, wake))
        };

        Self {
            midi_dir,
            demo_mode,
            base_exclude_ports,
            ignored_ports,
            available_ports: Vec::new(),
            open_errors: HashMap::new(),
            keys,
            midi,
            midi_maps,
            connected_controllers: Vec::new(),
            midi_learn_label: None,
            midi_learn_hold: false,
            key_learn_label: None,
            quick_setup_channel: 0, // 0 = Any channel, 1..=16 = MIDI Ch 1..16
            manual_dialog: None,
        }
    }

    pub fn midi_connected(&self) -> bool {
        !self.connected_controllers.is_empty()
    }

    pub fn connected_controller_names(&self) -> &[String] {
        &self.connected_controllers
    }

    /// Exact OS MIDI input port names currently ignored by the user.
    pub fn ignored_midi_ports(&self) -> &[String] {
        &self.ignored_ports
    }

    /// True if `port_name` is in the user's remembered ignore list.
    pub fn is_midi_port_ignored(&self, port_name: &str) -> bool {
        self.ignored_ports.iter().any(|p| p == port_name)
    }

    /// Mark or unmark a MIDI input port as ignored and apply immediately on the background MIDI
    /// worker without blocking the UI thread.
    pub fn set_midi_port_ignored(&mut self, port_name: &str, ignored: bool) {
        let changed = if ignored {
            if self.ignored_ports.iter().any(|p| p == port_name) {
                false
            } else {
                self.ignored_ports.push(port_name.to_string());
                true
            }
        } else if let Some(pos) = self.ignored_ports.iter().position(|p| p == port_name) {
            self.ignored_ports.remove(pos);
            true
        } else {
            false
        };
        if !changed {
            return;
        }
        self.apply_ignored_ports();
    }

    /// Remove every remembered port from the ignore list so all controllers open automatically.
    pub fn clear_ignored_midi_ports(&mut self) {
        if self.ignored_ports.is_empty() {
            return;
        }
        self.ignored_ports.clear();
        self.apply_ignored_ports();
    }

    fn apply_ignored_ports(&mut self) {
        self.open_errors.clear();
        if !self.demo_mode {
            save_ignored_controllers(&self.midi_dir, &self.ignored_ports);
        }
        if let Some(svc) = &self.midi {
            svc.set_filter(build_port_filter(
                &self.base_exclude_ports,
                &self.ignored_ports,
            ));
        }
    }

    fn base_filter(&self) -> PortFilter {
        build_port_filter(&self.base_exclude_ports, &[])
    }

    fn is_port_open(&self, port_name: &str) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|m| m.connected().iter().any(|c| c.id.name() == port_name))
    }

    /// Update LED light feedback on every connected MIDI controller that has an output port
    /// (e.g. Akai APC mini, Launchpad, MIDI pedalboards with LED feedback) and return the 3-byte
    /// MIDI light messages for [`crate::controller_display::DisplayFeed`].
    ///
    /// `MidiService::show_lights` diffs against the last sent values, so calling this every frame
    /// is cheap and only sends MIDI bytes when a state or light color changes.
    pub fn sync_lights(&mut self, state: &RigState) -> Vec<[u8; 3]> {
        let mut all_msgs: Vec<[u8; 3]> = Vec::new();
        let Some(svc) = self.midi.as_mut() else {
            return all_msgs;
        };
        let connected: Vec<DeviceId> = svc.connected().iter().map(|c| c.id.clone()).collect();
        for dev in &connected {
            let lit = known_lit_value(dev.name());
            let mut pairs: Vec<(Control, u8)> = Vec::new();
            if let Some(map) = self.midi_maps.get(dev.profile()) {
                pairs.extend(map.lights(|t| target_is_on(t, state), lit));
            }
            if let Some(manual) = self.midi_maps.get(MANUAL_PROFILE) {
                for (ctrl, val) in manual.lights(|t| target_is_on(t, state), lit) {
                    if !pairs.iter().any(|(c, _)| *c == ctrl) {
                        pairs.push((ctrl, val));
                    }
                }
            }
            if !pairs.is_empty() {
                svc.show_lights(dev, &pairs);
                for (ctrl, val) in pairs {
                    if let Some(bytes) = ctrl.light_message(val) {
                        all_msgs.push(bytes);
                    }
                }
            }
        }
        all_msgs
    }

    pub fn is_learning(&self) -> bool {
        self.keys.learning().is_some() || self.midi_maps.learning().is_some()
    }

    /// Ask the background MIDI service to rescan ports (e.g. right after a Bluetooth link comes up).
    pub fn rescan_midi(&self) {
        if let Some(m) = &self.midi {
            m.rescan();
        }
    }

    /// Build [`MappingInfo`] for any control so right-click / long-press menus and tile badges work.
    pub fn mapping_info(&self, target: &UnifiedTarget) -> MappingInfo {
        let key = if target.is_key_mappable() {
            self.keys.data().label_of(target)
        } else {
            None
        };
        let ctrl = self.midi_maps.control_of(target).map(|(_, c)| c);
        MappingInfo {
            key_mappable: target.is_key_mappable(),
            key,
            midi_connected: self.midi_connected(),
            midi: ctrl.map(Control::short_label),
            midi_long: ctrl.map(Control::describe),
            midi_manual: target.manual_midi_kinds(),
            press_modes: target.press_modes(),
            ..Default::default()
        }
    }

    /// Handle an item picked from any control's context menu (`Map Keyboard Key...`, `Learn MIDI...`, etc.).
    pub fn handle_action(&mut self, target: UnifiedTarget, label: String, action: MappingAction) {
        match action {
            MappingAction::LearnKey => {
                self.midi_maps.cancel_learn();
                self.midi_learn_label = None;
                self.key_learn_label = Some(label);
                self.keys.start_learn_press(target, Press::Any);
            }
            MappingAction::LearnKeyHold => {
                self.midi_maps.cancel_learn();
                self.midi_learn_label = None;
                self.key_learn_label = Some(label);
                self.keys.start_learn_press(target, Press::Hold);
            }
            MappingAction::ForgetKey => {
                self.keys.forget_target(&target);
            }
            MappingAction::LearnMidi | MappingAction::LearnMidiForPreset => {
                self.keys.cancel_learn();
                self.key_learn_label = None;
                self.midi_learn_label = Some(label);
                self.midi_learn_hold = false;
                self.midi_maps.start_learn(target);
            }
            MappingAction::LearnMidiHold | MappingAction::LearnMidiHoldForPreset => {
                self.keys.cancel_learn();
                self.key_learn_label = None;
                self.midi_learn_label = Some(label);
                self.midi_learn_hold = true;
                self.midi_maps.start_learn(target);
            }
            MappingAction::ForgetMidi | MappingAction::ForgetMidiForPreset => {
                self.midi_maps.forget(&target);
                self.save_changed_midi();
            }
            MappingAction::AssignMidi => {
                self.keys.cancel_learn();
                self.midi_maps.cancel_learn();
                self.key_learn_label = None;
                self.midi_learn_label = None;
                let existing = self.midi_maps.control_of(&target).map(|(_, c)| c);
                let existing_mode = self
                    .midi_maps
                    .iter()
                    .find_map(|(_, m)| m.mapping_of(&target).map(|e| e.mode()));
                let value = match existing {
                    Some(Control::Cc { channel, cc }) => ManualMidi {
                        kind: MidiKind::Cc,
                        channel: Some(channel),
                        number: cc,
                        by_value: existing_mode == Some(Mode::Momentary),
                        press: Press::Any,
                    },
                    Some(Control::Note { channel, note }) => ManualMidi {
                        kind: MidiKind::Note,
                        channel: Some(channel),
                        number: note,
                        by_value: existing_mode == Some(Mode::Momentary),
                        press: Press::Any,
                    },
                    Some(Control::Program { channel, program }) => ManualMidi {
                        kind: MidiKind::Program,
                        channel: Some(channel),
                        number: program,
                        by_value: false,
                        press: Press::Any,
                    },
                    _ => ManualMidi {
                        kind: target
                            .manual_midi_kinds()
                            .first()
                            .copied()
                            .unwrap_or(MidiKind::Cc),
                        channel: Some(0),
                        number: 20,
                        by_value: false,
                        press: Press::Any,
                    },
                };
                let dialog = ManualMidiDialog {
                    function: label,
                    role: target.midi_role(),
                    kinds: target.manual_midi_kinds(),
                    value,
                    preset_label: None,
                    for_preset: false,
                };
                self.manual_dialog = Some((target, dialog));
            }
        }
    }

    /// Poll keyboard shortcuts and incoming MIDI controller messages, emitting [`DeviceCommand`]s.
    pub fn poll_and_dispatch(
        &mut self,
        ctx: &egui::Context,
        state: Option<&RigState>,
        cmds: &mut Vec<DeviceCommand>,
    ) -> ControlUiActions {
        let mut ui_out = ControlUiActions::default();

        // Publish keymap snapshot for any view helpers.
        self.keys.publish(ctx);

        // Allow Esc to cancel active MIDI learn cleanly.
        if self.midi_maps.learning().is_some() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.midi_maps.cancel_learn();
            self.midi_learn_label = None;
            ui_out.notice = Some("MIDI learn cancelled".into());
        }

        // 1. Poll keyboard bindings (skip shortcuts while user is typing in a text box).
        let typing = ctx.wants_keyboard_input();
        let key_outcome = self.keys.poll(ctx, typing, |t| t.label(state));
        if let Some(msg) = key_outcome.notice {
            self.key_learn_label = None;
            ui_out.notice = Some(msg);
        }
        for t in key_outcome.triggered {
            dispatch_target(Action::Toggle(t), state, cmds, &mut ui_out);
        }

        // 2. Poll MIDI controller events (USB + Bluetooth).
        let mut events = Vec::new();
        if let Some(svc) = &mut self.midi {
            while let Some(ev) = svc.poll() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                MidiEvent::Connected { device, .. } => {
                    let profile = device.profile().to_string();
                    self.open_errors.remove(device.name());
                    if !self.midi_maps.contains(&profile) {
                        let map = load_midi_map(&self.midi_dir, &profile).unwrap_or_default();
                        self.midi_maps.insert(profile.clone(), map);
                    }
                    if !self.connected_controllers.iter().any(|p| p == &profile) {
                        self.connected_controllers.push(profile.clone());
                    }
                    ui_out.notice = Some(format!("MIDI controller connected: {}", device.name()));
                }
                MidiEvent::Disconnected { device } => {
                    let profile = device.profile();
                    self.connected_controllers.retain(|p| p != profile);
                }
                MidiEvent::Ports(ports) => {
                    let base = self.base_filter();
                    self.available_ports = ports
                        .into_iter()
                        .filter(|p| !p.name().starts_with("openrig-ctrl") && base.allows(p.name()))
                        .collect();
                }
                MidiEvent::OpenFailed { device, error } => {
                    self.open_errors.insert(device.name().to_string(), error);
                }
                MidiEvent::Message { device, message } => {
                    let profile = device.profile().to_string();
                    let outcome = self.midi_maps.handle(&profile, message).or_else(|| {
                        // Fall back to manual assignments when the controller has no specific binding.
                        self.midi_maps
                            .get(MANUAL_PROFILE)
                            .and_then(|m| m.action_for(message))
                            .map(MapOutcome::Action)
                    });
                    match outcome {
                        Some(MapOutcome::Learned { control, target }) => {
                            self.midi_learn_label = None;
                            ui_out.notice = Some(format!(
                                "Mapped MIDI [{}] -> {}",
                                control.short_label(),
                                target.label(state)
                            ));
                        }
                        Some(MapOutcome::Action(act)) => {
                            dispatch_target(act, state, cmds, &mut ui_out);
                        }
                        None => {}
                    }
                }
                MidiEvent::SysEx { .. } => {}
            }
        }

        self.save_changed_midi();
        ui_out
    }

    /// Draw the active Key / MIDI learn banner (inside the bottom status bar) with a Cancel button.
    /// Returns `true` if a learn banner was shown.
    pub fn show_learn_banner(&mut self, ui: &mut egui::Ui) -> bool {
        let touch = crate::layout::get(ui.ctx()).touch;
        let cancel_label = if touch { "Cancel" } else { "Cancel (Esc)" };

        if self.keys.learning().is_some() {
            let what = self.key_learn_label.as_deref().unwrap_or("control");
            let hold = if self.keys.learning_press() == Some(Press::Hold) {
                " (Hold 0.6 s)"
            } else {
                ""
            };
            ui.label(
                RichText::new(format!("Press a keyboard key for {what}{hold}..."))
                    .color(theme::WARN)
                    .strong(),
            );
            if ui.button(cancel_label).clicked() {
                self.keys.cancel_learn();
                self.key_learn_label = None;
            }
            return true;
        }
        if self.midi_maps.learning().is_some() {
            let what = self.midi_learn_label.as_deref().unwrap_or("control");
            let hold = if self.midi_learn_hold {
                " (Hold 0.6 s)"
            } else {
                ""
            };
            ui.label(
                RichText::new(format!(
                    "Touch a pad, footswitch, knob or fader for {what}{hold}..."
                ))
                .color(theme::CYAN)
                .strong(),
            );
            if ui.button(cancel_label).clicked() {
                self.midi_maps.cancel_learn();
                self.midi_learn_label = None;
                self.midi_learn_hold = false;
            }
            return true;
        }
        false
    }

    /// Draw the "Assign MIDI manually" modal if open.
    pub fn show_manual_dialog(
        &mut self,
        ctx: &egui::Context,
        state: Option<&RigState>,
    ) -> Option<String> {
        let (target, mut dialog) = self.manual_dialog.take()?;
        let ctrl = manual_to_control(dialog.value);
        let notes = ManualMidiNotes {
            also_runs: ctrl
                .map(|c| {
                    self.midi_maps
                        .iter()
                        .filter_map(|(_, m)| m.target_of(c))
                        .filter(|t| *t != &target)
                        .map(|t| t.label(state))
                        .collect()
                })
                .unwrap_or_default(),
            warning: None,
        };

        match manual_midi_dialog(ctx, &mut dialog, &notes) {
            None => {
                self.manual_dialog = Some((target, dialog));
                None
            }
            Some(ManualMidiOutcome::Cancel) => None,
            Some(ManualMidiOutcome::Assign(v)) | Some(ManualMidiOutcome::Replace(v)) => {
                let Some(control) = manual_to_control(v) else {
                    return None;
                };
                let profile = self
                    .connected_controllers
                    .first()
                    .cloned()
                    .unwrap_or_else(|| MANUAL_PROFILE.to_string());
                self.midi_maps.forget(&target);
                let map = self.midi_maps.get_or_default(&profile);
                map.assign(control, target.clone());
                if target.kind() == TargetKind::OnOff {
                    let mode = if v.by_value {
                        Mode::Momentary
                    } else {
                        Mode::Latching
                    };
                    map.set_mode(&target, Some(mode));
                }
                self.save_changed_midi();
                Some(format!(
                    "Mapped MIDI [{}] -> {}",
                    control.short_label(),
                    target.label(state)
                ))
            }
        }
    }

    /// Top-bar MIDI & Keyboard controller menu: lets the user manually choose which MIDI
    /// controller(s) to open (leaving other ports free for DAWs / other apps), open Controller
    /// Displays, and view/clear active keyboard and MIDI mappings.
    ///
    /// Returns `true` if the user clicked "Controller Displays...".
    pub fn show_mappings_menu(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&RigState>,
        show_displays_item: bool,
        cmds: &mut Vec<DeviceCommand>,
    ) -> bool {
        let mut open_displays = false;
        let key_count = self.keys.data().mappings.len();
        let midi_count: usize = self.midi_maps.iter().map(|(_, m)| m.mappings.len()).sum();
        let total = key_count + midi_count;
        let n_conn = self.connected_controllers.len();
        let n_ignored = self.ignored_ports.len();

        let text = match (n_conn, total) {
            (0, 0) => "MIDI".into(),
            (0, m) => format!("MIDI · {m}"),
            (c, 0) => format!("MIDI ({c})"),
            (c, m) => format!("MIDI ({c}) · {m}"),
        };
        let col = if n_conn > 0 {
            theme::OK
        } else if !self.open_errors.is_empty() {
            theme::WARN
        } else if total > 0 {
            theme::CYAN
        } else {
            theme::TEXT
        };

        let mut tip = if n_conn > 0 {
            format!(
                "MIDI controllers: {}",
                self.connected_controllers.join(", ")
            )
        } else {
            "MIDI devices & keyboard mappings".into()
        };
        if n_ignored > 0 {
            tip.push_str(&format!("\n{n_ignored} MIDI device(s) ignored"));
        }
        if total > 0 {
            tip.push_str(&format!(
                "\n{key_count} keyboard, {midi_count} MIDI mapping(s)"
            ));
        }

        let mut set_ignored: Option<(String, bool)> = None;
        let mut clear_ignored = false;
        let mut do_rescan = false;

        let resp = ui.menu_button(RichText::new(text).color(col), |ui| {
            ui.set_min_width(310.0);

            // --- MIDI Devices (Ignore List) ---
            ui.horizontal(|ui| {
                ui.label(RichText::new("MIDI DEVICES").strong().size(11.0).color(theme::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Rescan").clicked() {
                        do_rescan = true;
                    }
                    if n_ignored > 0
                        && ui
                            .small_button("Allow all")
                            .on_hover_text("Stop ignoring all remembered MIDI devices")
                            .clicked()
                    {
                        clear_ignored = true;
                    }
                });
            });

            ui.add_space(2.0);
            if self.available_ports.is_empty() && self.ignored_ports.is_empty() {
                ui.label(
                    RichText::new("No MIDI devices detected on this computer/device.")
                        .size(11.5)
                        .color(theme::MUTED),
                );
            } else {
                // Present ports reported by OS / Bluetooth.
                let ports = self.available_ports.clone();
                for port in &ports {
                    let name = port.name();
                    let open = self.is_port_open(name);
                    let err = self.open_errors.get(name);
                    let ignored = self.is_midi_port_ignored(name);
                    let mut enabled = !ignored;

                    ui.horizontal(|ui| {
                        let (status_txt, status_col) = if ignored {
                            ("Ignored", theme::MUTED)
                        } else if open {
                            ("Active", theme::OK)
                        } else if err.is_some() {
                            ("Busy", theme::WARN)
                        } else {
                            ("", theme::MUTED)
                        };
                        let name_text = if ignored {
                            RichText::new(name).color(theme::MUTED)
                        } else {
                            RichText::new(name)
                        };
                        let row_tip = if let Some(e) = err {
                            format!("Could not open {name}: {e}")
                        } else if ignored {
                            format!("Ignored: OpenRig leaves {name} closed. Check to enable it.")
                        } else {
                            format!("Uncheck to ignore {name} (remembered across restarts and frees the port for DAWs/other apps)")
                        };
                        if ui
                            .checkbox(&mut enabled, name_text)
                            .on_hover_text(row_tip)
                            .changed()
                        {
                            set_ignored = Some((name.to_string(), !enabled));
                        }
                        if !status_txt.is_empty() {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(status_txt).size(10.5).color(status_col));
                            });
                        }
                    });
                }

                // Remembered ignored ports that are currently unplugged.
                for name in &self.ignored_ports {
                    if !ports.iter().any(|p| p.name() == name) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{name} (unplugged · ignored)"))
                                    .size(11.5)
                                    .color(theme::MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("x")
                                        .on_hover_text("Remove from ignored MIDI devices")
                                        .clicked()
                                    {
                                        set_ignored = Some((name.clone(), false));
                                    }
                                },
                            );
                        });
                    }
                }
            }

            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Uncheck a device to ignore it (remembered across restarts; frees the port for DAWs). Applies to controllers connected to this computer/device only - controllers plugged directly into the pedal's USB port are handled by the pedal on its configured MIDI channels.",
                )
                .size(10.5)
                .color(theme::MUTED),
            );

            ui.separator();

            if key_count > 0 {
                ui.label(RichText::new("Keyboard shortcuts").strong().size(12.0));
                let mut forget_key = None;
                for m in &self.keys.data().mappings {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "[{}{}]",
                                m.binding.label(),
                                m.press.suffix()
                            ))
                            .monospace()
                            .color(theme::OK),
                        );
                        ui.label(m.target.label(state));
                        if ui.small_button("x").clicked() {
                            forget_key = Some(m.target.clone());
                        }
                    });
                }
                if let Some(t) = forget_key {
                    self.keys.forget_target(&t);
                }
                if ui.small_button("Clear all keys").clicked() {
                    self.keys.clear();
                }
                ui.separator();
            }
            if midi_count > 0 {
                ui.label(RichText::new("MIDI mappings & pad lights").strong().size(12.0));
                let primary_ctrl_name = self
                    .connected_controllers
                    .first()
                    .map(String::as_str)
                    .unwrap_or("");
                let default_lit = known_lit_value(primary_ctrl_name);
                let light_hint = known_light_hint(primary_ctrl_name);

                // Default light editor (applies to every mapping without its own on/off values).
                let mut cur_default = self
                    .midi_maps
                    .iter()
                    .find_map(|(_, m)| m.default_light)
                    .unwrap_or(Light {
                        on: default_lit,
                        off: 0,
                    });
                let orig_default = cur_default;
                let mut apply_default_all = false;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Default light").size(11.5)).on_hover_text(
                        format!(
                            "Sent back to controller pad/button LEDs when on or off (0..127).\n{light_hint}"
                        ),
                    );
                    ui.label(RichText::new("on").size(10.5).color(theme::MUTED));
                    ui.add(
                        egui::DragValue::new(&mut cur_default.on)
                            .range(0..=127)
                            .speed(0.2),
                    )
                    .on_hover_text(light_hint);
                    ui.label(RichText::new("off").size(10.5).color(theme::MUTED));
                    ui.add(
                        egui::DragValue::new(&mut cur_default.off)
                            .range(0..=127)
                            .speed(0.2),
                    )
                    .on_hover_text(light_hint);
                    if ui
                        .small_button("Apply to all")
                        .on_hover_text("Reset every mapping's custom light back to Default light")
                        .clicked()
                    {
                        apply_default_all = true;
                    }
                });
                if cur_default != orig_default {
                    let profiles: Vec<String> = self
                        .midi_maps
                        .iter()
                        .map(|(p, _)| p.to_string())
                        .collect();
                    for prof in profiles {
                        self.midi_maps
                            .get_or_default(&prof)
                            .set_default_light(Some(cur_default));
                    }
                    self.save_changed_midi();
                }
                if apply_default_all {
                    let profiles: Vec<String> = self
                        .midi_maps
                        .iter()
                        .map(|(p, _)| p.to_string())
                        .collect();
                    for prof in profiles {
                        let m = self.midi_maps.get_or_default(&prof);
                        m.set_default_light(Some(cur_default));
                        m.reset_lights();
                    }
                    self.save_changed_midi();
                }

                let mut forget_midi = None;
                let mut light_edit: Option<(String, Control, Light)> = None;
                for (profile, m) in self.midi_maps.iter() {
                    let prof_lit = known_lit_value(profile);
                    for e in &m.mappings {
                        let supports_light = e.control.light_message(0).is_some()
                            && target_has_light(&e.target);
                        let mut lv = m.light_for(e, prof_lit);
                        let orig_lv = lv;
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("[{}]", e.control.short_label()))
                                    .monospace()
                                    .color(theme::CYAN),
                            );
                            ui.label(e.target.label(state));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("x").clicked() {
                                    forget_midi = Some(e.target.clone());
                                }
                                if supports_light {
                                    ui.add(
                                        egui::DragValue::new(&mut lv.off)
                                            .range(0..=127)
                                            .speed(0.2),
                                    )
                                    .on_hover_text(format!("LED value when OFF\n{light_hint}"));
                                    ui.label(RichText::new("off").size(10.0).color(theme::MUTED));
                                    ui.add(
                                        egui::DragValue::new(&mut lv.on)
                                            .range(0..=127)
                                            .speed(0.2),
                                    )
                                    .on_hover_text(format!("LED value when ON\n{light_hint}"));
                                    ui.label(RichText::new("on").size(10.0).color(theme::MUTED));
                                }
                            });
                        });
                        if supports_light && lv != orig_lv {
                            light_edit = Some((profile.to_string(), e.control, lv));
                        }
                    }
                }
                if let Some((profile, ctrl, lv)) = light_edit {
                    self.midi_maps
                        .get_or_default(&profile)
                        .set_light(ctrl, Some(lv));
                    self.save_changed_midi();
                }
                if let Some(t) = forget_midi {
                    self.midi_maps.forget(&t);
                    self.save_changed_midi();
                }
                if ui.small_button("Clear all MIDI").clicked() {
                    let targets: Vec<UnifiedTarget> = self
                        .midi_maps
                        .iter()
                        .flat_map(|(_, m)| m.mappings.iter().map(|e| e.target.clone()))
                        .collect();
                    for t in targets {
                        self.midi_maps.forget(&t);
                    }
                    self.save_changed_midi();
                }
            }
            if total == 0 {
                let hint = crate::layout::get(ui.ctx()).hint(
                    "Right-click any preset, block, button or slider to map it.",
                    "Tap and hold any preset, block, button or slider to map it.",
                );
                ui.label(RichText::new(hint).size(11.5).color(theme::MUTED));
            }

            // --- On-Device Hardware MIDI Map + Quick Setup (when supported by connected pedal) ---
            if let Some(dev_midi) = state.and_then(|s| s.on_device_midi.as_ref()) {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "ON-DEVICE MIDI MAP ({}/{})",
                            dev_midi.used, dev_midi.max
                        ))
                        .strong()
                        .size(11.0)
                        .color(theme::CYAN),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if dev_midi.used > 0
                            && ui
                                .small_button(RichText::new("Clear").color(theme::ERR))
                                .on_hover_text("Clear all mappings stored in the pedal's flash")
                                .clicked()
                        {
                            cmds.push(DeviceCommand::OnDeviceMidiClearAll);
                        }
                        if ui
                            .small_button("Sync")
                            .on_hover_text("Read current on-device MIDI map from the pedal")
                            .clicked()
                        {
                            cmds.push(DeviceCommand::OnDeviceMidiSync);
                        }
                    });
                });
                if dev_midi.rows.is_empty() {
                    ui.label(
                        RichText::new("No mappings saved in pedal flash (use Quick Setup below).")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                } else {
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for row in &dev_midi.rows {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("[{}]", row.trigger_label))
                                        .monospace()
                                        .size(11.0)
                                        .color(theme::CYAN),
                                );
                                ui.label(RichText::new(&row.action_label).size(11.5));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("x").clicked() {
                                            cmds.push(DeviceCommand::OnDeviceMidiDelete(row.index));
                                        }
                                    },
                                );
                            });
                        }
                    });
                }
                if !dev_midi.quick_setups.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("QUICK SETUP").strong().size(10.5).color(theme::MUTED),
                        );
                        let ch_txt = if self.quick_setup_channel == 0 {
                            "Any Ch".to_string()
                        } else {
                            format!("Ch {}", self.quick_setup_channel)
                        };
                        egui::ComboBox::from_id_salt("u_midi_qs_ch")
                            .selected_text(ch_txt)
                            .width(72.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.quick_setup_channel, 0, "Any Ch");
                                for c in 1..=16u8 {
                                    ui.selectable_value(
                                        &mut self.quick_setup_channel,
                                        c,
                                        format!("Ch {c}"),
                                    );
                                }
                            });
                    });
                    for qs in &dev_midi.quick_setups {
                        if ui
                            .button(&qs.label)
                            .on_hover_text(&qs.detail)
                            .clicked()
                        {
                            cmds.push(DeviceCommand::OnDeviceMidiQuickSetup {
                                id: qs.id.clone(),
                                channel: self.quick_setup_channel,
                            });
                            ui.close_menu();
                        }
                    }
                }
            }

            if show_displays_item {
                ui.separator();
                if ui
                    .button("Controller Displays...")
                    .on_hover_text("Send active preset name, setlist, and block lights to MIDI controller displays")
                    .clicked()
                {
                    open_displays = true;
                    ui.close_menu();
                }
            }
        });
        resp.response.on_hover_text(tip);

        if clear_ignored {
            self.clear_ignored_midi_ports();
        } else if let Some((port, ignored)) = set_ignored {
            self.set_midi_port_ignored(&port, ignored);
        }
        if do_rescan {
            self.open_errors.clear();
            self.rescan_midi();
        }
        open_displays
    }

    fn save_changed_midi(&mut self) {
        if self.demo_mode {
            let _ = self.midi_maps.take_changed();
            return;
        }
        let changed = self.midi_maps.take_changed();
        if changed.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.midi_dir);
        for profile in changed {
            if let Some(map) = self.midi_maps.get(&profile) {
                if let Ok(json) = serde_json::to_string_pretty(map) {
                    let path = self
                        .midi_dir
                        .join(format!("{}.json", store::safe_file_name(&profile)));
                    let _ = store::write_atomic(&path, json.as_bytes());
                }
            }
        }
    }
}

fn build_port_filter(exclude_ports: &[String], ignored_ports: &[String]) -> PortFilter {
    let mut filter = PortFilter::default();
    for name in exclude_ports {
        if !name.trim().is_empty() {
            filter = filter.exclude_containing(name);
        }
    }
    if !ignored_ports.is_empty() {
        filter = filter.exclude_all(ignored_ports.iter().cloned());
    }
    filter
}

fn load_ignored_controllers(dir: &Path) -> Vec<String> {
    crate::midi_ports::load_ignored_ports(dir)
}

fn save_ignored_controllers(dir: &Path, ignored_ports: &[String]) {
    crate::midi_ports::save_ignored_ports(dir, ignored_ports);
}

fn load_midi_map(dir: &Path, profile: &str) -> Option<MidiMap<UnifiedTarget>> {
    let path = dir.join(format!("{}.json", store::safe_file_name(profile)));
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn manual_to_control(v: ManualMidi) -> Option<Control> {
    let channel = v.channel.unwrap_or(0) & 0x0F;
    let num = v.number & 0x7F;
    match v.kind {
        MidiKind::Cc => Some(Control::Cc { channel, cc: num }),
        MidiKind::Note => Some(Control::Note { channel, note: num }),
        MidiKind::Program => Some(Control::Program {
            channel,
            program: num,
        }),
        MidiKind::Mmc => None,
    }
}

fn target_has_light(target: &UnifiedTarget) -> bool {
    !matches!(
        target,
        UnifiedTarget::Param { .. } | UnifiedTarget::Global(_) | UnifiedTarget::TapTempo
    )
}

fn target_is_on(target: &UnifiedTarget, state: &RigState) -> Option<bool> {
    match target {
        UnifiedTarget::Preset(idx) => Some(state.presets.active_index == *idx),
        UnifiedTarget::ToggleBlock(id) => Some(
            state
                .chain
                .blocks
                .iter()
                .find(|b| b.id == *id)
                .is_some_and(|b| b.on),
        ),
        UnifiedTarget::Bypass => Some(state.bypass),
        UnifiedTarget::Tuner => Some(state.tuner_on),
        UnifiedTarget::AbToggle => Some(state.ab_slot == AbSlot::B),
        UnifiedTarget::SplitToggle => Some(state.chain.split.as_ref().is_some_and(|s| s.enabled)),
        UnifiedTarget::LooperToggle => Some(
            state
                .looper
                .as_ref()
                .is_some_and(|l| l.tracks.iter().any(|t| t.state == 1 || t.state == 2)),
        ),
        UnifiedTarget::Param { .. } | UnifiedTarget::Global(_) | UnifiedTarget::TapTempo => None,
    }
}

fn dispatch_target(
    action: Action<UnifiedTarget>,
    state: Option<&RigState>,
    cmds: &mut Vec<DeviceCommand>,
    ui_out: &mut ControlUiActions,
) {
    match action {
        Action::Trigger(t) | Action::Toggle(t) => match t {
            UnifiedTarget::Preset(idx) => cmds.push(DeviceCommand::SelectPreset(idx)),
            UnifiedTarget::ToggleBlock(id) => {
                let cur = state
                    .and_then(|s| s.chain.blocks.iter().find(|b| b.id == id))
                    .map(|b| b.on)
                    .unwrap_or(false);
                cmds.push(DeviceCommand::SetBlockOn {
                    block: id,
                    on: !cur,
                });
            }
            UnifiedTarget::Bypass => {
                let cur = state.map(|s| s.bypass).unwrap_or(false);
                cmds.push(DeviceCommand::SetBypass(!cur));
            }
            UnifiedTarget::Tuner => {
                let cur = state.map(|s| s.tuner_on).unwrap_or(false);
                cmds.push(DeviceCommand::SetTuner(!cur));
            }
            UnifiedTarget::LooperToggle => {
                ui_out.toggle_looper = true;
            }
            UnifiedTarget::AbToggle => {
                let cur = state.map(|s| s.ab_slot).unwrap_or(AbSlot::A);
                cmds.push(DeviceCommand::SetAb(match cur {
                    AbSlot::A => AbSlot::B,
                    AbSlot::B => AbSlot::A,
                }));
            }
            UnifiedTarget::TapTempo => cmds.push(DeviceCommand::TapTempo),
            UnifiedTarget::SplitToggle => {
                if let Some(mut sp) = state.and_then(|s| s.chain.split.clone()) {
                    sp.enabled = !sp.enabled;
                    cmds.push(DeviceCommand::SetSplit(sp));
                }
            }
            UnifiedTarget::Param { .. } | UnifiedTarget::Global(_) => {}
        },
        Action::Set(t, on) => match t {
            UnifiedTarget::ToggleBlock(id) => {
                cmds.push(DeviceCommand::SetBlockOn { block: id, on });
            }
            UnifiedTarget::Bypass => cmds.push(DeviceCommand::SetBypass(on)),
            UnifiedTarget::Tuner => cmds.push(DeviceCommand::SetTuner(on)),
            UnifiedTarget::AbToggle => {
                cmds.push(DeviceCommand::SetAb(if on { AbSlot::B } else { AbSlot::A }));
            }
            UnifiedTarget::SplitToggle => {
                if let Some(mut sp) = state.and_then(|s| s.chain.split.clone()) {
                    sp.enabled = on;
                    cmds.push(DeviceCommand::SetSplit(sp));
                }
            }
            UnifiedTarget::Preset(idx) if on => cmds.push(DeviceCommand::SelectPreset(idx)),
            UnifiedTarget::LooperToggle if on => ui_out.toggle_looper = true,
            UnifiedTarget::TapTempo if on => cmds.push(DeviceCommand::TapTempo),
            _ => {}
        },
        Action::Value(UnifiedTarget::Param { block, param }, raw) => {
            if let Some(p) = state
                .and_then(|s| s.chain.blocks.iter().find(|b| b.id == block))
                .and_then(|b| b.params.iter().find(|p| p.id == param))
            {
                let frac = (raw as f32 / 127.0).clamp(0.0, 1.0);
                let value = p.spec.min + (p.spec.max - p.spec.min) * frac;
                cmds.push(DeviceCommand::SetParam {
                    block,
                    param,
                    value,
                });
            }
        }
        Action::Value(UnifiedTarget::Global(param), raw) => {
            if let Some(g) = state.and_then(|s| s.globals.iter().find(|g| g.id == param)) {
                let frac = (raw as f32 / 127.0).clamp(0.0, 1.0);
                let value = g.spec.min + (g.spec.max - g.spec.min) * frac;
                cmds.push(DeviceCommand::SetGlobal { param, value });
            }
        }
        Action::Value(_, _) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::driver::noop_wake;

    #[test]
    fn mapping_info_and_manual_assignment_roundtrip() {
        let dir = std::env::temp_dir().join("openrig_controls_test_1");
        let _ = std::fs::remove_dir_all(&dir);
        let mut ctrl = UnifiedControls::start(&dir, true, &[], noop_wake());

        let info = ctrl.mapping_info(&UnifiedTarget::Bypass);
        assert!(info.key_mappable);
        assert!(info.press_modes);
        assert!(!info.midi_manual.is_empty());
        assert_eq!(info.key, None);
        assert_eq!(info.midi, None);

        let p_info = ctrl.mapping_info(&UnifiedTarget::Param { block: 1, param: 0 });
        assert!(!p_info.key_mappable);
        assert_eq!(p_info.midi_manual, vec![MidiKind::Cc]);

        ctrl.handle_action(
            UnifiedTarget::Bypass,
            "Bypass".into(),
            MappingAction::LearnKey,
        );
        assert!(ctrl.is_learning());

        let mut cmds = Vec::new();
        let mut ui = ControlUiActions::default();
        dispatch_target(
            Action::Toggle(UnifiedTarget::Bypass),
            None,
            &mut cmds,
            &mut ui,
        );
        assert!(matches!(cmds.as_slice(), [DeviceCommand::SetBypass(true)]));
    }

    #[test]
    fn ignored_midi_controllers_filter_and_persist() {
        let dir = std::env::temp_dir().join("openrig_controls_test_ignore");
        let _ = std::fs::remove_dir_all(&dir);
        let midi_dir = dir.join("midi");

        // By default, all non-pedal controllers are allowed.
        let excludes = vec!["ToneX One".to_string()];
        let default_filter = build_port_filter(&excludes, &[]);
        assert!(default_filter.allows("M-VAVE Chocolate"));
        assert!(default_filter.allows("Arturia KeyStep"));
        assert!(!default_filter.allows("ToneX One NAM A2-Lite"));

        // Ignoring one device blocks only that exact name while allowing existing and new devices.
        let mut ctrl = UnifiedControls::start(&dir, true, &excludes, noop_wake());
        assert!(ctrl.ignored_midi_ports().is_empty());
        ctrl.set_midi_port_ignored("Arturia KeyStep", true);
        ctrl.set_midi_port_ignored("MIDI 1", true);
        assert!(ctrl.is_midi_port_ignored("Arturia KeyStep"));
        assert!(!ctrl.is_midi_port_ignored("M-VAVE Chocolate"));

        let filtered = build_port_filter(&excludes, ctrl.ignored_midi_ports());
        assert!(filtered.allows("M-VAVE Chocolate"));
        assert!(filtered.allows("Brand New Foot Controller"));
        assert!(
            filtered.allows("MIDI 10"),
            "exact ignore must not block MIDI 10"
        );
        assert!(!filtered.allows("MIDI 1"));
        assert!(!filtered.allows("Arturia KeyStep"));
        assert!(!filtered.allows("ToneX One NAM A2-Lite"));

        // Un-ignoring one keeps the other ignored; clear_ignored removes all.
        ctrl.set_midi_port_ignored("MIDI 1", false);
        assert_eq!(ctrl.ignored_midi_ports(), &["Arturia KeyStep".to_string()]);
        ctrl.clear_ignored_midi_ports();
        assert!(ctrl.ignored_midi_ports().is_empty());

        // Disk persistence roundtrip.
        save_ignored_controllers(&midi_dir, &["Arturia KeyStep".to_string()]);
        assert_eq!(
            load_ignored_controllers(&midi_dir),
            vec!["Arturia KeyStep".to_string()]
        );
        save_ignored_controllers(&midi_dir, &[]);
        assert!(load_ignored_controllers(&midi_dir).is_empty());
    }
}
