//! Property tests and exhaustive formal invariant proofs for `pod-midi` (ToneX One protocol).

use pod_midi::tonex::{
    crc32_ieee, delay_p0_for_ms_sdram, delay_split, delay_time_ms_sdram, encode_a2lite_namb,
    fx_block_to_cat, fx_cat_to_block, fx_effective_block, fx_encode_model, fx_is_assignable,
    fx_slot_can_run, fx_sub_model, fx_type_byte, fx_type_parts, nam_level_cc_for_db,
    pack_7bit_into, parse_incoming, parse_namb, type_key, unpack_7bit,
    TonexDynEqBand, TonexDynEqCfg, TonexEqBlockCut, TonexEqCutExt, TonexFxBlock, TonexKnobMap,
    TonexKnobTarget, TonexMtapCfg, TonexMtapTap, TonexMtapUnit, TonexNamCalCfg, TonexNamCalUnit,
    TonexNamOutMode, A2LITE_WEIGHT_COUNT, DELAY_LINE_SAMPLES, DELAY_TWIN, DYNEQ_BANDS,
    FEEDBACK_HOLD, FXCAT_FEEDBACK, FXCAT_GATE, FXEXT_CONV_REVERB, FXGATE_SOFT, FX_COMP, FX_DELAY, FX_DRIVE, FX_DYNEQ, FX_EQ, FX_FILTER, FX_GATE, FX_MOD, FX_MOD2, FX_MODEL_IR_REVERB, FX_MODEL_TWIN_ECHO,
    FX_NUM_BLOCKS,
    MOD2_ROTARY_MODEL, MTAP_LEVEL_MAX, MTAP_ORIGINAL, MTAP_TAPS,
};
use pod_midi::tonex_comp::{comp_model, COMP_MODELS};
use pod_midi::tonex_cpu;
use pod_midi::tonex_models::{type_default_params, CATALOG_IDS, CAT_AMP, CAT_CAB};
use pod_midi::tonex_tempo::TapCounter;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn u8(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next_u64() as usize) % (hi - lo + 1)
    }
}

#[test]
fn pack_7bit_roundtrip_and_wire_cleanliness() {
    let mut rng = Rng(0x7B17_C0DE_5AFE_1234);
    for len in 0..=64 {
        let raw: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(73).wrapping_add(19)).collect();
        let mut packed = Vec::new();
        pack_7bit_into(&raw, &mut packed);
        assert!(packed.iter().all(|&b| b < 0x80), "packed byte >= 0x80 at len {len}");
        let back = unpack_7bit(&packed);
        assert_eq!(back, raw, "7-bit roundtrip mismatch at len {len}");
    }
    for _ in 0..500 {
        let len = rng.range(1, 256);
        let raw: Vec<u8> = (0..len).map(|_| rng.u8()).collect();
        let mut packed = Vec::new();
        pack_7bit_into(&raw, &mut packed);
        assert!(packed.iter().all(|&b| b < 0x80));
        assert_eq!(unpack_7bit(&packed), raw);
    }
}

/// The Delay's and the Extended category's ninth types are one number each in every slot; every other
/// number means what it always did.
#[test]
fn the_ninth_types_take_one_free_number_each_and_move_no_other() {
    for blk in 0..FX_NUM_BLOCKS {
        for m in 0..=127u8 {
            let (eff, sub) = (fx_effective_block(blk, m), fx_sub_model(blk, m));
            if !fx_is_assignable(blk) {
                assert_eq!((eff, sub), (blk, m), "block {blk} model {m}");
            } else if m == FX_MODEL_TWIN_ECHO {
                assert_eq!((eff, sub), (FX_DELAY, DELAY_TWIN), "block {blk}");
                assert_eq!(fx_encode_model(blk, FX_DELAY, DELAY_TWIN), m, "block {blk}");
                assert_eq!(type_key(blk, m), m, "block {blk}");
            } else if m == FX_MODEL_IR_REVERB {
                assert_eq!((eff, sub), (FX_DYNEQ, FXEXT_CONV_REVERB), "block {blk}");
                assert_eq!(fx_encode_model(blk, FX_DYNEQ, FXEXT_CONV_REVERB), m, "block {blk}");
                assert_eq!(type_key(blk, m), m, "block {blk}");
            } else {
                assert_eq!((eff, sub), (fx_cat_to_block(m >> 3).unwrap_or(blk), m & 7), "block {blk} model {m}");
                let own = fx_block_to_cat(eff).unwrap();
                let hold = if own == FXCAT_FEEDBACK { FEEDBACK_HOLD } else { 0 };
                let key = if own == FXCAT_GATE && sub > 2 && sub != FXGATE_SOFT { FXCAT_GATE << 3 } else { ((own << 3) | sub) & !hold };
                assert_eq!(type_key(blk, m), key, "block {blk} model {m}");
            }
        }
    }
    for m in 0..=127u8 {
        let (cat, sub) = fx_type_parts(m);
        let type_less_gate = cat == FXCAT_GATE && sub > 2 && sub != FXGATE_SOFT && m != FX_MODEL_IR_REVERB;
        assert_eq!(fx_type_byte(cat, sub), if type_less_gate { FXCAT_GATE << 3 } else { m }, "{m}");
    }
    // a Gate's own slot can hold a 3: it plays the Classic Gate, not the Twin Echo that has 11 for its number;
    // sub 4 (12) is Soft Gate, 13 is the IR Reverb, and sub 6 (14) falls back to Classic Gate (8).
    assert_eq!(
        (type_key(FX_GATE, 3), type_key(FX_GATE, 11), type_key(FX_DRIVE, 12), type_key(FX_DRIVE, 13), type_key(FX_DRIVE, 14)),
        (8, 11, 12, 13, 8)
    );
}

#[test]
fn assignable_fx_encoding_bijection_exhaustive() {
    for blk in 0..FX_NUM_BLOCKS {
        if !fx_is_assignable(blk) {
            continue;
        }
        for eff in 0..=FX_DYNEQ {
            if !fx_slot_can_run(eff) {
                continue;
            }
            // Gate supports 0, 1, 2, 4 (3 is reserved for FX_MODEL_TWIN_ECHO).
            let subs: &[u8] = if eff == FX_GATE { &[0, 1, 2, FXGATE_SOFT] } else { &[0, 1, 2, 3, 4, 5, 6, 7] };
            for &sub in subs {
                let enc = fx_encode_model(blk, eff, sub);
                assert!(enc < 0x80, "encoded model byte must be 7-bit clean: {enc:#x}");
                assert_eq!(
                    fx_effective_block(blk, enc),
                    eff,
                    "bijection failed for blk={blk} eff={eff} sub={sub}"
                );
                assert_eq!(
                    fx_sub_model(blk, enc),
                    sub,
                    "sub_model bijection failed for blk={blk} eff={eff} sub={sub}"
                );
            }
        }
    }
}

#[test]
fn sysex_struct_wire_roundtrips_are_7bit_clean() {
    let mut rng = Rng(0x515E_0001_0002_0003);
    for _ in 0..300 {
        let mut km = TonexKnobMap::default();
        for layer in 0..2 {
            for knob in 0..4 {
                if rng.u8() & 1 == 0 {
                    km.layers[layer][knob] = Some(TonexKnobTarget {
                        block: rng.u8() % (FX_NUM_BLOCKS as u8),
                        pidx: rng.u8() % 4,
                    });
                }
            }
        }
        let w = km.to_wire();
        assert!(w.iter().all(|&b| b < 0x80));
        assert_eq!(TonexKnobMap::from_wire(&w), km);

        let mtap = TonexMtapUnit {
            block: (rng.u8() % (FX_NUM_BLOCKS as u8)).min(13),
            flags: rng.u8() & 0x7F,
            taps: std::array::from_fn::<_, MTAP_TAPS, _>(|_| TonexMtapTap {
                time: (rng.next_u64() as u16) & 0x3FFF,
                fb: rng.u8() & 0x7F,
                pan: rng.u8() & 0x7F,
                lvl: rng.u8() & 0x7F,
            }),
        };
        let mw = mtap.to_wire();
        assert!(mw.iter().all(|&b| b < 0x80));
        assert_eq!(TonexMtapUnit::from_wire(&mw), Some(mtap));

        let dyneq = TonexDynEqCfg {
            bands: std::array::from_fn(|_| TonexDynEqBand {
                flags: rng.u8() & 0x7F,
                freq_cc: rng.u8() & 0x7F,
                q_cc: rng.u8() & 0x7F,
                thr_cc: rng.u8() & 0x7F,
                range_cc: rng.u8() & 0x7F,
                att_cc: rng.u8() & 0x7F,
                rel_cc: rng.u8() & 0x7F,
                gain_cc: rng.u8() & 0x7F,
            }),
        };
        let dw = dyneq.to_wire();
        assert_eq!(dw.len(), DYNEQ_BANDS * 8);
        assert!(dw.iter().all(|&b| b < 0x80));
        assert_eq!(TonexDynEqCfg::from_wire(&dw), Some(dyneq));

        let cal = TonexNamCalCfg {
            units: std::array::from_fn(|_| TonexNamCalUnit {
                in_cal_on: (rng.u8() & 1) != 0,
                out_mode: match rng.u8() % 3 {
                    0 => TonexNamOutMode::Raw,
                    1 => TonexNamOutMode::Normalized,
                    _ => TonexNamOutMode::Calibrated,
                },
                in_db10: ((rng.next_u64() % 481) as i16) - 240,
                out_db10: ((rng.next_u64() % 481) as i16) - 240,
            }),
        };
        let cw = cal.to_wire();
        assert!(cw.iter().all(|&b| b < 0x80));
        assert_eq!(TonexNamCalCfg::from_wire(&cw), Some(cal));
    }
}

#[test]
fn eq_cut_ext_and_mtap_stay_canonical_across_set_and_clear_sequences() {
    // Regression proof for Counterexample #2: clearing index 0 must compact remaining entries so
    // derived PartialEq never disagrees with semantic lookup or wire-deserialized order.
    let mut eq = TonexEqCutExt::default();
    eq.set(TonexEqBlockCut { blk: 2, lo_cc: 40, hi_cc: 100, lo_slope: 1, hi_slope: 2 });
    eq.set(TonexEqBlockCut { blk: 6, lo_cc: 30, hi_cc: 90, lo_slope: 0, hi_slope: 1 });
    eq.set(TonexEqBlockCut::off(2));
    let mut fresh = TonexEqCutExt::default();
    fresh.set(TonexEqBlockCut { blk: 6, lo_cc: 30, hi_cc: 90, lo_slope: 0, hi_slope: 1 });
    assert_eq!(eq, fresh, "TonexEqCutExt must stay compacted after clearing slot 0");
    assert!(eq.semantically_eq(&fresh));

    let mut mtap = TonexMtapCfg::default();
    let u1 = TonexMtapUnit::original(2);
    let mut u2 = TonexMtapUnit::original(7);
    u2.flags = 1;
    mtap.set_for_block(2, Some(u1));
    mtap.set_for_block(7, Some(u2));
    mtap.set_for_block(2, None);
    let mut fresh_m = TonexMtapCfg::default();
    fresh_m.set_for_block(7, Some(u2));
    assert!(mtap.semantically_eq(&fresh_m), "TonexMtapCfg semantic equality must ignore slot index");
}

#[test]
fn parse_incoming_never_panics_on_mixed_sizes_truncated_and_mutated_frames() {
    const SEED: u64 = 0xF022_CAFE_BEEF_9999;
    let mut rng = Rng(SEED);

    // Representative valid OpenRig SysEx frames for truncation and single-byte mutation testing.
    let valid_seeds: &[&[u8]] = &[
        &[0xF0, 0x7D, 0x4E, 0x32, 0x65, 0x01, 0x00, 0x00, 0x01, 0x03, 0x2F, 0x10, 0x03, 0x0E, 0x1F, 0x00, 0x01, 0xF7],
        &[0xF0, 0x7D, 0x4E, 0x32, 0x5D, 14, 100, 0xF7],
        &[0xF0, 0x7D, 0x4E, 0x32, 0x5E, 9, 0xF7],
        &[0xF0, 0x7D, 0x4E, 0x32, 0x70, 0x04, 0x01, 3, 0x03, 32, 0, 10, 20, 30, 40, 0xF7],
        &[0xF0, 0x7D, 0x4E, 0x32, 0x41, 2, 4, 16, 2, 30, 0x0F, 0x00, 0x00, 64, 50, 60, 70, 80, 0, 1, 3, 0xF7],
    ];

    let check_packet = |case_idx: usize, buf: &[u8]| {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = parse_incoming(buf);
        })) {
            panic!(
                "parse_incoming panicked (seed=0x{SEED:016X}, case={case_idx}, len={}, bytes={buf:02X?}): {payload:?}",
                buf.len()
            );
        }
    };

    for i in 0..6000 {
        let len = match i % 5 {
            0 | 1 => rng.range(0, 96),
            2 | 3 => rng.range(97, 512),
            _ => rng.range(513, 1024), // covers ~604 B flash chunks and larger SysEx frames
        };
        let mut buf = match i % 4 {
            0 => {
                // Synthetic SysEx frame with valid OpenRig header and 7-bit payload.
                let mut v = Vec::with_capacity(len.max(6));
                v.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, rng.u8() & 0x7F]);
                for _ in 5..len.saturating_sub(1) {
                    v.push(rng.u8() & 0x7F);
                }
                v.push(0xF7);
                v
            }
            1 => {
                // Truncated valid SysEx frame.
                let base = valid_seeds[i % valid_seeds.len()];
                let cut = rng.range(0, base.len().saturating_sub(1));
                base[..cut].to_vec()
            }
            2 => {
                // Single-byte-mutated valid SysEx frame (or extended up to 604+ B).
                let base = valid_seeds[i % valid_seeds.len()];
                let mut v = base.to_vec();
                if i % 8 == 2 {
                    v.pop();
                    v.resize(len.max(v.len()), rng.u8() & 0x7F);
                    v.push(0xF7);
                }
                let pos = rng.range(0, v.len() - 1);
                v[pos] = rng.u8();
                v
            }
            _ => (0..len).map(|_| rng.u8()).collect(),
        };
        if buf.len() > 1024 {
            buf.truncate(1024);
        }
        check_packet(i, &buf);
    }
}

#[test]
fn delay_split_and_sdram_curve_exhaustive_invariants() {
    for n0 in (0..=DELAY_LINE_SAMPLES + 5000).step_by(1777) {
        for n1 in (0..=DELAY_LINE_SAMPLES + 5000).step_by(1777) {
            let (a, b) = delay_split(n0, n1);
            assert!(a <= n0 && b <= n1 && a + b <= DELAY_LINE_SAMPLES);
        }
    }
    for sub in 0u8..8 {
        for p0 in 0u8..=127 {
            let ms = delay_time_ms_sdram(sub, p0);
            assert!(ms.is_finite() && ms > 0.0);
            assert_eq!(delay_p0_for_ms_sdram(sub, ms), p0, "sub={sub} p0={p0}");
        }
    }
}

#[test]
fn tap_counter_never_panics_on_non_monotonic_timestamps() {
    let mut tc = TapCounter::default();
    assert_eq!(tc.tap(1000), None);
    assert_eq!(tc.tap(900), None); // previously panicked with u64 underflow
    let bpm = tc.tap(1400).expect("500 ms interval -> 120 BPM");
    assert!((bpm - 120.0).abs() <= 1.0);
    let mut rng = Rng(0x7A90_1234_5678_9ABC);
    for _ in 0..1000 {
        let _ = tc.tap(rng.next_u64() % 10_000);
    }
}

#[test]
fn cpu_estimator_enforces_mod_and_rotary_limits_and_bounds() {
    let mut fx = [TonexFxBlock { enabled: false, model: 0, p: [64; 4] }; FX_NUM_BLOCKS];
    for &slot in &[FX_GATE, FX_COMP, FX_MOD] {
        fx[slot].enabled = true;
        fx[slot].model = fx_encode_model(slot, FX_MOD, 0);
    }
    let two_mod = {
        let mut f2 = fx;
        f2[FX_MOD].enabled = false;
        tonex_cpu::estimate(&f2, [false, false], false)
    };
    let three_mod = tonex_cpu::estimate(&fx, [false, false], false);
    assert_eq!(three_mod.parts.len(), 2, "FX_MOD must cap at 2 instances");
    assert!((three_mod.total - two_mod.total).abs() < 1e-6);

    let mut fx_rot = [TonexFxBlock { enabled: false, model: 0, p: [64; 4] }; FX_NUM_BLOCKS];
    for &slot in &[FX_DRIVE, FX_FILTER, FX_MOD2] {
        fx_rot[slot].enabled = true;
        fx_rot[slot].model = fx_encode_model(slot, FX_MOD2, MOD2_ROTARY_MODEL);
    }
    let rot_est = tonex_cpu::estimate(&fx_rot, [false, false], false);
    assert_eq!(rot_est.parts.len(), 2, "Rotary Speaker must cap at 2 instances");
    assert!(rot_est.total >= tonex_cpu::BASE);
    assert!(rot_est.parts.windows(2).all(|w| w[0].2 >= w[1].2));
}

#[test]
fn namb_rejects_non_finite_weights_and_nam_level_handles_special_floats() {
    let mut weights = vec![0.01f32; A2LITE_WEIGHT_COUNT];
    let mut namb = encode_a2lite_namb(&weights, 48_000.0, Some(-18.0)).unwrap();
    assert!(parse_namb(&namb, "Test".into()).is_ok());

    // Corrupt weight[0] to f32::NAN and recompute CRC32 so it reaches the weight finiteness check.
    let weights_off = u32::from_le_bytes(namb[12..16].try_into().unwrap()) as usize;
    namb[weights_off..weights_off + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    let n = namb.len();
    let crc = crc32_ieee(&namb[..n - 4]);
    namb[n - 4..].copy_from_slice(&crc.to_le_bytes());
    assert!(parse_namb(&namb, "Test".into()).is_err(), "parse_namb must reject NaN weights");

    // Exhaustive special float check on nam_level_cc_for_db.
    for &db in &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1000.0, -24.0, 0.0, 6.0, 1000.0] {
        let (cc, actual) = nam_level_cc_for_db(db);
        assert!((12..=127).contains(&cc), "cc out of 12..=127 for db={db}: {cc}");
        assert!(actual.is_finite(), "non-finite actual dB for db={db}: {actual}");
    }
    weights[0] = f32::INFINITY;
    let sanitized = encode_a2lite_namb(&weights, 48_000.0, None).unwrap();
    let parsed = parse_namb(&sanitized, "TestInf".into()).expect("encoded namb sanitizes Inf to 0.0");
    assert_eq!(parsed.weights[0], 0.0);
}

#[test]
fn type_default_params_covers_entire_catalog_with_7bit_values() {
    for &(cat, model, _id) in CATALOG_IDS {
        let (blk, key) = if cat == CAT_AMP {
            (pod_midi::tonex::FX_NAM1, model)
        } else if cat == CAT_CAB {
            (pod_midi::tonex::FX_CAB1, model)
        } else {
            (FX_EQ, fx_type_byte(cat, model))
        };
        let p = type_default_params(blk, key)
            .unwrap_or_else(|| panic!("missing type_default_params for cat={cat} model={model}"));
        assert!(p.iter().all(|&v| v < 0x80), "non-7-bit default for cat={cat} model={model}: {p:?}");
    }
    assert_eq!(COMP_MODELS.len(), 8);
    for (i, m) in COMP_MODELS.iter().enumerate() {
        assert!(!m.name.is_empty() && !m.blurb.is_empty(), "comp model {i}");
        assert!(m.defaults.iter().all(|&v| v <= 127), "comp model {i}");
    }
    assert_eq!(comp_model(9).name, "Opto");
}

#[test]
fn mtap_original_taps_and_sync_free_conversion_roundtrip() {
    let o = TonexMtapUnit::original(FX_DELAY as u8);
    for (i, &(rat, l, r)) in MTAP_ORIGINAL.iter().enumerate() {
        assert!((o.tap_share(i, 500.0) - rat).abs() < 1e-3);
        let g = o.taps[i].lvl as f32 / 127.0 * MTAP_LEVEL_MAX;
        let p = o.taps[i].pan as f32 / 127.0;
        assert!((g * (1.0 - p) - l).abs() < 0.01 && (g * p - r).abs() < 0.01, "tap {i}");
    }
    for time_ms in [150.0f32, 400.0, 900.0] {
        let mut u = o;
        u.set_free(true, time_ms);
        assert!(u.is_free());
        for i in 0..MTAP_TAPS {
            assert!((u.tap_ms(i, time_ms) - o.tap_ms(i, time_ms)).abs() < 0.2, "tap {i}");
            assert!((u.tap_ms(i, 1234.0) - o.tap_ms(i, time_ms)).abs() < 0.2, "Free ignores Time");
        }
        u.set_free(false, time_ms);
        assert!(!u.is_free());
        for i in 0..MTAP_TAPS {
            assert!((u.tap_ms(i, time_ms) - o.tap_ms(i, time_ms)).abs() < 0.25, "tap {i} ms roundtrip at {time_ms}");
            if (time_ms - 400.0).abs() < 0.1 {
                assert!((u.taps[i].time as i32 - o.taps[i].time as i32).abs() <= 2, "tap {i} at {time_ms}");
            }
        }
    }
}
