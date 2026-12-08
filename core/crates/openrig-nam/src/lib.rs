//! # `openrig-nam`
//!
//! Real-time pure-Rust guitar rig DSP engine for **OpenRig Standalone** (and reusable across any
//! OpenRig desktop app):
//! - **Neural Amp Modeler (NAM) A1 & 2026 NAM A2** inference (`WaveNet`, `SlimmableContainer`,
//!   `LSTM`, `ConvNet`, `Linear`, `Sequential`) — zero external C++ build deps, zero audio-thread
//!   allocations.
//! - **WAV Cabinet IR Loader + Partitioned FFT Convolver** (16/24/32-bit PCM & 32-bit float WAV,
//!   auto-resampled, plus a built-in 4x12 studio cabinet IR).
//! - **Studio Guitar FX**: Noise Gate, 4-Band Tone Stack EQ, Cab HP/LP Filter, Stereo Delay,
//!   Stereo Reverb, and YIN Chromatic Guitar Tuner.
//! - **[`resample`]**: drift-free polyphase windowed-sinc resampler (fixed latency, no
//!   allocation after construction) and the round-trip planner used around NAM models and between
//!   device rates and a fixed-rate engine.
//! - **`RigEngine`** (feature `rig-engine`, on by default, **deprecated** since 1.1.0): drops
//!   straight into `openrig_audio::AudioRouteHandle::start_with_processor`. New code uses the
//!   `openrig-fx` engine.

mod arch;
pub mod dsp;
#[cfg(feature = "rig-engine")]
pub mod engine;
mod error;
mod file;
pub mod ir;
mod json;
mod metadata;
mod model;
mod nn;
pub mod resample;
pub mod tuner;
mod weights;

#[cfg(feature = "rig-engine")]
#[allow(deprecated)]
pub use engine::{LoadedIrInfo, LoadedNamInfo, RigEngine, RigHandle, RigMeters, RigParams};
pub use error::{NamError, Result};
pub use file::{
    version_support, Version, VersionSupport, EARLIEST_SUPPORTED_VERSION, LATEST_SUPPORTED_VERSION,
};
pub use ir::{DecodedIr, IrConvolver};
pub use metadata::Metadata;
pub use model::{NamModel, DEFAULT_MAX_BLOCK, DEFAULT_SAMPLE_RATE};
pub use tuner::{ChromaticTuner, TunerReading};

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "rig-engine")]
    use openrig_audio::AudioProcessor;
    use std::f32::consts::TAU;

    #[test]
    fn tuner_detects_a4_and_low_e2() {
        for &(freq, expected_note, expected_oct) in &[(440.0f32, "A", 4), (82.4069f32, "E", 2)] {
            let mut tuner = ChromaticTuner::new(48_000);
            let samples: Vec<f32> = (0..4096)
                .map(|i| (TAU * freq * i as f32 / 48_000.0).sin() * 0.5)
                .collect();
            tuner.push(&samples);
            let r = tuner.reading();
            assert!(r.valid, "tuner failed to lock on {freq} Hz");
            assert_eq!(r.note_name(), expected_note);
            assert_eq!(r.octave(), expected_oct);
            assert!(
                r.cents.abs() < 4.0,
                "expected <4 cents error on {freq} Hz, got {:.2} cents ({:.2} Hz)",
                r.cents,
                r.freq_hz
            );
        }
    }

    #[test]
    fn wav_ir_roundtrip_and_fft_convolution() {
        // Construct a minimal 16-bit mono 48 kHz WAV impulse [0.5, 0.25, -0.125]
        let pcm: [i16; 4] = [16384, 8192, -4096, 0];
        let data_bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data_bytes);

        let decoded = DecodedIr::from_wav_bytes(&wav).expect("decode wav");
        assert_eq!(decoded.sample_rate, 48_000);
        assert!((decoded.samples[0] - 0.5).abs() < 1e-3);
        assert!((decoded.samples[1] - 0.25).abs() < 1e-3);

        // Convolve a unit impulse with the FFT convolver (latency = 64 samples).
        let mut conv = IrConvolver::from_decoded(&decoded, 48_000);
        let mut buf = vec![0.0f32; 256];
        buf[0] = 1.0;
        conv.process_in_place(&mut buf);
        assert!((buf[64] - 0.5).abs() < 1e-3, "got {}", buf[64]);
        assert!((buf[65] - 0.25).abs() < 1e-3, "got {}", buf[65]);
        assert!((buf[66] + 0.125).abs() < 1e-3, "got {}", buf[66]);
    }

    #[test]
    #[cfg(feature = "rig-engine")]
    #[allow(deprecated)]
    fn rig_engine_processes_audio_cleanly() {
        let (mut engine, handle) = RigEngine::new(48_000);
        let params = RigParams {
            gate_enabled: false,
            eq_enabled: true,
            delay_enabled: true,
            reverb_enabled: true,
            tuner_enabled: true,
            ..RigParams::default()
        };
        handle.set_params(&params);

        engine.prepare(48_000, 128);
        let mut block = [[0.0f32; 2]; 128];
        for blk in 0..32 {
            for (i, frame) in block.iter_mut().enumerate() {
                let idx = blk * 128 + i;
                let s = (TAU * 440.0 * idx as f32 / 48_000.0).sin() * 0.4;
                *frame = [s, s];
            }
            engine.process(48_000, &mut block);
            for f in &block {
                assert!(f[0].is_finite() && f[1].is_finite());
                assert!(f[0].abs() <= 1.01 && f[1].abs() <= 1.01);
            }
        }
        let m = handle.meters();
        assert!(m.in_peak > 0.2);
        assert!(m.out_peak > 0.05);
        assert!(m.tuner.valid);
        assert_eq!(m.tuner.note_name(), "A");
    }
}
