//! NAM Capture (`run_nam_block`): a neural amp / pedal capture loaded by the user.
//! p0 = Input (`input_gain_curve`, 0.25 .. 4), p1 = Output (`p1 * 2 / 127`), p2 = Mix,
//! p3 = Align Delay (fine phase alignment up to 5 ms, then 5.7 .. 40 ms doubling).

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};

const MODELS: [ModelSpec; 1] = [ModelSpec::new(
    Family::Nam,
    0,
    "nam.capture",
    "NAM A2-Lite Capture (.nam / .namb)",
    "NAM Capture",
    "Your own neural capture of an amp, pedal or full rig.",
    [
        p("Input", "Input", db_of(Curve::InputGain, Unit::SignedDb)),
        p("Output", "Output", db_of(lin(0.0, 2.0), Unit::SignedDb)).special(MUTE),
        knob("Mix", "Mix"),
        p("Align Delay", "Align", num(Curve::NamAlign, Unit::Ms)),
    ],
)
.defaults([64, 64, 127, 0])
.extras(Extras { ui: &[UiExtra::NamLoader], ..Extras::NONE })];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Nam, name: "NAM Capture", default_sub: 0, mix_param: None, fallback: Fallback::None, models: &MODELS };
