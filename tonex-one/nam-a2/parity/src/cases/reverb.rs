//! Reverb cases (fam_reverb.c / run/reverb.rs). Extras: rlo, rhi, trail_at, tl, tl_at, off_at,
//! on_at; a qsub change requests a clear.
use super::sweep;
use crate::Case;

const F: &str = "reverb";

/// Default knobs per sub-model: Decay, Damping, Mix, Width / Shimmer.
pub const SUBS: [(u8, [u8; 4]); 8] = [
    (0, [64, 50, 64, 96]), // Hall
    (1, [64, 50, 64, 96]), // Plate
    (2, [64, 50, 64, 96]), // Spring
    (3, [64, 50, 64, 96]), // Studio Room
    (4, [64, 50, 64, 64]), // Ambient Shimmer
    (5, [64, 50, 64, 96]), // unnamed (Hall settings)
    (6, [64, 50, 64, 96]),
    (7, [64, 50, 64, 96]),
];

pub fn cases() -> Vec<Case> {
    let mut v = sweep(F, &SUBS, &["guitar", "stereo", "hot", "impulse_long", "melody"], "guitar");
    let c = |name: String, sub: u8, p: [u8; 4], stim: &str| Case::new(format!("{F}_{name}"), F, sub, p, stim);

    for (sub, def) in SUBS {
        v.push(c(format!("s{sub}_long"), sub, [127, 20, 110, def[3]], "impulse_long"));
        v.push(c(format!("s{sub}_long_dark"), sub, [127, 127, 110, 127], "impulse_long"));
        v.push(c(format!("s{sub}_hot_max"), sub, [127, 0, 127, 127], "hot"));
        v.push(c(format!("s{sub}_trail"), sub, def, "guitar").with("trail_at", 1600));
        v.push(c(format!("s{sub}_trail_long"), sub, [120, 30, 100, def[3]], "impulse_long").with("trail_at", 700));
        v.push(c(format!("s{sub}_cuts"), sub, def, "guitar").with("rlo", 64).with("rhi", 40));
        v.push(c(format!("s{sub}_tl_fall"), sub, [110, 30, 100, def[3]], "hot").with("tl", 250).with("tl_at", 300));
        v.push(c(format!("s{sub}_tl_rise"), sub, [110, 30, 100, def[3]], "hot").with("tl", 1800).with("tl_at", 500));
        v.push(c(format!("s{sub}_off_on"), sub, def, "guitar").with("off_at", 900).with("on_at", 2200));
        v.push(c(format!("s{sub}_off_ringout"), sub, [120, 30, 100, def[3]], "impulse_long").with("off_at", 650));
        v.push(c(format!("s{sub}_off_on_ringing"), sub, [120, 30, 100, def[3]], "impulse_long").with("off_at", 700).with("on_at", 800));
    }
    for (lo, hi) in [(0, 127), (1, 127), (127, 127), (0, 0), (0, 126), (1, 0), (127, 126), (32, 96)] {
        v.push(c(format!("cut_{lo}_{hi}"), 0, [100, 40, 100, 96], "impulse_long").with("rlo", lo).with("rhi", hi));
        v.push(c(format!("cut_{lo}_{hi}_shim"), 4, [100, 40, 100, 96], "melody").with("rlo", lo).with("rhi", hi));
    }
    // sub-model changes request a clear (dsp_set_fx_model)
    for (a, b) in [(0u8, 4u8), (4, 1), (1, 2), (2, 3), (3, 0), (4, 7)] {
        v.push(c(format!("model_{a}_to_{b}"), a, [100, 40, 100, 96], "impulse_long").with("chg", 800).with("qsub", b as i32));
    }
    // shimmer amount extremes on long tails
    for p3 in [0u8, 127] {
        v.push(c(format!("shim_amt{p3}"), 4, [127, 0, 127, p3], "impulse_long"));
        v.push(c(format!("shim_amt{p3}_melody"), 4, [110, 20, 100, p3], "melody"));
    }
    v
}
