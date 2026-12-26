//! Per-type settings (v1.4.87, firmware v1.3.55+): the pedal switches a block's type and remembers,
//! per preset, what each type the block played was set to (fw `ptype.c`). The app sends the switch
//! and mirrors what the pedal reports:
//!
//! - the switch: SET_BLOCK_TYPE (0x18), answered by 0x1C, then the preset's state (0x73) and the
//!   live memory (0x1B). The undo step is recorded once the pedal has answered, so it holds what
//!   the pedal did (the new type's settings, the memory with the old type in it);
//! - the memory: opaque records ([`TypeMemRecord`]) kept with the live preset (`live`), each
//!   preset ([`super::TonexPreset::type_mem`]) and every snapshot, so it travels with saves,
//!   undo, A/B, copy-paste, backups and exports, and goes back to the pedal with TYPE_MEM_PUT.
//!
//! Older firmware, and no pedal: the app applies the type rules itself (`SetFxModel`'s legacy path)
//! and there is no memory.

use super::*;
use pod_midi::tonex::{TypeMemRecord, TypeSwitchStatus};

/// How long a switch waits for the pedal's answer before its undo step is recorded as it stands.
const SWITCH_ANSWER_WAIT: Duration = Duration::from_millis(800);

/// A type switch sent to the pedal, waiting for its answer.
#[derive(Debug, Clone)]
struct PendingSwitch {
    block: usize,
    /// The model asked for (the limit prompt names its category).
    asked: u8,
    before: SavedSnapshot,
    globals: UndoGlobals,
    flow_before: FlowSlotMasks,
    label: String,
    at: Instant,
    /// The pedal's answer; `None` until 0x1C.
    status: Option<TypeSwitchStatus>,
    enable_on_ok: bool,
    fixed_source: Option<usize>,
}

/// The app's mirror of the pedal's per-type memory.
#[derive(Debug, Default)]
pub(super) struct TypeMemState {
    /// The live preset's memory.
    pub(super) live: Vec<TypeMemRecord>,
    /// A 0x1B answer arriving in parts: which memory, and the records so far.
    rx: Option<(Option<u8>, Vec<TypeMemRecord>)>,
    pending: Option<PendingSwitch>,
    /// Slots whose stored memory was asked for after the pedal saved them (auto-save): the app's
    /// copy of the preset takes it when it comes.
    take_into_preset: std::collections::HashSet<u8>,
}

/// Sections of a record's payload (fw `ptype.h` PT_SEC_*), in payload order after
/// `<mask> <p0..p3> <div>`.
const SEC_WET: u8 = 0x01;
const SEC_KILL: u8 = 0x02;
const SEC_GATE_SC: u8 = 0x04;
const SEC_EQ_CUTS: u8 = 0x08;
const SEC_EQ_BAND: u8 = 0x10;
const SEC_CAB_MIC: u8 = 0x20;

/// The record the pedal keeps for the type `snap` plays on `block`, with the sections in `mask`
/// (fw `pt_capture`).
pub(super) fn capture_record(snap: &SavedSnapshot, block: usize, mask: u8) -> TypeMemRecord {
    let fb = &snap.fx[block];
    let t = &snap.fx_tone;
    let eq = &snap.eq_ext.for_block(block);
    let mut pl = vec![mask];
    pl.extend(fb.p.map(|v| v & 0x7F));
    pl.push(snap.tempo.get(block).wire() & 0x7F);
    if mask & SEC_WET != 0 {
        let delay = fx_effective_block(block, fb.model) == FX_DELAY;
        pl.extend(if delay { [t.dly_lo_cc, t.dly_hi_cc] } else { [t.rev_lo_cc, t.rev_hi_cc] });
    }
    if mask & SEC_KILL != 0 {
        pl.push(u8::from(t.dly_kill_dry()));
    }
    if mask & SEC_GATE_SC != 0 {
        pl.push(u8::from(t.gate_sidechain()));
    }
    if mask & SEC_EQ_CUTS != 0 {
        pl.extend([eq.low_cut_cc, eq.high_cut_cc, (t.flags >> 2) & 0x0F]);
    }
    if mask & SEC_EQ_BAND != 0 {
        pl.extend(eq.to_bytes());
    }
    if mask & SEC_CAB_MIC != 0 {
        let m = &snap.cab_mics[usize::from(block == FX_CAB2)];
        pl.extend([
            m.mic1_type, m.mic1_pos, m.mic1_angle, m.mic1_dist, m.mic2_type, m.mic2_pos, m.mic2_angle, m.mic2_dist, m.mic_blend,
            m.mic2_phase, m.room_mix, m.flags,
        ]);
    }
    TypeMemRecord { block: block as u8, key: pod_midi::tonex::type_key(block, fb.model), payload: pl.into_iter().map(|v| v & 0x7F).collect() }
}

/// Does `payload` (a record of the type `snap` plays on `block`) hold what `snap` plays there?
/// Field by field, as the pedal captures it (fw `pt_capture`); a Time / Rate that follows the
/// tempo moves with the BPM, so it is left out.
fn record_matches(snap: &SavedSnapshot, block: usize, payload: &[u8]) -> bool {
    let Some((&mask, rest)) = payload.split_first() else { return false };
    if rest.len() < 5 {
        return false;
    }
    let fb = &snap.fx[block];
    let div = snap.tempo.get(block);
    let synced = div != pod_midi::tonex_tempo::TempoSubdiv::Free;
    if (0..4).any(|i| !(synced && i == 0) && rest[i] != fb.p[i] & 0x7F) || rest[4] != div.wire() & 0x7F {
        return false;
    }
    let want = capture_record(snap, block, mask).payload;
    let (got, want) = (&rest[5..], &want[6..]);
    // Where the EQ's flags byte sits: its "valid" bit says nothing about the settings.
    let eq_flags_at = (mask & SEC_EQ_BAND != 0).then(|| {
        [(SEC_WET, 2), (SEC_KILL, 1), (SEC_GATE_SC, 1), (SEC_EQ_CUTS, 3)].iter().filter(|(s, _)| mask & s != 0).map(|(_, n)| n).sum::<usize>() + 31
    });
    // The EQ's "valid" flag says nothing about its settings.
    let norm = |i: usize, v: u8| if Some(i) == eq_flags_at { v & 0x7F & !0x40 } else { v & 0x7F };
    got.len() == want.len() && got.iter().enumerate().all(|(i, &g)| norm(i, g) == norm(i, want[i]))
}

/// Does `payload` (stored in `type_mem` for `(block, key)`) represent untouched firmware defaults
/// created when the user auditioned `key` and switched away without editing any parameter?
fn record_matches_defaults(snap: &SavedSnapshot, block: usize, key: u8, payload: &[u8]) -> bool {
    let Some((&mask, rest)) = payload.split_first() else { return false };
    if rest.len() < 5 {
        return false;
    }
    let Some(def_p) = pod_midi::tonex_models::type_default_params(block, key) else {
        return false;
    };
    // Knobs must match the type's firmware defaults and tempo division must be Free (0).
    if rest[0..4] != def_p || rest[4] != 0 {
        return false;
    }
    let mut off = 5usize;
    if mask & SEC_WET != 0 {
        if rest.len() < off + 2 {
            return false;
        }
        let is_delay = fx_is_assignable(block) && pod_midi::tonex::fx_type_parts(key).0 == pod_midi::tonex::FXCAT_DELAY;
        let base_wet = if is_delay {
            [snap.fx_tone.dly_lo_cc & 0x7F, snap.fx_tone.dly_hi_cc & 0x7F]
        } else {
            [snap.fx_tone.rev_lo_cc & 0x7F, snap.fx_tone.rev_hi_cc & 0x7F]
        };
        let got = [rest[off] & 0x7F, rest[off + 1] & 0x7F];
        if got != [0, 127] && got != base_wet {
            return false;
        }
        off += 2;
    }
    if mask & SEC_KILL != 0 {
        if rest.len() < off + 1 {
            return false;
        }
        let got = rest[off] & 0x7F;
        if got != 0 && got != u8::from(snap.fx_tone.dly_kill_dry()) {
            return false;
        }
        off += 1;
    }
    if mask & SEC_GATE_SC != 0 {
        if rest.len() < off + 1 {
            return false;
        }
        let got = rest[off] & 0x7F;
        if got != 0 && got != u8::from(snap.fx_tone.gate_sidechain()) {
            return false;
        }
        off += 1;
    }
    if mask & SEC_EQ_CUTS != 0 {
        if rest.len() < off + 3 {
            return false;
        }
        let got = [rest[off] & 0x7F, rest[off + 1] & 0x7F, rest[off + 2] & 0x7F];
        let eq = snap.eq_ext.for_block(block);
        let base_cuts = [eq.low_cut_cc & 0x7F, eq.high_cut_cc & 0x7F, (snap.fx_tone.flags >> 2) & 0x0F];
        if got != [0, 127, 0] && got != base_cuts {
            return false;
        }
        off += 3;
    }
    if mask & SEC_EQ_BAND != 0 {
        if rest.len() < off + 32 {
            return false;
        }
        let got = &rest[off..off + 32];
        let base_eq = snap.eq_ext.for_block(block).to_bytes();
        // Either matches base EQ or has flat 0 dB (64) gains and level.
        let flat = (0..10).all(|i| (got[i * 3 + 1] & 0x7F) == 64) && (got[30] & 0x7F) == 64;
        let same_as_base = got.iter().enumerate().all(|(i, &g)| {
            let mask_b = if i == 31 { 0x3F } else { 0x7F };
            (g & mask_b) == (base_eq[i] & mask_b)
        });
        if !flat && !same_as_base {
            return false;
        }
        off += 32;
    }
    if mask & SEC_CAB_MIC != 0 {
        if rest.len() < off + 12 {
            return false;
        }
        let def_m = default_cab_mics()[usize::from(block == FX_CAB2)];
        let def_b = [
            def_m.mic1_type, def_m.mic1_pos, def_m.mic1_angle, def_m.mic1_dist, def_m.mic2_type, def_m.mic2_pos,
            def_m.mic2_angle, def_m.mic2_dist, def_m.mic_blend, def_m.mic2_phase, def_m.room_mix, def_m.flags,
        ];
        let got = &rest[off..off + 12];
        if !got.iter().zip(def_b.iter()).all(|(&g, &d)| (g & 0x7F) == (d & 0x7F)) {
            return false;
        }
        off += 12;
    }
    off == rest.len()
}

/// Is a record `(block, key, payload)` that exists only on one side an untouched baseline/audition
/// copy relative to `other`?
fn record_is_untouched(other: &SavedSnapshot, block: usize, key: u8, payload: &[u8]) -> bool {
    if key == pod_midi::tonex::type_key(block, other.fx[block].model) {
        record_matches(other, block, payload)
    } else {
        record_matches_defaults(other, block, key, payload)
    }
}

/// Types (block, key) whose *own settings* in `cur` differ from the saved preset `base`, so each
/// chip only shows a red `*` when settings inside that type were actually edited (merely clicking
/// through Mode/Type options to audition them without changing knobs leaves them clean).
pub(super) fn unsaved_types(base: &SavedSnapshot, cur: &SavedSnapshot, live_changed: impl Fn(usize) -> bool) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    for b in 0..FX_NUM_BLOCKS {
        let rec = |s: &'_ SavedSnapshot, k: u8| -> Option<Vec<u8>> {
            s.type_mem.iter().find(|r| r.block as usize == b && r.key == k).map(|r| r.payload.clone())
        };
        let base_key = pod_midi::tonex::type_key(b, base.fx[b].model);
        let cur_key = pod_midi::tonex::type_key(b, cur.fx[b].model);
        let mut keys: Vec<u8> = [base_key, cur_key]
            .into_iter()
            .chain(base.type_mem.iter().chain(&cur.type_mem).filter(|r| r.block as usize == b).map(|r| r.key))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for k in keys {
            let changed = match (k == base_key, k == cur_key) {
                (true, true) => live_changed(b),
                (false, true) => match rec(base, k) {
                    Some(saved_p) => !record_matches(cur, b, &saved_p),
                    None => live_changed(b),
                },
                (true, false) => rec(cur, k).is_some_and(|p| !record_matches(base, b, &p)),
                (false, false) => match (rec(base, k), rec(cur, k)) {
                    (Some(bp), Some(cp)) => bp != cp,
                    (Some(_), None) => true,
                    (None, Some(cp)) => !record_is_untouched(base, b, k, &cp),
                    (None, None) => false,
                },
            };
            if changed {
                out.push((b as u8, k));
            }
        }
    }
    out
}

/// Are `a`'s and `b`'s per-type memories effectively equal? Ignores untouched audition records
/// created in `b` when a user clicks through types without changing any parameter and returns.
pub(super) fn effective_equal(a: &SavedSnapshot, b: &SavedSnapshot) -> bool {
    if a.type_mem == b.type_mem {
        return true;
    }
    fn rec<'a>(s: &'a SavedSnapshot, blk: usize, k: u8) -> Option<&'a [u8]> {
        s.type_mem.iter().find(|r| r.block as usize == blk && r.key == k).map(|r| r.payload.as_slice())
    }
    for blk in 0..FX_NUM_BLOCKS {
        let mut keys: Vec<u8> = a
            .type_mem
            .iter()
            .chain(&b.type_mem)
            .filter(|r| r.block as usize == blk)
            .map(|r| r.key)
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for k in keys {
            match (rec(a, blk, k), rec(b, blk, k)) {
                (Some(ap), Some(bp)) if ap == bp => {}
                (None, Some(bp)) if record_is_untouched(a, blk, k, bp) => {}
                (Some(ap), None) if record_is_untouched(b, blk, k, ap) => {}
                _ => return false,
            }
        }
    }
    true
}

/// `mem` without `block`'s records.
fn without_block(mem: &[TypeMemRecord], block: usize) -> Vec<TypeMemRecord> {
    mem.iter().filter(|r| r.block as usize != block).cloned().collect()
}

impl TonexManager {
    /// Screenshot scenes: `block` switches to `model` as the pedal does it, the type it leaves
    /// remembered (with the shared settings its effect uses); the new type keeps what plays until
    /// the scene sets it.
    pub(crate) fn demo_switch_type(&mut self, block: usize, model: u8) {
        let mask = match fx_effective_block(block, self.fx[block].model) {
            FX_DELAY => SEC_WET | SEC_KILL,
            FX_REVERB => SEC_WET,
            FX_GATE => SEC_GATE_SC,
            FX_CAB1 | FX_CAB2 => SEC_CAB_MIC,
            _ => 0,
        };
        let rec = capture_record(&self.live_snapshot(), block, mask);
        self.types.live.retain(|r| !(r.block == rec.block && r.key == rec.key));
        self.types.live.push(rec);
        self.fx[block].model = model;
    }

    /// The connected pedal switches types and keeps their memory.
    pub(super) fn pedal_types(&self) -> bool {
        self.device.is_some()
            && !self.is_browsing_other_setlist()
            && self.fw_ver.is_some()
            && self.pedal_fw().type_switch()
    }

    /// Switches `block` to `model` on the pedal (`by_category`: the type of that category the block
    /// played last in this preset). The editor shows the new type at once; its settings, and the
    /// undo step, follow the pedal's answer.
    pub(super) fn switch_type_on_pedal(&mut self, block: usize, model: u8, by_category: bool, label: String) {
        self.finish_type_switch();
        let before = self.live_snapshot();
        let globals = self.undo_globals();
        let flow_before = self.flow_slot_masks();
        let m = model & 0x7F;
        if let Some(dev) = self.device.as_mut() {
            if dev.set_block_type(block as u8, m, by_category).is_err() {
                return;
            }
        }
        self.fx[block].model = m;
        self.types.pending = Some(PendingSwitch {
            block,
            asked: m,
            before,
            globals,
            flow_before,
            label,
            at: Instant::now(),
            status: None,
            enable_on_ok: false,
            fixed_source: None,
        });
    }

    pub(super) fn mark_pending_enable(&mut self, block: usize, fixed_source: Option<usize>) -> bool {
        let Some(p) = self.types.pending.as_mut().filter(|p| p.block == block && p.status.is_none()) else {
            return false;
        };
        p.enable_on_ok = true;
        p.fixed_source = fixed_source;
        true
    }

    /// 0x1C: the pedal's answer to a switch (from the app, or one of its own MIDI mappings).
    pub(super) fn on_type_switched(&mut self, block: u8, model: u8, status: TypeSwitchStatus) {
        let block = block as usize;
        if block >= FX_NUM_BLOCKS {
            return;
        }
        let ours = self.types.pending.as_ref().is_some_and(|p| p.block == block && p.status.is_none());
        match status {
            TypeSwitchStatus::Switched | TypeSwitchStatus::Same => {
                let prev_model = self
                    .types
                    .pending
                    .as_ref()
                    .filter(|_| ours)
                    .map(|p| p.before.fx[block].model)
                    .unwrap_or(self.fx[block].model);
                if let Some(p) = self.types.pending.as_mut().filter(|_| ours) {
                    p.status = Some(status);
                }
                if status == TypeSwitchStatus::Switched {
                    if fx_effective_block(block, prev_model) != fx_effective_block(block, model & 0x7F) {
                        self.v16_extras.fx_ext_p[block] = [0; 4];
                        self.reset_fx_out_vol_on_category_change(block);
                    }
                    self.after_type_switched(block, model);
                }
            }
            refused => {
                self.fx[block].model = model & 0x7F;
                if let Some(p) = self.types.pending.take_if(|_| ours) {
                    if p.enable_on_ok {
                        self.empty_blocks = p.flow_before.empty;
                        self.removed_blocks = p.flow_before.removed;
                    }
                    self.limit_prompt = Some(self.type_refusal(block, p.asked, refused));
                }
            }
        }
    }

    /// What the app says next to a switch the pedal made: what it turned off, what it let go.
    fn after_type_switched(&mut self, block: usize, model: u8) {
        let m = model & 0x7F;
        if block == FX_CAB1 && m == 0 && self.cab1_long(self.active_slot) && self.fx[FX_CAB2].enabled {
            self.status = Some("Cab 2 turned off: Cab 1's IR is 2048 samples and uses its memory".into());
        }
        if fx_effective_block(block, m) == FX_FREEZE && fx_sub_model(block, m) & 1 == 1 {
            self.freeze_active = false; // Momentary lets go of a latched drone (the pedal did)
        }
        if self.tempo.get(block) != pod_midi::tonex_tempo::TempoSubdiv::Free
            && pod_midi::tonex_tempo::tempo_kind(block, m).is_none()
        {
            self.tempo.set(block, pod_midi::tonex_tempo::TempoSubdiv::Free);
        }
    }

    /// The limit prompt for a switch the pedal refused.
    fn type_refusal(&self, block: usize, asked: u8, status: TypeSwitchStatus) -> (String, String) {
        let eff = fx_effective_block(block, asked);
        if let Some(why) = self.fx_limit_reason(block, eff, fx_sub_model(block, asked)) {
            return why;
        }
        match status {
            TypeSwitchStatus::RotaryLimit => (
                "This preset already has 2 rotary speakers".into(),
                "The pedal has memory for 2 Rotary Speakers per preset.".into(),
            ),
            TypeSwitchStatus::CategoryLimit => (
                format!("This preset already has 2 of {}", block_category_title(eff)),
                "The pedal has memory for 2 of these per preset. To add another here, first change one of the others to a different effect.".into(),
            ),
            _ => ("The pedal didn't take that type".into(), "Its firmware doesn't know it.".into()),
        }
    }

    /// 0x1B: one part of a preset's memory.
    pub(super) fn on_type_mem(&mut self, slot: Option<u8>, part: u8, more: bool, records: Vec<TypeMemRecord>) {
        match (&mut self.types.rx, part) {
            (_, 0) => self.types.rx = Some((slot, records)),
            (Some((s, recs)), _) if *s == slot => recs.extend(records),
            _ => return, // a part without its start
        }
        if more {
            return;
        }
        let Some((slot, mem)) = self.types.rx.take() else {
            return;
        };
        match slot {
            None => {
                self.types.live = mem;
                if self.types.pending.as_ref().is_some_and(|p| p.status == Some(TypeSwitchStatus::Switched)) {
                    self.finish_type_switch();
                }
                self.stash_active_if_dirty();
            }
            Some(s) => self.on_slot_type_mem(s, mem),
        }
    }

    /// A slot's stored memory (asked for with its stored preset): part of what the pedal holds.
    fn on_slot_type_mem(&mut self, slot: u8, mem: Vec<TypeMemRecord>) {
        let idx = slot as usize;
        if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
            stored.type_mem = mem.clone();
        }
        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
            b.type_mem = mem.clone();
            self.stash_active_if_dirty(); // the draft, measured against the true saved copy
        }
        if self.types.take_into_preset.remove(&slot) {
            if let Some(p) = self.presets_mut().get_mut(idx) {
                p.type_mem = mem;
            }
            self.save_bank();
        }
    }

    /// Asks for `slot`'s stored memory; `take` puts it into the app's copy of the preset too.
    pub(super) fn request_slot_type_mem(&mut self, slot: u8, take: bool) {
        if !self.pedal_types() {
            return;
        }
        if take {
            self.types.take_into_preset.insert(slot);
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.request_type_mem(Some(slot));
        }
    }

    /// Asks for the live preset's memory (entering a preset the app holds no draft of).
    pub(super) fn request_live_type_mem(&mut self, slot: u8) {
        // Until the answer: the app's copy of the preset, which the pedal's slot is synced to.
        self.types.live = self.presets().get(slot as usize).map(|p| p.type_mem.clone()).unwrap_or_default();
        if self.pedal_types() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_type_mem(None);
            }
        }
    }

    /// Puts `mem` into the pedal's live preset.
    pub(super) fn put_live_type_mem(&mut self, mem: &[TypeMemRecord]) {
        if self.pedal_types() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.put_type_mem(None, mem);
            }
        }
    }

    /// Puts `mem` into the pedal's stored slot `slot`.
    pub(super) fn put_slot_type_mem(&mut self, slot: u8, mem: &[TypeMemRecord]) {
        if self.pedal_types() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.put_type_mem(Some(slot), mem);
            }
        }
    }

    /// The live memory of `block` only, for the block clipboard.
    pub(super) fn block_type_mem(&self, block: usize) -> Vec<TypeMemRecord> {
        self.types.live.iter().filter(|r| r.block as usize == block).cloned().collect()
    }

    /// A pasted block brings its memory: `dst`'s records become the copied block's.
    pub(super) fn paste_block_type_mem(&mut self, dst: usize, copied: &[TypeMemRecord]) {
        let mut mem = without_block(&self.types.live, dst);
        mem.extend(copied.iter().map(|r| TypeMemRecord { block: dst as u8, ..r.clone() }));
        if mem != self.types.live {
            self.types.live = mem.clone();
            self.put_live_type_mem(&mem);
        }
    }

    /// While a switch waits: the pedal's state report for it is taken even during a readback hold.
    pub(super) fn type_switch_waiting(&self) -> bool {
        self.types.pending.is_some()
    }

    /// Block currently awaiting the pedal's `0x1C` type-switch reply, if any.
    pub(crate) fn pending_type_switch_block(&self) -> Option<usize> {
        self.types.pending.as_ref().filter(|p| p.status.is_none()).map(|p| p.block)
    }

    #[cfg(test)]
    pub(crate) fn set_test_pending_type_switch(&mut self, block: usize, model: u8) {
        self.switch_type_on_pedal(block, model, false, "Test".into());
    }

    /// The preset's state came in (0x73): a switch to the same type is complete with it.
    pub(super) fn on_fx_state_for_type_switch(&mut self) {
        if self.types.pending.as_ref().is_some_and(|p| p.status == Some(TypeSwitchStatus::Same)) {
            self.finish_type_switch();
        }
    }

    /// Called every poll: a switch the pedal never answered in full is recorded as it stands.
    pub(super) fn poll_type_switch(&mut self, now: Instant) {
        if self.types.pending.as_ref().is_some_and(|p| now.duration_since(p.at) > SWITCH_ANSWER_WAIT) {
            self.finish_type_switch();
        }
    }

    /// Records the undo step of the pending switch, if any.
    fn finish_type_switch(&mut self) {
        if let Some(p) = self.types.pending.take() {
            // The pedal's 0x73 still carries the old enables, order and lanes.
            if p.enable_on_ok && matches!(p.status, Some(TypeSwitchStatus::Switched | TypeSwitchStatus::Same)) {
                if let Some(source) = p.fixed_source {
                    self.swap_fixed_to_fx(source, p.block);
                } else {
                    self.enable_flow_placeholder(p.block);
                }
            }
            self.record_undo(p.before, p.globals, p.flow_before, p.label, None);
            self.stash_active_if_dirty();
        }
    }

    /// The connection ended: nothing more will come.
    pub(super) fn reset_type_mem_link(&mut self) {
        self.finish_type_switch();
        self.types.rx = None;
        self.types.take_into_preset.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pod_midi::tonex::{FXCAT_DELAY, FXCAT_REVERB};

    fn mgr() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m
    }

    fn rec(block: usize, key: u8, p: u8) -> TypeMemRecord {
        TypeMemRecord { block: block as u8, key, payload: vec![0, p, p, p, p, 0] }
    }

    /// The pedal answers a switch to Plate: 0x1C, the preset's state with Plate's settings, the
    /// memory with Hall in it.
    fn pedal_switches_reverb_to_plate(m: &mut TonexManager, plate: [u8; 4], mem: &[TypeMemRecord]) {
        m.on_type_switched(FX_REVERB as u8, 1, TypeSwitchStatus::Switched);
        let mut st = m.known_state_for_test();
        st.blocks[FX_REVERB].model = 1;
        st.blocks[FX_REVERB].p = plate;
        m.apply_fx_state(st);
        m.on_type_mem(None, 0, true, mem[..1].to_vec());
        m.on_type_mem(None, 1, false, mem[1..].to_vec());
    }

    #[test]
    fn a_switch_on_the_pedal_is_one_undo_step_with_what_the_pedal_did() {
        let mut m = mgr();
        let hall = m.fx[FX_REVERB];
        m.switch_type_on_pedal(FX_REVERB, 1, false, "Stereo Reverb type".into());
        assert_eq!(m.fx[FX_REVERB].model, 1, "the editor shows the new type at once");
        assert_eq!(m.undo_label(), None, "the step waits for the pedal's answer");
        let mem = vec![rec(FX_REVERB, FXCAT_REVERB << 3, 11), rec(FX_DELAY, (FXCAT_DELAY << 3) | 2, 12)];
        pedal_switches_reverb_to_plate(&mut m, [9, 8, 7, 6], &mem);
        assert_eq!(m.fx[FX_REVERB].p, [9, 8, 7, 6], "Plate's own settings, as the pedal has them");
        assert_eq!(m.types.live, mem, "the memory came in two parts");
        assert_eq!(m.undo_label(), Some("Stereo Reverb type"));

        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_REVERB], hall, "Hall with its settings");
        assert!(m.types.live.is_empty(), "and the memory as it was");
        m.apply(TonexIntent::Redo);
        assert_eq!((m.fx[FX_REVERB].model, m.fx[FX_REVERB].p), (1, [9, 8, 7, 6]));
        assert_eq!(m.types.live, mem);
    }

    #[test]
    fn a_switch_the_pedal_never_finishes_answering_is_still_one_step() {
        let mut m = mgr();
        m.switch_type_on_pedal(FX_REVERB, 2, false, "Stereo Reverb type".into());
        m.poll_type_switch(Instant::now());
        assert_eq!(m.undo_label(), None);
        m.poll_type_switch(Instant::now() + SWITCH_ANSWER_WAIT + Duration::from_millis(10));
        assert_eq!(m.undo_label(), Some("Stereo Reverb type"));
    }

    #[test]
    fn the_pedals_answer_comes_in_even_while_a_readback_is_held() {
        let mut m = mgr();
        let st = m.known_state_for_test();
        m.apply_fx_state(st); // settled on the slot
        m.arm_readback_suppression(500);
        m.switch_type_on_pedal(FX_REVERB, 1, false, "Stereo Reverb type".into());
        let mem = vec![rec(FX_REVERB, FXCAT_REVERB << 3, 11), rec(FX_DELAY, FXCAT_DELAY << 3, 1)];
        pedal_switches_reverb_to_plate(&mut m, [1, 2, 3, 4], &mem);
        assert_eq!(m.fx[FX_REVERB].p, [1, 2, 3, 4]);
    }

    #[test]
    fn a_refused_switch_puts_the_type_back_and_says_why() {
        let mut m = mgr();
        m.fx[FX_COMP].model = fx_encode_model(FX_COMP, FX_DELAY, 0); // the second delay
        let gate = m.fx[FX_GATE].model;
        m.switch_type_on_pedal(FX_GATE, fx_encode_model(FX_GATE, FX_DELAY, 3), false, "Noise Gate type".into());
        m.on_type_switched(FX_GATE as u8, gate, TypeSwitchStatus::CategoryLimit);
        assert_eq!(m.fx[FX_GATE].model, gate);
        assert!(m.limit_prompt.as_ref().is_some_and(|(t, _)| t.contains("delays")), "{:?}", m.limit_prompt);
        m.poll_type_switch(Instant::now() + SWITCH_ANSWER_WAIT * 2);
        assert_eq!(m.undo_label(), None, "nothing changed, nothing to undo");
    }

    #[test]
    fn the_memory_is_saved_with_the_preset_and_kept_in_its_file() {
        let mut m = mgr();
        let mem = vec![rec(FX_REVERB, FXCAT_REVERB << 3, 5)];
        m.types.live = mem.clone();
        let slot = m.active_slot;
        m.apply(TonexIntent::SaveSlot(slot));
        assert_eq!(m.presets()[slot as usize].type_mem, mem);
        let json = serde_json::to_string(&m.presets()[slot as usize]).unwrap();
        let back: TonexPreset = serde_json::from_str(&json).unwrap();
        assert_eq!(back.type_mem, mem, "exports and backups carry it");
        let plain = serde_json::to_string(&TonexPreset::default()).unwrap();
        assert!(!plain.contains("type_mem"), "a preset without any stays as before");
        let old: TonexPreset = serde_json::from_str(&plain).unwrap();
        assert!(old.type_mem.is_empty(), "presets from before v1.4.87 load with none");
    }

    #[test]
    fn a_pasted_block_brings_its_own_memory() {
        let mut m = mgr();
        m.types.live = vec![rec(FX_REVERB, FXCAT_REVERB << 3, 7), rec(FX_GATE, 9, 1)];
        m.apply(TonexIntent::CopyFxBlock(FX_REVERB));
        m.apply(TonexIntent::PasteFxBlock(FX_GATE));
        let gate: Vec<_> = m.types.live.iter().filter(|r| r.block as usize == FX_GATE).cloned().collect();
        assert_eq!(gate, vec![rec(FX_GATE, FXCAT_REVERB << 3, 7)], "the gate slot's own memory made way for the reverb's");
        assert!(m.types.live.contains(&rec(FX_REVERB, FXCAT_REVERB << 3, 7)), "the copied block keeps its own");
    }

    /// What the pedal remembers for the type `snap` plays on the reverb, with these wet cuts.
    fn reverb_record(snap: &SavedSnapshot, lo: u8, hi: u8) -> TypeMemRecord {
        let mut s = snap.clone();
        (s.fx_tone.rev_lo_cc, s.fx_tone.rev_hi_cc) = (lo, hi);
        capture_record(&s, FX_REVERB, SEC_WET)
    }

    #[test]
    fn a_type_left_with_unsaved_edits_stays_marked_and_one_left_as_saved_does_not() {
        let m = mgr();
        let base = m.live_snapshot();
        let hall = base.fx[FX_REVERB].model;
        let hall_key = pod_midi::tonex::type_key(FX_REVERB, hall);
        let plate = fx_encode_model(FX_REVERB, FX_REVERB, 1);
        let plate_key = pod_midi::tonex::type_key(FX_REVERB, plate);
        let (lo, hi) = (base.fx_tone.rev_lo_cc, base.fx_tone.rev_hi_cc);

        // Hall as saved, then Plate with no knob edits: neither type's own settings changed.
        let mut cur = base.clone();
        cur.fx[FX_REVERB].model = plate;
        cur.type_mem = vec![reverb_record(&base, lo, hi)];
        assert!(unsaved_types(&base, &cur, |_| false).is_empty());

        // Tweaking Plate's knobs marks Plate.
        assert_eq!(unsaved_types(&base, &cur, |b| b == FX_REVERB), vec![(FX_REVERB as u8, plate_key)]);

        // Hall's Low Cut turned before leaving it, Plate left untouched: only Hall is marked.
        cur.type_mem = vec![reverb_record(&base, 40, hi)];
        assert_eq!(unsaved_types(&base, &cur, |_| false), vec![(FX_REVERB as u8, hall_key)]);

        // Both Hall and Plate edited: both are marked.
        let mut marked = unsaved_types(&base, &cur, |b| b == FX_REVERB);
        marked.sort_unstable();
        assert_eq!(marked, vec![(FX_REVERB as u8, hall_key), (FX_REVERB as u8, plate_key)]);

        // Clicking Hall -> Plate -> Hall without changing knobs leaves effective_equal true,
        // even with the real pedal's Plate default record left in type_mem (Counterexample #1).
        let plate_def_p = pod_midi::tonex_models::type_default_params(FX_REVERB, plate_key).unwrap();
        let mut plate_snap = base.clone();
        plate_snap.fx[FX_REVERB].model = plate;
        plate_snap.fx[FX_REVERB].p = plate_def_p;
        plate_snap.fx_tone.rev_lo_cc = 0;
        plate_snap.fx_tone.rev_hi_cc = 127;
        let plate_default_rec = capture_record(&plate_snap, FX_REVERB, SEC_WET);

        let mut back_clean = base.clone();
        back_clean.type_mem = vec![plate_default_rec.clone()];
        assert!(effective_equal(&base, &back_clean), "Hall -> Plate -> Hall with untouched Plate default must stay clean");
        assert!(unsaved_types(&base, &back_clean, |_| false).is_empty());

        // Clicking Hall -> Plate -> Spring without edits leaves Plate unmarked too.
        let spring = fx_encode_model(FX_REVERB, FX_REVERB, 2);
        let mut spring_clean = base.clone();
        spring_clean.fx[FX_REVERB].model = spring;
        spring_clean.type_mem = vec![reverb_record(&base, lo, hi), plate_default_rec];
        assert!(unsaved_types(&base, &spring_clean, |_| false).is_empty(), "untouched Plate audition must not show red *");

        // Editing Plate's knob before returning to Hall MUST stay dirty and mark Plate!
        plate_snap.fx[FX_REVERB].p[0] = plate_def_p[0].wrapping_add(10) & 0x7F;
        let plate_edited_rec = capture_record(&plate_snap, FX_REVERB, SEC_WET);
        let mut back_edited = base.clone();
        back_edited.type_mem = vec![plate_edited_rec];
        assert!(!effective_equal(&base, &back_edited), "edited Plate record in type_mem must remain dirty");
        assert_eq!(unsaved_types(&base, &back_edited, |_| false), vec![(FX_REVERB as u8, plate_key)]);

        // Back on Hall with only its cut changed: Hall, from the block's own changes.
        let mut back = base.clone();
        back.fx_tone.rev_lo_cc = 40;
        assert_eq!(unsaved_types(&base, &back, |b| b == FX_REVERB), vec![(FX_REVERB as u8, hall_key)]);
        assert!(unsaved_types(&base, &base, |_| false).is_empty(), "nothing changed, nothing marked");
    }

    /// Its number has the Gate's place, but its wet cuts are the Delay's.
    #[test]
    fn a_twin_echo_only_tried_out_leaves_the_preset_clean() {
        let mut base = mgr().live_snapshot();
        (base.fx_tone.dly_lo_cc, base.fx_tone.rev_lo_cc) = (40, 70);
        let twin = pod_midi::tonex::FX_MODEL_TWIN_ECHO;
        let mut tried = base.clone();
        tried.fx[FX_DELAY].model = twin;
        tried.fx[FX_DELAY].p = pod_midi::tonex_models::type_default_params(FX_DELAY, twin).unwrap();
        let mut back = base.clone();
        back.type_mem = vec![capture_record(&tried, FX_DELAY, SEC_WET | SEC_KILL)];
        assert_eq!(back.type_mem[0].key, twin);
        assert!(effective_equal(&base, &back));
        tried.fx[FX_DELAY].p[0] += 1;
        back.type_mem = vec![capture_record(&tried, FX_DELAY, SEC_WET | SEC_KILL)];
        assert!(!effective_equal(&base, &back), "a turned knob is a change");
    }

    #[test]
    fn a_wet_cut_change_belongs_to_the_delay_or_the_reverb_it_is_for() {
        let saved = pod_midi::tonex::TonexFxToneCfg::default();
        let mut live = saved;
        live.dly_lo_cc = 30;
        live.set_dly_kill_dry(true);
        assert_eq!(fx_tone_changes(FX_DELAY, &saved, &live), vec!["Wet Low Cut", "Kill Dry"]);
        assert!(fx_tone_changes(FX_REVERB, &saved, &live).is_empty());
        live = saved;
        live.rev_hi_cc = 90;
        assert_eq!(fx_tone_changes(FX_REVERB, &saved, &live), vec!["Wet High Cut"]);
        live = saved;
        live.set_gate_sidechain(true);
        assert_eq!(fx_tone_changes(FX_GATE, &saved, &live), vec!["Key Source"]);
    }
}
