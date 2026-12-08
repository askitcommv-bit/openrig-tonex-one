//! NAM "ConvNet": blocks of (kernel-2 dilated causal conv, optional batch norm, activation),
//! then a linear head.
//!
//! Weight order per block: conv weights (bias only without batch norm), then, with batch
//! norm, running mean, running variance, weight, bias (each `channels` long) and epsilon.
//! Then the head matrix `(out, channels)` row-major and its bias.

use serde_json::Value;

use crate::arch::Dsp;
use crate::error::{invalid, Result};
use crate::json::{bool_field, positive_field, positive_or, req, usize_array};
use crate::nn::activation::Activation;
use crate::nn::conv::{CausalConv, Conv1x1};
use crate::weights::WeightReader;

struct Block {
    conv: CausalConv,
    /// Folded batch norm: `y = x * scale + loc`.
    norm: Option<(Vec<f32>, Vec<f32>)>,
    out: Vec<f32>,
}

pub(crate) struct ConvNet {
    in_channels: usize,
    out_channels: usize,
    channels: usize,
    act: Activation,
    blocks: Vec<Block>,
    head: Conv1x1,
    prewarm: usize,
}

impl ConvNet {
    pub fn build(cfg: &Value, weights: &[f32]) -> Result<ConvNet> {
        let ctx = "ConvNet";
        let channels = positive_field(cfg, "channels", ctx)?;
        let dilations = usize_array(cfg, "dilations", ctx)?;
        if dilations.is_empty() || dilations.contains(&0) {
            return Err(invalid("ConvNet: dilations must be a non-empty list of positive integers"));
        }
        let batchnorm = bool_field(cfg, "batchnorm", ctx)?;
        let act = Activation::from_json(req(cfg, "activation", ctx)?, ctx)?;
        act.check_channels(channels, ctx)?;
        let groups = positive_or(cfg, "groups", 1, ctx)?;
        let in_channels = positive_or(cfg, "in_channels", 1, ctx)?;
        let out_channels = positive_or(cfg, "out_channels", 1, ctx)?;

        let mut r = WeightReader::new(weights);
        let mut blocks = Vec::with_capacity(dilations.len());
        for (i, &d) in dilations.iter().enumerate() {
            let cin = if i == 0 { in_channels } else { channels };
            let conv = CausalConv::load(cin, channels, 2, d, !batchnorm, groups, &mut r, ctx)?;
            let norm = if batchnorm {
                let mean = r.take(channels)?;
                let var = r.take(channels)?;
                let weight = r.take(channels)?;
                let bias = r.take(channels)?;
                let eps = r.next()?;
                let scale: Vec<f32> = weight.iter().zip(var).map(|(w, v)| w / (eps + v).sqrt()).collect();
                let loc = bias.iter().zip(&scale).zip(mean).map(|((b, s), m)| b - s * m).collect();
                Some((scale, loc))
            } else {
                None
            };
            blocks.push(Block { conv, norm, out: Vec::new() });
        }
        let head = Conv1x1::load(channels, out_channels, true, 1, &mut r, ctx)?;
        r.finish()?;
        let prewarm = 1 + dilations.iter().sum::<usize>();
        Ok(ConvNet { in_channels, out_channels, channels, act, blocks, head, prewarm })
    }
}

impl Dsp for ConvNet {
    fn num_inputs(&self) -> usize {
        self.in_channels
    }

    fn num_outputs(&self) -> usize {
        self.out_channels
    }

    fn set_max_block(&mut self, m: usize) {
        for b in &mut self.blocks {
            b.conv.set_max_block(m);
            b.out = vec![0.0; m * self.channels];
        }
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        let ch = self.channels;
        for i in 0..self.blocks.len() {
            let (done, rest) = self.blocks.split_at_mut(i);
            let block = &mut rest[0];
            let src: &[f32] = done.last().map_or(input, |p| &p.out);
            block.conv.process(src, &mut block.out, n);
            if let Some((scale, loc)) = &block.norm {
                for col in block.out[..n * ch].chunks_exact_mut(ch) {
                    for ((x, s), l) in col.iter_mut().zip(scale).zip(loc) {
                        *x = *x * s + l;
                    }
                }
            }
            self.act.apply(&mut block.out[..n * ch], ch);
        }
        let last = &self.blocks.last().expect("non-empty").out;
        self.head.process(last, output, n);
    }

    fn clear(&mut self) {
        for b in &mut self.blocks {
            b.conv.clear();
        }
    }

    fn prewarm_samples(&self) -> usize {
        self.prewarm
    }
}
