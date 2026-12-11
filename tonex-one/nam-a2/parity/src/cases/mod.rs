//! The case list, one file per family.

use crate::Case;

pub mod gate;
pub mod comp;
pub mod drive;
pub mod eq;
pub mod filter;
pub mod modulation;
pub mod mod2;
pub mod pitch;
pub mod delay;
pub mod reverb;
pub mod acoustic;
pub mod freeze;
pub mod amp;
pub mod cab;
pub mod nam;
pub mod looper;
pub mod tuner;
pub mod engine;

pub fn all() -> Vec<Case> {
    let mut v = Vec::new();
    v.extend(gate::cases());
    v.extend(comp::cases());
    v.extend(drive::cases());
    v.extend(eq::cases());
    v.extend(filter::cases());
    v.extend(modulation::cases());
    v.extend(mod2::cases());
    v.extend(pitch::cases());
    v.extend(delay::cases());
    v.extend(reverb::cases());
    v.extend(acoustic::cases());
    v.extend(freeze::cases());
    v.extend(amp::cases());
    v.extend(cab::cases());
    v.extend(nam::cases());
    v.extend(looper::cases());
    v.extend(tuner::cases());
    v.extend(engine::cases());
    v
}

/// A family's standard sweep: each sub-model at its default knobs on every stimulus, plus each
/// knob at 0, 32, 64, 96 and 127 on `stim`, plus a knob change half-way.
pub fn sweep(fam: &str, subs: &[(u8, [u8; 4])], stims: &[&str], stim: &str) -> Vec<Case> {
    let mut v = Vec::new();
    for &(sub, def) in subs {
        for s in stims {
            v.push(Case::new(format!("{fam}_s{sub}_def_{s}"), fam, sub, def, s));
        }
        for k in 0..4 {
            for val in [0u8, 32, 64, 96, 127] {
                let mut p = def;
                p[k] = val;
                v.push(Case::new(format!("{fam}_s{sub}_p{k}_{val}"), fam, sub, p, stim));
            }
        }
        let mut c = Case::new(format!("{fam}_s{sub}_chg"), fam, sub, def, stim).with("chg", 700);
        for k in 0..4 {
            c = c.with(&format!("q{k}"), (127 - def[k]) as i32);
        }
        v.push(c);
    }
    v
}
