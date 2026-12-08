//! Acoustic Sim (`acoustic_process`): turns an electric guitar into an acoustic body.
//! p0 = Body (the acoustic share, a smoothstep crossfade with the dry electric), p1 = Tone
//! (`(p1 - 64) / 63` of each band's tone tilt), p2 = Piezo / 12-String, p3 = Level (±12 dB).

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec};

const BODY: ParamSpec = p("Body", "Body", mapped(Curve::Smoothstep, Map::Scale(100.0), Unit::Percent));
const TONE: ParamSpec = p("Tone", "Tone", num(Curve::Lin { lo: -6400.0 / 63.0, step: 100.0 / 63.0 }, Unit::SignedPercent));
const PIEZO: ParamSpec = knob("Piezo", "Piezo");
/// 12-string voices: the octave shimmer `0.36 + 0.64 p2 / 127`.
const TWELVE: ParamSpec = p("12-String", "12-Str", pct(36.0, 64.0));
const LEVEL: ParamSpec = p("Level", "Level", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb));

const fn acoustic(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, p2: ParamSpec) -> ModelSpec {
    ModelSpec::new(Family::Acoustic, sub, id, name, short, blurb, [BODY, TONE, p2, LEVEL]).defaults([110, 64, 28, 64])
}

const MODELS: [ModelSpec; 6] = [
    acoustic(0, "acoustic.dreadnought", "Dreadnought", "Dreadnought", "Big steel-string dreadnought: full lows and a strong strum.", PIEZO),
    acoustic(1, "acoustic.jumbo", "Jumbo", "Jumbo", "Jumbo body: the deepest, boomiest low end and long sustain.", PIEZO),
    acoustic(2, "acoustic.parlor", "Parlor", "Parlor", "Small parlor guitar: tight, woody and mid-forward for fingerpicking.", PIEZO),
    acoustic(3, "acoustic.nylon", "Nylon", "Nylon", "Classical nylon-string: warm, round and soft on the attack.", PIEZO),
    acoustic(4, "acoustic.dread12", "12-String Dread", "12-Str Dread", "Dreadnought with the octave courses of a 12-string ringing above.", TWELVE),
    acoustic(5, "acoustic.jumbo12", "12-String Jumbo", "12-Str Jumbo", "Jumbo 12-string: a huge, shimmering wall of strummed chords.", TWELVE),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Acoustic, name: "Acoustic Sim", default_sub: 0, mix_param: Some(0), fallback: Fallback::Sub(0), models: &MODELS };
