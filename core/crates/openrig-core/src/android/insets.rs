//! Keeps egui out of the system bars, the display cutout and the soft keyboard: before every
//! frame, egui's screen rectangle becomes the part of the window they leave free
//! ([`crate::safe_area`]).
//!
//! The source is the window's own insets, which `OpenRigWindow` reports from Java whenever they
//! change ([`native_insets`]: visible system bars | display cutout, and the keyboard). That's
//! right on edge-to-edge windows (targetSdk 35 forces them), and hidden bars (immersive mode)
//! count as nothing. Until Java has reported (an APK with older core Java), NativeActivity's
//! content rectangle is the fallback.

use super::AndroidApp;
use eframe::egui;
use jni::objects::JClass;
use jni::sys::jint;
use jni::JNIEnv;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;

static APP: Mutex<Option<AndroidApp>> = Mutex::new(None);
static KNOWN: AtomicBool = AtomicBool::new(false);
static INSETS: [AtomicI32; 4] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];

pub(crate) fn set_app(app: &AndroidApp) {
    *APP.lock().unwrap_or_else(|e| e.into_inner()) = Some(app.clone());
}

/// `OpenRigWindow.nativeInsets`, on Android's main thread: physical pixels per side.
pub(crate) extern "system" fn native_insets<'l>(_env: JNIEnv<'l>, _class: JClass<'l>, l: jint, t: jint, r: jint, b: jint) {
    let _ = std::panic::catch_unwind(|| {
        for (slot, v) in INSETS.iter().zip([l, t, r, b]) {
            slot.store(v.max(0), Ordering::Relaxed);
        }
        KNOWN.store(true, Ordering::Release);
        crate::wake::wake();
    });
}

/// `eframe::App::raw_input_hook`: narrows `raw.screen_rect` to the free area.
pub(crate) fn apply(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let Some(screen) = raw.screen_rect else { return };
    // egui-winit's points: physical pixels / (native scale x zoom).
    let native = raw.viewport().native_pixels_per_point.unwrap_or(1.0);
    let ppp = native * ctx.zoom_factor();
    let free_px = if KNOWN.load(Ordering::Acquire) {
        let [l, t, r, b] = INSETS.each_ref().map(|a| a.load(Ordering::Relaxed));
        let (w, h) = ((screen.max.x * ppp).round() as i32, (screen.max.y * ppp).round() as i32);
        [l, t, w - r, h - b]
    } else {
        let app = APP.lock().unwrap_or_else(|e| e.into_inner());
        let Some(app) = app.as_ref() else { return };
        let r = app.content_rect();
        [r.left, r.top, r.right, r.bottom]
    };
    if let Some(free) = crate::safe_area::content_screen_rect(screen, free_px, ppp) {
        raw.screen_rect = Some(free);
    }
}
