//! EQ cases: the standard sweep of the classic voicings (0..3), then the multi-band voicings
//! (4..7) with several band configs, shelves, the 5-band flag, output level, the gain dead zone,
//! invalid configs, every Low / High Cut slope, mid-run setting and voicing changes (coefficient
//! cache), and two EQs in series (the firmware shares one coefficient cache between slots).
//! Settings extras: see `c/fam_eq.c`.

use super::sweep;
use crate::Case;

const FLAT: [u8; 4] = [64; 4];
const VALID: i32 = 0x40;
const LO_SHELF: i32 = 0x01;
const HI_SHELF: i32 = 0x02;
const PARAM5: i32 = 0x04;

/// Graphic-style gains on all ten bands.
const GAINS_A: [i32; 10] = [100, 30, 90, 40, 80, 50, 70, 64, 20, 127];
/// A parametric layout: frequency, Q and gain per band (edges of every range included).
const FREQ_B: [i32; 10] = [5, 20, 35, 50, 62, 75, 88, 100, 115, 127];
const Q_B: [i32; 10] = [0, 15, 30, 50, 70, 90, 110, 127, 40, 60];
const GAINS_B: [i32; 10] = [90, 30, 110, 10, 64, 100, 20, 127, 0, 80];

fn gains(mut c: Case, pfx: &str, g: &[i32; 10]) -> Case {
    for (i, &x) in g.iter().enumerate() {
        c = c.with(&format!("{pfx}g{i}"), x);
    }
    c
}

fn param(mut c: Case) -> Case {
    for i in 0..10 {
        c = c.with(&format!("f{i}"), FREQ_B[i]).with(&format!("q{i}"), Q_B[i]);
    }
    gains(c, "", &GAINS_B)
}

fn eq(name: impl Into<String>, sub: u8, stim: &str) -> Case {
    Case::new(name, "eq", sub, FLAT, stim)
}

pub fn cases() -> Vec<Case> {
    let classic: Vec<(u8, [u8; 4])> = (0..4u8).map(|s| (s, FLAT)).collect();
    let mut v = sweep("eq", &classic, &["guitar", "sweep", "stereo"], "guitar");

    // Multi-band voicings, graphic gains and the parametric layout, on sweep / guitar / stereo
    for sub in 4..8u8 {
        for stim in ["sweep", "guitar", "stereo"] {
            v.push(gains(eq(format!("eq_s{sub}_A_{stim}"), sub, stim), "", &GAINS_A));
            v.push(param(eq(format!("eq_s{sub}_B_{stim}"), sub, stim)));
        }
    }
    // Shelves and the 5-band flag on every multi-band voicing
    for sub in 4..8u8 {
        for f in [LO_SHELF, HI_SHELF, LO_SHELF | HI_SHELF, PARAM5, PARAM5 | LO_SHELF | HI_SHELF] {
            v.push(param(eq(format!("eq_s{sub}_B_flags{}", f), sub, "sweep")).with("eqf", VALID | f));
        }
    }
    // Output level (multi-band only; classic ignores it)
    for lvl in [0, 63, 65, 127] {
        v.push(gains(eq(format!("eq_s5_lvl{lvl}"), 5, "sweep"), "", &GAINS_A).with("lvl", lvl));
        v.push(eq(format!("eq_s6_flat_lvl{lvl}"), 6, "guitar").with("lvl", lvl));
    }
    v.push(eq("eq_s0_lvl0_ignored", 0, "guitar").with("lvl", 0));
    // Gain dead zone: 64 = band off, 63 / 65 = smallest cut / boost
    v.push(eq("eq_s6_gain_63_65", 6, "sweep").with("g0", 63).with("g1", 65).with("g9", 64));
    // Invalid configs: no VALID flag (the firmware plays its default, flat), bytes above 127
    v.push(gains(eq("eq_s5_novalid", 5, "sweep"), "", &GAINS_A).with("eqf", 0));
    v.push(param(eq("eq_s6_novalid_shelf", 6, "sweep")).with("eqf", LO_SHELF));
    v.push(eq("eq_s6_over127", 6, "sweep").with("g0", 200).with("f0", 180).with("q0", 255).with("lvl", 230).with("eqf", 0xC0 | PARAM5));
    // Low / High Cut, every slope, on a classic and a multi-band voicing
    for sl in 0..4 {
        for lo in [1, 64, 127] {
            v.push(eq(format!("eq_s0_lo{lo}_sl{sl}"), 0, "sweep").with("lo", lo).with("los", sl));
        }
        for hi in [0, 63, 126] {
            v.push(eq(format!("eq_s0_hi{hi}_sl{sl}"), 0, "sweep").with("hi", hi).with("his", sl));
        }
        v.push(eq(format!("eq_s3_both_sl{sl}"), 3, "stereo").with("lo", 127).with("hi", 0).with("los", sl).with("his", 3 - sl));
        v.push(param(eq(format!("eq_s6_B_cuts_sl{sl}"), 6, "guitar")).with("lo", 40).with("hi", 90).with("los", sl).with("his", (sl + 1) & 3));
    }
    v.push(eq("eq_s7_off_cuts_slopes", 7, "sweep").with("los", 3).with("his", 2).with("g2", 100));
    v.push(eq("eq_s0_cut_over127", 0, "sweep").with("lo", 200).with("hi", 140));

    // Mid-run setting changes (coefficient cache): gains, 5-band flag, level, cuts and slopes
    let x = |c: Case| c.with("xchg", 1500);
    v.push(x(gains(gains(eq("eq_s5_xgains", 5, "sweep"), "", &GAINS_A), "x", &GAINS_B)));
    v.push(x(param(eq("eq_s6_xparam5", 6, "sweep")).with("xeqf", VALID | PARAM5)));
    v.push(x(param(eq("eq_s7_xparam5", 7, "sweep")).with("xeqf", VALID | PARAM5 | HI_SHELF)));
    v.push(x(gains(eq("eq_s5_xlvl", 5, "guitar"), "", &GAINS_A).with("xlvl", 100)));
    v.push(x(eq("eq_s0_xlo", 0, "sweep").with("xlo", 64)));
    v.push(x(eq("eq_s1_xslopes", 1, "sweep").with("lo", 50).with("hi", 40).with("xlos", 3).with("xhis", 1)));
    v.push(x(param(eq("eq_s4_xcut_off", 4, "stereo")).with("lo", 90).with("hi", 30).with("xlo", 0).with("xhi", 127)));
    v.push(x(param(eq("eq_s6_xband_off", 6, "guitar")).with("xg2", 64).with("xg5", 64)));
    v.push(x(param(eq("eq_s6_xnovalid", 6, "sweep")).with("xeqf", 0)));
    // Voicing changes mid-run (band state carries over, cached coefficients follow the sub)
    for (from, to) in [(5u8, 6u8), (6, 7), (0, 5), (5, 0), (7, 4), (4, 6), (2, 3)] {
        v.push(param(eq(format!("eq_qsub_{from}_{to}"), from, "sweep")).with("chg", 1500).with("qsub", to as i32).with("lo", 30).with("los", 2));
    }
    // Voicing and settings changing at different moments
    v.push(param(eq("eq_qsub_x_mixed", 6, "guitar")).with("chg", 1000).with("qsub", 4).with("xchg", 2000).with("xeqf", VALID | LO_SHELF).with("xhi", 50));
    // Two EQs in series (shared firmware cache vs per-instance cache)
    for (a, b) in [(5u8, 6u8), (6, 6), (0, 7), (4, 7)] {
        v.push(param(eq(format!("eq_series_{a}_{b}"), a, "sweep")).with("sub2", b as i32).with("lo", 20).with("his", 3).with("hi", 100));
    }
    for c in &v {
        let extra: usize = c.extra.iter().map(|(k, x)| k.len() + x.to_string().len() + 2).sum();
        assert!(extra < 500 && c.name.len() < 95, "case {} too long for the C harness", c.name);
    }
    v
}
