//! Mod 1 (harness family `mod`). Defaults are the app's factory presets (`fx_favorites.rs`).

use super::sweep;
use crate::Case;

const F: &str = "mod";
/// 0 Stereo Chorus, 1 Tri-Chorus, 2 Classic Flanger, 3 Jet Thru-Zero Flanger, 4 Pitch Vibrato.
const SUBS: [(u8, [u8; 4]); 5] =
    [(0, [26, 48, 46, 18]), (1, [22, 62, 58, 36]), (2, [18, 68, 60, 72]), (3, [14, 82, 76, 86]), (4, [46, 52, 118, 0])];

pub fn cases() -> Vec<Case> {
    let mut v = sweep(F, &SUBS, &["guitar", "sweep", "stereo", "impulse", "hot", "melody"], "stereo");
    for (sub, p) in SUBS {
        // long runs: 42 s of stereo (LFO phase and ring state over many LFO periods)
        v.push(Case::new(format!("mod_s{sub}_long"), F, sub, p, "stereo").with("pre", 20));
        // slowest LFO (0.12 Hz, 8.3 s period) over ~67 s, full depth and mix
        v.push(Case::new(format!("mod_s{sub}_long_slow"), F, sub, [0, 127, 127, p[3]], "guitar").with("pre", 20));
        // everything at maximum on a loud signal: ring saturation, feedback at its limit
        v.push(Case::new(format!("mod_s{sub}_max_hot"), F, sub, [127; 4], "hot"));
        // max feedback ringing out
        v.push(Case::new(format!("mod_s{sub}_max_impulse_long"), F, sub, [40, 127, 127, 127], "impulse_long"));
        // sub-model change half-way (write pointer, phase and ring carried over)
        let to = SUBS[(sub as usize + 2) % 5];
        v.push(switch(F, &format!("mod_s{sub}_to_s{}", to.0), (sub, p), to, "stereo"));
    }
    // 5..7 have no model of their own: the firmware runs them as Stereo Chorus
    for sub in 5..8u8 {
        v.push(Case::new(format!("mod_s{sub}_alias"), F, sub, SUBS[0].1, "stereo"));
        v.push(Case::new(format!("mod_s{sub}_alias_max"), F, sub, [127; 4], "hot"));
    }
    // two Mod 1 blocks in series (the firmware's two-ring pool, owned rings here)
    v.push(dual(F, "mod_dual_chorus_flanger", SUBS[0], SUBS[2], "stereo"));
    v.push(dual(F, "mod_dual_tri_vibrato", SUBS[1], SUBS[4], "guitar"));
    v.push(dual(F, "mod_dual_jet_jet_long", SUBS[3], (3, [90, 127, 127, 127]), "stereo").with("pre", 10));
    v.push(dual(F, "mod_dual_chorus_chorus_hot", (0, [127; 4]), (0, [0, 127, 127, 127]), "hot"));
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
