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
    FXCAT_EXT, FXCAT_FEEDBACK, FXCAT_FILTER, FXCAT_FREEZE, FXCAT_GATE, FXCAT_MOD, FXCAT_MOD2, FXCAT_PITCH, FXCAT_REVERB,
    FX_CAB1, FX_CAB2, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS,
};
use crate::tonex_comp::COMP_MODELS;

/// Category byte of the Amp blocks (NAM capture or built-in amp) in block records.
pub const CAT_AMP: u8 = 32;
/// Category byte of the Cab blocks (custom IR or built-in cab) in block records.
pub const CAT_CAB: u8 = 33;

/// Model pickers: index = model byte (except `GATE_MODELS`, which carries explicit bytes because
/// Gate sub 3 is reserved for [`crate::tonex::FX_MODEL_TWIN_ECHO`]).
pub const GATE_MODELS: [(u8, &str); 4] = [
    (0, "Classic Gate"),
    (1, "Hard Metal Gate"),
    (2, "Downward Expander"),
    (crate::tonex::FXGATE_SOFT, "Soft Gate"),
];
pub const DRIVE_MODELS: [&str; 7] =
    ["Green 808 Overdrive", "Mythic Centaur OD", "Rodent Distortion", "Big Pi Fuzz", "Brit Blues OD", "Treble Booster", "Yellow Super OD"];
pub const FILTER_MODELS: [&str; 6] =
    ["Auto-Wah (Env Up)", "Funk Wah (Env Down)", "Classic Manual Wah", "Envelope Bandpass", "LFO Auto-Filter", "Ring Modulator"];
pub const MOD_MODELS: [&str; 8] = [
    "Stereo Chorus",
    "Tri-Chorus",
    "Classic Flanger",
    "Jet Thru-Zero Flanger",
    "Pitch Vibrato",
    "Modern Stereo Widener",
    "Classic Haas Widener",
    "Stereo Expander",
];
/// Mod 1 models grouped for the inspector picker: (heading, [(model byte, name)]).
pub const MOD_GROUPS: [(&str, &[(u8, &str)]); 2] = [
    (
        "Modulation",
        &[
            (0, "Stereo Chorus"),
            (1, "Tri-Chorus"),
            (2, "Classic Flanger"),
            (3, "Jet Thru-Zero Flanger"),
            (4, "Pitch Vibrato"),
        ],
    ),
    (
        "Stereo",
        &[
            (5, "Modern Stereo Widener"),
            (6, "Classic Haas Widener"),
            (7, "Stereo Expander"),
        ],
    ),
];
pub const MOD2_MODELS: [&str; 7] =
    ["4-Stage Phaser", "8-Stage Phaser", "Optical Vibe", "Optical Tremolo", "Harmonic Tremolo", "Rotary Speaker", "Pattern Slicer"];
pub const PITCH_MODELS: [&str; 8] = [
    "Octave Down (-1)",
    "Octave Up (+1)",
    "Organ (-1 & +1)",
    "Detune Doubler",
    "Pitch Pedal",
    "Drop Tune (0..-12 st)",
    "Intelligent Harmonizer",
    "Pitch Glide",
];
/// The Twin Echo (index [`crate::tonex::DELAY_TWIN`]) is the one whose index isn't its byte.
pub const DELAY_MODELS: [&str; 9] = [
    "Tape Stereo",
    "Ping-Pong",
    "Crisp Digital",
    "Analog BBD",
    "Modulated Delay",
    "Slapback",
    "4-Tap Modulated",
    "Reverse",
    "Twin Echo",
];
pub const REVERB_MODELS: [&str; 8] =
    ["Hall", "Plate", "Spring", "Studio Room", "Ambient Shimmer (+1 Oct)", "Studio Plate", "Cloud", "Shimmer Plate"];
pub const ACOUSTIC_MODELS: [&str; 6] = ["Dreadnought", "Jumbo", "Parlor", "Nylon", "12-String Dread", "12-String Jumbo"];
pub const EXT_MODELS: [&str; 9] = [
    "Dynamic EQ",
    "Airwindows Galactic",
    "Airwindows kCyberCity",
    "Lo-Fi / Glitch Delay",
    "Lo-Fi Reverb",
    "String Resonator",
    "FX Feedback Looper",
    "Attack Doubler",
    "IR Reverb (Convolution)",
];
pub const FREEZE_MODELS: [&str; 4] = ["Latch (Tap to Hold)", "Momentary (Hold to Sustain)", "Auto Swell", "Sample Grabber"];
pub const DRIVE2_MODELS: [&str; 6] = [
    "Clean RC Boost",
    "Classic Fuzz (Germanium)",
    "Classic Fuzz (Silicon)",
    "Bitcrusher / SRR",
    "Tape Cassette (ToTape9)",
    "Dynamic Voltage Sag",
];
/// The EQ's voicings, grouped as its picker shows them: (heading, [(model byte, name)]).
pub const EQ_VOICING_GROUPS: [(&str, &[(u8, &str)]); 2] = [
    ("Tone stacks", &[(0, "3-Band Amp Stack"), (1, "Modern Mid-Scoop"), (2, "Warm British"), (3, "Studio Tilt")]),
    (
        "Multi-band",
        &[(4, "3-Band Parametric"), (5, "10-Band Graphic"), (6, "5 / 10-Band Parametric"), (7, "5-Band Mark Graphic")],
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
    listed(1, "US Twin '65", "US '65 Twin Clean (Blackface Clean)", "Guitar · Clean & Blues"),
    listed(2, "US Tweed '59", "US '59 Tweed 4x10 (Warm Blues Breakup)", "Guitar · Clean & Blues"),
    listed(3, "Jazz Clean 120", "Stereo Jazz 120 (Pristine Solid-State)", "Guitar · Clean & Blues"),
    listed(4, "Boutique ODS", "Boutique Overdrive Special (Smooth Fusion Lead)", "Guitar · Clean & Blues"),
    listed(5, "Brit Class-A 30", "Brit Class-A 30 Top Boost (EL84 Chime)", "Guitar · British Crunch"),
    listed(6, "Brit Plexi '59", "Brit 1959 Super Lead Plexi (Classic Rock)", "Guitar · British Crunch"),
    listed(7, "Brit 800", "Brit 2203 800 (80s Hard Rock Crunch)", "Guitar · British Crunch"),
    listed(8, "Citrus Rocker 100", "Citrus Rocker 100 (Thick British Crunch)", "Guitar · British Crunch"),
    listed(9, "Cali Dual Recto", "Cali Dual Recto (Modern High-Gain)", "Guitar · High-Gain & Metal"),
    listed(10, "Cali Mark Lead", "Cali Mark IIC+ / V (Tight Liquid Lead)", "Guitar · High-Gain & Metal"),
    listed(11, "US 5150 Lead", "US 5150 High-Gain (Blistering Metal)", "Guitar · High-Gain & Metal"),
    listed(12, "SLO-100 Lead", "US SLO-100 (Singing High-Gain Harmonics)", "Guitar · High-Gain & Metal"),
    listed(13, "Hot-Rod BE-100", "Boutique BE-100 (Hot-Rodded British Plexi)", "Guitar · High-Gain & Metal"),
    listed(14, "German VH4 Ch3", "German VH4 Ch 3 (Percussive Prog Metal)", "Guitar · High-Gain & Metal"),
    listed(15, "SVT Classic Bass", "Classic 300W Tube Bass Amp", "BASS AMPS · All FX & Crossover Split Shared"),
    listed(16, "Modern B7K Bass", "Modern B7K Bass Drive", "BASS AMPS · All FX & Crossover Split Shared"),
];

/// The Cab blocks: model 0 is the custom IR, 1..16 the built-in cabs.
pub const CAB_MODELS: [ListedModel; 17] = [
    listed(0, "Custom .wav IR", "Custom Uploaded .wav Impulse Response", "Custom IR"),
    listed(1, "Cali 4x12 V30", "Cali Oversized 4x12 (Vintage 30)", "Guitar · 4x12 Cabinets"),
    listed(2, "Brit 4x12 GB", "Brit 1960A 4x12 (Greenback 25W)", "Guitar · 4x12 Cabinets"),
    listed(3, "Brit 4x12 T75", "Brit 1960B 4x12 (75W Ceramic)", "Guitar · 4x12 Cabinets"),
    listed(4, "5150 4x12", "5150 4x12 (Modern Ceramic)", "Guitar · 4x12 Cabinets"),
    listed(5, "Citrus 4x12", "Citrus 4x12 (Dark Vintage 30)", "Guitar · 4x12 Cabinets"),
    listed(6, "Uber 4x12 Mix", "German Uber 4x12 (V30 + T75 Mix)", "Guitar · 4x12 Cabinets"),
    listed(7, "Hot-Rod 4x12", "Boutique 4x12 (Greenback + V30 Mix)", "Guitar · 4x12 Cabinets"),
    listed(8, "US Twin 2x12", "US '65 Twin 2x12 Open-Back (Ceramic)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(9, "Brit 2x12 Blue", "Brit Class-A 2x12 Open-Back (Alnico Blue)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(10, "Cali 2x12 V30", "Cali 2x12 Horizontal (Vintage 30)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(11, "Jazz 2x12 Clean", "Jazz 120 2x12 Open-Back (Clean Hi-Fi)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(12, "Tweed 4x10", "US '59 Tweed 4x10 Open-Back (Alnico)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(13, "Tweed 1x12", "US Tweed Deluxe 1x12 Open-Back", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(14, "Creamback 1x12", "Boutique 1x12 (65W Creamback)", "Guitar · 2x12 & 1x12 Cabinets"),
    listed(15, "8x10 Bass Fridge", "Classic 8x10 Bass Fridge", "BASS CABINETS"),
    listed(16, "4x10+Horn Bass", "Modern 4x10 + Tweeter Bass Cab", "BASS CABINETS"),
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
    list(FXCAT_EXT, &EXT_MODELS);
    out.extend(GATE_MODELS.iter().map(|&(model, name)| OfferedModel { category: FXCAT_GATE, model, name: name.to_string() }));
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
    (FXCAT_GATE, crate::tonex::FXGATE_SOFT, "gate.soft"),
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
    (FXCAT_FILTER, 5, "filter.ringmod"),
    (FXCAT_MOD, 0, "mod.chorus"),
    (FXCAT_MOD, 1, "mod.tri_chorus"),
    (FXCAT_MOD, 2, "mod.flanger"),
    (FXCAT_MOD, 3, "mod.jet_flanger"),
    (FXCAT_MOD, 4, "mod.vibrato"),
    (FXCAT_MOD, 5, "mod.modern_stereo"),
    (FXCAT_MOD, 6, "mod.classic_stereo"),
    (FXCAT_MOD, 7, "mod.stereo_expander"),
    (FXCAT_MOD2, 0, "mod2.phaser4"),
    (FXCAT_MOD2, 1, "mod2.phaser8"),
    (FXCAT_MOD2, 2, "mod2.univibe"),
    (FXCAT_MOD2, 3, "mod2.opto_trem"),
    (FXCAT_MOD2, 4, "mod2.harmonic_trem"),
    (FXCAT_MOD2, 5, "mod2.rotary"),
    (FXCAT_MOD2, 6, "mod2.slicer"),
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
    (FXCAT_DELAY, crate::tonex::DELAY_TWIN, "delay.twin"),
    (FXCAT_REVERB, 0, "reverb.hall"),
    (FXCAT_REVERB, 1, "reverb.plate"),
    (FXCAT_REVERB, 2, "reverb.spring"),
    (FXCAT_REVERB, 3, "reverb.room"),
    (FXCAT_REVERB, 4, "reverb.shimmer"),
    (FXCAT_REVERB, 5, "reverb.studio_plate"),
    (FXCAT_REVERB, 6, "reverb.cloud"),
    (FXCAT_REVERB, 7, "reverb.shimmer_plate"),
    (FXCAT_ACOUSTIC, 0, "acoustic.dreadnought"),
    (FXCAT_ACOUSTIC, 1, "acoustic.jumbo"),
    (FXCAT_ACOUSTIC, 2, "acoustic.parlor"),
    (FXCAT_ACOUSTIC, 3, "acoustic.nylon"),
    (FXCAT_ACOUSTIC, 4, "acoustic.dread12"),
    (FXCAT_ACOUSTIC, 5, "acoustic.jumbo12"),
    (FXCAT_FREEZE, 0, "freeze.latch"),
    (FXCAT_FREEZE, 1, "freeze.momentary"),
    (FXCAT_FREEZE, 2, "freeze.auto_swell"),
    (FXCAT_FREEZE, 3, "freeze.micro_looper"),
    (FXCAT_DRIVE2, 0, "drive2.rc_booster"),
    (FXCAT_DRIVE2, 1, "drive2.fuzz_ge"),
    (FXCAT_DRIVE2, 2, "drive2.fuzz_si"),
    (FXCAT_DRIVE2, 3, "drive2.bitcrusher"),
    (FXCAT_DRIVE2, 4, "drive2.tape_cassette"),
    (FXCAT_DRIVE2, 5, "drive2.voltage_sag"),
    (FXCAT_FEEDBACK, 0, "feedback.fundamental"),
    (FXCAT_FEEDBACK, 1, "feedback.octave"),
    (FXCAT_FEEDBACK, 2, "feedback.octave_fifth"),
    (FXCAT_FEEDBACK, 3, "feedback.two_octaves"),
    (FXCAT_FEEDBACK, 4, "feedback.hold_fundamental"),
    (FXCAT_FEEDBACK, 5, "feedback.hold_octave"),
    (FXCAT_FEEDBACK, 6, "feedback.hold_octave_fifth"),
    (FXCAT_FEEDBACK, 7, "feedback.hold_two_octaves"),
    (FXCAT_EXT, 0, "ext.dyneq"),
    (FXCAT_EXT, 1, "ext.aw_galactic"),
    (FXCAT_EXT, 2, "ext.aw_cybercity"),
    (FXCAT_EXT, 3, "ext.lofi_delay"),
    (FXCAT_EXT, 4, "ext.lofi_reverb"),
    (FXCAT_EXT, 5, "ext.resonator"),
    (FXCAT_EXT, 6, "ext.fb_looper"),
    (FXCAT_EXT, 7, "ext.doubler"),
    (FXCAT_EXT, 8, "ext.ir_reverb"),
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
        FXCAT_EXT => "Extended FX",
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
    use crate::tonex::{fx_effective_block, fx_is_assignable, fx_sub_model};
    let (category, sub) = if fx_is_assignable(block) {
        (fx_block_to_cat(fx_effective_block(block, model)).unwrap_or(0), fx_sub_model(block, model))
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

/// Firmware default `[p0, p1, p2, p3]` knobs (matching `fw/type_table.h`) for a `type_key(block, model)`
/// record, resolved directly from `openrig_fx::catalog`.
pub fn type_default_params(block: usize, key: u8) -> Option<[u8; 4]> {
    let (cat, model) = if crate::tonex::fx_is_assignable(block) {
        crate::tonex::fx_type_parts(key)
    } else if block == FX_NAM1 || block == FX_NAM2 {
        (CAT_AMP, key & 0x7F)
    } else if block == FX_CAB1 || block == FX_CAB2 {
        (CAT_CAB, key & 0x7F)
    } else {
        return None;
    };
    let id = CATALOG_IDS.iter().find(|e| (e.0, e.1) == (cat, model))?.2;
    let spec = openrig_fx::catalog::model(id)?;
    Some(spec.params.map(|p| p.default & 0x7F))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(clean, ["Boutique ODS", "Jazz Clean 120", "US Tweed '59", "US Twin '65"]);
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
