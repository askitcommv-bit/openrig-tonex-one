//! Pitch family (firmware `fx_process_pitch`, `fx.c`): a phase-locked SOLA dual-tap pitch shifter
//! reading a 4096-sample Q15 ring, plus a 12 kHz YIN tracker for the diatonic harmonizer.
//!
//! Sub-models and knobs (`p0..p3`, 0..127):
//! - 0 Octave Down (0.5x) / 1 Octave Up (2.0x, "12-String"): Level (0..135 %), Dry (0..115 %),
//!   Tone (wet one-pole LP), Window ("Tracking", 896..2176-sample SOLA window).
//! - 2 Organ (-1 and +1 octave at once): Sub level, Up level, Dry level, Tone.
//! - 3 Detune Doubler (stereo, down left / up right): Detune (±5..±35 cents), Mix, Window
//!   ("Smoothness", 768..1792 samples), Tone.
//! - 4 Whammy: Semitones (-12..+12, rounded), Mix, Tone, Window ("Tracking").
//! - 5 Drop Tune: Drop (0..-12 st; 0 = dry pass-through that keeps the ring filled), Tracking
//!   (512..1536-sample window), Tone, Mix (0 = dry .. 127 = fully wet).
//! - 6 Diatonic Harmonizer: Key (C..B), Scale (Major, Natural Minor, Harmonic Minor, Dorian,
//!   Mixolydian, Pentatonic Minor), Interval (-6th, -5th, -4th, -3rd, +3rd, +4th, +5th, +6th),
//!   Mix (64 = dry and harmony both at full level).
//! - 7 Pitch Glide (fw v1.3.53), a momentary whammy: switched on it glides to its Interval
//!   (-24..+24 st) over Rise (5 ms..2 s), switched off back to unison over Fall, then Mix
//!   (127 = only the glide). It runs while off too ([`Pitch::process`] reads `b.enabled`; the
//!   engine calls it either way, see [`crate::block::Family::runs_while_off`]).
//!
//! The firmware has two instances (A's ring in OCRAM, B's in ITCM); here every [`Pitch`] owns its
//! ring, so any number of pitch blocks work.
// Firmware constants are kept digit for digit and its clamps / loops in C shape (bit-exact parity).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp, clippy::needless_range_loop)]

use crate::block::{BlockCtx, FxBlock};
use crate::math::{f_abs, f_to_q15, fast_exp2, fast_log2, read_q15_catmull, Buf};

/// Ring length of one pitch instance (samples, a power of two).
pub const PITCH_BUF_LEN: usize = 4096;
pub const PITCH_BUF_MASK: u32 = PITCH_BUF_LEN as u32 - 1;

const HARM_W: usize = 128;
const HARM_MIN_LAG: i32 = 9; // 12000 / 9   = 1333 Hz (E6)
const HARM_MAX_LAG: usize = 150; // 12000 / 150 =   80 Hz (below E2)
const HARM_N_WIN: usize = HARM_W + HARM_MAX_LAG + 2;

const HARM_SCALES: [[u8; 7]; 6] = [
    [0, 2, 4, 5, 7, 9, 11], // Major (Ionian)
    [0, 2, 3, 5, 7, 8, 10], // Natural Minor (Aeolian)
    [0, 2, 3, 5, 7, 8, 11], // Harmonic Minor
    [0, 2, 3, 5, 7, 9, 10], // Dorian
    [0, 2, 4, 5, 7, 9, 10], // Mixolydian
    [0, 3, 5, 7, 10, 0, 0], // Pentatonic Minor (5 notes)
];
const HARM_STEPS7: [i8; 8] = [-5, -4, -3, -2, 2, 3, 4, 5];
const HARM_STEPS5: [i8; 8] = [-4, -3, -2, -1, 1, 2, 3, 4];

/// Waveform-matched SOLA splice finder (firmware `sola_find_best_delay`): searches ±288 samples
/// around `target_d` for the delay whose 24 samples (stride 2) best match those at `ref_d`
/// (sum of absolute differences), coarse stride 4 then stride 1. Keeps `ref_d`'s fraction.
///
/// `buf` must hold at least `mask + 1` samples; a shorter one returns `target_d`.
pub fn sola_find_best_delay(
    buf: &[i16],
    mask: u32,
    wr: u32,
    ref_d: f32,
    target_d: f32,
    min_d: f32,
    max_d: f32,
) -> f32 {
    if buf.len() <= mask as usize {
        return target_d;
    }
    let at = |d: i32| buf[(wr.wrapping_sub(d as u32) & mask) as usize] as i32;
    let ref_i = ref_d as i32;
    let frac = ref_d - ref_i as f32;
    let tgt_i = target_d as i32;
    let mut lo = tgt_i - 288;
    let mut hi = tgt_i + 288;
    if lo < min_d as i32 {
        lo = min_d as i32;
    }
    if hi > max_d as i32 {
        hi = max_d as i32;
    }
    if lo > hi {
        return target_d;
    }

    let mut best_c = tgt_i;
    if best_c < lo {
        best_c = lo;
    }
    if best_c > hi {
        best_c = hi;
    }

    // Reference SAD at the default target first, so silence never drifts
    let mut best_sad = 0u32;
    for j in 0..24 {
        let diff = at(best_c + j * 2) - at(ref_i + j * 2);
        best_sad = best_sad.wrapping_add(diff.unsigned_abs());
    }

    let scan = |c: i32, best_sad: &mut u32, best_c: &mut i32| {
        let mut sad = 0u32;
        for j in 0..24 {
            let diff = at(c + j * 2) - at(ref_i + j * 2);
            sad = sad.wrapping_add(diff.unsigned_abs());
            if sad >= *best_sad {
                break;
            }
        }
        if sad < *best_sad {
            *best_sad = sad;
            *best_c = c;
        }
    };

    // Coarse stride-4 scan across the whole window
    let mut c = lo;
    while c <= hi {
        scan(c, &mut best_sad, &mut best_c);
        c += 4;
    }

    // Fine stride-1 refinement around the best coarse match
    let mut flo = best_c - 3;
    if flo < lo {
        flo = lo;
    }
    let mut fhi = best_c + 3;
    if fhi > hi {
        fhi = hi;
    }
    for c in flo..=fhi {
        scan(c, &mut best_sad, &mut best_c);
    }

    let mut res = best_c as f32 + frac;
    if res < min_d {
        res = min_d;
    }
    if res > max_d {
        res = max_d;
    }
    res
}

/// One phase-locked SOLA dual-tap pitch voice (firmware `fx_pitch_voice_t`): two read taps
/// crossfaded with a smoothstep window; each tap re-splices onto the best waveform match of the
/// other while its own weight is zero. Shared by Pitch, the Acoustic 12-string and the shimmer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PitchVoice {
    pub ph: f32,
    pub d1: f32,
    pub d2: f32,
    pub inited: bool,
    pub dir_up: bool,
}

impl PitchVoice {
    pub const fn new() -> Self {
        Self { ph: 0.0, d1: 0.0, d2: 0.0, inited: false, dir_up: false }
    }

    /// One output sample at `ratio` (2.0 = an octave up) from the Q15 ring `buf` (length
    /// `mask + 1`, newest sample at `wr`), with a SOLA window of `win_len` samples
    /// (firmware `pitch_voice_step`). A `buf` shorter than `mask + 1` returns silence.
    pub fn step(&mut self, buf: &[i16], mask: u32, wr: u32, win_len: f32, ratio: f32) -> f32 {
        if buf.len() <= mask as usize {
            return 0.0;
        }
        let v = self;
        let buf_len = mask.wrapping_add(1);
        let mut win_len = win_len;
        if win_len > buf_len.wrapping_sub(720) as f32 {
            win_len = buf_len.wrapping_sub(720) as f32;
        }
        if win_len < 384.0 {
            win_len = 384.0;
        }

        let up = ratio >= 1.0;
        if !v.inited || v.dir_up != up {
            v.ph = 0.0;
            v.dir_up = up;
            v.d1 = if up { win_len + 320.0 } else { 320.0 };
            v.d2 = 0.5 * win_len + 320.0;
            v.inited = true;
        }

        let step_d = 1.0 - ratio;
        let ph_step = f_abs(step_d) / win_len;
        let prev_ph = v.ph;

        v.d1 += step_d;
        v.d2 += step_d;

        if ph_step < 1e-6 {
            // Unison: hold tap 1 with no modulation
            v.ph = 0.5;
        } else {
            v.ph += ph_step;
            let min_d = if up { win_len + 48.0 } else { 48.0 };
            let max_d = if up {
                buf_len.wrapping_sub(48) as f32
            } else {
                buf_len.wrapping_sub(48) as f32 - win_len
            };
            let tgt_d = if up { win_len + 320.0 } else { 320.0 };

            if v.ph >= 1.0 {
                v.ph -= 1.0;
                v.d1 = sola_find_best_delay(buf, mask, wr, v.d2, tgt_d, min_d, max_d);
            } else if prev_ph < 0.5 && v.ph >= 0.5 {
                v.d2 = sola_find_best_delay(buf, mask, wr, v.d1, tgt_d, min_d, max_d);
            }
        }

        let max_safe = buf_len.wrapping_sub(4) as f32;
        if v.d1 < 4.0 {
            v.d1 = 4.0;
        }
        if v.d1 > max_safe {
            v.d1 = max_safe;
        }
        if v.d2 < 4.0 {
            v.d2 = 4.0;
        }
        if v.d2 > max_safe {
            v.d2 = max_safe;
        }

        let tri = 1.0 - f_abs(2.0 * v.ph - 1.0);
        let w1 = tri * tri * (3.0 - 2.0 * tri);
        let w2 = 1.0 - w1;

        let s1 = read_q15_catmull(buf, mask, wr, v.d1);
        let s2 = read_q15_catmull(buf, mask, wr, v.d2);
        s1 * w1 + s2 * w2
    }
}

/// One Pitch block (firmware `pitch_inst_t` plus its ring and the harmonizer's tracker scratch).
#[derive(Clone, Debug)]
pub struct Pitch {
    buf: Box<[i16]>,
    wr: u32,
    v1: PitchVoice,
    v2: PitchVoice,
    lp_l: f32,
    lp_r: f32,
    harm_ratio: f32,
    harm_target: f32,
    harm_cand_semi: i8,
    harm_cand_cnt: u8,
    harm_tick: u8,
    harm_last_cfg: u16,
    harm_win: [f32; HARM_N_WIN],
    harm_d: [f32; HARM_MAX_LAG + 2],
    /// Pitch Glide: where the glide is (semitones), the wet fade, and whether it is under way.
    glide_semi: f32,
    glide_env: f32,
    glide_active: bool,
}

impl Default for Pitch {
    fn default() -> Self {
        Self::new()
    }
}

impl Pitch {
    pub fn new() -> Self {
        let mut p = Self {
            buf: vec![0i16; PITCH_BUF_LEN].into_boxed_slice(),
            wr: 0,
            v1: PitchVoice::new(),
            v2: PitchVoice::new(),
            lp_l: 0.0,
            lp_r: 0.0,
            harm_ratio: 1.0,
            harm_target: 1.0,
            harm_cand_semi: 0,
            harm_cand_cnt: 0,
            harm_tick: 0,
            harm_last_cfg: 0xFFFF,
            harm_win: [0.0; HARM_N_WIN],
            harm_d: [0.0; HARM_MAX_LAG + 2],
            glide_semi: 0.0,
            glide_env: 0.0,
            glide_active: false,
        };
        p.reset();
        p
    }

    /// Full reset (firmware `fx_reset_state`): clears the ring and every voice.
    pub fn reset(&mut self) {
        self.buf.fill(0);
        self.wr = 0;
        self.v1 = PitchVoice::new();
        self.v2 = PitchVoice::new();
        self.harm_win = [0.0; HARM_N_WIN];
        self.harm_d = [0.0; HARM_MAX_LAG + 2];
        self.reset_transient();
    }

    /// Preset switch with trails on (firmware `fx_reset_pre_time_state`): restarts the voices,
    /// the wet filter and the harmonizer, keeps the ring and its write position.
    pub fn reset_transient(&mut self) {
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.v1.inited = false;
        self.v2.inited = false;
        self.harm_ratio = 1.0;
        self.harm_target = 1.0;
        self.harm_cand_semi = 0;
        self.harm_cand_cnt = 0;
        self.harm_tick = 0;
        self.harm_last_cfg = 0xFFFF;
        self.glide_semi = 0.0;
        self.glide_env = 0.0;
        self.glide_active = false;
    }

    /// Pitch Glide (firmware `pitch_glide_block`). The glide is linear in semitones, interpolated
    /// per sample, and stays on one side of unison (the shifter re-locks, with a jump, when the
    /// ratio crosses it); the wet signal fades in and out over ~5 ms at unison.
    fn glide(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock) {
        let mask = PITCH_BUF_MASK;
        if !self.glide_active {
            if !b.enabled {
                // at rest: keep the ring fresh, leave the signal dry
                for i in 0..48 {
                    self.buf[(self.wr.wrapping_add(i as u32) & mask) as usize] = f_to_q15(0.5 * (l[i] + r[i]));
                }
                self.wr = self.wr.wrapping_add(48);
                return;
            }
            self.glide_active = true;
            self.glide_semi = 0.0;
            self.glide_env = 0.0;
            self.lp_l = 0.0;
            self.lp_r = 0.0;
            self.v1.inited = false;
        }
        let mut semi_i = ((b.p[0] as f32 * 48.0 + 63.5) / 127.0) as i32 - 24;
        if semi_i < -24 {
            semi_i = -24;
        }
        if semi_i > 24 {
            semi_i = 24;
        }
        let rise = b.p[1] as f32 * (1.0 / 127.0);
        let fall = b.p[2] as f32 * (1.0 / 127.0);
        let t_ms = if b.enabled { 5.0 + 1995.0 * rise * rise } else { 5.0 + 1995.0 * fall * fall };
        let target = if b.enabled { semi_i as f32 } else { 0.0 };
        let mix = b.p[3] as f32 * (1.0 / 127.0);

        // one block's step: the whole interval over the Rise / Fall time
        let mut span = semi_i.abs() as f32;
        if span < 1.0 {
            span = 1.0;
        }
        let step = span / t_ms;
        let s0 = self.glide_semi;
        let mut s1 = s0;
        if s1 < target {
            s1 += step;
            if s1 > target {
                s1 = target;
            }
        } else if s1 > target {
            s1 -= step;
            if s1 < target {
                s1 = target;
            }
        }
        let mut r0 = fast_exp2(s0 * (1.0 / 12.0));
        let mut r1 = fast_exp2(s1 * (1.0 / 12.0));
        if semi_i < 0 {
            // a glide down stays below unison
            if r0 > 0.99999 {
                r0 = 0.99999;
            }
            if r1 > 0.99999 {
                r1 = 0.99999;
            }
        }
        let dr = (r1 - r0) * (1.0 / 48.0);

        // the wet fade: up while on or away from unison, down only once back at rest
        let env_tgt = if b.enabled || s1 != 0.0 { 1.0 } else { 0.0 };
        let mut env = self.glide_env;
        let mut lpl = self.lp_l;
        let mut ratio = r0;
        let mut wr = self.wr;
        for i in 0..48 {
            let x = 0.5 * (l[i] + r[i]);
            self.buf[(wr & mask) as usize] = f_to_q15(x);
            ratio += dr;
            let w = self.v1.step(&self.buf, mask, wr, 1024.0, ratio);
            lpl += 0.80 * (w - lpl);
            env += 0.0042 * (env_tgt - env);
            let wg = env * mix;
            l[i] = l[i] * (1.0 - wg) + lpl * wg;
            r[i] = r[i] * (1.0 - wg) + lpl * wg;
            wr = wr.wrapping_add(1);
        }
        if env_tgt == 0.0 && env < 0.001 {
            env = 0.0;
        }
        self.wr = wr;
        self.lp_l = lpl;
        self.lp_r = lpl;
        self.glide_semi = s1;
        self.glide_env = env;
        self.glide_active = b.enabled || s1 != 0.0 || env > 0.0;
    }

    /// Diatonic harmonizer tracker (firmware `harm_track_update`): 4x decimated YIN on the last
    /// ~93 ms of the ring, then the scale step for the detected note.
    fn harm_track_update(&mut self, wr: u32, key: u8, scale: u8, iv: u8) {
        let start = wr.wrapping_sub((HARM_N_WIN * 4) as u32);
        let mut energy = 0.0f32;
        for i in 0..HARM_N_WIN {
            let idx = start.wrapping_add((i * 4) as u32);
            let acc = self.buf[(idx & PITCH_BUF_MASK) as usize] as i32
                + self.buf[(idx.wrapping_add(1) & PITCH_BUF_MASK) as usize] as i32
                + self.buf[(idx.wrapping_add(2) & PITCH_BUF_MASK) as usize] as i32
                + self.buf[(idx.wrapping_add(3) & PITCH_BUF_MASK) as usize] as i32;
            let v = acc as f32 * (0.25 / 32_760.0);
            self.harm_win[i] = v;
            if i >= HARM_MAX_LAG {
                energy += v * v;
            }
        }
        if energy < 1.5e-4 {
            return; // silence / quiet tail: keep the last locked harmony
        }

        let mut run_sum = 0.0f32;
        let mut best_tau: i32 = -1;
        let mut best_cmndf = 1.0f32;
        let mut found_thresh = false;
        let mut prev_cmndf = 1.0f32;
        self.harm_d[0] = 0.0;

        for tau in 1..=HARM_MAX_LAG + 1 {
            let mut diff_sum = 0.0f32;
            for i in 0..HARM_W {
                let d = self.harm_win[i] - self.harm_win[i + tau];
                diff_sum += d * d;
            }
            self.harm_d[tau] = diff_sum;
            run_sum += diff_sum;
            let cmndf = if run_sum > 1e-9 { diff_sum * tau as f32 / run_sum } else { 1.0 };

            let t = tau as i32;
            if t >= HARM_MIN_LAG && tau <= HARM_MAX_LAG {
                if !found_thresh {
                    if cmndf < best_cmndf {
                        best_cmndf = cmndf;
                        best_tau = t;
                    }
                    if cmndf < 0.20 {
                        found_thresh = true;
                        best_cmndf = cmndf;
                        best_tau = t;
                    }
                } else if cmndf < best_cmndf {
                    best_cmndf = cmndf;
                    best_tau = t;
                } else if cmndf > prev_cmndf {
                    break; // first valley bottom
                }
            }
            prev_cmndf = cmndf;
        }

        if best_tau < HARM_MIN_LAG || (!found_thresh && best_cmndf > 0.30) {
            return;
        }

        let bt = best_tau as usize;
        let mut tau_f = best_tau as f32;
        let d0 = self.harm_d[bt - 1];
        let d1 = self.harm_d[bt];
        let d2 = self.harm_d[bt + 1];
        let denom = 2.0 * (d0 - 2.0 * d1 + d2);
        if f_abs(denom) > 1e-9 {
            let delta = (d0 - d2) / denom;
            if delta > -0.5 && delta < 0.5 {
                tau_f += delta;
            }
        }

        let freq = 12_000.0 / tau_f;
        if !(75.0..=1400.0).contains(&freq) {
            return;
        }
        let midi_f = 69.0 + 12.0 * fast_log2(freq * (1.0 / 440.0));
        let midi = (midi_f + if midi_f >= 0.0 { 0.5 } else { -0.5 }) as i32;

        let mut pc = (midi - key as i32) % 12;
        if pc < 0 {
            pc += 12;
        }

        let len: i32 = if scale == 5 { 5 } else { 7 };
        let sc = &HARM_SCALES[(scale as usize).min(5)];
        let mut deg = 0i32;
        let mut best_dist = 99;
        for i in 0..len {
            let mut dist = pc - sc[i as usize] as i32;
            if dist < 0 {
                dist = -dist;
            }
            if dist < best_dist {
                best_dist = dist;
                deg = i;
            }
        }

        let ivx = (iv & 7) as usize;
        let step = if scale == 5 { HARM_STEPS5[ivx] as i32 } else { HARM_STEPS7[ivx] as i32 };
        let mut tgt_deg = deg + step;
        let mut oct = 0;
        while tgt_deg < 0 {
            tgt_deg += len;
            oct -= 1;
        }
        while tgt_deg >= len {
            tgt_deg -= len;
            oct += 1;
        }
        let mut semi = sc[tgt_deg as usize] as i32 + oct * 12 - pc;
        semi = semi.clamp(-12, 12);

        let cfg_sig = ((key & 0x0F) as u16) | (((scale & 0x0F) as u16) << 4) | (((iv & 0x0F) as u16) << 8);
        if cfg_sig != self.harm_last_cfg {
            self.harm_last_cfg = cfg_sig;
            self.harm_cand_semi = semi as i8;
            self.harm_cand_cnt = 2;
        } else if semi == self.harm_cand_semi as i32 {
            if self.harm_cand_cnt < 4 {
                self.harm_cand_cnt += 1;
            }
        } else {
            self.harm_cand_semi = semi as i8;
            self.harm_cand_cnt = 1;
        }
        if self.harm_cand_cnt >= 2 {
            self.harm_target = fast_exp2(semi as f32 * (1.0 / 12.0));
        }
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let m = b.sub & 7;
        if m == 7 {
            return self.glide(l, r, b);
        }
        let mut wr = self.wr;
        let mut lpl = self.lp_l;
        let mut lpr = self.lp_r;
        let mask = PITCH_BUF_MASK;

        if m == 2 {
            // Organ: p0 Sub, p1 Up, p2 Dry, p3 Tone
            let sub_g = b.p[0] as f32 * (1.25 / 127.0);
            let up_g = b.p[1] as f32 * (1.15 / 127.0);
            let dry_g = b.p[2] as f32 * (1.15 / 127.0);
            let lp_c = 0.12 + (b.p[3] as f32 * (0.65 / 127.0));
            for i in 0..48 {
                let x = 0.5 * (l[i] + r[i]);
                self.buf[(wr & mask) as usize] = f_to_q15(x);
                let sub = self.v1.step(&self.buf, mask, wr, 1440.0, 0.5);
                let up = self.v2.step(&self.buf, mask, wr, 1152.0, 2.0);
                let wet = sub * sub_g + up * up_g;
                lpl += lp_c * (wet - lpl);
                let out_l = l[i] * dry_g + lpl;
                let out_r = r[i] * dry_g + lpl;
                l[i] = out_l;
                r[i] = out_r;
                wr = wr.wrapping_add(1);
            }
            lpr = lpl;
        } else if m == 3 {
            // Detune Doubler: p0 Detune, p1 Mix, p2 Window, p3 Tone
            let cents = 5.0 + (b.p[0] as f32 * (30.0 / 127.0));
            let r_dn = fast_exp2(-cents / 1200.0);
            let r_up = fast_exp2(cents / 1200.0);
            let mix = b.p[1] as f32 * (1.0 / 127.0);
            let win = 768.0 + (b.p[2] as f32 * (1024.0 / 127.0));
            let lp_c = 0.18 + (b.p[3] as f32 * (0.75 / 127.0));
            for i in 0..48 {
                let x = 0.5 * (l[i] + r[i]);
                self.buf[(wr & mask) as usize] = f_to_q15(x);
                let wl = self.v1.step(&self.buf, mask, wr, win, r_dn);
                let wrs = self.v2.step(&self.buf, mask, wr, win, r_up);
                lpl += lp_c * (wl - lpl);
                lpr += lp_c * (wrs - lpr);
                l[i] = l[i] * (1.0 - 0.5 * mix) + lpl * mix;
                r[i] = r[i] * (1.0 - 0.5 * mix) + lpr * mix;
                wr = wr.wrapping_add(1);
            }
        } else if m == 5 {
            // Drop Tune: p0 Drop, p1 Tracking, p2 Tone, p3 Mix
            let drop = ((b.p[0] as u32 * 12 + 63) / 127).min(12) as i32;
            if drop == 0 {
                for i in 0..48 {
                    self.buf[(wr & mask) as usize] = f_to_q15(0.5 * (l[i] + r[i]));
                    wr = wr.wrapping_add(1);
                }
            } else {
                let ratio = fast_exp2(-(drop as f32) * (1.0 / 12.0));
                let win = 512.0 + (b.p[1] as f32 * (1024.0 / 127.0));
                let lp_c = 0.16 + (b.p[2] as f32 * (0.82 / 127.0));
                let mix = b.p[3] as f32 * (1.0 / 127.0);
                let dry_g = 1.0 - mix;
                for i in 0..48 {
                    let x = 0.5 * (l[i] + r[i]);
                    self.buf[(wr & mask) as usize] = f_to_q15(x);
                    let w = self.v1.step(&self.buf, mask, wr, win, ratio);
                    lpl += lp_c * (w - lpl);
                    l[i] = l[i] * dry_g + lpl * mix;
                    r[i] = r[i] * dry_g + lpl * mix;
                    wr = wr.wrapping_add(1);
                }
                lpr = lpl;
            }
        } else if m == 6 {
            // Diatonic Harmonizer: p0 Key, p1 Scale, p2 Interval, p3 Mix
            let key = ((b.p[0] as u32 * 11 + 63) / 127).min(11) as u8;
            let scale = ((b.p[1] as u32 * 5 + 63) / 127).min(5) as u8;
            let iv = ((b.p[2] as u32 * 7 + 63) / 127).min(7) as u8;

            let mix = b.p[3] as f32 * (1.0 / 127.0);
            let dry_g = if mix <= 0.5 { 1.0 } else { 2.0 * (1.0 - mix) };
            let wet_g = if mix <= 0.5 { 2.0 * mix } else { 1.0 };

            if self.harm_ratio < 0.4 || self.harm_ratio > 2.5 {
                self.harm_ratio = 1.0;
                self.harm_target = 1.0;
            }
            self.harm_ratio += 0.25 * (self.harm_target - self.harm_ratio);
            let ratio = self.harm_ratio;

            for i in 0..48 {
                let x = 0.5 * (l[i] + r[i]);
                self.buf[(wr & mask) as usize] = f_to_q15(x);
                let w = self.v1.step(&self.buf, mask, wr, 1024.0, ratio);
                lpl += 0.65 * (w - lpl);
                l[i] = l[i] * dry_g + lpl * wet_g;
                r[i] = r[i] * dry_g + lpl * wet_g;
                wr = wr.wrapping_add(1);
            }
            lpr = lpl;
            let tick = self.harm_tick;
            self.harm_tick = tick.wrapping_add(1);
            if tick & 7 == 0 {
                self.harm_track_update(wr, key, scale, iv);
            }
        } else {
            // 0 Octave Down, 1 (and 7) Octave Up, 4 Whammy
            let (ratio, wet_g, dry_g, lp_c, win);
            if m == 4 {
                let semi_i = ((((b.p[0] as f32 * 24.0 + 63.5) / 127.0) as i32) - 12).clamp(-12, 12);
                ratio = fast_exp2(semi_i as f32 * (1.0 / 12.0));
                let mix = b.p[1] as f32 * (1.0 / 127.0);
                wet_g = mix;
                dry_g = 1.0 - mix;
                lp_c = 0.15 + (b.p[2] as f32 * (0.75 / 127.0));
                win = 896.0 + (b.p[3] as f32 * (1280.0 / 127.0));
            } else {
                ratio = if m == 0 { 0.5 } else { 2.0 };
                wet_g = b.p[0] as f32 * (1.35 / 127.0);
                dry_g = b.p[1] as f32 * (1.15 / 127.0);
                lp_c = 0.10 + (b.p[2] as f32 * (0.75 / 127.0));
                win = 896.0 + (b.p[3] as f32 * (1280.0 / 127.0));
            }
            for i in 0..48 {
                let x = 0.5 * (l[i] + r[i]);
                self.buf[(wr & mask) as usize] = f_to_q15(x);
                let w = self.v1.step(&self.buf, mask, wr, win, ratio);
                lpl += lp_c * (w - lpl);
                l[i] = l[i] * dry_g + lpl * wet_g;
                r[i] = r[i] * dry_g + lpl * wet_g;
                wr = wr.wrapping_add(1);
            }
            lpr = lpl;
        }

        self.wr = wr;
        self.lp_l = lpl;
        self.lp_r = lpr;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, hz: f32) -> Vec<f32> {
        (0..n).map(|i| 0.4 * (i as f32 * hz * (std::f32::consts::TAU / 48_000.0)).sin()).collect()
    }

    fn render(p: &mut Pitch, b: &FxBlock, x: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(x.len() * 2);
        for c in x.as_chunks::<48>().0 {
            let mut l: Buf = *c;
            let mut r = l;
            let dry = l;
            p.process(&mut l, &mut r, b, &BlockCtx::new(&dry));
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        out
    }

    #[test]
    fn silence_stays_silent_on_every_sub() {
        for sub in 0..8 {
            let mut p = Pitch::new();
            let y = render(&mut p, &FxBlock::new(sub, [96, 96, 64, 64]), &vec![0.0; 48 * 400]);
            assert!(y.iter().all(|v| *v == 0.0), "sub {sub}");
        }
    }

    #[test]
    fn deterministic_and_reset_restores_fresh_state() {
        let x = tone(48 * 300, 196.0);
        for sub in 0..8 {
            let b = FxBlock::new(sub, [100, 70, 64, 64]);
            let mut p = Pitch::new();
            let a = render(&mut p, &b, &x);
            p.reset();
            let c = render(&mut p, &b, &x);
            assert_eq!(a, c, "sub {sub}");
            assert!(a.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn unison_voice_is_a_pure_delay() {
        let mut buf = vec![0i16; 4096];
        let mut v = PitchVoice::new();
        let mut out = 0.0;
        for wr in 0..3000u32 {
            buf[(wr & 4095) as usize] = (wr % 1000) as i16;
            out = v.step(&buf, 4095, wr, 1024.0, 1.0);
        }
        // ratio 1: tap 1 at win + 320 samples, weight 1
        let want = crate::math::q15_to_f(((2999 - 1344) % 1000) as i16);
        assert_eq!(out, want);
    }

    #[test]
    fn short_buffer_never_panics() {
        let mut v = PitchVoice::new();
        assert_eq!(v.step(&[0i16; 16], 4095, 7, 1024.0, 2.0), 0.0);
        assert_eq!(sola_find_best_delay(&[0i16; 16], 4095, 7, 10.0, 500.0, 48.0, 4000.0), 500.0);
    }
}
