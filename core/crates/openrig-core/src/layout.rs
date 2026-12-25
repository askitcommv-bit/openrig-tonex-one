//! How the UI is laid out for the window it has: one place decides, every view reads the answer.
//!
//! The shell classifies the window once per frame ([`publish`], from egui's screen rectangle,
//! which on Android is already the part the system bars leave free) and apps read it with [`get`]
//! and pass it down. Three size classes, by width (Material's breakpoints):
//!
//! - [`SizeClass::Compact`]: under 600 points wide, or under 480 tall (a phone either way up).
//!   One pane at a time with a navigation bar ([`Nav::BottomBar`] upright, [`Nav::Rail`] sideways).
//! - [`SizeClass::Medium`]: 600 to 839 wide (a tablet upright, an unfolded foldable).
//! - [`SizeClass::Expanded`]: 840 and wider (a tablet sideways, every desktop window: the desktop
//!   apps' minimum width is above it, so desktop layouts never change).
//!
//! Touch is separate from size: it comes from the platform (Android), never from the window size,
//! so a narrow desktop window is still laid out for a mouse. With touch the shell applies
//! [`crate::theme::apply_touch`] once (finger-sized controls, larger text) and views drop
//! hover-only affordances: [`Layout::hint`] picks the wording, [`crate::widgets::more_button`]
//! opens a control's right-click menu, and egui opens context menus on a long press.

use std::sync::OnceLock;

use eframe::egui;

/// Least width of a medium window (points).
pub const MEDIUM_MIN_W: f32 = 600.0;
/// Least width of an expanded window (points).
pub const EXPANDED_MIN_W: f32 = 840.0;
/// A window shorter than this is a phone held sideways: compact whatever its width.
pub const COMPACT_MAX_H: f32 = 480.0;
/// Least height of anything a finger taps (points; Apple's 44, close to Material's 48 with spacing).
pub const TOUCH_TARGET: f32 = 44.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeClass {
    Compact,
    Medium,
    Expanded,
}

/// Where a compact layout's navigation goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// No navigation bar: every pane fits at once.
    None,
    /// Along the bottom (a phone upright).
    BottomBar,
    /// Down the left side (a phone sideways, where height is short).
    Rail,
}

/// The window's layout: size class, orientation and input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub class: SizeClass,
    /// Taller than wide.
    pub portrait: bool,
    /// The screen is touched (Android, or a screenshot run that asks for it).
    pub touch: bool,
    /// The free area in points.
    pub size: egui::Vec2,
}

impl Default for Layout {
    /// A desktop window (expanded, mouse).
    fn default() -> Self {
        Self {
            class: SizeClass::Expanded,
            portrait: false,
            touch: false,
            size: egui::vec2(1280.0, 800.0),
        }
    }
}

impl Layout {
    /// The layout for a free area of `size` points.
    pub fn classify(size: egui::Vec2, touch: bool) -> Self {
        let class = if size.x < MEDIUM_MIN_W || size.y < COMPACT_MAX_H {
            SizeClass::Compact
        } else if size.x < EXPANDED_MIN_W {
            SizeClass::Medium
        } else {
            SizeClass::Expanded
        };
        Self {
            class,
            portrait: size.y > size.x,
            touch,
            size,
        }
    }

    pub fn compact(self) -> bool {
        self.class == SizeClass::Compact
    }

    pub fn medium(self) -> bool {
        self.class == SizeClass::Medium
    }

    pub fn expanded(self) -> bool {
        self.class == SizeClass::Expanded
    }

    /// Expanded with a mouse: the desktop layout, unchanged.
    pub fn desktop(self) -> bool {
        self.expanded() && !self.touch
    }

    /// Where the navigation goes ([`Nav::None`] unless compact).
    pub fn nav(self) -> Nav {
        match (self.class, self.portrait) {
            (SizeClass::Compact, true) => Nav::BottomBar,
            (SizeClass::Compact, false) => Nav::Rail,
            _ => Nav::None,
        }
    }

    /// Least height of a tappable control: [`TOUCH_TARGET`] on touch, none with a mouse.
    pub fn target(self) -> f32 {
        if self.touch {
            TOUCH_TARGET
        } else {
            0.0
        }
    }

    /// `mouse` or `touch` wording for a hint ("Right-click: Map MIDI" / "Long-press: Map MIDI").
    pub fn hint<'a>(self, mouse: &'a str, touch: &'a str) -> &'a str {
        if self.touch {
            touch
        } else {
            mouse
        }
    }
}

/// Whether the screen is touched: always on Android; on desktop only for a screenshot run with
/// `OPENRIG_SHOT_TOUCH=1` (to render the touch layouts).
pub fn touch_input() -> bool {
    static TOUCH: OnceLock<bool> = OnceLock::new();
    *TOUCH.get_or_init(|| {
        cfg!(target_os = "android")
            || (std::env::var_os("OPENRIG_SHOT").is_some_and(|s| !s.is_empty())
                && std::env::var("OPENRIG_SHOT_TOUCH").is_ok_and(|v| v.trim() == "1"))
    })
}

fn id() -> egui::Id {
    egui::Id::new("openrig_layout")
}

/// This frame's layout (the desktop default until the shell has published one).
pub fn get(ctx: &egui::Context) -> Layout {
    ctx.data(|d| d.get_temp::<Layout>(id())).unwrap_or_default()
}

/// Classifies the window for this frame (the shell calls it before the app draws). Touch styling
/// is applied the first time touch is seen.
pub(crate) fn publish(ctx: &egui::Context) {
    set(ctx, Layout::classify(ctx.screen_rect().size(), touch_input()));
}

/// Lays the app out as `layout`. The shell does this for the real window; tests of a phone or
/// tablet screen do it themselves.
pub fn set(ctx: &egui::Context, layout: Layout) {
    let before = ctx.data(|d| d.get_temp::<Layout>(id()));
    if before != Some(layout) {
        if layout.touch && before.is_none_or(|b| !b.touch) {
            crate::theme::apply_touch(ctx);
        }
        ctx.data_mut(|d| d.insert_temp(id(), layout));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    fn class(w: f32, h: f32) -> SizeClass {
        Layout::classify(vec2(w, h), true).class
    }

    #[test]
    fn phones_are_compact_either_way_up() {
        assert_eq!(class(412.0, 915.0), SizeClass::Compact, "phone upright");
        assert_eq!(
            class(360.0, 740.0),
            SizeClass::Compact,
            "small phone upright"
        );
        assert_eq!(
            class(915.0, 412.0),
            SizeClass::Compact,
            "phone sideways: short, though wide"
        );
        assert_eq!(
            Layout::classify(vec2(412.0, 915.0), true).nav(),
            Nav::BottomBar
        );
        assert_eq!(Layout::classify(vec2(915.0, 412.0), true).nav(), Nav::Rail);
    }

    #[test]
    fn tablets_are_medium_upright_and_expanded_sideways() {
        assert_eq!(class(800.0, 1280.0), SizeClass::Medium);
        assert_eq!(class(1280.0, 800.0), SizeClass::Expanded);
        assert_eq!(
            class(1333.0, 800.0),
            SizeClass::Expanded,
            "HONOR Pad 8 at 1.5 px per point"
        );
        assert_eq!(Layout::classify(vec2(800.0, 1280.0), true).nav(), Nav::None);
    }

    #[test]
    fn every_desktop_window_keeps_the_desktop_layout() {
        // The apps' smallest desktop window is 900 x 560.
        for (w, h) in [
            (900.0, 560.0),
            (1280.0, 800.0),
            (1440.0, 900.0),
            (3840.0, 2160.0),
        ] {
            let l = Layout::classify(vec2(w, h), false);
            assert!(l.desktop(), "{w}x{h}");
            assert_eq!(l.target(), 0.0);
            assert_eq!(l.hint("click", "tap"), "click");
        }
    }

    #[test]
    fn touch_asks_for_finger_sized_targets_and_touch_wording() {
        let l = Layout::classify(vec2(1280.0, 800.0), true);
        assert!(!l.desktop());
        assert_eq!(l.target(), TOUCH_TARGET);
        assert_eq!(l.hint("Right-click", "Long-press"), "Long-press");
    }

    #[test]
    fn the_layout_is_read_back_and_defaults_to_desktop() {
        let ctx = egui::Context::default();
        assert!(get(&ctx).desktop(), "before the shell publishes one");
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(412.0, 915.0),
                )),
                ..Default::default()
            },
            |ctx| {
                publish(ctx);
                let l = get(ctx);
                assert!(l.compact() && l.portrait);
                assert_eq!(l.touch, touch_input());
            },
        );
    }
}
