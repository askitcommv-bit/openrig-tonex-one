//! A mapped controller moving a block's setting besides its four knobs (#158), when the app runs the mapping:
//! the same as the pedal's own MIDI map does (fw `set_fx_extra`).

use super::*;
use pod_midi::tonex_extras::{self, EXTRA_DUCKING, EXTRA_HIGH_CUT, EXTRA_INTERVAL, EXTRA_LOW_CUT, EXTRA_MOTION, EXTRA_OUTPUT_LEVEL};

impl TonexManager {
    /// Moves setting `idx` ([`tonex_extras`]) of `block` to a controller's `cc`. Nothing happens when the type
    /// the block plays has no such setting.
    pub(super) fn set_fx_extra(&mut self, block: usize, idx: u8, cc: u8) {
        let Some(model) = self.fx.get(block).map(|f| f.model) else { return };
        let Some(setting) = tonex_extras::of_block(block, model, idx) else { return };
        let v = setting.range.value(cc);
        let mut tone = self.fx_tone;
        let reverb = fx_effective_block(block, model) == FX_REVERB;
        match idx {
            // the one its card shows: a multi-band EQ's is part of its curve
            EXTRA_OUTPUT_LEVEL if tonex_extras::level_is_the_eqs_own(block, model) => {
                let cfg = MultiBandEqCfg { level_cc: v, ..self.eq_ext.for_block(block) };
                if cfg != self.eq_ext.for_block(block) {
                    self.apply(TonexIntent::SetEqExt { block, cfg });
                }
                return;
            }
            EXTRA_OUTPUT_LEVEL => {
                if self.v16_extras.fx_out_vol[block] != v {
                    self.apply(TonexIntent::SetV16FxOutVol { block, vol: v });
                }
                return;
            }
            EXTRA_LOW_CUT if reverb => tone.rev_lo_cc = v,
            EXTRA_LOW_CUT => tone.dly_lo_cc = v,
            EXTRA_HIGH_CUT if reverb => tone.rev_hi_cc = v,
            EXTRA_HIGH_CUT => tone.dly_hi_cc = v,
            EXTRA_DUCKING => tone.dly_duck_cc = v,
            EXTRA_MOTION => tone.frz_motion_cc = v,
            EXTRA_INTERVAL => tone.set_shimmer_interval(v),
            _ => {
                let mut params = self.v16_extras.fx_ext_p[block];
                if let Some(p) = params.get_mut(idx as usize).filter(|p| **p != v) {
                    *p = v;
                    self.apply(TonexIntent::SetV16FxExtP { block, params });
                }
                return;
            }
        }
        if tone != self.fx_tone {
            self.apply(TonexIntent::SetFxTone(tone));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pod_midi::map::Target;
    use pod_midi::router::{press_action, TonexAction};
    use pod_midi::tonex_extras::ExtraRange;

    fn sweep(m: &mut TonexManager, block: usize, idx: u8, cc: u8) {
        m.apply_midi_action(TonexAction::SetFxExtra { block, idx, value: cc });
    }

    /// Every setting of every type the pickers offer, from heel to toe: each one lands on its own setting and
    /// leaves all others alone.
    #[test]
    fn a_controller_moves_exactly_the_setting_it_is_mapped_to() {
        let mut moved = 0;
        for &(cat, sub, id) in pod_midi::tonex_models::CATALOG_IDS.iter().filter(|e| e.0 <= 15) {
            for e in tonex_extras::of_type(cat, sub).chain([&tonex_extras::OUTPUT_LEVEL]) {
                let mut m = TonexManager::new(egui::Context::default());
                let block = FX_DRIVE;
                m.fx[block].model = tonex::fx_type_byte(cat, sub);
                let read = |m: &TonexManager| {
                    let t = m.fx_tone;
                    let reverb = fx_effective_block(block, m.fx[block].model) == FX_REVERB;
                    match e.idx {
                        EXTRA_OUTPUT_LEVEL if cat == tonex::FXCAT_EQ && sub >= 4 => m.eq_ext.for_block(block).level_cc,
                        EXTRA_OUTPUT_LEVEL => m.v16_extras.fx_out_vol[block],
                        EXTRA_LOW_CUT => if reverb { t.rev_lo_cc } else { t.dly_lo_cc },
                        EXTRA_HIGH_CUT => if reverb { t.rev_hi_cc } else { t.dly_hi_cc },
                        EXTRA_DUCKING => t.dly_duck_cc,
                        EXTRA_MOTION => t.frz_motion_cc,
                        EXTRA_INTERVAL => t.shimmer_interval(),
                        i => m.v16_extras.fx_ext_p[block][i as usize],
                    }
                };
                for cc in [127, 0, 40, 127] {
                    sweep(&mut m, block, e.idx, cc);
                    assert_eq!(read(&m), e.range.value(cc), "{id} {} at {cc}", e.name);
                }
                let mut others = m.v16_extras.fx_ext_p;
                if let Some(p) = others[block].get_mut(e.idx as usize) {
                    *p = 0;
                }
                assert_eq!(others, TonexV16PresetExtras::default().fx_ext_p, "{id} {}: another setting moved", e.name);
                let own_level = e.idx == EXTRA_OUTPUT_LEVEL && !(cat == tonex::FXCAT_EQ && sub >= 4);
                assert_eq!(m.v16_extras.fx_out_vol[block] != 0, own_level, "{id} {}: the block's level", e.name);
                assert!(e.range != ExtraRange::FromOne || read(&m) == 127);
                moved += 1;
            }
        }
        assert!(moved > 100, "{moved}");
    }

    #[test]
    fn a_setting_the_type_does_not_have_is_left_alone() {
        let mut m = TonexManager::new(egui::Context::default());
        let before = (m.v16_extras, m.fx_tone);
        sweep(&mut m, FX_DRIVE, 0, 99); // an Overdrive
        sweep(&mut m, FX_DELAY, 0, 99); // its byte 0 is Kill Dry, which has a mapping of its own
        sweep(&mut m, FX_REVERB, EXTRA_DUCKING, 99);
        sweep(&mut m, FX_NUM_BLOCKS, EXTRA_OUTPUT_LEVEL, 99);
        assert_eq!((m.v16_extras, m.fx_tone), before);
        assert_eq!(press_action(&Target::TonexFxExtra { block: FX_DRIVE, idx: 4 }), None, "a key has no value to give it");
    }
}
