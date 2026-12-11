//! Mod 2. Defaults are the app's factory presets (`fx_favorites.rs`).

use super::sweep;
use crate::Case;

const F: &str = "mod2";
/// 0 4-Stage Phaser, 1 8-Stage Phaser, 2 Uni-Vibe, 3 Optical Tremolo, 4 Harmonic Tremolo,
/// 5 Rotary Speaker (slow Leslie).
const SUBS: [(u8, [u8; 4]); 6] = [
    (0, [28, 74, 66, 58]),
    (1, [20, 84, 72, 76]),
    (2, [36, 80, 74, 52]),
    (3, [44, 74, 86, 12]),
    (4, [38, 80, 92, 64]),
    (5, [18, 66, 84, 70]),
];
const FAST_LESLIE: (u8, [u8; 4]) = (5, [84, 78, 88, 80]);

pub fn cases() -> Vec<Case> {
    let mut v = sweep(F, &SUBS, &["guitar", "sweep", "stereo", "impulse", "hot", "melody"], "stereo");
    v.push(Case::new("mod2_s5_fast_stereo", F, 5, FAST_LESLIE.1, "stereo"));
    for (sub, p) in SUBS {
        v.push(Case::new(format!("mod2_s{sub}_long"), F, sub, p, "stereo").with("pre", 20));
        v.push(Case::new(format!("mod2_s{sub}_long_slow"), F, sub, [0, 127, 127, p[3]], "guitar").with("pre", 20));
        v.push(Case::new(format!("mod2_s{sub}_long_fast"), F, sub, [127, 127, 127, 127], "stereo").with("pre", 20));
        v.push(Case::new(format!("mod2_s{sub}_max_hot"), F, sub, [127; 4], "hot"));
        v.push(Case::new(format!("mod2_s{sub}_max_impulse_long"), F, sub, [40, 127, 127, 127], "impulse_long"));
    }
    // sub-model changes that carry shared state: allpass / feedback across the phasers and the
    // Uni-Vibe, the low-pass across Harmonic Tremolo and Rotary, the LFO phase across all
    for (a, b) in [(0usize, 1usize), (1, 2), (2, 0), (1, 0), (3, 4), (4, 5), (5, 4), (5, 0), (0, 3)] {
        v.push(switch(F, &format!("mod2_s{a}_to_s{b}"), SUBS[a], SUBS[b], "stereo"));
    }
    // 6, 7 have no model of their own: the firmware runs them as Rotary
    for sub in 6..8u8 {
        v.push(Case::new(format!("mod2_s{sub}_alias"), F, sub, FAST_LESLIE.1, "stereo"));
        v.push(Case::new(format!("mod2_s{sub}_alias_max"), F, sub, [127; 4], "hot"));
    }
    // two blocks in series; two Rotaries use both rings of the firmware's pool
    v.push(dual(F, "mod2_dual_rotary_rotary", SUBS[5], FAST_LESLIE, "stereo"));
    v.push(dual(F, "mod2_dual_rotary_rotary_long", FAST_LESLIE, SUBS[5], "stereo").with("pre", 10));
    v.push(dual(F, "mod2_dual_phaser_rotary", SUBS[0], FAST_LESLIE, "guitar"));
    v.push(dual(F, "mod2_dual_vibe_htrem", SUBS[2], SUBS[4], "stereo"));
    v
}

/// Sub-model `to` with knobs `p` from block 700 on (state carried across the change).
fn switch(fam: &str, name: &str, from: (u8, [u8; 4]), to: (u8, [u8; 4]), stim: &str) -> Case {
    let mut c = Case::new(name, fam, from.0, from.1, stim).with("chg", 700).with("qsub", to.0 as i32);
    for k in 0..4 {
        c = c.with(&format!("q{k}"), to.1[k] as i32);
    }
    c
}

/// A second block in series (sub-model and knobs `b`) after the first.
fn dual(fam: &str, name: &str, a: (u8, [u8; 4]), b: (u8, [u8; 4]), stim: &str) -> Case {
    let mut c = Case::new(name, fam, a.0, a.1, stim).with("dual", 1).with("sub2", b.0 as i32);
    for k in 0..4 {
        c = c.with(&format!("a{k}"), b.1[k] as i32);
    }
    c
}
