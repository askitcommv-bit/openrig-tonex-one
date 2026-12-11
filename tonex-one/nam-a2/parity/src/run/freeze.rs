use super::pitch::{knobs, passes};
use super::Runner;
use crate::Case;
use openrig_fx::block::BlockCtx;
use openrig_fx::dsp::freeze::Freeze;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut f = Freeze::new();
    let rst = c.extra("rst", -1);
    let on: Vec<i32> = (0..4).map(|i| c.extra(&format!("on{i}"), -1)).collect();
    let off: Vec<i32> = (0..4).map(|i| c.extra(&format!("off{i}"), -1)).collect();
    passes(c, il, ir, ol, or, |g, l, r, dry| {
        let g32 = g as i32;
        if g32 == rst {
            f.reset();
        }
        for i in 0..4 {
            if g32 == on[i] {
                f.set_trigger(true);
            }
            if g32 == off[i] {
                f.set_trigger(false);
            }
        }
        f.process(l, r, &knobs(c, g), &BlockCtx::new(dry));
    });
}
