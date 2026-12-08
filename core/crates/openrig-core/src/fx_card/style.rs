//! Each effect family's colour and overline, shared by the cards and the flow tiles so a block
//! looks the same in both.

use crate::theme;
use eframe::egui::Color32;
use openrig_fx::catalog::{self, Family};

/// How a family's blocks look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilyStyle {
    /// Small caps over a card's title ("DYNAMICS", "MOD 1").
    pub overline: &'static str,
    /// Colour bar, ON text, selection outline, tile colour.
    pub color: Color32,
}

impl FamilyStyle {
    /// A block whose family this build doesn't know.
    pub const UNKNOWN: FamilyStyle = FamilyStyle { overline: "FX", color: theme::MUTED };
}

const fn s(overline: &'static str, r: u8, g: u8, b: u8) -> FamilyStyle {
    FamilyStyle { overline, color: Color32::from_rgb(r, g, b) }
}

/// The look of family `f`.
pub fn style(f: Family) -> FamilyStyle {
    // By key, so a family added to the catalogue later gets the neutral look instead of
    // failing to build.
    match f.key() {
        "gate" | "comp" => s("DYNAMICS", 220, 175, 70),
        "pitch" => s("PITCH", 235, 115, 195),
        "filter" => s("FILTER", 135, 215, 95),
        "drive" => s("DRIVE", 235, 110, 65),
        "drive2" => s("BOOST", 240, 150, 60),
        "amp" => s("AMP", 225, 85, 85),
        "nam" => s("NAM", 245, 130, 75),
        "cab" => s("CAB / MIC", 230, 155, 75),
        "eq" => s("EQ", 95, 195, 130),
        "mod" => s("MOD 1", 90, 165, 245),
        "mod2" => s("MOD 2", 80, 210, 245),
        "delay" => s("DELAY", 70, 205, 195),
        "reverb" => s("REVERB", 175, 125, 245),
        "acoustic" => s("ACOUSTIC", 196, 164, 108),
        "freeze" => s("FREEZE", 100, 210, 255),
        "feedback" => s("FEEDBACK", 240, 90, 90),
        _ => FamilyStyle::UNKNOWN,
    }
}

/// The family's name ("Stereo Delay"), as the type picker and the card title show it.
pub fn title(f: Family) -> &'static str {
    catalog::family(f).name
}
