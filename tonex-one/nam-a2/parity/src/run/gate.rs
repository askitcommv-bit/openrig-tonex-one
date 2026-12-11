use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock, ToneCfg, TONE_FLAG_GATE_SC};
use openrig_fx::dsp;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut g = dsp::gate::Gate::new();
    let mut tone = ToneCfg::default();
    if c.extra("gate_sc", 0) != 0 {
        tone.flags |= TONE_FLAG_GATE_SC;
    }
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let (sub, p) = c.knobs_at(k);
        let b = FxBlock::new(sub, p);
        g.process(l, r, &b, &tone, &BlockCtx::new(dry));
    });
}
