//! Windows' own sound devices (WASAPI, shared mode), for the bridge through a virtual cable:
//! - [`devices`]: the playback or recording devices Windows lists, by endpoint id and name;
//! - [`Loopback`]: what Windows plays on a playback device, read as it plays;
//! - [`Render`]: sound played into a playback device;
//! - [`names`] / [`rename`]: a device's name as Windows shows it, "device (interface)", and
//!   renaming its device part the way Windows' Sound control panel does;
//! - [`cables`]: the devices that come in pairs, like a virtual cable's two sides;
//! - [`EndpointVolume`]: a device's volume slider and mute as Windows' Sound settings show them.
//!
//! Streams run at 48 kHz float stereo whatever the device's own format (Windows converts).
//! COM is entered (multithreaded) on whichever thread calls in.

use std::cell::Cell;
use std::collections::VecDeque;
use windows::core::PCWSTR;
use windows::Win32::Devices::FunctionDiscovery::{PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};

pub const RATE: u32 = 48_000;
/// Windows' buffer for each stream: far more than the bridge keeps queued.
const BUFFER_100NS: i64 = 1_000_000; // 100 ms

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Apps play into it.
    Playback,
    /// Apps record from it.
    Recording,
}

impl Flow {
    fn data_flow(self) -> EDataFlow {
        match self {
            Flow::Playback => eRender,
            Flow::Recording => eCapture,
        }
    }
}

/// A sound device as Windows lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Windows' endpoint id: stays the same when the device is renamed.
    pub id: String,
    /// The full name apps show, e.g. "CABLE Input (VB-Audio Virtual Cable)".
    pub name: String,
}

/// The two parts of a device's name: "device (interface)".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub device: String,
    pub interface: String,
}

impl Names {
    pub fn full(&self) -> String {
        format!("{} ({})", self.device, self.interface)
    }
}

/// The stream's device went away (removed, disabled, or its driver restarted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lost;

fn com() {
    thread_local!(static ENTERED: Cell<bool> = const { Cell::new(false) });
    ENTERED.with(|e| {
        if !e.get() {
            // SAFETY: plain COM initialisation; left entered for the thread's life.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            e.set(true);
        }
    });
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    com();
    // SAFETY: standard COM activation.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn device(id: &str) -> windows::core::Result<IMMDevice> {
    let wide = wide(id);
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe { enumerator()?.GetDevice(PCWSTR(wide.as_ptr())) }
}

fn id_of(device: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: GetId returns a COM-allocated string, freed here.
    unsafe {
        let p = device.GetId()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(id)
    }
}

/// A PROPVARIANT's layout (24 bytes on 64-bit Windows), for the one kind sound devices use for
/// text: VT_LPWSTR. (windows-core's conversions go through VT_BSTR, which Windows' audio service
/// stores in a form it can't read back as a name.)
#[repr(C)]
struct RawText {
    vt: u16,
    reserved: [u16; 3],
    text: *const u16,
    _rest: usize,
}

const VT_LPWSTR: u16 = 31;

const _: () = assert!(std::mem::size_of::<RawText>() == std::mem::size_of::<windows::core::PROPVARIANT>());

/// `wide` must be NUL-terminated and outlive the value.
fn lpwstr(wide: &[u16]) -> RawText {
    RawText { vt: VT_LPWSTR, reserved: [0; 3], text: wide.as_ptr(), _rest: 0 }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A text property; anything else (missing, another kind) reads as "".
fn text(store: &IPropertyStore, key: &PROPERTYKEY) -> String {
    // SAFETY: the value lives until the end of the block; only a VT_LPWSTR's pointer is read, as
    // a NUL-terminated string.
    unsafe {
        let Ok(value) = store.GetValue(key) else { return String::new() };
        let raw = &*(&value as *const windows::core::PROPVARIANT as *const RawText);
        if raw.vt != VT_LPWSTR || raw.text.is_null() {
            return String::new();
        }
        PCWSTR(raw.text).to_string().unwrap_or_default()
    }
}

/// The active devices of one kind.
pub fn devices(flow: Flow) -> anyhow::Result<Vec<Device>> {
    // SAFETY: COM calls on objects owned here.
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(flow.data_flow(), DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..all.GetCount()? {
            let d = all.Item(i)?;
            let store = d.OpenPropertyStore(STGM_READ)?;
            out.push(Device { id: id_of(&d)?, name: text(&store, &PKEY_Device_FriendlyName) });
        }
        Ok(out)
    }
}

/// A device's name in its two parts.
pub fn names(id: &str) -> anyhow::Result<Names> {
    // SAFETY: COM calls on objects owned here.
    let store = unsafe { device(id)?.OpenPropertyStore(STGM_READ)? };
    Ok(Names { device: text(&store, &PKEY_Device_DeviceDesc), interface: text(&store, &PKEY_DeviceInterface_FriendlyName) })
}

/// Windows' own interface for changing a sound device's settings, used by its Sound control panel
/// (and by open-source tools such as EarTrumpet and SoundSwitch). It isn't documented, but it's
/// the only way Windows accepts a new name: the documented property store refuses even
/// administrators. The writes go through Windows' audio service.
mod policy {
    use std::ffi::c_void;
    use windows::core::{Interface, IUnknown, GUID, HRESULT, PCWSTR};
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    /// IPolicyConfig as declared since Windows 7: IUnknown's three entries, eight we don't use,
    /// then the property calls.
    #[repr(C)]
    struct Vtbl {
        unknown: [usize; 3],
        formats_periods_share_modes: [usize; 8],
        get_property_value: unsafe extern "system" fn(*mut c_void, PCWSTR, BOOL, *const PROPERTYKEY, *mut c_void) -> HRESULT,
        set_property_value: unsafe extern "system" fn(*mut c_void, PCWSTR, BOOL, *const PROPERTYKEY, *const c_void) -> HRESULT,
    }

    /// Sets one text property of a device's own store (not its effects store).
    pub fn set(id: &str, key: &PROPERTYKEY, value: &str) -> windows::core::Result<()> {
        super::com();
        let (id, text) = (super::wide(id), super::wide(value));
        let value = super::lpwstr(&text);
        // SAFETY: the object is queried for IPolicyConfig before its table is used, held (and
        // released by `IUnknown`'s drop) for the call; strings and values outlive it.
        unsafe {
            let unknown: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)?;
            let mut raw = std::ptr::null_mut();
            unknown.query(&IID_POLICY_CONFIG, &mut raw).ok()?;
            let config = IUnknown::from_raw(raw);
            let vtbl = &**(config.as_raw() as *const *const Vtbl);
            (vtbl.set_property_value)(config.as_raw(), PCWSTR(id.as_ptr()), BOOL(0), key, &value as *const super::RawText as *const c_void).ok()
        }
    }
}

/// Renames a device as Windows' Sound control panel does: the device part of its name (Windows
/// refuses a new interface part, even to administrators). The full name apps read follows.
pub fn rename(id: &str, device_name: &str) -> anyhow::Result<()> {
    policy::set(id, &PKEY_Device_DeviceDesc, device_name)?;
    let n = names(id)?;
    // Best effort: Windows may compose it itself.
    let _ = policy::set(id, &PKEY_Device_FriendlyName, &n.full());
    Ok(())
}

fn stereo_float() -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: 0x3, // front left and right
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// A started shared-mode client on `device` at 48 kHz float stereo.
fn client(device: &IMMDevice, loopback: bool) -> windows::core::Result<IAudioClient> {
    let format = stereo_float();
    let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
    // SAFETY: `format` outlives Initialize, which copies it.
    unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_100NS, 0, &format.Format, None)?;
        Ok(client)
    }
}

/// What Windows plays on a playback device.
pub struct Loopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

// SAFETY: COM objects of the multithreaded apartment, used by one thread at a time.
unsafe impl Send for Loopback {}

impl Loopback {
    /// `id` None: Windows' default playback device.
    pub fn open(id: Option<&str>) -> anyhow::Result<Loopback> {
        let device = match id {
            Some(id) => device(id)?,
            // SAFETY: COM call on an object owned here.
            None => unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole)? },
        };
        let client = client(&device, true)?;
        // SAFETY: COM calls on the client made above.
        unsafe {
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok(Loopback { client, capture })
        }
    }

    /// Appends everything played since the last call (nothing while nothing plays).
    pub fn read(&mut self, into: &mut VecDeque<[f32; 2]>) -> Result<(), Lost> {
        com();
        // SAFETY: each buffer is read within its GetBuffer/ReleaseBuffer pair, `frames` frames of
        // the stereo float format asked for.
        unsafe {
            while self.capture.GetNextPacketSize().map_err(|_| Lost)? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).map_err(|_| Lost)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    into.extend(std::iter::repeat_n([0.0; 2], frames as usize));
                } else {
                    into.extend(std::slice::from_raw_parts(data as *const [f32; 2], frames as usize));
                }
                self.capture.ReleaseBuffer(frames).map_err(|_| Lost)?;
            }
        }
        Ok(())
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        // SAFETY: stopping a client owned here.
        let _ = unsafe { self.client.Stop() };
    }
}

/// What a Windows recording device hears (shared mode, so DAWs can record from it simultaneously).
pub struct Capture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

// SAFETY: COM objects of the multithreaded apartment, used by one thread at a time.
unsafe impl Send for Capture {}

impl Capture {
    pub fn open(id: &str) -> anyhow::Result<Capture> {
        let device = device(id)?;
        let client = client(&device, false)?;
        // SAFETY: COM calls on the client made above.
        unsafe {
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok(Capture { client, capture })
        }
    }

    /// Appends everything captured since the last call.
    pub fn read(&mut self, into: &mut VecDeque<[f32; 2]>) -> Result<(), Lost> {
        com();
        // SAFETY: each buffer is read within its GetBuffer/ReleaseBuffer pair, `frames` frames of
        // the stereo float format asked for.
        unsafe {
            while self.capture.GetNextPacketSize().map_err(|_| Lost)? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).map_err(|_| Lost)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    into.extend(std::iter::repeat_n([0.0; 2], frames as usize));
                } else {
                    into.extend(std::slice::from_raw_parts(data as *const [f32; 2], frames as usize));
                }
                self.capture.ReleaseBuffer(frames).map_err(|_| Lost)?;
            }
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: stopping a client owned here.
        let _ = unsafe { self.client.Stop() };
    }
}

/// Sound played into a playback device.
pub struct Render {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
}

// SAFETY: COM objects of the multithreaded apartment, used by one thread at a time.
unsafe impl Send for Render {}

impl Render {
    pub fn open(id: &str) -> anyhow::Result<Render> {
        let client = client(&device(id)?, false)?;
        // SAFETY: COM calls on the client made above.
        unsafe {
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            Ok(Render { client, render, size })
        }
    }

    /// Frames waiting in Windows' buffer, not played yet.
    pub fn queued(&self) -> Result<usize, Lost> {
        com();
        // SAFETY: COM call on a client owned here.
        unsafe { self.client.GetCurrentPadding().map(|p| p as usize).map_err(|_| Lost) }
    }

    /// Queues as many of `frames` as fit.
    pub fn write(&mut self, frames: &[[f32; 2]]) -> Result<(), Lost> {
        let free = (self.size as usize).saturating_sub(self.queued()?);
        let n = frames.len().min(free);
        if n == 0 {
            return Ok(());
        }
        // SAFETY: the buffer holds `n` frames of the stereo float format asked for until released.
        unsafe {
            let data = self.render.GetBuffer(n as u32).map_err(|_| Lost)?;
            std::ptr::copy_nonoverlapping(frames.as_ptr(), data as *mut [f32; 2], n);
            self.render.ReleaseBuffer(n as u32, 0).map_err(|_| Lost)?;
        }
        Ok(())
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        // SAFETY: stopping a client owned here.
        let _ = unsafe { self.client.Stop() };
    }
}

/// A device's volume as Windows' Sound settings show it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeState {
    /// Slider position, 0.0 ..= 1.0 (Windows' own perceptual scale, not linear gain).
    pub level: f32,
    /// The gain the slider applies, in dB (0.0 at the top).
    pub db: f32,
    pub muted: bool,
}

/// A device's master volume slider (0.0 ..= 1.0) and mute, as Windows' Sound settings show them.
/// Shared-mode streams into the device are scaled by this slider.
pub struct EndpointVolume {
    volume: IAudioEndpointVolume,
}

// SAFETY: COM object of the multithreaded apartment, used by one thread at a time.
unsafe impl Send for EndpointVolume {}

impl EndpointVolume {
    pub fn open(id: &str) -> anyhow::Result<EndpointVolume> {
        // SAFETY: standard COM activation on a device found above.
        let volume: IAudioEndpointVolume = unsafe { device(id)?.Activate(CLSCTX_ALL, None)? };
        Ok(EndpointVolume { volume })
    }

    /// The slider position, the gain it applies, and whether the device is muted.
    pub fn get(&self) -> Result<VolumeState, Lost> {
        com();
        // SAFETY: COM calls on an interface owned here.
        unsafe {
            let level = self.volume.GetMasterVolumeLevelScalar().map_err(|_| Lost)?;
            let db = self.volume.GetMasterVolumeLevel().map_err(|_| Lost)?;
            let muted = self.volume.GetMute().map_err(|_| Lost)?.as_bool();
            Ok(VolumeState { level, db, muted })
        }
    }

    /// Moves the slider to `level` (0.0 ..= 1.0) and unmutes.
    pub fn set(&self, level: f32) -> Result<(), Lost> {
        com();
        // SAFETY: COM calls on an interface owned here; no event context.
        unsafe {
            self.volume.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()).map_err(|_| Lost)?;
            self.volume.SetMute(false, std::ptr::null()).map_err(|_| Lost)?;
        }
        Ok(())
    }
}
