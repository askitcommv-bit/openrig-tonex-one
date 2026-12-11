//! Tuner cases: the reading (note, cents, frequency, lock) and the tuner's internals per block,
//! on the stimuli and on exact sines (`sine_mhz`, generated identically by both runners).

use crate::Case;

pub fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    for stim in ["guitar", "melody", "sweep", "stereo", "hot", "impulse"] {
        v.push(Case::new(format!("tuner_{stim}"), "tuner", 0, [0; 4], stim));
    }
    // (name, milli-Hz, amplitude in thousandths)
    let sines: [(&str, i32, i32); 19] = [
        ("e1", 41_203, 300),
        ("e2", 82_407, 300),
        ("a2", 110_000, 300),
        ("d3", 146_832, 300),
        ("g3", 195_998, 300),
        ("gs3", 207_652, 300), // mid-octave: the log2 bias is largest here
        ("b3", 246_942, 300),
        ("e4", 329_628, 300),
        ("a4_p10c", 442_549, 300),
        ("a4_m49c", 427_699, 300),
        ("a4_p49c", 452_659, 300),
        ("e6_fret24", 1_318_510, 300),
        ("above_range", 1_400_000, 300),
        ("below_range", 30_000, 300),
        ("hum_60hz", 60_000, 50),
        ("quiet_gated", 110_000, 2),
        ("quiet_open", 110_000, 10),
        ("loud", 110_000, 990),
        ("c8", 4_186_009, 300),
    ];
    for (name, mhz, amp) in sines {
        v.push(Case::new(format!("tuner_sine_{name}"), "tuner", 0, [0; 4], "guitar").with("sine_mhz", mhz).with("sine_amp", amp));
    }
    // Long sine: the steady reading and smoothing over 8 s.
    v.push(Case::new("tuner_sine_a2_long", "tuner", 0, [0; 4], "impulse_long").with("sine_mhz", 110_000));
    // Off / on: starts late, off mid-note (reading cleared, ring kept), on again.
    v.push(Case::new("tuner_toggle", "tuner", 0, [0; 4], "melody").with("on", 500).with("off", 3000).with("on2", 3500));
    v.push(Case::new("tuner_never_on", "tuner", 0, [0; 4], "guitar").with("on", -5));
    v
}
