//! The part of the window the system leaves free (Android's status and navigation bars, a display
//! cutout), as egui's screen rectangle.
//!
//! On Android the shell narrows egui's `screen_rect` to it before every frame, so every panel,
//! window, popup and tooltip stays clear of the bars on all four sides while the background is
//! still drawn under them (the clear colour). Pure maths here so it's tested on every OS.

use eframe::egui::{pos2, Rect};

/// `screen` (points, the whole window) narrowed to `content_px` (`[left, top, right, bottom]` in
/// physical pixels, Android's content rectangle) at `pixels_per_point`. `None` when the content
/// rectangle isn't known yet, is empty, or covers the whole window (nothing to change).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn content_screen_rect(screen: Rect, content_px: [i32; 4], pixels_per_point: f32) -> Option<Rect> {
    let [l, t, r, b] = content_px;
    if r <= l || b <= t || !(pixels_per_point.is_finite() && pixels_per_point > 0.0) {
        return None;
    }
    let ppp = pixels_per_point;
    let free = Rect::from_min_max(pos2(l as f32 / ppp, t as f32 / ppp), pos2(r as f32 / ppp, b as f32 / ppp))
        .intersect(screen);
    if free.width() < 1.0 || free.height() < 1.0 {
        return None;
    }
    // Sub-point differences are rounding, not a bar.
    let same = (free.min - screen.min).length() < 0.5 && (free.max - screen.max).length() < 0.5;
    (!same).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, vec2};

    const SCREEN: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1000.0, 600.0) };

    #[test]
    fn bars_on_any_side_are_cut_off_in_points() {
        // 2000 x 1200 px at 2 px per point; a 48 px status bar, a 116 px navigation bar at the
        // bottom and a 90 px cutout on the left (landscape phone).
        let free = content_screen_rect(SCREEN, [90, 48, 2000, 1084], 2.0).unwrap();
        assert_eq!(free, Rect::from_min_max(pos2(45.0, 24.0), pos2(1000.0, 542.0)));
    }

    #[test]
    fn unknown_empty_or_full_content_changes_nothing() {
        assert_eq!(content_screen_rect(SCREEN, [0, 0, 0, 0], 2.0), None, "not reported yet");
        assert_eq!(content_screen_rect(SCREEN, [10, 10, 5, 5], 2.0), None, "empty");
        assert_eq!(content_screen_rect(SCREEN, [0, 0, 2000, 1200], 2.0), None, "no bars");
        assert_eq!(content_screen_rect(SCREEN, [0, 0, 2000, 1200], 0.0), None, "no scale");
    }

    /// egui lays out panels, windows and the central panel inside a screen rect that doesn't start
    /// at 0,0, which is what keeps them out of the bars.
    #[test]
    fn egui_keeps_panels_and_windows_inside_a_shifted_screen() {
        let free = Rect::from_min_max(pos2(45.0, 24.0), pos2(1000.0, 542.0));
        let ctx = egui::Context::default();
        let mut rects = (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING);
        for _ in 0..3 {
            let raw = egui::RawInput { screen_rect: Some(free), ..Default::default() };
            let _ = ctx.run(raw, |ctx| {
                let top = egui::TopBottomPanel::top("top").show(ctx, |ui| ui.label("bar")).response.rect;
                let central = egui::CentralPanel::default().show(ctx, |ui| ui.label("body")).response.rect;
                let win = egui::Window::new("dialog")
                    .default_pos(pos2(0.0, 0.0))
                    .default_size(vec2(200.0, 100.0))
                    .show(ctx, |ui| ui.label("hello"))
                    .map(|r| r.response.rect)
                    .unwrap_or(Rect::NOTHING);
                rects = (top, central, win);
            });
        }
        let (top, central, win) = rects;
        assert!(top.min.y >= free.min.y && top.min.x >= free.min.x, "top panel {top:?}");
        assert!(free.contains_rect(central), "central panel {central:?}");
        assert!(win.min.x >= free.min.x && win.min.y >= free.min.y, "window {win:?}");
    }
}
