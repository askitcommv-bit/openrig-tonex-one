//! The DI looper's device I/O, one implementation per OS behind the same small surface:
//! find the ToneX One's input/output, a capture that appends frames to a queue, a render that
//! reports what is still queued and takes more, and the OS volume control for its output.
//! - Windows: `pod_device::wasapi` (shared-mode WASAPI and `IAudioEndpointVolume`), unchanged.
//! - macOS: `openrig_audio`'s Core Audio streams and the device's own volume control.
//! - Android: the same `openrig_audio` streams on AAudio; Android's volume buttons set the level.
//! - Elsewhere: no device is ever found, so the looper says it can't run here.

/// Shown while waiting for the ToneX One's input / output, as the OS names them.
#[cfg(windows)]
pub const CAPTURE_NAME: &str = "Line (ToneX One)";
#[cfg(windows)]
pub const PLAYBACK_NAME: &str = "Speakers (ToneX One)";
#[cfg(not(windows))]
pub const CAPTURE_NAME: &str = "ToneX One (input)";
#[cfg(not(windows))]
pub const PLAYBACK_NAME: &str = "ToneX One (output)";

/// How the looper's volume row names the OS volume control.
#[cfg(windows)]
pub const VOLUME_LABEL: &str = "Windows volume (Speakers · ToneX One)";
#[cfg(target_os = "android")]
pub const VOLUME_LABEL: &str = "Android volume (ToneX One)";
#[cfg(not(any(windows, target_os = "android")))]
pub const VOLUME_LABEL: &str = "macOS volume (ToneX One)";
/// Said where that control is muted.
#[cfg(windows)]
pub const MUTED_NOTE: &str = "Muted in Windows: the loop is silent";
#[cfg(target_os = "android")]
pub const MUTED_NOTE: &str = "Muted in Android: the loop is silent";
#[cfg(not(any(windows, target_os = "android")))]
pub const MUTED_NOTE: &str = "Muted in macOS: the loop is silent";

const TONEX_NAME_NEEDLE: &str = "ToneX One";

#[cfg(windows)]
mod platform {
    pub use pod_device::wasapi::{Capture, EndpointVolume, Flow, Render};

    pub fn find_tonex_endpoint(flow: Flow) -> Option<String> {
        pod_device::wasapi::devices(flow)
            .ok()?
            .into_iter()
            .find(|d| d.name.contains(super::TONEX_NAME_NEEDLE))
            .map(|d| d.id)
    }

    /// Windows always has a volume slider for the device, so there's nothing to explain.
    pub const NO_CONTROL_NOTE: Option<&str> = None;
}

#[cfg(any(target_os = "macos", target_os = "android"))]
mod platform {
    use openrig_audio::backend::{CaptureStream, RenderStream};
    use openrig_audio::{BufferPreference, LatencyMode};
    use std::collections::VecDeque;

    pub use openrig_audio::Flow;

    /// The stream (or device) went away; reopen it.
    #[derive(Debug)]
    pub struct Lost;

    /// The ToneX One runs at 48 kHz only; anything else means a different device was picked.
    const RATE: u32 = crate::di_looper::SAMPLE_RATE;

    pub fn find_tonex_endpoint(flow: Flow) -> Option<String> {
        openrig_audio::list_endpoints(flow)
            .ok()?
            .into_iter()
            .find(|d| d.name.contains(super::TONEX_NAME_NEEDLE))
            .map(|d| d.id)
    }

    fn check_rate(rate: u32) -> anyhow::Result<()> {
        if rate != RATE {
            anyhow::bail!("the device runs at {rate} Hz; the DI looper needs {RATE} Hz");
        }
        Ok(())
    }

    // Buffer: "Auto (Lowest)", the monitor's default, so the looper doesn't change the IO cycle
    // the monitor runs at (Core Audio shares one buffer size per device within a process).
    // Shared, not exclusive: on Android an exclusive (MMAP) stream would lock the monitor and
    // the PC outputs out of the ToneX One.

    /// What the ToneX One's input hears (shared, so other apps can record it too).
    pub struct Capture {
        stream: CaptureStream,
        scratch: Vec<[f32; 2]>,
    }

    impl Capture {
        pub fn open(id: &str) -> anyhow::Result<Capture> {
            let mut stream =
                CaptureStream::open(id, LatencyMode::SharedLowLatency, BufferPreference::AutoLowest, true)?;
            check_rate(stream.info().format.sample_rate)?;
            stream.start()?;
            Ok(Capture { stream, scratch: Vec::with_capacity(4096) })
        }

        /// Appends everything captured since the last call.
        pub fn read(&mut self, into: &mut VecDeque<[f32; 2]>) -> Result<(), Lost> {
            self.stream.read_into(&mut self.scratch).map_err(|_| Lost)?;
            into.extend(self.scratch.drain(..));
            Ok(())
        }
    }

    /// What plays on the ToneX One's output.
    pub struct Render {
        stream: RenderStream,
    }

    impl Render {
        pub fn open(id: &str) -> anyhow::Result<Render> {
            let mut stream =
                RenderStream::open(id, LatencyMode::SharedLowLatency, BufferPreference::AutoLowest, true)?;
            check_rate(stream.info().format.sample_rate)?;
            stream.start()?;
            Ok(Render { stream })
        }

        /// Frames queued and not played yet.
        pub fn queued(&self) -> Result<usize, Lost> {
            Ok(self.stream.queued_frames())
        }

        pub fn write(&mut self, frames: &[[f32; 2]]) -> Result<(), Lost> {
            self.stream.push(frames).map(|_| ()).map_err(|_| Lost)
        }
    }

    /// A device's volume slider as macOS Sound settings show it.
    pub struct VolumeState {
        pub level: f32,
        pub db: f32,
        pub muted: bool,
    }

    #[cfg(target_os = "macos")]
    pub use self::volume::{EndpointVolume, NO_CONTROL_NOTE};
    #[cfg(target_os = "android")]
    pub use self::android_volume::{EndpointVolume, NO_CONTROL_NOTE};

    #[cfg(target_os = "macos")]
    mod volume {
        use super::{Lost, VolumeState};

        /// The device's own volume control. Opening fails when the device has none, which is the
        /// ToneX One's case: macOS then plays the loop exactly at the level it was recorded.
        pub struct EndpointVolume {
            uid: String,
        }

        impl EndpointVolume {
            pub fn open(id: &str) -> anyhow::Result<EndpointVolume> {
                match openrig_audio::device_volume(id)? {
                    Some(_) => Ok(EndpointVolume { uid: id.to_string() }),
                    None => anyhow::bail!("no volume control"),
                }
            }

            pub fn get(&self) -> Result<VolumeState, Lost> {
                match openrig_audio::device_volume(&self.uid) {
                    Ok(Some(v)) => Ok(VolumeState { level: v.level, db: v.db, muted: v.muted }),
                    _ => Err(Lost),
                }
            }

            pub fn set(&self, level: f32) -> Result<(), Lost> {
                openrig_audio::set_device_volume(&self.uid, level).map_err(|_| Lost)
            }
        }

        /// Why there is no volume row: the ToneX One exposes no volume control to macOS.
        pub const NO_CONTROL_NOTE: Option<&str> =
            Some("macOS has no volume control for the ToneX One: the loop plays at the level it was recorded");
    }

    /// Android gives apps no per-device volume: its own volume buttons set the ToneX One's level.
    #[cfg(target_os = "android")]
    mod android_volume {
        use super::{Lost, VolumeState};

        pub struct EndpointVolume;

        impl EndpointVolume {
            pub fn open(_id: &str) -> anyhow::Result<EndpointVolume> {
                anyhow::bail!("Android has no per-device volume control for apps")
            }
            pub fn get(&self) -> Result<VolumeState, Lost> {
                Err(Lost)
            }
            pub fn set(&self, _level: f32) -> Result<(), Lost> {
                Err(Lost)
            }
        }

        /// Why there is no volume row.
        pub const NO_CONTROL_NOTE: Option<&str> =
            Some("Android's volume buttons set the ToneX One's level: the loop plays at the level it was recorded");
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "android")))]
mod platform {
    use std::collections::VecDeque;

    pub use openrig_audio::Flow;

    #[derive(Debug)]
    pub struct Lost;

    pub fn find_tonex_endpoint(_flow: Flow) -> Option<String> {
        Some(String::new())
    }

    const UNSUPPORTED: &str = "the DI looper isn't built for this operating system yet";

    pub struct Capture;
    impl Capture {
        pub fn open(_id: &str) -> anyhow::Result<Capture> {
            anyhow::bail!(UNSUPPORTED)
        }
        pub fn read(&mut self, _into: &mut VecDeque<[f32; 2]>) -> Result<(), Lost> {
            Err(Lost)
        }
    }

    pub struct Render;
    impl Render {
        pub fn open(_id: &str) -> anyhow::Result<Render> {
            anyhow::bail!(UNSUPPORTED)
        }
        pub fn queued(&self) -> Result<usize, Lost> {
            Err(Lost)
        }
        pub fn write(&mut self, _frames: &[[f32; 2]]) -> Result<(), Lost> {
            Err(Lost)
        }
    }

    pub struct VolumeState {
        pub level: f32,
        pub db: f32,
        pub muted: bool,
    }

    pub struct EndpointVolume;
    impl EndpointVolume {
        pub fn open(_id: &str) -> anyhow::Result<EndpointVolume> {
            anyhow::bail!(UNSUPPORTED)
        }
        pub fn get(&self) -> Result<VolumeState, Lost> {
            Err(Lost)
        }
        pub fn set(&self, _level: f32) -> Result<(), Lost> {
            Err(Lost)
        }
    }

    pub const NO_CONTROL_NOTE: Option<&str> = None;
}

pub use platform::{find_tonex_endpoint, Capture, EndpointVolume, Flow, Render, NO_CONTROL_NOTE};
