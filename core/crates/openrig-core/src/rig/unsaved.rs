//! Unsaved changes on the rig screen: what differs from the preset as saved on the pedal is marked
//! the way every OpenRig app marks an unsaved preset, in red with a red `*`.
//!
//! - Flow tiles: the app lists what changed per node ([`FlowHost::unsaved`](super::FlowHost::unsaved));
//!   the tile's name turns red with a `*`, and its hover says what changed.
//! - Cards: [`card_header_unsaved`](super::card_header_unsaved) for the title, [`setting_label`] for a
//!   setting's name (red, "Saved: …" on hover) and [`saved_tick`] for where the saved value sits on
//!   its slider.
//!
//! Core only draws; each app knows its own saved preset and says what differs.

use crate::theme;
use eframe::egui::{self, vec2, Color32, RichText, Sense, Stroke};

/// The colour of anything unsaved (the same red as the app's "• unsaved" and its Save button).
pub const UNSAVED: Color32 = theme::ERR;

/// "Unsaved: Mix, On/Off" for a hover, or `None` when nothing changed.
pub fn hover_line(changes: &[String]) -> Option<String> {
    (!changes.is_empty()).then(|| format!("Unsaved: {}", changes.join(", ")))
}

/// `hover` with the unsaved line under it, when there is one.
pub fn with_hover(hover: &str, changes: &[String]) -> String {
    match hover_line(changes) {
        Some(line) if hover.is_empty() => line,
        Some(line) => format!("{hover}\n\n{line}"),
        None => hover.to_string(),
    }
}

/// [`left_label`](super::left_label) for a setting: red when it differs from the saved preset
/// (`saved` = the saved value as shown, e.g. "40%"), with "Saved: 40%" on hover.
pub fn setting_label(ui: &mut egui::Ui, width: f32, text: &str, size: f32, saved: Option<&str>) -> egui::Response {
    let rich = RichText::new(text).size(size);
    let Some(saved) = saved else {
        return super::left_label(ui, width, rich);
    };
    let widget_text: egui::WidgetText = rich.color(UNSAVED).into();
    let galley = widget_text.into_galley(ui, Some(egui::TextWrapMode::Truncate), width, egui::TextStyle::Body);
    let row_h = ui.spacing().interact_size.y.max(galley.size().y);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, UNSAVED);
    }
    crate::adaptive::fit_slider(ui, 64.0);
    resp.on_hover_text(format!("Saved: {saved}"))
}

/// A tick across an egui slider (`slider` = its response) where the saved value sits, at
/// `frac` (0..1) of its range, so it shows how far the setting moved.
pub fn saved_tick(ui: &egui::Ui, slider: &egui::Response, frac: f32) {
    let rect = slider.rect;
    let hr = rect.height() / 2.5; // egui's slider handle radius: the rail ends this far in
    let x = egui::lerp((rect.left() + hr)..=(rect.right() - hr), frac.clamp(0.0, 1.0));
    ui.painter().line_segment(
        [egui::pos2(x, rect.top() + 2.0), egui::pos2(x, rect.bottom() - 2.0)],
        Stroke::new(2.0_f32, UNSAVED.gamma_multiply(0.8)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_lists_changes_under_the_tile_hover() {
        assert_eq!(hover_line(&[]), None);
        let c = vec!["Mix".to_string(), "On/Off".to_string()];
        assert_eq!(with_hover("Delay", &c), "Delay\n\nUnsaved: Mix, On/Off");
        assert_eq!(with_hover("", &c), "Unsaved: Mix, On/Off");
        assert_eq!(with_hover("Delay", &[]), "Delay");
    }
}
