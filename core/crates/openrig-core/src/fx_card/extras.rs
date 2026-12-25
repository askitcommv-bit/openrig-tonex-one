//! The catalogue's extras that aren't big panels: NAM / IR loaders and the loaded file, the gate
//! key source, the Freeze trigger, Drop Tune steps, the Shimmer Plate's interval, the Twin
//! Echo's settings, Kill Dry, wet cuts and compressor meters.

use super::knob::setting_row;
use super::{AssetKind, Card, CardAction, MapTarget, SettingKey, LABEL_W};
use crate::meters;
use crate::rig::{inline_label, unsaved};
use crate::theme;
use crate::widgets::step_u8_distinct;
use eframe::egui::{self, RichText, Sense};
use openrig_fx::block::{ToneCfg, SHIMMER_INTERVALS, TONE_FLAG_GATE_SC, TONE_FLAG_KILL_DRY};
use openrig_fx::catalog::{settings, Family, ParamSpec, UiExtra};
use openrig_fx::dsp::twin::SPACINGS;
use std::path::PathBuf;

/// Full scale of the compressor's Gain meter each way, dB.
const GAIN_SCALE_DB: f32 = 24.0;

/// Recent ▾ menu of files; returns the one picked.
pub(crate) fn recent_menu(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    recent: &[PathBuf],
) -> Option<PathBuf> {
    if recent.is_empty() {
        return None;
    }
    let mut pick = None;
    ui.push_id(id, |ui| {
        ui.menu_button("Recent ▾", |ui| {
            for path in recent {
                let leaf = path
                    .file_name()
                    .map_or_else(|| path.to_string_lossy(), |s| s.to_string_lossy());
                if ui
                    .button(leaf.as_ref())
                    .on_hover_text(path.to_string_lossy().as_ref())
                    .clicked()
                {
                    pick = Some(path.clone());
                    ui.close_menu();
                }
            }
        });
    });
    pick
}

/// Load / Recent / TONE3000 / Clear for one asset; `small` for the buttons inside a panel.
pub(crate) fn asset_buttons(
    card: &mut Card,
    ui: &mut egui::Ui,
    kind: AssetKind,
    load: &str,
    clear: &str,
    small: bool,
) {
    let button = |ui: &mut egui::Ui, text: &str| {
        if small {
            ui.small_button(text)
        } else {
            ui.button(text)
        }
    };
    if button(ui, load).clicked() {
        card.act(CardAction::LoadAsset(kind));
    }
    if let Some(p) = recent_menu(ui, ("fx_recent", kind), card.ctx.recent) {
        card.act(CardAction::OpenRecent(kind, p));
    }
    if card.ctx.tone3000
        && button(ui, "TONE3000…")
            .on_hover_text("Find one on TONE3000")
            .clicked()
    {
        card.act(CardAction::BrowseTone3000(kind));
    }
    if card.block.asset(kind.role()).is_some() && button(ui, clear).clicked() {
        card.act(CardAction::ClearAsset(kind));
    }
}

/// The NAM / IR loaders in the header.
pub(crate) fn loaders(card: &mut Card, ui: &mut egui::Ui) {
    if card.has(UiExtra::NamLoader) {
        ui.separator();
        asset_buttons(
            card,
            ui,
            AssetKind::Nam,
            "Load .nam / .namb…",
            "Unload",
            false,
        );
    }
    if card.has(UiExtra::IrLoader) {
        ui.separator();
        asset_buttons(card, ui, AssetKind::Ir, "Load .wav IR…", "Clear IR", false);
    }
}

/// Which asset the model loads, if any.
fn loader(card: &Card) -> Option<AssetKind> {
    if card.has(UiExtra::NamLoader) {
        Some(AssetKind::Nam)
    } else if card.has(UiExtra::IrLoader) {
        Some(AssetKind::Ir)
    } else {
        None
    }
}

/// The loaded file under the picker ("Capture: Plexi Crunch", full path on hover), with the
/// host's status and a red mark when it isn't the saved one.
pub(crate) fn asset_line(card: &mut Card, ui: &mut egui::Ui) {
    let Some(kind) = loader(card) else { return };
    let changed = card
        .saved()
        .is_some_and(|s| s.asset(kind.role()) != card.block.asset(kind.role()));
    let status = card.ctx.asset_status;
    let asset = card.block.asset(kind.role());
    ui.horizontal_wrapped(|ui| {
        let col = if changed {
            unsaved::UNSAVED
        } else {
            theme::MUTED
        };
        match asset {
            Some(a) => {
                let r = inline_label(
                    ui,
                    RichText::new(format!("{}: {}", kind.label(), a.name))
                        .size(11.0)
                        .color(col),
                );
                if !a.path.is_empty() {
                    r.on_hover_text(a.path.as_str());
                }
            }
            None => {
                let text = match kind {
                    AssetKind::Nam => "No capture loaded: load a .nam / .namb file above",
                    _ => "No IR loaded: load a .wav file above",
                };
                inline_label(ui, RichText::new(text).size(11.0).color(col));
            }
        }
        if let Some(s) = status {
            inline_label(
                ui,
                RichText::new(format!("· {s}"))
                    .size(11.0)
                    .color(theme::CYAN),
            );
        }
    });
}

/// The block's wet cuts (Delay and Reverb keep their own in the tone settings).
fn wet_fields(tone: &mut ToneCfg, family: Option<Family>) -> (&mut u8, &mut u8) {
    match family {
        Some(Family::Reverb) => (&mut tone.rev_lo_cc, &mut tone.rev_hi_cc),
        _ => (&mut tone.dly_lo_cc, &mut tone.dly_hi_cc),
    }
}

pub(crate) fn wet_cuts(card: &mut Card, ui: &mut egui::Ui) {
    let family = card.family;
    let mut tone = card.block.tone.unwrap_or_default();
    let mut saved = card.saved().map(|s| s.tone.unwrap_or_default());
    let (s_lo, s_hi) = match saved.as_mut() {
        Some(t) => {
            let (l, h) = wet_fields(t, family);
            (Some(*l), Some(*h))
        }
        None => (None, None),
    };
    let (lo, hi) = wet_fields(&mut tone, family);
    let a = setting_row(
        card,
        ui,
        "wet_lo",
        "Wet Low Cut",
        &settings::WET_LOW_CUT,
        lo,
        s_lo,
        None,
        Some(MapTarget::Setting(SettingKey::WetLowCut)),
    )
    .0;
    let b = setting_row(
        card,
        ui,
        "wet_hi",
        "Wet High Cut",
        &settings::WET_HIGH_CUT,
        hi,
        s_hi,
        None,
        Some(MapTarget::Setting(SettingKey::WetHighCut)),
    )
    .0;
    if a || b {
        card.block.tone = Some(tone);
        card.changed = true;
    }
}

pub(crate) fn kill_dry(card: &mut Card, ui: &mut egui::Ui) {
    let mut tone = card.block.tone.unwrap_or_default();
    let on = tone.kill_dry();
    let saved = card
        .saved()
        .map(|s| s.tone.unwrap_or_default().kill_dry())
        .filter(|s| *s != on);
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W + 4.0);
        let mut kd = on;
        let col = if saved.is_some() {
            unsaved::UNSAVED
        } else {
            theme::TEXT
        };
        let mut hover =
            String::from("Mute the dry signal through this block, for parallel wet / dry rigs");
        if let Some(s) = saved {
            hover.push_str(if s { "\n\nSaved: on" } else { "\n\nSaved: off" });
        }
        let r = ui
            .checkbox(&mut kd, RichText::new("Kill Dry (100% Wet)").color(col))
            .on_hover_text(hover);
        if kd != on {
            tone.flags ^= TONE_FLAG_KILL_DRY;
            card.block.tone = Some(tone);
            card.changed = true;
        }
        card.mapping(ui, MapTarget::KillDry, &[&r]);
    });
}

pub(crate) fn gate_sidechain(card: &mut Card, ui: &mut egui::Ui) {
    let mut tone = card.block.tone.unwrap_or_default();
    let sc = tone.gate_sidechain();
    let saved = card
        .saved()
        .map(|s| s.tone.unwrap_or_default().gate_sidechain())
        .filter(|s| *s != sc);
    ui.horizontal(|ui| {
        let col = if saved.is_some() { unsaved::UNSAVED } else { theme::MUTED };
        let l = inline_label(ui, RichText::new("Key Source:").size(11.5).color(col));
        if let Some(s) = saved {
            l.on_hover_text(if s { "Saved: Guitar In (Sidechain)" } else { "Saved: Block In" });
        }
        let mut v = sc;
        ui.selectable_value(&mut v, false, "Block In").on_hover_text("Detect the level right where this block sits in the chain");
        ui.selectable_value(&mut v, true, "Guitar In (Sidechain)")
            .on_hover_text("Key off the clean guitar input before the chain (4-cable / Zuul style gating after the amp)");
        if v != sc {
            tone.flags ^= TONE_FLAG_GATE_SC;
            card.block.tone = Some(tone);
            card.changed = true;
        }
    });
}

/// The Shimmer Plate's interval: what each pass round the tank adds (+1 octave, +5th, both, -1
/// octave), kept with the preset.
pub(crate) fn shimmer_interval(card: &mut Card, ui: &mut egui::Ui) {
    let mut tone = card.block.tone.unwrap_or_default();
    let cur = tone.shimmer_interval();
    let saved = card
        .saved()
        .map(|s| s.tone.unwrap_or_default().shimmer_interval())
        .filter(|s| *s != cur);
    ui.horizontal_wrapped(|ui| {
        let col = if saved.is_some() {
            unsaved::UNSAVED
        } else {
            theme::MUTED
        };
        let l = inline_label(ui, RichText::new("Interval:").size(11.5).color(col));
        if let Some(s) = saved {
            l.on_hover_text(format!("Saved: {}", SHIMMER_INTERVALS[s as usize].0));
        }
        let mut v = cur;
        for (i, (name, hover)) in SHIMMER_INTERVALS.iter().enumerate() {
            ui.selectable_value(&mut v, i as u8, *name)
                .on_hover_text(*hover);
        }
        if v != cur {
            tone.set_shimmer_interval(v);
            card.block.tone = Some(tone);
            card.changed = true;
        }
    });
}

/// The Twin Echo's Mod Rate, Saturation and Spacing.
pub(crate) fn twin_echo(card: &mut Card, ui: &mut egui::Ui) {
    let cur = card.block.twin.unwrap_or_default();
    let saved = card.saved().map(|s| s.twin.unwrap_or_default());
    let mut new = cur;

    let mut rate = cur.rate();
    let (moved, _) = setting_row(
        card,
        ui,
        "twin_rate",
        settings::TWIN_RATE.label,
        &settings::TWIN_RATE,
        &mut rate,
        saved.map(|s| s.rate()),
        None,
        Some(MapTarget::Setting(SettingKey::TwinRate)),
    );
    if moved {
        new.rate = rate;
    }
    let mut sat = cur.sat();
    let (moved, _) = setting_row(
        card,
        ui,
        "twin_sat",
        settings::TWIN_SATURATION.label,
        &settings::TWIN_SATURATION,
        &mut sat,
        saved.map(|s| s.sat()),
        None,
        Some(MapTarget::Setting(SettingKey::TwinSaturation)),
    );
    if moved {
        new.sat = sat;
    }

    let was = saved.map(|s| s.spacing()).filter(|s| *s != cur.spacing());
    ui.horizontal_wrapped(|ui| {
        let col = if was.is_some() {
            unsaved::UNSAVED
        } else {
            theme::MUTED
        };
        let l = inline_label(ui, RichText::new("Spacing:").size(11.5).color(col));
        if let Some(s) = was {
            l.on_hover_text(format!("Saved: {}", SPACINGS[s as usize].0));
        }
        let mut v = cur.spacing();
        for (i, (name, hover)) in SPACINGS.iter().enumerate() {
            ui.selectable_value(&mut v, i as u8, *name)
                .on_hover_text(*hover);
        }
        if v != cur.spacing() {
            new.spacing = v;
        }
    });
    if new != cur {
        card.block.twin = Some(new);
        card.changed = true;
    }
}

/// The Freeze button: a latching Freeze sends a press per click; a momentary one sends press and
/// release as the button is held and let go.
pub(crate) fn freeze_trigger(card: &mut Card, ui: &mut egui::Ui, momentary: bool) {
    let held_id = ui.id().with("freeze_held");
    let was: bool = ui.data(|d| d.get_temp(held_id)).unwrap_or(false);
    // Lit while the engine says the trigger is down (a pedal or key) or the button is held here.
    let lit = card.ctx.meters.frozen || (momentary && was);
    let words = trigger_words(card.family);
    ui.horizontal_wrapped(|ui| {
        let text = match (lit, momentary) {
            (true, true) => words.holding,
            (true, false) => words.latched,
            (false, true) => words.hold,
            (false, false) => words.latch,
        };
        let col = if lit { card.style.color } else { theme::TEXT };
        let mut hover = String::from(words.hover);
        if card.host.mappable(MapTarget::FreezeTrigger) {
            hover.push_str(" · right-click: map a key or MIDI pedal");
        }
        let r = ui
            .add(
                egui::Button::new(RichText::new(text).strong().color(col))
                    .sense(Sense::click_and_drag()),
            )
            .on_hover_text(hover);
        if momentary {
            let held = r.is_pointer_button_down_on();
            if held != was {
                ui.data_mut(|d| d.insert_temp(held_id, held));
                card.act(CardAction::FreezeTrigger(held));
            }
        } else if r.clicked() {
            card.act(CardAction::FreezeTrigger(true));
        }
        card.mapping(ui, MapTarget::FreezeTrigger, &[&r]);
    });
}

/// What the trigger button says for a family (matched by key, so a family added later gets
/// neutral words rather than Freeze's).
pub(crate) struct TriggerWords {
    pub hold: &'static str,
    pub holding: &'static str,
    pub latch: &'static str,
    pub latched: &'static str,
    pub hover: &'static str,
}

pub(crate) fn trigger_words(f: Option<Family>) -> TriggerWords {
    match f.map(|f| f.key()) {
        Some("freeze") => TriggerWords {
            hold: "Hold to Freeze",
            holding: "HOLDING FREEZE…",
            latch: "Freeze Chord",
            latched: "FROZEN (Click to Release)",
            hover: "Capture the chord you are playing and sustain it as a pad",
        },
        Some("feedback") => TriggerWords {
            hold: "Hold for Feedback",
            holding: "FEEDING BACK…",
            latch: "Feedback",
            latched: "FEEDING BACK (Click to Release)",
            hover: "Forces the feedback in while held, on the note you play; the Freeze trigger (a key or MIDI pedal) does the same",
        },
        _ => TriggerWords {
            hold: "Hold",
            holding: "HELD…",
            latch: "Trigger",
            latched: "ON (Click to Release)",
            hover: "Works like the Freeze trigger: held while the button (or its key or MIDI pedal) is down",
        },
    }
}

/// The middle value of the readout step `v` is on (so a step button lands in its middle).
fn step_middle(p: &ParamSpec, v: u8) -> u8 {
    let text = p.format(v);
    let (mut lo, mut hi) = (v, v);
    while lo > p.min && p.format(lo - 1) == text {
        lo -= 1;
    }
    while hi < p.max && p.format(hi + 1) == text {
        hi += 1;
    }
    ((lo as u16 + hi as u16) / 2) as u8
}

/// The value one readout step from `v` (`dir` = -1 / +1), in the middle of that step.
pub(crate) fn step(p: &ParamSpec, v: u8, dir: i32) -> u8 {
    let t = step_u8_distinct(v, p.values(), dir, |x| p.format(x));
    if p.format(t) == p.format(v) {
        v
    } else {
        step_middle(p, t)
    }
}

/// Drop Tune: one step up (toward standard), one down, back to standard.
pub(crate) fn drop_tune_steps(card: &mut Card, ui: &mut egui::Ui) {
    let Some(spec) = card.spec else { return };
    let p = &spec.params[0];
    let cur = card.block.p[0];
    let mut to = None;
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W + 4.0);
        let up = step(p, cur, -1);
        let down = step(p, cur, 1);
        if ui
            .add_enabled(up != cur, egui::Button::new("Up (+1 st)").small())
            .on_hover_text("Raise the tuning one semitone toward standard")
            .clicked()
        {
            to = Some(up);
        }
        if ui
            .add_enabled(down != cur, egui::Button::new("Down (-1 st)").small())
            .on_hover_text("Drop the tuning one more semitone")
            .clicked()
        {
            to = Some(down);
        }
        if p.format(cur) != p.format(0) && ui.small_button("Standard").clicked() {
            to = Some(0);
        }
    });
    if let Some(v) = to.filter(|v| *v != cur) {
        card.block.p[0] = v;
        card.changed = true;
    }
}

/// The compressor's Gain meter and In / Out levels.
pub(crate) fn comp_meters(card: &mut Card, ui: &mut egui::Ui) {
    let on = card.block.enabled;
    let m = card.ctx.meters;
    let live = |d: Option<f32>| if on { d } else { None };
    ui.add_space(4.0);
    meters::gain_meter(ui, "Gain", live(m.comp_gain_db), GAIN_SCALE_DB);
    meters::level_row(
        ui,
        "In",
        live(m.comp_in_db),
        "Level going into the compressor (peak).",
    );
    meters::level_row(
        ui,
        "Out",
        live(m.comp_out_db),
        "Level coming out of the compressor (peak): even picking shows as a steady Out.",
    );
    if on && (m.comp_gain_db.is_some() || m.comp_in_db.is_some()) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(40));
    }
}
