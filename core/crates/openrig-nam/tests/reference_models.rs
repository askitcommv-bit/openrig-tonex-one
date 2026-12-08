//! Real `.nam` files from NeuralAmpModelerCore's `example_models` (MIT, see
//! `data/LICENSE-NeuralAmpModelerCore`): the A1 "standard" WaveNet and the A2 slimmable release.
//! Their `reference/*.out.f32` outputs come from an independent PyTorch implementation of the
//! same models (carried over from `pod-hd-pro/crates/pod-nam`, which shares this inference code).

use std::path::PathBuf;

use openrig_nam::NamModel;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

fn load(name: &str) -> NamModel {
    NamModel::load(data(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn read_f32(name: &str) -> Vec<f32> {
    let bytes = std::fs::read(data(name)).unwrap();
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

#[test]
fn matches_independent_pytorch_reference() {
    for name in ["wavenet_a1_standard", "A2"] {
        let mut m = load(&format!("{name}.nam"));
        let x = read_f32(&format!("reference/{name}.in.f32"));
        let want = read_f32(&format!("reference/{name}.out.f32"));
        let mut y = vec![0.0; x.len()];
        m.process(&x, &mut y);
        let peak = want.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let worst = y.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{name}: max |error| {worst:e} against peak {peak}");
        assert!(peak > 1e-3, "{name}: reference output is silent");
        assert!(worst <= 1e-4 * peak.max(1.0), "{name}: max error {worst} (peak {peak})");
    }
}

#[test]
fn output_is_independent_of_block_size() {
    let x: Vec<f32> = read_f32("reference/wavenet_a1_standard.in.f32").into_iter().cycle().take(5000).collect();
    for name in ["wavenet_a1_standard.nam", "A2.nam"] {
        let mut m = load(name);
        let mut whole = vec![0.0; x.len()];
        m.process(&x, &mut whole);
        assert!(whole.iter().all(|v| v.is_finite()), "{name}: non-finite output");
        for chunk in [1usize, 7, 48, 512] {
            m.reset();
            let mut y = vec![0.0; x.len()];
            for (xc, yc) in x.chunks(chunk).zip(y.chunks_mut(chunk)) {
                m.process(xc, yc);
            }
            assert_eq!(y, whole, "{name}: chunks of {chunk} differ from one call");
        }
    }
}

#[test]
fn file_information() {
    let a1 = load("wavenet_a1_standard.nam");
    assert_eq!(a1.expected_sample_rate(), None);
    assert_eq!(a1.sample_rate(), 48000.0);
    assert!(!a1.is_slimmable());

    let a2 = load("A2.nam");
    assert_eq!(a2.architecture(), "SlimmableContainer");
    assert_eq!(a2.slimmable_breakpoints(), vec![0.5]);
    assert!(a2.is_slimmable());
}
