//! Editing a chain the way the rig screen does: add, remove, move between places and lanes,
//! change model, paste one block's settings onto another, and list what differs from the saved
//! copy (the unsaved markers). Pure data: no engine, no UI, so every app edits chains the same way.

use crate::chain::{Chain, ChainBlock, Lane};
use crate::block::Family;

/// One difference between a chain and its saved copy.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Name,
    Volume { saved: u8 },
    Split,
    Bpm,
    /// A block that the saved copy doesn't have.
    Added { uid: u32 },
    /// A saved block that is gone (its saved model id).
    Removed { uid: u32, model: String },
    Model { uid: u32, saved: String },
    Param { uid: u32, idx: usize, saved: u8 },
    Enabled { uid: u32, saved: bool },
    Lane { uid: u32, saved: Lane },
    /// Same blocks, different order.
    Order,
    /// Wet cuts, kill dry, EQ bands or cuts, cab mics, a Delay's own settings.
    Settings { uid: u32 },
    Asset { uid: u32, role: String },
}

impl Change {
    /// The block this change belongs to, if any.
    pub fn uid(&self) -> Option<u32> {
        match self {
            Change::Added { uid }
            | Change::Removed { uid, .. }
            | Change::Model { uid, .. }
            | Change::Param { uid, .. }
            | Change::Enabled { uid, .. }
            | Change::Lane { uid, .. }
            | Change::Settings { uid }
            | Change::Asset { uid, .. } => Some(*uid),
            _ => None,
        }
    }
}

impl ChainBlock {
    /// Switches the block to another model. Within a family the knobs stay (as on the pedal) unless
    /// the new model is another circuit whose knobs mean other things
    /// ([`crate::catalog::knobs_carry_over`], e.g. RC Booster <-> Fuzz Face); then, and across
    /// families, they take the new model's defaults. Across families the old family's settings go.
    /// A block that lands on a multi-band EQ model without bands of its own gets that panel's
    /// starting bands ([`crate::catalog::settings::eq_start`]), so what the panel shows is what
    /// plays. Returns false when the block already is that model.
    pub fn set_model(&mut self, model: &str, defaults: [u8; 4]) -> bool {
        if self.model == model {
            return false;
        }
        let old = self.family();
        if !crate::catalog::knobs_carry_over(&self.model, model) {
            self.p = defaults;
        }
        self.model = model.to_string();
        if self.family() != old {
            self.tone = None;
            self.eq = None;
            self.eq_cut = None;
            self.mtap = None;
            self.twin = None;
            self.sync = None;
            self.cab_mic = None;
            self.assets.clear();
        }
        if self.eq.is_none() {
            self.eq = crate::catalog::model(model).and_then(|m| m.extras.eq_panel).and_then(crate::catalog::settings::eq_start);
        }
        true
    }

    /// Takes `src`'s model, knobs and settings, keeping its own uid, lane and on/off (paste, or
    /// applying a saved favourite).
    pub fn paste_from(&mut self, src: &ChainBlock) {
        let keep = (self.uid, self.lane, self.enabled);
        *self = src.clone();
        (self.uid, self.lane, self.enabled) = keep;
    }
}

/// What a Twin Echo's own settings play; `None` for every other model, which may keep them but has no use for them.
fn twin_plays(b: &ChainBlock) -> Option<(u8, u8, u8)> {
    let t = b.twin.unwrap_or_default();
    (b.model == "delay.twin").then(|| (t.rate(), t.sat(), t.spacing()))
}

fn lane_rank(l: Lane) -> u8 {
    match l {
        Lane::Pre => 0,
        Lane::A => 1,
        Lane::B => 2,
        Lane::Post => 3,
    }
}

impl Chain {
    fn index_of(&self, uid: u32) -> Option<usize> {
        self.blocks.iter().position(|b| b.uid == uid)
    }

    /// Adds a block (a fresh uid is given to it) at `at` (clamped), returning its uid.
    pub fn insert(&mut self, at: usize, mut block: ChainBlock) -> u32 {
        block.uid = self.next_uid();
        let uid = block.uid;
        let at = at.min(self.blocks.len());
        self.blocks.insert(at, block);
        uid
    }

    /// Adds a block at the end of `lane` (in serial mode: the end of the chain).
    pub fn push_to_lane(&mut self, mut block: ChainBlock, lane: Lane) -> u32 {
        block.lane = lane;
        let at = self.lane_end(lane);
        self.insert(at, block)
    }

    pub fn remove(&mut self, uid: u32) -> Option<ChainBlock> {
        let i = self.index_of(uid)?;
        Some(self.blocks.remove(i))
    }

    /// Where a block appended to `lane` goes in the list: after that lane's last block, else
    /// before the first block of a later lane.
    fn lane_end(&self, lane: Lane) -> usize {
        if !self.split.enabled {
            return self.blocks.len();
        }
        if let Some(i) = self.blocks.iter().rposition(|b| b.lane == lane) {
            return i + 1;
        }
        self.blocks.iter().position(|b| lane_rank(b.lane) > lane_rank(lane)).unwrap_or(self.blocks.len())
    }

    /// Drag and drop onto another block: `uid` takes `target`'s place (and its lane). Dragging
    /// forward lands after the target, dragging back lands before it, so the dropped block ends
    /// up exactly where the user let go.
    pub fn move_onto(&mut self, uid: u32, target: u32) -> bool {
        if uid == target {
            return false;
        }
        let (Some(from), Some(to)) = (self.index_of(uid), self.index_of(target)) else { return false };
        let lane = self.blocks[to].lane;
        let mut b = self.blocks.remove(from);
        b.lane = lane;
        let to = self.index_of(target).expect("target still there");
        let at = if from <= to { to + 1 } else { to };
        self.blocks.insert(at, b);
        true
    }

    /// Drop onto a lane's background: append to that lane.
    pub fn move_to_lane(&mut self, uid: u32, lane: Lane) -> bool {
        let Some(from) = self.index_of(uid) else { return false };
        let mut b = self.blocks.remove(from);
        b.lane = lane;
        let at = self.lane_end(lane);
        self.blocks.insert(at, b);
        true
    }

    /// Switches a block to another model ([`ChainBlock::set_model`]).
    pub fn set_model(&mut self, uid: u32, model: &str, defaults: [u8; 4]) -> bool {
        self.block_mut(uid).is_some_and(|b| b.set_model(model, defaults))
    }

    /// Paste: `uid` takes `src`'s model, knobs and settings; it keeps its own uid, lane and on/off.
    pub fn paste_onto(&mut self, uid: u32, src: &ChainBlock) -> bool {
        let Some(b) = self.block_mut(uid) else { return false };
        b.paste_from(src);
        true
    }

    /// What differs from `saved`, block by block (matched by uid), then chain-wide.
    pub fn changes(&self, saved: &Chain) -> Vec<Change> {
        let mut out = Vec::new();
        if self.name != saved.name {
            out.push(Change::Name);
        }
        for b in &self.blocks {
            let Some(s) = saved.block(b.uid) else {
                out.push(Change::Added { uid: b.uid });
                continue;
            };
            if b.model != s.model {
                out.push(Change::Model { uid: b.uid, saved: s.model.clone() });
            } else {
                for i in 0..4 {
                    if b.p[i] != s.p[i] {
                        out.push(Change::Param { uid: b.uid, idx: i, saved: s.p[i] });
                    }
                }
            }
            if b.enabled != s.enabled {
                out.push(Change::Enabled { uid: b.uid, saved: s.enabled });
            }
            if b.lane != s.lane && self.split.enabled {
                out.push(Change::Lane { uid: b.uid, saved: s.lane });
            }
            if b.tone != s.tone || b.eq != s.eq || b.eq_cut != s.eq_cut || b.cab_mic != s.cab_mic || b.mtap != s.mtap || twin_plays(b) != twin_plays(s) || b.sync != s.sync {
                out.push(Change::Settings { uid: b.uid });
            }
            for a in &b.assets {
                if s.asset(&a.role).map(|x| (&x.sha256, &x.path, &x.name)) != Some((&a.sha256, &a.path, &a.name)) {
                    out.push(Change::Asset { uid: b.uid, role: a.role.clone() });
                }
            }
            for a in &s.assets {
                if b.asset(&a.role).is_none() {
                    out.push(Change::Asset { uid: b.uid, role: a.role.clone() });
                }
            }
        }
        for s in &saved.blocks {
            if self.block(s.uid).is_none() {
                out.push(Change::Removed { uid: s.uid, model: s.model.clone() });
            }
        }
        let order = |c: &Chain| c.processing_order().iter().map(|b| b.uid).collect::<Vec<_>>();
        let (mine, theirs) = (order(self), order(saved));
        let common = |a: &[u32], other: &Chain| a.iter().copied().filter(|u| other.block(*u).is_some()).collect::<Vec<_>>();
        if common(&mine, saved) != common(&theirs, self) {
            out.push(Change::Order);
        }
        if self.volume != saved.volume {
            out.push(Change::Volume { saved: saved.volume });
        }
        if self.split != saved.split {
            out.push(Change::Split);
        }
        if self.bpm != saved.bpm {
            out.push(Change::Bpm);
        }
        out
    }

    /// Sets every tempo-synced knob to its note value at the chain's tempo, so the readout
    /// follows the beat (a synced delay also gets the note's exact length, see
    /// [`crate::engine::Settings::of`]). Returns whether a knob moved. A block whose sync id or
    /// model is unknown is left alone.
    pub fn apply_tempo(&mut self) -> bool {
        let Some(bpm) = self.bpm.filter(|b| b.is_finite() && *b > 0.0) else { return false };
        let mut moved = false;
        for b in &mut self.blocks {
            let Some(div) = b.sync.as_deref().and_then(crate::catalog::TempoDiv::by_id) else { continue };
            let Some(spec) = crate::catalog::model(&b.model) else { continue };
            let Some(i) = spec.tempo_param() else { continue };
            if let Some(v) = spec.params[i].synced_value(div, bpm) {
                moved |= b.p[i] != v;
                b.p[i] = v;
            }
        }
        moved
    }

    /// Blocks of `family`, in processing order.
    pub fn blocks_of(&self, family: Family) -> impl Iterator<Item = &ChainBlock> {
        self.processing_order().into_iter().filter(move |b| b.family() == Some(family))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(ids: &[&str]) -> Chain {
        let mut c = Chain::default();
        for (i, id) in ids.iter().enumerate() {
            c.blocks.push(ChainBlock::new(i as u32 + 1, *id, [64; 4]));
        }
        c
    }

    fn uids(c: &Chain) -> Vec<u32> {
        c.processing_order().iter().map(|b| b.uid).collect()
    }

    #[test]
    fn drag_lands_where_dropped() {
        let mut c = chain(&["gate.a", "drive.b", "eq.c", "delay.d"]);
        assert!(c.move_onto(1, 3)); // forward: after the target
        assert_eq!(uids(&c), vec![2, 3, 1, 4]);
        assert!(c.move_onto(4, 2)); // back: before the target
        assert_eq!(uids(&c), vec![4, 2, 3, 1]);
        assert!(!c.move_onto(4, 4));
    }

    #[test]
    fn lanes() {
        let mut c = chain(&["gate.a", "drive.b", "eq.c"]);
        c.split.enabled = true;
        c.move_to_lane(2, Lane::B);
        c.move_to_lane(3, Lane::A);
        assert_eq!(uids(&c), vec![1, 3, 2]);
        let u = c.push_to_lane(ChainBlock::new(0, "reverb.x", [1; 4]), Lane::Post);
        let u2 = c.push_to_lane(ChainBlock::new(0, "mod.y", [1; 4]), Lane::A);
        assert_eq!(uids(&c), vec![1, 3, u2, 2, u]);
        // Dropping onto a block in another lane moves it into that lane.
        c.move_onto(1, 2);
        assert_eq!(c.block(1).unwrap().lane, Lane::B);
    }

    #[test]
    fn model_change_keeps_knobs_within_family_only() {
        let mut c = chain(&["drive.ts808"]);
        c.blocks[0].p = [1, 2, 3, 4];
        c.set_model(1, "drive.sd1", [9; 4]);
        assert_eq!(c.blocks[0].p, [1, 2, 3, 4]);
        c.set_model(1, "delay.tape", [9; 4]);
        assert_eq!(c.blocks[0].p, [9; 4]);
        // Boost / Fuzz: RC Booster <-> Fuzz Face is another circuit, Germanium <-> Silicon is not.
        let mut c = chain(&["drive2.rc_booster"]);
        c.blocks[0].p = [1, 2, 3, 4];
        c.set_model(1, "drive2.fuzz_ge", [100, 64, 60, 127]);
        assert_eq!(c.blocks[0].p, [100, 64, 60, 127]);
        c.blocks[0].p = [5, 6, 7, 8];
        c.set_model(1, "drive2.fuzz_si", [100, 64, 60, 127]);
        assert_eq!(c.blocks[0].p, [5, 6, 7, 8]);
        c.set_model(1, "drive2.rc_booster", [40, 64, 64, 64]);
        assert_eq!(c.blocks[0].p, [40, 64, 64, 64]);
    }

    #[test]
    fn the_twin_echos_settings_stay_within_delay_and_count_as_a_change() {
        use crate::dsp::twin::{TwinCfg, RATE_DEFAULT, SAT_DEFAULT};
        let mut c = chain(&["delay.twin"]);
        let saved = c.clone();
        c.blocks[0].twin = Some(TwinCfg { rate: RATE_DEFAULT, sat: SAT_DEFAULT, spacing: 90 });
        assert_eq!(c.changes(&saved), [], "the defaults written out are the same sound");
        c.blocks[0].twin = Some(TwinCfg { spacing: 2, ..Default::default() });
        assert_eq!(c.changes(&saved), [Change::Settings { uid: 1 }]);
        // another Delay keeps them, but doesn't play them
        let reverse = chain(&["delay.reverse"]);
        let mut kept = reverse.clone();
        kept.blocks[0].twin = c.blocks[0].twin;
        assert_eq!(kept.changes(&reverse), []);
        c.set_model(1, "delay.tape", [9; 4]);
        assert!(c.blocks[0].twin.is_some(), "still there when Twin Echo comes back");
        c.set_model(1, "reverb.hall", [9; 4]);
        assert!(c.blocks[0].twin.is_none());
    }

    #[test]
    fn switching_into_a_multi_band_eq_brings_its_starting_bands() {
        use crate::catalog::{settings, EqPanel};
        let mut b = ChainBlock::new(1, "drive.ts808", [1, 2, 3, 4]);
        assert!(b.set_model("eq.three_band", [64; 4]));
        assert_eq!(b.eq, None, "a tone stack has no bands");
        assert!(b.set_model("eq.param3", [64; 4]));
        let eq = b.eq.expect("3-band parametric gets its bands");
        assert_eq!(Some(eq), settings::eq_start(EqPanel::Parametric3));
        assert_eq!(eq.bands[1].freq_cc, settings::eq_freq_cc(800.0));
        // Bands the user set stay when the voicing changes within the family.
        let mut mine = eq;
        mine.bands[0].gain_cc = 90;
        b.eq = Some(mine);
        b.set_model("eq.mesa5", [64; 4]);
        assert_eq!(b.eq, Some(mine));
        // A family change clears them.
        b.set_model("delay.tape", [9; 4]);
        assert_eq!((b.eq, b.p), (None, [9; 4]));
        assert!(!b.set_model("delay.tape", [0; 4]));
    }

    #[test]
    fn paste_keeps_identity() {
        let mut c = chain(&["drive.ts808", "delay.tape"]);
        c.split.enabled = true;
        c.blocks[1].lane = Lane::B;
        c.blocks[1].enabled = false;
        let src = ChainBlock::new(99, "drive.sd1", [5; 4]);
        c.paste_onto(2, &src);
        let b = c.block(2).unwrap();
        assert_eq!((b.uid, b.lane, b.enabled, b.model.as_str(), b.p), (2, Lane::B, false, "drive.sd1", [5; 4]));
    }

    #[test]
    fn changes_against_saved() {
        let saved = chain(&["gate.a", "drive.b", "eq.c"]);
        let mut c = saved.clone();
        assert!(c.changes(&saved).is_empty());
        c.blocks[1].p[2] = 1;
        c.blocks[0].enabled = false;
        c.move_onto(3, 1);
        c.remove(2);
        c.push_to_lane(ChainBlock::new(0, "reverb.x", [1; 4]), Lane::Pre);
        c.volume = 80;
        let ch = c.changes(&saved);
        assert!(ch.contains(&Change::Enabled { uid: 1, saved: true }));
        assert!(ch.contains(&Change::Removed { uid: 2, model: "drive.b".into() }));
        assert!(ch.contains(&Change::Added { uid: 4 }));
        assert!(ch.contains(&Change::Order));
        assert!(ch.contains(&Change::Volume { saved: 64 }));
    }
}
