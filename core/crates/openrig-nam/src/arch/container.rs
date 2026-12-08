//! "SlimmableContainer": several complete models of increasing size, one active at a time.
//! This is how the A2 release ships its full and lighter variants in one file.
//!
//! `config.submodels` is a list of `{ "max_value": v, "model": <complete .nam model> }` sorted by
//! ascending `max_value`; the last must have `max_value >= 1`. A size `s` in `0..=1` selects the
//! first submodel with `s < max_value` (the last one otherwise). The largest model is active
//! after loading.

use serde_json::Value;

use crate::arch::{build, check_child_rate, Dsp};
use crate::error::{invalid, Result};
use crate::json::{array_field, f64_field, req};
use crate::metadata::Metadata;

struct Submodel {
    max_value: f64,
    dsp: Box<dyn Dsp>,
    metadata: Metadata,
}

pub(crate) struct Container {
    submodels: Vec<Submodel>,
    active: usize,
}

impl Container {
    pub fn build(cfg: &Value, sample_rate: Option<f64>, depth: usize) -> Result<Container> {
        let ctx = "SlimmableContainer";
        let list = array_field(cfg, "submodels", ctx)?;
        if list.is_empty() {
            return Err(invalid("SlimmableContainer: no submodels"));
        }
        let mut submodels: Vec<Submodel> = Vec::with_capacity(list.len());
        for (i, entry) in list.iter().enumerate() {
            let sctx = format!("{ctx}.submodels[{i}]");
            let max_value = f64_field(entry, "max_value", &sctx)?;
            let built = build(req(entry, "model", &sctx)?, depth + 1)?;
            check_child_rate(sample_rate, built.sample_rate, &sctx)?;
            if built.dsp.num_inputs() != 1 || built.dsp.num_outputs() != 1 {
                return Err(invalid(format!("{sctx}: submodels must be mono in / mono out")));
            }
            if submodels.last().is_some_and(|p| max_value <= p.max_value) {
                return Err(invalid(format!("{ctx}: submodels must be sorted by ascending max_value")));
            }
            submodels.push(Submodel { max_value, dsp: built.dsp, metadata: built.metadata });
        }
        if submodels.last().expect("non-empty").max_value < 1.0 {
            return Err(invalid(format!("{ctx}: the last submodel's max_value must be >= 1")));
        }
        let active = submodels.len() - 1;
        Ok(Container { submodels, active })
    }

    /// Metadata of the default (largest) submodel.
    pub fn default_metadata(&self) -> &Metadata {
        &self.submodels.last().expect("non-empty").metadata
    }

    fn index_for(&self, size: f64) -> usize {
        self.submodels
            .iter()
            .position(|s| size < s.max_value)
            .unwrap_or(self.submodels.len() - 1)
    }
}

impl Dsp for Container {
    fn num_inputs(&self) -> usize {
        1
    }

    fn num_outputs(&self) -> usize {
        1
    }

    fn set_max_block(&mut self, m: usize) {
        for s in &mut self.submodels {
            s.dsp.set_max_block(m);
        }
    }

    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize) {
        self.submodels[self.active].dsp.process(input, output, n);
    }

    fn clear(&mut self) {
        for s in &mut self.submodels {
            s.dsp.clear();
        }
    }

    fn prewarm_samples(&self) -> usize {
        self.submodels[self.active].dsp.prewarm_samples()
    }

    fn slimmable_breakpoints(&self) -> Vec<f64> {
        let n = self.submodels.len();
        self.submodels[..n - 1].iter().map(|s| s.max_value).collect()
    }

    fn is_slimmable(&self) -> bool {
        self.submodels.len() > 1
    }

    fn set_slimmable_size(&mut self, size: f64) -> bool {
        let idx = self.index_for(size);
        let changed = idx != self.active;
        self.active = idx;
        changed
    }
}
