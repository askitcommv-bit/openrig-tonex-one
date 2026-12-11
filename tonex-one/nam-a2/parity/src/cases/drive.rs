//! Drive cases: the standard sweep of the seven models plus sub 7 (plays as the TS808), every
//! model at full drive on the hot stimulus, and model changes that share the inner low-pass
//! (Big Muff ↔ SD-1).

use super::sweep;
use crate::Case;

pub fn cases() -> Vec<Case> {
    let subs: Vec<(u8, [u8; 4])> = (0..8u8).map(|s| (s, [64, 64, 64, 0])).collect();
    let mut v = sweep("drive", &subs, &["guitar", "stereo", "hot", "sweep"], "guitar");
    for s in 0..8u8 {
        v.push(Case::new(format!("drive_s{s}_max_hot"), "drive", s, [127, 127, 100, 0], "hot"));
    }
    for (from, to) in [(3u8, 6u8), (6, 3), (2, 0), (0, 5)] {
        v.push(Case::new(format!("drive_qsub_{from}_{to}"), "drive", from, [96, 64, 64, 20], "guitar").with("chg", 1760).with("qsub", to as i32));
    }
    v
}
