//! What a preset costs in ToneX One DSP CPU, estimated without the pedal (r/tonex request #114).
//!
//! The pedal measures its CPU itself (the ping reply), so the app only knows it while connected.
//! This table holds what each block costs on the pedal, measured on firmware v1.3.46 with
//! `nam-a2/fw/cpu_cost_probe.py` (one block at a time, minus the empty chain) and the NAM capture
//! by switching it off in a real preset. Adding them up gave 53 % for a preset the pedal read at
//! 54 %. Percent of the 1 ms audio block.

use crate::tonex::{
    fx_effective_block, fx_sub_model, TonexFxBlock, FX_ACOUSTIC, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY,
    FX_DRIVE, FX_DRIVE2, FX_EQ, FX_FEEDBACK, FX_FILTER, FX_FREEZE, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1,
    FX_NAM2, FX_NUM_BLOCKS, FX_PITCH, FX_REVERB,
};

/// The empty chain: input, output, meters, the switch fade.
pub const BASE: f32 = 3.0;
/// One NAM A2 Lite capture.
pub const NAM_CAPTURE: f32 = 30.0;
/// One cab (built-in or a 1024-sample IR: the same convolution).
pub const CAB: f32 = 8.0;
/// A 2048-sample IR: twice the partitions, the same FFTs (not measured: from the 1024 cost).
pub const CAB_LONG: f32 = 14.0;
/// Delay, Reverb and Pitch each have memory for two blocks; a third one doesn't run.
const TIME_INSTANCES: usize = 2;

/// Built-in amps (NAM block model 1..=16).
const AMP_BUILTIN: [f32; 16] = [5.0, 6.0, 5.0, 8.0, 6.0, 8.0, 8.0, 8.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0, 6.0, 8.0];

/// An effect block by its type and sub-model (the firmware's sub-models 0..=7).
fn fx_cost(eff_blk: usize, sub: u8) -> f32 {
    let s = (sub & 7) as usize;
    let row: [f32; 8] = match eff_blk {
        FX_GATE => [1.0; 8],
        FX_COMP => [2.0; 8],
        FX_DRIVE => [1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 1.0, 1.0],
        // 3-band stacks 1 %; the multi-band EQs measured with their bands set in a real preset
        FX_EQ => [1.0; 8],
        FX_FILTER => [2.0; 8],
        FX_MOD => [2.0; 8],
        FX_MOD2 => [2.0, 2.0, 2.0, 1.0, 1.0, 2.0, 2.0, 2.0],
        // 6 = Harmonizer with guitar playing (its pitch tracker; silent it reads 3.5), 7 = Pitch Glide
        FX_PITCH => [3.0, 3.0, 6.0, 6.0, 3.0, 3.0, 5.5, 3.0],
        FX_DELAY => [6.0, 3.0, 3.0, 4.0, 5.5, 3.0, 17.0, 5.0], // 6 = 4-Tap Modulated, 7 = Reverse (measured)
        FX_REVERB => [4.0, 4.0, 4.0, 4.0, 6.0, 3.0, 3.0, 4.0], // 5, 6 = Studio Plate, Cloud (measured)
        FX_ACOUSTIC => [4.0, 4.0, 4.0, 4.0, 7.0, 7.0, 4.0, 4.0], // 4, 5 = 12-string
        FX_FREEZE => [5.0; 8],
        FX_DRIVE2 => [1.0; 8],
        // with guitar playing (fw v1.3.53; silent it costs ~0): its pitch tracking, peaks ~+13 %
        FX_FEEDBACK => [5.0, 6.0, 7.0, 6.5, 5.5, 4.0, 6.0, 5.5],
        _ => [0.0; 8],
    };
    row[s]
}

/// The estimate and what goes into it, biggest first.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuEstimate {
    pub total: f32,
    /// (block, effective block type, cost) for each block that costs something.
    pub parts: Vec<(usize, usize, f32)>,
}

impl CpuEstimate {
    /// Rounded to a whole percent, as the pedal reports it.
    pub fn percent(&self) -> u8 {
        self.total.round().clamp(0.0, 255.0) as u8
    }
}

/// What the pedal would read for this chain. `nam_capture[i]`: NAM 1 / NAM 2 holds a capture (a NAM
/// block on capture with none loaded costs nothing). `cab1_long`: Cab 1 plays a 2048-sample IR.
pub fn estimate(fx: &[TonexFxBlock; FX_NUM_BLOCKS], nam_capture: [bool; 2], cab1_long: bool) -> CpuEstimate {
    let mut parts = Vec::new();
    let mut time_used = [0usize; 3]; // delay, reverb, pitch
    for (blk, b) in fx.iter().enumerate() {
        if !b.enabled {
            continue;
        }
        let eff = fx_effective_block(blk, b.model);
        let cost = match blk {
            FX_NAM1 | FX_NAM2 => {
                if b.model >= 1 {
                    AMP_BUILTIN[((b.model - 1) as usize).min(15)]
                } else if nam_capture[(blk == FX_NAM2) as usize] {
                    NAM_CAPTURE
                } else {
                    0.0
                }
            }
            FX_CAB1 => if cab1_long { CAB_LONG } else { CAB },
            FX_CAB2 => if cab1_long { 0.0 } else { CAB }, // a long Cab 1 IR takes Cab 2's memory
            _ => {
                let kind = match eff {
                    FX_DELAY => Some(0),
                    FX_REVERB => Some(1),
                    FX_PITCH => Some(2),
                    _ => None,
                };
                if let Some(k) = kind {
                    time_used[k] += 1;
                    if time_used[k] > TIME_INSTANCES {
                        continue;
                    }
                }
                fx_cost(eff, fx_sub_model(blk, b.model))
            }
        };
        if cost > 0.0 {
            parts.push((blk, eff, cost));
        }
    }
    parts.sort_by(|a, b| b.2.total_cmp(&a.2));
    let total = BASE + parts.iter().map(|p| p.2).sum::<f32>();
    CpuEstimate { total, parts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::fx_encode_model;

    fn block(enabled: bool, model: u8) -> TonexFxBlock {
        TonexFxBlock { enabled, model, p: [64; 4] }
    }

    /// The preset measured on the pedal (2026-12-08): 54 % live, the table adds up to 53-54.
    #[test]
    fn matches_the_preset_measured_on_the_pedal() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_GATE] = block(true, 1);
        fx[FX_COMP] = block(true, 0);
        fx[FX_NAM1] = block(true, 0);
        fx[FX_EQ] = block(true, 6);
        fx[FX_MOD] = block(true, 0);
        fx[FX_DELAY] = block(true, 1);
        fx[FX_REVERB] = block(true, 0);
        fx[FX_CAB1] = block(true, 1);
        let e = estimate(&fx, [true, false], false);
        assert!((53..=55).contains(&e.percent()), "{}", e.total);
        assert_eq!(e.parts[0].0, FX_NAM1, "the capture is the biggest part");
    }

    #[test]
    fn bypassed_blocks_and_missing_captures_cost_nothing() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_NAM1] = block(true, 0);
        fx[FX_DELAY] = block(false, 6);
        assert_eq!(estimate(&fx, [false, false], false).total, BASE);
    }

    #[test]
    fn a_third_delay_has_no_memory_and_never_runs() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_DELAY] = block(true, 2);
        fx[FX_GATE] = block(true, fx_encode_model(FX_GATE, FX_DELAY, 2));
        fx[FX_MOD] = block(true, fx_encode_model(FX_MOD, FX_DELAY, 2));
        let e = estimate(&fx, [false, false], false);
        assert_eq!(e.parts.len(), 2);
        assert_eq!(e.total, BASE + 6.0);
    }

    #[test]
    fn a_long_cab_1_ir_costs_more_and_silences_cab_2() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_CAB1] = block(true, 0);
        fx[FX_CAB2] = block(true, 0);
        assert_eq!(estimate(&fx, [false, false], false).total, BASE + 2.0 * CAB);
        assert_eq!(estimate(&fx, [false, false], true).total, BASE + CAB_LONG);
    }

    #[test]
    fn effect_types_in_other_slots_cost_what_they_are() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_MOD2] = block(true, fx_encode_model(FX_MOD2, FX_DELAY, 6)); // 4-Tap in Mod 2's slot
        assert_eq!(estimate(&fx, [false, false], false).parts, vec![(FX_MOD2, FX_DELAY, 17.0)]);
    }
}
