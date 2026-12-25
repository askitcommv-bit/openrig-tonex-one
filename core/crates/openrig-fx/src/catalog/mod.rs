//! The effect catalogue: the single source of truth for every model of every family.
//!
//! Each [`ModelSpec`] carries a stable id (`"drive.sd1"`, never renumbered), its family and
//! sub-model number, names for lists and tight tiles, a one-line blurb, four [`ParamSpec`]s and
//! the extras its card shows. Every knob readout is the firmware's own formula for that knob,
//! so the number on screen is what the effect does; [`ParamSpec::parse`] turns typed text back
//! into a value.
//!
//! The firmware runs another model's code for sub-models it has no case for (an unknown Drive
//! plays the TS808); [`resolve`] says which model actually plays.
//!
//! Settings outside the four knobs (wet cuts, EQ cuts and bands, cab mics) are in [`settings`];
//! tempo note values in [`TEMPO_DIVS`]. The whole catalogue serialises to JSON ([`families`]).

mod format;
mod models;
pub mod settings;
mod tempo;
#[cfg(test)]
mod tests;

pub use crate::block::Family;
pub use format::{num_text, one_pole_hz, Curve, Dec, Format, Map, Pow2, Special, Unit, MAX_READOUT_CHARS};
pub use models::{MicSpec, MICS};
pub use tempo::{TempoDiv, TempoSync, TEMPO_DIVS};

use crate::block::FxBlock;
use serde::Serialize;

/// One of a model's four knobs (or one setting outside them, see [`settings`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ParamSpec {
    pub label: &'static str,
    /// For tight spaces (knob captions, pedal-knob badges).
    pub short: &'static str,
    /// The model's default.
    pub default: u8,
    /// Lowest value: 1 for a setting whose stored 0 means "never set" and plays the default, which a
    /// controller's heel-down would jump to.
    pub min: u8,
    /// Highest value (127 for knobs; settings such as a cut slope have fewer).
    pub max: u8,
    pub format: Format,
    /// Values shown as a word ("Off", "Mute", "Limiter").
    pub special: &'static [Special],
    /// The model ignores this knob.
    pub hidden: bool,
    /// The knob can follow the tempo.
    pub tempo: Option<TempoSync>,
}

impl ParamSpec {
    pub const fn new(label: &'static str, short: &'static str, format: Format) -> Self {
        Self { label, short, default: 64, min: 0, max: 127, format, special: &[], hidden: false, tempo: None }
    }
    pub const fn def(mut self, v: u8) -> Self {
        self.default = v;
        self
    }
    pub const fn min(mut self, min: u8) -> Self {
        self.min = min;
        self
    }
    pub const fn max(mut self, max: u8) -> Self {
        self.max = max;
        self
    }
    pub const fn special(mut self, s: &'static [Special]) -> Self {
        self.special = s;
        self
    }
    pub const fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }
    pub const fn tempo(mut self, t: TempoSync) -> Self {
        self.tempo = Some(t);
        self
    }

    /// The values it can be set to, for sliders and controllers alike.
    pub fn values(&self) -> std::ops::RangeInclusive<u8> {
        self.min..=self.max
    }

    fn special_at(&self, v: u8) -> Option<&'static str> {
        self.special.iter().find(|s| s.covers(v)).map(|s| s.text)
    }

    /// The readout of `v` (at most [`MAX_READOUT_CHARS`] characters).
    pub fn format(&self, v: u8) -> String {
        let v = v.clamp(self.min, self.max);
        match self.special_at(v) {
            Some(t) => t.to_string(),
            None => self.format.text(v),
        }
    }

    /// The value typed text stands for: an exact readout, a special word, a step name (or its
    /// unique start), else the nearest number, with unit suffixes ("1.2 s", "800 ms", "4k").
    pub fn parse(&self, text: &str) -> Option<u8> {
        format::parse(&self.format, self.special, self.values(), text, &|v| self.format(v))
    }

    /// The number `v` stands for in the readout's unit (steps: the step index); `None` where a
    /// special word replaces it.
    pub fn value(&self, v: u8) -> Option<f32> {
        let v = v.clamp(self.min, self.max);
        if self.special_at(v).is_some() {
            return None;
        }
        Some(self.format.value(v))
    }

    /// Lowest and highest number the knob reaches (special words left out).
    pub fn range(&self) -> (f32, f32) {
        self.values().filter_map(|v| self.value(v)).filter(|x| x.is_finite()).fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)))
    }

    /// The value whose number is nearest `x` (in the readout's unit): the exact inverse of
    /// [`ParamSpec::value`], clamped to the knob's range.
    pub fn value_for(&self, x: f32) -> u8 {
        self.values()
            .filter_map(|v| self.value(v).filter(|y| y.is_finite()).map(|y| (v, (y - x).abs())))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(self.default, |(v, _)| v)
    }

    /// The value for note value `div` at `bpm`, for a tempo-synced knob.
    pub fn synced_value(&self, div: &TempoDiv, bpm: f32) -> Option<u8> {
        match self.tempo? {
            TempoSync::Time => Some(self.value_for(div.ms(bpm))),
            TempoSync::Rate => Some(self.value_for(div.hz(bpm))),
        }
    }
}

/// A factory preset: a name and the four knobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Preset {
    pub name: &'static str,
    pub p: [u8; 4],
}

/// The panel a multi-band EQ model shows (firmware `eq_ext_band_count` / `is_mesa`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EqPanel {
    /// Four knobs (Bass / Mid / Treble / Presence), no band panel.
    ToneStack,
    Parametric3,
    Parametric5,
    Parametric10,
    /// 10 bands at the ISO octave centres ([`settings::ISO10_HZ`]), Q 1.414.
    Graphic10,
    /// 5 bands at the Mesa Mark centres ([`settings::MESA5_HZ`]), Q 1.414.
    Graphic5Mesa,
}

impl EqPanel {
    /// The panel the firmware runs with the 5-band flag (`EQ_FLAG_PARAM5`) set or not: it turns
    /// the 10-band parametric and the Mesa graphic into a 5-band parametric.
    pub fn with_param5(self, param5: bool) -> Self {
        match self {
            EqPanel::Parametric10 | EqPanel::Graphic5Mesa if param5 => EqPanel::Parametric5,
            p => p,
        }
    }

    /// The model offers the 5 / 10 band switch.
    pub fn offers_band_toggle(self) -> bool {
        self == EqPanel::Parametric10
    }

    pub fn bands(self) -> usize {
        match self {
            EqPanel::ToneStack => 0,
            EqPanel::Parametric3 => 3,
            EqPanel::Parametric5 | EqPanel::Graphic5Mesa => 5,
            EqPanel::Parametric10 | EqPanel::Graphic10 => 10,
        }
    }

    /// Fixed band centres of a graphic EQ (Hz).
    pub fn fixed_hz(self) -> Option<&'static [f32]> {
        match self {
            EqPanel::Graphic10 => Some(&settings::ISO10_HZ),
            EqPanel::Graphic5Mesa => Some(&settings::MESA5_HZ),
            _ => None,
        }
    }
}

/// Controls a model's card shows besides its knobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum UiExtra {
    /// Gate key source: block input or the clean guitar input (`TONE_FLAG_GATE_SC`).
    GateSidechain,
    /// Compressor gain and In / Out meters.
    CompMeters,
    /// EQ Low / High Cut with slopes ([`settings::EQ_LOW_CUT`]).
    EqCuts,
    /// Drop Tune: one-semitone up / down / standard buttons.
    DropTuneSteps,
    /// Audio Freeze trigger button; `momentary`: the pad sounds only while it is held (else a
    /// press freezes and the next one lets go).
    FreezeTrigger { momentary: bool },
    /// Load a NAM capture.
    NamLoader,
    /// Load a custom impulse response.
    IrLoader,
    /// The 4-Tap delay's per-tap editor (time, level, pan, feedback share), stored in
    /// [`crate::chain::ChainBlock::mtap`].
    FourTap,
    /// The Twin Echo's Mod Rate, Saturation and Spacing ([`settings::TWIN_RATE`],
    /// [`settings::TWIN_SATURATION`], [`crate::dsp::twin::SPACINGS`]), stored in
    /// [`crate::chain::ChainBlock::twin`].
    TwinEcho,
    /// Slopes of the cab's Low / High Cut (knobs p0 / p1), stored in the mic setup's flags
    /// ([`crate::dsp::cab::CabMic::lo_slope`]).
    CabCutSlopes,
    /// The Shimmer Plate's interval (+1 octave, +5th, both, -1 octave), stored in
    /// [`crate::block::ToneCfg::rev_ext`] ([`crate::block::SHIMMER_INTERVALS`]).
    ShimmerInterval,
}

/// What a model's card shows besides its four knobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Extras {
    /// Kill Dry switch (`TONE_FLAG_KILL_DRY`).
    pub kill_dry: bool,
    /// Wet Low / High Cut ([`settings::WET_LOW_CUT`]).
    pub wet_cuts: bool,
    pub eq_panel: Option<EqPanel>,
    /// Built-in cab with the dual-mic studio ([`MICS`], [`settings::MIC_POS`] ...).
    pub cab_mics: bool,
    pub ui: &'static [UiExtra],
}

impl Extras {
    pub const NONE: Extras = Extras { kill_dry: false, wet_cuts: false, eq_panel: None, cab_mics: false, ui: &[] };
}

/// One sub-model of a family.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ModelSpec {
    /// Stable id, `"<family key>.<name>"`; never renumbered or reused.
    pub id: &'static str,
    pub family: Family,
    /// Sub-model number (amps and cabs: the model number).
    pub sub: u8,
    /// Name in model lists.
    pub name: &'static str,
    /// Name on tight block tiles (at most 14 characters).
    pub short: &'static str,
    /// One line on what it is and how it feels.
    pub blurb: &'static str,
    /// Heading it is listed under in long model lists.
    pub group: Option<&'static str>,
    pub params: [ParamSpec; 4],
    pub extras: Extras,
    pub presets: &'static [Preset],
    /// Models of a family with the same circuit share what their knobs mean, so a model switch
    /// keeps the knobs; another circuit loads its own defaults ([`knobs_carry_over`]). 0 for
    /// every family whose models all share their knobs.
    pub circuit: u8,
}

impl ModelSpec {
    pub const fn new(family: Family, sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> Self {
        Self { id, family, sub, name, short, blurb, group: None, params, extras: Extras::NONE, presets: &[], circuit: 0 }
    }
    pub const fn circuit(mut self, c: u8) -> Self {
        self.circuit = c;
        self
    }
    pub const fn group(mut self, g: &'static str) -> Self {
        self.group = Some(g);
        self
    }
    pub const fn defaults(mut self, d: [u8; 4]) -> Self {
        let mut i = 0;
        while i < 4 {
            self.params[i].default = d[i];
            i += 1;
        }
        self
    }
    pub const fn extras(mut self, e: Extras) -> Self {
        self.extras = e;
        self
    }
    pub const fn presets(mut self, p: &'static [Preset]) -> Self {
        self.presets = p;
        self
    }

    /// The four knobs' defaults.
    pub fn default_params(&self) -> [u8; 4] {
        self.params.map(|p| p.default)
    }

    /// A block of this model at its defaults (what double-click resets to).
    pub fn default_block(&self) -> FxBlock {
        FxBlock::new(self.sub, self.default_params())
    }

    /// The knob that follows the tempo, if any.
    pub fn tempo_param(&self) -> Option<usize> {
        self.params.iter().position(|p| p.tempo.is_some())
    }

    /// Readout of knob `pidx` at `v`.
    pub fn format(&self, pidx: usize, v: u8) -> String {
        self.params.get(pidx).map(|p| p.format(v)).unwrap_or_default()
    }
}

/// What the firmware plays for a sub-model it has no case for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Fallback {
    /// Nothing: the block passes audio through untouched (or there is no such sub-model).
    None,
    /// This sub-model's code.
    Sub(u8),
    /// Only the lowest bit counts (`sub & 1`).
    Parity,
}

/// One family: its models and the rules that hold for all of them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FamilySpec {
    pub family: Family,
    /// Name in the effect type menu.
    pub name: &'static str,
    /// The model a new block of this family starts on.
    pub default_sub: u8,
    /// The knob that is the block's mix: turning it up from 0 switches the block on, to 0 off
    /// (firmware `fx_param_is_mix`).
    pub mix_param: Option<u8>,
    pub fallback: Fallback,
    pub models: &'static [ModelSpec],
}

impl FamilySpec {
    /// The label in front of the family's model picker ("Circuit:", "Voicing:" ...).
    pub fn picker(&self) -> &'static str {
        // By key, so a family added later falls back to "Model:" rather than failing to build.
        match self.family.key() {
            "gate" | "freeze" => "Mode:",
            "feedback" => "Harmonic:",
            "drive" | "drive2" | "comp" => "Circuit:",
            "eq" => "Voicing:",
            "acoustic" => "Body:",
            "delay" => "Mode:",
            "amp" => "Amp Model:",
            "cab" => "Speaker Cabinet:",
            "nam" => "Engine:",
            "filter" | "mod" | "mod2" | "pitch" | "reverb" => "Type:",
            _ => "Model:",
        }
    }

    /// The pedal's category code for this family (`FXCAT_*`), `None` for the fixed-slot blocks.
    pub fn code(&self) -> Option<u8> {
        self.family.fx_cat()
    }

    /// The model a new block starts on.
    pub fn default_model(&self) -> &'static ModelSpec {
        spec(self.family, self.default_sub).expect("default sub-model has a spec")
    }

    /// The model with sub-model number `sub` (exact).
    pub fn model(&self, sub: u8) -> Option<&'static ModelSpec> {
        self.models.iter().find(|m| m.sub == sub)
    }
}

/// Every family, in [`Family::ALL`] order.
pub fn families() -> &'static [FamilySpec] {
    &models::FAMILIES
}

pub fn family(f: Family) -> &'static FamilySpec {
    models::FAMILIES.iter().find(|s| s.family == f).expect("every family has a spec")
}

/// Every model of every family.
pub fn models() -> impl Iterator<Item = &'static ModelSpec> {
    models::FAMILIES.iter().flat_map(|f| f.models.iter())
}

/// Ids that no longer name a model, and the model a saved block with one loads as. An id is
/// never given to another model, so a retired one keeps meaning its successor.
pub const RETIRED: &[(&str, &str)] = &[
    // Stereo Delay sub 7 was the firmware's unnamed plain path; fw v1.3.53 made it Reverse.
    ("delay.plain", "delay.digital"),
];

/// The model with this id (a retired id: its successor).
pub fn model(id: &str) -> Option<&'static ModelSpec> {
    let id = RETIRED.iter().find(|(old, _)| *old == id).map_or(id, |(_, new)| *new);
    models().find(|m| m.id == id)
}

/// Family and sub-model of the model with this id: the engine's model resolver
/// (`EngineHandle::set_chain(&chain, &catalog::locate)`).
pub fn locate(id: &str) -> Option<(Family, u8)> {
    model(id).map(|m| (m.family, m.sub))
}

/// A block switched from model `from` to model `to` keeps its knobs: same family and same
/// circuit (Boost / Fuzz: RC Booster <-> Fuzz Face loads the other circuit's defaults, Germanium
/// <-> Silicon keeps them). Ids the catalogue doesn't know compare by family prefix only.
pub fn knobs_carry_over(from: &str, to: &str) -> bool {
    match (model(from), model(to)) {
        (Some(a), Some(b)) => a.family == b.family && a.circuit == b.circuit,
        _ => from.split('.').next() == to.split('.').next(),
    }
}

/// The model with exactly this family and sub-model number.
pub fn spec(f: Family, sub: u8) -> Option<&'static ModelSpec> {
    let fam = models::FAMILIES.iter().find(|s| s.family == f)?;
    fam.models.iter().find(|m| m.sub == sub)
}

/// The model the firmware actually plays for `sub` in family `f`, and whether that is `sub`'s
/// own (false: the firmware falls back to another model's code). `None` when it plays nothing
/// (an amp model number past the last one passes audio through).
///
/// Assignable families see only the low 3 bits of a sub-model that has no spec of its own, as the
/// firmware does.
pub fn resolve(f: Family, sub: u8) -> Option<(&'static ModelSpec, bool)> {
    let fam = family(f);
    let sub = if f.fx_cat().is_some() && fam.model(sub).is_none() { sub & 7 } else { sub };
    if let Some(m) = fam.model(sub) {
        return Some((m, true));
    }
    let to = match fam.fallback {
        Fallback::None => return None,
        Fallback::Sub(s) => s,
        Fallback::Parity => sub & 1,
    };
    fam.model(to).map(|m| (m, false))
}
