//! Output modes (firmware v1.3.51, tracker #157): what goes to the computer over USB and what plays
//! on the headphones / line out. Each preset, per output, follows one shared Global value or keeps
//! its own mode. Mirrors the firmware's `fw/out_route.h` byte for byte; both are tested on the
//! user's three-preset example.
//!
//! A preset's `route_mode` byte: bit 7 = this format (an older preset is 0 stereo wet, 1 L wet /
//! R dry), bits 0-1 USB own mode, bits 2-3 Headphones own mode, bit 4 USB Per preset, bit 5
//! Headphones Per preset. On the SysEx wire the format bit is bit 6 (7-bit data bytes).

/// First firmware with output modes (SET_PARAM 37..41).
pub const OUT_MODES_FW: (u8, u8, u8) = (1, 3, 51);
/// First firmware with global Output Limiter (SET_PARAM 42..43, GitHub #46).
pub const OUT_LIMITER_FW: (u8, u8, u8) = (1, 3, 60);
/// First firmware with per-preset OUTPUT block 180 deg Phase Invert (SET_PARAM 47).
pub const OUT_PHASE_FW: (u8, u8, u8) = (1, 4, 37);
/// First firmware with global TRS Balanced Mono output (SET_PARAM 48, GitHub #202).
pub const OUT_BAL_MONO_FW: (u8, u8, u8) = (1, 4, 43);
/// First firmware with separate global L/R analog output levels (SET_PARAM 49..51, GitHub #197).
pub const OUT_LR_LEVELS_FW: (u8, u8, u8) = (1, 4, 45);

pub const PARAM_OUT_USB: u8 = 37;
pub const PARAM_OUT_HP: u8 = 38;
pub const PARAM_OUT_USB_OWN: u8 = 39;
pub const PARAM_OUT_HP_OWN: u8 = 40;
pub const PARAM_HP_MIX: u8 = 41;
pub const PARAM_OUT_LIM_EN: u8 = 42;
pub const PARAM_OUT_LIM_CEIL: u8 = 43;
pub const PARAM_OUT_PHASE: u8 = 47;
pub const PARAM_OUT_BAL_MONO: u8 = 48;
pub const PARAM_OUT_LR_SPLIT: u8 = 49;
pub const PARAM_OUT_LEVEL_L: u8 = 50;
pub const PARAM_OUT_LEVEL_R: u8 = 51;
/// Unity gain (0.0 dB) CC for `PARAM_OUT_LEVEL_L` and `PARAM_OUT_LEVEL_R`.
pub const OUT_LR_UNITY_CC: u8 = 96;
/// Default Output Limiter ceiling: CC 117 = -1.0 dBFS.
pub const DEFAULT_OUT_LIM_CEIL_CC: u8 = 117;

/// Converts `PARAM_OUT_LIM_CEIL` (0..=127) to dBFS (-12.7..=0.0 dB in 0.1 dB steps).
pub fn out_lim_ceil_db(cc: u8) -> f32 {
    -((127u8.saturating_sub(cc.min(127))) as f32) * 0.1
}

/// Converts `PARAM_OUT_LEVEL_L` / `PARAM_OUT_LEVEL_R` (0..=127) to dB:
/// `0` = `None` (Mute), `1..=95` = `-36.0..0.0 dB`, `96` = `0.0 dB`, `97..=127` = `0.0..+6.0 dB`.
/// Mirrors `fw/out_route.h` `out_lr_cc_to_gain`.
pub fn out_lr_cc_to_db(cc: u8) -> Option<f32> {
    let cc = cc & 0x7F;
    if cc == 0 {
        return None;
    }
    if cc == OUT_LR_UNITY_CC {
        return Some(0.0);
    }
    if cc < OUT_LR_UNITY_CC {
        Some(-36.0 * (1.0 - f32::from(cc) / f32::from(OUT_LR_UNITY_CC)))
    } else {
        Some(6.0 * (f32::from(cc - OUT_LR_UNITY_CC) / 31.0))
    }
}

/// Formats `PARAM_OUT_LEVEL_L` / `PARAM_OUT_LEVEL_R` for display ("Mute", "0.0 dB", "-12.0 dB", "+3.1 dB").
pub fn format_out_lr_db(cc: u8) -> String {
    match out_lr_cc_to_db(cc) {
        None => "Mute".to_string(),
        Some(db) if db.abs() < 0.05 => "0.0 dB".to_string(),
        Some(db) => format!("{db:+.1} dB"),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Usb,
    Headphones,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OutMode {
    StereoAmp = 0,
    AmpLeftDryRight = 1,
    StereoDry = 2,
    Off = 3,
}

impl OutMode {
    pub fn from_u8(v: u8) -> OutMode {
        match v & 3 {
            1 => OutMode::AmpLeftDryRight,
            2 => OutMode::StereoDry,
            3 => OutMode::Off,
            _ => OutMode::StereoAmp,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            // Wet = your rig (amp, cab, effects); dry = the clean guitar (DI). Gear Forum, v1.5.12.
            OutMode::StereoAmp => "Stereo wet",
            OutMode::AmpLeftDryRight => "L wet · R dry",
            OutMode::StereoDry => "Stereo dry",
            OutMode::Off => "None",
        }
    }
    pub fn hint(self, out: Output) -> &'static str {
        match (self, out) {
            (OutMode::StereoAmp, _) => "Wet: your full rig (amp, cab and effects) on both sides",
            (OutMode::AmpLeftDryRight, Output::Usb) => "Left: your rig (wet). Right: the clean guitar (DI, dry), to re-amp or use plugins later",
            (OutMode::AmpLeftDryRight, Output::Headphones) => "Left: your rig (wet). Right: the clean guitar (DI, dry)",
            (OutMode::StereoDry, Output::Usb) => "The clean guitar (DI) on both sides, for amp plugins in your DAW",
            (OutMode::StereoDry, Output::Headphones) => "The clean guitar (DI) on both sides",
            (OutMode::Off, Output::Usb) => "Nothing from the pedal goes to the computer",
            (OutMode::Off, Output::Headphones) => "The pedal's own sound off (\"direct monitoring off\"): hear only what the computer plays back",
        }
    }
    /// What each output offers (both: all four, v1.3.51).
    pub fn choices(_out: Output) -> &'static [OutMode] {
        &[OutMode::StereoAmp, OutMode::AmpLeftDryRight, OutMode::StereoDry, OutMode::Off]
    }
}

const NEW: u8 = 0x80;
const USB_OWN: u8 = 0x10;
const HP_OWN: u8 = 0x20;

fn flag(out: Output) -> u8 {
    match out {
        Output::Usb => USB_OWN,
        Output::Headphones => HP_OWN,
    }
}

/// Any stored byte (old or new, wire or memory form) in the memory form.
pub fn norm(b: u8) -> u8 {
    if b & NEW != 0 {
        b & 0xBF
    } else if b & 0x40 != 0 {
        NEW | (b & 0x3F)
    } else if b == 1 {
        NEW | USB_OWN | HP_OWN | 1 | (1 << 2)
    } else {
        NEW
    }
}

pub fn is_own(b: u8, out: Output) -> bool {
    norm(b) & flag(out) != 0
}

pub fn own(b: u8, out: Output) -> OutMode {
    let b = norm(b);
    match out {
        Output::Usb => OutMode::from_u8(b),
        Output::Headphones => OutMode::from_u8(b >> 2),
    }
}

pub fn effective(b: u8, out: Output, global: OutMode) -> OutMode {
    if is_own(b, out) { own(b, out) } else { global }
}

fn put_own(b: u8, out: Output, m: OutMode) -> u8 {
    let b = norm(b);
    let m = m as u8;
    match out {
        Output::Usb => (b & !3) | m,
        Output::Headphones => (b & !0x0C) | (m << 2),
    }
}

/// The mode picked while this preset plays: its own when Per preset, else the shared Global value.
pub fn set_mode(b: u8, out: Output, m: OutMode, global: &mut OutMode) -> u8 {
    let b = norm(b);
    if is_own(b, out) {
        put_own(b, out, m)
    } else {
        *global = m;
        b
    }
}

/// Per preset on starts from what plays now (the Global value); off follows Global from now on.
pub fn set_own(b: u8, out: Output, on: bool, global: OutMode) -> u8 {
    let b = norm(b);
    if on {
        let b = if b & flag(out) == 0 { put_own(b, out, global) } else { b };
        b | flag(out)
    } else {
        b & !flag(out)
    }
}

/// The 7-bit SysEx form of a preset's byte.
pub fn to_wire7(b: u8) -> u8 {
    (norm(b) & 0x3F) | 0x40
}

/// Old SET_PARAM 20 value 0 / 64 (legacy 0 / 1): sets both outputs by the same rule as a pick.
pub fn set_legacy(b: u8, legacy: u8, usb_g: &mut OutMode, hp_g: &mut OutMode) -> u8 {
    let m = if legacy == 1 { OutMode::AmpLeftDryRight } else { OutMode::StereoAmp };
    let b = set_mode(b, Output::Usb, m, usb_g);
    set_mode(b, Output::Headphones, m, hp_g)
}

/// What an older firmware (one route for both outputs) is given for a preset's byte: 1 = L wet /
/// R dry when the headphones play that as the preset's own mode, else 0 (stereo wet).
pub fn legacy_route(b: u8) -> u8 {
    u8::from(is_own(b, Output::Headphones) && own(b, Output::Headphones) == OutMode::AmpLeftDryRight)
}

/// The byte a slot write (SysEx 0x35) carries for the connected firmware.
pub fn slot_wire(b: u8, out_modes_fw: bool) -> u8 {
    if out_modes_fw { to_wire7(b) } else { legacy_route(b) }
}

/// SET_PARAM messages that make the pedal's live preset play `b`'s output modes without touching
/// the Global values: per output the Per preset flag, then (when Per preset) its own mode.
/// Older firmware gets the one legacy route (SET_PARAM 20).
pub fn live_params(b: u8, out_modes_fw: bool) -> Vec<(u8, u8)> {
    if !out_modes_fw {
        return vec![(20, if legacy_route(b) == 1 { 64 } else { 0 })];
    }
    let mut v = Vec::with_capacity(4);
    for (out, p_own, p_mode) in [(Output::Usb, PARAM_OUT_USB_OWN, PARAM_OUT_USB), (Output::Headphones, PARAM_OUT_HP_OWN, PARAM_OUT_HP)] {
        let on = is_own(b, out);
        v.push((p_own, if on { 127 } else { 0 }));
        if on {
            v.push((p_mode, own(b, out) as u8));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutMode::*;
    use Output::*;

    #[test]
    fn old_presets_sound_as_before() {
        assert!(!is_own(0, Headphones) && effective(0, Headphones, StereoAmp) == StereoAmp);
        assert_eq!(effective(1, Usb, StereoDry), AmpLeftDryRight);
        assert_eq!(effective(1, Headphones, Off), AmpLeftDryRight);
        assert_eq!(norm(to_wire7(1)), norm(1));
        assert_eq!(to_wire7(0), 0x40);
    }

    #[test]
    fn the_users_three_preset_example() {
        let mut g = StereoAmp;
        let (mut p1, mut p2) = (norm(0), norm(0));
        let mut p3 = set_own(norm(0), Headphones, true, g);
        p3 = set_mode(p3, Headphones, StereoDry, &mut g);
        p1 = set_mode(p1, Headphones, Off, &mut g);
        assert_eq!((effective(p1, Headphones, g), effective(p2, Headphones, g), effective(p3, Headphones, g)), (Off, Off, StereoDry));
        p3 = set_mode(p3, Headphones, AmpLeftDryRight, &mut g);
        assert_eq!((g, effective(p3, Headphones, g)), (Off, AmpLeftDryRight));
        p3 = set_own(p3, Headphones, false, g);
        assert_eq!(effective(p3, Headphones, g), Off);
        p2 = set_mode(p2, Headphones, StereoDry, &mut g);
        assert_eq!((effective(p1, Headphones, g), effective(p3, Headphones, g)), (StereoDry, StereoDry));
        assert_eq!(effective(p3, Usb, StereoAmp), StereoAmp);
        let _ = p2;
    }

    #[test]
    fn live_params_never_touch_the_global_values() {
        let mut g = StereoDry;
        let b = set_own(norm(0), Headphones, true, StereoAmp);
        let b = set_mode(b, Headphones, Off, &mut g);
        assert_eq!(live_params(b, true), vec![(39, 0), (40, 127), (38, 3)]);
        assert_eq!(live_params(0, true), vec![(39, 0), (40, 0)]);
        assert_eq!(live_params(1, false), vec![(20, 64)]);
        assert_eq!(live_params(b, false), vec![(20, 0)]);
        assert_eq!((slot_wire(1, false), slot_wire(0, true)), (1, 0x40));
        let (mut ug, mut hg) = (StereoAmp, StereoAmp);
        assert_eq!(set_legacy(norm(0), 1, &mut ug, &mut hg), norm(0));
        assert_eq!((ug, hg), (AmpLeftDryRight, AmpLeftDryRight));
    }

    #[test]
    fn usb_can_be_off_and_per_preset_keeps_its_mode() {
        let mut g = StereoAmp;
        let _ = set_mode(norm(0), Usb, Off, &mut g);
        assert_eq!(g, Off);
        assert_eq!(OutMode::choices(Usb).len(), 4);
        assert_eq!(Off.label(), "None");
        let b = set_own(norm(0), Usb, true, StereoDry);
        let b = set_mode(b, Usb, AmpLeftDryRight, &mut g);
        assert_eq!(own(set_own(b, Usb, true, StereoDry), Usb), AmpLeftDryRight);
    }

    #[test]
    fn separate_lr_levels_db_and_formatting() {
        assert_eq!(out_lr_cc_to_db(0), None);
        assert_eq!(out_lr_cc_to_db(OUT_LR_UNITY_CC), Some(0.0));
        assert!((out_lr_cc_to_db(48).unwrap() - (-18.0)).abs() < 1e-4);
        assert!((out_lr_cc_to_db(64).unwrap() - (-12.0)).abs() < 1e-4);
        assert!((out_lr_cc_to_db(127).unwrap() - 6.0).abs() < 1e-4);
        let mut prev = f32::NEG_INFINITY;
        for cc in 1..=127u8 {
            let db = out_lr_cc_to_db(cc).unwrap();
            assert!(db > prev, "non-monotonic at cc={cc}");
            prev = db;
        }
        assert_eq!(format_out_lr_db(0), "Mute");
        assert_eq!(format_out_lr_db(96), "0.0 dB");
        assert_eq!(format_out_lr_db(64), "-12.0 dB");
        assert_eq!(format_out_lr_db(112), "+3.1 dB");
        assert_eq!(format_out_lr_db(127), "+6.0 dB");
    }
}
