use super::sweep;
use crate::Case;

pub fn cases() -> Vec<Case> {
    let subs = [(0u8, [64u8, 40, 10, 0]), (1, [70, 30, 20, 0]), (2, [64, 64, 40, 30])];
    let mut v = sweep("gate", &subs, &["guitar", "stereo", "hot"], "guitar");
    for (sub, p) in subs {
        v.push(Case::new(format!("gate_s{sub}_sc"), "gate", sub, p, "stereo").with("gate_sc", 1));
    }
    v
}
