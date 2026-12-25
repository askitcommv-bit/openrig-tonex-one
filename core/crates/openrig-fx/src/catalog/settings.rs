//! Settings outside a block's four knobs, with the firmware's own formulas: Delay / Reverb wet
//! cuts ([`crate::block::ToneCfg`]), the Twin Echo's own
//! ([`crate::dsp::twin::TwinCfg`]), EQ Low / High Cut and slopes ([`crate::block::EqCut`]),
//! multi-band EQ bands ([`crate::block::EqExtCfg`]) and the built-in cab's dual-mic studio.

use super::format::{Curve, Dec, Format, Map, Pow2, Special, Unit};
use super::{EqPanel, ParamSpec};
use crate::block::{EqBand, EqExtCfg, EQ_FLAG_HIGH_SHELF, EQ_FLAG_LOW_SHELF, EQ_FLAG_PARAM5, EQ_FLAG_VALID};

const fn num(curve: Curve, unit: Unit) -> Format {
    Format::Num { curve, map: Map::Id, unit, dec: Dec::Auto }
}

/// Delay / Reverb wet Low Cut: 0 = Off, 1..127 → 20 .. 1000 Hz (`fx_set_tone_cfg`).
pub const WET_LOW_CUT: ParamSpec = ParamSpec::new("Low Cut", "Lo Cut", num(Curve::Exp2 { base: 20.0, oct: 5.643_856, div: 127.0, pow2: Pow2::Fast }, Unit::Hz))
    .def(0)
    .special(&[Special::at(0, "Off")]);

/// Delay / Reverb wet High Cut: 127 = Off, 0..126 → 800 .. 16 000 Hz.
pub const WET_HIGH_CUT: ParamSpec = ParamSpec::new("High Cut", "Hi Cut", num(Curve::Exp2 { base: 800.0, oct: 4.321_928, div: 126.0, pow2: Pow2::Fast }, Unit::Hz))
    .def(127)
    .special(&[Special::at(127, "Off")]);

/// Twin Echo Mod Rate: 1..127 → 0.1 .. 10 Hz (`twin_read`). 0 = never set, which plays the default:
/// a card shows [`crate::dsp::twin::TwinCfg::rate`] and never stores 0.
pub const TWIN_RATE: ParamSpec = ParamSpec::new("Mod Rate", "Rate", num(Curve::Exp2 { base: 0.096_411_1, oct: 6.643_856, div: 126.0, pow2: Pow2::Fast }, Unit::Hz))
    .def(crate::dsp::twin::RATE_DEFAULT)
    .min(1);

/// Twin Echo Saturation: 1..127 → 0 .. 100 %. 0 = never set, as in [`TWIN_RATE`].
pub const TWIN_SATURATION: ParamSpec = ParamSpec::new("Saturation", "Sat", num(Curve::Lin { lo: -100.0 / 126.0, step: 100.0 / 126.0 }, Unit::Percent))
    .def(crate::dsp::twin::SAT_DEFAULT)
    .min(1);

/// EQ block Low Cut: 0 = Off, 1..127 → 20 .. 600 Hz (`fx_set_eq_cut`).
pub const EQ_LOW_CUT: ParamSpec = ParamSpec::new("Low Cut", "Lo Cut", num(Curve::Exp2 { base: 20.0, oct: 4.906_890_6, div: 127.0, pow2: Pow2::Fast }, Unit::Hz))
    .def(0)
    .special(&[Special::at(0, "Off")]);

/// EQ block High Cut: 127 = Off, 0..126 → 1.5 .. 20 kHz.
pub const EQ_HIGH_CUT: ParamSpec = ParamSpec::new("High Cut", "Hi Cut", num(Curve::Exp2 { base: 1500.0, oct: 3.736_965_6, div: 126.0, pow2: Pow2::Fast }, Unit::Hz))
    .def(127)
    .special(&[Special::at(127, "Off")]);

/// Cut slope code (EQ cuts in `ToneCfg::flags`, cab cuts in the mic setup's flags).
pub const CUT_SLOPE: ParamSpec = ParamSpec::new(
    "Slope",
    "Slope",
    Format::Steps { index: Curve::Index { mul: 1, add: 0, div: 1, max: 3, lo: 0 }, names: &["12 dB/oct", "6 dB/oct", "18 dB/oct", "24 dB/oct"] },
)
.def(0)
.max(3);

/// Multi-band EQ band frequency (parametric bands): 20 Hz .. 20 kHz.
pub const EQ_BAND_FREQ: ParamSpec = ParamSpec::new("Frequency", "Freq", num(Curve::Exp2 { base: 20.0, oct: 9.965_784, div: 127.0, pow2: Pow2::Fast }, Unit::Hz));

/// Multi-band EQ band gain: -12 .. +12 dB, 64 = 0 dB.
pub const EQ_BAND_GAIN: ParamSpec = ParamSpec::new("Gain", "Gain", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb));

/// Multi-band EQ band Q (parametric bands): 0.40 .. 10.
pub const EQ_BAND_Q: ParamSpec = ParamSpec::new("Q", "Q", num(Curve::Exp2 { base: 0.4, oct: 4.643_856, div: 127.0, pow2: Pow2::Fast }, Unit::Q)).def(50);

/// Multi-band EQ output level: -12 .. +12 dB, 64 = 0 dB.
pub const EQ_LEVEL: ParamSpec = ParamSpec::new("Level", "Level", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb));

/// Graphic 10-band centres (Hz) and the band frequency values the firmware stores for them.
pub const ISO10_HZ: [f32; 10] = [31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const ISO10_FREQ_CC: [u8; 10] = [8, 21, 34, 46, 59, 72, 85, 97, 110, 123];
/// Mesa Mark 5-band graphic centres (Hz).
pub const MESA5_HZ: [f32; 5] = [80.0, 240.0, 750.0, 2200.0, 6600.0];
/// Q of every graphic EQ band.
pub const GRAPHIC_Q: f32 = 1.414;

/// The band frequency value nearest `hz` (the inverse of [`EQ_BAND_FREQ`]'s exact curve,
/// `20 * 1000^(v / 127)`).
pub fn eq_freq_cc(hz: f32) -> u8 {
    ((hz.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0 * 127.0).round().clamp(0.0, 127.0) as u8
}

/// Parametric 3-band starting centres (Hz): low shelf, mid bell, high shelf.
pub const PARAM3_START_HZ: [f32; 3] = [120.0, 800.0, 4000.0];
/// Parametric 5-band starting centres (Hz): low shelf, three bells, high shelf.
pub const PARAM5_START_HZ: [f32; 5] = [80.0, 250.0, 800.0, 2400.0, 6500.0];

/// The bands a block starts with when it switches into a multi-band EQ model without bands of
/// its own: flat, at musical centres for the panel (the 3-band parametric at 120 Hz / 800 Hz /
/// 4 kHz with shelves, the Mesa graphic at its five centres, the 10-band ones at the ISO
/// octaves). The same layouts as the shared EQ panel's (`openrig_core::views::eq_panel`).
/// `None` for the tone stacks, which have no bands.
pub fn eq_start(panel: EqPanel) -> Option<EqExtCfg> {
    let mut c = EqExtCfg::default();
    let mut set = |i: usize, hz: f32, q: u8| c.bands[i] = EqBand { freq_cc: eq_freq_cc(hz), gain_cc: 64, q_cc: q };
    match panel {
        EqPanel::ToneStack => return None,
        // The firmware's own default bands: the ISO octaves.
        EqPanel::Graphic10 | EqPanel::Parametric10 => {}
        EqPanel::Parametric3 => {
            for (i, (hz, q)) in PARAM3_START_HZ.iter().zip([24, 38, 24]).enumerate() {
                set(i, *hz, q);
            }
        }
        EqPanel::Parametric5 => {
            for (i, hz) in PARAM5_START_HZ.iter().enumerate() {
                set(i, *hz, if i == 0 || i == 4 { 24 } else { 42 });
            }
        }
        EqPanel::Graphic5Mesa => {
            for (i, hz) in MESA5_HZ.iter().enumerate() {
                set(i, *hz, 50);
            }
        }
    }
    c.flags = EQ_FLAG_VALID
        | match panel {
            EqPanel::Parametric3 => EQ_FLAG_LOW_SHELF | EQ_FLAG_HIGH_SHELF,
            EqPanel::Parametric5 => EQ_FLAG_LOW_SHELF | EQ_FLAG_HIGH_SHELF | EQ_FLAG_PARAM5,
            _ => 0,
        };
    Some(c)
}

/// Mic 1 type: one of [`super::MICS`].
pub const MIC1_TYPE: ParamSpec = ParamSpec::new(
    "Mic 1",
    "Mic 1",
    Format::Steps { index: Curve::Index { mul: 1, add: 0, div: 1, max: 7, lo: 0 }, names: &["SM57", "R-121", "MD421", "U87", "e906", "C414", "SM7B", "M160"] },
)
.def(0)
.max(7);

/// Mic 2 type: 0 = Off (single mic), 1..8 = [`super::MICS`] 0..7.
pub const MIC2_TYPE: ParamSpec = ParamSpec::new(
    "Mic 2",
    "Mic 2",
    Format::Steps {
        index: Curve::Index { mul: 1, add: 0, div: 1, max: 8, lo: 0 },
        names: &["Off", "SM57", "R-121", "MD421", "U87", "e906", "C414", "SM7B", "M160"],
    },
)
.def(0)
.max(8);

/// Mic position on the cone: 0 = dust cap centre, 64 = cap edge, 127 = outer cone.
pub const MIC_POS: ParamSpec = ParamSpec::new("Position", "Pos", num(Curve::Lin { lo: 0.0, step: 100.0 / 127.0 }, Unit::Percent));

/// Mic angle: on-axis, 45° or 90° off-axis.
pub const MIC_ANGLE: ParamSpec = ParamSpec::new(
    "Angle",
    "Angle",
    Format::Steps { index: Curve::Index { mul: 1, add: 0, div: 1, max: 2, lo: 0 }, names: &["0°", "45°", "90°"] },
)
.def(0)
.max(2);

/// Mic distance from the grille: linear 0 .. 24" (`apply_mic_to_ir`: 0 = close, 1.0 = 24").
pub const MIC_DIST: ParamSpec = ParamSpec::new("Distance", "Dist", num(Curve::Lin { lo: 0.0, step: 24.0 / 127.0 }, Unit::Inches));

/// Mic 1 / Mic 2 blend: `"65/35"` (0 = all Mic 1, 127 = all Mic 2).
pub const MIC_BLEND: ParamSpec = ParamSpec::new("Blend", "Blend", Format::Split { curve: Curve::Lin { lo: 0.0, step: 100.0 / 127.0 } });

/// Mic 2 polarity.
pub const MIC2_PHASE: ParamSpec = ParamSpec::new(
    "Mic 2 Phase",
    "Phase",
    Format::Steps { index: Curve::Index { mul: 1, add: 0, div: 1, max: 1, lo: 0 }, names: &["0°", "180°"] },
)
.def(0)
.max(1);

/// Studio room early reflections.
pub const ROOM_MIX: ParamSpec = ParamSpec::new("Room", "Room", num(Curve::Lin { lo: 0.0, step: 100.0 / 127.0 }, Unit::Percent)).def(18);

/// A cab unit's mic setup (firmware `cab_mic_cfg_t` without its flags).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MicSetup {
    pub mic1_type: u8,
    pub mic1_pos: u8,
    pub mic1_angle: u8,
    pub mic1_dist: u8,
    /// 0 = Off, 1..8 = mic 0..7.
    pub mic2_type: u8,
    pub mic2_pos: u8,
    pub mic2_angle: u8,
    pub mic2_dist: u8,
    pub mic_blend: u8,
    pub mic2_phase: u8,
    pub room_mix: u8,
}

/// The firmware's mic setup for cab 1 (SM57 cap edge + R-121 45°, 65/35) and cab 2 (MD421
/// alone) (`cab_ir_default_mic`).
pub const MIC_DEFAULTS: [MicSetup; 2] = [
    MicSetup { mic1_type: 0, mic1_pos: 32, mic1_angle: 0, mic1_dist: 8, mic2_type: 2, mic2_pos: 72, mic2_angle: 1, mic2_dist: 24, mic_blend: 44, mic2_phase: 0, room_mix: 18 },
    MicSetup { mic1_type: 2, mic1_pos: 44, mic1_angle: 0, mic1_dist: 12, mic2_type: 0, mic2_pos: 64, mic2_angle: 1, mic2_dist: 32, mic_blend: 48, mic2_phase: 0, room_mix: 18 },
];

/// Every setting above, for tests and generic UIs.
pub const ALL: [(&str, &ParamSpec); 19] = [
    ("wet_low_cut", &WET_LOW_CUT),
    ("wet_high_cut", &WET_HIGH_CUT),
    ("twin_rate", &TWIN_RATE),
    ("twin_saturation", &TWIN_SATURATION),
    ("eq_low_cut", &EQ_LOW_CUT),
    ("eq_high_cut", &EQ_HIGH_CUT),
    ("cut_slope", &CUT_SLOPE),
    ("eq_band_freq", &EQ_BAND_FREQ),
    ("eq_band_gain", &EQ_BAND_GAIN),
    ("eq_band_q", &EQ_BAND_Q),
    ("eq_level", &EQ_LEVEL),
    ("mic1_type", &MIC1_TYPE),
    ("mic2_type", &MIC2_TYPE),
    ("mic_pos", &MIC_POS),
    ("mic_angle", &MIC_ANGLE),
    ("mic_dist", &MIC_DIST),
    ("mic_blend", &MIC_BLEND),
    ("mic2_phase", &MIC2_PHASE),
    ("room_mix", &ROOM_MIX),
];
