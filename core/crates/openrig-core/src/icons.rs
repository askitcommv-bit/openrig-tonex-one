//! Small vector icons for toolbar buttons, drawn with egui shapes so they never depend on a font
//! having the glyph (Windows, macOS and Linux ship different symbol fonts).
//!
//! [`icon_button`] is a normal egui button (same frame, hover and disabled look as a text
//! button, same height) with an [`Icon`] in place of the text; the action's name belongs in its
//! hover text.

use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Shape, Stroke};

/// The icons OpenRig apps draw on buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Curved arrow pointing back (left).
    Undo,
    /// Curved arrow pointing forward (right).
    Redo,
    /// A window split into a left sidebar, a main area and a bottom strip: the workspace sections.
    Panels,
}

/// Side of the square the icon is drawn in, in points.
pub const ICON_SIZE: f32 = 14.0;

/// Draws `icon` centred in `rect`, `ICON_SIZE` (or smaller if `rect` is) across, in `color`.
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = ICON_SIZE.min(rect.width()).min(rect.height());
    let c = rect.center();
    let stroke = Stroke::new((s / 9.0).max(1.4), color);
    match icon {
        Icon::Undo => paint_turn_arrow(painter, c, s, stroke, false),
        Icon::Redo => paint_turn_arrow(painter, c, s, stroke, true),
        Icon::Panels => {
            let r = Rect::from_center_size(c, vec2(s, s * 0.86));
            painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Middle);
            let x = r.left() + r.width() * 0.36;
            let y = r.top() + r.height() * 0.66;
            painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], stroke);
            painter.line_segment([pos2(x, y), pos2(r.right(), y)], stroke);
        }
    }
}

/// An arrow that heads one way along the top, then turns back down in a half circle: the usual
/// undo shape, mirrored for redo (`forward`).
fn paint_turn_arrow(painter: &egui::Painter, c: Pos2, s: f32, stroke: Stroke, forward: bool) {
    let dir = if forward { -1.0 } else { 1.0 };
    let mx = |x: f32| c.x + dir * x;
    let r = s * 0.30;
    let top = c.y - s * 0.22;
    // The bend: a half circle on the far side, from the top line round to the bottom.
    let centre = pos2(mx(s * 0.12), top + r);
    let n = 14;
    let mut pts = vec![pos2(mx(-s * 0.40), top)];
    for i in 0..=n {
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / n as f32;
        pts.push(pos2(centre.x + dir * r * a.cos(), centre.y + r * a.sin()));
    }
    pts.push(pos2(mx(-s * 0.10), top + 2.0 * r));
    painter.add(Shape::line(pts, stroke));
    // Arrow head at the start of the top line.
    let tip = pos2(mx(-s * 0.44), top);
    let h = s * 0.24;
    painter.add(Shape::line(vec![pos2(mx(-s * 0.44 + h), top - h), tip, pos2(mx(-s * 0.44 + h), top + h)], stroke));
}

/// A button showing `icon` instead of text, as tall as a text button beside it. Disabled when
/// `enabled` is false (drawn faded, not clickable); give it hover text naming the action.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, enabled: bool) -> egui::Response {
    icon_button_colored(ui, icon, enabled, None)
}

/// Like [`icon_button`], with the icon in `color` instead of the button's text colour (e.g. a
/// warning tint while something is hidden).
pub fn icon_button_colored(ui: &mut egui::Ui, icon: Icon, enabled: bool, color: Option<Color32>) -> egui::Response {
    let h = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
    let h = h.max(ui.spacing().interact_size.y);
    let w = h + 2.0 * ui.spacing().button_padding.x.min(6.0);
    let resp = ui.add_enabled(enabled, egui::Button::new("").min_size(vec2(w, h)));
    if ui.is_rect_visible(resp.rect) {
        let fg = if !enabled {
            ui.visuals().weak_text_color().gamma_multiply(0.6)
        } else if let Some(c) = color {
            c
        } else {
            ui.style().interact(&resp).text_color()
        };
        paint(ui.painter(), resp.rect, icon, fg);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: impl FnMut(&mut egui::Ui)) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut f = f;
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| f(ui));
        })
    }

    #[test]
    fn icon_buttons_are_as_tall_as_a_text_button_and_draw_something() {
        let mut heights = (0.0, 0.0);
        let out = run(|ui| {
            ui.horizontal(|ui| {
                heights.0 = ui.button("Reconnect").rect.height();
                for icon in [Icon::Undo, Icon::Redo, Icon::Panels] {
                    let r = icon_button(ui, icon, true);
                    heights.1 = r.rect.height();
                    assert!(r.rect.width() >= r.rect.height(), "{icon:?} button is at least square");
                }
                icon_button(ui, Icon::Undo, false);
            });
        });
        assert_eq!(heights.0, heights.1, "icon buttons line up with text buttons");
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn redo_is_undo_mirrored() {
        let shapes = |icon| {
            let ctx = egui::Context::default();
            let mut v = Vec::new();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                paint(&painter, Rect::from_center_size(Pos2::ZERO, vec2(20.0, 20.0)), icon, Color32::WHITE);
            });
            for s in out.shapes {
                if let Shape::Path(p) = s.shape {
                    v.extend(p.points);
                }
            }
            v
        };
        let undo = shapes(Icon::Undo);
        let redo = shapes(Icon::Redo);
        assert!(!undo.is_empty());
        assert_eq!(undo.len(), redo.len());
        for (u, r) in undo.iter().zip(&redo) {
            assert!((u.x + r.x).abs() < 1e-3 && (u.y - r.y).abs() < 1e-3, "{u:?} vs {r:?}");
        }
        // Undo's arrow head points left (the leftmost point is the tip), redo's right.
        let min_x = undo.iter().map(|p| p.x).fold(f32::MAX, f32::min);
        assert!(min_x < -5.0);
    }
}
