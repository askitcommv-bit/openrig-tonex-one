//! Looper cases: event scripts (record / close / layer / mute / stop / clear / knobs / footswitch)
//! applied before given blocks, rendered on top of a stimulus that stands in for the chain output.
//! Most scripts also run with `probe=1` and `probe=2`, which put the looper's state on the right
//! channel per block (see `c/fam_looper.c`). Event codes: `c/fam_looper.c`.

use crate::Case;

// event ops (c/fam_looper.c)
const SELECT: i32 = 1;
const PRESS: i32 = 2;
const CLEAR_SEL: i32 = 3;
const STOP_ALL: i32 = 4;
const LEVEL: i32 = 5;
const STATE: i32 = 6;
const STOP: i32 = 7;
const IN_LEVEL: i32 = 8;
const TAP: i32 = 9;
const CLEAR: i32 = 10;
const BASS: i32 = 11;
const MID: i32 = 12;
const TREBLE: i32 = 13;
const ST_PRESS: i32 = 20;
const ST_HOLD: i32 = 21;
const ST_RELEASE: i32 = 22;
const ST_TUNER: i32 = 23;
const NEXT: i32 = 24;
const SEL_RAW: i32 = 25;
const TONE_KNOB: i32 = 26;
const VOL_KNOB: i32 = 27;
const DOWN: i32 = 30;
const UP: i32 = 31;
const TUNER: i32 = 32;
const HOLD_ACT: i32 = 33;
const MUTE: i32 = 35;

/// (block, op, a, b)
type Ev = (i32, i32, i32, i32);

fn script(name: &str, stim: &str, evs: &[Ev]) -> Case {
    let mut c = Case::new(format!("looper_{name}"), "looper", 0, [0; 4], stim);
    for (n, &(blk, op, a, b)) in evs.iter().enumerate() {
        c = c.with(&format!("e{n}"), blk).with(&format!("c{n}"), op * 1_000_000 + a * 10_000 + b);
    }
    // The C side reads at most 511 characters of extras (harness.h `case_t.extra`).
    let extras = c.line().splitn(9, ' ').nth(8).unwrap_or("").len();
    assert!(extras < 480, "looper_{name}: {extras} characters of extras, split the script");
    c
}

/// The script as audio (both channels), plus its two probe variants.
fn with_probes(v: &mut Vec<Case>, name: &str, stim: &str, evs: &[Ev], extra: &[(&str, i32)]) {
    for probe in 0..3 {
        let n = if probe == 0 { name.to_string() } else { format!("{name}_p{probe}") };
        let mut c = script(&n, stim, evs);
        for &(k, val) in extra {
            c = c.with(k, val);
        }
        if probe > 0 {
            c = c.with("probe", probe);
        }
        v.push(c);
    }
}

pub fn cases() -> Vec<Case> {
    let mut v = Vec::new();

    // One loop, 800 ms, closed by taps: seam bake on the first pass, then several wraps.
    let basic: &[Ev] = &[(100, TAP, 0, 0), (900, TAP, 0, 0)];
    for stim in ["guitar", "stereo", "hot", "sweep", "melody", "impulse"] {
        v.push(script(&format!("basic_{stim}"), stim, basic));
    }
    with_probes(&mut v, "basic", "guitar", basic, &[]);

    // Layering: loop 1 = 1 s cycle; loop 2 closed early (carries on to 2 cycles); loop 3 closed
    // late (trimmed to 1 cycle with the extra crossfaded into its head).
    let layer: &[Ev] = &[
        (100, TAP, 0, 0),
        (1100, TAP, 0, 0),
        (1600, TAP, 1, 0),
        (3500, TAP, 1, 0),
        (4200, TAP, 2, 0),
        (5350, TAP, 2, 0),
    ];
    with_probes(&mut v, "layer", "melody", layer, &[]);
    v.push(script("layer_stereo", "impulse_long", layer));

    // ALT out of a recording closes it; ALT out of a later loop before the cycle end lets it
    // finish by itself; ALT steps loop 1 -> 2 -> 3 -> all -> 1.
    let alt: &[Ev] = &[
        (100, TAP, 0, 0),
        (700, NEXT, 0, 0),
        (900, TAP, 1, 0),
        (2400, NEXT, 0, 0),
        (2600, NEXT, 0, 0),
        (2700, NEXT, 0, 0),
        (2800, NEXT, 0, 0),
        (3000, SEL_RAW, 0, 2),
        (3001, SEL_RAW, 2, 0),
    ];
    with_probes(&mut v, "alt", "melody", alt, &[]);

    // Mute / unmute ramps, levels, record level, playback tone on and back to flat.
    let mix: &[Ev] = &[
        (50, IN_LEVEL, 0, 90),
        (100, TAP, 0, 0),
        (700, TAP, 0, 0),
        (1200, TAP, 0, 0),
        (1500, TAP, 0, 0),
        (1800, LEVEL, 0, 70),
        (2000, BASS, 0, 0),
        (2200, MID, 0, 127),
        (2400, TREBLE, 9, 20),
        (2600, LEVEL, 9, 127),
        (3000, BASS, 0, 64),
        (3001, MID, 0, 64),
        (3002, TREBLE, 0, 64),
        (3500, BASS, 0, 100),
        (3600, STATE, 0, 0),
        (4000, LEVEL, 3, 40),
        (4100, TREBLE, 3, 110),
        (4200, IN_LEVEL, 7, 30),
    ];
    with_probes(&mut v, "mix", "melody", mix, &[]);
    v.push(script("mix_stereo", "stereo", &mix[..9]));
    v.push(script("mix_hot", "hot", &mix[..7]));

    // Double tap within 0.5 s on a playing loop: stop all (the first tap's mute is undone), the
    // next tap restarts every loop that was playing, from the top. Taps on different loops never.
    let dbl: &[Ev] = &[
        (100, TAP, 0, 0),
        (600, TAP, 0, 0),
        (800, TAP, 1, 0),
        (1300, TAP, 1, 0),
        (1600, TAP, 0, 0),
        (1700, TAP, 1, 0),
        (1800, TAP, 1, 0),
        (1900, TAP, 1, 0),
        (2600, TAP, 0, 0),
        (3200, PRESS, 0, 0),
        (3400, PRESS, 0, 0),
        (3450, PRESS, 0, 0),
        (4000, PRESS, 0, 0),
    ];
    with_probes(&mut v, "double_tap", "melody", dbl, &[]);

    // The footswitch on the looper's clock: tap = record, tap = close, press = mute at once and a
    // 1..3 s hold clears; a hold on an empty loop takes the recording back.
    let stomp: &[Ev] = &[
        (100, DOWN, 0, 0),
        (130, UP, 0, 0),
        (900, DOWN, 0, 0),
        (905, UP, 0, 0),
        (1500, DOWN, 0, 0),
        (3000, UP, 0, 0),
        (3200, DOWN, 0, 0),
        (4600, UP, 0, 0),
        (5000, DOWN, 0, 0),
        (5005, UP, 0, 0),
        (5800, DOWN, 0, 0),
        (5803, UP, 0, 0),
        (6200, DOWN, 0, 0),
        (6205, UP, 0, 0),
        (6900, DOWN, 0, 0),
        (6950, UP, 0, 0),
        (7100, DOWN, 0, 0),
        (7140, UP, 0, 0),
    ];
    with_probes(&mut v, "stomp", "melody", stomp, &[]);

    // A 3 s hold opens the tuner (a mute from the press is undone), tuner mute pauses the loops
    // (dsp.c: no looper_sample), a tap closes the tuner. Then the same hold with Bypass (the
    // looper hears no release and stays clear-armed) and with Off (a late release clears nothing).
    let tuner: &[Ev] = &[
        (100, DOWN, 0, 0),
        (110, UP, 0, 0),
        (700, DOWN, 0, 0),
        (710, UP, 0, 0),
        (1000, DOWN, 0, 0),
        (4300, UP, 0, 0),
        (4300, MUTE, 1, 0),
        (4400, DOWN, 0, 0),
        (4410, UP, 0, 0),
        (4410, MUTE, 0, 0),
        (4450, HOLD_ACT, 0, 1),
        (4500, DOWN, 0, 0),
        (7700, UP, 0, 0),
        (7900, DOWN, 0, 0),
        (7905, UP, 0, 0),
    ];
    with_probes(&mut v, "tuner_hold", "impulse_long", tuner, &[]);
    let hold_off: &[Ev] = &[
        (0, HOLD_ACT, 0, 2),
        (100, DOWN, 0, 0),
        (110, UP, 0, 0),
        (700, DOWN, 0, 0),
        (710, UP, 0, 0),
        (1000, DOWN, 0, 0),
        (4600, UP, 0, 0),
        (5000, TUNER, 1, 0),
        (5100, DOWN, 0, 0),
        (5200, UP, 0, 0),
        (5300, DOWN, 0, 0),
        (5310, UP, 0, 0),
    ];
    with_probes(&mut v, "hold_off", "melody", hold_off, &[]);

    // Tuner mute while loop 2 records and loop 1 plays: everything pauses and resumes.
    let pause: &[Ev] = &[
        (100, TAP, 0, 0),
        (900, TAP, 0, 0),
        (1200, TAP, 1, 0),
        (1500, MUTE, 1, 0),
        (1800, MUTE, 0, 0),
        (2700, TAP, 1, 0),
    ];
    with_probes(&mut v, "tuner_pause", "guitar", pause, &[]);

    // All loops: tap stops them all, tap starts them, a mute is kept, a 1..3 s hold clears all.
    let all: &[Ev] = &[
        (100, TAP, 0, 0),
        (600, TAP, 0, 0),
        (700, TAP, 1, 0),
        (1300, TAP, 1, 0),
        (1600, TAP, 3, 0),
        (2000, TAP, 3, 0),
        (2400, TAP, 0, 0),
        (2600, SELECT, 3, 0),
        (2700, TAP, 3, 0),
        (2900, TAP, 3, 0),
        (3100, STOP, 1, 0),
        (3300, DOWN, 0, 0),
        (3305, UP, 0, 0),
        (4000, DOWN, 0, 0),
        (5600, UP, 0, 0),
        (5800, DOWN, 0, 0),
        (7000, UP, 0, 0),
    ];
    with_probes(&mut v, "all_loops", "melody", all, &[]);

    // Stop: a first recording stopped (edge fades, muted), a later loop stopped after 1.5 cycles
    // (trimmed to 1, crossfaded) and before one cycle (keeps an off-grid length); op 2 restarts.
    let stop: &[Ev] = &[
        (100, TAP, 0, 0),
        (800, STOP, 0, 0),
        (1000, PRESS, 0, 0),
        (1100, TAP, 1, 0),
        (2150, STOP, 9, 0),
        (2300, TAP, 1, 0),
        (2500, TAP, 2, 0),
        (2900, STOP, 2, 0),
        (3100, TAP, 2, 0),
        (3600, STOP, 3, 0),
        (4000, PRESS, 0, 0),
        (4500, STOP, 0, 0),
        (4700, STOP, 0, 0),
    ];
    with_probes(&mut v, "stop", "melody", stop, &[]);

    // Clear: one loop leaves the others and the cycle; all empty gives the memory back.
    let clear: &[Ev] = &[
        (100, TAP, 0, 0),
        (600, TAP, 0, 0),
        (700, TAP, 1, 0),
        (1200, TAP, 1, 0),
        (1500, CLEAR, 0, 0),
        (1700, TAP, 0, 0),
        (2300, TAP, 0, 0),
        (2600, CLEAR_SEL, 0, 0),
        (2800, CLEAR, 9, 0),
        (3000, CLEAR, 1, 0),
        (3100, TAP, 2, 0),
        (3500, TAP, 2, 0),
        (4200, CLEAR, 3, 0),
        (4300, TAP, 2, 0),
        (4900, TAP, 2, 0),
    ];
    with_probes(&mut v, "clear", "melody", clear, &[]);

    // Knobs with pickup: Volume scales a full loop down, catches, then sets it; Bass/Mid/Treble
    // the same; a jump only relearns; all loops move together.
    let setup: [Ev; 4] = [(100, TAP, 0, 0), (700, TAP, 0, 0), (800, TAP, 1, 0), (1400, TAP, 1, 0)];
    let mut vol: Vec<Ev> = setup.to_vec();
    for (k, pos) in [500, 490, 450, 400, 300, 200, 100, 0, 100, 300].into_iter().enumerate() {
        vol.push((1500 + 30 * k as i32, VOL_KNOB, 0, pos));
    }
    vol.push((2000, LEVEL, 0, 100));
    vol.push((2100, VOL_KNOB, 0, 300));
    vol.push((2130, VOL_KNOB, 0, 650));
    with_probes(&mut v, "knob_volume", "melody", &vol, &[]);
    let mut tone_k: Vec<Ev> = setup.to_vec();
    for (k, pos) in [100, 200, 300, 450, 600, 750, 900, 1000, 800, 600].into_iter().enumerate() {
        tone_k.push((1500 + 30 * k as i32, TONE_KNOB, 0, pos));
    }
    tone_k.push((2000, TONE_KNOB, 2, 200));
    tone_k.push((2030, TONE_KNOB, 2, 800));
    tone_k.push((2060, TONE_KNOB, 2, 790));
    tone_k.push((2090, TONE_KNOB, 5, 500));
    tone_k.push((2200, NEXT, 0, 0));
    tone_k.push((2230, TONE_KNOB, 0, 600));
    tone_k.push((2260, TONE_KNOB, 0, 300));
    with_probes(&mut v, "knob_tone", "melody", &tone_k, &[]);
    let mut knobs_all: Vec<Ev> = setup.to_vec();
    knobs_all.push((1450, LEVEL, 0, 100));
    knobs_all.push((1460, LEVEL, 1, 50));
    knobs_all.push((1470, BASS, 0, 100));
    knobs_all.push((1480, SELECT, 3, 0));
    for (k, pos) in [500, 450, 400, 350, 950].into_iter().enumerate() {
        knobs_all.push((1500 + 40 * k as i32, VOL_KNOB, 0, pos));
        knobs_all.push((1501 + 40 * k as i32, TONE_KNOB, 0, pos));
    }
    for k in 0..4 {
        knobs_all.push((1800 + k * 20, TONE_KNOB, 1, 300 + 10 * k));
    }
    with_probes(&mut v, "knobs_all", "melody", &knobs_all, &[]);

    // Raw footswitch entry points (press / hold / release / to tuner).
    let raw: &[Ev] = &[
        (100, ST_PRESS, 0, 0),
        (100, ST_RELEASE, 0, 5),
        (800, ST_PRESS, 0, 0),
        (800, ST_RELEASE, 0, 5),
        (1200, ST_PRESS, 0, 0),
        (1300, ST_HOLD, 0, 120),
        (1400, ST_RELEASE, 0, 150),
        (1600, ST_PRESS, 0, 0),
        (1700, ST_HOLD, 0, 120),
        (1800, ST_TUNER, 0, 0),
        (2000, ST_PRESS, 0, 0),
        (2010, ST_RELEASE, 0, 3),
        (2500, ST_PRESS, 0, 0),
        (2600, ST_HOLD, 0, 99),
        (2610, ST_HOLD, 0, 101),
        (2700, ST_RELEASE, 0, 310),
        (2800, ST_PRESS, 0, 0),
        (2802, ST_RELEASE, 0, 1),
    ];
    with_probes(&mut v, "raw_stomp", "guitar", raw, &[]);

    // Very short take: closed in the same block it started (48-frame minimum, 12-frame seam).
    let short: &[Ev] = &[(100, TAP, 0, 0), (100, TAP, 0, 0), (300, TAP, 1, 0), (301, TAP, 1, 0)];
    with_probes(&mut v, "short", "guitar", short, &[]);

    // Memory: the first loop fills a 1.25 s pool and closes itself; then nothing records. A later
    // loop reaching the end closes on the last whole cycle.
    let full: &[Ev] = &[(100, TAP, 0, 0), (2500, TAP, 1, 0), (2700, TAP, 1, 0)];
    with_probes(&mut v, "pool_full", "guitar", full, &[("pool", 60_000)]);
    let full2: &[Ev] = &[(100, TAP, 0, 0), (500, TAP, 0, 0), (700, TAP, 1, 0), (2900, TAP, 1, 0)];
    with_probes(&mut v, "pool_full_cycle", "guitar", full2, &[("pool", 100_000)]);
    // Too little memory: not ready, the input passes untouched.
    with_probes(&mut v, "not_ready", "guitar", &[(100, TAP, 0, 0), (900, TAP, 0, 0), (1000, NEXT, 0, 0)], &[("pool", 1000)]);

    // --- firmware bugs, kept for parity (see the report) ---
    // B1: op 4 stop-all while recording, then a press: the recording becomes a muted loop without
    // finish_rec (no cycle, memory not claimed), so loop 2 records over it.
    let b1: &[Ev] = &[(100, TAP, 0, 0), (700, STOP_ALL, 0, 0), (900, PRESS, 0, 0), (1000, TAP, 1, 0), (1500, TAP, 1, 0), (1800, TAP, 0, 0)];
    with_probes(&mut v, "bug_stopall_rec", "guitar", b1, &[]);
    // B2: a double-tap stop-all while another loop is still closing on the grid: that loop keeps
    // recording and starts playing when it closes, despite the stop.
    let b2: &[Ev] = &[(100, TAP, 0, 0), (600, TAP, 0, 0), (700, TAP, 1, 0), (1000, TAP, 1, 0), (1050, TAP, 0, 0), (1100, TAP, 0, 0), (1200, TAP, 0, 0)];
    with_probes(&mut v, "bug_doubletap_closing", "guitar", b2, &[]);
    // B3: muted within 8 ms of closing: the seam bake pauses, and resumes on unmute at the
    // current position, writing the live input into the middle of the loop.
    let b3: &[Ev] = &[(100, TAP, 0, 0), (900, TAP, 0, 0), (902, TAP, 0, 0), (1500, TAP, 0, 0)];
    with_probes(&mut v, "bug_mute_during_seam", "guitar", b3, &[]);
    // B4: stop-all during the seam bake: edge fades instead (the fallback path).
    let b4: &[Ev] = &[(100, TAP, 0, 0), (900, TAP, 0, 0), (903, STOP_ALL, 0, 0), (1500, PRESS, 0, 0)];
    with_probes(&mut v, "stopall_during_seam", "guitar", b4, &[]);

    v
}
