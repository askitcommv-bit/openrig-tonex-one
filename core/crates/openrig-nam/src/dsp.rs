//! Real-time studio guitar DSP blocks (zero allocations in audio callbacks).
//!
//! Includes:
//! - [`NoiseGate`] — fast attack/hold/release noise gate with hysteresis
//! - [`ToneStackEq`] — 4-band studio EQ (Bass, Mid, Treble, Presence)
//! - [`CabFilter`] — high-pass & low-pass cabinet tone shaping
//! - [`StereoDelay`] — warm damped stereo/ping-pong delay
//! - [`StereoReverb`] — lush stereo Freeverb-style plate/room reverb

use std::f32::consts::PI;

/// Converts dB to linear amplitude (`-80 dB` or lower returns `0.0`).
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    if db <= -79.9 {
        0.0
    } else {
        10.0f32.powf(db / 20.0)
    }
}

/// Soft-clipping safety limiter so extreme boost/EQ settings never produce harsh digital wrap.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    if x.abs() <= 0.92 {
        x
    } else {
        let sign = x.signum();
        let excess = x.abs() - 0.92;
        sign * (0.92 + 0.08 * (excess / 0.08).tanh())
    }
}

/// Fast-tracking studio noise gate with hysteresis and hold time.
pub struct NoiseGate {
    sample_rate: f32,
    env: f32,
    gain: f32,
    hold_samples: u32,
}

impl NoiseGate {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000) as f32,
            env: 0.0,
            gain: 1.0,
            hold_samples: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000) as f32;
    }

    /// Processes mono buffer in place; returns final gate gain (`0.0 = closed`, `1.0 = open`).
    pub fn process(
        &mut self,
        buf: &mut [f32],
        threshold_db: f32,
        release_ms: f32,
    ) -> f32 {
        let open_thresh = db_to_lin(threshold_db);
        let close_thresh = db_to_lin(threshold_db - 4.0); // 4 dB hysteresis prevents chatter
        let attack_coeff = 1.0 - (-1.0 / (0.0015 * self.sample_rate)).exp(); // 1.5 ms
        let release_sec = (release_ms.clamp(15.0, 500.0)) * 0.001;
        let release_coeff = 1.0 - (-1.0 / (release_sec * self.sample_rate)).exp();
        let env_attack = 1.0 - (-1.0 / (0.0008 * self.sample_rate)).exp();
        let env_release = 1.0 - (-1.0 / (0.015 * self.sample_rate)).exp();
        let hold_len = (0.025 * self.sample_rate) as u32;

        for s in buf.iter_mut() {
            let level = s.abs();
            if level > self.env {
                self.env += env_attack * (level - self.env);
            } else {
                self.env += env_release * (level - self.env);
            }

            let target = if self.env >= open_thresh {
                self.hold_samples = hold_len;
                1.0
            } else if self.hold_samples > 0 {
                self.hold_samples -= 1;
                1.0
            } else if self.env >= close_thresh && self.gain > 0.5 {
                1.0
            } else {
                0.0
            };

            if target > self.gain {
                self.gain += attack_coeff * (target - self.gain);
            } else {
                self.gain += release_coeff * (target - self.gain);
            }
            *s *= self.gain;
        }
        self.gain
    }
}

/// Direct Form II Transposed biquad filter (RBJ Audio EQ Cookbook).
#[derive(Clone, Copy)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }
}

impl Biquad {
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub fn set_low_shelf(&mut self, sr: f32, freq: f32, q: f32, db_gain: f32) {
        let a = 10.0f32.powf(db_gain / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, sr * 0.45) / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.set_norm(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_high_shelf(&mut self, sr: f32, freq: f32, q: f32, db_gain: f32) {
        let a = 10.0f32.powf(db_gain / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, sr * 0.45) / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.set_norm(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_peaking(&mut self, sr: f32, freq: f32, q: f32, db_gain: f32) {
        let a = 10.0f32.powf(db_gain / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, sr * 0.45) / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        self.set_norm(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_high_pass(&mut self, sr: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * (freq.clamp(20.0, sr * 0.45) / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.set_norm(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_low_pass(&mut self, sr: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * (freq.clamp(20.0, sr * 0.45) / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q.max(0.1));

        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.set_norm(b0, b1, b2, a0, a1, a2);
    }

    #[inline]
    fn set_norm(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0.max(1e-12);
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// 4-band guitar tone stack EQ (Bass 100 Hz, Mid 750 Hz, Treble 3.2 kHz, Presence 5.5 kHz).
pub struct ToneStackEq {
    sr: f32,
    bass: Biquad,
    mid: Biquad,
    treble: Biquad,
    presence: Biquad,
    last: [f32; 4],
}

impl ToneStackEq {
    pub fn new(sample_rate: u32) -> Self {
        let mut eq = Self {
            sr: sample_rate.max(8_000) as f32,
            bass: Biquad::default(),
            mid: Biquad::default(),
            treble: Biquad::default(),
            presence: Biquad::default(),
            last: [f32::NAN; 4],
        };
        eq.update(0.0, 0.0, 0.0, 0.0);
        eq
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sr = sample_rate.max(8_000) as f32;
        self.last = [f32::NAN; 4];
        self.bass.reset();
        self.mid.reset();
        self.treble.reset();
        self.presence.reset();
    }

    pub fn update(&mut self, bass_db: f32, mid_db: f32, treble_db: f32, presence_db: f32) {
        let next = [bass_db, mid_db, treble_db, presence_db];
        if (next[0] - self.last[0]).abs() > 0.01 || self.last[0].is_nan() {
            self.bass.set_low_shelf(self.sr, 110.0, 0.707, bass_db.clamp(-12.0, 12.0));
        }
        if (next[1] - self.last[1]).abs() > 0.01 || self.last[1].is_nan() {
            self.mid.set_peaking(self.sr, 750.0, 0.9, mid_db.clamp(-12.0, 12.0));
        }
        if (next[2] - self.last[2]).abs() > 0.01 || self.last[2].is_nan() {
            self.treble.set_peaking(self.sr, 3000.0, 0.75, treble_db.clamp(-12.0, 12.0));
        }
        if (next[3] - self.last[3]).abs() > 0.01 || self.last[3].is_nan() {
            self.presence.set_high_shelf(self.sr, 5200.0, 0.707, presence_db.clamp(-12.0, 12.0));
        }
        self.last = next;
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            let mut x = *s;
            x = self.bass.process_sample(x);
            x = self.mid.process_sample(x);
            x = self.treble.process_sample(x);
            x = self.presence.process_sample(x);
            *s = x;
        }
    }
}

/// Cabinet high-pass and low-pass shaping filters.
pub struct CabFilter {
    sr: f32,
    hp: Biquad,
    lp: Biquad,
    last_hp: f32,
    last_lp: f32,
}

impl CabFilter {
    pub fn new(sample_rate: u32) -> Self {
        let mut f = Self {
            sr: sample_rate.max(8_000) as f32,
            hp: Biquad::default(),
            lp: Biquad::default(),
            last_hp: f32::NAN,
            last_lp: f32::NAN,
        };
        f.update(75.0, 8500.0);
        f
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sr = sample_rate.max(8_000) as f32;
        self.last_hp = f32::NAN;
        self.last_lp = f32::NAN;
        self.hp.reset();
        self.lp.reset();
    }

    pub fn update(&mut self, hp_hz: f32, lp_hz: f32) {
        let hp_c = hp_hz.clamp(25.0, 350.0);
        let lp_c = lp_hz.clamp(2000.0, 18000.0);
        if (hp_c - self.last_hp).abs() > 0.5 || self.last_hp.is_nan() {
            self.hp.set_high_pass(self.sr, hp_c, 0.707);
            self.last_hp = hp_c;
        }
        if (lp_c - self.last_lp).abs() > 5.0 || self.last_lp.is_nan() {
            self.lp.set_low_pass(self.sr, lp_c, 0.707);
            self.last_lp = lp_c;
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            let x = self.hp.process_sample(*s);
            *s = self.lp.process_sample(x);
        }
    }
}

/// Warm damped stereo delay (up to 1.5 seconds).
pub struct StereoDelay {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    write: usize,
    lp_l: f32,
    lp_r: f32,
}

impl StereoDelay {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let cap = (sr as usize * 3 / 2).max(16_384);
        Self {
            sr: sr as f32,
            buf_l: vec![0.0; cap],
            buf_r: vec![0.0; cap],
            write: 0,
            lp_l: 0.0,
            lp_r: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        let cap = (sr as usize * 3 / 2).max(16_384);
        self.sr = sr as f32;
        self.buf_l.resize(cap, 0.0);
        self.buf_r.resize(cap, 0.0);
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    pub fn process(
        &mut self,
        frames: &mut [[f32; 2]],
        time_ms: f32,
        feedback: f32,
        mix: f32,
        ping_pong: bool,
    ) {
        let cap = self.buf_l.len();
        let delay_l = ((time_ms.clamp(20.0, 1400.0) * 0.001 * self.sr) as usize)
            .clamp(1, cap - 1);
        // Right channel uses slight Haas/golden spread (or half-step for ping-pong) for stereo width.
        let delay_r = if ping_pong {
            (delay_l * 3 / 4).clamp(1, cap - 1)
        } else {
            ((delay_l as f32 * 1.03) as usize).clamp(1, cap - 1)
        };
        let fb = feedback.clamp(0.0, 0.88);
        let wet = mix.clamp(0.0, 1.0);
        let damp = 0.32f32; // warm analog-style high-frequency rolloff in repeats

        for frame in frames.iter_mut() {
            let rd_l = (self.write + cap - delay_l) % cap;
            let rd_r = (self.write + cap - delay_r) % cap;
            let dl = self.buf_l[rd_l];
            let dr = self.buf_r[rd_r];

            self.lp_l += damp * (dl - self.lp_l);
            self.lp_r += damp * (dr - self.lp_r);

            let (in_l, in_r) = (frame[0], frame[1]);
            if ping_pong {
                self.buf_l[self.write] = (in_l + self.lp_r * fb).clamp(-2.0, 2.0);
                self.buf_r[self.write] = (in_r * 0.3 + self.lp_l * fb).clamp(-2.0, 2.0);
            } else {
                self.buf_l[self.write] = (in_l + self.lp_l * fb).clamp(-2.0, 2.0);
                self.buf_r[self.write] = (in_r + self.lp_r * fb).clamp(-2.0, 2.0);
            }

            self.write = (self.write + 1) % cap;
            frame[0] = in_l + dl * wet;
            frame[1] = in_r + dr * wet;
        }
    }
}

/// Freeverb-style stereo plate/room reverb (zero allocations in `process`).
pub struct StereoReverb {
    combs_l: [Comb; 4],
    combs_r: [Comb; 4],
    ap_l: [AllPass; 2],
    ap_r: [AllPass; 2],
}

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(16)],
            idx: 0,
            filter_store: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter_store = out * (1.0 - damp) + self.filter_store * damp;
        self.buf[self.idx] = input + self.filter_store * feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct AllPass {
    buf: Vec<f32>,
    idx: usize,
}

impl AllPass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(8)],
            idx: 0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let out = -input + buf_out;
        self.buf[self.idx] = input + buf_out * 0.5;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

impl StereoReverb {
    pub fn new(sample_rate: u32) -> Self {
        let scale = sample_rate.max(8_000) as f32 / 44_100.0;
        let s = |n: usize| ((n as f32 * scale).round() as usize).max(16);
        let spread = s(23);
        Self {
            combs_l: [Comb::new(s(1116)), Comb::new(s(1188)), Comb::new(s(1277)), Comb::new(s(1356))],
            combs_r: [
                Comb::new(s(1116) + spread),
                Comb::new(s(1188) + spread),
                Comb::new(s(1277) + spread),
                Comb::new(s(1356) + spread),
            ],
            ap_l: [AllPass::new(s(556)), AllPass::new(s(441))],
            ap_r: [AllPass::new(s(556) + spread), AllPass::new(s(441) + spread)],
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        *self = Self::new(sample_rate);
    }

    pub fn process(&mut self, frames: &mut [[f32; 2]], decay: f32, damping: f32, mix: f32) {
        let fb = 0.68 + decay.clamp(0.0, 1.0) * 0.27;
        let damp = 0.12 + damping.clamp(0.0, 1.0) * 0.55;
        let wet = mix.clamp(0.0, 1.0);
        let wet_gain = wet * 0.35;

        for frame in frames.iter_mut() {
            let mono = (frame[0] + frame[1]) * 0.5;
            let mut out_l = 0.0f32;
            let mut out_r = 0.0f32;
            for c in &mut self.combs_l {
                out_l += c.process(mono, fb, damp);
            }
            for c in &mut self.combs_r {
                out_r += c.process(mono, fb, damp);
            }
            for ap in &mut self.ap_l {
                out_l = ap.process(out_l);
            }
            for ap in &mut self.ap_r {
                out_r = ap.process(out_r);
            }
            frame[0] += out_l * wet_gain;
            frame[1] += out_r * wet_gain;
        }
    }
}
