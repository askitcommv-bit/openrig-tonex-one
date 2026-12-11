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
    /// Three lines with a dot before each: a list (of presets, say).
    List,
    /// Three boxes joined by a line: a signal chain.
    Flow,
    /// Three slider tracks with their knobs: settings to edit.
    Sliders,
    /// A spotlight over a stage: play live.
    Stage,
    /// Three dots in a row: more actions.
    More,
    /// Three lines: open a menu or drawer.
    Menu,
    /// An arrow pointing left: back.
    Back,
    /// Two columns of dots: drag here to move.
    Grip,
}

/// Side of the square the icon is drawn in, in points.
pub const ICON_SIZE: f32 = 14.0;

/// Draws `icon` centred in `rect`, `ICON_SIZE` (or smaller if `rect` is) across, in `color`.
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    paint_sized(painter, rect, icon, color, ICON_SIZE);
}

/// Draws `icon` centred in `rect`, `size` points across (or smaller if `rect` is), in `color`.
pub fn paint_sized(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32, size: f32) {
    let s = size.min(rect.width()).min(rect.height());
    let c = rect.center();
    let stroke = Stroke::new((s / 9.0).max(1.4), color);
    let seg = |a: Pos2, b: Pos2| painter.line_segment([a, b], stroke);
    match icon {
        Icon::List => {
            for i in -1..=1 {
                let y = c.y + i as f32 * s * 0.32;
                painter.circle_filled(pos2(c.x - s * 0.40, y), stroke.width * 0.85, color);
                seg(pos2(c.x - s * 0.20, y), pos2(c.x + s * 0.48, y));
            }
        }
        Icon::Flow => {
            let b = s * 0.26;
            for i in -1..=1 {
                let x = c.x + i as f32 * s * 0.38;
                painter.rect_stroke(Rect::from_center_size(pos2(x, c.y), vec2(b, b)), 1.5, stroke, egui::StrokeKind::Middle);
                if i < 1 {
                    seg(pos2(x + b * 0.5, c.y), pos2(x + s * 0.38 - b * 0.5, c.y));
                }
            }
        }
        Icon::Sliders => {
            for (i, k) in [(-1, 0.25), (0, -0.2), (1, 0.1)] {
                let x = c.x + i as f32 * s * 0.34;
                seg(pos2(x, c.y - s * 0.46), pos2(x, c.y + s * 0.46));
                painter.circle_filled(pos2(x, c.y + k * s), stroke.width * 2.0, color);
            }
        }
        Icon::Stage => {
            // A light at the top casting a cone onto a floor line.
            painter.circle_filled(pos2(c.x, c.y - s * 0.38), stroke.width * 1.4, color);
            seg(pos2(c.x - s * 0.06, c.y - s * 0.28), pos2(c.x - s * 0.36, c.y + s * 0.30));
            seg(pos2(c.x + s * 0.06, c.y - s * 0.28), pos2(c.x + s * 0.36, c.y + s * 0.30));
            seg(pos2(c.x - s * 0.50, c.y + s * 0.42), pos2(c.x + s * 0.50, c.y + s * 0.42));
        }
        Icon::More => {
            for i in -1..=1 {
                painter.circle_filled(pos2(c.x + i as f32 * s * 0.36, c.y), stroke.width * 1.15, color);
            }
        }
        Icon::Menu => {
            for i in -1..=1 {
                let y = c.y + i as f32 * s * 0.32;
                seg(pos2(c.x - s * 0.46, y), pos2(c.x + s * 0.46, y));
            }
        }
        Icon::Back => {
            seg(pos2(c.x - s * 0.42, c.y), pos2(c.x + s * 0.44, c.y));
            seg(pos2(c.x - s * 0.42, c.y), pos2(c.x - s * 0.06, c.y - s * 0.36));
            seg(pos2(c.x - s * 0.42, c.y), pos2(c.x - s * 0.06, c.y + s * 0.36));
        }
        Icon::Grip => {
            for col in [-1.0, 1.0] {
                for row in -1..=1 {
                    painter.circle_filled(pos2(c.x + col * s * 0.16, c.y + row as f32 * s * 0.30), stroke.width * 0.9, color);
                }
            }
        }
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
