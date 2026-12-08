//! The 4-Tap delay's per-tap editor: a timeline of the four taps against the block's Time (drag
//! one sideways for its time, up or down for its level, click to pick it) and rows for the picked
//! tap. A block without its own taps plays the original ones (25 / 50 / 75 / 100 % of Time); the
//! first edit turns them into settings that start out sounding the same.

use super::{Card, LABEL_W};
use crate::rig::{self, unsaved};
use crate::theme;
use crate::widgets::{apply_wheel_f32, apply_wheel_u8_distinct};
use eframe::egui::{self, pos2, vec2, Color32, RichText, Sense, Stroke};
use openrig_fx::catalog::TempoDiv;
use openrig_fx::chain::ChainBlock;
use openrig_fx::dsp::delay::{MtapUnit, MTAP_FREE_MS_MAX, MTAP_LEVEL_MAX, MTAP_TAPS};

/// Longest echo the delay line holds.
const MEMORY_MS: f32 = MTAP_FREE_MS_MAX;
const LEFT: Color32 = Color32::from_rgb(75, 200, 235);
const RIGHT: Color32 = Color32::from_rgb(245, 160, 70);
const READOUT_W: f32 = 92.0;

/// Colour of a tap panned `pan` (left → white → right, so a centred tap reads as neither side).
pub(crate) fn pan_colour(pan: u8) -> Color32 {
    const C: Color32 = Color32::from_rgb(230, 232, 236);
    let (a, b, t) = if pan <= 64 { (LEFT, C, pan as f32 / 64.0) } else { (C, RIGHT, (pan - 64) as f32 / 63.0) };
    let m = |x: u8, y: u8| egui::lerp(x as f32..=y as f32, t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

pub(crate) fn pan_text(v: u8) -> String {
    match v {
        64 => "C".to_string(),
        v if v < 64 => format!("L {}", 64 - v),
        v => format!("R {}", v - 64),
    }
}

pub(crate) fn level_text(v: u8) -> String {
    if v == 0 {
        "Off".to_string()
    } else {
        format!("{:.1} dB", 20.0 * (v as f32 / 127.0 * MTAP_LEVEL_MAX).log10())
    }
}

fn fb_text(v: u8) -> String {
    format!("{:.0}% of Feedback", v as f32 / 1.27)
}

/// The block's Time as it plays: the synced note's exact length, else the Time knob.
pub(crate) fn time_ms(card: &Card) -> f32 {
    let b: &ChainBlock = card.block;
    if let (Some(div), Some(bpm)) = (b.sync.as_deref().and_then(TempoDiv::by_id), card.ctx.bpm.filter(|x| *x > 0.0)) {
        return div.ms(bpm);
    }
    card.spec.and_then(|m| m.params[0].value(b.p[0])).unwrap_or(500.0)
}

pub(crate) fn editor(card: &mut Card, ui: &mut egui::Ui) {
    let t_ms = time_ms(card);
    let own = card.block.mtap;
    let mut unit = own.unwrap_or_else(MtapUnit::legacy);
    let before = unit;
    let saved = card.saved().map(|s| s.mtap.unwrap_or_else(MtapUnit::legacy));
    let sel_id = ui.id().with("mtap_sel");
    let mut sel: usize = ui.data(|d| d.get_temp(sel_id)).unwrap_or(0).min(MTAP_TAPS - 1);
    let mut to_original = false;

    ui.horizontal(|ui| {
        let saved_mode = saved.map(|s| s.free()).filter(|f| *f != unit.free());
        let text = saved_mode.map(|f| if f { "Free" } else { "Sync" });
        unsaved::setting_label(ui, LABEL_W, "Taps", 12.0, text);
        let mut free = unit.free();
        if ui.selectable_label(!free, "Sync").on_hover_text("Tap times follow the delay's Time (a share of it)").clicked() {
            free = false;
        }
        if ui.selectable_label(free, "Free").on_hover_text("Tap times in milliseconds, whatever the delay's Time").clicked() {
            free = true;
        }
        unit.set_free(free, t_ms);
        ui.add_space(8.0);
        if own.is_some() {
            if ui.small_button("Original taps").on_hover_text("Back to the original 25 / 50 / 75 / 100 % taps").clicked() {
                to_original = true;
            }
        } else {
            ui.label(RichText::new("Original · drag a tap to make it yours").size(11.0).color(theme::MUTED));
        }
    });
    if to_original {
        card.block.mtap = None;
        card.changed = true;
        return;
    }

    timeline(ui, &mut unit, &mut sel, t_ms);

    ui.horizontal(|ui| {
        unsaved::setting_label(ui, LABEL_W, "Edit tap", 12.0, None);
        for i in 0..MTAP_TAPS {
            let t = unit.taps[i];
            let differs = saved.is_some_and(|s| s.taps[i] != t);
            let fg = if sel == i { theme::BG } else if differs { unsaved::UNSAVED } else { pan_colour(t.pan_cc) };
            let b = egui::Button::new(RichText::new(format!(" {} ", i + 1)).strong().color(fg))
                .fill(if sel == i { pan_colour(t.pan_cc) } else { theme::CARD })
                .min_size(vec2(28.0, 20.0));
            let hover = format!("Tap {}: {:.0} ms, {}, {}", i + 1, unit.tap_ms(i, t_ms), level_text(t.lvl_cc), pan_text(t.pan_cc));
            if ui.add(b).on_hover_text(hover).clicked() {
                sel = i;
            }
        }
    });
    let i = sel;
    time_row(ui, &mut unit, i, t_ms, saved.as_ref());
    let orig = MtapUnit::legacy().taps[i];
    let st = saved.map(|s| s.taps[i]);
    u8_row(ui, ("mtap_lvl", i), "Level", &mut unit.taps[i].lvl_cc, orig.lvl_cc, st.map(|t| t.lvl_cc), level_text);
    u8_row(ui, ("mtap_pan", i), "Pan", &mut unit.taps[i].pan_cc, orig.pan_cc, st.map(|t| t.pan_cc), pan_text);
    u8_row(ui, ("mtap_fb", i), "Feedback", &mut unit.taps[i].fb_cc, 127, st.map(|t| t.fb_cc), fb_text);

    ui.data_mut(|d| d.insert_temp(sel_id, sel));
    if unit != before {
        card.block.mtap = Some(unit);
        card.changed = true;
    }
}

/// Longest time the timeline shows: twice Time in Sync, else enough for the longest tap; held
/// while a tap is dragged so the scale doesn't move under the pointer.
fn span_ms(ui: &egui::Ui, unit: &MtapUnit, t_ms: f32, dragging: bool) -> f32 {
    let id = ui.id().with("mtap_span");
    if dragging {
        if let Some(s) = ui.data(|d| d.get_temp::<f32>(id)) {
            return s;
        }
    }
    let longest = (0..MTAP_TAPS).map(|i| unit.tap_ms(i, t_ms)).fold(0.0_f32, f32::max);
    let s = if unit.free() { (longest * 1.25).max(t_ms * 1.25).clamp(250.0, MTAP_FREE_MS_MAX) } else { (t_ms * 2.0).max(50.0) };
    ui.data_mut(|d| d.insert_temp(id, s));
    s
}

fn timeline(ui: &mut egui::Ui, unit: &mut MtapUnit, sel: &mut usize, t_ms: f32) {
    let drag_id = ui.id().with("mtap_drag");
    let dragging: Option<usize> = ui.data(|d| d.get_temp(drag_id));
    let span = span_ms(ui, unit, t_ms, dragging.is_some());

    let w = (ui.available_width() - LABEL_W - 8.0).clamp(240.0, 440.0);
    let (row, _) = ui.allocate_exact_size(vec2(LABEL_W + 4.0 + w, 82.0), Sense::hover());
    let rect = egui::Rect::from_min_size(row.min + vec2(LABEL_W + 4.0, 2.0), vec2(w, 78.0));
    let resp = ui.interact(rect, ui.id().with("mtap_strip"), Sense::click_and_drag());
    let p = ui.painter_at(rect.expand(2.0));
    p.rect_filled(rect, 6.0, theme::BG);
    p.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Inside);
    let plot = egui::Rect::from_min_max(rect.min + vec2(10.0, 8.0), rect.max - vec2(10.0, 16.0));
    let x_of = |ms: f32| egui::lerp(plot.left()..=plot.right(), (ms / span).clamp(0.0, 1.0));
    let ms_of = |x: f32| ((x - plot.left()) / plot.width()).clamp(0.0, 1.0) * span;
    let y_of = |lvl: u8| egui::lerp(plot.bottom()..=plot.top(), lvl as f32 / 127.0);
    let lvl_of = |y: f32| (((plot.bottom() - y) / plot.height()).clamp(0.0, 1.0) * 127.0).round() as u8;

    if span > MEMORY_MS {
        let x = x_of(MEMORY_MS);
        p.rect_filled(egui::Rect::from_min_max(pos2(x, plot.top()), pos2(plot.right(), plot.bottom())), 0.0, theme::WARN.gamma_multiply(0.08));
        p.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.6)));
    }
    p.line_segment([pos2(plot.left(), plot.bottom()), pos2(plot.right(), plot.bottom())], Stroke::new(1.0_f32, theme::LINE));
    if t_ms <= span {
        let tx = x_of(t_ms);
        let mut y = plot.top();
        while y < plot.bottom() {
            p.line_segment([pos2(tx, y), pos2(tx, (y + 3.0).min(plot.bottom()))], Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.7)));
            y += 6.0;
        }
        p.text(pos2(tx, rect.bottom() - 3.0), egui::Align2::CENTER_BOTTOM, format!("Time {t_ms:.0} ms"), egui::FontId::proportional(10.0), theme::MUTED);
    }
    p.text(pos2(plot.left(), rect.bottom() - 3.0), egui::Align2::LEFT_BOTTOM, "0", egui::FontId::proportional(10.0), theme::MUTED);
    p.text(pos2(plot.right(), rect.bottom() - 3.0), egui::Align2::RIGHT_BOTTOM, format!("{span:.0} ms"), egui::FontId::proportional(10.0), theme::MUTED);

    let pos_of = |u: &MtapUnit, i: usize| pos2(x_of(u.tap_ms(i, t_ms).min(MEMORY_MS)), y_of(u.taps[i].lvl_cc));
    for i in (0..MTAP_TAPS).filter(|i| i != sel).chain(std::iter::once(*sel)) {
        let t = unit.taps[i];
        let c = pan_colour(t.pan_cc);
        let head = pos_of(unit, i);
        let col = if t.lvl_cc == 0 { c.gamma_multiply(0.35) } else { c };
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

    let nearest = |at: egui::Pos2, u: &MtapUnit| -> Option<usize> {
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
                    ui.data_mut(|d| d.insert_temp(drag_id, i));
                }
            }
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(at)) = (dragging, resp.interact_pointer_pos()) {
            unit.set_tap_ms(i, ms_of(at.x).min(MEMORY_MS), t_ms);
            unit.taps[i].lvl_cc = lvl_of(at.y);
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<usize>(drag_id));
    }
    if resp.hovered() {
        let tip = match dragging {
            Some(i) => format!("Tap {}: {:.0} ms · {}", i + 1, unit.tap_ms(i, t_ms), level_text(unit.taps[i].lvl_cc)),
            None => "Drag a tap: sideways for its time, up or down for its level".to_string(),
        };
        resp.on_hover_text_at_pointer(tip);
    }
}

/// The picked tap's time: a share of Time (Sync) or milliseconds (Free).
fn time_row(ui: &mut egui::Ui, unit: &mut MtapUnit, i: usize, t_ms: f32, saved: Option<&MtapUnit>) {
    let free = unit.free();
    let style = |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED);
    let saved_ms = saved.map(|s| s.tap_ms(i, t_ms)).filter(|s| (s - unit.tap_ms(i, t_ms)).abs() > 0.5);
    ui.horizontal(|ui| {
        let text = saved_ms.map(|m| format!("{m:.0} ms"));
        unsaved::setting_label(ui, LABEL_W, "Time", 12.0, text.as_deref());
        let mut r;
        if free {
            let mut ms = unit.tap_ms(i, t_ms);
            let before = ms;
            r = ui.add(rig::primary_slider(ui, &mut ms, 0.0..=MTAP_FREE_MS_MAX).show_value(false));
            if let Some(m) = saved_ms {
                unsaved::saved_tick(ui, &r, m / MTAP_FREE_MS_MAX);
            }
            rig::reset_on_double_click(ui, &mut r, &mut ms, MtapUnit::legacy().tap_ms(i, t_ms));
            apply_wheel_f32(ui, &mut r, &mut ms, 0.0..=MTAP_FREE_MS_MAX, 1.0);
            rig::typable_f32(ui, ("mtap_t", i), READOUT_W, &mut ms, 0.0..=MTAP_FREE_MS_MAX, |v| format!("{v:.0} ms"), |n| n as f32, style);
            if ms != before {
                unit.set_tap_ms(i, ms, t_ms);
            }
        } else {
            let mut share = unit.tap_share(i, t_ms);
            let before = share;
            r = ui.add(rig::primary_slider(ui, &mut share, 0.0..=2.0).show_value(false));
            if let Some(m) = saved_ms {
                unsaved::saved_tick(ui, &r, m / t_ms.max(1.0) / 2.0);
            }
            rig::reset_on_double_click(ui, &mut r, &mut share, MtapUnit::legacy().tap_share(i, t_ms));
            apply_wheel_f32(ui, &mut r, &mut share, 0.0..=2.0, 0.01);
            let fmt = move |v: f32| format!("{:.0}% · {:.0} ms", v * 100.0, (v * t_ms).min(MEMORY_MS));
            rig::typable_f32(ui, ("mtap_t", i), READOUT_W, &mut share, 0.0..=2.0, fmt, |n| n as f32 / 100.0, style);
            if share != before {
                unit.set_tap_share(i, share, t_ms);
            }
        }
        if unit.tap_ms(i, t_ms) > MEMORY_MS + 0.5 {
            r.on_hover_text(format!("Plays at {MEMORY_MS:.0} ms: the longest echo the delay holds"));
        }
    });
}

fn u8_row(ui: &mut egui::Ui, id: impl std::hash::Hash + Copy, label: &str, v: &mut u8, default: u8, saved: Option<u8>, fmt: impl Fn(u8) -> String + Copy) {
    ui.horizontal(|ui| {
        let before = *v;
        let saved = saved.filter(|s| *s != before);
        let text = saved.map(fmt);
        unsaved::setting_label(ui, LABEL_W, label, 12.0, text.as_deref());
        let mut r = ui.add(rig::primary_slider(ui, v, 0..=127).show_value(false));
        if let Some(s) = saved {
            unsaved::saved_tick(ui, &r, s as f32 / 127.0);
        }
        rig::reset_on_double_click(ui, &mut r, v, default);
        apply_wheel_u8_distinct(ui, &mut r, v, 0..=127, fmt);
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            *v = before;
        }
        rig::typable_u8(ui, id, READOUT_W, v, 0..=127, fmt, |t| RichText::new(t).monospace().size(11.5).color(theme::MUTED));
    });
}
