//! The Rust side of each case: openrig-fx families driven exactly like the C runners.
//! One file per family; the C side is `c/fam_<family>.c`.

use crate::{Case, BLOCK};

pub mod gate;
pub mod comp;
pub mod drive;
pub mod eq;
pub mod filter;
pub mod modulation;
pub mod mod2;
pub mod pitch;
pub mod delay;
pub mod reverb;
pub mod acoustic;
pub mod freeze;
pub mod amp;
pub mod cab;
pub mod nam;
pub mod looper;
pub mod tuner;
pub mod engine;

pub type Runner = fn(&Case, &[f32], &[f32], &mut [f32], &mut [f32]);

pub fn runner(fam: &str) -> Option<Runner> {
    match fam {
        "gate" => gate::runner(),
        "comp" => comp::runner(),
        "drive" => drive::runner(),
        "eq" => eq::runner(),
        "filter" => filter::runner(),
        "mod" => modulation::runner(),
        "mod2" => mod2::runner(),
        "pitch" => pitch::runner(),
        "delay" => delay::runner(),
        "reverb" => reverb::runner(),
        "acoustic" => acoustic::runner(),
        "freeze" => freeze::runner(),
        "amp" => amp::runner(),
        "cab" => cab::runner(),
        "nam" => nam::runner(),
        "looper" => looper::runner(),
        "tuner" => tuner::runner(),
        "engine" => engine::runner(),
        _ => None,
    }
}

/// Calls `f(block_index, l, r, dry)` for each 48-sample block, copying in and out.
pub fn blocks(
    il: &[f32],
    ir: &[f32],
    ol: &mut [f32],
    or: &mut [f32],
    mut f: impl FnMut(usize, &mut [f32; BLOCK], &mut [f32; BLOCK], &[f32; BLOCK]),
) {
    for k in 0..il.len() / BLOCK {
        let s = k * BLOCK..(k + 1) * BLOCK;
        let mut l: [f32; BLOCK] = il[s.clone()].try_into().unwrap();
        let mut r: [f32; BLOCK] = ir[s.clone()].try_into().unwrap();
        let dry = l;
        f(k, &mut l, &mut r, &dry);
        ol[s.clone()].copy_from_slice(&l);
        or[s].copy_from_slice(&r);
    }
}
