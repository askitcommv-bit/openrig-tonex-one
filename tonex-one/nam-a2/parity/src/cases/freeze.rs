//! Audio Freeze: every knob swept with the trigger engaging and releasing (Latch taps, Momentary
//! holds), re-freezes, presses during a fade, mode changes while frozen, the reset, a trigger
//! before any playing, and long sustains (`rep`).

use crate::Case;

const F: &str = "freeze";

/// Latch: tap at `a` (freeze) and at `b` (release). Momentary: hold from `a` to `b`.
fn trig(c: Case, a: i32, b: i32) -> Case {
    if c.sub & 1 == 0 {
        c.with("on0", a).with("off0", a).with("on1", b).with("off1", b)
    } else {
        c.with("on0", a).with("off0", b)
    }
}

pub fn cases() -> Vec<Case> {
    // p: Pad Level, Rise, Fall, Tone
    let def = [100u8, 30, 60, 90];
    let mut v = Vec::new();
    for sub in 0..4u8 {
        for (stim, a, b) in [("guitar", 800, 2400), ("melody", 7000, 8200), ("stereo", 700, 1500), ("hot", 500, 1100)] {
            v.push(trig(Case::new(format!("freeze_s{sub}_def_{stim}"), F, sub, def, stim), a, b));
        }
        for k in 0..4 {
            for val in [0u8, 32, 64, 96, 127] {
                let mut p = def;
                p[k] = val;
                v.push(trig(Case::new(format!("freeze_s{sub}_p{k}_{val}"), F, sub, p, "guitar"), 800, 2400));
            }
        }
        let mut c = Case::new(format!("freeze_s{sub}_chg"), F, sub, def, "guitar").with("chg", 1600);
        for k in 0..4 {
            c = c.with(&format!("q{k}"), (127 - def[k]) as i32);
        }
        v.push(trig(c, 800, 2400));
        v.push(Case::new(format!("freeze_s{sub}_untriggered"), F, sub, def, "guitar"));
    }

    // Latch: three taps (re-freeze captures fresh playing), a tap during the fade-out
    v.push(
        Case::new("freeze_latch_refreeze", F, 0, def, "guitar")
            .with("on0", 600).with("off0", 600)
            .with("on1", 1300).with("off1", 1300)
            .with("on2", 1800).with("off2", 1800),
    );
    v.push(
        Case::new("freeze_latch_tap_in_fade", F, 0, [127, 0, 127, 127], "guitar")
            .with("on0", 700).with("off0", 700)
            .with("on1", 1500).with("off1", 1500)
            .with("on2", 1700).with("off2", 1700),
    );
    // A held latch press only toggles once; a momentary re-press refreezes
    v.push(Case::new("freeze_latch_held", F, 0, def, "guitar").with("on0", 800).with("off0", 2400));
    v.push(
        Case::new("freeze_mom_repress", F, 1, [127, 64, 20, 64], "guitar")
            .with("on0", 600).with("off0", 1100)
            .with("on1", 1200).with("off1", 1900)
            .with("on2", 2000).with("off2", 2600),
    );
    // Mode changes while frozen: Latch → Momentary (not held: unfreezes), Momentary → Latch
    v.push(Case::new("freeze_latch_to_mom", F, 0, def, "guitar").with("on0", 800).with("off0", 800).with("chg", 1500).with("qsub", 1));
    v.push(Case::new("freeze_mom_to_latch", F, 1, def, "guitar").with("on0", 800).with("chg", 1500).with("qsub", 0).with("off0", 2000));
    // Reset while frozen, trigger before anything was played, extremes of rise / fall
    v.push(Case::new("freeze_rst", F, 0, def, "guitar").with("on0", 800).with("off0", 800).with("rst", 1600));
    v.push(Case::new("freeze_at_start", F, 0, def, "guitar").with("on0", 0).with("off0", 0));
    v.push(Case::new("freeze_fast", F, 1, [127, 0, 0, 127], "hot").with("on0", 300).with("off0", 900));
    v.push(Case::new("freeze_slow", F, 0, [127, 127, 127, 0], "guitar").with("on0", 400).with("off0", 400).with("on1", 1600).with("off1", 1600));
    // Long sustains: a chord held across passes, a pad level sweep while frozen
    v.push(Case::new("freeze_long_latch", F, 0, def, "melody").with("on0", 7000).with("off0", 7000).with("rep", 3));
    v.push(Case::new("freeze_long_mom", F, 1, [80, 64, 100, 40], "guitar").with("on0", 1800).with("off0", 8500).with("rep", 3));
    v.push(
        Case::new("freeze_pad_tri", F, 0, [0, 30, 60, 90], "guitar")
            .with("on0", 800).with("off0", 800)
            .with("ramp_k", 0)
            .with("ramp_per", 600)
            .with("ramp_s", 800),
    );
    v
}
