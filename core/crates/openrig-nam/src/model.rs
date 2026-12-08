//! The public, mono, streaming model.

use std::path::Path;

use serde_json::Value;

use crate::arch::{build, Dsp};
use crate::error::{NamError, Result};
use crate::file::{Version, VersionSupport};
use crate::metadata::Metadata;

/// Sample rate NAM assumes for files that do not state one.
pub const DEFAULT_SAMPLE_RATE: f64 = 48_000.0;

/// Default internal block size: [`NamModel::process`] splits longer buffers into blocks of
/// at most this many samples.
pub const DEFAULT_MAX_BLOCK: usize = 256;

/// A loaded `.nam` model, ready to process a mono signal sample by sample or block by block.
///
/// All memory is allocated by the constructors and by [`NamModel::set_max_block_size`];
/// [`NamModel::process`], [`NamModel::process_in_place`] and [`NamModel::reset`] do not
/// allocate. Output does not depend on how the signal is split into calls.
pub struct NamModel {
    dsp: Box<dyn Dsp>,
    version: Version,
    version_support: VersionSupport,
    architecture: String,
    sample_rate: Option<f64>,
    metadata: Metadata,
    max_block: usize,
    /// Zeros for prewarming, and a copy of the input for in-place processing.
    scratch_in: Vec<f32>,
    /// Discarded output while prewarming.
    scratch_out: Vec<f32>,
}

impl std::fmt::Debug for NamModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamModel")
            .field("architecture", &self.architecture)
            .field("version", &self.version)
            .field("sample_rate", &self.sample_rate)
            .field("max_block", &self.max_block)
            .finish_non_exhaustive()
    }
}

impl NamModel {
    /// Loads a `.nam` file.
    pub fn load(path: impl AsRef<Path>) -> Result<NamModel> {
        NamModel::from_bytes(&std::fs::read(path)?)
    }

    /// Loads a model from the bytes of a `.nam` file.
    pub fn from_bytes(bytes: &[u8]) -> Result<NamModel> {
        NamModel::from_json(&serde_json::from_slice::<Value>(bytes)?)
    }

    /// Loads a model from an already-parsed `.nam` JSON document.
    pub fn from_json(value: &Value) -> Result<NamModel> {
        let built = build(value, 0)?;
        let (inputs, outputs) = (built.dsp.num_inputs(), built.dsp.num_outputs());
        if inputs != 1 || outputs != 1 {
            return Err(NamError::UnsupportedChannels { inputs, outputs });
        }
        let mut model = NamModel {
            dsp: built.dsp,
            version: built.version,
            version_support: built.support,
            architecture: built.architecture,
            sample_rate: built.sample_rate,
            metadata: built.metadata,
            max_block: 0,
            scratch_in: Vec::new(),
            scratch_out: Vec::new(),
        };
        model.set_max_block_size(DEFAULT_MAX_BLOCK);
        Ok(model)
    }

    /// Processes `input` into `output` (same length), continuing from the previous call.
    ///
    /// # Panics
    /// If the two slices differ in length.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "NamModel::process: input and output lengths differ");
        let m = self.max_block;
        for (x, y) in input.chunks(m).zip(output.chunks_mut(m)) {
            self.dsp.process(x, y, x.len());
        }
    }

    /// Processes `buf` in place.
    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        let m = self.max_block;
        for chunk in buf.chunks_mut(m) {
            let n = chunk.len();
            self.scratch_in[..n].copy_from_slice(chunk);
            self.dsp.process(&self.scratch_in[..n], chunk, n);
        }
    }

    /// Clears all internal state and runs [`NamModel::prewarm_samples`] of silence through the
    /// model so that it starts from its settled, idle state (NAM's "prewarm"). Allocation-free,
    /// but costs as much CPU as processing that much audio (half a second for LSTMs).
    pub fn reset(&mut self) {
        self.dsp.clear();
        self.scratch_in.fill(0.0);
        let mut left = self.dsp.prewarm_samples();
        while left > 0 {
            let n = left.min(self.max_block);
            self.dsp.process(&self.scratch_in[..n], &mut self.scratch_out[..n], n);
            left -= n;
        }
    }

    /// Sets the largest block processed internally (longer buffers are split). Allocates and
    /// resets the model, so call it from a non-real-time thread. Values below 1 become 1.
    pub fn set_max_block_size(&mut self, max_block: usize) {
        let m = max_block.max(1);
        self.max_block = m;
        self.dsp.set_max_block(m);
        self.scratch_in = vec![0.0; m];
        self.scratch_out = vec![0.0; m];
        self.reset();
    }

    pub fn max_block_size(&self) -> usize {
        self.max_block
    }

    /// Silent samples [`NamModel::reset`] runs to settle the model (receptive field for
    /// convolutional models, half a second for LSTMs).
    pub fn prewarm_samples(&self) -> usize {
        self.dsp.prewarm_samples()
    }

    /// Sample rate the model was trained at, if the file states it. Feed the model audio at
    /// this rate; this crate does not resample.
    pub fn expected_sample_rate(&self) -> Option<f64> {
        self.sample_rate
    }

    /// [`NamModel::expected_sample_rate`], or 48 kHz (NAM's convention) when the file is silent.
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE)
    }

    /// Whether audio at `rate` Hz can be fed to the model without resampling.
    pub fn accepts_sample_rate(&self, rate: f64) -> bool {
        (self.sample_rate() - rate).abs() < 0.5
    }

    /// Top-level `architecture` field (e.g. `"WaveNet"`, `"LSTM"`, `"SlimmableContainer"`).
    pub fn architecture(&self) -> &str {
        &self.architecture
    }

    /// `.nam` format version of the file.
    pub fn version(&self) -> Version {
        self.version
    }

    pub fn version_support(&self) -> VersionSupport {
        self.version_support
    }

    /// The file's metadata. For a container whose top level lacks a field, the field comes from
    /// its largest submodel.
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// Output loudness (dB) of the capture, for level normalisation.
    pub fn loudness(&self) -> Option<f64> {
        self.metadata.loudness
    }

    /// dBu level that maps to 0 dBFS at the model input, when the capture was calibrated.
    pub fn input_level_dbu(&self) -> Option<f64> {
        self.metadata.input_level_dbu
    }

    /// dBu level that maps to 0 dBFS at the model output, when the capture was calibrated.
    pub fn output_level_dbu(&self) -> Option<f64> {
        self.metadata.output_level_dbu
    }

    /// Size-control breakpoints of a multi-size model (empty for single-size models): sizes
    /// below the first breakpoint select the smallest model, and so on.
    pub fn slimmable_breakpoints(&self) -> Vec<f64> {
        self.dsp.slimmable_breakpoints()
    }

    /// Whether the model has switchable sizes. Unlike [`NamModel::slimmable_breakpoints`] this
    /// does not allocate, so it is safe on the audio thread.
    pub fn is_slimmable(&self) -> bool {
        self.dsp.is_slimmable()
    }

    /// Picks a model size in `0.0..=1.0` (1 = full quality). Resets the model if the active
    /// submodel changes, which costs CPU (see [`NamModel::reset`]). Returns whether it changed.
    pub fn set_slimmable_size(&mut self, size: f64) -> bool {
        let changed = self.dsp.set_slimmable_size(size);
        if changed {
            self.reset();
        }
        changed
    }
}
