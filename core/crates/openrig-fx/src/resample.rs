//! Sample-rate conversion for the 48 kHz engine.
//!
//! The converter itself lives in [`openrig_nam::resample`] (re-exported here) so that
//! `openrig-nam` can use it too. This module adds [`Bridge`]: the piece between an audio device
//! running at any rate and block size and the engine, which always runs at 48 kHz in 48-sample
//! blocks.

pub use openrig_nam::resample::*;

use crate::math::{Buf, BLOCK};

/// The engine's internal rate.
pub const ENGINE_RATE: u32 = 48_000;

/// Device-rate, any-block-size, in-place stereo audio <-> the 48 kHz / 48-sample engine.
///
/// ```ignore
/// let mut bridge = Bridge::new(device_rate, max_host_frames);   // off the audio thread
/// // audio thread, every callback:
/// bridge.process(frames, |l, r| engine.process_block(l, r));
/// ```
///
/// `process` takes the device's interleaved stereo frames, converts them to 48 kHz, calls the
/// closure once per complete 48-sample block (the closure processes the block in place), converts
/// the result back and writes exactly as many frames as it was given. It never allocates, locks
/// or panics.
///
/// # Latency
///
/// The output is the input delayed by [`Bridge::latency`] device frames, exactly (a whole
/// number; plus whatever the closure itself adds). It is made of the two resampling filters
/// (none at 48 kHz) and a lag that keeps the engine fed despite its 48-sample granularity:
///
/// | device | host blocks | added latency |
/// |---|---|---|
/// | 48 kHz | every block a multiple of 48 | **0** |
/// | 48 kHz | fixed size `n` | `48 - gcd(n, 48)` at most (e.g. 32 for `n = 32`, 47 for any sizes) |
/// | other | fixed size `n = max_frames` | filters + the exact lag that `n` needs (44.1 kHz / 441: 38 frames = 0.86 ms) |
/// | other | any sizes | filters + at most 47 engine samples (44.1 kHz: 80 frames = 1.8 ms) |
///
/// # When the host block size changes
///
/// The bridge starts with the latency for host blocks of exactly `max_frames` frames
/// ([`RoundTripPlan::latency_block`]). Any other block sizes are fine as long as they never leave
/// the output short (at 48 kHz: any multiple of 48 when `max_frames` is one). The first time a
/// block *would* run the output short, the bridge switches, once and for good, to the latency
/// that no sequence of block sizes can break ([`RoundTripPlan::latency_any`], at most about 1 ms
/// more):
///
/// - it inserts the extra delay at that point: the last output sample decays to zero over the
///   inserted frames, then the delayed signal fades back in over 1 ms (a brief dip, no click);
/// - [`Bridge::latency`] returns the new value and [`Bridge::latency_epoch`] increments, so the
///   engine can update its latency compensation;
/// - from then on the latency is fixed whatever the block sizes, until [`Bridge::reset`].
///
/// Blocks longer than `max_frames` are processed in `max_frames` pieces (so pass the largest
/// block the host can deliver). Positions are integer sample counts, so nothing drifts however
/// long it runs or however the block sizes vary.
pub struct Bridge {
    device_rate: u32,
    max_frames: usize,
    plan: RoundTripPlan,
    /// Device -> 48 kHz (`None` at 48 kHz).
    rs_in: Option<Resampler<2>>,
    /// 48 kHz -> device (`None` at 48 kHz: then `outq_*` holds the engine output).
    rs_out: Option<Resampler<2>>,
    scratch: Vec<[f32; 2]>,
    inq_l: Vec<f32>,
    inq_r: Vec<f32>,
    inq_len: usize,
    outq_l: Vec<f32>,
    outq_r: Vec<f32>,
    outq_len: usize,
    blk_l: Buf,
    blk_r: Buf,
    /// Current output lag (device frames) on top of the filters.
    lag: usize,
    /// Inserted frames still to emit, and the insertion they belong to.
    insert_left: usize,
    insert_total: usize,
    insert_from: [f32; 2],
    fade_left: usize,
    fade_len: usize,
    last: [f32; 2],
    epoch: u32,
}

impl Bridge {
    /// A bridge for a device at `device_rate` Hz (clamped to `8 kHz ..= 768 kHz`) delivering
    /// blocks of up to `max_frames` frames. Allocates everything it will ever use.
    pub fn new(device_rate: u32, max_frames: usize) -> Bridge {
        let device_rate = clamp_rate(device_rate);
        let max_frames = max_frames.max(1);
        let plan = RoundTripPlan::new(device_rate, ENGINE_RATE, BLOCK, max_frames);
        let resampling = !plan.is_identity();
        let max_inner = plan.down_output_for(max_frames);
        let out_cap = plan.up_buffer_for(max_frames);
        let (rs_in, rs_out) = if resampling {
            (Some(plan.down::<2>(max_frames + 8)), Some(plan.up::<2>(out_cap)))
        } else {
            (None, None)
        };
        let outq_cap = if resampling { 0 } else { out_cap };
        Bridge {
            device_rate,
            max_frames,
            plan,
            rs_in,
            rs_out,
            scratch: vec![[0.0; 2]; if resampling { max_inner + 8 } else { 0 }],
            inq_l: vec![0.0; max_inner + BLOCK],
            inq_r: vec![0.0; max_inner + BLOCK],
            inq_len: 0,
            outq_l: vec![0.0; outq_cap],
            outq_r: vec![0.0; outq_cap],
            outq_len: 0,
            blk_l: [0.0; BLOCK],
            blk_r: [0.0; BLOCK],
            lag: plan.lag_block,
            insert_left: plan.lag_block,
            insert_total: plan.lag_block,
            insert_from: [0.0; 2],
            fade_left: 0,
            fade_len: (device_rate as usize / 1000).max(1),
            last: [0.0; 2],
            epoch: 0,
        }
    }

    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Whether the device rate differs from 48 kHz.
    pub fn is_resampling(&self) -> bool {
        self.rs_in.is_some()
    }

    /// The timing plan (filter delays, lags).
    pub fn plan(&self) -> &RoundTripPlan {
        &self.plan
    }

    /// Current input-to-output delay in device frames (excluding the closure's own latency).
    pub fn latency(&self) -> usize {
        self.plan.filter_latency + self.lag
    }

    /// The latency after a block-size change has forced the switch (see the type docs).
    pub fn latency_any(&self) -> usize {
        self.plan.latency_any()
    }

    /// Increments every time [`Bridge::latency`] changes.
    pub fn latency_epoch(&self) -> u32 {
        self.epoch
    }

    /// Back to the state right after construction (silence, `max_frames` latency).
    pub fn reset(&mut self) {
        if let Some(rs) = &mut self.rs_in {
            rs.reset();
        }
        if let Some(rs) = &mut self.rs_out {
            rs.reset();
        }
        self.inq_len = 0;
        self.outq_len = 0;
        if self.lag != self.plan.lag_block {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.lag = self.plan.lag_block;
        self.insert_left = self.lag;
        self.insert_total = self.lag;
        self.insert_from = [0.0; 2];
        self.fade_left = 0;
        self.last = [0.0; 2];
    }

    /// Processes `frames` in place (see the type docs). `engine` is called once per complete
    /// 48 kHz block with the left and right channels.
    pub fn process<F: FnMut(&mut Buf, &mut Buf)>(&mut self, frames: &mut [[f32; 2]], mut engine: F) {
        for chunk in frames.chunks_mut(self.max_frames) {
            self.process_chunk(chunk, &mut engine);
        }
    }

    fn process_chunk<F: FnMut(&mut Buf, &mut Buf)>(&mut self, frames: &mut [[f32; 2]], engine: &mut F) {
        self.feed_input(frames);
        self.run_engine(engine);
        self.emit_output(frames);
    }

    /// Device frames -> 48 kHz input queue.
    fn feed_input(&mut self, frames: &[[f32; 2]]) {
        let room = self.inq_l.len() - self.inq_len;
        match &mut self.rs_in {
            None => {
                let n = frames.len().min(room);
                let at = self.inq_len;
                for (i, f) in frames[..n].iter().enumerate() {
                    self.inq_l[at + i] = f[0];
                    self.inq_r[at + i] = f[1];
                }
                self.inq_len += n;
            }
            Some(rs) => {
                rs.push(frames);
                let lim = self.scratch.len().min(room);
                let m = rs.pull(&mut self.scratch[..lim]);
                let at = self.inq_len;
                for (i, f) in self.scratch[..m].iter().enumerate() {
                    self.inq_l[at + i] = f[0];
                    self.inq_r[at + i] = f[1];
                }
                self.inq_len += m;
            }
        }
    }

    /// Every complete 48-sample block through the engine, into the output stage.
    fn run_engine<F: FnMut(&mut Buf, &mut Buf)>(&mut self, engine: &mut F) {
        let mut off = 0;
        while self.inq_len - off >= BLOCK {
            self.blk_l.copy_from_slice(&self.inq_l[off..off + BLOCK]);
            self.blk_r.copy_from_slice(&self.inq_r[off..off + BLOCK]);
            engine(&mut self.blk_l, &mut self.blk_r);
            match &mut self.rs_out {
                Some(rs) => {
                    let mut st = [[0.0f32; 2]; BLOCK];
                    for (i, f) in st.iter_mut().enumerate() {
                        *f = [self.blk_l[i], self.blk_r[i]];
                    }
                    rs.push(&st);
                }
                None => {
                    let at = self.outq_len;
                    if at + BLOCK <= self.outq_l.len() {
                        self.outq_l[at..at + BLOCK].copy_from_slice(&self.blk_l);
                        self.outq_r[at..at + BLOCK].copy_from_slice(&self.blk_r);
                        self.outq_len += BLOCK;
                    }
                }
            }
            off += BLOCK;
        }
        if off > 0 {
            self.inq_l.copy_within(off..self.inq_len, 0);
            self.inq_r.copy_within(off..self.inq_len, 0);
            self.inq_len -= off;
        }
    }

    fn out_available(&self) -> usize {
        match &self.rs_out {
            Some(rs) => rs.available(),
            None => self.outq_len,
        }
    }

    fn out_pull(&mut self, dst: &mut [[f32; 2]]) -> usize {
        match &mut self.rs_out {
            Some(rs) => rs.pull(dst),
            None => {
                let n = dst.len().min(self.outq_len);
                for (i, f) in dst[..n].iter_mut().enumerate() {
                    *f = [self.outq_l[i], self.outq_r[i]];
                }
                self.outq_l.copy_within(n..self.outq_len, 0);
                self.outq_r.copy_within(n..self.outq_len, 0);
                self.outq_len -= n;
                n
            }
        }
    }

    /// Adds `extra` frames of output lag, starting now.
    fn add_lag(&mut self, extra: usize) {
        self.lag += extra;
        self.epoch = self.epoch.wrapping_add(1);
        self.insert_left += extra;
        self.insert_total = self.insert_left;
        self.insert_from = self.last;
        self.fade_left = self.fade_len;
    }

    /// Writes exactly `frames.len()` output frames.
    fn emit_output(&mut self, frames: &mut [[f32; 2]]) {
        let n = frames.len();
        let mut w = 0;
        while w < n {
            // Inserted lag: zeros at start-up, a decaying hold after a switch.
            while self.insert_left > 0 && w < n {
                let p = (self.insert_total - self.insert_left + 1) as f32 / self.insert_total as f32;
                let g = 1.0 - p;
                frames[w] = [self.insert_from[0] * g, self.insert_from[1] * g];
                self.insert_left -= 1;
                w += 1;
            }
            if w == n {
                break;
            }
            let want = n - w;
            let avail = self.out_available();
            if avail < want {
                if self.lag < self.plan.lag_any {
                    // The block-size pattern changed: switch to the any-size latency, once.
                    let extra = self.plan.lag_any - self.lag;
                    self.add_lag(extra);
                    continue;
                }
                // Cannot happen after the switch (the plan is exact); stay glitch-safe anyway.
                let got = self.out_pull(&mut frames[w..w + avail]);
                self.apply_fade(&mut frames[w..w + got]);
                w += got;
                if let Some(f) = frames[..w].last() {
                    self.last = *f;
                }
                self.add_lag(n - w);
                continue;
            }
            let got = self.out_pull(&mut frames[w..n]);
            self.apply_fade(&mut frames[w..w + got]);
            w += got;
        }
        if let Some(f) = frames.last() {
            self.last = *f;
        }
    }

    fn apply_fade(&mut self, frames: &mut [[f32; 2]]) {
        for f in frames.iter_mut() {
            if self.fade_left == 0 {
                break;
            }
            let g = (self.fade_len - self.fade_left) as f32 / self.fade_len as f32;
            f[0] *= g;
            f[1] *= g;
            self.fade_left -= 1;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingAlloc;
    static HEAP_OPS: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
    }
    fn note() {
        if COUNTING.try_with(Cell::get).unwrap_or(false) {
            HEAP_OPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            note();
            System.alloc(l)
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            note();
            System.alloc_zeroed(l)
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            note();
            System.realloc(p, l, n)
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            note();
            System.dealloc(p, l)
        }
    }
    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    /// Heap operations (alloc, realloc, free) this thread performs while running `f`.
    pub(crate) fn heap_ops(f: impl FnOnce()) -> usize {
        let before = HEAP_OPS.load(Ordering::Relaxed);
        COUNTING.with(|c| c.set(true));
        f();
        COUNTING.with(|c| c.set(false));
        HEAP_OPS.load(Ordering::Relaxed) - before
    }

    fn tone(rate: u32, i: usize) -> [f32; 2] {
        let t = i as f64 / rate as f64;
        [
            (0.5 * (2.0 * std::f64::consts::PI * 997.0 * t).sin()) as f32,
            (0.3 * (2.0 * std::f64::consts::PI * 3001.0 * t).sin()) as f32,
        ]
    }

    /// Runs `total` frames of the test tone through `b` with the given block sizes (cycled) and
    /// an identity engine; returns (input, output).
    fn run(b: &mut Bridge, sizes: &[usize], total: usize) -> (Vec<[f32; 2]>, Vec<[f32; 2]>) {
        let rate = b.device_rate();
        let input: Vec<[f32; 2]> = (0..total).map(|i| tone(rate, i)).collect();
        let mut out = input.clone();
        let (mut at, mut k) = (0, 0);
        while at < total {
            let n = sizes[k % sizes.len()].min(total - at);
            b.process(&mut out[at..at + n], |_, _| {});
            at += n;
            k += 1;
        }
        (input, out)
    }

    /// Worst |out[i] - in[i - lat]| over `range`.
    fn worst_err(input: &[[f32; 2]], out: &[[f32; 2]], lat: usize, range: std::ops::Range<usize>) -> f32 {
        range
            .map(|i| {
                let x = input[i - lat];
                (out[i][0] - x[0]).abs().max((out[i][1] - x[1]).abs())
            })
            .fold(0.0, f32::max)
    }

    #[test]
    fn aligned_48k_adds_nothing() {
        let mut b = Bridge::new(48_000, 480);
        assert_eq!(b.latency(), 0);
        let input: Vec<[f32; 2]> = (0..48_000).map(|i| tone(48_000, i)).collect();
        let mut out = input.clone();
        let sizes = [480usize, 96, 48, 480, 240];
        let (mut at, mut k) = (0, 0);
        while at + 480 <= out.len() {
            let n = sizes[k % sizes.len()];
            b.process(&mut out[at..at + n], |l, r| {
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    *a *= 0.5;
                    *b *= -1.0;
                }
            });
            at += n;
            k += 1;
        }
        for i in 0..at {
            assert_eq!(out[i], [input[i][0] * 0.5, -input[i][1]], "frame {i}");
        }
        assert_eq!((b.latency(), b.latency_epoch()), (0, 0));
    }

    #[test]
    fn misaligned_48k_uses_the_block_lag() {
        let mut b = Bridge::new(48_000, 32);
        assert_eq!(b.latency(), 32);
        let (input, out) = run(&mut b, &[32], 20_000);
        assert!(out[..32].iter().all(|f| *f == [0.0, 0.0]));
        assert_eq!(worst_err(&input, &out, 32, 32..20_000), 0.0);
        assert_eq!(b.latency_epoch(), 0);
    }

    #[test]
    fn resampled_round_trip_is_a_pure_delay() {
        for (rate, max, sizes) in [
            (44_100u32, 441usize, vec![441usize]),
            (44_100, 128, vec![128]),
            (88_200, 512, vec![512]),
            (96_000, 256, vec![256]),
            (192_000, 1024, vec![1024]),
            (32_000, 320, vec![320]),
            (44_100, 1024, vec![1024, 1024]),
        ] {
            let mut b = Bridge::new(rate, max);
            let lat = b.latency();
            let total = rate as usize; // 1 s
            let (input, out) = run(&mut b, &sizes, total);
            let err = worst_err(&input, &out, lat, lat + 2000..total);
            eprintln!(
                "bridge {rate} Hz, blocks {sizes:?}: latency {lat} frames ({:.3} ms; any sizes {}), worst error {:.1} dB",
                lat as f64 * 1000.0 / rate as f64,
                b.latency_any(),
                20.0 * err.max(1e-12).log10()
            );
            assert!(err < 1e-4, "{rate}: error {err}");
            assert_eq!(b.latency_epoch(), 0, "{rate}: latency changed with a fixed block size");
        }
    }

    #[test]
    fn block_size_change_switches_once_without_drift() {
        for rate in [44_100u32, 48_000, 96_000] {
            let mut b = Bridge::new(rate, 480);
            let first = b.latency();
            // 0.5 s of the planned size, then 60 s of erratic sizes.
            let mut sizes = vec![480usize; (rate as usize / 2) / 480];
            let mut s = 12345u32;
            for _ in 0..20_000 {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                sizes.push(1 + (s >> 16) as usize % 480);
            }
            let total: usize = sizes.iter().sum();
            let input: Vec<[f32; 2]> = (0..total).map(|i| tone(rate, i)).collect();
            let mut out = input.clone();
            let mut at = 0;
            for &n in &sizes {
                b.process(&mut out[at..at + n], |_, _| {});
                at += n;
            }
            let lat = b.latency();
            assert_eq!(lat, b.latency_any());
            assert!(b.latency_epoch() <= 1, "{rate}: switched {} times", b.latency_epoch());
            if first != lat {
                assert_eq!(b.latency_epoch(), 1);
            }
            // Pure delay at the end of a long erratic run: no drift.
            let err = worst_err(&input, &out, lat, total - 20_000..total);
            assert!(err < 1e-4, "{rate}: drift/error {err}");
            eprintln!("bridge {rate} Hz: {first} -> {lat} frames after erratic blocks, end error {err:e}");
        }
    }

    #[test]
    fn bridge_process_does_not_allocate() {
        for rate in [48_000u32, 44_100, 192_000] {
            let mut b = Bridge::new(rate, 512);
            let mut frames = vec![[0.1f32, -0.1]; 4096];
            let ops = heap_ops(|| {
                let mut at = 0;
                for n in [512usize, 7, 300, 48, 1, 4096 - 868] {
                    b.process(&mut frames[at..at + n], |l, r| {
                        l[0] += r[0];
                    });
                    at += n;
                }
                b.reset();
            });
            assert_eq!(ops, 0, "{rate}: {ops} heap operations on the audio path");
        }
    }
}
