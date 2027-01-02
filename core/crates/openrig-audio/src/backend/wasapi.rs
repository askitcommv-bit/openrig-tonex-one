//! Native Windows low-latency WASAPI backend:
//!
//! - **Event-driven Exclusive mode (`AUDCLNT_SHAREMODE_EXCLUSIVE`)** with full hardware format
//!   probing (F32, I24-in-32, I32, I24-packed, I16), automatic `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`
//!   re-alignment recovery, and exact hardware buffer sizing.
//! - **Windows 10/11 Low-Latency Shared mode (`IAudioClient3::InitializeSharedAudioStream`)**
//!   at the driver's minimum hardware engine period, bypassing `AUTOCONVERTPCM` for minimal latency
//!   while keeping other Windows apps audible.
//! - **Standard Shared event-driven fallback** for maximum compatibility.
//! - **MMCSS `"Pro Audio"` thread priority** (`AvSetMmThreadCharacteristicsW`).

use std::cell::Cell;
use std::ffi::c_void;

use anyhow::{anyhow, Context};
use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, AudioCategory_Media, AudioClientProperties, EDataFlow,
    IAudioCaptureClient, IAudioClient, IAudioClient3, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDCLNT_STREAMOPTIONS_RAW, DEVICE_STATE_ACTIVE,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};

use crate::backend::{StreamInfo, StreamLost, WaitOutcome};
use crate::convert::{decode_capture_mapped, encode_render_buffer, SampleFormat, StreamFormat};
use crate::types::{
    is_likely_bluetooth_name, AudioEndpoint, BufferPreference, ChannelMix, EndpointSelector, Flow,
    LatencyMode,
};

fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Playback => eRender,
        Flow::Recording => eCapture,
    }
}

pub fn ensure_com() {
    thread_local!(static ENTERED: Cell<bool> = const { Cell::new(false) });
    ENTERED.with(|e| {
        if !e.get() {
            // SAFETY: thread-local MTA initialization; kept alive for the thread's lifetime.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            e.set(true);
        }
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    ensure_com();
    // SAFETY: standard COM activation of MMDeviceEnumerator.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn open_imm_device(id: &str) -> windows::core::Result<IMMDevice> {
    let w = wide(id);
    // SAFETY: `w` is NUL-terminated and outlives the COM call.
    unsafe { enumerator()?.GetDevice(PCWSTR(w.as_ptr())) }
}

fn id_of(dev: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: `GetId` allocates with CoTaskMemAlloc; freed immediately after copying.
    unsafe {
        let p = dev.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const c_void));
        Ok(s)
    }
}

/// Raw `VT_LPWSTR` PROPVARIANT view (avoids `VT_BSTR` issues with Windows Audio property stores).
#[repr(C)]
struct RawPropText {
    vt: u16,
    reserved: [u16; 3],
    text: *const u16,
    _rest: usize,
}

const VT_LPWSTR: u16 = 31;
const _: () = assert!(
    std::mem::size_of::<RawPropText>() == std::mem::size_of::<windows::core::PROPVARIANT>()
);

fn prop_text(store: &IPropertyStore, key: &PROPERTYKEY) -> String {
    // SAFETY: reads `VT_LPWSTR` pointer only while `value` is alive on the stack.
    unsafe {
        let Ok(value) = store.GetValue(key) else {
            return String::new();
        };
        let raw = &*(&value as *const windows::core::PROPVARIANT as *const RawPropText);
        if raw.vt != VT_LPWSTR || raw.text.is_null() {
            return String::new();
        }
        PCWSTR(raw.text).to_string().unwrap_or_default()
    }
}

/// RAII guard for a `CoTaskMemAlloc`-allocated `WAVEFORMATEX` pointer returned by `GetMixFormat`.
struct MixFormatPtr(*mut WAVEFORMATEX);

impl Drop for MixFormatPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer came from `IAudioClient::GetMixFormat`.
            unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
        }
    }
}

/// RAII guard for MMCSS `"Pro Audio"` real-time thread priority.
pub struct MmcssGuard {
    handle: HANDLE,
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: handle returned by `AvSetMmThreadCharacteristicsW` on this thread.
            let _ = unsafe { AvRevertMmThreadCharacteristics(self.handle) };
        }
    }
}

/// Elevates the current thread to Windows MMCSS `"Pro Audio"` scheduling class.
pub fn boost_audio_thread() -> Option<MmcssGuard> {
    let task_name = wide("Pro Audio");
    let mut task_index = 0u32;
    // SAFETY: `task_name` is NUL-terminated and valid for the duration of the call.
    match unsafe { AvSetMmThreadCharacteristicsW(PCWSTR(task_name.as_ptr()), &mut task_index) } {
        Ok(handle) if !handle.is_invalid() => Some(MmcssGuard { handle }),
        _ => None,
    }
}

/// Lists all active Windows audio endpoints for `flow` (Playback or Recording).
pub fn list_endpoints(flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    // SAFETY: COM calls on objects created and owned here.
    unsafe {
        let en = enumerator().context("MMDeviceEnumerator activation failed")?;
        let default_id = en
            .GetDefaultAudioEndpoint(data_flow(flow), eConsole)
            .ok()
            .and_then(|d| id_of(&d).ok());

        let collection = en
            .EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE)
            .context("EnumAudioEndpoints failed")?;
        let count = collection.GetCount()?;
        let mut out = Vec::with_capacity(count as usize);

        for i in 0..count {
            let dev = collection.Item(i)?;
            let id = id_of(&dev)?;
            let store = dev.OpenPropertyStore(STGM_READ)?;
            let name = prop_text(&store, &PKEY_Device_FriendlyName);
            let is_default = default_id.as_deref() == Some(id.as_str());
            let likely_bluetooth = is_likely_bluetooth_name(&name);
            out.push(AudioEndpoint {
                id,
                name,
                is_default,
                likely_bluetooth,
            });
        }
        Ok(out)
    }
}

/// Resolves an `EndpointSelector` to a currently active Windows audio endpoint.
pub fn resolve_endpoint(
    flow: Flow,
    selector: &EndpointSelector,
) -> anyhow::Result<Option<AudioEndpoint>> {
    let all = list_endpoints(flow)?;
    let found = match selector {
        EndpointSelector::ById(id) => all.into_iter().find(|d| d.id == *id),
        EndpointSelector::MatchName(needles) => all
            .into_iter()
            .find(|d| EndpointSelector::matches_name(&d.name, needles)),
        EndpointSelector::DefaultDevice => {
            let default = all.iter().find(|d| d.is_default).cloned();
            default.or_else(|| all.into_iter().next())
        }
    };
    Ok(found)
}

/// Parses a `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` into our internal `StreamFormat`.
unsafe fn parse_waveformat(ptr: *const WAVEFORMATEX) -> Option<StreamFormat> {
    if ptr.is_null() {
        return None;
    }
    let wf = &*ptr;
    let tag = wf.wFormatTag as u32;
    let bits = wf.wBitsPerSample;
    let sample_rate = wf.nSamplesPerSec;
    let channels = wf.nChannels;
    if sample_rate == 0 || channels == 0 {
        return None;
    }

    let sample_format = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
        SampleFormat::F32
    } else if tag == WAVE_FORMAT_PCM {
        match bits {
            16 => SampleFormat::I16,
            24 => SampleFormat::I24Packed,
            32 => SampleFormat::I32,
            _ => return None,
        }
    } else if tag == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
        let ext = &*(ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        let valid_bits = ext.Samples.wValidBitsPerSample;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
            SampleFormat::F32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
            match (bits, valid_bits) {
                (16, _) => SampleFormat::I16,
                (24, _) => SampleFormat::I24Packed,
                (32, 24) => SampleFormat::I24In32,
                (32, _) => SampleFormat::I32,
                _ => return None,
            }
        } else {
            return None;
        }
    } else {
        return None;
    };

    Some(StreamFormat {
        sample_rate,
        channels,
        sample_format,
    })
}

fn channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x4,   // SPEAKER_FRONT_CENTER
        2 => 0x3,   // FRONT_LEFT | FRONT_RIGHT
        4 => 0x33,  // quad
        6 => 0x3F,  // 5.1
        8 => 0x63F, // 7.1
        n if n < 32 => (1u32 << n) - 1,
        _ => 0,
    }
}

fn build_waveformat_ext(fmt: StreamFormat) -> WAVEFORMATEXTENSIBLE {
    let bps = fmt.sample_format.bytes_per_sample() as u16;
    let bits_per_sample = bps * 8;
    let valid_bits = match fmt.sample_format {
        SampleFormat::I24In32 => 24,
        _ => bits_per_sample,
    };
    let subformat: GUID = match fmt.sample_format {
        SampleFormat::F32 => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        _ => KSDATAFORMAT_SUBTYPE_PCM,
    };
    let block_align = fmt.channels * bps;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: fmt.channels,
            nSamplesPerSec: fmt.sample_rate,
            nAvgBytesPerSec: fmt.sample_rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: valid_bits,
        },
        dwChannelMask: channel_mask(fmt.channels),
        SubFormat: subformat,
    }
}

fn build_waveformat_plain(fmt: StreamFormat) -> WAVEFORMATEX {
    let bps = fmt.sample_format.bytes_per_sample() as u16;
    let block_align = fmt.channels * bps;
    let tag = match fmt.sample_format {
        SampleFormat::F32 => WAVE_FORMAT_IEEE_FLOAT as u16,
        _ => WAVE_FORMAT_PCM as u16,
    };
    WAVEFORMATEX {
        wFormatTag: tag,
        nChannels: fmt.channels,
        nSamplesPerSec: fmt.sample_rate,
        nAvgBytesPerSec: fmt.sample_rate * block_align as u32,
        nBlockAlign: block_align,
        wBitsPerSample: bps * 8,
        cbSize: 0,
    }
}

#[derive(Clone, Copy)]
enum CandidateWf {
    Ext(WAVEFORMATEXTENSIBLE, StreamFormat),
    Plain(WAVEFORMATEX, StreamFormat),
}

impl CandidateWf {
    fn as_ptr(&self) -> *const WAVEFORMATEX {
        match self {
            CandidateWf::Ext(e, _) => &e.Format as *const WAVEFORMATEX,
            CandidateWf::Plain(p, _) => p as *const WAVEFORMATEX,
        }
    }

    fn format(&self) -> StreamFormat {
        match *self {
            CandidateWf::Ext(_, f) | CandidateWf::Plain(_, f) => f,
        }
    }
}

/// Probes the endpoint in Exclusive mode to find the highest-fidelity hardware-native format.
unsafe fn negotiate_exclusive_format(client: &IAudioClient) -> anyhow::Result<CandidateWf> {
    let mix_fmt = client
        .GetMixFormat()
        .ok()
        .map(MixFormatPtr)
        .and_then(|p| parse_waveformat(p.0));

    let mut rates = Vec::with_capacity(4);
    if let Some(m) = mix_fmt {
        rates.push(m.sample_rate);
    }
    for r in [48_000u32, 44_100, 96_000] {
        if !rates.contains(&r) {
            rates.push(r);
        }
    }

    let mut ch_list = Vec::with_capacity(4);
    if let Some(m) = mix_fmt {
        let preferred = m.channels.clamp(1, 2);
        ch_list.push(preferred);
        if m.channels > 2 && !ch_list.contains(&m.channels) {
            ch_list.push(m.channels);
        }
    }
    for c in [2u16, 1] {
        if !ch_list.contains(&c) {
            ch_list.push(c);
        }
    }

    let sample_fmts = [
        SampleFormat::F32,
        SampleFormat::I24In32,
        SampleFormat::I32,
        SampleFormat::I24Packed,
        SampleFormat::I16,
    ];

    for &rate in &rates {
        for &channels in &ch_list {
            for &sf in &sample_fmts {
                let fmt = StreamFormat {
                    sample_rate: rate,
                    channels,
                    sample_format: sf,
                };
                let ext = CandidateWf::Ext(build_waveformat_ext(fmt), fmt);
                if client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, ext.as_ptr(), None) == S_OK
                {
                    return Ok(ext);
                }
                if matches!(sf, SampleFormat::I16 | SampleFormat::I24Packed | SampleFormat::F32) {
                    let plain = CandidateWf::Plain(build_waveformat_plain(fmt), fmt);
                    if client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, plain.as_ptr(), None)
                        == S_OK
                    {
                        return Ok(plain);
                    }
                }
            }
        }
    }

    Err(anyhow!(
        "Device does not expose a compatible WASAPI Exclusive PCM/Float format"
    ))
}

fn frames_to_hns(frames: u32, rate: u32) -> i64 {
    ((frames as f64 * 10_000_000.0) / rate.max(8_000) as f64 + 0.5) as i64
}

fn hns_to_frames(hns: i64, rate: u32) -> u32 {
    ((hns.max(0) as f64 * rate as f64) / 10_000_000.0)
        .round()
        .max(16.0) as u32
}

struct OpenedClient {
    client: IAudioClient,
    event: HANDLE,
    info: StreamInfo,
}

unsafe fn create_auto_reset_event() -> anyhow::Result<HANDLE> {
    let h = CreateEventW(None, false, false, PCWSTR::null())
        .context("CreateEventW failed for WASAPI event handle")?;
    if h.is_invalid() {
        return Err(anyhow!("CreateEventW returned invalid handle"));
    }
    Ok(h)
}

unsafe fn try_open_exclusive(
    device: &IMMDevice,
    buffer: BufferPreference,
) -> anyhow::Result<OpenedClient> {
    let mut client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .context("Activate IAudioClient (exclusive) failed")?;

    let cand = negotiate_exclusive_format(&client)?;
    let fmt = cand.format();

    let mut default_hns = 0i64;
    let mut min_hns = 0i64;
    client
        .GetDevicePeriod(Some(&mut default_hns), Some(&mut min_hns))
        .context("GetDevicePeriod failed")?;

    let req_hns = match buffer.target_frames() {
        None => min_hns.max(10_000), // >= 1 ms floor for safety
        Some(f) => frames_to_hns(f, fmt.sample_rate).max(min_hns),
    };

    let init_res = client.Initialize(
        AUDCLNT_SHAREMODE_EXCLUSIVE,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        req_hns,
        req_hns,
        cand.as_ptr(),
        None,
    );

    if let Err(err) = init_res {
        if err.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
            // Standard Microsoft WASAPI Exclusive alignment recovery dance:
            // query aligned frame count -> recompute 100ns period -> release old client ->
            // activate fresh client -> initialize with aligned period.
            let aligned_frames = client
                .GetBufferSize()
                .context("GetBufferSize after alignment error failed")?;
            let aligned_hns = frames_to_hns(aligned_frames, fmt.sample_rate);
            drop(client);
            client = device
                .Activate(CLSCTX_ALL, None)
                .context("Re-activate IAudioClient after alignment failed")?;
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    aligned_hns,
                    aligned_hns,
                    cand.as_ptr(),
                    None,
                )
                .context("WASAPI Exclusive Initialize failed after alignment")?;
        } else {
            return Err(anyhow!("WASAPI Exclusive Initialize failed: {err}"));
        }
    }

    let event = create_auto_reset_event()?;
    if let Err(e) = client.SetEventHandle(event) {
        let _ = CloseHandle(event);
        return Err(anyhow!("SetEventHandle (exclusive) failed: {e}"));
    }

    let buffer_frames = client.GetBufferSize()?;
    Ok(OpenedClient {
        client,
        event,
        info: StreamInfo {
            format: fmt,
            actual_mode: LatencyMode::Exclusive,
            buffer_frames,
            period_frames: buffer_frames,
            queue_frames: buffer_frames,
            fallback_reason: None,
        },
    })
}

unsafe fn try_open_shared_low_latency(
    device: &IMMDevice,
    buffer: BufferPreference,
) -> anyhow::Result<OpenedClient> {
    let client3: IAudioClient3 = device
        .Activate(CLSCTX_ALL, None)
        .context("Activate IAudioClient3 failed (requires Windows 10+)")?;

    // Request RAW audio stream (bypasses Windows Spatial Sound / Realtek / Nahimic APOs that
    // add 15–40 ms of hidden latency and squash guitar dynamics). Ignored gracefully on drivers
    // that do not advertise RAW support.
    let props = AudioClientProperties {
        cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
        bIsOffload: false.into(),
        eCategory: AudioCategory_Media,
        Options: AUDCLNT_STREAMOPTIONS_RAW,
    };
    let _ = client3.SetClientProperties(&props);

    let mix_guard = MixFormatPtr(client3.GetMixFormat().context("GetMixFormat failed")?);
    let fmt = parse_waveformat(mix_guard.0)
        .ok_or_else(|| anyhow!("Unsupported shared mix format on endpoint"))?;

    let (mut default_p, mut fundamental_p, mut min_p, mut max_p) = (0u32, 0u32, 0u32, 0u32);
    client3
        .GetSharedModeEnginePeriod(
            mix_guard.0,
            &mut default_p,
            &mut fundamental_p,
            &mut min_p,
            &mut max_p,
        )
        .context("GetSharedModeEnginePeriod failed")?;

    let step = fundamental_p.max(1);
    let chosen_period = match buffer.target_frames() {
        None => min_p,
        Some(target) => {
            let rounded = ((target.max(min_p) + step - 1) / step) * step;
            rounded.clamp(min_p, max_p)
        }
    };

    client3
        .InitializeSharedAudioStream(
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            chosen_period,
            mix_guard.0,
            None,
        )
        .context("InitializeSharedAudioStream failed")?;

    let client: IAudioClient = client3.cast()?;
    let event = create_auto_reset_event()?;
    if let Err(e) = client.SetEventHandle(event) {
        let _ = CloseHandle(event);
        return Err(anyhow!("SetEventHandle (LL-shared) failed: {e}"));
    }

    let buffer_frames = client.GetBufferSize()?;
    Ok(OpenedClient {
        client,
        event,
        info: StreamInfo {
            format: fmt,
            actual_mode: LatencyMode::SharedLowLatency,
            buffer_frames,
            period_frames: chosen_period.max(16),
            queue_frames: StreamInfo::shared_queue_frames(chosen_period.max(16), buffer_frames),
            fallback_reason: None,
        },
    })
}

/// `extra_flags`: e.g. `AUDCLNT_STREAMFLAGS_LOOPBACK` to capture what a render endpoint plays.
unsafe fn try_open_shared_standard(device: &IMMDevice, extra_flags: u32) -> anyhow::Result<OpenedClient> {
    let client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .context("Activate IAudioClient (shared) failed")?;

    let mut default_hns = 0i64;
    let mut min_hns = 0i64;
    let _ = client.GetDevicePeriod(Some(&mut default_hns), Some(&mut min_hns));

    let mix_guard = client.GetMixFormat().ok().map(MixFormatPtr);
    let parsed_mix = mix_guard.as_ref().and_then(|g| parse_waveformat(g.0));

    let fmt = if let (Some(guard), Some(native_fmt)) = (mix_guard.as_ref(), parsed_mix) {
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK | extra_flags,
                0,
                0,
                guard.0,
                None,
            )
            .context("WASAPI Shared Initialize (native mix format) failed")?;
        native_fmt
    } else {
        // Fallback: ask Windows to autoconvert to 48 kHz stereo f32.
        let fallback_fmt = StreamFormat {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let ext = build_waveformat_ext(fallback_fmt);
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            | extra_flags;
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &ext.Format, None)
            .context("WASAPI Shared Initialize (autoconvert) failed")?;
        fallback_fmt
    };

    let event = create_auto_reset_event()?;
    if let Err(e) = client.SetEventHandle(event) {
        let _ = CloseHandle(event);
        return Err(anyhow!("SetEventHandle (shared) failed: {e}"));
    }

    let buffer_frames = client.GetBufferSize()?;
    let period_frames = if default_hns > 0 {
        hns_to_frames(default_hns, fmt.sample_rate)
    } else {
        buffer_frames / 2
    };

    Ok(OpenedClient {
        client,
        event,
        info: StreamInfo {
            format: fmt,
            actual_mode: LatencyMode::SharedStandard,
            buffer_frames,
            period_frames: period_frames.max(16),
            queue_frames: StreamInfo::shared_queue_frames(period_frames.max(16), buffer_frames),
            fallback_reason: None,
        },
    })
}

fn summarize_wasapi_error(err: &anyhow::Error) -> String {
    let raw = format!("{err:#}");
    let upper = raw.to_ascii_uppercase();
    if upper.contains("8889000A") {
        "device in use by another app".into()
    } else if upper.contains("8889000E") {
        "exclusive mode disabled in Windows Sound settings".into()
    } else if upper.contains("88890025") || upper.contains("88890028") {
        "engine period locked by another app".into()
    } else if upper.contains("88890008") {
        "format not supported".into()
    } else if upper.contains("88890016") {
        "invalid buffer size".into()
    } else {
        raw.lines().next().unwrap_or("driver rejected mode").to_string()
    }
}

fn open_client_with_plan(
    endpoint_id: &str,
    mode: LatencyMode,
    buffer: BufferPreference,
    allow_fallback: bool,
) -> anyhow::Result<OpenedClient> {
    let device = open_imm_device(endpoint_id)
        .with_context(|| format!("Audio endpoint not found ({endpoint_id})"))?;

    let attempts: &[LatencyMode] = match (mode, allow_fallback) {
        (LatencyMode::Exclusive, true) => &[
            LatencyMode::Exclusive,
            LatencyMode::SharedLowLatency,
            LatencyMode::SharedStandard,
        ],
        (LatencyMode::Exclusive, false) => &[LatencyMode::Exclusive],
        (LatencyMode::SharedLowLatency, true) => &[
            LatencyMode::SharedLowLatency,
            LatencyMode::SharedStandard,
        ],
        (LatencyMode::SharedLowLatency, false) => &[LatencyMode::SharedLowLatency],
        (LatencyMode::SharedStandard, _) => &[LatencyMode::SharedStandard],
    };

    let mut last_err = None;
    let mut first_err_reason: Option<String> = None;
    for &attempt in attempts {
        // SAFETY: COM initialized on this thread via `open_imm_device`.
        let res = unsafe {
            match attempt {
                LatencyMode::Exclusive => try_open_exclusive(&device, buffer),
                LatencyMode::SharedLowLatency => try_open_shared_low_latency(&device, buffer),
                LatencyMode::SharedStandard => try_open_shared_standard(&device, 0),
            }
        };
        match res {
            Ok(mut opened) => {
                if opened.info.actual_mode != mode {
                    opened.info.fallback_reason = first_err_reason;
                }
                return Ok(opened);
            }
            Err(e) => {
                if first_err_reason.is_none() {
                    first_err_reason = Some(summarize_wasapi_error(&e));
                }
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow!("Failed to open WASAPI audio stream")))
}

fn wait_event(handle: HANDLE, timeout_ms: u32) -> WaitOutcome {
    // SAFETY: `handle` is an owned Win32 event handle.
    let res = unsafe { WaitForSingleObject(handle, timeout_ms) };
    if res == WAIT_OBJECT_0 {
        WaitOutcome::Ready
    } else if res == WAIT_TIMEOUT {
        WaitOutcome::Timeout
    } else {
        WaitOutcome::Failed
    }
}

/// Event-driven low-latency WASAPI capture stream.
pub struct CaptureStream {
    right: usize,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: HANDLE,
    info: StreamInfo,
    started: bool,
}

// SAFETY: COM objects belong to the multithreaded apartment and are owned by one thread at a time.
unsafe impl Send for CaptureStream {}

impl CaptureStream {
    /// Opens and configures the WASAPI capture stream without starting DMA yet.
    /// Call [`CaptureStream::start`] once both capture and render streams are ready.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let opened = open_client_with_plan(endpoint_id, mode, buffer, allow_fallback)?;
        // SAFETY: COM calls on initialized client owned here.
        unsafe {
            let capture: IAudioCaptureClient = match opened.client.GetService() {
                Ok(c) => c,
                Err(e) => {
                    let _ = CloseHandle(opened.event);
                    return Err(e.into());
                }
            };
            Ok(Self {
                right: 1,
                client: opened.client,
                capture,
                event: opened.event,
                info: opened.info,
                started: false,
            })
        }
    }

    /// Opens a loopback capture of what Windows plays on the render endpoint `render_id`
    /// (shared mode, that endpoint's mix format). It delivers no packets while nothing plays.
    pub fn open_loopback(render_id: &str) -> anyhow::Result<Self> {
        ensure_com();
        let device = open_imm_device(render_id).with_context(|| format!("Audio endpoint not found ({render_id})"))?;
        // SAFETY: COM initialized on this thread; client owned here.
        unsafe {
            let opened = try_open_shared_standard(&device, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
            let capture: IAudioCaptureClient = match opened.client.GetService() {
                Ok(c) => c,
                Err(e) => {
                    let _ = CloseHandle(opened.event);
                    return Err(e.into());
                }
            };
            Ok(Self { right: 1, client: opened.client, capture, event: opened.event, info: opened.info, started: false })
        }
    }

    /// Before starting, map a zero-based input from the negotiated format to R.
    pub fn select_right_channel(&mut self, channel: usize) -> bool {
        if self.started || channel >= self.info.format.channels as usize {
            return false;
        }
        self.right = channel;
        true
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        if self.started {
            return Ok(());
        }
        ensure_com();
        // SAFETY: COM call on initialized client owned here.
        unsafe {
            self.client.Start()?;
        }
        self.started = true;
        Ok(())
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        wait_event(self.event, timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream: MMCSS "Pro Audio".
    pub fn realtime_guard(&self) -> Option<MmcssGuard> {
        boost_audio_thread()
    }

    /// Drains all ready capture packets and decodes them into `out` as stereo `[f32; 2]`.
    pub fn read_into(&mut self, out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        ensure_com();
        out.clear();
        let mut total = 0usize;
        let block_align = self.info.format.block_align();

        // SAFETY: each packet is read strictly between `GetBuffer` and `ReleaseBuffer`.
        unsafe {
            // In Exclusive event-driven mode, `GetNextPacketSize` is not guaranteed by all drivers
            // to be non-zero in the same way as shared mode, so we call `GetBuffer` in a loop until
            // `frames == 0` (or `AUDCLNT_S_BUFFER_EMPTY`).
            let is_exclusive = self.info.actual_mode == LatencyMode::Exclusive;
            loop {
                if !is_exclusive {
                    let next = self.capture.GetNextPacketSize().map_err(|_| StreamLost)?;
                    if next == 0 {
                        break;
                    }
                }
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|_| StreamLost)?;
                if frames == 0 {
                    break;
                }
                let n = frames as usize;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    out.extend(std::iter::repeat_n([0.0f32; 2], n));
                } else {
                    let byte_len = n * block_align;
                    let raw = std::slice::from_raw_parts(data as *const u8, byte_len);
                    decode_capture_mapped(raw, n, self.info.format, self.right, out);
                }
                self.capture.ReleaseBuffer(frames).map_err(|_| StreamLost)?;
                total += n;
                if is_exclusive {
                    break;
                }
            }
        }
        Ok(total)
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        ensure_com();
        // SAFETY: stops client (if started) and closes owned event handle.
        unsafe {
            if self.started {
                let _ = self.client.Stop();
            }
            let _ = CloseHandle(self.event);
        }
    }
}

/// Event-driven low-latency WASAPI render stream.
pub struct RenderStream {
    client: IAudioClient,
    render: IAudioRenderClient,
    event: HANDLE,
    info: StreamInfo,
    started: bool,
}

// SAFETY: COM objects belong to the multithreaded apartment and are owned by one thread at a time.
unsafe impl Send for RenderStream {}

impl RenderStream {
    /// Opens and configures the WASAPI render stream without starting DMA yet.
    /// Call [`RenderStream::start`] once both capture and render streams are ready.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let opened = open_client_with_plan(endpoint_id, mode, buffer, allow_fallback)?;
        // SAFETY: COM calls on initialized client owned here.
        unsafe {
            let render: IAudioRenderClient = match opened.client.GetService() {
                Ok(r) => r,
                Err(e) => {
                    let _ = CloseHandle(opened.event);
                    return Err(e.into());
                }
            };
            Ok(Self {
                client: opened.client,
                render,
                event: opened.event,
                info: opened.info,
                started: false,
            })
        }
    }

    /// Tight double-buffered render queue depth kept full in Shared modes so we NEVER stuff
    /// Windows' entire 22–30 ms shared ring buffer when `IAudioClient3` runs at a 2.67 ms period,
    /// while always keeping a full 2x period ahead of `audiodg.exe` so it never starves.
    #[inline]
    fn target_queue_frames(&self) -> u32 {
        match self.info.actual_mode {
            LatencyMode::Exclusive => self.info.buffer_frames,
            LatencyMode::SharedLowLatency | LatencyMode::SharedStandard => {
                let desired = self.info.period_frames.saturating_mul(2);
                desired
                    .min(self.info.buffer_frames)
                    .max(self.info.period_frames.min(self.info.buffer_frames))
            }
        }
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        if self.started {
            return Ok(());
        }
        ensure_com();
        // SAFETY: primes hardware buffer with initial silence matching our double-buffer target
        // and starts DMA cleanly with zero first-cycle starvation.
        unsafe {
            let prime_frames = match self.info.actual_mode {
                LatencyMode::Exclusive => self.info.buffer_frames,
                LatencyMode::SharedLowLatency | LatencyMode::SharedStandard => {
                    self.target_queue_frames().min(self.info.buffer_frames).max(1)
                }
            };
            if let Ok(ptr) = self.render.GetBuffer(prime_frames) {
                let bytes = prime_frames as usize * self.info.format.block_align();
                if !ptr.is_null() {
                    std::ptr::write_bytes(ptr, 0, bytes);
                }
                let _ = self.render.ReleaseBuffer(
                    prime_frames,
                    AUDCLNT_BUFFERFLAGS_SILENT.0 as u32,
                );
            }
            self.client.Start()?;
        }
        self.started = true;
        Ok(())
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        wait_event(self.event, timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream: MMCSS "Pro Audio".
    pub fn realtime_guard(&self) -> Option<MmcssGuard> {
        boost_audio_thread()
    }

    /// Requests the next writable DMA buffer from WASAPI, invokes `fill` to synthesize stereo
    /// `[f32; 2]` audio into `scratch`, encodes into the hardware's native sample format, and
    /// submits it. Returns the peak absolute sample level of the rendered block.
    pub fn render_block<F>(
        &mut self,
        mix: ChannelMix,
        gain: f32,
        scratch: &mut Vec<[f32; 2]>,
        mut fill: F,
    ) -> Result<f32, StreamLost>
    where
        F: FnMut(&mut [[f32; 2]]),
    {
        ensure_com();
        // SAFETY: buffer pointer is valid strictly between `GetBuffer` and `ReleaseBuffer`.
        unsafe {
            let frames_to_write = if self.info.actual_mode == LatencyMode::Exclusive {
                // Event-driven exclusive mode always expects exactly `buffer_frames` per wakeup.
                self.info.buffer_frames
            } else {
                let padding = self.client.GetCurrentPadding().map_err(|_| StreamLost)?;
                let target_q = self.target_queue_frames();
                if padding >= target_q {
                    0
                } else {
                    (target_q - padding).min(self.info.buffer_frames.saturating_sub(padding))
                }
            };

            if frames_to_write == 0 {
                return Ok(0.0);
            }

            let n = frames_to_write as usize;
            scratch.resize(n, [0.0, 0.0]);
            fill(&mut scratch[..n]);

            let data_ptr = self.render.GetBuffer(frames_to_write).map_err(|_| StreamLost)?;
            let byte_len = n * self.info.format.block_align();
            let raw_out = std::slice::from_raw_parts_mut(data_ptr as *mut u8, byte_len);
            let peak = encode_render_buffer(&scratch[..n], self.info.format, mix, gain, raw_out);
            self.render
                .ReleaseBuffer(frames_to_write, 0)
                .map_err(|_| StreamLost)?;
            Ok(peak)
        }
    }
}

impl Drop for RenderStream {
    fn drop(&mut self) {
        ensure_com();
        // SAFETY: stops client (if started) and closes owned event handle.
        unsafe {
            if self.started {
                let _ = self.client.Stop();
            }
            let _ = CloseHandle(self.event);
        }
    }
}
