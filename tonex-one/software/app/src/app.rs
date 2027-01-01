//! ToneX One hardware module (`TonexOneRig`) hosted inside `openrig_core::CoreShell`.
//!
//! All core application infrastructure (single-instance lock, window geometry, dark theme,
//! GitHub auto-updater, askit.fun Support & About modal, low-latency audio engine & UI) lives
//! in `openrig-core` + `openrig-audio`. This file wires only ToneX One-specific hardware,
//! MIDI surface, TONE3000 browser, and firmware flashing.

use crate::intent::{Intent, PickedFile, UiState};
use crate::midi_surface::MidiSurface;
use crate::views;
use eframe::egui;
use openrig_core::{AppMeta, CoreShell, CreditEntry, LicenseNotice, RigModule, WelcomeCreditLink};
use std::sync::Arc;
use std::time::Duration;

const NAM_URL: &str = "https://github.com/sdatkinson/neural-amp-modeler";
const TONE3000_EMBEDDED_URL: &str = "https://github.com/tone-3000/embedded";

pub struct TonexOneRig {
    ctx: egui::Context,
    midi: Option<MidiSurface>,
    last_synced_midi_map: Option<pod_midi::map::MidiMap>,
    /// The OS window title last sent (`window_pedal::title_doc` · the app's own title).
    window_title: String,
    key_map: crate::key_map::KeyMap,
    /// "Send to controller displays": preset names, numbers and lights to MIDI outputs.
    displays: crate::controller_displays::Displays,
    tone3000: openrig_tone3000::Browser,
    /// TONE3000 downloads waiting to load into the pedal (they wait while a cab-IR question is open).
    tone3000_loads: crate::tone3000::PendingLoads,
    /// The starter pack being downloaded (or the last one, for its results).
    starter_pack: Option<crate::starter_pack::Install>,
    tonex: crate::tonex::TonexManager,
    /// Bluetooth pedal `Link::id`s the user manually switched away from (back to USB-C) so a later
    /// radio reconnect does not hijack the pedal transport back to Bluetooth. Cleared when the user
    /// selects the BLE pedal again or disconnects/forgets it in the Bluetooth panel.
    ble_auto_attach_suppressed: std::collections::HashSet<String>,
    /// Remembered BLE pedal waiting for an in-progress USB-C launch probe to finish before attaching.
    pending_ble_auto_attach: Option<(String, String)>,
    fw_boot: crate::sdp::FirmwareBootState,
    ui: UiState,
}

/// The app's name as users see it (window title, About, the TONE3000 sign-in page).
pub const PRODUCT_NAME: &str = "OpenRig for ToneX One";

impl RigModule for TonexOneRig {
    fn meta() -> AppMeta {
        let ver = env!("CARGO_PKG_VERSION");
        AppMeta {
            product_name: PRODUCT_NAME.into(),
            target_subtitle: "for ToneX One".into(),
            version: ver.into(),
            github_repo: "askitcommv-bit/openrig-tonex-one".into(),
            exe_prefix: "OpenRig-for-ToneX-One-v".into(),
            user_agent: format!("OpenRig-for-ToneX-One/{ver}"),
            // One window per pedal: `window_pedal::claim_window` locked this window's pedal at
            // start-up, so there is no app-wide lock any more.
            single_instance_mutex: if crate::demo_scenes::active_scene().is_some() {
                format!("Local\\ToneXOneShot_{}", std::process::id())
            } else {
                String::new()
            },
            window_title_match: PRODUCT_NAME.into(),
            data_dir_name: pod_store::data_dir_name(),
            window_state_file: "tonex_window_state.json".into(),
            min_window_size: [900.0, 560.0],
            default_window_size: [1280.0, 800.0],
            credits: vec![
                CreditEntry::new(
                    "Neural Amp Modeler (NAM)",
                    NAM_URL,
                    "A2 model architecture by Steven Atkinson (MIT)",
                ),
                CreditEntry::new(
                    "TONE3000 Embedded",
                    TONE3000_EMBEDDED_URL,
                    "embedded A2 neural amp engines & community tone library (MIT)",
                ),
            ],
            welcome_credits: vec![
                WelcomeCreditLink::new(
                    "Neural Amp Modeler (NAM) A2 by Steven Atkinson",
                    NAM_URL,
                    "Neural Amp Modeler (NAM) A2 architecture by Steven Atkinson (MIT)",
                ),
                WelcomeCreditLink::new(
                    "TONE3000 engines",
                    TONE3000_EMBEDDED_URL,
                    "TONE3000 embedded A2 engines (MIT)",
                ),
            ],
            credits_footer: "Also uses egui/eframe, midir, rfd, serde, windows-rs, and Teensyduino imxrt.h. Independent MIT open-source software by askit.fun — not affiliated with IK Multimedia.".into(),
        }
    }

    fn license_notices() -> Vec<LicenseNotice> {
        const MIT_BODY: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the \"Software\"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.";
        vec![
            LicenseNotice::new(
                "OpenRig for ToneX One — MIT License",
                format!("Copyright (c) 2026 askit.fun\n\n{MIT_BODY}"),
            ),
            LicenseNotice::new(
                "TONE3000 Embedded — MIT License",
                format!("Copyright (c) 2026 TONE3000\n\n{MIT_BODY}"),
            ),
            LicenseNotice::new(
                "Neural Amp Modeler (NAM) — MIT License",
                format!("Copyright (c) 2022 Steven Atkinson\n\n{MIT_BODY}"),
            ),
        ]
    }

    /// Linux source builds rebuild themselves in place on update (`None` on Windows / macOS).
    fn source_build() -> Option<openrig_core::updater::SourceBuild> {
        openrig_core::source_build!("tonex-one-software")
    }

    fn icon() -> Option<egui::IconData> {
        Some(egui::IconData {
            rgba: include_bytes!("../../assets/logo/icon-128.rgba").to_vec(),
            width: 128,
            height: 128,
        })
    }

    fn init(cc: &eframe::CreationContext<'_>, shell: &mut CoreShell) -> Self {
        pod_midi::init_os_midi();
        let mut rig = Self {
            ctx: cc.egui_ctx.clone(),
            midi: None,
            last_synced_midi_map: None,
            window_title: Self::meta().window_title(),
            key_map: crate::key_map::KeyMap::load(),
            displays: {
                let ctx = cc.egui_ctx.clone();
                crate::controller_displays::Displays::load(Arc::new(move || ctx.request_repaint()))
            },
            tone3000: openrig_tone3000::Browser::new(cc.egui_ctx.clone(), openrig_tone3000::app_info(&Self::meta()), crate::tone3000::dirs(), Some(crate::tone3000::playable)),
            tone3000_loads: Default::default(),
            starter_pack: None,
            tonex: crate::tonex::TonexManager::new(cc.egui_ctx.clone()),
            ble_auto_attach_suppressed: std::collections::HashSet::new(),
            pending_ble_auto_attach: None,
            fw_boot: crate::sdp::FirmwareBootState::new(),
            ui: UiState::default(),
        };
        if crate::demo_scenes::active_scene().as_deref() == Some("controller-displays") {
            rig.displays.show_demo();
        }
        if let Some(scene) = crate::demo_scenes::active_scene() {
            shell.demo_mode = true;
            crate::demo_scenes::apply(
                &scene,
                &cc.egui_ctx,
                &mut rig.tonex,
                &mut rig.fw_boot,
                &mut shell.updater,
                &mut shell.support,
                &mut rig.tone3000,
                &mut rig.key_map,
                &mut rig.ui,
            );
        } else {
            rig.connect_midi();
        }
        rig
    }

    fn update(&mut self, ctx: &egui::Context, shell: &mut CoreShell) {
        crate::window_pedal::start_watch(ctx);
        self.tonex.set_fw_boot_active(self.fw_boot.is_running());
        self.tonex.pump();
        if shell.demo_mode {
            crate::demo_scenes::maintain(&mut self.tonex);
        }
        // A new backup becomes Step 2's verified one for its pedal (its sidecar names it).
        if matches!(
            self.tonex.backup_status(),
            crate::flash_backup::BackupStatus::Verified { .. }
        ) && self.fw_boot.verified_backup(self.fw_board()).is_none()
        {
            self.fw_boot.refresh_backup_status();
        }
        // A screenshot scene pins the loader state it shows; polling the real USB would undo it.
        if !shell.demo_mode {
            self.fw_boot.poll_sdp(self.tonex.is_connected());
            let busy_op = self.tonex.backup_running()
                || self.tonex.flash_op_running()
                || self.tonex.pedal_pull_progress().is_some();
            let is_ble = self.tonex.is_ble_transport() || self.tonex.ble_pedal_port().is_some();
            let board = self.fw_board();
            let is_primary = crate::window_pedal::profile() == crate::window_pedal::Profile::Base;
            let active_sl = self.tonex.active_setlist;
            let active_sl_name = self
                .tonex
                .setlists
                .get(active_sl)
                .map(|s| s.name.as_str())
                .unwrap_or("");
            if self.fw_boot.update_auto_boot_state(
                std::time::Instant::now(),
                self.tonex.is_connected(),
                is_ble,
                busy_op,
                board,
                is_primary,
                active_sl,
                active_sl_name,
            ) {
                self.trigger_ram_boot();
            }
            if let Some(pending) = self.fw_boot.take_auto_push_target(
                self.tonex.is_connected(),
                self.tonex.fw_from_flash,
                self.tonex.board_confirmed,
                self.tonex.board,
                is_ble,
                self.tonex.is_auto_push_busy(),
            ) {
                let names: Vec<&str> = self.tonex.setlists.iter().map(|s| s.name.as_str()).collect();
                let resolved = match pending.target_name.as_deref() {
                    Some(name) => crate::sdp::resolve_auto_push_setlist(
                        &crate::sdp::AutoPushTarget::Named(name.to_string()),
                        pending.fallback_idx,
                        &names,
                    ),
                    None => crate::sdp::resolve_auto_push_setlist(
                        &crate::sdp::AutoPushTarget::Active,
                        pending.fallback_idx,
                        &names,
                    ),
                };
                match resolved {
                    Ok(idx) => {
                        if let Err(msg) = self.tonex.push_setlist_to_ram_direct(idx) {
                            self.fw_boot.backup_notice = Some(msg.to_string());
                            self.tonex.error = Some(msg.to_string());
                        }
                    }
                    Err(crate::sdp::AutoPushResolveError::NotFound(name)) => {
                        let msg = format!(
                            "Auto-push skipped: saved setlist \"{name}\" was not found."
                        );
                        self.fw_boot.backup_notice = Some(msg.clone());
                        self.tonex.error = Some(msg);
                    }
                    Err(crate::sdp::AutoPushResolveError::Ambiguous(name)) => {
                        let msg = format!(
                            "Auto-push skipped: multiple setlists are named \"{name}\"."
                        );
                        self.fw_boot.backup_notice = Some(msg.clone());
                        self.tonex.error = Some(msg);
                    }
                }
            }
        }
        self.fw_boot.note_board(self.tonex.board);
        ctx.request_repaint_after(Duration::from_millis(500));
        if !shell.demo_mode {
            self.update_window_title(ctx);
        }

        if let Some(m) = self.midi.as_mut() {
            m.set_active_slot(self.tonex.active_slot);
            let live_key = self
                .tonex
                .ble_pedal_port()
                .and_then(|(link_id, _)| m.resolve_bluetooth_port_key(link_id));
            m.set_claimed_pedal_port(live_key.clone());
            self.tonex.set_ble_pedal_resolved_key(live_key.clone());
            let led_state = self.tonex.is_connected().then(|| self.tonex.led_state());
            let (actions, hold_due) = m.pump(led_state.as_ref());
            self.ble_auto_attach_suppressed
                .retain(|id| !m.is_bluetooth_link_disabled_or_gone(id));
            if let Some((sel_id, _)) = self.tonex.ble_pedal_port().cloned() {
                if m.is_bluetooth_link_disabled_or_gone(&sel_id) && !self.tonex.ble_switch_blocked() {
                    m.set_claimed_pedal_port(None);
                    self.tonex.set_ble_pedal_port_with_key(None, None);
                }
            }
            if let Some((link_id, name)) = m.take_connected_ble_pedal() {
                if !self.ble_auto_attach_suppressed.contains(&link_id) {
                    self.pending_ble_auto_attach = Some((link_id, name));
                }
            }
            if self.tonex.is_connected() || self.tonex.ble_pedal_port().is_some() {
                self.pending_ble_auto_attach = None;
            } else if !self.tonex.ble_switch_blocked() && !self.tonex.usb_auto_connect_pending() {
                let candidate = self
                    .pending_ble_auto_attach
                    .take()
                    .or_else(|| m.connected_ble_pedal(&self.ble_auto_attach_suppressed));
                if let Some((link_id, name)) = candidate {
                    if !self.ble_auto_attach_suppressed.contains(&link_id)
                        && !m.is_bluetooth_link_disabled_or_gone(&link_id)
                    {
                        let key = m.resolve_bluetooth_port_key(&link_id);
                        m.set_claimed_pedal_port(key.clone());
                        self.tonex.set_ble_pedal_port_with_key(Some((link_id, name)), key);
                    }
                }
            }
            if self.tonex.ble_pedal_port().is_some() {
                let refreshed_key = self
                    .tonex
                    .ble_pedal_port()
                    .and_then(|(link_id, _)| m.resolve_bluetooth_port_key(link_id));
                let ready = refreshed_key
                    .as_deref()
                    .is_some_and(|k| m.is_bluetooth_port_connected(k));
                self.tonex.set_ble_pedal_resolved_key(refreshed_key);
                self.tonex.set_ble_pedal_link_ready(ready);
            }
            for act in actions {
                run_control_action(&mut self.tonex, act);
            }
            if let Some(due) = hold_due {
                ctx.request_repaint_after(due.saturating_duration_since(std::time::Instant::now()));
            }
            if let Some(note) = m.take_notice() {
                shell.notice = Some(note);
            }
            // The map goes to the pedal when a controller is on the computer, when it was edited
            // without one (also before a restart), or when the pedal's table is empty (a fresh
            // firmware install): only a table set up elsewhere is never replaced unasked.
            if self.tonex.is_connected() {
                let ready = if self.tonex.midi_map_synced {
                    true
                } else {
                    match self.tonex.check_pedal_map() {
                        crate::tonex::PedalMapCheck::Wait => false,
                        crate::tonex::PedalMapCheck::Ready(learned) => {
                            if !learned.is_empty() {
                                // 127 / 0 is the firmware's default for a button bound on the pedal (it can't
                                // tell which controller it is): use this controller's own "lit" value instead.
                                let learned: Vec<_> = learned
                                    .into_iter()
                                    .map(|mut mp| {
                                        if mp.light == Some(pod_midi::map::Light { on: 127, off: 0 }) {
                                            mp.light = None;
                                        }
                                        mp
                                    })
                                    .collect();
                                m.take_in_from_pedal(&learned);
                                shell.notice = Some(format!(
                                    "Took in {} MIDI mapping(s) made on the pedal (ALT + controller button).",
                                    learned.len()
                                ));
                            }
                            true
                        }
                    }
                };
                if ready {
                    if let Some(pulled_midi) = self.tonex.take_pulled_pedal_midi() {
                        let pulled_midi: Vec<_> = pulled_midi
                            .into_iter()
                            .map(|mut mp| {
                                if mp.light == Some(pod_midi::map::Light { on: 127, off: 0 }) {
                                    mp.light = None;
                                }
                                mp
                            })
                            .collect();
                        let n = pulled_midi.len();
                        m.take_in_from_pedal(&pulled_midi);
                        if let Some(ref mut s) = self.tonex.status {
                            s.push_str(&format!(" (+ {n} MIDI mapping(s))"));
                        } else {
                            shell.notice = Some(format!(
                                "Imported {n} MIDI mapping(s) from the pedal."
                            ));
                        }
                    }
                }
                let wanted = m.syncs_to_pedal()
                    || (self.tonex.pedal_map_empty() && m.has_pedal_mappings(self.tonex.pedal_fw()));
                // The wired controller's map: Bluetooth controllers' maps run in the app only.
                let cur_map = m.pedal_router().map();
                if ready
                    && wanted
                    && (!self.tonex.midi_map_synced || self.last_synced_midi_map.as_ref() != Some(cur_map))
                {
                    self.tonex.sync_midi_map_to_device(cur_map, m.pedal_lit_velocity());
                    self.last_synced_midi_map = Some(cur_map.clone());
                    if self.tonex.midi_map_synced {
                        m.synced_to_pedal();
                    }
                }
            }
        }

        if self.displays.has_enabled_outputs() {
            let vars = self.display_vars();
            let lights = match (self.displays.wants_lights(), self.midi.as_ref()) {
                (true, Some(m)) if self.tonex.is_connected() => m.light_messages(&self.tonex.led_state()),
                _ => Vec::new(),
            };
            let displays = &mut self.displays;
            crate::controller_displays::with_controller(&mut self.midi, |c| displays.update(&vars, &lights, c));
        }

        // Links into the app (Android): the TONE3000 page after signing in brings the app back;
        // show the window it was started from, in case it was closed meanwhile.
        for link in openrig_core::platform::take_links() {
            if openrig_tone3000::is_return_link(&link) {
                self.ui.tone3000.open = true;
            }
        }
        for l in self.tone3000.poll() {
            self.tone3000_loaded(l);
        }
        self.tone3000.publish(ctx);
        // The pack's list, read off the UI thread when the window opened.
        self.ui.starter_pack.poll_items();
        // "Sign in and download" is for this window only: closed, nothing is left armed (a sign-in
        // finished later must not start a download nobody sees).
        if !self.ui.starter_pack.open {
            self.ui.starter_pack.pending_sign_in = None;
        }
        // The download starts when the sign-in comes back; a sign-in that ended without it
        // (cancelled, failed, or a Starter pack setlist appeared meanwhile) leaves nothing waiting.
        if self.ui.starter_pack.pending_sign_in.is_some() && self.tone3000.busy.is_none() {
            let has_items = !self.ui.starter_pack.items.is_empty();
            let place = self.ui.starter_pack.place.unwrap_or(views::starter_pack::Place::NewSetlist);
            let n = self.ui.starter_pack.items.len();
            let now = (
                place,
                place.used(&self.tonex, n),
                place.setlist(&self.tonex),
                place.before_snapshot(&self.tonex, n),
            );
            if self.ui.starter_pack.take_ready_sign_in(true, self.tone3000.signed_in, now, has_items) {
                self.apply_starter_pack_install();
            }
        }
        // Starter pack: when the downloads run to the end, a worker reads the captures; a stopped
        // or broken-off download changes nothing.
        for ev in self.tone3000.take_pack() {
            if let Some(inst) = self.starter_pack.as_mut().filter(|i| matches!(i.phase, crate::starter_pack::Phase::Downloading)) {
                match ev {
                    openrig_tone3000::PackEvent::Item(i, r) => inst.downloaded(i, r),
                    openrig_tone3000::PackEvent::Over(openrig_tone3000::PackEnd::Complete) => {
                        inst.read_in_background(Some(ctx.clone()), self.tonex.nam_cal_supported(), self.tonex.level_ref());
                    }
                    openrig_tone3000::PackEvent::Over(openrig_tone3000::PackEnd::Stopped) => inst.stopped("Stopped"),
                    openrig_tone3000::PackEvent::Over(openrig_tone3000::PackEnd::Failed(e)) => inst.stopped(&format!("The download broke off ({e})")),
                }
            }
        }
        if let Some(inst) = self.starter_pack.as_mut() {
            match inst.poll() {
                Some(crate::starter_pack::Decision::Commit(setlist)) => {
                    let name = self.tonex.commit_starter_pack(setlist, inst.target.as_ref());
                    inst.installed(name.clone());
                    self.tonex.status = Some(format!(
                        "Starter pack: {} of {} presets in the \"{name}\" setlist - click \"Push to Pedal\" to load it",
                        inst.done_count(),
                        inst.items.len(),
                    ));
                }
                Some(crate::starter_pack::Decision::Keep(why)) => self.tonex.status = Some(format!("Starter pack: {why}")),
                None => {}
            }
        }
        if let Some(load) = self.tone3000_loads.next(self.tonex.ir_prompt.is_some()) {
            self.tonex.apply(load);
        }

        let mut out = Vec::new();
        self.key_map.publish(ctx);

        if let Some(r) = self.ui.demo_midi.as_mut() {
            r.set_active_slot(Some(self.tonex.active_slot));
        }
        let router = self.ui.demo_midi.as_ref().or(self.midi.as_ref().map(MidiSurface::router));
        views::midi_menu::set_controller_connected(
            ctx,
            self.ui.demo_midi.is_some() || self.midi.as_ref().is_some_and(MidiSurface::is_connected),
        );
        views::midi_menu::set_pedal_fw(ctx, self.tonex.pedal_fw());
        views::midi_menu::set_active_slot(ctx, self.tonex.active_slot);
        views::midi_menu::set_slot_count(ctx, self.tonex.slot_count());
        let learning = router.and_then(|r| r.learning().map(|t| (t, r.learning_scope())));
        if learning.is_some() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            out.push(Intent::MidiCancelLearn);
        }

        let stage = self.ui.stage_view;
        if stage {
            views::stage::surrender_non_text_focus(ctx);
        }
        let stage_blocked = stage && (views::stage::any_text_input_active(ctx) || views::stage::layout_picker_open(ctx));
        // Up / Down in the TONE3000 list load the next file: not the app's shortcuts then.
        self.ui.tone3000.take_keys(ctx);
        let typing = ctx.wants_keyboard_input()
            || self.tonex.renaming_slot.is_some()
            || shell.modal_blocks_shortcuts();
        let key_consumed =
            self.key_map
                .handle_input(ctx, &self.tonex, typing || stage_blocked, &mut out, &mut shell.notice);
        let key_learning = self.key_map.learning();
        let menu_open = ctx.memory(|m| m.any_popup_open()) || openrig_core::menu_guard::context_menu_open(ctx);
        let modal_open = menu_open || ctx.memory(|m| m.top_modal_layer().is_some());
        let shortcuts = !key_consumed && key_learning.is_none() && !typing && !modal_open && !stage_blocked;
        if stage {
            // Ignore repeats from held keys and page-turner pedals. Allow Shift for AZERTY digits.
            let once = |key: egui::Key| {
                ctx.input(|i| {
                    i.events.iter().any(|e| {
                        matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, modifiers, .. }
                            if *k == key && !modifiers.command && !modifiers.ctrl && !modifiers.alt)
                    })
                })
            };
            // Stage windows can own text focus. Let menus and blocking prompts handle Esc first.
            if !key_consumed
                && key_learning.is_none()
                && learning.is_none()
                && !shell.modal_blocks_shortcuts()
                && !menu_open
                && (!modal_open || views::stage::any_text_modal_open(ctx) || views::stage::layout_picker_open(ctx))
                && once(egui::Key::Escape)
            {
                views::stage::handle_escape(ctx, typing, &mut out);
            } else if shortcuts && learning.is_none() {
                let prev = once(egui::Key::ArrowLeft) || once(egui::Key::PageUp);
                let next = once(egui::Key::ArrowRight) || once(egui::Key::PageDown);
                let tuner = once(egui::Key::T);
                #[cfg(not(target_os = "android"))]
                if once(egui::Key::F) || once(egui::Key::F11) {
                    out.push(Intent::StageFullscreen(!openrig_core::ui_prefs::stage_fullscreen(ctx)));
                }
                // Like the pedal's footswitch in its current mode: Space taps, arrows step, B bypasses.
                if let Some(intent) = (prev || next).then(|| views::stage::step_intent(&self.tonex, next)).flatten() {
                    out.push(intent);
                }
                if let Some(intent) = once(egui::Key::Space).then(|| views::stage::tap_intent(&self.tonex)).flatten() {
                    out.push(intent);
                }
                if once(egui::Key::B) {
                    out.push(Intent::Tonex(crate::tonex::TonexIntent::ToggleBypass));
                }
                if once(egui::Key::N) {
                    openrig_core::ui_prefs::update(ctx, |p| {
                        let key = views::stage::STAGE_PANEL_NOTES;
                        let folded = p.folded_panels.get(key).copied().unwrap_or(false);
                        if folded {
                            p.folded_panels.remove(key);
                        } else {
                            p.folded_panels.insert(key.to_string(), true);
                        }
                    });
                }
                if tuner && self.tonex.is_connected() {
                    let value = if self.tonex.tuner_active { 0 } else { 127 };
                    out.push(Intent::Tonex(crate::tonex::TonexIntent::SetCc { cc: pod_midi::tonex::CC_TUNER, value }));
                }
                // 1-9 switch the effect chips on / off, in order.
                const DIGITS: [egui::Key; 9] = [
                    egui::Key::Num1,
                    egui::Key::Num2,
                    egui::Key::Num3,
                    egui::Key::Num4,
                    egui::Key::Num5,
                    egui::Key::Num6,
                    egui::Key::Num7,
                    egui::Key::Num8,
                    egui::Key::Num9,
                ];
                let pressed: Vec<usize> = (1..=9).filter(|&n| once(DIGITS[n - 1])).collect();
                for n in pressed {
                    if let Some(intent) = views::stage::toggle_intent(&self.tonex, n) {
                        out.push(Intent::Tonex(intent));
                    }
                }
            }
        }
        if shortcuts && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S))
            && (!stage || (self.tonex.is_slot_dirty(self.tonex.active_slot)
                && views::stage::preset_save_blocker(&self.tonex).is_none()))
        {
            out.push(Intent::Tonex(crate::tonex::TonexIntent::SaveSlot(self.tonex.active_slot)));
        }
        if shortcuts && (!stage || !views::stage::layout::edit_layout_mode(ctx)) {
            let (undo, redo) = ctx.input(|i| {
                let z = i.modifiers.command && i.key_pressed(egui::Key::Z);
                let y = i.modifiers.command && i.key_pressed(egui::Key::Y);
                (z && !i.modifiers.shift, (z && i.modifiers.shift) || y)
            });
            if undo {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::Undo));
            } else if redo {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::Redo));
            }
        }
        if shortcuts
            && !self.ui.tone3000.open
            && !self.ui.starter_pack.open
            && !self.fw_boot.open
            && (!stage
                || (!views::stage::layout::edit_layout_mode(ctx)
                    && views::stage::signal_flow_visible(ctx)))
        {
            let del = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Delete,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } if !modifiers.command && !modifiers.ctrl && !modifiers.alt
                    )
                })
            });
            if del {
                if let crate::tonex::TonexSelection::Block(blk) = self.tonex.selected_node {
                    out.push(Intent::Tonex(crate::tonex::TonexIntent::RemoveFlowBlock(blk)));
                }
            }
        }

        let midi_for_bar = self
            .ui
            .demo_midi
            .as_ref()
            .map(|r| (crate::demo_scenes::DEMO_MIDI_NAME, Some(r), None))
            .or(self.midi.as_ref().map(|m| (m.name(), Some(m.router()), m.just_pressed())));
        let controllers_menu = self.midi.as_ref().filter(|_| self.ui.demo_midi.is_none()).map(MidiSurface::menu);
        // How the window is laid out (size class, orientation, touch): decided by the shell once
        // per frame, passed down from here.
        let layout = openrig_core::layout::get(ctx);
        if !stage {
            views::top_bar::show(
                ctx,
                layout,
                shell,
                midi_for_bar,
                controllers_menu.as_ref(),
                &self.tonex,
                self.fw_boot.sdp_present || self.fw_boot.stock.is_some(),
                &mut self.ui.chrome,
                &mut out,
            );
            views::panes::show_nav(ctx, layout, &mut self.ui.chrome, &self.tonex, &mut out);
            views::status_bar::show(ctx, layout, shell, &self.tonex, learning, key_learning, &mut out);
            views::more_sheet::show(
                ctx,
                layout,
                shell,
                &mut self.ui.chrome,
                midi_for_bar,
                controllers_menu.as_ref(),
                &self.tonex,
                self.fw_boot.sdp_present || self.fw_boot.stock.is_some(),
                &mut out,
            );
        }

        // A preset-bank note stays until dismissed (`error` is cleared by any success), and while
        // presets aren't being saved a short reminder stays for good, so no work is lost unawares.
        // Settings files that couldn't be read were set aside at load (key map, favourites, MIDI
        // maps, controller displays): say so once, with where the old files are.
        if let Some(note) = openrig_core::store::set_aside_note(&openrig_core::store::take_set_aside()) {
            self.tonex.bank_note = Some(match self.tonex.bank_note.take() {
                Some(bank) => format!("{bank} {note}"),
                None => note,
            });
        }
        let shell_error = shell.error.is_some();
        let not_saving = self
            .tonex
            .bank_not_saving()
            .then_some("Presets aren't being saved this session: the presets file couldn't be read. Restart once it's fixed.");
        let banner = [self.tonex.bank_note.as_deref().or(not_saving), self.tonex.error.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        if shell.show_error_banner(ctx, (!banner.is_empty()).then_some(banner.as_str()))
            && (shell_error || self.tonex.bank_note.take().is_none())
        {
            self.tonex.error = None;
        }

        if stage {
            // ◀ / ▶ take a mapping (right-click): their menus read the map published here.
            views::midi_menu::publish(ctx, router);
            views::unsaved::publish(ctx, &self.tonex);
            views::stage::show(ctx, &self.tonex, &mut out);
        } else {
            views::panes::show_editor(ctx, layout, shell, &mut self.tonex, router, &mut self.ui.chrome, &mut out);
            views::tonex::show_duplicate_dialog(ctx, &mut self.tonex, &mut out);
            views::tonex::show_swap_dialog(ctx, &mut self.tonex, &mut out);
            views::tonex::show_clear_slot_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_save_here_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_restore_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_pull_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_notes_dialog(ctx, &mut self.tonex, &mut out);
        }
        views::tonex::show_push_setlist_popup(ctx, &self.tonex, &mut out);
        views::tonex::show_cpu_warn_popup(ctx, &mut self.tonex);
        views::tonex::show_limit_popup(ctx, &mut self.tonex);
        views::tonex::show_delay_cap_popup(ctx, &self.tonex, &mut out);
        views::tonex::show_ir_prompt(ctx, &self.tonex, &mut out);
        views::midi_menu::memory_full_prompt(ctx, &mut self.ui.midi_full_prompt, router, &mut out);
        views::midi_menu::shared_prompt(ctx, router, &mut out);
        views::midi_menu::manual_dialog(ctx, &mut self.ui.manual_midi, router, &mut out);
        if self.ui.displays_open {
            let vars = self.display_vars();
            let (displays, open) = (&mut self.displays, &mut self.ui.displays_open);
            crate::controller_displays::with_controller(&mut self.midi, |c| displays.window(ctx, open, &vars, c));
        }
        views::firmware::show(ctx, &self.tonex, &mut self.fw_boot, &mut out);
        if self.ui.chrome.controllers_open {
            // The Controllers panel: the MIDI controller and its mappings, this app's section
            // (the map shown, MIDI devices on this computer), Bluetooth and the keyboard keys.
            let menu = self.midi.as_ref().filter(|_| self.ui.demo_midi.is_none()).map(MidiSurface::menu);
            let midi_for_bar = self
                .ui
                .demo_midi
                .as_ref()
                .map(|r| (crate::demo_scenes::DEMO_MIDI_NAME, Some(r), None))
                .or(self.midi.as_ref().map(|m| (m.name(), Some(m.router()), m.just_pressed())));
            let pedal = self.tonex.is_connected() && menu.as_ref().is_none_or(|c| c.pedal_map_shown);
            let mut from_section = Vec::new();
            let ble_pedal_port = self.tonex.ble_pedal_port();
            let mut draw_section = |ui: &mut egui::Ui| match menu.as_ref() {
                Some(c) => views::controllers_menu::section(ui, c, ble_pedal_port, &mut from_section),
                None => false,
            };
            let activity = self
                .midi
                .as_ref()
                .filter(|_| self.ui.demo_midi.is_none())
                .and_then(|m| {
                    if let Some(due) = m.activity_flash_due() {
                        ctx.request_repaint_after(due.saturating_duration_since(std::time::Instant::now()));
                    }
                    views::midi_menu::live_activity(ctx, m)
                });
            views::midi_menu::panel(
                ctx,
                &mut self.ui.chrome.controllers_open,
                menu.as_ref().and_then(|c| c.bluetooth),
                midi_for_bar.map(|(name, _, _)| name),
                midi_for_bar.and_then(|(_, r, _)| r),
                midi_for_bar.and_then(|(_, _, p)| p),
                activity,
                pedal,
                menu.is_some().then_some(&mut draw_section as &mut dyn FnMut(&mut egui::Ui) -> bool),
                &mut out,
            );
            out.extend(from_section);
        }

        if self.ui.tone3000.open {
            views::tone3000::show(ctx, &self.tone3000, &mut self.ui.tone3000, &self.tonex, &mut out);
        }
        if self.ui.starter_pack.open {
            views::starter_pack::show(ctx, &self.tonex, &self.tone3000, self.starter_pack.as_ref(), &mut self.ui.starter_pack, &mut out);
        }

        for intent in out {
            self.apply(intent, shell);
        }
        // File dialogs answer through core: at once on desktop (so an action asked for above carries
        // on this frame, as before), frames later on Android.
        for done in crate::file_requests::take_done() {
            match done {
                crate::file_requests::Done::Then(intent) => self.apply(intent, shell),
                crate::file_requests::Done::Failed(msg) => shell.error = Some(msg),
            }
        }
    }

    /// The bank is written on a thread of its own: it is on disk before the window goes, whether
    /// or not the manager is dropped after this.
    fn on_exit(&mut self, _shell: &mut CoreShell) {
        self.tonex.flush_bank();
    }

    /// Android's Back: leaves Stage view, closes the "more" sheet or the setlist drawer, or goes
    /// from a block's settings back to the chain (phone); else the app goes to the background.
    fn on_back(&mut self, ctx: &egui::Context, shell: &mut CoreShell) -> bool {
        if self.tonex.push_setlist_prompt.is_some() {
            self.tonex.push_setlist_prompt = None;
            return true;
        }
        if self.ui.starter_pack.open {
            if !self.starter_pack.as_ref().is_some_and(crate::starter_pack::Install::running) {
                self.ui.starter_pack.open = false;
            }
            return true;
        }
        if self.ui.tone3000.open {
            // A phone shows the tone over the list: Back goes to the list first.
            if !self.ui.tone3000.back() {
                self.ui.tone3000.open = false;
            }
            return true;
        }
        if self.ui.stage_view {
            if !views::stage::dismiss_top_layer(ctx) {
                self.apply(Intent::StageView(false), shell);
            }
            return true;
        }
        self.ui.chrome.back(openrig_core::layout::get(ctx))
    }

    fn before_app_update(&mut self, _shell: &mut CoreShell) {
        self.tonex.create_auto_backup("pre-app-update");
    }
}

impl TonexOneRig {
    /// Names this window's pedal in the title when telling pedals apart matters, per the
    /// branding (`<pedal> · OpenRig for ToneX One v… — by askit.fun`). Sent only on change.
    fn update_window_title(&mut self, ctx: &egui::Context) {
        let base = Self::meta().window_title();
        let doc = crate::window_pedal::title_doc(
            self.tonex.board.map(|b| b.usb_name()),
            self.tonex.chip_uid,
            &crate::window_pedal::others(),
        );
        let title = doc.map_or(base.clone(), |d| format!("{d} · {base}"));
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    /// The pedal the Firmware window is about: the connected one, else the one picked for loader mode.
    fn fw_board(&self) -> pod_midi::tonex::Board {
        self.tonex.board.unwrap_or(self.fw_boot.loader_board)
    }

    fn trigger_ram_boot(&mut self) {
        if self.tonex.is_ble_transport() {
            self.fw_boot.fail(
                "Connect directly over USB-C to load, back up, restore, or install firmware."
                    .to_string(),
            );
            return;
        }
        if let Some(why) = self.tonex.firmware_not_heard() {
            self.fw_boot.fail(why.to_string());
            return;
        }
        self.fw_boot.confirm_install = false;
        self.fw_boot.confirm_restore = false;
        let was_connected = self.tonex.is_connected();
        // The connected pedal says which it is; one on IK's firmware too (its USB ID);
        // in loader mode the user picked it.
        let stock = if was_connected || self.fw_boot.sdp_present { None } else { self.fw_boot.stock };
        let board = if was_connected { self.tonex.board.unwrap_or_default() } else { self.fw_boot.loader_board };
        let image = crate::sdp::bundled_image(board);
        match image {
            None => self.fw_boot.fail(format!("This OpenRig carries no firmware for the {}.", board.usb_name())),
            Some(_) if was_connected && !self.tonex.can_reboot_to_sdp() => {
                let ver = self.tonex.fw_version_label().unwrap_or_else(|| "OpenRig".into());
                self.fw_boot.fail(format!(
                    "The installed {ver} can't switch the pedal to SDP mode by itself (v1.2.16 and later can). Unplug USB-C, press and hold the stomp footswitch, plug USB-C back in, release the footswitch once the ALT light turns blue, then click Step 1 again."
                ));
            }
            Some(image) => {
                self.tonex.create_auto_backup_async("pre-fw-boot");
                if was_connected {
                    self.tonex.apply(crate::tonex::TonexIntent::RebootToSdp);
                }
                self.fw_boot.start_ram_boot(self.ctx.clone(), was_connected, stock, image);
            }
        }
    }

    fn connect_midi(&mut self) {
        self.midi = None;
        let ctx = self.ctx.clone();
        self.midi = Some(MidiSurface::open(Arc::new(move || {
            ctx.request_repaint_after(Duration::from_millis(1));
        })));
    }

    fn export_midi(&mut self) {
        let Some(m) = self.midi.as_ref() else { return };
        let name = format!("{} mappings.json", m.name());
        crate::file_requests::save("Saving the mappings", name, "MIDI mappings", &["json"])
            .then(|path| Intent::FilePicked(PickedFile::MidiExport(path)));
    }

    fn import_midi(&mut self) {
        if self.midi.is_none() {
            return;
        }
        crate::file_requests::open("Loading the mappings", "MIDI mappings", &["json"])
            .then(|path| Intent::FilePicked(PickedFile::MidiImport(path)));
    }

    /// Carries on with a file the user picked in a dialog an intent asked for.
    fn file_picked(&mut self, picked: PickedFile, shell: &mut CoreShell) {
        match picked {
            PickedFile::MidiExport(path) => {
                let Some(m) = self.midi.as_ref() else { return };
                let written = m.export(&path).map_err(|e| e.to_string()).and_then(|()| crate::file_requests::finish_save(&path));
                match written {
                    Ok(()) => {
                        shell.notice = Some(format!("MIDI mappings saved to {}", crate::file_requests::shown(&path)))
                    }
                    Err(e) => shell.error = Some(format!("Couldn't save the mappings: {e}")),
                }
            }
            PickedFile::MidiImport(path) => {
                let Some(m) = self.midi.as_mut() else { return };
                match m.import(&path) {
                    Ok(()) => {
                        let map = m.router().map();
                        let fw = self.tonex.pedal_fw();
                        let cap = pod_midi::tonex::pedal_midi_map_cap(fw);
                        let stored = pod_midi::tonex::pedal_stored(map, fw);
                        let app_only_per_preset = if fw.midi_map_v2() {
                            0
                        } else {
                            map.mappings
                                .iter()
                                .filter(|mp| mp.target.is_tonex() && mp.preset_slot.is_some())
                                .count()
                        };
                        let overflow = map
                            .mappings
                            .iter()
                            .zip(stored)
                            .filter(|(mp, is_stored)| {
                                (mp.preset_slot.is_none() || fw.midi_map_v2())
                                    && !is_stored
                                    && pod_midi::tonex::pedal_can_store(mp, fw)
                            })
                            .count();
                        let ovr_phrase = |n: usize| {
                            if n == 1 {
                                "1 per-preset override works".to_string()
                            } else {
                                format!("{n} per-preset overrides work")
                            }
                        };
                        let ovf_phrase = |o: usize| {
                            if o == 1 {
                                "1 mapping doesn't".to_string()
                            } else {
                                format!("{o} mappings don't")
                            }
                        };
                        let ovf_works = |o: usize| if o == 1 { "works" } else { "work" };
                        shell.notice = Some(match (overflow, app_only_per_preset) {
                            (0, 0) => "MIDI mappings loaded.".into(),
                            (0, n) => format!(
                                "MIDI mappings loaded ({} while OpenRig is running; update firmware to v1.4.44+ for standalone).",
                                ovr_phrase(n)
                            ),
                            (o, 0) => format!(
                                "MIDI mappings loaded. {} fit in the pedal's memory ({} mappings) and {} only while OpenRig is running.",
                                ovf_phrase(o),
                                cap,
                                ovf_works(o)
                            ),
                            (o, n) => format!(
                                "MIDI mappings loaded. {} fit in the pedal's memory ({} mappings) and {} while OpenRig is running.",
                                ovf_phrase(o),
                                cap,
                                ovr_phrase(n)
                            ),
                        });
                    }
                    Err(e) => shell.error = Some(e),
                }
            }
            PickedFile::FirmwareBackupExport { src, dst } => self.export_backup_copy(&src, &dst, shell),
            PickedFile::FirmwareBackupImport(src) => self.import_backup(&src, shell),
        }
    }

    /// Copies the verified stock backup `src` to `dst` (with its `.sha256` where the OS allows).
    fn export_backup_copy(&mut self, src_bin: &std::path::Path, dst_bin: &std::path::Path, shell: &mut CoreShell) {
        match copy_backup(src_bin, dst_bin).and_then(|()| crate::file_requests::finish_save(dst_bin)) {
            Ok(()) => {
                shell.notice = Some(format!(
                    "Copied verified stock backup to {}",
                    crate::file_requests::shown(dst_bin)
                ));
            }
            Err(e) => {
                shell.error = Some(format!("Failed to copy backup: {e}"));
            }
        }
    }

    /// Checks the stock backup `src_bin` and, when it is one, keeps it in the backups folder.
    fn import_backup(&mut self, src_bin: &std::path::Path, shell: &mut CoreShell) {
        match crate::flash_ops::backup_board(src_bin) {
            Ok((board, valid)) => {
                let dir = pod_store::data_dir().join("backups");
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    self.fw_boot.backup_notice =
                        Some(format!("Failed to prepare backups folder: {e}"));
                } else {
                    let fname = src_bin
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("tonex_one_stock_imported.bin");
                    let dst_bin = dir.join(fname);
                    let dst_sha = dst_bin.with_extension("sha256");
                    let same_file = std::fs::canonicalize(src_bin).ok()
                        == std::fs::canonicalize(&dst_bin).ok();
                    let copy_res = if same_file {
                        Ok(())
                    } else {
                        let tmp = dst_bin.with_extension("bin.tmp");
                        std::fs::write(&tmp, &valid.data)
                            .and_then(|_| std::fs::rename(&tmp, &dst_bin))
                            .and_then(|_| std::fs::write(&dst_sha, &valid.sidecar_text))
                    };
                    match copy_res {
                        Ok(()) => {
                            self.fw_boot.verified_backups.insert(board, dst_bin);
                            self.fw_boot.backup_notice = None;
                            shell.notice = Some(format!(
                                "Verified & loaded stock backup ({fname}, SHA {}…).",
                                &valid.sha256_hex[..12]
                            ));
                        }
                        Err(e) => {
                            self.fw_boot.backup_notice =
                                Some(format!("Failed to import verified backup: {e}"));
                        }
                    }
                }
            }
            Err(reason) => {
                self.fw_boot.backup_notice = Some(reason);
            }
        }
    }

    /// What the controller displays show: the playing preset and its setlist.
    fn display_vars(&self) -> openrig_core::controller_display::DisplayVars {
        let t = &self.tonex;
        let setlist = t.setlists.get(t.active_setlist);
        openrig_core::controller_display::DisplayVars {
            preset_name: setlist.and_then(|s| s.slots.get(t.active_slot as usize)).map(|p| p.name.clone()).unwrap_or_default(),
            preset_number: t.active_slot,
            setlist_name: setlist.map(|s| s.name.clone()).unwrap_or_default(),
        }
    }

    fn edit_midi(&mut self, f: impl FnOnce(&mut pod_midi::router::Router)) {
        if let Some(r) = self.ui.demo_midi.as_mut() {
            f(r); // screenshot scenes: the stand-in controller's map
        } else if let Some(m) = self.midi.as_mut() {
            m.edit(f);
        }
    }

    /// Starts the starter pack's downloads (one at a time: not while TONE3000 is busy).
    /// The setlist it replaces is taken now, as the user confirmed it (see
    /// [`crate::starter_pack::Target`]).
    fn apply_starter_pack_install(&mut self) {
        let items = self.ui.starter_pack.items.clone();
        if self.tone3000.busy.is_none() && !items.is_empty() {
            let place = self.ui.starter_pack.place.unwrap_or(views::starter_pack::Place::NewSetlist);
            let inst = crate::starter_pack::Install::new(items.clone(), place.target(&self.tonex, items.len()), crate::tone3000::dirs());
            self.tone3000.request(openrig_tone3000::Request::DownloadPack(inst.jobs()));
            if self.tone3000.busy.is_some() {
                self.starter_pack = Some(inst);
            }
        }
    }

    /// A TONE3000 file to load (a finished download, or one on this computer): queue it (it waits
    /// while a cab-IR question is open), note it in the window, and select the next slot when the
    /// window's "then the next slot" is on.
    fn tone3000_loaded(&mut self, l: openrig_tone3000::Loaded) {
        let names: Vec<String> = self.tonex.presets().iter().map(|p| p.name.clone()).collect();
        if let Some(next) = self.ui.tone3000.loaded(&l, &crate::tone3000::target(self.tonex.pedal_name(), &names, [None, None], false)) {
            self.tonex.apply(crate::tonex::TonexIntent::SelectSlot(next.min(self.tonex.slot_count().saturating_sub(1)) as u8));
        }
        self.tone3000_loads.push(crate::tone3000::load_intent(&l));
    }

    fn apply(&mut self, intent: Intent, shell: &mut CoreShell) {
        match intent {
            Intent::Tone3000(r) => self.tone3000.request(r),
            Intent::Tone3000Load(l) => self.tone3000_loaded(l),
            Intent::StarterPackOpen => {
                self.ui.starter_pack.read_items(self.ctx.clone());
                // Where it goes is offered again from the setlist open now.
                self.ui.starter_pack.place = None;
                self.ui.starter_pack.replace = false;
                self.ui.starter_pack.open = true;
            }
            Intent::StarterPackInstall => self.apply_starter_pack_install(),
            Intent::MidiReconnect => match self.midi.as_mut() {
                Some(m) => m.rescan(),
                None => self.connect_midi(),
            },
            Intent::MidiShowController(shown) => {
                if let Some(m) = self.midi.as_mut() {
                    m.show(shown);
                }
            }
            Intent::MidiSelectWiredPort(port) => {
                if let Some(m) = self.midi.as_mut() {
                    m.set_preferred_wired_port(port);
                }
            }
            Intent::SetLiveMetersPaused(paused) => {
                self.tonex.set_live_meters_paused(paused);
            }
            Intent::MidiSetPortIgnored { port, ignored } => {
                if let Some(m) = self.midi.as_mut() {
                    m.set_port_ignored(&port, ignored);
                }
            }
            Intent::MidiClearIgnoredPorts => {
                if let Some(m) = self.midi.as_mut() {
                    m.clear_ignored_ports();
                }
            }
            Intent::BluetoothStart => {
                if let Some(m) = self.midi.as_mut() {
                    m.start_bluetooth();
                }
            }
            Intent::OpenControllers => {
                self.ui.chrome.controllers_open = true;
                if let Some(m) = self.midi.as_mut() {
                    m.start_bluetooth();
                }
            }
            Intent::MidiLearn(t) => {
                // Only the pedal's map (the wired controller's) has to fit the pedal's table.
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for_in(router, &t, None, self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some((t, None, false));
                } else {
                    self.edit_midi(|r| r.learn(t));
                }
            }
            Intent::MidiLearnForPreset(t) => {
                let slot = self.tonex.active_slot;
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for_in(router, &t, Some(slot), self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some((t, Some(slot), false));
                } else {
                    self.edit_midi(|r| r.learn_in(t, Some(slot)));
                }
            }
            Intent::MidiLearnHold(t) => {
                // Only the pedal's map (the wired controller's) has to fit the pedal's table.
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for_in(router, &t, None, self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some((t, None, true));
                } else {
                    self.edit_midi(|r| r.learn_hold(t));
                }
            }
            Intent::MidiLearnHoldForPreset(t) => {
                let slot = self.tonex.active_slot;
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for_in(router, &t, Some(slot), self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some((t, Some(slot), true));
                } else {
                    self.edit_midi(|r| r.learn_hold_in(t, Some(slot)));
                }
            }
            Intent::MidiLearnAnyway { target, scope, hold } => self.edit_midi(|r| {
                if hold {
                    r.learn_hold_in(target, scope);
                } else {
                    r.learn_in(target, scope);
                }
            }),
            Intent::MidiCancelLearn => self.edit_midi(|r| r.cancel_learn()),
            Intent::MidiResolveLearn(c) => {
                self.edit_midi(|r| r.resolve_learn(c));
                if let Some(note) = self.midi.as_mut().and_then(MidiSurface::take_learn_notice) {
                    shell.notice = Some(note);
                }
            }
            Intent::MidiForget(t, scope) => self.edit_midi(|r| {
                r.forget_in(&t, scope);
            }),
            Intent::MidiForgetForPreset(t) => {
                let slot = self.tonex.active_slot;
                self.edit_midi(|r| {
                    r.forget_in(&t, Some(slot));
                });
            }
            Intent::MidiAssignOpen(t) => {
                let router = self.ui.demo_midi.as_ref().or(self.midi.as_ref().map(MidiSurface::router));
                let fw = self.tonex.pedal_fw();
                let slot = Some(self.tonex.active_slot);
                self.ui.manual_midi = router.map(|r| views::midi_menu::manual_dialog_for(t, r.map(), fw, slot));
            }
            Intent::MidiAssign { target, control, by_value, press, preset_slot, replace: false } => {
                self.edit_midi(|r| r.assign_in(control, target, by_value, press, preset_slot))
            }
            Intent::MidiAssign { target, control, by_value, press, preset_slot, replace: true } => {
                self.edit_midi(|r| r.assign_replacing_in(control, target, by_value, press, preset_slot))
            }
            Intent::MidiSetPress(t, scope, p) => self.edit_midi(|r| r.set_press_in(&t, scope, p)),
            Intent::MidiSetScope { target, old_scope, new_scope } => {
                self.edit_midi(|r| r.set_scope_in(&target, old_scope, new_scope));
            }
            Intent::ControllerDisplays => self.ui.displays_open = true,
            Intent::MidiQuickSetup { setup, channel } => {
                let mut said = None;
                self.edit_midi(|r| {
                    said = Some(pod_midi::quick_setup::apply(r, setup, channel, views::midi_menu::describe).message);
                });
                shell.notice = said;
            }
            Intent::MidiClear => self.edit_midi(|r| r.clear()),
            Intent::MidiSetLight(t, scope, l) => self.edit_midi(|r| r.set_light_in(&t, scope, l)),
            Intent::MidiSetByValue(t, scope, on) => self.edit_midi(|r| r.set_by_value_in(&t, scope, on)),
            Intent::MidiSetDefaultLight(l) => self.edit_midi(|r| r.set_default_light(l)),
            Intent::MidiResetLights => self.edit_midi(|r| r.reset_lights()),
            Intent::MidiExport => self.export_midi(),
            Intent::MidiImport => self.import_midi(),
            Intent::FilePicked(picked) => self.file_picked(picked, shell),
            Intent::KeyLearn(t) => {
                shell.notice = None;
                self.key_map.start_learn(t);
            }
            Intent::KeyLearnHold(t) => {
                shell.notice = None;
                self.key_map.start_learn_hold(t);
            }
            Intent::KeyCancelLearn => self.key_map.cancel_learn(),
            Intent::KeyForget(t) => {
                self.key_map.forget_target(&t);
                shell.notice = Some("Cleared keyboard key mapping".into());
            }
            Intent::KeyClear => {
                self.key_map.clear();
                shell.notice = Some("Cleared all keyboard key mappings".into());
            }
            Intent::StageView(on) => {
                if on == self.ui.stage_view {
                    return;
                }
                self.ui.stage_view = on;
                // Leaving goes back to how the window was (it may have been full screen already).
                if on {
                    self.ui.was_fullscreen = self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    let want_fs = openrig_core::ui_prefs::stage_fullscreen(&self.ctx);
                    if want_fs != self.ui.was_fullscreen {
                        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(want_fs));
                    }
                } else {
                    views::stage::close_layout_picker(&self.ctx);
                    let cur_fs = self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    if cur_fs != self.ui.was_fullscreen {
                        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.ui.was_fullscreen));
                    }
                }
            }
            Intent::StageFullscreen(fs) => {
                openrig_core::ui_prefs::set_stage_fullscreen(&self.ctx, fs);
                if self.ui.stage_view {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fs));
                }
            }
            Intent::Tonex(crate::tonex::TonexIntent::BrowseTone3000 { slot, nam_unit }) => {
                let into = openrig_tone3000::Placement { slot: slot.min(self.tonex.slot_count().saturating_sub(1) as u8) as usize, unit: nam_unit & 1 };
                self.ui.tone3000.open_for(openrig_tone3000::Format::Nam, into);
                self.tone3000.rescan();
            }
            Intent::Tonex(crate::tonex::TonexIntent::SetBlePedalPort(port)) => {
                self.pending_ble_auto_attach = None;
                if !self.tonex.ble_switch_blocked() {
                    match &port {
                        None => {
                            if let Some((prev_id, _)) = self.tonex.ble_pedal_port() {
                                self.ble_auto_attach_suppressed.insert(prev_id.clone());
                            }
                        }
                        Some((link_id, _)) => {
                            self.ble_auto_attach_suppressed.remove(link_id);
                        }
                    }
                }
                let live_key = match (&self.midi, &port) {
                    (Some(m), Some((link_id, _))) => m.resolve_bluetooth_port_key(link_id),
                    _ => None,
                };
                if let Some(m) = self.midi.as_mut() {
                    if !self.tonex.ble_switch_blocked() {
                        m.set_claimed_pedal_port(live_key.clone());
                    }
                }
                self.tonex.set_ble_pedal_port_with_key(port, live_key);
            }
            Intent::Tonex(ti) => self.tonex.apply(ti),
            Intent::ControlAction(a) => run_control_action(&mut self.tonex, a),
            Intent::OpenFirmware => {
                self.fw_boot.refresh_backup_status();
                self.fw_boot.sdp_present = crate::sdp::is_sdp_present();
                self.fw_boot.confirm_install = false;
                self.fw_boot.confirm_restore = false;
                self.fw_boot.open = true;
            }
            Intent::FirmwareBootRam => {
                self.trigger_ram_boot();
            }
            Intent::FirmwareBackupStock => {
                self.fw_boot.confirm_install = false;
                self.fw_boot.confirm_restore = false;
                self.fw_boot.backup_notice = None;
                if let Err(msg) = self.tonex.start_stock_backup() {
                    self.fw_boot.backup_notice = Some(msg);
                }
            }
            Intent::FirmwareCancelBackup => {
                self.tonex.cancel_stock_backup();
                self.fw_boot.backup_notice =
                    Some("Backup cancelled (read-only — nothing was written to flash).".into());
            }
            Intent::FirmwareSettleBackup(path, keep) => {
                use crate::flash_backup::BackupStatus;
                let res = if keep {
                    pod_midi::tonex_flash::keep_backup_for(&path, self.fw_board())
                } else {
                    pod_midi::tonex_flash::discard_backup(&path)
                };
                match res {
                    Ok(()) => {
                        if let Some(job) = self.tonex.backup_job.as_ref() {
                            if matches!(job.status(), BackupStatus::NeedsOk { path: ref p, .. } if *p == path) {
                                job.settle(BackupStatus::Idle);
                            }
                        }
                        self.fw_boot.refresh_backup_status();
                        self.fw_boot.backup_notice = (!keep).then(|| {
                            "Backup discarded. Run Back Up Now to read the flash again.".to_string()
                        });
                    }
                    Err(e) => self.fw_boot.backup_notice = Some(e),
                }
            }
            Intent::FirmwareShowBackupFile(path) => {
                if let Err(e) = openrig_core::store::show_in_folder(&path) {
                    self.fw_boot.backup_notice = Some(format!("Couldn't show the backup file: {e}"));
                }
            }
            Intent::FirmwareExportBackupCopy => {
                self.fw_boot.refresh_backup_status();
                if let Some(src) = self.fw_boot.verified_backup(self.fw_board()).cloned() {
                    let default_name = src
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("tonex_one_stock_backup.bin")
                        .to_string();
                    crate::file_requests::save("Copying the backup", default_name, "Stock QSPI Flash Backup", &["bin"])
                        .then(move |dst| Intent::FilePicked(PickedFile::FirmwareBackupExport { src, dst }));
                }
            }
            Intent::FirmwareImportBackup => {
                self.fw_boot.backup_notice = None;
                crate::file_requests::open("Loading the backup", "OpenRig Stock QSPI Backup", &["bin"])
                    .title("Load Verified OpenRig Stock Backup (.bin)")
                    .then(|path| Intent::FilePicked(PickedFile::FirmwareBackupImport(path)));
            }
            Intent::FirmwareInstallOpenRig => {
                self.fw_boot.confirm_install = false;
                self.fw_boot.confirm_restore = false;
                self.fw_boot.backup_notice = None;
                self.fw_boot.refresh_backup_status();
                let board = self.fw_board();
                match self.fw_boot.verified_backup(board) {
                    Some(path) => match crate::flash_ops::validate_stock_backup_file_for(path, board) {
                        Ok(_) => {
                            let _ = self.tonex.start_install_openrig();
                        }
                        Err(reason) => self.fw_boot.backup_notice = Some(reason),
                    },
                    // TONEX Pedal and TONEX One+ install over IK's firmware only with their own backup.
                    None if matches!(board, pod_midi::tonex::Board::ToneXPedal | pod_midi::tonex::Board::ToneXOnePlus)
                        && !self.tonex.openrig_installed() =>
                    {
                        self.fw_boot.backup_notice = Some(format!(
                            "Run Step 2 first: the {} installs only with its own verified backup.",
                            board.usb_name()
                        ));
                    }
                    // Shift rescue install (Step 3 without a backup).
                    None => {
                        let _ = self.tonex.start_install_openrig();
                    }
                }
            }
            Intent::FirmwareRestoreStock => {
                self.fw_boot.confirm_install = false;
                self.fw_boot.confirm_restore = false;
                self.fw_boot.backup_notice = None;
                self.fw_boot.refresh_backup_status();
                let board = self.fw_board();
                if let Some(bin_path) = self.fw_boot.verified_backup(board).cloned() {
                    match crate::flash_ops::validate_stock_backup_file_for(&bin_path, board) {
                        Ok(_) => {
                            let _ = self.tonex.start_restore_stock(bin_path);
                        }
                        Err(reason) => self.fw_boot.backup_notice = Some(reason),
                    }
                } else {
                    self.fw_boot.backup_notice = Some(format!(
                        "No verified stock backup of this {} found to restore.",
                        board.usb_name()
                    ));
                }
            }
            Intent::FirmwareCancelFlashOp => {
                self.tonex.cancel_flash_op();
            }
        }
    }
}

fn is_same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    std::fs::canonicalize(a).is_ok_and(|ca| std::fs::canonicalize(b).ok() == Some(ca))
}

/// Copies the stock backup `src_bin` to `dst_bin` (with its `.sha256` where the OS allows). Saved
/// over itself (the backup's own file picked in the backups folder) nothing is copied: the copy
/// would empty the file before reading it, and the pedal's only stock backup would be gone.
fn copy_backup(src_bin: &std::path::Path, dst_bin: &std::path::Path) -> Result<(), String> {
    if is_same_file(src_bin, dst_bin) {
        return Ok(());
    }
    std::fs::copy(src_bin, dst_bin).map_err(|e| e.to_string())?;
    let src_sha = src_bin.with_extension("sha256");
    let dst_sha = dst_bin.with_extension("sha256");
    if crate::file_requests::SIDE_FILES
        && src_sha.exists()
        && !is_same_file(&src_sha, &dst_sha)
        && !is_same_file(dst_bin, &dst_sha)
    {
        let _ = std::fs::copy(&src_sha, &dst_sha);
    }
    Ok(())
}

/// Runs a controller's or key's action on the pedal. Previous / next preset step across all
/// valid slots in the active setlist (matching firmware `MM_ACT_PREV_SLOT` / `MM_ACT_NEXT_SLOT`).
fn run_control_action(tonex: &mut crate::tonex::TonexManager, action: pod_midi::router::TonexAction) {
    match action {
        pod_midi::router::TonexAction::StepPreset { forward } => {
            if let Some(slot) = views::stage::step_all_presets(tonex, forward) {
                tonex.apply(crate::tonex::TonexIntent::SelectSlot(slot));
            }
        }
        pod_midi::router::TonexAction::StepBank { forward } => {
            let (bank, slot) = views::stage::pick_bank_slot(tonex, None, forward);
            tonex.apply(crate::tonex::TonexIntent::SelectBank(bank));
            if let Some(slot) = slot {
                tonex.apply(crate::tonex::TonexIntent::SelectSlot(slot));
            }
        }
        pod_midi::router::TonexAction::SelectBank { bank } => {
            let (b, slot) = views::stage::pick_bank_slot(tonex, Some(bank as usize), true);
            tonex.apply(crate::tonex::TonexIntent::SelectBank(b));
            if let Some(slot) = slot {
                tonex.apply(crate::tonex::TonexIntent::SelectSlot(slot));
            }
        }
        a => tonex.apply_midi_action(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Save a copy" with the backup's own file picked (the dialog suggests its name) must leave
    /// the backup and its `.sha256` as they are: `std::fs::copy` onto itself empties the file.
    #[test]
    fn a_backup_copied_over_itself_stays_whole() {
        let dir = std::env::temp_dir().join(format!("openrig-backup-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let src = dir.join("stock.bin");
        let sha = src.with_extension("sha256");
        let payload = b"verified-stock-backup-bytes";
        let sha_bytes = b"deadbeef  stock.bin\n";
        std::fs::write(&src, payload).unwrap();
        std::fs::write(&sha, sha_bytes).unwrap();

        copy_backup(&src, &src).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), payload);
        assert_eq!(std::fs::read(&sha).unwrap(), sha_bytes);

        let alt = sub.join("..").join("stock.bin");
        copy_backup(&src, &alt).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), payload);
        assert_eq!(std::fs::read(&sha).unwrap(), sha_bytes);

        let dst = dir.join("copy.bin");
        copy_backup(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        if crate::file_requests::SIDE_FILES {
            assert_eq!(std::fs::read(dst.with_extension("sha256")).unwrap(), sha_bytes);
        }

        // Different extension in the same directory shares `stock.sha256`: sidecar must stay whole.
        let bak = dir.join("stock.bak");
        copy_backup(&src, &bak).unwrap();
        assert_eq!(std::fs::read(&bak).unwrap(), payload);
        assert_eq!(std::fs::read(&sha).unwrap(), sha_bytes);

        // Destination ending in `.sha256` must not have the copied backup overwritten by the sidecar.
        let as_sha = dir.join("other.sha256");
        copy_backup(&src, &as_sha).unwrap();
        assert_eq!(std::fs::read(&as_sha).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
