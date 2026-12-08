//! Tap or hold on the same button: one key or MIDI button can do two things, e.g. tap = tap tempo,
//! hold = tuner. Shared by keyboard shortcuts ([`crate::KeyMap`]) and the apps' MIDI mappings.
//!
//! A mapping runs on the press ([`Press::Any`], the default and what every older mapping does), on
//! a tap (released within [`HOLD`], so it runs on the release) or on a hold (once the button has
//! been down for [`HOLD`], while it is still held). [`PressTimer`] does the timing; it holds no
//! clock of its own, the caller passes `now`, so it is tested without waiting.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// How long a press must last to be a hold: 0.6 s, the same as a hold of the pedals' own footswitch.
pub const HOLD: Duration = Duration::from_millis(600);

/// When a mapping runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Press {
    /// On the press, at once (and, for momentary and follow-the-value mappings, on the release).
    #[default]
    Any,
    /// On a tap: released within [`HOLD`]. Runs on the release.
    Tap,
    /// On a hold: once the button has been down for [`HOLD`].
    Hold,
}

impl Press {
    pub const ALL: [Press; 3] = [Press::Any, Press::Tap, Press::Hold];

    pub fn is_any(&self) -> bool {
        *self == Press::Any
    }

    /// For pickers: "On press", "Tap", "Hold (0.6 s)".
    pub fn label(self) -> &'static str {
        match self {
            Press::Any => "On press",
            Press::Tap => "Tap",
            Press::Hold => "Hold (0.6 s)",
        }
    }

    /// Added to a trigger's name in badges and lists: "" / " tap" / " hold".
    pub fn suffix(self) -> &'static str {
        match self {
            Press::Any => "",
            Press::Tap => " tap",
            Press::Hold => " hold",
        }
    }

    /// The other half of a tap / hold pair: a key or button given a hold turns its on-press mapping
    /// into a tap (and the other way round), so a hold never also runs the tap.
    pub fn partner(self) -> Press {
        match self {
            Press::Tap => Press::Hold,
            Press::Hold => Press::Tap,
            Press::Any => Press::Any,
        }
    }
}

/// What a timed button did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Timed<K> {
    Tap(K),
    Hold(K),
}

struct Down<K> {
    key: K,
    since: Instant,
    held: bool,
}

/// Times the buttons that have tap or hold mappings. Call [`PressTimer::press`] when one goes
/// down, [`PressTimer::release`] when it comes up, and [`PressTimer::tick`] every frame (or at
/// [`PressTimer::next_deadline`]) for the holds.
pub struct PressTimer<K> {
    down: Vec<Down<K>>,
}

impl<K> Default for PressTimer<K> {
    fn default() -> Self {
        PressTimer { down: Vec::new() }
    }
}

impl<K: Clone + PartialEq> PressTimer<K> {
    /// `key` went down. A repeated "down" while it is already timed (key repeat, a controller
    /// resending its press) changes nothing.
    pub fn press(&mut self, key: K, now: Instant) {
        if !self.down.iter().any(|d| d.key == key) {
            self.down.push(Down { key, since: now, held: false });
        }
    }

    /// `key` came up: a tap when it came within [`HOLD`] and its hold hasn't fired.
    pub fn release(&mut self, key: &K, now: Instant) -> Option<Timed<K>> {
        let i = self.down.iter().position(|d| &d.key == key)?;
        let d = self.down.remove(i);
        (!d.held && now.saturating_duration_since(d.since) < HOLD).then_some(Timed::Tap(d.key))
    }

    /// The buttons whose hold is due, once each.
    pub fn tick(&mut self, now: Instant) -> Vec<Timed<K>> {
        let mut out = Vec::new();
        for d in &mut self.down {
            if !d.held && now.saturating_duration_since(d.since) >= HOLD {
                d.held = true;
                out.push(Timed::Hold(d.key.clone()));
            }
        }
        out
    }

    /// When the next hold is due (to wake the UI then), if a button is being timed.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.down.iter().filter(|d| !d.held).map(|d| d.since + HOLD).min()
    }

    pub fn is_down(&self, key: &K) -> bool {
        self.down.iter().any(|d| &d.key == key)
    }

    /// Forgets every button (focus lost, the mappings changed).
    pub fn clear(&mut self) {
        self.down.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_release_is_a_tap_and_a_long_one_a_hold() {
        let t0 = Instant::now();
        let mut t = PressTimer::default();
        t.press("stomp", t0);
        assert!(t.tick(t0 + HOLD - Duration::from_millis(1)).is_empty());
        assert_eq!(t.release(&"stomp", t0 + Duration::from_millis(200)), Some(Timed::Tap("stomp")));
        assert!(t.next_deadline().is_none(), "nothing left to time");

        t.press("stomp", t0);
        assert_eq!(t.next_deadline(), Some(t0 + HOLD));
        assert_eq!(t.tick(t0 + HOLD), vec![Timed::Hold("stomp")], "the hold fires while still held");
        assert!(t.tick(t0 + HOLD * 3).is_empty(), "once");
        t.press("stomp", t0 + HOLD * 2);
        assert_eq!(t.release(&"stomp", t0 + HOLD * 4), None, "letting go after a hold doesn't tap");
    }

    #[test]
    fn a_release_after_the_hold_time_without_a_tick_is_not_a_tap() {
        let t0 = Instant::now();
        let mut t = PressTimer::default();
        t.press(1u8, t0);
        assert_eq!(t.release(&1, t0 + HOLD), None, "a slow press is never a tap");
        assert_eq!(t.release(&2, t0), None, "an untimed button");
    }

    #[test]
    fn buttons_are_timed_apart() {
        let t0 = Instant::now();
        let mut t = PressTimer::default();
        t.press('a', t0);
        t.press('b', t0 + Duration::from_millis(300));
        assert_eq!(t.tick(t0 + HOLD), vec![Timed::Hold('a')]);
        assert_eq!(t.next_deadline(), Some(t0 + Duration::from_millis(300) + HOLD));
        assert_eq!(t.release(&'b', t0 + HOLD), Some(Timed::Tap('b')));
    }

    #[test]
    fn press_modes_read_and_save_like_older_files() {
        assert_eq!(Press::default(), Press::Any);
        assert_eq!(Press::Hold.partner(), Press::Tap);
        assert_eq!(serde_json::to_string(&Press::Hold).unwrap(), "\"Hold\"");
    }
}
