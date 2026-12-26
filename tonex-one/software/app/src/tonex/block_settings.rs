//! What a block is set to beyond its type and four knobs (#102): the 4-Tap delay's taps, a delay's
//! or reverb's wet cuts, ducking, Kill Dry and Shimmer interval, the Freeze's Motion, the gate's
//! key source, an EQ's bands and cuts, the Dynamic EQ, tempo sync and a cab's mics.
//!
//! One record, read by [`TonexManager::block_extras`] and put back by
//! [`TonexManager::apply_block_extras`], so a saved favourite and a copied block carry the same
//! settings. It goes back through the intents the editors send, so the pedal gets each setting the
//! way it does from its own panel, and the whole recall is one undo step.
//!
//! Files (NAM captures, IRs) are not in it: Copy / Paste carries those itself, favourites don't.

use super::*;
use pod_midi::tonex::{TonexEqBlockCut, TonexMtapUnit};
use serde::{Deserialize, Serialize};

/// A block's settings beyond type and knobs. Each field is read only for the categories it
/// belongs to; the others stay `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockExtras {
    /// The category the record was read from (`fx_effective_block`): it says which fields apply.
    pub category: usize,
    /// Delay: its own taps, `None` = the original ones (25 / 50 / 75 / 100 % of Time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taps: Option<TonexMtapUnit>,
    /// Delay, reverb, freeze and gate: the preset's tone settings, of which only the category's
    /// own fields are put back ([`merge_tone`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<TonexFxToneCfg>,
    /// EQ: the bands (the first EQ block's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<MultiBandEqCfg>,
    /// EQ: Low / High Cut and slopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<TonexEqBlockCut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dyneq: Option<TonexDynEqCfg>,
    /// Delay and modulation: the beat division (`Free` = its own Time / Rate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<TempoSubdiv>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cab_mic: Option<TonexCabMicCfg>,
    /// v1.6 per-block extra parameters (`fx_ext_p[block]`, e.g. Kill Dry, Drip, Modulation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_ext_p: Option<[u8; 4]>,
    /// v1.6 per-block output level trim (`fx_out_vol[block]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_out_vol: Option<u8>,
}

/// `into` with `category`'s own tone fields taken from `from`; the other categories' stay.
pub fn merge_tone(category: usize, from: &TonexFxToneCfg, into: TonexFxToneCfg) -> TonexFxToneCfg {
    let mut t = into;
    match category {
        FX_DELAY => {
            t.dly_lo_cc = from.dly_lo_cc;
            t.dly_hi_cc = from.dly_hi_cc;
            t.dly_duck_cc = from.dly_duck_cc;
            t.set_dly_kill_dry(from.dly_kill_dry());
        }
        FX_REVERB => {
            t.rev_lo_cc = from.rev_lo_cc;
            t.rev_hi_cc = from.rev_hi_cc;
            t.rev_ext = from.rev_ext;
        }
        FX_FREEZE => t.frz_motion_cc = from.frz_motion_cc,
        FX_GATE => t.set_gate_sidechain(from.gate_sidechain()),
        FX_COMP => t.set_comp_hiss_guard(from.comp_hiss_guard()),
        _ => {}
    }
    t
}

impl TonexManager {
    /// What block `block` is set to beyond its type and knobs.
    pub fn block_extras(&self, block: usize) -> BlockExtras {
        let category = fx_effective_block(block, self.fx[block].model);
        let mut x = BlockExtras { category, ..BlockExtras::default() };
        match category {
            FX_DELAY => {
                x.taps = self.mtap.for_block(block as u8).copied();
                x.tone = Some(self.fx_tone);
            }
            FX_REVERB | FX_FREEZE | FX_GATE | FX_COMP => x.tone = Some(self.fx_tone),
            FX_EQ => {
                x.eq = Some(self.eq_ext.for_block(block));
                x.cut = Some(self.eq_cut_for_block(block));
            }
            FX_DYNEQ if fx_sub_model(block, self.fx[block].model) == pod_midi::tonex::FXEXT_DYNEQ => {
                x.dyneq = Some(self.dyneq.for_block(block));
            }
            FX_CAB1 | FX_CAB2 => x.cab_mic = Some(self.cab_mics[usize::from(block == FX_CAB2)]),
            _ => {}
        }
        if pod_midi::tonex_tempo::tempo_kind(block, self.fx[block].model).is_some() {
            x.tempo = Some(self.tempo.get(block));
        }
        if block < FX_NUM_BLOCKS {
            x.fx_ext_p = Some(self.v16_extras.fx_ext_p[block]);
            x.fx_out_vol = Some(self.v16_extras.fx_out_vol[block]);
        }
        x
    }

    /// Puts `x` back on block `block`, which plays `x.category` by now. Only what changes is sent, but tempo sync always.
    pub(crate) fn apply_block_extras(&mut self, block: usize, x: &BlockExtras) {
        if block >= FX_NUM_BLOCKS || fx_effective_block(block, self.fx[block].model) != x.category {
            return;
        }
        if x.category == FX_DELAY {
            let mut cfg = self.mtap;
            cfg.set_for_block(block as u8, x.taps);
            if cfg != self.mtap {
                self.apply(TonexIntent::SetMtap(cfg));
            }
        }
        let mut inherited_kd_override = None;
        if let Some(from) = &x.tone {
            let mut tone = merge_tone(x.category, from, self.fx_tone);
            if x.category == FX_DELAY && self.supports_v148() {
                // Keep the destination preset's global Kill Dry unchanged so pasting one delay
                // never leaks to another delay block; resolve legacy INHERIT per block instead.
                let dst_global_kd = self.fx_tone.dly_kill_dry();
                tone.set_dly_kill_dry(dst_global_kd);
                if from.dly_kill_dry() != dst_global_kd {
                    inherited_kd_override = Some(if from.dly_kill_dry() {
                        tonex::DLY_KILL_DRY_ON
                    } else {
                        tonex::DLY_KILL_DRY_OFF
                    });
                }
            }
            if tone != self.fx_tone {
                self.apply(TonexIntent::SetFxTone(tone));
            }
        }
        if let Some(mut eq) = x.eq {
            let cur_eq = self.eq_ext.for_block(block);
            // A secondary EQ block keeps its cuts separate in `x.cut`.
            if block != FX_EQ {
                eq.low_cut_cc = cur_eq.low_cut_cc;
                eq.high_cut_cc = cur_eq.high_cut_cc;
            }
            if eq != cur_eq {
                self.apply(TonexIntent::SetEqExt { block, cfg: eq });
            }
        }
        if let Some(c) = x.cut {
            let cur = self.eq_cut_for_block(block);
            if (c.lo_cc, c.hi_cc, c.lo_slope, c.hi_slope) != (cur.lo_cc, cur.hi_cc, cur.lo_slope, cur.hi_slope) {
                self.apply(TonexIntent::SetEqBlockCut {
                    blk: block,
                    lo_cc: c.lo_cc,
                    hi_cc: c.hi_cc,
                    lo_slope: c.lo_slope,
                    hi_slope: c.hi_slope,
                });
            }
        }
        if let Some(cfg) = x.dyneq {
            if cfg != self.dyneq.for_block(block) {
                self.apply(TonexIntent::SetDynEq { block, cfg });
            }
        }
        // Always, also when the division looks unchanged: the knobs sent just before take a synced
        // block off the beat on the pedal (a Time / Rate set by hand is free time there).
        if let Some(subdiv) = x.tempo {
            self.apply(TonexIntent::SetTempoSync { block, subdiv });
        }
        if let (Some(cfg), FX_CAB1 | FX_CAB2) = (x.cab_mic, block) {
            let unit = usize::from(block == FX_CAB2);
            if cfg != self.cab_mics[unit] {
                self.apply(TonexIntent::SetCabMic { unit, cfg });
            }
        }
        if let Some(mut params) = x.fx_ext_p {
            if x.category == FX_DELAY
                && self.supports_v148()
                && params[0] == tonex::DLY_KILL_DRY_INHERIT
            {
                if let Some(ov) = inherited_kd_override {
                    params[0] = ov;
                }
            }
            if params != self.v16_extras.fx_ext_p[block] {
                self.apply(TonexIntent::SetV16FxExtP { block, params });
            }
        } else if x.category == FX_DELAY && self.supports_v148() {
            if let Some(from) = &x.tone {
                let want_p0 = if from.dly_kill_dry() == self.fx_tone.dly_kill_dry() {
                    tonex::DLY_KILL_DRY_INHERIT
                } else if from.dly_kill_dry() {
                    tonex::DLY_KILL_DRY_ON
                } else {
                    tonex::DLY_KILL_DRY_OFF
                };
                if self.v16_extras.fx_ext_p[block][0] != want_p0 {
                    let mut params = self.v16_extras.fx_ext_p[block];
                    params[0] = want_p0;
                    self.apply(TonexIntent::SetV16FxExtP { block, params });
                }
            }
        }
        let target_vol = x.fx_out_vol.unwrap_or(0);
        if norm_fx_out_vol(target_vol) != norm_fx_out_vol(self.v16_extras.fx_out_vol[block]) {
            self.apply(TonexIntent::SetV16FxOutVol { block, vol: target_vol });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mgr() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m
    }

    /// A delay with its own taps, wet cuts, ducking, Kill Dry and a beat division.
    fn dress_delay(m: &mut TonexManager) {
        let mut cfg = m.mtap;
        let mut u = TonexMtapUnit::default();
        u.taps[0].time = 11;
        u.taps[1].lvl = 99;
        u.taps[2].pan = 10;
        u.taps[3].fb = 77;
        cfg.set_for_block(FX_DELAY as u8, Some(u));
        m.apply(TonexIntent::SetMtap(cfg));
        let mut tone = m.fx_tone;
        tone.dly_lo_cc = 40;
        tone.dly_hi_cc = 90;
        tone.dly_duck_cc = 64;
        tone.set_dly_kill_dry(true);
        tone.rev_lo_cc = 5; // the reverb's: a delay favourite leaves it alone
        m.apply(TonexIntent::SetFxTone(tone));
        m.apply(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Dotted8th });
    }

    #[test]
    fn a_delay_favourite_brings_back_taps_wet_settings_and_tempo() {
        let mut m = mgr();
        dress_delay(&mut m);
        let saved = m.block_extras(FX_DELAY);
        let (model, p) = (fx_sub_model(FX_DELAY, m.fx[FX_DELAY].model), m.fx[FX_DELAY].p);

        // Everything back to plain: original taps, no cuts, Free.
        let mut m2 = mgr();
        m2.fx_tone.rev_lo_cc = 33;
        m2.apply(TonexIntent::ApplyFxPreset { block: FX_DELAY, model, p, extras: Some(saved.clone()) });
        assert_eq!(m2.mtap.for_block(FX_DELAY as u8).map(|u| u.taps), m.mtap.for_block(FX_DELAY as u8).map(|u| u.taps));
        assert_eq!((m2.fx_tone.dly_lo_cc, m2.fx_tone.dly_hi_cc, m2.fx_tone.dly_duck_cc), (40, 90, 64));
        assert!(!m2.fx_tone.dly_kill_dry(), "v1.4.8+ keeps global Kill Dry unchanged so other delays stay unaffected");
        assert!(m2.delay_kill_dry_for(FX_DELAY), "recalled delay preserves its Kill Dry per-block");
        assert_eq!(m2.v16_extras.fx_ext_p[FX_DELAY][0], tonex::DLY_KILL_DRY_ON);
        assert_eq!(m2.fx_tone.rev_lo_cc, 33, "a delay favourite leaves the reverb's settings alone");
        assert_eq!(m2.tempo.get(FX_DELAY), TempoSubdiv::Dotted8th);
        assert_eq!(m2.block_extras(FX_DELAY).taps, saved.taps);
    }

    #[test]
    fn a_favourite_with_the_original_taps_gives_a_tapped_delay_its_original_taps_back() {
        let plain = mgr().block_extras(FX_DELAY);
        assert_eq!(plain.taps, None);
        let mut m = mgr();
        dress_delay(&mut m);
        let (model, p) = (fx_sub_model(FX_DELAY, m.fx[FX_DELAY].model), m.fx[FX_DELAY].p);
        m.apply(TonexIntent::ApplyFxPreset { block: FX_DELAY, model, p, extras: Some(plain) });
        assert!(m.mtap.for_block(FX_DELAY as u8).is_none());
    }

    #[test]
    fn a_studio_preset_or_an_old_favourite_keeps_the_taps() {
        let mut m = mgr();
        dress_delay(&mut m);
        let before = m.mtap;
        let (model, p) = (fx_sub_model(FX_DELAY, m.fx[FX_DELAY].model), m.fx[FX_DELAY].p);
        m.apply(TonexIntent::ApplyFxPreset { block: FX_DELAY, model, p, extras: None });
        assert_eq!(m.mtap, before);
    }

    #[test]
    fn recalling_a_favourite_is_one_undo_step() {
        let mut m = mgr();
        let plain_tone = m.fx_tone;
        let mut src = mgr();
        dress_delay(&mut src);
        let x = src.block_extras(FX_DELAY);
        let (model, p) = (fx_sub_model(FX_DELAY, m.fx[FX_DELAY].model), m.fx[FX_DELAY].p);
        m.apply(TonexIntent::ApplyFxPreset { block: FX_DELAY, model, p, extras: Some(x) });
        assert!(m.mtap.for_block(FX_DELAY as u8).is_some());
        m.apply(TonexIntent::Undo);
        assert!(m.mtap.for_block(FX_DELAY as u8).is_none());
        assert_eq!(m.fx_tone, plain_tone);
        assert_eq!(m.tempo.get(FX_DELAY), TempoSubdiv::Free);
    }

    #[test]
    fn copy_paste_carries_the_taps_and_wet_settings_and_is_one_undo_step() {
        let mut m = mgr();
        dress_delay(&mut m);
        m.apply(TonexIntent::CopyFxBlock(FX_DELAY));
        let copied = m.copied_fx.clone().expect("copied");
        assert_eq!(copied.extras, m.block_extras(FX_DELAY));

        // Change it (an undo step of its own), then paste the copy back over it.
        let mut tone = m.fx_tone;
        tone.dly_lo_cc = 0;
        m.apply(TonexIntent::SetFxTone(tone));
        m.apply(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Quarter });
        m.apply(TonexIntent::PasteFxBlock(FX_DELAY));
        assert_eq!(m.block_extras(FX_DELAY), copied.extras);

        // The paste is one step, and the steps before it are still there.
        m.apply(TonexIntent::Undo);
        assert_eq!((m.fx_tone.dly_lo_cc, m.tempo.get(FX_DELAY)), (0, TempoSubdiv::Quarter));
        m.apply(TonexIntent::Undo);
        assert_eq!(m.tempo.get(FX_DELAY), TempoSubdiv::Dotted8th);
    }

    /// Offline (no pedal), a Cab paste still gives the live preset the copied IR, so a Save keeps it.
    #[test]
    fn an_offline_cab_paste_keeps_the_copied_ir() {
        let mut m = mgr();
        m.fx[FX_CAB1].model = 0;
        m.live_cab_ir[0] = Some("C:/IRs/v30.wav".into());
        m.live_cab_ir_name[0] = "V30".into();
        m.apply(TonexIntent::CopyFxBlock(FX_CAB1));
        m.apply(TonexIntent::PasteFxBlock(FX_CAB2));
        assert_eq!(m.live_cab_ir[1].as_deref(), Some("C:/IRs/v30.wav"));
        assert_eq!(m.live_cab_ir_name[1], "V30");
    }

    #[test]
    fn favourites_saved_before_the_fix_still_load() {
        let old = r#"[{"block":3,"name":"Slapback","model":4,"p":[1,2,3,4]}]"#;
        let items: Vec<crate::fx_favorites::FxPresetEntry> = serde_json::from_str(old).unwrap();
        assert!(items[0].extras.is_none());
        let mut m = mgr();
        dress_delay(&mut m);
        let entry = crate::fx_favorites::FxPresetEntry {
            block: FX_DELAY,
            name: "4-Tap".into(),
            model: 0,
            p: [0; 4],
            extras: Some(m.block_extras(FX_DELAY)),
        };
        let back: crate::fx_favorites::FxPresetEntry = serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(back.extras, entry.extras);
    }

    #[test]
    fn comp_hiss_guard_travels_with_favourites_and_copy_paste() {
        let mut m = mgr();
        assert!(m.fx_tone.comp_hiss_guard());
        let mut tone = m.fx_tone;
        tone.set_comp_hiss_guard(false);
        m.apply(TonexIntent::SetFxTone(tone));
        let fav = m.block_extras(FX_COMP);
        assert!(fav.tone.is_some_and(|t| !t.comp_hiss_guard()));

        let mut m2 = mgr();
        let (model, p) = (fx_sub_model(FX_COMP, m2.fx[FX_COMP].model), m2.fx[FX_COMP].p);
        m2.apply(TonexIntent::ApplyFxPreset { block: FX_COMP, model, p, extras: Some(fav) });
        assert!(!m2.fx_tone.comp_hiss_guard());

        m.apply(TonexIntent::CopyFxBlock(FX_COMP));
        let mut on = m.fx_tone;
        on.set_comp_hiss_guard(true);
        m.apply(TonexIntent::SetFxTone(on));
        assert!(m.fx_tone.comp_hiss_guard());
        m.apply(TonexIntent::PasteFxBlock(FX_COMP));
        assert!(!m.fx_tone.comp_hiss_guard());
    }

    #[test]
    fn legacy_block_extras_without_fx_out_vol_resets_hidden_trim() {
        let mut m = mgr();
        m.apply(TonexIntent::SetV16FxOutVol { block: FX_COMP, vol: 90 });
        assert_eq!(m.v16_extras.fx_out_vol[FX_COMP], 90);
        let mut legacy = m.block_extras(FX_COMP);
        legacy.fx_out_vol = None;
        let (model, p) = (fx_sub_model(FX_COMP, m.fx[FX_COMP].model), m.fx[FX_COMP].p);
        m.apply(TonexIntent::ApplyFxPreset { block: FX_COMP, model, p, extras: Some(legacy) });
        assert_eq!(m.v16_extras.fx_out_vol[FX_COMP], 0);
    }
}
