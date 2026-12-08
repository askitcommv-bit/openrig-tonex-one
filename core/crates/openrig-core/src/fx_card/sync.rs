//! The tempo sync row of a model with a tempo knob: Free, the common note values as chips and
//! the rest under More ▾. Note values the knob can't reach at the chain's tempo are left out.
//! Picking one writes `sync` and moves the knob to it; moving the knob goes back to Free.

use super::Card;
use crate::rig::{inline_label, unsaved};
use crate::theme;
use eframe::egui::{self, RichText};
use openrig_fx::catalog::{ModelSpec, TempoDiv, TempoSync, TEMPO_DIVS};
use openrig_fx::chain::ChainBlock;

/// The note values shown as chips; the others go under More ▾.
pub(crate) const MAIN: [&str; 5] = ["1/4", "1/8d", "1/8", "1/8t", "1/2"];

/// Sets the block's sync to `div` (`None` = Free) and moves the tempo knob to it. Returns
/// whether anything changed.
pub(crate) fn set_sync(block: &mut ChainBlock, spec: &ModelSpec, div: Option<&TempoDiv>, bpm: f32) -> bool {
    let mut changed = block.sync.as_deref() != div.map(|d| d.id);
    block.sync = div.map(|d| d.id.to_string());
    if let (Some(d), Some(i)) = (div, spec.tempo_param()) {
        if let Some(v) = spec.params[i].synced_value(d, bpm) {
            changed |= block.p[i] != v;
            block.p[i] = v;
        }
    }
    changed
}

/// Whether knob `pidx`'s range `(lo, hi)` (in its unit) reaches note value `div` at `bpm`.
pub(crate) fn reachable(spec: &ModelSpec, pidx: usize, range: (f32, f32), div: &TempoDiv, bpm: f32) -> bool {
    let x = match spec.params[pidx].tempo {
        Some(TempoSync::Time) => div.ms(bpm),
        Some(TempoSync::Rate) => div.hz(bpm),
        None => return false,
    };
    x >= range.0 * 0.999 && x <= range.1 * 1.001
}

/// Knob `pidx`'s range, worked out once per model and kept in egui memory.
fn cached_range(ui: &egui::Ui, spec: &'static ModelSpec, pidx: usize) -> (f32, f32) {
    let id = egui::Id::new(("fx_card_range", spec.id, pidx));
    if let Some(r) = ui.ctx().data(|d| d.get_temp(id)) {
        return r;
    }
    let r = spec.params[pidx].range();
    ui.ctx().data_mut(|d| d.insert_temp(id, r));
    r
}

pub(crate) fn row(card: &mut Card, ui: &mut egui::Ui) {
    let Some(spec) = card.spec else { return };
    let Some(pidx) = spec.tempo_param() else { return };
    let Some(bpm) = card.ctx.bpm.filter(|b| b.is_finite() && *b > 0.0) else { return };
    let range = cached_range(ui, spec, pidx);
    let cur = card.block.sync.as_deref();
    let saved = card.saved().map(|s| s.sync.as_deref()).filter(|s| *s != cur);
    let mut pick: Option<Option<&'static TempoDiv>> = None;
    ui.horizontal_wrapped(|ui| {
        let col = if saved.is_some() { unsaved::UNSAVED } else { theme::MUTED };
        let l = inline_label(ui, RichText::new(format!("Tempo Sync ({bpm:.0} BPM):")).size(11.5).color(col));
        if let Some(s) = &saved {
            l.on_hover_text(format!("Saved: {}", s.unwrap_or("Free")));
        }
        if ui.selectable_label(cur.is_none(), "Free").on_hover_text("Set by the knob, not the tempo").clicked() {
            pick = Some(None);
        }
        let mut shown = 0;
        for div in TEMPO_DIVS.iter().filter(|d| MAIN.contains(&d.id)) {
            if reachable(spec, pidx, range, div, bpm) {
                shown += 1;
                if ui.selectable_label(cur == Some(div.id), div.id).clicked() {
                    pick = Some(Some(div));
                }
            }
        }
        let more = || TEMPO_DIVS.iter().filter(|d| !MAIN.contains(&d.id) && reachable(spec, pidx, range, d, bpm));
        if more().next().is_some() {
            shown += 1;
            let in_more = cur.filter(|c| !MAIN.contains(c));
            let text = match in_more {
                Some(c) => RichText::new(format!("{c} ▾")).color(ui.visuals().selection.stroke.color),
                None => RichText::new("More ▾"),
            };
            ui.menu_button(text, |ui| {
                for div in more() {
                    if ui.selectable_label(cur == Some(div.id), div.id).clicked() {
                        pick = Some(Some(div));
                        ui.close_menu();
                    }
                }
            });
        }
        if shown == 0 {
            ui.label(RichText::new(format!("No note value fits this knob at {bpm:.0} BPM")).size(10.5).color(theme::MUTED));
        }
    });
    if let Some(div) = pick {
        if set_sync(card.block, spec, div, bpm) {
            card.changed = true;
        }
    }
}
