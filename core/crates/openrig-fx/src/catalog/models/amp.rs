//! Amp Model (`amp_sim_process`): 16 built-in amp sims in the NAM slots (model 0 is the NAM
//! capture itself, see [`super::nam`]; model numbers past 16 pass audio through).
//! p0 = Preamp Gain, p1 = Master (power-amp drive and sag), p2 = Presence tilt
//! (`(p2 - 64) * 6 / 64` dB), p3 = Level (`2^((p3 / 127 - 0.5) * 4)`).

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec};

const PARAMS: [ParamSpec; 4] = [
    knob("Preamp Gain", "Gain"),
    knob("Master", "Master"),
    p("Presence", "Pres", num(Curve::Lin { lo: -6.0, step: 6.0 / 64.0 }, Unit::SignedDb)),
    p("Level", "Level", db_of(Curve::Level { pow2: Pow2::Amp }, Unit::SignedDb)),
];

const CLEAN: &str = "Guitar · Clean & Blues";
const CRUNCH: &str = "Guitar · British Crunch";
const HIGH_GAIN: &str = "Guitar · High-Gain & Metal";
const BASS: &str = "Bass Amps";

const fn amp(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, group: &'static str, d: [u8; 4]) -> ModelSpec {
    ModelSpec::new(Family::Amp, sub, id, name, short, blurb, PARAMS).group(group).defaults(d)
}

const MODELS: [ModelSpec; 16] = [
    amp(1, "amp.twin", "Fender '65 Twin Reverb (Blackface Clean)", "Twin Reverb", "Sparkling blackface clean: scooped mids, glassy chime and huge headroom.", CLEAN, [34, 48, 68, 64])
        .presets(&[preset("Fender '65 Twin Clean", [34, 48, 68, 64])]),
    amp(2, "amp.bassman", "Fender '59 Bassman Tweed (Warm Blues Breakup)", "Bassman '59", "Woody tweed breakup with fat low mids and a saggy tube rectifier.", CLEAN, [58, 72, 64, 64])
        .presets(&[preset("Fender '59 Bassman Blues", [58, 72, 64, 64])]),
    amp(3, "amp.jc120", "Roland JC-120 Jazz Chorus (Pristine Solid-State)", "Roland JC-120", "Ultra-clean hi-fi solid state: no sag, a crystal top.", CLEAN, [40, 48, 72, 64]),
    amp(4, "amp.dumble", "Dumble Overdrive Special (Smooth Fusion Lead)", "Dumble ODS", "Creamy, singing vocal mid hump with buttery compression.", CLEAN, [70, 64, 64, 64]),
    amp(5, "amp.ac30", "Vox AC30 Top Boost (British Class-A EL84 Chime)", "Vox AC30", "Chimey class-A EL84 grit with the Top Boost sparkle.", CRUNCH, [62, 74, 70, 64])
        .presets(&[preset("Vox AC30 Chime Crunch", [62, 74, 70, 64])]),
    amp(6, "amp.plexi", "Marshall 1959 Super Lead Plexi (Classic Rock)", "Marshall Plexi", "Raw vintage British bark with open power-tube sag.", CRUNCH, [74, 82, 68, 64])
        .presets(&[preset("Marshall Plexi Classic Rock", [74, 82, 68, 64])]),
    amp(7, "amp.jcm800", "Marshall JCM800 2203 (80s Hard Rock Crunch)", "JCM800", "Tight cascaded 80s hard-rock crunch with upper-mid bite.", CRUNCH, [80, 68, 68, 64])
        .presets(&[preset("Marshall JCM800 80s Lead", [80, 68, 68, 64])]),
    amp(8, "amp.rockerverb", "Orange Rockerverb 100 (Thick British Crunch)", "Rockerverb", "Thick, woolly British low-mid roar with dark, rolled-off highs.", CRUNCH, [72, 70, 62, 64]),
    amp(9, "amp.dual_recto", "Mesa Boogie Dual Rectifier (Modern High-Gain)", "Dual Rectifier", "Massive low grind, a deep mid scoop and sizzling top.", HIGH_GAIN, [82, 62, 66, 64])
        .presets(&[preset("Mesa Dual Rectifier Metal", [82, 62, 66, 64])]),
    amp(10, "amp.mark", "Mesa Boogie Mark IIC+ / Mark V (Tight Liquid Lead)", "Mesa Mark V", "Ultra-tight low end and a focused, singing liquid lead.", HIGH_GAIN, [80, 60, 68, 64]),
    amp(11, "amp.5150", "Peavey 5150 / EVH 5150 III (Blistering Metal)", "Peavey 5150", "Blistering, tight chainsaw metal with a razor pick attack.", HIGH_GAIN, [78, 56, 72, 64])
        .presets(&[preset("Peavey 5150 Tight Djent", [78, 56, 72, 64])]),
    amp(12, "amp.slo100", "Soldano SLO-100 (Singing High-Gain Harmonics)", "Soldano SLO100", "Glossy, open high gain with lush upper-mid lead harmonics.", HIGH_GAIN, [84, 64, 68, 64])
        .presets(&[preset("Soldano SLO-100 Singing", [84, 64, 68, 64])]),
    amp(13, "amp.be100", "Friedman BE-100 (Hot-Rodded British Plexi)", "Friedman BE100", "Hot-rodded Plexi: warm low-mid punch and crisp harmonics.", HIGH_GAIN, [78, 66, 68, 64]),
    amp(14, "amp.vh4", "Diezel VH4 Ch 3 (Percussive Prog Metal)", "Diezel VH4", "Surgical, percussive prog metal: tight lows, dry punch, pick snap.", HIGH_GAIN, [80, 58, 70, 64]),
    amp(15, "amp.svt", "Ampeg SVT Classic (300W Tube Bass Amp)", "Ampeg SVT Bass", "300 W tube bass growl: massive sub punch and a warm bark.", BASS, [54, 72, 60, 66])
        .presets(&[preset("Ampeg SVT Classic Bass", [54, 72, 60, 66])]),
    amp(16, "amp.b7k", "Darkglass B7K Ultra (Modern Metal Bass Drive)", "Darkglass B7K", "Modern metal bass: clean parallel sub lows under a fierce, clanky drive.", BASS, [64, 64, 70, 64]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Amp, name: "Amp Model", default_sub: 1, mix_param: None, fallback: Fallback::None, models: &MODELS };
