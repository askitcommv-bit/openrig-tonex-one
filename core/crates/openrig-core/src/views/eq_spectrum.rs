//! Live spectrum for the EQ panel: what goes into an EQ and what comes out of it, while you play.
//!
//! The app feeds analysed frames ([`SpectrumFrame`]: [`BANDS`] log bands from 20 Hz to 20 kHz, dBFS
//! per band, energy per band so pink noise reads flat) through [`SpectrumFeed`]; where they come
//! from is the app's business (the ToneX One analyses on the pedal, a PC engine can analyse its own
//! audio). The panel smooths them (rises at once, falls at [`FALL_DB_PER_S`]), paints the input as
//! a dim fill and the output as a bright line behind the parametric curve, and as level columns
//! behind the graphic faders. What is shown ([`SpectrumShow`]: off, input, output or both) is a UI
//! choice kept in [`crate::ui_prefs`].

use eframe::egui::{
    self, pos2, Color32, CornerRadius, Painter, Pos2, Rect, RichText, Shape, Stroke,
};
use serde::{Deserialize, Serialize};

use crate::theme;

/// Bands in a frame: band `k` spans [`band_edge_hz`]`(k)` .. `band_edge_hz(k + 1)`.
pub const BANDS: usize = 64;
/// Levels at or under this read as nothing.
pub const FLOOR_DB: f32 = -96.0;
/// Display range of the spectrum (its own scale, apart from the EQ's ±12 dB).
pub const TOP_DB: f32 = 0.0;
pub const BOTTOM_DB: f32 = -84.0;
/// How fast a level falls once the sound under it stops.
pub const FALL_DB_PER_S: f32 = 36.0;
/// Without a frame for this long the display fades out (the device stopped sending).
const STALE_S: f64 = 0.6;

struct BandTables {
    edge_hz: [f32; BANDS + 1],
    edge_ln: [f32; BANDS + 1],
    center_hz: [f32; BANDS],
}

fn band_tables() -> &'static BandTables {
    static TABLES: std::sync::OnceLock<BandTables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut edge_hz = [0.0f32; BANDS + 1];
        let mut edge_ln = [0.0f32; BANDS + 1];
        let mut center_hz = [0.0f32; BANDS];
        for k in 0..=BANDS {
            let hz = 20.0 * 1000.0_f32.powf(k as f32 / BANDS as f32);
            edge_hz[k] = hz;
            edge_ln[k] = hz.ln();
        }
        for k in 0..BANDS {
            center_hz[k] = 20.0 * 1000.0_f32.powf((k as f32 + 0.5) / BANDS as f32);
        }
        BandTables {
            edge_hz,
            edge_ln,
            center_hz,
        }
    })
}

/// Lower edge of band `k` (k = BANDS is the top edge, 20 kHz).
pub fn band_edge_hz(k: usize) -> f32 {
    if k <= BANDS {
        band_tables().edge_hz[k]
    } else {
        20.0 * 1000.0_f32.powf(k as f32 / BANDS as f32)
    }
}

/// Centre of band `k` on the log axis.
pub fn band_center_hz(k: usize) -> f32 {
    if k < BANDS {
        band_tables().center_hz[k]
    } else {
        20.0 * 1000.0_f32.powf((k as f32 + 0.5) / BANDS as f32)
    }
}

/// Which signals the EQ panel shows live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SpectrumShow {
    Off,
    Input,
    Output,
    #[default]
    Both,
}

impl SpectrumShow {
    pub const ALL: [SpectrumShow; 4] = [
        SpectrumShow::Off,
        SpectrumShow::Input,
        SpectrumShow::Output,
        SpectrumShow::Both,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SpectrumShow::Off => "Off",
            SpectrumShow::Input => "In",
            SpectrumShow::Output => "Out",
            SpectrumShow::Both => "In + Out",
        }
    }

    pub fn hover(self) -> &'static str {
        match self {
            SpectrumShow::Off => "No live signal",
            SpectrumShow::Input => "What goes into the EQ",
            SpectrumShow::Output => "What comes out of the EQ",
            SpectrumShow::Both => "What goes in (dim) and what comes out (bright)",
        }
    }

    pub fn input(self) -> bool {
        matches!(self, SpectrumShow::Input | SpectrumShow::Both)
    }

    pub fn output(self) -> bool {
        matches!(self, SpectrumShow::Output | SpectrumShow::Both)
    }
}

/// The user's choice (remembered between runs).
pub fn show(ctx: &egui::Context) -> SpectrumShow {
    crate::ui_prefs::get(ctx).eq_spectrum
}

pub fn set_show(ctx: &egui::Context, s: SpectrumShow) {
    crate::ui_prefs::update(ctx, |p| p.eq_spectrum = s);
}

/// One analysed frame: dBFS per band of the EQ's input and output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumFrame {
    pub input: [f32; BANDS],
    pub output: [f32; BANDS],
}

impl Default for SpectrumFrame {
    fn default() -> Self {
        Self {
            input: [FLOOR_DB; BANDS],
            output: [FLOOR_DB; BANDS],
        }
    }
}

/// The newest frame and a number that changes with every new one.
#[derive(Debug, Clone, Copy)]
pub struct SpectrumFeed<'a> {
    pub frame: &'a SpectrumFrame,
    pub seq: u64,
}

/// What the panel draws: the frames after ballistics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Smoothed {
    pub levels: SpectrumFrame,
    seq: u64,
    time: f64,
    frame_time: f64,
}

impl Smoothed {
    fn new(time: f64) -> Self {
        Self {
            levels: SpectrumFrame::default(),
            seq: u64::MAX,
            time,
            frame_time: f64::NEG_INFINITY,
        }
    }

    /// Moves to `time`: a new frame raises the levels at once, then they fall at
    /// [`FALL_DB_PER_S`]; without frames for [`STALE_S`] they fall to the floor.
    pub fn advance(&mut self, feed: Option<SpectrumFeed>, time: f64) {
        let dt = (time - self.time).max(0.0) as f32; // the whole time away: an EQ shown again starts clean
        self.time = time;
        let fall = FALL_DB_PER_S * dt;
        for v in self
            .levels
            .input
            .iter_mut()
            .chain(self.levels.output.iter_mut())
        {
            *v = (*v - fall).max(FLOOR_DB);
        }
        if let Some(f) = feed.filter(|f| f.seq != self.seq) {
            self.seq = f.seq;
            self.frame_time = time;
            for (v, n) in self.levels.input.iter_mut().zip(f.frame.input) {
                *v = v.max(n);
            }
            for (v, n) in self.levels.output.iter_mut().zip(f.frame.output) {
                *v = v.max(n);
            }
        }
    }

    /// Still something to draw (a recent frame, or levels still falling).
    pub fn active(&self) -> bool {
        self.time - self.frame_time < STALE_S
            || self
                .levels
                .input
                .iter()
                .chain(self.levels.output.iter())
                .any(|v| *v > BOTTOM_DB)
    }
}

/// The smoothed levels kept for the panel `id`, moved to now with `feed`.
pub fn smoothed(ctx: &egui::Context, id: egui::Id, feed: Option<SpectrumFeed>) -> Smoothed {
    let time = ctx.input(|i| i.time);
    let id = id.with("eq_spectrum");
    let mut s = ctx
        .data(|d| d.get_temp::<Smoothed>(id))
        .unwrap_or_else(|| Smoothed::new(time));
    s.advance(feed, time);
    ctx.data_mut(|d| d.insert_temp(id, s));
    if s.active() {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
    s
}

/// Height share (0 = bottom, 1 = top) of a level on the spectrum's scale.
pub fn level_norm(db: f32) -> f32 {
    ((db - BOTTOM_DB) / (TOP_DB - BOTTOM_DB)).clamp(0.0, 1.0)
}

/// Energy of the frame's bands between `lo_hz` and `hi_hz` (bands cut by the edges count by
/// their share of the band on the log axis), in dBFS.
pub fn band_level(levels: &[f32; BANDS], lo_hz: f32, hi_hz: f32) -> f32 {
    let edge_ln = &band_tables().edge_ln;
    let lo_ln = lo_hz.ln();
    let hi_ln = hi_hz.ln();
    let mut p = 0.0_f64;
    for (k, db) in levels.iter().enumerate() {
        let (b0, b1) = (edge_ln[k], edge_ln[k + 1]);
        let share = ((b1.min(hi_ln) - b0.max(lo_ln)) / (b1 - b0)).clamp(0.0, 1.0);
        if share > 0.0 && *db > FLOOR_DB {
            p += share as f64 * 10f64.powf(*db as f64 / 10.0);
        }
    }
    if p > 0.0 {
        (10.0 * p.log10()) as f32
    } else {
        FLOOR_DB
    }
}

/// The edges around graphic band `i` of `centers`: halfway (on the log axis) to its neighbours.
pub fn graphic_band_range(centers: &[f32], i: usize) -> (f32, f32) {
    let c = centers[i];
    // the half-step to a neighbour on the log axis; the end bands mirror their inner one
    let down = if i > 0 {
        (c / centers[i - 1]).sqrt()
    } else {
        centers.get(1).map_or(2.0_f32.sqrt(), |n| (n / c).sqrt())
    };
    let up = if i + 1 < centers.len() {
        (centers[i + 1] / c).sqrt()
    } else {
        down
    };
    ((c / down).max(20.0), (c * up).min(20_000.0))
}

// The signal is drawn in neutral tones so the EQ's own curve stays the one coloured line:
// what goes in as a dim slate fill, what comes out as a light line.
const IN_FILL: Color32 = Color32::from_rgba_premultiplied(34, 39, 50, 60);
const IN_LINE: Color32 = Color32::from_rgba_premultiplied(84, 92, 108, 120);
const OUT_FILL: Color32 = Color32::from_rgba_premultiplied(30, 33, 38, 40);
const OUT_LINE: Color32 = Color32::from_rgba_premultiplied(190, 198, 212, 210);

/// Sub-steps per band when the curve is drawn (Catmull-Rom through the band centres), so the
/// low bands, a few Hz wide, read as a curve and not as stairs.
const SUBSTEPS: usize = 4;

/// The spectrum behind a response graph. `hz_to_x` places a frequency across `rect`.
pub fn paint_curves(
    p: &Painter,
    rect: Rect,
    s: &Smoothed,
    show: SpectrumShow,
    hz_to_x: impl Fn(f32) -> f32,
) {
    let y = |db: f32| rect.bottom() - level_norm(db) * rect.height();
    let points = |levels: &[f32; BANDS]| -> Vec<Pos2> {
        let at = |k: isize| levels[k.clamp(0, BANDS as isize - 1) as usize];
        let mut pts = Vec::with_capacity(BANDS * SUBSTEPS + 2);
        pts.push(pos2(rect.left(), y(levels[0])));
        for k in 0..BANDS as isize - 1 {
            let (p0, p1, p2, p3) = (at(k - 1), at(k), at(k + 1), at(k + 2));
            let (x1, x2) = (
                hz_to_x(band_center_hz(k as usize)),
                hz_to_x(band_center_hz(k as usize + 1)),
            );
            for j in 0..SUBSTEPS {
                let t = j as f32 / SUBSTEPS as f32;
                let (t2, t3) = (t * t, t * t * t);
                let db = 0.5
                    * (2.0 * p1
                        + (p2 - p0) * t
                        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                        + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3);
                pts.push(pos2(x1 + (x2 - x1) * t, y(db)));
            }
        }
        pts.push(pos2(
            hz_to_x(band_center_hz(BANDS - 1)),
            y(levels[BANDS - 1]),
        ));
        pts.push(pos2(rect.right(), y(levels[BANDS - 1])));
        pts
    };
    let fill_under = |pts: &[Pos2], col: Color32| {
        if pts.len() < 2 {
            return;
        }
        let mut mesh = egui::Mesh::default();
        let bottom = rect.bottom();
        let uv = egui::epaint::WHITE_UV;
        for seg in pts.windows(2) {
            if seg[0].y >= bottom - 0.5 && seg[1].y >= bottom - 0.5 {
                continue;
            }
            let base = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: seg[0],
                uv,
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: seg[1],
                uv,
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pos2(seg[1].x, bottom),
                uv,
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pos2(seg[0].x, bottom),
                uv,
                color: col,
            });
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        if !mesh.indices.is_empty() {
            p.add(Shape::mesh(mesh));
        }
    };
    if show.input() {
        let pts = points(&s.levels.input);
        fill_under(&pts, IN_FILL);
        p.add(Shape::line(pts, Stroke::new(1.0_f32, IN_LINE)));
    }
    if show.output() {
        let pts = points(&s.levels.output);
        if !show.input() {
            fill_under(&pts, OUT_FILL);
        }
        p.add(Shape::line(pts, Stroke::new(1.25_f32, OUT_LINE)));
    }
}

/// Level columns behind one graphic fader `track`, for the band `lo_hz..hi_hz`.
pub fn paint_columns(
    p: &Painter,
    track: Rect,
    s: &Smoothed,
    show: SpectrumShow,
    lo_hz: f32,
    hi_hz: f32,
) {
    let column = |x0: f32, x1: f32, db: f32, fill: Color32, top: Color32| {
        let h = level_norm(db) * track.height();
        if h < 1.0 {
            return;
        }
        let r = Rect::from_min_max(pos2(x0, track.bottom() - h), pos2(x1, track.bottom()));
        p.rect_filled(r, CornerRadius::same(2), fill);
        p.line_segment(
            [pos2(x0, r.top()), pos2(x1, r.top())],
            Stroke::new(1.5_f32, top),
        );
    };
    let cx = track.center().x;
    let half = (track.width() * 0.5 - 4.0).clamp(6.0, 16.0);
    let in_db = band_level(&s.levels.input, lo_hz, hi_hz);
    let out_db = band_level(&s.levels.output, lo_hz, hi_hz);
    let input = (IN_LINE.gamma_multiply(0.4), IN_LINE);
    let output = (OUT_LINE.gamma_multiply(0.32), OUT_LINE);
    match show {
        SpectrumShow::Off => {}
        SpectrumShow::Input => column(cx - half, cx + half, in_db, input.0, input.1),
        SpectrumShow::Output => column(cx - half, cx + half, out_db, output.0, output.1),
        SpectrumShow::Both => {
            column(cx - half, cx - 1.0, in_db, input.0, input.1);
            column(cx + 1.0, cx + half, out_db, output.0, output.1);
        }
    }
}

/// "Live signal: Off | In | Out | In + Out", right-aligned on its own row. Returns the choice.
pub fn show_picker(ui: &mut egui::Ui, live: bool) -> SpectrumShow {
    let mut cur = show(ui.ctx());
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for s in SpectrumShow::ALL.into_iter().rev() {
                let r = crate::widgets::choice_chip(
                    ui,
                    cur == s,
                    RichText::new(s.label()).size(11.0),
                    ui.visuals().selection.bg_fill,
                )
                .on_hover_text(s.hover());
                if r.clicked() && cur != s {
                    cur = s;
                    set_show(ui.ctx(), s);
                }
            }
            let dot = if live && cur != SpectrumShow::Off {
                theme::OK
            } else {
                theme::MUTED
            };
            ui.label(RichText::new("Live signal").size(11.0).color(theme::MUTED));
            ui.label(RichText::new("●").size(9.0).color(dot));
        });
    });
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with(k: usize, db: f32) -> SpectrumFrame {
        let mut f = SpectrumFrame::default();
        f.input[k] = db;
        f.output[k] = db - 6.0;
        f
    }

    #[test]
    fn bands_span_20_hz_to_20_khz_on_a_log_axis() {
        assert!((band_edge_hz(0) - 20.0).abs() < 1e-3);
        assert!((band_edge_hz(BANDS) - 20_000.0).abs() < 1.0);
        assert!(
            (band_center_hz(36) - 1000.0).abs() < 60.0,
            "1 kHz sits in band 36 (fw tests/test_spectrum.c)"
        );
    }

    #[test]
    fn a_frame_rises_at_once_and_falls_at_its_rate() {
        let f = frame_with(36, -20.0);
        let mut s = Smoothed::new(0.0);
        s.advance(Some(SpectrumFeed { frame: &f, seq: 1 }), 0.0);
        assert_eq!(s.levels.input[36], -20.0);
        assert_eq!(s.levels.output[36], -26.0);
        s.advance(Some(SpectrumFeed { frame: &f, seq: 1 }), 0.5);
        assert!(
            (s.levels.input[36] - (-20.0 - FALL_DB_PER_S * 0.5)).abs() < 1e-3,
            "the same frame again does not hold it up"
        );
        assert!(s.active());
        s.advance(None, 4.0);
        assert!(
            !s.active(),
            "no frames: it fades out and stops asking for repaints"
        );
    }

    #[test]
    fn band_level_adds_the_energy_of_the_bands_it_covers() {
        let mut l = [FLOOR_DB; BANDS];
        l[30] = -20.0;
        l[31] = -20.0;
        let both = band_level(&l, band_edge_hz(30), band_edge_hz(32));
        assert!(
            (both - (-20.0 + 3.01)).abs() < 0.05,
            "two equal bands = +3 dB, got {both}"
        );
        let half = band_level(
            &l,
            band_edge_hz(30),
            (band_edge_hz(30) * band_edge_hz(31)).sqrt(),
        );
        assert!(
            (half - (-23.01)).abs() < 0.05,
            "half a band on the log axis = half its energy, got {half}"
        );
        assert_eq!(band_level(&[FLOOR_DB; BANDS], 100.0, 200.0), FLOOR_DB);
    }

    #[test]
    fn graphic_bands_meet_halfway_between_centres() {
        let iso = [
            31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
        ];
        let (lo, hi) = graphic_band_range(&iso, 5);
        assert!((lo - 707.1).abs() < 0.5 && (hi - 1414.2).abs() < 0.5);
        let (lo0, _) = graphic_band_range(&iso, 0);
        let (_, hi9) = graphic_band_range(&iso, 9);
        assert!(
            (lo0 - 22.1).abs() < 0.5,
            "the first band reaches down as far as it reaches up, got {lo0}"
        );
        assert_eq!(hi9, 20_000.0, "the last band stops at 20 kHz");
        let mesa = [80.0, 240.0, 750.0, 2200.0, 6600.0];
        let (l, h) = graphic_band_range(&mesa, 2);
        assert!(
            l < 750.0 && h > 750.0 && (l * h - 750.0_f32 * 750.0).abs() / (750.0 * 750.0) < 0.2
        );
    }
}
