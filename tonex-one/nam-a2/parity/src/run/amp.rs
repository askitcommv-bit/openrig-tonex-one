use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::FxBlock;
use openrig_fx::dsp::amp_sim::AmpSim;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut a = AmpSim::new();
    blocks(il, ir, ol, or, |k, l, r, _dry| {
        let (sub, p) = c.knobs_at(k);
        a.process(l, r, &FxBlock::new(sub, p));
    });
}
