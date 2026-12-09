//! Persists an OpenRig desktop application's window geometry (position, size, maximized flag).

use eframe::egui::{self, ViewportBuilder};
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::store;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowState {
    pub fn load(path: &Path) -> Option<Self> {
        let text = store::read_text(path)?;
        let ws: WindowState = serde_json::from_str(&text).ok()?;
        if ws.is_sane() {
            Some(ws)
        } else {
            None
        }
    }

    pub fn save(&self, path: &Path) {
        if !self.is_sane() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = store::write_atomic(path, json.as_bytes());
        }
    }

    fn is_sane(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.x.abs() < 20_000.0
            && self.y.abs() < 20_000.0
            && (400.0..=16_000.0).contains(&self.width)
            && (300.0..=16_000.0).contains(&self.height)
    }

    pub fn capture(
        ctx: &egui::Context,
        prev: Option<&WindowState>,
        default_size: [f32; 2],
    ) -> Option<WindowState> {
        ctx.input(|i| {
            let vp = i.viewport();
            // Minimized or full screen (e.g. a stage view): keep the normal window's size and place.
            if vp.minimized == Some(true) || vp.fullscreen == Some(true) {
                return prev.cloned();
            }
            let maximized = vp.maximized.unwrap_or(false);
            let outer = vp.outer_rect?;
            let inner = vp.inner_rect?;
            if !outer.min.x.is_finite()
                || !outer.min.y.is_finite()
                || outer.min.x <= -30_000.0
                || outer.min.y <= -30_000.0
            {
                return prev.cloned();
            }
            if maximized {
                let (w, h) = prev
                    .map(|p| (p.width, p.height))
                    .unwrap_or((default_size[0], default_size[1]));
                Some(WindowState {
                    x: (outer.min.x + 16.0).round(),
                    y: (outer.min.y + 16.0).round(),
                    width: w,
                    height: h,
                    maximized: true,
                })
            } else if inner.width() >= 400.0 && inner.height() >= 300.0 {
                Some(WindowState {
                    x: outer.min.x.round(),
                    y: outer.min.y.round(),
                    width: inner.width().round(),
                    height: inner.height().round(),
                    maximized: false,
                })
            } else {
                prev.cloned()
            }
        })
    }
}

pub fn apply_to_viewport(
    mut vb: ViewportBuilder,
    path: &Path,
    default_size: [f32; 2],
) -> ViewportBuilder {
    if let Some(ws) = WindowState::load(path) {
        vb = vb
            .with_position([ws.x, ws.y])
            .with_inner_size([ws.width, ws.height]);
        if ws.maximized {
            vb = vb.with_maximized(true);
        }
        vb
    } else {
        vb.with_inner_size(default_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2, Rect, ViewportId, ViewportInfo};

    const PREV: WindowState = WindowState { x: 10.0, y: 20.0, width: 1200.0, height: 800.0, maximized: false };

    /// What `capture` saves for a 1920x1080 window at (100, 80) in the given state.
    fn capture_as(fullscreen: bool, minimized: bool) -> Option<WindowState> {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        let rect = Rect::from_min_size(pos2(100.0, 80.0), vec2(1920.0, 1080.0));
        raw.viewports.insert(
            ViewportId::ROOT,
            ViewportInfo {
                fullscreen: Some(fullscreen),
                minimized: Some(minimized),
                maximized: Some(false),
                outer_rect: Some(rect),
                inner_rect: Some(rect),
                ..Default::default()
            },
        );
        ctx.begin_pass(raw);
        let out = WindowState::capture(&ctx, Some(&PREV), [1200.0, 800.0]);
        let _ = ctx.end_pass();
        out
    }

    #[test]
    fn a_normal_window_is_captured() {
        let ws = capture_as(false, false).unwrap();
        assert_eq!((ws.x, ws.y, ws.width, ws.height), (100.0, 80.0, 1920.0, 1080.0));
    }

    #[test]
    fn full_screen_keeps_the_normal_window_size_and_place() {
        // A full-screen view (ToneX Stage view) quit while full screen must not become the
        // normal window's size at the next launch.
        assert_eq!(capture_as(true, false), Some(PREV));
    }

    #[test]
    fn minimized_keeps_the_normal_window_size_and_place() {
        assert_eq!(capture_as(false, true), Some(PREV));
    }
}
