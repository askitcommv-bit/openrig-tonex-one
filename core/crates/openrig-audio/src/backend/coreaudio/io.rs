//! Core Audio HAL streams with the same pull-style contract as the WASAPI backend.
//!
//! Each stream registers a device IOProc that runs on Core Audio's real-time IO thread and only
//! copies frames between the device buffers and a lock-free SPSC ring, then signals a dispatch
//! semaphore (both real-time safe: no locks, no allocation). The router's worker thread keeps
//! the shape it has on Windows: `wait()` → `read_into()` / `render_block()`.
//!
//! Core Audio specifics handled here:
//! - The IO buffer size is per device and shared by every stream of this process on it (last
//!   setter wins), so the render side tracks the cycle the IOProc really sees.
//! - On a duplex device (the ToneX One) each IOProc switches off the direction it doesn't use.
//! - Devices may split channels across several streams; L/R map across them in order.

use super::device::{self, global};
use super::sys::*;
use crate::backend::{StreamInfo, StreamLost, WaitOutcome};
use crate::convert::{soft_limit, SampleFormat, StreamFormat};
use crate::ringbuf::{spsc_ring, RingConsumer, RingProducer};
use crate::types::{BufferPreference, ChannelMix, Flow, LatencyMode};
use anyhow::{bail, Context};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Largest IO cycle copied in one go inside the IOProc (larger cycles are split, never allocated).
const IO_CHUNK_FRAMES: usize = 1024;
/// Floor for "Auto (Lowest)": USB devices on macOS are rarely glitch-free below this.
const AUTO_MIN_FRAMES: u32 = 64;

/// What the property listener needs: kept apart from the generic ring state so one
/// non-generic listener function serves every stream.
struct Signals {
    sema: DispatchSemaphore,
    lost: AtomicBool,
}

impl Signals {
    fn signal(&self) {
        // SAFETY: semaphore created in `Registration::new`, released only after the IOProc and
        // the listeners are gone.
        unsafe { dispatch_semaphore_signal(self.sema) };
    }
}

/// What the IOProc shares with the owning stream.
struct Shared<E> {
    signals: Signals,
    /// Frames per IO cycle as the IOProc last saw it (0 until the first cycle).
    cycle_frames: AtomicU32,
    /// Ring end owned by the IOProc (producer for capture, consumer for render). Only the
    /// IOProc touches it after the stream starts, so the `UnsafeCell` is never aliased.
    end: UnsafeCell<E>,
    scratch: UnsafeCell<Vec<[f32; 2]>>,
}

/// Properties whose change means this stream must be torn down and reopened: the device went
/// away, changed rate, stopped IO abnormally, or another app took it in hog (exclusive) mode.
const WATCHED: [u32; 4] = [
    kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyIOStoppedAbnormally,
    kAudioDevicePropertyHogMode,
];

unsafe extern "C" fn on_property_change(
    _object: AudioObjectID,
    _n: u32,
    _addresses: *const AudioObjectPropertyAddress,
    client: *mut c_void,
) -> OSStatus {
    let signals = &*(client as *const Signals);
    signals.lost.store(true, Ordering::Release);
    signals.signal();
    0
}

/// An IOProc registered on a device, plus its listeners; tears everything down in order on drop.
struct Registration<E> {
    device: AudioObjectID,
    /// Owned allocation (from `Box::into_raw`), freed in `Drop` once nothing can reach it.
    shared: NonNull<Shared<E>>,
    proc_id: AudioDeviceIOProcID,
    /// The exact listener pointer registered, so removal always matches it.
    listener: AudioObjectPropertyListenerProc,
    started: bool,
}

// SAFETY: the ring end inside is only used by the IOProc; the rest is atomics and a semaphore.
unsafe impl<E: Send> Send for Registration<E> {}

impl<E> Registration<E> {
    /// Registers `ioproc` for the `used` direction and switches the other direction off.
    fn new(device: AudioObjectID, end: E, ioproc: AudioDeviceIOProc, used: Flow) -> anyhow::Result<Self> {
        // SAFETY: plain libdispatch constructor.
        let sema = unsafe { dispatch_semaphore_create(0) };
        if sema.is_null() {
            bail!("dispatch_semaphore_create failed");
        }
        let shared = NonNull::from(Box::leak(Box::new(Shared {
            signals: Signals { sema, lost: AtomicBool::new(false) },
            cycle_frames: AtomicU32::new(0),
            end: UnsafeCell::new(end),
            scratch: UnsafeCell::new(vec![[0.0; 2]; IO_CHUNK_FRAMES]),
        })));
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: the client pointer stays valid until the IOProc is destroyed in `Drop`.
        let status = unsafe { AudioDeviceCreateIOProcID(device, ioproc, shared.as_ptr().cast(), &mut proc_id) };
        if status != 0 || proc_id.is_none() {
            // SAFETY: nothing else references the allocation or the semaphore yet.
            unsafe {
                dispatch_release(sema);
                drop(Box::from_raw(shared.as_ptr()));
            }
            bail!("AudioDeviceCreateIOProcID failed (Core Audio {})", device::os_status_text(status));
        }
        let other = match used {
            Flow::Playback => Flow::Recording,
            Flow::Recording => Flow::Playback,
        };
        device::disable_direction(device, proc_id, other);
        let listener: AudioObjectPropertyListenerProc = on_property_change;
        let reg = Self { device, shared, proc_id, listener, started: false };
        for sel in WATCHED {
            // SAFETY: removed in `Drop` (with the same pointers) before the allocation is freed.
            unsafe { AudioObjectAddPropertyListener(device, &global(sel), listener, reg.signals_ptr()) };
        }
        Ok(reg)
    }

    fn shared(&self) -> &Shared<E> {
        // SAFETY: the allocation lives until `Drop`.
        unsafe { self.shared.as_ref() }
    }

    fn signals_ptr(&self) -> *mut c_void {
        (&self.shared().signals as *const Signals) as *mut c_void
    }

    fn start(&mut self) -> anyhow::Result<()> {
        if self.started {
            return Ok(());
        }
        // SAFETY: IOProc id created for this device.
        let status = unsafe { AudioDeviceStart(self.device, self.proc_id) };
        if status != 0 {
            bail!("AudioDeviceStart failed (Core Audio {})", device::os_status_text(status));
        }
        self.started = true;
        Ok(())
    }

    fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        if self.is_lost() {
            return WaitOutcome::Failed;
        }
        // SAFETY: valid semaphore; timeout computed from "now".
        let r = unsafe {
            dispatch_semaphore_wait(
                self.shared().signals.sema,
                dispatch_time(DISPATCH_TIME_NOW, timeout_ms as i64 * 1_000_000),
            )
        };
        if self.is_lost() {
            WaitOutcome::Failed
        } else if r == 0 {
            WaitOutcome::Ready
        } else if !device::is_alive(self.device) {
            self.shared().signals.lost.store(true, Ordering::Release);
            WaitOutcome::Failed
        } else {
            WaitOutcome::Timeout
        }
    }

    fn is_lost(&self) -> bool {
        self.shared().signals.lost.load(Ordering::Acquire)
    }

    fn cycle_frames(&self) -> u32 {
        self.shared().cycle_frames.load(Ordering::Relaxed)
    }
}

impl<E> Drop for Registration<E> {
    fn drop(&mut self) {
        let dev = self.device;
        let signals = self.signals_ptr();
        // SAFETY: listeners go first (so no notification can arrive mid-teardown), then stop +
        // destroy, which return only once the IOProc can no longer run; after that nothing
        // references the allocation, which is reclaimed from its `Box::into_raw` origin.
        unsafe {
            for sel in WATCHED {
                AudioObjectRemovePropertyListener(dev, &global(sel), self.listener, signals);
            }
            if self.started {
                AudioDeviceStop(dev, self.proc_id);
            }
            AudioDeviceDestroyIOProcID(dev, self.proc_id);
            dispatch_release(self.shared().signals.sema);
            drop(Box::from_raw(self.shared.as_ptr()));
        }
    }
}

/// Settles the IO buffer size and reports it as `StreamInfo`.
fn negotiate(dev: AudioObjectID, flow: Flow, mode: LatencyMode, buffer: BufferPreference) -> anyhow::Result<StreamInfo> {
    device::check_float_streams(dev, flow)?;
    let sample_rate = device::nominal_rate(dev)?;
    let (actual_mode, fallback_reason) = match mode {
        LatencyMode::Exclusive => (
            LatencyMode::SharedLowLatency,
            Some("macOS Core Audio always shares the device; using its smallest safe buffer".to_string()),
        ),
        other => (other, None),
    };
    let wanted = match actual_mode {
        LatencyMode::SharedStandard => buffer.target_frames().or(Some(512)),
        _ => Some(buffer.target_frames().unwrap_or_else(|| device::min_buffer_frames(dev).max(AUTO_MIN_FRAMES))),
    };
    let period_frames = device::apply_buffer_frames(dev, wanted);
    Ok(StreamInfo {
        format: StreamFormat { sample_rate, channels: 2, sample_format: SampleFormat::F32 },
        actual_mode,
        // What sits between us and the device: our render queue's ceiling (see `queue_capacity`).
        buffer_frames: period_frames * 4,
        period_frames,
        // The render side keeps two IO cycles queued (see `RenderStream::target_queue_frames`).
        queue_frames: period_frames * 2,
        fallback_reason,
    })
}

/// Ring capacity: room for several IO cycles, even if another stream grows the cycle later.
fn queue_capacity(info: &StreamInfo) -> usize {
    (info.period_frames as usize * 8).max(4096)
}

fn open_device(endpoint_id: &str, flow: Flow) -> anyhow::Result<AudioObjectID> {
    let dev = device::device_for_uid(endpoint_id)?;
    if device::channel_count(dev, flow) == 0 {
        bail!("{} has no {} channels", device::name(dev), if flow == Flow::Playback { "output" } else { "input" });
    }
    Ok(dev)
}

/// Where device channel `ch` (counted across the stream buffers in order) lives: the buffer,
/// its interleave stride, and the channel's offset inside each frame.
unsafe fn locate(buffers: &[AudioBuffer], mut ch: usize) -> Option<(&AudioBuffer, usize, usize)> {
    for b in buffers {
        let n = b.mNumberChannels as usize;
        if ch < n {
            return (!b.mData.is_null()).then_some((b, n, ch));
        }
        ch -= n;
    }
    None
}

fn total_channels(buffers: &[AudioBuffer]) -> usize {
    buffers.iter().map(|b| b.mNumberChannels as usize).sum()
}

/// Frames in this IO cycle (every stream of a device carries the same count).
fn frames_in(buffers: &[AudioBuffer]) -> usize {
    buffers
        .iter()
        .find(|b| b.mNumberChannels > 0)
        .map_or(0, |b| b.mDataByteSize as usize / 4 / b.mNumberChannels as usize)
}

// ---------------------------------------------------------------------------------------------
// Capture

struct CaptureEnd {
    producer: RingProducer<[f32; 2]>,
    right: Option<usize>,
}

unsafe extern "C" fn capture_ioproc(
    _device: AudioObjectID,
    _now: *const AudioTimeStamp,
    input: *const AudioBufferList,
    _input_time: *const AudioTimeStamp,
    _output: *mut AudioBufferList,
    _output_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    let shared = &*(client as *const Shared<CaptureEnd>);
    let capture = &mut *shared.end.get();
    let scratch = &mut *shared.scratch.get();
    let buffers = AudioBufferList::buffers(input);
    let frames = frames_in(buffers);
    shared.cycle_frames.store(frames as u32, Ordering::Relaxed);
    capture_frames(capture, scratch, buffers, frames);
    shared.signals.signal();
    0
}

/// `buffers` must contain the HAL's interleaved float input for this cycle.
unsafe fn capture_frames(capture: &mut CaptureEnd, scratch: &mut [[f32; 2]], buffers: &[AudioBuffer], frames: usize) {
    // The mapped input can live in a different stream from the first channel.
    let left = locate(buffers, 0);
    let right = locate(buffers, capture.right.unwrap_or_else(|| usize::from(total_channels(buffers) > 1)));
    let (Some((lb, ls, lo)), Some((rb, rs, ro))) = (left, right) else {
        return;
    };
    let (l, r) = (lb.mData as *const f32, rb.mData as *const f32);
    let frames = frames
        .min(lb.mDataByteSize as usize / 4 / ls)
        .min(rb.mDataByteSize as usize / 4 / rs);
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(scratch.len());
        for (i, slot) in scratch[..n].iter_mut().enumerate() {
            let f = done + i;
            *slot = [*l.add(f * ls + lo), *r.add(f * rs + ro)];
        }
        // A full ring means the worker stalled; dropping the newest frames is the router's
        // drift loop's problem to recover from, never a reason to block this thread.
        capture.producer.push_slice(&scratch[..n]);
        done += n;
    }
}

#[test]
fn capture_maps_third_input_before_stereo_ring() {
    fn buffer(samples: &mut [f32], channels: u32) -> AudioBuffer {
        AudioBuffer {
            mNumberChannels: channels,
            mDataByteSize: std::mem::size_of_val(samples) as u32,
            mData: samples.as_mut_ptr().cast(),
        }
    }
    let (producer, mut consumer) = spsc_ring(8);
    let mut end = CaptureEnd { producer, right: Some(2) };
    let mut read = |buffers: &[AudioBuffer], right| {
        end.right = right;
        // SAFETY: samples below are live interleaved float slices with two complete frames.
        unsafe { capture_frames(&mut end, &mut [[0.0; 2]; 1], buffers, frames_in(buffers)) };
        let mut result = [[0.0; 2]; 2];
        assert_eq!(consumer.pop_slice(&mut result), 2);
        result
    };
    let mut interleaved = [0.5, 0.7, 0.0, 0.6, 0.8, -0.2];
    let three = [buffer(&mut interleaved, 3)];
    let expected = [[0.5, 0.0], [0.6, -0.2]];
    assert_eq!(read(&three, Some(2)), expected);
    assert_eq!(read(&three, None), [[0.5, 0.7], [0.6, 0.8]]);
    let mut wet = [0.5, 0.7, 0.6, 0.8];
    let mut dry = [0.0, -0.2];
    let split = [buffer(&mut wet, 2), buffer(&mut dry, 1)];
    assert_eq!(read(&split, Some(2)), expected);
    assert_eq!(read(&split[1..], None), [[0.0, 0.0], [-0.2, -0.2]]);
}

/// Low-latency Core Audio capture stream (input side of a device).
pub struct CaptureStream {
    reg: Registration<CaptureEnd>,
    consumer: RingConsumer<[f32; 2]>,
    info: StreamInfo,
}

impl CaptureStream {
    /// Opens the device's input with the requested buffer size, without starting IO yet.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let dev = open_device(endpoint_id, Flow::Recording)?;
        let info = negotiate(dev, Flow::Recording, mode, buffer)
            .with_context(|| format!("opening {} for capture", device::name(dev)))?;
        let (producer, consumer) = spsc_ring::<[f32; 2]>(queue_capacity(&info));
        let reg = Registration::new(dev, CaptureEnd { producer, right: None }, capture_ioproc, Flow::Recording)?;
        Ok(Self { reg, consumer, info })
    }

    /// Before starting, map a zero-based physical input to R. Leave the default mapping
    /// untouched if the device doesn't offer that input. `info()` describes the stereo ring.
    pub fn select_right_channel(&mut self, channel: usize) -> bool {
        if self.reg.started || channel >= device::channel_count(self.reg.device, Flow::Recording) as usize {
            return false;
        }
        // SAFETY: AudioDeviceStart has not run; only this owner can access the ring end.
        unsafe { (*self.reg.shared().end.get()).right = Some(channel) };
        true
    }

    /// Capturing what the Mac plays needs a virtual device or a process tap (macOS 14.4+); not
    /// built yet, so this says so instead of failing obscurely.
    pub fn open_loopback(_render_id: &str) -> anyhow::Result<Self> {
        bail!("Recording what the Mac plays (loopback) isn't available on macOS yet")
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        self.reg.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.reg.wait(timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream (see [`RealtimeGuard`]).
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::join(self.reg.device, &self.info)
    }

    /// Drains every captured frame into `out` (replacing its contents).
    pub fn read_into(&mut self, out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        if self.reg.is_lost() {
            return Err(StreamLost);
        }
        let n = self.consumer.len();
        out.clear();
        out.resize(n, [0.0; 2]);
        let got = self.consumer.pop_slice(out);
        out.truncate(got);
        Ok(got)
    }
}

// ---------------------------------------------------------------------------------------------
// Render

unsafe extern "C" fn render_ioproc(
    _device: AudioObjectID,
    _now: *const AudioTimeStamp,
    _input: *const AudioBufferList,
    _input_time: *const AudioTimeStamp,
    output: *mut AudioBufferList,
    _output_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    let shared = &*(client as *const Shared<RingConsumer<[f32; 2]>>);
    let consumer = &mut *shared.end.get();
    let scratch = &mut *shared.scratch.get();
    // The HAL hands every IOProc zeroed output buffers, so unused channels stay silent.
    let buffers = AudioBufferList::buffers(output);
    let frames = frames_in(buffers);
    shared.cycle_frames.store(frames as u32, Ordering::Relaxed);
    let mono = total_channels(buffers) == 1;
    let left = locate(buffers, 0);
    let right = if mono { None } else { locate(buffers, 1) };
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(IO_CHUNK_FRAMES);
        // An empty ring (worker late) leaves silence: a click, never a stall.
        let got = consumer.pop_slice(&mut scratch[..n]);
        for (i, src) in scratch[..got].iter().enumerate() {
            let f = done + i;
            if let Some((b, stride, off)) = left {
                *(b.mData as *mut f32).add(f * stride + off) = if mono { 0.5 * (src[0] + src[1]) } else { src[0] };
            }
            if let Some((b, stride, off)) = right {
                *(b.mData as *mut f32).add(f * stride + off) = src[1];
            }
        }
        done += n;
    }
    shared.signals.signal();
    0
}

/// Low-latency Core Audio render stream (output side of a device).
pub struct RenderStream {
    reg: Registration<RingConsumer<[f32; 2]>>,
    producer: RingProducer<[f32; 2]>,
    info: StreamInfo,
}

impl RenderStream {
    /// Opens the device's output with the requested buffer size, without starting IO yet.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let dev = open_device(endpoint_id, Flow::Playback)?;
        let info = negotiate(dev, Flow::Playback, mode, buffer)
            .with_context(|| format!("opening {} for playback", device::name(dev)))?;
        let (producer, consumer) = spsc_ring::<[f32; 2]>(queue_capacity(&info));
        let reg = Registration::new(dev, consumer, render_ioproc, Flow::Playback)?;
        Ok(Self { reg, producer, info })
    }

    /// Frames kept queued ahead of the IOProc: two IO cycles, as the WASAPI shared path does.
    /// The cycle is the one the IOProc really sees, which grows if another stream of this
    /// process asks the same device for a bigger buffer.
    fn target_queue_frames(&self) -> usize {
        let cycle = self.info.period_frames.max(self.reg.cycle_frames()) as usize;
        (cycle * 2).min(self.producer.capacity())
    }

    /// Primes the queue with silence so the first IO cycle never starves, then starts IO.
    pub fn start(&mut self) -> anyhow::Result<()> {
        let prime = vec![[0.0f32; 2]; self.target_queue_frames()];
        self.producer.push_slice(&prime);
        self.reg.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.reg.wait(timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream (see [`RealtimeGuard`]).
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::join(self.reg.device, &self.info)
    }

    /// Frames queued and not yet taken by the device (push-style callers pace themselves on it).
    pub fn queued_frames(&self) -> usize {
        self.producer.len()
    }

    /// Push-style rendering: queues `frames` as they are (no mix or gain); returns how many fit.
    pub fn push(&mut self, frames: &[[f32; 2]]) -> Result<usize, StreamLost> {
        if self.reg.is_lost() {
            return Err(StreamLost);
        }
        Ok(self.producer.push_slice(frames))
    }

    /// Tops the queue back up to its target: `fill` synthesises the frames, then the channel mix,
    /// gain and soft limiter are applied here so the IOProc only copies. Returns the block peak.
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
        if self.reg.is_lost() {
            return Err(StreamLost);
        }
        let queued = self.producer.len();
        let n = self.target_queue_frames().saturating_sub(queued).min(self.producer.available_write());
        if n == 0 {
            return Ok(0.0);
        }
        scratch.resize(n, [0.0, 0.0]);
        fill(&mut scratch[..n]);
        let mut peak = 0.0f32;
        for frame in scratch[..n].iter_mut() {
            let m = mix.apply(*frame);
            let (l, r) = (soft_limit(m[0] * gain), soft_limit(m[1] * gain));
            peak = peak.max(l.abs()).max(r.abs());
            *frame = [l, r];
        }
        self.producer.push_slice(&scratch[..n]);
        Ok(peak)
    }
}

// ---------------------------------------------------------------------------------------------
// Real-time worker threads

/// Real-time scheduling for a worker thread that serves one stream, the macOS counterpart of
/// MMCSS "Pro Audio": a Mach time-constraint policy sized to the stream's IO period, plus
/// membership of the device's IO-thread workgroup (macOS 11+), so on Apple Silicon the
/// scheduler knows the thread shares the device's deadline. Create it on the worker thread and
/// drop it there (the workgroup is left on drop).
pub struct RealtimeGuard {
    workgroup: Option<(OsWorkgroup, Box<OsWorkgroupJoinToken>)>,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl RealtimeGuard {
    fn join(dev: AudioObjectID, info: &StreamInfo) -> Option<RealtimeGuard> {
        let period_ns = info.period_frames as f64 * 1e9 / info.format.sample_rate.max(1) as f64;
        let policy_ok = set_time_constraint(period_ns);
        let workgroup = device::io_workgroup(dev).and_then(|wg| {
            let mut token = Box::new(OsWorkgroupJoinToken { sig: 0, opaque: [0; 36] });
            // SAFETY: `wg` is a retained workgroup; the token lives until we leave in `Drop`.
            if unsafe { os_workgroup_join(wg, &mut *token) } == 0 {
                Some((wg, token))
            } else {
                // SAFETY: release the reference `io_workgroup` returned.
                unsafe { os_release(wg) };
                None
            }
        });
        (policy_ok || workgroup.is_some()).then_some(RealtimeGuard { workgroup, _not_send: std::marker::PhantomData })
    }
}

impl Drop for RealtimeGuard {
    fn drop(&mut self) {
        if let Some((wg, token)) = self.workgroup.as_mut() {
            // SAFETY: same thread that joined (the guard is !Send), same token.
            unsafe {
                os_workgroup_leave(*wg, &mut **token);
                os_release(*wg);
            }
        }
    }
}

/// Mach time-constraint policy: `period_ns` per cycle, about half of it for our work.
fn set_time_constraint(period_ns: f64) -> bool {
    let mut tb = MachTimebaseInfo::default();
    // SAFETY: fills `tb`; the thread port from `mach_thread_self` is released after use.
    unsafe {
        if mach_timebase_info(&mut tb) != 0 || tb.numer == 0 {
            return false;
        }
        let period_ns = period_ns.clamp(500_000.0, 50_000_000.0);
        let to_abs = |ns: f64| (ns * tb.denom as f64 / tb.numer as f64) as u32;
        let policy = ThreadTimeConstraintPolicy {
            period: to_abs(period_ns),
            computation: to_abs(period_ns * 0.5),
            constraint: to_abs(period_ns),
            preemptible: 1,
        };
        let thread = mach_thread_self();
        let r = thread_policy_set(
            thread,
            THREAD_TIME_CONSTRAINT_POLICY,
            (&policy as *const ThreadTimeConstraintPolicy).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        );
        mach_port_deallocate(mach_task_self_, thread);
        r == 0
    }
}

/// Stream-less boost (kept for callers without a stream): a policy for a typical 128-frame cycle.
pub fn boost_audio_thread() -> Option<RealtimeGuard> {
    set_time_constraint(2_900_000.0).then_some(RealtimeGuard { workgroup: None, _not_send: std::marker::PhantomData })
}
