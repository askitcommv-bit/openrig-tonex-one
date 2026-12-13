//! ToneX One hardware module (`TonexOneRig`) hosted inside `openrig_core::CoreShell`.
//!
//! All core application infrastructure (single-instance lock, window geometry, dark theme,
//! GitHub auto-updater, askit.fun Support & About modal, low-latency audio engine & UI) lives
//! in `openrig-core` + `openrig-audio`. This file wires only ToneX One-specific hardware,
//! MIDI surface, TONE3000 browser, and firmware flashing.

use crate::intent::{Intent, PickedFile, UiState};
use crate::midi_surface::MidiSurface;
use crate::tone3000::Tone3000;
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
    key_map: crate::key_map::KeyMap,
    /// "Send to controller displays": preset names, numbers and lights to MIDI outputs.
    displays: crate::controller_displays::Displays,
    tone3000: Tone3000,
    /// TONE3000 downloads waiting to load into the pedal (they wait while a cab-IR question is open).
    tone3000_loads: crate::tone3000::PendingLoads,
    /// An InstaTone capture waiting to load (after any other TONE3000 load or IR question).
    insta_pending: Option<InstaLoad>,
    tonex: crate::tonex::TonexManager,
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
            single_instance_mutex: if crate::demo_scenes::active_scene().is_some() {
                format!("Local\\ToneXOneShot_{}", std::process::id())
            } else {
                "Local\\ToneXOneSoftware_SingleInstance_v1".into()
            },
            window_title_match: PRODUCT_NAME.into(),
            data_dir_name: "openrig/tonex-one".into(),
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
            key_map: crate::key_map::KeyMap::load(),
            displays: {
                let ctx = cc.egui_ctx.clone();
                crate::controller_displays::Displays::load(Arc::new(move || ctx.request_repaint()))
            },
            tone3000: Tone3000::new(cc.egui_ctx.clone(), crate::tone3000::app_info(&Self::meta())),
            tone3000_loads: Default::default(),
            insta_pending: None,
            tonex: crate::tonex::TonexManager::new(cc.egui_ctx.clone()),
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
        self.tonex.pump();
        if shell.demo_mode {
            crate::demo_scenes::maintain(&mut self.tonex);
        }
        if matches!(
            self.tonex.backup_status(),
            crate::flash_backup::BackupStatus::Verified { .. }
        ) && self.fw_boot.verified_backup_path.is_none()
        {
            self.fw_boot.refresh_backup_status();
        }
        self.fw_boot.poll_sdp(self.tonex.is_connected());
        ctx.request_repaint_after(Duration::from_millis(500));

        if let Some(m) = self.midi.as_mut() {
            let led_state = self.tonex.is_connected().then(|| self.tonex.led_state());
            let (actions, hold_due) = m.pump(led_state.as_ref());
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
                                "Imported {n} MIDI mapping(s) from ToneX One."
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

        {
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
            if link.split_once("://").is_some_and(|(_, rest)| rest.trim_end_matches('/') == crate::tone3000::RETURN_LINK_PATH) {
                self.ui.tone3000.open = true;
            }
        }
        for f in self.tone3000.poll() {
            match f.target {
                // InstaTone: loads once nothing else is waiting (see `finish_insta`).
                Some((slot, unit)) => {
                    let loaded = self.tone3000.insta.as_ref().and_then(|i| i.loaded.as_ref().and_then(|(n, _)| i.picks.get(*n)));
                    if let Some(tone) = loaded.cloned() {
                        self.insta_pending = Some(InstaLoad { slot, unit, path: f.path, tone, note: f.note.unwrap_or_default() });
                    }
                    // The window was for this preset: done with it. Its search box had the
                    // keyboard: give it back, or the next shortcut goes to a box that's gone.
                    if self.ui.instatone.open && (self.ui.instatone.slot, self.ui.instatone.unit) == (slot, unit) {
                        self.ui.instatone.open = false;
                        self.ctx.memory_mut(|m| m.stop_text_input());
                    }
                }
                None => {
                    let slot = self.ui.tone3000.tonex_target_slot.unwrap_or(self.tonex.selected_slot);
                    let unit = self.ui.tone3000.tonex_target_nam_unit;
                    self.tone3000_loads.push(crate::tone3000::load_intent(f.kind, slot, unit, f.path));
                }
            }
        }
        if let Some(load) = self.tone3000_loads.next(self.tonex.ir_prompt.is_some()) {
            self.tonex.apply(load);
        } else if self.tonex.ir_prompt.is_none() {
            if let Some(load) = self.insta_pending.take() {
                self.finish_insta(load);
            }
        }

        let mut out = Vec::new();
        self.key_map.publish(ctx);

        let router = self.ui.demo_midi.as_ref().or(self.midi.as_ref().map(MidiSurface::router));
        views::midi_menu::set_controller_connected(
            ctx,
            self.ui.demo_midi.is_some() || self.midi.as_ref().is_some_and(MidiSurface::is_connected),
        );
        views::midi_menu::set_pedal_fw(ctx, self.tonex.pedal_fw());
        let learning = router.and_then(|r| r.learning());
        if learning.is_some() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            out.push(Intent::MidiCancelLearn);
        }

        if self.ui.stage_view {
            // Stage view has no text fields: a button focused by Tab would take the keys (and
            // Space would click it, e.g. Exit), so nothing keeps the focus there.
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let typing = ctx.wants_keyboard_input()
            || self.tonex.renaming_slot.is_some()
            || shell.modal_blocks_shortcuts();
        let key_consumed =
            self.key_map
                .handle_input(ctx, &self.tonex, typing, &mut out, &mut shell.notice);
        let key_learning = self.key_map.learning();
        let stage = self.ui.stage_view;
        if stage {
            // Stage view: Esc leaves; arrows / Page Up / Page Down (page-turner pedals) step presets.
            // Not while a prompt is open or a MIDI learn waits: Esc belongs to those then.
            let modal_open = ctx.memory(|m| m.top_modal_layer().is_some());
            if !key_consumed && key_learning.is_none() && learning.is_none() && !typing && !modal_open {
                // Only a fresh press counts: a held key (or a page-turner that auto-repeats) mustn't
                // flip bypass or an effect back and forth, or skip through presets. Shift is allowed,
                // as digits need it on some keyboard layouts (AZERTY).
                let once = |key: egui::Key| {
                    ctx.input(|i| {
                        i.events.iter().any(|e| {
                            matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, modifiers, .. }
                                if *k == key && !modifiers.command && !modifiers.ctrl && !modifiers.alt)
                        })
                    })
                };
                let esc = once(egui::Key::Escape);
                let prev = once(egui::Key::ArrowLeft) || once(egui::Key::PageUp);
                let next = once(egui::Key::ArrowRight) || once(egui::Key::PageDown);
                let tuner = once(egui::Key::T);
                if esc {
                    out.push(Intent::StageView(false));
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
        if !stage && !key_consumed && key_learning.is_none() && !typing {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::SaveSlot(
                    self.tonex.active_slot,
                )));
            }
            let (undo, redo) = ctx.input(|i| {
                let z = i.modifiers.command && i.key_pressed(egui::Key::Z);
                let y = i.modifiers.command && i.key_pressed(egui::Key::Y);
                (z && !i.modifiers.shift, (z && i.modifiers.shift) || y)
            });
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::I)) {
                // NAM 1 of the playing preset, as the preset menu's "⚡ InstaTone…".
                out.push(Intent::OpenInstaTone { slot: self.tonex.active_slot, unit: 0 });
            }
            if undo {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::Undo));
            } else if redo {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::Redo));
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
                self.fw_boot.sdp_present,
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
                self.fw_boot.sdp_present,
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
            views::stage::show(ctx, &self.tonex, &mut out);
        } else {
            views::panes::show_editor(ctx, layout, shell, &mut self.tonex, router, &mut self.ui.chrome, &mut out);
            views::tonex::show_duplicate_dialog(ctx, &mut self.tonex, &mut out);
            views::tonex::show_clear_slot_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_push_setlist_popup(ctx, &self.tonex, &mut out);
            views::tonex::show_notes_dialog(ctx, &mut self.tonex, &mut out);
        }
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
        if self.ui.chrome.bluetooth_open {
            let bt_menu = self.midi.as_ref().filter(|_| self.ui.demo_midi.is_none()).map(MidiSurface::menu);
            if openrig_core::bluetooth_panel::show_bluetooth_modal(
                ctx,
                &mut self.ui.chrome.bluetooth_open,
                bt_menu.as_ref().and_then(|c| c.bluetooth),
            ) {
                out.push(Intent::BluetoothStart);
            }
        }

        // InstaTone first: it sits on top, so Escape closes it before the TONE3000 window.
        if self.ui.instatone.open {
            views::instatone::show(ctx, &self.tone3000, &mut self.ui.instatone, &mut out);
        }
        if self.ui.tone3000.open {
            views::tone3000::show(ctx, &self.tone3000, &mut self.ui.tone3000, &mut out);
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

    /// Android's Back: leaves Stage view, closes the "more" sheet or the setlist drawer, or goes
    /// from a block's settings back to the chain (phone); else the app goes to the background.
    fn on_back(&mut self, ctx: &egui::Context, shell: &mut CoreShell) -> bool {
        if self.tonex.push_setlist_prompt.is_some() {
            self.tonex.push_setlist_prompt = None;
            return true;
        }
        if self.ui.instatone.open {
            self.ui.instatone.open = false;
            return true;
        }
        if self.ui.tone3000.open {
            self.ui.tone3000.open = false;
            return true;
        }
        if self.ui.stage_view {
            self.apply(Intent::StageView(false), shell);
            return true;
        }
        self.ui.chrome.back(openrig_core::layout::get(ctx))
    }

    fn before_app_update(&mut self, _shell: &mut CoreShell) {
        self.tonex.create_auto_backup("pre-app-update");
    }
}

impl TonexOneRig {
    /// InstaTone's capture goes into the preset that's playing, which then is the tone: its name
    /// and notes say so (title, creator, capture, link and description). Only once the capture
    /// is on the pedal; a preset that stopped playing during the search gets nothing.
    fn finish_insta(&mut self, load: InstaLoad) {
        use crate::tonex::TonexIntent;
        let InstaLoad { slot, unit, path, tone, note } = load;
        // Not loaded after all: the window must not show it as loaded.
        let not_loaded = |rig: &mut Self| {
            if let Some(i) = &mut rig.tone3000.insta {
                i.loaded = None;
            }
        };
        if slot != self.tonex.active_slot {
            self.tonex.status = Some(format!("InstaTone: Slot {} isn't playing any more, so nothing was loaded.", slot + 1));
            return not_loaded(self);
        }
        // A block playing a built-in amp would not play the capture.
        let block = if unit & 1 == 0 { pod_midi::tonex::FX_NAM1 } else { pod_midi::tonex::FX_NAM2 };
        if self.tonex.fx[block].model != 0 {
            self.tonex.apply(TonexIntent::SetFxModel { block, model: 0 });
        }
        self.tonex.apply(TonexIntent::UploadCaptureFile { slot, nam_unit: unit & 1, path });
        if !self.tonex.last_upload_ok {
            return not_loaded(self); // the upload said why
        }
        let setlist = self.tonex.active_setlist;
        if let Some(preset) = self.tonex.presets().get(slot as usize) {
            let notes = crate::tone3000::merge_insta_note(&preset.notes, &note);
            let name = crate::tone3000::clip_words(&tone.title, 48);
            if !name.is_empty() && name != preset.name {
                self.tonex.apply(TonexIntent::RenameSlot { slot, name });
            }
            self.tonex.apply(TonexIntent::SetSlotNotes { setlist, slot, notes });
        }
        let again = self.ctx.format_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::I));
        let short = crate::tone3000::clip_words(&tone.title, 40);
        self.tonex.status = Some(format!("⚡ {short} plays in Slot {} · {again}: next pick", slot + 1));
    }

    fn connect_midi(&mut self) {
        self.midi = None;
        let ctx = self.ctx.clone();
        self.midi = Some(MidiSurface::open(Arc::new(move || ctx.request_repaint())));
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
                        let app_only = map
                            .mappings
                            .iter()
                            .zip(pod_midi::tonex::pedal_stored(map, self.tonex.pedal_fw()))
                            .filter(|(mp, stored)| !stored && pod_midi::tonex::pedal_map_entry(&mp.target).is_some())
                            .count();
                        shell.notice = Some(if app_only == 0 {
                            "MIDI mappings loaded.".into()
                        } else {
                            format!(
                                "MIDI mappings loaded. {app_only} of them don't fit in the pedal's memory ({} mappings) and work only while OpenRig is running.",
                                pod_midi::tonex::PEDAL_MIDI_MAP_MAX
                            )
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
        let copied = std::fs::copy(src_bin, dst_bin).map_err(|e| e.to_string()).and_then(|_| {
            let src_sha = src_bin.with_extension("sha256");
            if crate::file_requests::SIDE_FILES && src_sha.exists() {
                let _ = std::fs::copy(&src_sha, dst_bin.with_extension("sha256"));
            }
            crate::file_requests::finish_save(dst_bin)
        });
        match copied {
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
        match crate::flash_ops::validate_stock_backup_file(src_bin) {
            Ok(valid) => {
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
                            self.fw_boot.verified_backup_path = Some(dst_bin);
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

    fn apply(&mut self, intent: Intent, shell: &mut CoreShell) {
        match intent {
            Intent::Tone3000(r) => self.tone3000.request(r),
            Intent::OpenInstaTone { slot, unit } => {
                let d = &mut self.ui.instatone;
                // A result for another block: its Next would load there, not here.
                if self.tone3000.busy.is_none() && self.tone3000.insta.as_ref().is_some_and(|i| (i.slot, i.unit) != (slot, unit & 1)) {
                    self.tone3000.insta = None;
                }
                d.open = true;
                d.focus = true;
                // A fresh box: typing must not add to the last search.
                d.query.clear();
                d.slot = slot;
                d.unit = unit & 1;
                // A note from an earlier search would read as this one's.
                if self.tone3000.busy.is_none() {
                    self.tone3000.error = None;
                    self.tone3000.info = None;
                }
            }
            Intent::MidiReconnect => match self.midi.as_mut() {
                Some(m) => m.rescan(),
                None => self.connect_midi(),
            },
            Intent::MidiShowController(shown) => {
                if let Some(m) = self.midi.as_mut() {
                    m.show(shown);
                }
            }
            Intent::BluetoothStart => {
                if let Some(m) = self.midi.as_mut() {
                    m.start_bluetooth();
                }
            }
            Intent::OpenBluetooth => {
                self.ui.chrome.bluetooth_open = true;
                if let Some(m) = self.midi.as_mut() {
                    m.start_bluetooth();
                }
            }
            Intent::MidiLearn(t) => {
                // Only the pedal's map (the wired controller's) has to fit the pedal's table.
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for(router, &t, self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some(t);
                } else {
                    self.edit_midi(|r| r.learn(t));
                }
            }
            Intent::MidiLearnHold(t) => {
                // Only the pedal's map (the wired controller's) has to fit the pedal's table.
                let router = self.midi.as_ref().filter(|m| m.shows_pedal_map()).map(MidiSurface::router);
                if self.tonex.is_connected() && views::midi_menu::pedal_full_for(router, &t, self.tonex.pedal_fw()) {
                    self.ui.midi_full_prompt = Some(t);
                } else {
                    self.edit_midi(|r| r.learn_hold(t));
                }
            }
            Intent::MidiLearnAnyway(t) => self.edit_midi(|r| r.learn(t)),
            Intent::MidiCancelLearn => self.edit_midi(|r| r.cancel_learn()),
            Intent::MidiResolveLearn(c) => {
                self.edit_midi(|r| r.resolve_learn(c));
                if let Some(note) = self.midi.as_mut().and_then(MidiSurface::take_learn_notice) {
                    shell.notice = Some(note);
                }
            }
            Intent::MidiForget(t) => self.edit_midi(|r| r.forget(&t)),
            Intent::MidiAssignOpen(t) => {
                let router = self.ui.demo_midi.as_ref().or(self.midi.as_ref().map(MidiSurface::router));
                let fw = self.tonex.pedal_fw();
                self.ui.manual_midi = router.map(|r| views::midi_menu::manual_dialog_for(t, r.map(), fw));
            }
            Intent::MidiAssign { target, control, by_value, press, replace: false } => {
                self.edit_midi(|r| r.assign(control, target, by_value, press))
            }
            Intent::MidiAssign { target, control, by_value, press, replace: true } => {
                self.edit_midi(|r| r.assign_replacing(control, target, by_value, press))
            }
            Intent::MidiSetPress(t, p) => self.edit_midi(|r| r.set_press(&t, p)),
            Intent::ControllerDisplays => self.ui.displays_open = true,
            Intent::MidiQuickSetup { setup, channel } => {
                let mut said = None;
                self.edit_midi(|r| {
                    said = Some(pod_midi::quick_setup::apply(r, setup, channel, views::midi_menu::describe).message);
                });
                shell.notice = said;
            }
            Intent::MidiClear => self.edit_midi(|r| r.clear()),
            Intent::MidiSetLight(t, l) => self.edit_midi(|r| r.set_light(&t, l)),
            Intent::MidiSetByValue(t, on) => self.edit_midi(|r| r.set_by_value(&t, on)),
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
                let fullscreen = if on {
                    self.ui.was_fullscreen = self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    true
                } else {
                    self.ui.was_fullscreen
                };
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
            }
            Intent::Tonex(crate::tonex::TonexIntent::BrowseTone3000 { slot, nam_unit }) => {
                self.ui.tone3000.open = true;
                self.ui.tone3000.tonex_target_slot = Some(slot);
                self.ui.tone3000.tonex_target_nam_unit = nam_unit & 1;
                self.tone3000
                    .request(crate::tone3000::Request::SetFilter(pod_tone3000::Filter {
                        format: pod_tone3000::Format::Nam,
                        a2: true,
                    }));
                self.tone3000.rescan();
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
                self.fw_boot.confirm_install = false;
                self.fw_boot.confirm_restore = false;
                let was_connected = self.tonex.is_connected();
                if was_connected && !self.tonex.can_reboot_to_sdp() {
                    let ver = self.tonex.fw_version_label().unwrap_or_else(|| "OpenRig".into());
                    self.fw_boot.fail(format!(
                        "The installed {ver} can't switch the pedal to SDP mode by itself (v1.2.16 and later can). Unplug USB-C, press and hold the stomp footswitch, plug USB-C back in, release the footswitch once the ALT light turns blue, then click Step 1 again."
                    ));
                } else {
                    self.tonex.create_auto_backup("pre-fw-boot");
                    if was_connected {
                        self.tonex.apply(crate::tonex::TonexIntent::RebootToSdp);
                    }
                    self.fw_boot.start_ram_boot(self.ctx.clone(), was_connected);
                }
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
            Intent::FirmwareShowBackupFile(path) => {
                if let Err(e) = openrig_core::store::show_in_folder(&path) {
                    self.fw_boot.backup_notice = Some(format!("Couldn't show the backup file: {e}"));
                }
            }
            Intent::FirmwareExportBackupCopy => {
                self.fw_boot.refresh_backup_status();
                if let Some(src) = self.fw_boot.verified_backup_path.clone() {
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
                match self.fw_boot.verified_backup_path.as_ref() {
                    Some(path) => match crate::flash_ops::validate_stock_backup_file(path) {
                        Ok(_) => {
                            let _ = self.tonex.start_install_openrig();
                        }
                        Err(reason) => self.fw_boot.backup_notice = Some(reason),
                    },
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
                if let Some(bin_path) = self.fw_boot.verified_backup_path.clone() {
                    match crate::flash_ops::validate_stock_backup_file(&bin_path) {
                        Ok(_) => {
                            let _ = self.tonex.start_restore_stock(bin_path);
                        }
                        Err(reason) => self.fw_boot.backup_notice = Some(reason),
                    }
                } else {
                    self.fw_boot.backup_notice =
                        Some("No verified stock backup found to restore.".into());
                }
            }
            Intent::FirmwareCancelFlashOp => {
                self.tonex.cancel_flash_op();
            }
        }
    }
}

/// Runs a controller's or key's action on the pedal. Previous / next preset step the way the
/// footswitch does (Stage view's order), which only the views know.
fn run_control_action(tonex: &mut crate::tonex::TonexManager, action: pod_midi::router::TonexAction) {
    match action {
        pod_midi::router::TonexAction::StepPreset { forward } => {
            if let Some(slot) = views::stage::preset_step(tonex, forward) {
                tonex.apply(crate::tonex::TonexIntent::SelectSlot(slot));
            }
        }
        a => tonex.apply_midi_action(a),
    }
}

/// A downloaded InstaTone capture and where it goes.
struct InstaLoad {
    slot: u8,
    unit: u8,
    path: String,
    tone: pod_tone3000::Tone,
    /// Its note for the preset ([`crate::tone3000::insta_note`]).
    note: String,
}
