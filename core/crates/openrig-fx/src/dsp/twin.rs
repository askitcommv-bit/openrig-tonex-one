#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::needless_range_loop)]
//! Twin Echo (Delay sub-model [`super::delay::TWIN`]): firmware `fx_twin.c`, arithmetic for
//! arithmetic. Two stereo echoes in a row, the first at 3/4 of the second.
//!
//! ```text
//! guitar -> saturation -> low-pass -+-> echo 1 -+----------------> out
//!                                   |           |
//!                                   +-> ( + ) <-+-> (-1) -> echo 2 -> out
//! ```
//!
//! Echo 2 repeats the guitar and everything echo 1 plays, so a few notes spread out into a pattern
//! dense enough to pass for a reverb.
//!
//! It plays on the Delay's own line (echo 2) and one more (echo 1). [`super::delay`] does what
//! every Delay does: trails, ducking, Kill Dry, Mix and the Wet Cuts, which act on both echoes.
//! Both echoes are far longer than an audio block, so a whole block of them can be read
//! ([`read`]) before the block goes in ([`write`]).

use crate::math::{f_abs, fast_exp2, fast_tanh, fxs_ld, fxs_st, Buf, Fxs, BLOCK};

/// How far the times swing at full Mod Depth, end to end: 9 and 15 ms (`TWIN_SWING1/2`).
const SWING1: f32 = 432.0;
const SWING2: f32 = 720.0;
/// Echo 1's line: 1500 ms, half its swing, a block and the interpolation (`TWIN_LINE`).
pub const LINE: usize = 72_320;

/// How loud both echoes are heard: as loud together as the other Delays (`TWIN_OUT`).
pub const OUT: f32 = 0.49;

/// Echo 1's place between two repeats of echo 2 ([`TwinCfg::spacing`]): name and what it does.
pub const SPACINGS: [(&str, &str); 4] = [
    ("3/4", "The first echo falls three quarters of the way to the second: the original pattern"),
    ("2/3", "The first echo falls two thirds of the way: a triplet feel"),
    ("1/2", "The first echo falls halfway: straight, even repeats"),
    ("0.62", "The golden ratio: the echoes never quite line up, so they blur the most"),
];

/// The Twin Echo's settings besides the knobs (firmware `twin_set_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TwinCfg {
    /// 0 = never set ([`RATE_DEFAULT`]), 1..127 -> 0.1..10 Hz.
    pub rate: u8,
    /// 0 = never set ([`SAT_DEFAULT`]), 1..127 -> 0..100 %.
    pub sat: u8,
    /// Index into [`SPACINGS`].
    pub spacing: u8,
}

pub const RATE_DEFAULT: u8 = 45; // 0.5 Hz
pub const SAT_DEFAULT: u8 = 39; // 30 %

impl TwinCfg {
    /// The Mod Rate that plays, 1..127.
    pub fn rate(&self) -> u8 {
        if self.rate != 0 { self.rate } else { RATE_DEFAULT }
    }

    /// The Saturation that plays, 1..127.
    pub fn sat(&self) -> u8 {
        if self.sat != 0 { self.sat } else { SAT_DEFAULT }
    }

    /// The Spacing that plays (a number past the last one is the first).
    pub fn spacing(&self) -> u8 {
        if (self.spacing as usize) < SPACINGS.len() { self.spacing } else { 0 }
    }

    /// Firmware `fx_delay_set_ext_p` input rule: every byte 7-bit.
    pub fn sanitized(&self) -> Self {
        Self { rate: self.rate & 0x7F, sat: self.sat & 0x7F, spacing: self.spacing & 0x7F }
    }
}

const N: u32 = BLOCK as u32;

/// A new Time or Spacing: a second pair of read heads fades in over 10 ms (`TWIN_SWAP`).
const SWAP: u32 = 480;
/// One block of the ~10 ms the settings take to follow (`TWIN_GLIDE`).
const GLIDE: f32 = N as f32 / (N as f32 + 480.0);

/// Mod Rate bends the pitch on its way, so it takes two steps of ~40 ms (`TWIN_SLOW`).
const SLOW: f32 = N as f32 / (N as f32 + 1920.0);

/// The echoes' own low-pass, -3 dB at 8.75 kHz: Wet High Cut goes lower (`TWIN_LP`).
const LP: f32 = 0.6454;
/// Keeps an offset out of the lines, where two feedbacks in a row would build it up: 12 Hz (`TWIN_DC`).
const DC: f32 = 0.00157;

/// `TWIN_AT`, in the order of [`SPACINGS`].
const AT: [f32; SPACINGS.len()] = [0.75, 2.0 / 3.0, 0.5, 0.618_034];

/// The firmware's `twin_t`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Twin {
    pub set: TwinCfg,
    /// It played the block before this one: its line and filters go on.
    pub on: bool,
    /// Echo 1's line: write position, samples in it that are its own.
    wr: u32,
    heard: u32,
    /// Modulation.
    ph: u32,
    /// As they play, on their way to the settings: 0..1.
    depth: f32,
    sat: f32,
    /// ... in two steps.
    rate: f32,
    rate_to: f32,
    /// Echo 2's sides apart, in quarter turns.
    part: f32,
    part_to: f32,
    /// Where the modulation has each head, in samples: `[echo][left / right]`.
    swing: [[f32; 2]; 2],
    /// Both times in samples, and where they go over to.
    at: [f32; 2],
    to: [f32; 2],
    /// Samples until they are there; 0 = settled.
    swap: u32,
    /// Input low-pass, left / right.
    in_lp: [f32; 2],
    /// The offset kept out of each line, `[echo][left / right]`.
    dc: [[f32; 2]; 2],
    /// Each echo's low-pass, left / right.
    lp: [[f32; 2]; 2],
}

impl Twin {
    /// Not playing yet, with these settings.
    pub fn new(set: TwinCfg) -> Self {
        Self { set, ..Self::default() }
    }
}

/// One of the two stereo lines (`twin_line_t`): `[left, right]`, equally long.
pub struct Line<'a> {
    pub b: [&'a mut [Fxs]; 2],
    pub wr: u32,
    pub heard: u32,
}

impl Line<'_> {
    fn len(&self) -> u32 {
        self.b[0].len() as u32
    }

    /// One block on.
    fn advance(&mut self) {
        let len = self.len();
        self.wr += N;
        if self.wr >= len {
            self.wr -= len;
        }
        self.heard = if self.heard + N < len { self.heard + N } else { len };
    }
}

/// What one block plays: `[echo][left / right]` (`twin_wet_t`).
pub type Wet = [[Buf; 2]; 2];

/// Parabolic sine, phase over the whole of u32 (`twin_sin`).
#[inline(always)]
fn sin(ph: u32) -> f32 {
    let x = (ph as i32) as f32 * (1.0 / 2_147_483_648.0);
    4.0 * x * (1.0 - f_abs(x))
}

#[inline(always)]
fn glide(v: f32, to: f32) -> f32 {
    v + GLIDE * (to - v)
}

#[inline(always)]
fn slow(v: f32, to: f32) -> f32 {
    v + SLOW * (to - v)
}

/// The firmware's `sw_fade_shape` (`sw_fade.h`).
#[inline(always)]
pub(super) fn fade_shape(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// A block, the fastest swing within it and the interpolation (`TWIN_WINDOW`; its blocks are shorter).
const WINDOW: usize = 160;

/// A block of what went into one side of the line `at` samples ago, plus a swing that goes from `m0` to `m1` over
/// the block; silence before it played (`twin_head`). The firmware fetches the stretch it needs once, two
/// samples at a time.
fn head(ln: &Line, side: usize, at: f32, m0: f32, m1: f32, out: &mut Buf) {
    let b: &[Fxs] = ln.b[side];
    let len = ln.len();
    let dm = m1 - m0;
    let mut back = (at + (if m0 > m1 { m0 } else { m1 })) as u32 + 2; // how old the first sample fetched is
    let mut p = if ln.wr >= back { ln.wr - back } else { ln.wr + len - back };
    back += p & 1; // as the firmware's 32-bit reads, which start at an even place
    p &= !1;
    let n = (N + 5 + f_abs(dm) as u32).min(WINDOW as u32 - 1);
    let mut w = [0.0f32; WINDOW];
    let mut j = 0;
    while j < n {
        for k in 0..2 {
            w[(j + k) as usize] = if j + k + ln.heard >= back { fxs_ld(b[(p + k) as usize]) } else { 0.0 };
        }
        p += 2;
        if p >= len {
            p = 0;
        }
        j += 2;
    }
    let mut x = (back as f32 - at) - m0; // where in w the head is
    for o in out.iter_mut() {
        let j = (x as usize).min(WINDOW - 2);
        *o = w[j] + (x - j as f32) * (w[j + 1] - w[j]);
        x += 1.0 - dm * (1.0 / N as f32);
    }
}

/// A line is clean up to half of full scale and leans into its ceiling from there, as tape does.
/// With both feedbacks up the echoes settle at it instead of running away (`twin_soft`).
const KNEE: f32 = 0.5;
const ROOM: f32 = 0.4;
#[inline(always)]
fn soft(x: f32, lvl: f32, inv: f32) -> f32 {
    let a = f_abs(x) * inv;
    if a <= KNEE {
        return x;
    }
    let y = (KNEE + ROOM * fast_tanh((a - KNEE) * (1.0 / ROOM))) * lvl;
    if x < 0.0 { -y } else { y }
}

/// The setting `v` (1..127) as 0..1 (`twin_unit`).
#[inline(always)]
fn unit(v: u8) -> f32 {
    (v - 1) as f32 * (1.0 / 126.0)
}

/// The block's worth of both echoes (`twin_read`). `time`: echo 2's, in samples; `depth`: Mod
/// Depth, 0..1. `line1` is the Twin Echo's own (its `wr` and `heard` are filled in here), `line2`
/// the Delay's.
pub fn read(t: &mut Twin, line1: &mut Line, line2: &Line, time: u32, depth: f32, wet: &mut Wet) {
    let (rate, sat) = (unit(t.set.rate()), unit(t.set.sat()));
    // Echo 2's right side is up to a quarter turn from its left. It comes and goes twice over the travel of Rate.
    let part = 0.5 - 0.5 * sin(((rate * 2_147_483_647.0) as u32).wrapping_mul(4).wrapping_add(0x4000_0000));
    let t2 = time as f32; // whole samples, both: between two the treble would change with Time
    let t1 = (t2 * AT[t.set.spacing() as usize]) as u32 as f32;
    let start = !t.on;
    if start {
        *t = Twin { set: t.set, on: true, depth, rate, rate_to: rate, part, part_to: part, sat, ..Twin::default() };
    }
    if t.heard == 0 {
        // nothing to hear yet: go there at once
        t.at = [t1, t2];
        t.to = [t1, t2];
        t.swap = 0;
    } else if t.swap == 0 && (t.at[0] != t1 || t.at[1] != t2) {
        t.to = [t1, t2];
        t.swap = SWAP;
    }
    line1.wr = t.wr;
    line1.heard = t.heard;

    t.sat = glide(t.sat, sat);
    t.depth = glide(t.depth, depth);
    t.rate_to = slow(t.rate_to, rate);
    t.rate = slow(t.rate, t.rate_to);
    t.part_to = slow(t.part_to, part);
    t.part = slow(t.part, t.part_to);
    let inc = (0.1 * fast_exp2(t.rate * 6.643856) * (4_294_967_296.0 / 48_000.0)) as u32; // 0.1 .. 10 Hz
    t.ph = t.ph.wrapping_add(inc.wrapping_mul(N));

    let swap = t.swap;
    for e in 0..2 {
        let ln: &Line = if e == 1 { line2 } else { line1 };
        for c in 0..2 {
            // The swing at the end of the block; it starts where the last block's ended. Echo 1's sides are a
            // quarter turn apart.
            let turn = match (e, c) {
                (0, 0) => 0x4000_0000,
                (1, 1) => (t.part * 1_073_741_824.0) as u32,
                _ => 0,
            };
            let m1 = 0.5 * (if e == 1 { SWING2 } else { SWING1 }) * t.depth * sin(t.ph.wrapping_add(turn));
            let m0 = if start { m1 } else { t.swing[e][c] };
            let x = &mut wet[e][c];
            let mut to = [0.0; BLOCK];
            let mut lp = t.lp[e][c];
            head(ln, c, t.at[e], m0, m1, x);
            if swap != 0 {
                head(ln, c, t.to[e], m0, m1, &mut to);
            }
            for i in 0..BLOCK {
                if swap != 0 {
                    x[i] += fade_shape(1.0 - (swap - 1 - i as u32) as f32 * (1.0 / SWAP as f32)) * (to[i] - x[i]);
                }
                lp += LP * (x[i] - lp);
                x[i] = lp;
            }
            t.lp[e][c] = lp;
            t.swing[e][c] = m1;
        }
    }
    if swap != 0 {
        t.swap = swap - N;
        if t.swap == 0 {
            t.at = t.to;
        }
    }
}

/// Saturation 0..1 is a drive from 1/4 to 6. More of it pushes loud notes down and lifts quiet ones,
/// tape's compression: a note played at 0.3 keeps its level (`TWIN_REF`).
const REF: f32 = 0.3;

/// Puts the guitar and what came out of the echoes (after the Wet Cuts) back in (`twin_write`).
/// `fb0`, `fb1`: feedback before and after the block; `lvl`: the level the signal has here
/// ([`crate::block::BlockCtx::time_lvl`]). Moves `line1` and `line2` on.
#[allow(clippy::too_many_arguments)]
pub fn write(t: &mut Twin, line1: &mut Line, line2: &mut Line, in_l: &Buf, in_r: &Buf, wet: &Wet, fb0: f32, fb1: f32, lvl: f32) {
    let (inv, dfb) = (1.0 / lvl, (fb1 - fb0) * (1.0 / N as f32));
    let hard = 0.25 * fast_exp2(t.sat * 4.585);
    let (drive, back) = (hard * inv, REF / fast_tanh(REF * hard) * lvl);
    // The input low-pass closes as the saturation rises, -3 dB at 8.75 .. 2.725 kHz
    let lp_c = LP - t.sat * (0.3888 - 0.0408 * t.sat);
    let (len1, len2) = (line1.len(), line2.len());
    for c in 0..2 {
        let input = if c == 1 { in_r } else { in_l };
        let (e1, e2) = (&wet[0][c], &wet[1][c]);
        let (b1, b2) = (&mut *line1.b[c], &mut *line2.b[c]);
        let (mut lp, mut dc1, mut dc2, mut fb) = (t.in_lp[c], t.dc[0][c], t.dc[1][c], fb0);
        let (mut w1, mut w2) = (line1.wr, line2.wr);
        for i in 0..BLOCK {
            fb += dfb;
            lp += lp_c * (back * fast_tanh(input[i] * drive) - lp);
            let (x1, x2) = (soft(lp + fb * e1[i], lvl, inv), soft(fb * e2[i] - (lp + e1[i]), lvl, inv));
            dc1 += DC * (x1 - dc1);
            dc2 += DC * (x2 - dc2);
            b1[w1 as usize] = fxs_st(x1 - dc1);
            b2[w2 as usize] = fxs_st(x2 - dc2);
            w1 += 1;
            if w1 >= len1 {
                w1 = 0;
            }
            w2 += 1;
            if w2 >= len2 {
                w2 = 0;
            }
        }
        t.in_lp[c] = lp;
        t.dc[0][c] = dc1;
        t.dc[1][c] = dc2;
    }
    line1.advance();
    line2.advance();
    t.wr = line1.wr;
    t.heard = line1.heard;
}

/// A block that went into echo 1's line counts from here on back (`twin_t::wr`).
pub(super) fn written(t: &Twin) -> u32 {
    t.wr
}

/// The longest it may be silent between two echoes, in samples (`twin_longest`).
pub fn longest(t: &Twin) -> u32 {
    let d = if t.at[1] > t.to[1] { t.at[1] } else { t.to[1] };
    (d + 0.5 * SWING2) as u32
}

#[cfg(test)]
mod tests {
    //! Ported from the firmware's `fw/tests/test_twin_echo.c`: the Twin Echo as the Delay plays it.
    use super::*;
    use crate::block::{BlockCtx, FxBlock, ToneCfg, TONE_FLAG_KILL_DRY};
    use crate::dsp::delay::{time_ms, Delay, DELAY_SDRAM_SAMPLES, TWIN};
    use std::f64::consts::PI;

    /// Slowest modulation, no saturation.
    const PLAIN: TwinCfg = TwinCfg { rate: 1, sat: 1, spacing: 0 };

    fn twin(time: u8, fb: u8, mix: u8, depth: u8) -> FxBlock {
        FxBlock::new(TWIN, [time, fb, mix, depth])
    }

    fn samples(b: &FxBlock) -> usize {
        (time_ms(b) * 48.0) as usize
    }

    struct Rig {
        d: Delay,
        tone: ToneCfg,
        input_en: bool,
        lvl: f32,
    }

    impl Rig {
        fn new(set: TwinCfg) -> Self {
            let mut d = Delay::new();
            d.set_twin(&set);
            Self { d, tone: ToneCfg::default(), input_en: true, lvl: 1.0 }
        }

        /// One block of `x` on both sides, without the dry signal in what comes out.
        fn block(&mut self, b: &FxBlock, x: &Buf) -> (Buf, Buf) {
            self.block2(b, x, x)
        }

        fn block2(&mut self, b: &FxBlock, xl: &Buf, xr: &Buf) -> (Buf, Buf) {
            let (mut l, mut r) = (*xl, *xr);
            let mut ctx = BlockCtx::new(xl);
            ctx.input_en = self.input_en;
            (ctx.time_lvl, ctx.time_lvl_inv) = (self.lvl, 1.0 / self.lvl);
            self.d.process(&mut l, &mut r, b, &self.tone, None, &ctx);
            for i in 0..BLOCK {
                l[i] -= xl[i];
                r[i] -= xr[i];
            }
            (l, r)
        }

        fn run(&mut self, b: &FxBlock, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
            let (mut wl, mut wr) = (Vec::new(), Vec::new());
            for x in x.as_chunks::<BLOCK>().0 {
                let (l, r) = self.block(b, x);
                wl.extend(l);
                wr.extend(r);
            }
            (wl, wr)
        }

        /// Lets the Mix and Feedback come up.
        fn settle(mut self, b: &FxBlock) -> Self {
            self.run(b, &[0.0; 4800]);
            self
        }
    }

    fn sine(n: usize, hz: f64, level: f64) -> Vec<f32> {
        (0..n).map(|i| (level * (2.0 * PI * hz * i as f64 / 48_000.0).sin()) as f32).collect()
    }

    /// `n` samples that start with a 4 ms burst of 1 kHz.
    fn burst(n: usize, level: f64) -> Vec<f32> {
        let mut x = vec![0.0; n / BLOCK * BLOCK];
        for (i, v) in x[..192].iter_mut().enumerate() {
            *v = (level * (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() * (PI * i as f64 / 192.0).sin()) as f32;
        }
        x
    }

    /// How much of the burst at the start of `x` is in `w` around `at` (1 = as it went in,
    /// negative: phase turned), and where.
    fn find(w: &[f32], x: &[f32], at: usize, reach: usize) -> (f64, usize) {
        let own: f64 = x[..192].iter().map(|v| (*v as f64).powi(2)).sum();
        let (mut best, mut place) = (0.0f64, 0);
        for d in at - reach..=at + reach {
            let s: f64 = (0..192).map(|i| w[d + i] as f64 * x[i] as f64).sum();
            if s.abs() > best.abs() {
                (best, place) = (s, d);
            }
        }
        (best / own, place)
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn echo_1_echo_2_and_echo_1_once_more_through_echo_2() {
        for (s, share) in [0.75, 2.0 / 3.0, 0.5, 0.618034].into_iter().enumerate() {
            let b = twin(40, 0, 127, 0);
            let t = samples(&b);
            let mut rig = Rig::new(TwinCfg { spacing: s as u8, ..PLAIN }).settle(&b);
            let x = burst(3 * t, 0.1);
            let (l, _) = rig.run(&b, &x);
            for (e, want) in [share, 1.0, 1.0 + share].into_iter().enumerate() {
                let want = want * t as f64;
                let (g, at) = find(&l, &x, want as usize, 480);
                let g = g / OUT as f64;
                assert!((at as f64 - want).abs() < 12.0, "{} echo {e} at {at}, not {want}", SPACINGS[s].0);
                assert!(if e == 0 { g > 0.7 && g < 1.1 } else { g < -0.6 && g > -1.1 }, "{} echo {e}: {g}", SPACINGS[s].0);
            }
        }
    }

    #[test]
    fn feedback_repeats_each_echo_in_its_own_time() {
        let b = twin(30, 64, 127, 0);
        let t = samples(&b);
        let mut rig = Rig::new(PLAIN).settle(&b);
        let x = burst(5 * t, 0.1);
        let (l, _) = rig.run(&b, &x);
        let (once, _) = find(&l, &x, t * 3 / 4, 96);
        let (twice, _) = find(&l, &x, t * 3 / 2, 96);
        assert!(twice > 0.35 * once && twice < 0.55 * once, "a feedback of 48 %: {once} then {twice}");
    }

    #[test]
    fn two_seconds_with_all_of_the_modulation_fit_both_lines() {
        assert!(0.75 * 96_000.0 + 0.5 * SWING1 + 2.0 * 48.0 <= LINE as f32);
        assert!(96_000.0 + 0.5 * SWING2 + 2.0 * 48.0 <= DELAY_SDRAM_SAMPLES as f32);
        let b = twin(127, 100, 127, 127);
        let mut rig = Rig::new(TwinCfg { rate: 127, ..PLAIN });
        let (l, _) = rig.run(&b, &burst(6 * 48_000, 0.3));
        assert!(rms(&l[72_000 - 480..72_000 + 960]) > 0.01, "echo 1 at 1.5 s");
        assert!(rms(&l[4800..64_800]) < 1e-5, "nothing before it");
    }

    /// The delay of one echo while it swings, read back from a line that holds how old each sample
    /// is: how far it swings (ms), how fast (Hz) and how far apart the sides are (degrees).
    fn swing(rate: u8, depth: f32, echo: usize) -> (f64, f64, f64) {
        const FULL: f32 = 16_384.0;
        let b = twin(20, 0, 127, 0);
        let mut t = Twin::new(TwinCfg { rate, ..PLAIN });
        let blocks = 11 * 1000;
        let mut hist = [Vec::new(), Vec::new()];
        let ramp = |len: usize| -> Vec<Fxs> {
            (0..len).map(|p| fxs_st(((len - p) % len) as f32 / FULL)).collect()
        };
        let (mut l1, mut l2) = (ramp(LINE), ramp(DELAY_SDRAM_SAMPLES as usize));
        let (mut r1, mut r2) = (l1.clone(), l2.clone());
        let mut one = Line { b: [&mut l1, &mut r1], wr: 0, heard: 0 };
        let two = Line { b: [&mut l2, &mut r2], wr: 0, heard: DELAY_SDRAM_SAMPLES };
        let mut wet: Wet = [[[0.0; BLOCK]; 2]; 2];
        for k in 0..=blocks {
            t.lp = [[0.0; 2]; 2];
            read(&mut t, &mut one, &two, samples(&b) as u32, depth, &mut wet);
            t.heard = LINE as u32; // the ramp is all its own
            if k > 0 {
                for c in 0..2 {
                    hist[c].push((wet[echo][c][0] / LP * FULL) as f64);
                }
            }
        }
        let lo = hist[0].iter().copied().fold(f64::MAX, f64::min);
        let hi = hist[0].iter().copied().fold(f64::MIN, f64::max);
        let mid = 0.5 * (lo + hi);
        let ups = |h: &[f64]| (1..h.len()).filter(|&k| h[k - 1] <= mid && h[k] > mid).collect::<Vec<_>>();
        let (left, right) = (ups(&hist[0]), ups(&hist[1]));
        if left.len() < 2 {
            return ((hi - lo) / 48.0, 0.0, 0.0);
        }
        let hz = (left.len() - 1) as f64 * 1000.0 / (left[left.len() - 1] - left[0]) as f64;
        let late = right.iter().find(|k| **k >= left[0]).map_or(0, |k| k - left[0]);
        ((hi - lo) / 48.0, hz, 360.0 * late as f64 / 1000.0 * hz)
    }

    #[test]
    fn mod_depth_swings_9_and_15_ms_and_mod_rate_goes_from_a_tenth_to_10_hz() {
        for rate in [1u8, 45, 64, 96, 127] {
            let want = 0.1 * 100f64.powf((rate - 1) as f64 / 126.0);
            for (e, ms) in [9.0, 15.0].into_iter().enumerate() {
                let (got, hz, apart) = swing(rate, 1.0, e);
                assert!((got - ms).abs() < 0.2, "rate {rate} echo {e}: swings {got} ms");
                if rate > 1 {
                    assert!((hz / want - 1.0).abs() < 0.03, "rate {rate}: {hz} Hz, not {want}");
                }
                if rate > 1 && e == 0 {
                    // a block is 3.6 degrees at 10 Hz
                    assert!((apart - 270.0).abs() < 8.0 || (apart - 90.0).abs() < 8.0, "a quarter turn: {apart}");
                }
            }
        }
        assert!(swing(64, 0.0, 1).0 < 0.01, "Depth 0 stands still");
    }

    /// The first echo of a held tone against the tone itself, dB.
    fn held(sat: u8, hz: f64, level: f64) -> f64 {
        let b = twin(20, 0, 127, 0);
        let n = samples(&b) / BLOCK * BLOCK;
        let (l, _) = Rig::new(TwinCfg { sat, ..PLAIN }).run(&b, &sine(n, hz, level));
        20.0 * (rms(&l[n - 960..]) * 2f64.sqrt() / (level * OUT as f64) + 1e-9).log10()
    }

    #[test]
    fn saturation_presses_loud_notes_together_and_takes_the_top_off_at_about_the_same_loudness() {
        let (mut comp, mut top) = (Vec::new(), Vec::new());
        for sat in [1, 38, 64, 127] {
            let (quiet, mid, loud) = (held(sat, 440.0, 0.03), held(sat, 440.0, 0.3), held(sat, 440.0, 0.9));
            assert!(mid.abs() < 1.6, "a normal note keeps its level: {mid}");
            assert!(quiet < 8.5, "hiss: {quiet}");
            comp.push(quiet - loud);
            top.push(held(sat, 5000.0, 0.03) - quiet);
        }
        assert!(comp[0] < 2.0, "none at the bottom: {comp:?}");
        assert!(comp[1] > comp[0] && comp[2] > comp[1] && comp[3] > comp[2] + 1.0, "more and more: {comp:?}");
        assert!(top[0] > -3.5 && top[3] < top[0] - 3.0 && top[2] < top[1], "the low-pass closes: {top:?}");
    }

    #[test]
    fn the_low_pass_is_3_db_down_where_it_says() {
        for (sat, hz) in [(1, 8750.0), (64, 4882.8), (127, 2725.0)] {
            let (c, w) = (LP as f64, 2.0 * PI * hz / 48_000.0);
            let own = 20.0 * (c / (1.0 - 2.0 * (1.0 - c) * w.cos() + (1.0 - c).powi(2)).sqrt()).log10();
            let down = held(sat, hz, 0.003) - held(sat, 100.0, 0.003) - own;
            assert!((down + 3.01).abs() < 0.13, "{down} dB at {hz} Hz");
            assert!(sat != 1 || (own + 3.01).abs() < 0.02, "the echo's own: {own} dB");
        }
    }

    /// Each side plays its own guitar, whatever the memory of the lines held before.
    #[test]
    fn left_and_right_stay_apart_and_what_the_memory_held_is_never_heard() {
        let b = twin(30, 70, 127, 0);
        let x = burst(4 * samples(&b), 0.3);
        let side = |right: bool| {
            let mut rig = Rig::new(PLAIN);
            rig.d.fill_own_lines();
            let (mut hit, mut other) = (Vec::new(), Vec::new());
            for x in x.as_chunks::<BLOCK>().0 {
                let quiet = [0.0; BLOCK];
                let (l, r) = if right { rig.block2(&b, &quiet, x) } else { rig.block2(&b, x, &quiet) };
                hit.extend(if right { r } else { l });
                other.extend(if right { l } else { r });
            }
            assert!(other.iter().all(|v| *v == 0.0), "right {right}: the silent side plays");
            assert!(hit[..700].iter().all(|v| *v == 0.0), "right {right}: something before the first echo");
            hit
        };
        let (left, right) = (side(false), side(true));
        assert!(rms(&left) > 0.001 && left == right);
    }

    /// With all of the modulation the two sides swing apart, and echo 2's come together where Rate says so.
    #[test]
    fn the_sides_swing_apart() {
        let b = twin(40, 0, 127, 127);
        let x = sine(3 * samples(&b), 500.0, 0.2);
        let (l, r) = Rig::new(TwinCfg { rate: 80, ..PLAIN }).run(&b, &x);
        let apart: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        let from = 2 * samples(&b);
        assert!(rms(&r[from..]) > 0.02 && rms(&apart[from..]) > 0.3 * rms(&r[from..]));
    }

    /// The loudest thing over 5 kHz on either side, against how loud the whole gets: a click against the note.
    #[derive(Clone, Default)]
    struct Ear {
        x: [[f64; 6]; 2],
        y: [[f64; 6]; 2],
        peak: f64,
        note: f64,
    }

    impl Ear {
        fn listen(&mut self, l: &Buf, r: &Buf) {
            let a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48_000.0);
            for (c, side) in [l, r].into_iter().enumerate() {
                for w in side {
                    let mut w = *w as f64;
                    self.note = self.note.max(w.abs());
                    for p in 0..6 {
                        let y = a * (self.y[c][p] + w - self.x[c][p]);
                        (self.x[c][p], self.y[c][p]) = (w, y);
                        w = y;
                    }
                    self.peak = self.peak.max(w.abs());
                }
            }
        }

        fn forget(&mut self) {
            (self.peak, self.note) = (0.0, 0.0);
        }

        fn click(&self) -> f64 {
            20.0 * ((self.peak + 1e-12) / (self.note + 1e-9)).log10()
        }
    }

    /// Block `blk` of a held note, another one on each side.
    fn held_note(blk: usize, level: f64) -> (Buf, Buf) {
        let note = |hz: f64| std::array::from_fn(|i| (level * (2.0 * PI * hz * (blk * BLOCK + i) as f64 / 48_000.0).sin()) as f32);
        (note(220.0), note(331.0))
    }

    /// From one type to another, with other knobs, while a note is held (and back after `back` blocks), and on
    /// for 2 s: what was in the line comes back out.
    fn type_change(from: u8, to: u8, back: usize) -> f64 {
        let mut rig = Rig::new(TwinCfg { rate: 45, sat: 20, spacing: 0 });
        let mut ear = Ear::default();
        for blk in 0..5000 {
            if blk == 2975 {
                ear.forget();
            }
            let first = blk < 3000 || (back > 0 && blk >= 3000 + back);
            let b = if first { FxBlock::new(from, [20, 50, 127, 20]) } else { FxBlock::new(to, [33, 50, 127, 64]) };
            rig.d.set_twin(&TwinCfg { rate: 45, sat: 20, spacing: !first as u8 });
            let (xl, xr) = held_note(blk, 0.3);
            let (l, r) = rig.block2(&b, &xl, &xr);
            ear.listen(&l, &r);
        }
        ear.click()
    }

    #[test]
    fn a_change_to_or_from_another_type_while_it_rings_makes_no_click() {
        for from in 0..=TWIN {
            for to in (0..=TWIN).filter(|to| *to != from) {
                let click = type_change(from, to, 0);
                println!("{from} -> {to}: {click:.1} dB");
                assert!(click < -70.0, "{from} -> {to}: {click} dB");
            }
        }
        for back in [1, 3, 5, 6, 8, 12, 100] {
            let (a, b) = (type_change(2, TWIN, back), type_change(TWIN, 2, back));
            assert!(a < -60.0 && b < -60.0, "back after {back} blocks: {a}, {b}");
        }
    }

    #[test]
    fn kill_dry_goes_over_with_the_type_without_a_click() {
        for (from, to) in [(2, TWIN), (TWIN, 2), (0, 3)] {
            for kill in [false, true] {
                let (mut rig, mut ear, mut out) = (Rig::new(PLAIN), Ear::default(), 0.0);
                for blk in 0..1500 {
                    if blk == 975 {
                        ear.forget();
                    }
                    let after = blk >= 1000;
                    rig.tone.flags = if after == kill { TONE_FLAG_KILL_DRY } else { 0 };
                    // no Mix: only the dry signal
                    let b = FxBlock::new(if after { to } else { from }, [20, 50, 0, 20]);
                    let (xl, xr) = held_note(blk, 0.3);
                    let (mut l, mut r) = rig.block2(&b, &xl, &xr);
                    for i in 0..BLOCK {
                        l[i] += xl[i];
                        r[i] += xr[i];
                    }
                    ear.listen(&l, &r);
                    out = rms(&l);
                }
                assert!(ear.click() < -70.0, "{from} -> {to}, on {kill}: {} dB", ear.click());
                assert!((out < 1e-6) == kill, "{from} -> {to}, on {kill}: {out}");
            }
        }
    }

    /// What is in the line goes on: a note from before the change comes back where it was due.
    #[test]
    fn a_change_of_type_keeps_the_echo_that_is_under_way() {
        for (from, to) in [(TWIN, 2), (2, TWIN)] {
            let set = |sub| FxBlock::new(sub, [50, 60, 127, 0]);
            let time = samples(&set(from));
            let x = burst(2 * time, 0.3);
            let mut rig = Rig::new(PLAIN).settle(&set(from));
            let half = time / 2 / BLOCK * BLOCK;
            rig.run(&set(from), &x[..half]);
            let (l, r) = rig.run(&set(to), &x[half..]);
            let due = time - half;
            assert!(rms(&l[due..due + 200]) > 0.03 && rms(&r[due..due + 200]) > 0.03, "{from} -> {to}: the note is gone");
            assert!(rms(&l[600..due - 48]) < 0.002, "{from} -> {to}: something at another time");
        }
    }

    #[test]
    fn a_silent_delay_changes_type_at_once() {
        let play = |sub| {
            let mut rig = Rig::new(PLAIN);
            rig.run(&FxBlock::new(sub, [50, 0, 127, 40]), &[0.0; 9600]);
            let b = twin(30, 40, 100, 0);
            let mut rig = rig.settle(&b);
            rig.run(&b, &burst(3 * samples(&b), 0.3))
        };
        let (a, b) = (play(0), play(TWIN));
        assert!(rms(&b.0) > 0.001);
        for (a, b) in [(a.0, b.0), (a.1, b.1)] {
            assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-5));
        }
    }

    /// A clear, or a let-go (switched off without trails), ends a change of type wherever it is. The next note is
    /// the first one a new Delay hears: its attack at full level, dry and in the echo, on either type.
    #[test]
    fn after_a_clear_or_a_let_go_in_a_change_of_type_a_note_starts_at_full_level() {
        let kills = [(false, false), (true, false), (false, true)]; // Kill Dry before, and after
        for (from, to) in [(TWIN, 2), (2, TWIN), (2, 7)] {
            for n in 0..kills.len() * 2 * 2 * 12 {
                let (kill, let_go, back, at) = (kills[n % 3], n / 3 % 2 == 1, n / 6 % 2 == 1, n / 12);
                let set = |sub| FxBlock::new(sub, if sub == from { [30, 60, 127, 0] } else { [36, 40, 127, 20] });
                let flags = |on| if on { TONE_FLAG_KILL_DRY } else { 0 };
                let mut rig = Rig::new(PLAIN).settle(&set(from));
                rig.tone.flags = flags(kill.0);
                rig.run(&set(from), &sine(9600, 220.0, 0.3));
                rig.tone.flags = flags(kill.1);
                rig.run(&set(to), &sine(at * BLOCK, 220.0, 0.3));
                if let_go {
                    rig.d.idle();
                } else {
                    rig.d.request_clear();
                }
                let (b, on) = if back { (set(from), kill.0) } else { (set(to), kill.1) };
                rig.tone.flags = flags(on);
                let mut new = Rig::new(PLAIN);
                new.tone.flags = flags(on);
                if let_go {
                    new.d.start_with_the_mix_of(&rig.d);
                }
                let x: Vec<f32> = sine(24_000, 331.0, 0.3);
                let (a, w) = (rig.run(&b, &x), new.run(&b, &x));
                let off = a.0.iter().zip(&w.0).chain(a.1.iter().zip(&w.1)).position(|(a, w)| a != w);
                assert_eq!(off, None, "{from} -> {to}, Kill Dry {kill:?}, let go {let_go}, back {back}, after {at} blocks");
            }
        }
    }

    #[test]
    fn a_tail_that_never_dies_fades_out_after_10_seconds_and_leaves_nothing() {
        for sub in 0..=TWIN {
            let b = FxBlock::new(sub, [42, 127, 127, 64]);
            let mut rig = Rig::new(TwinCfg { rate: 45, sat: 38, spacing: 0 });
            for blk in 0..3000 {
                let (l, r) = held_note(blk, 0.4);
                rig.block2(&b, &l, &r);
            }
            rig.input_en = false;
            let (mut ear, mut was) = (Ear::default(), Ear::default());
            let (mut blocks, mut last) = (0, 0.0);
            while rig.d.has_tail() && blocks < 12_000 {
                if blocks == 9500 {
                    ear.forget();
                }
                if blocks == 10_000 {
                    was = ear.clone();
                    ear.forget();
                }
                let (l, r) = rig.block(&b, &[0.0; BLOCK]);
                ear.listen(&l, &r);
                last = rms(&l[36..]) + rms(&r[36..]);
                blocks += 1;
            }
            if blocks < 10_000 {
                assert_ne!(sub, TWIN);
                continue; // it died on its own
            }
            let more = 20.0 * ((ear.peak + 1e-9) / (was.note + 1e-9)).log10();
            println!("type {sub}: {blocks} ms, level {:.3}, treble {more:.1} dB, was {:.1}", was.note, was.click());
            assert!((10_045..10_100).contains(&blocks), "type {sub}: {blocks} ms");
            assert!(last < 1e-3 && (more < was.click() + 6.0 || more < -70.0), "type {sub}: a cut, {more} dB, {last}");
            rig.input_en = true;
            let (l, r) = rig.run(&b, &[0.0; 96_000]);
            assert!(l.iter().chain(&r).all(|v| *v == 0.0), "type {sub}: the old sound comes back");
        }
    }

    #[test]
    fn switched_on_again_while_its_tail_fades_it_comes_back_without_a_click() {
        let b = twin(20, 127, 127, 40);
        let (mut rig, mut ear, mut end) = (Rig::new(PLAIN), Ear::default(), 0.0);
        for blk in 0..12_250 {
            if blk == 11_750 {
                ear.forget();
            }
            rig.input_en = !(2000..12_025).contains(&blk);
            // the guitar itself comes and goes softly, so that only the echoes can click
            let (mut xl, mut xr) = held_note(blk, 0.05);
            for i in 0..BLOCK {
                let at = (blk * BLOCK + i) as f32;
                let g = ((2000.0 * BLOCK as f32 - at) / 4800.0).max((at - 12_025.0 * BLOCK as f32) / 4800.0).clamp(0.0, 1.0);
                xl[i] *= fade_shape(g);
                xr[i] *= fade_shape(g);
            }
            let (l, r) = rig.block2(&b, &xl, &xr);
            ear.listen(&l, &r);
            end = rms(&l);
        }
        assert!(end > 0.01 && ear.click() < -70.0, "{} dB, {end}", ear.click());
    }

    #[test]
    fn never_set_is_the_defaults() {
        let b = twin(20, 60, 100, 60);
        let x = burst(24_000, 0.3);
        let set = TwinCfg { rate: RATE_DEFAULT, sat: SAT_DEFAULT, spacing: 0 };
        assert_eq!(Rig::new(TwinCfg::default()).run(&b, &x), Rig::new(set).run(&b, &x));
        let wild = TwinCfg { spacing: 9, ..set };
        assert_eq!(Rig::new(wild).run(&b, &x), Rig::new(set).run(&b, &x), "a Spacing past the last");
    }

    #[test]
    fn full_feedback_with_loud_chords_stays_in_bounds_holds_no_offset_and_dies_away() {
        for s in 0..SPACINGS.len() as u8 {
            let mut rig = Rig::new(TwinCfg { rate: 64, sat: 127, spacing: s });
            let b = twin(20, 127, 127, 64);
            let (play, all) = (20 * 1000, 80 * 1000);
            let (mut peak, mut mean, mut end) = (0.0f32, 0.0f64, 0.0f32);
            for blk in 0..all {
                let x: Buf = std::array::from_fn(|i| {
                    let k = (blk * BLOCK + i) as f64;
                    let chord: f64 = (0..4).map(|h| 0.24 * (2.0 * PI * (110.0 + 83.0 * h as f64) * k / 48_000.0).sin()).sum();
                    if blk < play { (chord + 0.02) as f32 } else { 0.0 }
                });
                for v in rig.block(&b, &x).0 {
                    assert!(v.is_finite());
                    peak = peak.max(v.abs());
                    if (play - 1000..play).contains(&blk) {
                        mean += v as f64 / 48_000.0;
                    }
                    if blk >= all - 1000 {
                        end = end.max(v.abs());
                    }
                }
            }
            assert!(peak < 2.0, "{peak}");
            assert!(mean.abs() < 0.03 * peak as f64, "offset {mean} of {peak}");
            assert!(end < 0.01, "it dies away: {end}");
        }
    }

    #[test]
    fn behind_a_turned_down_volume_it_does_the_same_only_quieter() {
        let set = TwinCfg { rate: 64, sat: 90, spacing: 0 };
        let b = twin(20, 110, 127, 40);
        let mut x = sine(48_000, 196.0, 0.6);
        x.resize(96_000, 0.0);
        let (loud, _) = Rig::new(set).run(&b, &x);
        let mut rig = Rig::new(set);
        rig.lvl = 0.1;
        for v in &mut x {
            *v *= 0.1;
        }
        let (quiet, _) = rig.run(&b, &x);
        let worst = loud.iter().zip(&quiet).map(|(a, q)| (q * 10.0 - a).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "{worst}");
    }

    /// The loudest thing over 5 kHz in the echoes of a held note while `v(step)` sets one setting,
    /// and the loudest of all.
    fn treble(set: fn(&mut TwinCfg, &mut FxBlock, u8), v: &dyn Fn(usize) -> u8) -> (f64, f64) {
        const SETTLE: usize = 1000;
        const STEP: usize = 100; // 100 ms: what a pedal sends slowly
        const STEPS: usize = 52;
        let mut cfg = TwinCfg { rate: 45, sat: 20, spacing: 0 };
        let mut b = twin(20, 50, 127, 40);
        let mut rig = Rig::new(cfg);
        let a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48_000.0);
        let (mut z, mut x1) = ([0.0f64; 6], [0.0f64; 6]);
        let (mut high, mut note) = (0.0f64, 0.0f64);
        for blk in 0..SETTLE + (STEPS + 4) * STEP {
            let at = (blk.saturating_sub(SETTLE) / STEP).min(STEPS - 1);
            set(&mut cfg, &mut b, v(at));
            rig.d.set_twin(&cfg);
            let x: Buf = std::array::from_fn(|i| (0.05 * (2.0 * PI * 227.0 * (blk * BLOCK + i) as f64 / 48_000.0).sin()) as f32);
            for l in rig.block(&b, &x).0 {
                let mut w = l as f64;
                for p in 0..6 {
                    let y = a * (z[p] + w - x1[p]);
                    (x1[p], z[p], w) = (w, y, y);
                }
                if blk > SETTLE / 2 {
                    high = high.max(w.abs());
                    note = note.max((l as f64).abs());
                }
            }
        }
        (high, note)
    }

    #[test]
    fn moving_a_setting_while_a_note_is_held_makes_no_click() {
        type Set = fn(&mut TwinCfg, &mut FxBlock, u8);
        // up and down again, or for a list: one after the other
        let sweeps: [(&str, Set, bool, usize, usize); 5] = [
            ("Mod Rate", |c, _, v| c.rate = v, false, 1, 127),
            ("Saturation", |c, _, v| c.sat = v, false, 1, 127),
            ("Spacing", |c, _, v| c.spacing = v, true, 0, 3),
            ("Mod Depth", |_, b, v| b.p[3] = v, false, 0, 127),
            ("Time", |_, b, v| b.p[0] = v, false, 5, 60),
        ];
        for (name, set, list, from, to) in sweeps {
            let every = if list { 1 } else { (to - from) / 3 };
            let still = (from..=to).step_by(every).map(|v| treble(set, &|_| v as u8).0).fold(0.0, f64::max);
            let (moved, note) = treble(set, &|at| {
                let up = if at < 26 { at } else { 51 - at };
                (if list { at % (to + 1) } else { from + (to - from) * up / 25 }) as u8
            });
            let (over, level) = (20.0 * (moved / (still + 1e-9)).log10(), 20.0 * (moved / note).log10());
            assert!(over < 6.0 || level < -60.0, "{name} clicks: {over} dB over held still, {level} dB against the note");
        }
    }

    #[test]
    fn mix_0_is_dry_and_kill_dry_trails_ducking_and_the_wet_cuts_work_as_in_every_delay() {
        let x = sine(48_000, 220.0, 0.3);
        let mut b = twin(20, 60, 0, 60);
        assert_eq!(rms(&Rig::new(PLAIN).run(&b, &x).0), 0.0, "Mix 0");

        let mut rig = Rig::new(PLAIN);
        rig.tone.flags |= TONE_FLAG_KILL_DRY;
        let (l, _) = rig.run(&b, &x);
        assert!(l.iter().zip(&x).all(|(w, x)| w + x == 0.0), "Kill Dry with Mix 0 is silence");

        b.p[2] = 127;
        let mut rig = Rig::new(PLAIN);
        let loud = rms(&rig.run(&b, &x).0[24_000..]);
        assert!(rig.d.has_tail(), "rings");
        rig.input_en = false;
        let (mut blocks, mut heard) = (0, 0.0f32);
        while rig.d.has_tail() && blocks < 30_000 {
            let (l, _) = rig.block(&b, &[0.0; BLOCK]);
            if blocks < 250 {
                heard = heard.max(l[0].abs());
            }
            blocks += 1;
        }
        assert!(heard > 0.0 && (250..12_000).contains(&blocks), "the tail ends after {blocks} ms");

        let mut rig = Rig::new(PLAIN);
        rig.tone.dly_duck_cc = 127;
        let ducked = rms(&rig.run(&b, &x).0[24_000..]);
        assert!(ducked < 0.4 * loud, "ducks: {ducked} of {loud}");

        // on both echoes: 110 Hz against a 1 kHz low cut, 8 kHz against an 800 Hz high cut
        for (hz, lo, hi) in [(110.0, 127, 127), (8000.0, 0, 0)] {
            let x = sine(48_000, hz, 0.1);
            let open = rms(&Rig::new(PLAIN).run(&b, &x).0[24_000..]);
            let mut rig = Rig::new(PLAIN);
            (rig.tone.dly_lo_cc, rig.tone.dly_hi_cc) = (lo, hi);
            let cut = rms(&rig.run(&b, &x).0[24_000..]);
            assert!(cut < 0.2 * open, "{hz} Hz: {cut} of {open}");
        }
    }

    #[test]
    fn a_synced_time_below_the_knobs_range_plays_the_shortest() {
        let b = twin(0, 60, 127, 127);
        let x = burst(9600, 0.3);
        let mut rig = Rig::new(TwinCfg { spacing: 2, ..PLAIN });
        rig.d.set_time_override_ms(Some(1.0));
        assert_eq!(rig.run(&b, &x), Rig::new(TwinCfg { spacing: 2, ..PLAIN }).run(&b, &x));
    }

    #[test]
    fn it_starts_clean_after_a_reset_a_clear_and_another_type() {
        let b = twin(20, 100, 127, 60);
        let silent = |rig: &mut Rig| {
            let (l, r) = rig.run(&b, &[0.0; 24_000]);
            assert!(l.iter().chain(&r).all(|v| *v == 0.0));
        };
        let mut rig = Rig::new(TwinCfg { spacing: 1, ..PLAIN });
        rig.run(&b, &sine(24_000, 220.0, 0.3));
        rig.d.reset();
        assert!(!rig.d.has_tail());
        silent(&mut rig);
        rig.run(&b, &sine(24_000, 220.0, 0.3));
        rig.d.request_clear();
        silent(&mut rig);
        rig.run(&b, &sine(24_000, 220.0, 0.3));
        rig.run(&FxBlock::new(2, [60, 0, 127, 64]), &[0.0; 960]);
        rig.d.request_clear();
        silent(&mut rig);
    }
}
