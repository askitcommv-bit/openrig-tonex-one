//! 1x1 and dilated causal 1-D convolutions.
//!
//! Signals are frame-major: in a buffer with `rows` channels, sample `f` of channel `c` is at
//! `f * rows + c`, so each frame is a contiguous column. Weight matrices are stored
//! input-major (`w[j * out + o]`) so that `y += W x` streams input values through an output
//! accumulator (see [`crate::nn::kernel`]).

use crate::error::{invalid, Result};
use crate::nn::kernel::{by_width, mac, mac_dyn};
use crate::weights::WeightReader;

/// Reads a PyTorch-layout grouped weight tensor `(out, in / groups, k)` (flattened in that
/// order, as the NAM trainer exports it) into `k` dense input-major matrices.
/// Returns `k * inp * out` values; entry `[t][j][o]` is at `(t * inp + j) * out + o`.
fn read_grouped(inp: usize, out: usize, k: usize, groups: usize, r: &mut WeightReader, ctx: &str) -> Result<Vec<f32>> {
    if groups == 0 || !inp.is_multiple_of(groups) || !out.is_multiple_of(groups) {
        return Err(invalid(format!(
            "{ctx}: {inp} input / {out} output channels are not divisible by {groups} groups"
        )));
    }
    let (ipg, opg) = (inp / groups, out / groups);
    let src = r.take(out * ipg * k)?;
    let mut wt = vec![0.0; k * inp * out];
    let mut it = src.iter();
    for g in 0..groups {
        for i in 0..opg {
            for j in 0..ipg {
                for t in 0..k {
                    let (o, jj) = (g * opg + i, g * ipg + j);
                    wt[(t * inp + jj) * out + o] = *it.next().expect("sized by take");
                }
            }
        }
    }
    Ok(wt)
}

/// What a 1x1 convolution adds its product to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    /// `y = W x + b`
    Zero,
    /// `y += W x + b`
    Output,
    /// `y = r + W x + b`
    Residual,
}

/// Pointwise (kernel size 1) convolution: `y = W x + b`.
#[derive(Clone, Debug)]
pub(crate) struct Conv1x1 {
    inp: usize,
    out: usize,
    wt: Vec<f32>,
    bias: Vec<f32>,
}

impl Conv1x1 {
    pub fn load(inp: usize, out: usize, bias: bool, groups: usize, r: &mut WeightReader, ctx: &str) -> Result<Self> {
        let wt = read_grouped(inp, out, 1, groups, r, ctx)?;
        let bias = if bias { r.take(out)?.to_vec() } else { vec![0.0; out] };
        Ok(Conv1x1 { inp, out, wt, bias })
    }

    pub fn out_channels(&self) -> usize {
        self.out
    }

    /// `output = W input + b` for `n` frames.
    pub fn process(&self, input: &[f32], output: &mut [f32], n: usize) {
        self.run(Base::Zero, input, &[], output, n);
    }

    /// `output += W input + b` for `n` frames.
    pub fn accumulate(&self, input: &[f32], output: &mut [f32], n: usize) {
        self.run(Base::Output, input, &[], output, n);
    }

    /// `output = residual + W input + b` for `n` frames.
    pub fn process_residual(&self, input: &[f32], residual: &[f32], output: &mut [f32], n: usize) {
        self.run(Base::Residual, input, residual, output, n);
    }

    fn run(&self, base: Base, input: &[f32], residual: &[f32], output: &mut [f32], n: usize) {
        by_width!(self.out, O => self.run_fixed::<O>(base, input, residual, output, n),
                  self.run_dyn(base, input, residual, output, n))
    }

    #[inline(always)]
    fn run_fixed<const O: usize>(&self, base: Base, input: &[f32], residual: &[f32], output: &mut [f32], n: usize) {
        let i = self.inp;
        let bias: &[f32; O] = self.bias[..O].try_into().expect("bias has O entries");
        for f in 0..n {
            let y: &mut [f32; O] = (&mut output[f * O..f * O + O]).try_into().expect("O wide");
            let mut acc = *bias;
            match base {
                Base::Zero => {}
                Base::Output => (0..O).for_each(|o| acc[o] += y[o]),
                Base::Residual => (0..O).for_each(|o| acc[o] += residual[f * O + o]),
            }
            mac::<O>(&mut acc, &self.wt, &input[f * i..f * i + i]);
            *y = acc;
        }
    }

    fn run_dyn(&self, base: Base, input: &[f32], residual: &[f32], output: &mut [f32], n: usize) {
        let (i, o) = (self.inp, self.out);
        for f in 0..n {
            let y = &mut output[f * o..f * o + o];
            match base {
                Base::Zero => y.copy_from_slice(&self.bias),
                Base::Output => y.iter_mut().zip(&self.bias).for_each(|(y, b)| *y += b),
                Base::Residual => {
                    let r = &residual[f * o..f * o + o];
                    y.iter_mut().zip(r.iter().zip(&self.bias)).for_each(|(y, (r, b))| *y = r + b)
                }
            }
            mac_dyn(y, &self.wt, &input[f * i..f * i + i]);
        }
    }
}

/// Input history of a causal convolution: a power-of-two ring of frame columns, so reads at
/// any lag up to the receptive field never need copying.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    rows: usize,
    data: Vec<f32>,
    mask: usize,
    /// Column index where the next frame will be written (kept masked).
    pos: usize,
}

impl History {
    /// Sizes the ring to hold `lookback` past frames plus one block of `max_block` frames.
    /// Allocates and clears.
    pub fn configure(&mut self, rows: usize, lookback: usize, max_block: usize) {
        let cap = (lookback + max_block).max(1).next_power_of_two();
        self.rows = rows;
        self.data = vec![0.0; cap * rows];
        self.mask = cap - 1;
        self.pos = 0;
    }

    pub fn clear(&mut self) {
        self.data.fill(0.0);
        self.pos = 0;
    }

    /// Appends `n` frames.
    #[inline]
    pub fn write(&mut self, input: &[f32], n: usize) {
        let r = self.rows;
        for (f, col) in input[..n * r].chunks_exact(r).enumerate() {
            let at = ((self.pos + f) & self.mask) * r;
            self.data[at..at + r].copy_from_slice(col);
        }
        self.pos = (self.pos + n) & self.mask;
    }

    /// Column of the frame `back` frames before the most recently written one (0 = newest).
    #[inline(always)]
    pub fn back(&self, back: usize) -> &[f32] {
        let at = (self.pos.wrapping_sub(1 + back) & self.mask) * self.rows;
        &self.data[at..at + self.rows]
    }
}

/// Dilated causal convolution (NAM `Conv1D`):
/// `y[t] = b + sum_k W_k x[t - dilation * (kernel - 1 - k)]`.
#[derive(Clone, Debug)]
pub(crate) struct CausalConv {
    inp: usize,
    out: usize,
    kernel: usize,
    dilation: usize,
    /// `kernel` input-major matrices, see [`read_grouped`].
    wt: Vec<f32>,
    bias: Vec<f32>,
    hist: History,
}

impl CausalConv {
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        inp: usize,
        out: usize,
        kernel: usize,
        dilation: usize,
        bias: bool,
        groups: usize,
        r: &mut WeightReader,
        ctx: &str,
    ) -> Result<Self> {
        if kernel == 0 || dilation == 0 {
            return Err(invalid(format!("{ctx}: kernel size and dilation must be >= 1")));
        }
        let wt = read_grouped(inp, out, kernel, groups, r, ctx)?;
        let bias = if bias { r.take(out)?.to_vec() } else { vec![0.0; out] };
        Ok(CausalConv { inp, out, kernel, dilation, wt, bias, hist: History::default() })
    }

    /// Frames of past input this convolution looks at.
    pub fn lookback(&self) -> usize {
        self.dilation * (self.kernel - 1)
    }

    pub fn set_max_block(&mut self, max_block: usize) {
        let lb = self.lookback();
        self.hist.configure(self.inp, lb, max_block);
    }

    pub fn clear(&mut self) {
        self.hist.clear();
    }

    /// Pushes `n` input frames into the history and writes `n` output frames.
    pub fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        self.hist.write(input, n);
        by_width!(self.out, O => self.run_fixed::<O>(output, n), self.run_dyn(output, n))
    }

    #[inline(always)]
    fn run_fixed<const O: usize>(&self, output: &mut [f32], n: usize) {
        let (k, d, block) = (self.kernel, self.dilation, self.inp * O);
        let bias: &[f32; O] = self.bias[..O].try_into().expect("bias has O entries");
        for f in 0..n {
            let mut acc = *bias;
            // Frame f is (n - 1 - f) frames before the newest one written.
            let age = n - 1 - f;
            for t in 0..k {
                let x = self.hist.back(age + d * (k - 1 - t));
                mac::<O>(&mut acc, &self.wt[t * block..(t + 1) * block], x);
            }
            output[f * O..f * O + O].copy_from_slice(&acc);
        }
    }

    fn run_dyn(&self, output: &mut [f32], n: usize) {
        let (o, k, d, block) = (self.out, self.kernel, self.dilation, self.inp * self.out);
        for f in 0..n {
            let y = &mut output[f * o..f * o + o];
            y.copy_from_slice(&self.bias);
            let age = n - 1 - f;
            for t in 0..k {
                let x = self.hist.back(age + d * (k - 1 - t));
                mac_dyn(y, &self.wt[t * block..(t + 1) * block], x);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_layout_matches_pytorch_order() {
        // 2 in, 2 out, groups 2, kernel 2: torch weight (2, 1, 2) = [[w00, w01], [w10, w11]].
        let w = [1.0, 2.0, 3.0, 4.0];
        let mut r = WeightReader::new(&w);
        let mut c = CausalConv::load(2, 2, 2, 1, false, 2, &mut r, "t").unwrap();
        r.finish().unwrap();
        c.set_max_block(4);
        let mut y = [0.0; 4];
        // frames: [a0=1, b0=10], [a1=2, b1=20]
        c.process(&[1.0, 10.0, 2.0, 20.0], &mut y, 2);
        // out0[t] = 1*a[t-1] + 2*a[t]; out1[t] = 3*b[t-1] + 4*b[t]
        assert_eq!(y, [2.0, 40.0, 1.0 + 4.0, 30.0 + 80.0]);
    }

    #[test]
    fn residual_and_accumulate() {
        for width_padding in [0usize, 3] {
            // W = [[1,2],[3,4]], b = [0.5,-0.5]; optionally widened to a non-specialised width
            // (5 outputs) with zero rows, to exercise both kernel paths.
            let out = 2 + width_padding;
            let mut w = vec![1.0, 2.0, 3.0, 4.0];
            w.extend(std::iter::repeat_n(0.0, 2 * width_padding));
            w.extend([0.5, -0.5]);
            w.extend(std::iter::repeat_n(0.0, width_padding));
            let mut r = WeightReader::new(&w);
            let c = Conv1x1::load(2, out, true, 1, &mut r, "t").unwrap();
            r.finish().unwrap();
            let mut y = vec![0.0; out];
            c.process(&[1.0, 1.0], &mut y, 1);
            assert_eq!(&y[..2], [3.5, 6.5]);
            c.accumulate(&[1.0, 0.0], &mut y, 1);
            assert_eq!(&y[..2], [3.5 + 1.5, 6.5 + 2.5]);
            let res = vec![10.0; out];
            c.process_residual(&[0.0, 1.0], &res, &mut y, 1);
            assert_eq!(&y[..2], [12.5, 13.5]);
            assert!(y[2..].iter().all(|&v| v == 10.0));
        }
    }
}
