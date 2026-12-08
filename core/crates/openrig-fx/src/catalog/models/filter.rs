//! Filter / Wah (`fx_process_filter`): a resonant two-pole state-variable filter swept by the
//! envelope, a pedal position or an LFO between `260 * 2^(0.6 r)` and
//! `260 * 2^(0.6 r + 1.6 + 1.8 r)` Hz (r = Range, capped at 4.2 kHz).

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec, TempoSync};

/// Envelope gain into the sweep, `1.5 + 14 p0 / 127`.
const SENS: ParamSpec = p("Sensitivity", "Sens", db_of(lin(1.5, 14.0), Unit::SignedDb));
/// Q of the filter, `1 / (0.82 - 0.66 p1 / 127)`.
const Q: ParamSpec = p("Resonance", "Reso", mapped(lin(0.82, -0.66), Map::Recip, Unit::Q));
const RANGE: ParamSpec = p("Range", "Range", Format::Range { lo: Curve::FilterSweep { top: false }, hi: Curve::FilterSweep { top: true } });
const MIX: ParamSpec = knob("Mix", "Mix");

const fn filter(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, p0: ParamSpec) -> ModelSpec {
    ModelSpec::new(Family::Filter, sub, id, name, short, blurb, [p0, Q, RANGE, MIX])
}

const MODELS: [ModelSpec; 5] = [
    filter(0, "filter.autowah", "Auto-Wah (Env Up)", "Auto-Wah", "Envelope wah: the harder you pick, the higher it sweeps, then it falls back.", SENS)
        .defaults([68, 78, 64, 108])
        .presets(&[preset("70s Funk Auto-Wah", [74, 84, 68, 112])]),
    filter(1, "filter.funk_wah", "Funk Wah (Env Down)", "Funk Wah Down", "Inverted envelope wah: the pick closes the filter, the note opens it up.", SENS)
        .defaults([78, 86, 64, 114])
        .presets(&[preset("Deep Funk Down-Wah", [78, 86, 64, 114])]),
    filter(
        2,
        "filter.crybaby",
        "CryBaby Manual Wah",
        "CryBaby Wah",
        "Classic wah pedal: Pedal sets the heel-to-toe position, park it for a cocked-wah tone.",
        knob("Pedal", "Pedal"),
    )
    .defaults([62, 76, 58, 102])
    .presets(&[preset("Cocked CryBaby Mid-Boost", [62, 76, 58, 102])]),
    filter(3, "filter.qtron", "Q-Tron Bandpass", "Q-Tron BP", "Envelope band-pass with a vocal quack, after the Mu-Tron / Q-Tron.", SENS)
        .defaults([72, 92, 72, 118])
        .presets(&[preset("Q-Tron Quack Bandpass", [72, 92, 72, 118])]),
    filter(
        4,
        "filter.lfo",
        "LFO Auto-Filter",
        "LFO Filter",
        "Resonant low-pass swept by a sine LFO; Rate follows the tempo.",
        p("Rate", "Rate", num(lin(0.25, 7.5), Unit::Hz)).tempo(TempoSync::Rate),
    )
    .defaults([26, 78, 76, 104])
    .presets(&[preset("Space LFO Filter Sweep", [26, 78, 76, 104])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Filter, name: "Filter / Wah", default_sub: 0, mix_param: Some(3), fallback: Fallback::Sub(0), models: &MODELS };
