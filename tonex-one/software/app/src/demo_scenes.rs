//! Deterministic screenshot scene hook activated ONLY when `OPENRIG_SHOT` is set.
//! Completely inert during normal OpenRig use (zero runtime cost, zero disk writes).

use crate::flash_backup::StockBackupJob;
use crate::intent::UiState;
use crate::key_map::KeyMap;
use crate::sdp::FirmwareBootState;
use crate::tone3000::Tone3000;
use crate::tonex::{DuplicateDraft, TonexIntent, TonexManager, TonexSelection};
use openrig_core::support::Support;
use openrig_core::updater::{ReleaseInfo, UpdateStatus, Updater};
use pod_midi::map::Target;
use pod_midi::tonex::{
    FX_CAB1, FX_CAB2, FX_DELAY, FX_DRIVE, FX_NAM1, FX_NAM2, FX_REVERB, LANE_A, LANE_B,
};
use pod_tone3000::api::User;
use pod_tone3000::{Format, Tone};
use std::path::{Path, PathBuf};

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
    (w >= 640.0 && h >= 480.0).then_some([w, h])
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
}

/// Applies the requested `OPENRIG_SHOT` scene once at startup (purely in memory).
#[allow(clippy::too_many_arguments)]
pub fn apply(
    scene: &str,
    tonex: &mut TonexManager,
    fw_boot: &mut FirmwareBootState,
    updater: &mut Updater,
    support: &mut Support,
    tone3000: &mut Tone3000,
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
    tonex.apply(TonexIntent::SelectSlot(0));

    // Default: hide welcome card so non-welcome scenes stay clean.
    support.set_demo_state(true, false, None, false, false);
    ensure_connected_visuals(tonex);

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
            tonex.eq_ext = eq;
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
            tonex.eq_ext = eq;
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
        }
        "duplicate" => {
            tonex.dup_modal = Some(DuplicateDraft {
                src_slot: tonex.selected_slot,
                dst_setlist: tonex.active_setlist,
                name: "Lead Solo Boost".into(),
            });
        }
        "fw-step1" => {
            fw_boot.open = true;
            fw_boot.sdp_present = true;
            fw_boot.verified_backup_path = None;
        }
        "fw-step2" => {
            fw_boot.open = true;
            fw_boot.verified_backup_path = None;
            tonex.backup_job = Some(StockBackupJob::demo_running(
                0.62,
                "Backing up QSPI Flash · 16 MB · 62%",
                "9.9 / 16.0 MB · 310 KB/s · ~20s left",
            ));
        }
        "fw-step3" => {
            fw_boot.open = true;
            fw_boot.verified_backup_path =
                Some(PathBuf::from("backups/tonex_one_stock_backup_verified.bin"));
        }
        "fw-clickwrap" => {
            fw_boot.open = true;
            fw_boot.verified_backup_path =
                Some(PathBuf::from("backups/tonex_one_stock_backup_verified.bin"));
            fw_boot.confirm_install = true;
            fw_boot.risk_accepted = false;
        }
        "footswitch-cycle" => footswitch_cycle(tonex),
        "fx-limit" => fx_limit(tonex),
        "tuner" => {
            tonex.tuner_active = true;
            tonex.tuner_locked = true;
            tonex.tuner_note = 40; // E2
            tonex.tuner_cents = 2;
        }
        "tone3000" => {
            ui.tone3000.open = true;
            ui.tone3000.tonex_target_slot = Some(tonex.selected_slot);
            ui.tone3000.tonex_target_nam_unit = 0;
            tone3000.key = Some("t3k_pub_demo".into());
            tone3000.signed_in = true;
            tone3000.filter = pod_tone3000::Filter {
                format: Format::Nam,
                a2: true,
            };
            tone3000.results = Some((
                "Marshall JCM800 A2".into(),
                vec![
                    Tone {
                        id: 1001,
                        title: "1983 Marshall JCM800 2203 — Crunch & Lead (A2-Lite)".into(),
                        description: Some("Captured direct through reactive load with EL34 power stage.".into()),
                        gear: Some("Marshall JCM800 2203".into()),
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
                        gear: Some("Friedman BE-100".into()),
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
                        gear: Some("Fender Twin Reverb".into()),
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
                ],
            ));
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
        _ => {
            if let Some(block) = fx_scene_block(scene) {
                pin_fx_scene_block(tonex, block);
                tonex.selected_node = TonexSelection::Block(block);
                tonex.inspector_filter = crate::tonex::InspectorFilter::SelectedOnly;
            }
        }
    }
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

/// Re-applies volatile per-scene visual pins after `tonex.pump()` so live USB telemetry
/// from a connected ToneX One does not overwrite a screenshot scene's showcase state.
/// Only ever called when `OPENRIG_SHOT` is set.
pub fn maintain(tonex: &mut TonexManager) {
    let Some(scene) = active_scene() else { return };
    ensure_connected_visuals(tonex);
    match scene.as_str() {
        "cpu-warn" => {
            tonex.cpu_pct = 94;
            tonex.cpu_warn_popup = true;
        }
        "tuner" => {
            tonex.tuner_active = true;
            tonex.tuner_locked = true;
            tonex.tuner_note = 40; // E2
            tonex.tuner_cents = 2;
        }
        "footswitch-cycle" => footswitch_cycle(tonex),
        "fx-limit" => fx_limit(tonex),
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
        _ => {
            if let Some(block) = fx_scene_block(&scene) {
                pin_fx_scene_block(tonex, block);
            }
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
