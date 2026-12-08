//! Feature-wise linear modulation (FiLM): `y = x * scale(c) + shift(c)`, where `scale` and
//! `shift` come from a 1x1 convolution of the conditioning signal `c`.

use crate::error::Result;
use crate::nn::conv::Conv1x1;
use crate::weights::WeightReader;

#[derive(Clone, Debug)]
pub(crate) struct Film {
    dim: usize,
    shift: bool,
    /// condition -> (shift ? 2 : 1) * dim; the scale rows come first.
    to_scale_shift: Conv1x1,
    scratch: Vec<f32>,
}

impl Film {
    pub fn load(cond_dim: usize, dim: usize, shift: bool, groups: usize, r: &mut WeightReader, ctx: &str) -> Result<Self> {
        let rows = if shift { 2 * dim } else { dim };
        let to_scale_shift = Conv1x1::load(cond_dim, rows, true, groups, r, ctx)?;
        Ok(Film { dim, shift, to_scale_shift, scratch: Vec::new() })
    }

    pub fn set_max_block(&mut self, max_block: usize) {
        self.scratch = vec![0.0; max_block * self.to_scale_shift.out_channels()];
    }

    /// `output = input * scale(cond) + shift(cond)` for `n` frames.
    pub fn apply(&mut self, input: &[f32], cond: &[f32], output: &mut [f32], n: usize) {
        self.to_scale_shift.process(cond, &mut self.scratch, n);
        let (d, rows) = (self.dim, self.to_scale_shift.out_channels());
        let cols = input[..n * d].chunks_exact(d).zip(self.scratch[..n * rows].chunks_exact(rows));
        for ((x, ss), y) in cols.zip(output[..n * d].chunks_exact_mut(d)) {
            let (scale, shift) = ss.split_at(d);
            if self.shift {
                for c in 0..d {
                    y[c] = x[c] * scale[c] + shift[c];
                }
            } else {
                for c in 0..d {
                    y[c] = x[c] * scale[c];
                }
            }
        }
    }

    /// In-place variant of [`Film::apply`].
    pub fn apply_in_place(&mut self, buf: &mut [f32], cond: &[f32], n: usize) {
        self.to_scale_shift.process(cond, &mut self.scratch, n);
        let (d, rows) = (self.dim, self.to_scale_shift.out_channels());
        for (y, ss) in buf[..n * d].chunks_exact_mut(d).zip(self.scratch[..n * rows].chunks_exact(rows)) {
            let (scale, shift) = ss.split_at(d);
            for c in 0..d {
                y[c] = y[c] * scale[c] + if self.shift { shift[c] } else { 0.0 };
            }
        }
    }
}
