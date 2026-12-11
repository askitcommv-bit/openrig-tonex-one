//! Pitch: every sub-model swept, then the harmonizer's keys / scales / intervals on `melody`,
//! whammy sweeps, every drop step, sub changes (voice direction flips), both instances, two pitch
//! blocks in series, the trails reset and long runs (`rep`).

use super::sweep;
use crate::Case;

const F: &str = "pitch";

/// Knob value that the firmware's `(p * (n - 1) + 63) / 127` reads as step `i` of `n`.
fn step(i: u32, n: u32) -> i32 {
    ((i * 127 + (n - 1) / 2) / (n - 1)) as i32
}

pub fn cases() -> Vec<Case> {
    // p: 0/1/7 Level, Dry, Tone, Window; 2 Sub, Up, Dry, Tone; 3 Detune, Mix, Window, Tone;
    // 4 Semitones, Mix, Tone, Window; 5 Drop, Tracking, Tone, Mix; 6 Key, Scale, Interval, Mix
    let subs = [
        (0u8, [100u8, 90, 64, 64]),
        (1, [100, 90, 64, 64]),
        (2, [100, 80, 90, 64]),
        (3, [64, 80, 64, 64]),
        (4, [96, 100, 64, 64]),
        (5, [21, 64, 64, 127]),
        (7, [100, 90, 64, 64]),
    ];
    let stims = ["guitar", "melody", "stereo", "hot", "sweep", "impulse"];
    let mut v = sweep(F, &subs, &stims, "guitar");
    v.extend(sweep(F, &[(6, [0, 0, 72, 64])], &stims, "melody"));

    // Harmonizer: every key, scale and interval on single notes, with long runs
    for k in 0..12 {
        v.push(Case::new(format!("pitch_harm_key{k}"), F, 6, [step(k, 12) as u8, 0, 72, 64], "melody"));
    }
    for s in 0..6 {
        for iv in [0u32, 3, 4, 7] {
            let p = [step(2, 12) as u8, step(s, 6) as u8, step(iv, 8) as u8, 80];
            v.push(Case::new(format!("pitch_harm_sc{s}_iv{iv}"), F, 6, p, "melody"));
        }
    }
    for iv in [1u32, 2, 5, 6] {
        v.push(Case::new(format!("pitch_harm_iv{iv}"), F, 6, [0, 0, step(iv, 8) as u8, 127], "melody"));
    }
    for (name, q) in [("q0", step(9, 12)), ("q1", step(5, 6)), ("q2", step(0, 8))] {
        v.push(
            Case::new(format!("pitch_harm_chg_{name}"), F, 6, [0, 0, 72, 64], "melody")
                .with("chg", 3000)
                .with(name, q),
        );
    }
    v.push(Case::new("pitch_harm_rep3", F, 6, [0, 0, 72, 64], "melody").with("rep", 3));
    v.push(Case::new("pitch_harm_rep3_pent", F, 6, [step(9, 12) as u8, 127, 0, 90], "melody").with("rep", 3));
    v.push(Case::new("pitch_harm_guitar_rep3", F, 6, [step(4, 12) as u8, step(1, 6) as u8, 127, 64], "guitar").with("rep", 3));
    v.push(
        Case::new("pitch_harm_iv_ramp", F, 6, [0, 0, 0, 64], "melody")
            .with("ramp_k", 2)
            .with("ramp_per", 1700)
            .with("rep", 2),
    );
    v.push(Case::new("pitch_harm_rt", F, 6, [0, 0, 72, 64], "melody").with("rt", 4000));
    v.push(Case::new("pitch_harm_stereo", F, 6, [0, 0, 100, 64], "stereo"));

    // Whammy: triangle sweeps over the whole range (direction flips at 0 st), slow linear ramps
    for (stim, per) in [("guitar", 400), ("melody", 900), ("stereo", 150)] {
        v.push(
            Case::new(format!("pitch_whammy_tri_{stim}"), F, 4, [0, 127, 64, 64], stim)
                .with("ramp_k", 0)
                .with("ramp_per", per),
        );
    }
    v.push(
        Case::new("pitch_whammy_up", F, 4, [64, 100, 90, 30], "melody")
            .with("ramp_k", 0)
            .with("ramp_a", 64)
            .with("ramp_b", 127)
            .with("ramp_s", 500)
            .with("ramp_e", 2500),
    );
    v.push(
        Case::new("pitch_whammy_down_rep2", F, 4, [64, 127, 127, 127], "guitar")
            .with("ramp_k", 0)
            .with("ramp_a", 64)
            .with("ramp_b", 0)
            .with("ramp_s", 300)
            .with("ramp_e", 4000)
            .with("rep", 2),
    );
    for semi in [-12i32, -7, -1, 0, 1, 5, 12] {
        let p0 = ((semi + 12) as u32 * 127 + 12) / 24;
        v.push(Case::new(format!("pitch_whammy_st{semi}"), F, 4, [p0 as u8, 100, 64, 64], "guitar"));
    }

    // Drop Tune: every step (0 = pass-through), switching into and out of 0
    for d in 0..=12u32 {
        v.push(Case::new(format!("pitch_drop{d}"), F, 5, [step(d, 13) as u8, 64, 64, 127], "guitar"));
    }
    v.push(Case::new("pitch_drop_in", F, 5, [0, 64, 64, 127], "guitar").with("chg", 1200).with("q0", step(5, 13)));
    v.push(Case::new("pitch_drop_out", F, 5, [step(5, 13) as u8, 64, 64, 100], "guitar").with("chg", 1200).with("q0", 0));

    // Sub changes: voice direction flips and the harmonizer taking over a running voice
    for (a, b) in [(0u8, 1u8), (1, 0), (2, 6), (6, 4), (3, 5), (4, 2), (5, 0)] {
        v.push(Case::new(format!("pitch_sub{a}to{b}"), F, a, [100, 90, 64, 64], "guitar").with("chg", 1500).with("qsub", b as i32));
    }

    // Instance B (the firmware's ITCM ring), two pitch blocks in series, trails reset, long runs
    for (sub, p) in subs.iter().chain([(6u8, [0u8, 0, 72, 64])].iter()) {
        v.push(Case::new(format!("pitch_s{sub}_inst1"), F, *sub, *p, "melody").with("inst", 1));
    }
    v.push(Case::new("pitch_dual_harm_detune", F, 6, [0, 0, 72, 64], "melody").with("dual", 1).with("b_sub", 3));
    v.push(
        Case::new("pitch_dual_oct_whammy", F, 0, [100, 90, 64, 64], "guitar")
            .with("dual", 1)
            .with("b_sub", 4)
            .with("b_p0", 100)
            .with("b_p1", 64),
    );
    for sub in [1u8, 3, 4] {
        v.push(Case::new(format!("pitch_s{sub}_rt"), F, sub, [100, 90, 64, 64], "guitar").with("rt", 1600));
    }
    for (sub, p) in [(1u8, [127u8, 64, 127, 0]), (2, [127, 127, 64, 127]), (3, [127, 127, 0, 127]), (5, [127, 0, 127, 127])] {
        v.push(Case::new(format!("pitch_s{sub}_rep4"), F, sub, p, "guitar").with("rep", 4));
    }
    v
}
