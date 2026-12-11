//! A one-line note next to the audio features on Android, where recording the ToneX One needs the
//! microphone permission: why it's needed and an "Allow" button before the first ask, and a button
//! to Android's settings once it was declined (after two refusals Android stops prompting).
//! openrig-audio also asks by itself the first time a capture opens without it. Nothing shows on
//! other systems.
//!
//! Generic (no ToneX parts): it moves to openrig-core's views at the next core bump (ledger row
//! "core openrig-audio 1.7.0–1.8.0").

/// Draws the note when the permission is missing. `what` finishes "OpenRig needs the microphone
/// to …", e.g. "record your DI".
pub fn note(ui: &mut eframe::egui::Ui, what: &str) {
    #[cfg(target_os = "android")]
    android::note(ui, what);
    #[cfg(not(target_os = "android"))]
    let _ = (ui, what);
}

#[cfg(target_os = "android")]
mod android {
    use eframe::egui::{self, RichText};
    use openrig_audio::android::{open_app_settings, record_permission, request_record_permission, RecordPermission};
    use openrig_core::theme;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// The state is a JNI call: read it at most every half second, not every frame.
    const RECHECK: Duration = Duration::from_millis(500);
    static CACHE: Mutex<Option<(Instant, RecordPermission)>> = Mutex::new(None);
    static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

    fn state() -> RecordPermission {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match *cache {
            Some((at, s)) if at.elapsed() < RECHECK => s,
            _ => {
                let s = record_permission();
                if s == RecordPermission::Granted {
                    *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                *cache = Some((Instant::now(), s));
                s
            }
        }
    }

    fn recheck_soon() {
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Prompts and settings go through JNI (posted onto Android's UI thread by openrig-core).
    fn in_background(name: &'static str, f: impl FnOnce() -> anyhow::Result<()> + Send + 'static) {
        *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            if let Err(e) = f() {
                eprintln!("[OpenRig] Android {name} failed: {e:#}");
                *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
            }
            recheck_soon();
        });
    }

    pub fn note(ui: &mut egui::Ui, what: &str) {
        let state = state();
        if state == RecordPermission::Granted {
            return;
        }
        // Notice the answer (or a change in Settings) without input.
        ui.ctx().request_repaint_after(RECHECK);
        ui.horizontal_wrapped(|ui| match state {
            RecordPermission::NotAsked => {
                ui.label(RichText::new(format!("OpenRig needs the microphone to {what}.")).size(12.0).color(theme::MUTED));
                if ui.small_button("Allow microphone").clicked() {
                    in_background("mic-permission", request_record_permission);
                }
            }
            _ => {
                ui.label(
                    RichText::new(format!("Microphone not allowed: OpenRig needs it to {what}.")).size(12.0).color(theme::WARN),
                );
                if ui.small_button("Open Settings").on_hover_text("Android's page for this app: Permissions -> Microphone").clicked() {
                    in_background("app-settings", open_app_settings);
                }
                if ui.small_button("Ask again").clicked() {
                    in_background("mic-permission", request_record_permission);
                }
            }
        });
        if let Some(err) = LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            ui.label(RichText::new(format!("Permission prompt error: {err}")).size(11.0).color(theme::ERR));
        }
    }
}
