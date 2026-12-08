//! FIR filter ("Linear" architecture: a learned impulse response).
//!
//! Weights: for equal input/output counts, one shared impulse response of `receptive_field`
//! taps followed by one optional shared bias; for 1-to-M or N-to-1, `max(in, out)` responses
//! followed by one bias per output. Taps are in causal order (tap 0 multiplies the current
//! sample). Direct convolution only; no resampling to other rates.

use serde_json::Value;

use crate::arch::Dsp;
use crate::error::{invalid, Result};
use crate::json::{bool_field, positive_field, positive_or};
use crate::nn::conv::History;
use crate::weights::WeightReader;

pub(crate) struct Linear {
    in_channels: usize,
    out_channels: usize,
    taps: usize,
    /// `responses` impulse responses, each reversed so index 0 multiplies the oldest sample.
    reversed: Vec<Vec<f32>>,
    bias: Vec<f32>,
    hist: History,
}

impl Linear {
    pub fn build(cfg: &Value, weights: &[f32]) -> Result<Linear> {
        let ctx = "Linear";
        let taps = positive_field(cfg, "receptive_field", ctx)?;
        let has_bias = bool_field(cfg, "bias", ctx)?;
        let in_channels = positive_or(cfg, "in_channels", 1, ctx)?;
        let out_channels = positive_or(cfg, "out_channels", 1, ctx)?;
        if in_channels != out_channels && in_channels != 1 && out_channels != 1 {
            return Err(invalid("Linear: unequal channel counts need one side to be mono"));
        }
        let responses = if in_channels == out_channels { 1 } else { in_channels.max(out_channels) };
        let mut r = WeightReader::new(weights);
        let reversed = (0..responses)
            .map(|_| r.take(taps).map(|ir| ir.iter().rev().copied().collect()))
            .collect::<Result<Vec<Vec<f32>>>>()?;
        let bias = match (has_bias, responses) {
            (false, _) => vec![0.0; out_channels],
            (true, 1) => vec![r.next()?; out_channels],
            (true, _) => r.take(out_channels)?.to_vec(),
        };
        r.finish()?;
        Ok(Linear { in_channels, out_channels, taps, reversed, bias, hist: History::default() })
    }
}

impl Dsp for Linear {
    fn num_inputs(&self) -> usize {
        self.in_channels
    }

    fn num_outputs(&self) -> usize {
        self.out_channels
    }

    fn set_max_block(&mut self, max_block: usize) {
        self.hist.configure(self.in_channels, self.taps - 1, max_block);
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        self.hist.write(input, n);
        let (ni, no) = (self.in_channels, self.out_channels);
        let paths = ni.max(no);
        for (f, y) in output[..n * no].chunks_exact_mut(no).enumerate() {
            y.copy_from_slice(&self.bias);
            let age = n - 1 - f;
            for p in 0..paths {
                let (ci, co) = (if ni == 1 { 0 } else { p }, if no == 1 { 0 } else { p });
                let ir = &self.reversed[if self.reversed.len() == 1 { 0 } else { p }];
                let mut acc = 0.0;
                for (t, w) in ir.iter().enumerate() {
                    acc += w * self.hist.back(age + self.taps - 1 - t)[ci];
                }
                y[co] += acc;
            }
        }
    }

    fn clear(&mut self) {
        self.hist.clear();
    }

    fn prewarm_samples(&self) -> usize {
        0
    }
}
