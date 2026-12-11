//! Mod 1 (harness family `mod`), driven like `c/fam_mod.c`: `pre=N` passes of the stimulus first, `dual=1` a
//! second instance in series (sub `sub2`, knobs `a0`..`a3`). The firmware lends that second
//! block its pool memory; here it owns its own.

use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock};
use openrig_fx::dsp::modulation::Modulation;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut a = Modulation::new();
    let mut b = Modulation::new();
    let dual = c.extra("dual", 0) != 0;
    let mut p2 = c.p;
    for (k, v) in p2.iter_mut().enumerate() {
        *v = c.extra(&format!("a{k}"), c.p[k] as i32) as u8;
    }
    let b2 = FxBlock::new(c.extra("sub2", c.sub as i32) as u8, p2);
    for _ in 0..=c.extra("pre", 0) {
        blocks(il, ir, ol, or, |k, l, r, dry| {
            let (sub, p) = c.knobs_at(k);
            let ctx = BlockCtx::new(dry);
            a.process(l, r, &FxBlock::new(sub, p), &ctx);
            if dual {
                b.process(l, r, &b2, &ctx);
            }
        });
    }
}
