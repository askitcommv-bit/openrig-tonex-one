//! Quantitative DSP audio analysis across every distinct effect engine, amp sim, cab IR convolver,
//! and NAM capture architecture (A1 WaveNet & 2026 A2) in `openrig-fx` / `openrig-nam`.
//!
//! Tests one representative per distinct DSP code path (avoiding redundant models sharing the same
//! algorithm) and prints measured metrics (RMS, Peak, DC offset, THD, spectral tilt, stereo width,
//! decay tail, latency/echo timing, and tuner accuracy).

use std::f32::consts::TAU;
use std::path::PathBuf;
use std::sync::Arc;

use openrig_fx::catalog;
use openrig_fx::chain::{Chain, ChainBlock, Lane, SplitCfg};
use openrig_fx::dsp::cab::{Cab, CabIr};
use openrig_fx::dsp::nam::{Nam, NamSlot};
use openrig_fx::engine::ChainEngine;

const SR: f32 = 48_000.0;

fn resolve_catalog(id: &str) -> Option<(openrig_fx::block::Family, u8)> {
    catalog::model(id).map(|m| (m.family, m.sub))
}

fn db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum: f64 = buf.iter().map(|&x| (x as f64) * (x as f64)).sum();
    (sum / buf.len() as f64).sqrt() as f32
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, &x| m.max(x.abs()))
}

fn dc_offset(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum: f64 = buf.iter().map(|&x| x as f64).sum();
    (sum / buf.len() as f64) as f32
}

fn assert_clean_audio(name: &str, l: &[f32], r: &[f32]) {
    for (i, (&a, &b)) in l.iter().zip(r.iter()).enumerate() {
        assert!(a.is_finite(), "{name}: non-finite L sample at {i}: {a}");
        assert!(b.is_finite(), "{name}: non-finite R sample at {i}: {b}");
    }
    let pk = peak(l).max(peak(r));
    assert!(pk <= 1.01, "{name}: output exceeded limiter ceiling: peak={pk:.4}");
}

/// Goertzel single-frequency DFT magnitude (linear peak-equivalent amplitude).
fn tone_mag(buf: &[f32], freq_hz: f32) -> f32 {
    let n = buf.len();
    if n == 0 {
        return 0.0;
    }
    let w = TAU as f64 * freq_hz as f64 / SR as f64;
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (i, &x) in buf.iter().enumerate() {
        // Hann window for crisp spectral leakage suppression.
        let win = 0.5 * (1.0 - (TAU as f64 * i as f64 / n as f64).cos());
        let s = x as f64 * win;
        let ph = w * i as f64;
        re += s * ph.cos();
        im -= s * ph.sin();
    }
    (4.0 * (re * re + im * im).sqrt() / n as f64) as f32
}

/// Total harmonic distortion (%) for harmonics 2..=8 relative to fundamental `f0`.
fn thd_percent(buf: &[f32], f0: f32) -> f32 {
    let f1 = tone_mag(buf, f0).max(1e-9);
    let mut h_sq = 0.0f64;
    for k in 2..=8 {
        let m = tone_mag(buf, f0 * k as f32) as f64;
        h_sq += m * m;
    }
    (h_sq.sqrt() / f1 as f64 * 100.0) as f32
}

fn stereo_side_ratio_db(l: &[f32], r: &[f32]) -> f32 {
    let side: Vec<f32> = l.iter().zip(r.iter()).map(|(&a, &b)| 0.5 * (a - b)).collect();
    let mid: Vec<f32> = l.iter().zip(r.iter()).map(|(&a, &b)| 0.5 * (a + b)).collect();
    db(rms(&side) / rms(&mid).max(1e-9))
}

fn sine_frames(freq_hz: f32, amp: f32, n: usize) -> Vec<[f32; 2]> {
    (0..n)
        .map(|i| {
            let s = (TAU * freq_hz * i as f32 / SR).sin() * amp;
            [s, s]
        })
        .collect()
}

fn impulse_frames(amp: f32, n: usize, at: usize) -> Vec<[f32; 2]> {
    let mut v = vec![[0.0f32; 2]; n];
    if at < n {
        v[at] = [amp, amp];
    }
    v
}

/// Guitar-like harmonic-rich multi-tone (A2 110 Hz + E3 165 Hz + A3 220 Hz + A4 440 Hz).
fn guitar_chord_frames(amp: f32, n: usize) -> Vec<[f32; 2]> {
    (0..n)
        .map(|i| {
            let t = i as f32 / SR;
            let s = amp
                * (0.45 * (TAU * 110.0 * t).sin()
                    + 0.25 * (TAU * 164.81 * t).sin()
                    + 0.20 * (TAU * 220.0 * t).sin()
                    + 0.10 * (TAU * 440.0 * t).sin());
            [s, s]
        })
        .collect()
}

fn run_single_block(
    model_id: &str,
    params_override: Option<[u8; 4]>,
    input: &[[f32; 2]],
) -> (Vec<f32>, Vec<f32>) {
    let p = params_override.unwrap_or_else(|| {
        catalog::model(model_id)
            .map(|m| m.default_params())
            .unwrap_or([64; 4])
    });
    let mut blk = ChainBlock::new(1, model_id, p);
    blk.enabled = true;
    let chain = Chain {
        name: model_id.into(),
        blocks: vec![blk],
        volume: 64, // unity (master_vol_curve(64/127) ~= 1.0)
        ..Chain::default()
    };
    run_chain_with_setup(&chain, input, |_| {})
}

fn run_chain_with_setup(
    chain: &Chain,
    input: &[[f32; 2]],
    setup: impl FnOnce(&openrig_fx::engine::EngineHandle),
) -> (Vec<f32>, Vec<f32>) {
    let (mut engine, handle) = ChainEngine::new();
    handle.set_chain(chain, &resolve_catalog);
    setup(&handle);

    // Let chain switch crossfade (18 ms) settle before measuring if input starts immediately.
    let mut settle = vec![[0.0f32; 2]; 1200];
    engine.process_host_48k(&mut settle);

    let mut frames = input.to_vec();
    engine.process_host_48k(&mut frames);
    let _ = handle.collect();

    let l = frames.iter().map(|f| f[0]).collect();
    let r = frames.iter().map(|f| f[1]).collect();
    (l, r)
}

fn nam_fixture_path(filename: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../openrig-nam/tests/data")
        .join(filename)
}

#[test]
fn comprehensive_dsp_audio_analysis_all_distinct_engines() {
    println!("\n==================== OPENRIG DSP AUDIO ANALYSIS REPORT ====================");

    // 1. GATE (dsp/gate.rs)
    {
        let quiet = sine_frames(440.0, 0.0015, 24_000); // ~ -59.5 dBFS
        let loud = sine_frames(440.0, 0.25, 24_000); // ~ -15 dBFS
        let (ql, qr) = run_single_block("gate.classic", Some([95, 10, 0, 0]), &quiet);
        let (ll, lr) = run_single_block("gate.classic", Some([95, 10, 0, 0]), &loud);
        assert_clean_audio("gate.classic(quiet)", &ql, &qr);
        assert_clean_audio("gate.classic(loud)", &ll, &lr);
        let quiet_in = db(rms(&quiet.iter().map(|f| f[0]).collect::<Vec<_>>()));
        let quiet_out = db(rms(&ql[12_000..]));
        let loud_in = db(rms(&loud.iter().map(|f| f[0]).collect::<Vec<_>>()));
        let loud_out = db(rms(&ll[12_000..]));
        let atten = quiet_in - quiet_out;
        let pass_err = (loud_out - loud_in).abs();
        println!(
            "[PASS] GATE (gate.classic): noise atten = {atten:+.1} dB (in {quiet_in:.1} -> out {quiet_out:.1} dBFS), signal pass delta = {pass_err:.2} dB"
        );
        assert!(atten > 20.0, "gate failed to attenuate quiet noise floor: {atten:.1} dB");
        assert!(pass_err < 1.5, "gate altered loud signal level too much: {pass_err:.2} dB");
    }

    // 2. COMPRESSOR (dsp/comp.rs)
    {
        let soft = sine_frames(440.0, 0.05, 24_000);
        let hot = sine_frames(440.0, 0.50, 24_000); // +20 dB hotter than soft
        let (sl, sr) = run_single_block("comp.opto", Some([95, 64, 40, 127]), &soft);
        let (hl, hr) = run_single_block("comp.opto", Some([95, 64, 40, 127]), &hot);
        assert_clean_audio("comp.opto(soft)", &sl, &sr);
        assert_clean_audio("comp.opto(hot)", &hl, &hr);
        let in_delta = db(0.50 / 0.05);
        let out_delta = db(rms(&hl[12_000..]) / rms(&sl[12_000..]).max(1e-9));
        let gr = in_delta - out_delta;
        println!(
            "[PASS] COMP (comp.opto): input delta {in_delta:.1} dB -> output delta {out_delta:.1} dB (effective compression = {gr:.1} dB)"
        );
        assert!(gr > 3.0, "compressor did not reduce dynamic range: gr={gr:.2} dB");
    }

    // 3. DRIVE (dsp/drive.rs)
    {
        let input = sine_frames(440.0, 0.25, 16_000);
        let (l, r) = run_single_block("drive.ts808", Some([105, 64, 64, 127]), &input);
        assert_clean_audio("drive.ts808", &l, &r);
        let thd = thd_percent(&l[4096..12288], 440.0);
        let dc = dc_offset(&l[4096..12288]).abs();
        println!(
            "[PASS] DRIVE (drive.ts808): THD = {thd:.1}%, peak = {:.3}, DC = {dc:.5}",
            peak(&l)
        );
        assert!(thd > 5.0, "overdrive produced too little harmonic saturation: {thd:.2}%");
        assert!(dc < 0.02, "excessive DC offset in overdrive: {dc:.5}");
    }

    // 4. BOOST / FUZZ (dsp/drive2.rs)
    {
        let input = sine_frames(440.0, 0.20, 16_000);
        let (l, r) = run_single_block("drive2.fuzz_si", Some([105, 64, 64, 127]), &input);
        assert_clean_audio("drive2.fuzz_si", &l, &r);
        let thd = thd_percent(&l[4096..12288], 440.0);
        let dc = dc_offset(&l[4096..12288]).abs();
        println!(
            "[PASS] DRIVE2 (drive2.fuzz_si): THD = {thd:.1}%, peak = {:.3}, DC = {dc:.5}",
            peak(&l)
        );
        assert!(thd > 12.0, "silicon fuzz produced too little harmonic content: {thd:.2}%");
        assert!(dc < 0.05, "excessive DC offset in fuzz: {dc:.5}");
    }

    // 5. BUILT-IN AMP SIM (dsp/amp_sim.rs)
    {
        let input = sine_frames(440.0, 0.20, 16_000);
        let (l, r) = run_single_block("amp.plexi", Some([100, 70, 64, 64]), &input);
        assert_clean_audio("amp.plexi", &l, &r);
        let thd = thd_percent(&l[4096..12288], 440.0);
        let out_rms = db(rms(&l[4096..12288]));
        println!(
            "[PASS] AMP SIM (amp.plexi): THD = {thd:.1}%, RMS = {out_rms:.1} dBFS, peak = {:.3}",
            peak(&l)
        );
        assert!(thd > 8.0, "amp sim lacked tube harmonics: {thd:.2}%");
        assert!(out_rms > -30.0, "amp sim output too quiet: {out_rms:.1} dBFS");
    }

    // 6 & 7. NAM NEURAL CAPTURES (dsp/nam.rs + openrig-nam: A1 WaveNet AND 2026 A2 Slimmable!)
    for (label, file) in [
        ("NAM A1 WaveNet", "wavenet_a1_standard.nam"),
        ("NAM 2026 A2", "A2.nam"),
    ] {
        let path = nam_fixture_path(file);
        let prepared = NamSlot::prepare(&path, 1.0)
            .unwrap_or_else(|e| panic!("failed to load {file}: {e}"));
        let info = prepared.info().clone();
        let mut slot_opt = Some(prepared);

        let mut blk = ChainBlock::new(1, "nam.capture", [64, 64, 127, 0]);
        blk.enabled = true;
        let chain = Chain {
            name: label.into(),
            blocks: vec![blk],
            volume: 64,
            ..Chain::default()
        };

        // Silence test + 440 Hz sine test in one continuous stream so prewarm/swap settles cleanly.
        let mut input = vec![[0.0f32; 2]; 16_000];
        input.extend(sine_frames(440.0, 0.15, 24_000));

        let (l, r) = run_chain_with_setup(&chain, &input, |h| {
            h.block_op(
                1,
                Box::new(move |any| {
                    if let Some(nam) = any.downcast_mut::<Nam>() {
                        if let Some(p) = slot_opt.take() {
                            let _ = nam.swap(Some(p));
                        }
                    }
                }),
            );
        });
        assert_clean_audio(label, &l, &r);
        let silence_rms = db(rms(&l[4096..15_000]));
        let tone_seg = &l[24_000..36_000];
        let tone_rms = db(rms(tone_seg));
        let thd = thd_percent(tone_seg, 440.0);
        let snr = tone_rms - silence_rms;
        println!(
            "[PASS] {label} ({}, {} Hz): RMS = {tone_rms:.1} dBFS, silence = {silence_rms:.1} dBFS, SNR = {snr:.1} dB, THD = {thd:.1}%, peak = {:.3}",
            info.architecture,
            info.sample_rate as u32,
            peak(tone_seg)
        );
        assert!(tone_rms > -36.0, "{label}: output too quiet ({tone_rms:.1} dBFS)");
        assert!(snr > 20.0, "{label}: poor silence-to-signal ratio ({snr:.1} dB)");
        assert!(thd > 1.0, "{label}: expected nonlinear amp capture harmonics, got THD={thd:.2}%");
    }

    // 8. BUILT-IN CAB SIM (dsp/cab.rs)
    {
        let mid_1k = sine_frames(1_000.0, 0.25, 16_000);
        let hi_10k = sine_frames(10_000.0, 0.25, 16_000);
        let (ml, mr) = run_single_block("cab.marshall_4x12_gb", None, &mid_1k);
        let (hl, hr) = run_single_block("cab.marshall_4x12_gb", None, &hi_10k);
        assert_clean_audio("cab(1k)", &ml, &mr);
        assert_clean_audio("cab(10k)", &hl, &hr);
        let db_1k = db(rms(&ml[4096..]));
        let db_10k = db(rms(&hl[4096..]));
        let rolloff = db_1k - db_10k;
        println!(
            "[PASS] CAB BUILT-IN (cab.marshall_4x12_gb): 1 kHz = {db_1k:.1} dBFS, 10 kHz = {db_10k:.1} dBFS (speaker HF roll-off = {rolloff:.1} dB)"
        );
        assert!(rolloff > 12.0, "guitar cabinet failed to roll off 10 kHz fizz: {rolloff:.1} dB");
    }

    // 9. CUSTOM WAV IR CONVOLVER (dsp/cab.rs partitioned FFT)
    {
        let mut ir = vec![0.0f32; 128];
        ir[0] = 0.5;
        ir[32] = 0.25;
        let cab_ir = Arc::new(CabIr::from_f32(&ir));
        let mut blk = ChainBlock::new(1, "cab.custom", [64, 64, 64, 127]);
        blk.enabled = true;
        let chain = Chain {
            name: "custom-ir".into(),
            blocks: vec![blk],
            volume: 64,
            ..Chain::default()
        };
        let input = impulse_frames(0.8, 2048, 256);
        let (l, r) = run_chain_with_setup(&chain, &input, |h| {
            let ir_send = Arc::clone(&cab_ir);
            h.block_op(
                1,
                Box::new(move |any| {
                    if let Some(cab) = any.downcast_mut::<Cab>() {
                        cab.set_ir(0, Arc::clone(&ir_send));
                    }
                }),
            );
        });
        assert_clean_audio("cab.custom", &l, &r);
        let pk = peak(&l);
        let tail_rms = db(rms(&l[1024..]));
        println!(
            "[PASS] CAB CUSTOM IR (partitioned FFT): impulse peak = {pk:.3}, post-IR noise floor = {tail_rms:.1} dBFS"
        );
        assert!(pk > 0.08, "custom IR convolver produced silent output: pk={pk:.4}");
        assert!(tail_rms < -80.0, "custom IR convolver left residual tail energy: {tail_rms:.1} dBFS");
    }

    // 10 & 11. EQ: Tone Stack (eq.three_band) AND Multi-Band Graphic (eq.graphic10)
    {
        let input = sine_frames(1_000.0, 0.20, 16_000);
        let (cut_l, _) = run_single_block("eq.three_band", Some([64, 0, 64, 64]), &input);
        let (boost_l, _) = run_single_block("eq.three_band", Some([64, 127, 64, 64]), &input);
        let delta = db(rms(&boost_l[4096..]) / rms(&cut_l[4096..]).max(1e-9));
        println!(
            "[PASS] EQ TONE STACK (eq.three_band): 1 kHz Mid max vs min = {delta:+.1} dB"
        );
        assert!(delta > 8.0, "3-band EQ mid control had insufficient range: {delta:.1} dB");

        let mut flat_blk = ChainBlock::new(1, "eq.graphic10", [64, 64, 64, 64]);
        flat_blk.enabled = true;
        let mut boosted_blk = flat_blk.clone();
        let mut eq_ext = openrig_fx::block::EqExtCfg::default();
        // Band 5 in 10-band GEQ is 1 kHz (31, 62, 125, 250, 500, 1k, 2k, 4k, 8k, 16k).
        eq_ext.bands[5].gain_cc = 120; // strong +10.5 dB boost at 1 kHz
        boosted_blk.eq = Some(eq_ext);
        let c_flat = Chain { blocks: vec![flat_blk], volume: 64, ..Chain::default() };
        let c_boost = Chain { blocks: vec![boosted_blk], volume: 64, ..Chain::default() };
        let (fl, _) = run_chain_with_setup(&c_flat, &input, |_| {});
        let (bl, _) = run_chain_with_setup(&c_boost, &input, |_| {});
        let geq_delta = db(rms(&bl[4096..]) / rms(&fl[4096..]).max(1e-9));
        println!(
            "[PASS] EQ MULTI-BAND (eq.graphic10): 1 kHz band boost vs flat = {geq_delta:+.1} dB"
        );
        assert!(geq_delta > 6.0, "10-band graphic EQ 1 kHz band failed to boost: {geq_delta:.1} dB");
    }

    // 12. FILTER / AUTO-WAH (dsp/filter.rs)
    {
        let hi_tone = sine_frames(2_200.0, 0.30, 24_000);
        let lo_tone = sine_frames(2_200.0, 0.02, 24_000);
        let (hl, hr) = run_single_block("filter.autowah", Some([110, 90, 40, 127]), &hi_tone);
        let (ll, lr) = run_single_block("filter.autowah", Some([110, 90, 40, 127]), &lo_tone);
        assert_clean_audio("filter.autowah(loud)", &hl, &hr);
        assert_clean_audio("filter.autowah(soft)", &ll, &lr);
        let gain_loud = db(rms(&hl[8000..]) / 0.30);
        let gain_soft = db(rms(&ll[8000..]) / 0.02);
        let env_shift = (gain_loud - gain_soft).abs();
        println!(
            "[PASS] FILTER (filter.autowah): envelope response delta at 2.2 kHz = {env_shift:.1} dB (loud {gain_loud:+.1} vs soft {gain_soft:+.1} dB)"
        );
        assert!(env_shift > 3.0, "auto-wah did not respond to input envelope: {env_shift:.2} dB");
    }

    // 13. MOD 1 (dsp/modulation.rs)
    {
        let input = guitar_chord_frames(0.25, 48_000);
        let (l, r) = run_single_block("mod.chorus", Some([70, 95, 64, 90]), &input);
        assert_clean_audio("mod.chorus", &l, &r);
        let side_db = stereo_side_ratio_db(&l[8000..], &r[8000..]);
        println!("[PASS] MOD 1 (mod.chorus): stereo side/mid ratio = {side_db:+.1} dB");
        assert!(side_db > -25.0, "stereo chorus produced mono output: {side_db:.1} dB");
    }

    // 14. MOD 2 (dsp/mod2.rs: Phaser + Rotary)
    {
        let input = guitar_chord_frames(0.25, 48_000);
        let (pl, pr) = run_single_block("mod2.phaser4", Some([70, 100, 90, 90]), &input);
        let (rl, rr) = run_single_block("mod2.rotary", Some([90, 90, 64, 127]), &input);
        assert_clean_audio("mod2.phaser4", &pl, &pr);
        assert_clean_audio("mod2.rotary", &rl, &rr);
        let rotary_side = stereo_side_ratio_db(&rl[8000..], &rr[8000..]);
        // Compare early vs late 100ms RMS on phaser to verify LFO sweep modulation.
        let ph_diff: f32 = pl[8000..16000]
            .iter()
            .zip(input[8000..16000].iter())
            .map(|(&o, i)| (o - i[0]).abs())
            .sum::<f32>()
            / 8000.0;
        println!(
            "[PASS] MOD 2 (phaser4 + rotary): phaser wet delta = {:.3}, rotary stereo side/mid = {rotary_side:+.1} dB",
            ph_diff
        );
        assert!(ph_diff > 0.02, "phaser had no audible phase shift");
        assert!(rotary_side > -25.0, "rotary speaker lacked stereo spread: {rotary_side:.1} dB");
    }

    // 15. PITCH (dsp/pitch.rs: Octave Down + Pitch Glide)
    {
        let input = sine_frames(440.0, 0.30, 32_000);
        let (ol, or) = run_single_block("pitch.octave_down", Some([127, 64, 64, 127]), &input);
        assert_clean_audio("pitch.octave_down", &ol, &or);
        let sub_220 = db(tone_mag(&ol[12_000..28_000], 220.0));
        let fund_440 = db(tone_mag(&ol[12_000..28_000], 440.0));

        // Pitch Glide: interval up +12 st (p0 = 95), fast rise (p1 = 10), wet mix (p3 = 127).
        let (gl, gr) = run_single_block("pitch.glide", Some([95, 10, 20, 127]), &input);
        assert_clean_audio("pitch.glide", &gl, &gr);
        let oct_up_880 = db(tone_mag(&gl[16_000..30_000], 880.0));
        println!(
            "[PASS] PITCH (octave_down + glide): 220 Hz sub = {sub_220:.1} dBFS (440 Hz = {fund_440:.1} dBFS), glide +12st 880 Hz = {oct_up_880:.1} dBFS"
        );
        assert!(sub_220 > -28.0, "octave down lacked 220 Hz sub-octave energy: {sub_220:.1} dBFS");
        assert!(oct_up_880 > -32.0, "pitch glide +12st lacked 880 Hz energy: {oct_up_880:.1} dBFS");
    }

    // 16. DELAY (dsp/delay.rs: Crisp Digital + Reverse + 4-Tap + Twin Echo)
    {
        // Short 20 ms burst followed by 1.2 s silence to isolate echoes cleanly.
        let mut burst = sine_frames(880.0, 0.35, 960);
        burst.resize(57_600, [0.0; 2]);

        let (dl, dr) = run_single_block("delay.digital", Some([50, 60, 64, 80]), &burst);
        let (rvl, rvr) = run_single_block("delay.reverse", Some([50, 50, 64, 100]), &burst);
        let (ml, mr) = run_single_block("delay.four_tap", Some([50, 60, 64, 90]), &burst);
        let (tl, tr) = run_single_block("delay.twin", Some([50, 60, 64, 90]), &burst);
        assert_clean_audio("delay.digital", &dl, &dr);
        assert_clean_audio("delay.reverse", &rvl, &rvr);
        assert_clean_audio("delay.four_tap", &ml, &mr);
        assert_clean_audio("delay.twin", &tl, &tr);

        let dig_echo_pk = peak(&dl[2_000..48_000]);
        let rev_echo_pk = peak(&rvl[2_000..48_000]);
        let mtap_echo_pk = peak(&ml[2_000..48_000]).max(peak(&mr[2_000..48_000]));
        let mtap_side = stereo_side_ratio_db(&ml[2_000..48_000], &mr[2_000..48_000]);
        println!(
            "[PASS] DELAY (digital + reverse + 4-tap): echo peaks = {dig_echo_pk:.3} / {rev_echo_pk:.3} / {mtap_echo_pk:.3}, 4-tap stereo side = {mtap_side:+.1} dB"
        );
        assert!(dig_echo_pk > 0.05, "digital delay produced no echo");
        assert!(rev_echo_pk > 0.05, "reverse delay produced no reversed echo");
        assert!(mtap_echo_pk > 0.05, "4-tap delay produced no echo");
        assert!(peak(&tl[2_000..48_000]) > 0.05, "twin echo produced no echo");
    }

    // 17 & 18. REVERB: FDN Hall (dsp/reverb.rs) AND 32-bit Float Anti-Aliased Studio Plate (dsp/plate.rs)
    {
        let mut burst = guitar_chord_frames(0.35, 2_400);
        burst.resize(48_000, [0.0; 2]);

        let (hl, hr) = run_single_block("reverb.hall", Some([90, 50, 20, 90]), &burst);
        let (pl, pr) = run_single_block("reverb.studio_plate", Some([95, 50, 20, 90]), &burst);
        assert_clean_audio("reverb.hall", &hl, &hr);
        assert_clean_audio("reverb.studio_plate", &pl, &pr);

        let hall_tail = db(rms(&hl[12_000..36_000]));
        let hall_side = stereo_side_ratio_db(&hl[12_000..36_000], &hr[12_000..36_000]);
        let plate_tail = db(rms(&pl[12_000..36_000]));
        let plate_side = stereo_side_ratio_db(&pl[12_000..36_000], &pr[12_000..36_000]);
        // Anti-aliasing check on 24 kHz 32-bit float Studio Plate tank: 14 kHz energy must be far below midband!
        let plate_mid = db(tone_mag(&pl[12_000..36_000], 440.0));
        let plate_hf = db(tone_mag(&pl[12_000..36_000], 14_000.0));
        let hf_rejection = plate_mid - plate_hf;
        println!(
            "[PASS] REVERB FDN (reverb.hall): tail = {hall_tail:.1} dBFS, stereo side = {hall_side:+.1} dB"
        );
        println!(
            "[PASS] REVERB 32f TANK (reverb.studio_plate): tail = {plate_tail:.1} dBFS, stereo side = {plate_side:+.1} dB, 14 kHz AA rejection = {hf_rejection:.1} dB"
        );
        assert!(hall_tail > -45.0, "FDN hall reverb tail too quiet: {hall_tail:.1} dBFS");
        assert!(plate_tail > -45.0, "Studio Plate reverb tail too quiet: {plate_tail:.1} dBFS");
        assert!(plate_side > -18.0, "Studio Plate lacked stereo spread: {plate_side:.1} dB");
        assert!(hf_rejection > 30.0, "Studio Plate anti-aliasing HF rejection too low: {hf_rejection:.1} dB");
    }

    // 19. ACOUSTIC SIM (dsp/acoustic.rs)
    {
        let input = guitar_chord_frames(0.25, 24_000);
        let (l, r) = run_single_block("acoustic.dreadnought", Some([90, 70, 64, 127]), &input);
        assert_clean_audio("acoustic.dreadnought", &l, &r);
        let diff_rms = rms(
            &l[6000..]
                .iter()
                .zip(input[6000..].iter())
                .map(|(&o, i)| o - i[0])
                .collect::<Vec<_>>(),
        );
        println!(
            "[PASS] ACOUSTIC SIM (acoustic.dreadnought): body coloration delta RMS = {:.3}, output RMS = {:.1} dBFS",
            diff_rms,
            db(rms(&l[6000..]))
        );
        assert!(diff_rms > 0.02, "acoustic sim produced no body coloration");
    }

    // 20 & 21. FREEZE (dsp/freeze.rs) AND FEEDBACKER (dsp/feedback.rs)
    {
        // Play chord for 0.5 s, trigger freeze/feedback, then verify sustain/harmonic bloom!
        let mut freeze_in = guitar_chord_frames(0.25, 24_000);
        freeze_in.resize(72_000, [0.0; 2]);
        let mut blk = ChainBlock::new(1, "freeze.latch", [80, 30, 30, 127]);
        blk.enabled = true;
        let chain = Chain { blocks: vec![blk], volume: 64, ..Chain::default() };
        let (mut eng, h) = ChainEngine::new();
        h.set_chain(&chain, &resolve_catalog);
        let mut settle = vec![[0.0f32; 2]; 1200];
        eng.process_host_48k(&mut settle);
        let mut part1 = freeze_in[..24_000].to_vec();
        eng.process_host_48k(&mut part1);
        h.trigger(true);
        let mut part2 = freeze_in[24_000..].to_vec();
        eng.process_host_48k(&mut part2);
        let held_l: Vec<f32> = part2.iter().map(|f| f[0]).collect();
        let held_r: Vec<f32> = part2.iter().map(|f| f[1]).collect();
        assert_clean_audio("freeze.latch", &held_l, &held_r);
        let sustain_rms = db(rms(&held_l[20_000..44_000]));
        println!("[PASS] FREEZE (freeze.latch): held sustain after input cut = {sustain_rms:.1} dBFS");
        assert!(sustain_rms > -42.0, "freeze failed to sustain after input dropped to silence: {sustain_rms:.1} dBFS");

        // Feedbacker on steady 220 Hz note (octave harmonic = 440 Hz).
        let fb_in = sine_frames(220.0, 0.20, 48_000);
        let mut fb_blk = ChainBlock::new(1, "feedback.octave", [110, 10, 64, 127]);
        fb_blk.enabled = true;
        let fb_chain = Chain { blocks: vec![fb_blk], volume: 64, ..Chain::default() };
        let (fl, fr) = run_chain_with_setup(&fb_chain, &fb_in, |h| {
            h.trigger(true);
        });
        assert_clean_audio("feedback.octave", &fl, &fr);
        let harm_440 = db(tone_mag(&fl[24_000..44_000], 440.0));
        println!("[PASS] FEEDBACKER (feedback.octave): 440 Hz octave bloom on 220 Hz note = {harm_440:.1} dBFS");
        assert!(harm_440 > -36.0, "feedbacker failed to generate octave bloom: {harm_440:.1} dBFS");
    }

    // 22. CHROMATIC TUNER INSIDE ChainEngine (dsp/tuner.rs)
    {
        let chain = Chain { blocks: Vec::new(), volume: 64, ..Chain::default() };
        let (mut eng, h) = ChainEngine::new();
        h.set_chain(&chain, &resolve_catalog);
        h.tuner(true, false);
        let mut buf = sine_frames(440.0, 0.35, 16_000);
        eng.process_host_48k(&mut buf);
        let reading = h.tuner.state();
        println!(
            "[PASS] TUNER (dsp/tuner.rs): locked={} note_midi={} cents={:+} freq={:.2} Hz",
            reading.locked, reading.midi_note, reading.cents, reading.freq_hz
        );
        assert!(reading.locked, "tuner failed to lock onto 440 Hz A4");
        assert_eq!(reading.midi_note, 69, "expected MIDI note 69 (A4), got {}", reading.midi_note);
        assert!(reading.cents.abs() <= 3, "tuner error exceeded 3 cents: {}", reading.cents);
    }

    // 23. FULL END-TO-END UNIFIED CHAIN + PARALLEL A/B SPLIT + BYPASS
    {
        let a2_path = nam_fixture_path("A2.nam");
        let prepared = NamSlot::prepare(&a2_path, 1.0).expect("prepare A2.nam");
        let mut slot_opt = Some(prepared);

        let mut b_gate = ChainBlock::new(1, "gate.classic", [30, 40, 20, 0]);
        b_gate.lane = Lane::Pre;
        let mut b_drv = ChainBlock::new(2, "drive.ts808", [85, 64, 64, 127]);
        b_drv.lane = Lane::A;
        let mut b_nam = ChainBlock::new(3, "nam.capture", [64, 64, 127, 0]);
        b_nam.lane = Lane::A;
        let mut b_amp_b = ChainBlock::new(4, "amp.twin", [55, 64, 64, 64]);
        b_amp_b.lane = Lane::B;
        let mut b_cab = ChainBlock::new(5, "cab.marshall_4x12_gb", [64, 64, 64, 127]);
        b_cab.lane = Lane::Post;
        let mut b_dly = ChainBlock::new(6, "delay.digital", [50, 45, 64, 55]);
        b_dly.lane = Lane::Post;
        let mut b_rev = ChainBlock::new(7, "reverb.studio_plate", [80, 50, 20, 55]);
        b_rev.lane = Lane::Post;

        let full_chain = Chain {
            name: "Unified Full Parallel Rig".into(),
            blocks: vec![b_gate, b_drv, b_nam, b_amp_b, b_cab, b_dly, b_rev],
            split: SplitCfg {
                enabled: true,
                crossover: false,
                blend_cc: 64,
                ..SplitCfg::default()
            },
            volume: 64,
            ..Chain::default()
        };

        let mut chord = guitar_chord_frames(0.22, 24_000);
        chord.resize(48_000, [0.0; 2]);
        let (fl, fr) = run_chain_with_setup(&full_chain, &chord, |h| {
            h.block_op(
                3,
                Box::new(move |any| {
                    if let Some(nam) = any.downcast_mut::<Nam>() {
                        if let Some(p) = slot_opt.take() {
                            let _ = nam.swap(Some(p));
                        }
                    }
                }),
            );
        });
        assert_clean_audio("full_parallel_rig", &fl, &fr);
        let active_rms = db(rms(&fl[8000..24000]));
        let tail_rms = db(rms(&fl[30000..44000]));
        let side_db = stereo_side_ratio_db(&fl[8000..44000], &fr[8000..44000]);

        // Verify Bypass passes dry signal untouched (~0 dB error).
        let (bl, br) = run_chain_with_setup(&full_chain, &chord, |h| {
            h.bypass(true);
        });
        let byp_err = rms(
            &bl[4000..20000]
                .iter()
                .zip(chord[4000..20000].iter())
                .map(|(&o, i)| o - i[0])
                .collect::<Vec<_>>(),
        );
        assert_clean_audio("full_rig_bypass", &bl, &br);

        println!(
            "[PASS] FULL PARALLEL RIG (Gate -> [Drive+NAM A2 || Twin] -> Cab -> Delay -> Studio Plate): active = {active_rms:.1} dBFS, tail = {tail_rms:.1} dBFS, stereo side = {side_db:+.1} dB, bypass err = {byp_err:.6}"
        );
        assert!(active_rms > -28.0, "full rig output too quiet");
        assert!(tail_rms > -52.0, "full rig delay/reverb tail missing");
        assert!(byp_err < 1e-4, "bypass did not pass dry audio cleanly: err={byp_err:.6}");
    }

    println!("===========================================================================\n");
}
