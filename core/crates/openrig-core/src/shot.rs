//! Screenshot capture for demo scenes (desktop only, never in normal use).
//!
//! With the shell in demo mode and `OPENRIG_SHOT_PNG=<file.png>` set, the window renders at one
//! pixel per point at the size the app asked for (`run_app`'s `viewport_size_override`), waits
//! for the layout to settle, saves the frame as a PNG and closes. One point is one pixel, so a
//! 412 × 915 shot is laid out exactly like a 412 × 915 dp phone screen, whatever the display's
//! own scaling. `OPENRIG_SHOT_TOUCH=1` lays the UI out for touch (see [`crate::layout`]).
//! `OPENRIG_SHOT_CLICK=x,y` clicks there first (`x,y x,y` one after the other), for a picture of an
//! open menu.

use std::path::PathBuf;

use eframe::egui;

/// Frames to wait once the window has its size, so animations, scroll areas and panels settle.
const SETTLE_FRAMES: u32 = 24;
/// Between a click and the next one, or the picture: a menu fades in.
const CLICK_FRAMES: u32 = 24;
/// Give up (and close) after this many frames without a screenshot.
const MAX_FRAMES: u32 = 900;

pub(crate) struct ShotCapture {
    path: PathBuf,
    size: egui::Vec2,
    clicks: Vec<egui::Pos2>,
    frame: u32,
    sized_at: Option<u32>,
    requested: bool,
}

impl ShotCapture {
    /// `Some` when `OPENRIG_SHOT_PNG` names a file and the window size was given.
    pub(crate) fn from_env(size: Option<[f32; 2]>) -> Option<Self> {
        if cfg!(target_os = "android") {
            return None;
        }
        let path = std::env::var_os("OPENRIG_SHOT_PNG").filter(|p| !p.is_empty())?;
        let [w, h] = size?;
        Some(Self {
            path: PathBuf::from(path),
            size: egui::vec2(w, h),
            clicks: std::env::var("OPENRIG_SHOT_CLICK").map(|v| clicks(&v)).unwrap_or_default(),
            frame: 0,
            sized_at: None,
            requested: false,
        })
    }

    /// Puts the clicks among what the window got, once its layout has settled.
    pub(crate) fn raw_input(&self, raw: &mut egui::RawInput) {
        let Some(since) = self.sized_at.and_then(|at| self.frame.checked_sub(at)) else { return };
        let Some(at) = since.checked_sub(SETTLE_FRAMES) else { return };
        let Some(&pos) = self.clicks.get((at / CLICK_FRAMES) as usize) else { return };
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        raw.events.extend(match at % CLICK_FRAMES {
            0 => Some(egui::Event::PointerMoved(pos)),
            1 => Some(button(true)),
            2 => Some(button(false)),
            _ => None,
        });
    }

    /// Runs once per frame, before the app draws.
    pub(crate) fn frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        ctx.request_repaint();
        if let Some(image) = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        }) {
            match write_png(&self.path, &image) {
                Ok(()) => eprintln!(
                    "openrig shot: wrote {} ({}x{})",
                    self.path.display(),
                    image.width(),
                    image.height()
                ),
                Err(e) => eprintln!("openrig shot: couldn't write {}: {e}", self.path.display()),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.frame > MAX_FRAMES {
            eprintln!(
                "openrig shot: gave up waiting for the window to reach {:?}",
                self.size
            );
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // `OPENRIG_SHOT_DEBUG=1`: egui marks the widgets that make their parent wider (red), to
        // find what runs off a phone's screen. Debug builds only (egui has no debug style in release).
        #[cfg(debug_assertions)]
        if self.frame == 1 && std::env::var("OPENRIG_SHOT_DEBUG").is_ok_and(|v| v.trim() == "1") {
            ctx.style_mut(|s| s.debug.show_expand_width = true);
        }
        // One pixel per point: the zoom cancels the display's scaling.
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        if (ctx.zoom_factor() - 1.0 / native).abs() > 1e-4 {
            ctx.set_zoom_factor(1.0 / native);
            return;
        }
        let now = ctx.screen_rect().size();
        if (now - self.size).length() > 0.5 {
            self.sized_at = None;
            if self.frame % 10 == 2 {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(self.size));
            }
            return;
        }
        let sized_at = *self.sized_at.get_or_insert(self.frame);
        if !self.requested && self.frame >= sized_at + SETTLE_FRAMES + self.clicks.len() as u32 * CLICK_FRAMES {
            self.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }
}

/// "60,120 300,240"; what isn't a position is left out.
fn clicks(text: &str) -> Vec<egui::Pos2> {
    let pos = |part: &str| {
        let (x, y) = part.split_once(',')?;
        Some(egui::pos2(x.parse().ok()?, y.parse().ok()?))
    };
    text.split_whitespace().filter_map(pos).collect()
}

#[cfg(target_os = "android")]
fn write_png(_path: &std::path::Path, _image: &egui::ColorImage) -> std::io::Result<()> {
    Err(std::io::Error::other("screenshot runs are desktop only"))
}

#[cfg(not(target_os = "android"))]
fn write_png(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, image.width() as u32, image.height() as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(std::io::Error::other)?;
    w.write_image_data(image.as_raw())
        .map_err(std::io::Error::other)?;
    w.finish().map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_come_one_after_the_other_once_the_layout_has_settled() {
        let mut shot = ShotCapture {
            path: PathBuf::new(),
            size: egui::vec2(100.0, 100.0),
            clicks: clicks("60,120 x 300,240"),
            frame: 0,
            sized_at: Some(5),
            requested: false,
        };
        let mut pressed = Vec::new();
        for frame in 0..100 {
            shot.frame = frame;
            let mut raw = egui::RawInput::default();
            shot.raw_input(&mut raw);
            pressed.extend(raw.events.into_iter().filter_map(|e| match e {
                egui::Event::PointerButton { pos, pressed: true, .. } => Some((frame, pos)),
                _ => None,
            }));
        }
        let first = 5 + SETTLE_FRAMES + 1;
        assert_eq!(pressed, [(first, egui::pos2(60.0, 120.0)), (first + CLICK_FRAMES, egui::pos2(300.0, 240.0))]);
    }
}
