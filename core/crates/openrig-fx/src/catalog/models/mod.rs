//! The model data, one file per family, and the small builders they share.

mod acoustic;
mod amp;
mod cab;
mod comp;
mod delay;
mod drive;
mod drive2;
mod eq;
mod feedback;
mod filter;
mod freeze;
mod gate;
mod mod1;
mod mod2;
mod nam;
mod pitch;
mod reverb;

pub use cab::{MicSpec, MICS};

use super::format::{Curve, Dec, Format, Map, Pow2, Special, Unit};
use super::{FamilySpec, ParamSpec, Preset};

/// Every family, in [`super::Family::ALL`] order.
pub(super) static FAMILIES: [FamilySpec; 17] = [
    gate::FAMILY,
    comp::FAMILY,
    drive::FAMILY,
    drive2::FAMILY,
    feedback::FAMILY,
    eq::FAMILY,
    filter::FAMILY,
    mod1::FAMILY,
    mod2::FAMILY,
    pitch::FAMILY,
    delay::FAMILY,
    reverb::FAMILY,
    acoustic::FAMILY,
    freeze::FAMILY,
    amp::FAMILY,
    cab::FAMILY,
    nam::FAMILY,
];

/// `lo + v * span / 127`.
const fn lin(lo: f32, span: f32) -> Curve {
    Curve::Lin { lo, step: span / 127.0 }
}

/// `curve(v)` printed in `unit`.
const fn num(curve: Curve, unit: Unit) -> Format {
    Format::Num { curve, map: Map::Id, unit, dec: Dec::Auto }
}

/// `map(curve(v))` printed in `unit`.
const fn mapped(curve: Curve, map: Map, unit: Unit) -> Format {
    Format::Num { curve, map, unit, dec: Dec::Auto }
}

/// A linear gain `curve(v)` shown in dB.
const fn db_of(curve: Curve, unit: Unit) -> Format {
    mapped(curve, Map::Db, unit)
}

/// A one-pole low-pass coefficient `curve(v)` shown as its cut-off.
const fn hz_of(curve: Curve) -> Format {
    mapped(curve, Map::OnePoleHz, Unit::Hz)
}

/// `lo + v * span / 127` per cent.
const fn pct(lo: f32, span: f32) -> Format {
    num(lin(lo, span), Unit::Percent)
}

/// Named steps `names[(v * (n - 1) + 63) / 127]`, evenly spread over the knob.
const fn steps(names: &'static [&'static str]) -> Format {
    let n = names.len() as u16 - 1;
    Format::Steps { index: Curve::Index { mul: n, add: 63, div: 127, max: n as u8, lo: 0 }, names }
}

/// An abstract knob: 0..100 %.
const KNOB: Format = pct(0.0, 100.0);

const fn p(label: &'static str, short: &'static str, format: Format) -> ParamSpec {
    ParamSpec::new(label, short, format)
}

const fn knob(label: &'static str, short: &'static str) -> ParamSpec {
    ParamSpec::new(label, short, KNOB)
}

/// A knob the model ignores.
const fn unused() -> ParamSpec {
    ParamSpec::new("Unused", "-", KNOB).hidden()
}

const fn preset(name: &'static str, p: [u8; 4]) -> Preset {
    Preset { name, p }
}

/// 0 is silence.
const MUTE: &[Special] = &[Special::at(0, "Mute")];
