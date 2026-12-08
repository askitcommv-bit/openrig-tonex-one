//! The optional `metadata` block of a `.nam` file.

use serde_json::Value;

use crate::json::opt;

/// Descriptive and calibration data written by the NAM trainer. Every field is optional:
/// older files and hand-made files often carry none of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    /// Loudness of the model's output for the trainer's standard test signal, in dB
    /// (used by players for output normalisation).
    pub loudness: Option<f64>,
    /// Trainer-estimated gain of the captured gear (a 0..1 "how driven" figure).
    pub gain: Option<f64>,
    /// Analog level (dBu) that corresponds to digital full scale (0 dBFS) at the model input
    /// when it was captured. Used to match interface input level to the capture.
    pub input_level_dbu: Option<f64>,
    /// Analog level (dBu) that corresponds to 0 dBFS at the model output when captured.
    pub output_level_dbu: Option<f64>,
    pub name: Option<String>,
    pub modeled_by: Option<String>,
    pub gear_type: Option<String>,
    pub gear_make: Option<String>,
    pub gear_model: Option<String>,
    pub tone_type: Option<String>,
    /// The whole metadata object as found in the file (training details, dates, ...).
    pub raw: Value,
}

impl Metadata {
    pub(crate) fn from_json(v: Option<&Value>) -> Metadata {
        let Some(v) = v.filter(|v| v.is_object()) else {
            return Metadata::default();
        };
        let num = |k: &str| opt(v, k).and_then(Value::as_f64);
        let text = |k: &str| opt(v, k).and_then(Value::as_str).map(str::to_owned);
        Metadata {
            loudness: num("loudness"),
            gain: num("gain"),
            input_level_dbu: num("input_level_dbu"),
            output_level_dbu: num("output_level_dbu"),
            name: text("name"),
            modeled_by: text("modeled_by"),
            gear_type: text("gear_type"),
            gear_make: text("gear_make"),
            gear_model: text("gear_model"),
            tone_type: text("tone_type"),
            raw: v.clone(),
        }
    }

    /// Fills every field that is `None` here from `other` (used when a container file has no
    /// top-level metadata of its own).
    pub(crate) fn fill_missing_from(&mut self, other: &Metadata) {
        fn fill<T: Clone>(a: &mut Option<T>, b: &Option<T>) {
            if a.is_none() {
                a.clone_from(b);
            }
        }
        fill(&mut self.loudness, &other.loudness);
        fill(&mut self.gain, &other.gain);
        fill(&mut self.input_level_dbu, &other.input_level_dbu);
        fill(&mut self.output_level_dbu, &other.output_level_dbu);
        fill(&mut self.name, &other.name);
        fill(&mut self.modeled_by, &other.modeled_by);
        fill(&mut self.gear_type, &other.gear_type);
        fill(&mut self.gear_make, &other.gear_make);
        fill(&mut self.gear_model, &other.gear_model);
        fill(&mut self.tone_type, &other.tone_type);
        if self.raw.is_null() {
            self.raw = other.raw.clone();
        }
    }
}
