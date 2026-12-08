//! Acoustic Sim family (firmware `acoustic.c`): electric guitar to acoustic body, plus the
//! 12-string course generator.
//!
//! Voices (sub-model; 6 and 7 play as 0): 0 Dreadnought, 1 Jumbo, 2 Parlor, 3 Nylon,
//! 4 12-String Dread, 5 12-String Jumbo.
//! Knobs: p0 Body (dry electric 0 .. full acoustic body 127, smoothstep), p1 Tone (64 = centre,
//! tilts the voice's bands dark/bright), p2 Piezo (on 12-string voices: the 12-string course level),
//! p3 Level (-12 .. +12 dB, 64 = 0 dB).
//!
//! Stages: pick-attack transient shaper, 8-band de-pickup + modal body EQ, 3-tap wood
//! micro-chamber, and on voices 4/5 a SOLA +1 octave low course with a paired unison upper course.
//!
//! The firmware keeps one set of chamber / octave / unison buffers shared by every Acoustic slot;
//! here every [`Acoustic`] owns its own.
// Firmware constants are kept digit for digit and its clamps / loops in C shape (bit-exact parity).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp, clippy::needless_range_loop)]

use crate::block::{BlockCtx, FxBlock};
use crate::dsp::pitch::PitchVoice;
use crate::math::{db_to_lin_approx, f_abs, fast_exp2, Buf};

const BANDS: usize = 8;
const VOICES: usize = 6;

const WOOD_LEN: usize = 256;
const WOOD_MASK: u32 = WOOD_LEN as u32 - 1;
const OCT_BUF_LEN: usize = 2048;
const OCT_BUF_MASK: u32 = OCT_BUF_LEN as u32 - 1;
const UNI_BUF_LEN: usize = 1024;
const UNI_BUF_MASK: u32 = UNI_BUF_LEN as u32 - 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Peak,
    Hpf,
    Lpf,
    HShelf,
}

/// One band: corner, Q, gain at Tone 64 / Piezo 0, dB added at Tone 127, dB added at Piezo 127.
#[derive(Clone, Copy)]
struct BandDef {
    hz: f32,
    q: f32,
    db: f32,
    tone: f32,
    piezo: f32,
    kind: Kind,
}

const fn bd(hz: f32, q: f32, db: f32, tone: f32, piezo: f32, kind: Kind) -> BandDef {
    BandDef { hz, q, db, tone, piezo, kind }
}

use Kind::{HShelf, Hpf, Lpf, Peak};

// Bands: 0 sub HPF, 1 de-pickup mid cut, 2 de-pickup coil dip, 3 body air (A0), 4 body top (T1),
// 5 bridge / string, 6 de-pickup air shelf (LPF on Nylon), 7 sparkle / piezo.
const VOICE: [[BandDef; BANDS]; VOICES] = [
    [
        // 0 Dreadnought
        bd(95.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(480.0, 0.65, -11.5, 2.0, 0.0, Peak),
        bd(2250.0, 1.80, -5.5, 1.5, 0.0, Peak),
        bd(102.0, 2.70, 11.5, -6.5, 0.0, Peak),
        bd(200.0, 3.00, 8.5, -3.5, 0.0, Peak),
        bd(3400.0, 1.35, 7.5, 5.5, 2.5, Peak),
        bd(6000.0, 0.70, 5.5, 4.5, 9.5, HShelf),
        bd(9400.0, 1.10, 2.5, 2.5, 4.5, Peak),
    ],
    [
        // 1 Jumbo
        bd(72.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(410.0, 0.62, -10.5, 2.0, 0.0, Peak),
        bd(2150.0, 1.70, -5.0, 1.5, 0.0, Peak),
        bd(84.0, 2.30, 13.0, -7.0, 0.0, Peak),
        bd(168.0, 2.70, 9.5, -3.5, 0.0, Peak),
        bd(2900.0, 1.20, 6.5, 5.0, 2.0, Peak),
        bd(5400.0, 0.70, 4.5, 4.0, 8.5, HShelf),
        bd(8800.0, 1.00, 2.0, 2.0, 4.0, Peak),
    ],
    [
        // 2 Parlor
        bd(125.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(680.0, 0.72, -9.5, 1.5, 0.0, Peak),
        bd(2450.0, 1.85, -4.5, 1.0, 0.0, Peak),
        bd(195.0, 2.90, 11.0, -5.0, 0.0, Peak),
        bd(385.0, 2.50, 6.0, -2.0, 0.0, Peak),
        bd(3700.0, 1.30, 8.0, 5.5, 2.5, Peak),
        bd(6400.0, 0.70, 5.0, 4.0, 7.5, HShelf),
        bd(9800.0, 1.10, 2.0, 2.0, 3.5, Peak),
    ],
    [
        // 3 Nylon
        bd(88.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(580.0, 0.75, -8.5, 1.0, 0.0, Peak),
        bd(2300.0, 1.60, -6.5, 1.0, 0.0, Peak),
        bd(132.0, 2.00, 10.5, -4.5, 0.0, Peak),
        bd(268.0, 2.20, 6.5, -2.0, 0.0, Peak),
        bd(1550.0, 0.95, 4.5, 3.5, 1.5, Peak),
        bd(4600.0, 0.707, 0.0, 0.0, 0.0, Lpf),
        bd(3200.0, 1.00, 0.0, 2.5, 3.0, Peak),
    ],
    [
        // 4 12-String Dread
        bd(102.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(490.0, 0.65, -12.0, 2.0, 0.0, Peak),
        bd(2250.0, 1.85, -6.0, 1.5, 0.0, Peak),
        bd(104.0, 2.60, 10.0, -6.0, 0.0, Peak),
        bd(205.0, 2.90, 7.5, -3.0, 0.0, Peak),
        bd(3600.0, 1.35, 8.0, 5.5, 2.0, Peak),
        bd(6200.0, 0.70, 6.5, 4.5, 5.0, HShelf),
        bd(9800.0, 1.05, 3.5, 2.5, 3.0, Peak),
    ],
    [
        // 5 12-String Jumbo
        bd(78.0, 0.707, 0.0, 0.0, 0.0, Hpf),
        bd(420.0, 0.62, -11.5, 2.0, 0.0, Peak),
        bd(2150.0, 1.75, -5.5, 1.5, 0.0, Peak),
        bd(86.0, 2.30, 11.5, -6.5, 0.0, Peak),
        bd(172.0, 2.70, 8.5, -3.0, 0.0, Peak),
        bd(3200.0, 1.25, 7.0, 5.0, 2.0, Peak),
        bd(5800.0, 0.70, 5.5, 4.0, 4.5, HShelf),
        bd(9200.0, 1.00, 3.0, 2.0, 3.0, Peak),
    ],
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Bq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

/// sin / cos for w in [0, pi] (Taylor, firmware `sin_cos_pos`).
fn sin_cos_pos(w: f32) -> (f32, f32) {
    let k_pi = 3.141_592_65f32;
    let k_half_pi = 1.570_796_33f32;
    let mut sign_c = 1.0f32;
    let mut x = w;
    if x > k_half_pi {
        x = k_pi - x;
        sign_c = -1.0;
    }
    let x2 = x * x;
    let s = x * (1.0 + x2 * (-0.166_666_67 + x2 * (0.008_333_33 - x2 * 0.000_198_41)));
    let c = sign_c * (1.0 + x2 * (-0.5 + x2 * (0.041_666_67 + x2 * (-0.001_388_89 + x2 * 0.000_024_80))));
    (s, c)
}

fn design_one(def: &BandDef, db: f32) -> Bq {
    let mut f0 = def.hz;
    if f0 < 40.0 {
        f0 = 40.0;
    }
    if f0 > 16_000.0 {
        f0 = 16_000.0;
    }
    let mut q = def.q;
    if q < 0.5 {
        q = 0.5;
    }
    if q > 8.0 {
        q = 8.0;
    }

    if def.kind == Peak && f_abs(db) < 0.15 {
        return Bq { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };
    }

    let w0 = (6.283_185_3f32 / 48_000.0) * f0;
    let (s, c) = sin_cos_pos(w0);
    let alpha = s / (2.0 * q);
    let (b0, b1, b2, a0, a1, a2);

    match def.kind {
        Hpf => {
            let k = 1.0 + c;
            b0 = 0.5 * k;
            b1 = -k;
            b2 = 0.5 * k;
            a0 = 1.0 + alpha;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha;
        }
        Lpf => {
            let k = 1.0 - c;
            b0 = 0.5 * k;
            b1 = k;
            b2 = 0.5 * k;
            a0 = 1.0 + alpha;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha;
        }
        HShelf => {
            let a = fast_exp2(db * 0.083_048_2);
            let beta = 2.0 * fast_exp2(db * 0.041_524_1) * alpha;
            b0 = a * ((a + 1.0) + (a - 1.0) * c + beta);
            b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * c);
            b2 = a * ((a + 1.0) + (a - 1.0) * c - beta);
            a0 = (a + 1.0) - (a - 1.0) * c + beta;
            a1 = 2.0 * ((a - 1.0) - (a + 1.0) * c);
            a2 = (a + 1.0) - (a - 1.0) * c - beta;
        }
        Peak => {
            let a = fast_exp2(db * 0.083_048_2);
            b0 = 1.0 + alpha * a;
            b1 = -2.0 * c;
            b2 = 1.0 - alpha * a;
            a0 = 1.0 + alpha / a;
            a1 = -2.0 * c;
            a2 = 1.0 - alpha / a;
        }
    }

    let inv = 1.0 / a0;
    Bq { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv }
}

#[inline(always)]
fn tick(b: &Bq, z: &mut [f32; 2], x: f32) -> f32 {
    let y = b.b0 * x + z[0];
    z[0] = b.b1 * x - b.a1 * y + z[1];
    z[1] = b.b2 * x - b.a2 * y;
    y
}

#[inline(always)]
fn ac_to_q15(mut x: f32) -> i16 {
    if x > 0.9999 {
        x = 0.9999;
    }
    if x < -0.9999 {
        x = -0.9999;
    }
    (x * 32_767.0) as i16
}

#[inline(always)]
fn ac_read_q15(buf: &[i16], mask: u32, wr: u32, delay: f32) -> f32 {
    let id = delay as i32;
    let fr = delay - id as f32;
    let p0 = wr.wrapping_sub(id as u32) & mask;
    let p1 = p0.wrapping_sub(1) & mask;
    let s0 = buf[p0 as usize] as f32;
    let s1 = buf[p1 as usize] as f32;
    (s0 + fr * (s1 - s0)) * (1.0 / 32_768.0)
}

#[inline(always)]
fn ac_sin_lfo(ph: f32) -> f32 {
    let x = 2.0 * ph - 1.0;
    4.0 * x * (1.0 - f_abs(x))
}

#[inline(always)]
fn ac_soft_limit(x: f32) -> f32 {
    let a = f_abs(x);
    if a <= 0.90 {
        return x;
    }
    let excess = a - 0.90;
    let y = 0.90 + excess / (1.0 + 4.0 * excess);
    if x < 0.0 {
        -y
    } else {
        y
    }
}

/// One Acoustic Sim block: the firmware's per-slot state (`acoustic_slot_t`) plus its own copy of
/// the buffers the firmware shares between slots (`acoustic_shared_t`).
#[derive(Clone, Debug)]
pub struct Acoustic {
    bq: [Bq; BANDS],
    z: [[[f32; 2]; BANDS]; 2],
    env_fast: f32,
    env_slow: f32,
    snap_lp: f32,
    wood_lp: [f32; 3],
    split_lp1: f32,
    oct_lp: f32,
    oct_hp_x: f32,
    oct_hp_y: f32,
    oct_air_lp: f32,
    uni_hp_x: f32,
    uni_hp_y: f32,
    designed: bool,
    voice: u8,
    tone: u8,
    piezo: u8,
    // firmware acoustic_shared_t
    wood_buf: Box<[[f32; WOOD_LEN]; 3]>,
    oct_buf: Box<[i16]>,
    uni_buf: Box<[i16]>,
    wood_wr: u32,
    oct_wr: u32,
    uni_wr: u32,
    oct_v: PitchVoice,
    lfo_ph1: f32,
    lfo_ph2: f32,
}

impl Default for Acoustic {
    fn default() -> Self {
        Self::new()
    }
}

impl Acoustic {
    pub fn new() -> Self {
        let mut a = Self {
            bq: [Bq::default(); BANDS],
            z: [[[0.0; 2]; BANDS]; 2],
            env_fast: 0.0,
            env_slow: 0.0,
            snap_lp: 0.0,
            wood_lp: [0.0; 3],
            split_lp1: 0.0,
            oct_lp: 0.0,
            oct_hp_x: 0.0,
            oct_hp_y: 0.0,
            oct_air_lp: 0.0,
            uni_hp_x: 0.0,
            uni_hp_y: 0.0,
            designed: false,
            voice: 0,
            tone: 0,
            piezo: 0,
            wood_buf: Box::new([[0.0; WOOD_LEN]; 3]),
            oct_buf: vec![0i16; OCT_BUF_LEN].into_boxed_slice(),
            uni_buf: vec![0i16; UNI_BUF_LEN].into_boxed_slice(),
            wood_wr: 0,
            oct_wr: 0,
            uni_wr: 0,
            oct_v: PitchVoice::new(),
            lfo_ph1: 0.0,
            lfo_ph2: 0.25,
        };
        a.reset();
        a
    }

    /// Firmware `acoustic_reset_slot` (category change, preset switch) with the shared buffers
    /// cleared as the firmware does when it hands them to a slot.
    pub fn reset(&mut self) {
        self.bq = [Bq::default(); BANDS];
        self.z = [[[0.0; 2]; BANDS]; 2];
        self.env_fast = 0.0;
        self.env_slow = 0.0;
        self.snap_lp = 0.0;
        self.wood_lp = [0.0; 3];
        self.split_lp1 = 0.0;
        self.oct_lp = 0.0;
        self.oct_hp_x = 0.0;
        self.oct_hp_y = 0.0;
        self.oct_air_lp = 0.0;
        self.uni_hp_x = 0.0;
        self.uni_hp_y = 0.0;
        self.designed = false;
        self.voice = 0;
        self.tone = 0;
        self.piezo = 0;
        for w in self.wood_buf.iter_mut() {
            w.fill(0.0);
        }
        self.oct_buf.fill(0);
        self.uni_buf.fill(0);
        self.wood_wr = 0;
        self.oct_wr = 0;
        self.uni_wr = 0;
        self.oct_v = PitchVoice::new();
        self.lfo_ph1 = 0.0;
        self.lfo_ph2 = 0.25; // quadrature right-channel LFO
    }

    fn design(&mut self, voice: u8, tone: u8, piezo: u8) {
        let t = (tone as f32 - 64.0) / 63.0;
        let z = piezo as f32 * (1.0 / 127.0);
        let def = &VOICE[voice as usize];
        for i in 0..BANDS {
            let mut db = def[i].db + def[i].tone * t + def[i].piezo * z;
            if db > 18.0 {
                db = 18.0;
            }
            if db < -18.0 {
                db = -18.0;
            }
            self.bq[i] = design_one(&def[i], db);
        }
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let mut voice = b.sub & 7;
        if voice as usize >= VOICES {
            voice = 0;
        }
        let tone = b.p[1] & 0x7F;
        let piezo = b.p[2] & 0x7F;
        let is_12str = voice >= 4;
        let is_nylon = voice == 3;

        if !self.designed || self.voice != voice || self.tone != tone || self.piezo != piezo {
            if self.designed && self.voice != voice {
                self.z = [[[0.0; 2]; BANDS]; 2];
                self.wood_lp = [0.0; 3];
                self.split_lp1 = 0.0;
                self.oct_lp = 0.0;
                self.oct_hp_x = 0.0;
                self.oct_hp_y = 0.0;
                self.oct_air_lp = 0.0;
                self.uni_hp_x = 0.0;
                self.uni_hp_y = 0.0;
                self.oct_v.inited = false;
            }
            self.design(voice, tone, piezo);
            self.voice = voice;
            self.tone = tone;
            self.piezo = piezo;
            self.designed = true;
        }

        let t = (b.p[0] & 0x7F) as f32 * (1.0 / 127.0);
        let mix = t * t * (3.0 - 2.0 * t);
        let dry = 1.0 - mix;
        let z = piezo as f32 * (1.0 / 127.0);

        let mut lvl = 1.0f32;
        let lv = b.p[3] & 0x7F;
        if lv != 64 {
            let db = if lv < 64 {
                (lv as i32 - 64) as f32 * (12.0 / 64.0)
            } else {
                (lv as i32 - 64) as f32 * (12.0 / 63.0)
            };
            lvl = db_to_lin_approx(db);
        }
        let wet_g = mix * lvl;
        let dry_g = dry * lvl;

        let snap_amt = if is_nylon { 0.12 + 0.14 * z } else { 0.28 + 0.34 * z };

        let d0: u32 = if is_nylon { 83 } else { 79 };
        let d1: u32 = if voice == 1 || voice == 5 { 149 } else if voice == 2 { 113 } else { 137 };
        let d2: u32 = if voice == 1 || voice == 5 { 239 } else if voice == 2 { 181 } else { 223 };
        let wood_fb: f32 = if voice == 1 || voice == 5 { 0.31 } else if is_nylon { 0.24 } else { 0.28 };
        let wood_mix = 0.16f32;
        let wood_lpc: f32 = if is_nylon { 0.16 } else { 0.22 };

        let shimmer = if is_12str { 0.36 + 0.64 * z } else { 0.0 };
        let oct_gain = 0.68 * shimmer;
        let uni_gain = 0.15 * shimmer;

        let mut env_f = self.env_fast;
        let mut env_s = self.env_slow;
        let mut snap_lp = self.snap_lp;
        let [mut wl0, mut wl1, mut wl2] = self.wood_lp;
        let mut sp1 = self.split_lp1;
        let mut olp = self.oct_lp;
        let (mut ohx, mut ohy, mut oair) = (self.oct_hp_x, self.oct_hp_y, self.oct_air_lp);
        let (mut uhx, mut uhy) = (self.uni_hp_x, self.uni_hp_y);

        for i in 0..48 {
            let in_l = l[i];
            let in_r = r[i];
            let mono = 0.5 * (in_l + in_r);

            // 1. Pick-attack transient shaper
            let am = f_abs(mono);
            env_f += (if am > env_f { 0.018 } else { 0.0018 }) * (am - env_f);
            env_s += (if am > env_s { 0.0014 } else { 0.000_35 }) * (am - env_s);
            snap_lp += 0.26 * (mono - snap_lp);
            let mut trans = (env_f - env_s) / (env_s + 0.015);
            if trans < 0.0 {
                trans = 0.0;
            }
            if trans > 1.4 {
                trans = 1.4;
            }
            let snap = (mono - snap_lp) * (trans * snap_amt);

            let mut yl = in_l + snap;
            let mut yr = in_r + snap;

            // 2. De-pickup + modal body EQ
            for n in 0..BANDS {
                yl = tick(&self.bq[n], &mut self.z[0][n], yl);
                yr = tick(&self.bq[n], &mut self.z[1][n], yr);
            }

            // 3. Wood micro-chamber
            let wwr = self.wood_wr;
            let bm = 0.5 * (yl + yr);
            let r0 = self.wood_buf[0][(wwr.wrapping_sub(d0) & WOOD_MASK) as usize];
            let r1 = self.wood_buf[1][(wwr.wrapping_sub(d1) & WOOD_MASK) as usize];
            let r2 = self.wood_buf[2][(wwr.wrapping_sub(d2) & WOOD_MASK) as usize];
            wl0 += wood_lpc * (r0 - wl0);
            wl1 += wood_lpc * (r1 - wl1);
            wl2 += wood_lpc * (r2 - wl2);
            let wi = (wwr & WOOD_MASK) as usize;
            self.wood_buf[0][wi] = bm - wl0 * wood_fb;
            self.wood_buf[1][wi] = bm + wl1 * wood_fb;
            self.wood_buf[2][wi] = bm - wl2 * wood_fb;
            self.wood_wr = wwr.wrapping_add(1);

            let mut body_l = yl + wood_mix * (wl0 - 0.85 * wl1 + 0.70 * wl2);
            let mut body_r = yr + wood_mix * (-wl0 + 0.85 * wl1 + 0.70 * wl2);

            // 4. 12-string courses
            if is_12str {
                let post_m = 0.5 * (body_l + body_r);
                sp1 += 0.115 * (post_m - sp1);
                self.oct_wr = self.oct_wr.wrapping_add(1);
                self.oct_buf[(self.oct_wr & OCT_BUF_MASK) as usize] = ac_to_q15(sp1);
                let oct_raw = self.oct_v.step(&self.oct_buf, OCT_BUF_MASK, self.oct_wr, 768.0, 2.0);

                let oct_hp = 0.966 * (ohy + oct_raw - ohx);
                ohx = oct_raw;
                ohy = oct_hp;
                olp += 0.62 * (oct_hp - olp);
                oair += 0.28 * (olp - oair);
                let oct_bright = olp + 0.25 * (olp - oair);

                let uni_hp = 0.951 * (uhy + post_m - uhx);
                uhx = post_m;
                uhy = uni_hp;
                self.uni_wr = self.uni_wr.wrapping_add(1);
                self.uni_buf[(self.uni_wr & UNI_BUF_MASK) as usize] = ac_to_q15(uni_hp);
                self.lfo_ph1 += 0.19 / 48_000.0;
                if self.lfo_ph1 >= 1.0 {
                    self.lfo_ph1 -= 1.0;
                }
                self.lfo_ph2 += 0.27 / 48_000.0;
                if self.lfo_ph2 >= 1.0 {
                    self.lfo_ph2 -= 1.0;
                }

                let dl = 91.0 + 3.5 * ac_sin_lfo(self.lfo_ph1);
                let dr = 157.0 + 3.5 * ac_sin_lfo(self.lfo_ph2);
                let ul = ac_read_q15(&self.uni_buf, UNI_BUF_MASK, self.uni_wr, dl);
                let ur = ac_read_q15(&self.uni_buf, UNI_BUF_MASK, self.uni_wr, dr);

                let dry_keep = 1.0 - 0.14 * shimmer;
                body_l = body_l * dry_keep + oct_bright * (oct_gain * 1.04) + ul * uni_gain;
                body_r = body_r * dry_keep + oct_bright * (oct_gain * 0.96) + ur * uni_gain;
            }

            l[i] = ac_soft_limit(body_l * wet_g + in_l * dry_g);
            r[i] = ac_soft_limit(body_r * wet_g + in_r * dry_g);
        }

        self.env_fast = env_f;
        self.env_slow = env_s;
        self.snap_lp = snap_lp;
        self.wood_lp = [wl0, wl1, wl2];
        self.split_lp1 = sp1;
        self.oct_lp = olp;
        self.oct_hp_x = ohx;
        self.oct_hp_y = ohy;
        self.oct_air_lp = oair;
        self.uni_hp_x = uhx;
        self.uni_hp_y = uhy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_stays_silent_and_reset_is_fresh() {
        for sub in 0..8 {
            let b = FxBlock::new(sub, [110, 64, 64, 64]);
            let mut a = Acoustic::new();
            let render = |a: &mut Acoustic, amp: f32| {
                let mut out = Vec::new();
                for k in 0..300 {
                    let mut l = [0f32; 48];
                    for (i, v) in l.iter_mut().enumerate() {
                        *v = amp * (((k * 48 + i) as f32) * 0.03).sin();
                    }
                    let mut r = l;
                    let dry = l;
                    a.process(&mut l, &mut r, &b, &BlockCtx::new(&dry));
                    out.extend_from_slice(&l);
                    out.extend_from_slice(&r);
                }
                out
            };
            assert!(render(&mut a, 0.0).iter().all(|v| *v == 0.0), "sub {sub}");
            a.reset();
            let x = render(&mut a, 0.5);
            a.reset();
            assert_eq!(x, render(&mut a, 0.5), "sub {sub}");
            assert!(x.iter().all(|v| v.is_finite() && v.abs() < 1.15));
        }
    }
}
