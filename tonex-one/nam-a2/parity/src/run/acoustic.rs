use super::pitch::{knobs, passes};
use super::Runner;
use crate::Case;
use openrig_fx::block::BlockCtx;
use openrig_fx::dsp::acoustic::Acoustic;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut a = Acoustic::new();
    let rst = c.extra("rst", -1);
    passes(c, il, ir, ol, or, |g, l, r, dry| {
        if g as i32 == rst {
            a.reset();
        }
        a.process(l, r, &knobs(c, g), &BlockCtx::new(dry));
    });
}
