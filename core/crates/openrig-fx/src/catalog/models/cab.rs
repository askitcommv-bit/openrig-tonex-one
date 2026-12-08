//! Cabinet (`cab_ir_process`): a custom impulse response (model 0) or one of 16 built-in cabs
//! shot through the dual-mic studio ([`MICS`], [`crate::catalog::settings::MIC_POS`] ...).
//! p0 = Low Cut (`20 * 2^(p0 * 3.9069 / 127)` Hz, Off at 0..1), p1 = High Cut
//! (`2000 * 2^(p1 * 3.17 / 127)` Hz, Off at 126..127), p2 = Level (`2^((p2 / 127 - 0.5) * 4)`),
//! p3 = Align (`p3 * 240 / 127` samples of delay).

use super::*;
use crate::catalog::format::Special;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};
use serde::Serialize;

/// One of the dual-mic studio's microphones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MicSpec {
    /// Stable id, `"mic.<name>"`.
    pub id: &'static str,
    pub name: &'static str,
    pub short: &'static str,
}

/// The studio's microphones, by mic type number.
pub const MICS: [MicSpec; 8] = [
    MicSpec { id: "mic.sm57", name: "Shure SM57 (Dynamic)", short: "SM57" },
    MicSpec { id: "mic.r121", name: "Royer R-121 (Ribbon)", short: "R-121" },
    MicSpec { id: "mic.md421", name: "Sennheiser MD421 (Dynamic)", short: "MD421" },
    MicSpec { id: "mic.u87", name: "Neumann U87 (Condenser)", short: "U87" },
    MicSpec { id: "mic.e906", name: "Sennheiser e906 (Dynamic)", short: "e906" },
    MicSpec { id: "mic.c414", name: "AKG C414 (Condenser)", short: "C414" },
    MicSpec { id: "mic.sm7b", name: "Shure SM7B (Dynamic)", short: "SM7B" },
    MicSpec { id: "mic.m160", name: "Beyerdynamic M160 (Ribbon)", short: "M160" },
];

const PARAMS: [ParamSpec; 4] = [
    p("Low Cut", "Lo Cut", num(Curve::Exp2 { base: 20.0, oct: 3.9069, div: 127.0, pow2: Pow2::Cab }, Unit::Hz)).special(&[Special::span(0, 1, "Off")]),
    p("High Cut", "Hi Cut", num(Curve::Exp2 { base: 2000.0, oct: 3.170, div: 127.0, pow2: Pow2::Cab }, Unit::Hz)).special(&[Special::span(126, 127, "Off")]),
    p("Level", "Level", db_of(Curve::Level { pow2: Pow2::Cab }, Unit::SignedDb)),
    p("Align", "Align", num(lin(0.0, 5.0), Unit::Ms)),
];

const MIC_STUDIO: Extras = Extras { cab_mics: true, ui: &[UiExtra::CabCutSlopes], ..Extras::NONE };

const FOUR_12: &str = "Guitar · 4x12 Cabinets";
const SMALL: &str = "Guitar · 2x12 & 1x12 Cabinets";
const BASS: &str = "Bass Cabinets";

const fn cab(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, group: &'static str, d: [u8; 4]) -> ModelSpec {
    ModelSpec::new(Family::Cab, sub, id, name, short, blurb, PARAMS).group(group).defaults(d).extras(MIC_STUDIO)
}

/// The firmware's default cab knobs.
const DEF: [u8; 4] = [36, 98, 64, 0];

const MODELS: [ModelSpec; 17] = [
    ModelSpec::new(Family::Cab, 0, "cab.custom", "Custom Uploaded .wav Impulse Response", "Custom .wav IR", "Your own cabinet impulse response.", PARAMS)
        .group("Custom IR")
        .defaults([0, 127, 64, 0])
        .extras(Extras { ui: &[UiExtra::IrLoader, UiExtra::CabCutSlopes], ..Extras::NONE }),
    cab(1, "cab.mesa_4x12", "Mesa Boogie Rectifier 4x12 (Celestion Vintage 30)", "Mesa 4x12 V30", "Tight low thump, scooped low mids and the classic V30 upper-mid bite.", FOUR_12, DEF)
        .presets(&[preset("Mesa Boogie 4x12 (Celestion V30)", [42, 92, 64, 0])]),
    cab(2, "cab.marshall_4x12_gb", "Marshall 1960A 4x12 (Celestion Greenback G12M-25)", "1960A GB 4x12", "Woody Greenback bark with a warm, rolled-off top.", FOUR_12, DEF)
        .presets(&[preset("Marshall 1960A 4x12 (Greenback G12M)", [38, 86, 64, 0])]),
    cab(3, "cab.marshall_4x12_t75", "Marshall 1960B 4x12 (Celestion G12T-75)", "1960B T75 4x12", "Deep bass, a scooped middle and sizzling highs.", FOUR_12, [40, 96, 64, 0])
        .presets(&[preset("Marshall 1960B 4x12 (Celestion G12T-75)", [40, 96, 64, 0])]),
    cab(4, "cab.evh_4x12", "EVH 5150 III 4x12 (Celestion G12EVH)", "EVH 5150 4x12", "Razor-tight lows and an aggressive upper-mid edge.", FOUR_12, DEF),
    cab(5, "cab.orange_4x12", "Orange PPC412 4x12 (Celestion Vintage 30 Dark)", "Orange PPC412", "Thick, dark birch cab with huge low weight.", FOUR_12, [36, 80, 66, 0])
        .presets(&[preset("Orange PPC412 4x12 (Dark V30)", [36, 80, 66, 0])]),
    cab(6, "cab.bogner_4x12", "Bogner Uberkab 4x12 (Celestion V30 + G12T-75 Mix)", "Bogner Uberkab", "V30 and G12T-75 mixed: tight punch with a wide, sparkling top.", FOUR_12, DEF),
    cab(7, "cab.friedman_4x12", "Friedman 4x12 (Celestion Greenback + V30 Mix)", "Friedman 4x12", "Greenbacks over V30s: lush woody mids and a smooth top.", FOUR_12, DEF),
    cab(8, "cab.twin_2x12", "Fender '65 Twin 2x12 Open-Back (Jensen C12K)", "Twin 2x12", "Open-back blackface: glassy, scooped and sparkly.", SMALL, [28, 108, 64, 0])
        .presets(&[preset("Fender '65 Twin 2x12 (Jensen C12K)", [28, 108, 64, 0])]),
    cab(9, "cab.ac30_2x12", "Vox AC30 2x12 Open-Back (Celestion Alnico Blue)", "Vox AC30 2x12", "The bell-like Alnico Blue chime.", SMALL, [32, 100, 64, 0])
        .presets(&[preset("Vox AC30 2x12 (Celestion Alnico Blue)", [32, 100, 64, 0])]),
    cab(10, "cab.mesa_2x12", "Mesa Boogie 2x12 Horizontal (Celestion Vintage 30)", "Mesa 2x12 V30", "Focused, compact modern punch.", SMALL, DEF),
    cab(11, "cab.jc120_2x12", "Roland JC-120 2x12 Open-Back (Clean Hi-Fi)", "Roland JC 2x12", "Ultra-clean, wide and flat hi-fi shimmer.", SMALL, DEF),
    cab(12, "cab.bassman_4x10", "Fender '59 Bassman 4x10 Open-Back (Jensen P10R)", "Bassman 4x10", "Warm, snappy tweed midrange punch.", SMALL, DEF),
    cab(13, "cab.tweed_1x12", "Fender Tweed Deluxe 1x12 Open-Back (Jensen P12Q)", "Tweed 1x12", "Boxy vintage blues bark.", SMALL, DEF),
    cab(14, "cab.cream_1x12", "Boutique 1x12 (Celestion Creamback G12M-65)", "Creamback 1x12", "Warm, creamy studio all-rounder.", SMALL, DEF),
    cab(15, "cab.svt_8x10", "Ampeg SVT-810E 8x10 Fridge (Classic Rock Bass)", "Ampeg 8x10", "Deep chest punch and a warm rock growl, no tweeter fizz.", BASS, [12, 82, 66, 0])
        .presets(&[preset("Ampeg SVT-810E 8x10 Fridge (Bass)", [12, 82, 66, 0])]),
    cab(16, "cab.bass_4x10_horn", "Aguilar / Ampeg 4x10 + Tweeter (Modern Bass)", "4x10+Horn Bass", "Deep sub, scooped mids and a crisp horn clank.", BASS, DEF),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Cab, name: "Cabinet", default_sub: 1, mix_param: None, fallback: Fallback::Sub(1), models: &MODELS };
