//! Setting rows: a label column, a slider and a typable readout, all from a catalogue
//! [`ParamSpec`] (readout, parse, default, range). Red label and saved tick when the value
//! differs from the saved one, double-click resets, wheel / arrows step by one visible readout
//! step, right-click opens the host's mapping menu.

use super::{Card, KnobLimit, MapTarget, LABEL_W, READOUT_W};
use crate::rig::{self, unsaved};
use crate::theme;
use crate::widgets::apply_wheel_u8_distinct;
use eframe::egui::{self, RichText};
use openrig_fx::catalog::ParamSpec;

/// Where a row's parts landed (tests click them).
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowRects {
    pub slider: egui::Rect,
    pub readout: egui::Rect,
}

/// One setting row; returns whether `value` changed, and where its parts are.
#[allow(clippy::too_many_arguments)]
pub(crate) fn setting_row(
    card: &mut Card,
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    p: &ParamSpec,
    value: &mut u8,
    saved: Option<u8>,
    limit: Option<&KnobLimit>,
    target: Option<MapTarget>,
) -> (bool, RowRects) {
    let before = (*value).clamp(p.min, p.max);
    let mut v = before;
    let lim = limit.map_or(p.max, |l| l.max.clamp(p.min, p.max));
    let at = |v: u8| v.saturating_sub(p.min) as f32 / (p.max - p.min).max(1) as f32;
    let saved = saved.filter(|s| *s != before);
    let mut changed = false;
    let mut rects = RowRects {
        slider: egui::Rect::NOTHING,
        readout: egui::Rect::NOTHING,
    };
    ui.horizontal(|ui| {
        let saved_text = saved.map(|s| p.format(s));
        let lbl = unsaved::setting_label(ui, LABEL_W, label, 12.0, saved_text.as_deref());
        // primary_slider keeps the widget enabled (right-click menus open) while ignoring
        // non-primary buttons.
        let mut r = ui.add(rig::primary_slider(ui, &mut v, p.values()).show_value(false));
        if let Some(s) = saved {
            unsaved::saved_tick(ui, &r, at(s));
        }
        rig::reset_on_double_click(ui, &mut r, &mut v, p.default.min(lim));
        apply_wheel_u8_distinct(ui, &mut r, &mut v, p.values(), |x| p.format(x));
        if r.changed() && !rig::slider_change_is_primary(ui, &r) {
            v = before;
        }
        if lim < p.max {
            if v > lim {
                v = lim;
            }
            let rect = r.rect;
            let hr = rect.height() / 2.5; // egui's slider handle radius: the rail ends this far in
            let x = egui::lerp(
                (rect.left() + hr)..=(rect.right() - hr),
                at(lim),
            );
            let painter = ui.painter();
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, rect.center().y - 3.0),
                    egui::pos2(rect.right() - hr, rect.center().y + 3.0),
                ),
                2.0,
                theme::BG.gamma_multiply(0.85),
            );
            painter.line_segment(
                [
                    egui::pos2(x, rect.top() + 1.0),
                    egui::pos2(x, rect.bottom() - 1.0),
                ],
                egui::Stroke::new(2.0_f32, theme::WARN),
            );
            if let Some(l) = limit {
                r = r.on_hover_text(l.hover.as_str());
            }
        }
        rects.slider = r.rect;
        let x0 = ui.cursor().left();
        let typed = rig::typable_u8_parse(
            ui,
            ("v", &id),
            READOUT_W,
            &mut v,
            p.min..=lim,
            |x| p.format(x),
            |t| p.parse(t),
            |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED),
        );
        rects.readout = egui::Rect::from_x_y_ranges(x0..=ui.cursor().left(), r.rect.y_range());
        changed = typed || (v != before && rig::slider_change_is_primary(ui, &r));
        if let Some(t) = target {
            card.mapping(ui, t, &[&r, &lbl]);
        }
    });
    if let Some(note) = limit.and_then(|l| l.note.as_deref()) {
        ui.horizontal(|ui| {
            ui.add_space(LABEL_W + 4.0);
            ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        });
    }
    if changed && v != *value {
        *value = v;
        (true, rects)
    } else {
        (false, rects)
    }
}

/// Knob `pidx` of the block's model. Moving the tempo knob (or typing into it) turns sync off.
pub(crate) fn knob_row(card: &mut Card, ui: &mut egui::Ui, pidx: usize) -> RowRects {
    let Some(spec) = card.spec else {
        return RowRects {
            slider: egui::Rect::NOTHING,
            readout: egui::Rect::NOTHING,
        };
    };
    let p = &spec.params[pidx];
    let saved = card.saved().map(|s| s.p[pidx]);
    let limit = card.host.knob_limit(card.block, pidx);
    let mut v = card.block.p[pidx];
    let (changed, rects) = setting_row(
        card,
        ui,
        ("knob", pidx),
        p.label,
        p,
        &mut v,
        saved,
        limit.as_ref(),
        Some(MapTarget::Knob(pidx)),
    );
    if changed {
        card.block.p[pidx] = v;
        if p.tempo.is_some() {
            card.block.sync = None;
        }
        card.changed = true;
    }
    rects
}
