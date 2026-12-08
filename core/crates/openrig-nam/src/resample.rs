//! Drift-free, fixed-latency sample-rate conversion for real-time audio.
//!
//! [`Resampler`] is a polyphase windowed-sinc (Kaiser) converter between any two integer rates in
//! `8 kHz ..= 768 kHz`, for `C` interleaved channels:
//!
//! - **Exact ratio, no drift.** Time is counted in integer *ticks* of `1 / lcm(in_rate, out_rate)`
//!   seconds: one input sample is [`Design::ticks_per_input`] ticks, one output sample
//!   [`Design::ticks_per_output`]. The read position is an integer, so a run of any length never
//!   drifts, and the output does not depend on how the input is split into calls.
//! - **Fixed latency.** The delay is a whole number of ticks chosen at construction
//!   ([`Resampler::latency_ticks`]); [`Resampler::new`] rounds it up to whole output samples.
//! - **No allocation after construction.** `push`, `pull`, `process`, `reset` and the queries
//!   never touch the heap, never lock and never panic.
//! - **Quality.** [`FilterSpec::guitar`]: flat to 18 kHz (±0.001 dB), and nothing above
//!   the passband is aliased or imaged onto a frequency below 20 kHz by more than −100 dB
//!   (aliases and images may land *above* 20 kHz). That relaxed rule is what keeps the filter
//!   short: 44.1 → 48 kHz delays 0.33 ms, 48 → 44.1 kHz 0.54 ms. Components that fall inside
//!   the transition band (passband edge .. stopband edge) are attenuated progressively; at
//!   44.1 kHz and above they always land above 20 kHz, while for sources below about 40 kHz
//!   the top 2-3 kHz of the source can image just below 20 kHz.
//!
//! Ratios whose phase count (`out_rate / gcd`) is at most 1024 (every common audio rate) use an
//! exact coefficient table; others interpolate linearly between 1024 table phases (the read
//! position stays exact).
//!
//! [`RoundTripPlan`] sizes a pair of resamplers around a processor that runs at another rate
//! (a NAM model trained at 44.1 kHz inside a 48 kHz engine, or a 48 kHz engine behind a 44.1 kHz
//! device): it picks the two delays and the output lag so the round trip has a fixed latency
//! that is a whole number of outer samples, and never runs dry.

use std::f64::consts::PI;

/// Lowest supported rate (Hz); lower requests are clamped up.
pub const MIN_RATE: u32 = 8_000;
/// Highest supported rate (Hz); higher requests are clamped down.
pub const MAX_RATE: u32 = 768_000;
/// Stopband attenuation of [`FilterSpec::guitar`].
pub const STOPBAND_DB: f64 = 100.0;
/// Upper audible limit used by [`FilterSpec::guitar`]: aliases and images may land above it.
pub const AUDIBLE_HZ: f64 = 20_000.0;
/// Top of the flat passband of [`FilterSpec::guitar`] (scaled down for rates below 42.9 kHz).
pub const PASSBAND_HZ: f64 = 18_000.0;

/// Ratios with at most this many phases get an exact coefficient table.
const EXACT_PHASES_MAX: u64 = 1024;
/// Table phases (plus one) used for other ratios, with linear interpolation between them.
const INTERP_PHASES: u64 = 1024;

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn ceil_div(a: u128, b: u128) -> u128 {
    a.div_ceil(b)
}

/// Clamps a rate into `MIN_RATE ..= MAX_RATE`.
pub fn clamp_rate(rate: u32) -> u32 {
    rate.clamp(MIN_RATE, MAX_RATE)
}

/// What a conversion's anti-alias / anti-image filter must do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterSpec {
    /// Flat up to here (Hz).
    pub passband_hz: f64,
    /// Fully attenuated from here (Hz).
    pub stopband_hz: f64,
    /// Stopband attenuation (dB).
    pub attenuation_db: f64,
}

impl FilterSpec {
    /// The guitar spec for `in_rate -> out_rate` (both clamped):
    ///
    /// - passband: 18 kHz, or `0.42 * min(rate)` for rates below 42.9 kHz;
    /// - audible limit `A`: 20 kHz, or half the output rate when that is lower;
    /// - stopband edge: `out_rate - A`, so whatever survives folds onto `A` or above. When
    ///   upsampling, the edge is also kept at or below `in_rate - passband` (the lowest image of
    ///   the passband) if that image would otherwise land below `A`, or if the rate grows by
    ///   more than 1.5x (so images don't fill the new ultrasonic band);
    /// - 100 dB stopband.
    pub fn guitar(in_rate: u32, out_rate: u32) -> FilterSpec {
        let (fi, fo) = (clamp_rate(in_rate) as f64, clamp_rate(out_rate) as f64);
        let lo = fi.min(fo);
        let pass = PASSBAND_HZ.min(0.42 * lo);
        let audible = AUDIBLE_HZ.min(0.5 * fo);
        let mut stop = fo - audible;
        if fo > fi && (fi - pass < audible || fo > 1.5 * fi) {
            stop = stop.min(fi - pass);
        }
        let stop = stop.max(pass + 0.04 * lo);
        FilterSpec { passband_hz: pass, stopband_hz: stop, attenuation_db: STOPBAND_DB }
    }
}

/// The geometry of one conversion's filter (no coefficient table): what [`Resampler`] and
/// [`RoundTripPlan`] need to reason about timing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    pub in_rate: u32,
    pub out_rate: u32,
    /// Ticks per input sample (`out_rate / gcd`, also the number of filter phases).
    pub ticks_per_input: u64,
    /// Ticks per output sample (`in_rate / gcd`).
    pub ticks_per_output: u64,
    /// Half the filter length in ticks: the smallest possible delay (0 for equal rates).
    pub center_ticks: u64,
    /// Filter taps per output sample (1 for equal rates).
    pub taps: usize,
    pub spec: FilterSpec,
    cutoff_hz: f64,
    beta: f64,
}

impl Design {
    /// The [`FilterSpec::guitar`] design for `in_rate -> out_rate`.
    pub fn new(in_rate: u32, out_rate: u32) -> Design {
        Design::with_spec(in_rate, out_rate, FilterSpec::guitar(in_rate, out_rate))
    }

    pub fn with_spec(in_rate: u32, out_rate: u32, spec: FilterSpec) -> Design {
        let (fi, fo) = (clamp_rate(in_rate), clamp_rate(out_rate));
        let g = gcd(fi as u64, fo as u64);
        let (l, m) = (fo as u64 / g, fi as u64 / g);
        if fi == fo {
            return Design {
                in_rate: fi,
                out_rate: fo,
                ticks_per_input: 1,
                ticks_per_output: 1,
                center_ticks: 0,
                taps: 1,
                spec,
                cutoff_hz: 0.5 * fi as f64,
                beta: 0.0,
            };
        }
        let att = spec.attenuation_db.max(21.0);
        let delta = (spec.stopband_hz - spec.passband_hz).max(1.0);
        // Kaiser's length estimate: N - 1 = (A - 7.95) / (2.285 * dw), here in seconds.
        let len_s = (att - 7.95) / (2.285 * 2.0 * PI * delta);
        let center = (0.5 * len_s * fi as f64 * l as f64).ceil().max(1.0) as u64;
        let taps = (2 * center / l) as usize + 1;
        let beta = if att > 50.0 {
            0.1102 * (att - 8.7)
        } else {
            0.5842 * (att - 21.0).powf(0.4) + 0.07886 * (att - 21.0)
        };
        Design {
            in_rate: fi,
            out_rate: fo,
            ticks_per_input: l,
            ticks_per_output: m,
            center_ticks: center,
            taps,
            spec,
            cutoff_hz: 0.5 * (spec.passband_hz + spec.stopband_hz),
            beta,
        }
    }

    /// Ticks per second (`lcm(in_rate, out_rate)`).
    pub fn tick_rate(&self) -> u64 {
        self.in_rate as u64 * self.ticks_per_input
    }

    pub fn is_identity(&self) -> bool {
        self.in_rate == self.out_rate
    }

    /// Smallest delay in seconds.
    pub fn min_latency_seconds(&self) -> f64 {
        self.center_ticks as f64 / self.tick_rate() as f64
    }

    /// Prototype value at `x` input samples from the start of the kernel (length `2W`).
    fn kernel(&self, x: f64, half: f64) -> f64 {
        if x < 0.0 || x > 2.0 * half {
            return 0.0;
        }
        let u = x - half;
        let fc = self.cutoff_hz / self.in_rate as f64;
        let arg = 2.0 * fc * u;
        let sinc = if arg.abs() < 1e-12 { 1.0 } else { (PI * arg).sin() / (PI * arg) };
        let v = u / half;
        let w = bessel_i0(self.beta * (1.0 - v * v).max(0.0).sqrt()) / bessel_i0(self.beta);
        2.0 * fc * sinc * w
    }

    /// Coefficient table: `rows` rows of `taps` values, ascending input order (oldest first),
    /// each row summing to exactly 1.
    fn table(&self) -> (bool, usize, Vec<f32>) {
        let k = self.taps;
        if self.is_identity() {
            return (true, 1, vec![1.0]);
        }
        let l = self.ticks_per_input;
        let exact = l <= EXACT_PHASES_MAX;
        let rows = if exact { l as usize } else { INTERP_PHASES as usize + 1 };
        let half = self.center_ticks as f64 / l as f64;
        let mut table = vec![0.0f32; rows * k];
        let mut row = vec![0.0f64; k];
        for q in 0..rows {
            let phi = if exact { q as f64 / l as f64 } else { q as f64 / INTERP_PHASES as f64 };
            // Tap j multiplies the input j samples before the newest one; its prototype
            // position is phi + j.
            for (j, v) in row.iter_mut().enumerate() {
                *v = self.kernel(phi + j as f64, half);
            }
            let sum: f64 = row.iter().sum();
            let norm = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
            for (j, v) in row.iter().enumerate() {
                table[q * k + (k - 1 - j)] = (v * norm) as f32;
            }
        }
        (exact, rows, table)
    }
}

/// Zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, q) = (1.0f64, 1.0f64, 0.25 * x * x);
    let mut k = 1.0f64;
    while term > 1e-21 * sum {
        term *= q / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

/// `sum(a[i] * b[i])` with eight independent accumulators (vectorises well).
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0.0f32; 8];
    let (ca, ra) = a.as_chunks::<8>();
    let (cb, rb) = b.as_chunks::<8>();
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    let mut tail = 0.0f32;
    for (x, y) in ra.iter().zip(rb) {
        tail += x * y;
    }
    ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7])) + tail
}

/// A stateful `C`-channel sample-rate converter (see the module docs).
///
/// Streaming model: [`Resampler::push`] input frames, [`Resampler::pull`] output frames. The
/// resampler buffers up to `max_buffered` input frames beyond its filter history (set at
/// construction); [`Resampler::available`] and [`Resampler::input_needed`] say exactly how many
/// frames each side can move, so callers can plan whole blocks.
pub struct Resampler<const C: usize> {
    d: Design,
    delay: u64,
    exact: bool,
    table: Vec<f32>,
    coef: Vec<f32>,
    /// Per channel, `2 * cap` values: every frame is written twice so any `taps` frames are
    /// contiguous.
    ring: Vec<f32>,
    cap: usize,
    mask: u64,
    /// Stream index of the next frame to push (counting `prefix` leading zeros).
    pushed: u64,
    /// Stream index of the newest input the next output reads.
    kmax: u64,
    /// Sub-sample phase of the next output, in ticks (`0 .. ticks_per_input`).
    phase: u64,
    init: (u64, u64, u64),
}

impl<const C: usize> Resampler<C> {
    /// A [`FilterSpec::guitar`] resampler whose latency is the filter half-length rounded up to
    /// whole output samples. `max_buffered`: the most input frames the caller will push ahead
    /// of what it pulls (one push call's worth, at least).
    pub fn new(in_rate: u32, out_rate: u32, max_buffered: usize) -> Self {
        let d = Design::new(in_rate, out_rate);
        let m = d.ticks_per_output;
        let delay = d.center_ticks.div_ceil(m) * m;
        Self::from_design(d, delay, max_buffered)
    }

    /// Like [`Resampler::new`] with an explicit delay in ticks (raised to
    /// [`Design::center_ticks`] if smaller).
    pub fn with_delay_ticks(in_rate: u32, out_rate: u32, delay_ticks: u64, max_buffered: usize) -> Self {
        Self::from_design(Design::new(in_rate, out_rate), delay_ticks, max_buffered)
    }

    /// A resampler for an explicit design.
    pub fn from_design(d: Design, delay_ticks: u64, max_buffered: usize) -> Self {
        let delay = delay_ticks.max(d.center_ticks);
        let (exact, _rows, table) = d.table();
        let k = d.taps as u64;
        let l = d.ticks_per_input;
        // Leading zero frames, so the first output's history is in the ring.
        let prefix = (delay - d.center_ticks).div_ceil(l) + k;
        let a0 = prefix * l + d.center_ticks - delay;
        let (kmax, phase) = (a0 / l, a0 % l);
        let cap = (prefix as usize + d.taps + max_buffered.max(1) + 2).next_power_of_two();
        Self {
            d,
            delay,
            exact,
            table,
            coef: vec![0.0; d.taps],
            ring: vec![0.0; C * 2 * cap],
            cap,
            mask: cap as u64 - 1,
            pushed: prefix,
            kmax,
            phase,
            init: (prefix, kmax, phase),
        }
    }

    pub fn design(&self) -> &Design {
        &self.d
    }

    /// Delay from input to output, in ticks of `1 / tick_rate()` seconds.
    pub fn latency_ticks(&self) -> u64 {
        self.delay
    }

    /// Delay in output samples (fractional unless built by [`Resampler::new`]).
    pub fn latency_output_samples(&self) -> f64 {
        self.delay as f64 / self.d.ticks_per_output as f64
    }

    /// Delay in input samples.
    pub fn latency_input_samples(&self) -> f64 {
        self.delay as f64 / self.d.ticks_per_input as f64
    }

    pub fn latency_seconds(&self) -> f64 {
        self.delay as f64 / self.d.tick_rate() as f64
    }

    /// Input frames held (filter history and not yet consumed).
    fn held(&self) -> u64 {
        let oldest = (self.kmax + 1).saturating_sub(self.d.taps as u64);
        self.pushed.saturating_sub(oldest)
    }

    /// Input frames [`Resampler::push`] would accept now.
    pub fn free(&self) -> usize {
        (self.cap as u64).saturating_sub(self.held()) as usize
    }

    /// Appends input frames; returns how many were taken (all of them unless the buffer is
    /// full, see [`Resampler::free`]).
    pub fn push(&mut self, input: &[[f32; C]]) -> usize {
        let n = input.len().min(self.free());
        let cap = self.cap;
        for frame in &input[..n] {
            let i = (self.pushed & self.mask) as usize;
            for (ch, &v) in frame.iter().enumerate() {
                let base = ch * 2 * cap;
                self.ring[base + i] = v;
                self.ring[base + i + cap] = v;
            }
            self.pushed += 1;
        }
        n
    }

    /// Output frames that can be pulled now.
    pub fn available(&self) -> usize {
        if self.kmax >= self.pushed {
            return 0;
        }
        let (l, m) = (self.d.ticks_per_input as u128, self.d.ticks_per_output as u128);
        let q = (self.pushed - 1 - self.kmax) as u128;
        ceil_div((q + 1) * l - self.phase as u128, m).min(usize::MAX as u128) as usize
    }

    /// Further input frames needed before `n_out` outputs can be pulled (0 if they already can).
    pub fn input_needed(&self, n_out: usize) -> usize {
        if n_out == 0 {
            return 0;
        }
        let (l, m) = (self.d.ticks_per_input as u128, self.d.ticks_per_output as u128);
        let last = self.kmax as u128 + (self.phase as u128 + (n_out as u128 - 1) * m) / l;
        (last + 1).saturating_sub(self.pushed as u128).min(usize::MAX as u128) as usize
    }

    /// Writes up to `output.len()` frames; returns how many (stops when input runs out).
    pub fn pull(&mut self, output: &mut [[f32; C]]) -> usize {
        let k = self.d.taps;
        let (l, m) = (self.d.ticks_per_input, self.d.ticks_per_output);
        let cap = self.cap;
        let mut produced = 0;
        for out in output.iter_mut() {
            if self.kmax >= self.pushed {
                break;
            }
            let row: &[f32] = if self.exact {
                let r = self.phase as usize * k;
                &self.table[r..r + k]
            } else {
                let pos = self.phase * INTERP_PHASES;
                let q = (pos / l) as usize;
                let w = (pos % l) as f32 / l as f32;
                let (t0, t1) = (&self.table[q * k..q * k + k], &self.table[(q + 1) * k..(q + 2) * k]);
                for ((c, a), b) in self.coef.iter_mut().zip(t0).zip(t1) {
                    *c = a + w * (b - a);
                }
                &self.coef
            };
            let start = ((self.kmax + 1 - k as u64) & self.mask) as usize;
            for (ch, o) in out.iter_mut().enumerate() {
                let base = ch * 2 * cap + start;
                *o = dot(&self.ring[base..base + k], row);
            }
            self.phase += m;
            self.kmax += self.phase / l;
            self.phase %= l;
            produced += 1;
        }
        produced
    }

    /// Pushes as much of `input` and pulls as much into `output` as possible; returns
    /// `(consumed, produced)`.
    pub fn process(&mut self, input: &[[f32; C]], output: &mut [[f32; C]]) -> (usize, usize) {
        let (mut used, mut made) = (0, 0);
        loop {
            let p = self.push(&input[used..]);
            let q = self.pull(&mut output[made..]);
            used += p;
            made += q;
            if p == 0 && q == 0 {
                return (used, made);
            }
        }
    }

    /// Back to the state right after construction (silence history, same latency).
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        (self.pushed, self.kmax, self.phase) = self.init;
    }
}

/// Timing of a round trip `outer rate -> inner processor -> outer rate`.
///
/// The inner processor consumes input in whole quanta of `quantum` samples (48 for the openrig-fx
/// engine, 1 for a NAM model) and produces the same number of samples. Each outer call moves
/// `n` frames in and `n` out; the plan delays the output by a lag so the up-converter never runs
/// dry, and makes the total latency a whole number of outer samples:
///
/// `latency = (down_delay + up_delay) / ticks_per_outer + lag`.
///
/// `lag_block` is enough when every call has `block` frames; `lag_any` for any sequence of call
/// sizes. Both are exact minimums (found by walking one full period of the timing pattern), not
/// bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundTripPlan {
    pub outer_rate: u32,
    pub inner_rate: u32,
    pub quantum: usize,
    pub block: usize,
    /// Delay of the outer -> inner resampler, ticks.
    pub down_delay_ticks: u64,
    /// Delay of the inner -> outer resampler, ticks.
    pub up_delay_ticks: u64,
    /// `(down_delay + up_delay)` in outer samples (exact).
    pub filter_latency: usize,
    pub lag_block: usize,
    pub lag_any: usize,
}

/// Longest timing period walked exactly; longer ones fall back to a safe bound.
const PLAN_PERIOD_MAX: u128 = 1 << 22;
/// Work budget for the delay search (period steps x candidates).
const PLAN_SEARCH_BUDGET: u128 = 1 << 22;

impl RoundTripPlan {
    /// Plans `outer -> inner -> outer` for calls of `block` outer frames and an inner processor
    /// working in quanta of `quantum` samples. Rates are clamped like [`Design`].
    pub fn new(outer_rate: u32, inner_rate: u32, quantum: usize, block: usize) -> RoundTripPlan {
        let (fo, fi) = (clamp_rate(outer_rate), clamp_rate(inner_rate));
        let q = quantum.max(1) as u128;
        let n = block.max(1) as u128;
        let down = Design::new(fo, fi);
        let up = Design::new(fi, fo);
        let lcm = down.tick_rate() as u128;
        let (t_o, t_i) = (lcm / fo as u128, lcm / fi as u128);
        let (c_in, c_out) = (down.center_ticks as u128, up.center_ticks as u128);

        // Output lag needed after `i` outer frames have gone in and out.
        let lag_at = |i: u128, a: u128, b: u128| -> u128 {
            let prod = ceil_div(i * t_o + a, t_i);
            let e = (prod / q) * q;
            let outs = ceil_div(e * t_i + b, t_o);
            i.saturating_sub(outs)
        };
        let b_for = |a: u128| (t_o - (c_in + c_out + a) % t_o) % t_o;
        let period = q * t_i / (gcd(t_o as u64, (q * t_i) as u64) as u128);
        let bound = ceil_div((q - 1) * t_i, t_o) + 2;
        let lag_over = |a: u128, step: u128| -> u128 {
            if period > PLAN_PERIOD_MAX {
                return bound;
            }
            let count = period / gcd(step as u64, period as u64) as u128;
            let b = b_for(a);
            (1..=count).map(|k| lag_at(k * step, a, b)).max().unwrap_or(0)
        };

        let mut best_a = 0u128;
        if fo != fi && period <= PLAN_PERIOD_MAX {
            let count = period / gcd(n as u64, period as u64) as u128;
            let span = q * t_i;
            let cands = (PLAN_SEARCH_BUDGET / count.max(1)).clamp(1, 512).min(span);
            let mut best = u128::MAX;
            for c in 0..cands {
                let a = c * span / cands;
                let total = (c_in + c_out + a + b_for(a)) / t_o + lag_over(a, n);
                if total < best {
                    (best, best_a) = (total, a);
                }
            }
        }
        let (a, b) = (best_a, b_for(best_a));
        let lag_block = lag_over(a, n);
        let lag_any = lag_over(a, 1).max(lag_block);
        RoundTripPlan {
            outer_rate: fo,
            inner_rate: fi,
            quantum: q as usize,
            block: n as usize,
            down_delay_ticks: (c_in + a) as u64,
            up_delay_ticks: (c_out + b) as u64,
            filter_latency: ((c_in + c_out + a + b) / t_o) as usize,
            lag_block: lag_block as usize,
            lag_any: lag_any as usize,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.outer_rate == self.inner_rate
    }

    /// Total latency (outer samples) while every call has `block` frames.
    pub fn latency_block(&self) -> usize {
        self.filter_latency + self.lag_block
    }

    /// Total latency (outer samples) that holds for any call sizes.
    pub fn latency_any(&self) -> usize {
        self.filter_latency + self.lag_any
    }

    /// The outer -> inner resampler.
    pub fn down<const C: usize>(&self, max_buffered: usize) -> Resampler<C> {
        Resampler::with_delay_ticks(self.outer_rate, self.inner_rate, self.down_delay_ticks, max_buffered)
    }

    /// The inner -> outer resampler.
    pub fn up<const C: usize>(&self, max_buffered: usize) -> Resampler<C> {
        Resampler::with_delay_ticks(self.inner_rate, self.outer_rate, self.up_delay_ticks, max_buffered)
    }

    /// Most inner samples one outer call of `frames` frames can produce.
    pub fn max_inner_for(&self, frames: usize) -> usize {
        (frames as u128 * self.inner_rate as u128).div_ceil(self.outer_rate as u128) as usize + 2
    }

    /// Most inner samples the down-converter can have ready after one push of `frames` outer
    /// frames, when everything ready was pulled after the previous push. Includes the lead the
    /// plan's down delay gives the first call. Size the buffer that receives them with this.
    pub fn down_output_for(&self, frames: usize) -> usize {
        self.max_inner_for(frames + self.latency_any() + 4)
    }

    /// Up-converter backlog bound (inner samples) for calls of at most `frames` frames: what a
    /// caller should pass as `max_buffered` to [`RoundTripPlan::up`].
    pub fn up_buffer_for(&self, frames: usize) -> usize {
        self.down_output_for(frames) + self.max_inner_for(self.latency_any() + 4) + 2 * self.quantum + 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, f: f64, n: usize) -> Vec<[f32; 1]> {
        (0..n).map(|i| [(2.0 * PI * f * i as f64 / rate as f64).sin() as f32]).collect()
    }

    fn run(rs: &mut Resampler<1>, x: &[[f32; 1]]) -> Vec<f32> {
        let mut out = vec![[0.0f32]; x.len() * 5 + 64];
        let (mut used, mut made) = (0, 0);
        while used < x.len() {
            let (u, m) = rs.process(&x[used..(used + 997).min(x.len())], &mut out[made..]);
            used += u;
            made += m;
        }
        out.truncate(made);
        out.into_iter().map(|[v]| v).collect()
    }

    /// Amplitude of the component at `f` Hz (Blackman-Harris window, f64).
    fn amp(y: &[f32], rate: u32, f: f64) -> f64 {
        let n = y.len();
        let (mut re, mut im, mut ws) = (0.0f64, 0.0f64, 0.0f64);
        for (i, &v) in y.iter().enumerate() {
            let t = 2.0 * PI * i as f64 / (n - 1) as f64;
            let w = 0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos();
            let ph = 2.0 * PI * f * i as f64 / rate as f64;
            re += w * v as f64 * ph.cos();
            im += w * v as f64 * ph.sin();
            ws += w;
        }
        2.0 * (re * re + im * im).sqrt() / ws
    }

    fn fold(g: f64, fo: f64) -> f64 {
        let r = g.rem_euclid(fo);
        r.min(fo - r)
    }

    /// (worst passband deviation dB over 20 Hz..18 kHz, worst alias/image below 20 kHz dB).
    fn measure(fi: u32, fo: u32) -> (f64, f64) {
        let spec = FilterSpec::guitar(fi, fo);
        let mut worst_pass = 0.0f64;
        let mut worst_alias = -300.0f64;
        let mut freqs: Vec<f64> = vec![20.0, 100.0, 1000.0, 5000.0, 10000.0, 15000.0, 17000.0, spec.passband_hz];
        // Above the passband: up to just below the input Nyquist.
        let top = 0.5 * fi as f64;
        for s in 1..=10 {
            freqs.push(spec.passband_hz + (top - spec.passband_hz) * s as f64 / 10.5);
        }
        let n_in = (fi as usize / 2).max(16384);
        freqs.retain(|&f| f < 0.5 * fi as f64 - 1.0);
        for &f in &freqs {
            let mut rs = Resampler::<1>::new(fi, fo, 1024);
            let y = run(&mut rs, &sine(fi, f, n_in));
            let skip = 2 * rs.design().taps + 16;
            let y = &y[skip..y.len() - skip];
            if f <= spec.passband_hz + 1.0 && f < 0.5 * fo as f64 {
                let a = amp(y, fo, f);
                worst_pass = worst_pass.max((20.0 * a.log10()).abs());
            }
            // Output frequencies taken by the wanted tone or by components in the transition
            // band: a component folding onto one of them cannot be measured apart.
            let mut taken = Vec::new();
            for k in -6i64..=6 {
                for s in [-1.0, 1.0] {
                    let g0 = (k as f64 * fi as f64 + s * f).abs();
                    let wanted = k == 0 && s > 0.0 && f < 0.5 * fo as f64;
                    if wanted || (g0 > spec.passband_hz && g0 < spec.stopband_hz) {
                        taken.push(fold(g0, fo as f64));
                    }
                }
            }
            // Every component the conversion can create: k * fi +- f, folded at fo.
            for k in -6i64..=6 {
                for s in [-1.0, 1.0] {
                    if k == 0 && s > 0.0 && f < 0.5 * fo as f64 {
                        continue; // the wanted tone
                    }
                    let g0 = (k as f64 * fi as f64 + s * f).abs();
                    if g0 > spec.passband_hz && g0 < spec.stopband_hz {
                        continue; // inside the transition band: attenuated progressively
                    }
                    let g = fold(g0, fo as f64);
                    if taken.iter().any(|t| (t - g).abs() < 50.0) {
                        continue;
                    }
                    if g >= AUDIBLE_HZ.min(0.5 * fo as f64) || g < 5.0 {
                        continue;
                    }
                    if (g - f).abs() < 50.0 && f < 0.5 * fo as f64 {
                        continue; // lands on the wanted tone itself
                    }
                    let a = amp(y, fo, g);
                    worst_alias = worst_alias.max(20.0 * a.max(1e-20).log10());
                }
            }
        }
        (worst_pass, worst_alias)
    }

    #[test]
    fn quality_meets_guitar_spec() {
        for (fi, fo) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (88_200, 48_000),
            (48_000, 88_200),
            (96_000, 48_000),
            (48_000, 96_000),
            (192_000, 48_000),
            (48_000, 192_000),
            (32_000, 48_000),
            (48_000, 32_000),
            (22_050, 48_000),
        ] {
            let d = Design::new(fi, fo);
            let (pass, alias) = measure(fi, fo);
            eprintln!(
                "{fi:>6} -> {fo:>6}: {:>3} taps, latency {:.3} ms, passband dev {pass:.5} dB, worst alias/image < 20 kHz {alias:.1} dB",
                d.taps,
                Resampler::<1>::new(fi, fo, 64).latency_seconds() * 1e3
            );
            assert!(pass < 0.01, "{fi}->{fo}: passband deviation {pass} dB");
            assert!(alias < -98.0, "{fi}->{fo}: alias/image {alias} dB");
        }
    }

    #[test]
    fn split_calls_match_one_call_and_never_drift() {
        let x: Vec<[f32; 1]> = (0..441 * 300).map(|i| [((i * 7919 % 1000) as f32 / 500.0) - 1.0]).collect();
        let mut a = Resampler::<1>::new(44_100, 48_000, 4096);
        let mut whole = vec![[0.0f32]; x.len() * 2];
        let mut made = 0;
        for chunk in x.chunks(4000) {
            let (u, m) = a.process(chunk, &mut whole[made..]);
            assert_eq!(u, chunk.len());
            made += m;
        }
        let mut b = Resampler::<1>::new(44_100, 48_000, 4096);
        let mut split = vec![[0.0f32]; x.len() * 2];
        let (mut used, mut made2, mut step) = (0, 0, 1usize);
        while used < x.len() {
            let end = (used + step).min(x.len());
            used += b.push(&x[used..end]);
            let want = (step * 3) % 17;
            let lim = (made2 + want).min(split.len());
            made2 += b.pull(&mut split[made2..lim]);
            step = step % 29 + 1;
        }
        made2 += b.pull(&mut split[made2..]);
        assert_eq!(made, made2);
        assert!(whole[..made] == split[..made2], "output depends on call sizes");
        // Exact count: every 441 inputs make exactly 480 outputs.
        let mut c = Resampler::<1>::new(44_100, 48_000, 1024);
        let mut sink = vec![[0.0f32]; 1024];
        let base = {
            c.push(&x[..441]);
            c.pull(&mut sink)
        };
        for k in 1..2000 {
            let i = (k * 441) % (x.len() - 441);
            assert_eq!(c.push(&x[i..i + 441]), 441);
            assert_eq!(c.pull(&mut sink), 480, "drift after {k} periods (first period {base})");
        }
    }

    #[test]
    fn delay_is_the_reported_latency() {
        for (fi, fo) in [(44_100u32, 48_000u32), (48_000, 44_100), (96_000, 48_000), (48_000, 48_000), (47_999, 48_000)] {
            let mut rs = Resampler::<1>::new(fi, fo, 8192);
            // A slow ramp: the output at sample n equals the input at time n/fo - latency.
            let x: Vec<[f32; 1]> = (0..fi as usize / 10).map(|i| [(i as f32 / fi as f32) * 0.5]).collect();
            let y = run(&mut rs, &x);
            let lat = rs.latency_seconds();
            for (n, &v) in y.iter().enumerate().skip(2000).take(1000) {
                let want = ((n as f64 / fo as f64) - lat) * 0.5;
                assert!((v as f64 - want).abs() < 2e-6, "{fi}->{fo} n={n}: {v} vs {want}");
            }
            assert_eq!(rs.latency_output_samples().fract(), 0.0);
        }
    }

    #[test]
    fn identity_is_bit_exact_with_zero_latency() {
        let mut rs = Resampler::<2>::new(48_000, 48_000, 256);
        let x: Vec<[f32; 2]> = (0..300).map(|i| [i as f32 * 0.37, -(i as f32)]).collect();
        let mut y = vec![[0.0f32; 2]; 300];
        let (u, m) = rs.process(&x, &mut y);
        assert_eq!((u, m), (300, 300));
        assert!(x == y);
        assert_eq!(rs.latency_ticks(), 0);
    }

    #[test]
    fn plan_never_runs_dry_and_is_exact() {
        for (outer, inner, q, block) in [
            (48_000u32, 48_000u32, 48usize, 480usize),
            (48_000, 48_000, 48, 32),
            (48_000, 48_000, 48, 1),
            (44_100, 48_000, 48, 441),
            (44_100, 48_000, 48, 128),
            (96_000, 48_000, 48, 256),
            (48_000, 44_100, 1, 48),
            (48_000, 96_000, 1, 48),
        ] {
            let p = RoundTripPlan::new(outer, inner, q, block);
            // Simulate with real resamplers and a quantum-q identity "processor".
            for (sizes, lag) in [(vec![block], p.lag_block), (vec![1, 7, block, 3, 64, 5, 200], p.lag_any)] {
                let mut down = p.down::<1>(4096);
                let mut up = p.up::<1>(p.up_buffer_for(4096));
                let mut pend = 0usize; // inner samples waiting for a full quantum
                let mut buf = vec![[0.0f32]; 8192];
                let mut out = vec![[0.0f32]; 8192];
                let mut emitted = 0usize;
                let mut total = 0usize;
                for step in 0..3000 {
                    let n = sizes[step % sizes.len()];
                    let x = vec![[1.0f32]; n];
                    assert_eq!(down.push(&x), n);
                    pend += down.pull(&mut buf);
                    let whole = pend / q * q;
                    assert_eq!(up.push(&vec![[1.0f32]; whole]), whole);
                    pend -= whole;
                    total += n;
                    let due = total.saturating_sub(lag) - emitted;
                    assert!(up.available() >= due, "{outer}->{inner} q{q} sizes {sizes:?}: dry at step {step}");
                    emitted += up.pull(&mut out[..due]);
                }
            }
            eprintln!(
                "plan {outer}->{inner} q{q} block {block}: filter {} + lag {} = {} (any sizes: {})",
                p.filter_latency,
                p.lag_block,
                p.latency_block(),
                p.latency_any()
            );
            if outer == inner {
                assert_eq!(p.filter_latency, 0);
            }
        }
        let p = RoundTripPlan::new(48_000, 48_000, 48, 480);
        assert_eq!((p.latency_block(), p.latency_any()), (0, 47));
        assert_eq!(RoundTripPlan::new(48_000, 48_000, 48, 32).latency_block(), 32);
    }
}
