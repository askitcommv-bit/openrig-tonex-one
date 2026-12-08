//! Error type for loading `.nam` files.

use std::fmt;

/// Everything that can go wrong while loading a model. Processing never fails.
#[derive(Debug)]
pub enum NamError {
    /// The file could not be read.
    Io(std::io::Error),
    /// The file is not valid JSON.
    Json(serde_json::Error),
    /// The JSON is valid but does not describe a model this crate understands
    /// (missing field, wrong type, inconsistent shapes, ...).
    InvalidFormat(String),
    /// The `version` field names a `.nam` format newer (or older) than this crate supports.
    UnsupportedVersion(String),
    /// The `architecture` field names an architecture this crate does not implement.
    UnsupportedArchitecture(String),
    /// The weight list does not have the length the configuration implies.
    WeightCount(String),
    /// The model is not mono in / mono out (only checked for the top-level model).
    UnsupportedChannels { inputs: usize, outputs: usize },
}

/// Short alias used throughout the crate.
pub type Result<T> = std::result::Result<T, NamError>;

impl fmt::Display for NamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NamError::Io(e) => write!(f, "cannot read model file: {e}"),
            NamError::Json(e) => write!(f, "model file is not valid JSON: {e}"),
            NamError::InvalidFormat(m) => write!(f, "invalid .nam model: {m}"),
            NamError::UnsupportedVersion(v) => write!(f, "unsupported .nam file version {v}"),
            NamError::UnsupportedArchitecture(a) => write!(f, "unsupported NAM architecture '{a}'"),
            NamError::WeightCount(m) => write!(f, "weight count mismatch: {m}"),
            NamError::UnsupportedChannels { inputs, outputs } => write!(
                f,
                "model has {inputs} input / {outputs} output channels; only mono (1/1) is supported"
            ),
        }
    }
}

impl std::error::Error for NamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NamError::Io(e) => Some(e),
            NamError::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for NamError {
    fn from(e: std::io::Error) -> Self {
        NamError::Io(e)
    }
}

impl From<serde_json::Error> for NamError {
    fn from(e: serde_json::Error) -> Self {
        NamError::Json(e)
    }
}

/// Shorthand for an [`NamError::InvalidFormat`].
pub(crate) fn invalid(msg: impl Into<String>) -> NamError {
    NamError::InvalidFormat(msg.into())
}
