//! The rig toolbar above the signal flow (bypass, tuner, tap tempo, DSP load…). Each app puts its
//! own controls in it; these pieces keep the frame, the pills and the load read-out identical.

use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};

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
