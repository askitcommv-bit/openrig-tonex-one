use super::delay::{enabled_at, time_level_at};
use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock, TimeLevel, ToneCfg};
use openrig_fx::dsp::reverb::Reverb;

pub fn runner() -> Option<Runner> {
    Some(run)
}

/// Reverb driven like the engine drives it (see fam_reverb.c for the extras).
fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut rv = Reverb::new();
    let tone = ToneCfg { rev_lo_cc: c.extra("rlo", 0) as u8, rev_hi_cc: c.extra("rhi", 127) as u8, ..ToneCfg::default() };
    let trail_at = c.extra("trail_at", -1);
    let mut tlv = TimeLevel::default();
    let mut last = FxBlock::default();
    let mut was_on = true;
    let mut prev_sub = c.sub;
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let (sub, p) = c.knobs_at(k);
        let b = FxBlock::new(sub, p);
        if sub & 7 != prev_sub & 7 {
            rv.request_clear(); // sub-model change (dsp_set_fx_model)
        }
        prev_sub = sub;
        let on = enabled_at(c, k);
        if on && !was_on {
            rv.request_clear();
        }
        was_on = on;
        tlv.set(time_level_at(c, k));
        let mut ctx = BlockCtx::new(dry);
        ctx.time_lvl = tlv.lvl;
        ctx.time_lvl_inv = tlv.inv;
        if on {
            last = b;
            ctx.input_en = !(trail_at >= 0 && k as i32 >= trail_at);
            rv.process(l, r, &b, &tone, &ctx);
        } else if rv.has_tail() {
            ctx.input_en = false;
            rv.process(l, r, &last, &tone, &ctx);
        }
    });
}
