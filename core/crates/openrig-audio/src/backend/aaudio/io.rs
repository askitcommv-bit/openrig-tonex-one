//! AAudio streams with the same pull-style contract as the other backends.
//!
//! Each stream runs in AAudio's callback mode: AAudio calls us on its own real-time thread (the
//! one Android boosts to `SCHED_FIFO`; an app's own threads can't get that), and the callback only
//! copies frames between the device buffer and a lock-free SPSC ring, then posts a semaphore
//! (`sem_post`: no lock, no allocation, safe on a real-time thread). The router's worker thread
//! keeps its usual shape: `wait()` → `read_into()` / `render_block()`.
//!
//! Android specifics handled here:
//! - Low-latency performance mode, and exclusive (MMAP) access when asked and Android grants it;
//!   what was really granted is read back and reported, since Android quietly gives less.
//! - The output's latency is tuned the way Oboe's `LatencyTuner` does it: start small (two bursts
//!   in AAudio's buffer, one callback's worth in our ring) and grow only when a glitch shows it's
//!   needed (AAudio's xrun count, or a callback that found our ring short). "Auto (Lowest)" only;
//!   a fixed buffer size stays as asked.
//! - Unplugging the device, or Android re-routing a stream, arrives on AAudio's error callback:
//!   the stream reports `StreamLost` and the router reopens it on whatever is there.
//! - Capture needs the "Microphone" permission (`RECORD_AUDIO`), also from a USB interface.

use super::device::{self, record_permission_granted};
use super::names::Device;
use super::sys::*;
use crate::backend::{StreamInfo, StreamLost, WaitOutcome};
use crate::convert::{soft_limit, SampleFormat, StreamFormat};
use crate::ringbuf::{spsc_ring, RingConsumer, RingProducer};
use crate::types::{BufferPreference, ChannelMix, Flow, LatencyMode};
use anyhow::bail;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Largest piece copied in one go inside the callback (larger callbacks are split, never allocated).
const IO_CHUNK_FRAMES: usize = 1024;
/// Ring between the callback and the worker: 341 ms at 48 kHz, far more than any queue target.
const RING_FRAMES: usize = 16_384;
/// The render ring's target never grows past this many bursts.
const MAX_RING_BURSTS: u32 = 4;
/// Callbacks at the start of a stream whose short reads and xruns are startup, not glitches.
const STARTUP_CALLBACKS: u64 = 8;

fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: plain vDSO clock read into a local.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// What the error callback touches: kept apart from the generic ring state so one non-generic
/// function serves every stream.
struct Signals {
    sem: UnsafeCell<libc::sem_t>,
    lost: AtomicBool,
    /// The AAudio error that ended the stream (0 = none).
    error: AtomicI32,
    /// Set while AAudio's error callback runs, so teardown never frees what it's using.
    in_error_callback: AtomicBool,
}

impl Signals {
    fn post(&self) {
        // SAFETY: initialised in `Handle::open`, destroyed only after the stream is closed.
        unsafe { libc::sem_post(self.sem.get()) };
    }
}

/// What the data callback shares with the owning stream.
struct Shared<E> {
    signals: Signals,
    /// Interleaved channels of the device buffer (set before the stream starts).
    channels: AtomicU32,
    /// Frames in the last callback, and the most seen in one callback.
    cycle_frames: AtomicU32,
    max_cycle_frames: AtomicU32,
    callbacks: AtomicU64,
    frames: AtomicU64,
    /// Render: frames played as silence because the worker hadn't refilled the ring in time.
    /// Capture: frames dropped because the worker hadn't drained it. Both are audible glitches.
    short_frames: AtomicU64,
    short_events: AtomicU64,
    /// Longest gap between two callbacks since the last [`StreamStats`] read, and the last one's time.
    max_gap_ns: AtomicU64,
    last_ns: AtomicU64,
    /// AAudio's xrun count when the start-up callbacks were over (later ones are glitches).
    xrun_baseline: AtomicI32,
    /// Ring end owned by the callback (producer for capture, consumer for render). Only the
    /// callback touches it once the stream is open, so the `UnsafeCell` is never aliased.
    end: UnsafeCell<E>,
    scratch: UnsafeCell<Vec<[f32; 2]>>,
}

impl<E> Shared<E> {
    /// Book-keeping at the top of every callback (atomics and a vDSO clock read only).
    fn note_cycle(&self, stream: *mut AAudioStream, frames: usize) {
        let f = frames as u32;
        self.cycle_frames.store(f, Ordering::Relaxed);
        if f > self.max_cycle_frames.load(Ordering::Relaxed) {
            self.max_cycle_frames.store(f, Ordering::Relaxed);
        }
        if self.callbacks.fetch_add(1, Ordering::Relaxed) + 1 == STARTUP_CALLBACKS {
            // SAFETY: a non-blocking getter on the stream this callback serves.
            self.xrun_baseline.store(unsafe { AAudioStream_getXRunCount(stream) }, Ordering::Relaxed);
        }
        self.frames.fetch_add(frames as u64, Ordering::Relaxed);
        let t = now_ns();
        let last = self.last_ns.swap(t, Ordering::Relaxed);
        if last != 0 {
            let gap = t.saturating_sub(last);
            if gap > self.max_gap_ns.load(Ordering::Relaxed) {
                self.max_gap_ns.store(gap, Ordering::Relaxed);
            }
        }
    }

    /// Counts a short callback, except while the stream is starting: the first callbacks can be
    /// bigger than a burst before the ring has seen their size, and what they miss is the
    /// priming silence anyway (nothing audible, and no reason to grow the latency).
    fn short(&self, frames: usize) {
        if self.callbacks.load(Ordering::Relaxed) <= STARTUP_CALLBACKS {
            return;
        }
        self.short_frames.fetch_add(frames as u64, Ordering::Relaxed);
        self.short_events.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "C" fn on_error(_stream: *mut AAudioStream, user: *mut c_void, error: aaudio_result_t) {
    let signals = &*(user as *const Signals);
    signals.in_error_callback.store(true, Ordering::Release);
    signals.error.store(error, Ordering::Relaxed);
    signals.lost.store(true, Ordering::Release);
    signals.post();
    signals.in_error_callback.store(false, Ordering::Release);
}

unsafe extern "C" fn capture_callback(stream: *mut AAudioStream, user: *mut c_void, audio: *mut c_void, frames: i32) -> i32 {
    let shared = &*(user as *const Shared<RingProducer<[f32; 2]>>);
    let frames = frames.max(0) as usize;
    shared.note_cycle(stream, frames);
    let ch = shared.channels.load(Ordering::Relaxed).max(1) as usize;
    let producer = &mut *shared.end.get();
    let scratch = &mut *shared.scratch.get();
    let data = audio as *const f32;
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(IO_CHUNK_FRAMES);
        for (i, slot) in scratch[..n].iter_mut().enumerate() {
            let f = (done + i) * ch;
            // L = channel 0, R = channel 1 (or L again on a mono device).
            let l = *data.add(f);
            *slot = [l, if ch > 1 { *data.add(f + 1) } else { l }];
        }
        // A full ring means the worker stalled: drop the newest frames (the router's drift loop
        // recovers), never block this thread.
        let pushed = producer.push_slice(&scratch[..n]);
        if pushed < n {
            shared.short(n - pushed);
        }
        done += n;
    }
    shared.signals.post();
    AAUDIO_CALLBACK_RESULT_CONTINUE
}

unsafe extern "C" fn render_callback(stream: *mut AAudioStream, user: *mut c_void, audio: *mut c_void, frames: i32) -> i32 {
    let shared = &*(user as *const Shared<RingConsumer<[f32; 2]>>);
    let frames = frames.max(0) as usize;
    shared.note_cycle(stream, frames);
    let ch = shared.channels.load(Ordering::Relaxed).max(1) as usize;
    let consumer = &mut *shared.end.get();
    let scratch = &mut *shared.scratch.get();
    let out = audio as *mut f32;
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(IO_CHUNK_FRAMES);
        // An empty ring (worker late) plays silence: a click, never a stall.
        let got = consumer.pop_slice(&mut scratch[..n]);
        for (i, &frame) in scratch[..n].iter().enumerate() {
            let [l, r] = if i < got { frame } else { [0.0, 0.0] };
            let f = (done + i) * ch;
            if ch == 1 {
                *out.add(f) = 0.5 * (l + r);
            } else {
                *out.add(f) = l;
                *out.add(f + 1) = r;
                for c in 2..ch {
                    *out.add(f + c) = 0.0;
                }
            }
        }
        if got < n {
            shared.short(n - got);
        }
        done += n;
    }
    shared.signals.post();
    AAUDIO_CALLBACK_RESULT_CONTINUE
}

/// What one open attempt asks AAudio for.
#[derive(Clone, Copy)]
struct Request {
    flow: Flow,
    device_id: i32,
    rate: Option<i32>,
    channels: i32,
    exclusive: bool,
    low_latency: bool,
    /// Use `AAUDIO_INPUT_PRESET_UNPROCESSED` even in low-latency mode (USB interfaces: keeps
    /// raw digital capture and avoids triggering voice/call audio-policy routing).
    unprocessed_input: bool,
}

/// An open AAudio stream plus its callback state; stops, closes and frees in order on drop.
struct Handle<E> {
    stream: NonNull<AAudioStream>,
    /// Owned allocation (from `Box::leak`), freed in `Drop` once AAudio can no longer reach it.
    shared: NonNull<Shared<E>>,
    started: bool,
}

// SAFETY: the ring end inside is only used by AAudio's callback; the rest is atomics and a
// semaphore, and the stream handle is used from one thread at a time.
unsafe impl<E: Send> Send for Handle<E> {}

impl<E> Handle<E> {
    fn open(req: Request, end: E, callback: AAudioStream_dataCallback) -> Result<Self, aaudio_result_t> {
        let shared = NonNull::from(Box::leak(Box::new(Shared {
            signals: Signals {
                // SAFETY: an all-zero sem_t is valid storage; `sem_init` below sets it up.
                sem: UnsafeCell::new(unsafe { std::mem::zeroed() }),
                lost: AtomicBool::new(false),
                error: AtomicI32::new(0),
                in_error_callback: AtomicBool::new(false),
            },
            channels: AtomicU32::new(req.channels.max(1) as u32),
            cycle_frames: AtomicU32::new(0),
            max_cycle_frames: AtomicU32::new(0),
            callbacks: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            short_frames: AtomicU64::new(0),
            short_events: AtomicU64::new(0),
            max_gap_ns: AtomicU64::new(0),
            last_ns: AtomicU64::new(0),
            xrun_baseline: AtomicI32::new(0),
            end: UnsafeCell::new(end),
            scratch: UnsafeCell::new(vec![[0.0; 2]; IO_CHUNK_FRAMES]),
        })));
        // SAFETY: the allocation is ours until `Drop`; the semaphore is process-private.
        let free = |sem_ok: bool| unsafe {
            if sem_ok {
                libc::sem_destroy(shared.as_ref().signals.sem.get());
            }
            drop(Box::from_raw(shared.as_ptr()));
        };
        // SAFETY: as above.
        if unsafe { libc::sem_init(shared.as_ref().signals.sem.get(), 0, 0) } != 0 {
            free(false);
            return Err(-896);
        }
        let mut builder: *mut AAudioStreamBuilder = std::ptr::null_mut();
        // SAFETY: plain AAudio builder calls; the user pointers stay valid until the stream is
        // closed in `Drop` (or freed right here if opening fails).
        unsafe {
            let r = AAudio_createStreamBuilder(&mut builder);
            if r != AAUDIO_OK || builder.is_null() {
                free(true);
                return Err(r);
            }
            let input = req.flow == Flow::Recording;
            AAudioStreamBuilder_setDirection(builder, if input { AAUDIO_DIRECTION_INPUT } else { AAUDIO_DIRECTION_OUTPUT });
            AAudioStreamBuilder_setDeviceId(builder, req.device_id);
            AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_FLOAT);
            AAudioStreamBuilder_setChannelCount(builder, req.channels);
            AAudioStreamBuilder_setSampleRate(builder, req.rate.unwrap_or(AAUDIO_UNSPECIFIED));
            AAudioStreamBuilder_setSharingMode(
                builder,
                if req.exclusive { AAUDIO_SHARING_MODE_EXCLUSIVE } else { AAUDIO_SHARING_MODE_SHARED },
            );
            AAudioStreamBuilder_setPerformanceMode(
                builder,
                if req.low_latency { AAUDIO_PERFORMANCE_MODE_LOW_LATENCY } else { AAUDIO_PERFORMANCE_MODE_NONE },
            );
            if input {
                AAudioStreamBuilder_setInputPreset(
                    builder,
                    if req.unprocessed_input || !req.low_latency {
                        AAUDIO_INPUT_PRESET_UNPROCESSED
                    } else {
                        AAUDIO_INPUT_PRESET_VOICE_PERFORMANCE
                    },
                );
            } else {
                AAudioStreamBuilder_setUsage(builder, AAUDIO_USAGE_MEDIA);
                AAudioStreamBuilder_setContentType(builder, AAUDIO_CONTENT_TYPE_MUSIC);
            }
            AAudioStreamBuilder_setDataCallback(builder, Some(callback), shared.as_ptr().cast());
            let signals = (&shared.as_ref().signals as *const Signals) as *mut c_void;
            AAudioStreamBuilder_setErrorCallback(builder, Some(on_error), signals);
            let mut stream: *mut AAudioStream = std::ptr::null_mut();
            let r = AAudioStreamBuilder_openStream(builder, &mut stream);
            AAudioStreamBuilder_delete(builder);
            if r != AAUDIO_OK || stream.is_null() {
                free(true);
                return Err(r);
            }
            if AAudioStream_getFormat(stream) != AAUDIO_FORMAT_PCM_FLOAT {
                // Never seen (AAudio converts to float in both sharing modes), but the callbacks
                // only speak float: refuse rather than play noise.
                AAudioStream_close(stream);
                free(true);
                return Err(-883);
            }
            shared.as_ref().channels.store(AAudioStream_getChannelCount(stream).max(1) as u32, Ordering::Relaxed);
            Ok(Self { stream: NonNull::new_unchecked(stream), shared, started: false })
        }
    }

    fn ptr(&self) -> *mut AAudioStream {
        self.stream.as_ptr()
    }

    fn shared(&self) -> &Shared<E> {
        // SAFETY: the allocation lives until `Drop`.
        unsafe { self.shared.as_ref() }
    }

    fn start(&mut self) -> anyhow::Result<()> {
        if self.started {
            return Ok(());
        }
        // SAFETY: open stream.
        let r = unsafe { AAudioStream_requestStart(self.ptr()) };
        if r != AAUDIO_OK {
            bail!("AAudio couldn't start the stream ({})", result_text(r));
        }
        self.started = true;
        Ok(())
    }

    fn is_lost(&self) -> bool {
        self.shared().signals.lost.load(Ordering::Acquire)
    }

    fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        if self.is_lost() {
            return WaitOutcome::Failed;
        }
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: clock read into a local; the semaphore lives until `Drop`.
        let r = unsafe {
            libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts);
            #[allow(clippy::useless_conversion)] // c_long is 32-bit on armv7
            let ns = i64::from(ts.tv_nsec) + timeout_ms as i64 * 1_000_000;
            ts.tv_sec += (ns / 1_000_000_000) as libc::time_t;
            ts.tv_nsec = (ns % 1_000_000_000) as libc::c_long;
            libc::sem_timedwait(self.shared().signals.sem.get(), &ts)
        };
        if self.is_lost() {
            WaitOutcome::Failed
        } else if r == 0 {
            WaitOutcome::Ready
        } else if unsafe { AAudioStream_getState(self.ptr()) } == AAUDIO_STREAM_STATE_DISCONNECTED {
            // Seen on some devices without an error callback.
            self.shared().signals.lost.store(true, Ordering::Release);
            WaitOutcome::Failed
        } else {
            WaitOutcome::Timeout
        }
    }

    fn stats(&self, flow: Flow) -> StreamStats {
        let s = self.shared();
        let p = self.ptr();
        // SAFETY: getters on an open stream, from a non-callback thread.
        unsafe {
            let rate = AAudioStream_getSampleRate(p).max(1);
            StreamStats {
                device_id: AAudioStream_getDeviceId(p),
                sample_rate: rate as u32,
                channels: AAudioStream_getChannelCount(p).max(0) as u32,
                exclusive: AAudioStream_getSharingMode(p) == AAUDIO_SHARING_MODE_EXCLUSIVE,
                low_latency: AAudioStream_getPerformanceMode(p) == AAUDIO_PERFORMANCE_MODE_LOW_LATENCY,
                burst_frames: AAudioStream_getFramesPerBurst(p).max(0) as u32,
                buffer_frames: AAudioStream_getBufferSizeInFrames(p).max(0) as u32,
                capacity_frames: AAudioStream_getBufferCapacityInFrames(p).max(0) as u32,
                ring_target_frames: 0,
                aaudio_xruns: (AAudioStream_getXRunCount(p) - s.xrun_baseline.load(Ordering::Relaxed)).max(0) as u32,
                callbacks: s.callbacks.load(Ordering::Relaxed),
                frames: s.frames.load(Ordering::Relaxed),
                last_callback_frames: s.cycle_frames.load(Ordering::Relaxed),
                max_callback_frames: s.max_cycle_frames.load(Ordering::Relaxed),
                max_callback_gap_us: (s.max_gap_ns.swap(0, Ordering::Relaxed) / 1000) as u32,
                ring_short_frames: s.short_frames.load(Ordering::Relaxed),
                ring_short_events: s.short_events.load(Ordering::Relaxed),
                device_latency_ms: device_latency_ms(p, flow, rate),
                error: s.signals.error.load(Ordering::Relaxed),
            }
        }
    }
}

/// AAudio's own estimate of the device leg's latency, from its presentation / capture timestamp:
/// output, how long a frame written now waits until it's heard; input, how old the newest frame
/// handed to us is. Not available until the stream has run a moment, nor on every device.
unsafe fn device_latency_ms(p: *mut AAudioStream, flow: Flow, rate: i32) -> Option<f32> {
    let (mut pos, mut t) = (0i64, 0i64);
    if AAudioStream_getTimestamp(p, CLOCK_MONOTONIC, &mut pos, &mut t) != AAUDIO_OK || t <= 0 {
        return None;
    }
    let now = now_ns() as i64;
    let frame_ns = 1e9 / rate as f64;
    let ns = match flow {
        Flow::Playback => (AAudioStream_getFramesWritten(p) - pos) as f64 * frame_ns - (now - t) as f64,
        Flow::Recording => (now - t) as f64 - (AAudioStream_getFramesRead(p) - pos) as f64 * frame_ns,
    };
    (ns.is_finite() && ns > -1e6 && ns < 1e9).then_some((ns / 1e6) as f32)
}

impl<E> Drop for Handle<E> {
    fn drop(&mut self) {
        // SAFETY: stop, then close, which returns once AAudio's callback thread is done with us.
        // The error callback runs on a thread of its own: wait (bounded) until it has left
        // before freeing what it touches; if it never does, leak rather than free under it.
        unsafe {
            if self.started {
                AAudioStream_requestStop(self.ptr());
            }
            AAudioStream_close(self.ptr());
            let signals = &self.shared.as_ref().signals;
            let deadline = Instant::now() + Duration::from_millis(200);
            std::thread::sleep(Duration::from_micros(200));
            while signals.in_error_callback.load(Ordering::Acquire) {
                if Instant::now() > deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            libc::sem_destroy(signals.sem.get());
            drop(Box::from_raw(self.shared.as_ptr()));
        }
    }
}

/// Live counters of one stream, for status lines and the test harness. Reading it resets
/// `max_callback_gap_us`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct StreamStats {
    /// AAudio's id of the device the stream really runs on.
    pub device_id: i32,
    pub sample_rate: u32,
    pub channels: u32,
    /// Android granted exclusive (MMAP) access.
    pub exclusive: bool,
    /// Android granted the low-latency path.
    pub low_latency: bool,
    /// Frames AAudio moves per hardware burst.
    pub burst_frames: u32,
    /// Frames AAudio keeps queued (output) / its buffer (input), and the most it could.
    pub buffer_frames: u32,
    pub capacity_frames: u32,
    /// Output only: frames our ring keeps ahead of AAudio's callback.
    pub ring_target_frames: u32,
    /// Underruns (output) or overruns (input) AAudio counted once the stream was running (its
    /// first few callbacks are start-up, not glitches).
    pub aaudio_xruns: u32,
    pub callbacks: u64,
    pub frames: u64,
    pub last_callback_frames: u32,
    pub max_callback_frames: u32,
    /// Longest time between two callbacks since the previous read.
    pub max_callback_gap_us: u32,
    /// Frames the callback found missing (output, played as silence) or couldn't store (input).
    pub ring_short_frames: u64,
    pub ring_short_events: u64,
    /// AAudio's own estimate of the device leg (see [`device_latency_ms`]).
    pub device_latency_ms: Option<f32>,
    /// The AAudio error that ended the stream, 0 if none.
    pub error: i32,
}

/// Opens `dev` for `flow`, trying what was asked first and stepping down when Android refuses
/// or silently routes a low-latency/exclusive stream onto a different device:
/// - Bluetooth outputs always start in Shared Standard mode (`PerformanceMode::None`,
///   `SharingMode::Shared`) because Bluetooth A2DP/LE does not support MMAP/low-latency paths.
/// - USB capture uses `AAUDIO_INPUT_PRESET_UNPROCESSED` so Android AudioPolicy stays in normal
///   media routing rather than voice/call mode.
/// - If Android opens a stream on a different device id than `dev.aaudio_id` (common on tablets
///   when a USB DAC is attached and a fast-track output ignores `setDeviceId`), close it and step
///   down to Shared Standard so AudioFlinger honors the chosen output.
fn open_device<E>(
    dev: &Device,
    flow: Flow,
    mode: LatencyMode,
    allow_fallback: bool,
    mut make_end: impl FnMut() -> (E, RingSide),
    callback: AAudioStream_dataCallback,
) -> anyhow::Result<(Handle<E>, RingSide, StreamInfo)> {
    let exclusive = mode == LatencyMode::Exclusive;
    let low_latency = mode != LatencyMode::SharedStandard;
    let mut tiers: Vec<(bool, bool)> = if flow == Flow::Playback && dev.endpoint.likely_bluetooth {
        vec![(false, false)]
    } else {
        let mut t = vec![(exclusive, low_latency)];
        if allow_fallback {
            if exclusive {
                t.push((false, low_latency));
            }
            if low_latency {
                t.push((false, false));
            }
        }
        t
    };
    tiers.dedup();

    let rate = dev.preferred_rate();
    let rates: Vec<Option<i32>> = if rate.is_some() { vec![rate, None] } else { vec![None] };
    let unprocessed_input = dev.is_usb();
    let mut last_err = AAUDIO_OK;
    let mut rerouted_retry = false;

    for (tier_idx, &(excl, ll)) in tiers.iter().enumerate() {
        let has_more_tiers = tier_idx + 1 < tiers.len();
        for &r in &rates {
            let req = Request {
                flow,
                device_id: dev.aaudio_id,
                rate: r,
                channels: dev.preferred_channels(),
                exclusive: excl,
                low_latency: ll,
                unprocessed_input,
            };
            let (end, other) = make_end();
            match Handle::open(req, end, callback) {
                Ok(h) => {
                    // SAFETY: getter on an open stream.
                    let actual_id = unsafe { AAudioStream_getDeviceId(h.ptr()) };
                    let wrong_device = dev.aaudio_id > 0 && actual_id != dev.aaudio_id;
                    if wrong_device && has_more_tiers {
                        drop(h);
                        rerouted_retry = true;
                        break;
                    }
                    let info = describe_opened(
                        &h,
                        mode,
                        excl != exclusive,
                        wrong_device,
                        rerouted_retry,
                    );
                    return Ok((h, other, info));
                }
                Err(e) => last_err = e,
            }
        }
    }
    bail!("Android couldn't open {} for {} ({})", dev.endpoint.name, flow_word(flow), result_text(last_err))
}

fn flow_word(flow: Flow) -> &'static str {
    match flow {
        Flow::Playback => "playback",
        Flow::Recording => "recording",
    }
}

/// Reads back what Android really granted and describes it as `StreamInfo`.
fn describe_opened<E>(
    h: &Handle<E>,
    asked: LatencyMode,
    stepped_down: bool,
    wrong_device: bool,
    rerouted_retry: bool,
) -> StreamInfo {
    let p = h.ptr();
    // SAFETY: getters on an open stream.
    let (rate, ch, sharing, perf, burst, capacity, size) = unsafe {
        (
            AAudioStream_getSampleRate(p).max(1) as u32,
            AAudioStream_getChannelCount(p).max(1) as u16,
            AAudioStream_getSharingMode(p),
            AAudioStream_getPerformanceMode(p),
            AAudioStream_getFramesPerBurst(p).max(1) as u32,
            AAudioStream_getBufferCapacityInFrames(p).max(0) as u32,
            AAudioStream_getBufferSizeInFrames(p).max(0) as u32,
        )
    };
    let exclusive = sharing == AAUDIO_SHARING_MODE_EXCLUSIVE;
    let low_latency = perf == AAUDIO_PERFORMANCE_MODE_LOW_LATENCY;
    let actual_mode = if exclusive {
        LatencyMode::Exclusive
    } else if low_latency {
        LatencyMode::SharedLowLatency
    } else {
        LatencyMode::SharedStandard
    };
    let mut notes = Vec::new();
    if wrong_device {
        notes.push("Android overrode output routing while USB audio is connected".to_string());
    } else if rerouted_retry {
        notes.push("Used standard shared audio so Android routes to this output".to_string());
    } else {
        if asked == LatencyMode::Exclusive && !exclusive {
            notes.push(if stepped_down {
                "Android refused exclusive access to this device".to_string()
            } else {
                "Android shares this device (no exclusive MMAP path for it)".to_string()
            });
        }
        if asked != LatencyMode::SharedStandard && !low_latency {
            notes.push("Android didn't give this device its low-latency path".to_string());
        }
    }
    StreamInfo {
        format: StreamFormat { sample_rate: rate, channels: ch.min(2), sample_format: SampleFormat::F32 },
        actual_mode,
        buffer_frames: capacity.max(size),
        period_frames: burst,
        queue_frames: size.max(burst),
        fallback_reason: (!notes.is_empty()).then(|| notes.join("; ")),
    }
}

/// The worker's end of a stream's ring.
enum RingSide {
    Consumer(RingConsumer<[f32; 2]>),
    Producer(RingProducer<[f32; 2]>),
}

// ---------------------------------------------------------------------------------------------
// Capture

/// Low-latency AAudio capture stream.
pub struct CaptureStream {
    h: Handle<RingProducer<[f32; 2]>>,
    consumer: RingConsumer<[f32; 2]>,
    info: StreamInfo,
}

impl CaptureStream {
    /// Opens the device's input (by stable endpoint key), without starting it yet.
    pub fn open(endpoint_id: &str, mode: LatencyMode, _buffer: BufferPreference, allow_fallback: bool) -> anyhow::Result<Self> {
        if !record_permission_granted() {
            device::ask_record_permission_once();
            bail!("Android hasn't allowed recording: allow the Microphone permission to hear the device");
        }
        let dev = device::find(Flow::Recording, endpoint_id)?;
        let make = || {
            let (p, c) = spsc_ring::<[f32; 2]>(RING_FRAMES);
            (p, RingSide::Consumer(c))
        };
        let (h, side, info) = open_device(&dev, Flow::Recording, mode, allow_fallback, make, capture_callback)?;
        let RingSide::Consumer(consumer) = side else { unreachable!() };
        Ok(Self { h, consumer, info })
    }

    /// Recording what Android plays needs `MediaProjection` (a screen-capture prompt); not built.
    pub fn open_loopback(_render_id: &str) -> anyhow::Result<Self> {
        bail!("Recording what Android plays (loopback) isn't available")
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        self.h.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.h.wait(timeout_ms)
    }

    /// Raises the worker thread serving this stream (see [`RealtimeGuard`]).
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::audio()
    }

    /// Drains every captured frame into `out` (replacing its contents).
    pub fn read_into(&mut self, out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        if self.h.is_lost() {
            return Err(StreamLost);
        }
        let n = self.consumer.len();
        out.clear();
        out.resize(n, [0.0; 2]);
        let got = self.consumer.pop_slice(out);
        out.truncate(got);
        Ok(got)
    }

    /// Live counters (Android only).
    pub fn stats(&self) -> StreamStats {
        self.h.stats(Flow::Recording)
    }
}

// ---------------------------------------------------------------------------------------------
// Render

/// Low-latency AAudio render stream.
pub struct RenderStream {
    h: Handle<RingConsumer<[f32; 2]>>,
    producer: RingProducer<[f32; 2]>,
    info: StreamInfo,
    /// Frames our ring keeps ahead of AAudio's callback (grows on glitches, see `tune`).
    ring_target: u32,
    /// "Auto (Lowest)": the latency tuner may grow the buffers.
    tune: bool,
    seen_xruns: i32,
    seen_short: u64,
}

impl RenderStream {
    /// Opens the device's output (by stable endpoint key), without starting it yet.
    pub fn open(endpoint_id: &str, mode: LatencyMode, buffer: BufferPreference, allow_fallback: bool) -> anyhow::Result<Self> {
        let dev = device::find(Flow::Playback, endpoint_id)?;
        let make = || {
            let (p, c) = spsc_ring::<[f32; 2]>(RING_FRAMES);
            (c, RingSide::Producer(p))
        };
        let (h, side, mut info) = open_device(&dev, Flow::Playback, mode, allow_fallback, make, render_callback)?;
        let RingSide::Producer(producer) = side else { unreachable!() };
        let burst = info.period_frames;
        // AAudio's own queue: two bursts for "Auto (Lowest)" (the tuner grows it on glitches), a
        // fixed size rounded up to whole bursts, or AAudio's default in Standard mode.
        let tune = buffer == BufferPreference::AutoLowest && info.actual_mode != LatencyMode::SharedStandard;
        let wanted = match (info.actual_mode, buffer.target_frames()) {
            (LatencyMode::SharedStandard, None) => None,
            (_, None) => Some(burst * 2),
            (_, Some(n)) => Some(n.div_ceil(burst).max(1) * burst),
        };
        if let Some(frames) = wanted {
            // SAFETY: open stream; AAudio clamps to its capacity and returns what it set.
            unsafe { AAudioStream_setBufferSizeInFrames(h.ptr(), frames as i32) };
        }
        // SAFETY: getter on an open stream.
        let size = unsafe { AAudioStream_getBufferSizeInFrames(h.ptr()) }.max(burst as i32) as u32;
        let ring_target = burst;
        info.queue_frames = size + ring_target;
        Ok(Self { h, producer, info, ring_target, tune, seen_xruns: 0, seen_short: 0 })
    }

    /// Frames kept in our ring: the target, and never less than the largest callback seen.
    fn target_queue_frames(&self) -> usize {
        let cycle = self.h.shared().max_cycle_frames.load(Ordering::Relaxed);
        (self.ring_target.max(cycle) as usize).min(self.producer.capacity())
    }

    /// The latency tuner: on a new AAudio underrun, one more burst in AAudio's buffer; on a
    /// callback that found our ring short, half a burst more in it. Never shrinks (a glitch that
    /// happened once happens again), never past the capacity / `MAX_RING_BURSTS`.
    fn tune(&mut self) {
        if !self.tune {
            return;
        }
        let burst = self.info.period_frames.max(1);
        let p = self.h.ptr();
        // SAFETY: getters / setter on an open stream from the worker thread (allowed by AAudio).
        unsafe {
            let xruns = AAudioStream_getXRunCount(p);
            if self.h.shared().callbacks.load(Ordering::Relaxed) <= STARTUP_CALLBACKS {
                // Underruns while the stream starts aren't glitches: they set the baseline.
                self.seen_xruns = xruns;
            } else if xruns > self.seen_xruns {
                self.seen_xruns = xruns;
                let size = AAudioStream_getBufferSizeInFrames(p);
                if size < AAudioStream_getBufferCapacityInFrames(p) {
                    AAudioStream_setBufferSizeInFrames(p, size + burst as i32);
                }
            }
        }
        let short = self.h.shared().short_events.load(Ordering::Relaxed);
        if short > self.seen_short {
            self.seen_short = short;
            self.ring_target = (self.ring_target + burst / 2).min(burst * MAX_RING_BURSTS);
        }
    }

    /// Primes the ring with silence so the first callbacks never starve, then starts the stream.
    pub fn start(&mut self) -> anyhow::Result<()> {
        let prime = vec![[0.0f32; 2]; self.target_queue_frames()];
        self.producer.push_slice(&prime);
        self.h.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.h.wait(timeout_ms)
    }

    /// Raises the worker thread serving this stream (see [`RealtimeGuard`]).
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::audio()
    }

    /// Frames queued in our ring and not yet taken by AAudio (push-style callers pace on it).
    pub fn queued_frames(&self) -> usize {
        self.producer.len()
    }

    /// Push-style rendering: queues `frames` as they are (no mix or gain); returns how many fit.
    pub fn push(&mut self, frames: &[[f32; 2]]) -> Result<usize, StreamLost> {
        if self.h.is_lost() {
            return Err(StreamLost);
        }
        self.tune();
        Ok(self.producer.push_slice(frames))
    }

    /// Tops the ring back up to its target: `fill` synthesises the frames, then the channel mix,
    /// gain and soft limiter are applied here so the callback only copies. Returns the block peak.
    pub fn render_block<F>(&mut self, mix: ChannelMix, gain: f32, scratch: &mut Vec<[f32; 2]>, mut fill: F) -> Result<f32, StreamLost>
    where
        F: FnMut(&mut [[f32; 2]]),
    {
        if self.h.is_lost() {
            return Err(StreamLost);
        }
        self.tune();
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

    /// Live counters (Android only).
    pub fn stats(&self) -> StreamStats {
        let mut s = self.h.stats(Flow::Playback);
        s.ring_target_frames = self.target_queue_frames() as u32;
        s
    }

    /// Frames between a sample handed to `push` / `render_block` and the device: our ring plus
    /// AAudio's queue (what the latency estimate and loop alignment should use).
    pub fn queue_frames_now(&self) -> u32 {
        // SAFETY: getter on an open stream.
        let size = unsafe { AAudioStream_getBufferSizeInFrames(self.h.ptr()) }.max(0) as u32;
        size + self.target_queue_frames() as u32
    }
}

// ---------------------------------------------------------------------------------------------
// Worker thread priority

/// Android's "urgent audio" priority for a worker thread (nice -19, what
/// `Process.setThreadPriority(THREAD_PRIORITY_URGENT_AUDIO)` sets; -16 if that's refused). Apps
/// can't get `SCHED_FIFO` for their own threads, which is why the time-critical copy runs in
/// AAudio's callback and the worker only keeps the ring topped up. Restores the old priority on
/// drop; create and drop it on the same thread.
pub struct RealtimeGuard {
    tid: libc::id_t,
    previous: i32,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl RealtimeGuard {
    const URGENT_AUDIO: i32 = -19;
    const AUDIO: i32 = -16;

    fn audio() -> Option<RealtimeGuard> {
        // SAFETY: plain syscalls on the calling thread. getpriority can legitimately return -1,
        // so errno is cleared first and checked after.
        unsafe {
            let tid = libc::gettid() as libc::id_t;
            *libc::__errno() = 0;
            let previous = libc::getpriority(libc::PRIO_PROCESS, tid);
            let previous = if previous == -1 && *libc::__errno() != 0 { 0 } else { previous };
            for nice in [Self::URGENT_AUDIO, Self::AUDIO] {
                if libc::setpriority(libc::PRIO_PROCESS, tid, nice) == 0 {
                    return Some(RealtimeGuard { tid, previous, _not_send: std::marker::PhantomData });
                }
            }
            None
        }
    }
}

impl Drop for RealtimeGuard {
    fn drop(&mut self) {
        // SAFETY: same thread (the guard is !Send).
        unsafe { libc::setpriority(libc::PRIO_PROCESS, self.tid, self.previous) };
    }
}

/// Stream-less boost (kept for callers without a stream).
pub fn boost_audio_thread() -> Option<RealtimeGuard> {
    RealtimeGuard::audio()
}
