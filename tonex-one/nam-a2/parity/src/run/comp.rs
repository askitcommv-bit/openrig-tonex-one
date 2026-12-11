//! Comp: the same block sequence as `c/fam_comp.c` (slot 0, optional second comp `sub2`, meters
//! written over the first samples of every 40th block when `meters=1`).

use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock};
use openrig_fx::dsp::comp::{Comp, CompMeters};

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn put(x: &mut [f32; crate::BLOCK], m: CompMeters) {
    x[0] = m.gain as f32;
    x[1] = m.in_pk;
    x[2] = m.out_pk;
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let (mut a, mut b) = (Comp::new(), Comp::new());
    let meters = c.extra("meters", 0) != 0;
    let sub2 = c.extra("sub2", -1);
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let ctx = BlockCtx::new(dry);
        let (sub, p) = c.knobs_at(k);
        a.process(l, r, &FxBlock::new(sub, p), &ctx);
        if sub2 >= 0 {
            b.process(l, r, &FxBlock::new(sub2 as u8, p), &ctx);
        }
        if meters && (k + 1) % 40 == 0 {
            put(l, a.take_meters());
            put(r, b.take_meters());
        }
    });
}
