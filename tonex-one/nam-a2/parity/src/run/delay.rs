use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, FxBlock, TimeLevel, ToneCfg, TONE_FLAG_KILL_DRY};
use openrig_fx::dsp::delay::{Delay, MtapUnit, MTAP_FLAG_FREE};

pub fn runner() -> Option<Runner> {
    Some(run)
}

/// Time level for block k (`tl=<permille>` from `tl_at`), as `time_fx_level_at` in fam_delay.c.
pub fn time_level_at(c: &Case, k: usize) -> f32 {
    let tl = c.extra("tl", -1);
    if tl < 0 || (k as i32) < c.extra("tl_at", 0) {
        return 1.0;
    }
    tl as f32 / 1000.0
}

/// Engine on/off (`off_at` / `on_at`), as `time_fx_enabled_at` in fam_delay.c.
pub fn enabled_at(c: &Case, k: usize) -> bool {
    let (off, on, k) = (c.extra("off_at", -1), c.extra("on_at", -1), k as i32);
    !(off >= 0 && k >= off && (on < 0 || k < on))
}

/// 4-Tap per-tap settings at block k (`mtap_at` in fam_delay.c).
fn mtap_at(c: &Case, k: usize) -> Option<MtapUnit> {
    let (from, off, k) = (c.extra("mt", -1), c.extra("mt_off", -1), k as i32);
    if from < 0 || k < from || (off >= 0 && k >= off) {
        return None;
    }
    let mut u = MtapUnit::legacy();
    if c.extra("mtf", 0) != 0 {
        u.flags |= MTAP_FLAG_FREE;
    }
    let q = c.extra("mtq_at", -1);
    for (t, tp) in u.taps.iter_mut().enumerate() {
        for pre in ["mt", "mtq"] {
            if pre == "mtq" && (q < 0 || k < q) {
                break;
            }
            let tm = c.extra(&format!("{pre}{t}t"), tp.time as i32);
            tp.time = (tm & 0x3FFF) as u16;
            tp.fb_cc = c.extra(&format!("{pre}{t}f"), tp.fb_cc as i32) as u8;
            tp.pan_cc = c.extra(&format!("{pre}{t}p"), tp.pan_cc as i32) as u8;
            tp.lvl_cc = c.extra(&format!("{pre}{t}l"), tp.lvl_cc as i32) as u8;
        }
    }
    Some(u)
}

/// Delay driven like the engine drives it (see fam_delay.c for the extras).
fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut d = Delay::new();
    let mut tone = ToneCfg { dly_lo_cc: c.extra("dlo", 0) as u8, dly_hi_cc: c.extra("dhi", 127) as u8, ..ToneCfg::default() };
    if c.extra("kd", 0) != 0 {
        tone.flags |= TONE_FLAG_KILL_DRY;
    }
    let trail_at = c.extra("trail_at", -1);
    let bg = c.extra("bg", 0);
    let (t2_at, t2) = (c.extra("t2_at", -1), c.extra("t2", 0));
    let mut tlv = TimeLevel::default();
    let mut last = FxBlock::default();
    let mut was_on = true;
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let (sub, mut p) = c.knobs_at(k);
        if t2_at >= 0 && k as i32 >= t2_at {
            p[0] = t2 as u8;
        }
        let b = FxBlock::new(sub, p);
        let on = enabled_at(c, k);
        if on && !was_on {
            d.request_clear();
        }
        was_on = on;
        tlv.set(time_level_at(c, k));
        let taps = mtap_at(c, k);
        let mut ctx = BlockCtx::new(dry);
        ctx.time_lvl = tlv.lvl;
        ctx.time_lvl_inv = tlv.inv;
        if on {
            last = b;
            ctx.input_en = !(trail_at >= 0 && k as i32 >= trail_at);
            d.process(l, r, &b, &tone, taps.as_ref(), &ctx);
        } else if d.has_tail() {
            ctx.input_en = false;
            d.process(l, r, &last, &tone, taps.as_ref(), &ctx);
        } else {
            d.idle(); // (the firmware still hands it its taps; nothing reads them while idle)
        }
        if bg > 0 {
            d.background_step(bg as u32);
        }
    });
}
