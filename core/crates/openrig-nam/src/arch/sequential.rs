//! "Sequential": complete child models run one after another. `config.models` is a list of
//! complete `.nam` models; the top-level `weights` list is empty.

use serde_json::Value;

use crate::arch::{build, check_child_rate, Dsp};
use crate::error::{invalid, Result};
use crate::json::array_field;

pub(crate) struct Sequential {
    models: Vec<Box<dyn Dsp>>,
    /// Output buffer of every stage but the last.
    stages: Vec<Vec<f32>>,
}

impl Sequential {
    pub fn build(cfg: &Value, sample_rate: Option<f64>, depth: usize) -> Result<Sequential> {
        let list = array_field(cfg, "models", "Sequential")?;
        if list.is_empty() {
            return Err(invalid("Sequential: no models"));
        }
        let mut models: Vec<Box<dyn Dsp>> = Vec::with_capacity(list.len());
        for (i, m) in list.iter().enumerate() {
            let ctx = format!("Sequential.models[{i}]");
            let built = build(m, depth + 1)?;
            check_child_rate(sample_rate, built.sample_rate, &ctx)?;
            if let Some(prev) = models.last() {
                if prev.num_outputs() != built.dsp.num_inputs() {
                    return Err(invalid(format!("{ctx}: input channels do not match the previous model's outputs")));
                }
            }
            models.push(built.dsp);
        }
        Ok(Sequential { models, stages: Vec::new() })
    }
}

impl Dsp for Sequential {
    fn num_inputs(&self) -> usize {
        self.models[0].num_inputs()
    }

    fn num_outputs(&self) -> usize {
        self.models.last().expect("non-empty").num_outputs()
    }

    fn set_max_block(&mut self, m: usize) {
        for model in &mut self.models {
            model.set_max_block(m);
        }
        let n = self.models.len();
        self.stages = self.models[..n - 1].iter().map(|d| vec![0.0; m * d.num_outputs()]).collect();
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        let last = self.models.len() - 1;
        for (i, model) in self.models.iter_mut().enumerate() {
            let (done, rest) = self.stages.split_at_mut(i.min(last));
            let src: &[f32] = if i == 0 { input } else { &done[i - 1] };
            if i == last {
                model.process(src, output, n);
            } else {
                model.process(src, &mut rest[0], n);
            }
        }
    }

    fn clear(&mut self) {
        for m in &mut self.models {
            m.clear();
        }
    }

    fn prewarm_samples(&self) -> usize {
        self.models.iter().map(|m| m.prewarm_samples()).sum()
    }
}
