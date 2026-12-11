use std::sync::Arc;

use super::{blocks, Runner};
use crate::Case;
use openrig_fx::block::FxBlock;
use openrig_fx::dsp::cab::{Cab, CabIr, CabMic};

pub fn runner() -> Option<Runner> {
    Some(run)
}

const MIC_KEYS: [&str; 12] = ["m1t", "m1p", "m1a", "m1d", "m2t", "m2p", "m2a", "m2d", "mb", "ph", "rm", "fl"];

fn mic_from(f: [u8; 12]) -> CabMic {
    CabMic {
        mic1_type: f[0],
        mic1_pos: f[1],
        mic1_angle: f[2],
        mic1_dist: f[3],
        mic2_type: f[4],
        mic2_pos: f[5],
        mic2_angle: f[6],
        mic2_dist: f[7],
        mic_blend: f[8],
        mic2_phase: f[9],
        room_mix: f[10],
        flags: f[11],
    }
}

/// Same rule as `fam_cab.c` `mic_at`.
fn mic_at(c: &Case, unit: usize, blk: usize) -> CabMic {
    let d = CabMic::default_for(unit);
    let mut f = [
        d.mic1_type, d.mic1_pos, d.mic1_angle, d.mic1_dist, d.mic2_type, d.mic2_pos, d.mic2_angle, d.mic2_dist,
        d.mic_blend, d.mic2_phase, d.room_mix, d.flags,
    ];
    for (v, k) in f.iter_mut().zip(MIC_KEYS) {
        *v = c.extra(k, *v as i32) as u8;
    }
    let chg = c.extra("chg", -1);
    if chg >= 0 && blk as i32 >= chg {
        for (v, k) in f.iter_mut().zip(MIC_KEYS) {
            *v = c.extra(&format!("q{k}"), *v as i32) as u8;
        }
    }
    mic_from(f)
}

/// Synthetic IR `id` (1, 2: 1024 samples; 3: 2048), integer-only, same as `fam_cab.c` `make_irs`.
pub fn synthetic_ir(id: usize) -> (Vec<i16>, f32) {
    const SEED: [u32; 4] = [0, 0x1234, 0xBEEF, 0xC0FFEE];
    const LEN: [usize; 4] = [0, 1024, 1024, 2048];
    const SHIFT: [u32; 4] = [0, 6, 5, 9];
    // exact binary fractions, equal to the C literals: 0.75, 0.5 and 0.375 of 2^-15
    const SCALE: [f32; 4] = [0.0, 0.75 / 32768.0, 0.5 / 32768.0, 0.375 / 32768.0];
    let mut s = SEED[id];
    let mut amp: i32 = 32767;
    let mut pcm = vec![0i16; LEN[id]];
    for p in pcm.iter_mut() {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let v = (s >> 16) as i32 - 32768;
        *p = ((v * amp) >> 15) as i16;
        amp -= amp >> SHIFT[id];
        if amp < 64 {
            amp = 64;
        }
    }
    pcm[0] = 30000;
    pcm[3] = if id == 2 { 20000 } else { -12000 };
    (pcm, SCALE[id])
}

fn prepared(id: i32) -> Option<Arc<CabIr>> {
    if !(1..=3).contains(&id) {
        return None;
    }
    let (pcm, scale) = synthetic_ir(id as usize);
    CabIr::from_pcm(&pcm, scale).map(Arc::new)
}

fn run(c: &Case, il: &[f32], ir: &[f32], ol: &mut [f32], or: &mut [f32]) {
    let unit = if c.extra("unit", 0) != 0 { 1 } else { 0 };
    let chain = c.extra("chain", 0) != 0;
    let swap = c.extra("swap", -1);
    let chg2 = c.extra("chg2", -1);
    let mut cab = Cab::new();
    let mut cab2 = Cab::new();
    // IRs are prepared off the audio thread; old ones come back to be dropped here
    let mut returned = Vec::new();
    if let Some(x) = prepared(c.extra("ir", 0)) {
        returned.extend(cab.set_ir(0, x));
    }
    if unit == 0 {
        if let Some(x) = prepared(c.extra("ir2", 0)) {
            returned.extend(cab.set_ir(1, x));
        }
    }
    let swap_ir = prepared(c.extra("swapir", 0));
    let mic2 = CabMic::default_for(1);
    blocks(il, ir, ol, or, |k, l, r, _dry| {
        let (mut sub, p) = c.knobs_at(k);
        if chg2 >= 0 && k as i32 >= chg2 {
            sub = c.extra("q2sub", sub as i32) as u8;
        }
        if k as i32 == swap && c.extra("ir", 0) > 0 {
            if let Some(x) = swap_ir.clone() {
                returned.extend(cab.set_ir(0, x));
            }
        }
        let mic = mic_at(c, unit, k);
        cab.process(l, r, &FxBlock::new(sub, p), &mic);
        if chain {
            cab2.process(l, r, &FxBlock::new(c.extra("sub2", 2) as u8, p), &mic2);
        }
    });
    drop(returned);
}
