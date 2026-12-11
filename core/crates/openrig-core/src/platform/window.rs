//! The app window's behaviour on a phone or tablet: orientation lock, immersive mode,
//! keep-screen-on. Android only and opt-in (nothing changes until the app calls these); they do
//! nothing on desktop. Each returns at once. Call on change, not every frame.

/// What [`set_orientation`] locks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Follow the device and the user's rotation setting (Android's default).
    Any,
    /// Landscape, either way up.
    Landscape,
    /// Portrait, either way up.
    Portrait,
}

pub fn set_orientation(o: Orientation) {
    #[cfg(target_os = "android")]
    crate::android::window::set_orientation(o);
    #[cfg(not(target_os = "android"))]
    let _ = o;
}

/// Hides the status and navigation bars (a swipe from the edge shows them for a moment). Core's
/// insets follow, so the UI grows into the freed space and shrinks back.
pub fn set_immersive(on: bool) {
    #[cfg(target_os = "android")]
    crate::android::window::set_immersive(on);
    #[cfg(not(target_os = "android"))]
    let _ = on;
}

/// Core keeps the screen on from start (`run_app_android`); `false` lets Android sleep it again.
pub fn set_keep_screen_on(on: bool) {
    #[cfg(target_os = "android")]
    crate::android::window::set_keep_screen_on(on);
    #[cfg(not(target_os = "android"))]
    let _ = on;
}
