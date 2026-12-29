//! Per-preset gapless Scenes / Snapshots state, diffing, and hardware sync (`0x6B 0x0E`, FW v1.4.40+).
//!
//! Keeps scene logic cleanly separated from `app/src/tonex.rs`:
//! - `TonexManager`'s live fields (`fx`, `chain_order`, `split`, `v16_extras.fx_out_vol`, etc.)
//!   always represent the currently active scene (`self.scenes.active`).
//! - `self.scenes` (`TonexSceneBank`) holds 1..=4 snapshots; `scenes[active]` is refreshed from
//!   live fields before switching, snapshotting, saving, or diffing.
//! - `TonexPreset.scenes` and `SavedSnapshot.scenes` carry all scenes + active index through
//!   Undo/Redo, A/B compare, Unsaved detection, Copy/Duplicate/Swap, AutoPush, and Pedal Pull.

use super::{MultiBandEqCfg, SavedSnapshot, TonexManager, TonexPreset};
use pod_midi::tonex::{self, TonexFxBlock, TonexMidi, FX_EQ, FX_NAM1, FX_NUM_BLOCKS};
use pod_midi::tonex_scenes::{
    self, sanitize_scene_name, TonexSceneBank, TonexSceneSnap, SCENE_MAX_COUNT, SCENE_PART_RAW,
    SCENE_SNAP_BYTES,
};
use pod_midi::tonex_tempo::{TempoSubdiv, TonexTempoCfg};

/// Reassembly buffer for incoming 2-part 272-byte scene snapshots (`0x53 0x0E 0x05`).
pub(super) type SceneRxParts =
    std::collections::HashMap<(Option<u8>, u8), [Option<[u8; SCENE_PART_RAW]>; 2]>;

/// Builds a `TonexSceneSnap` from a `TonexPreset`'s top-level fields.
pub(super) fn snap_from_preset(p: &TonexPreset, name: &str) -> TonexSceneSnap {
    let eq_fx = p.eq_ext.for_block(FX_EQ);
    let mut tempo_div = [0u8; FX_NUM_BLOCKS];
    for (i, d) in tempo_div.iter_mut().enumerate() {
        *d = p.tempo.get(i).wire();
    }
    TonexSceneSnap {
        name: sanitize_scene_name(name),
        fx: p.fx,
        fx_out_vol: p.v16_extras.fx_out_vol,
        fx_ext_p: p.v16_extras.fx_ext_p,
        chain_order: p.chain_order,
        block_lane: p.block_lane,
        tempo_div,
        cab_mic: p.cab_mics,
        split: p.split,
        fx_tone: p.fx_tone,
        eq_cuts: [eq_fx.low_cut_cc, eq_fx.high_cut_cc],
        gain: p.gain,
        bass: p.bass,
        mid: p.mid,
        treble: p.treble,
        volume: p.volume,
        preset_flags: p.v16_extras.flags,
        eq_ext: eq_fx.to_bytes(),
    }
    .sanitized()
}

/// Normalizes a preset's scene bank so `scenes.len() == count` and `scenes[active]` matches top-level fields.
pub(super) fn normalized_preset_scenes(p: &TonexPreset) -> TonexSceneBank {
    let mut bank = p.scenes.clone();
    let act = bank.active_clamped();
    let name = bank.scene_name(act).to_string();
    let cur = snap_from_preset(p, &name);
    bank.normalize(&cur);
    if let Some(slot) = bank.scenes.get_mut(act) {
        *slot = cur;
    }
    bank
}

fn apply_eq_from_snap(eq_ext: &mut super::TonexEqExtSet, s: &TonexSceneSnap) {
    let mut cfg = MultiBandEqCfg::from_bytes(&s.eq_ext);
    cfg.low_cut_cc = s.eq_cuts[0];
    cfg.high_cut_cc = s.eq_cuts[1];
    eq_ext.preset = cfg;
    if let Some(blk_cfg) = eq_ext.blocks.get_mut(&FX_EQ) {
        *blk_cfg = cfg;
    }
}

/// Applies a scene snapshot onto a `SavedSnapshot`'s top-level per-scene fields.
pub(super) fn apply_snap_to_saved(dst: &mut SavedSnapshot, s: &TonexSceneSnap) {
    let s = s.clone().sanitized();
    dst.fx = s.fx;
    dst.v16_extras.fx_out_vol = s.fx_out_vol;
    dst.v16_extras.fx_ext_p = s.fx_ext_p;
    dst.v16_extras.flags = s.preset_flags;
    dst.chain_order = s.chain_order;
    dst.block_lane = s.block_lane;
    let mut tempo = TonexTempoCfg::default();
    for i in 0..FX_NUM_BLOCKS {
        tempo.set(i, TempoSubdiv::from_wire(s.tempo_div[i]));
    }
    dst.tempo = tempo;
    dst.cab_mics = s.cab_mic;
    dst.split = s.split;
    dst.fx_tone = s.fx_tone;
    dst.gain = s.gain;
    dst.bass = s.bass;
    dst.mid = s.mid;
    dst.treble = s.treble;
    dst.volume = s.volume;
    dst.fx[FX_NAM1].p[0] = s.gain;
    dst.fx[FX_EQ].p[0] = s.bass;
    dst.fx[FX_EQ].p[1] = s.mid;
    dst.fx[FX_EQ].p[2] = s.treble;
    apply_eq_from_snap(&mut dst.eq_ext, &s);
}

/// Applies a scene snapshot onto a `TonexPreset`'s top-level per-scene fields so `p`'s top-level
/// state stays aligned with `p.scenes.scenes[active]` after Pedal Pull or `on_scene_part`.
pub(super) fn apply_snap_to_preset(dst: &mut TonexPreset, s: &TonexSceneSnap) {
    let s = s.clone().sanitized();
    dst.fx = s.fx;
    dst.v16_extras.fx_out_vol = s.fx_out_vol;
    dst.v16_extras.fx_ext_p = s.fx_ext_p;
    dst.v16_extras.flags = s.preset_flags;
    dst.chain_order = s.chain_order;
    dst.block_lane = s.block_lane;
    let mut tempo = TonexTempoCfg::default();
    for i in 0..FX_NUM_BLOCKS {
        tempo.set(i, TempoSubdiv::from_wire(s.tempo_div[i]));
    }
    dst.tempo = tempo;
    dst.cab_mics = s.cab_mic;
    dst.split = s.split;
    dst.fx_tone = s.fx_tone;
    dst.gain = s.gain;
    dst.bass = s.bass;
    dst.mid = s.mid;
    dst.treble = s.treble;
    dst.volume = s.volume;
    dst.fx[FX_NAM1].p[0] = s.gain;
    dst.fx[FX_EQ].p[0] = s.bass;
    dst.fx[FX_EQ].p[1] = s.mid;
    dst.fx[FX_EQ].p[2] = s.treble;
    apply_eq_from_snap(&mut dst.eq_ext, &s);
}

/// Semantic equality for two scene snapshots (ignores tempo-synced `p[0]` and `volume` when `vol_follow_knob`).
pub(super) fn snap_same_sound(a: &TonexSceneSnap, b: &TonexSceneSnap, vol_follow_knob: bool) -> bool {
    let a = a.clone().sanitized();
    let b = b.clone().sanitized();
    if a.name != b.name
        || a.gain != b.gain
        || a.bass != b.bass
        || a.mid != b.mid
        || a.treble != b.treble
        || (!vol_follow_knob && a.volume != b.volume)
        || a.chain_order != b.chain_order
        || a.block_lane != b.block_lane
        || a.tempo_div != b.tempo_div
        || a.cab_mic != b.cab_mic
        || a.split != b.split
        || !a.fx_tone.same_sound(&b.fx_tone)
        || a.eq_cuts != b.eq_cuts
        || a.preset_flags != b.preset_flags
        || a.fx_out_vol != b.fx_out_vol
        || a.fx_ext_p != b.fx_ext_p
        || a.eq_ext != b.eq_ext
    {
        return false;
    }
    for i in 0..FX_NUM_BLOCKS {
        let mut ba: TonexFxBlock = a.fx[i];
        let bb: TonexFxBlock = b.fx[i];
        if a.tempo_div[i] != 0 && b.tempo_div[i] != 0 {
            ba.p[0] = bb.p[0];
        }
        if ba != bb {
            return false;
        }
    }
    true
}

/// Semantic equality for two scene banks (handles legacy single-scene empty `scenes` cleanly).
/// Switching between unmodified saved scenes (`active` differing) does not mark the preset dirty.
pub(super) fn banks_same_sound(a: &TonexSceneBank, b: &TonexSceneBank, vol_follow_knob: bool) -> bool {
    let ca = a.count_clamped();
    let cb = b.count_clamped();
    if ca != cb {
        return false;
    }
    if ca == 1 {
        return sanitize_scene_name(a.scene_name(0)) == sanitize_scene_name(b.scene_name(0));
    }
    for i in 0..ca {
        match (a.scenes.get(i), b.scenes.get(i)) {
            (Some(sa), Some(sb)) => {
                if !snap_same_sound(sa, sb, vol_follow_knob) {
                    return false;
                }
            }
            (None, None) => {}
            _ => return false,
        }
    }
    true
}

/// Sends all scenes (`0..count`) in `bank` to the pedal (`slot = Some(0..149)` or `None` for live).
pub(super) fn send_bank_to_device(
    dev: &mut TonexMidi,
    slot: Option<u8>,
    bank: &TonexSceneBank,
) -> Result<(), String> {
    let count = bank.count_clamped() as u8;
    let active = bank.active_clamped() as u8;
    for s in 0..count {
        let snap = bank.scenes.get(s as usize).cloned().unwrap_or_default();
        let raw = snap.to_raw();
        let mut half0 = [0u8; SCENE_PART_RAW];
        let mut half1 = [0u8; SCENE_PART_RAW];
        half0.copy_from_slice(&raw[..SCENE_PART_RAW]);
        half1.copy_from_slice(&raw[SCENE_PART_RAW..SCENE_SNAP_BYTES]);
        dev.set_scene_part(slot, s, 0, count, active, &half0)
            .map_err(|e| format!("scene {s} part 0: {e}"))?;
        dev.set_scene_part(slot, s, 1, count, active, &half1)
            .map_err(|e| format!("scene {s} part 1: {e}"))?;
    }
    Ok(())
}

impl TonexManager {
    /// True when the connected pedal runs firmware v1.4.40+ (`PROTO_FEAT_SCENES`).
    pub fn has_scenes_fw(&self) -> bool {
        self.fw_ver.is_some_and(|v| v.0 != 2 && v >= tonex_scenes::SCENES_FW)
    }

    /// True when the connected pedal runs firmware v1.4.41+ (atomic `SELECT_SLOT_SCENE` + `SET_STARTUP_SCENE`).
    pub fn has_scenes_slot_jump_fw(&self) -> bool {
        self.fw_ver.is_some_and(|v| v.0 != 2 && v >= tonex_scenes::SCENES_SLOT_JUMP_FW)
    }

    /// Returns `Ok(())` if `slot`'s Startup Scene can safely be changed right now without
    /// clobbering unsaved edits or diverging from older pedal firmware.
    pub fn can_set_startup_scene(&self, slot: u8) -> Result<(), &'static str> {
        let slot = self.clamp_slot(slot);
        if self.is_connected() && !self.is_browsing_other_setlist() && !self.has_scenes_slot_jump_fw() {
            return Err("Requires OpenRig firmware v1.4.41+ on the pedal.");
        }
        let has_unsaved = (slot == self.active_slot && self.is_dirty())
            || self.unsaved_drafts.get(slot as usize).is_some_and(Option::is_some);
        if has_unsaved {
            return Err("Save or discard unsaved changes on this preset first.");
        }
        Ok(())
    }

    /// Saved Startup Scene index (`0..count-1`) for `slot`.
    pub fn startup_scene_of(&self, slot: u8) -> usize {
        self.presets()
            .get(slot as usize)
            .map_or(0, |p| p.scenes.active_clamped())
    }

    /// Number of saved scenes (`1..=4`) stored in `slot`.
    pub fn saved_scene_count_of(&self, slot: u8) -> usize {
        self.presets()
            .get(slot as usize)
            .map_or(1, |p| p.scenes.count_clamped())
    }

    /// Display name of saved scene `scene_idx` in `slot` (falls back to `"Scene N"`).
    pub fn saved_scene_display_name(&self, slot: u8, scene_idx: usize) -> String {
        self.presets()
            .get(slot as usize)
            .map_or_else(|| format!("Scene {}", scene_idx + 1), |p| p.scenes.display_name(scene_idx))
    }

    pub fn scene_count(&self) -> usize {
        self.scenes.count_clamped()
    }

    pub fn active_scene(&self) -> usize {
        self.scenes.active_clamped()
    }

    pub fn scene_display_name(&self, idx: usize) -> String {
        self.scenes.display_name(idx)
    }

    pub fn scene_raw_name(&self, idx: usize) -> &str {
        self.scenes.scene_name(idx)
    }

    /// Captures the editor's current live signal chain into a `TonexSceneSnap`.
    pub(super) fn capture_live_scene_snap(&self, name: &str) -> TonexSceneSnap {
        let eq_fx = self.eq_ext.for_block(FX_EQ);
        let mut tempo_div = [0u8; FX_NUM_BLOCKS];
        for (i, d) in tempo_div.iter_mut().enumerate() {
            *d = self.tempo.get(i).wire();
        }
        TonexSceneSnap {
            name: sanitize_scene_name(name),
            fx: self.fx,
            fx_out_vol: self.v16_extras.fx_out_vol,
            fx_ext_p: self.v16_extras.fx_ext_p,
            chain_order: self.chain_order,
            block_lane: self.block_lane,
            tempo_div,
            cab_mic: self.cab_mics,
            split: self.split,
            fx_tone: self.fx_tone,
            eq_cuts: [eq_fx.low_cut_cc, eq_fx.high_cut_cc],
            gain: self.gain,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            volume: self.volume,
            preset_flags: self.v16_extras.flags,
            eq_ext: eq_fx.to_bytes(),
        }
        .sanitized()
    }

    /// Returns a normalized copy of `self.scenes` with `scenes[active]` synced from live fields.
    pub(super) fn normalized_live_scenes(&self) -> TonexSceneBank {
        let mut bank = self.scenes.clone();
        let act = bank.active_clamped();
        let cur = self.capture_live_scene_snap(bank.scene_name(act));
        bank.normalize(&cur);
        if let Some(slot) = bank.scenes.get_mut(act) {
            *slot = cur;
        }
        bank
    }

    /// True if scene `idx` differs from the active slot's saved baseline (or is newly added).
    pub fn scene_is_unsaved(&self, idx: usize) -> bool {
        let live_bank = self.normalized_live_scenes();
        let Some(live_snap) = live_bank.scenes.get(idx) else {
            return false;
        };
        let base = self.effective_baseline(self.active_slot);
        let mut base_bank = base.scenes.clone();
        let base_act = base_bank.active_clamped();
        let fallback = base_bank.scenes.get(base_act).cloned().unwrap_or_else(|| {
            let eq_fx = base.eq_ext.for_block(FX_EQ);
            let mut tempo_div = [0u8; FX_NUM_BLOCKS];
            for (i, d) in tempo_div.iter_mut().enumerate() {
                *d = base.tempo.get(i).wire();
            }
            TonexSceneSnap {
                name: sanitize_scene_name(base_bank.scene_name(base_act)),
                fx: base.fx,
                fx_out_vol: base.v16_extras.fx_out_vol,
                fx_ext_p: base.v16_extras.fx_ext_p,
                chain_order: base.chain_order,
                block_lane: base.block_lane,
                tempo_div,
                cab_mic: base.cab_mics,
                split: base.split,
                fx_tone: base.fx_tone,
                eq_cuts: [eq_fx.low_cut_cc, eq_fx.high_cut_cc],
                gain: base.gain,
                bass: base.bass,
                mid: base.mid,
                treble: base.treble,
                volume: base.volume,
                preset_flags: base.v16_extras.flags,
                eq_ext: eq_fx.to_bytes(),
            }
            .sanitized()
        });
        base_bank.normalize(&fallback);
        match base_bank.scenes.get(idx) {
            None => true,
            Some(saved_snap) => !snap_same_sound(live_snap, saved_snap, self.vol_follow_knob),
        }
    }

    /// Applies `snap` to the live editor fields (no MIDI).
    pub(super) fn apply_scene_snap_to_live(&mut self, snap: &TonexSceneSnap) {
        let s = snap.clone().sanitized();
        self.fx = s.fx;
        self.v16_extras.fx_out_vol = s.fx_out_vol;
        self.v16_extras.fx_ext_p = s.fx_ext_p;
        self.v16_extras.flags = s.preset_flags;
        self.chain_order = s.chain_order;
        self.block_lane = s.block_lane;
        let mut tempo = TonexTempoCfg::default();
        for i in 0..FX_NUM_BLOCKS {
            tempo.set(i, TempoSubdiv::from_wire(s.tempo_div[i]));
        }
        self.tempo = tempo;
        self.cab_mics = s.cab_mic;
        self.split = s.split;
        self.fx_tone = s.fx_tone;
        self.gain = s.gain;
        self.bass = s.bass;
        self.mid = s.mid;
        self.treble = s.treble;
        if !self.vol_follow_knob {
            self.volume = s.volume;
        }
        self.fx[FX_NAM1].p[0] = s.gain;
        self.fx[FX_EQ].p[0] = s.bass;
        self.fx[FX_EQ].p[1] = s.mid;
        self.fx[FX_EQ].p[2] = s.treble;
        apply_eq_from_snap(&mut self.eq_ext, &s);
        self.empty_blocks = [false; FX_NUM_BLOCKS];
        self.removed_blocks = [false; FX_NUM_BLOCKS];
    }

    /// Switches to scene `idx` (0..count-1) with gapless hardware switching on FW v1.4.40+.
    pub(super) fn select_scene_action(&mut self, idx: u8) {
        let mut bank = self.normalized_live_scenes();
        let cnt = bank.count_clamped();
        let target = idx as usize;
        if target >= cnt || target == bank.active_clamped() {
            return;
        }
        bank.active = target as u8;
        let next_snap = bank.scenes[target].clone();
        self.scenes = bank;
        self.pending_jump_scene = None;
        self.scenes_hydrated_slot = Some(self.active_slot);
        self.apply_scene_snap_to_live(&next_snap);
        if !self.is_browsing_other_setlist() {
            if self.has_scenes_fw() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.select_scene(target as u8);
                }
                self.arm_readback_suppression(350);
            } else if self.device.is_some() {
                let snap = self.live_snapshot();
                self.send_snapshot_live_diff(&snap, None);
                self.arm_readback_suppression(500);
            }
        }
    }

    pub(super) fn step_scene_action(&mut self, forward: bool) {
        let cnt = self.scene_count();
        if cnt <= 1 {
            return;
        }
        let act = self.active_scene();
        let next = if forward { (act + 1) % cnt } else { (act + cnt - 1) % cnt };
        self.select_scene_action(next as u8);
    }

    /// Atomically jumps to `slot` directly on `scene` (or switches gaplessly if already on `slot`).
    pub(super) fn select_slot_scene_action(&mut self, slot: u8, scene: u8) {
        let slot = self.clamp_slot(slot);
        let scene = scene.min((SCENE_MAX_COUNT - 1) as u8);
        let loaded_hw = self.slot_is_loaded(slot as usize);
        if slot == self.active_slot && (loaded_hw || self.device.is_none()) {
            let want = scene.min(self.scene_count().saturating_sub(1) as u8);
            self.select_scene_action(want);
            return;
        }
        if !loaded_hw && self.device.is_some() {
            if let Err(reading) = self.slots_read(&[slot]) {
                self.status = Some(reading);
                return;
            }
            if let Some(note) = self.empty_slot_note(slot) {
                self.status = Some(note);
                return;
            }
        }
        let base = self.preset_snapshot(slot);
        let draft = self.unsaved_drafts[slot as usize].clone();
        if self.device.is_none() || self.is_browsing_other_setlist() {
            self.selected_slot = slot;
            if slot != self.active_slot {
                self.stash_active_if_dirty();
                self.clear_pending_slot_sends();
                self.pending_save_restore = None;
            }
            self.active_slot = slot;
            self.draft_replayed_slot = None;
            self.pending_jump_scene = None;
            self.scenes_hydrated_slot = None;
            if let Some(mut d) = draft {
                let want_idx = (scene as usize).min(d.scenes.count_clamped().saturating_sub(1));
                if want_idx != d.scenes.active_clamped() {
                    if let Some(sc) = d.scenes.scenes.get(want_idx).cloned() {
                        d.scenes.active = want_idx as u8;
                        apply_snap_to_saved(&mut d, &sc);
                    }
                }
                self.unsaved_drafts[slot as usize] = Some(d.clone());
                self.set_from_snapshot(&d);
            } else {
                self.set_from_snapshot(&base);
            }
            self.baseline = Some(base);
            let want = scene.min(self.scene_count().saturating_sub(1) as u8);
            self.select_scene_action(want);
            return;
        }
        if !loaded_hw && !self.push_preset_to_hw(slot, true) {
            return;
        }
        let target_count = draft
            .as_ref()
            .unwrap_or(&base)
            .scenes
            .count_clamped();
        let want_idx = (scene as usize).min(target_count.saturating_sub(1));
        let has_jump = self.has_scenes_slot_jump_fw();
        let has_sc = self.has_scenes_fw();
        let has_ext_ctrl = self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW);
        let has_pedal_fs = self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW);
        if let Some(dev) = self.device.as_mut() {
            let res = if has_jump {
                dev.select_slot_scene(slot, want_idx as u8)
            } else {
                dev.select_slot(slot).and_then(|()| {
                    if has_sc {
                        dev.select_scene(want_idx as u8)
                    } else {
                        Ok(())
                    }
                })
            };
            if let Err(e) = res {
                self.error = Some(format!("MIDI error: {e}"));
                return;
            }
            let _ = dev.request_fx_state();
            let _ = dev.ping();
            let _ = dev.request_slot_state(slot);
            if has_ext_ctrl {
                let _ = dev.get_ext_ctrl(Some(slot));
            }
            if has_pedal_fs {
                let _ = dev.get_pedal_fs(Some(slot));
            }
            if has_sc {
                let _ = dev.get_scenes_meta(Some(slot));
            }
        }
        self.selected_slot = slot;
        if slot != self.active_slot {
            self.stash_active_if_dirty();
            self.clear_pending_slot_sends();
            self.pending_save_restore = None;
        }
        if let Some(mut d) = draft {
            if want_idx != d.scenes.active_clamped() {
                if let Some(sc) = d.scenes.scenes.get(want_idx).cloned() {
                    d.scenes.active = want_idx as u8;
                    apply_snap_to_saved(&mut d, &sc);
                }
            }
            self.unsaved_drafts[slot as usize] = Some(d.clone());
            self.set_from_snapshot(&d);
        } else {
            self.set_from_snapshot(&base);
            if want_idx != self.scenes.active_clamped() {
                if let Some(sc) = self.scenes.scenes.get(want_idx).cloned() {
                    self.scenes.active = want_idx as u8;
                    self.apply_scene_snap_to_live(&sc);
                }
            }
        }
        self.active_slot = slot;
        self.baseline = None;
        self.draft_replayed_slot = None;
        self.scenes_hydrated_slot = None;
        self.pending_jump_scene = Some((slot, want_idx as u8));
        if !has_sc && self.device.is_some() {
            let snap = self.live_snapshot();
            self.send_snapshot_live_diff(&snap, None);
        }
        self.arm_readback_suppression(500);
        self.arm_cpu_warn_suppress(1500);
        self.error = None;
    }

    /// Sets `slot`'s saved Startup Scene to `scene` without switching away from the playing preset/scene.
    pub(super) fn set_startup_scene_action(&mut self, slot: u8, scene: u8) {
        let slot = self.clamp_slot(slot);
        if let Err(why) = self.can_set_startup_scene(slot) {
            self.status = Some(why.into());
            return;
        }
        let idx = slot as usize;
        let Some(p_ref) = self.presets().get(idx) else {
            return;
        };
        let mut norm = normalized_preset_scenes(p_ref);
        let cnt = norm.count_clamped();
        let target = scene as usize;
        if target >= cnt || target == norm.active_clamped() {
            return;
        }
        norm.active = target as u8;
        let target_snap = norm.scenes[target].clone();
        let sc_label = norm.display_name(target);
        if let Some(p) = self.presets_mut().get_mut(idx) {
            p.scenes = norm.clone();
            apply_snap_to_preset(p, &target_snap);
        }
        if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
            stored.scenes = norm.clone();
            apply_snap_to_saved(stored, &target_snap);
        }
        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
            b.scenes = norm;
            apply_snap_to_saved(b, &target_snap);
        }
        self.save_bank();
        if !self.is_browsing_other_setlist() && self.has_scenes_slot_jump_fw() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.set_startup_scene(slot, target as u8);
                let _ = dev.flush_persist();
            }
            self.arm_readback_suppression(350);
            self.v16_save_suppress_until = Some((
                slot,
                std::time::Instant::now() + std::time::Duration::from_millis(500),
            ));
        }
        self.status = Some(format!(
            "Slot {:02} startup scene set to Scene {} ({sc_label})",
            slot + 1,
            target + 1
        ));
    }

    /// Adds a new scene duplicating `copy_from` (defaults to the active scene) and activates it.
    pub(super) fn add_scene_action(&mut self, copy_from: Option<u8>) {
        let mut bank = self.normalized_live_scenes();
        let cnt = bank.count_clamped();
        if cnt >= SCENE_MAX_COUNT {
            return;
        }
        let act = bank.active_clamped();
        let src = copy_from
            .map(|i| i as usize)
            .filter(|&i| i < cnt)
            .unwrap_or(act);
        let mut copy = bank.scenes[src].clone();
        copy.name.clear();
        bank.scenes.push(copy.clone());
        bank.count = (cnt + 1) as u8;
        bank.active = cnt as u8;
        self.scenes = bank;
        self.scenes_hydrated_slot = Some(self.active_slot);
        if src != act {
            self.apply_scene_snap_to_live(&copy);
        }
        if !self.is_browsing_other_setlist() {
            if self.has_scenes_fw() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.add_scene(src as u8);
                }
                self.arm_readback_suppression(350);
            } else if self.device.is_some() && src != act {
                let snap = self.live_snapshot();
                self.send_snapshot_live_diff(&snap, None);
                self.arm_readback_suppression(500);
            }
        }
    }

    /// Deletes scene `idx` (when count > 1) and activates the neighbor if `idx` was active.
    pub(super) fn delete_scene_action(&mut self, idx: u8) {
        let mut bank = self.normalized_live_scenes();
        let cnt = bank.count_clamped();
        let del = idx as usize;
        if cnt <= 1 || del >= cnt {
            return;
        }
        let act = bank.active_clamped();
        bank.scenes.remove(del);
        let new_cnt = bank.scenes.len();
        bank.count = new_cnt as u8;
        let need_apply = if act == del {
            bank.active = act.min(new_cnt - 1) as u8;
            true
        } else if act > del {
            bank.active = (act - 1) as u8;
            false
        } else {
            false
        };
        let next_snap = bank.scenes[bank.active as usize].clone();
        self.scenes = bank;
        self.scenes_hydrated_slot = Some(self.active_slot);
        if need_apply {
            self.apply_scene_snap_to_live(&next_snap);
        }
        if !self.is_browsing_other_setlist() {
            if self.has_scenes_fw() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.delete_scene(del as u8);
                }
                self.arm_readback_suppression(350);
            } else if self.device.is_some() && need_apply {
                let snap = self.live_snapshot();
                self.send_snapshot_live_diff(&snap, None);
                self.arm_readback_suppression(500);
            }
        }
    }

    /// Renames scene `idx` (sanitized to 11 ASCII chars; empty reverts to `"Scene N"` display).
    pub(super) fn rename_scene_action(&mut self, idx: u8, name: &str) {
        let mut bank = self.normalized_live_scenes();
        let target = idx as usize;
        if target >= bank.count_clamped() {
            return;
        }
        let clean = sanitize_scene_name(name);
        if bank.scenes[target].name == clean {
            return;
        }
        bank.scenes[target].name = clean.clone();
        self.scenes = bank;
        if !self.is_browsing_other_setlist() && self.has_scenes_fw() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.rename_scene(None, target as u8, &clean);
            }
            self.arm_readback_suppression(350);
        }
    }

    /// Handles `TonexEvent::V16ScenesMeta` (`0x53 0x0E 0x00`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_scenes_meta(
        &mut self,
        target: Option<u8>,
        count: u8,
        active: u8,
        names: [String; SCENE_MAX_COUNT],
        was_dirty: bool,
        save_suppressed: bool,
        has_draft: bool,
        suppress: bool,
    ) {
        let cnt = (count as usize).clamp(1, SCENE_MAX_COUNT);
        let act = (active as usize).min(cnt - 1);
        let active_slot = self.active_slot;
        let apply_meta = |bank: &mut TonexSceneBank, fallback: &TonexSceneSnap| {
            bank.count = cnt as u8;
            bank.active = act as u8;
            bank.normalize(fallback);
            for (i, n) in names.iter().enumerate().take(cnt) {
                if let Some(s) = bank.scenes.get_mut(i) {
                    s.name = sanitize_scene_name(n);
                }
            }
        };

        let mut want_parts = false;
        if let Some(slot) = target {
            if save_suppressed {
                return;
            }
            want_parts = true;
            let idx = self.clamp_slot(slot) as usize;
            let live_fb = self.capture_live_scene_snap(&names[act]);
            if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                let fb = stored.scenes.scenes.first().cloned().unwrap_or_else(|| live_fb.clone());
                apply_meta(&mut stored.scenes, &fb);
            }
            let write_live = slot == active_slot && !was_dirty && !has_draft;
            let write_pc = !has_draft
                && (slot != active_slot
                    || (!was_dirty && self.slot_sync_state() != super::SlotSyncState::PedalDiffersFromPc));
            if write_pc {
                if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                    let fb = snap_from_preset(p, &names[0]);
                    apply_meta(&mut p.scenes, &fb);
                }
            }
            if write_live {
                let already_hydrated = self.scenes_hydrated_slot == Some(slot);
                let live_act = if let Some((_, sc)) = self.pending_jump_scene.filter(|&(js, _)| js == slot) {
                    (sc as usize).min(cnt - 1)
                } else if already_hydrated {
                    self.scenes.active_clamped().min(cnt - 1)
                } else {
                    act
                };
                let live_fb_sel = self.capture_live_scene_snap(&names[live_act]);
                apply_meta(&mut self.scenes, &live_fb_sel);
                self.scenes.active = live_act as u8;
                self.scenes_hydrated_slot = Some(slot);
                if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                    apply_meta(&mut b.scenes, &live_fb);
                }
            }
        } else if !suppress && !save_suppressed && !was_dirty && !has_draft {
            want_parts = true;
            let live_fb = self.capture_live_scene_snap(&names[act]);
            apply_meta(&mut self.scenes, &live_fb);
            self.scenes_hydrated_slot = Some(active_slot);
        }

        // Hydrate full 272B snapshots only when the reply can actually be applied.
        if cnt > 1 && want_parts && !save_suppressed {
            if let Some(dev) = self.device.as_mut() {
                for s in 0..cnt as u8 {
                    let _ = dev.get_scene_part(target, s, 0);
                    let _ = dev.get_scene_part(target, s, 1);
                }
            }
        }
    }

    /// Handles `TonexEvent::V16SceneSelected` (`0x53 0x0E 0x01`), e.g. pedal FS/MIDI/knob switched scenes.
    pub(super) fn on_scene_selected(&mut self, active: u8, count: u8) {
        let cnt = (count as usize).clamp(1, SCENE_MAX_COUNT);
        let act = (active as usize).min(cnt - 1);
        let entering = self.baseline.as_ref().is_none_or(|b| b.slot != self.active_slot);
        if entering {
            self.scenes.count = cnt as u8;
            self.scenes.active = act as u8;
            self.pending_jump_scene = Some((self.active_slot, act as u8));
            return;
        }
        let mut bank = self.normalized_live_scenes();
        let prev = bank.active_clamped();
        bank.count = cnt as u8;
        bank.active = act as u8;
        let cur = self.capture_live_scene_snap(bank.scene_name(prev));
        bank.normalize(&cur);
        if prev < bank.scenes.len() {
            bank.scenes[prev] = cur;
        }
        let next_snap = bank.scenes[act].clone();
        self.scenes = bank;
        self.scenes_hydrated_slot = Some(self.active_slot);
        if self.pending_jump_scene.is_some_and(|(js, _)| js == self.active_slot) {
            self.pending_jump_scene = Some((self.active_slot, act as u8));
        }
        if act != prev {
            self.apply_scene_snap_to_live(&next_snap);
        }
    }

    /// Handles `TonexEvent::V16ScenePart` (`0x53 0x0E 0x05`), reassembling 2x136B halves into 272B.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_scene_part(
        &mut self,
        target: Option<u8>,
        scene: u8,
        part: u8,
        count: u8,
        active: u8,
        data: [u8; SCENE_PART_RAW],
        was_dirty: bool,
        save_suppressed: bool,
        has_draft: bool,
    ) {
        if save_suppressed || (scene as usize) >= SCENE_MAX_COUNT || part > 1 {
            return;
        }
        let entry = self.scene_rx_parts.entry((target, scene)).or_insert([None, None]);
        entry[part as usize] = Some(data);
        let [Some(h0), Some(h1)] = *entry else {
            return;
        };
        self.scene_rx_parts.remove(&(target, scene));

        let mut raw = [0u8; SCENE_SNAP_BYTES];
        raw[..SCENE_PART_RAW].copy_from_slice(&h0);
        raw[SCENE_PART_RAW..].copy_from_slice(&h1);
        let snap = TonexSceneSnap::from_raw(&raw);
        let cnt = (count as usize).clamp(1, SCENE_MAX_COUNT);
        let act = (active as usize).min(cnt - 1);
        let sidx = scene as usize;
        let active_slot = self.active_slot;

        let commit = |bank: &mut TonexSceneBank, fb: &TonexSceneSnap| {
            bank.count = cnt as u8;
            bank.active = act as u8;
            bank.normalize(fb);
            if sidx < bank.scenes.len() {
                bank.scenes[sidx] = snap.clone();
            }
        };

        if let Some(slot) = target {
            let idx = self.clamp_slot(slot) as usize;
            if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                commit(&mut stored.scenes, &snap);
                if sidx == act {
                    apply_snap_to_saved(stored, &snap);
                }
            }
            let write_live = slot == active_slot && !was_dirty && !has_draft;
            let write_pc = !has_draft
                && (slot != active_slot
                    || (!was_dirty && self.slot_sync_state() != super::SlotSyncState::PedalDiffersFromPc));
            if write_pc {
                if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                    let fb = snap_from_preset(p, "");
                    commit(&mut p.scenes, &fb);
                    if sidx == act && act > 0 {
                        apply_snap_to_preset(p, &snap);
                    }
                }
            }
            if write_live {
                let already_hydrated = self.scenes_hydrated_slot == Some(slot);
                let live_act = if let Some((_, sc)) = self.pending_jump_scene.filter(|&(js, _)| js == slot) {
                    (sc as usize).min(cnt - 1)
                } else if already_hydrated {
                    self.scenes.active_clamped().min(cnt - 1)
                } else {
                    act
                };
                commit(&mut self.scenes, &snap);
                self.scenes.active = live_act as u8;
                self.scenes_hydrated_slot = Some(slot);
                if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                    commit(&mut b.scenes, &snap);
                    if sidx == act {
                        apply_snap_to_saved(b, &snap);
                    }
                }
                if sidx == live_act {
                    self.apply_scene_snap_to_live(&snap);
                }
            }
        } else if !was_dirty && !has_draft {
            commit(&mut self.scenes, &snap);
            if sidx == act {
                self.apply_scene_snap_to_live(&snap);
            }
        }
    }

    /// Sends all scenes in `snap.scenes` to live DSP when restoring Undo/Redo/A/B/Revert on FW v1.4.40+.
    pub(super) fn send_live_scenes_if_needed(&mut self, snap: &SavedSnapshot) {
        if self.is_browsing_other_setlist() || !self.has_scenes_fw() {
            return;
        }
        if snap.scenes.count_clamped() > 1 || !snap.scenes.is_single_unnamed() || self.scene_count() > 1 {
            if let Some(dev) = self.device.as_mut() {
                let _ = send_bank_to_device(dev, None, &snap.scenes);
            }
        }
    }
}

/// Pulls scenes for one slot during Pedal Pull (`run_pedal_pull`, FW v1.4.40+).
pub(super) fn pull_slot_scenes(
    dev: &mut TonexMidi,
    slot: u8,
    passthrough: &mut Vec<tonex::TonexEvent>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<TonexSceneBank>, super::PullFailure> {
    use std::time::{Duration, Instant};
    if dev.get_scenes_meta(Some(slot)).is_err() || dev.is_stalled() {
        return Err(super::PullFailure::LinkLost);
    }
    let meta_deadline = Instant::now() + Duration::from_millis(450);
    let mut meta: Option<(u8, u8, [String; SCENE_MAX_COUNT])> = None;
    while Instant::now() < meta_deadline && !cancelled() {
        match dev.poll_timeout(Duration::from_millis(15)) {
            Some(tonex::TonexEvent::V16ScenesMeta { target: Some(s), count, active, names }) if s == slot => {
                meta = Some((count, active, names));
                break;
            }
            Some(ev) => super::keep_passthrough(passthrough, ev),
            None => {}
        }
    }
    let Some((count, active, names)) = meta else {
        return Ok(None);
    };
    let cnt = (count as usize).clamp(1, SCENE_MAX_COUNT);
    let act = (active as usize).min(cnt - 1);
    if cnt <= 1 && names[0].is_empty() {
        return Ok(None);
    }
    let mut scenes = Vec::with_capacity(cnt);
    for s in 0..cnt as u8 {
        let mut halves: [Option<[u8; SCENE_PART_RAW]>; 2] = [None, None];
        for part in 0..2u8 {
            for _attempt in 0..2 {
                if dev.get_scene_part(Some(slot), s, part).is_err() || dev.is_stalled() {
                    return Err(super::PullFailure::LinkLost);
                }
                let dl = Instant::now() + Duration::from_millis(450);
                while Instant::now() < dl && !cancelled() {
                    match dev.poll_timeout(Duration::from_millis(15)) {
                        Some(tonex::TonexEvent::V16ScenePart { target: Some(sl), scene, part: pt, data, .. })
                            if sl == slot && scene == s && pt == part =>
                        {
                            halves[part as usize] = Some(data);
                            break;
                        }
                        Some(ev) => super::keep_passthrough(passthrough, ev),
                        None => {}
                    }
                }
                if halves[part as usize].is_some() || cancelled() {
                    break;
                }
            }
        }
        let [Some(h0), Some(h1)] = halves else {
            // Avoid silently corrupting a preset with blank factory defaults on partial timeout.
            return Ok(None);
        };
        let mut raw = [0u8; SCENE_SNAP_BYTES];
        raw[..SCENE_PART_RAW].copy_from_slice(&h0);
        raw[SCENE_PART_RAW..].copy_from_slice(&h1);
        let mut snap = TonexSceneSnap::from_raw(&raw);
        if !names[s as usize].is_empty() && snap.name.is_empty() {
            snap.name = sanitize_scene_name(&names[s as usize]);
        }
        scenes.push(snap);
    }
    Ok(Some(TonexSceneBank {
        count: cnt as u8,
        active: act as u8,
        scenes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::TonexIntent;
    use pod_midi::tonex::{TonexEvent, FX_DELAY, FX_DRIVE};

    fn mgr() -> TonexManager {
        let mut m = TonexManager::new(eframe::egui::Context::default());
        m.fw_ver = Some(tonex_scenes::SCENES_FW);
        let base = m.live_snapshot();
        m.baseline = Some(base.clone());
        m.pedal_stored[0] = Some(base);
        m
    }

    #[test]
    fn add_tweak_switch_rename_delete_undo_scenes() {
        let mut m = mgr();
        assert_eq!(m.scene_count(), 1);
        assert_eq!(m.active_scene(), 0);
        assert!(!m.is_dirty());

        // Set Drive OFF in Scene 1, add Scene 2 (copies Scene 1), turn Drive ON + Delay ON in Scene 2.
        m.fx[FX_DRIVE].enabled = false;
        m.fx[FX_DELAY].enabled = false;
        let base = m.live_snapshot();
        m.baseline = Some(base.clone());
        m.pedal_stored[0] = Some(base);
        assert!(!m.is_dirty());

        m.apply(TonexIntent::AddScene { copy_from: None });
        assert_eq!(m.scene_count(), 2);
        assert_eq!(m.active_scene(), 1);
        assert!(m.is_dirty());
        assert!(m.scene_is_unsaved(1));

        m.apply(TonexIntent::SetFxEnable { block: FX_DRIVE, enabled: true });
        m.apply(TonexIntent::SetFxEnable { block: FX_DELAY, enabled: true });
        m.apply(TonexIntent::RenameScene { idx: 1, name: "Lead Boost".into() });
        assert_eq!(m.scene_display_name(1), "Lead Boost");

        // Switch back to Scene 1 -> Drive and Delay are OFF again, preset still dirty because Scene 2 changed.
        m.apply(TonexIntent::SelectScene(0));
        assert_eq!(m.active_scene(), 0);
        assert!(!m.fx[FX_DRIVE].enabled);
        assert!(!m.fx[FX_DELAY].enabled);
        assert!(m.is_dirty());

        // StepScene via MIDI action wraps 0 -> 1 -> 0 and updates led_state().active_scene.
        m.apply_midi_action(pod_midi::router::TonexAction::StepScene { forward: true });
        assert_eq!(m.active_scene(), 1);
        assert_eq!(m.led_state().active_scene, 1);
        assert!(m.fx[FX_DRIVE].enabled);
        assert!(m.fx[FX_DELAY].enabled);

        m.apply_midi_action(pod_midi::router::TonexAction::StepScene { forward: true });
        assert_eq!(m.active_scene(), 0);
        assert_eq!(m.led_state().active_scene, 0);

        // Delete Scene 2 -> back to 1 scene, then Undo restores Scene 2!
        m.apply(TonexIntent::DeleteScene(1));
        assert_eq!(m.scene_count(), 1);
        assert_eq!(m.active_scene(), 0);

        m.apply(TonexIntent::Undo);
        assert_eq!(m.scene_count(), 2);
        assert_eq!(m.scene_display_name(1), "Lead Boost");
    }

    #[test]
    fn incoming_scenes_meta_and_parts_hydrate_clean_slot_and_survive_slot_state_0x63() {
        let mut m = mgr();
        let mut s0 = m.capture_live_scene_snap("Clean");
        s0.fx[FX_DRIVE].enabled = false;
        let mut s1 = s0.clone();
        s1.name = "Solo".into();
        s1.fx[FX_DRIVE].enabled = true;
        s1.gain = 105;

        m.apply_v16_event(TonexEvent::V16ScenesMeta {
            target: Some(0),
            count: 2,
            active: 1,
            names: ["Clean".into(), "Solo".into(), String::new(), String::new()],
        });

        for (sidx, sc) in [(0u8, &s0), (1u8, &s1)] {
            let raw = sc.to_raw();
            let mut h0 = [0u8; SCENE_PART_RAW];
            let mut h1 = [0u8; SCENE_PART_RAW];
            h0.copy_from_slice(&raw[..SCENE_PART_RAW]);
            h1.copy_from_slice(&raw[SCENE_PART_RAW..]);
            m.apply_v16_event(TonexEvent::V16ScenePart {
                target: Some(0),
                scene: sidx,
                part: 0,
                count: 2,
                active: 1,
                data: h0,
            });
            m.apply_v16_event(TonexEvent::V16ScenePart {
                target: Some(0),
                scene: sidx,
                part: 1,
                count: 2,
                active: 1,
                data: h1,
            });
        }

        assert_eq!(m.scene_count(), 2);
        assert_eq!(m.active_scene(), 1);
        assert_eq!(m.scene_display_name(0), "Clean");
        assert_eq!(m.scene_display_name(1), "Solo");
        assert!(m.fx[FX_DRIVE].enabled);
        assert_eq!(m.gain, 105);
        assert!(!m.is_dirty(), "cleanly hydrated 2-scene slot must not show unsaved");

        // Hardware switches back to Scene 0 -> live updates cleanly and stays clean (M1)
        m.apply_v16_event(TonexEvent::V16SceneSelected { active: 0, count: 2 });
        assert_eq!(m.active_scene(), 0);
        assert!(!m.fx[FX_DRIVE].enabled);
        assert!(!m.is_dirty(), "switching between unmodified saved scenes must not mark preset dirty");

        // C4: preset top-level fields stay aligned with active scene (1) after hydration,
        // so normalized_preset_scenes never overwrites Scene 2 with Scene 1!
        let norm_p = normalized_preset_scenes(&m.presets()[0]);
        assert_eq!(norm_p.count_clamped(), 2);
        assert_eq!(norm_p.scenes[1].gain, 105);
        assert!(norm_p.scenes[1].fx[FX_DRIVE].enabled);
    }

    #[test]
    fn multiband_eq_block_edits_survive_scene_switching() {
        let mut m = mgr();
        let mut eq1 = m.eq_ext.for_block(FX_EQ);
        eq1.bands[0].gain_cc = 96;
        m.eq_ext.set_block(FX_EQ, eq1);

        m.apply(TonexIntent::AddScene { copy_from: None });
        assert_eq!(m.active_scene(), 1);
        assert_eq!(m.eq_ext.for_block(FX_EQ).bands[0].gain_cc, 96);

        let mut eq2 = m.eq_ext.for_block(FX_EQ);
        eq2.bands[0].gain_cc = 24;
        m.eq_ext.set_block(FX_EQ, eq2);

        m.apply(TonexIntent::SelectScene(0));
        assert_eq!(m.eq_ext.for_block(FX_EQ).bands[0].gain_cc, 96);
        m.apply(TonexIntent::SelectScene(1));
        assert_eq!(m.eq_ext.for_block(FX_EQ).bands[0].gain_cc, 24);
    }

    #[test]
    fn entering_clean_slot_resets_scenes_without_leaking_previous_slot() {
        let mut m = mgr();
        m.apply(TonexIntent::AddScene { copy_from: None });
        m.apply(TonexIntent::AddScene { copy_from: None });
        assert_eq!(m.scene_count(), 3);
        assert_eq!(m.active_scene(), 2);

        // Simulate entering Slot 1 (clean 1-scene slot) where Slot 1's live scalars match Slot 1
        // while `self.scenes` still held Slot 0's 3 scenes before `on_stored_preset` aligns it.
        let slot1_base = m.preset_snapshot(1);
        assert_eq!(slot1_base.scenes.count_clamped(), 1);
        let polluted_scenes = m.scenes.clone();
        m.set_from_snapshot(&slot1_base);
        m.active_slot = 1;
        m.baseline = None;
        m.scenes = polluted_scenes;
        m.pedal_stored[1] = Some(slot1_base.clone());
        // Simulate 0x63 arriving for Slot 1 on a clean slot entry.
        if m.baseline.as_ref().is_none_or(|b| b.slot != 1)
            && m.unsaved_drafts.get(1).is_none_or(Option::is_none)
        {
            m.scenes = slot1_base.scenes.clone();
        }
        m.baseline = Some(slot1_base);
        assert_eq!(m.scene_count(), 1);
        assert_eq!(m.active_scene(), 0);
        assert!(!m.is_dirty());
    }

    #[test]
    fn direct_slot_scene_jump_and_inactive_startup_scene_preselection() {
        let mut m = mgr();
        m.fw_ver = Some(tonex_scenes::SCENES_SLOT_JUMP_FW);
        // Build a 3-scene preset in Slot 1 (inactive while we play Slot 0).
        m.apply(TonexIntent::SelectSlot(1));
        m.apply(TonexIntent::AddScene { copy_from: None });
        m.apply(TonexIntent::RenameScene { idx: 1, name: "Crunch".into() });
        m.apply(TonexIntent::SetFxEnable { block: FX_DRIVE, enabled: true });
        m.apply(TonexIntent::AddScene { copy_from: None });
        m.apply(TonexIntent::RenameScene { idx: 2, name: "Solo".into() });
        m.apply(TonexIntent::SetFxEnable { block: FX_DELAY, enabled: true });
        m.apply(TonexIntent::SaveSlot(1));
        assert_eq!(m.startup_scene_of(1), 0, "saving while on Scene 3 preserves Startup Scene 1");
        assert_eq!(m.active_scene(), 2, "saving keeps live playback on Scene 3");
        assert!(!m.is_dirty());

        // Switch back to Slot 0.
        m.apply(TonexIntent::SelectSlot(0));
        assert_eq!(m.active_slot, 0);

        // Pre-set Startup Scene of inactive Slot 1 to Scene 2 ("Crunch") without leaving Slot 0!
        m.apply(TonexIntent::SetStartupScene { slot: 1, scene: 1 });
        assert_eq!(m.active_slot, 0, "setting startup scene on inactive slot stays on Slot 0");
        assert_eq!(m.startup_scene_of(1), 1);

        // Normal SelectSlot(1) now lands on Scene 2 ("Crunch")!
        m.apply(TonexIntent::SelectSlot(1));
        assert_eq!(m.active_slot, 1);
        assert_eq!(m.active_scene(), 1);
        assert_eq!(m.scene_display_name(1), "Crunch");

        // Switch back to Slot 0, then 1-press direct jump to Slot 1 Scene 3 ("Solo") via MIDI action!
        m.apply(TonexIntent::SelectSlot(0));
        m.apply_midi_action(pod_midi::router::TonexAction::SelectSlotScene { slot: 1, scene: 2 });
        assert_eq!(m.active_slot, 1);
        assert_eq!(m.active_scene(), 2);
        assert!(m.fx[FX_DELAY].enabled);
        assert_eq!(m.startup_scene_of(1), 1, "direct jump does not alter configured Startup Scene");
        assert!(
            pod_midi::tonex::target_is_on(
                &pod_midi::map::Target::TonexSlotScene { slot: 1, scene: 2 },
                &m.led_state()
            ) == Some(true)
        );
        assert!(
            pod_midi::tonex::target_is_on(
                &pod_midi::map::Target::TonexSlotScene { slot: 1, scene: 1 },
                &m.led_state()
            ) == Some(false)
        );
    }

    #[test]
    fn round1_review_regressions_startup_meta_hw_jump_dirty_guard_and_clamping() {
        let mut m = mgr();
        m.fw_ver = Some(tonex_scenes::SCENES_SLOT_JUMP_FW);

        // Build a 3-scene preset in Slot 0 and save it.
        m.apply(TonexIntent::AddScene { copy_from: None });
        m.apply(TonexIntent::RenameScene { idx: 1, name: "Crunch".into() });
        m.apply(TonexIntent::SetFxEnable { block: FX_DRIVE, enabled: true });
        m.apply(TonexIntent::AddScene { copy_from: None });
        m.apply(TonexIntent::RenameScene { idx: 2, name: "Solo".into() });
        m.apply(TonexIntent::SetFxEnable { block: FX_DELAY, enabled: true });
        m.apply(TonexIntent::SaveSlot(0));
        assert_eq!(m.active_scene(), 2);
        assert_eq!(m.startup_scene_of(0), 0);
        assert!(!m.is_dirty());

        // Finding #2: Slot-targeted V16ScenesMeta(Some(0), active=0) arriving while already
        // hydrated and playing Scene 2 must NOT yank the live scene back to Startup Scene 0!
        m.apply_v16_event(TonexEvent::V16ScenesMeta {
            target: Some(0),
            count: 3,
            active: 0,
            names: [String::new(), "Crunch".into(), "Solo".into(), String::new()],
        });
        assert_eq!(m.active_scene(), 2, "slot-targeted startup meta must not yank active live scene");
        assert!(m.fx[FX_DELAY].enabled, "live Scene 2 FX must stay intact");

        // Finding #6: Changing Startup Scene while preset is dirty must be blocked!
        m.apply(TonexIntent::SetFxEnable { block: FX_DRIVE, enabled: false });
        assert!(m.is_dirty());
        assert!(m.can_set_startup_scene(0).is_err());
        m.apply(TonexIntent::SetStartupScene { slot: 0, scene: 1 });
        assert_eq!(m.startup_scene_of(0), 0, "dirty slot must reject startup scene change");
        m.apply(TonexIntent::RevertSlot(0));
        assert!(!m.is_dirty());
        assert!(m.can_set_startup_scene(0).is_ok());

        // Finding #7: Out-of-range scene index clamps to count - 1 (Scene 2), not no-op or Scene 0!
        m.apply(TonexIntent::SelectScene(0));
        assert_eq!(m.active_scene(), 0);
        m.apply(TonexIntent::SelectSlotScene { slot: 0, scene: 3 });
        assert_eq!(m.active_scene(), 2, "out-of-range same-slot jump must clamp to count - 1");

        // Finding #1: Entering a new slot via hardware (SlotSelected -> suppress armed ->
        // V16SceneSelected while baseline is None) must capture pending_jump_scene cleanly!
        m.active_slot = 1;
        m.baseline = None;
        m.pending_jump_scene = None;
        m.scenes_hydrated_slot = None;
        m.arm_readback_suppression(500);
        m.apply_v16_event(TonexEvent::V16SceneSelected { active: 2, count: 3 });
        assert_eq!(m.pending_jump_scene, Some((1, 2)));
        assert_eq!(m.active_scene(), 2);

        // Finding #5 (offline draft jump): jumping into a slot with an unsaved draft lands on
        // the requested scene and updates the stashed draft's active scene.
        m.fw_ver = None;
        m.apply(TonexIntent::SelectSlot(0));
        m.apply(TonexIntent::SelectScene(0));
        m.apply(TonexIntent::SetFxEnable { block: FX_DRIVE, enabled: true });
        assert!(m.is_dirty());
        m.apply(TonexIntent::SelectSlot(1));
        assert!(m.unsaved_drafts[0].is_some());
        m.apply(TonexIntent::SelectSlotScene { slot: 0, scene: 2 });
        assert_eq!(m.active_slot, 0);
        assert_eq!(m.active_scene(), 2);
        assert_eq!(m.unsaved_drafts[0].as_ref().map(|d| d.scenes.active), Some(2));
    }
}

