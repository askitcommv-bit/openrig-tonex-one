//! Chromatic tuner (firmware `tuner.c`, fw v1.3.46): YIN on the dry guitar input.
//!
//! - Two one-pole low-passes (~1.1 kHz) and 4x decimation to 12 kHz into a 1024-sample ring.
//! - Every 35 blocks (35 ms), if the first 512 samples of the window are above the noise gate
//!   (energy 0.002, about -52 dBFS RMS), a YIN search over lags 9..310 (1333 .. 38.7 Hz) starts,
//!   14 lags per block, so a result lands 22 blocks later.
//! - The first dip of the cumulative-mean-normalised difference under 0.18 (walked down to its
//!   valley; else the global minimum, accepted under 0.22) is refined by a parabola: frequency,
//!   nearest MIDI note (24..108) and cents (-50..+50). Cents are smoothed (0.35) while the note
//!   holds. A reading stays locked for 350 blocks after the last good result.
//! - Zero work while off. Turning it on or off resets the reading (not the sample ring).
//! - Pitch tracking for the Feedbacker (fw ce6d549): [`Tuner::track`] keeps the analysis running
//!   for the next 3 blocks with the tuner off (no mute). Every good reading bumps a sequence
//!   number, and each processed block records the peak of the clean input; see [`PitchRead`].
//!
//! The audio thread owns the [`Tuner`]; [`Tuner::handle`] gives the UI a [`TunerHandle`] that
//! reads the latest [`TunerState`] from one atomic word (never torn, never blocks).

// Firmware shapes kept on purpose: literal constants digit for digit, C-style clamps.
#![allow(clippy::excessive_precision, clippy::manual_clamp)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::math::Buf;

const TUNER_N: usize = 1024;
const TUNER_W: usize = 512;
const TAU_MIN: u16 = 9;
const TAU_MAX: u16 = 310;
const LAGS_PER_BLOCK: u16 = 14;
const HOLD_BLOCKS: u16 = 350;

/// The firmware's `tuner_state_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TunerState {
    /// Tuner mode is on.
    pub active: bool,
    /// A clear pitch was detected within the last 350 ms.
    pub locked: bool,
    /// Nearest chromatic MIDI note (E2 = 40, A2 = 45, D3 = 50, G3 = 55, B3 = 59, E4 = 64).
    pub midi_note: u8,
    /// -50..+50 cents from that note.
    pub cents: i8,
    /// Detected fundamental in Hz.
    pub freq_hz: f32,
}

impl TunerState {
    fn pack(&self) -> u64 {
        self.active as u64
            | (self.locked as u64) << 1
            | (self.midi_note as u64) << 8
            | (self.cents as u8 as u64) << 16
            | (self.freq_hz.to_bits() as u64) << 32
    }

    fn unpack(v: u64) -> Self {
        Self {
            active: v & 1 != 0,
            locked: v & 2 != 0,
            midi_note: (v >> 8) as u8,
            cents: (v >> 16) as u8 as i8,
            freq_hz: f32::from_bits((v >> 32) as u32),
        }
    }

    /// Note name of `midi_note` ("E", "F#", ...) and its octave.
    pub fn note_name(&self) -> (&'static str, i32) {
        const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
        (NAMES[(self.midi_note % 12) as usize], self.midi_note as i32 / 12 - 1)
    }
}

/// What the tuner tracked this block, for the blocks that follow the pitch (the Feedbacker).
/// The firmware's `tuner_state_t.seq` / `level` / `freq_hz`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PitchRead {
    /// The reading counter before this block ran (a block made since the last one starts here,
    /// as the firmware's `feedback_reset_slot` reads it between blocks).
    pub seq0: u16,
    /// +1 on every new pitch reading (wraps); differs from `seq0` when one landed this block.
    pub seq: u16,
    /// The latest reading in Hz (0 before the first one, or after the tuner was toggled).
    pub freq_hz: f32,
    /// Peak of the clean input over this block, 0 when the tuner neither runs nor tracks.
    pub level: f32,
}

/// The UI's view of the tuner. Cheap to clone, any thread.
#[derive(Clone)]
pub struct TunerHandle {
    word: Arc<AtomicU64>,
}

impl TunerHandle {
    /// The state after the latest block.
    pub fn state(&self) -> TunerState {
        TunerState::unpack(self.word.load(Ordering::Relaxed))
    }
}

/// Internal state the parity harness compares (not part of the API).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TunerProbe {
    pub cents_smooth: f32,
    pub hold_blocks: u16,
    pub yin_busy: bool,
    pub yin_tau: u16,
    pub since_start: u32,
    pub run_sum: f32,
    pub seq: u16,
    pub level: f32,
    pub track: u8,
}

pub struct Tuner {
    ring: Box<[f32; TUNER_N]>,
    snap: Box<[f32; TUNER_N]>,
    diff: [f32; TAU_MAX as usize + 2],
    ts: TunerState,
    wr: u32,
    decim_cnt: u32,
    since_start: u32,
    lp1: f32,
    lp2: f32,
    yin_busy: bool,
    yin_tau: u16,
    yin_run_sum: f32,
    hold_blocks: u16,
    cents_smooth: f32,
    /// `g_ts.seq`, `g_ts.level`, `g_track` (fw ce6d549).
    seq: u16,
    level: f32,
    track: u8,
    word: Arc<AtomicU64>,
}

impl Default for Tuner {
    fn default() -> Self {
        Self::new()
    }
}

/// log2 for the note / cents reading, operation for operation as `tuner_log2f` in tuner.c (fw
/// v1.3.53): the mantissa folded into [0.707, 1.414), then 2/ln2 * atanh(s), s = (m - 1) / (m + 1),
/// summed to s^9 (error < 1e-7). The degree-4 polynomial before it read up to 7.4 cents sharp.
#[inline(always)]
fn tuner_log2(x: f32) -> f32 {
    let u = x.to_bits();
    let mut e = ((u >> 23) & 0xFF) as i32 - 127;
    let mut m = f32::from_bits((u & 0x007F_FFFF) | 0x3F80_0000);
    if m > 1.41421356 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let p = s * (2.88539008 + s2 * (0.961796694 + s2 * (0.577078016 + s2 * (0.412198583 + s2 * 0.320598954))));
    e as f32 + p
}

impl Tuner {
    /// Off, empty ring (`tuner_init`).
    pub fn new() -> Self {
        let t = Self {
            ring: Box::new([0.0; TUNER_N]),
            snap: Box::new([0.0; TUNER_N]),
            diff: [0.0; TAU_MAX as usize + 2],
            ts: TunerState::default(),
            wr: 0,
            decim_cnt: 0,
            since_start: 0,
            lp1: 0.0,
            lp2: 0.0,
            yin_busy: false,
            yin_tau: 0,
            yin_run_sum: 0.0,
            hold_blocks: 0,
            cents_smooth: 0.0,
            seq: 0,
            level: 0.0,
            track: 0,
            word: Arc::new(AtomicU64::new(0)),
        };
        t.publish();
        t
    }

    /// Back to [`Tuner::new`]'s state (keeps the handle).
    pub fn reset(&mut self) {
        let word = self.word.clone();
        *self = Self { word, ..Self::new() };
        self.publish();
    }

    pub fn handle(&self) -> TunerHandle {
        TunerHandle { word: self.word.clone() }
    }

    /// Like `tuner_state()`.
    pub fn state(&self) -> &TunerState {
        &self.ts
    }

    pub fn active(&self) -> bool {
        self.ts.active
    }

    /// `tuner_set_active`: a change clears the reading and restarts the search.
    pub fn set_active(&mut self, on: bool) {
        if on == self.ts.active {
            return;
        }
        self.ts.active = on;
        self.ts.locked = false;
        self.ts.cents = 0;
        self.ts.freq_hz = 0.0;
        self.yin_busy = false;
        self.since_start = 0;
        self.hold_blocks = 0;
        self.cents_smooth = 0.0;
        self.publish();
    }

    /// `tuner_track`: keep the pitch analysis running for the next 3 blocks with the tuner off
    /// (nothing is muted). The Feedbacker renews it every block it plays.
    pub fn track(&mut self) {
        self.track = 3;
    }

    /// The tuner analyses this block: on, or tracking for a Feedbacker.
    pub fn running(&self) -> bool {
        self.ts.active || self.track > 0
    }

    /// The reading counter (`g_ts.seq`).
    pub fn seq(&self) -> u16 {
        self.seq
    }

    /// The tracking view after [`Tuner::process`]; `seq0` is the counter before that block.
    pub fn read(&self, seq0: u16) -> PitchRead {
        PitchRead { seq0, seq: self.seq, freq_hz: self.ts.freq_hz, level: self.level }
    }

    #[doc(hidden)]
    pub fn probe(&self) -> TunerProbe {
        TunerProbe {
            cents_smooth: self.cents_smooth,
            hold_blocks: self.hold_blocks,
            yin_busy: self.yin_busy,
            yin_tau: self.yin_tau,
            since_start: self.since_start,
            run_sum: self.yin_run_sum,
            seq: self.seq,
            level: self.level,
            track: self.track,
        }
    }

    /// The YIN difference curve (index = lag), for the parity harness.
    #[doc(hidden)]
    pub fn diff(&self) -> &[f32] {
        &self.diff
    }

    /// The analysis window (1024 samples at 12 kHz), for the parity harness.
    #[doc(hidden)]
    pub fn snap(&self) -> &[f32] {
        &self.snap[..]
    }

    fn publish(&self) {
        self.word.store(self.ts.pack(), Ordering::Relaxed);
    }

    /// One block of the dry input (`tuner_process_48`). Nothing happens while off and not
    /// tracking (the level drops to 0); call it every block.
    pub fn process(&mut self, dry: &Buf) {
        if !self.ts.active {
            if self.track == 0 {
                self.level = 0.0;
                return;
            }
            self.track -= 1;
        }
        const MASK: u32 = TUNER_N as u32 - 1;
        let mut lp1 = self.lp1;
        let mut lp2 = self.lp2;
        let mut wr = self.wr;
        let mut dc = self.decim_cnt;
        let mut pk = 0.0f32;
        for &x in dry.iter() {
            let a = if x < 0.0 { -x } else { x };
            if a > pk {
                pk = a;
            }
            lp1 += 0.14 * (x - lp1);
            lp2 += 0.14 * (lp1 - lp2);
            dc += 1;
            if dc >= 4 {
                dc = 0;
                self.ring[(wr & MASK) as usize] = lp2;
                wr = wr.wrapping_add(1);
            }
        }
        self.lp1 = lp1;
        self.lp2 = lp2;
        self.level = pk;
        self.wr = wr;
        self.decim_cnt = dc;

        if self.hold_blocks > 0 {
            self.hold_blocks -= 1;
            if self.hold_blocks == 0 {
                self.ts.locked = false;
            }
        }

        self.since_start += 1;
        if !self.yin_busy && self.since_start >= 35 {
            self.since_start = 0;
            let mut energy = 0.0f32;
            let start = wr.wrapping_sub(TUNER_N as u32);
            for i in 0..TUNER_N {
                let s = self.ring[(start.wrapping_add(i as u32) & MASK) as usize];
                self.snap[i] = s;
                if i < TUNER_W {
                    energy += s * s;
                }
            }
            if energy > 0.0020 {
                self.yin_busy = true;
                self.yin_tau = 1;
                self.yin_run_sum = 0.0;
                self.diff[0] = 1.0;
            }
        }

        if self.yin_busy {
            let mut tau = self.yin_tau;
            let mut rsum = self.yin_run_sum;
            let end_tau = (tau + LAGS_PER_BLOCK).min(TAU_MAX + 1);
            while tau < end_tau {
                let t = tau as usize;
                let mut d = 0.0f32;
                for j in 0..TUNER_W {
                    let diff = self.snap[j] - self.snap[j + t];
                    d += diff * diff;
                }
                rsum += d;
                self.diff[t] = if rsum > 1e-12 { d * tau as f32 / rsum } else { 1.0 };
                tau += 1;
            }
            self.yin_tau = tau;
            self.yin_run_sum = rsum;
            if tau > TAU_MAX {
                self.yin_busy = false;
                self.finish_yin_result();
            }
        }
        self.publish();
    }

    fn finish_yin_result(&mut self) {
        let g = &self.diff;
        let mut best_tau = 0u16;
        let mut best_val = 1.0f32;
        let mut tau = TAU_MIN;
        while tau <= TAU_MAX {
            let v = g[tau as usize];
            if v < 0.18 {
                while tau < TAU_MAX && g[tau as usize + 1] < g[tau as usize] {
                    tau += 1;
                }
                best_tau = tau;
                best_val = g[tau as usize];
                break;
            }
            if v < best_val {
                best_val = v;
                best_tau = tau;
            }
            tau += 1;
        }

        if (TAU_MIN..TAU_MAX).contains(&best_tau) && best_val < 0.22 {
            let b = best_tau as usize;
            let y0 = g[b - 1];
            let y1 = g[b];
            let y2 = g[b + 1];
            let denom = y0 - 2.0 * y1 + y2;
            let mut shift = if denom > 1e-9 || denom < -1e-9 { 0.5 * (y0 - y2) / denom } else { 0.0 };
            if shift > 0.5 {
                shift = 0.5;
            }
            if shift < -0.5 {
                shift = -0.5;
            }
            let tau_f = best_tau as f32 + shift;
            let freq = 12000.0 / tau_f;
            if (38.0..=1350.0).contains(&freq) {
                let midi_f = 69.0 + 12.0 * tuner_log2(freq * (1.0 / 440.0));
                let note = ((midi_f + 0.5) as i32).clamp(24, 108);
                let mut cents = (midi_f - note as f32) * 100.0;
                if cents > 50.0 {
                    cents = 50.0;
                }
                if cents < -50.0 {
                    cents = -50.0;
                }
                if self.ts.locked && self.ts.midi_note == note as u8 {
                    self.cents_smooth += 0.35 * (cents - self.cents_smooth);
                } else {
                    self.cents_smooth = cents;
                }
                self.ts.locked = true;
                self.ts.midi_note = note as u8;
                let cs = self.cents_smooth;
                self.ts.cents = (cs + if cs >= 0.0 { 0.5 } else { -0.5 }) as i8;
                self.ts.freq_hz = freq;
                self.seq = self.seq.wrapping_add(1);
                self.hold_blocks = HOLD_BLOCKS;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_blocks(t: &mut Tuner, hz: f32, amp: f32, blocks: usize) {
        let mut n = 0usize;
        for _ in 0..blocks {
            let mut b = [0.0f32; 48];
            for x in b.iter_mut() {
                *x = amp * (std::f64::consts::TAU * hz as f64 * n as f64 / 48_000.0).sin() as f32;
                n += 1;
            }
            t.process(&b);
        }
    }

    #[test]
    fn off_does_nothing() {
        let mut t = Tuner::new();
        sine_blocks(&mut t, 110.0, 0.5, 200);
        assert_eq!(*t.state(), TunerState::default());
    }

    #[test]
    fn reads_open_strings() {
        for (hz, note) in [(82.41, 40u8), (110.0, 45), (146.83, 50), (196.0, 55), (246.94, 59), (329.63, 64)] {
            let mut t = Tuner::new();
            let h = t.handle();
            t.set_active(true);
            sine_blocks(&mut t, hz, 0.3, 400);
            let s = h.state();
            assert!(s.active && s.locked, "{hz}");
            assert_eq!(s.midi_note, note, "{hz}");
            assert!((s.freq_hz / hz - 1.0).abs() < 3e-4, "{hz}: {} Hz", s.freq_hz);
            assert!(s.cents.abs() <= 1, "{hz}: {} cents", s.cents);
        }
    }

    /// The old polynomial was off by up to 0.0062 (7.4 cents): G strings read 7 cents sharp.
    /// Across the tuner's whole range (38 Hz .. 1350 Hz over 440) the error stays under 0.001 cent.
    #[test]
    fn log2_is_exact_to_a_thousandth_of_a_cent() {
        let worst = (0..=20000)
            .map(|i| {
                let x = (38.0 / 440.0) * (1350.0f64 / 38.0).powf(i as f64 / 20000.0);
                (tuner_log2(x as f32) as f64 - x.log2()).abs()
            })
            .fold(0.0f64, f64::max);
        assert!(worst * 1200.0 < 0.001, "{} cents", worst * 1200.0);
    }

    #[test]
    fn detuned_and_quiet() {
        let mut t = Tuner::new();
        t.set_active(true);
        sine_blocks(&mut t, 440.0 * 2f32.powf(20.0 / 1200.0), 0.3, 400);
        assert_eq!(t.state().midi_note, 69);
        assert!((t.state().cents - 20).abs() <= 3, "{}", t.state().cents);
        let mut q = Tuner::new();
        q.set_active(true);
        sine_blocks(&mut q, 110.0, 0.001, 400);
        assert!(!q.state().locked);
    }

    /// fw ce6d549: `tuner_track` runs the analysis for 3 more blocks with the tuner off; every
    /// good reading bumps `seq`; the level is the block's input peak, 0 once nothing runs.
    #[test]
    fn tracking_keeps_it_running_for_three_blocks() {
        let mut n = 0usize;
        let mut blk = |t: &mut Tuner| {
            let mut b = [0.0f32; 48];
            for x in b.iter_mut() {
                *x = 0.3 * (std::f64::consts::TAU * 110.0 * n as f64 / 48_000.0).sin() as f32;
                n += 1;
            }
            t.process(&b);
        };
        let mut t = Tuner::new();
        t.track();
        blk(&mut t);
        assert!(t.probe().level > 0.1 && t.probe().track == 2 && !t.active());
        blk(&mut t);
        blk(&mut t);
        assert!(t.probe().level > 0.0 && t.probe().track == 0);
        blk(&mut t);
        assert_eq!(t.probe().level, 0.0);
        let mut seqs = vec![];
        for _ in 0..400 {
            t.track();
            blk(&mut t);
            seqs.push(t.seq());
        }
        assert!(t.state().locked && !t.state().active && t.state().midi_note == 45);
        assert!(seqs.windows(2).all(|w| w[1] == w[0] || w[1] == w[0] + 1) && seqs[399] >= 5, "{}", seqs[399]);
    }

    #[test]
    fn toggling_clears_the_reading() {
        let mut t = Tuner::new();
        t.set_active(true);
        sine_blocks(&mut t, 110.0, 0.3, 200);
        assert!(t.state().locked);
        t.set_active(false);
        assert!(!t.state().locked && t.state().freq_hz == 0.0);
        assert_eq!(TunerState::unpack(t.state().pack()), *t.state());
        assert_eq!(t.state().note_name(), ("A", 2));
    }
}
