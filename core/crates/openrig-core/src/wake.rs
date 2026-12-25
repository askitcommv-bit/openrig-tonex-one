//! Wakes the UI when something finished off the UI thread (a file dialog's answer, the Android
//! Back button), so the app sees it in the next frame even when nothing else would repaint; and
//! [`WakeGate`], for threads that have something new many times a second.

use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static CTX: Mutex<Option<egui::Context>> = Mutex::new(None);

/// Remembers the app's egui context (the shell calls this once it exists).
pub(crate) fn set(ctx: &egui::Context) {
    *CTX.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.clone());
}

/// Asks for a repaint; nothing happens before the shell has started.
#[cfg_attr(not(any(feature = "files", target_os = "android")), allow(dead_code))]
pub(crate) fn wake() {
    let ctx = CTX.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(ctx) = ctx {
        ctx.request_repaint();
    }
}

const FOCUSED_MS: u64 = 16;
const UNFOCUSED_MS: u64 = 200;
/// egui paints two frames for `request_repaint()`, one for any delay above zero.
const SOON_MS: u64 = 1;

/// Wakes the UI for a device's stream or a job's progress: about 60 frames a second at most while the
/// window has the focus and 5 while it hasn't. Without it every message paints two frames, which on
/// Windows can stall clicks in other programs. No news waits longer than one of those intervals.
/// Something that happens once can call `request_repaint()` itself.
pub struct WakeGate {
    focused: AtomicBool,
    epoch: Instant,
    /// When the frame asked for last starts, in ms since `epoch`; 0 = none asked for yet.
    frame_ms: AtomicU64,
}

impl WakeGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { focused: AtomicBool::new(true), epoch: Instant::now(), frame_ms: AtomicU64::new(0) })
    }

    /// Call each frame.
    pub fn follow_focus(&self, ctx: &egui::Context) {
        self.focused.store(ctx.input(|i| i.focused), Ordering::Relaxed);
    }

    /// Wakes `ctx` through this gate, from any thread.
    pub fn waker(self: &Arc<Self>, ctx: &egui::Context) -> Arc<dyn Fn() + Send + Sync> {
        let (gate, ctx) = (self.clone(), ctx.clone());
        Arc::new(move || {
            if let Some(delay) = gate.delay_at(gate.epoch.elapsed().as_millis() as u64) {
                ctx.request_repaint_after(delay);
            }
        })
    }

    /// How long until the frame that shows what is new at `now_ms`; `None` when one is on its way.
    fn delay_at(&self, now_ms: u64) -> Option<Duration> {
        let interval = if self.focused.load(Ordering::Relaxed) { FOCUSED_MS } else { UNFOCUSED_MS };
        let last = self.frame_ms.load(Ordering::Relaxed);
        if (now_ms + 1..=now_ms + interval).contains(&last) {
            return None;
        }
        let soon = now_ms + SOON_MS;
        // A frame even further away was asked for before the window got the focus: don't wait for it.
        let next = if last == 0 || last > now_ms { soon } else { soon.max(last + interval) };
        let ours = self.frame_ms.compare_exchange(last, next, Ordering::AcqRel, Ordering::Relaxed).is_ok();
        ours.then(|| Duration::from_millis(next - now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_limited_and_its_last_message_still_shows() {
        let gate = WakeGate::new();
        let ms = |d: Option<Duration>| d.map(|d| d.as_millis() as u64);
        assert_eq!(ms(gate.delay_at(100)), Some(1), "at once");
        assert_eq!(gate.delay_at(100), None, "that frame shows this too");
        assert_eq!(ms(gate.delay_at(105)), Some(12), "one interval after the last frame");
        assert_eq!(gate.delay_at(110), None);
        assert_eq!(ms(gate.delay_at(200)), Some(1));

        gate.focused.store(false, Ordering::Relaxed);
        assert_eq!(ms(gate.delay_at(210)), Some(191));
        assert_eq!(gate.delay_at(300), None);
        gate.focused.store(true, Ordering::Relaxed);
        assert_eq!(ms(gate.delay_at(300)), Some(1), "the window got the focus: no waiting");
    }

    #[test]
    fn a_busy_second_costs_about_60_frames() {
        let gate = WakeGate::new();
        let frames = (1000..2000).filter(|&ms| gate.delay_at(ms).is_some()).count();
        assert!((50..=64).contains(&frames), "{frames}");
        gate.focused.store(false, Ordering::Relaxed);
        let frames = (3000..4000).filter(|&ms| gate.delay_at(ms).is_some()).count();
        assert!(frames <= 6, "{frames}");
    }
}
