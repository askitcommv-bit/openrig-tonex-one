//! EQ: the same block sequence and settings extras as `c/fam_eq.c` (slot 0, optional second EQ
//! `sub2`; band / level / flag / cut / slope extras, `xchg` change event).

use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::{BlockCtx, EqCut, EqExtCfg, FxBlock, ToneCfg, TONE_EQ_HI_SLOPE_SH, TONE_EQ_LO_SLOPE_SH};
use openrig_fx::dsp::eq::Eq;

pub fn runner() -> Option<Runner> {
    Some(run)
}

#[derive(Clone, Copy)]
struct Settings {
    ext: EqExtCfg,
    cut: EqCut,
    tone: ToneCfg,
    los: i32,
    his: i32,
}

impl Settings {
    fn firmware_default() -> Self {
        Self {
            ext: EqExtCfg::default(),
            cut: EqCut::default(),
            tone: ToneCfg::default(),
            los: 0,
            his: 0,
        }
    }

    /// `eq_read` in `fam_eq.c`: keys with prefix `pfx`, each defaulting to the current value.
    fn read(mut self, c: &Case, pfx: &str) -> Self {
        let ex = |k: &str, def: u8| c.extra(&format!("{pfx}{k}"), def as i32) as u8;
        for (i, b) in self.ext.bands.iter_mut().enumerate() {
            b.freq_cc = ex(&format!("f{i}"), b.freq_cc);
            b.gain_cc = ex(&format!("g{i}"), b.gain_cc);
            b.q_cc = ex(&format!("q{i}"), b.q_cc);
        }
        self.ext.level_cc = ex("lvl", self.ext.level_cc);
        self.ext.flags = ex("eqf", self.ext.flags);
        self.cut.lo_cc = ex("lo", self.cut.lo_cc);
        self.cut.hi_cc = ex("hi", self.cut.hi_cc);
        self.los = c.extra(&format!("{pfx}los"), self.los);
        self.his = c.extra(&format!("{pfx}his"), self.his);
        self.tone.flags = (((self.los & 3) << TONE_EQ_LO_SLOPE_SH) | ((self.his & 3) << TONE_EQ_HI_SLOPE_SH)) as u8;
        self
    }
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let (mut a, mut b) = (Eq::new(), Eq::new());
    let mut s = Settings::firmware_default().read(c, "");
    let xchg = c.extra("xchg", -1);
    let sub2 = c.extra("sub2", -1);
    blocks(il, ir, ol, or, |k, l, r, dry| {
        if k as i32 == xchg {
            s = s.read(c, "x");
        }
        let ctx = BlockCtx::new(dry);
        let (sub, p) = c.knobs_at(k);
        a.process(l, r, &FxBlock::new(sub, p), &s.ext, s.cut, &s.tone, &ctx);
        if sub2 >= 0 {
            b.process(l, r, &FxBlock::new(sub2 as u8, p), &s.ext, s.cut, &s.tone, &ctx);
        }
    });
}
