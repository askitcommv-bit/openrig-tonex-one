//! Figure-of-eight reverb tank for Reverb models 5 (Studio Plate) and 6 (Cloud): firmware
//! `fx_plate.c` (fw v1.3.53), arithmetic for arithmetic.
//!
//! Built from the block diagram and delay table in Jon Dattorro, "Effect Design, Part 1:
//! Reverberator and Other Filters", J. Audio Eng. Soc. 45(9), 1997: a bandwidth filter and four
//! input diffusers feed a tank of two cross-coupled halves (modulated allpass, delay, damping,
//! decay, allpass, delay); fourteen taps inside the tank make the stereo output.
//!
//! The tank runs at 24 kHz (the mean of each input pair in, linear interpolation out); its largest
//! size is 0.82 of the paper's. Studio Plate uses 0.72 of that with the paper's light modulation;
//! Cloud uses all of it, with deep slow modulation, stronger diffusion, a darker input and decay
//! up to near-infinite. [`crate::dsp::reverb`] owns the knobs' mix, width, cuts and tail tracking.

use crate::math::{fxs_ld, fxs_st, lfo_sin_approx, Fxs};

/// Half-float samples the tank needs (`PLATE_MEM_SAMPLES`).
pub const PLATE_MEM_SAMPLES: usize = 15_100;

/// Paper length (29,761 Hz) to samples at full size.
const K_TANK: f32 = 0.661268;
/// Ring room past a modulated allpass's base length.
const MODX: u16 = 40;

// Full-size ring lengths at 24 kHz, in layout order.
const L_IN: [u16; 4] = [115, 86, 306, 223];
const L_AP1: u16 = 444;
const L_D1: u16 = 2945;
const L_AP2: u16 = 1190;
const L_D2: u16 = 2460;
const L_AP3: u16 = 600;
const L_D3: u16 = 2789;
const L_AP4: u16 = 1756;
const L_D4: u16 = 2092;
const FULL: [u16; 12] =
    [L_IN[0], L_IN[1], L_IN[2], L_IN[3], L_AP1 + MODX, L_D1, L_AP2, L_D2, L_AP3 + MODX, L_D3, L_AP4, L_D4];
const _: () = {
    let mut n = 0usize;
    let mut i = 0;
    while i < 12 {
        n += FULL[i] as usize;
        i += 1;
    }
    assert!(n <= PLATE_MEM_SAMPLES);
};

/// The paper's output taps (29,761 Hz samples). Left: D3, D3, AP4, D4, D1, AP2, D2;
/// right: D1, D1, AP2, D2, D3, AP4, D4.
const TAP_L: [u16; 7] = [266, 2974, 1913, 1996, 1990, 187, 1066];
const TAP_R: [u16; 7] = [353, 3627, 1228, 2673, 2111, 335, 121];

/// One ring in the tank's memory (`plate_line_t`).
#[derive(Clone, Copy, Default)]
struct Line {
    off: u16,
    len: u16,
    idx: u16,
}

impl Line {
    #[inline(always)]
    fn adv(&mut self) {
        self.idx += 1;
        if self.idx >= self.len {
            self.idx = 0;
        }
    }

    /// The sample written `len` steps ago; stores `x`.
    #[inline(always)]
    fn delay(&mut self, m: &mut [Fxs], x: f32) -> f32 {
        let p = (self.off + self.idx) as usize;
        let y = fxs_ld(m[p]);
        m[p] = fxs_st(x);
        self.adv();
        y
    }

    /// Allpass: w = x + g·buf, y = buf − g·w.
    #[inline(always)]
    fn allpass(&mut self, m: &mut [Fxs], x: f32, g: f32) -> f32 {
        let p = (self.off + self.idx) as usize;
        let b = fxs_ld(m[p]);
        let w = x + g * b;
        m[p] = fxs_st(w);
        self.adv();
        b - g * w
    }

    /// Allpass whose delay `d` (1 < d < len) moves: linear interpolation between ring samples.
    #[inline(always)]
    fn allpass_mod(&mut self, m: &mut [Fxs], x: f32, g: f32, d: f32) -> f32 {
        let di = d as u32;
        let fr = d - di as f32;
        let (len, idx, off) = (self.len as u32, self.idx as u32, self.off as usize);
        let r0 = if idx >= di { idx - di } else { idx + len - di };
        let r1 = if r0 == 0 { len - 1 } else { r0 - 1 };
        let b = fxs_ld(m[off + r0 as usize]) * (1.0 - fr) + fxs_ld(m[off + r1 as usize]) * fr;
        let w = x + g * b;
        m[off + idx as usize] = fxs_st(w);
        self.adv();
        b - g * w
    }

    /// The sample written `d` steps ago (1 <= d < len).
    #[inline(always)]
    fn tap(&self, m: &[Fxs], d: u16) -> f32 {
        let p = if self.idx >= d { self.idx - d } else { self.idx + self.len - d };
        fxs_ld(m[(self.off + p) as usize])
    }
}

fn pl_len(full: u16, size: f32) -> u16 {
    let n = (full as f32 * size + 0.5) as u32;
    if n < 2 { 2 } else { n as u16 }
}

/// Layout: Studio Plate or Cloud.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum PlateMode {
    /// Not laid out yet (`mode == 0`).
    #[default]
    None,
    Plate,
    Cloud,
}

/// The tank's state (`plate_t`); its samples live in [`Plate::mem`].
#[derive(Clone, Copy, Default)]
struct State {
    in_ap: [Line; 4],
    ap1: Line,
    d1: Line,
    ap2: Line,
    d2: Line,
    ap3: Line,
    d3: Line,
    ap4: Line,
    d4: Line,
    tap_l: [u16; 7],
    tap_r: [u16; 7],
    mod_base1: f32,
    mod_base3: f32,
    mod_exc: f32,
    lfo1: u32,
    lfo3: u32,
    lfo1_inc: u32,
    lfo3_inc: u32,
    in_g1: f32,
    in_g2: f32,
    bw: f32,
    dec_lo: f32,
    dec_span: f32,
    damp_lo: f32,
    out_g: f32,
    bw_lp: f32,
    damp_l: f32,
    damp_r: f32,
    tail_l: f32,
    tail_r: f32,
    prev_l: f32,
    prev_r: f32,
    mode: PlateMode,
}

/// One figure-of-eight tank with its own memory (~30 KB).
pub struct Plate {
    mem: Vec<Fxs>,
    s: State,
}

impl Default for Plate {
    fn default() -> Self {
        Self::new()
    }
}

impl Plate {
    pub fn new() -> Self {
        Self { mem: vec![Fxs::ZERO; PLATE_MEM_SAMPLES], s: State::default() }
    }

    /// The layout the tank has (None until the first block).
    pub fn mode(&self) -> PlateMode {
        self.s.mode
    }

    /// Silent and not laid out (`rev_clear_inst`).
    pub fn reset(&mut self) {
        self.mem.fill(Fxs::ZERO);
        self.s = State::default();
    }

    /// Lays the tank out for `mode` with silent memory (`memset` + `plate_setup`).
    fn setup(&mut self, mode: PlateMode) {
        self.mem.fill(Fxs::ZERO);
        let cloud = mode == PlateMode::Cloud;
        let size = if cloud { 1.0 } else { 0.72 };
        let s = &mut self.s;
        let mut off = 0u16;
        for (i, full) in FULL.iter().enumerate() {
            // the input diffusers keep their length; the tank scales with the size
            let len = if i < 4 { *full } else { pl_len(*full, size) };
            let line = Line { off, len, idx: 0 };
            match i {
                0..=3 => s.in_ap[i] = line,
                4 => s.ap1 = line,
                5 => s.d1 = line,
                6 => s.ap2 = line,
                7 => s.d2 = line,
                8 => s.ap3 = line,
                9 => s.d3 = line,
                10 => s.ap4 = line,
                _ => s.d4 = line,
            }
            off += full;
        }
        // modulated allpasses: their base delay, with MODX of room around it at any size
        s.ap1.len = pl_len(L_AP1, size) + MODX;
        s.ap3.len = pl_len(L_AP3, size) + MODX;
        s.mod_base1 = pl_len(L_AP1, size) as f32 + 0.5 * MODX as f32;
        s.mod_base3 = pl_len(L_AP3, size) as f32 + 0.5 * MODX as f32;
        for i in 0..7 {
            s.tap_l[i] = pl_len(TAP_L[i], K_TANK * size);
            s.tap_r[i] = pl_len(TAP_R[i], K_TANK * size);
        }
        if cloud {
            s.mod_exc = 17.0; // ±0.7 ms: a slow, wide swirl
            s.lfo1_inc = 55_477; // 0.31 Hz
            s.lfo3_inc = 76_951; // 0.43 Hz
            s.in_g1 = 0.82; // thicker diffusion: no early echoes, just wash
            s.in_g2 = 0.72;
            s.bw = 0.45; // darker input
            s.dec_lo = 0.62; // 0.62 .. 0.985
            s.dec_span = 0.365;
            s.damp_lo = 0.12;
            s.out_g = 12.0;
        } else {
            s.mod_exc = 6.0; // the paper's ~0.5 ms excursion
            s.lfo1_inc = 178_957; // 1.0 Hz
            s.lfo3_inc = 166_430; // 0.93 Hz
            s.in_g1 = 0.75;
            s.in_g2 = 0.625;
            s.bw = 0.80;
            s.dec_lo = 0.25; // 0.25 .. 0.93
            s.dec_span = 0.68;
            s.damp_lo = 0.0005;
            s.out_g = 11.0;
        }
        s.lfo1 = 0;
        s.lfo3 = 0x4000_0000;
        s.bw_lp = 0.0;
        s.damp_l = 0.0;
        s.damp_r = 0.0;
        s.tail_l = 0.0;
        s.tail_r = 0.0;
        s.prev_l = 0.0;
        s.prev_r = 0.0;
        s.mode = mode;
    }

    /// One 48-sample block (`plate_block`): mono in at 48 kHz, stereo wet out (before mix and
    /// width). `decay` and `damping` are the knob positions, 0..1. A new `mode` lays the tank out
    /// again, silent.
    pub fn block(&mut self, mode: PlateMode, input: &[f32; 48], out_l: &mut [f32; 48], out_r: &mut [f32; 48], decay: f32, damping: f32) {
        if self.s.mode != mode {
            self.setup(mode);
        }
        let m = &mut self.mem[..];
        let s = &mut self.s;
        let dec = s.dec_lo + decay * s.dec_span;
        let damp = s.damp_lo + damping * 0.62;
        let dd2 = (dec + 0.15).clamp(0.25, 0.5);
        let (g1, g2, bw, exc) = (s.in_g1, s.in_g2, s.bw, s.mod_exc);
        let (mut bw_lp, mut dl, mut dr) = (s.bw_lp, s.damp_l, s.damp_r);
        let (mut tl, mut tr, mut pl, mut pr) = (s.tail_l, s.tail_r, s.prev_l, s.prev_r);
        let (mut lfo1, mut lfo3) = (s.lfo1, s.lfo3);

        for j in 0..24 {
            // in at half rate: the mean of each pair, then the bandwidth filter
            let mut x = 0.5 * (input[2 * j] + input[2 * j + 1]);
            bw_lp += bw * (x - bw_lp);
            x = s.in_ap[0].allpass(m, bw_lp, g1);
            x = s.in_ap[1].allpass(m, x, g1);
            x = s.in_ap[2].allpass(m, x, g2);
            x = s.in_ap[3].allpass(m, x, g2);

            // the tank: each half takes the input plus the other half's tail
            let mut a = x + dec * tr;
            let mut b = x + dec * tl;
            a = s.ap1.allpass_mod(m, a, -0.70, s.mod_base1 + exc * lfo_sin_approx(lfo1));
            b = s.ap3.allpass_mod(m, b, -0.70, s.mod_base3 + exc * lfo_sin_approx(lfo3));
            lfo1 = lfo1.wrapping_add(s.lfo1_inc);
            lfo3 = lfo3.wrapping_add(s.lfo3_inc);
            a = s.d1.delay(m, a);
            b = s.d3.delay(m, b);
            dl += (1.0 - damp) * (a - dl);
            dr += (1.0 - damp) * (b - dr);
            a = s.ap2.allpass(m, dl * dec, dd2);
            b = s.ap4.allpass(m, dr * dec, dd2);
            tl = s.d2.delay(m, a);
            tr = s.d4.delay(m, b);

            // the paper's output taps
            let (tlp, trp) = (&s.tap_l, &s.tap_r);
            let mut yl = s.d3.tap(m, tlp[0]) + s.d3.tap(m, tlp[1]) - s.ap4.tap(m, tlp[2]) + s.d4.tap(m, tlp[3])
                - s.d1.tap(m, tlp[4])
                - s.ap2.tap(m, tlp[5])
                - s.d2.tap(m, tlp[6]);
            let mut yr = s.d1.tap(m, trp[0]) + s.d1.tap(m, trp[1]) - s.ap2.tap(m, trp[2]) + s.d2.tap(m, trp[3])
                - s.d3.tap(m, trp[4])
                - s.ap4.tap(m, trp[5])
                - s.d4.tap(m, trp[6]);
            // the paper's 0.6 per tap, and the gain that puts it level with the classic types
            yl *= 0.6 * s.out_g;
            yr *= 0.6 * s.out_g;

            // back to 48 kHz: halfway, then the new sample
            out_l[2 * j] = 0.5 * (pl + yl);
            out_r[2 * j] = 0.5 * (pr + yr);
            out_l[2 * j + 1] = yl;
            out_r[2 * j + 1] = yr;
            pl = yl;
            pr = yr;
        }
        s.bw_lp = bw_lp;
        s.damp_l = dl;
        s.damp_r = dr;
        s.tail_l = tl;
        s.tail_r = tr;
        s.prev_l = pl;
        s.prev_r = pr;
        s.lfo1 = lfo1;
        s.lfo3 = lfo3;
    }
}
