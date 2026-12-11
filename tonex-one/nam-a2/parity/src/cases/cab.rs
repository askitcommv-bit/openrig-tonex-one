use super::sweep;
use crate::Case;

/// Pure IR knobs: cuts off, 0 dB, no align delay.
const FLAT: [u8; 4] = [0, 127, 64, 0];
/// The pedal's default rig knobs for both cabs (dsp.c init_default_fx_chain).
const RIG: [u8; 4] = [36, 98, 64, 0];
const DUAL: i32 = 0x40;

fn c(name: String, sub: u8, p: [u8; 4], stim: &str) -> Case {
    Case::new(format!("cab_{name}"), "cab", sub, p, stim)
}

pub fn cases() -> Vec<Case> {
    let mut v = Vec::new();

    // Every built-in cab x every mic (as the single Mic 1, CAB 1 positioning), sweep + impulse
    for m in 1..=16u8 {
        for t in 0..8 {
            for s in ["sweep", "impulse"] {
                v.push(c(format!("m{m}_mic{t}_{s}"), m, FLAT, s).with("m1t", t).with("m2t", 0));
            }
        }
    }
    // Every mic as Mic 2 on two cabs
    for m in [1u8, 9] {
        for t in 1..=8 {
            v.push(c(format!("m{m}_mic2_{t}"), m, FLAT, "sweep").with("m2t", t));
        }
    }
    // Mic position / angle / distance / blend / phase / room / mutes, and the input rules
    for m in [1u8, 12] {
        let mut knob = |key: &str, vals: &[i32]| {
            for &x in vals {
                v.push(c(format!("m{m}_{key}_{x}"), m, FLAT, "sweep").with(key, x));
            }
        };
        knob("m1p", &[0, 32, 64, 96, 127]);
        knob("m1a", &[0, 1, 2, 7]);
        knob("m1d", &[0, 32, 64, 96, 127]);
        knob("m2p", &[0, 64, 127]);
        knob("m2a", &[0, 2]);
        knob("m2d", &[0, 64, 127]);
        knob("mb", &[0, 32, 64, 96, 127]);
        knob("ph", &[1]);
        knob("rm", &[0, 64, 127]);
        knob("fl", &[1, 2, 3]);
        knob("m1t", &[13]);
        knob("m2t", &[12]);
    }
    // Mutes and phase with a single mic
    for (fl, ph) in [(1, 0), (2, 0), (2, 1)] {
        v.push(c(format!("m3_single_fl{fl}_ph{ph}"), 3, FLAT, "sweep").with("m2t", 0).with("fl", fl).with("ph", ph));
    }

    // Cut knobs x slopes (6 / 12 / 18 / 24 dB/oct), including the Off positions
    for slope in 0..4 {
        for p0 in [0u8, 1, 2, 32, 64, 96, 127] {
            v.push(c(format!("lo{p0}_sl{slope}"), 1, [p0, 127, 64, 0], "sweep").with("fl", slope << 2));
        }
        for p1 in [0u8, 32, 64, 96, 125, 126, 127] {
            v.push(c(format!("hi{p1}_sl{slope}"), 1, [0, p1, 64, 0], "sweep").with("fl", slope << 4));
        }
    }
    // Standard knob sweep (cuts, level, align delay) on three cabs
    let subs = [(1u8, RIG), (8, RIG), (15, RIG)];
    v.extend(sweep("cab", &subs, &["guitar", "sweep", "impulse"], "guitar"));

    // The pedal's default rig: CAB 1 (Mesa V30, SM57 + R-121), CAB 2 (Greenback, MD421), and in series
    for s in ["guitar", "sweep", "impulse", "hot"] {
        v.push(c(format!("rig_cab1_{s}"), 1, RIG, s));
        v.push(c(format!("rig_cab2_{s}"), 2, RIG, s).with("unit", 1));
        v.push(c(format!("rig_chain_{s}"), 1, RIG, s).with("chain", 1).with("sub2", 2));
    }
    // Every model on CAB 2 (its own default mic and pool partitions)
    for m in 1..=16u8 {
        v.push(c(format!("unit1_m{m}"), m, RIG, "sweep").with("unit", 1));
    }

    // Model and mic changes mid-stream (built-in re-synthesized, history kept)
    v.push(c("chg_1to5".into(), 1, RIG, "guitar").with("chg", 1500).with("qsub", 5));
    v.push(c("chg_mic".into(), 4, RIG, "guitar").with("chg", 1500).with("qm1t", 3).with("qm1p", 100).with("qm2t", 0));
    v.push(c("chg_both".into(), 9, RIG, "guitar").with("chg", 1500).with("qsub", 14).with("qmb", 120).with("qrm", 90));
    v.push(c("chg_slopes".into(), 6, [40, 90, 64, 30], "guitar").with("chg", 1500).with("qfl", (3 << 2) | (2 << 4)));
    // Out-of-range model plays model 1; custom with no IR plays model 1
    v.push(c("m17".into(), 17, RIG, "sweep"));
    v.push(c("m0_noir".into(), 0, RIG, "sweep"));
    v.push(c("m0_noir_to3".into(), 0, RIG, "guitar").with("chg", 1500).with("qsub", 3));

    // User IR (synthetic, int16 + scale), CAB 1 and CAB 2
    for id in [1, 2] {
        for s in ["sweep", "impulse", "guitar"] {
            v.push(c(format!("ir{id}_{s}"), 0, RIG, s).with("ir", id));
        }
    }
    v.push(c("ir1_flat".into(), 0, FLAT, "impulse").with("ir", 1));
    v.push(c("ir1_unit1".into(), 0, RIG, "guitar").with("ir", 1).with("unit", 1));
    // custom -> built-in -> custom (history kept, IR comes back)
    v.push(c("ir1_tobuiltin_back".into(), 0, RIG, "guitar").with("ir", 1).with("chg", 1000).with("qsub", 7).with("chg2", 2000).with("q2sub", 0));
    // built-in with an IR loaded, then custom
    v.push(c("ir2_builtin_tocustom".into(), 10, RIG, "guitar").with("ir", 2).with("chg", 1500).with("qsub", 0));
    // IR swapped mid-stream (same length: history kept)
    v.push(c("ir_swap_1to2".into(), 0, RIG, "guitar").with("ir", 1).with("swap", 1500).with("swapir", 2));

    // Dual IR mix (IR 1 + IR 2 blended into CAB 1)
    for mb in [0, 32, 64, 96, 127] {
        v.push(c(format!("dual_mb{mb}"), 0, FLAT, "impulse").with("ir", 1).with("ir2", 2).with("fl", DUAL).with("mb", mb));
    }
    v.push(c("dual_sweep".into(), 0, RIG, "sweep").with("ir", 1).with("ir2", 2).with("fl", DUAL));
    v.push(c("dual_phase".into(), 0, FLAT, "sweep").with("ir", 1).with("ir2", 2).with("fl", DUAL).with("ph", 1).with("mb", 50));
    for mute in [1, 2, 3] {
        v.push(c(format!("dual_mute{mute}"), 0, FLAT, "sweep").with("ir", 1).with("ir2", 2).with("fl", DUAL | mute).with("ph", 1));
    }
    v.push(c("dual_no_ir2".into(), 0, FLAT, "sweep").with("ir", 1).with("fl", DUAL));
    v.push(c("dual_chg_blend".into(), 0, RIG, "guitar").with("ir", 1).with("ir2", 2).with("fl", DUAL).with("chg", 1500).with("qmb", 110).with("qph", 1));
    v.push(c("dual_toggle_on".into(), 0, RIG, "guitar").with("ir", 1).with("ir2", 2).with("chg", 1500).with("qfl", DUAL));
    v.push(c("dual_toggle_off".into(), 0, RIG, "guitar").with("ir", 1).with("ir2", 2).with("fl", DUAL).with("chg", 1500).with("qfl", 0));
    v.push(c("dual_builtin_back".into(), 0, RIG, "guitar").with("ir", 2).with("ir2", 1).with("fl", DUAL).with("mb", 80).with("chg", 1000).with("qsub", 11).with("chg2", 2000).with("q2sub", 0));

    // Long (2048-sample) IR on CAB 1
    for s in ["sweep", "impulse", "guitar", "impulse_long"] {
        v.push(c(format!("long_{s}"), 0, RIG, s).with("ir", 3));
    }
    v.push(c("long_flat".into(), 0, FLAT, "impulse").with("ir", 3));
    v.push(c("long_knobs".into(), 0, [80, 40, 100, 127], "guitar").with("ir", 3).with("fl", (3 << 2) | (1 << 4)));
    // a long IR ignores the dual mix (as on the pedal)
    v.push(c("long_dual_ignored".into(), 0, RIG, "sweep").with("ir", 3).with("ir2", 2).with("fl", DUAL));
    // long -> built-in -> long: the layout changes clear the history
    v.push(c("long_tobuiltin_back".into(), 0, RIG, "guitar").with("ir", 3).with("chg", 1000).with("qsub", 2).with("chg2", 2000).with("q2sub", 0));
    // built-in playing, long IR loaded: history cleared at once (pedal set_layout)
    v.push(c("long_builtin_with_ir".into(), 5, RIG, "guitar").with("ir", 3).with("chg", 1500).with("qsub", 0));
    v.push(c("long_swap_in".into(), 0, RIG, "guitar").with("ir", 1).with("swap", 1500).with("swapir", 3));
    v.push(c("long_swap_out".into(), 0, RIG, "guitar").with("ir", 3).with("swap", 1500).with("swapir", 2));
    v.push(c("long_swap_while_builtin".into(), 8, RIG, "guitar").with("ir", 1).with("swap", 1500).with("swapir", 3));
    v
}
