use super::{blocks, Runner};
use crate::Case;
use openrig_fx::dsp::tuner::Tuner;

pub fn runner() -> Option<Runner> {
    Some(run)
}

/// The same sine as `c/fam_tuner.c` `pt_sine`: integer phase, odd polynomial, bit-identical.
pub fn sine(ph: u32) -> f32 {
    let mut x = ph as i32 as f32 * (1.0 / 2147483648.0);
    if x > 0.5 {
        x = 1.0 - x;
    } else if x < -0.5 {
        x = -1.0 - x;
    }
    let t = x * 3.14159265;
    let t2 = t * t;
    t * (1.0 + t2 * (-0.166666667 + t2 * (0.00833333333 + t2 * (-0.000198412698 + t2 * 2.75573192e-6))))
}

/// The C runner's layout: tuner state and internals in L, the YIN curve in R.
fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let mut t = Tuner::new();
    let on = c.extra("on", 0) as i64;
    let off = c.extra("off", -1) as i64;
    let on2 = c.extra("on2", -1) as i64;
    let mhz = c.extra("sine_mhz", 0);
    let amp = c.extra("sine_amp", 300) as f32 / 1000.0;
    let inc = (((mhz as u32 as u64) << 32) / 48_000_000) as u32;
    let mut ph = 0u32;
    blocks(il, ir, ol, or, |k, l, r, dry| {
        let k64 = k as i64;
        if k64 == on || k64 == on2 {
            t.set_active(true);
        }
        if k64 == off {
            t.set_active(false);
        }
        let mut d = *dry;
        if mhz > 0 {
            for x in d.iter_mut() {
                *x = amp * sine(ph);
                ph = ph.wrapping_add(inc);
            }
        }
        t.process(&d);
        let s = *t.state();
        let p = t.probe();
        l[0] = s.active as u8 as f32;
        l[1] = s.locked as u8 as f32;
        l[2] = s.midi_note as f32;
        l[3] = s.cents as f32;
        l[4] = s.freq_hz;
        l[5] = p.cents_smooth;
        l[6] = p.hold_blocks as f32;
        l[7] = p.yin_busy as u8 as f32;
        l[8] = p.yin_tau as f32;
        l[9] = p.since_start as f32;
        l[10] = p.run_sum;
        let snap = t.snap();
        for j in 11..48 {
            l[j] = snap[(k * 37 + j) % snap.len()];
        }
        let diff = t.diff();
        for j in 0..48 {
            r[j] = diff[(k * 48 + j) % diff.len()];
        }
    });
}
