//! Lock-free real-time chromatic guitar tuner using YIN pitch detection.
//!
//! Covers bass & 7/8-string guitar fundamentals down to ~55 Hz (A1) through ~1200 Hz (D6)
//! with sub-cent parabolic interpolation and zero allocations during audio processing.

const WINDOW_SIZE: usize = 2048;
const HOP_SIZE: usize = 512;
const HALF: usize = WINDOW_SIZE / 2;

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Current pitch readout from the chromatic tuner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TunerReading {
    /// True when a steady pitched note is detected above the noise floor.
    pub valid: bool,
    /// Detected fundamental frequency in Hz.
    pub freq_hz: f32,
    /// Nearest MIDI note number (`69` = A4 = 440 Hz).
    pub midi_note: i32,
    /// Deviation from nearest semitone in cents (`-50.0 ..= +50.0`).
    pub cents: f32,
}

impl Default for TunerReading {
    fn default() -> Self {
        Self {
            valid: false,
            freq_hz: 0.0,
            midi_note: 69,
            cents: 0.0,
        }
    }
}

impl TunerReading {
    /// Note name without octave (e.g. `"E"`, `"A"`, `"F#"`).
    pub fn note_name(self) -> &'static str {
        let idx = self.midi_note.rem_euclid(12) as usize;
        NOTE_NAMES[idx]
    }

    /// Octave number (e.g. `2` for low E2 = 82.4 Hz, `4` for A4 = 440 Hz).
    pub fn octave(self) -> i32 {
        self.midi_note.div_euclid(12) - 1
    }

    /// Formatted note + octave (e.g. `"E2"`, `"A4"`).
    pub fn label(self) -> String {
        if !self.valid {
            "—".into()
        } else {
            format!("{}{}", self.note_name(), self.octave())
        }
    }

    /// Builds a `TunerReading` from a raw frequency in Hz (`reference_a4` defaults to `440.0`).
    pub fn from_freq(freq_hz: f32, reference_a4: f32) -> Self {
        if !freq_hz.is_finite() || freq_hz <= 20.0 {
            return Self::default();
        }
        let midi_f = 69.0 + 12.0 * (freq_hz / reference_a4.max(400.0)).log2();
        let midi_note = midi_f.round() as i32;
        let cents = ((midi_f - midi_note as f32) * 100.0).clamp(-50.0, 50.0);
        Self {
            valid: true,
            freq_hz,
            midi_note,
            cents,
        }
    }
}

/// Real-time YIN pitch detector (pre-allocated scratch buffers).
pub struct ChromaticTuner {
    sample_rate: f32,
    ring: Vec<f32>,
    write: usize,
    since_hop: usize,
    frame: Vec<f32>,
    diff: Vec<f32>,
    cmnd: Vec<f32>,
    smooth_hz: f32,
    hold_frames: u8,
    reading: TunerReading,
}

impl ChromaticTuner {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000) as f32,
            ring: vec![0.0; WINDOW_SIZE],
            write: 0,
            since_hop: 0,
            frame: vec![0.0; WINDOW_SIZE],
            diff: vec![0.0; HALF],
            cmnd: vec![0.0; HALF],
            smooth_hz: 0.0,
            hold_frames: 0,
            reading: TunerReading::default(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000) as f32;
        self.ring.fill(0.0);
        self.write = 0;
        self.since_hop = 0;
        self.smooth_hz = 0.0;
        self.hold_frames = 0;
        self.reading = TunerReading::default();
    }

    pub fn reading(&self) -> TunerReading {
        self.reading
    }

    /// Feeds mono guitar samples into the tuner; updates [`ChromaticTuner::reading`] periodically.
    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.ring[self.write] = s;
            self.write = (self.write + 1) % WINDOW_SIZE;
            self.since_hop += 1;
            if self.since_hop >= HOP_SIZE {
                self.since_hop = 0;
                self.analyze();
            }
        }
    }

    fn analyze(&mut self) {
        // Linearize ring buffer newest-last and compute RMS energy.
        let mut energy = 0.0f32;
        for i in 0..WINDOW_SIZE {
            let s = self.ring[(self.write + i) % WINDOW_SIZE];
            self.frame[i] = s;
            energy += s * s;
        }
        let rms = (energy / WINDOW_SIZE as f32).sqrt();
        if rms < 0.004 {
            if self.hold_frames > 0 {
                self.hold_frames -= 1;
            } else {
                self.smooth_hz = 0.0;
                self.reading = TunerReading::default();
            }
            return;
        }

        // Tau bounds: ~55 Hz .. ~1200 Hz
        let tau_min = ((self.sample_rate / 1200.0).floor() as usize).clamp(16, HALF - 2);
        let tau_max = ((self.sample_rate / 55.0).ceil() as usize).clamp(tau_min + 2, HALF - 1);

        // YIN difference function + cumulative mean normalized difference (CMND).
        self.diff[0] = 0.0;
        self.cmnd[0] = 1.0;
        let mut running_sum = 0.0f32;

        for tau in 1..=tau_max {
            let mut sum = 0.0f32;
            let limit = HALF;
            for j in 0..limit {
                let d = self.frame[j] - self.frame[j + tau];
                sum += d * d;
            }
            self.diff[tau] = sum;
            running_sum += sum;
            self.cmnd[tau] = if running_sum > 1e-12 {
                sum * (tau as f32) / running_sum
            } else {
                1.0
            };
        }

        // Find first local minimum below threshold (0.14).
        let threshold = 0.14f32;
        let mut best_tau = None;
        let mut tau = tau_min;
        while tau < tau_max {
            if self.cmnd[tau] < threshold {
                while tau + 1 < tau_max && self.cmnd[tau + 1] < self.cmnd[tau] {
                    tau += 1;
                }
                best_tau = Some(tau);
                break;
            }
            tau += 1;
        }

        // Fallback to global minimum if clean enough (< 0.22).
        if best_tau.is_none() {
            let mut min_v = 0.22f32;
            for t in tau_min..tau_max {
                if self.cmnd[t] < min_v {
                    min_v = self.cmnd[t];
                    best_tau = Some(t);
                }
            }
        }

        let Some(t) = best_tau else {
            if self.hold_frames > 0 {
                self.hold_frames -= 1;
            } else {
                self.reading = TunerReading::default();
            }
            return;
        };

        // Parabolic interpolation around `t` for sub-cent precision.
        let refined_tau = if t > 1 && t + 1 < tau_max {
            let s0 = self.cmnd[t - 1];
            let s1 = self.cmnd[t];
            let s2 = self.cmnd[t + 1];
            let denom = 2.0 * (2.0 * s1 - s2 - s0);
            if denom.abs() > 1e-9 {
                let shift = ((s2 - s0) / denom).clamp(-0.5, 0.5);
                t as f32 + shift
            } else {
                t as f32
            }
        } else {
            t as f32
        };

        let hz = self.sample_rate / refined_tau.max(1.0);
        if !(50.0..=1300.0).contains(&hz) {
            return;
        }

        // Gentle smoothing if close to previous pitch; instant snap on new note.
        if self.smooth_hz > 0.0 && (hz - self.smooth_hz).abs() / self.smooth_hz < 0.04 {
            self.smooth_hz = self.smooth_hz * 0.65 + hz * 0.35;
        } else {
            self.smooth_hz = hz;
        }
        self.hold_frames = 8;
        self.reading = TunerReading::from_freq(self.smooth_hz, 440.0);
    }
}
