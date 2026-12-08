//! The `.nam` JSON envelope: `version`, `architecture`, `config`, `weights`, `sample_rate`,
//! `metadata`. Nested models (condition DSPs, container submodels, sequential stages) use the
//! same envelope, so this is parsed recursively.

use std::fmt;

use serde_json::Value;

use crate::error::{invalid, NamError, Result};
use crate::json::{opt, req};
use crate::metadata::Metadata;

/// Oldest `.nam` file version accepted (same bound as NeuralAmpModelerCore 0.6).
pub const EARLIEST_SUPPORTED_VERSION: Version = Version { major: 0, minor: 5, patch: 0 };
/// Newest `.nam` file version this crate fully understands (NeuralAmpModelerCore 0.6 reads up
/// to 0.7.0). Newer patch versions load with [`VersionSupport::Partial`].
pub const LATEST_SUPPORTED_VERSION: Version = Version { major: 0, minor: 7, patch: 0 };

/// A `.nam` file format version (`major.minor.patch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// Parses a strict `X.Y.Z` string.
    pub fn parse(s: &str) -> Option<Version> {
        let mut parts = s.split('.');
        let mut next = || -> Option<u32> {
            let p = parts.next()?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let v = Version { major: next()?, minor: next()?, patch: next()? };
        if parts.next().is_some() {
            return None;
        }
        Some(v)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// How well this crate understands a file's format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionSupport {
    /// The version is within the supported range.
    Full,
    /// A newer patch release than [`LATEST_SUPPORTED_VERSION`]: by the format's semver rules the
    /// model loads correctly, but some newer optional information may be ignored.
    Partial,
}

/// Classifies a version the same way NeuralAmpModelerCore does.
pub fn version_support(v: Version) -> Option<VersionSupport> {
    let latest = LATEST_SUPPORTED_VERSION;
    if v < EARLIEST_SUPPORTED_VERSION || v.major > latest.major || v.minor > latest.minor {
        return None;
    }
    if v > latest {
        return Some(VersionSupport::Partial);
    }
    Some(VersionSupport::Full)
}

/// One parsed model envelope.
pub(crate) struct Envelope<'a> {
    pub version: Version,
    pub support: VersionSupport,
    pub architecture: &'a str,
    pub config: &'a Value,
    pub weights: Vec<f32>,
    /// `None` when the file has no (or a non-positive) `sample_rate`; NAM treats such files
    /// as 48 kHz.
    pub sample_rate: Option<f64>,
    pub metadata: Metadata,
}

pub(crate) fn parse_envelope(v: &Value) -> Result<Envelope<'_>> {
    if !v.is_object() {
        return Err(invalid("a model must be a JSON object"));
    }
    let ctx = "model";
    let version_str = req(v, "version", ctx)?
        .as_str()
        .ok_or_else(|| invalid("model.version: expected a string"))?;
    let version =
        Version::parse(version_str).ok_or_else(|| NamError::UnsupportedVersion(version_str.to_owned()))?;
    let support = version_support(version).ok_or_else(|| NamError::UnsupportedVersion(version_str.to_owned()))?;
    let architecture = req(v, "architecture", ctx)?
        .as_str()
        .ok_or_else(|| invalid("model.architecture: expected a string"))?;
    let config = req(v, "config", ctx)?;
    let weights = req(v, "weights", ctx)?
        .as_array()
        .ok_or_else(|| invalid("model.weights: expected an array"))?
        .iter()
        .enumerate()
        .map(|(i, w)| {
            w.as_f64()
                .map(|x| x as f32)
                .ok_or_else(|| invalid(format!("model.weights[{i}] is not a number")))
        })
        .collect::<Result<Vec<f32>>>()?;
    let sample_rate = match opt(v, "sample_rate") {
        None => None,
        Some(x) => {
            let sr = x.as_f64().ok_or_else(|| invalid("model.sample_rate: expected a number"))?;
            (sr > 0.0).then_some(sr)
        }
    };
    Ok(Envelope {
        version,
        support,
        architecture,
        config,
        weights,
        sample_rate,
        metadata: Metadata::from_json(opt(v, "metadata")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_rules() {
        let p = |s| Version::parse(s).unwrap();
        assert_eq!(version_support(p("0.5.0")), Some(VersionSupport::Full));
        assert_eq!(version_support(p("0.5.4")), Some(VersionSupport::Full));
        assert_eq!(version_support(p("0.7.0")), Some(VersionSupport::Full));
        assert_eq!(version_support(p("0.7.3")), Some(VersionSupport::Partial));
        assert_eq!(version_support(p("0.8.0")), None);
        assert_eq!(version_support(p("1.0.0")), None);
        assert_eq!(version_support(p("0.4.9")), None);
        assert!(Version::parse("0.5").is_none());
        assert!(Version::parse("0.5.1.2").is_none());
        assert!(Version::parse("0.x.1").is_none());
    }
}
