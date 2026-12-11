use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock};
use openrig_fx::dsp::pitch::Pitch;

pub fn runner() -> Option<Runner> {
    Some(run)
}

/// Knobs at global block `g`: the case's knobs (with its `chg` event), then an optional ramp on
/// knob `ramp_k` (linear `ramp_a` → `ramp_b` over `ramp_s..ramp_e`, or with `ramp_per` a triangle
/// a → b → a every `ramp_per` blocks). Same rule as `pitchfam_knobs` in `c/fam_pitch.c`; the
/// acoustic and freeze runners use it too.
pub fn knobs(c: &Case, g: usize) -> FxBlock {
    let (sub, mut p) = c.knobs_at(g);
    let k = c.extra("ramp_k", -1);
    if (0..=3).contains(&k) {
        let (a, b) = (c.extra("ramp_a", 0), c.extra("ramp_b", 127));
        let s = c.extra("ramp_s", 0);
        let e = c.extra("ramp_e", s + 1);
        let per = c.extra("ramp_per", 0);
        let g = g as i32;
        if g >= s {
            let v = if per >= 2 {
                let (ph, half) = ((g - s) % per, per / 2);
                if ph < half {
                    a + (b - a) * ph / half
                } else {
                    b - (b - a) * (ph - half) / (per - half)
                }
            } else if g >= e || e <= s {
                b
            } else {
                a + (b - a) * (g - s) / (e - s)
            };
            p[k as usize] = v as u8;
        }
    }
    FxBlock::new(sub, p)
}

/// Plays the stimulus `rep` times (extra `rep`), keeping the last pass; `f` gets the global block.
pub fn passes(
    c: &Case,
    il: &[f32],
    ir: &[f32],
    ol: &mut [f32],
    or: &mut [f32],
    mut f: impl FnMut(usize, &mut [f32; 48], &mut [f32; 48], &[f32; 48]),
) {
    let nb = il.len() / 48;
    for pass in 0..c.extra("rep", 1).max(1) as usize {
        blocks(il, ir, ol, or, |k, l, r, dry| f(pass * nb + k, l, r, dry));
    }
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut a = Pitch::new();
    let mut b = Pitch::new();
    let rt = c.extra("rt", -1);
    let dual = c.extra("dual", 0) != 0;
    passes(c, il, ir, ol, or, |g, l, r, dry| {
        let ctx = BlockCtx::new(dry);
        if g as i32 == rt {
            a.reset_transient();
            b.reset_transient();
        }
        let blk = knobs(c, g);
        a.process(l, r, &blk, &ctx);
        if dual {
            let q = |key: &str, v: u8| c.extra(key, v as i32) as u8;
            let b2 = FxBlock::new(
                (c.extra("b_sub", blk.sub as i32) & 7) as u8,
                [q("b_p0", blk.p[0]), q("b_p1", blk.p[1]), q("b_p2", blk.p[2]), q("b_p3", blk.p[3])],
            );
            b.process(l, r, &b2, &ctx);
        }
    });
}
