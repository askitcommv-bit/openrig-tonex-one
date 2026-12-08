//! Tempo sync: the note values a synced knob can follow, and what they are at a tempo.

use serde::Serialize;

/// What a tempo-synced knob sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum TempoSync {
    /// An LFO rate (Hz): one cycle per note value.
    Rate,
    /// A delay time (ms): one note value.
    Time,
}

/// A note value, e.g. a dotted eighth.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TempoDiv {
    /// Stable id, also the label: `"1/8d"`.
    pub id: &'static str,
    /// Length in quarter notes (a dotted eighth is 0.75).
    pub beats: f32,
}

impl TempoDiv {
    /// Length in ms at `bpm` (quarter notes per minute).
    pub fn ms(&self, bpm: f32) -> f32 {
        60_000.0 / bpm * self.beats
    }

    /// One cycle per note value, in Hz.
    pub fn hz(&self, bpm: f32) -> f32 {
        1000.0 / self.ms(bpm)
    }

    pub fn by_id(id: &str) -> Option<&'static TempoDiv> {
        TEMPO_DIVS.iter().find(|d| d.id == id)
    }
}

/// The note values a synced knob offers, in menu order.
pub const TEMPO_DIVS: [TempoDiv; 11] = [
    TempoDiv { id: "1/1", beats: 4.0 },
    TempoDiv { id: "1/2", beats: 2.0 },
    TempoDiv { id: "1/2d", beats: 3.0 },
    TempoDiv { id: "1/4", beats: 1.0 },
    TempoDiv { id: "1/4d", beats: 1.5 },
    TempoDiv { id: "1/4t", beats: 2.0 / 3.0 },
    TempoDiv { id: "1/8", beats: 0.5 },
    TempoDiv { id: "1/8d", beats: 0.75 },
    TempoDiv { id: "1/8t", beats: 1.0 / 3.0 },
    TempoDiv { id: "1/16", beats: 0.25 },
    TempoDiv { id: "1/16t", beats: 1.0 / 6.0 },
];
