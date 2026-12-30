//! What a preset costs in ToneX One DSP CPU, estimated without the pedal (r/tonex request #114).
//!
//! The pedal measures its CPU itself (the ping reply), so the app only knows it while connected.
//! This table holds what each block costs on the pedal, measured on firmware v1.4.2
//! (`cpu_v142_tonex_one.json`, post-PR #81 L1 D-cache and PR #118/#119/#120) with
//! `nam-a2/fw/cpu_cost_probe.py` (one block at a time, minus the empty chain) and the NAM capture
//! by switching it off in a real preset. Adding them up gave 56.9 % for a reference preset the
//! pedal read at 55.08 % (min 55, max 56). Harmonizer (Pitch sub 6), triggered Freeze (subs
//! 0/1/4..7), and Feedbacker retain conservative active-playing values because a silent probe
//! skips pitch/feedback tracking. Percent of the 1 ms audio block.

use crate::tonex::{
    fx_effective_block, fx_sub_model, TonexFxBlock, DELAY_TWIN, FX_ACOUSTIC, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY,
    FX_DRIVE, FX_DRIVE2, FX_DYNEQ, FX_EQ, FX_FEEDBACK, FX_FILTER, FX_FREEZE, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1,
    FX_NAM2, FX_NUM_BLOCKS, FX_PITCH, FX_REVERB,
};

/// The empty chain: input, output, meters, the switch fade.
pub const BASE: f32 = 3.0;
/// One NAM A2 Lite capture.
pub const NAM_CAPTURE: f32 = 30.9;
/// One cab (built-in or a 1024-sample IR: the same convolution).
pub const CAB: f32 = 6.0;
/// A 2048-sample IR: twice the partitions, the same FFTs (scaled 1.75x from the 1024 cost).
pub const CAB_LONG: f32 = 10.5;
/// A 200 ms (9600-sample) Acoustic IR: 40-partition DTCM head + evenly-sliced SDRAM 2048-pt tail.
pub const CAB_AC200: f32 = 12.5;
/// A Twin Echo: two lines, twice the reads of a Modulated Delay. Measured on the pedal (a 4-Tap: 5.0).
const TWIN_ECHO: f32 = 6.0;
/// The IR Reverb's partitioned convolution (both channels, foreground and background stages).
const IR_REVERB: f32 = 15.0;
/// Delay, Reverb and Pitch each have memory for two blocks; a third one doesn't run.
const TIME_INSTANCES: usize = 2;

/// Built-in amps (NAM block model 1..=16).
const AMP_BUILTIN: [f32; 16] = [5.0, 6.0, 4.4, 7.0, 6.0, 7.0, 7.0, 7.0, 9.0, 8.0, 8.0, 9.0, 9.0, 8.0, 6.0, 7.0];

/// An effect block by its type and sub-model (the firmware's sub-models 0..=7, and the Delay's ninth).
fn fx_cost(eff_blk: usize, sub: u8) -> f32 {
    if (eff_blk, sub) == (FX_DELAY, DELAY_TWIN) {
        return TWIN_ECHO;
    }
    if (eff_blk, sub) == (FX_DYNEQ, crate::tonex::FXEXT_CONV_REVERB) {
        return IR_REVERB;
    }
    let s = (sub & 7) as usize;
    let row: [f32; 8] = match eff_blk {
        FX_GATE => [1.0; 8],
        FX_COMP => [2.0; 8],
        FX_DRIVE => [1.0; 8],
        // 3-band stacks ~1.1 %; multi-band EQs measured on FW v1.4.2
        FX_EQ => [1.1, 1.2, 1.1, 1.1, 1.0, 3.0, 3.0, 2.0],
        FX_FILTER => [2.0; 8],
        FX_MOD => [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5, 0.5],
        // 6 = Slicer (FW v1.4.2 live probe)
        FX_MOD2 => [2.0, 2.0, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        // 6 = Harmonizer retains 5.5 % active-playing value (silent probe read 2.38 without pitch tracking)
        // 5 = Drop Tune, with a chord playing (FW v1.4.15)
        FX_PITCH => [2.0, 2.0, 3.8, 4.0, 2.0, 2.9, 5.5, 2.0],
        FX_DELAY => [5.0, 3.0, 3.0, 4.0, 3.0, 2.8, 5.1, 3.1], // 6 = 4-Tap Modulated (5.1 % on v1.4.2), 7 = Reverse
        // 4 = Ambient Shimmer (10.1 % with #116 longer/fuller shimmer); 5, 6 = Studio Plate, Cloud; 7 = Shimmer Plate
        FX_REVERB => [7.0, 7.0, 7.0, 7.0, 10.1, 3.0, 3.4, 4.9],
        FX_ACOUSTIC => [4.9, 4.8, 4.9, 4.9, 8.0, 8.0, 4.9, 4.9], // 4, 5 = 12-string
        // 2 = Auto Swell (1.0 %), 3 = Grabber (3.0 %); triggered freeze subs 0/1/4..7 retain 5.0 %
        FX_FREEZE => [5.0, 5.0, 1.0, 3.0, 5.0, 5.0, 5.0, 5.0],
        // 3 = Bitcrush, 4 = Tape, 5 = Sag (FW v1.4.2 live probe)
        FX_DRIVE2 => [1.0, 1.0, 1.0, 1.0, 4.1, 3.0, 1.0, 1.0],
        // Retains active-playing values (silent probe read ~1.0 because Feedbacker only tracks when guitar plays)
        FX_FEEDBACK => [5.0, 6.0, 7.0, 6.5, 5.5, 4.0, 6.0, 5.5],
        // FXCAT_EXT: 0 = DynEQ (1.0 % on v1.4.2), 1 = Galactic, 2 = CyberCity, 3 = LoFi Delay,
        // 4 = LoFi Reverb, 5 = Resonator, 6 = FB Looper, 7 = Attack Doubler
        FX_DYNEQ => [1.0, 20.0, 14.1, 6.0, 10.0, 12.0, 5.1, 0.5],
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
    estimate_with_cab1(fx, nam_capture, cab1_long, false)
}

/// Like [`estimate`], distinguishing a 200 ms (9600-sample) Acoustic IR on Cab 1 (`cab1_ac200`).
pub fn estimate_with_cab1(
    fx: &[TonexFxBlock; FX_NUM_BLOCKS],
    nam_capture: [bool; 2],
    cab1_long: bool,
    cab1_ac200: bool,
) -> CpuEstimate {
    let cab1_takes_cab2 = cab1_long || cab1_ac200;
    let mut parts = Vec::new();
    let mut cat_used = [0usize; 5]; // delay, reverb, pitch, mod, rotary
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
            FX_CAB1 => if cab1_ac200 { CAB_AC200 } else if cab1_long { CAB_LONG } else { CAB },
            FX_CAB2 => if cab1_takes_cab2 { 0.0 } else { CAB }, // a long/200ms Cab 1 IR takes Cab 2's memory
            _ => {
                let sub = fx_sub_model(blk, b.model);
                let kind = match eff {
                    FX_DELAY => Some(0),
                    FX_REVERB => Some(1),
                    FX_PITCH => Some(2),
                    FX_MOD if crate::tonex::mod1_uses_pool(sub) => Some(3),
                    FX_MOD2 if sub == crate::tonex::MOD2_ROTARY_MODEL => Some(4),
                    _ => None,
                };
                if let Some(k) = kind {
                    cat_used[k] += 1;
                    if cat_used[k] > TIME_INSTANCES {
                        continue;
                    }
                }
                fx_cost(eff, sub)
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

    /// The preset measured on the pedal (FW v1.4.2): 55.08 % live (55-56), table sums to 56.9 %.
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
        assert!((54..=58).contains(&e.percent()), "{}", e.total);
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
        assert_eq!(estimate(&fx, [false, false], false).parts, vec![(FX_MOD2, FX_DELAY, 5.1)]);
        fx[FX_MOD2] = block(true, fx_encode_model(FX_MOD2, FX_DELAY, DELAY_TWIN));
        assert_eq!(estimate(&fx, [false, false], false).parts, vec![(FX_MOD2, FX_DELAY, TWIN_ECHO)]);
    }

    #[test]
    fn v16_measured_sub_model_costs_match_hardware_deltas() {
        use crate::tonex::{
            FXDRV2_BITCRUSH, FXDRV2_SAG, FXDRV2_TAPE, FXEXT_AW_CYBERCITY, FXEXT_AW_GALACTIC,
            FXEXT_DYNEQ, FXEXT_FB_LOOPER, FXEXT_LOFI_DELAY, FXEXT_LOFI_REVERB, FXEXT_RESONATOR,
            FXFRZ_AUTO_SWELL, FXFRZ_GRABBER, FXMOD2_SLICER,
        };
        let cost = |eff, sub| {
            let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
            fx[FX_MOD2] = block(true, fx_encode_model(FX_MOD2, eff, sub));
            estimate(&fx, [false, false], false).parts[0].2
        };
        assert_eq!(cost(FX_MOD2, FXMOD2_SLICER), 1.0);
        assert_eq!(cost(FX_DRIVE2, FXDRV2_BITCRUSH), 1.0);
        assert_eq!(cost(FX_DRIVE2, FXDRV2_TAPE), 4.1);
        assert_eq!(cost(FX_DRIVE2, FXDRV2_SAG), 3.0);
        assert_eq!(cost(FX_FREEZE, FXFRZ_AUTO_SWELL), 1.0);
        assert_eq!(cost(FX_FREEZE, FXFRZ_GRABBER), 3.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_DYNEQ), 1.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_AW_GALACTIC), 20.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_AW_CYBERCITY), 14.1);
        assert_eq!(cost(FX_DYNEQ, FXEXT_LOFI_DELAY), 6.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_LOFI_REVERB), 10.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_RESONATOR), 12.0);
        assert_eq!(cost(FX_DYNEQ, FXEXT_FB_LOOPER), 5.1);
        assert_eq!(cost(FX_DYNEQ, crate::tonex::FXEXT_DOUBLER), 0.5);
        assert_eq!(cost(FX_DYNEQ, crate::tonex::FXEXT_CONV_REVERB), IR_REVERB);
        assert_eq!(cost(FX_MOD, crate::tonex::FXMOD_MODERN_STEREO), 1.0);
        assert_eq!(cost(FX_MOD, crate::tonex::FXMOD_CLASSIC_STEREO), 0.5);
        assert_eq!(cost(FX_MOD, crate::tonex::FXMOD_STEREO_EXPANDER), 0.5);
    }

    #[test]
    fn stereo_expanders_stack_past_two_choruses() {
        let mut fx = [TonexFxBlock::default(); FX_NUM_BLOCKS];
        fx[FX_MOD] = block(true, 0);
        fx[FX_MOD2] = block(true, fx_encode_model(FX_MOD2, FX_MOD, 1));
        fx[FX_FILTER] = block(true, fx_encode_model(FX_FILTER, FX_MOD, crate::tonex::FXMOD_CLASSIC_STEREO));
        fx[FX_DRIVE] = block(true, fx_encode_model(FX_DRIVE, FX_MOD, crate::tonex::FXMOD_STEREO_EXPANDER));
        let e = estimate(&fx, [false, false], false);
        assert_eq!(e.parts.len(), 4);
        assert_eq!(e.total, BASE + 3.0);
    }
}
