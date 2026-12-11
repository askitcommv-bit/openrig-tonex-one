//! The device's tilt, for an app that turns it into something (an expression pedal rocked by
//! hand). Android: the game rotation vector (gyroscope + accelerometer, no compass drift), else the
//! accelerometer, about 100 readings a second on a sensor thread; each wakes the UI. Desktop:
//! never available. Opt-in: nothing runs until [`start`].

/// One reading, degrees. Pitch: nose up / down (−90..90); roll: left / right (−180..180).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    pub pitch: f32,
    pub roll: f32,
    /// When the sensor took it (nanoseconds since boot); a new value means a new reading.
    pub nanos: u64,
}

/// Whether the device has a sensor to read tilt from.
pub fn available() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::motion::available();
    #[cfg(not(target_os = "android"))]
    false
}

/// Starts readings (each wakes the UI). `false` when there's no sensor. Stop them when unused:
/// the sensor costs battery.
pub fn start() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::motion::start();
    #[cfg(not(target_os = "android"))]
    false
}

pub fn stop() {
    #[cfg(target_os = "android")]
    crate::android::motion::stop();
}

/// The newest reading since [`start`].
pub fn latest() -> Option<Tilt> {
    #[cfg(target_os = "android")]
    return crate::android::motion::latest();
    #[cfg(not(target_os = "android"))]
    None
}
