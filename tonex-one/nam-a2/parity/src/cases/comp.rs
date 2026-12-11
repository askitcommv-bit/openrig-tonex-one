//! Comp cases: the standard sweep of the eight models, then the special knob values (VCA limiter,
//! FET ratio zones, Tone tilt flat point), the hiss guard on silence, voicing changes mid-note
//! (feedback ↔ feed-forward), two compressors in series, and the meters (`meters=1`).

use super::sweep;
use crate::Case;

/// Each model at noon (Blend / Tone at 0 where 0 is the stock voicing).
const SUBS: [(u8, [u8; 4]); 8] = [
    (0, [64, 64, 0, 64]),  // Opto: Compression, Speed, Blend, Level
    (1, [64, 64, 64, 64]), // VCA Studio: Threshold, Ratio, Attack, Level
    (2, [64, 64, 0, 64]),  // Dyna: Sensitivity, Attack, Tone, Output
    (3, [64, 64, 64, 64]), // Ross: Sustain, Attack, Tone, Level
    (4, [64, 64, 64, 64]), // Blend: Sustain, Blend, Tone, Level
    (5, [64, 64, 64, 64]), // CS-3: Sustain, Attack, Tone, Level
    (6, [64, 40, 64, 64]), // FET: Input, Ratio, Release, Output
    (7, [64, 64, 0, 64]),  // Squeezer: Squeeze, Tone, Blend, Level
];

fn knob(sub: u8, k: usize, v: u8) -> [u8; 4] {
    let mut p = SUBS[sub as usize].1;
    p[k] = v;
    p
}

pub fn cases() -> Vec<Case> {
    let mut v = sweep("comp", &SUBS, &["guitar", "stereo", "hot", "melody", "sweep"], "guitar");
    let c = |name: String, sub: u8, p: [u8; 4], stim: &str| Case::new(name, "comp", sub, p, stim);

    // VCA Studio: just below the limiter, and the limiter driven hard
    v.push(c("comp_s1_ratio126".into(), 1, knob(1, 1, 126), "guitar"));
    v.push(c("comp_s1_limit_hot".into(), 1, [127, 127, 0, 64], "hot"));
    // FET: both sides of every ratio-zone boundary (zone = p1 * 5 / 128)
    for p1 in [25u8, 26, 51, 52, 76, 77, 102, 103] {
        v.push(c(format!("comp_s6_zone_p1_{p1}"), 6, [100, p1, 64, 64], "guitar"));
    }
    // Tone tilt around its flat point (64 = off, 63 / 65 = just on)
    for sub in [4u8, 5] {
        for p2 in [63u8, 65] {
            v.push(c(format!("comp_s{sub}_tilt_{p2}"), sub, knob(sub, 2, p2), "stereo"));
        }
    }
    // Hiss guard: full drive into notes and long silences
    for (sub, _) in SUBS {
        v.push(c(format!("comp_s{sub}_maxdrive_impulse"), sub, knob(sub, 0, 127), "impulse"));
    }
    // Knob bytes above 127 (the firmware masks them to 7 bits)
    v.push(c("comp_s1_p_over127".into(), 1, [200, 255, 130, 191], "guitar"));
    v.push(c("comp_s6_p_over127".into(), 6, [192, 250, 200, 129], "guitar"));
    // Voicing change mid-note: feedback -> feed-forward, feed-forward -> feedback, RMS models
    for (from, to) in [(2u8, 1u8), (6, 3), (0, 7), (4, 5)] {
        v.push(c(format!("comp_qsub_{from}_{to}"), from, SUBS[from as usize].1, "guitar").with("chg", 1760).with("qsub", to as i32));
    }
    // Meters (every 40 blocks): each model, mono, stereo and hot
    for (sub, p) in SUBS {
        for stim in ["guitar", "stereo", "hot"] {
            v.push(c(format!("comp_s{sub}_meters_{stim}"), sub, p, stim).with("meters", 1));
        }
    }
    // Two compressors in series (independent state and meters per instance)
    for (a, b) in [(0u8, 6u8), (2, 1), (7, 4), (5, 5)] {
        v.push(c(format!("comp_series_{a}_{b}"), a, SUBS[a as usize].1, "stereo").with("sub2", b as i32).with("meters", 1));
    }
    v
}
