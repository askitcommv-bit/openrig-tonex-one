//! Filter. Defaults are the app's factory presets (`fx_favorites.rs`).

use super::sweep;
use crate::Case;

const F: &str = "filter";
/// 0 Auto-Wah (Env Up), 1 Funk Wah (Env Down), 2 CryBaby Manual Wah, 3 Q-Tron Bandpass,
/// 4 LFO Auto-Filter.
const SUBS: [(u8, [u8; 4]); 5] =
    [(0, [74, 84, 68, 112]), (1, [78, 86, 64, 114]), (2, [62, 76, 58, 102]), (3, [72, 92, 72, 118]), (4, [26, 78, 76, 104])];

pub fn cases() -> Vec<Case> {
    let mut v = sweep(F, &SUBS, &["guitar", "sweep", "stereo", "impulse", "hot", "melody"], "stereo");
    for (sub, p) in SUBS {
        v.push(Case::new(format!("filter_s{sub}_long"), F, sub, p, "stereo").with("pre", 20));
        v.push(Case::new(format!("filter_s{sub}_max_hot"), F, sub, [127; 4], "hot"));
        v.push(Case::new(format!("filter_s{sub}_min_hot"), F, sub, [0, 0, 0, 127], "hot"));
        v.push(Case::new(format!("filter_s{sub}_max_impulse_long"), F, sub, [127, 127, 127, 127], "impulse_long"));
    }
    // LFO filter: slowest and fastest rate over long runs (phase drift)
    v.push(Case::new("filter_s4_long_slow", F, 4, [0, 127, 127, 127], "guitar").with("pre", 20));
    v.push(Case::new("filter_s4_long_fast", F, 4, [127, 127, 127, 127], "stereo").with("pre", 20));
    // the manual wah's pedal at every few positions
    for pos in [1u8, 16, 48, 80, 112, 126] {
        v.push(Case::new(format!("filter_s2_pedal_{pos}"), F, 2, [pos, 76, 58, 127], "sweep"));
    }
    // sub-model changes carry the envelope, LFO phase and filter memory
    for (a, b) in [(0usize, 4usize), (4, 2), (1, 3), (2, 0), (3, 1), (4, 0)] {
        v.push(switch(F, &format!("filter_s{a}_to_s{b}"), SUBS[a], SUBS[b], "stereo"));
    }
    // 5..7 have no model of their own: the firmware runs them as Auto-Wah (Env Up)
    for sub in 5..8u8 {
        v.push(Case::new(format!("filter_s{sub}_alias"), F, sub, SUBS[0].1, "stereo"));
        v.push(Case::new(format!("filter_s{sub}_alias_max"), F, sub, [127; 4], "hot"));
    }
    v.push(dual(F, "filter_dual_wah_lfo", SUBS[0], SUBS[4], "stereo"));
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
