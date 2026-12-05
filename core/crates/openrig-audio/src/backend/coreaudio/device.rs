//! Core Audio device discovery and properties: listing devices per flow, resolving the stable
//! device UID we persist as the endpoint id, buffer sizes, and the device's own volume control.

use super::sys::*;
use crate::types::{is_likely_bluetooth_name, AudioEndpoint, Flow};
use anyhow::{bail, Context};
use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};

pub(super) fn scope(flow: Flow) -> u32 {
    match flow {
        Flow::Playback => kAudioObjectPropertyScopeOutput,
        Flow::Recording => kAudioObjectPropertyScopeInput,
    }
}

pub(super) fn addr(selector: u32, scope: u32, element: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: element }
}

pub(super) fn global(selector: u32) -> AudioObjectPropertyAddress {
    addr(selector, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain)
}

fn check(status: OSStatus, what: &str) -> anyhow::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        bail!("{what} failed (Core Audio {})", os_status_text(status))
    }
}

/// Core Audio errors are usually four printable characters (`'!dev'`, `'who?'`); show them so.
pub(super) fn os_status_text(status: OSStatus) -> String {
    let b = (status as u32).to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        format!("'{}'", String::from_utf8_lossy(&b))
    } else {
        status.to_string()
    }
}

pub(super) fn has(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> bool {
    // SAFETY: plain query on a valid address struct.
    unsafe { AudioObjectHasProperty(id, a) != 0 }
}

pub(super) fn settable(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> bool {
    let mut out: Boolean = 0;
    // SAFETY: writes one Boolean into `out`.
    let status = unsafe { AudioObjectIsPropertySettable(id, a, &mut out) };
    status == 0 && out != 0
}

/// Reads a fixed-size POD property.
pub(super) fn get<T: Copy>(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> anyhow::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    // SAFETY: Core Audio writes at most `size` bytes into `value`.
    let status = unsafe {
        AudioObjectGetPropertyData(id, a, 0, std::ptr::null(), &mut size, value.as_mut_ptr().cast())
    };
    check(status, "AudioObjectGetPropertyData")?;
    // SAFETY: zero-initialised and (partly) overwritten by Core Audio; T is plain data.
    Ok(unsafe { value.assume_init() })
}

pub(super) fn set<T: Copy>(id: AudioObjectID, a: &AudioObjectPropertyAddress, value: T) -> anyhow::Result<()> {
    // SAFETY: passes a pointer to `value` with its exact size.
    let status = unsafe {
        AudioObjectSetPropertyData(id, a, 0, std::ptr::null(), size_of::<T>() as u32, (&value as *const T).cast())
    };
    check(status, "AudioObjectSetPropertyData")
}

/// Reads a variable-length property into an 8-byte-aligned buffer.
fn get_bytes(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> anyhow::Result<Vec<u64>> {
    let mut size = 0u32;
    // SAFETY: size query.
    check(unsafe { AudioObjectGetPropertyDataSize(id, a, 0, std::ptr::null(), &mut size) }, "property size")?;
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: `buf` holds at least `size` bytes.
    let status =
        unsafe { AudioObjectGetPropertyData(id, a, 0, std::ptr::null(), &mut size, buf.as_mut_ptr().cast()) };
    check(status, "AudioObjectGetPropertyData")?;
    buf.truncate((size as usize).div_ceil(8));
    Ok(buf)
}

fn get_u32_array(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> anyhow::Result<Vec<u32>> {
    let mut size = 0u32;
    // SAFETY: size query.
    check(unsafe { AudioObjectGetPropertyDataSize(id, a, 0, std::ptr::null(), &mut size) }, "property size")?;
    let mut out = vec![0u32; size as usize / size_of::<u32>()];
    // SAFETY: `out` holds exactly `size` bytes.
    let status =
        unsafe { AudioObjectGetPropertyData(id, a, 0, std::ptr::null(), &mut size, out.as_mut_ptr().cast()) };
    check(status, "AudioObjectGetPropertyData")?;
    out.truncate(size as usize / size_of::<u32>());
    Ok(out)
}

/// Reads a `CFStringRef` property (returned retained) as UTF-8.
fn get_string(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> anyhow::Result<String> {
    let cf: CFStringRef = get(id, a)?;
    if cf.is_null() {
        bail!("empty string property");
    }
    // SAFETY: `cf` is a valid CFString we own (the getter follows the Create rule) and release here.
    unsafe {
        let len = CFStringGetLength(cf);
        let cap = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; cap.max(1) as usize];
        let ok = CFStringGetCString(cf, buf.as_mut_ptr(), cap, kCFStringEncodingUTF8);
        CFRelease(cf);
        if ok == 0 {
            bail!("CFString conversion failed");
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

/// Total channels the device offers for `flow` (summed over its streams); 0 = not in this flow.
pub(super) fn channel_count(dev: AudioObjectID, flow: Flow) -> u32 {
    let a = addr(kAudioDevicePropertyStreamConfiguration, scope(flow), kAudioObjectPropertyElementMain);
    let Ok(buf) = get_bytes(dev, &a) else { return 0 };
    if buf.is_empty() {
        return 0;
    }
    // SAFETY: Core Audio filled `buf` with an AudioBufferList; it is 8-byte aligned.
    unsafe {
        AudioBufferList::buffers(buf.as_ptr().cast::<AudioBufferList>())
            .iter()
            .map(|b| b.mNumberChannels)
            .sum()
    }
}

pub(super) fn uid(dev: AudioObjectID) -> anyhow::Result<String> {
    get_string(dev, &global(kAudioDevicePropertyDeviceUID))
}

pub(super) fn name(dev: AudioObjectID) -> String {
    get_string(dev, &global(kAudioObjectPropertyName)).unwrap_or_else(|_| format!("Audio device {dev}"))
}

pub(super) fn is_alive(dev: AudioObjectID) -> bool {
    get::<u32>(dev, &global(kAudioDevicePropertyDeviceIsAlive)).is_ok_and(|v| v != 0)
}

pub(super) fn nominal_rate(dev: AudioObjectID) -> anyhow::Result<u32> {
    let rate: f64 = get(dev, &global(kAudioDevicePropertyNominalSampleRate))?;
    if !(8_000.0..=768_000.0).contains(&rate) {
        bail!("device reports an invalid sample rate ({rate})");
    }
    Ok(rate.round() as u32)
}

fn all_devices() -> anyhow::Result<Vec<AudioObjectID>> {
    get_u32_array(kAudioObjectSystemObject, &global(kAudioHardwarePropertyDevices))
}

fn default_device(flow: Flow) -> Option<AudioObjectID> {
    let sel = match flow {
        Flow::Playback => kAudioHardwarePropertyDefaultOutputDevice,
        Flow::Recording => kAudioHardwarePropertyDefaultInputDevice,
    };
    get::<AudioObjectID>(kAudioObjectSystemObject, &global(sel)).ok().filter(|&d| d != kAudioObjectUnknown)
}

fn is_bluetooth(dev: AudioObjectID, name: &str) -> bool {
    let transport = get::<u32>(dev, &global(kAudioDevicePropertyTransportType)).unwrap_or(0);
    transport == kAudioDeviceTransportTypeBluetooth
        || transport == kAudioDeviceTransportTypeBluetoothLE
        || is_likely_bluetooth_name(name)
}

/// All devices with at least one channel in `flow`. The endpoint id is the device UID, which
/// survives reboots and replugging (the numeric `AudioObjectID` does not).
pub fn list_endpoints(flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    let default = default_device(flow);
    let mut out = Vec::new();
    for dev in all_devices().context("listing Core Audio devices")? {
        if channel_count(dev, flow) == 0 {
            continue;
        }
        let Ok(id) = uid(dev) else { continue };
        let name = name(dev);
        out.push(AudioEndpoint {
            likely_bluetooth: is_bluetooth(dev, &name),
            is_default: Some(dev) == default,
            id,
            name,
        });
    }
    Ok(out)
}

/// The live `AudioObjectID` for a persisted device UID.
pub(super) fn device_for_uid(uid_wanted: &str) -> anyhow::Result<AudioObjectID> {
    for dev in all_devices()? {
        if uid(dev).is_ok_and(|u| u == uid_wanted) {
            return Ok(dev);
        }
    }
    bail!("Audio device not found ({uid_wanted})")
}

/// Asks for an IO buffer of `wanted` frames (clamped to the device's range); returns what the
/// device actually runs at for this process. Core Audio keeps a buffer size per process, so this
/// never changes the latency other apps get.
pub(super) fn apply_buffer_frames(dev: AudioObjectID, wanted: Option<u32>) -> u32 {
    let a = global(kAudioDevicePropertyBufferFrameSize);
    if let Some(wanted) = wanted {
        let range: AudioValueRange = get(dev, &global(kAudioDevicePropertyBufferFrameSizeRange)).unwrap_or_default();
        let lo = range.mMinimum.max(1.0) as u32;
        let hi = if range.mMaximum >= 1.0 { range.mMaximum as u32 } else { 4096 };
        let frames = wanted.clamp(lo, hi.max(lo));
        let _ = set::<u32>(dev, &a, frames);
    }
    get::<u32>(dev, &a).unwrap_or(512).max(1)
}

/// Smallest IO buffer the device allows, with a floor that keeps the HAL thread comfortable.
pub(super) fn min_buffer_frames(dev: AudioObjectID) -> u32 {
    let range: AudioValueRange = get(dev, &global(kAudioDevicePropertyBufferFrameSizeRange)).unwrap_or_default();
    (range.mMinimum as u32).max(32)
}

/// Format the IOProc sees for the first stream of `flow`; the HAL hands IOProcs interleaved
/// 32-bit float per stream unless a device's virtual format was changed away from it.
pub(super) fn check_float_streams(dev: AudioObjectID, flow: Flow) -> anyhow::Result<()> {
    let streams = get_u32_array(dev, &addr(kAudioDevicePropertyStreams, scope(flow), kAudioObjectPropertyElementMain))?;
    for stream in streams {
        let asbd: AudioStreamBasicDescription = get(stream, &global(kAudioStreamPropertyVirtualFormat))?;
        let float = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0;
        let interleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0;
        if asbd.mFormatID != kAudioFormatLinearPCM || !float || asbd.mBitsPerChannel != 32 || !interleaved {
            bail!(
                "unsupported stream format on this device (needs interleaved 32-bit float, got {} bits{})",
                asbd.mBitsPerChannel,
                if float { " float" } else { " integer" }
            );
        }
    }
    Ok(())
}

/// A playback device's own volume control, as the macOS Sound settings show it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceVolume {
    /// Slider position, 0.0 ..= 1.0.
    pub level: f32,
    /// Gain that position applies, in dB (0.0 at full).
    pub db: f32,
    pub muted: bool,
}

/// The element carrying the volume: the main element, else channel 1 (common on USB devices).
fn volume_element(dev: AudioObjectID) -> Option<u32> {
    [kAudioObjectPropertyElementMain, 1].into_iter().find(|&el| {
        has(dev, &addr(kAudioDevicePropertyVolumeScalar, kAudioObjectPropertyScopeOutput, el))
    })
}

/// `Ok(None)`: the device has no volume control, so macOS plays its stream unscaled.
pub fn device_volume(uid: &str) -> anyhow::Result<Option<DeviceVolume>> {
    let dev = device_for_uid(uid)?;
    let Some(el) = volume_element(dev) else { return Ok(None) };
    let out = kAudioObjectPropertyScopeOutput;
    let level: f32 = get(dev, &addr(kAudioDevicePropertyVolumeScalar, out, el))?;
    let db: f32 = get(dev, &addr(kAudioDevicePropertyVolumeDecibels, out, el)).unwrap_or(0.0);
    let mute_addr = addr(kAudioDevicePropertyMute, out, kAudioObjectPropertyElementMain);
    let muted = has(dev, &mute_addr) && get::<u32>(dev, &mute_addr).is_ok_and(|m| m != 0);
    Ok(Some(DeviceVolume { level: level.clamp(0.0, 1.0), db, muted }))
}

/// Moves the device's volume slider (every channel element that has one) and unmutes it.
pub fn set_device_volume(uid: &str, level: f32) -> anyhow::Result<()> {
    let dev = device_for_uid(uid)?;
    let out = kAudioObjectPropertyScopeOutput;
    let level = level.clamp(0.0, 1.0);
    let mut any = false;
    for el in 0..=2u32 {
        let a = addr(kAudioDevicePropertyVolumeScalar, out, el);
        if has(dev, &a) && settable(dev, &a) {
            set::<f32>(dev, &a, level)?;
            any = true;
        }
    }
    if !any {
        bail!("this device has no volume control");
    }
    let mute_addr = addr(kAudioDevicePropertyMute, out, kAudioObjectPropertyElementMain);
    if has(dev, &mute_addr) && settable(dev, &mute_addr) {
        let _ = set::<u32>(dev, &mute_addr, 0);
    }
    Ok(())
}

/// Turns off one direction of the device for one IOProc (`kAudioDevicePropertyIOProcStreamUsage`),
/// so a playback-only stream on a duplex device such as the ToneX One doesn't also capture (no
/// microphone prompt or indicator, no input work), and a capture-only one doesn't render.
pub(super) fn disable_direction(dev: AudioObjectID, proc_id: AudioDeviceIOProcID, flow: Flow) {
    let a = addr(kAudioDevicePropertyIOProcStreamUsage, scope(flow), kAudioObjectPropertyElementMain);
    if !has(dev, &a) {
        return;
    }
    // Layout (LP64): `void* mIOProc` at 0, `UInt32 mNumberStreams` at 8, `UInt32 mStreamIsOn[]` at 12.
    let mut size = 0u32;
    // SAFETY: size query.
    if unsafe { AudioObjectGetPropertyDataSize(dev, &a, 0, std::ptr::null(), &mut size) } != 0 || size < 12 {
        return;
    }
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let proc_ptr = proc_id.map_or(std::ptr::null::<c_void>(), |f| f as *const c_void);
    // SAFETY: `buf` is 8-byte aligned and at least `size` (>= 12) bytes; the HAL reads the IOProc
    // id we put first and fills in the stream flags.
    unsafe {
        *(buf.as_mut_ptr() as *mut *const c_void) = proc_ptr;
        let mut io_size = size;
        if AudioObjectGetPropertyData(dev, &a, 0, std::ptr::null(), &mut io_size, buf.as_mut_ptr().cast()) != 0 {
            return;
        }
        let bytes = buf.as_mut_ptr() as *mut u8;
        let n = *(bytes.add(8) as *const u32) as usize;
        let flags = bytes.add(12) as *mut u32;
        for i in 0..n.min((size as usize - 12) / 4) {
            *flags.add(i) = 0;
        }
        AudioObjectSetPropertyData(dev, &a, 0, std::ptr::null(), size, buf.as_ptr().cast());
    }
}

/// The device's IO-thread workgroup (macOS 11+), retained; release with `os_release`.
pub(super) fn io_workgroup(dev: AudioObjectID) -> Option<OsWorkgroup> {
    let a = global(kAudioDevicePropertyIOThreadOSWorkgroup);
    if !has(dev, &a) {
        return None;
    }
    get::<OsWorkgroup>(dev, &a).ok().filter(|wg| !wg.is_null())
}
