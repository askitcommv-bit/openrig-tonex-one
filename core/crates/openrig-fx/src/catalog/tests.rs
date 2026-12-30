use super::*;
use std::collections::HashSet;

/// What the firmware runs for each sub-model of each family, read off its `switch` / `if` chains:
/// `table[sub] = Some(model it runs)`, `None` = no audio change (or no such model).
fn firmware_switch(f: Family) -> Vec<Option<u8>> {
    let assignable = |handled: u8, fallback: fn(u8) -> u8| (0..8u8).map(|s| Some(if s < handled { s } else { fallback(s) })).collect();
    match f {
        // fx_process_gate: 0 classic, 1 hard, 2 expander, 4 soft (sub 3 is FX_MODEL_TWIN_ECHO).
        Family::Gate => vec![Some(0), Some(1), Some(2), Some(0), Some(4), Some(0), Some(0), Some(0)],
        // comp.c `voice`: all eight cases.
        Family::Comp => assignable(8, |s| s),
        // fx_process_drive: cases 1..6, default TS808.
        Family::Drive => assignable(7, |_| 0),
        // fx_process_drive2: 0 RC Booster, 2 silicon, 3 bitcrusher, 4 tape, 5 sag, anything else germanium.
        Family::Drive2 => assignable(6, |_| 1),
        // feedback_process: bits 0..1 harmonic, bit 2 Hold: all eight.
        Family::Feedback => assignable(8, |s| s),
        // fx_process_eq: 0..3 tone stacks, 4..7 multi-band.
        Family::Eq => assignable(8, |s| s),
        // FXCAT_EXT: sub 0..7 are implemented (dyneq + 6 v1.6 FX + attack doubler), 8 = IR Reverb.
        Family::Ext => (0..9u8).map(Some).collect(),
        // fx_process_filter: 0..4 wah/filter, 5 ringmod (fw/fx_ringmod.c).
        Family::Filter => assignable(6, |_| 0),
        // fx_process_mod + fx_v16: 0..4 mod1, 5 modern stereo, 6 classic stereo, 7 stereo expander.
        Family::Mod => assignable(8, |s| s),
        // fx_process_mod2: <= 2 phasers / vibe, 3, 4, 6 slicer, else rotary.
        Family::Mod2 => assignable(7, |_| 5),
        // fx_process_pitch: 2, 3, 5, 6, 7 explicit, 4 whammy, else ratio (m == 0 ? 0.5 : 2.0).
        Family::Pitch => assignable(8, |_| 1),
        // fx_process_delay_trails: 7 = Reverse (v1.3.53; before it ran the plain path), 8 = Twin Echo.
        Family::Delay => (0..9u8).map(Some).collect(),
        // fx_process_reverb_trails: 0..7 explicit (7 Shimmer Plate since v1.3.71).
        Family::Reverb => assignable(8, |s| s),
        // acoustic_process: voice >= 6 -> 0.
        Family::Acoustic => assignable(6, |_| 0),
        // freeze_process: 0 latch, 1 momentary, 2 auto swell, 3 sample grabber, else 0.
        Family::Freeze => assignable(4, |_| 0),
        // amp_sim_process: 1..16 (0 is the NAM capture), past 16 returns untouched.
        Family::Amp => (0..24u8).map(|s| (1..=16).contains(&s).then_some(s)).collect(),
        // cab_ir_process: 0 custom, 1..16 built in, past 16 -> 1 (Mesa 4x12).
        Family::Cab => (0..24u8).map(|s| Some(if s <= 16 { s } else { 1 })).collect(),
        // run_nam_block.
        Family::Nam => vec![Some(0)],
    }
}

#[test]
fn every_firmware_case_has_exactly_one_spec_and_resolve_follows_the_firmware() {
    for f in Family::ALL {
        let fam = family(f);
        let table = firmware_switch(f);
        for (sub, runs) in table.iter().enumerate() {
            let sub = sub as u8;
            let got = resolve(f, sub).map(|(m, exact)| (m.sub, exact));
            assert_eq!(got, runs.map(|r| (r, r == sub)), "{f:?} sub {sub}");
            let own = table[sub as usize] == Some(sub);
            assert_eq!(fam.models.iter().filter(|m| m.sub == sub).count(), own as usize, "{f:?} sub {sub}: one spec per handled sub");
        }
        for m in fam.models {
            assert_eq!(m.family, f, "{}", m.id);
            assert_eq!(table.get(m.sub as usize).copied().flatten(), Some(m.sub), "{} points at a sub the firmware doesn't run", m.id);
        }
    }
    // Assignable families see only the low 3 bits, as the firmware does, but for the Delay's ninth.
    assert_eq!(resolve(Family::Delay, 8).map(|(m, e)| (m.id, e)), Some(("delay.twin", true)));
    assert_eq!(resolve(Family::Delay, 8 + 1).map(|(m, e)| (m.id, e)), Some(("delay.pingpong", true)));
    assert_eq!(resolve(Family::Reverb, 8).map(|(m, e)| (m.id, e)), Some(("reverb.hall", true)));
    assert_eq!(resolve(Family::Drive, 8 + 6).map(|(m, e)| (m.id, e)), Some(("drive.sd1", true)));
    assert_eq!(resolve(Family::Freeze, 3).map(|(m, e)| (m.id, e)), Some(("freeze.micro_looper", true)));
    assert_eq!(resolve(Family::Freeze, 4).map(|(m, e)| (m.id, e)), Some(("freeze.latch", false)));
    assert!(resolve(Family::Amp, 0).is_none() && resolve(Family::Amp, 17).is_none());
}

#[test]
fn families_follow_family_all() {
    let order: Vec<Family> = families().iter().map(|f| f.family).collect();
    assert_eq!(order, Family::ALL);
    let codes: Vec<Option<u8>> = families().iter().map(|f| f.code()).collect();
    assert_eq!(codes, Family::ALL.map(|f| f.fx_cat()));
    for f in families() {
        assert_eq!(f.default_model().sub, f.default_sub);
        assert!(!f.models.is_empty() && !f.name.is_empty());
        if let Some(mp) = f.mix_param {
            assert!(f.models.iter().all(|m| !m.params[mp as usize].hidden && m.params[mp as usize].label == if f.family == Family::Acoustic { "Body" } else { "Mix" }), "{:?}", f.family);
        }
        let subs: Vec<u8> = f.models.iter().map(|m| m.sub).collect();
        assert!(subs.windows(2).all(|w| w[0] < w[1]), "{:?} models in sub order", f.family);
    }
}

/// Model ids are stable: never renumbered, renamed or reused. Add new ones at the end of their
/// family; never edit this list otherwise.
const IDS: &[&str] = &[
    "gate.classic", "gate.hard", "gate.expander", "gate.soft",
    "comp.opto", "comp.vca", "comp.dyna", "comp.ross", "comp.blend", "comp.cs3", "comp.fet", "comp.squeezer",
    "drive.ts808", "drive.klon", "drive.rat", "drive.muff", "drive.bluesbreaker", "drive.treble_boost", "drive.sd1",
    "drive2.rc_booster", "drive2.fuzz_ge", "drive2.fuzz_si", "drive2.bitcrusher", "drive2.tape_cassette", "drive2.voltage_sag",
    "feedback.fundamental", "feedback.octave", "feedback.octave_fifth", "feedback.two_octaves",
    "feedback.hold_fundamental", "feedback.hold_octave", "feedback.hold_octave_fifth", "feedback.hold_two_octaves",
    "eq.three_band", "eq.mid_scoop", "eq.british", "eq.tilt", "eq.param3", "eq.graphic10", "eq.param10", "eq.mesa5",
    "ext.dyneq", "ext.aw_galactic", "ext.aw_cybercity", "ext.lofi_delay", "ext.lofi_reverb", "ext.resonator", "ext.fb_looper", "ext.doubler", "ext.ir_reverb",
    "filter.autowah", "filter.funk_wah", "filter.crybaby", "filter.qtron", "filter.lfo", "filter.ringmod",
    "mod.chorus", "mod.tri_chorus", "mod.flanger", "mod.jet_flanger", "mod.vibrato",
    "mod.modern_stereo", "mod.classic_stereo", "mod.stereo_expander",
    "mod2.phaser4", "mod2.phaser8", "mod2.univibe", "mod2.opto_trem", "mod2.harmonic_trem", "mod2.rotary", "mod2.slicer",
    "pitch.octave_down", "pitch.octave_up", "pitch.organ", "pitch.detune", "pitch.whammy", "pitch.drop", "pitch.harmonizer",
    "pitch.glide",
    "delay.tape", "delay.pingpong", "delay.digital", "delay.bbd", "delay.mod", "delay.slapback", "delay.four_tap",
    "delay.reverse", "delay.twin",
    "reverb.hall", "reverb.plate", "reverb.spring", "reverb.room", "reverb.shimmer", "reverb.studio_plate", "reverb.cloud", "reverb.shimmer_plate",
    "acoustic.dreadnought", "acoustic.jumbo", "acoustic.parlor", "acoustic.nylon", "acoustic.dread12", "acoustic.jumbo12",
    "freeze.latch", "freeze.momentary", "freeze.auto_swell", "freeze.micro_looper",
    "amp.twin", "amp.bassman", "amp.jc120", "amp.dumble", "amp.ac30", "amp.plexi", "amp.jcm800", "amp.rockerverb",
    "amp.dual_recto", "amp.mark", "amp.5150", "amp.slo100", "amp.be100", "amp.vh4", "amp.svt", "amp.b7k",
    "cab.custom", "cab.mesa_4x12", "cab.marshall_4x12_gb", "cab.marshall_4x12_t75", "cab.evh_4x12", "cab.orange_4x12",
    "cab.bogner_4x12", "cab.friedman_4x12", "cab.twin_2x12", "cab.ac30_2x12", "cab.mesa_2x12", "cab.jc120_2x12",
    "cab.bassman_4x10", "cab.tweed_1x12", "cab.cream_1x12", "cab.svt_8x10", "cab.bass_4x10_horn",
    "nam.capture",
];

#[test]
fn ids_are_unique_stable_and_prefixed() {
    let ids: Vec<&str> = models().map(|m| m.id).collect();
    assert_eq!(ids, IDS);
    let set: HashSet<&str> = ids.iter().copied().collect();
    assert_eq!(set.len(), ids.len());
    for m in models() {
        let (fam, name) = m.id.split_once('.').expect("family.name");
        assert_eq!(fam, m.family.key(), "{}", m.id);
        assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "{}", m.id);
        assert_eq!(model(m.id).map(|x| (x.family, x.sub)), Some((m.family, m.sub)));
    }
    // ids the chain format already uses
    for id in ["drive.sd1", "drive.ts808", "delay.tape", "eq.three_band", "comp.opto"] {
        assert!(model(id).is_some(), "{id}");
    }
    // retired ids are never used again, and still load (as their successor)
    for (old, new) in RETIRED {
        assert!(!ids.contains(old), "{old} is retired");
        assert_eq!(model(old).map(|m| m.id), Some(*new), "{old}");
    }
    let mic_ids: HashSet<&str> = MICS.iter().map(|m| m.id).collect();
    assert_eq!(mic_ids.len(), MICS.len());
    assert!(MICS.iter().all(|m| m.id.starts_with("mic.")));
}

#[test]
fn model_counts() {
    let counts: Vec<(Family, usize)> = families().iter().map(|f| (f.family, f.models.len())).collect();
    use Family::*;
    #[rustfmt::skip]
    let want = vec![(Gate, 4), (Comp, 8), (Drive, 7), (Drive2, 6), (Feedback, 8), (Eq, 8), (Ext, 9), (Filter, 6), (Mod, 8), (Mod2, 7), (Pitch, 8), (Delay, 9), (Reverb, 8), (Acoustic, 6), (Freeze, 4), (Amp, 16), (Cab, 17), (Nam, 1)];
    assert_eq!(counts, want);
    assert_eq!(models().count(), 140);
}

/// Every knob of every model and every setting outside the knobs.
fn all_params() -> Vec<(String, &'static ParamSpec)> {
    let mut v: Vec<(String, &'static ParamSpec)> = models().flat_map(|m| m.params.iter().enumerate().map(move |(i, p)| (format!("{} p{i}", m.id), p))).collect();
    v.extend(settings::ALL.iter().map(|(n, p)| (n.to_string(), *p)));
    v
}

#[test]
fn readouts_fit_the_value_box() {
    for (name, p) in all_params() {
        for v in 0..=255u8 {
            let s = p.format(v);
            assert!(!s.is_empty(), "{name} {v}");
            assert!(s.chars().count() <= MAX_READOUT_CHARS, "{name} {v}: {s:?} is {} chars", s.chars().count());
            assert!(!s.contains("NaN") && !s.contains("inf") && !s.contains("-0.0") && !s.starts_with("-0%"), "{name} {v}: {s:?}");
        }
    }
}

#[test]
fn typed_readouts_round_trip() {
    for (name, p) in all_params() {
        for v in p.values() {
            let s = p.format(v);
            let back = p.parse(&s).unwrap_or_else(|| panic!("{name}: {s:?} doesn't parse"));
            assert_eq!(p.format(back), s, "{name} {v}");
            let unique = p.values().filter(|&u| p.format(u) == s).count() == 1;
            if unique {
                assert_eq!(back, v, "{name}: {s:?}");
            }
            // Case and spacing don't matter.
            assert_eq!(p.parse(&format!("  {}  ", s.to_uppercase())).map(|u| p.format(u)), Some(s.clone()), "{name} {v}");
        }
    }
}

#[test]
fn value_for_inverts_value() {
    for (name, p) in all_params() {
        for v in p.values() {
            if let Some(x) = p.value(v).filter(|x| x.is_finite()) {
                let u = p.value_for(x);
                assert_eq!(p.value(u), Some(x), "{name} {v}");
            }
        }
    }
}

fn knob(id: &str, i: usize) -> &'static ParamSpec {
    &model(id).unwrap().params[i]
}

fn typed(id: &str, i: usize, text: &str) -> String {
    let p = knob(id, i);
    p.format(p.parse(text).unwrap_or_else(|| panic!("{id} p{i}: {text:?}")))
}

#[test]
fn typed_values_with_units_words_and_prefixes() {
    assert_eq!(typed("delay.tape", 0, "2 s"), "2.00 s");
    assert_eq!(typed("delay.tape", 0, "1,2 s"), "1.20 s");
    assert!(typed("delay.tape", 0, "800ms").starts_with("8"));
    assert_eq!(typed("delay.tape", 0, "0.5"), "20.0 ms", "a bare number is in the readout's unit (ms)");
    assert_eq!(typed("reverb.hall", 0, "3120 ms"), "3.12 s");
    assert_eq!(typed("cab.mesa_4x12", 0, "off"), "Off");
    assert_eq!(knob("cab.mesa_4x12", 0).parse("off"), Some(0));
    assert_eq!(knob("cab.mesa_4x12", 1).parse("OFF"), Some(126));
    assert_eq!(typed("cab.mesa_4x12", 1, "6k"), "5.95 kHz", "nearest step (5.95 / 6.05 kHz)");
    assert_eq!(typed("cab.mesa_4x12", 1, "6.05 kHz"), "6.05 kHz");
    assert_eq!(typed("gate.classic", 3, "mute"), "Mute");
    assert!(typed("gate.classic", 0, "-60").starts_with("-60"));
    assert_eq!(typed("comp.vca", 1, "lim"), "Limiter");
    assert_eq!(typed("comp.vca", 1, "4:1"), "4.0:1");
    assert_eq!(typed("comp.fet", 1, "all"), "All");
    assert_eq!(typed("comp.fet", 1, "12"), "12:1");
    assert_eq!(typed("pitch.harmonizer", 1, "maj"), "Major");
    assert_eq!(typed("pitch.harmonizer", 1, "dor"), "Dorian");
    assert_eq!(typed("pitch.harmonizer", 0, "f#"), "F#");
    assert_eq!(typed("pitch.harmonizer", 2, "+5th"), "+5th");
    assert_eq!(typed("pitch.whammy", 0, "-7"), "-7 st");
    assert_eq!(typed("pitch.whammy", 0, "7"), "+7 st");
    assert_eq!(typed("pitch.drop", 0, "-2"), "-2 (D)");
    assert_eq!(typed("pitch.drop", 0, "std"), "Std (0)");
    assert_eq!(typed("mod.jet_flanger", 3, "-50%"), "-50%");
    assert_eq!(typed("mod.chorus", 1, "±2 ms"), "±2.00 ms");
    assert_eq!(typed("acoustic.dreadnought", 1, "-50"), "-51%");
    assert!(knob("delay.tape", 0).parse("").is_none() && knob("delay.tape", 0).parse("fast").is_none());
    let blend = &settings::MIC_BLEND;
    assert_eq!(blend.format(blend.parse("65/35").unwrap()), "65/35");
}

#[test]
fn firmware_formula_spot_checks() {
    assert_eq!(knob("gate.classic", 0).format(0), "-80.0 dB");
    assert_eq!(knob("gate.classic", 0).format(127), "-20.0 dB");
    assert_eq!(knob("gate.classic", 3).format(127), "-9.1 dB", "floor is 0.35 gain");
    assert_eq!(knob("gate.expander", 1).format(127), "31.0:1", "slope capped at 30");
    assert_eq!(knob("gate.expander", 3).format(127), "120 ms");
    assert_eq!(knob("gate.soft", 1).format(0), "5.00 ms");
    assert_eq!(knob("gate.soft", 1).format(127), "800 ms");
    assert_eq!(knob("gate.soft", 2).format(127), "100%");
    assert_eq!(knob("gate.soft", 3).format(0), "Mute");
    assert_eq!(knob("gate.soft", 3).format(127), "-6.0 dB", "floor is 0.50 gain");
    assert_eq!(knob("delay.tape", 0).format(127), "2.00 s");
    assert_eq!(knob("delay.tape", 2).format(127), "100%");
    assert_eq!(knob("delay.slapback", 0).format(127), "150 ms");
    assert_eq!(knob("delay.slapback", 1).format(127), "50%");
    assert_eq!(knob("reverb.hall", 2).format(127), "78%");
    assert_eq!(knob("amp.twin", 3).format(64), "+0.1 dB");
    assert_eq!(knob("amp.twin", 2).format(64), "0.0 dB");
    assert_eq!(knob("cab.mesa_4x12", 3).format(127), "5.00 ms");
    assert_eq!(knob("nam.capture", 0).format(64), "0.0 dB");
    assert_eq!(knob("nam.capture", 0).format(0), "-12.0 dB");
    assert_eq!(knob("nam.capture", 0).format(127), "+12.0 dB");
    assert_eq!(knob("nam.capture", 3).format(80), "5.00 ms");
    assert_eq!(knob("nam.capture", 3).format(127), "40.0 ms");
    assert_eq!(knob("eq.three_band", 0).format(0), "-12.0 dB");
    assert_eq!(knob("eq.three_band", 0).format(127), "+8.0 dB");
    assert_eq!(knob("eq.three_band", 3).format(0), "-6.0 dB");
    assert_eq!(knob("eq.three_band", 3).format(127), "+6.0 dB");
    assert_eq!(knob("comp.vca", 1).format(126), "19.7:1");
    assert_eq!(knob("comp.fet", 2).format(127), "1.10 s");
    assert_eq!(knob("mod.chorus", 0).format(127), "5.62 Hz");
    assert_eq!(knob("mod.vibrato", 0).format(127), "8.62 Hz");
    assert_eq!(knob("mod2.rotary", 0).format(127), "8.00 Hz");
    assert_eq!(knob("mod2.opto_trem", 3).format(127), "180°");
    assert_eq!(knob("filter.autowah", 1).format(127), "Q 6.25");
    assert_eq!(knob("filter.autowah", 2).format(127), "394-4.2k");
    assert_eq!(knob("pitch.whammy", 0).format(101), "+7 st");
    assert_eq!(knob("pitch.drop", 0).format(21), "-2 (D)");
    assert_eq!(knob("pitch.drop", 0).format(127), "-12 (Oct)");
    assert_eq!(knob("pitch.detune", 0).format(127), "±35.0 c");
    assert_eq!(knob("freeze.latch", 1).format(127), "1.50 s");
    assert_eq!(knob("freeze.latch", 2).format(127), "3.00 s");
    assert_eq!(knob("acoustic.dreadnought", 3).format(64), "0.0 dB");
    assert_eq!(knob("drive2.rc_booster", 0).format(0), "0.0 dB");
    assert_eq!(knob("drive2.rc_booster", 0).format(127), "+20.0 dB");
    assert_eq!(knob("drive2.rc_booster", 1).format(64), "0.0 dB");
    assert_eq!(knob("drive2.rc_booster", 3).format(127), "+15.0 dB");
    assert_eq!(knob("drive2.rc_booster", 3).format(1), "-15.0 dB");
    assert_eq!(knob("drive2.rc_booster", 3).format(0), "-15.2 dB", "(v - 64) * 15 / 63 on both sides");
    assert_eq!(knob("drive2.rc_booster", 2).format(0), "Mute");
    assert_eq!(knob("drive2.rc_booster", 2).format(64), "+0.9 dB");
    assert_eq!(knob("drive2.rc_booster", 2).format(127), "+6.8 dB");
    assert_eq!(knob("drive2.fuzz_ge", 0).format(127), "100%");
    assert_eq!(knob("drive2.fuzz_si", 1).format(64), "50%");
    assert_eq!(knob("drive2.fuzz_ge", 2).format(127), "+4.9 dB");
    assert_eq!(knob("drive2.fuzz_ge", 3).format(0), "Mute");
    assert_eq!(knob("drive2.fuzz_ge", 3).format(127), "0.0 dB");
    assert_eq!(knob("drive2.fuzz_ge", 3).format(64), "-17.9 dB", "audio taper t^3");
    assert_eq!(knob("feedback.fundamental", 0).format(0), "0%");
    assert_eq!(knob("feedback.fundamental", 0).format(64), "41%", "1.6 t²");
    assert_eq!(knob("feedback.octave", 0).format(127), "160%");
    assert_eq!(knob("feedback.fundamental", 1).format(0), "100 ms");
    assert_eq!(knob("feedback.fundamental", 1).format(64), "573 ms");
    assert_eq!(knob("feedback.hold_octave", 1).format(127), "3.20 s");
    assert_eq!(knob("feedback.fundamental", 2).format(0), "-12.0 dB");
    assert_eq!(knob("feedback.two_octaves", 2).format(127), "-60.0 dB");
    assert_eq!(knob("feedback.fundamental", 3).format(127), "100%");
    assert_eq!(settings::EQ_BAND_GAIN.format(64), "0.0 dB");
    assert_eq!(settings::EQ_BAND_FREQ.format(127), "20.0 kHz");
    assert_eq!(knob("delay.twin", 0).format(127), "2.00 s");
    assert_eq!(knob("delay.twin", 1).format(127), "96%");
    assert_eq!(knob("delay.twin", 3).format(127), "100%");
    let twin = |p: &ParamSpec| [1, p.default, 127].map(|v| p.format(v));
    assert_eq!(twin(&settings::TWIN_RATE), ["0.10 Hz", "0.50 Hz", "10.0 Hz"]);
    assert_eq!(twin(&settings::TWIN_SATURATION), ["0%", "30%", "100%"]);
    for p in [&settings::TWIN_RATE, &settings::TWIN_SATURATION] {
        assert_eq!((p.values(), p.parse("0"), p.format(0)), (1..=127, Some(1), p.format(1)), "{}: never the 0 that plays the default", p.label);
    }
    assert_eq!(settings::WET_LOW_CUT.format(0), "Off");
    assert_eq!(settings::WET_LOW_CUT.format(127), "1.00 kHz");
    assert_eq!(settings::WET_HIGH_CUT.format(126), "16.0 kHz");
    assert_eq!(settings::MIC_DIST.format(127), "24.0\"");
    assert_eq!(settings::MIC_DIST.format(64), "12.1\"", "linear, as the firmware");
    // A one-pole low-pass: c = 0.5 has its -3 dB point at 48 kHz * acos(0.75) / 2π ≈ 5.52 kHz.
    assert!((one_pole_hz(0.5) - 5521.0).abs() < 2.0, "{}", one_pole_hz(0.5));
    assert_eq!(one_pole_hz(1.0), f32::INFINITY);
}

#[test]
fn defaults_presets_and_names() {
    for m in models() {
        assert!(m.short.chars().count() <= 14, "{}: short {:?}", m.id, m.short);
        assert!(!m.name.is_empty() && !m.short.is_empty(), "{}", m.id);
        assert!(m.blurb.ends_with('.') && m.blurb.len() < 120, "{}: {:?}", m.id, m.blurb);
        for (i, p) in m.params.iter().enumerate() {
            assert!(p.values().contains(&p.default), "{} p{i}", m.id);
            assert!(p.short.chars().count() <= 8, "{} p{i}: {:?}", m.id, p.short);
            assert_eq!(p.hidden, p.label == "Unused", "{} p{i}", m.id);
        }
        for pr in m.presets {
            assert!(pr.p.iter().all(|&v| v <= 127) && !pr.name.is_empty(), "{}: {}", m.id, pr.name);
        }
        assert_eq!(m.default_block().p, m.default_params());
        assert_eq!(m.default_block().sub, m.sub);
        // the text says no hardware name: core stays hardware-agnostic
        for s in [m.name, m.short, m.blurb].into_iter().chain(m.presets.iter().map(|p| p.name)) {
            assert!(!s.to_lowercase().contains("tonex"), "{}: {s}", m.id);
        }
    }
    for (n, p) in settings::ALL {
        assert!(p.values().contains(&p.default), "{n}");
    }
    for m in settings::MIC_DEFAULTS {
        assert!(m.mic1_type <= settings::MIC1_TYPE.max && m.mic2_type <= settings::MIC2_TYPE.max);
        assert!(m.mic1_angle <= settings::MIC_ANGLE.max && m.mic2_angle <= settings::MIC_ANGLE.max && m.mic2_phase <= 1);
    }
}

#[test]
fn defaults_match_the_firmware_default_chain() {
    // init_default_fx_chain
    let fw: [(Family, u8, [u8; 4]); 13] = [
        (Family::Gate, 0, [38, 32, 24, 0]),
        (Family::Comp, 0, [56, 48, 20, 56]),
        (Family::Drive, 0, [42, 68, 72, 0]),
        (Family::Nam, 0, [64, 64, 127, 0]),
        (Family::Eq, 0, [64, 64, 64, 64]),
        (Family::Mod, 0, [28, 52, 48, 24]),
        (Family::Delay, 1, [46, 46, 36, 72]),
        (Family::Reverb, 0, [62, 54, 34, 96]),
        (Family::Pitch, 0, [72, 108, 92, 48]),
        (Family::Filter, 0, [68, 78, 64, 108]),
        (Family::Mod2, 0, [34, 72, 64, 56]),
        (Family::Cab, 1, [36, 98, 64, 0]),
        (Family::Cab, 2, [36, 98, 64, 0]),
    ];
    for (f, sub, p) in fw {
        assert_eq!(spec(f, sub).unwrap().default_params(), p, "{f:?} {sub}");
    }
    for (f, sub, _) in &fw[..fw.len() - 1] {
        assert_eq!(family(*f).default_sub, *sub, "{f:?}");
    }
}

#[test]
fn tempo_sync() {
    let ids: HashSet<&str> = TEMPO_DIVS.iter().map(|d| d.id).collect();
    assert_eq!(ids.len(), TEMPO_DIVS.len());
    assert_eq!(TempoDiv::by_id("1/8d").unwrap().ms(120.0), 375.0);
    let quarter = TempoDiv::by_id("1/4").unwrap();

    let time = knob("delay.tape", 0);
    let v = time.synced_value(quarter, 120.0).unwrap();
    assert!((time.value(v).unwrap() - 500.0).abs() < 12.0, "{}", time.format(v));
    let rate = knob("mod.chorus", 0);
    let v = rate.synced_value(quarter, 120.0).unwrap();
    assert!((rate.value(v).unwrap() - 2.0).abs() < 0.03, "{}", rate.format(v));
    // Rotary: its own 0.8 .. 8 Hz horn range, not the other Mod 2 models' 0.15 .. 6.65 Hz.
    let horn = knob("mod2.rotary", 0);
    assert_eq!(horn.format(horn.synced_value(TempoDiv::by_id("1/16").unwrap(), 120.0).unwrap()), "8.00 Hz");
    assert!(knob("delay.tape", 1).synced_value(quarter, 120.0).is_none());

    for m in models() {
        let want = match m.family {
            Family::Delay => Some((0, TempoSync::Time)),
            Family::Ext if m.id == "ext.lofi_delay" => Some((0, TempoSync::Time)),
            Family::Mod if m.sub < 5 => Some((0, TempoSync::Rate)),
            Family::Mod2 => Some((0, TempoSync::Rate)),
            Family::Filter if m.sub == 4 => Some((0, TempoSync::Rate)),
            _ => None,
        };
        assert_eq!(m.tempo_param().map(|i| (i, m.params[i].tempo.unwrap())), want, "{}", m.id);
    }
}

#[test]
fn eq_panels() {
    let panel = |id: &str| model(id).unwrap().extras.eq_panel.unwrap();
    assert_eq!(panel("eq.mesa5").bands(), 5);
    assert_eq!(panel("eq.mesa5").with_param5(true), EqPanel::Parametric5);
    assert_eq!(panel("eq.param10").with_param5(true), EqPanel::Parametric5);
    assert_eq!(panel("eq.graphic10").with_param5(true), EqPanel::Graphic10);
    assert!(panel("eq.param10").offers_band_toggle() && !panel("eq.mesa5").offers_band_toggle());
    assert_eq!(panel("eq.graphic10").fixed_hz().unwrap().len(), 10);
    assert_eq!(settings::ISO10_FREQ_CC.len(), 10);
    for (hz, cc) in settings::ISO10_HZ.iter().zip(settings::ISO10_FREQ_CC) {
        let at = settings::EQ_BAND_FREQ.value(cc).unwrap();
        assert!((at / hz - 1.0).abs() < 0.06, "{hz} Hz band stored as {cc} = {at}");
    }
    assert!(models().filter(|m| m.family == Family::Eq).all(|m| m.extras.ui.contains(&UiExtra::EqCuts)));
}

#[test]
fn serialises_to_json() {
    let json = serde_json::to_string(families()).unwrap();
    assert!(json.contains("\"drive.sd1\"") && json.contains("\"Boss SD-1 Super OD\"") && json.contains("\"Exp2\""));
    serde_json::to_string(&TEMPO_DIVS).unwrap();
    serde_json::to_string(&MICS).unwrap();
    serde_json::to_string(&settings::ALL.map(|(n, p)| (n, *p))).unwrap();
}

#[test]
fn locate_is_the_engine_resolver() {
    let resolve: crate::engine::Resolver = &locate;
    assert_eq!(resolve("drive.sd1"), Some((Family::Drive, 6)));
    assert_eq!(resolve("cab.custom"), Some((Family::Cab, 0)));
    assert_eq!(resolve("amp.b7k"), Some((Family::Amp, 16)));
    assert_eq!(resolve("drive.unknown"), None);
    for m in models() {
        assert_eq!(locate(m.id), Some((m.family, m.sub)));
    }
}
#[test]
fn pow2_approximations() {
    for x in [-3.7f32, -1.0, -0.25, 0.0, 0.3, 0.999, 1.0, 2.5] {
        let exact = x.exp2();
        assert!((Pow2::Fast.eval(x) / exact - 1.0).abs() < 1e-3, "fast {x}");
        assert!((Pow2::Cab.eval(x) / exact - 1.0).abs() < 1e-4, "cab {x}");
        assert!((Pow2::Amp.eval(x) / exact - 1.0).abs() < 1e-3, "amp {x}");
        assert!((Pow2::Freeze.eval(x) / exact - 1.0).abs() < 6e-3, "freeze {x}");
    }
    assert_eq!(Pow2::Amp.eval(1.0), 2.0);
    // The Freeze polynomial runs up to 0.6 % low just below a whole octave: its readouts show it.
    assert!(Pow2::Freeze.eval(0.999) < 0.995 * 0.999f32.exp2());
    assert_eq!(knob("amp.twin", 3).format(78), "+2.8 dB", "amp_pow2, not fast_exp2 (+2.7 dB)");
}
