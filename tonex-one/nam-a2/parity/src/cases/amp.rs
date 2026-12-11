use super::sweep;
use crate::Case;

/// Amp sims 1..=16: each at default knobs on guitar / hot / sweep / stereo, every knob at
/// 0/32/64/96/127, a knob change half-way, model switches mid-stream, and the pass-through models.
pub fn cases() -> Vec<Case> {
    let subs: Vec<(u8, [u8; 4])> = (1..=16u8).map(|m| (m, [64u8, 64, 64, 64])).collect();
    let mut v = sweep("amp", &subs, &["guitar", "hot", "sweep", "stereo"], "guitar");
    for m in 1..=16u8 {
        // the NAM slot's default knobs (dsp.c init_default_fx_chain) with an amp sim picked
        v.push(Case::new(format!("amp_s{m}_namdef_guitar"), "amp", m, [64, 64, 127, 0], "guitar"));
        // full gain + master on the hot signal (sag, clipper limits)
        v.push(Case::new(format!("amp_s{m}_max_hot"), "amp", m, [127, 127, 0, 127], "hot"));
        // model switch mid-stream: state carries over, tone stack redesigned
        let to = if m == 16 { 1 } else { m + 1 };
        v.push(Case::new(format!("amp_s{m}_to{to}"), "amp", m, [90, 70, 64, 64], "guitar").with("chg", 1500).with("qsub", to as i32));
    }
    for m in [0u8, 17] {
        v.push(Case::new(format!("amp_s{m}_passthru"), "amp", m, [64; 4], "stereo"));
    }
    v
}
