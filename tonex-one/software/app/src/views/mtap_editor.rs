//! 4-Tap Modulated delay: per-tap time, level, pan and feedback (Firmware v1.3.46+).
//!
//! A timeline shows the four taps against the block's Time: drag one sideways for its time and up
//! or down for its level, click to pick it. The rows below edit the picked tap exactly. A preset
//! without its own taps plays the original ones (25 / 50 / 75 / 100 % of Time); the first edit
//! turns them into editable settings that start out sounding the same.

use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, pos2, vec2, Color32, RichText, Sense, Stroke};
use openrig_core::rig;
use openrig_core::widgets::{apply_wheel_f32, apply_wheel_u8_distinct};
use pod_midi::tonex::{TonexMtapUnit, MTAP_FREE_MS_MAX, MTAP_LEVEL_MAX, MTAP_TAPS};

/// Longest echo the pedal can hold per delay (its SDRAM line).
const MEMORY_MS: f32 = 2000.0;
const LEFT: Color32 = Color32::from_rgb(75, 200, 235);
const RIGHT: Color32 = Color32::from_rgb(245, 160, 70);
const LABEL_W: f32 = 128.0;
/// Room a phone keeps for a row's value ("100% of Feedback") beside its slider.
const VALUE_W: f32 = 116.0;

/// Colour of a tap panned `pan` (0 = left, 64 = centre, 127 = right).
fn pan_colour(pan: u8) -> Color32 {
    // left -> white -> right, so a centred tap reads as neither side
    const C: Color32 = Color32::from_rgb(230, 232, 236);
    let (a, b, t) = if pan <= 64 { (LEFT, C, pan as f32 / 64.0) } else { (C, RIGHT, (pan - 64) as f32 / 63.0) };
    let m = |x: u8, y: u8| egui::lerp(x as f32..=y as f32, t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

pub fn pan_text(v: u8) -> String {
    match v {
        64 => "C".to_string(),
        v if v < 64 => format!("L {}", 64 - v),
        v => format!("R {}", v - 64),
    }
}

fn level_text(v: u8) -> String {
    let g = v as f32 / 127.0 * MTAP_LEVEL_MAX;
    if v == 0 { "Off".to_string() } else { format!("{:.1} dB", 20.0 * g.log10()) }
}

/// The 4-Tap section of the Delay editor. `time_ms` is the block's Time as it plays.
pub fn show(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, time_ms: f32, out: &mut Vec<Intent>) {
    if !tonex.mtap_supported() {
        ui.horizontal(|ui| {
            ui.add_space(LABEL_W + 4.0);
            ui.label(RichText::new("Per-tap time, level, pan and feedback need firmware v1.3.46 or later.").size(11.0).color(theme::MUTED));
        });
        return;
    }
    let block = blk as u8;
    let own = tonex.mtap.for_block(block).copied();
    let mut unit = own.unwrap_or_else(|| TonexMtapUnit::original(block));
    let before = unit;
    let sel_id = egui::Id::new(("mtap_sel", blk));
    let mut sel: usize = ui.ctx().data(|d| d.get_temp(sel_id)).unwrap_or(0);

    // Heading: which taps play, Sync / Free, back to the original taps.
    openrig_core::adaptive::row(ui, |ui| {
        rig::unsaved::setting_label(ui, LABEL_W, "Taps", 12.0, None);
        let mut free = unit.is_free();
        let r_sync = ui.selectable_label(!free, "Sync").on_hover_text("Tap times follow the delay's Time (share of it)");
        let r_free = ui.selectable_label(free, "Free").on_hover_text("Tap times in milliseconds, whatever the delay's Time");
        if r_sync.clicked() {
            free = false;
        }
        if r_free.clicked() {
            free = true;
        }
        if free != unit.is_free() {
            unit.set_free(free, time_ms);
        }
        ui.add_space(8.0);
        if own.is_some() {
            if ui.small_button("Original taps").on_hover_text("Back to the original 25 / 50 / 75 / 100 % taps").clicked() {
                out.push(Intent::Tonex(TonexIntent::SetMtap(with_unit(tonex, block, None))));
                return;
            }
        } else {
            ui.label(RichText::new("Original · drag a tap to make it yours").size(11.0).color(theme::MUTED));
        }
    });

    timeline(ui, blk, &mut unit, &mut sel, time_ms);

    // Tap picker, then the picked tap's settings.
    ui.horizontal(|ui| {
        rig::unsaved::setting_label(ui, LABEL_W, "Edit tap", 12.0, None);
        for i in 0..MTAP_TAPS {
            let t = unit.taps[i];
            let txt = RichText::new(format!(" {} ", i + 1)).strong().color(if sel == i { theme::BG } else { pan_colour(t.pan) });
            let b = egui::Button::new(txt).fill(if sel == i { pan_colour(t.pan) } else { theme::CARD }).min_size(vec2(28.0, 20.0));
            if ui.add(b).on_hover_text(format!("Tap {}: {:.0} ms, {}, {}", i + 1, unit.tap_ms(i, time_ms), level_text(t.lvl), pan_text(t.pan))).clicked() {
                sel = i;
            }
        }
    });
    let i = sel.min(MTAP_TAPS - 1);
    time_row(ui, blk, &mut unit, i, time_ms);
    let orig = TonexMtapUnit::original(block).taps[i];
    u8_row(ui, ("mtap_lvl", blk, i), "Level", &mut unit.taps[i].lvl, orig.lvl, level_text);
    u8_row(ui, ("mtap_pan", blk, i), "Pan", &mut unit.taps[i].pan, orig.pan, pan_text);
    u8_row(ui, ("mtap_fb", blk, i), "Feedback", &mut unit.taps[i].fb, 127, |v| format!("{:.0}% of Feedback", v as f32 / 1.27));

    ui.ctx().data_mut(|d| d.insert_temp(sel_id, sel));
    if unit != before {
        out.push(Intent::Tonex(TonexIntent::SetMtap(with_unit(tonex, block, Some(unit)))));
    }
}

/// The active preset's taps with `block`'s replaced.
fn with_unit(tonex: &TonexManager, block: u8, unit: Option<TonexMtapUnit>) -> pod_midi::tonex::TonexMtapCfg {
    let mut cfg = tonex.mtap;
    cfg.set_for_block(block, unit);
    cfg
}

/// Longest time the timeline shows: twice Time in Sync, else enough for the longest tap; held
/// steady while a tap is dragged so the scale doesn't move under the pointer.
fn span_ms(ui: &egui::Ui, blk: usize, unit: &TonexMtapUnit, time_ms: f32, dragging: bool) -> f32 {
    let id = egui::Id::new(("mtap_span", blk));
    if dragging {
        if let Some(s) = ui.ctx().data(|d| d.get_temp::<f32>(id)) {
            return s;
        }
    }
    let longest = (0..MTAP_TAPS).map(|i| unit.tap_ms(i, time_ms)).fold(0.0_f32, f32::max);
    let s = if unit.is_free() { (longest * 1.25).max(time_ms * 1.25).clamp(250.0, MTAP_FREE_MS_MAX) } else { (time_ms * 2.0).max(50.0) };
    ui.ctx().data_mut(|d| d.insert_temp(id, s));
    s
}

fn timeline(ui: &mut egui::Ui, blk: usize, unit: &mut TonexMtapUnit, sel: &mut usize, time_ms: f32) {
    let drag_id = egui::Id::new(("mtap_drag", blk));
    let dragging_tap: Option<usize> = ui.ctx().data(|d| d.get_temp(drag_id));
    let span = span_ms(ui, blk, unit, time_ms, dragging_tap.is_some());

    // Under the sliders, as wide as a slider row (label column left free).
    // A phone's column is narrower than the desktop minimum: there it shrinks to fit.
    let min_w = if openrig_core::layout::get(ui.ctx()).compact() { 120.0 } else { 240.0 };
    let w = (ui.available_width() - LABEL_W - 8.0).clamp(min_w, 440.0);
    let (row, _) = ui.allocate_exact_size(vec2(LABEL_W + 4.0 + w, 82.0), Sense::hover());
    let rect = egui::Rect::from_min_size(row.min + vec2(LABEL_W + 4.0, 2.0), vec2(w, 78.0));
    let resp = ui.interact(rect, egui::Id::new(("mtap_strip", blk)), Sense::click_and_drag());
    let p = ui.painter_at(rect.expand(2.0));
    p.rect_filled(rect, 6.0, theme::BG);
    p.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Inside);
    let plot = egui::Rect::from_min_max(rect.min + vec2(10.0, 8.0), rect.max - vec2(10.0, 16.0));
    let x_of = |ms: f32| egui::lerp(plot.left()..=plot.right(), (ms / span).clamp(0.0, 1.0));
    let ms_of = |x: f32| ((x - plot.left()) / plot.width()).clamp(0.0, 1.0) * span;
    let y_of = |lvl: u8| egui::lerp(plot.bottom()..=plot.top(), lvl as f32 / 127.0);
    let lvl_of = |y: f32| (((plot.bottom() - y) / plot.height()).clamp(0.0, 1.0) * 127.0).round() as u8;

    // Past the pedal's memory: dimmed, taps there are held at the end of it.
    if span > MEMORY_MS {
        let x = x_of(MEMORY_MS);
        p.rect_filled(egui::Rect::from_min_max(pos2(x, plot.top()), pos2(plot.right(), plot.bottom())), 0.0, theme::WARN.gamma_multiply(0.08));
        p.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.6)));
    }
    // Baseline, the dry note at 0 and the delay's Time.
    p.line_segment([pos2(plot.left(), plot.bottom()), pos2(plot.right(), plot.bottom())], Stroke::new(1.0_f32, theme::LINE));
    let tx = x_of(time_ms);
    if time_ms <= span {
        let mut y = plot.top();
        while y < plot.bottom() {
            p.line_segment([pos2(tx, y), pos2(tx, (y + 3.0).min(plot.bottom()))], Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.7)));
            y += 6.0;
        }
        p.text(pos2(tx, rect.bottom() - 3.0), egui::Align2::CENTER_BOTTOM, format!("Time {:.0} ms", time_ms), egui::FontId::proportional(10.0), theme::MUTED);
    }
    p.text(pos2(plot.left(), rect.bottom() - 3.0), egui::Align2::LEFT_BOTTOM, "0", egui::FontId::proportional(10.0), theme::MUTED);
    p.text(pos2(plot.right(), rect.bottom() - 3.0), egui::Align2::RIGHT_BOTTOM, format!("{:.0} ms", span), egui::FontId::proportional(10.0), theme::MUTED);

    // The taps: stem height = level, colour = pan; the picked one drawn last and filled.
    let pos_of = |u: &TonexMtapUnit, i: usize| pos2(x_of(u.tap_ms(i, time_ms).min(MEMORY_MS)), y_of(u.taps[i].lvl));
    let mut order: Vec<usize> = (0..MTAP_TAPS).filter(|&i| i != *sel).collect();
    order.push(*sel);
    for &i in &order {
        let t = unit.taps[i];
        let c = pan_colour(t.pan);
        let head = pos_of(unit, i);
        let faint = t.lvl == 0;
        let col = if faint { c.gamma_multiply(0.35) } else { c };
        p.line_segment([pos2(head.x, plot.bottom()), head], Stroke::new(if i == *sel { 3.0_f32 } else { 2.0 }, col));
        if i == *sel {
            p.circle_filled(head, 7.0, col);
            p.text(head, egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::proportional(10.0), theme::BG);
        } else {
            p.circle_filled(head, 6.0, theme::BG);
            p.circle_stroke(head, 6.0, Stroke::new(1.5_f32, col));
            p.text(head, egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::proportional(9.0), col);
        }
    }

    // Pick the nearest tap on press; drag moves it (sideways = time, up/down = level).
    let nearest = |at: egui::Pos2, u: &TonexMtapUnit| -> Option<usize> {
        (0..MTAP_TAPS)
            .map(|i| (i, pos_of(u, i).distance(at).min((pos_of(u, i).x - at.x).abs() + 4.0)))
            .filter(|&(_, d)| d < 16.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    if resp.drag_started() || resp.clicked() {
        if let Some(at) = resp.interact_pointer_pos() {
            if let Some(i) = nearest(at, unit) {
                *sel = i;
                if resp.drag_started() {
                    ui.ctx().data_mut(|d| d.insert_temp(drag_id, i));
                }
            }
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(at)) = (dragging_tap, resp.interact_pointer_pos()) {
            let ms = ms_of(at.x).min(MEMORY_MS);
            unit.set_tap_ms(i, ms, time_ms);
            unit.taps[i].lvl = lvl_of(at.y);
        }
    }
    if resp.drag_stopped() {
        ui.ctx().data_mut(|d| d.remove::<usize>(drag_id));
    }
    if resp.hovered() {
        let tip = match dragging_tap {
            Some(i) => format!("Tap {}: {:.0} ms · {}", i + 1, unit.tap_ms(i, time_ms), level_text(unit.taps[i].lvl)),
            None => "Drag a tap: sideways for its time, up or down for its level".to_string(),
        };
        resp.on_hover_text_at_pointer(tip);
    }
}

/// The picked tap's time: share of Time (Sync) or milliseconds (Free).
fn time_row(ui: &mut egui::Ui, blk: usize, unit: &mut TonexMtapUnit, i: usize, time_ms: f32) {
    let free = unit.is_free();
    ui.horizontal(|ui| {
        rig::unsaved::setting_label(ui, LABEL_W, "Time", 12.0, None);
        openrig_core::adaptive::fit_slider(ui, VALUE_W);
        let mut r;
        if free {
            let mut ms = unit.tap_ms(i, time_ms);
            let before = ms;
            r = ui.add(rig::primary_slider(ui, &mut ms, 0.0..=MTAP_FREE_MS_MAX).show_value(false));
            let def = TonexMtapUnit::original(0).tap_ms(i, time_ms);
            rig::reset_on_double_click(ui, &mut r, &mut ms, def);
            apply_wheel_f32(ui, &mut r, &mut ms, 0.0..=MTAP_FREE_MS_MAX, 1.0);
            rig::typable_f32(ui, ("mtap_t", blk, i), 92.0, &mut ms, 0.0..=MTAP_FREE_MS_MAX, |v| format!("{v:.0} ms"), |n| n as f32, |t| {
                RichText::new(t).monospace().size(11.5).color(theme::MUTED)
            });
            if ms != before {
                unit.set_tap_ms(i, ms, time_ms);
            }
        } else {
            let mut share = unit.tap_share(i, time_ms);
            let before = share;
            r = ui.add(rig::primary_slider(ui, &mut share, 0.0..=2.0).show_value(false));
            let def = pod_midi::tonex::MTAP_ORIGINAL[i].0;
            rig::reset_on_double_click(ui, &mut r, &mut share, def);
            apply_wheel_f32(ui, &mut r, &mut share, 0.0..=2.0, 0.01);
            let fmt = move |v: f32| format!("{:.0}% · {:.0} ms", v * 100.0, (v * time_ms).min(MEMORY_MS));
            rig::typable_f32(ui, ("mtap_t", blk, i), 92.0, &mut share, 0.0..=2.0, fmt, |n| n as f32 / 100.0, |t| {
                RichText::new(t).monospace().size(11.5).color(theme::MUTED)
            });
            if share != before {
                unit.set_tap_share(i, share, time_ms);
            }
        }
        if unit.tap_ms(i, time_ms) > MEMORY_MS + 0.5 {
            r.on_hover_text(format!("Plays at {MEMORY_MS:.0} ms: the longest echo the pedal holds"));
        }
    });
}

fn u8_row(ui: &mut egui::Ui, id: impl std::hash::Hash + Copy, label: &str, v: &mut u8, default: u8, fmt: impl Fn(u8) -> String + Copy) {
    ui.horizontal(|ui| {
        rig::unsaved::setting_label(ui, LABEL_W, label, 12.0, None);
        openrig_core::adaptive::fit_slider(ui, VALUE_W);
        let before = *v;
        let mut r = ui.add(rig::primary_slider(ui, v, 0..=127).show_value(false));
        rig::reset_on_double_click(ui, &mut r, v, default);
        apply_wheel_u8_distinct(ui, &mut r, v, 0..=127, fmt);
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            *v = before;
        }
        rig::typable_u8(ui, id, 92.0, v, 0..=127, fmt, |t| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_reads_left_centre_right() {
        assert_eq!(pan_text(64), "C");
        assert_eq!(pan_text(0), "L 64");
        assert_eq!(pan_text(127), "R 63");
        assert_eq!(pan_colour(64), Color32::from_rgb(230, 232, 236));
        assert_eq!(pan_colour(0), LEFT);
    }

    #[test]
    fn level_reads_in_db() {
        assert_eq!(level_text(0), "Off");
        assert_eq!(level_text(127), format!("{:.1} dB", 20.0 * MTAP_LEVEL_MAX.log10()));
    }
}
