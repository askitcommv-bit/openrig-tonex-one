//! The effect models the app offers, by the bytes the pedal uses for them: the category and
//! model the app sends with FX_SET_MODEL and the pedal reports in its block records (SysEx
//! protocol §4.5). The app's model pickers read their lists from here, so this is what "every
//! model the app offers" means.
//!
//! [`CATALOG_IDS`] ties each one to its entry in core's effect catalogue (`openrig_fx::catalog`),
//! the source of the public `sysex-catalog.json` (generated and checked by
//! `tests/sysex_catalog.rs`).

use crate::tonex::{
    fx_block_to_cat, fx_slot_index, FXCAT_ACOUSTIC, FXCAT_COMP, FXCAT_DELAY, FXCAT_DRIVE, FXCAT_DRIVE2, FXCAT_EQ,
    FXCAT_FEEDBACK, FXCAT_FILTER, FXCAT_FREEZE, FXCAT_GATE, FXCAT_MOD, FXCAT_MOD2, FXCAT_PITCH, FXCAT_REVERB, FX_CAB1,
    FX_CAB2, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS,
};
use crate::tonex_comp::COMP_MODELS;

/// Category byte of the Amp blocks (NAM capture or built-in amp) in block records.
pub const CAT_AMP: u8 = 32;
/// Category byte of the Cab blocks (custom IR or built-in cab) in block records.
pub const CAT_CAB: u8 = 33;

/// Model pickers: index = model byte.
pub const GATE_MODELS: [&str; 3] = ["Classic Gate", "Hard Metal Gate", "Downward Expander (Sentry/Zuul)"];
pub const DRIVE_MODELS: [&str; 7] =
    ["TS808 Overdrive", "Klon Centaur", "ProCo RAT", "Big Muff Fuzz", "Bluesbreaker", "Treble Booster", "Boss SD-1 Super OD"];
pub const FILTER_MODELS: [&str; 5] =
    ["Auto-Wah (Env Up)", "Funk Wah (Env Down)", "CryBaby Manual Wah", "Q-Tron Bandpass", "LFO Auto-Filter"];
pub const MOD_MODELS: [&str; 5] = ["Stereo Chorus", "Tri-Chorus", "Classic Flanger", "Jet Thru-Zero Flanger", "Pitch Vibrato"];
pub const MOD2_MODELS: [&str; 6] =
    ["4-Stage Phaser", "8-Stage Phaser", "Uni-Vibe", "Optical Tremolo", "Harmonic Tremolo", "Rotary Speaker"];
pub const PITCH_MODELS: [&str; 8] = [
    "Octave Down (-1)",
    "Octave Up (+1)",
    "Organ (-1 & +1)",
    "Detune Doubler",
    "Whammy Pitch",
    "Drop Tune (0..-12 st)",
    "Intelligent Harmonizer",
    "Pitch Glide",
];
pub const DELAY_MODELS: [&str; 8] =
    ["Tape Stereo", "Ping-Pong", "Crisp Digital", "Analog BBD", "Modulated Delay", "Slapback", "4-Tap Modulated", "Reverse"];
pub const REVERB_MODELS: [&str; 7] =
    ["Hall", "Plate", "Spring", "Studio Room", "Ambient Shimmer (+1 Oct)", "Studio Plate", "Cloud"];
pub const ACOUSTIC_MODELS: [&str; 6] = ["Dreadnought", "Jumbo", "Parlor", "Nylon", "12-String Dread", "12-String Jumbo"];
pub const FREEZE_MODELS: [&str; 2] = ["Latch (Tap to Hold)", "Momentary (Hold to Sustain)"];
pub const DRIVE2_MODELS: [&str; 3] = ["RC Booster", "Fuzz Face (Germanium)", "Fuzz Face (Silicon)"];
/// The EQ's voicings, grouped as its picker shows them: (heading, [(model byte, name)]).
pub const EQ_VOICING_GROUPS: [(&str, &[(u8, &str)]); 2] = [
    ("Tone stacks", &[(0, "3-Band Amp Stack"), (1, "Modern Mid-Scoop"), (2, "Warm British"), (3, "Studio Tilt")]),
    (
        "Multi-band",
        &[(4, "3-Band Parametric"), (5, "10-Band Graphic"), (6, "5 / 10-Band Parametric"), (7, "5-Band Mesa Mark GEQ")],
    ),
];
/// The Feedbacker's harmonics (model bits 0..1); bit 2 ([`crate::tonex::FEEDBACK_HOLD`]) is Hold.
pub const FEEDBACK_HARMONICS: [&str; 4] = ["Fundamental", "Octave", "Octave + 5th", "Two Octaves"];

/// A built-in model of the Amp or Cab blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedModel {
    pub model: u8,
    /// On block tiles.
    pub short: &'static str,
    /// In the picker.
    pub name: &'static str,
    /// Heading in the picker.
    pub group: &'static str,
}

const fn listed(model: u8, short: &'static str, name: &'static str, group: &'static str) -> ListedModel {
    ListedModel { model, short, name, group }
}

/// The Amp blocks: model 0 is the NAM capture, 1..16 the built-in amps.
pub const AMP_MODELS: [ListedModel; 17] = [
    listed(0, "NAM Capture", "NAM A2-Lite Capture (.nam / .namb)", "Neural Capture"),
    listed(1, "Twin Reverb '65", "Fender '65 Twin Reverb (Blackface Clean)", "Guitar · Clean & Blues"),
    listed(2, "Bassman '59", "Fender '59 Bassman Tweed (Warm Blues Breakup)", "Guitar · Clean & Blues"),
    listed(3, "Roland JC-120", "Roland JC-120 Jazz Chorus (Pristine Solid-State)", "Guitar · Clean & Blues"),
    listed(4, "Dumble ODS", "Dumble Overdrive Special (Smooth Fusion Lead)", "Guitar · Clean & Blues"),
    listed(5, "Vox AC30", "Vox AC30 Top Boost (British Class-A EL84 Chime)", "Guitar · British Crunch"),
    listed(6, "Marshall Plexi", "Marshall 1959 Super Lead Plexi (Classic Rock)", "Guitar · British Crunch"),
    listed(7, "Marshall JCM800", "Marshall JCM800 2203 (80s Hard Rock Crunch)", "Guitar · British Crunch"),
    listed(8, "Orange Rockerverb", "Orange Rockerverb 100 (Thick British Crunch)", "Guitar · British Crunch"),
    listed(9, "Dual Rectifier", "Mesa Boogie Dual Rectifier (Modern High-Gain)", "Guitar · High-Gain & Metal"),
    listed(10, "Mesa Mark V", "Mesa Boogie Mark IIC+ / Mark V (Tight Liquid Lead)", "Guitar · High-Gain & Metal"),
    listed(11, "Peavey 5150", "Peavey 5150 / EVH 5150 III (Blistering Metal)", "Guitar · High-Gain & Metal"),
    listed(12, "Soldano SLO-100", "Soldano SLO-100 (Singing High-Gain Harmonics)", "Guitar · High-Gain & Metal"),
    listed(13, "Friedman BE-100", "Friedman BE-100 (Hot-Rodded British Plexi)", "Guitar · High-Gain & Metal"),
    listed(14, "Diezel VH4", "Diezel VH4 Ch 3 (Percussive Prog Metal)", "Guitar · High-Gain & Metal"),
    listed(15, "Ampeg SVT Bass", "Ampeg SVT Classic (300W Tube Bass Amp)", "BASS AMPS · All FX & Crossover Split Shared"),
    listed(16, "Darkglass B7K", "Darkglass B7K Ultra (Modern Metal Bass Drive)", "BASS AMPS · All FX & Crossover Split Shared"),
];

/// The Cab blocks: model 0 is the custom IR, 1..16 the built-in cabs.
pub const CAB_MODELS: [ListedModel; 17] = [
    listed(0, "Custom .wav IR", "Custom Uploaded .wav Impulse Response", "Custom IR"),
    listed(1, "Mesa 4x12 V30", "Mesa Boogie Rectifier 4x12 (Celestion Vintage 30)", "Guitar · 4x12 Cabinets"),
    listed(2, "Marshall 4x12 GB", "Marshall 1960A 4x12 (Celestion Greenback G12M-25)", "Guitar · 4x12 Cabinets"),
    listed(3, "Marshall 4x12 T75", "Marshall 1960B 4x12 (Celestion G12T-75)", "Guitar · 4x12 Cabinets"),
    listed(4, "EVH 5150 4x12", "EVH 5150 III 4x12 (Celestion G12EVH)", "Guitar · 4x12 Cabinets"),
    listed(5, "Orange PPC412", "Orange PPC412 4x12 (Celestion Vintage 30 Dark)", "Guitar · 4x12 Cabinets"),
    listed(6, "Bogner Uberkab", "Bogner Uberkab 4x12 (Celestion V30 + G12T-75 Mix)", "Guitar · 4x12 Cabinets"),
    listed(7, "Friedman 4x12", "Friedman 4x12 (Celestion Greenback + V30 Mix)", "Guitar · 4x12 Cabinets"),
    listed(8, "Fender Twin 2x12", "Fender '65 Twin 2x12 Open-Back (Jensen C12K)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(9, "Vox AC30 2x12", "Vox AC30 2x12 Open-Back (Celestion Alnico Blue)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(10, "Mesa 2x12 V30", "Mesa Boogie 2x12 Horizontal (Celestion Vintage 30)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(11, "Roland JC 2x12", "Roland JC-120 2x12 Open-Back (Clean Hi-Fi)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(12, "Bassman 4x10", "Fender '59 Bassman 4x10 Open-Back (Jensen P10R)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(13, "Tweed 1x12", "Fender Tweed Deluxe 1x12 Open-Back (Jensen P12Q)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(14, "Creamback 1x12", "Boutique 1x12 (Celestion Creamback G12M-65)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(15, "Ampeg 8x10 Bass", "Ampeg SVT-810E 8x10 Fridge (Classic Rock Bass)", "BASS CABINETS"),
    listed(16, "4x10+Horn Bass", "Aguilar / Ampeg 4x10 + Tweeter (Modern Bass)", "BASS CABINETS"),
];

/// The built-in model `model` of the Amp blocks, if there is one.
pub fn amp_model(model: u8) -> Option<&'static ListedModel> {
    AMP_MODELS.iter().find(|m| m.model == model)
}

/// The built-in model `model` of the Cab blocks, if there is one.
pub fn cab_model(model: u8) -> Option<&'static ListedModel> {
    CAB_MODELS.iter().find(|m| m.model == model)
}

/// `models` in the order a menu lists them: the groups keep their order (so the NAM capture or the
/// custom IR stays on top), and names run A to Z within each group, ignoring case.
pub fn menu_order(models: &[ListedModel]) -> Vec<&ListedModel> {
    let group_rank = |group: &str| models.iter().position(|m| m.group == group).unwrap_or(usize::MAX);
    let mut out: Vec<&ListedModel> = models.iter().collect();
    out.sort_by_cached_key(|m| (group_rank(m.group), m.name.to_lowercase()));
    out
}

/// One model the app offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedModel {
    /// `FXCAT_*`, [`CAT_AMP`] or [`CAT_CAB`].
    pub category: u8,
    pub model: u8,
    /// Its name in the app's picker.
    pub name: String,
}

/// Every model the app offers, by category byte then model byte.
pub fn offered_models() -> Vec<OfferedModel> {
    let mut out = Vec::new();
    let mut list = |category: u8, names: &[&str]| {
        out.extend(names.iter().enumerate().map(|(i, n)| OfferedModel { category, model: i as u8, name: (*n).to_string() }));
    };
    list(FXCAT_GATE, &GATE_MODELS);
    list(FXCAT_COMP, &COMP_MODELS.map(|m| m.name));
    list(FXCAT_DRIVE, &DRIVE_MODELS);
    list(FXCAT_FILTER, &FILTER_MODELS);
    list(FXCAT_MOD, &MOD_MODELS);
    list(FXCAT_MOD2, &MOD2_MODELS);
    list(FXCAT_PITCH, &PITCH_MODELS);
    list(FXCAT_DELAY, &DELAY_MODELS);
    list(FXCAT_REVERB, &REVERB_MODELS);
    list(FXCAT_ACOUSTIC, &ACOUSTIC_MODELS);
    list(FXCAT_FREEZE, &FREEZE_MODELS);
    list(FXCAT_DRIVE2, &DRIVE2_MODELS);
    let feedback: Vec<String> = (0..8u8)
        .map(|m| {
            let h = FEEDBACK_HARMONICS[(m & 3) as usize];
            if m & crate::tonex::FEEDBACK_HOLD != 0 { format!("{h} (Hold)") } else { h.to_string() }
        })
        .collect();
    list(FXCAT_FEEDBACK, &feedback.iter().map(String::as_str).collect::<Vec<_>>());
    for (_, models) in EQ_VOICING_GROUPS {
        out.extend(models.iter().map(|&(model, name)| OfferedModel { category: FXCAT_EQ, model, name: name.to_string() }));
    }
    for (category, models) in [(CAT_AMP, &AMP_MODELS), (CAT_CAB, &CAB_MODELS)] {
        out.extend(models.iter().map(|m| OfferedModel { category, model: m.model, name: m.name.to_string() }));
    }
    out.sort_by_key(|m| (m.category, m.model));
    out
}

/// Each offered model's id in core's effect catalogue (`openrig_fx::catalog`), by category and
/// model byte. Explicit because the catalogue's own numbering isn't the pedal's (it gives the NAM
/// capture a family of its own; it also has models the app doesn't offer, such as Delay 7 Plain).
pub const CATALOG_IDS: &[(u8, u8, &str)] = &[
    (FXCAT_GATE, 0, "gate.classic"),
    (FXCAT_GATE, 1, "gate.hard"),
    (FXCAT_GATE, 2, "gate.expander"),
    (FXCAT_COMP, 0, "comp.opto"),
    (FXCAT_COMP, 1, "comp.vca"),
    (FXCAT_COMP, 2, "comp.dyna"),
    (FXCAT_COMP, 3, "comp.ross"),
    (FXCAT_COMP, 4, "comp.blend"),
    (FXCAT_COMP, 5, "comp.cs3"),
    (FXCAT_COMP, 6, "comp.fet"),
    (FXCAT_COMP, 7, "comp.squeezer"),
    (FXCAT_DRIVE, 0, "drive.ts808"),
    (FXCAT_DRIVE, 1, "drive.klon"),
    (FXCAT_DRIVE, 2, "drive.rat"),
    (FXCAT_DRIVE, 3, "drive.muff"),
    (FXCAT_DRIVE, 4, "drive.bluesbreaker"),
    (FXCAT_DRIVE, 5, "drive.treble_boost"),
    (FXCAT_DRIVE, 6, "drive.sd1"),
    (FXCAT_EQ, 0, "eq.three_band"),
    (FXCAT_EQ, 1, "eq.mid_scoop"),
    (FXCAT_EQ, 2, "eq.british"),
    (FXCAT_EQ, 3, "eq.tilt"),
    (FXCAT_EQ, 4, "eq.param3"),
    (FXCAT_EQ, 5, "eq.graphic10"),
    (FXCAT_EQ, 6, "eq.param10"),
    (FXCAT_EQ, 7, "eq.mesa5"),
    (FXCAT_FILTER, 0, "filter.autowah"),
    (FXCAT_FILTER, 1, "filter.funk_wah"),
    (FXCAT_FILTER, 2, "filter.crybaby"),
    (FXCAT_FILTER, 3, "filter.qtron"),
    (FXCAT_FILTER, 4, "filter.lfo"),
    (FXCAT_MOD, 0, "mod.chorus"),
    (FXCAT_MOD, 1, "mod.tri_chorus"),
    (FXCAT_MOD, 2, "mod.flanger"),
    (FXCAT_MOD, 3, "mod.jet_flanger"),
    (FXCAT_MOD, 4, "mod.vibrato"),
    (FXCAT_MOD2, 0, "mod2.phaser4"),
    (FXCAT_MOD2, 1, "mod2.phaser8"),
    (FXCAT_MOD2, 2, "mod2.univibe"),
    (FXCAT_MOD2, 3, "mod2.opto_trem"),
    (FXCAT_MOD2, 4, "mod2.harmonic_trem"),
    (FXCAT_MOD2, 5, "mod2.rotary"),
    (FXCAT_PITCH, 0, "pitch.octave_down"),
    (FXCAT_PITCH, 1, "pitch.octave_up"),
    (FXCAT_PITCH, 2, "pitch.organ"),
    (FXCAT_PITCH, 3, "pitch.detune"),
    (FXCAT_PITCH, 4, "pitch.whammy"),
    (FXCAT_PITCH, 5, "pitch.drop"),
    (FXCAT_PITCH, 6, "pitch.harmonizer"),
    (FXCAT_PITCH, 7, "pitch.glide"),
    (FXCAT_DELAY, 0, "delay.tape"),
    (FXCAT_DELAY, 1, "delay.pingpong"),
    (FXCAT_DELAY, 2, "delay.digital"),
    (FXCAT_DELAY, 3, "delay.bbd"),
    (FXCAT_DELAY, 4, "delay.mod"),
    (FXCAT_DELAY, 5, "delay.slapback"),
    (FXCAT_DELAY, 6, "delay.four_tap"),
    (FXCAT_DELAY, 7, "delay.reverse"),
    (FXCAT_REVERB, 0, "reverb.hall"),
    (FXCAT_REVERB, 1, "reverb.plate"),
    (FXCAT_REVERB, 2, "reverb.spring"),
    (FXCAT_REVERB, 3, "reverb.room"),
    (FXCAT_REVERB, 4, "reverb.shimmer"),
    (FXCAT_REVERB, 5, "reverb.studio_plate"),
    (FXCAT_REVERB, 6, "reverb.cloud"),
    (FXCAT_ACOUSTIC, 0, "acoustic.dreadnought"),
    (FXCAT_ACOUSTIC, 1, "acoustic.jumbo"),
    (FXCAT_ACOUSTIC, 2, "acoustic.parlor"),
    (FXCAT_ACOUSTIC, 3, "acoustic.nylon"),
    (FXCAT_ACOUSTIC, 4, "acoustic.dread12"),
    (FXCAT_ACOUSTIC, 5, "acoustic.jumbo12"),
    (FXCAT_FREEZE, 0, "freeze.latch"),
    (FXCAT_FREEZE, 1, "freeze.momentary"),
    (FXCAT_DRIVE2, 0, "drive2.rc_booster"),
    (FXCAT_DRIVE2, 1, "drive2.fuzz_ge"),
    (FXCAT_DRIVE2, 2, "drive2.fuzz_si"),
    (FXCAT_FEEDBACK, 0, "feedback.fundamental"),
    (FXCAT_FEEDBACK, 1, "feedback.octave"),
    (FXCAT_FEEDBACK, 2, "feedback.octave_fifth"),
    (FXCAT_FEEDBACK, 3, "feedback.two_octaves"),
    (FXCAT_FEEDBACK, 4, "feedback.hold_fundamental"),
    (FXCAT_FEEDBACK, 5, "feedback.hold_octave"),
    (FXCAT_FEEDBACK, 6, "feedback.hold_octave_fifth"),
    (FXCAT_FEEDBACK, 7, "feedback.hold_two_octaves"),
    (CAT_AMP, 0, "nam.capture"),
    (CAT_AMP, 1, "amp.twin"),
    (CAT_AMP, 2, "amp.bassman"),
    (CAT_AMP, 3, "amp.jc120"),
    (CAT_AMP, 4, "amp.dumble"),
    (CAT_AMP, 5, "amp.ac30"),
    (CAT_AMP, 6, "amp.plexi"),
    (CAT_AMP, 7, "amp.jcm800"),
    (CAT_AMP, 8, "amp.rockerverb"),
    (CAT_AMP, 9, "amp.dual_recto"),
    (CAT_AMP, 10, "amp.mark"),
    (CAT_AMP, 11, "amp.5150"),
    (CAT_AMP, 12, "amp.slo100"),
    (CAT_AMP, 13, "amp.be100"),
    (CAT_AMP, 14, "amp.vh4"),
    (CAT_AMP, 15, "amp.svt"),
    (CAT_AMP, 16, "amp.b7k"),
    (CAT_CAB, 0, "cab.custom"),
    (CAT_CAB, 1, "cab.mesa_4x12"),
    (CAT_CAB, 2, "cab.marshall_4x12_gb"),
    (CAT_CAB, 3, "cab.marshall_4x12_t75"),
    (CAT_CAB, 4, "cab.evh_4x12"),
    (CAT_CAB, 5, "cab.orange_4x12"),
    (CAT_CAB, 6, "cab.bogner_4x12"),
    (CAT_CAB, 7, "cab.friedman_4x12"),
    (CAT_CAB, 8, "cab.twin_2x12"),
    (CAT_CAB, 9, "cab.ac30_2x12"),
    (CAT_CAB, 10, "cab.mesa_2x12"),
    (CAT_CAB, 11, "cab.jc120_2x12"),
    (CAT_CAB, 12, "cab.bassman_4x10"),
    (CAT_CAB, 13, "cab.tweed_1x12"),
    (CAT_CAB, 14, "cab.cream_1x12"),
    (CAT_CAB, 15, "cab.svt_8x10"),
    (CAT_CAB, 16, "cab.bass_4x10_horn"),
];

/// The catalogue id of the model with these bytes, if the app offers it.
pub fn catalog_id(category: u8, model: u8) -> Option<&'static str> {
    CATALOG_IDS.iter().find(|&&(c, m, _)| c == category && m == model).map(|&(_, _, id)| id)
}

/// The category's name in the protocol (spec §4.5).
pub fn category_name(category: u8) -> Option<&'static str> {
    Some(match category {
        FXCAT_GATE => "Gate",
        FXCAT_COMP => "Compressor",
        FXCAT_DRIVE => "Drive",
        FXCAT_EQ => "EQ",
        FXCAT_FILTER => "Filter",
        FXCAT_MOD => "Mod 1",
        FXCAT_MOD2 => "Mod 2",
        FXCAT_PITCH => "Pitch",
        FXCAT_DELAY => "Delay",
        FXCAT_REVERB => "Reverb",
        FXCAT_ACOUSTIC => "Acoustic Sim",
        FXCAT_FREEZE => "Audio Freeze",
        FXCAT_DRIVE2 => "Boost / Fuzz",
        FXCAT_FEEDBACK => "Feedbacker",
        CAT_AMP => "Amp",
        CAT_CAB => "Cab",
        _ => return None,
    })
}

/// Block slot `blk`'s name in the protocol: "General 1".."General 10", "Amp 1", "Amp 2", "Cab 1",
/// "Cab 2".
pub fn block_slot_name(blk: usize) -> Option<String> {
    match blk {
        FX_NAM1 => Some("Amp 1".into()),
        FX_NAM2 => Some("Amp 2".into()),
        FX_CAB1 => Some("Cab 1".into()),
        FX_CAB2 => Some("Cab 2".into()),
        b if b < FX_NUM_BLOCKS => fx_slot_index(b).map(|i| format!("General {}", i + 1)),
        _ => None,
    }
}

/// A type's name for labels: "Reverb: Plate", "Amp: Twin Reverb '65", "Cab: ..." (`block` the
/// slot, `model` its model byte).
pub fn type_name(block: usize, model: u8) -> String {
    use crate::tonex::{fx_effective_block, fx_is_assignable};
    let (category, sub) = if fx_is_assignable(block) {
        (fx_block_to_cat(fx_effective_block(block, model)).unwrap_or(0), model & 0x07)
    } else {
        (block_default_category(block).unwrap_or(0), model & 0x7F)
    };
    let cat = category_name(category).unwrap_or("Type");
    let name = match category {
        CAT_AMP => amp_model(sub).map(|m| m.short.to_string()),
        CAT_CAB => cab_model(sub).map(|m| m.short.to_string()),
        _ => offered_models().into_iter().find(|m| m.category == category && m.model == sub).map(|m| m.name),
    };
    match name {
        Some(n) => format!("{cat}: {n}"),
        None => format!("{cat} {}", sub + 1),
    }
}

/// The category block slot `blk` runs until a preset assigns it another.
pub fn block_default_category(blk: usize) -> Option<u8> {
    match blk {
        FX_NAM1 | FX_NAM2 => Some(CAT_AMP),
        FX_CAB1 | FX_CAB2 => Some(CAT_CAB),
        b => fx_block_to_cat(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn menus_list_models_a_to_z_within_their_groups() {
        for models in [&AMP_MODELS[..], &CAB_MODELS[..]] {
            let order = menu_order(models);
            assert_eq!(order.len(), models.len());
            assert_eq!(order[0].model, 0, "the capture / custom IR stays first");
            for pair in order.windows(2) {
                let rank = |m: &ListedModel| models.iter().position(|x| x.group == m.group).unwrap();
                let (a, b) = (pair[0], pair[1]);
                assert!(rank(a) <= rank(b), "{} jumps ahead of its group", b.name);
                if a.group == b.group {
                    assert!(a.name.to_lowercase() <= b.name.to_lowercase(), "{} before {}", a.name, b.name);
                }
            }
        }
        let clean: Vec<&str> = menu_order(&AMP_MODELS).iter().filter(|m| m.group == "Guitar · Clean & Blues").map(|m| m.short).collect();
        assert_eq!(clean, ["Dumble ODS", "Bassman '59", "Twin Reverb '65", "Roland JC-120"]);
    }

    #[test]
    fn offered_models_are_unique_and_have_categories() {
        let models = offered_models();
        let keys: HashSet<(u8, u8)> = models.iter().map(|m| (m.category, m.model)).collect();
        assert_eq!(keys.len(), models.len(), "a model byte offered twice");
        for m in &models {
            assert!(category_name(m.category).is_some(), "{m:?} has no category name");
            assert!(!m.name.is_empty());
        }
    }

    #[test]
    fn block_slots_match_the_spec_table() {
        let names: Vec<String> = (0..FX_NUM_BLOCKS).map(|b| block_slot_name(b).unwrap()).collect();
        assert_eq!(
            names,
            [
                "General 1", "General 2", "General 3", "Amp 1", "Amp 2", "General 4", "General 5", "General 6", "General 7",
                "General 8", "General 9", "General 10", "Cab 1", "Cab 2"
            ]
        );
        let cats: Vec<u8> = (0..FX_NUM_BLOCKS).map(|b| block_default_category(b).unwrap()).collect();
        assert_eq!(cats, [1, 2, 3, 32, 32, 4, 6, 9, 10, 8, 5, 7, 33, 33]);
        assert_eq!(block_slot_name(FX_NUM_BLOCKS), None);
    }
}
