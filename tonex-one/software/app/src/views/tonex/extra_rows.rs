//! The rows of an effect card for a block's settings besides its type's four knobs: Output Level, the wet
//! cuts, and what a type adds of its own ([`pod_midi::tonex_extras`]). Each one offers its MIDI menu on a
//! right-click and shows what it is mapped to, as the knobs' rows do.

use super::{apply_wheel_u8_distinct, chip_value};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use crate::views::{midi_menu, unsaved};
use eframe::egui::{self, RichText};
use openrig_core::views::eq_panel::ControlPart;
use openrig_core::{adaptive, rig};
use openrig_fx::dsp::twin::SPACINGS;
use pod_midi::map::Target;
use pod_midi::tonex_extras::{self, Extra, EXTRA_DUCKING, EXTRA_HIGH_CUT, EXTRA_INTERVAL, EXTRA_LOW_CUT, EXTRA_MOTION, EXTRA_OUTPUT_LEVEL, OUTPUT_LEVEL};
use std::ops::RangeInclusive;

const LABEL_W: f32 = 128.0;

/// One slider of such a setting.
struct ExtraRow<'a> {
    block: usize,
    /// Which one ([`pod_midi::tonex_extras`]).
    idx: u8,
    label: &'a str,
    tip: &'a str,
    /// The pedal's firmware has it (else `tip` says which one does).
    enabled: bool,
    range: RangeInclusive<u8>,
    /// Where a double-click goes.
    default: u8,
}

impl ExtraRow<'_> {
    fn target(&self) -> Target {
        Target::TonexFxExtra { block: self.block, idx: self.idx }
    }

    /// Shows it at `val` (`saved`: the saved preset's value where that differs) and returns the value the user
    /// moved it to.
    fn show(&self, ui: &mut egui::Ui, val: u8, saved: Option<u8>, fmt: &dyn Fn(u8) -> String, out: &mut Vec<Intent>) -> Option<u8> {
        let mut v = val;
        let changed = if ui.available_width() < 430.0 {
            ui.vertical(|ui| {
                let mut typed = false;
                let label = ui
                    .horizontal(|ui| {
                        let label = self.label(ui, (ui.available_width() - 80.0).clamp(72.0, LABEL_W), saved, fmt);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| typed = self.value(ui, &mut v, fmt));
                        label
                    })
                    .inner;
                let slider = ui
                    .scope(|ui| {
                        ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                        self.slider(ui, &mut v, saved, fmt)
                    })
                    .inner;
                self.menus([&slider, &label], out);
                typed || rig::slider_change_is_primary(ui, &slider)
            })
            .inner
        } else {
            adaptive::row(ui, |ui| {
                let label = rig::unsaved::setting_label(ui, LABEL_W, self.label, 12.0, saved.map(fmt).as_deref());
                let slider = self.slider(ui, &mut v, saved, fmt);
                let typed = self.value(ui, &mut v, fmt);
                midi_menu::badge_published(ui, &self.target());
                self.menus([&slider, &label], out);
                typed || rig::slider_change_is_primary(ui, &slider)
            })
            .inner
        };
        (self.enabled && changed && v != val).then_some(v)
    }

    /// The name with its MIDI badge beside it (narrow layout: the value has the rest of the line).
    fn label(&self, ui: &mut egui::Ui, width: f32, saved: Option<u8>, fmt: &dyn Fn(u8) -> String) -> egui::Response {
        let r = rig::unsaved::setting_label(ui, width, self.label, 12.0, saved.map(fmt).as_deref());
        midi_menu::badge_published(ui, &self.target());
        r
    }

    fn slider(&self, ui: &mut egui::Ui, v: &mut u8, saved: Option<u8>, fmt: &dyn Fn(u8) -> String) -> egui::Response {
        let before = *v;
        ui.add_enabled_ui(self.enabled, |ui| {
            let mut r = ui.add(rig::primary_slider(ui, v, self.range.clone()).show_value(false)).on_hover_text(self.tip);
            if !self.enabled {
                return r.on_disabled_hover_text(self.tip);
            }
            if let Some(sv) = saved {
                let span = f32::from(self.range.end() - self.range.start());
                rig::unsaved::saved_tick(ui, &r, f32::from(sv.saturating_sub(*self.range.start())) / span);
            }
            rig::reset_on_double_click(ui, &mut r, v, self.default);
            apply_wheel_u8_distinct(ui, &mut r, v, self.range.clone(), fmt);
            if r.changed() && !rig::slider_change_is_primary(ui, &r) {
                *v = before;
            }
            r
        })
        .inner
    }

    /// The readout; `true` when a value was typed in.
    fn value(&self, ui: &mut egui::Ui, v: &mut u8, fmt: &dyn Fn(u8) -> String) -> bool {
        let text = |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED);
        if !self.enabled {
            ui.label(text(fmt(*v)));
            return false;
        }
        rig::typable_u8(ui, ("fx_extra", self.block, self.idx), 64.0, v, self.range.clone(), fmt, text)
    }

    fn menus(&self, on: [&egui::Response; 2], out: &mut Vec<Intent>) {
        if self.enabled {
            for resp in on {
                midi_menu::attach_with_published(resp, self.target(), out, |_, _| {});
            }
        }
    }
}

/// A list setting: its name and a chip per choice; the MIDI menu is on all of them.
struct ExtraChips<'a> {
    block: usize,
    idx: u8,
    label: &'a str,
    enabled: bool,
}

impl ExtraChips<'_> {
    /// `choices`: value, name, hover text. Returns the one picked.
    fn show(&self, ui: &mut egui::Ui, val: u8, saved: Option<&str>, choices: &[(u8, &str, &str)], out: &mut Vec<Intent>) -> Option<u8> {
        let target = Target::TonexFxExtra { block: self.block, idx: self.idx };
        let mut cur = val;
        let mut chips = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
            ui.add_enabled_ui(self.enabled, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for &(v, text, tip) in choices {
                        let r = chip_value(ui, &mut cur, v, text, theme::CYAN).on_hover_text(tip);
                        if self.enabled {
                            midi_menu::attach_with_published(&r, target.clone(), out, |_, _| {});
                        } else {
                            r.on_disabled_hover_text(tip);
                        }
                    }
                });
            });
        };
        let label = |ui: &mut egui::Ui, out: &mut Vec<Intent>| {
            let r = rig::unsaved::setting_label(ui, LABEL_W, self.label, 12.0, saved);
            midi_menu::badge_published(ui, &target);
            if self.enabled {
                midi_menu::attach_with_published(&r, target.clone(), out, |_, _| {});
            }
        };
        if ui.available_width() < 380.0 {
            ui.vertical(|ui| {
                ui.horizontal(|ui| label(ui, out));
                chips(ui, out);
            });
        } else {
            adaptive::row(ui, |ui| {
                label(ui, out);
                chips(ui, out);
            });
        }
        (cur != val).then_some(cur)
    }
}

const NEEDS_V140: &str = "Requires OpenRig firmware v1.4.0+ on the pedal.";

pub(super) fn v16_out_vol_row(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, out: &mut Vec<Intent>) {
    let enabled = tonex.supports_v16();
    let row = ExtraRow {
        block: blk,
        idx: OUTPUT_LEVEL.idx,
        label: OUTPUT_LEVEL.name,
        tip: if enabled { "Per-block output level trim (-18..+12 dB, default 0 dB)" } else { NEEDS_V140 },
        enabled,
        range: OUTPUT_LEVEL.range.first()..=127,
        default: OUTPUT_LEVEL.default,
    };
    let val = OUTPUT_LEVEL.plays(tonex.v16_extras.fx_out_vol[blk]);
    let saved = unsaved::saved_v16_out_vol(ui.ctx(), blk, val);
    if let Some(v) = row.show(ui, val, saved, &|v| format!("{:+.1} dB", pod_midi::tonex::fx_out_vol_to_db(v)), out) {
        let vol = if v == OUTPUT_LEVEL.default && tonex.baseline_v16_out_vol_is_zero(blk) { 0 } else { v };
        out.push(Intent::Tonex(TonexIntent::SetV16FxOutVol { block: blk, vol }));
    }
}

/// The MIDI menu and badge of a multi-band EQ's Output Level, which the EQ panel draws.
pub(super) fn eq_level_menu(ui: &mut egui::Ui, blk: usize, resp: &egui::Response, part: ControlPart, out: &mut Vec<Intent>) {
    let target = Target::TonexFxExtra { block: blk, idx: EXTRA_OUTPUT_LEVEL };
    if part == ControlPart::Name {
        midi_menu::badge_published(ui, &target);
    }
    midi_menu::attach_with_published(resp, target, out, |_, _| {});
}

fn own_setting(tonex: &TonexManager, blk: usize, idx: usize) -> Option<&'static Extra> {
    let setting = tonex_extras::of_block(blk, tonex.fx[blk].model, idx as u8);
    debug_assert!(setting.is_some(), "block {blk} plays {}: no setting {idx} in the table", tonex.fx[blk].model);
    setting
}

/// The type's own setting `idx`: its name, range and default come from [`tonex_extras`].
#[allow(clippy::too_many_arguments)]
pub(super) fn v16_ext_p_slider_gated(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    enabled: bool,
    disabled_tip: &str,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    let Some(setting) = own_setting(tonex, blk, idx) else { return };
    let row = ExtraRow {
        block: blk,
        idx: setting.idx,
        label: setting.name,
        tip: if enabled { help } else { disabled_tip },
        enabled,
        range: setting.range.first()..=127,
        default: setting.default,
    };
    let mut params = tonex.v16_extras.fx_ext_p[blk];
    let val = setting.plays(params[idx]);
    let saved = unsaved::saved_own(ui.ctx(), tonex, blk, setting.idx);
    if let Some(v) = row.show(ui, val, saved, &fmt, out) {
        params[idx] = if v == setting.default && tonex.baseline_v16_ext_p_is_zero(blk, idx) { 0 } else { v };
        out.push(Intent::Tonex(TonexIntent::SetV16FxExtP { block: blk, params }));
    }
}

pub(super) fn v16_ext_p_slider(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    v16_ext_p_slider_gated(ui, tonex, blk, idx, help, tonex.supports_v16(), NEEDS_V140, fmt, out);
}

pub(super) fn v143_ext_p_slider(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    let needs = "Requires OpenRig firmware v1.4.3+ on the pedal.";
    v16_ext_p_slider_gated(ui, tonex, blk, idx, help, tonex.supports_v143(), needs, fmt, out);
}

pub(super) fn v148_ext_p_slider(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    fmt: impl Fn(u8) -> String,
    out: &mut Vec<Intent>,
) {
    let needs = "Requires OpenRig firmware v1.4.8+ on the pedal.";
    v16_ext_p_slider_gated(ui, tonex, blk, idx, help, tonex.supports_v148(), needs, fmt, out);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn v16_ext_p_chips_gated(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    choices: &[(u8, &str)],
    enabled: bool,
    disabled_tip: &str,
    out: &mut Vec<Intent>,
) {
    let tip = if enabled { help } else { disabled_tip };
    let named: Vec<(u8, &str, &str)> = choices.iter().map(|&(v, name)| (v, name, tip)).collect();
    ext_p_chips(ui, tonex, blk, idx, enabled, &named, out);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn v16_ext_p_chips(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    help: &str,
    choices: &[(u8, &str)],
    out: &mut Vec<Intent>,
) {
    v16_ext_p_chips_gated(ui, tonex, blk, idx, help, choices, tonex.supports_v16(), NEEDS_V140, out);
}

/// The type's own list setting `idx`, a hover text per choice.
fn ext_p_chips(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    blk: usize,
    idx: usize,
    enabled: bool,
    choices: &[(u8, &str, &str)],
    out: &mut Vec<Intent>,
) {
    let Some(setting) = own_setting(tonex, blk, idx) else { return };
    let chips = ExtraChips { block: blk, idx: setting.idx, label: setting.name, enabled };
    let mut params = tonex.v16_extras.fx_ext_p[blk];
    let saved = unsaved::saved_own(ui.ctx(), tonex, blk, setting.idx)
        .map(|s| choices.iter().find(|c| c.0 == s).map_or("?", |c| c.1));
    if let Some(v) = chips.show(ui, setting.plays(params[idx]), saved, choices, out) {
        params[idx] = v;
        out.push(Intent::Tonex(TonexIntent::SetV16FxExtP { block: blk, params }));
    }
}

/// The Twin Echo's settings besides its knobs. `enabled`: the pedal's firmware has the type.
pub(super) fn twin_echo_rows(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, enabled: bool, out: &mut Vec<Intent>) {
    use openrig_fx::catalog::settings::{TWIN_RATE, TWIN_SATURATION};
    const NEEDS: &str = "Requires OpenRig firmware v1.4.16+ on the pedal.";
    for (idx, spec, tip) in [
        (1, &TWIN_RATE, "How fast the echoes drift in pitch."),
        (2, &TWIN_SATURATION, "Tape-like warmth: presses loud notes together and softens the top."),
    ] {
        v16_ext_p_slider_gated(ui, tonex, blk, idx, tip, enabled, NEEDS, |v| spec.format(v), out);
    }
    let spacings: Vec<(u8, &str, &str)> =
        SPACINGS.iter().enumerate().map(|(i, &(name, tip))| (i as u8, name, if enabled { tip } else { NEEDS })).collect();
    ext_p_chips(ui, tonex, blk, 3, enabled, &spacings, out);
}

fn format_ring_mod_ratio(v: u8) -> String {
    let r = if v == 0 || v == 64 {
        0.5
    } else if v < 64 {
        0.05 * (f32::from(v - 1) * (std::f32::consts::LOG2_10 / 63.0)).exp2()
    } else {
        0.5 * (f32::from(v - 64) * (3.0 / 63.0)).exp2()
    };
    format!("x{r:.2}")
}

/// Ring Modulator's extended settings (`ext[0]` Ratio, `ext[2]` Carrier Mode), gated on FW v1.4.22+.
pub(super) fn ring_mod_rows(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, enabled: bool, out: &mut Vec<Intent>) {
    const NEEDS: &str = "Requires OpenRig firmware v1.4.22+ on the pedal.";
    v16_ext_p_slider_gated(
        ui,
        tonex,
        blk,
        0,
        "Carrier as a ratio of the played note (x0.05 to x4.00, default x0.50)",
        enabled,
        NEEDS,
        format_ring_mod_ratio,
        out,
    );
    let modes: Vec<(u8, &str, &str)> = [(0, "Tracking"), (1, "Manual")]
        .into_iter()
        .map(|(v, label)| (v, label, if enabled { "Follow the played note or the Frequency knob" } else { NEEDS }))
        .collect();
    ext_p_chips(ui, tonex, blk, 2, enabled, &modes, out);
}

/// Harmonizer's second voice (`ext[0]` Voice 2, `ext[1]` Balance, `ext[2]` Spread), gated on FW v1.4.45+.
pub(super) fn harmonizer_rows(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, enabled: bool, out: &mut Vec<Intent>) {
    const NEEDS: &str = "Requires OpenRig firmware v1.4.45+ on the pedal.";
    const CHOICES: [(u8, &str); 9] = [
        (0, "Off"),
        (1, "-6th"),
        (2, "-5th"),
        (3, "-4th"),
        (4, "-3rd"),
        (5, "+3rd"),
        (6, "+4th"),
        (7, "+5th"),
        (8, "+6th"),
    ];
    v16_ext_p_chips_gated(
        ui,
        tonex,
        blk,
        0,
        "A second harmony in the same key and scale. Both voices follow the guitar itself, not each other.",
        &CHOICES,
        enabled,
        NEEDS,
        out,
    );
    v16_ext_p_slider_gated(
        ui,
        tonex,
        blk,
        1,
        "The two voices against each other: both at full level in the middle.",
        enabled,
        NEEDS,
        |v| match v {
            64 => "Equal".into(),
            v if v < 64 => format!("V2 {}%", (u32::from(v.max(1) - 1) * 100 + 31) / 63),
            v => format!("V1 {}%", (u32::from(127 - v) * 100 + 31) / 63),
        },
        out,
    );
    v16_ext_p_slider_gated(
        ui,
        tonex,
        blk,
        2,
        "0% keeps both voices in the centre; 100% puts voice 1 left and voice 2 right.",
        enabled,
        NEEDS,
        |v| format!("{}%", (u32::from(v) * 100 + 63) / 127),
        out,
    );
}

/// A Delay's or Reverb's two wet cuts; `saved` = (Low, High) of the saved preset.
pub(super) fn wet_cuts_row(ui: &mut egui::Ui, blk: usize, lo_cc: &mut u8, hi_cc: &mut u8, saved: Option<[u8; 2]>, out: &mut Vec<Intent>) {
    let lo_fmt = |v: u8| if v == 0 { "Off".into() } else { format!("{:.0} Hz", 20.0 * 50.0_f32.powf(v as f32 / 127.0)) };
    let hi_fmt = |v: u8| {
        if v >= 127 {
            return "Off".into();
        }
        let hz = 800.0 * 20.0_f32.powf(v as f32 / 126.0);
        if hz >= 1000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
    };
    let [saved_lo, saved_hi] = saved.map_or([None, None], |s| s.map(Some));
    for (idx, tip, val, fmt, saved) in [
        (EXTRA_LOW_CUT, "Takes the lows out of the repeats or the reverb, not out of your dry sound", lo_cc, &lo_fmt as &dyn Fn(u8) -> String, saved_lo),
        (EXTRA_HIGH_CUT, "Takes the highs out of the repeats or the reverb, not out of your dry sound", hi_cc, &hi_fmt, saved_hi),
    ] {
        let row = tone_row(blk, idx, tip);
        if let Some(v) = row.show(ui, *val, saved.filter(|s| s != val), fmt, out) {
            *val = v;
        }
    }
}

pub(super) fn delay_duck_row(ui: &mut egui::Ui, blk: usize, duck_cc: &mut u8, saved: Option<u8>, out: &mut Vec<Intent>) {
    let fmt = |v: u8| if v == 0 { "Off".into() } else { format!("{:.0}%", v as f32 * (100.0 / 127.0)) };
    let tip = "Lowers delay repeats while you play and lets them bloom in pauses (double-click to reset)";
    let row = tone_row(blk, EXTRA_DUCKING, tip);
    if let Some(v) = row.show(ui, *duck_cc, saved.filter(|s| s != duck_cc), &fmt, out) {
        *duck_cc = v;
    }
}

/// Audio Freeze Motion (per preset, FW v1.3.68+): how much the sustained copies of the chord move, from still
/// (0 %) to a lush, chorus-like swirl (100 %).
pub(super) fn freeze_motion_row(ui: &mut egui::Ui, blk: usize, tone: &mut pod_midi::tonex::TonexFxToneCfg, saved: Option<u8>, out: &mut Vec<Intent>) {
    let pct = tone.frz_motion_pct();
    let tip = "How much the frozen chord moves: low = still, like a held chord; high = a lush, \
               chorus-like swirl (double-click for the default, 25%)";
    // in percent, not in the stored byte's steps
    let row = ExtraRow { range: 0..=100, default: pod_midi::tonex::FRZ_MOTION_DEFAULT_PCT, ..tone_row(blk, EXTRA_MOTION, tip) };
    if let Some(v) = row.show(ui, pct, saved.filter(|&s| s != pct), &|v| format!("{v}%"), out) {
        tone.set_frz_motion_pct(v);
    }
}

/// Shimmer Plate's interval (per preset, FW v1.3.71+): what each pass round the tank adds.
pub(super) fn shimmer_interval_row(ui: &mut egui::Ui, blk: usize, tone: &mut pod_midi::tonex::TonexFxToneCfg, saved: Option<u8>, out: &mut Vec<Intent>) {
    use openrig_fx::block::SHIMMER_INTERVALS;
    let cur = tone.shimmer_interval();
    let choices: Vec<(u8, &str, &str)> = SHIMMER_INTERVALS.iter().enumerate().map(|(i, &(name, tip))| (i as u8, name, tip)).collect();
    let saved = saved.filter(|&s| s != cur).map(|s| SHIMMER_INTERVALS[s as usize].0);
    if let Some(v) = (ExtraChips { block: blk, idx: EXTRA_INTERVAL, label: "Interval", enabled: true }).show(ui, cur, saved, &choices, out) {
        tone.set_shimmer_interval(v);
    }
}

/// A slider of the tone settings a preset's Delays, Reverbs or Freezes share.
fn tone_row(block: usize, idx: u8, tip: &str) -> ExtraRow<'_> {
    let setting = tonex_extras::shared(idx).expect("one of the EXTRA_* settings");
    ExtraRow { block, idx, label: setting.name, tip, enabled: true, range: setting.range.first()..=127, default: setting.default }
}
