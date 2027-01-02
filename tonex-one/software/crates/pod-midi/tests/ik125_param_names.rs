//! Short 4-character parameter names for the full-size TONEX Pedal (ik129) 8-char 14-segment
//! display (`fw/ik125_param_names.h`, Issue #192).
//!
//! Generated from core's effect catalogue (`openrig_fx::catalog`) through `pod_midi::tonex_models::CATALOG_IDS`
//! into a compact two-level deduplicated `COLD_RODATA` table (zero bytes in OCRAM).
//!
//! The golden test fails when the header is stale; regenerate it with:
//!
//! ```text
//! UPDATE_IK125_NAMES=1 cargo test -p pod-midi --test ik125_param_names
//! ```

use openrig_fx::catalog::{self, ModelSpec, ParamSpec};
use pod_midi::tonex::fx_type_parts;
use pod_midi::tonex_models::{CAT_AMP, CAT_CAB, CATALOG_IDS};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Highest effect category byte (FXCAT_EXT = 15).
const FX_CATS: u8 = 15;
/// Amp and cab model bytes 0..=16.
const AMP_CAB_MODELS: u8 = 17;

const FALLBACK_LABELS: [[u8; 4]; 4] = [*b"P1  ", *b"P2  ", *b"P3  ", *b"P4  "];

fn spec(category: u8, model: u8) -> Option<&'static ModelSpec> {
    CATALOG_IDS.iter().find(|e| (e.0, e.1) == (category, model)).and_then(|e| catalog::model(e.2))
}

/// Normalizes a single `ParamSpec` to an exact 4-byte uppercase ASCII label (space-padded on the
/// right, no NUL) readable on an 8-char 14-segment OLED.
fn normalize_param4(p: &ParamSpec) -> [u8; 4] {
    if p.hidden {
        return *b"--- ";
    }
    let s: &str = match p.short {
        "Gain" => "GAIN",
        "Drive" => "DRIV",
        "Tone" => "TONE",
        "Level" => "LVL ",
        "Blend" => "BLND",
        "Time" => "TIME",
        "Feedback" | "Fdbk" => "FDBK",
        "Mix" => "MIX ",
        "Rate" => "RATE",
        "Depth" => "DPTH",
        "Decay" => "DCAY",
        "Damping" | "Damp" => "DAMP",
        "Threshold" | "Thresh" | "Thr" => "THRS",
        "Attack" => "ATK ",
        "Release" => "REL ",
        "Low Cut" | "Lo Cut" | "LoCut" => "LCUT",
        "High Cut" | "Hi Cut" | "HiCut" => "HCUT",
        "Master" => "MSTR",
        "Presence" | "Pres" => "PRES",
        "Align" => "ALGN",
        "Input" => "IN  ",
        "Output" => "OUT ",
        "Hold" => "HOLD",
        "Floor" => "FLOR",
        "Ratio" => "RATO",
        "Knee" => "KNEE",
        "Softness" => "SOFT",
        "Comp" => "COMP",
        "Speed" => "SPD ",
        "Sens" => "SENS",
        "Sustain" => "SUST",
        "Squeeze" => "SQUZ",
        "Bass" => "BASS",
        "Mid" => "MID ",
        "Treble" => "TREB",
        "Reso" => "RESO",
        "Range" => "RANG",
        "Pedal" => "PEDL",
        "Freq" => "FREQ",
        "Width" => "WDTH",
        "Phase" => "PHAS",
        "Delay" => "DLY ",
        "Direct" => "DIR ",
        "Spread" => "SPRD",
        "Pat" => "PAT ",
        "Octave" => "OCT ",
        "Dry" => "DRY ",
        "Window" => "WIND",
        "Sub" => "SUB ",
        "Up" => "UP  ",
        "Detune" => "DTUN",
        "Pitch" => "PTCH",
        "Drop" => "DROP",
        "Key" => "KEY ",
        "Scale" => "SCAL",
        "Interval" => "INTV",
        "Rise" => "RISE",
        "Fall" => "FALL",
        "Mod" => "MOD ",
        "Shimmer" => "SHIM",
        "Body" => "BODY",
        "Piezo" => "PIEZ",
        "12-Str" => "12ST",
        "Pad" => "PAD ",
        "Len" => "LEN ",
        "Scrub" => "SCRB",
        "Volume" => "VOL ",
        "Fuzz" => "FUZZ",
        "Bias" => "BIAS",
        "Bits" => "BITS",
        "Filter" => "FILT",
        "Wow" => "WOW ",
        "Trig" => "TRIG",
        "Sag" => "SAG ",
        "Recov" => "RCOV",
        "Onset" => "ONST",
        "Drift" => "DRFT",
        "Amt" => "AMT ",
        "Bright" => "BRIT",
        "Regen" => "REGN",
        "Air" => "AIR ",
        "Glitch" => "GLCH",
        "Warp" => "WARP",
        "Crush" => "CRSH",
        "Root" => "ROOT",
        "Dbl Lvl" => "DBLV",
        "Det" => "DET ",
        other => panic!(
            "unmapped catalog param short label {:?} (full label {:?}): add an explicit 4-char abbreviation in ik125_param_names.rs",
            other, p.label
        ),
    };
    let bytes = s.as_bytes();
    assert_eq!(bytes.len(), 4, "abbreviation {:?} must be exact 4 ASCII bytes", s);
    for &b in bytes {
        assert!(
            b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ' || b == b'-',
            "abbreviation {:?} contains non-14-seg byte 0x{b:02X}",
            s
        );
    }
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}

fn model_labels(m: &ModelSpec) -> [[u8; 4]; 4] {
    // Multi-band EQs ignore all 4 knobs; use P1..P4 rather than four identical "--- " slots.
    if m.params.iter().all(|p| p.hidden) {
        return FALLBACK_LABELS;
    }
    [
        normalize_param4(&m.params[0]),
        normalize_param4(&m.params[1]),
        normalize_param4(&m.params[2]),
        normalize_param4(&m.params[3]),
    ]
}

struct Tables {
    words: Vec<[u8; 4]>,
    psets: Vec<[u8; 4]>,
    fx_pset: [[u8; 8]; FX_CATS as usize],
    pset_fallback: u8,
    pset_nam: u8,
    pset_amp: u8,
    pset_cab: u8,
}

fn build_tables() -> Tables {
    let mut words: Vec<[u8; 4]> = Vec::new();
    let mut word_idx: HashMap<[u8; 4], u8> = HashMap::new();
    let mut psets: Vec<[u8; 4]> = Vec::new();
    let mut pset_idx: HashMap<[u8; 4], u8> = HashMap::new();

    let mut intern_word = |w: [u8; 4]| -> u8 {
        if let Some(&idx) = word_idx.get(&w) {
            return idx;
        }
        let idx = u8::try_from(words.len()).expect("more than 255 unique 4-char parameter words");
        words.push(w);
        word_idx.insert(w, idx);
        idx
    };

    let mut intern_pset = |lbls: [[u8; 4]; 4]| -> u8 {
        let key = [
            intern_word(lbls[0]),
            intern_word(lbls[1]),
            intern_word(lbls[2]),
            intern_word(lbls[3]),
        ];
        if let Some(&idx) = pset_idx.get(&key) {
            return idx;
        }
        let idx = u8::try_from(psets.len()).expect("more than 255 unique 4-parameter sets");
        psets.push(key);
        pset_idx.insert(key, idx);
        idx
    };

    let pset_fallback = intern_pset(FALLBACK_LABELS);

    let nam_spec = spec(CAT_AMP, 0).expect("nam.capture must exist in catalog");
    let nam_labels = model_labels(nam_spec);
    assert_eq!(nam_labels, [*b"IN  ", *b"OUT ", *b"MIX ", *b"ALGN"]);
    let pset_nam = intern_pset(nam_labels);

    let amp_spec = spec(CAT_AMP, 1).expect("amp.twin must exist in catalog");
    let amp_labels = model_labels(amp_spec);
    assert_eq!(amp_labels, [*b"GAIN", *b"MSTR", *b"PRES", *b"LVL "]);
    for m in 1..AMP_CAB_MODELS {
        let s = spec(CAT_AMP, m).unwrap_or_else(|| panic!("missing CAT_AMP model {m}"));
        assert_eq!(model_labels(s), amp_labels, "amp model {m} ({}) diverged from amp param set", s.id);
    }
    let pset_amp = intern_pset(amp_labels);

    let cab_spec = spec(CAT_CAB, 0).expect("cab.custom must exist in catalog");
    let cab_labels = model_labels(cab_spec);
    assert_eq!(cab_labels, [*b"LCUT", *b"HCUT", *b"LVL ", *b"ALGN"]);
    for m in 0..AMP_CAB_MODELS {
        let s = spec(CAT_CAB, m).unwrap_or_else(|| panic!("missing CAT_CAB model {m}"));
        assert_eq!(model_labels(s), cab_labels, "cab model {m} ({}) diverged from cab param set", s.id);
    }
    let pset_cab = intern_pset(cab_labels);

    let mut fx_pset = [[pset_fallback; 8]; FX_CATS as usize];
    for cat in 1..=FX_CATS {
        for sub in 0..8u8 {
            // Mirrors TT_FX in fw/type_table.h: (cat << 3) | sub maps (1, 3) -> (FXCAT_DELAY, DELAY_TWIN).
            let (eff_cat, eff_sub) = fx_type_parts((cat << 3) | sub);
            let idx = match spec(eff_cat, eff_sub) {
                Some(m) => intern_pset(model_labels(m)),
                None => pset_fallback,
            };
            fx_pset[(cat - 1) as usize][sub as usize] = idx;
        }
    }

    Tables { words, psets, fx_pset, pset_fallback, pset_nam, pset_amp, pset_cab }
}

fn header() -> String {
    let t = build_tables();
    let total_bytes = t.words.len() * 4 + t.psets.len() * 4 + (FX_CATS as usize) * 8;
    let mut s = String::new();
    s.push_str(concat!(
        "/* Short 4-char parameter names for the full-size TONEX Pedal (ik129) 8-char 14-segment\n",
        " * display (Issue #192). GENERATED by pod-midi tests from core's effect catalogue: do not edit.\n",
        " *   UPDATE_IK125_NAMES=1 cargo test -p pod-midi --test ik125_param_names\n",
        " * All tables live in COLD_RODATA (SDRAM): zero bytes in OCRAM and zero bytes on ToneX One. */\n",
        "#ifndef TONEX_IK125_PARAM_NAMES_H\n",
        "#define TONEX_IK125_PARAM_NAMES_H\n\n",
        "#include <stdint.h>\n",
        "#include <string.h>\n",
        "#include \"cold.h\"\n",
        "#include \"fx.h\"\n\n",
    ));
    let _ = writeln!(s, "#define IK125_PWORD_COUNT    {}u", t.words.len());
    let _ = writeln!(s, "#define IK125_PSET_COUNT     {}u", t.psets.len());
    let _ = writeln!(s, "#define IK125_PSET_FALLBACK  {}u", t.pset_fallback);
    let _ = writeln!(s, "#define IK125_PSET_NAM       {}u", t.pset_nam);
    let _ = writeln!(s, "#define IK125_PSET_AMP       {}u", t.pset_amp);
    let _ = writeln!(s, "#define IK125_PSET_CAB       {}u", t.pset_cab);
    let _ = writeln!(s, "/* Total COLD_RODATA footprint: {} bytes. */\n", total_bytes);

    let _ = writeln!(s, "COLD_RODATA static const char k_ik125_pword[{}][4] = {{", t.words.len());
    for (i, w) in t.words.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ '{}', '{}', '{}', '{}' }}, /* {:2} */",
            w[0] as char, w[1] as char, w[2] as char, w[3] as char, i
        );
    }
    s.push_str("};\n\n");

    let _ = writeln!(s, "COLD_RODATA static const uint8_t k_ik125_pset[{}][4] = {{", t.psets.len());
    for (i, ps) in t.psets.iter().enumerate() {
        let names: Vec<String> = ps
            .iter()
            .map(|&wi| std::str::from_utf8(&t.words[wi as usize]).unwrap().to_string())
            .collect();
        let _ = writeln!(
            s,
            "    {{ {:2}u, {:2}u, {:2}u, {:2}u }}, /* {:2}: {} | {} | {} | {} */",
            ps[0], ps[1], ps[2], ps[3], i, names[0], names[1], names[2], names[3]
        );
    }
    s.push_str("};\n\n");

    s.push_str(concat!(
        "/* Indexed by [cat - 1][sub] for cat = FXCAT_GATE (1) .. FXCAT_EXT (15).\n",
        " * Slot [0][3] holds FX_MODEL_TWIN_ECHO (matching TT_FX in type_table.h). */\n",
    ));
    let _ = writeln!(s, "COLD_RODATA static const uint8_t k_ik125_fx_pset[{}][8] = {{", FX_CATS);
    for cat in 1..=FX_CATS {
        let row = &t.fx_pset[(cat - 1) as usize];
        let cells: Vec<String> = row.iter().map(|v| format!("{v:2}u")).collect();
        let _ = writeln!(s, "    {{ {} }}, /* cat {:2} */", cells.join(", "), cat);
    }
    s.push_str("};\n\n");

    s.push_str(r#"#if defined(__GNUC__)
#define IK125_PN_INLINE static inline __attribute__((always_inline))
#else
#define IK125_PN_INLINE static inline
#endif

IK125_PN_INLINE uint8_t ik125_param_pset_for(uint8_t blk, uint8_t raw_model) {
    if (blk >= FX_NUM_BLOCKS) return IK125_PSET_FALLBACK;
    uint8_t model = raw_model & 0x7Fu;
    if (blk == FX_NAM1 || blk == FX_NAM2) {
        return (model == 0u) ? IK125_PSET_NAM : IK125_PSET_AMP;
    }
    if (blk == FX_CAB1 || blk == FX_CAB2) {
        return IK125_PSET_CAB;
    }
    if (model == FX_MODEL_TWIN_ECHO) {
        return k_ik125_fx_pset[FXCAT_GATE - 1u][3u];
    }
    uint8_t type = fx_type_of(blk, model);
    uint8_t cat  = (uint8_t)((type >> 3) & 0x0Fu);
    uint8_t sub  = (uint8_t)(type & 0x07u);
    if (cat >= FXCAT_GATE && cat <= FXCAT_EXT) {
        return k_ik125_fx_pset[cat - 1u][sub];
    }
    return IK125_PSET_FALLBACK;
}

IK125_PN_INLINE void ik125_param_label4_from(uint8_t blk, uint8_t raw_model, uint8_t pidx, char out4[5]) {
    uint8_t pset = ik125_param_pset_for(blk, raw_model);
    if (pset >= IK125_PSET_COUNT) pset = IK125_PSET_FALLBACK;
    uint8_t w = k_ik125_pset[pset][pidx & 3u];
    if (w >= IK125_PWORD_COUNT) w = 0u;
    memcpy(out4, k_ik125_pword[w], 4u);
    out4[4] = '\0';
}

/* Format exact 8-char OLED text: <lbl4[0..3]> <pct 0..100 right-aligned in 3 cells>. */
IK125_PN_INLINE void ik125_fmt_param_pct(char out8[9], const char lbl4[4], int pct) {
    if (pct < 0) pct = 0;
    if (pct > 100) pct = 100;
    out8[0] = lbl4[0];
    out8[1] = lbl4[1];
    out8[2] = lbl4[2];
    out8[3] = lbl4[3];
    out8[4] = ' ';
    if (pct >= 100) {
        out8[5] = '1';
        out8[6] = '0';
        out8[7] = '0';
    } else {
        out8[5] = ' ';
        out8[6] = (pct >= 10) ? (char)('0' + (pct / 10)) : ' ';
        out8[7] = (char)('0' + (pct % 10));
    }
    out8[8] = '\0';
}

#undef IK125_PN_INLINE

#endif /* TONEX_IK125_PARAM_NAMES_H */
"#);
    s
}

/// Resolves the paired firmware tree (`OPENRIG_FW_DIR`, sibling `firmware*`, or legacy `nam-a2*`).
fn header_path() -> PathBuf {
    let app = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fw = std::env::var_os("OPENRIG_FW_DIR").map(PathBuf::from).unwrap_or_else(|| {
        let name = app
            .canonicalize()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(ref n) = name {
            candidates.push(app.join("..").join(n.replacen("software", "firmware", 1)));
        }
        candidates.push(app.join("../firmware"));
        if let Some(ref n) = name {
            candidates.push(app.join("..").join(n.replacen("software", "nam-a2", 1)));
        }
        candidates.push(app.join("../nam-a2"));
        candidates
            .into_iter()
            .find(|p| p.join("fw").is_dir())
            .unwrap_or_else(|| app.join("../firmware"))
    });
    fw.join("fw/ik125_param_names.h")
}

#[test]
fn all_catalog_models_have_clean_4char_param_labels() {
    let t = build_tables();
    assert!(t.words.len() <= 255);
    assert!(t.psets.len() <= 255);
    // Spot-check Twin Echo lives at [0][3] (FXCAT_GATE - 1, sub 3)
    let twin_pset = t.fx_pset[0][3] as usize;
    let twin_words: Vec<[u8; 4]> = t.psets[twin_pset].iter().map(|&w| t.words[w as usize]).collect();
    assert_eq!(twin_words, vec![*b"TIME", *b"FDBK", *b"MIX ", *b"MOD "]);
    // Spot-check Soft Gate at [0][4]
    let soft_pset = t.fx_pset[0][4] as usize;
    let soft_words: Vec<[u8; 4]> = t.psets[soft_pset].iter().map(|&w| t.words[w as usize]).collect();
    assert_eq!(soft_words, vec![*b"THRS", *b"DCAY", *b"SOFT", *b"FLOR"]);
    // Spot-check RingMod at [4][5] (FXCAT_FILTER - 1 = 4, sub 5)
    let ring_pset = t.fx_pset[4][5] as usize;
    let ring_words: Vec<[u8; 4]> = t.psets[ring_pset].iter().map(|&w| t.words[w as usize]).collect();
    assert_eq!(ring_words, vec![*b"FREQ", *b"--- ", *b"LVL ", *b"MIX "]);
}

#[test]
fn the_firmware_ik125_param_names_header_matches_the_catalogue() {
    let fresh = header();
    let path = header_path();
    if std::env::var_os("UPDATE_IK125_NAMES").is_some_and(|v| v == "1") {
        std::fs::write(&path, &fresh).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert!(
        on_disk == fresh,
        "{} is stale (or missing). Regenerate it: UPDATE_IK125_NAMES=1 cargo test -p pod-midi --test ik125_param_names",
        path.display()
    );
}
