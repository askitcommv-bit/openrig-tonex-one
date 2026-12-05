//! The pedal's Compressor block (Firmware v1.3.8+): its eight models, their knobs, defaults and
//! readouts. The numbers mirror `voice()` in `nam-a2/fw/comp.c`; keep the two in step.

/// One compressor model: its name and its four knobs.
pub struct CompModel {
    /// Name in the model picker.
    pub name: &'static str,
    /// Name on the block tile.
    pub short: &'static str,
    pub knobs: [&'static str; 4],
    /// One line on what it's modelled on and how it feels, under the model picker.
    pub blurb: &'static str,
    /// Settings a slot starts with when you pick this model in the app.
    pub defaults: [u8; 4],
}

pub const COMP_MODELS: [CompModel; 8] = [
    CompModel {
        name: "Opto",
        short: "Opto Comp",
        knobs: ["Compression", "Speed", "Blend", "Level"],
        blurb: "Demeter Compulator style optical: smooth and transparent, gain comes back fast then slowly.",
        defaults: [64, 48, 0, 64],
    },
    CompModel {
        name: "VCA Studio",
        short: "VCA Studio",
        knobs: ["Threshold", "Ratio", "Attack", "Level"],
        blurb: "Precise studio VCA with automatic makeup gain. Ratio fully right is a limiter with a slow tail.",
        defaults: [56, 40, 77, 64],
    },
    CompModel {
        name: "Dyna",
        short: "Dyna Squash",
        knobs: ["Sensitivity", "Attack", "Tone", "Output"],
        blurb: "MXR Dyna Comp style OTA squash: the pick pops through, clamps, then the note swells back. Tone 0 = stock (dark).",
        defaults: [64, 64, 0, 64],
    },
    CompModel {
        name: "Ross",
        short: "Ross Squash",
        knobs: ["Sustain", "Attack", "Tone", "Level"],
        blurb: "Ross Compressor style: the same OTA loop, smoother and fuller, less treble loss. Tone 0 = stock.",
        defaults: [64, 82, 0, 64],
    },
    CompModel {
        name: "Blend",
        short: "Blend Comp",
        knobs: ["Sustain", "Blend", "Tone", "Level"],
        blurb: "Keeley Compressor Plus / Wampler Ego / Xotic SP style: clean Ross-type squash with a dry Blend.",
        defaults: [64, 0, 64, 64],
    },
    CompModel {
        name: "CS-3",
        short: "CS-3 Comp",
        knobs: ["Sustain", "Attack", "Tone", "Level"],
        blurb: "Boss CS-3 style VCA pedal: heavy sustain, a fast Attack gives its pick 'tick', treble Tone.",
        defaults: [64, 52, 64, 64],
    },
    CompModel {
        name: "FET",
        short: "FET Comp",
        knobs: ["Input", "Ratio", "Release", "Output"],
        blurb: "Origin Cali76 style (1176 in a pedal): fast and punchy, grit as it squeezes; All = all buttons in.",
        defaults: [64, 0, 50, 64],
    },
    CompModel {
        name: "Squeezer",
        short: "Squeezer",
        knobs: ["Squeeze", "Tone", "Blend", "Level"],
        blurb: "Dan Armstrong Orange Squeezer style JFET: gentle, mid-forward, a little warm bloom.",
        defaults: [64, 64, 0, 64],
    },
];

/// The model for a compressor block's sub-model (all 8 sub-models are compressors).
pub fn comp_model(sub: u8) -> &'static CompModel {
    COMP_MODELS.get(sub as usize).unwrap_or(&COMP_MODELS[0])
}

fn t(v: u8) -> f32 {
    (v & 0x7F) as f32 / 127.0
}

/// base * ratio^t, as `log_map` in comp.c.
fn log_map(base: f32, ratio: f32, v: u8) -> f32 {
    base * ratio.powf(t(v))
}

fn ms(x: f32) -> String {
    if x >= 1000.0 {
        format!("{:.1} s", x / 1000.0)
    } else if x >= 10.0 {
        format!("{x:.0} ms")
    } else {
        format!("{x:.1} ms")
    }
}

fn khz(x: f32) -> String {
    format!("{:.1} kHz", x / 1000.0)
}

fn db(x: f32) -> String {
    format!("{x:+.1} dB")
}

fn pct(v: u8) -> String {
    format!("{}%", (v as u32 * 100) / 127)
}

fn drive(range_db: f32, v: u8) -> String {
    format!("+{:.0} dB", range_db * t(v))
}

/// Tone tilt: 64 = flat, 0 / 127 = -/+ `max_db` (`tilt_knob` in comp.c).
/// Readouts stay within ~9 characters: the slider's value box is 64 px wide.
fn tilt(max_db: f32, v: u8) -> String {
    let d = ((v & 0x7F) as f32 - 64.0) * (max_db / 63.0);
    if d.abs() < 0.05 { "flat".into() } else { db(d) }
}

/// FET ratio buttons for `p1`: 4, 8, 12, 20, All.
pub fn fet_ratio_zone(p1: u8) -> usize {
    ((p1 & 0x7F) as usize * 5) / 128
}

/// What knob `pidx` of model `sub` is set to, in its own unit.
pub fn comp_readout(sub: u8, pidx: usize, v: u8) -> String {
    let pedal_out = || db(((v & 0x7F) as f32 - 64.0) * (15.0 / 63.0));
    match (sub, pidx) {
        (1, 3) => db(((v & 0x7F) as f32 - 64.0) * (12.0 / 63.0)),
        (_, 3) => pedal_out(),
        // Opto
        (0, 0) => drive(30.0, v),
        (0, 1) => ms(log_map(2000.0, 0.15, v)),
        (0, 2) | (4, 1) | (7, 2) => pct(v),
        // VCA Studio
        (1, 0) => format!("{:.0} dB", -10.0 - 40.0 * t(v)),
        (1, 1) => {
            if v >= 127 {
                "limiter".into()
            } else {
                format!("{:.1}:1", 1.5 + 18.5 * t(v) * t(v))
            }
        }
        (1, 2) => ms(log_map(0.3, 200.0, v)),
        // Dyna / Ross / Blend
        (2, 0) | (3, 0) | (4, 0) => drive(30.0, v),
        (2, 1) | (3, 1) => ms(log_map(1.0, 25.0, v)),
        (2, 2) if v == 0 => "stock".into(),
        (3, 2) if v == 0 => "stock".into(),
        (2, 2) => khz(log_map(4500.0, 12000.0 / 4500.0, v)),
        (3, 2) => khz(log_map(6000.0, 14000.0 / 6000.0, v)),
        (4, 2) => tilt(8.0, v),
        // CS-3
        (5, 0) => drive(36.0, v),
        (5, 1) => ms(log_map(0.5, 80.0, v)),
        (5, 2) => tilt(10.0, v),
        // FET
        (6, 0) => drive(36.0, v),
        (6, 1) => ["4:1", "8:1", "12:1", "20:1", "All"][fet_ratio_zone(v)].into(),
        (6, 2) => ms(log_map(50.0, 22.0, v)),
        // Squeezer
        (7, 0) => drive(24.0, v),
        (7, 1) => khz(log_map(2500.0, 4.0, v)),
        _ => pct(v),
    }
}

/// One compressor's live meters from the pedal (Firmware v1.3.8+), per 40 ms frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CompMeter {
    /// What the compressor did to the level, out vs in, dB: negative = turned down,
    /// positive = lifted (the sustain). The value furthest from 0 in the frame.
    pub gain_db: f32,
    /// Peak going in and coming out, dBFS (`None` = silent).
    pub in_db: Option<f32>,
    pub out_db: Option<f32>,
}

impl CompMeter {
    /// From the 0x42 message: gain as 64 + 2 x dB, levels as 0..127 = -63.5..0 dBFS (0 = silent).
    pub fn from_wire(gain: u8, in_db7: u8, out_db7: u8) -> Self {
        let lvl = |v: u8| (v & 0x7F != 0).then(|| (v & 0x7F) as f32 * 0.5 - 63.5);
        Self { gain_db: ((gain & 0x7F) as f32 - 64.0) * 0.5, in_db: lvl(in_db7), out_db: lvl(out_db7) }
    }

    /// Meter ballistics, once per frame: a move away from 0 dB (or a louder peak) shows at once,
    /// the way back goes at ~40 dB/s (`FALL_DB` per 40 ms frame).
    pub fn follow(&mut self, new: &CompMeter) {
        const FALL_DB: f32 = 1.6;
        let (cur, n) = (self.gain_db, new.gain_db);
        // further from 0, or on the other side of it (a cut turning into a lift): show at once
        self.gain_db = if n.abs() >= cur.abs() || n * cur < 0.0 || (n - cur).abs() <= FALL_DB {
            n
        } else {
            cur + FALL_DB * (n - cur).signum()
        };
        let peak = |cur: Option<f32>, new: Option<f32>| {
            let held = cur.map(|v| v - FALL_DB).filter(|&v| v > -63.5);
            match (held, new) {
                (Some(h), Some(v)) => Some(h.max(v)),
                (h, v) => v.or(h),
            }
        };
        self.in_db = peak(self.in_db, new.in_db);
        self.out_db = peak(self.out_db, new.out_db);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readouts_match_the_firmware_ranges() {
        assert_eq!(comp_readout(0, 0, 127), "+30 dB");
        assert_eq!(comp_readout(1, 0, 127), "-50 dB");
        assert_eq!(comp_readout(1, 1, 127), "limiter");
        assert_eq!(comp_readout(1, 2, 0), "0.3 ms");
        assert_eq!(comp_readout(1, 2, 127), "60 ms");
        assert_eq!(comp_readout(2, 2, 0), "stock");
        assert_eq!(comp_readout(2, 2, 127), "12.0 kHz");
        assert_eq!(comp_readout(2, 1, 127), "25 ms");
        assert_eq!(comp_readout(4, 2, 64), "flat");
        assert_eq!(comp_readout(5, 2, 127), "+10.0 dB");
        assert_eq!(comp_readout(6, 1, 127), "All");
        assert_eq!(comp_readout(6, 1, 0), "4:1");
        assert_eq!(comp_readout(6, 2, 127), "1.1 s");
        assert_eq!(comp_readout(2, 3, 64), "+0.0 dB");
        assert_eq!(comp_readout(1, 3, 127), "+12.0 dB");
        assert_eq!(comp_readout(2, 3, 127), "+15.0 dB");
    }

    #[test]
    fn meter_wire_format() {
        let m = CompMeter::from_wire(64 - 20, 127, 0);
        assert_eq!(m.gain_db, -10.0);
        assert_eq!(m.in_db, Some(0.0));
        assert_eq!(m.out_db, None);
        assert_eq!(CompMeter::from_wire(64 + 28, 1, 1).gain_db, 14.0);
    }

    #[test]
    fn meter_jumps_out_and_falls_back() {
        let mut m = CompMeter::default();
        m.follow(&CompMeter { gain_db: -12.0, in_db: Some(-10.0), out_db: Some(-20.0) });
        assert_eq!(m.gain_db, -12.0);
        m.follow(&CompMeter { gain_db: -2.0, in_db: None, out_db: None });
        assert!((m.gain_db + 10.4).abs() < 1e-4);
        assert!((m.in_db.unwrap() + 11.6).abs() < 1e-4);
        m.follow(&CompMeter { gain_db: 8.0, ..Default::default() });
        assert_eq!(m.gain_db, 8.0);
    }

    #[test]
    fn readouts_fit_the_value_box() {
        for sub in 0..8u8 {
            for pidx in 0..4 {
                for v in 0..=127u8 {
                    let s = comp_readout(sub, pidx, v);
                    assert!(s.chars().count() <= 9, "model {sub} knob {pidx} = {v}: {s:?}");
                }
            }
        }
    }

    #[test]
    fn eight_models_with_names_and_defaults() {
        assert_eq!(COMP_MODELS.len(), 8);
        for (i, m) in COMP_MODELS.iter().enumerate() {
            assert!(!m.name.is_empty() && !m.blurb.is_empty(), "model {i}");
            assert!(m.defaults.iter().all(|&v| v <= 127), "model {i}");
        }
        assert_eq!(comp_model(9).name, "Opto");
    }
}
