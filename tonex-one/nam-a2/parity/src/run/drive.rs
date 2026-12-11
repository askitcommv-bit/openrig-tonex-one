//! Drive: the same block sequence as `c/fam_drive.c` (slot 0).

use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock};
use openrig_fx::dsp::drive::Drive;

pub fn runner() -> Option<Runner> {
    Some(run)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut d = Drive::new();
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let (sub, p) = c.knobs_at(k);
        d.process(l, r, &FxBlock::new(sub, p), &BlockCtx::new(dry));
    });
}
