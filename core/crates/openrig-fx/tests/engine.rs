//! ChainEngine behaviour: no allocation on the audio thread, click-free switching, gate hand-over,
//! volume, protection.

use openrig_fx::block::Family;
use openrig_fx::chain::{Chain, ChainBlock};
use openrig_fx::engine::ChainEngine;
use openrig_fx::BLOCK;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// ---- allocation counter (per thread, so the test harness' own threads don't count) -----------
struct Counting;
thread_local! { static ALLOCS: Cell<u64> = const { Cell::new(0) }; static ARMED: Cell<bool> = const { Cell::new(false) }; }
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ARMED.with(|a| a.get()) {
            ALLOCS.with(|c| c.set(c.get() + 1));
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if ARMED.with(|a| a.get()) {
            ALLOCS.with(|c| c.set(c.get() + 1));
        }
        System.dealloc(p, l)
    }
}
#[global_allocator]
static A: Counting = Counting;

fn armed<R>(f: impl FnOnce() -> R) -> (R, u64) {
    ALLOCS.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    let r = f();
    ARMED.with(|a| a.set(false));
    (r, ALLOCS.with(|c| c.get()))
}

fn resolve(id: &str) -> Option<(Family, u8)> {
    let fam = Family::from_key(id.split('.').next()?)?;
    Some((fam, 0))
}

fn gate_chain(thresh: u8, volume: u8) -> Chain {
    let mut c = Chain { volume, ..Chain::default() };
    c.blocks.push(ChainBlock::new(1, "gate.classic", [thresh, 40, 10, 0]));
    c.blocks.push(ChainBlock::new(2, "eq.three_band", [64; 4]));
    c
}

fn sine_block(k: usize, amp: f32) -> [f32; BLOCK] {
    let mut b = [0f32; BLOCK];
    for (i, x) in b.iter_mut().enumerate() {
        let n = (k * BLOCK + i) as f32;
        *x = amp * (n * 2.0 * std::f32::consts::PI * 220.0 / 48_000.0).sin();
    }
    b
}

fn run(e: &mut ChainEngine, k: usize, amp: f32) -> ([f32; BLOCK], [f32; BLOCK]) {
    let i = sine_block(k, amp);
    let (mut l, mut r) = ([0f32; BLOCK], [0f32; BLOCK]);
    e.process_block(&i, &i, &mut l, &mut r);
    (l, r)
}

#[test]
fn audio_thread_never_allocates() {
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&gate_chain(10, 64), &resolve);
    for k in 0..50 {
        run(&mut e, k, 0.3);
    }
    // Steady state, knob edits, on/off, a preset switch and an edit: all without allocating.
    h.knob(1, 0, 20);
    h.enable(2, false);
    h.set_chain(&gate_chain(30, 90), &resolve);
    let mut edited = gate_chain(30, 90);
    edited.blocks.swap(0, 1);
    h.edit_chain(&edited, &resolve);
    let (_, n) = armed(|| {
        for k in 50..400 {
            run(&mut e, k, 0.3);
        }
    });
    assert_eq!(n, 0, "allocations or frees on the audio thread");
    assert!(h.collect() >= 2, "old chains came back to the UI thread");
}

#[test]
fn preset_switch_is_click_free() {
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&gate_chain(0, 64), &resolve);
    for k in 0..30 {
        run(&mut e, k, 0.5);
    }
    // A much louder preset: the level must ramp, never jump.
    h.set_chain(&gate_chain(0, 127), &resolve);
    let mut prev = run(&mut e, 30, 0.5).0[BLOCK - 1];
    let mut worst = 0f32;
    for k in 31..80 {
        let (l, _) = run(&mut e, k, 0.5);
        for &x in &l {
            worst = worst.max((x - prev).abs());
            prev = x;
        }
    }
    // A 220 Hz sine at amplitude ≤ 1 moves at most 2π·220/48000 ≈ 0.029 per sample; a click
    // (a jump in level) would be far larger.
    assert!(worst < 0.06, "largest sample step {worst}");
}

#[test]
fn volume_curve_and_unity() {
    use openrig_fx::engine::master_vol_curve;
    assert_eq!(master_vol_curve(0.5), 1.0);
    assert_eq!(master_vol_curve(1.0), 2.0);
    assert_eq!(master_vol_curve(0.0), 0.0);
}

#[test]
fn limiter_and_nan_guard() {
    use openrig_fx::engine::limit_clean;
    assert_eq!(limit_clean(0.5), 0.5);
    assert!(limit_clean(10.0) < 0.999);
    assert_eq!(limit_clean(f32::NAN), 0.0);
    assert_eq!(limit_clean(f32::INFINITY), 0.0);
}

#[test]
fn bypass_crossfades_to_dry() {
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&gate_chain(0, 0), &resolve); // volume 0: the rig is silent
    for k in 0..40 {
        run(&mut e, k, 0.5);
    }
    h.bypass(true);
    for k in 40..80 {
        run(&mut e, k, 0.5);
    }
    let (l, _) = run(&mut e, 80, 0.5);
    let dry = sine_block(80, 0.5);
    let err = l.iter().zip(&dry).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(err < 1e-3, "bypassed output is the dry input ({err})");
}

/// Every family and sub-model, in one chain: no allocation, no NaN, no runaway level.
#[test]
fn every_family_runs_clean() {
    fn resolve_sub(id: &str) -> Option<(Family, u8)> {
        let (fam, sub) = id.split_once('.')?;
        Some((Family::from_key(fam)?, sub.parse().ok()?))
    }
    // The Delay's ninth sub-model is the last; the other families see its low 3 bits.
    for sub in 0..9u8 {
        let mut c = Chain::default();
        for (i, f) in Family::ALL.iter().enumerate() {
            if matches!(f, Family::Nam | Family::Cab) {
                continue; // need a file
            }
            c.blocks.push(ChainBlock::new(i as u32 + 1, format!("{}.{sub}", f.key()), [90, 64, 40, 64]));
        }
        let (mut e, h) = ChainEngine::new();
        h.set_chain(&c, &resolve_sub);
        for k in 0..20 {
            run(&mut e, k, 0.3);
        }
        let (peak, n) = armed(|| {
            let mut peak = 0f32;
            for k in 20..600 {
                let (l, r) = run(&mut e, k, 0.3);
                for x in l.iter().chain(r.iter()) {
                    assert!(x.is_finite(), "sub {sub}: non-finite output");
                    peak = peak.max(x.abs());
                }
            }
            peak
        });
        assert_eq!(n, 0, "sub {sub}: allocations on the audio thread");
        assert!(peak <= 1.0, "sub {sub}: limiter let {peak} through");
    }
}

/// A Twin Echo's own settings reach its sound, from the chain and from an edit while it plays, and
/// come back from the preset file.
#[test]
fn twin_echo_settings_are_heard_and_saved() {
    use openrig_fx::dsp::twin::TwinCfg;
    let rig = |twin: Option<TwinCfg>| {
        let mut b = ChainBlock::new(1, "delay.twin", [20, 0, 127, 0]);
        b.twin = twin;
        Chain { blocks: vec![b], ..Chain::default() }
    };
    let locate = &openrig_fx::catalog::locate;
    let play = |c: &Chain, then: Option<&Chain>| {
        let (mut e, h) = ChainEngine::new();
        h.set_chain(c, locate);
        if let Some(c) = then {
            h.edit_chain(c, locate);
        }
        (0..400).flat_map(|k| run(&mut e, k, if k < 20 { 0.3 } else { 0.0 }).0).collect::<Vec<f32>>()
    };
    let half = rig(Some(TwinCfg { rate: 100, sat: 90, spacing: 2 }));
    let plain = play(&rig(None), None);
    assert!(play(&half, None) != plain, "from the chain");
    assert!(play(&rig(None), Some(&half)) != plain, "from an edit");
    assert_eq!(Chain::from_json(&half.to_json()).unwrap(), half);
    assert!(!rig(None).to_json().contains("twin\":"), "nothing set, nothing written");
}

/// The looper records after the chain and keeps playing on silence; the tuner mute pauses it
/// (pedal) or lets it play (PC setting); nothing allocates.
#[test]
fn looper_and_tuner_mute() {
    use openrig_fx::dsp::looper::{Looper, LooperCmd, TunerMuteMode};
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&gate_chain(0, 64), &resolve);
    let (looper, mut lh) = Looper::new(48_000 * 8);
    h.attach_looper(looper);
    let silence = |e: &mut ChainEngine| {
        let z = [0f32; BLOCK];
        let (mut l, mut r) = ([0f32; BLOCK], [0f32; BLOCK]);
        e.process_block(&z, &z, &mut l, &mut r);
        l.iter().fold(0f32, |m, x| m.max(x.abs()))
    };
    for k in 0..20 {
        run(&mut e, k, 0.3);
    }
    let (_, n) = armed(|| {
        let _ = lh.send(LooperCmd::Press); // record
        for k in 20..520 {
            run(&mut e, k, 0.3);
        }
        let _ = lh.send(LooperCmd::Press); // close: plays
        for _ in 0..50 {
            silence(&mut e);
        }
    });
    assert_eq!(n, 0, "allocations with the looper running");
    let playing = (0..200).map(|_| silence(&mut e)).fold(0f32, f32::max);
    assert!(playing > 0.05, "loop plays back on a silent input ({playing})");

    h.tuner(true, true);
    silence(&mut e);
    let muted = (0..100).map(|_| silence(&mut e)).fold(0f32, f32::max);
    assert_eq!(muted, 0.0, "tuner mute silences and pauses the loops");

    h.tuner_mute_mode(TunerMuteMode::KeepLoopsPlaying);
    silence(&mut e);
    let kept = (0..200).map(|_| silence(&mut e)).fold(0f32, f32::max);
    assert!(kept > 0.05, "keep-playing mode lets the loops through ({kept})");
}

/// The Feedbacker follows the pitch with the tuner off (it keeps the tracking alive itself),
/// feeds back in Hold mode only while the engine-wide trigger is held, and fades itself out when
/// switched off mid-howl instead of being cut by the engine's crossfade.
#[test]
fn feedbacker_tracks_with_the_tuner_off_and_follows_the_trigger() {
    fn resolve_sub(id: &str) -> Option<(Family, u8)> {
        let (fam, sub) = id.split_once('.')?;
        Some((Family::from_key(fam)?, sub.parse().ok()?))
    }
    let peak = |e: &mut ChainEngine, ks: std::ops::Range<usize>| {
        ks.map(|k| run(e, k, 0.3).0.iter().fold(0f32, |m, x| m.max(x.abs()))).fold(0f32, f32::max)
    };
    let mut c = Chain::default();
    c.blocks.push(ChainBlock::new(1, "feedback.4", [127, 0, 127, 0])); // Hold, fundamental
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&c, &resolve_sub);
    let dry = peak(&mut e, 0..400);
    assert!(e.tuner_probe().seq >= 2, "readings with the tuner off: {}", e.tuner_probe().seq);
    h.trigger(true);
    let held = peak(&mut e, 400..800);
    assert!(held > dry * 1.4, "held: {held} vs {dry}");
    h.trigger(false);
    peak(&mut e, 800..1100); // the release: down 40 dB in about 190 ms
    let released = peak(&mut e, 1100..1200);
    assert!(released < dry * 1.05, "released: {released} vs {dry}");

    h.trigger(true);
    peak(&mut e, 1200..1600);
    h.enable(1, false);
    let first = peak(&mut e, 1600..1601);
    assert!(first > dry * 1.4, "still howling in the first block after the switch: {first}");
    peak(&mut e, 1601..1700); // out in about 40 ms
    let later = peak(&mut e, 1700..1800);
    assert!(later < dry * 1.05, "faded out: {later}");
    // Off and silent: the tracking lapses 3 blocks after the last Feedbacker block.
    let seq = e.tuner_probe().seq;
    peak(&mut e, 1800..2400);
    assert_eq!(e.tuner_probe().seq, seq, "no more readings once nothing tracks");
}

/// A 44.1 kHz device with 441-frame blocks: the bridge resamples both ways, the tone comes
/// back at its level and nothing allocates once the stream is prepared.
#[cfg(feature = "audio")]
#[test]
fn device_at_44k1_goes_through_the_bridge() {
    use openrig_audio::AudioProcessor;
    let (mut e, h) = ChainEngine::new();
    h.set_chain(&gate_chain(0, 100), &resolve);
    e.prepare(44_100, 441);
    let mut n = 0usize;
    let mut block = |e: &mut ChainEngine| -> f32 {
        let mut f = vec![[0f32; 2]; 441];
        for x in f.iter_mut() {
            let v = 0.25 * (n as f32 * 2.0 * std::f32::consts::PI * 440.0 / 44_100.0).sin();
            *x = [v, v];
            n += 1;
        }
        let ((), allocs) = armed(|| e.process(44_100, &mut f));
        assert_eq!(allocs, 0, "allocations in a bridged callback");
        f.iter().fold(0f32, |m, x| m.max(x[0].abs()).max(x[1].abs()))
    };
    for _ in 0..50 {
        block(&mut e);
    }
    let peak = (0..20).map(|_| block(&mut e)).fold(0f32, f32::max);
    assert!(peak > 0.1 && peak.is_finite(), "tone through the bridge ({peak})");
}
