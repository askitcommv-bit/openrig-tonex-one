//! The DI looper's device I/O, one implementation per OS behind the same small surface:
//! find the ToneX One's input/output, a capture that appends frames to a queue, a render that
//! reports what is still queued and takes more, and the OS volume control for its output.
//! - Windows: native shared WASAPI for multichannel input, `pod_device` for stereo and volume.
//! - macOS: `openrig_audio`'s Core Audio streams and the device's own volume control.
//! - Android: the same `openrig_audio` streams on AAudio; Android's volume buttons set the level.
//! - Elsewhere: no device is ever found, so the looper says it can't run here.

/// Shown while waiting for the ToneX One's input / output, as the OS names them.
#[cfg(windows)]
pub const CAPTURE_NAME: &str = "Line (ToneX One / ToneX Pedal)";
#[cfg(windows)]
pub const PLAYBACK_NAME: &str = "Speakers (ToneX One / ToneX Pedal)";
#[cfg(not(windows))]
pub const CAPTURE_NAME: &str = "the pedal (input)";
#[cfg(not(windows))]
pub const PLAYBACK_NAME: &str = "the pedal (output)";

/// How the looper's volume row names the OS volume control.
#[cfg(windows)]
pub const VOLUME_LABEL: &str = "Windows volume (Speakers · the pedal)";
#[cfg(target_os = "android")]
pub const VOLUME_LABEL: &str = "Android volume (the pedal)";
#[cfg(not(any(windows, target_os = "android")))]
pub const VOLUME_LABEL: &str = "macOS volume (the pedal)";
/// Said where that control is muted.
#[cfg(windows)]
pub const MUTED_NOTE: &str = "Muted in Windows: the loop is silent";
#[cfg(target_os = "android")]
pub const MUTED_NOTE: &str = "Muted in Android: the loop is silent";
#[cfg(not(any(windows, target_os = "android")))]
pub const MUTED_NOTE: &str = "Muted in macOS: the loop is silent";


use pod_midi::tonex::{pedal_of_port, Board};

fn matches_board(name: &str, board: Option<Board>) -> bool {
    pedal_of_port(name).is_some_and(|found| board.is_none_or(|wanted| wanted == found))
}

#[test]
fn di_endpoint_matches_the_connected_model() {
    assert!(matches_board("Line (ToneX Pedal)", Some(Board::ToneXPedal)));
    assert!(!matches_board("ToneX One", Some(Board::ToneXPedal)));
    assert!(!matches_board("ToneX Pedal", Some(Board::ToneXOne)));
    assert!(matches_board("ToneX One", None));
    assert!(!matches_board("Built-in Microphone", None));
}

#[cfg(any(windows, target_os = "macos", target_os = "android"))]
pub enum Capture {
    Native {
        stream: openrig_audio::backend::CaptureStream,
        scratch: Vec<[f32; 2]>,
        dedicated_di: bool,
    },
    #[cfg(windows)]
    Stereo(pod_device::wasapi::Capture),
}

#[cfg(any(windows, target_os = "macos", target_os = "android"))]
impl Capture {
    pub fn open(id: &str, prefer_third: bool) -> anyhow::Result<Self> {
        #[cfg(windows)]
        {
            // Keep the existing 48 kHz autoconverting client on stereo-only devices.
            if prefer_third {
                if let Ok(capture) = Self::native(id, true) {
                    return Ok(capture);
                }
            }
            pod_device::wasapi::Capture::open(id).map(Self::Stereo)
        }
        #[cfg(not(windows))]
        Self::native(id, prefer_third)
    }

    fn native(id: &str, prefer_third: bool) -> anyhow::Result<Self> {
        use openrig_audio::{backend::CaptureStream, BufferPreference, LatencyMode};
        let mut stream = CaptureStream::open(id, LatencyMode::SharedLowLatency, BufferPreference::AutoLowest, true)?;
        let rate = stream.info().format.sample_rate;
        if rate != super::SAMPLE_RATE {
            anyhow::bail!("the device runs at {rate} Hz; the DI looper needs {} Hz", super::SAMPLE_RATE);
        }
        #[cfg(any(windows, target_os = "macos"))]
        let dedicated_di = prefer_third && stream.select_right_channel(2);
        #[cfg(target_os = "android")]
        let dedicated_di = { let _ = prefer_third; false };
        #[cfg(windows)]
        if !dedicated_di {
            anyhow::bail!("endpoint does not expose a third capture channel");
        }
        stream.start()?;
        Ok(Self::Native { stream, scratch: Vec::with_capacity(4096), dedicated_di })
    }

    pub fn dedicated_di(&self) -> bool {
        matches!(self, Self::Native { dedicated_di: true, .. })
    }

    pub fn read(&mut self, into: &mut std::collections::VecDeque<[f32; 2]>) -> Result<(), openrig_audio::backend::StreamLost> {
        match self {
            Self::Native { stream, scratch, .. } => {
                stream.read_into(scratch)?;
                into.extend(scratch.drain(..));
                Ok(())
            }
            #[cfg(windows)]
            Self::Stereo(capture) => capture.read(into).map_err(|_| openrig_audio::backend::StreamLost),
        }
    }
}

#[cfg(windows)]
mod platform {
    pub use pod_device::wasapi::{EndpointVolume, Flow, Render};

    pub fn find_tonex_endpoint(flow: Flow, board: Option<super::Board>) -> Option<String> {
        pod_device::wasapi::devices(flow)
            .ok()?
            .into_iter()
            .find(|d| super::matches_board(&d.name, board))
            .map(|d| d.id)
    }

    /// Windows always has a volume slider for the device, so there's nothing to explain.
    pub const NO_CONTROL_NOTE: Option<&str> = None;
}

#[cfg(any(target_os = "macos", target_os = "android"))]
mod platform {
    use openrig_audio::backend::RenderStream;
    use openrig_audio::{BufferPreference, LatencyMode};

    pub use openrig_audio::Flow;

    /// The stream (or device) went away; reopen it.
    #[derive(Debug)]
    pub struct Lost;

    /// The ToneX One runs at 48 kHz only; anything else means a different device was picked.
    const RATE: u32 = crate::di_looper::SAMPLE_RATE;

    pub fn find_tonex_endpoint(flow: Flow, board: Option<super::Board>) -> Option<String> {
        openrig_audio::list_endpoints(flow)
            .ok()?
            .into_iter()
            .find(|d| super::matches_board(&d.name, board))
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
            Some("macOS has no volume control for the pedal: the loop plays at the level it was recorded");
    }

    /// Android gives apps no per-device volume: its own volume buttons set the pedal's level.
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
            Some("Android's volume buttons set the pedal's level: the loop plays at the level it was recorded");
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "android")))]
mod platform {
    use std::collections::VecDeque;

    pub use openrig_audio::Flow;

    #[derive(Debug)]
    pub struct Lost;

    pub fn find_tonex_endpoint(_flow: Flow, _board: Option<super::Board>) -> Option<String> {
        Some(String::new())
    }

    const UNSUPPORTED: &str = "the DI looper isn't built for this operating system yet";

    pub struct Capture;
    impl Capture {
        pub fn dedicated_di(&self) -> bool {
            false
        }
        pub fn open(_id: &str, _prefer_third: bool) -> anyhow::Result<Capture> {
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

#[cfg(not(any(windows, target_os = "macos", target_os = "android")))]
pub use platform::Capture;
pub use platform::{find_tonex_endpoint, EndpointVolume, Flow, Render, NO_CONTROL_NOTE};
