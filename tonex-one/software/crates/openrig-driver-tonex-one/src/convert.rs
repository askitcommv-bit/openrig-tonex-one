//! Pure bidirectional conversion between `pod_midi::tonex` state and `openrig_device` models,
//! plus cross-device [`RigSnapshot`] translation onto ToneX One's 14-slot hardware architecture.

use std::collections::HashMap;

use openrig_device::{
    AssetRef, BlockId, BlockState, ChainState, CpuBlockCost, CpuBudget, Lane, LossSeverity,
    ModelRef, OutputRouteMode, OutputRoutingState, Param, ParamCurve, ParamId, ParamSpec,
    ParamUnit, RigSnapshot, SplitState, TempoDiv, Translation, TranslationLoss, UsbAudioFormat,
};
use openrig_fx::block::{EqBand, EqCut, EqExtCfg, ToneCfg, EQ_FLAG_VALID};
use openrig_fx::catalog;
use openrig_fx::chain::{AssetRef as FxAssetRef, ChainBlock, Lane as FxLane};
use openrig_fx::dsp::cab::CabMic;
use openrig_fx::dsp::delay::{MtapTap, MtapUnit};
use openrig_fx::dsp::twin::TwinCfg;
use pod_midi::tonex::{
    fx_block_to_cat, fx_category_limit, fx_effective_block, fx_encode_model, fx_is_assignable,
    fx_sub_model, TonexCabMicCfg, TonexFxBlock, TonexFxState, TonexFxToneCfg, TonexMtapTap,
    TonexMtapUnit, TonexSplitCfg, TonexTelemetry, UsbAudioMode, UsbAudioReport, UsbLink, FX_CAB1,
    FX_CAB2, FX_DELAY, FX_EQ, FX_FILTER, FX_MOD, FX_MOD2, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS,
    FX_PITCH, FX_REVERB, LANE_A, LANE_B, LANE_POST, LANE_PRE,
};
use pod_midi::tonex_cpu;
use pod_midi::tonex_models::{block_default_category, catalog_id, category_name, CATALOG_IDS, CAT_AMP, CAT_CAB};
use pod_midi::tonex_out::{self, OutMode, Output};
use pod_midi::tonex_tempo::TempoSubdiv;

/// Global parameter IDs exposed in `RigState::globals`.
pub const GLOBAL_INPUT_TRIM: ParamId = 1;
pub const GLOBAL_GAIN: ParamId = 2;
pub const GLOBAL_BASS: ParamId = 3;
pub const GLOBAL_MID: ParamId = 4;
pub const GLOBAL_TREBLE: ParamId = 5;
pub const GLOBAL_VOLUME: ParamId = 6;
pub const GLOBAL_HP_BOOST: ParamId = 7;

pub fn to_device_lane(l: u8) -> Lane {
    match l {
        LANE_A => Lane::A,
        LANE_B => Lane::B,
        LANE_POST => Lane::Post,
        _ => Lane::Pre,
    }
}

pub fn from_device_lane(l: Lane) -> u8 {
    match l {
        Lane::Pre => LANE_PRE,
        Lane::A => LANE_A,
        Lane::B => LANE_B,
        Lane::Post => LANE_POST,
    }
}

pub fn to_device_tempo(d: TempoSubdiv) -> TempoDiv {
    match d {
        TempoSubdiv::Free => TempoDiv::Free,
        TempoSubdiv::Quarter => TempoDiv::Quarter,
        TempoSubdiv::Dotted8th => TempoDiv::DottedEighth,
        TempoSubdiv::Eighth => TempoDiv::Eighth,
        TempoSubdiv::Triplet8th => TempoDiv::TripletEighth,
        TempoSubdiv::Half => TempoDiv::Half,
        TempoSubdiv::Sixteenth => TempoDiv::Sixteenth,
    }
}

pub fn from_device_tempo(d: TempoDiv) -> TempoSubdiv {
    match d {
        TempoDiv::Free => TempoSubdiv::Free,
        TempoDiv::Quarter => TempoSubdiv::Quarter,
        TempoDiv::DottedEighth => TempoSubdiv::Dotted8th,
        TempoDiv::Eighth => TempoSubdiv::Eighth,
        TempoDiv::TripletEighth => TempoSubdiv::Triplet8th,
        TempoDiv::Half => TempoSubdiv::Half,
        TempoDiv::Sixteenth => TempoSubdiv::Sixteenth,
    }
}

pub fn to_device_split(s: &TonexSplitCfg) -> SplitState {
    let xover_hz = 80.0 * (4000.0f32 / 80.0).powf(s.xover_cc as f32 / 127.0);
    let level_db = |v: u8| {
        if v == 0 {
            -60.0
        } else {
            (v as f32 - 96.0) * (2.4 / 31.0)
        }
    };
    SplitState {
        enabled: s.enabled,
        crossover: s.split_type != 0,
        crossover_hz: xover_hz,
        level_a_db: level_db(s.level_a),
        level_b_db: level_db(s.level_b),
        pan_a: (s.pan_a as f32 - 64.0) / 63.0,
        pan_b: (s.pan_b as f32 - 64.0) / 63.0,
        invert_b: (s.flags & 1) != 0,
        blend: s.blend_cc as f32 / 127.0,
    }
}

pub fn from_device_split(s: &SplitState) -> TonexSplitCfg {
    let xover_norm = (s.crossover_hz.clamp(80.0, 4000.0) / 80.0).ln() / (4000.0f32 / 80.0).ln();
    let to_level = |db: f32| -> u8 {
        if db <= -59.5 {
            0
        } else {
            (96.0 + db * (31.0 / 2.4)).round().clamp(1.0, 127.0) as u8
        }
    };
    TonexSplitCfg {
        enabled: s.enabled,
        split_type: if s.crossover { 1 } else { 0 },
        xover_cc: (xover_norm * 127.0).round().clamp(0.0, 127.0) as u8,
        level_a: to_level(s.level_a_db),
        level_b: to_level(s.level_b_db),
        pan_a: (64.0 + s.pan_a.clamp(-1.0, 1.0) * 63.0).round().clamp(0.0, 127.0) as u8,
        pan_b: (64.0 + s.pan_b.clamp(-1.0, 1.0) * 63.0).round().clamp(0.0, 127.0) as u8,
        flags: if s.invert_b { 1 } else { 0 },
        blend_cc: (s.blend.clamp(0.0, 1.0) * 127.0).round().clamp(0.0, 127.0) as u8,
    }
}

pub fn to_device_out_mode(m: OutMode) -> OutputRouteMode {
    match m {
        OutMode::StereoAmp => OutputRouteMode::StereoWet,
        OutMode::AmpLeftDryRight => OutputRouteMode::LeftWetRightDry,
        OutMode::StereoDry => OutputRouteMode::StereoDry,
        OutMode::Off => OutputRouteMode::Off,
    }
}

pub fn from_device_out_mode(m: OutputRouteMode) -> OutMode {
    match m {
        OutputRouteMode::StereoWet => OutMode::StereoAmp,
        OutputRouteMode::LeftWetRightDry => OutMode::AmpLeftDryRight,
        OutputRouteMode::StereoDry => OutMode::StereoDry,
        OutputRouteMode::Off => OutMode::Off,
    }
}

pub fn route_byte_to_device(route_byte: u8, global_usb: OutMode, global_hp: OutMode, mix_pc: bool) -> OutputRoutingState {
    OutputRoutingState {
        usb_mode: to_device_out_mode(tonex_out::effective(route_byte, Output::Usb, global_usb)),
        usb_per_preset: tonex_out::is_own(route_byte, Output::Usb),
        phones_mode: to_device_out_mode(tonex_out::effective(route_byte, Output::Headphones, global_hp)),
        phones_per_preset: tonex_out::is_own(route_byte, Output::Headphones),
        mix_computer_playback: mix_pc,
    }
}

pub fn usb_audio_to_device(r: &UsbAudioReport) -> UsbAudioFormat {
    let active_description = match r.link {
        UsbLink::Uac2 => "24-bit · High-Speed (UAC2)".into(),
        UsbLink::Uac1 => {
            if r.mode == UsbAudioMode::Uac2 {
                "16-bit · Full-Speed (port/hub is Full-Speed only)".into()
            } else {
                "16-bit · Compatibility (UAC1)".into()
            }
        }
        UsbLink::None => "Disconnected".into(),
    };
    UsbAudioFormat {
        high_speed_24bit: r.mode == UsbAudioMode::Uac2,
        active_description,
    }
}

/// Resolve `(category, sub_model)` for a ToneX slot + raw model byte.
pub fn block_cat_and_sub(blk: usize, raw_model: u8) -> (u8, u8) {
    if fx_is_assignable(blk) {
        let eff = fx_effective_block(blk, raw_model);
        let cat = fx_block_to_cat(eff).unwrap_or(1);
        let sub = fx_sub_model(blk, raw_model);
        (cat, sub)
    } else {
        let cat = block_default_category(blk).unwrap_or(CAT_AMP);
        (cat, raw_model & 0x7F)
    }
}

/// Resolve an `openrig_fx` catalogue id (e.g. `"drive.ts808"`) back to ToneX `(category, sub_model)`.
pub fn tonex_model_for_catalog_id(id: &str) -> Option<(u8, u8)> {
    CATALOG_IDS
        .iter()
        .find(|&&(_, _, cid)| cid == id)
        .map(|&(cat, sub, _)| (cat, sub))
}

/// Encode an `openrig_fx` catalogue id into the raw model byte for ToneX slot `blk`.
pub fn encode_catalog_id_for_slot(blk: usize, id: &str) -> Option<u8> {
    let (cat, sub) = tonex_model_for_catalog_id(id)?;
    if fx_is_assignable(blk) {
        let eff = pod_midi::tonex::fx_cat_to_block(cat)?;
        Some(fx_encode_model(blk, eff, sub))
    } else if matches!(blk, FX_NAM1 | FX_NAM2) && cat == CAT_AMP {
        Some(sub)
    } else if matches!(blk, FX_CAB1 | FX_CAB2) && cat == CAT_CAB {
        Some(sub)
    } else {
        None
    }
}

fn map_fx_unit(u: catalog::Unit) -> ParamUnit {
    match u {
        catalog::Unit::Percent | catalog::Unit::SignedPercent => ParamUnit::Percent,
        catalog::Unit::Db | catalog::Unit::SignedDb => ParamUnit::Db,
        catalog::Unit::Hz => ParamUnit::Hz,
        catalog::Unit::Ms | catalog::Unit::PlusMinusMs => ParamUnit::Ms,
        catalog::Unit::Seconds => ParamUnit::Seconds,
        catalog::Unit::Semitones => ParamUnit::Semitones,
        catalog::Unit::Cents => ParamUnit::Custom("cents".into()),
        catalog::Unit::Ratio => ParamUnit::Custom("ratio".into()),
        catalog::Unit::Q => ParamUnit::Custom("Q".into()),
        catalog::Unit::Degrees => ParamUnit::Custom("deg".into()),
        catalog::Unit::Inches => ParamUnit::Custom("in".into()),
    }
}

fn fx_param_to_device(idx: usize, spec: &catalog::ParamSpec, val: u8, saved: u8) -> Param {
    let (unit, curve, choices) = match spec.format {
        catalog::Format::Num { curve, unit, .. } => {
            let dc = match curve {
                catalog::Curve::Exp2 { .. } | catalog::Curve::LogMap { .. } => {
                    ParamCurve::Logarithmic
                }
                _ => ParamCurve::Linear,
            };
            (map_fx_unit(unit), dc, Vec::new())
        }
        catalog::Format::Steps { names, .. } => (
            ParamUnit::None,
            ParamCurve::Discrete,
            names.iter().map(|s| (*s).to_string()).collect(),
        ),
        catalog::Format::Range { .. } => (ParamUnit::Hz, ParamCurve::Linear, Vec::new()),
        catalog::Format::Split { .. } => (ParamUnit::Percent, ParamCurve::Linear, Vec::new()),
    };
    Param {
        id: idx as ParamId,
        spec: ParamSpec {
            label: spec.label.to_string(),
            min: 0.0,
            max: spec.max as f32,
            default: spec.default as f32,
            unit,
            curve,
            steps: Some(spec.max as u32),
            choices,
        },
        value: val as f32,
        saved: saved as f32,
    }
}

fn category_tile_label(cat: u8) -> &'static str {
    match cat {
        pod_midi::tonex::FXCAT_GATE => "GATE",
        pod_midi::tonex::FXCAT_COMP => "COMP",
        pod_midi::tonex::FXCAT_DRIVE => "DRIVE",
        pod_midi::tonex::FXCAT_DRIVE2 => "BOOST / FUZZ",
        pod_midi::tonex::FXCAT_EQ => "EQ",
        pod_midi::tonex::FXCAT_FILTER => "FILTER",
        pod_midi::tonex::FXCAT_MOD => "MOD",
        pod_midi::tonex::FXCAT_MOD2 => "MOD 2",
        pod_midi::tonex::FXCAT_PITCH => "PITCH",
        pod_midi::tonex::FXCAT_DELAY => "DELAY",
        pod_midi::tonex::FXCAT_REVERB => "REVERB",
        pod_midi::tonex::FXCAT_ACOUSTIC => "ACOUSTIC",
        pod_midi::tonex::FXCAT_FREEZE => "FREEZE",
        pod_midi::tonex::FXCAT_FEEDBACK => "FEEDBACK",
        CAT_AMP => "AMP",
        CAT_CAB => "CAB",
        _ => "FX",
    }
}

pub fn tonex_eq_ext_to_fx(raw: &[u8; 32]) -> EqExtCfg {
    if (raw[31] & EQ_FLAG_VALID) == 0 {
        return EqExtCfg::default();
    }
    let mut bands = [EqBand::default(); 10];
    for (i, b) in bands.iter_mut().enumerate() {
        b.freq_cc = raw[i * 3] & 0x7F;
        b.gain_cc = raw[i * 3 + 1] & 0x7F;
        b.q_cc = raw[i * 3 + 2] & 0x7F;
    }
    EqExtCfg {
        bands,
        level_cc: raw[30] & 0x7F,
        flags: (raw[31] | EQ_FLAG_VALID) & 0x7F,
    }
}

pub fn fx_eq_ext_to_tonex(cfg: &EqExtCfg) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in cfg.bands.iter().enumerate() {
        out[i * 3] = b.freq_cc & 0x7F;
        out[i * 3 + 1] = b.gain_cc & 0x7F;
        out[i * 3 + 2] = b.q_cc & 0x7F;
    }
    out[30] = cfg.level_cc & 0x7F;
    out[31] = (cfg.flags | EQ_FLAG_VALID) & 0x7F;
    out
}

pub fn tonex_cab_mic_to_fx(c: &TonexCabMicCfg) -> CabMic {
    CabMic {
        mic1_type: c.mic1_type,
        mic1_pos: c.mic1_pos,
        mic1_angle: c.mic1_angle,
        mic1_dist: c.mic1_dist,
        mic2_type: c.mic2_type,
        mic2_pos: c.mic2_pos,
        mic2_angle: c.mic2_angle,
        mic2_dist: c.mic2_dist,
        mic_blend: c.mic_blend,
        mic2_phase: c.mic2_phase,
        room_mix: c.room_mix,
        flags: c.flags,
    }
}

pub fn fx_cab_mic_to_tonex(c: &CabMic) -> TonexCabMicCfg {
    TonexCabMicCfg {
        mic1_type: c.mic1_type,
        mic1_pos: c.mic1_pos,
        mic1_angle: c.mic1_angle,
        mic1_dist: c.mic1_dist,
        mic2_type: c.mic2_type,
        mic2_pos: c.mic2_pos,
        mic2_angle: c.mic2_angle,
        mic2_dist: c.mic2_dist,
        mic_blend: c.mic_blend,
        mic2_phase: c.mic2_phase,
        room_mix: c.room_mix,
        flags: c.flags,
    }
}

pub fn tonex_mtap_to_fx(u: &TonexMtapUnit) -> MtapUnit {
    let mut taps = [MtapTap {
        time: 0,
        fb_cc: 0,
        pan_cc: 64,
        lvl_cc: 0,
    }; 4];
    for (dst, src) in taps.iter_mut().zip(u.taps.iter()) {
        *dst = MtapTap {
            time: src.time,
            fb_cc: src.fb,
            pan_cc: src.pan,
            lvl_cc: src.lvl,
        };
    }
    MtapUnit {
        flags: u.flags,
        taps,
    }
}

pub fn fx_mtap_to_tonex(block: u8, u: &MtapUnit) -> TonexMtapUnit {
    let mut taps = [TonexMtapTap {
        time: 0,
        fb: 0,
        pan: 64,
        lvl: 0,
    }; 4];
    for (dst, src) in taps.iter_mut().zip(u.taps.iter()) {
        *dst = TonexMtapTap {
            time: src.time,
            fb: src.fb_cc,
            pan: src.pan_cc,
            lvl: src.lvl_cc,
        };
    }
    TonexMtapUnit {
        block,
        flags: u.flags,
        taps,
    }
}

pub fn tonex_tone_to_fx(t: &TonexFxToneCfg) -> ToneCfg {
    ToneCfg {
        dly_lo_cc: t.dly_lo_cc,
        dly_hi_cc: t.dly_hi_cc,
        rev_lo_cc: t.rev_lo_cc,
        rev_hi_cc: t.rev_hi_cc,
        flags: t.flags,
        dly_duck_cc: t.dly_duck_cc,
        frz_motion_cc: t.frz_motion_cc,
        rev_ext: t.rev_ext,
    }
}

pub fn fx_tone_to_tonex(t: &ToneCfg) -> TonexFxToneCfg {
    TonexFxToneCfg {
        dly_lo_cc: t.dly_lo_cc,
        dly_hi_cc: t.dly_hi_cc,
        rev_lo_cc: t.rev_lo_cc,
        rev_hi_cc: t.rev_hi_cc,
        flags: t.flags,
        dly_duck_cc: t.dly_duck_cc,
        frz_motion_cc: t.frz_motion_cc,
        rev_ext: t.rev_ext,
    }
}

fn tonex_lane_to_fx(l: u8) -> FxLane {
    match l {
        LANE_A => FxLane::A,
        LANE_B => FxLane::B,
        LANE_POST => FxLane::Post,
        _ => FxLane::Pre,
    }
}

pub fn fx_lane_to_tonex(l: FxLane) -> u8 {
    match l {
        FxLane::Pre => LANE_PRE,
        FxLane::A => LANE_A,
        FxLane::B => LANE_B,
        FxLane::Post => LANE_POST,
    }
}

fn tonex_tempo_to_sync(d: TempoSubdiv) -> Option<String> {
    match d {
        TempoSubdiv::Free => None,
        TempoSubdiv::Quarter => Some("1/4".into()),
        TempoSubdiv::Dotted8th => Some("1/8d".into()),
        TempoSubdiv::Eighth => Some("1/8".into()),
        TempoSubdiv::Triplet8th => Some("1/8t".into()),
        TempoSubdiv::Half => Some("1/2".into()),
        TempoSubdiv::Sixteenth => Some("1/16".into()),
    }
}

pub fn sync_str_to_tonex_tempo(s: Option<&str>) -> TempoSubdiv {
    match s {
        Some("1/4") => TempoSubdiv::Quarter,
        Some("1/8d") => TempoSubdiv::Dotted8th,
        Some("1/8") => TempoSubdiv::Eighth,
        Some("1/8t") => TempoSubdiv::Triplet8th,
        Some("1/2") => TempoSubdiv::Half,
        Some("1/16") => TempoSubdiv::Sixteenth,
        _ => TempoSubdiv::Free,
    }
}

fn tonex_block_to_chain_block(
    blk: usize,
    fx: &TonexFxState,
    asset_names: &HashMap<usize, String>,
    asset_paths: &HashMap<usize, String>,
) -> Option<ChainBlock> {
    let b = &fx.blocks[blk];
    let (cat, sub) = block_cat_and_sub(blk, b.model);
    let cid = catalog_id(cat, sub)?;
    let mut cb = ChainBlock::new(blk as u32, cid, b.p);
    cb.enabled = b.enabled;
    cb.lane = tonex_lane_to_fx(fx.lanes[blk]);
    cb.tone = fx.fx_tone.as_ref().map(tonex_tone_to_fx);
    if cat == pod_midi::tonex::FXCAT_EQ || blk == FX_EQ {
        cb.eq = fx.eq_ext_blocks[blk]
            .as_ref()
            .or(fx.eq_ext.as_ref())
            .map(tonex_eq_ext_to_fx);
        cb.eq_cut = fx.eq_cuts.map(|c| EqCut {
            lo_cc: c[0],
            hi_cc: c[1],
        });
    }
    if blk == FX_CAB1 || blk == FX_CAB2 {
        let unit = if blk == FX_CAB2 { 1 } else { 0 };
        cb.cab_mic = Some(tonex_cab_mic_to_fx(&fx.cab_mics[unit]));
    }
    if let Some(mtap) = fx.mtap.as_ref().and_then(|m| m.for_block(blk as u8)) {
        cb.mtap = Some(tonex_mtap_to_fx(mtap));
    }
    if let Some(t) = fx.tempo.as_ref() {
        cb.sync = tonex_tempo_to_sync(t.cfg.get(blk));
    }
    match blk {
        FX_NAM1 | FX_NAM2 if sub == 0 => {
            let ready = if blk == FX_NAM1 { fx.nam1_ready } else { fx.nam2_ready };
            if ready || asset_names.contains_key(&blk) || asset_paths.contains_key(&blk) {
                let name = asset_names
                    .get(&blk)
                    .cloned()
                    .unwrap_or_else(|| format!("NAM {} Capture", if blk == FX_NAM1 { 1 } else { 2 }));
                let path = asset_paths.get(&blk).cloned().unwrap_or_default();
                cb.assets.push(FxAssetRef {
                    role: "nam".into(),
                    name,
                    sha256: String::new(),
                    path,
                });
            }
        }
        FX_CAB1 | FX_CAB2 if sub == 0 => {
            let ready = if blk == FX_CAB1 {
                fx.cab1_ir_ready
            } else {
                fx.cab2_ir_ready
            };
            if ready || asset_names.contains_key(&blk) || asset_paths.contains_key(&blk) {
                let name = asset_names
                    .get(&blk)
                    .cloned()
                    .unwrap_or_else(|| format!("Custom IR {}", if blk == FX_CAB1 { 1 } else { 2 }));
                let path = asset_paths.get(&blk).cloned().unwrap_or_default();
                cb.assets.push(FxAssetRef {
                    role: "ir".into(),
                    name,
                    sha256: String::new(),
                    path,
                });
            }
        }
        _ => {}
    }
    Some(cb)
}

fn assignable_family_names() -> Vec<String> {
    [
        "gate", "comp", "drive", "drive2", "eq", "filter", "mod", "mod2", "pitch", "delay",
        "reverb", "acoustic", "freeze", "feedback",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

/// Convert live and saved [`TonexFxState`] into an `openrig_device::ChainState`.
pub fn fx_state_to_chain(
    live: &TonexFxState,
    saved: &TonexFxState,
    asset_names: &HashMap<usize, String>,
    asset_paths: &HashMap<usize, String>,
    asset_notes: &HashMap<usize, String>,
    unsaved_types: &HashMap<usize, Vec<String>>,
    stomp_lock_mask: u16,
) -> ChainState {
    let mut blocks = Vec::with_capacity(FX_NUM_BLOCKS);
    for &raw_idx in &live.order {
        let blk = raw_idx as usize;
        if blk >= FX_NUM_BLOCKS {
            continue;
        }
        let b = &live.blocks[blk];
        let sb = &saved.blocks[blk];
        let (cat, sub) = block_cat_and_sub(blk, b.model);
        let cid = catalog_id(cat, sub);
        let model = match cid {
            Some(id) => ModelRef::Fx { id: id.to_string() },
            None => ModelRef::Generic {
                category: category_name(cat).unwrap_or("FX").into(),
                id: format!("tonex.{cat}.{sub}"),
                name: pod_midi::tonex_models::type_name(blk, b.model),
            },
        };

        let mut params = Vec::with_capacity(4);
        let mut supports_tempo = false;
        if let Some(m) = cid.and_then(catalog::model) {
            for (i, ps) in m.params.iter().enumerate() {
                if ps.hidden {
                    continue;
                }
                if ps.tempo.is_some() {
                    supports_tempo = true;
                }
                let sv = if sb.model == b.model { sb.p[i] } else { ps.default };
                params.push(fx_param_to_device(i, ps, b.p[i], sv));
            }
        } else {
            for i in 0..4 {
                let sv = if sb.model == b.model { sb.p[i] } else { 64 };
                params.push(Param {
                    id: i as ParamId,
                    spec: ParamSpec {
                        label: format!("Param {}", i + 1),
                        min: 0.0,
                        max: 127.0,
                        default: 64.0,
                        unit: ParamUnit::None,
                        curve: ParamCurve::Linear,
                        steps: Some(127),
                        choices: Vec::new(),
                    },
                    value: b.p[i] as f32,
                    saved: sv as f32,
                });
            }
        }

        let tempo_div = if supports_tempo {
            let div = live
                .tempo
                .as_ref()
                .map(|t| to_device_tempo(t.cfg.get(blk)))
                .unwrap_or(TempoDiv::Free);
            Some(div)
        } else {
            None
        };

        let asset = match blk {
            FX_NAM1 | FX_NAM2 if sub == 0 => {
                let ready = if blk == FX_NAM1 { live.nam1_ready } else { live.nam2_ready };
                let name = asset_names
                    .get(&blk)
                    .cloned()
                    .unwrap_or_else(|| {
                        if ready {
                            format!("NAM {} Capture", if blk == FX_NAM1 { 1 } else { 2 })
                        } else {
                            "Empty NAM Slot".into()
                        }
                    });
                let path = asset_paths.get(&blk).cloned().unwrap_or_default();
                Some(AssetRef {
                    role: "nam".into(),
                    name,
                    sha256: String::new(),
                    path,
                })
            }
            FX_CAB1 | FX_CAB2 if sub == 0 => {
                let ready = if blk == FX_CAB1 { live.cab1_ir_ready } else { live.cab2_ir_ready };
                let name = asset_names
                    .get(&blk)
                    .cloned()
                    .unwrap_or_else(|| {
                        if ready {
                            format!("Custom IR {}", if blk == FX_CAB1 { 1 } else { 2 })
                        } else {
                            "No IR Loaded".into()
                        }
                    });
                let path = asset_paths.get(&blk).cloned().unwrap_or_default();
                Some(AssetRef {
                    role: if blk == FX_CAB1 { "ir".into() } else { "ir2".into() },
                    name,
                    sha256: String::new(),
                    path,
                })
            }
            _ => None,
        };

        let fx_block = tonex_block_to_chain_block(blk, live, asset_names, asset_paths)
            .and_then(|cb| serde_json::to_value(cb).ok());
        let saved_fx_block = tonex_block_to_chain_block(blk, saved, asset_names, asset_paths)
            .and_then(|cb| serde_json::to_value(cb).ok());
        let allowed_families = if fx_is_assignable(blk) {
            assignable_family_names()
        } else {
            Vec::new()
        };

        // Shared 435 ms delay RAM cap when two Delay blocks are active simultaneously.
        let mut param_limits = Vec::new();
        if fx_effective_block(blk, b.model) == pod_midi::tonex::FX_DELAY && b.enabled {
            let other_delay = (0..FX_NUM_BLOCKS).find(|&ob| {
                ob != blk
                    && live.blocks[ob].enabled
                    && fx_effective_block(ob, live.blocks[ob].model) == pod_midi::tonex::FX_DELAY
            });
            if let Some(ob) = other_delay {
                let (_, other_sub) = block_cat_and_sub(ob, live.blocks[ob].model);
                let other_ms = pod_midi::tonex::delay_time_ms(other_sub, live.blocks[ob].p[0]);
                let budget_ms = (435.0 - other_ms).clamp(20.0, 435.0);
                let mut max_cc = 0u8;
                for cc in 0..=127u8 {
                    if pod_midi::tonex::delay_time_ms(sub, cc) <= budget_ms + 0.5 {
                        max_cc = cc;
                    }
                }
                if max_cc < 127 {
                    param_limits.push((
                        0u32,
                        max_cc,
                        format!(
                            "Two delays share 435 ms RAM (other delay uses {other_ms:.0} ms; max {budget_ms:.0} ms here)"
                        ),
                    ));
                }
            }
        }

        blocks.push(BlockState {
            id: blk as BlockId,
            lane: to_device_lane(live.lanes[blk]),
            category_label: category_tile_label(cat).into(),
            model,
            on: b.enabled,
            saved_on: sb.enabled,
            toggleable: true,
            draggable: true,
            params,
            tempo_div,
            asset,
            asset_note: asset_notes.get(&blk).cloned(),
            unsaved_types: unsaved_types.get(&blk).cloned().unwrap_or_default(),
            fx_block,
            saved_fx_block,
            locked: Some((stomp_lock_mask & (1u16 << blk)) != 0),
            allowed_families,
            param_limits,
        });
    }

    ChainState {
        split: Some(to_device_split(&live.split)),
        blocks,
    }
}

/// Build global ToneX parameters (Input Trim, Gain/Bass/Mid/Treble/Volume, HP Boost).
pub fn build_globals(
    live: &TonexTelemetry,
    saved: &TonexTelemetry,
    input_trim: u8,
    saved_input_trim: u8,
    hp_boost: u8,
    saved_hp_boost: u8,
) -> Vec<Param> {
    let mk = |id: ParamId, label: &str, val: u8, sv: u8, unit: ParamUnit| Param {
        id,
        spec: ParamSpec {
            label: label.into(),
            min: 0.0,
            max: 127.0,
            default: 64.0,
            unit,
            curve: ParamCurve::Linear,
            steps: Some(127),
            choices: Vec::new(),
        },
        value: val as f32,
        saved: sv as f32,
    };
    let trim_db = |cc: u8| {
        if cc <= 64 {
            (cc as f32 - 64.0) * (15.0 / 64.0)
        } else {
            (cc as f32 - 64.0) * (15.0 / 63.0)
        }
    };
    let input_trim_param = Param {
        id: GLOBAL_INPUT_TRIM,
        spec: ParamSpec {
            label: "Input Trim".into(),
            min: -15.0,
            max: 15.0,
            default: 0.0,
            unit: ParamUnit::Db,
            curve: ParamCurve::Linear,
            steps: None,
            choices: Vec::new(),
        },
        value: trim_db(input_trim),
        saved: trim_db(saved_input_trim),
    };
    let vol_pct = |cc: u8| (cc as f32 / 127.0 * 100.0).round();
    let master_vol_param = Param {
        id: GLOBAL_VOLUME,
        spec: ParamSpec {
            label: "Master Volume".into(),
            min: 0.0,
            max: 100.0,
            default: 79.0,
            unit: ParamUnit::Percent,
            curve: ParamCurve::Linear,
            steps: Some(127),
            choices: Vec::new(),
        },
        value: vol_pct(live.volume),
        saved: vol_pct(saved.volume),
    };
    let hp_db = |cc: u8| ((cc as u32 * 24 + 63) / 127) as f32 * 0.5;
    let hp_boost_param = Param {
        id: GLOBAL_HP_BOOST,
        spec: ParamSpec {
            label: "Headphone Boost".into(),
            min: 0.0,
            max: 12.0,
            default: 0.0,
            unit: ParamUnit::Db,
            curve: ParamCurve::Linear,
            steps: Some(24),
            choices: Vec::new(),
        },
        value: hp_db(hp_boost),
        saved: hp_db(saved_hp_boost),
    };
    vec![
        input_trim_param,
        mk(GLOBAL_GAIN, "Amp Gain", live.gain, saved.gain, ParamUnit::None),
        mk(GLOBAL_BASS, "Amp Bass", live.bass, saved.bass, ParamUnit::None),
        mk(GLOBAL_MID, "Amp Mid", live.mid, saved.mid, ParamUnit::None),
        mk(GLOBAL_TREBLE, "Amp Treble", live.treble, saved.treble, ParamUnit::None),
        master_vol_param,
        hp_boost_param,
    ]
}

/// Compute a ToneX One [`CpuBudget`] using live telemetry % (or offline estimate) + per-block cost breakdown.
pub fn build_cpu_budget(
    fx: &TonexFxState,
    measured_pct: Option<u8>,
    estimated_offline: bool,
) -> CpuBudget {
    let est = tonex_cpu::estimate(&fx.blocks, [fx.nam1_ready, fx.nam2_ready], false);
    let breakdown = est
        .parts
        .into_iter()
        .map(|(blk, _eff, pct)| CpuBlockCost {
            block_id: blk as BlockId,
            label: pod_midi::tonex_models::type_name(blk, fx.blocks[blk].model),
            percent: pct,
        })
        .collect();
    CpuBudget {
        total_percent: measured_pct.map(|p| p as f32).unwrap_or(est.total),
        estimated_offline,
        breakdown,
    }
}

/// Translate a device-neutral [`RigSnapshot`] (from Standalone or POD HD Pro) onto ToneX One's
/// 14-slot chain, explicitly reporting any blocks dropped due to slot or DSP limits.
/// A Twin Echo arrives with its four knobs and the default Mod Rate, Saturation and Spacing: says so when the
/// block played others.
fn twin_settings_lost(id: &str, src: &BlockState) -> Option<TranslationLoss> {
    let twin: TwinCfg = serde_json::from_value(src.fx_block.as_ref()?.get("twin")?.clone()).ok()?;
    let played = |t: TwinCfg| [t.rate(), t.sat(), t.spacing()];
    let (played, plays) = (played(twin), played(TwinCfg::default()));
    let lost: Vec<&str> = ["Mod Rate", "Saturation", "Spacing"].into_iter().zip(played.iter().zip(&plays)).filter(|(_, (a, b))| a != b).map(|(n, _)| n).collect();
    (!lost.is_empty()).then(|| TranslationLoss {
        severity: LossSeverity::Approximated,
        subject: id.into(),
        detail: format!("Twin Echo's {} went back to the default", lost.join(", ")),
    })
}

pub fn translate_snapshot_to_tonex(snapshot: &RigSnapshot) -> Translation {
    let mut losses = Vec::new();
    let mut fx_blocks = pod_midi::tonex::default_fx_blocks();
    for b in &mut fx_blocks {
        b.enabled = false;
    }

    let mut used_assignable: Vec<usize> = Vec::new();
    let mut amp_slot_next = 0usize;
    let mut cab_slot_next = 0usize;
    let mut cat_counts: HashMap<usize, usize> = HashMap::new();
    let mut order: Vec<u8> = Vec::new();
    let mut lanes = pod_midi::tonex::default_block_lanes();

    let all_assignable: [usize; 10] = [
        pod_midi::tonex::FX_GATE,
        pod_midi::tonex::FX_COMP,
        pod_midi::tonex::FX_DRIVE,
        pod_midi::tonex::FX_EQ,
        pod_midi::tonex::FX_MOD,
        pod_midi::tonex::FX_DELAY,
        pod_midi::tonex::FX_REVERB,
        pod_midi::tonex::FX_PITCH,
        pod_midi::tonex::FX_FILTER,
        pod_midi::tonex::FX_MOD2,
    ];

    for src in &snapshot.chain.blocks {
        let model_id = match &src.model {
            ModelRef::Fx { id } => Some(id.as_str()),
            ModelRef::Generic { category, name, .. } => {
                // Best-effort category stand-in for foreign devices (e.g. POD HD Pro).
                let fallback = match category.to_ascii_uppercase().as_str() {
                    "AMP" => Some("amp.plexi"),
                    "CAB" => Some("cab.marshall_4x12_gb"),
                    "DRIVE" | "DISTORTION" | "DYNAMICS" => Some("drive.ts808"),
                    "COMP" => Some("comp.opto"),
                    "GATE" => Some("gate.classic"),
                    "EQ" => Some("eq.three_band"),
                    "MOD" | "MODULATION" => Some("mod.chorus"),
                    "DELAY" => Some("delay.digital"),
                    "REVERB" => Some("reverb.hall"),
                    "PITCH" => Some("pitch.octave_down"),
                    "FILTER" | "WAH" => Some("filter.autowah"),
                    _ => None,
                };
                if let Some(fb) = fallback {
                    losses.push(TranslationLoss {
                        severity: LossSeverity::Approximated,
                        subject: name.clone(),
                        detail: format!(
                            "Foreign model '{name}' ({category}) approximated as ToneX model '{fb}'"
                        ),
                    });
                } else {
                    losses.push(TranslationLoss {
                        severity: LossSeverity::Dropped,
                        subject: name.clone(),
                        detail: format!("No ToneX One equivalent for '{name}' ({category})"),
                    });
                }
                fallback
            }
        };

        let Some(id) = model_id else { continue };
        let Some((cat, sub)) = tonex_model_for_catalog_id(id) else {
            losses.push(TranslationLoss {
                severity: LossSeverity::Dropped,
                subject: id.into(),
                detail: format!("Model '{id}' is not available on ToneX One"),
            });
            continue;
        };

        let target_blk = if cat == CAT_AMP {
            if amp_slot_next == 0 {
                amp_slot_next += 1;
                Some(FX_NAM1)
            } else if amp_slot_next == 1 {
                amp_slot_next += 1;
                Some(FX_NAM2)
            } else {
                losses.push(TranslationLoss {
                    severity: LossSeverity::Dropped,
                    subject: id.into(),
                    detail: "ToneX One supports at most 2 Amp / NAM blocks per preset".into(),
                });
                None
            }
        } else if cat == CAT_CAB {
            if cab_slot_next == 0 {
                cab_slot_next += 1;
                Some(FX_CAB1)
            } else if cab_slot_next == 1 {
                cab_slot_next += 1;
                Some(FX_CAB2)
            } else {
                losses.push(TranslationLoss {
                    severity: LossSeverity::Dropped,
                    subject: id.into(),
                    detail: "ToneX One supports at most 2 Cab blocks per preset".into(),
                });
                None
            }
        } else if let Some(eff_blk) = pod_midi::tonex::fx_cat_to_block(cat) {
            let lim = if eff_blk == FX_MOD {
                pod_midi::tonex::mod1_uses_pool(sub).then_some(pod_midi::tonex::MOD1_POOL_LIMIT)
            } else {
                fx_category_limit(eff_blk)
            };
            if let Some(lim) = lim {
                let c = cat_counts.entry(eff_blk).or_insert(0);
                if *c >= lim {
                    losses.push(TranslationLoss {
                        severity: LossSeverity::Dropped,
                        subject: id.into(),
                        detail: format!(
                            "ToneX One allows at most {lim} {} blocks per preset",
                            category_name(cat).unwrap_or("FX")
                        ),
                    });
                    continue;
                }
                *c += 1;
            }
            // Prefer matching natural slot if free, else first free assignable slot.
            let natural = if fx_is_assignable(eff_blk) && !used_assignable.contains(&eff_blk) {
                Some(eff_blk)
            } else {
                all_assignable
                    .iter()
                    .copied()
                    .find(|s| !used_assignable.contains(s))
            };
            if let Some(slot) = natural {
                used_assignable.push(slot);
                Some(slot)
            } else {
                losses.push(TranslationLoss {
                    severity: LossSeverity::Dropped,
                    subject: id.into(),
                    detail: "ToneX One has 10 assignable FX slots; extra block was dropped".into(),
                });
                None
            }
        } else {
            None
        };

        if let Some(blk) = target_blk {
            let encoded = if fx_is_assignable(blk) {
                let eff = pod_midi::tonex::fx_cat_to_block(cat).unwrap_or(blk);
                fx_encode_model(blk, eff, sub)
            } else {
                sub
            };
            let mut p = catalog::model(id)
                .map(|m| m.default_params())
                .unwrap_or([64; 4]);
            for sp in &src.params {
                let idx = sp.id as usize;
                if idx < 4 {
                    let span = (sp.spec.max - sp.spec.min).abs();
                    let val = if sp.spec.max <= 127.5 && sp.spec.min >= 0.0 && span > 1.5 {
                        sp.value.round().clamp(0.0, 127.0) as u8
                    } else if span > 1e-6 {
                        (((sp.value - sp.spec.min) / span).clamp(0.0, 1.0) * 127.0).round() as u8
                    } else {
                        64
                    };
                    p[idx] = val;
                }
            }
            fx_blocks[blk] = TonexFxBlock {
                enabled: src.on,
                model: encoded,
                p,
            };
            lanes[blk] = from_device_lane(src.lane);
            order.push(blk as u8);
            if (cat, sub) == (pod_midi::tonex::FXCAT_DELAY, pod_midi::tonex::DELAY_TWIN) {
                losses.extend(twin_settings_lost(id, src));
            }
        }
    }

    // Fill remaining unused ToneX slots at the end (disabled) so order is a valid permutation of 0..14.
    for blk in 0..FX_NUM_BLOCKS {
        if !order.contains(&(blk as u8)) {
            order.push(blk as u8);
        }
    }
    let mut order_arr = pod_midi::tonex::DEFAULT_CHAIN_ORDER;
    for (i, b) in order.into_iter().take(FX_NUM_BLOCKS).enumerate() {
        order_arr[i] = b;
    }

    let mut fx_state = default_fx_state(0);
    fx_state.blocks = fx_blocks;
    fx_state.order = order_arr;
    fx_state.lanes = lanes;
    if let Some(s) = &snapshot.chain.split {
        fx_state.split = from_device_split(s);
    }

    let chain = fx_state_to_chain(
        &fx_state,
        &fx_state,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        0,
    );
    Translation {
        chain,
        globals: snapshot.globals.clone(),
        losses,
    }
}

/// Construct a clean default [`TonexFxState`] for slot `slot`.
pub fn default_fx_state(slot: u8) -> TonexFxState {
    let mut blocks = pod_midi::tonex::default_fx_blocks();
    blocks[FX_NAM1] = TonexFxBlock {
        enabled: true,
        model: 6, // Marshall Plexi built-in
        p: [64, 64, 64, 64],
    };
    blocks[FX_CAB1] = TonexFxBlock {
        enabled: true,
        model: 2, // Marshall 4x12 Greenback
        p: [64, 64, 64, 64],
    };
    blocks[FX_DELAY].enabled = false;
    blocks[FX_REVERB] = TonexFxBlock {
        enabled: true,
        model: 5, // Studio Plate
        p: [58, 45, 70, 32],
    };
    blocks[FX_MOD].enabled = false;
    blocks[FX_MOD2].enabled = false;
    blocks[FX_PITCH].enabled = false;
    blocks[FX_FILTER].enabled = false;
    TonexFxState {
        slot,
        nam1_ready: false,
        nam2_ready: false,
        cab1_ir_ready: false,
        cab2_ir_ready: false,
        cab1_ir_mode: 0,
        order: pod_midi::tonex::DEFAULT_CHAIN_ORDER,
        lanes: pod_midi::tonex::default_block_lanes(),
        split: TonexSplitCfg::default(),
        cab_mics: pod_midi::tonex::default_cab_mics(),
        eq_ext: None,
        eq_ext_blocks: [None; pod_midi::tonex::FX_NUM_BLOCKS],
        knobs: None,
        eq_cuts: None,
        fx_tone: None,
        mtap: None,
        dyneq: None,
        nam_cal: Default::default(),
        eq_cut_ext: Default::default(),
        tempo: Some(pod_midi::tonex_tempo::TonexTempoState {
            cfg: pod_midi::tonex_tempo::TonexTempoCfg::default(),
            bpm_x10: 1200,
        }),
        blocks,
    }
}

/// Helper: convert ToneX 7-bit dB meter byte (`0..=127`) into linear `0.0..=1.0`.
pub fn db7_to_linear(v: u8) -> f32 {
    if v == 0 {
        return 0.0;
    }
    let db = v.min(127) as f32 * 0.5 - 63.5;
    10.0f32.powf(db / 20.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::{BlockState, ChainState, ParamSpec};

    #[test]
    fn snapshot_translation_enforces_tonex_slot_limits_with_explicit_losses() {
        let mut blocks = Vec::new();
        // 3 delays -> 3rd must be dropped with a clear loss entry.
        for i in 0..3u32 {
            blocks.push(BlockState {
                id: i + 1,
                lane: Lane::Post,
                category_label: "DELAY".into(),
                model: ModelRef::Fx {
                    id: "delay.digital".into(),
                },
                on: true,
                saved_on: true,
                toggleable: true,
                draggable: true,
                params: Vec::new(),
                tempo_div: None,
                asset: None,
                asset_note: None,
                unsaved_types: Vec::new(),
                fx_block: None,
                saved_fx_block: None,
                locked: None,
                allowed_families: Vec::new(),
                param_limits: Vec::new(),
            });
        }
        // Plus a foreign Line 6 model -> approximated.
        blocks.push(BlockState {
            id: 10,
            lane: Lane::Pre,
            category_label: "AMP".into(),
            model: ModelRef::Generic {
                category: "AMP".into(),
                id: "line6.brit_j45".into(),
                name: "Brit J-45 Nrm".into(),
            },
            on: true,
            saved_on: true,
            toggleable: true,
            draggable: true,
            params: vec![Param {
                id: 0,
                spec: ParamSpec {
                    label: "Drive".into(),
                    min: 0.0,
                    max: 1.0,
                    default: 0.5,
                    unit: ParamUnit::Percent,
                    curve: ParamCurve::Linear,
                    steps: None,
                    choices: Vec::new(),
                },
                value: 0.75,
                saved: 0.75,
            }],
            tempo_div: None,
            asset: None,
            asset_note: None,
            unsaved_types: Vec::new(),
            fx_block: None,
            saved_fx_block: None,
            locked: None,
            allowed_families: Vec::new(),
            param_limits: Vec::new(),
        });

        let snap = RigSnapshot {
            source_driver: "standalone".into(),
            name: "Big Chain".into(),
            notes: String::new(),
            chain: ChainState {
                split: None,
                blocks,
            },
            globals: Vec::new(),
        };

        let tr = translate_snapshot_to_tonex(&snap);
        assert_eq!(tr.chain.blocks.len(), FX_NUM_BLOCKS);
        assert!(tr
            .losses
            .iter()
            .any(|l| l.severity == LossSeverity::Dropped && l.detail.contains("at most 2")));
        assert!(tr
            .losses
            .iter()
            .any(|l| l.severity == LossSeverity::Approximated && l.subject == "Brit J-45 Nrm"));
    }

    /// Every effect type comes back from every slot as the type it went in as.
    #[test]
    fn a_twin_echos_settings_that_dont_cross_are_reported() {
        let lost = |twin: Option<TwinCfg>| {
            let block = BlockState {
                id: 1,
                lane: Lane::Post,
                category_label: "DELAY".into(),
                model: ModelRef::Fx { id: "delay.twin".into() },
                on: true,
                saved_on: true,
                toggleable: true,
                draggable: true,
                params: Vec::new(),
                tempo_div: None,
                asset: None,
                asset_note: None,
                unsaved_types: Vec::new(),
                fx_block: serde_json::to_value(ChainBlock { twin, ..ChainBlock::new(1, "delay.twin", [64; 4]) }).ok(),
                saved_fx_block: None,
                locked: None,
                allowed_families: Vec::new(),
                param_limits: Vec::new(),
            };
            let snap = RigSnapshot {
                source_driver: "standalone".into(),
                name: "Twin".into(),
                notes: String::new(),
                chain: ChainState { split: None, blocks: vec![block] },
                globals: Vec::new(),
            };
            translate_snapshot_to_tonex(&snap).losses.into_iter().map(|l| l.detail).collect::<Vec<_>>()
        };
        assert!(lost(None).is_empty(), "never set");
        assert!(lost(Some(TwinCfg { rate: 45, sat: 39, spacing: 0 })).is_empty(), "the defaults written out");
        assert_eq!(lost(Some(TwinCfg { rate: 60, sat: 0, spacing: 2 })), ["Twin Echo's Mod Rate, Spacing went back to the default"]);
    }

    #[test]
    fn every_effect_type_survives_every_slot() {
        for &(cat, sub, id) in CATALOG_IDS.iter().filter(|e| e.0 != CAT_AMP && e.0 != CAT_CAB) {
            for blk in (0..FX_NUM_BLOCKS).filter(|&b| fx_is_assignable(b)) {
                let raw = encode_catalog_id_for_slot(blk, id).unwrap_or_else(|| panic!("{id} in slot {blk}"));
                assert!(raw < 0x80, "{id} in slot {blk}: {raw}");
                assert_eq!(block_cat_and_sub(blk, raw), (cat, sub), "{id} in slot {blk}");
            }
        }
    }

    #[test]
    fn split_round_trips_cleanly() {
        let orig = TonexSplitCfg {
            enabled: true,
            split_type: 1,
            xover_cc: 64,
            level_a: 96,
            level_b: 88,
            pan_a: 32,
            pan_b: 96,
            flags: 1,
            blend_cc: 64,
        };
        let dev = to_device_split(&orig);
        let back = from_device_split(&dev);
        assert_eq!(orig.enabled, back.enabled);
        assert_eq!(orig.split_type, back.split_type);
        assert_eq!(orig.flags, back.flags);
        assert!((orig.xover_cc as i16 - back.xover_cc as i16).abs() <= 1);
    }
}
