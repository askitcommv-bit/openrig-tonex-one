//! Acoustic Sim: every voice swept, then Tone / Piezo ramps (the EQ is redesigned every block),
//! voice changes (filter and octave-voice restarts), Level edges, the category-change reset and
//! long 12-string runs.

use super::sweep;
use crate::Case;

const F: &str = "acoustic";

pub fn cases() -> Vec<Case> {
    // p: Body, Tone, Piezo / 12-String, Level
    let subs: Vec<(u8, [u8; 4])> = (0..8).map(|s| (s, [110u8, 64, 64, 64])).collect();
    let mut v = sweep(F, &subs, &["guitar", "melody", "stereo", "hot", "sweep", "impulse"], "guitar");

    for sub in 0..6u8 {
        v.push(
            Case::new(format!("acoustic_s{sub}_tone_tri"), F, sub, [110, 0, 64, 64], "guitar")
                .with("ramp_k", 1)
                .with("ramp_per", 700),
        );
        v.push(
            Case::new(format!("acoustic_s{sub}_piezo_tri"), F, sub, [110, 64, 0, 64], "melody")
                .with("ramp_k", 2)
                .with("ramp_per", 1100),
        );
    }
    for (a, b) in [(0u8, 4u8), (4, 5), (5, 3), (3, 1), (2, 5), (5, 4), (1, 6)] {
        v.push(Case::new(format!("acoustic_v{a}to{b}"), F, a, [110, 64, 90, 64], "guitar").with("chg", 1400).with("qsub", b as i32));
    }
    for lv in [0u8, 1, 63, 65, 126] {
        v.push(Case::new(format!("acoustic_lvl{lv}"), F, 4, [110, 64, 64, lv], "hot"));
    }
    v.push(
        Case::new("acoustic_body_ramp", F, 5, [0, 64, 64, 64], "guitar")
            .with("ramp_k", 0)
            .with("ramp_s", 100)
            .with("ramp_e", 3000),
    );
    for sub in [0u8, 4, 5] {
        v.push(Case::new(format!("acoustic_s{sub}_rst"), F, sub, [110, 64, 100, 64], "guitar").with("rst", 1500));
        v.push(Case::new(format!("acoustic_s{sub}_rep3"), F, sub, [127, 100, 127, 80], "melody").with("rep", 3));
    }
    v.push(Case::new("acoustic_slot0", F, 4, [110, 64, 64, 64], "stereo").with("slot", 0));
    v
}
