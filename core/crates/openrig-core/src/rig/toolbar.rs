//! The rig toolbar above the signal flow (bypass, tuner, tap tempo, DSP load…). Each app puts its
//! own controls in it; these pieces keep the frame, the pills and the load read-out identical.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// The toolbar frame. Put pills in `add_contents`; use [`right_side`] for status at the far right.
pub fn toolbar<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::default()
        .fill(theme::PANEL)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, add_contents)
        .inner
}

/// A toolbar button: bold text in `color`.
pub fn pill(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(label).strong().size(11.5).color(color)))
}

/// An on/off toolbar button: `on_color` when on, muted when off.
pub fn toggle_pill(ui: &mut egui::Ui, on: bool, on_label: &str, off_label: &str, on_color: Color32) -> egui::Response {
    pill(ui, if on { on_label } else { off_label }, if on { on_color } else { theme::MUTED })
}

/// Lays out `add_contents` from the right edge of the current row.
pub fn right_side<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_contents).inner
}

/// Colour for a DSP / CPU load percentage.
pub fn load_color(pct: u8) -> Color32 {
    if pct >= 90 {
        theme::ERR
    } else if pct >= 75 {
        theme::WARN
    } else {
        theme::OK
    }
}

/// "DSP 54%" in the load colour.
pub fn dsp_badge(ui: &mut egui::Ui, pct: u8, hover: &str) -> egui::Response {
    ui.label(RichText::new(format!("DSP {pct}%")).monospace().strong().size(12.0).color(load_color(pct))).on_hover_text(hover)
}

/// The red warning strip shown under the toolbar when the DSP is nearly out of headroom.
pub fn high_load_banner(ui: &mut egui::Ui, text: &str) {
    egui::Frame::default()
        .fill(Color32::from_rgb(72, 32, 32))
        .stroke(Stroke::new(1.2_f32, theme::ERR))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(text).strong().size(11.5).color(theme::ERR));
            });
        });
}

/// What the tuner bar shows.
#[derive(Debug, Clone, Default)]
pub struct TunerReadout {
    /// A note is locked (a single string is ringing).
    pub locked: bool,
    /// The note, e.g. "E2".
    pub note: String,
    /// How far off, in cents (−50..50).
    pub cents: i32,
    /// The exact pitch, when the app knows it.
    pub freq_hz: Option<f32>,
    /// The output is muted while tuning.
    pub muted: bool,
    /// The app can switch muting from the bar (the header then works as a button).
    pub can_mute: bool,
}

/// What the user did on the tuner bar.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TunerBarResponse {
    pub exit: bool,
    pub toggle_mute: bool,
}

/// The cyan tuner strip under the rig toolbar: header, note, an LED-style cents bar and how to
/// turn the peg. Every OpenRig app shows its tuner with this.
pub fn tuner_bar(ui: &mut egui::Ui, t: &TunerReadout) -> TunerBarResponse {
    const CYAN: Color32 = Color32::from_rgb(65, 225, 235);
    let mut r = TunerBarResponse::default();
    egui::Frame::default()
        .fill(Color32::from_rgb(22, 28, 34))
        .stroke(Stroke::new(1.0_f32, CYAN))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let hdr = RichText::new(if t.muted { "TUNER (MUTED)" } else { "TUNER (LIVE)" }).strong().size(11.5).color(CYAN);
                if t.can_mute {
                    let hover = if t.muted { "The output is muted while you tune · click: hear the guitar while tuning" } else { "You hear the guitar while tuning · click: mute the output while tuning" };
                    if ui.add(egui::Button::new(hdr).frame(false)).on_hover_text(hover).clicked() {
                        r.toggle_mute = true;
                    }
                } else {
                    ui.label(hdr);
                }
                ui.add_space(8.0);
                let in_tune = t.locked && t.cents.abs() <= 4;
                let note_col = if in_tune { theme::OK } else if t.locked { theme::TEXT } else { theme::MUTED };
                let note = if t.locked { t.note.as_str() } else { "--" };
                ui.add_sized([42.0, 20.0], egui::Label::new(RichText::new(note).strong().monospace().size(18.0).color(note_col)));

                let (rect, _) = ui.allocate_exact_size(vec2(220.0, 16.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(16, 18, 24));
                let cx = rect.center().x;
                p.line_segment([pos2(cx, rect.top() + 1.0), pos2(cx, rect.bottom() - 1.0)], Stroke::new(1.5_f32, theme::OK));
                if t.locked {
                    let frac = (t.cents as f32 / 50.0).clamp(-1.0, 1.0);
                    let nx = cx + frac * (rect.width() * 0.46);
                    let ncol = if in_tune { theme::OK } else if t.cents.abs() <= 15 { theme::WARN } else { theme::ERR };
                    p.circle_filled(pos2(nx, rect.center().y), 5.5, ncol);
                }
                p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0_f32, Color32::from_rgb(55, 62, 72)), egui::StrokeKind::Inside);

                let mut txt = if !t.locked {
                    "Pluck a string…".to_string()
                } else if in_tune {
                    format!("{:+}c · IN TUNE", t.cents)
                } else if t.cents < 0 {
                    format!("{:+}c · FLAT (tune up)", t.cents)
                } else {
                    format!("{:+}c · SHARP (tune down)", t.cents)
                };
                if let (true, Some(hz)) = (t.locked, t.freq_hz) {
                    txt.push_str(&format!(" · {hz:.1} Hz"));
                }
                ui.label(RichText::new(txt).monospace().size(11.5).color(if in_tune { theme::OK } else { theme::MUTED }));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Exit Tuner").clicked() {
                        r.exit = true;
                    }
                });
            });
        });
    r
}
