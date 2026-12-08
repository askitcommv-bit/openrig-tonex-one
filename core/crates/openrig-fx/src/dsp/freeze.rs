//! Audio Freeze family (firmware `freeze.c`): endless sustain of a captured 150 ms grain, played
//! as two half-overlapping crossfaded readers (right channel offset by 317 samples) over the dry
//! guitar, which stays at unity.
//!
//! Sub-models (`sub & 1`): 0 Latch (each trigger press toggles freeze on / off), 1 Momentary
//! (frozen while the trigger is held).
//! Knobs: p0 Pad Level (0..150 %), p1 Rise / fade-in (5..1500 ms), p2 Fall / fade-out
//! (20..3000 ms), p3 Tone (damping low-pass, warm .. bright).
//!
//! The trigger (firmware: MIDI CC 33, the MIDI map, the editor button) is per instance here:
//! [`Freeze::set_trigger`]. The firmware's rings live in SDRAM; every [`Freeze`] owns its own.
// Firmware constants are kept digit for digit and its clamps / loops in C shape (bit-exact parity).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp, clippy::needless_range_loop)]

use crate::block::{BlockCtx, FxBlock};
use crate::math::Buf;

const RING_LEN: usize = 8192;
const RING_MASK: u32 = RING_LEN as u32 - 1;
const GRAIN_LEN: u32 = 7200; // 150 ms overlap-add grain
const HALF_GRAIN: u32 = GRAIN_LEN / 2;
const STEREO_OFF: u32 = 317;

#[inline(always)]
fn frz_f_to_q15(mut x: f32) -> i16 {
    if x > 0.999 {
        x = 0.999;
    }
    if x < -0.999 {
        x = -0.999;
    }
    (x * 32_760.0) as i16
}

#[inline(always)]
fn frz_q15_to_f(s: i16) -> f32 {
    s as f32 * (1.0 / 32_760.0)
}

/// Smoothstep window mirrored at 0.5: w(u) + w(u + 0.5) == 1.
#[inline(always)]
fn hann_window(u: f32) -> f32 {
    let t = if u < 0.5 { 2.0 * u } else { 2.0 * (1.0 - u) };
    t * t * (3.0 - 2.0 * t)
}

/// The firmware's own 2^x (3rd-order, clamped to ±16), not `math::fast_exp2`.
fn frz_exp2(mut x: f32) -> f32 {
    if x < -16.0 {
        x = -16.0;
    }
    if x > 16.0 {
        x = 16.0;
    }
    let mut xi = x as i32;
    if x < 0.0 && xi as f32 != x {
        xi -= 1;
    }
    let f = x - xi as f32;
    let p = 1.0 + f * (0.693_147 + f * (0.240_226 + f * 0.055_504));
    p * f32::from_bits(((xi + 127) as u32) << 23)
}

/// One Freeze block.
#[derive(Clone, Debug)]
pub struct Freeze {
    ring_l: Box<[i16]>,
    ring_r: Box<[i16]>,
    snap_l: Box<[i16]>,
    snap_r: Box<[i16]>,
    wr: u32,
    ph: u32,
    env: f32,
    lp_l: f32,
    lp_r: f32,
    trig_pressed: bool,
    trig_edge: bool,
    frozen: bool,
    last_mode: u8,
    has_snap: bool,
}

impl Default for Freeze {
    fn default() -> Self {
        Self::new()
    }
}

impl Freeze {
    pub fn new() -> Self {
        Self {
            ring_l: vec![0i16; RING_LEN].into_boxed_slice(),
            ring_r: vec![0i16; RING_LEN].into_boxed_slice(),
            snap_l: vec![0i16; GRAIN_LEN as usize].into_boxed_slice(),
            snap_r: vec![0i16; GRAIN_LEN as usize].into_boxed_slice(),
            wr: 0,
            ph: 0,
            env: 0.0,
            lp_l: 0.0,
            lp_r: 0.0,
            trig_pressed: false,
            trig_edge: false,
            frozen: false,
            last_mode: 0,
            has_snap: false,
        }
    }

    /// Firmware `freeze_reset` (preset switch with trails off): clears the rings, the snapshot,
    /// the fade and the trigger. Like the firmware it keeps the last seen mode.
    pub fn reset(&mut self) {
        self.ring_l.fill(0);
        self.ring_r.fill(0);
        self.snap_l.fill(0);
        self.snap_r.fill(0);
        self.wr = 0;
        self.ph = 0;
        self.env = 0.0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.frozen = false;
        self.has_snap = false;
        self.trig_pressed = false;
        self.trig_edge = false;
    }

    /// The freeze footswitch / CC 33 (firmware `freeze_set_trigger`). A press is latched until the
    /// next block, so a tap shorter than a block still toggles Latch mode.
    pub fn set_trigger(&mut self, pressed: bool) {
        if pressed && !self.trig_pressed {
            self.trig_edge = true;
        }
        self.trig_pressed = pressed;
    }

    /// True while a chord is frozen (sustaining or held), for LED feedback. The fade-out after a
    /// release is not counted.
    pub fn is_active(&self) -> bool {
        self.frozen
    }

    fn capture_snapshot(&mut self) {
        let start = self.wr.wrapping_sub(GRAIN_LEN) & RING_MASK;
        for i in 0..GRAIN_LEN {
            let idx = (start.wrapping_add(i) & RING_MASK) as usize;
            self.snap_l[i as usize] = self.ring_l[idx];
            self.snap_r[i as usize] = self.ring_r[idx];
        }
        self.ph = 0;
        self.has_snap = true;
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let mode = b.sub & 1;
        if mode != self.last_mode {
            self.last_mode = mode;
            if mode == 1 && !self.trig_pressed {
                self.frozen = false;
            }
        }

        if mode == 0 {
            if self.trig_edge {
                self.trig_edge = false;
                if !self.frozen {
                    self.capture_snapshot();
                    self.frozen = true;
                } else {
                    self.frozen = false;
                }
            }
        } else {
            self.trig_edge = false;
            if self.trig_pressed {
                if !self.frozen {
                    self.capture_snapshot();
                    self.frozen = true;
                }
            } else {
                self.frozen = false;
            }
        }

        let pad_lvl = b.p[0] as f32 * (1.5 / 127.0);
        let rise_ms = 5.0 * frz_exp2(b.p[1] as f32 * (8.2288 / 127.0));
        let fall_ms = 20.0 * frz_exp2(b.p[2] as f32 * (7.2288 / 127.0));
        let mut rise_c = 1.0 / (rise_ms * 48.0);
        let mut fall_c = 1.0 / (fall_ms * 48.0);
        if rise_c > 0.2 {
            rise_c = 0.2;
        }
        if fall_c > 0.2 {
            fall_c = 0.2;
        }
        let tn = b.p[3] as f32 * (1.0 / 127.0);
        let lp_c = 0.07 + tn * tn * 0.88;

        let mut wr = self.wr;
        let mut ph = self.ph;
        let mut env = self.env;
        let mut lpl = self.lp_l;
        let mut lpr = self.lp_r;
        let tgt = if self.frozen && self.has_snap { 1.0f32 } else { 0.0 };
        let inv_grain = 1.0f32 / GRAIN_LEN as f32;

        for i in 0..48 {
            // The live ring always records, so a re-freeze captures fresh playing
            self.ring_l[(wr & RING_MASK) as usize] = frz_f_to_q15(l[i]);
            self.ring_r[(wr & RING_MASK) as usize] = frz_f_to_q15(r[i]);
            wr = wr.wrapping_add(1);

            let c = if tgt > env { rise_c } else { fall_c };
            env += c * (tgt - env);

            if env > 1e-4 && self.has_snap {
                let mut ph_b = ph + HALF_GRAIN;
                if ph_b >= GRAIN_LEN {
                    ph_b -= GRAIN_LEN;
                }
                let u = ph as f32 * inv_grain;
                let wa = hann_window(u);
                let wb = 1.0 - wa;

                let sl = wa * frz_q15_to_f(self.snap_l[ph as usize])
                    + wb * frz_q15_to_f(self.snap_l[ph_b as usize]);

                let mut phr_a = ph + STEREO_OFF;
                if phr_a >= GRAIN_LEN {
                    phr_a -= GRAIN_LEN;
                }
                let mut phr_b = phr_a + HALF_GRAIN;
                if phr_b >= GRAIN_LEN {
                    phr_b -= GRAIN_LEN;
                }
                let ur = phr_a as f32 * inv_grain;
                let war = hann_window(ur);
                let wbr = 1.0 - war;
                let sr = war * frz_q15_to_f(self.snap_r[phr_a as usize])
                    + wbr * frz_q15_to_f(self.snap_r[phr_b as usize]);

                lpl += lp_c * (sl - lpl);
                lpr += lp_c * (sr - lpr);

                let g = env * pad_lvl;
                l[i] += lpl * g;
                r[i] += lpr * g;

                ph += 1;
                if ph >= GRAIN_LEN {
                    ph = 0;
                }
            }
        }

        self.wr = wr;
        self.ph = ph;
        self.env = env;
        self.lp_l = lpl;
        self.lp_r = lpr;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: &mut Freeze, b: &FxBlock, amp: f32, blocks: usize) -> f32 {
        let mut peak = 0f32;
        for k in 0..blocks {
            let mut l = [0f32; 48];
            for (i, v) in l.iter_mut().enumerate() {
                *v = amp * (((k * 48 + i) as f32) * 0.05).sin();
            }
            let mut r = l;
            let dry = l;
            f.process(&mut l, &mut r, b, &BlockCtx::new(&dry));
            peak = peak.max(l.iter().fold(0f32, |m, v| m.max(v.abs())));
        }
        peak
    }

    #[test]
    fn latch_sustains_then_releases() {
        let b = FxBlock::new(0, [127, 0, 0, 127]);
        let mut f = Freeze::new();
        run(&mut f, &b, 0.5, 300);
        f.set_trigger(true);
        f.set_trigger(false); // a short tap still counts
        run(&mut f, &b, 0.5, 1);
        assert!(f.is_active());
        assert!(run(&mut f, &b, 0.0, 500) > 0.1, "pad sustains over silence");
        f.set_trigger(true);
        f.set_trigger(false);
        run(&mut f, &b, 0.0, 1);
        assert!(!f.is_active());
        run(&mut f, &b, 0.0, 300);
        assert!(run(&mut f, &b, 0.0, 10) < 1e-3, "pad faded out");
    }

    #[test]
    fn momentary_holds_only_while_pressed() {
        let b = FxBlock::new(1, [127, 0, 0, 127]);
        let mut f = Freeze::new();
        run(&mut f, &b, 0.5, 300);
        f.set_trigger(true);
        assert!(run(&mut f, &b, 0.0, 300) > 0.1);
        assert!(f.is_active());
        f.set_trigger(false);
        run(&mut f, &b, 0.0, 1);
        assert!(!f.is_active());
        run(&mut f, &b, 0.0, 300);
        assert!(run(&mut f, &b, 0.0, 10) < 1e-3);
    }

    #[test]
    fn exp2_matches_powers_of_two() {
        for i in -16..=16 {
            assert_eq!(frz_exp2(i as f32), 2f32.powi(i));
        }
    }
}
