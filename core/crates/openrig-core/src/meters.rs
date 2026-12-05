//! Live meter rows for dynamics blocks (core 1.14.0): a two-way Gain meter (what the block does to
//! the level against bypass) and In / Out level bars. Each row is a label column, a bar and a
//! readout, so it lines up with the inspector's slider rows. The app passes the values; nothing
//! here knows about a device.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// Width of the label column (matches the inspector's setting labels).
pub const LABEL_W: f32 = 128.0;
/// Room for the readout right of a bar.
const VALUE_W: f32 = 72.0;

fn row_label(ui: &mut egui::Ui, text: &str) {
    let (lab, _) = ui.allocate_exact_size(vec2(LABEL_W, 16.0), Sense::hover());
    ui.painter().text(pos2(lab.left(), lab.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(12.0), theme::MUTED);
}

fn bar_rect(ui: &mut egui::Ui, h: f32) -> (egui::Rect, egui::Response) {
    let w = (ui.available_width() - VALUE_W).max(80.0);
    ui.allocate_exact_size(vec2(w, h), Sense::hover())
}

fn track(p: &egui::Painter, rect: egui::Rect) {
    p.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(28, 30, 36));
}

fn frame(p: &egui::Painter, rect: egui::Rect) {
    p.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0_f32, Color32::from_rgb(55, 58, 66)), egui::StrokeKind::Inside);
}

/// Two-way Gain row: what a dynamics block does to the level right now, against bypass. 0 dB in
/// the middle; orange to the left when it turns the signal down, green to the right when it lifts
/// it (a compressor's sustain on a fading note). Marks every 6 dB up to `scale_db` each way.
/// `gain_db` is `None` when the block is off.
pub fn gain_meter(ui: &mut egui::Ui, label: &str, gain_db: Option<f32>, scale_db: f32) -> egui::Response {
    ui.horizontal(|ui| {
        row_label(ui, label);
        let (rect, resp) = bar_rect(ui, 12.0);
        let p = ui.painter();
        track(p, rect);
        let cx = rect.center().x;
        let half = rect.width() * 0.5;
        if let Some(g) = gain_db {
            let frac = (g / scale_db).clamp(-1.0, 1.0);
            if frac.abs() > 0.004 {
                let x = cx + half * frac;
                let fill = egui::Rect::from_min_max(pos2(cx.min(x), rect.top() + 1.0), pos2(cx.max(x), rect.bottom() - 1.0));
                p.rect_filled(fill, CornerRadius::same(2), if g < 0.0 { theme::WARN } else { theme::OK });
            }
        }
        let mut mark = 6.0_f32;
        while mark < scale_db - 0.1 {
            for sgn in [-1.0_f32, 1.0] {
                let x = cx + sgn * half * mark / scale_db;
                p.line_segment([pos2(x, rect.top() + 3.0), pos2(x, rect.bottom() - 3.0)], Stroke::new(1.0_f32, Color32::from_rgb(70, 74, 84)));
            }
            mark += 6.0;
        }
        p.line_segment([pos2(cx, rect.top()), pos2(cx, rect.bottom())], Stroke::new(1.5_f32, Color32::from_rgb(120, 124, 136)));
        frame(p, rect);
        let (txt, col) = match gain_db {
            None => ("off".to_string(), theme::MUTED),
            Some(g) if g.abs() < 0.25 => ("0 dB".to_string(), theme::MUTED),
            Some(g) => (format!("{g:+.1} dB"), if g < 0.0 { theme::WARN } else { theme::OK }),
        };
        ui.label(RichText::new(txt).monospace().size(11.5).color(col));
        resp.on_hover_text(format!(
            "What it does to your level right now, compared with bypass.\n\
             Orange (left): turning the signal down, e.g. a hard pick. Green (right): lifting it, e.g. a fading note (sustain).\n\
             Marks every 6 dB, up to {scale_db:.0} dB each way."
        ))
    })
    .inner
}

/// Level row: peak level `db` in dBFS on a -60..0 dB bar (`None` = silent or off), green / orange
/// above -12 / red above -3.
pub fn level_row(ui: &mut egui::Ui, label: &str, db: Option<f32>, hint: &str) -> egui::Response {
    ui.horizontal(|ui| {
        row_label(ui, label);
        let (rect, resp) = bar_rect(ui, 6.0);
        let p = ui.painter();
        track(p, rect);
        if let Some(d) = db {
            let frac = ((d + 60.0) / 60.0).clamp(0.0, 1.0);
            if frac > 0.004 {
                let mut fill = rect;
                fill.max.x = rect.min.x + rect.width() * frac;
                let col = if d > -3.0 { theme::ERR } else if d > -12.0 { theme::WARN } else { theme::OK };
                p.rect_filled(fill, CornerRadius::same(2), col);
            }
        }
        frame(p, rect);
        let txt = db.map_or("-".to_string(), |d| format!("{d:.0} dB"));
        ui.label(RichText::new(txt).monospace().size(11.5).color(theme::MUTED));
        resp.on_hover_text(hint)
    })
    .inner
}
