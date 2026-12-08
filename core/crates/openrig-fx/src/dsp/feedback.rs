//! Feedbacker (firmware `feedback.c`, `FXCAT_FEEDBACK`, fw v1.3.46): controlled amp feedback that
//! blooms out of a held note, the way a guitar held up to a loud amp starts to howl, at any volume.
//!
//! - The pitch comes from the tuner's YIN on the clean guitar input ([`crate::dsp::tuner::Tuner`],
//!   kept running by [`crate::dsp::tuner::Tuner::track`] while a Feedbacker plays, nothing muted),
//!   handed in per block as [`BlockCtx::pitch`]. A reading near the note keeps it and fine-tunes it;
//!   a different note needs two readings that agree.
//! - A pick is a jump of the clean level well above its slow follower: it arms the note. Once the
//!   note has rung steady for Onset, a phase-continuous oscillator at the chosen harmonic swells in
//!   (its level is a share of the note's level here in the chain) and keeps singing while the string
//!   rings above Sensitivity; muting the string or changing notes lets it go.
//! - Sub-model bits 0..1: harmonic (fundamental, octave, octave + fifth, two octaves; anything over
//!   2.4 kHz drops an octave). Bit 2: **Hold**, feedback only while the Freeze trigger is held
//!   ([`Feedback::set_trigger`]), following the notes played meanwhile. In Auto, holding the trigger
//!   forces the feedback in too.
//! - p0 Level (0..1.6x the note), p1 Onset (100 ms .. 3.2 s), p2 Sensitivity (-12 .. -60 dB),
//!   p3 Drift (vibrato, wander and breathing).
//!
//! On / off is the block's own business (`BlockCtx::input_en` = on): switched off it fades its howl
//! out over about 40 ms instead of the engine's crossfade, and it keeps its state like a bypassed
//! pedal block. Every decision runs once per 48-sample block, the oscillator per sample.

// Parity: firmware literals and C-style clamps digit for digit.
#![allow(clippy::excessive_precision, clippy::manual_clamp, clippy::approx_constant)]

use crate::block::{BlockCtx, FxBlock};
use crate::math::{db_to_lin_approx, f_abs, fast_exp2, Buf};

/// Sub-model bit 2: Hold mode (`FEEDBACK_SUB_HOLD`).
pub const SUB_HOLD: u8 = 0x04;

const F_MAX: f32 = 2400.0;
const FLOOR: f32 = 0.0005;
const RELEASE: f32 = 0.012;
const CHANGE: f32 = 0.06;
const OFF: f32 = 0.04;
const RINGING: f32 = 0.0002;
const SEED: u32 = 0x9E37_79B9;

/// The firmware's per-slot `fb_state_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FeedbackState {
    /// Oscillator phasor: cos, sin of the phase.
    pub c: f32,
    pub s: f32,
    /// Oscillator frequency now, Hz (glides).
    pub f: f32,
    /// The note's fundamental, Hz (0 = none yet).
    pub f0: f32,
    /// A different reading waiting for a second one to agree.
    pub cand: f32,
    /// Bloom 0..1 (the level is amp squared).
    pub amp: f32,
    /// Output gain at the end of the last block.
    pub g: f32,
    /// Clean input level: fast follower, slow follower, its peak this note.
    pub dry_env: f32,
    pub dry_slow: f32,
    pub dry_pk: f32,
    /// Level here in the chain and its peak this note.
    pub loc_env: f32,
    pub loc_pk: f32,
    /// Drift phases (4.8 Hz vibrato, 0.7 Hz breathing), 0..1, and the random wander.
    pub lfo: f32,
    pub lfo2: f32,
    pub wander: f32,
    pub rnd: u32,
    /// Last tuner reading taken.
    pub seq: u16,
    /// How long the note has rung steady, ms.
    pub steady_ms: u16,
    pub cand_n: u8,
    /// Auto: the old note fades out before the new one may bloom.
    pub fading: bool,
    /// A note was picked and still rings.
    pub armed: bool,
}

#[derive(Clone, Debug)]
pub struct Feedback {
    pub st: FeedbackState,
    /// Position among the chain's Feedbackers (the firmware's slot index): seeds the drift.
    slot: u32,
    /// The Freeze trigger (CC 33): a switch, not DSP state, so a reset keeps it.
    held: bool,
    /// Reset since the last block: the reading counter and the seed are taken at the next one
    /// (the firmware reads them between blocks).
    fresh: bool,
}

impl Default for Feedback {
    fn default() -> Self {
        Self::new()
    }
}

/// -1..1 sine-shaped wave of a 0..1 phase (two parabolas).
#[inline(always)]
fn lfo_wave(ph: f32) -> f32 {
    let t = if ph < 0.5 { ph } else { ph - 0.5 };
    let v = 16.0 * t * (0.5 - t);
    if ph < 0.5 {
        v
    } else {
        -v
    }
}

#[inline(always)]
fn near_ratio(a: f32, b: f32, tol: f32) -> bool {
    a > 0.0 && b > 0.0 && a < b * (1.0 + tol) && b < a * (1.0 + tol)
}

impl Feedback {
    pub fn new() -> Self {
        let mut f = Self { st: FeedbackState::default(), slot: 0, held: false, fresh: true };
        f.reset();
        f
    }

    /// `feedback_reset_slot`: silent, no note.
    pub fn reset(&mut self) {
        self.st = FeedbackState { c: 1.0, rnd: SEED ^ self.slot, ..FeedbackState::default() };
        self.fresh = true;
    }

    /// The block's position among the chain's Feedbackers (0 = the first): seeds the drift's
    /// random wander from the next reset (or now, if it hasn't run since one), as the firmware's
    /// slot index does.
    pub fn set_slot(&mut self, slot: u32) {
        self.slot = slot;
        if self.fresh {
            self.st.rnd = SEED ^ slot;
        }
    }

    /// The Freeze trigger (footswitch, CC 33, the card's button): Hold mode feeds back only while
    /// it is held; Auto blooms at once while held.
    pub fn set_trigger(&mut self, held: bool) {
        self.held = held;
    }

    pub fn trigger_held(&self) -> bool {
        self.held
    }

    /// Still sounding (`feedback_ringing`): a switched-off block keeps running until it is silent.
    pub fn ringing(&self) -> bool {
        self.st.g > RINGING || self.st.amp > 0.01
    }

    /// A block it doesn't run (switched off and silent). Call it then, so a block reset while off
    /// still starts from the tuner reading current at its reset, as the firmware's does.
    pub fn skip(&mut self, ctx: &BlockCtx) {
        self.settle(ctx);
    }

    /// The firmware's `feedback_reset_slot` takes the reading counter (and the slot's seed)
    /// between blocks; openrig takes them at the first block after the reset: the same values.
    fn settle(&mut self, ctx: &BlockCtx) {
        if self.fresh {
            self.fresh = false;
            self.st.seq = ctx.pitch.seq0;
            self.st.rnd = SEED ^ self.slot;
        }
    }

    /// One block (`feedback_process`); `ctx.input_en` = the block is on, `ctx.pitch` the tracking.
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx) {
        self.settle(ctx);
        let on = ctx.input_en;
        let ts = &ctx.pitch;
        let st = &mut self.st;

        let sub = b.sub & 7;
        let hold_mode = sub & SUB_HOLD != 0;
        let harm = ((sub & 3) + 1) as f32;
        let lvl = b.p[0] as f32 * (1.0 / 127.0);
        let onset = 100.0 * fast_exp2(b.p[1] as f32 * (5.0 / 127.0));
        let thr = db_to_lin_approx(-12.0 - 48.0 * b.p[2] as f32 * (1.0 / 127.0));
        let drift = b.p[3] as f32 * (1.0 / 127.0);
        let held = self.held;

        // Levels: the clean input and the signal here. A pick starts a note.
        let lv = ts.level;
        if lv > 2.0 * st.dry_slow + 4.0 * FLOOR {
            st.armed = true;
            st.dry_pk = lv;
            st.loc_pk = 0.0;
            if st.amp < 0.05 {
                st.steady_ms = 0;
            }
        }
        st.dry_env = if lv > st.dry_env { lv } else { st.dry_env * 0.94 };
        st.dry_slow = if lv > st.dry_slow { lv } else { st.dry_slow * 0.995 };
        let mut pk = 0.0f32;
        for i in 0..l.len() {
            let a = f_abs(l[i]) + f_abs(r[i]);
            if a > pk {
                pk = a;
            }
        }
        pk *= 0.5;
        st.loc_env = if pk > st.loc_env { pk } else { st.loc_env * 0.995 };
        if st.dry_env > st.dry_pk {
            st.dry_pk = st.dry_env;
        }
        if st.loc_env > st.loc_pk {
            st.loc_pk = st.loc_env;
        }

        // Pitch: a reading near the note keeps it; a different one needs a second to agree.
        if ts.seq != st.seq {
            st.seq = ts.seq;
            let fr = ts.freq_hz;
            if near_ratio(fr, st.f0, 0.035) {
                st.f0 += 0.3 * (fr - st.f0);
                st.cand_n = 0;
            } else if near_ratio(fr, st.cand, 0.035) {
                st.cand_n = st.cand_n.wrapping_add(1);
                if st.cand_n >= 2 {
                    if st.f0 > 0.0 && !hold_mode && st.amp > 0.05 {
                        st.fading = true;
                    }
                    st.f0 = st.cand;
                    st.cand_n = 0;
                    st.steady_ms = 0;
                }
            } else {
                st.cand = fr;
                st.cand_n = 1;
            }
        }

        let gate = st.dry_pk * thr;
        if st.armed && (st.dry_env < FLOOR || st.dry_env < gate) {
            st.armed = false;
        }
        if st.armed && st.f0 > 0.0 && st.steady_ms < 60000 {
            st.steady_ms += 1;
        }

        // Bloom target and rate.
        let mut want = false;
        if on && st.f0 > 0.0 {
            want = held || (!hold_mode && st.armed && st.steady_ms as f32 >= onset);
        }
        let rate = if !on {
            OFF
        } else if st.fading {
            want = false;
            if st.amp < 0.03 {
                st.fading = false;
            }
            CHANGE
        } else if want {
            let rise = 0.6 * onset;
            1.0 / if rise < 80.0 { 80.0 } else { rise }
        } else {
            RELEASE
        };
        if want {
            st.amp += rate;
            if st.amp > 1.0 {
                st.amp = 1.0;
            }
        } else {
            st.amp -= rate * st.amp;
            if st.amp < 0.0005 {
                st.amp = 0.0;
            }
        }

        // Frequency: the harmonic of the note, glided; held still while an old note fades.
        let mut ft = st.f0 * harm;
        while ft > F_MAX {
            ft *= 0.5;
        }
        if st.f <= 0.0 {
            st.f = ft;
        }
        if !st.fading {
            st.f += (if hold_mode { 0.08 } else { 0.25 }) * (ft - st.f);
        }

        // Drift: vibrato, a slow random wander and breathing.
        st.lfo += 4.8 / 1000.0;
        if st.lfo >= 1.0 {
            st.lfo -= 1.0;
        }
        st.lfo2 += 0.7 / 1000.0;
        if st.lfo2 >= 1.0 {
            st.lfo2 -= 1.0;
        }
        st.rnd ^= st.rnd << 13;
        st.rnd ^= st.rnd >> 17;
        st.rnd ^= st.rnd << 5;
        let n = (st.rnd >> 8) as f32 * (1.0 / 16777216.0) - 0.5;
        st.wander += 0.01 * (n * 0.4 * drift - st.wander);
        let fp = st.f * (1.0 + drift * (0.007 * lfo_wave(st.lfo) + 0.1 * st.wander));
        let breath = 1.0 - drift * 0.15 * (0.5 + 0.5 * lfo_wave(st.lfo2));

        // Output gain: a share of the note's level here, capped well below clipping.
        let mut g = lvl * lvl * 1.6 * st.loc_pk * st.amp * st.amp * breath;
        if g > 0.9 {
            g = 0.9;
        }
        let mut g0 = st.g;
        let dg = (g - g0) * (1.0 / 48.0);
        st.g = g;
        if g0 < 1e-6 && g < 1e-6 {
            return;
        }

        // Phasor rotation per sample (Taylor series), a soft second harmonic, renormalised.
        let w = fp * (6.2831853 / 48000.0);
        let w2 = w * w;
        let sw = w * (1.0 - w2 * (1.0 / 6.0) * (1.0 - w2 * 0.05));
        let cw = 1.0 - w2 * 0.5 * (1.0 - w2 * (1.0 / 12.0));
        let h2 = 0.12 + 0.2 * drift;
        let norm = 1.0 / (1.0 + h2);
        let (mut c, mut s) = (st.c, st.s);
        for i in 0..l.len() {
            let c1 = c * cw - s * sw;
            s = s * cw + c * sw;
            c = c1;
            g0 += dg;
            let y = (s + h2 * 2.0 * s * c) * norm * g0;
            l[i] += y;
            r[i] += y;
        }
        let m = 1.5 - 0.5 * (c * c + s * s);
        st.c = c * m;
        st.s = s * m;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::tuner::Tuner;
    use crate::math::BLOCK;

    /// test_feedback.c's string: a decaying note with three overtones.
    fn pluck(buf: &mut [f32], hz: f64, amp: f64, t0: f64, t1: f64, decay_db: f64) {
        let sr = 48_000.0;
        for i in (t0 * sr) as usize..((t1 * sr) as usize).min(buf.len()) {
            let t = i as f64 / sr - t0;
            let e = amp * 10f64.powf(-decay_db * t / 20.0);
            let ph = std::f64::consts::TAU * hz * t;
            buf[i] += (e * (ph.sin() + 0.5 * (2.0 * ph).sin() + 0.25 * (3.0 * ph).sin() + 0.12 * (4.0 * ph).sin()) / 1.6) as f32;
        }
    }

    /// Runs the Feedbacker after the tuner, as the engine does; returns the added signal per block
    /// (peak of output minus input).
    fn run(input: &[f32], b: FxBlock, mut ev: impl FnMut(usize, &mut Feedback, &mut bool)) -> Vec<f32> {
        let mut t = Tuner::new();
        let mut fb = Feedback::new();
        let mut on = true;
        let mut out = Vec::new();
        for (k, blk) in input.as_chunks::<BLOCK>().0.iter().enumerate() {
            ev(k, &mut fb, &mut on);
            let dry: Buf = *blk;
            let seq0 = t.seq();
            t.process(&dry);
            let (mut l, mut r) = (dry, dry);
            if on || fb.ringing() {
                let mut ctx = BlockCtx::new(&dry);
                ctx.input_en = on;
                ctx.pitch = t.read(seq0);
                fb.process(&mut l, &mut r, &b, &ctx);
                t.track();
            }
            out.push(l.iter().zip(dry.iter()).map(|(a, d)| (a - d).abs()).fold(0.0, f32::max));
        }
        out
    }

    fn secs(s: f64) -> usize {
        (s * 1000.0) as usize
    }

    #[test]
    fn blooms_on_a_held_note_and_lets_go_on_a_mute() {
        let mut x = vec![0.0f32; 48_000 * 4];
        pluck(&mut x, 110.0, 0.4, 0.1, 2.0, 4.0);
        let o = run(&x, FxBlock::new(0, [96, 51, 90, 0]), |_, _, _| {});
        let before = o[secs(0.3)..secs(0.4)].iter().cloned().fold(0.0, f32::max);
        let late = o[secs(1.6)..secs(1.9)].iter().cloned().fold(0.0, f32::max);
        let after = o[secs(2.6)..].iter().cloned().fold(0.0, f32::max);
        assert!(before < 1e-4, "no feedback before Onset: {before}");
        assert!(late > 0.05, "a full bloom by 1.5 s: {late}");
        assert!(after < 1e-4, "gone after the mute: {after}");
    }

    #[test]
    fn hold_feeds_back_only_while_held() {
        let mut x = vec![0.0f32; 48_000 * 4];
        pluck(&mut x, 146.83, 0.4, 0.1, 4.0, 3.0);
        let o = run(&x, FxBlock::new(SUB_HOLD, [100, 10, 127, 25]), |k, fb, _| {
            if k == secs(1.0) {
                fb.set_trigger(true);
            }
            if k == secs(2.5) {
                fb.set_trigger(false);
            }
        });
        let pre = o[secs(0.5)..secs(1.0)].iter().cloned().fold(0.0, f32::max);
        let mid = o[secs(1.5)..secs(2.4)].iter().cloned().fold(f32::INFINITY, f32::min);
        let post = o[secs(3.2)..].iter().cloned().fold(0.0, f32::max);
        assert!(pre < 1e-5 && mid > 0.02 && post < 1e-4, "{pre} {mid} {post}");
    }

    #[test]
    fn switched_off_fades_out_and_stops_ringing() {
        let mut x = vec![0.0f32; 48_000 * 3];
        pluck(&mut x, 110.0, 0.4, 0.1, 3.0, 2.0);
        let mut fb_ringing_at_end = true;
        let o = run(&x, FxBlock::new(0, [127, 10, 127, 60]), |k, fb, on| {
            if k == secs(2.0) {
                *on = false;
            }
            if k == secs(2.5) {
                fb_ringing_at_end = fb.ringing();
            }
        });
        assert!(o[secs(1.9)] > 0.05);
        assert!(o[secs(2.0) + 10] < o[secs(2.0) - 1], "fading");
        assert!(!fb_ringing_at_end && o[secs(2.3)..].iter().all(|&v| v < 1e-6));
    }

    #[test]
    fn reset_keeps_the_trigger_and_reseeds_from_the_slot() {
        let mut fb = Feedback::new();
        fb.set_slot(3);
        fb.set_trigger(true);
        fb.reset();
        assert!(fb.trigger_held());
        assert_eq!(fb.st.rnd, SEED ^ 3);
        assert!(!fb.ringing());
    }
}
