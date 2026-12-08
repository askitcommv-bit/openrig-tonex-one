//! Drive family (firmware `fx_process_drive`): overdrive, fuzz and boost.
//!
//! Sub-models: 0 TS808 Tube Screamer, 1 Klon Centaur, 2 ProCo RAT, 3 Big Muff Pi, 4 Bluesbreaker,
//! 5 Dallas Rangemaster Treble Booster, 6 Boss SD-1; 7 plays as the TS808 (the C `default:`).
//! Knobs: p0 Drive, p1 Tone, p2 Level (0..2.2x), p3 Clean Blend (0..75 % on top of the model's own
//! clean share).
//!
//! Like the pedal, the block sums its input to mono and writes the same signal to both channels.

// Parity: firmware literals digit for digit and its compare-and-assign clamps (no `clamp`).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp)]

use crate::block::{BlockCtx, FxBlock};
use crate::math::{fast_tanh, Buf};

/// The drive's filter state (firmware `drv_hp_x1`, `drv_hp_y1`, `drv_lp`, `drv_lp2`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DriveState {
    pub hp_x1: f32,
    pub hp_y1: f32,
    pub lp: f32,
    /// Big Muff inter-stage low-pass and SD-1 presence low-pass (shared, as in the firmware).
    pub lp2: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub st: DriveState,
}

impl Drive {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.st = DriveState::default();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let drv_n = b.p[0] as f32 * (1.0 / 127.0);
        let ton_n = b.p[1] as f32 * (1.0 / 127.0);
        let lvl = b.p[2] as f32 * (2.2 / 127.0);
        let blend = b.p[3] as f32 * (0.75 / 127.0);
        let mode = b.sub & 7;

        let (hp_a, lp_c, gain, base_clean): (f32, f32, f32, f32) = match mode {
            1 => (0.965, 0.12 + ton_n * 0.45, 1.2 + drv_n * 11.0, 0.40 * (1.0 - 0.55 * drv_n)),
            2 => (0.975, 0.06 + ton_n * 0.42, 3.2 + drv_n * 34.0, 0.0),
            3 => (0.985, 0.05 + ton_n * 0.48, 6.0 + drv_n * 55.0, 0.0),
            4 => (0.955, 0.14 + ton_n * 0.50, 1.4 + drv_n * 9.0, 0.22),
            5 => (0.840, 0.25 + ton_n * 0.60, 1.8 + drv_n * 12.0, 0.10),
            6 => (0.855, 0.14 + ton_n * 0.56, 2.6 + drv_n * 28.0, 0.0),
            _ => (0.915, 0.07 + ton_n * 0.36, 1.8 + drv_n * 18.0, 0.14),
        };
        let clean_mix = base_clean + blend * (1.0 - base_clean);

        let st = &mut self.st;
        let (mut x1, mut y1, mut lp, mut lp2) = (st.hp_x1, st.hp_y1, st.lp, st.lp2);
        for i in 0..l.len() {
            let x = 0.5 * (l[i] + r[i]);
            let hp = hp_a * (y1 + x - x1);
            x1 = x;
            y1 = hp;

            let driven = hp * gain;
            let wet = match mode {
                // asymmetric RAT clipping
                2 => fast_tanh(driven + 0.18 * driven * driven * if driven > 0.0 { 1.0 } else { -1.0 }),
                // dual-stage Big Muff sustained fuzz
                3 => {
                    let s1 = fast_tanh(driven * 0.7);
                    lp2 += 0.22 * (s1 - lp2);
                    fast_tanh(lp2 * 4.5)
                }
                // germanium treble boost: mild asymmetric warmth
                5 => fast_tanh(driven + 0.08 * driven * driven),
                // SD-1: 2-vs-1 diode asymmetry + upper-mid presence
                6 => {
                    let asym = if driven >= 0.0 {
                        fast_tanh(driven * 1.55) * 0.78
                    } else {
                        fast_tanh(driven * 0.60) * 1.15
                    };
                    lp2 += 0.18 * (asym - lp2);
                    asym + 0.42 * (asym - lp2)
                }
                _ => fast_tanh(driven),
            };
            let mix = wet * (1.0 - clean_mix) + x * clean_mix;
            lp += lp_c * (mix - lp);
            let out = lp * lvl;
            l[i] = out;
            r[i] = out;
        }
        st.hp_x1 = x1;
        st.hp_y1 = y1;
        st.lp = lp;
        st.lp2 = lp2;
    }
}
