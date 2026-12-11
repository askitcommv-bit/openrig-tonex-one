//! Delay cases (fam_delay.c / run/delay.rs). Extras: dlo, dhi, kd, trail_at, tl, tl_at, off_at,
//! on_at, bg, t2_at, t2, and the 4-Tap per-tap settings mt, mt_off, mtf, mt<t>t/f/p/l, mtq_at,
//! mtq<t>t/f/p/l.
use super::sweep;
use crate::Case;

const F: &str = "delay";

/// Default knobs per sub-model: Time, Feedback, Mix, Tone / Mod Depth.
pub const SUBS: [(u8, [u8; 4]); 8] = [
    (0, [40, 60, 64, 64]),  // Tape Stereo
    (1, [40, 60, 64, 64]),  // Ping-Pong
    (2, [40, 60, 64, 64]),  // Crisp Digital
    (3, [40, 60, 64, 64]),  // Analog BBD
    (4, [40, 60, 64, 64]),  // Modulated
    (5, [64, 60, 64, 64]),  // Slapback
    (6, [40, 60, 64, 96]),  // 4-Tap Modulated
    (7, [40, 60, 64, 64]),  // generic voicing (no named model)
];

/// The p0 the app sends for a synced time (software-wave `delay_p0_for_ms_sdram`).
fn tempo_p0(sub: u8, ms: f32) -> u8 {
    if sub == 5 {
        return (((ms - 35.0) / 115.0).clamp(0.0, 1.0) * 127.0).round() as u8;
    }
    let y = ((ms - 20.0) / 1980.0).clamp(0.0, 1.0);
    let t = ((-0.20 + (0.04 + 3.20 * y).sqrt()) / 1.60).clamp(0.0, 1.0);
    (t * 127.0).round() as u8
}

pub fn cases() -> Vec<Case> {
    let mut v = sweep(F, &SUBS, &["guitar", "stereo", "hot", "impulse_long", "melody"], "guitar");
    let c = |name: String, sub: u8, p: [u8; 4], stim: &str| Case::new(format!("{F}_{name}"), F, sub, p, stim);

    for (sub, def) in SUBS {
        // long tails: longest time, high feedback
        v.push(c(format!("s{sub}_long"), sub, [127, 110, 90, def[3]], "impulse_long"));
        v.push(c(format!("s{sub}_long_mid"), sub, [70, 100, 90, def[3]], "impulse_long"));
        // shortest time, max feedback, max tone
        v.push(c(format!("s{sub}_short_max"), sub, [0, 127, 127, 127], "guitar"));
        // storage ceiling: hot input, full feedback
        v.push(c(format!("s{sub}_hot_max"), sub, [20, 127, 127, 127], "hot"));
        // trails: input stops half-way (guitar 3200 blocks), and after the second click
        v.push(c(format!("s{sub}_trail"), sub, def, "guitar").with("trail_at", 1600));
        v.push(c(format!("s{sub}_trail_long"), sub, [90, 100, 90, def[3]], "impulse_long").with("trail_at", 700));
        // wet cuts and Kill Dry
        v.push(c(format!("s{sub}_cuts"), sub, def, "guitar").with("dlo", 64).with("dhi", 40));
        v.push(c(format!("s{sub}_kd"), sub, def, "guitar").with("kd", 1));
        // time level: falling (saturation and detectors follow it) and rising
        v.push(c(format!("s{sub}_tl_fall"), sub, [30, 110, 90, def[3]], "hot").with("tl", 250).with("tl_at", 300));
        v.push(c(format!("s{sub}_tl_rise"), sub, [30, 110, 90, def[3]], "hot").with("tl", 1800).with("tl_at", 500));
    }

    // tempo sync: the knob values the app sends at 120 and 90 BPM (1/4, 1/8d, 1/8, 1/8t, 1/2)
    for bpm in [120.0f32, 90.0, 40.0, 240.0] {
        let q = 60_000.0 / bpm;
        for (div, ms) in [("q", q), ("8d", q * 0.75), ("8", q * 0.5), ("8t", q / 3.0), ("h", q * 2.0)] {
            for sub in [0u8, 2, 5, 6] {
                let p0 = tempo_p0(sub, ms);
                v.push(c(format!("s{sub}_tempo{}_{div}", bpm as u32), sub, [p0, 70, 80, 64], "impulse_long"));
            }
        }
    }

    // every cut value class: Off, lowest, top; High Cut Off/lowest/top, both at once
    for (lo, hi) in [(0, 127), (1, 127), (127, 127), (0, 0), (0, 126), (1, 0), (127, 126), (32, 96)] {
        v.push(c(format!("cut_{lo}_{hi}"), 2, [40, 90, 100, 64], "impulse_long").with("dlo", lo).with("dhi", hi));
        v.push(c(format!("cut_{lo}_{hi}_tape"), 0, [40, 90, 100, 64], "melody").with("dlo", lo).with("dhi", hi));
    }
    // Kill Dry with trails (Kill Dry only acts while input is fed), with cuts, on stereo
    v.push(c("kd_trail".into(), 1, [40, 80, 100, 64], "guitar").with("kd", 1).with("trail_at", 1200));
    v.push(c("kd_cuts_stereo".into(), 1, [40, 80, 100, 64], "stereo").with("kd", 1).with("dlo", 40).with("dhi", 60));

    // engine on/off: rings out with its last settings, frees the ring, a clear on the way back
    for sub in [0u8, 1, 4, 6] {
        let p = [50, 90, 90, 80];
        v.push(c(format!("s{sub}_off_on"), sub, p, "guitar").with("off_at", 900).with("on_at", 2200));
        v.push(c(format!("s{sub}_off_ringout"), sub, p, "impulse_long").with("off_at", 650));
        v.push(c(format!("s{sub}_off_on_bg"), sub, p, "impulse_long").with("off_at", 650).with("on_at", 5000).with("bg", 4096));
        // back on while still ringing: the clear wipes the tail
        v.push(c(format!("s{sub}_off_on_ringing"), sub, [90, 110, 90, 80], "impulse_long").with("off_at", 700).with("on_at", 900));
    }
    // ring size changes: shrink then grow (with and without the background tidy), knob change
    // while off
    for bg in [0, 512, 100_000] {
        v.push(
            c(format!("shrink_grow_bg{bg}"), 2, [100, 100, 90, 64], "impulse_long")
                .with("chg", 400)
                .with("q0", 10)
                .with("t2_at", 1500)
                .with("t2", 127)
                .with("bg", bg),
        );
    }
    v.push(c("grow_shrink".into(), 0, [10, 100, 90, 64], "impulse_long").with("chg", 300).with("q0", 120).with("t2_at", 1200).with("t2", 30));
    v.push(c("chg_while_off".into(), 2, [60, 100, 90, 64], "impulse_long").with("off_at", 700).with("chg", 900).with("q0", 120).with("on_at", 1500));
    // sub-model change mid-tail (no clear for Delay)
    for (a, b) in [(0u8, 6u8), (6, 1), (1, 5), (5, 3)] {
        v.push(c(format!("model_{a}_to_{b}"), a, [40, 100, 90, 64], "impulse_long").with("chg", 800).with("qsub", b as i32));
    }
    v.extend(mtap_cases());
    v
}

/// A 4-Tap unit as extras: per tap (time14, fb, pan, level).
fn taps(mut c: Case, t: [(i32, i32, i32, i32); 4]) -> Case {
    for (i, (tm, f, p, l)) in t.into_iter().enumerate() {
        c = c.with(&format!("mt{i}t"), tm).with(&format!("mt{i}f"), f).with(&format!("mt{i}p"), p).with(&format!("mt{i}l"), l);
    }
    c
}

/// 4-Tap Modulated per-tap settings (fw a43ddc5): Sync / Free times, pans, levels, feedback shares.
fn mtap_cases() -> Vec<Case> {
    let mut v = Vec::new();
    let c = |name: &str, p: [u8; 4], stim: &str| Case::new(format!("{F}_mt_{name}"), F, 6, p, stim).with("mt", 0);
    let p = [60u8, 70, 100, 40];
    // the original taps as editable settings (quantised pans / levels) vs none (the sweep)
    v.push(c("legacy", p, "impulse_long"));
    v.push(c("legacy_guitar", p, "guitar"));
    // Sync, uniform full share (one filter path, fb_share 1)
    let sync = [(1000, 127, 0, 127), (3000, 127, 127, 100), (5500, 127, 32, 80), (8192, 127, 96, 60)];
    v.push(taps(c("sync", p, "impulse_long"), sync));
    v.push(taps(c("sync_melody", p, "melody"), sync));
    v.push(taps(c("sync_stereo", p, "stereo"), sync));
    // uniform reduced share (fb_share < 1)
    let uni = [(2048, 60, 10, 127), (4096, 60, 117, 127), (6144, 60, 40, 127), (8192, 60, 88, 127)];
    v.push(taps(c("uniform60", [60, 127, 100, 40], "impulse_long"), uni));
    // uneven shares: the second feedback path, with and without wet cuts
    let split = [(1500, 127, 0, 127), (2900, 30, 127, 110), (6000, 0, 64, 90), (8192, 90, 100, 127)];
    v.push(taps(c("split", [60, 120, 100, 40], "impulse_long"), split));
    v.push(taps(c("split_cuts", [60, 120, 100, 40], "impulse_long"), split).with("dlo", 50).with("dhi", 30));
    v.push(taps(c("split_hot", [30, 127, 127, 127], "hot"), split));
    v.push(taps(c("split_trail", [60, 120, 100, 40], "guitar"), split).with("trail_at", 1600));
    v.push(taps(c("split_kd", [60, 120, 100, 40], "guitar"), split).with("kd", 1));
    v.push(taps(c("split_tl", [40, 120, 100, 40], "hot"), split).with("tl", 300).with("tl_at", 400));
    // feedback ceiling: every tap loud, full share, Feedback at max (fb_max clamps fb)
    let loud = [(2048, 127, 0, 127), (4096, 127, 127, 127), (6144, 127, 0, 127), (8192, 127, 127, 127)];
    v.push(taps(c("fbmax", [10, 127, 127, 127], "impulse_long"), loud));
    v.push(taps(c("fbmax_hot", [10, 127, 127, 127], "hot"), loud));
    // shares beyond 100 % (up to 2x Time): the ring clamps at 2000 ms
    let long = [(16383, 127, 0, 127), (12000, 127, 127, 100), (9000, 80, 64, 90), (100, 127, 30, 60)];
    v.push(taps(c("sync_2x", [100, 90, 100, 20], "impulse_long"), long));
    v.push(taps(c("sync_2x_max", [127, 90, 100, 20], "impulse_long"), long));
    // all taps short (ring of 128 samples), all taps at 0
    v.push(taps(c("sync_zero", [20, 100, 100, 127], "guitar"), [(0, 127, 0, 127), (0, 127, 127, 127), (0, 50, 64, 127), (0, 127, 64, 0)]));
    v.push(taps(c("sync_short", [0, 100, 100, 0], "guitar"), [(64, 127, 0, 127), (300, 127, 127, 127), (900, 50, 64, 127), (2000, 127, 64, 60)]));
    // Free times (ms), whatever Time says; fractional sample positions
    let free = [(2458, 127, 0, 127), (4915, 100, 127, 110), (7373, 127, 40, 90), (16383, 64, 90, 127)];
    for (name, t0) in [("free", 100u8), ("free_t0", 0), ("free_t127", 127)] {
        v.push(taps(c(name, [t0, 90, 100, 60], "impulse_long"), free).with("mtf", 1));
    }
    v.push(taps(c("free_melody", [60, 90, 100, 60], "melody"), free).with("mtf", 1));
    v.push(taps(c("free_short", [60, 90, 100, 127], "guitar"), [(1, 127, 0, 127), (37, 127, 127, 127), (411, 0, 64, 127), (999, 127, 64, 127)]).with("mtf", 1));
    // settings appear, change and go mid-run (need, recompute, back to the original taps)
    v.push(taps(c("appear", p, "impulse_long"), split).with("mt", 900));
    v.push(taps(c("vanish", p, "impulse_long"), split).with("mt_off", 900));
    v.push(taps(c("change", p, "impulse_long"), sync).with("mtq_at", 900).with("mtq2l", 10).with("mtq1f", 20).with("mtq3t", 12000));
    v.push(taps(c("to_free", p, "impulse_long"), sync).with("mtq_at", 900).with("mtq0t", 4000));
    // Time knob moves with own taps (Sync follows it, the ring resizes)
    v.push(taps(c("time_chg", p, "impulse_long"), sync).with("chg", 700).with("q0", 120).with("t2_at", 2000).with("t2", 15));
    // on / off: rings out by the longest tap; the second path's filters survive a clear
    v.push(taps(c("off_on", [60, 110, 100, 40], "guitar"), split).with("off_at", 900).with("on_at", 2000));
    v.push(taps(c("off_ringout", [60, 110, 100, 40], "impulse_long"), split).with("off_at", 650));
    v.push(taps(c("off_on_ringing", [60, 110, 100, 40], "impulse_long"), split).with("off_at", 700).with("on_at", 760).with("dlo", 40));
    // model changes with a unit present: other sub-models ignore it, 4-Tap picks it up
    v.push(taps(c("model_6_to_2", p, "impulse_long"), split).with("chg", 800).with("qsub", 2));
    v.push(taps(Case::new(format!("{F}_mt_model_2_to_6"), F, 2, p, "impulse_long").with("mt", 0), split).with("chg", 800).with("qsub", 6));
    // every sub-model with a unit present (only 4-Tap uses it)
    for (sub, def) in SUBS {
        v.push(taps(Case::new(format!("{F}_mt_s{sub}_unit"), F, sub, def, "guitar").with("mt", 0), split));
    }
    // knob sweep with own taps
    for k in 0..4 {
        for val in [0u8, 64, 127] {
            let mut q = [60u8, 90, 100, 60];
            q[k] = val;
            v.push(taps(c(&format!("split_p{k}_{val}"), q, "guitar"), split));
        }
    }
    v
}
