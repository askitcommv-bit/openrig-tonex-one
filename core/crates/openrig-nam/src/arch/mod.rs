//! The model architectures and the factory that builds one from a `.nam` envelope.

use serde_json::Value;

use crate::error::{invalid, NamError, Result};
use crate::file::{parse_envelope, Version, VersionSupport};
use crate::metadata::Metadata;

pub(crate) mod container;
pub(crate) mod convnet;
pub(crate) mod linear;
pub(crate) mod lstm;
pub(crate) mod sequential;
pub(crate) mod wavenet;

/// Nesting limit for models that contain models (condition DSPs, containers, sequences).
const MAX_DEPTH: usize = 8;

/// A streaming model. Buffers are frame-major (`frame * channels + channel`).
///
/// Contract: after [`Dsp::set_max_block`], [`Dsp::process`] must not allocate and must accept
/// any `n` in `1..=max_block`, producing the same output however a signal is split into blocks.
pub(crate) trait Dsp: Send {
    fn num_inputs(&self) -> usize;
    fn num_outputs(&self) -> usize;
    /// Sizes internal buffers for blocks of up to `max_block` frames. Allocates, and clears
    /// all state.
    fn set_max_block(&mut self, max_block: usize);
    /// Processes `n` frames.
    fn process(&mut self, input: &[f32], output: &mut [f32], n: usize);
    /// Returns all state (convolution history, recurrent state) to its initial value.
    fn clear(&mut self);
    /// Silent frames to run after [`Dsp::clear`] so the model settles to its idle state.
    fn prewarm_samples(&self) -> usize;
    /// Normalised size-control breakpoints for models with switchable sizes.
    fn slimmable_breakpoints(&self) -> Vec<f64> {
        Vec::new()
    }
    /// Whether [`Dsp::slimmable_breakpoints`] is non-empty, without allocating.
    fn is_slimmable(&self) -> bool {
        false
    }
    /// Selects a model size in `0.0..=1.0`. Returns `true` if the active model changed (the
    /// caller must then reset).
    fn set_slimmable_size(&mut self, _size: f64) -> bool {
        false
    }
}

/// A model built from one envelope, with what the envelope said about it.
pub(crate) struct Built {
    pub dsp: Box<dyn Dsp>,
    pub version: Version,
    pub support: VersionSupport,
    pub architecture: String,
    pub sample_rate: Option<f64>,
    pub metadata: Metadata,
}

/// Builds the model described by one `.nam` envelope (`depth` = nesting level).
pub(crate) fn build(v: &Value, depth: usize) -> Result<Built> {
    if depth > MAX_DEPTH {
        return Err(invalid("models are nested too deeply"));
    }
    let env = parse_envelope(v)?;
    let sr = env.sample_rate;
    let mut metadata = env.metadata;
    let dsp: Box<dyn Dsp> = match env.architecture {
        "WaveNet" => Box::new(wavenet::WaveNet::build(env.config, &env.weights, sr, depth)?),
        "LSTM" => Box::new(lstm::Lstm::build(env.config, &env.weights, sr)?),
        "Linear" => Box::new(linear::Linear::build(env.config, &env.weights)?),
        "ConvNet" => Box::new(convnet::ConvNet::build(env.config, &env.weights)?),
        "SlimmableContainer" => {
            let c = container::Container::build(env.config, sr, depth)?;
            metadata.fill_missing_from(c.default_metadata());
            Box::new(c)
        }
        "Sequential" => Box::new(sequential::Sequential::build(env.config, sr, depth)?),
        other => return Err(NamError::UnsupportedArchitecture(other.to_owned())),
    };
    Ok(Built {
        dsp,
        version: env.version,
        support: env.support,
        architecture: env.architecture.to_owned(),
        sample_rate: sr,
        metadata,
    })
}

/// Checks that a nested model's sample rate agrees with its parent's (unknown matches anything,
/// as in NeuralAmpModelerCore's containers).
pub(crate) fn check_child_rate(parent: Option<f64>, child: Option<f64>, ctx: &str) -> Result<()> {
    match (parent, child) {
        (Some(p), Some(c)) if p != c => {
            Err(invalid(format!("{ctx}: nested model runs at {c} Hz but its parent at {p} Hz")))
        }
        _ => Ok(()),
    }
}
