//! Wakes the UI when something finished off the UI thread (a file dialog's answer, the Android
//! Back button), so the app sees it in the next frame even when nothing else would repaint.

use eframe::egui;
use std::sync::Mutex;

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
