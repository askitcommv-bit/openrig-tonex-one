//! Deterministic screenshot scene hook activated ONLY when `OPENRIG_SHOT` is set.
//! Completely inert during normal OpenRig use (zero runtime cost, zero disk writes).
//! Scenes show demo data only: `main` points the data folder at an empty one first, so nothing the
//! user saved (setlists, NAM files, key and MIDI maps) can appear in a screenshot.

use crate::flash_backup::StockBackupJob;
use crate::intent::UiState;
use crate::key_map::KeyMap;
use crate::sdp::FirmwareBootState;
use crate::tonex_audio::AudioEndpoint;
use crate::tonex::{DuplicateDraft, TonexIntent, TonexManager, TonexSelection};
use openrig_core::support::Support;
use openrig_core::updater::{ReleaseInfo, UpdateStatus, Updater};
use eframe::egui;
use pod_midi::map::{Control, MidiMap, Target};
use pod_midi::router::Router;
use pod_midi::tonex::{
    fx_encode_model, FX_ACOUSTIC, FX_CAB1, FX_CAB2, FX_DELAY, FX_DRIVE, FX_DRIVE2, FX_FEEDBACK, FX_FILTER, FX_FREEZE, FX_MOD2, FX_NAM1, FX_NAM2,
    FX_PITCH, FX_REVERB, LANE_A, LANE_B,
};
use pod_tone3000::api::{Provenance, User};
use pod_tone3000::{Format, Tone};
use std::path::{Path, PathBuf};

/// The stand-in MIDI controller's name in scenes that show MIDI mappings.
pub const DEMO_MIDI_NAME: &str = "MIDI Controller";

/// Returns the active screenshot scene name if `OPENRIG_SHOT` is set and non-empty.
pub fn active_scene() -> Option<String> {
    std::env::var("OPENRIG_SHOT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Optional `WIDTHxHEIGHT` override via `OPENRIG_SHOT_SIZE` (e.g. `1600x1000`).
pub fn viewport_size_override() -> Option<[f32; 2]> {
    let raw = std::env::var("OPENRIG_SHOT_SIZE").ok()?;
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let w: f32 = w.parse().ok()?;
    let h: f32 = h.parse().ok()?;
    (w >= 320.0 && h >= 320.0).then_some([w, h])
}

/// Strips directory prefixes from any saved file paths so screenshots never leak a Windows username.
fn sanitize_paths(tonex: &mut TonexManager) {
    let clean = |opt: &mut Option<String>, folder: &str| {
        if let Some(p) = opt.as_mut() {
            let name = Path::new(p.as_str())
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("capture.nam");
            *p = format!("{folder}/{name}");
        }
    };
    for sl in &mut tonex.setlists {
        for slot in &mut sl.slots {
            clean(&mut slot.capture_path, "Captures");
            clean(&mut slot.nam2_capture_path, "Captures");
            clean(&mut slot.cab1_ir_path, "IRs");
            clean(&mut slot.cab2_ir_path, "IRs");
        }
    }
    tonex.di_looper.saved_riffs.retain(|_| false);
}

fn ensure_connected_visuals(tonex: &mut TonexManager) {
    if !tonex.is_connected() {
        tonex.demo_connected = true;
        tonex.valid_mask = 0xFFFF;
        tonex.cpu_pct = 54;
        tonex.status = Some("Connected to ToneX One".into());
    }
    if tonex
        .status
        .as_deref()
        .is_some_and(|s| s.contains("disconnected") || s.contains("waiting to reconnect"))
    {
        tonex.status = Some("Connected to ToneX One".into());
    }
    tonex.fw_ver = Some(crate::sdp::BUNDLED_FW_VER);
    tonex.fs_opts_supported = true;
}

/// Applies the requested `OPENRIG_SHOT` scene once at startup (purely in memory).
#[allow(clippy::too_many_arguments)]
pub fn apply(
    scene: &str,
    ctx: &egui::Context,
    tonex: &mut TonexManager,
    fw_boot: &mut FirmwareBootState,
    updater: &mut Updater,
    support: &mut Support,
    tone3000: &mut openrig_tone3000::Browser,
    key_map: &mut KeyMap,
    ui: &mut UiState,
) {
    sanitize_paths(tonex);

    // Always showcase the clean renamed "Showcase" setlist purely in memory (zero disk writes),
    // so screenshots never pick up older user-saved setlist names from disk.
    let fresh = crate::tonex_artists::showcase_setlist();
    let idx = if let Some(existing) = tonex
        .setlists
        .iter()
        .position(|s| s.name.eq_ignore_ascii_case(crate::tonex_artists::SHOWCASE_SETLIST_NAME))
    {
        tonex.setlists[existing] = fresh;
        existing
    } else {
        tonex.setlists.push(fresh);
        tonex.setlists.len() - 1
    };
    tonex.active_setlist = idx;
    tonex.demo_load_slot(0);
    // The showcase setlist is the one on the pedal: no "Push to Pedal" card, "On pedal" in the list.
    tonex.pedal_setlist = crate::tonex::PedalSetlist::Known(idx);

    // `OPENRIG_SHOT_PANE`: the phone pane (`presets`, `chain`, `edit`), the tablet's setlist
    // drawer (`drawer`), the touch "more" sheet (`more`), the Controllers panel (`controllers`)
    // or the Stage view (`stage`).
    if let Ok(pane) = std::env::var("OPENRIG_SHOT_PANE") {
        match pane.trim() {
            "more" => ui.chrome.more_open = true,
            "controllers" => ui.chrome.controllers_open = true,
            "drawer" => ui.chrome.presets_drawer = true,
            "stage" => ui.stage_view = true,
            name => {
                if let Some(p) = crate::views::panes::Pane::from_name(name) {
                    ui.chrome.pane = p;
                }
            }
        }
    }

    // Default: hide welcome card so non-welcome scenes stay clean.
    support.set_demo_state(true, false, None, false, false);
    // `offline-cpu`: no pedal, so the top bar shows the CPU estimate (r/tonex #114)
    if !matches!(scene.as_ref(), "offline-cpu" | "fw-loader" | "fw-stock") {
        ensure_connected_visuals(tonex);
    }

    match scene {
        "hero" => {
            tonex.selected_node = TonexSelection::Block(FX_NAM1);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "eq-graphic" => {
            use openrig_core::views::eq_panel::{db_to_gain_cc, MultiBandEqCfg};
            tonex.fx[pod_midi::tonex::FX_EQ].enabled = true;
            tonex.fx[pod_midi::tonex::FX_EQ].model = 5; // 10-Band Graphic
            let mut eq = MultiBandEqCfg::default_10band();
            for (i, db) in [-2.5_f32, 3.0, 1.5, -1.0, -3.5, 0.5, 2.5, 4.0, 2.0, -1.5].iter().enumerate() {
                eq.bands[i].gain_cc = db_to_gain_cc(*db);
            }
            tonex.eq_ext = eq.into();
            tonex.selected_node = TonexSelection::Block(pod_midi::tonex::FX_EQ);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "eq-parametric" => {
            use openrig_core::views::eq_panel::{db_to_gain_cc, MultiBandEqCfg, EQ_FLAG_HIGH_SHELF, EQ_FLAG_LOW_SHELF, EQ_FLAG_VALID};
            tonex.fx[pod_midi::tonex::FX_EQ].enabled = true;
            tonex.fx[pod_midi::tonex::FX_EQ].model = 6; // 10-Band Parametric
            let mut eq = MultiBandEqCfg::default_10band();
            eq.flags = EQ_FLAG_VALID | EQ_FLAG_LOW_SHELF | EQ_FLAG_HIGH_SHELF;
            eq.bands[0].gain_cc = db_to_gain_cc(-4.0);
            eq.bands[2].gain_cc = db_to_gain_cc(3.0);
            eq.bands[4].gain_cc = db_to_gain_cc(-4.5);
            eq.bands[7].gain_cc = db_to_gain_cc(4.0);
            eq.bands[9].gain_cc = db_to_gain_cc(2.5);
            tonex.eq_ext = eq.into();
            tonex.selected_node = TonexSelection::Block(pod_midi::tonex::FX_EQ);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "library" => {
            tonex.apply(TonexIntent::SelectSlot(2));
            tonex.selected_node = TonexSelection::Block(FX_NAM1);
            tonex.inspector_filter = crate::tonex::InspectorFilter::ActiveOnly;
        }
        "welcome" => {
            support.set_demo_state(false, false, None, false, false);
        }
        "support-empty" => {
            support.set_demo_state(true, true, None, false, false);
        }
        "updater-uptodate" => {
            updater.set_demo_status(
                true,
                UpdateStatus::UpToDate {
                    checked_at: "14:20".into(),
                    note: None,
                },
            );
        }
        "updater-available" => {
            updater.set_demo_status(
                true,
                UpdateStatus::Available(ReleaseInfo {
                    tag: "v1.3.0".into(),
                    version: (1, 3, 0),
                    notes: "### Highlights\n- New Stereo Tape Echo & Shimmer Reverb voicings\n- Faster USB MIDI preset sync and lower DSP CPU usage\n- Support OpenRig modal with live supporters' shout-outs".into(),
                    html_url: "https://github.com/askitcommv-bit/openrig-tonex-one/releases/tag/v1.3.0".into(),
                    asset_name: "OpenRig-for-ToneX-One-v1.3.0.exe".into(),
                    asset_url: "https://github.com/askitcommv-bit/openrig-tonex-one/releases/download/v1.3.0/OpenRig-for-ToneX-One-v1.3.0.exe".into(),
                    asset_size: 4_850_000,
                    sha256_url: Some("https://github.com/askitcommv-bit/openrig-tonex-one/releases/download/v1.3.0/OpenRig-for-ToneX-One-v1.3.0.exe.sha256".into()),
                }),
            );
        }
        "cpu-warn" => {
            tonex.cpu_pct = 94;
            tonex.cpu_warn_popup = true;
            if tonex.audio_mode.is_none() {
                tonex.audio_mode = Some(pod_midi::tonex::DspAudioModeReport {
                    mode: pod_midi::tonex::DspAudioMode::LowLatency,
                    block_size: 12,
                    codec_osr: 4,
                    tx_target_frames: 48,
                    supported_mask: 0x03,
                    saved: Some(0),
                });
            }
        }
        "duplicate" => {
            tonex.dup_modal = Some(DuplicateDraft {
                src_slot: tonex.selected_slot,
                to: openrig_core::rig::DuplicateTo {
                    name: "Lead Solo Boost".into(),
                    set_list: tonex.active_setlist,
                    filter: String::new(),
                },
            });
        }
        "swap" => tonex.apply(crate::tonex::TonexIntent::OpenSwapModal(tonex.selected_slot)),
        "restore-backup" => restore_backup(tonex),
        "save-here" => tonex.save_here_prompt = Some(6),
        "fw-step1" => {
            fw_boot.open = true;
            fw_boot.sdp_present = true;
            fw_boot.verified_backups.clear();
        }
        "fw-step2" => {
            fw_boot.open = true;
            fw_boot.verified_backups.clear();
            tonex.backup_job = Some(StockBackupJob::demo_running(
                0.62,
                "Backing up QSPI Flash · 16 MB · 62%",
                "10,158 / 16,384 KB · 310 KB/s · ~20s left",
            ));
        }
        "fw-step2-weak" => {
            fw_boot.open = true;
            fw_boot.verified_backups.clear();
            tonex.backup_job = Some(StockBackupJob::demo_status(crate::flash_backup::BackupStatus::NeedsOk {
                path: PathBuf::from("backups/tonex_one_stock_EF4018_16MB_3a91c07e.bin"),
                notes: vec![
                    "0x002748C4 bit 6: saved 0 (4 of 17 reads gave 1)".into(),
                    "0x002748C8 bit 3: saved 0 (6 of 17 reads gave 1)".into(),
                    "0x002748D0 bit 1: saved 1 (13 of 17 reads gave 1)".into(),
                    "0x002748F4 bit 5: saved 0 (2 of 17 reads gave 1)".into(),
                    "0x002748F4 bit 7: saved 0 (1 of 17 reads gave 1)".into(),
                ],
            }));
        }
        "fw-step3" => {
            fw_boot.open = true;
            fw_boot.verified_backups.insert(
                pod_midi::tonex::Board::ToneXOne,
                PathBuf::from("backups/tonex_one_stock_backup_verified.bin"),
            );
        }
        "fw-ram" => {
            fw_boot.open = true;
            fw_ram(tonex);
        }
        // Loader mode with no pedal connected: the "which pedal?" picker, ToneX Pedal picked.
        "fw-loader" => {
            fw_boot.open = true;
            fw_boot.sdp_present = true;
            fw_boot.loader_board = pod_midi::tonex::Board::ToneXPedal;
        }
        // A TONEX Pedal still on IK's firmware: one-click boot, no "which pedal?" picker.
        "fw-stock" => {
            fw_boot.open = true;
            fw_boot.stock = tonex_sdp::stock::STOCK_PEDALS.first();
            fw_boot.loader_board = pod_midi::tonex::Board::ToneXPedal;
        }
        // The full-size TONEX Pedal running its test build from RAM (pinned in `maintain`).
        "fw-pedal" => {
            fw_boot.open = true;
            fw_pedal(tonex);
        }
        // The same with its verified stock backup: Step 3 (install) unlocked; "-confirm" opens it.
        "fw-pedal-install" | "fw-pedal-confirm" => {
            fw_boot.confirm_install = scene == "fw-pedal-confirm";
            fw_boot.open = true;
            fw_boot.verified_backups.insert(
                pod_midi::tonex::Board::ToneXPedal,
                PathBuf::from("backups/tonex_pedal_stock_EF7018_16MB_5c2e91a4.bin"),
            );
            fw_pedal(tonex);
        }
        "fw-clickwrap" => {
            fw_boot.open = true;
            fw_boot.verified_backups.insert(
                pod_midi::tonex::Board::ToneXOne,
                PathBuf::from("backups/tonex_one_stock_backup_verified.bin"),
            );
            fw_boot.confirm_install = true;
            fw_boot.risk_accepted = false;
        }
        "footswitch-cycle" => footswitch_cycle(tonex),
        "footswitch-options-pedal" => footswitch_options_pedal(tonex),
        "footswitch-options-bank" => footswitch_options_bank(tonex),
        "footswitch-options-first" => footswitch_options_first(tonex),
        "cycle-preset-alt" => cycle_preset_alt(tonex),
        "pedalboard" => pedalboard(tonex),
        "pedal-lock" => pedal_lock(tonex),
        "fx-limit" => fx_limit(tonex),
        "looper" => looper(tonex),
        "looper-old-fw" => looper_old_fw(tonex),
        "tempo-sync" => tempo_sync(tonex, None),
        "tempo-sync-old-fw" => tempo_sync(tonex, Some((1, 3, 51))),
        "tuner" => {
            tonex.tuner_active = true;
            tonex.tuner_locked = true;
            tonex.tuner_note = 40; // E2
            tonex.tuner_cents = 2;
        }
        // "tone3000-list": the results alone (a phone shows the tone over the list).
        // "tone3000-local": "On this computer", with stars, the file the slot holds and one the
        // pedal can't play.
        // "tone3000-creators": words a creator's name has too, the creators offered above the
        // results. "tone3000-by-creator": narrowed to one creator.
        "tone3000" | "tone3000-list" | "tone3000-local" | "tone3000-creators" | "tone3000-by-creator" => {
            ui.tone3000.open_for(Format::Nam, openrig_tone3000::Placement { slot: tonex.selected_slot as usize, unit: 0 });
            ui.tone3000.query = "jcm800".into();
            ui.tone3000.gears = vec![pod_tone3000::Gear::FullRig];
            ui.tone3000.advance = true;
            ui.tone3000.last_loaded = Some("Loaded “Plexi Lead 1968 - Bright Cranked” into 02 · Plexi Lead · NAM 1".into());
            tone3000.key = Some("t3k_pub_demo".into());
            tone3000.signed_in = true;
            tone3000.replace_local(demo_downloads());
            let mut tones = vec![
                    Tone {
                        id: 1001,
                        title: "1983 Marshall JCM800 2203 — Crunch & Lead (A2-Lite)".into(),
                        description: Some("Captured direct through reactive load with EL34 power stage.".into()),
                        gear: Some("amp-cab".into()),
                        format: Some("nam".into()),
                        license: Some("CC-BY-4.0".into()),
                        user: Some(User {
                            username: "StudioCaptures".into(),
                            display_name: None,
                            url: None,
                        }),
                        url: Some("https://www.tone3000.com/tones/1001".into()),
                        downloads_count: Some(3420),
                        favorites_count: Some(815),
                    },
                    Tone {
                        id: 1002,
                        title: "Friedman BE-100 Deluxe — Tight Rhythm (A2-Lite)".into(),
                        description: Some("Punchy hot-rodded British high-gain capture.".into()),
                        gear: Some("amp".into()),
                        format: Some("nam".into()),
                        license: Some("CC-BY-4.0".into()),
                        user: Some(User {
                            username: "ToneLabAudio".into(),
                            display_name: None,
                            url: None,
                        }),
                        url: Some("https://www.tone3000.com/tones/1002".into()),
                        downloads_count: Some(2190),
                        favorites_count: Some(612),
                    },
                    Tone {
                        id: 1003,
                        title: "Fender '65 Twin Reverb — Edge of Breakup (A2-Lite)".into(),
                        description: Some("Sparkling clean headroom for pedal platforms.".into()),
                        gear: Some("amp-cab".into()),
                        format: Some("nam".into()),
                        license: Some("CC0-1.0".into()),
                        user: Some(User {
                            username: "VintageVault".into(),
                            display_name: None,
                            url: None,
                        }),
                        url: Some("https://www.tone3000.com/tones/1003".into()),
                        downloads_count: Some(1845),
                        favorites_count: Some(490),
                    },
            ];
            let model = |id: u64, name: &str, arch: u64| pod_tone3000::Model {
                id,
                name: name.into(),
                tone_id: 1001,
                architecture_version: arch.into(),
                size: "lite".into(),
                ..Default::default()
            };
            let models = vec![
                model(10011, "JCM800 Gain 3 - Crunch.nam", 2),
                model(10012, "JCM800 Gain 6 - Rhythm.nam", 2),
                model(10013, "JCM800 Gain 9 - Lead.nam", 2),
                model(10014, "JCM800 Gain 6 - Rhythm (A1 standard).nam", 1),
            ];
            if scene == "tone3000" {
                // The slot plays one of the open tone's files: its row shows "Loaded".
                let slot = tonex.selected_slot as usize;
                tonex.presets_mut()[slot].capture_path = Some(PathBuf::from("TONE3000").join("JCM800 Gain 6 - Rhythm.nam").to_string_lossy().into_owned());
            }
            if scene != "tone3000-list" {
                tone3000.opened = Some((tones[0].clone(), models));
            }
            let creator = |name: &str, tones: u64| openrig_tone3000::Creator {
                user: User { username: name.into(), display_name: None, url: None },
                tones_count: Some(tones),
            };
            if scene == "tone3000-creators" {
                ui.tone3000.query = "studio".into();
                tone3000.creators = vec![creator("StudioCaptures", 213), creator("HomeStudioTones", 12)];
            }
            let mut search = ui.tone3000.search();
            let mut total = 48;
            if scene == "tone3000-by-creator" {
                ui.tone3000.query.clear();
                search = openrig_tone3000::Search { query: String::new(), creator: Some(creator("StudioCaptures", 213).user), ..search };
                total = 213;
                for t in &mut tones {
                    t.user.clone_from(&search.creator);
                }
            }
            tone3000.search = Some(openrig_tone3000::Listing {
                source: openrig_tone3000::Source::Search(search),
                total,
                total_pages: 2,
                page: 1,
                tones,
            });
            if scene == "tone3000-local" {
                ui.tone3000.tab = openrig_tone3000::Tab::Local;
                let slot = tonex.selected_slot as usize;
                tonex.presets_mut()[slot].capture_path = Some(PathBuf::from("TONE3000").join("Plexi Lead 1968 - Bright Cranked.nam").to_string_lossy().into_owned());
                tone3000.replace_stars(["BE-100 Tight Rhythm.nam", "Plexi Lead 1968 - Bright Cranked.nam"].map(|f| PathBuf::from("TONE3000").join(f)));
            }
        }
        // A/B Compare on, listening to B (the toolbar's "B · Ref ×").
        "ab-compare" => {
            tonex.apply(crate::tonex::TonexIntent::ToggleAbCompare);
            tonex.apply(crate::tonex::TonexIntent::ToggleAbCompare);
        }
        "di-looper" => {
            tonex.selected_node = TonexSelection::Input;
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            tonex.di_looper.set_demo_playing("Blues_Riff_112bpm.wav");
        }
        "midi-menu" => {
            tonex.selected_node = TonexSelection::Block(FX_DRIVE);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            key_map.start_learn(Target::TonexToggleBlock { block: FX_DRIVE });
        }
        "fx-favorites" => {
            tonex.fx[FX_DELAY].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_DELAY);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "dual-mic" => {
            tonex.fx[FX_CAB1].enabled = true;
            tonex.cab_mics[0].mic1_type = 0; // SM57
            tonex.cab_mics[0].mic2_type = 2; // Royer R-121
            tonex.cab_mics[0].mic_blend = 58;
            tonex.cab_mics[0].room_mix = 34;
            tonex.selected_node = TonexSelection::Block(FX_CAB1);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "controllers" => {
            // The Controllers panel with a controller and a few mappings (Gear Forum, v1.5.12).
            let mut map = MidiMap::default();
            map.assign(Control::Cc { channel: 0, cc: 20 }, Target::TonexTuner);
            map.assign(Control::Cc { channel: 0, cc: 21 }, Target::TonexFxParam { block: FX_DRIVE, pidx: 0 });
            map.assign(Control::Note { channel: 0, note: 36 }, Target::TonexToggleBlock { block: FX_DRIVE });
            map.assign(Control::Note { channel: 0, note: 37 }, Target::TonexBypass);
            ui.demo_midi = Some(Router::new(map));
            ui.chrome.controllers_open = true;
        }
        "midi-learn" => {
            tonex.fx[FX_DRIVE].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_DRIVE);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            let mut map = MidiMap::default();
            map.assign(Control::Cc { channel: 0, cc: 21 }, Target::TonexFxParam { block: FX_DRIVE, pidx: 0 });
            map.assign(Control::Note { channel: 0, note: 36 }, Target::TonexToggleBlock { block: FX_DRIVE });
            ui.demo_midi = Some(Router::new(map));
            crate::views::midi_menu::show_menu_open_for(ctx, Target::TonexFxParam { block: FX_DRIVE, pidx: 1 });
        }
        "level-midi" | "level-midi-list" => {
            // v1.6.1: an expression pedal on a Delay's Output Level and wet cut, a knob on its Ducking.
            use pod_midi::tonex_extras::{EXTRA_DUCKING, EXTRA_HIGH_CUT, EXTRA_OUTPUT_LEVEL};
            tonex.fx[FX_DELAY].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_DELAY);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            let mut map = MidiMap::default();
            for (cc, idx) in [(11, EXTRA_OUTPUT_LEVEL), (11, EXTRA_HIGH_CUT), (22, EXTRA_DUCKING)] {
                map.assign(Control::Cc { channel: 0, cc }, Target::TonexFxExtra { block: FX_DELAY, idx });
            }
            ui.demo_midi = Some(Router::new(map));
            if scene == "level-midi" {
                crate::views::midi_menu::show_menu_open_for(ctx, Target::TonexFxExtra { block: FX_DELAY, idx: EXTRA_OUTPUT_LEVEL });
            } else {
                ui.chrome.controllers_open = true;
            }
        }
        "type-midi" => {
            // v1.4.87: right-click a type for its own key / MIDI button (Plate on CC 30, Spring on F5).
            tonex.fx[FX_REVERB].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_REVERB);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            let mut map = MidiMap::default();
            map.assign(Control::Cc { channel: 0, cc: 30 }, Target::TonexSetBlockType { block: FX_REVERB, model: 1 });
            map.assign(Control::Cc { channel: 0, cc: 31 }, Target::TonexSetBlockType { block: FX_REVERB, model: 0 });
            ui.demo_midi = Some(Router::new(map));
            crate::views::midi_menu::show_menu_open_for(ctx, Target::TonexSetBlockType { block: FX_REVERB, model: 1 });
        }
        "midi-manual" => {
            tonex.fx[FX_DELAY].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_DELAY);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            let mut map = MidiMap::default();
            map.assign(Control::Pc { channel: 1, program: 0 }, Target::TonexPreset { slot: 0 });
            map.assign(Control::Cc { channel: 1, cc: 21 }, Target::TonexFxParam { block: FX_DELAY, pidx: 0 });
            let mut open = crate::views::midi_menu::manual_dialog_for(Target::TonexToggleBlock { block: FX_DELAY }, &map, pod_midi::tonex::PedalFw::CURRENT, Some(tonex.active_slot));
            open.dialog.value.number = 80;
            open.dialog.value.by_value = true;
            ui.demo_midi = Some(Router::new(map));
            ui.manual_midi = Some(open);
        }
        "midi-taphold" => {
            // One stomp button: tap = tap tempo, hold = tuner (the dialog open on the hold).
            let mut map = MidiMap::default();
            let stomp = Control::Cc { channel: 0, cc: 80 };
            map.assign_with(stomp, Target::TonexTapTempo, false, pod_midi::map::Press::Tap);
            map.assign_with(stomp, Target::TonexTuner, false, pod_midi::map::Press::Hold);
            map.assign(Control::Pc { channel: 0, program: 0 }, Target::TonexPreset { slot: 0 });
            let open = crate::views::midi_menu::manual_dialog_for(Target::TonexTuner, &map, pod_midi::tonex::PedalFw::CURRENT, Some(tonex.active_slot));
            ui.demo_midi = Some(Router::new(map));
            ui.manual_midi = Some(open);
        }
        "midi-shared" => {
            // Learn MIDI on a footswitch that already selects slot 1: replace, add or tap / hold?
            let mut map = MidiMap::default();
            let fs = Control::Cc { channel: 0, cc: 64 };
            map.assign(fs, Target::TonexPreset { slot: 0 });
            map.assign(Control::Cc { channel: 0, cc: 65 }, Target::TonexTuner);
            let mut r = Router::new(map);
            r.learn(Target::TonexPreset { slot: 1 });
            r.handle_tonex(pod_midi::Message::Cc { channel: 0, cc: 64, value: 127 }, true);
            ui.demo_midi = Some(r);
        }
        "midi-manual-shared" => {
            // Assign MIDI manually onto a message that already runs something: Replace or Add.
            tonex.fx[FX_DELAY].enabled = true;
            tonex.selected_node = TonexSelection::Block(FX_DELAY);
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            let mut map = MidiMap::default();
            map.assign(Control::Cc { channel: 0, cc: 64 }, Target::TonexPreset { slot: 0 });
            let mut open = crate::views::midi_menu::manual_dialog_for(Target::TonexToggleBlock { block: FX_DELAY }, &map, pod_midi::tonex::PedalFw::CURRENT, Some(tonex.active_slot));
            open.dialog.value.number = 64;
            ui.demo_midi = Some(Router::new(map));
            ui.manual_midi = Some(open);
        }
        "flow-active-only" => {
            // The signal flow with only the blocks that are on.
            openrig_core::ui_prefs::set_flow_active_only(ctx, "tonex", true);
            tonex.selected_node = TonexSelection::Block(FX_NAM1);
            tonex.inspector_filter = crate::tonex::InspectorFilter::ActiveOnly;
        }
        "controller-displays" => {
            ui.displays_open = true; // the app fills the window with demo outputs (in memory)
        }
        "split-merge" => {
            tonex.split.enabled = true;
            tonex.split.split_type = 1; // Crossover split
            tonex.split.xover_cc = 48;
            tonex.block_lane[FX_NAM1] = LANE_A;
            tonex.block_lane[FX_CAB1] = LANE_A;
            tonex.block_lane[FX_NAM2] = LANE_B;
            tonex.block_lane[FX_CAB2] = LANE_B;
            tonex.fx[FX_NAM1].enabled = true;
            tonex.fx[FX_CAB1].enabled = true;
            tonex.fx[FX_NAM2].enabled = true;
            tonex.fx[FX_CAB2].enabled = true;
            tonex.fx[FX_REVERB].enabled = true;
            tonex.selected_node = TonexSelection::Split;
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        "fx-output" => {
            tonex.selected_node = TonexSelection::Output;
            tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
        }
        _ => {
            if let Some(block) = scene_block(tonex, scene) {
                tonex.selected_node = TonexSelection::Block(block);
                tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            }
        }
    }
    use_demo_audio_devices(tonex);
    // A scene shows a preset as saved: its own settings carry no unsaved marks.
    tonex.demo_mark_saved();
    if scene == "type-unsaved" {
        unsaved_type_edits(tonex);
    }
}

/// v1.4.87: edits that aren't saved yet, by type. Plate's Wet Low Cut turned, then the reverb
/// switched to Hall and Hall's Low Cut turned too: Plate (left with an edit) and Hall (new, edited)
/// show red, and so does Hall's Low Cut with the saved value marked.
fn unsaved_type_edits(tonex: &mut TonexManager) {
    tonex.fx[FX_REVERB].enabled = true;
    tonex.fx_tone.rev_lo_cc = 70;
    tonex.demo_switch_type(FX_REVERB, fx_encode_model(FX_REVERB, FX_REVERB, 0));
    tonex.fx_tone.rev_lo_cc = 45;
    tonex.selected_node = TonexSelection::Block(FX_REVERB);
    tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
}

/// The PC audio lists show made-up devices, never this PC's (a headset's model name is
/// personal), with the mirror output set to the first so the Output panel reads naturally.
fn use_demo_audio_devices(tonex: &mut TonexManager) {
    fn dev(id: &str, name: &str, is_default: bool) -> AudioEndpoint {
        AudioEndpoint { id: id.into(), name: name.into(), is_default, likely_bluetooth: false }
    }
    tonex.output_devices = vec![
        dev("demo-out-1", "Headphones (USB Audio Interface)", true),
        dev("demo-out-2", "Speakers (Realtek(R) Audio)", false),
        dev("demo-out-3", "Speakers (ToneX One)", false),
    ];
    tonex.input_devices = vec![
        dev("demo-in-1", "Line In (USB Audio Interface)", true),
        dev("demo-in-2", "Microphone (Realtek(R) Audio)", false),
    ];
    tonex.audio.output_device_id = Some("demo-out-1".into());
    tonex.audio.input_device_id = None;
}

/// Files for the TONE3000 window's "On this computer" list (two of them from the scene's results).
fn demo_downloads() -> Vec<openrig_tone3000::Local> {
    let local = |file: &str, id: u64, model_id: u64, title: &str, creator: &str| openrig_tone3000::Local {
        path: PathBuf::from("TONE3000").join(file),
        kind: if file.ends_with(".wav") { openrig_tone3000::FileKind::Ir } else { openrig_tone3000::FileKind::Nam },
        modified: std::time::SystemTime::UNIX_EPOCH,
        unplayable: None,
        credit: Provenance {
            tone_id: id,
            model_id,
            title: title.into(),
            creator: creator.into(),
            license: Some("CC-BY-4.0".into()),
            url: format!("https://www.tone3000.com/tones/{id}"),
        },
    };
    vec![
        local("JCM800 Gain 6 - Rhythm.nam", 1001, 10012, "1983 Marshall JCM800 2203 — Crunch & Lead (A2-Lite)", "StudioCaptures"),
        local("BE-100 Tight Rhythm.nam", 1002, 10021, "Friedman BE-100 Deluxe — Tight Rhythm (A2-Lite)", "ToneLabAudio"),
        local("Plexi Lead 1968 - Bright Cranked.nam", 1004, 10040, "Plexi Lead 1968 - Bright Cranked (A2-Lite)", "StudioCaptures"),
        local("Boutique Clean - Edge of Breakup.nam", 1005, 10050, "Boutique Clean - Edge of Breakup (A2-Lite)", "VintageVault"),
        local("4x12 Greenback - SM57 Cap Edge.wav", 1006, 10060, "4x12 Greenback - SM57 Cap Edge (IR)", "CabLab"),
        openrig_tone3000::Local {
            unplayable: Some("Not an A2 capture: ToneX One plays NAM A2 (A2-Lite) captures".into()),
            ..local("Full Rig 5150 - Standard.nam", 1007, 10070, "Full Rig Peavey 5150 (standard NAM)", "jpisoutoftune")
        },
    ]
}

/// Sets up an `fx-<block>` or feature scene and returns the block it shows, or `None` for another scene.
fn scene_block(tonex: &mut TonexManager, scene: &str) -> Option<usize> {
    if let Some(block) = fx_scene_block(scene) {
        pin_fx_scene_block(tonex, block);
        return Some(block);
    }
    feature_scene(tonex, scene)
}

/// The feature scenes of askit.fun's product page (`fx-harmonizer`, `fx-4tap`, `fx-acoustic`,
/// `fx-freeze`, `fx-fuzz`, `fx-feedback`, `fx-cab-dual-ir`, `knob-drawer`): sets one up and returns the block to show on its
/// own, or `None` for another scene (and for `knob-drawer`, which shows no block). Also re-applied
/// each frame by [`maintain`].
fn feature_scene(tonex: &mut TonexManager, scene: &str) -> Option<usize> {
    use openrig_core::views::eq_panel::CutSlope;
    let block = match scene {
        "fx-nam" => {
            tonex.fx[FX_NAM1].model = 0; // NAM A2-Lite capture
            let slot = tonex.active_slot as usize;
            let p = &mut tonex.presets_mut()[slot];
            p.capture_path = Some("Captures/Plexi Lead 1968 - Bright Cranked.nam".into());
            p.nam1_meta_note = "Loudness -14.2 dB · Auto-Match -3.8 dB · Cal +12.0 dBu".into();
            FX_NAM1
        }
        "fx-harmonizer" => {
            tonex.fx[FX_PITCH].model = fx_encode_model(FX_PITCH, FX_PITCH, 6); // Intelligent Harmonizer
            tonex.fx[FX_PITCH].p = [104, 127, 73, 64]; // A, Pent Minor, +3rd, 50% (Dual)
            FX_PITCH
        }
        "fx-glide" => {
            tonex.fx[FX_PITCH].model = fx_encode_model(FX_PITCH, FX_PITCH, pod_midi::tonex::PITCH_GLIDE);
            tonex.fx[FX_PITCH].p = pod_midi::tonex::PITCH_GLIDE_DEFAULTS; // +1 Oct, 150 ms up, 300 ms down
            FX_PITCH
        }
        "fx-reverse" => {
            tonex.fx[FX_DELAY].model = pod_midi::tonex::DELAY_REVERSE;
            tonex.fx[FX_DELAY].p = [74, 30, 70, 90]; // ~400 ms, a little feedback
            FX_DELAY
        }
        "fx-twin-echo" | "fx-twin-echo-old-fw" => {
            tonex.fx[FX_DELAY].model = pod_midi::tonex::FX_MODEL_TWIN_ECHO;
            tonex.fx[FX_DELAY].p = [52, 64, 58, 48];
            tonex.v16_extras.fx_ext_p[FX_DELAY] = [0, 0, 60, 1]; // Rate never set, Saturation 47 %, 2/3
            if scene.ends_with("old-fw") {
                tonex.fw_ver = Some((1, 4, 15));
            }
            FX_DELAY
        }
        "fx-cloud" => {
            tonex.fx[FX_REVERB].model = 6; // Cloud
            tonex.fx[FX_REVERB].p = [90, 50, 60, 127];
            FX_REVERB
        }
        "fx-shimmer-plate" | "fx-shimmer-plate-old-fw" => {
            tonex.fx[FX_REVERB].model = 7; // Shimmer Plate
            tonex.fx[FX_REVERB].p = [100, 36, 52, 84];
            tonex.fx_tone.set_shimmer_interval(2); // +1 Oct & +5th
            if scene.ends_with("old-fw") {
                tonex.fw_ver = Some((1, 3, 70));
            }
            FX_REVERB
        }
        "fx-4tap" => {
            tonex.fx[FX_DELAY].model = 6; // 4-Tap Modulated
            tonex.fx[FX_DELAY].p = [70, 52, 58, 66]; // Time, Feedback, Mix, Mod Depth
            tonex.fx_tone.set_dly_kill_dry(true);
            tonex.fx_tone.dly_lo_cc = 60; // ~127 Hz
            tonex.fx_tone.dly_hi_cc = 88;
            // Own taps (v1.3.46): dotted eighth left, quarter right, a softer echo, the full Time centred
            let mut u = pod_midi::tonex::TonexMtapUnit::original(FX_DELAY as u8);
            for (i, (share, pan, lvl, fb)) in [(0.375, 18, 118, 127), (0.5, 110, 104, 90), (0.75, 30, 70, 40), (1.0, 64, 96, 127)].into_iter().enumerate() {
                u.taps[i] = pod_midi::tonex::TonexMtapTap { time: (share * pod_midi::tonex::MTAP_SYNC_ONE as f32) as u16, fb, pan, lvl };
            }
            tonex.mtap.set_for_block(FX_DELAY as u8, Some(u));
            FX_DELAY
        }
        "fx-acoustic" => {
            tonex.fx[FX_FILTER].model = fx_encode_model(FX_FILTER, FX_ACOUSTIC, 4); // 12-String Dread
            tonex.fx[FX_FILTER].p = [84, 76, 96, 64]; // Body, Tone, 12-String, Level
            FX_FILTER
        }
        "fx-fuzz" => {
            // Boost / Fuzz (v1.3.46): Fuzz Face germanium in the Drive slot, Input rolled back a little
            tonex.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_DRIVE2, 1);
            tonex.fx[FX_DRIVE].p = [110, 60, 62, 112]; // Fuzz, Bias, Volume, Input
            FX_DRIVE
        }
        "fx-feedback" => {
            // Feedbacker (v1.3.46): Octave, Auto, in the Drive slot ahead of the amp
            tonex.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_FEEDBACK, 1);
            tonex.fx[FX_DRIVE].p = [90, 50, 100, 40]; // Level, Onset, Sensitivity, Drift
            FX_DRIVE
        }
        "fx-freeze" => {
            tonex.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, 0); // Latch (Tap to Hold)
            tonex.fx[FX_MOD2].p = [85, 40, 72, 60]; // Pad Level 100%, Rise, Fall, Tone
            tonex.freeze_active = true;
            FX_MOD2
        }
        "fx-cab-dual-ir" => {
            tonex.fx[FX_CAB1].model = 0; // Custom .wav IR
            tonex.fx[FX_CAB1].p = [65, 72, 64, 0]; // Low Cut ~80 Hz, High Cut ~7 kHz, Level, Align
            let names = ["4x12 Vintage 30 - Dynamic Edge.wav", "4x12 Greenback - Ribbon Center.wav"];
            for (unit, name) in names.iter().enumerate() {
                tonex.live_cab_ir[unit] = Some(format!("IRs/{name}"));
                tonex.live_cab_ir_name[unit] = (*name).into();
            }
            tonex.live_cab1_ir_long = false;
            tonex.cab1_ir_ready = true;
            tonex.cab2_ir_ready = true;
            let mic = &mut tonex.cab_mics[0];
            mic.set_dual_ir_mix(true);
            mic.mic_blend = 52;
            mic.set_lo_slope(CutSlope::Db24.to_bits());
            mic.set_hi_slope(CutSlope::Db18.to_bits());
            FX_CAB1
        }
        "knob-drawer" => {
            tonex.show_knob_drawer = true;
            tonex.show_hardware_drawer = false;
            return None;
        }
        _ => return None,
    };
    tonex.fx[block].enabled = true;
    Some(block)
}

/// `fx-<block>` scenes (`fx-gate` … `fx-reverb`, `fx-amp`, `fx-cab`): one effect block switched ON and shown on its
/// own in the Focused view, as on askit.fun's Effects tabs. Returns that block, or `None` for any other scene.
fn fx_scene_block(scene: &str) -> Option<usize> {
    use pod_midi::tonex::{FX_COMP, FX_EQ, FX_FILTER, FX_GATE, FX_MOD, FX_MOD2, FX_PITCH};
    Some(match scene.strip_prefix("fx-")? {
        "gate" => FX_GATE,
        "comp" => FX_COMP,
        "pitch" => FX_PITCH,
        "filter" => FX_FILTER,
        "drive" => FX_DRIVE,
        "amp" => FX_NAM1,
        "cab" => FX_CAB1,
        "eq" => FX_EQ,
        "mod" => FX_MOD,
        "mod2" => FX_MOD2,
        "delay" => FX_DELAY,
        "reverb" => FX_REVERB,
        _ => return None,
    })
}

/// Switches an `fx-<block>` scene's block ON (the amp as a built-in head, JCM800, rather than a capture).
fn pin_fx_scene_block(tonex: &mut TonexManager, block: usize) {
    tonex.fx[block].enabled = true;
    if block == FX_NAM1 {
        tonex.fx[block].model = 7; // AMP_MODEL_JCM800
    }
}

/// "looper": the Looper drawer open with loop 1 playing, loop 2 recording (selected), loop 3 empty.
fn looper(tonex: &mut TonexManager) {
    tonex.show_looper_drawer = true;
    tonex.looper_sel = 1;
    tonex.looper_mem = 14;
    tonex.looper_restart = false;
    tonex.looper_loops = [(2, 110, 127, 42), (1, 127, 100, 18), (0, 127, 127, 0)];
    tonex.looper_tone = [[80, 64, 52], [64, 90, 64], [64, 64, 64]];
    tonex.looper_modes = Some([pod_midi::tonex::LOOP_MODE_REVERSE, 0, 0]); // loop 1 plays backwards
    tonex.looper_peaks = [0.55, 0.8, 0.0];
}

/// "tempo-sync": the Delay synced to a dotted eighth at 120 BPM. With `old_fw`, the pedal's
/// firmware predates tempo on the pedal, so the sync row says it needs OpenRig running.
fn tempo_sync(tonex: &mut TonexManager, old_fw: Option<(u8, u8, u8)>) {
    use pod_midi::tonex_tempo::TempoSubdiv;
    if old_fw.is_some() {
        tonex.fw_ver = old_fw;
    }
    tonex.fx[FX_DELAY].enabled = true;
    tonex.tempo.set(FX_DELAY, TempoSubdiv::Dotted8th);
    tonex.apply_tempo(false);
    tonex.selected_node = TonexSelection::Block(FX_DELAY);
    tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
}

/// "looper-old-fw": the Looper drawer on firmware without per-loop tone (v1.3.40), all loops
/// stopped together: a note stands in for Bass / Mid / Treble and the header offers "Start all".
fn looper_old_fw(tonex: &mut TonexManager) {
    looper(tonex);
    tonex.fw_ver = Some((1, 3, 40));
    tonex.looper_sel = 3;
    tonex.looper_restart = true;
    tonex.looper_loops = [(3, 110, 127, 42), (3, 127, 100, 18), (0, 127, 127, 0)];
    tonex.looper_peaks = [0.0; 3];
}

/// "fw-ram": the Firmware window while OpenRig runs from RAM over an installed OpenRig, with the
/// way back to it.
fn fw_pedal(tonex: &mut TonexManager) {
    tonex.fw_ver = Some(crate::sdp::TONEX_PEDAL_FW.ver);
    tonex.board = Some(pod_midi::tonex::Board::ToneXPedal);
    tonex.board_build = crate::sdp::TONEX_PEDAL_FW.board_build;
    tonex.board_variant = 1;
    tonex.fw_from_flash = Some(false);
}

fn fw_ram(tonex: &mut TonexManager) {
    tonex.fw_from_flash = Some(false);
    tonex.fw_installed = Some(pod_midi::tonex::InstalledFirmware::Different);
}

/// Re-applies volatile per-scene visual pins after `tonex.pump()` so live USB telemetry
/// from a connected ToneX One does not overwrite a screenshot scene's showcase state.
/// Only ever called when `OPENRIG_SHOT` is set.
pub fn maintain(tonex: &mut TonexManager) {
    let Some(scene) = active_scene() else { return };
    if !matches!(scene.as_ref(), "offline-cpu" | "fw-loader" | "fw-stock") {
        ensure_connected_visuals(tonex);
    }
    match scene.as_str() {
        "fw-pedal" | "fw-pedal-install" | "fw-pedal-confirm" => fw_pedal(tonex),
        "cpu-warn" => {
            tonex.cpu_pct = 94;
            tonex.cpu_warn_popup = true;
            if tonex.demo_connected && tonex.audio_mode.is_none() {
                tonex.audio_mode = Some(pod_midi::tonex::DspAudioModeReport {
                    mode: pod_midi::tonex::DspAudioMode::LowLatency,
                    block_size: 12,
                    codec_osr: 4,
                    tx_target_frames: 48,
                    supported_mask: 0x03,
                    saved: Some(0),
                });
            }
        }
        // The OUT card's USB audio and DSP audio mode rows: a live pedal's own report wins.
        "fx-output" if tonex.demo_connected => {
            if tonex.usb_audio.is_none() {
                tonex.usb_audio = Some(pod_midi::tonex::UsbAudioReport {
                    mode: pod_midi::tonex::UsbAudioMode::Uac2,
                    link: pod_midi::tonex::UsbLink::Uac2,
                    uac2_possible: true,
                    stats: Default::default(),
                });
            }
            if tonex.audio_mode.is_none() {
                tonex.audio_mode = Some(pod_midi::tonex::DspAudioModeReport {
                    mode: pod_midi::tonex::DspAudioMode::LowLatency,
                    block_size: 12,
                    codec_osr: 4,
                    tx_target_frames: 48,
                    supported_mask: 0x03,
                    saved: None,
                });
            }
        }
        "tuner" => {
            tonex.tuner_active = true;
            tonex.tuner_locked = true;
            tonex.tuner_note = 40; // E2
            tonex.tuner_cents = 2;
        }
        "footswitch-cycle" => footswitch_cycle(tonex),
        "footswitch-options-pedal" => footswitch_options_pedal(tonex),
        "footswitch-options-bank" => footswitch_options_bank(tonex),
        "footswitch-options-first" => footswitch_options_first(tonex),
        "cycle-preset-alt" => cycle_preset_alt(tonex),
        "pedalboard" => pedalboard(tonex),
        "pedal-lock" => pedal_lock(tonex),
        "fx-limit" => fx_limit(tonex),
        "looper" => looper(tonex),
        "looper-old-fw" => looper_old_fw(tonex),
        "tempo-sync-old-fw" => tonex.fw_ver = Some((1, 3, 51)),
        "fw-ram" => fw_ram(tonex),
        "fx-favorites" => {
            tonex.fx[FX_DELAY].enabled = true;
        }
        "dual-mic" => {
            tonex.fx[FX_CAB1].enabled = true;
            tonex.cab_mics[0].mic1_type = 0;
            tonex.cab_mics[0].mic2_type = 2;
            tonex.cab_mics[0].mic_blend = 58;
            tonex.cab_mics[0].room_mix = 34;
        }
        "split-merge" => {
            tonex.split.enabled = true;
            tonex.split.split_type = 1;
            tonex.split.xover_cc = 48;
            tonex.block_lane[FX_NAM1] = LANE_A;
            tonex.block_lane[FX_CAB1] = LANE_A;
            tonex.block_lane[FX_NAM2] = LANE_B;
            tonex.block_lane[FX_CAB2] = LANE_B;
            tonex.fx[FX_NAM1].enabled = true;
            tonex.fx[FX_CAB1].enabled = true;
            tonex.fx[FX_NAM2].enabled = true;
            tonex.fx[FX_CAB2].enabled = true;
            tonex.fx[FX_REVERB].enabled = true;
            tonex.selected_node = TonexSelection::Split;
        }
        "midi-learn" => {
            tonex.fx[FX_DRIVE].enabled = true;
        }
        _ => {
            scene_block(tonex, &scene);
        }
    }
}

/// "footswitch-cycle": the footswitch drawer open on a 5-step Extended Cycle (5 per bank, E = all four).
fn footswitch_cycle(tonex: &mut TonexManager) {
    tonex.show_hardware_drawer = true;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 2;
    tonex.ext_count = 5;
    tonex.ext_led_mode = 2;
    tonex.ext_bank_colors = [0, 1, 3, 4];
    tonex.ext_slots[..5].copy_from_slice(&[0, 1, 2, 3, 3]);
}

/// "footswitch-options-pedal": TONEX Pedal footswitch drawer showing Switch Trigger + Active Preset Switch.
fn footswitch_options_pedal(tonex: &mut TonexManager) {
    tonex.board = Some(pod_midi::tonex::Board::ToneXPedal);
    tonex.status = Some("Connected to ToneX Pedal".into());
    tonex.show_hardware_drawer = true;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 0;
    tonex.fs_opts_supported = true;
    tonex.fs_opts_cfg = pod_midi::tonex::TonexFsOptsCfg {
        trigger_mode: pod_midi::tonex::FS_TRIG_PRESS_CHORD,
        active_action: pod_midi::tonex::FS_ACTIVE_NO_BYPASS,
        ext_cycle_bank: pod_midi::tonex::FS_CYCLE_CUSTOM,
        ext_ctrl_mode: pod_midi::tonex::EXT_JACK_EXP_PEDAL,
    };
}

/// "footswitch-options-bank": ToneX One footswitch drawer in Extended Cycle -> Current Bank (15 slots) + Press (Instant).
fn footswitch_options_bank(tonex: &mut TonexManager) {
    tonex.board = Some(pod_midi::tonex::Board::ToneXOne);
    tonex.status = Some("Connected to ToneX One".into());
    tonex.show_hardware_drawer = true;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 2;
    tonex.ext_led_mode = 1;
    tonex.ext_bank_colors = [0, 2, 1, 3];
    tonex.active_slot = 1;
    tonex.selected_slot = 1;
    tonex.fs_opts_supported = true;
    tonex.fs_opts_cfg = pod_midi::tonex::TonexFsOptsCfg {
        trigger_mode: pod_midi::tonex::FS_TRIG_PRESS_INSTANT,
        active_action: pod_midi::tonex::FS_ACTIVE_BYPASS,
        ext_cycle_bank: pod_midi::tonex::FS_CYCLE_CURRENT_BANK,
        ext_ctrl_mode: pod_midi::tonex::EXT_JACK_EXP_PEDAL,
    };
}

/// "restore-backup": "Import Full Backup…" with a backup of this app's own setlists, one preset edited since.
fn restore_backup(tonex: &mut TonexManager) {
    let file = std::env::temp_dir().join("backup-2026-12-23.txbackup");
    if crate::tonex_bundle::export_full_backup(&file, tonex.build_full_backup_payload(false)).is_ok() {
        tonex.fx[FX_DELAY].p[2] ^= 32; // an edit that isn't saved yet
        tonex.apply(crate::tonex::TonexIntent::FilePicked(crate::tonex::PickedFile::ImportFullBackup(file.clone())));
    }
    let _ = std::fs::remove_file(file);
}

/// "footswitch-options-first": the same, through the first 4 slots of the bank only.
fn footswitch_options_first(tonex: &mut TonexManager) {
    footswitch_options_bank(tonex);
    tonex.fs_opts_cfg.ext_cycle_bank = 4;
}

/// "cycle-preset-alt": Extended Cycle in 3-light mode (firmware v1.3.46+): Bass / Mid / Treble
/// count the bank's steps in the bank colour, ALT keeps each preset's own colour.
fn cycle_preset_alt(tonex: &mut TonexManager) {
    tonex.show_hardware_drawer = true;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 2;
    tonex.ext_count = 8;
    tonex.ext_led_mode = 4;
    tonex.ext_bank_colors = [0, 1, 3, 4];
    tonex.ext_slots[..8].copy_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);
}

/// "pedalboard": the footswitch drawer in Pedalboard mode, focused on the 6th block in the chain,
/// each block showing the pedal lights that mark its place (firmware v1.3.45+).
fn pedalboard(tonex: &mut TonexManager) {
    tonex.show_hardware_drawer = true;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 4;
    tonex.pb_focus = tonex.chain_order[5];
    tonex.selected_node = TonexSelection::Block(tonex.pb_focus as usize);
    tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
}

/// "pedal-lock": the play bar's knob lock button with the pedal reporting it on (firmware v1.3.74+).
fn pedal_lock(tonex: &mut TonexManager) {
    tonex.show_hardware_drawer = false;
    tonex.show_knob_drawer = false;
    tonex.stomp_mode = 1;
    tonex.pedal_lock = pod_midi::tonex::PedalLock::Knobs;
    tonex.fw_ver = Some(pod_midi::tonex::KNOB_LOCK_FW);
}

/// "fx-limit": a preset with two delays (Delay and Mod 2 slots), and the message for a third.
fn fx_limit(tonex: &mut TonexManager) {
    use pod_midi::tonex::{fx_encode_model, FX_MOD2, FX_REVERB};
    tonex.fx[FX_DELAY].enabled = true;
    tonex.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_DELAY, 2);
    tonex.fx[FX_MOD2].enabled = true;
    tonex.fx[FX_DELAY].p[0] = 84; /* 301 ms */
    tonex.fx[FX_MOD2].p[0] = 19;  /* 99 ms: leaves the Delay slot up to ~334 ms */
    tonex.selected_node = crate::tonex::TonexSelection::Block(FX_DELAY);
    tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
    if std::env::var_os("OPENRIG_SHOT_NO_MODAL").is_none() && tonex.limit_prompt.is_none() {
        tonex.limit_prompt = tonex.fx_limit_reason(FX_REVERB, FX_DELAY, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pod_midi::tonex::{fx_effective_block, fx_sub_model};

    /// A manager on the showcase setlist with slot 01 loaded, as every scene starts.
    fn showcase() -> TonexManager {
        let mut t = TonexManager::new(egui::Context::default());
        t.setlists.push(crate::tonex_artists::showcase_setlist());
        t.active_setlist = t.setlists.len() - 1;
        t.demo_load_slot(0);
        t
    }

    #[test]
    fn scenes_start_on_slot_01_as_saved() {
        let t = showcase();
        let saved = &t.presets()[0];
        assert_eq!(t.active_slot, 0);
        assert_eq!(t.fx[FX_NAM1].model, saved.fx[FX_NAM1].model, "the flow shows slot 01, not what was live");
        assert!(!t.is_dirty() && t.unsaved_changes().is_none());
    }

    #[test]
    fn feature_scenes_show_the_effect_they_are_named_for() {
        for (scene, slot, effect, sub) in [
            ("fx-harmonizer", FX_PITCH, FX_PITCH, 6),
            ("fx-4tap", FX_DELAY, FX_DELAY, 6),
            ("fx-glide", FX_PITCH, FX_PITCH, 7),
            ("fx-reverse", FX_DELAY, FX_DELAY, 7),
            ("fx-twin-echo", FX_DELAY, FX_DELAY, pod_midi::tonex::DELAY_TWIN),
            ("fx-cloud", FX_REVERB, FX_REVERB, 6),
            ("fx-acoustic", FX_FILTER, FX_ACOUSTIC, 4),
            ("fx-freeze", FX_MOD2, FX_FREEZE, 0),
            ("fx-fuzz", FX_DRIVE, FX_DRIVE2, 1),
            ("fx-feedback", FX_DRIVE, FX_FEEDBACK, 1),
            ("fx-cab-dual-ir", FX_CAB1, FX_CAB1, 0),
        ] {
            let mut t = showcase();
            assert_eq!(feature_scene(&mut t, scene), Some(slot), "{scene}");
            let m = t.fx[slot].model;
            assert_eq!((fx_effective_block(slot, m), fx_sub_model(slot, m)), (effect, sub), "{scene}");
            assert!(t.fx[slot].enabled, "{scene}");
            t.demo_mark_saved();
            assert!(!t.is_dirty(), "{scene}: no unsaved marks");
        }
        let mut t = showcase();
        assert!(feature_scene(&mut t, "fx-4tap").is_some());
        assert!(t.fx_tone.dly_kill_dry() && t.fx_tone.dly_lo_cc > 0 && t.fx_tone.dly_hi_cc > 0);
        let mut t = showcase();
        assert!(feature_scene(&mut t, "fx-cab-dual-ir").is_some());
        assert!(t.cab_mics[0].dual_ir_mix() && !t.cab1_long(0), "the Dual Custom IR Mix row shows");
        assert!(t.live_cab_ir.iter().flatten().all(|p| p.starts_with("IRs/")));
    }

    #[test]
    fn the_unsaved_types_scene_marks_the_type_left_and_the_type_playing() {
        use pod_midi::tonex::{fx_encode_model, type_key, FX_REVERB};
        let mut t = showcase();
        t.demo_mark_saved();
        unsaved_type_edits(&mut t);
        let c = t.unsaved_changes().expect("the edits are unsaved");
        let key = |sub| (FX_REVERB as u8, type_key(FX_REVERB, fx_encode_model(FX_REVERB, FX_REVERB, sub)));
        assert!(c.types.contains(&key(0)) && c.types.contains(&key(1)), "{:?}", c.types);
        assert_eq!(c.fx_tone.map(|t| t.rev_lo_cc), Some(0), "the saved Low Cut, for its mark");
    }

    #[test]
    fn the_nam_scene_shows_a_relative_capture_with_its_meta() {
        let mut t = showcase();
        assert_eq!(feature_scene(&mut t, "fx-nam"), Some(FX_NAM1));
        let p = &t.presets()[t.active_slot as usize];
        let path = p.capture_path.as_deref().expect("the NAM card shows a capture");
        assert!(path.starts_with("Captures/") && path.ends_with(".nam"), "{path}");
        assert!(!p.nam1_meta_note.is_empty(), "the loudness / calibration line shows");
        t.demo_mark_saved();
        assert!(!t.is_dirty(), "no unsaved marks");
    }

    #[test]
    fn scenes_show_demo_audio_devices_never_this_pcs() {
        let mut t = showcase();
        t.output_devices = vec![AudioEndpoint { id: "real".into(), name: "Headphones (9- Shure MV7)".into(), is_default: true, likely_bluetooth: false }];
        t.audio.output_device_id = Some("real".into());
        use_demo_audio_devices(&mut t);
        assert!(t.output_devices.iter().chain(&t.input_devices).all(|d| d.id.starts_with("demo-")));
        let sel = t.audio.output_device_id.as_deref().expect("the mirror output shows a device");
        assert!(t.output_devices.iter().any(|d| d.id == sel), "the selected output is one of the demo devices");
    }

    #[test]
    fn the_knob_drawer_scene_opens_the_drawer_alone() {
        let mut t = showcase();
        t.show_hardware_drawer = true;
        assert_eq!(feature_scene(&mut t, "knob-drawer"), None);
        assert!(t.show_knob_drawer && !t.show_hardware_drawer);
        assert_eq!(feature_scene(&mut t, "hero"), None, "other scenes are left alone");
    }

    #[test]
    fn demo_downloads_carry_no_local_paths() {
        for l in demo_downloads() {
            assert!(l.path.is_relative() && l.path.starts_with("TONE3000"), "{:?}", l.path);
            assert!(l.credit.url.starts_with("https://www.tone3000.com/tones/"));
        }
    }
}
