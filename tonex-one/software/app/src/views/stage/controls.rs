//! Deep Stage View controls, unit formatting, live canvas rendering, and searchable catalog.

use super::layout::{stage_fx_blocks, StageMetrics, StagePanel};
use super::tuner;
use super::{
    bold_galley, bold_label, fit_galley, footswitch, map_step_button, neighbour_slot,
    slot_pedal_led_color, slot_title, slot_usable, Footswitch, CARD_BG, CARD_EDGE,
};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{block_category_title, TempoSubdiv, TonexIntent, TonexManager};
use crate::views::{knob_menu, midi_menu, unsaved};
use pod_midi::map::Target;
use crate::views::tonex::{block_meta, block_subtitle, format_fx_param, model_meta, show_stage_signal_flow};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use openrig_core::ui_prefs::{
    StageCanvasItem, StageSliderStyle, STAGE_CONTENT_SCALE_MAX, STAGE_CONTENT_SCALE_MIN,
};
use openrig_core::views::eq_panel::{
    fmt_freq_hz, freq_cc_to_hz, gain_cc_to_db, high_cut_hz, low_cut_hz, q_cc_to_q,
    EQ_MAX_BANDS, HIGH_CUT_OFF, LOW_CUT_OFF,
};
use pod_midi::router::TonexAction;
use pod_midi::tonex::{
    default_fx_blocks, fx_effective_block, fx_is_dyneq, TonexCabMicCfg, TonexDynEqCfg,
    TonexFxToneCfg, TonexSplitCfg, CC_BASS, CC_GAIN, CC_HP_BOOST, CC_INPUT_TRIM, CC_MID,
    CC_PB_FOCUS, CC_TREBLE, CC_TUNER, CC_VOLUME, DYNEQ_BANDS, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY,
    FX_DYNEQ, FX_EQ, FX_FREEZE, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS, FX_REVERB,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageMonitorKind {
    Tempo,
    Clock,
    Cpu,
    CpuTemp,
}

impl StageMonitorKind {
    const ALL: [Self; 4] = [Self::Tempo, Self::Clock, Self::Cpu, Self::CpuTemp];

    fn slug(self) -> &'static str {
        match self {
            Self::Tempo => "tempo",
            Self::Clock => "clock",
            Self::Cpu => "cpu",
            Self::CpuTemp => "temp",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Tempo => "Tempo",
            Self::Clock => "Clock",
            Self::Cpu => "CPU",
            Self::CpuTemp => "CPU Temp",
        }
    }
}

/// Persistent identifier for every widget, macro knob, toggle, action, or deep effect setting
/// that can be placed anywhere on the free 2D Stage canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageControlId {
    Widget(StagePanel),
    Monitor(StageMonitorKind),
    GlobalCc(GlobalCcKind),
    Action(StageActionKind),
    FxToggle(usize),
    FxParam { block: usize, pidx: usize },
    EqBandParam { block: usize, band: usize, kind: EqBandParamKind },
    EqCutParam { block: usize, high: bool },
    DynEqBandParam { block: usize, band: usize, kind: DynEqParamKind },
    FxToneParam(FxToneParamKind),
    CabMicParam { unit: usize, kind: CabMicParamKind },
    SplitParam(SplitParamKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalCcKind {
    Gain,
    Bass,
    Mid,
    Treble,
    Volume,
    InputTrim,
    HpBoost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageActionKind {
    PrevPreset,
    NextPreset,
    ToggleBypass,
    ToggleTuner,
    TapTempo,
    ToggleAb,
    Freeze,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqBandParamKind {
    Freq,
    Gain,
    Q,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynEqParamKind {
    Freq,
    Gain,
    Range,
    Threshold,
    Q,
    Attack,
    Release,
    Enable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxToneParamKind {
    DlyLo,
    DlyHi,
    DlyDuck,
    DlyKillDry,
    RevLo,
    RevHi,
    FreezeMotion,
    CompHissGuard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabMicParamKind {
    Pos1,
    Dist1,
    Pos2,
    Dist2,
    Blend,
    Room,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitParamKind {
    Xover,
    Blend,
    LevelA,
    LevelB,
    PanA,
    PanB,
}

impl StageControlId {
    pub fn encode(&self) -> String {
        match *self {
            Self::Monitor(kind) => format!("mon:{}", kind.slug()),
            Self::Widget(panel) => format!("widget:{}", panel.slug()),
            Self::GlobalCc(kind) => format!("cc:{}", kind.slug()),
            Self::Action(act) => format!("act:{}", act.slug()),
            Self::FxToggle(block) => format!("toggle:{block}"),
            Self::FxParam { block, pidx } => format!("fx:{block}:{pidx}"),
            Self::EqBandParam { block, band, kind } => format!("eqband:{block}:{band}:{}", kind.slug()),
            Self::EqCutParam { block, high } => format!("eqcut:{block}:{}", if high { "hi" } else { "lo" }),
            Self::DynEqBandParam { block, band, kind } => format!("dyneq:{block}:{band}:{}", kind.slug()),
            Self::FxToneParam(kind) => format!("tone:{}", kind.slug()),
            Self::CabMicParam { unit, kind } => format!("cabmic:{unit}:{}", kind.slug()),
            Self::SplitParam(kind) => format!("split:{}", kind.slug()),
        }
    }

    pub fn decode(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split(':').collect();
        match *parts.first()? {
            "mon" if parts.len() == 2 => StageMonitorKind::ALL.into_iter()
                .find(|kind| kind.slug() == parts[1]).map(Self::Monitor),
            "widget" => StagePanel::from_key(parts.get(1)?).map(Self::Widget),
            "cc" => GlobalCcKind::from_slug(parts.get(1)?).map(Self::GlobalCc),
            "act" => StageActionKind::from_slug(parts.get(1)?).map(Self::Action),
            "toggle" => {
                let block = parts.get(1)?.parse::<usize>().ok()?;
                (block < FX_NUM_BLOCKS).then_some(Self::FxToggle(block))
            }
            "fx" => {
                let block = parts.get(1)?.parse::<usize>().ok()?;
                let pidx = parts.get(2)?.parse::<usize>().ok()?;
                (block < FX_NUM_BLOCKS && pidx < 4).then_some(Self::FxParam { block, pidx })
            }
            "eqband" => {
                let block = parts.get(1)?.parse::<usize>().ok()?;
                let band = parts.get(2)?.parse::<usize>().ok()?;
                let kind = EqBandParamKind::from_slug(parts.get(3)?)?;
                (block < FX_NUM_BLOCKS && band < EQ_MAX_BANDS).then_some(Self::EqBandParam {
                    block,
                    band,
                    kind,
                })
            }
            "eqcut" => {
                let block = parts.get(1)?.parse::<usize>().ok()?;
                let high = match *parts.get(2)? {
                    "lo" => false,
                    "hi" => true,
                    _ => return None,
                };
                (block < FX_NUM_BLOCKS).then_some(Self::EqCutParam { block, high })
            }
            "dyneq" => {
                let block = parts.get(1)?.parse::<usize>().ok()?;
                let band = parts.get(2)?.parse::<usize>().ok()?;
                let kind = DynEqParamKind::from_slug(parts.get(3)?)?;
                (block < FX_NUM_BLOCKS && band < DYNEQ_BANDS).then_some(Self::DynEqBandParam {
                    block,
                    band,
                    kind,
                })
            }
            "tone" => FxToneParamKind::from_slug(parts.get(1)?).map(Self::FxToneParam),
            "cabmic" => {
                let unit = parts.get(1)?.parse::<usize>().ok()?;
                let kind = CabMicParamKind::from_slug(parts.get(2)?)?;
                (unit < 2).then_some(Self::CabMicParam { unit, kind })
            }
            "split" => SplitParamKind::from_slug(parts.get(1)?).map(Self::SplitParam),
            _ => None,
        }
    }
}

impl GlobalCcKind {
    pub const ALL: [Self; 7] = [
        Self::Gain,
        Self::Bass,
        Self::Mid,
        Self::Treble,
        Self::Volume,
        Self::InputTrim,
        Self::HpBoost,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Gain => "gain",
            Self::Bass => "bass",
            Self::Mid => "mid",
            Self::Treble => "treble",
            Self::Volume => "vol",
            Self::InputTrim => "trim",
            Self::HpBoost => "hp_boost",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Gain => "GAIN",
            Self::Bass => "BASS",
            Self::Mid => "MID",
            Self::Treble => "TREBLE",
            Self::Volume => "VOLUME",
            Self::InputTrim => "INPUT TRIM",
            Self::HpBoost => "HP BOOST",
        }
    }

    pub const fn cc(self) -> u8 {
        match self {
            Self::Gain => CC_GAIN,
            Self::Bass => CC_BASS,
            Self::Mid => CC_MID,
            Self::Treble => CC_TREBLE,
            Self::Volume => CC_VOLUME,
            Self::InputTrim => CC_INPUT_TRIM,
            Self::HpBoost => CC_HP_BOOST,
        }
    }

    pub const fn default_val(self) -> u8 {
        match self {
            Self::HpBoost => 0,
            _ => 64,
        }
    }

    pub fn value(self, tonex: &TonexManager) -> u8 {
        match self {
            Self::Gain => tonex.gain,
            Self::Bass => tonex.bass,
            Self::Mid => tonex.mid,
            Self::Treble => tonex.treble,
            Self::Volume => tonex.volume,
            Self::InputTrim => tonex.input_trim_cc,
            Self::HpBoost => tonex.hp_boost_cc,
        }
    }

    pub fn sub_label(self, tonex: &TonexManager) -> &'static str {
        match self {
            Self::Gain => if tonex.fx[FX_NAM1].model == 0 { "NAM 1" } else { "Amp 1" },
            Self::Bass | Self::Mid | Self::Treble => {
                if tonex.fx[FX_EQ].enabled { "EQ Block" } else { "EQ Block (off)" }
            }
            Self::Volume => "Output",
            Self::InputTrim => "Input",
            Self::HpBoost => "Headphones",
        }
    }

    pub fn formatted(self, tonex: &TonexManager, val: u8) -> String {
        match self {
            Self::Volume if tonex.vol_follow_knob => "pedal knob".to_owned(),
            Self::Volume => format!(
                "{:.1} · {}",
                val as f32 * 10.0 / 127.0,
                pod_midi::tonex::master_volume_label(val)
            ),
            Self::HpBoost => format!("+{}%", (val as u32 * 100) / 127),
            _ => format!("{:.1}", val as f32 * 10.0 / 127.0),
        }
    }
}

impl StageActionKind {
    pub const ALL: [Self; 7] = [
        Self::PrevPreset,
        Self::NextPreset,
        Self::ToggleBypass,
        Self::ToggleTuner,
        Self::TapTempo,
        Self::ToggleAb,
        Self::Freeze,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::PrevPreset => "prev",
            Self::NextPreset => "next",
            Self::ToggleBypass => "bypass",
            Self::ToggleTuner => "tuner",
            Self::TapTempo => "tap",
            Self::ToggleAb => "ab",
            Self::Freeze => "freeze",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::PrevPreset => "Previous Preset",
            Self::NextPreset => "Next Preset",
            Self::ToggleBypass => "Bypass Rig",
            Self::ToggleTuner => "Toggle Tuner",
            Self::TapTempo => "Tap Tempo",
            Self::ToggleAb => "A / B Compare",
            Self::Freeze => "Audio Freeze Trigger",
        }
    }
}

impl EqBandParamKind {
    pub const ALL: [Self; 3] = [Self::Freq, Self::Gain, Self::Q];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Freq => "freq",
            Self::Gain => "gain",
            Self::Q => "q",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Freq => "Freq",
            Self::Gain => "Gain",
            Self::Q => "Q",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }
}

impl DynEqParamKind {
    pub const ALL: [Self; 8] = [
        Self::Freq,
        Self::Gain,
        Self::Range,
        Self::Threshold,
        Self::Q,
        Self::Attack,
        Self::Release,
        Self::Enable,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Freq => "freq",
            Self::Gain => "gain",
            Self::Range => "range",
            Self::Threshold => "thr",
            Self::Q => "q",
            Self::Attack => "att",
            Self::Release => "rel",
            Self::Enable => "on",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Freq => "Freq",
            Self::Gain => "Static Gain",
            Self::Range => "Dyn Range",
            Self::Threshold => "Threshold",
            Self::Q => "Q",
            Self::Attack => "Attack",
            Self::Release => "Release",
            Self::Enable => "Band On / Off",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }
}

impl FxToneParamKind {
    pub const ALL: [Self; 8] = [
        Self::DlyLo,
        Self::DlyHi,
        Self::DlyDuck,
        Self::DlyKillDry,
        Self::RevLo,
        Self::RevHi,
        Self::FreezeMotion,
        Self::CompHissGuard,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::DlyLo => "dly_lo",
            Self::DlyHi => "dly_hi",
            Self::DlyDuck => "dly_duck",
            Self::DlyKillDry => "dly_kill_dry",
            Self::RevLo => "rev_lo",
            Self::RevHi => "rev_hi",
            Self::FreezeMotion => "frz_motion",
            Self::CompHissGuard => "comp_hiss",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::DlyLo => "Delay Wet Low Cut",
            Self::DlyHi => "Delay Wet High Cut",
            Self::DlyDuck => "Delay Wet Ducking",
            Self::DlyKillDry => "Delay Kill Dry (100% Wet)",
            Self::RevLo => "Reverb Wet Low Cut",
            Self::RevHi => "Reverb Wet High Cut",
            Self::FreezeMotion => "Audio Freeze Motion",
            Self::CompHissGuard => "Compressor Hiss Guard",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }

    pub fn block_cat(self) -> usize {
        match self {
            Self::DlyLo | Self::DlyHi | Self::DlyDuck | Self::DlyKillDry => FX_DELAY,
            Self::RevLo | Self::RevHi => FX_REVERB,
            Self::FreezeMotion => FX_FREEZE,
            Self::CompHissGuard => FX_COMP,
        }
    }
}

impl CabMicParamKind {
    pub const ALL: [Self; 6] = [
        Self::Pos1,
        Self::Dist1,
        Self::Pos2,
        Self::Dist2,
        Self::Blend,
        Self::Room,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Pos1 => "pos1",
            Self::Dist1 => "dist1",
            Self::Pos2 => "pos2",
            Self::Dist2 => "dist2",
            Self::Blend => "blend",
            Self::Room => "room",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pos1 => "Mic 1 Position",
            Self::Dist1 => "Mic 1 Distance",
            Self::Pos2 => "Mic 2 Position",
            Self::Dist2 => "Mic 2 Distance",
            Self::Blend => "Mic 1 / 2 Blend",
            Self::Room => "Studio Room Ambience",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }
}

impl SplitParamKind {
    pub const ALL: [Self; 6] = [
        Self::Xover,
        Self::Blend,
        Self::LevelA,
        Self::LevelB,
        Self::PanA,
        Self::PanB,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Xover => "xover",
            Self::Blend => "blend",
            Self::LevelA => "lvla",
            Self::LevelB => "lvlb",
            Self::PanA => "pana",
            Self::PanB => "panb",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Xover => "Split Crossover Freq",
            Self::Blend => "Split A / B Blend",
            Self::LevelA => "Path A Output Level",
            Self::LevelB => "Path B Output Level",
            Self::PanA => "Path A Stereo Pan",
            Self::PanB => "Path B Stereo Pan",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.slug() == s)
    }
}

pub struct CatalogEntry {
    pub id: StageControlId,
    pub title: String,
    pub subtitle: String,
    pub keywords: String,
    pub accent: Color32,
    pub default_size: (u8, u8),
}

pub fn build_catalog(ctx: &egui::Context, tonex: &TonexManager) -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    for &blk_u8 in tonex.chain_order.iter() {
        out.extend(entries_for_block(ctx, tonex, blk_u8 as usize));
    }
    out.extend(entries_for_split(tonex));
    out.extend(entries_for_global_and_actions(tonex));
    out.extend(entries_for_widgets());
    out
}

pub fn entries_for_widgets() -> Vec<CatalogEntry> {
    StagePanel::DEFAULT_ORDER
        .into_iter()
        .map(|p| CatalogEntry {
            id: StageControlId::Widget(p),
            title: p.title().to_owned(),
            subtitle: format!(
                "Full Stage widget ({}x{})",
                p.default_grid_size().0,
                p.default_grid_size().1
            ),
            keywords: format!("widget panel section {}", p.title().to_lowercase()),
            accent: p.accent(),
            default_size: p.default_grid_size(),
        })
        .chain(StageMonitorKind::ALL.into_iter().map(|kind| {
            let tags = match kind {
                StageMonitorKind::Tempo => "BPM Tap Tempo Subdivision",
                StageMonitorKind::Clock => "Local Time Clock Battery",
                StageMonitorKind::Cpu => "DSP CPU Load Meter",
                StageMonitorKind::CpuTemp => "Pedal MCU Die Temperature C F",
            };
            CatalogEntry {
                id: StageControlId::Monitor(kind),
                title: kind.title().to_owned(),
                subtitle: tags.to_owned(),
                keywords: format!("widget monitor {}", tags.to_lowercase()),
                accent: theme::CYAN,
                default_size: if kind == StageMonitorKind::Tempo { (4, 3) } else { (3, 2) },
            }
        }))
        .collect()
}

pub fn entries_for_global_and_actions(tonex: &TonexManager) -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    let nam_col = block_meta(FX_NAM1).2;
    let eq_col = block_meta(FX_EQ).2;
    for cc in GlobalCcKind::ALL {
        let col = if matches!(cc, GlobalCcKind::Bass | GlobalCcKind::Mid | GlobalCcKind::Treble) {
            eq_col
        } else {
            nam_col
        };
        let val = cc.formatted(tonex, cc.value(tonex));
        out.push(CatalogEntry {
            id: StageControlId::GlobalCc(cc),
            title: format!("{} Knob", cc.label()),
            subtitle: format!("{} - now {val}", cc.sub_label(tonex)),
            keywords: format!("global cc {} knob {}", cc.label(), cc.sub_label(tonex)).to_lowercase(),
            accent: col,
            default_size: (3, 2),
        });
    }
    for act in StageActionKind::ALL {
        out.push(CatalogEntry {
            id: StageControlId::Action(act),
            title: act.label().to_owned(),
            subtitle: "Live stage footswitch / trigger button".to_owned(),
            keywords: format!("action trigger button live {}", act.label().to_lowercase()),
            accent: theme::CYAN,
            default_size: (3, 2),
        });
    }
    out
}

pub fn entries_for_split(tonex: &TonexManager) -> Vec<CatalogEntry> {
    let split_col = Color32::from_rgb(235, 175, 75);
    SplitParamKind::ALL
        .into_iter()
        .map(|kind| {
            let cur = format_split_val(&tonex.split, kind);
            CatalogEntry {
                id: StageControlId::SplitParam(kind),
                title: kind.label().to_owned(),
                subtitle: format!("Parallel Split / Merge - now {cur}"),
                keywords: format!("split merge parallel crossover freq pan level blend {}", kind.label())
                    .to_lowercase(),
                accent: split_col,
                default_size: (3, 2),
            }
        })
        .collect()
}

/// Returns strictly the controls belonging to `block` (toggle, its 4 macro knobs, and any deep
/// settings of `block`'s active effect type - keeping EQ and Amp completely separate).
pub fn entries_for_block(ctx: &egui::Context, tonex: &TonexManager, b: usize) -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    if b >= FX_NUM_BLOCKS {
        return out;
    }
    let fb = tonex.fx[b];
    let eff = fx_effective_block(b, fb.model);
    let (cat, _, col) = model_meta(b, fb.model);
    let cat_title = block_category_title(eff);
    let sub = block_subtitle(tonex, b);

    out.push(CatalogEntry {
        id: StageControlId::FxToggle(b),
        title: format!("{cat} On / Off ({sub})"),
        subtitle: format!(
            "{} - {}",
            cat_title,
            if fb.enabled { "Currently ON" } else { "Currently OFF" }
        ),
        keywords: format!("switch toggle bypass on off {cat} {cat_title} {sub}").to_lowercase(),
        accent: col,
        default_size: (3, 1),
    });

    let sub_m = pod_midi::tonex::fx_sub_model(b, fb.model);
    for pidx in 0..4 {
        if !knob_menu::param_used(eff, sub_m, pidx) {
            continue;
        }
        let lbl = knob_menu::setting_label(ctx, b, fb.model, pidx);
        let shown = format_fx_param(tonex, b, pidx, fb.p[pidx]);
        out.push(CatalogEntry {
            id: StageControlId::FxParam { block: b, pidx },
            title: format!("{cat} - {lbl}"),
            subtitle: format!("{sub} - now {shown}"),
            keywords: format!("block fx param knob slider {cat} {cat_title} {sub} {lbl}").to_lowercase(),
            accent: col,
            default_size: (3, 2),
        });
    }

    if eff == FX_EQ {
        let eq = tonex.eq_ext.for_block(b);
        let band_count = eq_visible_bands(b, fb.model, &eq);
        for band in 0..band_count {
            let bcfg = eq.bands[band];
            let hz = fmt_freq_hz(freq_cc_to_hz(bcfg.freq_cc));
            for kind in EqBandParamKind::ALL {
                let cur = format_eq_band_val(&bcfg, kind);
                out.push(CatalogEntry {
                    id: StageControlId::EqBandParam { block: b, band, kind },
                    title: format!("{cat} Band {} {}", band + 1, kind.label()),
                    subtitle: format!("Band {} ({hz}) - now {cur}", band + 1),
                    keywords: format!(
                        "eq multiband parametric graphic band {} {} frequency freq hz q gain {sub}",
                        band + 1,
                        kind.label()
                    )
                    .to_lowercase(),
                    accent: col,
                    default_size: (3, 2),
                });
            }
        }
        for high in [false, true] {
            let cc = if b == FX_EQ {
                if high { eq.high_cut_cc } else { eq.low_cut_cc }
            } else {
                let cut = tonex.eq_cut_for_block(b);
                if high { cut.hi_cc } else { cut.lo_cc }
            };
            let cur = format_eq_cut(cc, high);
            let cut_lbl = if high { "High Cut (LPF)" } else { "Low Cut (HPF)" };
            out.push(CatalogEntry {
                id: StageControlId::EqCutParam { block: b, high },
                title: format!("{cat} {cut_lbl}"),
                subtitle: format!("Frequency filter - now {cur}"),
                keywords: format!("eq frequency freq low high cut hpf lpf filter {cut_lbl} {sub}")
                    .to_lowercase(),
                accent: col,
                default_size: (3, 2),
            });
        }
    } else if eff == FX_DYNEQ && fx_is_dyneq(&tonex.fx, b) {
        let deq = tonex.dyneq.for_block(b);
        for band in 0..DYNEQ_BANDS {
            let db = deq.bands[band];
            let hz = fmt_freq_hz(db.freq_hz());
            for kind in DynEqParamKind::ALL {
                let cur = format_dyneq_val(&db, kind);
                out.push(CatalogEntry {
                    id: StageControlId::DynEqBandParam { block: b, band, kind },
                    title: format!("Dyn EQ Band {} {}", band + 1, kind.label()),
                    subtitle: format!("Band {} ({hz}) - now {cur}", band + 1),
                    keywords: format!(
                        "dynamic eq dyneq band {} {} frequency freq hz threshold range q attack release {sub}",
                        band + 1,
                        kind.label()
                    )
                    .to_lowercase(),
                    accent: col,
                    default_size: (3, if kind == DynEqParamKind::Enable { 1 } else { 2 }),
                });
            }
        }
    } else if eff == FX_DELAY {
        push_fx_tone_entries(
            &[
                FxToneParamKind::DlyLo,
                FxToneParamKind::DlyHi,
                FxToneParamKind::DlyDuck,
                FxToneParamKind::DlyKillDry,
            ],
            tonex,
            &mut out,
        );
    } else if eff == FX_REVERB {
        push_fx_tone_entries(&[FxToneParamKind::RevLo, FxToneParamKind::RevHi], tonex, &mut out);
    } else if eff == FX_COMP {
        push_fx_tone_entries(&[FxToneParamKind::CompHissGuard], tonex, &mut out);
    } else if eff == FX_FREEZE {
        push_fx_tone_entries(&[FxToneParamKind::FreezeMotion], tonex, &mut out);
    } else if matches!(eff, FX_CAB1 | FX_CAB2) {
        let unit = usize::from(eff == FX_CAB2);
        for kind in CabMicParamKind::ALL {
            let cur = format_cab_mic_val(&tonex.cab_mics[unit], kind);
            out.push(CatalogEntry {
                id: StageControlId::CabMicParam { unit, kind },
                title: format!("Cab {} - {}", unit + 1, kind.label()),
                subtitle: format!("Studio Cab Mic / Room - now {cur}"),
                keywords: format!("cab {} mic room blend distance position {}", unit + 1, kind.label())
                    .to_lowercase(),
                accent: col,
                default_size: (3, 2),
            });
        }
    }

    out
}

fn push_fx_tone_entries(
    kinds: &[FxToneParamKind],
    tonex: &TonexManager,
    out: &mut Vec<CatalogEntry>,
) {
    for &kind in kinds {
        let cat_blk = kind.block_cat();
        let (_, _, col) = block_meta(cat_blk);
        let cur = if kind == FxToneParamKind::DlyKillDry {
            if tonex.effective_delay_kill_dry() {
                "ON".into()
            } else {
                "OFF".into()
            }
        } else {
            format_fx_tone_val(&tonex.fx_tone, kind)
        };
        out.push(CatalogEntry {
            id: StageControlId::FxToneParam(kind),
            title: kind.label().to_owned(),
            subtitle: format!("FX Tone - now {cur}"),
            keywords: format!(
                "tone frequency freq cut ducking wet delay reverb freeze comp {}",
                kind.label()
            )
            .to_lowercase(),
            accent: col,
            default_size: (
                3,
                if matches!(kind, FxToneParamKind::DlyKillDry | FxToneParamKind::CompHissGuard) {
                    1
                } else {
                    2
                },
            ),
        });
    }
}

fn eq_visible_bands(block: usize, model: u8, cfg: &openrig_core::views::eq_panel::MultiBandEqCfg) -> usize {
    let sub = pod_midi::tonex::fx_sub_model(block, model) + if block == FX_EQ { 0 } else { 4 };
    match sub {
        4 => 3,
        7 => 5,
        6 if (cfg.flags & 0x04) != 0 => 5,
        _ => EQ_MAX_BANDS,
    }
}

pub fn control_display_title(ctx: &egui::Context, tonex: &TonexManager, id: &StageControlId) -> String {
    match id {
        StageControlId::Monitor(kind) => kind.title().to_owned(),
        StageControlId::Widget(p) => p.title().to_owned(),
        StageControlId::GlobalCc(k) => k.label().to_owned(),
        StageControlId::Action(a) => a.label().to_owned(),
        StageControlId::FxToggle(b) => {
            let model = tonex.fx.get(*b).map_or(0, |f| f.model);
            format!("{} On/Off", model_meta(*b, model).0)
        }
        StageControlId::FxParam { block, pidx } => {
            let model = tonex.fx.get(*block).map_or(0, |f| f.model);
            format!("{} {}", model_meta(*block, model).0, knob_menu::setting_label(ctx, *block, model, *pidx))
        }
        StageControlId::EqBandParam { band, kind, .. } => format!("EQ B{} {}", band + 1, kind.label()),
        StageControlId::EqCutParam { high, .. } => if *high { "EQ Hi Cut" } else { "EQ Lo Cut" }.to_owned(),
        StageControlId::DynEqBandParam { band, kind, .. } => format!("DynEQ B{} {}", band + 1, kind.label()),
        StageControlId::FxToneParam(k) => k.label().to_owned(),
        StageControlId::CabMicParam { unit, kind } => format!("Cab {} {}", unit + 1, kind.label()),
        StageControlId::SplitParam(k) => k.label().to_owned(),
    }
}

/// Per-tile display & fader configuration for Stage View open-canvas items.
#[derive(Debug, Clone, Copy)]
pub struct TileRenderOpts {
    pub slider_style: StageSliderStyle,
    pub show_label: bool,
    pub show_value: bool,
    pub fill_tile: bool,
    pub content_scale: f32,
    pub saved_value: Option<u8>,
}

impl Default for TileRenderOpts {
    fn default() -> Self {
        Self {
            slider_style: StageSliderStyle::Auto,
            show_label: true,
            show_value: true,
            fill_tile: true,
            content_scale: 1.0,
            saved_value: None,
        }
    }
}

impl From<&StageCanvasItem> for TileRenderOpts {
    fn from(it: &StageCanvasItem) -> Self {
        Self {
            slider_style: it.slider_style,
            show_label: it.show_label,
            show_value: it.show_value,
            fill_tile: it.fill_tile,
            content_scale: if it.content_scale.is_finite() {
                it.content_scale
                    .clamp(STAGE_CONTENT_SCALE_MIN, STAGE_CONTENT_SCALE_MAX)
            } else {
                1.0
            },
            saved_value: None,
        }
    }
}

/// Renders either a standalone canvas tile or a combined multi-control group inside `(w, h)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_canvas_tile_content(
    ui: &mut egui::Ui,
    tile_idx: usize,
    item: &StageCanvasItem,
    w: f32,
    h: f32,
    interactive: bool,
    edit_mode: bool,
    tonex: &TonexManager,
    m: StageMetrics,
    out: &mut Vec<Intent>,
) {
    let opts = TileRenderOpts::from(item);
    if item.members.is_empty() {
        if let Some(id) = StageControlId::decode(&item.id) {
            draw_canvas_item_content(ui, tile_idx, &id, w, h, interactive, edit_mode, opts, tonex, m, out);
        }
        return;
    }

    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if !edit_mode {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(12), CARD_BG);
        p.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0_f32, CARD_EDGE), egui::StrokeKind::Inside);
    }

    let pad = if edit_mode { 2.0 } else { 8.0 };
    let mut inner = rect.shrink(pad);
    if !inner.is_positive() {
        return;
    }
    if opts.show_label {
        if let Some(title) = item.title.as_deref() {
            let hdr_g = fit_galley(ui, title, 12.0, theme::MUTED, inner.width().max(24.0));
            bold_galley(ui.painter(), inner.min, &hdr_g, theme::MUTED);
            let used = hdr_g.size().y + 4.0;
            inner.min.y = (inner.min.y + used).min(inner.max.y);
        }
    }

    let members: Vec<StageControlId> = std::iter::once(item.id.as_str())
        .chain(item.members.iter().map(String::as_str))
        .filter_map(StageControlId::decode)
        .collect();
    if members.is_empty() || !inner.is_positive() {
        return;
    }
    let count = members.len() as f32;
    let gap = 6.0;
    let columns = opts.slider_style == StageSliderStyle::Vertical || inner.width() >= inner.height() * 0.85;
    let clip_parent = ui.clip_rect();

    for (sub_idx, ctrl) in members.iter().enumerate() {
        let cell_r = if columns {
            let cell_w = ((inner.width() - gap * (count - 1.0)) / count).max(20.0);
            let x = inner.left() + sub_idx as f32 * (cell_w + gap);
            egui::Rect::from_min_size(pos2(x, inner.top()), vec2(cell_w, inner.height()))
        } else {
            let cell_h = ((inner.height() - gap * (count - 1.0)) / count).max(20.0);
            let y = inner.top() + sub_idx as f32 * (cell_h + gap);
            egui::Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), cell_h))
        };
        let sub_salt = tile_idx.saturating_mul(100) + sub_idx;
        ui.scope_builder(egui::UiBuilder::new().max_rect(cell_r), |ui| {
            ui.set_clip_rect(cell_r.intersect(clip_parent));
            draw_canvas_item_content(
                ui,
                sub_salt,
                ctrl,
                cell_r.width(),
                cell_r.height(),
                interactive,
                edit_mode,
                opts,
                tonex,
                m,
                out,
            );
        });
    }
}

/// Renders either a built-in Stage widget or an individual control inside cell `(w, h)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_canvas_item_content(
    ui: &mut egui::Ui,
    slot_idx: usize,
    id: &StageControlId,
    w: f32,
    h: f32,
    interactive: bool,
    edit_mode: bool,
    opts: TileRenderOpts,
    tonex: &TonexManager,
    m: StageMetrics,
    out: &mut Vec<Intent>,
) {
    let interactive = interactive && !edit_mode;
    match id {
        StageControlId::Widget(panel) => {
            if !interactive {
                ui.disable();
            }
            draw_widget(ui, *panel, tonex, w, h, m, interactive, opts, out);
        }
        ctrl => {
            draw_single_control(ui, slot_idx, ctrl, w, h, interactive, opts, tonex, m, out);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_widget(
    ui: &mut egui::Ui,
    panel: StagePanel,
    tonex: &TonexManager,
    w: f32,
    h: f32,
    m: StageMetrics,
    interactive: bool,
    opts: TileRenderOpts,
    out: &mut Vec<Intent>,
) {
    let slot = tonex.active_slot;
    let (led, _) = slot_pedal_led_color(tonex, slot);
    let notes = super::shown_presets(tonex)
        .get(slot as usize)
        .map_or("", |p| p.notes.trim());

    match panel {
        StagePanel::Tuner => tuner::show_tuner_panel(
            ui,
            tonex,
            w,
            h,
            opts.show_label,
            opts.show_value,
            opts.fill_tile,
            opts.content_scale,
            m,
            out,
        ),
        StagePanel::Preset => {
            let sc = opts.content_scale.clamp(0.5, 2.5);
            let base = if opts.fill_tile {
                (h * 0.56).clamp(18.0, 56.0)
            } else if h < 48.0 || m.short {
                19.0
            } else if m.compact {
                23.0
            } else {
                32.0
            };
            let name_size = (base * sc).clamp(12.0, (h * 0.85).clamp(18.0, 80.0));
            ui.horizontal(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(5.0, (h - 6.0).clamp(10.0, h.max(10.0))), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(3), led);
                ui.add_space(6.0);
                if opts.show_label {
                    ui.label(
                        RichText::new(format!("{:02}", slot + 1))
                            .size(name_size * 0.72)
                            .monospace()
                            .strong()
                            .color(led),
                    );
                    ui.add_space(8.0);
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(slot_title(tonex, slot))
                            .size(name_size)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .wrap(),
                );
            });
        }
        StagePanel::SignalFlow => {
            show_stage_signal_flow(ui, tonex, out);
        }
        StagePanel::Tone => show_default_tone(ui, tonex, h, opts, m),
        StagePanel::Knobs => show_default_knobs(ui, tonex, interactive, opts, m, out),
        StagePanel::Fx => show_default_fx(ui, tonex, interactive, m, out),
        StagePanel::Notes => {
            let txt = if notes.is_empty() { "No notes on this preset yet." } else { notes };
            let col = if notes.is_empty() { theme::MUTED } else { Color32::from_rgb(225, 228, 235) };
            let sc = opts.content_scale.clamp(0.5, 2.5);
            let base_sz = if opts.fill_tile {
                (h * 0.28).clamp(14.0, 28.0)
            } else if m.compact || m.short {
                14.0
            } else {
                18.0
            };
            let body_sz = (base_sz * sc).clamp(10.0, 42.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                if opts.show_label {
                    bold_label(ui, "NOTES", (body_sz * 0.82).clamp(10.0, 32.0), theme::MUTED);
                }
                ui.add(
                    egui::Label::new(RichText::new(txt).size(body_sz).color(col)).wrap(),
                );
            });
        }
        StagePanel::Footswitch => {
            let nav_h = if opts.fill_tile { h.max(48.0) } else { h.clamp(48.0, m.nav_h) };
            footswitch_bar(ui, tonex, m, nav_h, opts, out);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_single_control(
    ui: &mut egui::Ui,
    slot_idx: usize,
    ctrl: &StageControlId,
    w: f32,
    h: f32,
    interactive: bool,
    opts: TileRenderOpts,
    tonex: &TonexManager,
    m: StageMetrics,
    out: &mut Vec<Intent>,
) {
    match *ctrl {
        StageControlId::Widget(_) => {}
        StageControlId::Monitor(kind) => {
            draw_monitor(ui, kind, vec2(w, h), interactive, opts, tonex, out);
        }
        StageControlId::GlobalCc(cc_kind) => {
            let follows = cc_kind == GlobalCcKind::Volume && tonex.vol_follow_knob;
            let val = cc_kind.value(tonex);
            let fmt = |v| cc_kind.formatted(tonex, v);
            let col = if matches!(cc_kind, GlobalCcKind::Bass | GlobalCcKind::Mid | GlobalCcKind::Treble) {
                block_meta(FX_EQ).2
            } else {
                block_meta(FX_NAM1).2
            };
            let sub = cc_kind.sub_label(tonex);
            let mut slider_opts = opts;
            slider_opts.saved_value = unsaved::saved_cc(ui.ctx(), cc_kind.cc(), val);
            let (next, resp) = canvas_slider(
                ui,
                ("stage_ctrl_cc", slot_idx, cc_kind.cc()),
                w,
                h,
                cc_kind.label(),
                Some(sub),
                val,
                cc_kind.default_val(),
                &fmt,
                127,
                col,
                interactive && !follows,
                slider_opts,
                m,
            );
            if interactive {
                map_control(&resp, Target::TonexParam { cc: cc_kind.cc() }, cc_kind.label(), out);
            }
            if let Some(v) = next {
                out.push(Intent::Tonex(TonexIntent::SetCc {
                    cc: cc_kind.cc(),
                    value: v,
                }));
            }
        }
        StageControlId::FxParam { block, pidx } => {
            if block >= FX_NUM_BLOCKS || pidx >= 4 {
                return;
            }
            let fb = tonex.fx[block];
            let eff = fx_effective_block(block, fb.model);
            let (cat, _, col) = model_meta(block, fb.model);
            let lbl = knob_menu::setting_label(ui.ctx(), block, fb.model, pidx).to_uppercase();
            let val = fb.p[pidx];
            let def_v = slider_defaults(block, fb.model)[pidx];
            let max = if eff == FX_DELAY && pidx == 0 {
                tonex.delay_time_limit(block).map_or(127, |(lim, _)| lim)
            } else {
                127
            };
            let fmt = |v| format_fx_param(tonex, block, pidx, v);
            let mut slider_opts = opts;
            slider_opts.saved_value = unsaved::saved_param(ui.ctx(), block, pidx, val);
            let (next, resp) = canvas_slider(
                ui,
                ("stage_ctrl_fxp", slot_idx, block, pidx),
                w,
                h,
                &lbl,
                Some(cat),
                val,
                def_v.min(max),
                &fmt,
                max,
                col,
                interactive,
                slider_opts,
                m,
            );
            if interactive {
                map_control(&resp, Target::TonexFxParam { block, pidx }, &lbl, out);
            }
            if let Some(v) = next {
                out.push(Intent::Tonex(TonexIntent::SetFxParam { block, pidx, value: v }));
            }
        }
        StageControlId::EqBandParam { block, band, kind } => {
            if block >= FX_NUM_BLOCKS || band >= EQ_MAX_BANDS {
                return;
            }
            let mut eq = tonex.eq_ext.for_block(block);
            let col = block_meta(FX_EQ).2;
            let (field, def_v): (fn(&mut openrig_core::views::eq_panel::EqBandCfg) -> &mut u8, u8) = match kind {
                EqBandParamKind::Freq => (|cfg| &mut cfg.freq_cc, 64),
                EqBandParamKind::Gain => (|cfg| &mut cfg.gain_cc, 64),
                EqBandParamKind::Q => (|cfg| &mut cfg.q_cc, 50),
            };
            let val = *field(&mut eq.bands[band]);
            let fmt = |v| {
                let mut copy = eq.bands[band];
                *field(&mut copy) = v;
                format_eq_band_val(&copy, kind)
            };
            let title = format!("B{} {}", band + 1, kind.label().to_uppercase());
            let (next, _) = canvas_slider(
                ui,
                ("stage_eqb", slot_idx, block, band, kind.slug()),
                w,
                h,
                &title,
                Some("EQ"),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if let Some(v) = next {
                *field(&mut eq.bands[band]) = v;
                out.push(Intent::Tonex(TonexIntent::SetEqExt { block, cfg: eq }));
            }
        }
        StageControlId::EqCutParam { block, high } => {
            if block >= FX_NUM_BLOCKS {
                return;
            }
            let col = block_meta(FX_EQ).2;
            let cut = tonex.eq_cut_for_block(block);
            let mut eq = tonex.eq_ext.for_block(block);
            let (val, def_v, lbl) = if block == FX_EQ {
                if high { (eq.high_cut_cc, HIGH_CUT_OFF, "HIGH CUT") } else { (eq.low_cut_cc, LOW_CUT_OFF, "LOW CUT") }
            } else if high {
                (cut.hi_cc, HIGH_CUT_OFF, "HIGH CUT")
            } else {
                (cut.lo_cc, LOW_CUT_OFF, "LOW CUT")
            };
            let fmt = |v| format_eq_cut(v, high);
            let (next, _) = canvas_slider(
                ui,
                ("stage_eqcut", slot_idx, block, high),
                w,
                h,
                lbl,
                Some("EQ"),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if let Some(v) = next {
                if block == FX_EQ {
                    if high { eq.high_cut_cc = v; } else { eq.low_cut_cc = v; }
                    out.push(Intent::Tonex(TonexIntent::SetEqExt { block, cfg: eq }));
                } else {
                    let lo_cc = if high { cut.lo_cc } else { v };
                    let hi_cc = if high { v } else { cut.hi_cc };
                    out.push(Intent::Tonex(TonexIntent::SetEqBlockCut {
                        blk: block,
                        lo_cc,
                        hi_cc,
                        lo_slope: cut.lo_slope,
                        hi_slope: cut.hi_slope,
                    }));
                }
            }
        }
        StageControlId::DynEqBandParam { block, band, kind } => {
            if block >= FX_NUM_BLOCKS || band >= DYNEQ_BANDS {
                return;
            }
            let mut cfg: TonexDynEqCfg = tonex.dyneq.for_block(block);
            let col = block_meta(FX_DYNEQ).2;
            let b = &mut cfg.bands[band];
            if kind == DynEqParamKind::Enable {
                let on = b.enabled();
                let cap = if opts.show_label { format!("DYN EQ B{}", band + 1) } else { String::new() };
                let title = if !opts.show_value {
                    ""
                } else if on {
                    "Active"
                } else {
                    "Bypassed"
                };
                let resp = big_button(ui, w, h, &cap, None, title, on.then_some(col), interactive, opts);
                if interactive && resp.clicked() {
                    b.set_enabled(!on);
                    out.push(Intent::Tonex(TonexIntent::SetDynEq { block, cfg }));
                }
                return;
            }
            let mut def_b = TonexDynEqCfg::default().bands[band];
            let field: fn(&mut pod_midi::tonex::TonexDynEqBand) -> &mut u8 = match kind {
                DynEqParamKind::Freq => |cfg| &mut cfg.freq_cc,
                DynEqParamKind::Gain => |cfg| &mut cfg.gain_cc,
                DynEqParamKind::Range => |cfg| &mut cfg.range_cc,
                DynEqParamKind::Threshold => |cfg| &mut cfg.thr_cc,
                DynEqParamKind::Q => |cfg| &mut cfg.q_cc,
                DynEqParamKind::Attack => |cfg| &mut cfg.att_cc,
                DynEqParamKind::Release => |cfg| &mut cfg.rel_cc,
                _ => unreachable!(),
            };
            let (val, def_v) = (*field(b), *field(&mut def_b));
            let fmt = |v| {
                let mut copy = *b;
                *field(&mut copy) = v;
                format_dyneq_val(&copy, kind)
            };
            let sub = if b.enabled() { "Dyn EQ" } else { "Dyn EQ (off)" };
            let title = format!("B{} {}", band + 1, kind.label().to_uppercase());
            let (next, _) = canvas_slider(
                ui,
                ("stage_dyneq", slot_idx, block, band, kind.slug()),
                w,
                h,
                &title,
                Some(sub),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if let Some(v) = next {
                *field(b) = v;
                if !b.enabled()
                    && matches!(
                        kind,
                        DynEqParamKind::Freq
                            | DynEqParamKind::Gain
                            | DynEqParamKind::Range
                            | DynEqParamKind::Threshold
                    )
                {
                    b.set_enabled(true);
                }
                out.push(Intent::Tonex(TonexIntent::SetDynEq { block, cfg }));
            }
        }
        StageControlId::FxToneParam(kind) => {
            let mut tone = tonex.fx_tone;
            let (cat, _, col) = block_meta(kind.block_cat());
            match kind {
                FxToneParamKind::DlyKillDry => {
                    let on = tonex.effective_delay_kill_dry();
                    let cap = if opts.show_label { "DELAY KILL DRY" } else { "" };
                    let val_t = if !opts.show_value { "" } else if on { "100% Wet" } else { "Normal" };
                    let resp = big_button(ui, w, h, cap, None, val_t, on.then_some(col), interactive, opts);
                    if interactive {
                        map_control(&resp, Target::TonexDelayKillDry, "", out);
                    }
                    if interactive && resp.clicked() {
                        tone.set_dly_kill_dry(!on);
                        out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                        if tonex.supports_v148() {
                            for b in 0..pod_midi::tonex::FX_NUM_BLOCKS {
                                if pod_midi::tonex::fx_effective_block(b, tonex.fx[b].model) == FX_DELAY
                                    && tonex.v16_extras.fx_ext_p[b][0] != pod_midi::tonex::DLY_KILL_DRY_INHERIT
                                {
                                    let mut params = tonex.v16_extras.fx_ext_p[b];
                                    params[0] = pod_midi::tonex::DLY_KILL_DRY_INHERIT;
                                    out.push(Intent::Tonex(TonexIntent::SetV16FxExtP { block: b, params }));
                                }
                            }
                        }
                    }
                    return;
                }
                FxToneParamKind::CompHissGuard => {
                    let supported = tonex.pedal_fw().comp_hiss_guard();
                    let on = tone.comp_hiss_guard();
                    let title = if !opts.show_value {
                        ""
                    } else if !supported {
                        "FW v1.3.77+"
                    } else if on {
                        "Guard ON"
                    } else {
                        "Guard OFF"
                    };
                    let cap = if opts.show_label { "HISS GUARD" } else { "" };
                    if big_button(ui, w, h, cap, None, title, (supported && on).then_some(col), interactive && supported, opts).clicked() && interactive && supported {
                        tone.set_comp_hiss_guard(!on);
                        out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
                    }
                    return;
                }
                _ => {}
            }
            let (field, def_v): (fn(&mut TonexFxToneCfg) -> &mut u8, u8) = match kind {
                FxToneParamKind::DlyLo => (|cfg| &mut cfg.dly_lo_cc, 0),
                FxToneParamKind::DlyHi => (|cfg| &mut cfg.dly_hi_cc, 127),
                FxToneParamKind::DlyDuck => (|cfg| &mut cfg.dly_duck_cc, 0),
                FxToneParamKind::RevLo => (|cfg| &mut cfg.rev_lo_cc, 0),
                FxToneParamKind::RevHi => (|cfg| &mut cfg.rev_hi_cc, 127),
                FxToneParamKind::FreezeMotion => (|cfg| &mut cfg.frz_motion_cc, 32),
                _ => unreachable!(),
            };
            let val = *field(&mut tone);
            let fmt = |v| {
                let mut copy = tone;
                *field(&mut copy) = v;
                format_fx_tone_val(&copy, kind)
            };
            let mut opts = opts;
            opts.saved_value = unsaved::saved_fx_tone(ui.ctx()).map(|mut saved| *field(&mut saved));
            let (next, _) = canvas_slider(
                ui,
                ("stage_fxtone", slot_idx, kind.slug()),
                w,
                h,
                &kind.label().to_uppercase(),
                Some(cat),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if let Some(v) = next {
                *field(&mut tone) = v;
                out.push(Intent::Tonex(TonexIntent::SetFxTone(tone)));
            }
        }
        StageControlId::CabMicParam { unit, kind } => {
            if unit >= 2 {
                return;
            }
            let mut cfg = tonex.cab_mics[unit];
            let mut def_mic = TonexCabMicCfg::default_for(unit);
            let (col, sub) = (block_meta(FX_CAB1).2, format!("Cab {}", unit + 1));
            let field: fn(&mut TonexCabMicCfg) -> &mut u8 = match kind {
                CabMicParamKind::Pos1 => |cfg| &mut cfg.mic1_pos,
                CabMicParamKind::Dist1 => |cfg| &mut cfg.mic1_dist,
                CabMicParamKind::Pos2 => |cfg| &mut cfg.mic2_pos,
                CabMicParamKind::Dist2 => |cfg| &mut cfg.mic2_dist,
                CabMicParamKind::Blend => |cfg| &mut cfg.mic_blend,
                CabMicParamKind::Room => |cfg| &mut cfg.room_mix,
            };
            let (val, def_v) = (*field(&mut cfg), *field(&mut def_mic));
            let fmt = |v| {
                let mut copy = cfg;
                *field(&mut copy) = v;
                format_cab_mic_val(&copy, kind)
            };
            let (next, _) = canvas_slider(
                ui,
                ("stage_cabmic", slot_idx, unit, kind.slug()),
                w,
                h,
                &kind.label().to_uppercase(),
                Some(&sub),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if let Some(v) = next {
                *field(&mut cfg) = v;
                out.push(Intent::Tonex(TonexIntent::SetCabMic { unit, cfg }));
            }
        }
        StageControlId::SplitParam(kind) => {
            let mut sp = tonex.split;
            let col = Color32::from_rgb(235, 175, 75);
            let (field, def_v): (fn(&mut TonexSplitCfg) -> &mut u8, u8) = match kind {
                SplitParamKind::Xover => (|cfg| &mut cfg.xover_cc, 44),
                SplitParamKind::Blend => (|cfg| &mut cfg.blend_cc, 64),
                SplitParamKind::LevelA => (|cfg| &mut cfg.level_a, 96),
                SplitParamKind::LevelB => (|cfg| &mut cfg.level_b, 96),
                SplitParamKind::PanA => (|cfg| &mut cfg.pan_a, 64),
                SplitParamKind::PanB => (|cfg| &mut cfg.pan_b, 64),
            };
            let val = *field(&mut sp);
            let fmt = |v| {
                let mut copy = sp;
                *field(&mut copy) = v;
                format_split_val(&copy, kind)
            };
            let (next, resp) = canvas_slider(
                ui,
                ("stage_split", slot_idx, kind.slug()),
                w,
                h,
                &kind.label().to_uppercase(),
                Some("SPLIT"),
                val,
                def_v,
                &fmt,
                127,
                col,
                interactive,
                opts,
                m,
            );
            if interactive && kind == SplitParamKind::Blend {
                map_control(&resp, Target::TonexSplitBlend, "", out);
            }
            if let Some(v) = next {
                *field(&mut sp) = v;
                out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
            }
        }
        StageControlId::FxToggle(block) => {
            if block >= FX_NUM_BLOCKS {
                return;
            }
            let (toggle, _) = fx_chip(ui, tonex, block, slot_idx + 1, false, false, Some((w, h)), interactive, opts, m, out);
            if interactive && toggle {
                out.push(Intent::Tonex(TonexIntent::SetFxEnable {
                    block,
                    enabled: !tonex.fx[block].enabled,
                }));
            }
        }
        StageControlId::Action(act) => match act {
            StageActionKind::PrevPreset | StageActionKind::NextPreset => {
                let forward = act == StageActionKind::NextPreset;
                let target = neighbour_slot(tonex, forward);
                let cap = if !opts.show_label { "" } else if forward { "NEXT >" } else { "< PREV" };
                let title = if !opts.show_value {
                    String::new()
                } else {
                    target.map_or("-".to_owned(), |s| slot_title(tonex, s))
                };
                let num = opts.show_label.then(|| target.map(|s| (format!("{:02} ", s + 1), slot_pedal_led_color(tonex, s).0))).flatten();
                let resp = big_button(ui, w, h, cap, num, &title, None, interactive && target.is_some(), opts);
                if interactive {
                    map_control(&resp, if forward { Target::TonexNextPreset } else { Target::TonexPreviousPreset }, "", out);
                }
                if interactive && resp.clicked() {
                    if let Some(s) = target {
                        out.push(Intent::Tonex(TonexIntent::SelectSlot(s)));
                    }
                }
            }
            StageActionKind::ToggleBypass => {
                let lit = tonex.bypass.then_some(theme::WARN);
                let cap = if opts.show_label { "BYPASS" } else { "" };
                let title = if !opts.show_value {
                    ""
                } else if tonex.bypass {
                    "Bypassed"
                } else {
                    "Rig Active"
                };
                let resp = big_button(ui, w, h, cap, None, title, lit, interactive, opts);
                if interactive {
                    map_control(&resp, Target::TonexBypass, "", out);
                }
                if interactive && resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleBypass));
                }
            }
            StageActionKind::ToggleTuner => {
                let on = tonex.tuner_active;
                let cap = if opts.show_label { "TUNER" } else { "" };
                let title = if !opts.show_value { "" } else if on { "ON" } else { "OFF" };
                let resp = big_button(
                    ui,
                    w,
                    h,
                    cap,
                    None,
                    title,
                    on.then_some(theme::CYAN),
                    interactive && tonex.is_connected(),
                    opts,
                );
                if interactive {
                    map_control(&resp, Target::TonexTuner, "", out);
                }
                if interactive && resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetCc {
                        cc: CC_TUNER,
                        value: if on { 0 } else { 127 },
                    }));
                }
            }
            StageActionKind::TapTempo => {
                let title = if opts.show_value { format!("{:.0} BPM", tonex.bpm) } else { String::new() };
                let cap = if opts.show_label { "TAP TEMPO" } else { "" };
                let resp = big_button(
                    ui,
                    w,
                    h,
                    cap,
                    None,
                    &title,
                    Some(block_meta(FX_DELAY).2),
                    interactive,
                    opts,
                );
                if interactive {
                    map_control(&resp, Target::TonexTapTempo, "", out);
                }
                if interactive && resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::TapTempo));
                }
            }
            StageActionKind::ToggleAb => {
                let on = tonex.ab_compare.is_some();
                let cap = if opts.show_label { "COMPARE" } else { "" };
                let title = if !opts.show_value { "" } else if on { "A / B ON" } else { "A / B" };
                let resp = big_button(
                    ui,
                    w,
                    h,
                    cap,
                    None,
                    title,
                    on.then_some(theme::CYAN),
                    interactive,
                    opts,
                );
                if interactive {
                    map_control(&resp, Target::TonexAbCompare, "", out);
                }
                if interactive && resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleAbCompare));
                }
            }
            StageActionKind::Freeze => {
                let on = tonex.freeze_active;
                let col = block_meta(FX_FREEZE).2;
                let cap = if opts.show_label { "FREEZE" } else { "" };
                let title = if !opts.show_value { "" } else if on { "HELD" } else { "Trigger" };
                let resp = big_button(
                    ui,
                    w,
                    h,
                    cap,
                    None,
                    title,
                    on.then_some(col),
                    interactive,
                    opts,
                );
                if interactive {
                    map_control(&resp, Target::TonexFreezeTrigger, "", out);
                }
                if interactive && resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::SetFreezeTrigger(!on)));
                }
            }
        },
    }
}

fn draw_monitor(
    ui: &mut egui::Ui,
    kind: StageMonitorKind,
    size: egui::Vec2,
    interactive: bool,
    opts: TileRenderOpts,
    tonex: &TonexManager,
    out: &mut Vec<Intent>,
) {
    use openrig_core::{status_widgets as status, ui_prefs};
    use StageMonitorKind::*;

    let sense = if interactive && kind == CpuTemp { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let scale = opts.content_scale;
    let height = if opts.fill_tile { size.y } else { size.y.min(104.0 * scale) };
    let mut body = egui::Rect::from_center_size(rect.center(), vec2(size.x, height));
    let small = (13.0 * scale).min(height * 0.21).min(size.x / 5.5);
    let p = ui.painter_at(rect);
    if opts.show_label {
        p.text(body.center_top(), egui::Align2::CENTER_TOP, kind.title().to_uppercase(),
            egui::FontId::proportional(small), theme::MUTED);
        body.min.y += small * 1.25;
    }
    let mut color = theme::TEXT;
    let mut footer = None;
    let value = match kind {
        Tempo => {
            if interactive {
                if opts.show_label && opts.show_value && opts.fill_tile && body.height() > 90.0 {
                    let synced = tonex.chain_order.iter().find_map(|&block| {
                        let b = block as usize;
                        let sync = tonex.tempo.get(b);
                        (tonex.fx[b].enabled && sync != TempoSubdiv::Free)
                            .then(|| sync.label())
                    });
                    if let Some(note) = synced {
                        p.text(body.center_top(), egui::Align2::CENTER_TOP, note,
                            egui::FontId::proportional(small), theme::CYAN);
                        body.min.y += small * 1.25;
                    }
                }
                tempo_controls(ui, rect, body, opts, tonex.bpm, out);
                return;
            }
            format!("{:.0} BPM", tonex.bpm)
        }
        Clock => {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(10));
            if opts.show_label && opts.fill_tile {
                footer = status::host_battery().map(|b| format!("{}%", b.percent));
            }
            status::local_clock_hhmm()
        }
        Cpu => {
            let connected = tonex.is_connected();
            let pct = if connected {
                resp.on_hover_text(if ui_prefs::live_meters_paused(ui.ctx()) {
                    "Live meters paused"
                } else {
                    "Live meters & spectrum active (pause under Controllers -> MIDI for DAWs)"
                });
                tonex.cpu_pct
            } else {
                let est = tonex.cpu_estimate();
                resp.on_hover_text(crate::views::top_bar::cpu_estimate_tip(&est));
                est.percent()
            };
            color = crate::views::top_bar::cpu_color(pct);
            if opts.show_value {
                let mut bar = body;
                bar.min.y = bar.bottom() - (5.0 * scale).min(body.height() * 0.15);
                p.rect_filled(bar, 2.0, CARD_EDGE);
                bar.set_width(bar.width() * f32::from(pct.min(100)) / 100.0);
                p.rect_filled(bar, 2.0, color);
                body.max.y = bar.top();
            }
            if connected { format!("{pct}%") } else { format!("~{pct}%") }
        }
        CpuTemp => {
            let fahrenheit = ui_prefs::temp_unit_fahrenheit(ui.ctx());
            if interactive {
                if resp.clicked() {
                    ui_prefs::set_temp_unit_fahrenheit(ui.ctx(), !fahrenheit);
                }
                resp.context_menu(|ui| {
                    for (unit, label) in [(false, "Celsius (°C)"), (true, "Fahrenheit (°F)")] {
                        if ui.selectable_label(unit == fahrenheit, label).clicked() {
                            ui_prefs::set_temp_unit_fahrenheit(ui.ctx(), unit);
                            ui.close_menu();
                        }
                    }
                });
                resp.on_hover_text("Pedal MCU silicon die temperature. The chassis can be cooler. Click to switch units.");
            }
            if let Some(c) = tonex.temp_c.filter(|_| tonex.is_connected()) {
                color = status::die_temp_color(c, color);
                status::format_die_temp(c, fahrenheit)
            } else {
                footer = Some(if tonex.is_connected() { "FW v1.3.80+" } else { "Offline" }.to_owned());
                "--".to_owned()
            }
        }
    };
    if !opts.show_value {
        return;
    }
    if let Some(note) = footer {
        p.text(body.center_bottom(), egui::Align2::CENTER_BOTTOM, note,
            egui::FontId::proportional(small.min(size.x / 7.0)), theme::MUTED);
        body.max.y -= small * 1.25;
    }
    let font = (44.0 * scale).min(body.height() * 0.78)
        .min(size.x / (value.chars().count() as f32 * 0.65));
    p.text(body.center(), egui::Align2::CENTER_CENTER, value, egui::FontId::monospace(font), color);
}

fn tempo_controls(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    mut body: egui::Rect,
    opts: TileRenderOpts,
    mut bpm: f32,
    out: &mut Vec<Intent>,
) {
    let scale = opts.content_scale;
    let button_h = (34.0 * scale).min(body.height() * 0.45);
    let mut buttons = body;
    buttons.min.y = buttons.bottom() - button_h;
    body.max.y = buttons.top();
    let mut delta = 0.0;
    for (i, label) in ["-", "TAP", "+"].into_iter().enumerate() {
        let w = buttons.width() / 3.0;
        let area = egui::Rect::from_min_size(buttons.min + vec2(i as f32 * w, 0.0), vec2(w, button_h));
        let font = (15.0 * scale).min(button_h * 0.7).min(w * 0.35);
        let resp = ui.put(area.shrink2(vec2(1.0, 0.0)), egui::Button::new(RichText::new(label).size(font)));
        if i == 1 {
            map_control(&resp, Target::TonexTapTempo, "", out);
            if resp.clicked() {
                out.push(Intent::Tonex(TonexIntent::TapTempo));
            }
        } else if resp.clicked() {
            delta = if i == 0 { -1.0 } else { 1.0 };
        }
    }
    // The typable readout and buttons own hover over most of the tile.
    if ui.rect_contains_pointer(rect) {
        delta += ui.input_mut(|input| {
            if input.modifiers.command || input.modifiers.ctrl {
                return 0.0;
            }
            let scroll = input.raw_scroll_delta.y;
            input.smooth_scroll_delta.y = 0.0;
            input.raw_scroll_delta.y = 0.0;
            if scroll == 0.0 { 0.0 } else { scroll.signum() }
        });
    }
    let mut changed = false;
    if opts.show_value {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::Center)));
        child.shrink_clip_rect(body);
        child.spacing_mut().interact_size.y = body.height();
        let size = (40.0 * scale).min(body.height() * 0.78).min(body.width() / 4.5);
        let id = child.id().with("bpm").with("typable");
        let editing = || ui.data(|d| d.get_temp::<String>(id).is_some());
        let was_editing = editing();
        changed = openrig_core::rig::typable_f32(
            &mut child, "bpm", size * 4.0, &mut bpm, 40.0..=240.0,
            |v| format!("{v:.0} BPM"), |v| v as f32,
            |s| RichText::new(s).monospace().size(size).color(theme::TEXT),
        );
        if was_editing || editing() {
            super::set_inline_readout_editing(ui.ctx(), true);
        }
    }
    if changed || delta != 0.0 {
        out.push(Intent::Tonex(TonexIntent::SetBpm((bpm + delta).clamp(40.0, 240.0))));
    }
}

fn map_control(resp: &egui::Response, target: Target, label: &str, out: &mut Vec<Intent>) {
    if !resp.enabled() {
        return;
    }
    let knob = match target {
        Target::TonexParam { cc } => unsaved::cc_setting(cc),
        Target::TonexFxParam { block, pidx } => Some((block, pidx)),
        _ => None,
    };
    midi_menu::attach_with_published(resp, target, out, |ui, out| {
        if let Some((block, pidx)) = knob {
            knob_menu::menu_section(ui, block, pidx, label, out);
            ui.separator();
        }
    });
}

fn format_eq_band_val(b: &openrig_core::views::eq_panel::EqBandCfg, kind: EqBandParamKind) -> String {
    match kind {
        EqBandParamKind::Freq => fmt_freq_hz(freq_cc_to_hz(b.freq_cc)),
        EqBandParamKind::Gain => format!("{:+.1} dB", gain_cc_to_db(b.gain_cc)),
        EqBandParamKind::Q => format!("Q {:.2}", q_cc_to_q(b.q_cc)),
    }
}

fn format_eq_cut(cc: u8, high: bool) -> String {
    let hz = if high { high_cut_hz(cc) } else { low_cut_hz(cc) };
    hz.map_or_else(|| "Off".into(), fmt_freq_hz)
}

fn format_dyneq_val(b: &pod_midi::tonex::TonexDynEqBand, kind: DynEqParamKind) -> String {
    match kind {
        DynEqParamKind::Freq => fmt_freq_hz(b.freq_hz()),
        DynEqParamKind::Gain => format!("{:+.1} dB", b.gain_db()),
        DynEqParamKind::Range => format!("{:+.1} dB", b.range_db()),
        DynEqParamKind::Threshold => format!("{:.0} dB", b.thr_db()),
        DynEqParamKind::Q => format!("Q {:.2}", b.q_val()),
        DynEqParamKind::Attack => format!("{:.1} ms", b.att_ms()),
        DynEqParamKind::Release => format!("{:.0} ms", b.rel_ms()),
        DynEqParamKind::Enable => if b.enabled() { "ON".into() } else { "OFF".into() },
    }
}

fn format_fx_tone_val(tone: &TonexFxToneCfg, kind: FxToneParamKind) -> String {
    let lo_fmt = |v: u8| {
        if v == 0 { "Off".into() } else { format!("{:.0} Hz", 20.0 * 50.0_f32.powf(v as f32 / 127.0)) }
    };
    let hi_fmt = |v: u8| {
        if v >= 127 {
            "Off".into()
        } else {
            let hz = 800.0 * 20.0_f32.powf(v as f32 / 126.0);
            if hz >= 1000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") }
        }
    };
    match kind {
        FxToneParamKind::DlyLo => lo_fmt(tone.dly_lo_cc),
        FxToneParamKind::DlyHi => hi_fmt(tone.dly_hi_cc),
        FxToneParamKind::DlyDuck => {
            if tone.dly_duck_cc == 0 { "Off".into() } else { format!("{:.0}%", tone.dly_duck_cc as f32 * (100.0 / 127.0)) }
        }
        FxToneParamKind::DlyKillDry => if tone.dly_kill_dry() { "ON".into() } else { "OFF".into() },
        FxToneParamKind::RevLo => lo_fmt(tone.rev_lo_cc),
        FxToneParamKind::RevHi => hi_fmt(tone.rev_hi_cc),
        FxToneParamKind::FreezeMotion => format!("{}%", tone.frz_motion_pct()),
        FxToneParamKind::CompHissGuard => if tone.comp_hiss_guard() { "ON".into() } else { "OFF".into() },
    }
}

fn format_cab_mic_val(cfg: &TonexCabMicCfg, kind: CabMicParamKind) -> String {
    match kind {
        CabMicParamKind::Pos1 => format!("{}%", (cfg.mic1_pos as u32 * 100) / 127),
        CabMicParamKind::Dist1 => format!("{}%", (cfg.mic1_dist as u32 * 100) / 127),
        CabMicParamKind::Pos2 => format!("{}%", (cfg.mic2_pos as u32 * 100) / 127),
        CabMicParamKind::Dist2 => format!("{}%", (cfg.mic2_dist as u32 * 100) / 127),
        CabMicParamKind::Blend => {
            let b2 = (cfg.mic_blend as u32 * 100) / 127;
            format!("{}% / {b2}%", 100u32.saturating_sub(b2))
        }
        CabMicParamKind::Room => format!("{}%", (cfg.room_mix as u32 * 100) / 127),
    }
}

fn format_split_val(sp: &TonexSplitCfg, kind: SplitParamKind) -> String {
    let pan_fmt = |v: u8| {
        let p = (v as i32) - 64;
        if p.abs() <= 2 { "Center".into() } else if p < 0 { format!("L {}", (-p * 100) / 64) } else { format!("R {}", (p * 100) / 63) }
    };
    let lvl_fmt = |v: u8| if v == 0 { "Mute".into() } else { format!("{}%", (v as u32 * 100) / 96) };
    match kind {
        SplitParamKind::Xover => format!("{:.0} Hz", 80.0 * 50.0_f32.powf(sp.xover_cc as f32 / 127.0)),
        SplitParamKind::Blend => format!("{}%", (sp.blend_cc as u32 * 100) / 127),
        SplitParamKind::LevelA => lvl_fmt(sp.level_a),
        SplitParamKind::LevelB => lvl_fmt(sp.level_b),
        SplitParamKind::PanA => pan_fmt(sp.pan_a),
        SplitParamKind::PanB => pan_fmt(sp.pan_b),
    }
}

fn show_default_tone(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    h: f32,
    opts: TileRenderOpts,
    m: StageMetrics,
) {
    let blocks: Vec<(usize, usize)> = tonex
        .chain_order
        .iter()
        .map(|&b| b as usize)
        .filter(|&b| b < tonex.fx.len() && tonex.fx[b].enabled)
        .map(|b| (b, fx_effective_block(b, tonex.fx[b].model)))
        .collect();
    let names = |kinds: [usize; 2]| {
        blocks
            .iter()
            .filter(|(_, e)| kinds.contains(e))
            .map(|&(b, _)| block_subtitle(tonex, b))
            .collect::<Vec<_>>()
            .join("  +  ")
    };
    let amp = names([FX_NAM1, FX_NAM2]);
    let cab = names([FX_CAB1, FX_CAB2]);
    let synced = blocks.iter().find_map(|&(b, e)| {
        if pod_midi::tonex_tempo::tempo_kind(b, tonex.fx[b].model).is_none() {
            return None;
        }
        let sync = tonex.tempo.get(b);
        (sync != TempoSubdiv::Free)
            .then(|| format!("{:.0} BPM  ·  {} {}", tonex.bpm, block_meta(e).1, sync.label()))
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = if m.compact || m.short {
            vec2(14.0, 4.0)
        } else {
            vec2(24.0, 6.0)
        };
        stat(ui, "AMP", if amp.is_empty() { "Off" } else { &amp }, block_meta(FX_NAM1).2, h, opts, m);
        if !cab.is_empty() {
            stat(ui, "CAB", &cab, block_meta(FX_CAB1).2, h, opts, m);
        }
        if let Some(tempo) = &synced {
            stat(ui, "TEMPO", tempo, block_meta(FX_DELAY).2, h, opts, m);
        }
    });
}

fn show_default_knobs(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    interactive: bool,
    opts: TileRenderOpts,
    m: StageMetrics,
    out: &mut Vec<Intent>,
) {
    let gain_src = if tonex.fx[FX_NAM1].model == 0 { "NAM 1" } else { "Amp 1" };
    let nam_col = block_meta(FX_NAM1).2;
    let eq_col = block_meta(FX_EQ).2;
    let avail = ui.available_width().max(120.0);
    let gap = if m.compact || m.short { 10.0 } else { 18.0 };
    let pad = if m.compact || m.short { 8.0 } else { 10.0 };
    let wide = avail >= 560.0;
    let knob = |ui: &mut egui::Ui, w: f32, cc_kind: GlobalCcKind, src: Option<&str>, col: Color32, out: &mut Vec<Intent>| {
        let follows = cc_kind == GlobalCcKind::Volume && tonex.vol_follow_knob;
        let value = cc_kind.value(tonex);
        let fmt = |v| cc_kind.formatted(tonex, v);
        let mut slider_opts = opts;
        slider_opts.saved_value = unsaved::saved_cc(ui.ctx(), cc_kind.cc(), value);
        let r = big_slider(
            ui,
            ("def_knob", cc_kind.cc()),
            w,
            cc_kind.label(),
            src,
            value,
            cc_kind.default_val(),
            &fmt,
            127,
            col,
            interactive && !follows,
            slider_opts,
            m,
        );
        if interactive {
            map_control(&r.1, Target::TonexParam { cc: cc_kind.cc() }, cc_kind.label(), out);
        }
        if follows {
            r.1.on_hover_text("Volume follows the pedal's Main knob (Output card in the editor)");
        } else if let Some(v) = r.0 {
            out.push(Intent::Tonex(TonexIntent::SetCc { cc: cc_kind.cc(), value: v }));
        }
    };
    let eq_group = |ui: &mut egui::Ui, w: f32, out: &mut Vec<Intent>| {
        egui::Frame::NONE
            .fill(eq_col.gamma_multiply(0.07))
            .stroke(Stroke::new(1.0_f32, eq_col.gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(egui::Margin::same(pad as i8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    if opts.show_label {
                        ui.horizontal(|ui| {
                            bold_label(ui, "EQ", if m.compact || m.short { 13.0 } else { 15.0 }, eq_col);
                            let note = if tonex.fx[FX_EQ].enabled {
                                "the preset's EQ block"
                            } else {
                                "the preset's EQ block (off)"
                            };
                            ui.label(
                                RichText::new(note)
                                    .size(if m.compact || m.short { 10.5 } else { 12.0 })
                                    .color(theme::MUTED),
                            );
                        })
                        .response
                        .on_hover_text(
                            "Bass, Mid and Treble turn the EQ block in the signal flow (as the pedal's knobs do), not the NAM capture",
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        knob(ui, w, GlobalCcKind::Bass, None, eq_col, out);
                        knob(ui, w, GlobalCcKind::Mid, None, eq_col, out);
                        knob(ui, w, GlobalCcKind::Treble, None, eq_col, out);
                    });
                });
            });
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, if m.short { 6.0 } else { 10.0 });
        if wide {
            let w = ((avail - gap * 4.0 - pad * 2.0 - 2.0) / 5.0).floor().max(72.0);
            knob(ui, w, GlobalCcKind::Gain, Some(gain_src), nam_col, out);
            eq_group(ui, w, out);
            knob(ui, w, GlobalCcKind::Volume, Some("Output"), nam_col, out);
        } else {
            let w2 = ((avail - gap) / 2.0).floor().max(72.0).min(avail);
            knob(ui, w2, GlobalCcKind::Gain, Some(gain_src), nam_col, out);
            knob(ui, w2, GlobalCcKind::Volume, Some("Output"), nam_col, out);
            ui.end_row();
            let w3 = ((avail - gap * 2.0 - pad * 2.0 - 2.0) / 3.0).floor().max(56.0);
            eq_group(ui, w3, out);
        }
    });
}

fn show_default_fx(ui: &mut egui::Ui, tonex: &TonexManager, interactive: bool, m: StageMetrics, out: &mut Vec<Intent>) {
    let open_id = egui::Id::new("stage_fx_open");
    let mut open: Option<usize> = ui.ctx().data(|d| d.get_temp(open_id)).flatten();
    let fx = stage_fx_blocks(tonex);
    if open.is_some_and(|b| !fx.contains(&b)) {
        open = None;
    }
    if !fx.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = if m.compact || m.short { vec2(8.0, 8.0) } else { vec2(10.0, 10.0) };
            for (i, &b) in fx.iter().enumerate() {
                let focused = footswitch(tonex) == Footswitch::Pedalboard && tonex.pb_focus as usize == b;
                let (toggle, settings) = fx_chip(
                    ui,
                    tonex,
                    b,
                    i + 1,
                    focused,
                    open == Some(b),
                    None,
                    interactive,
                    TileRenderOpts::default(),
                    m,
                    out,
                );
                if toggle {
                    out.push(Intent::Tonex(TonexIntent::SetFxEnable {
                        block: b,
                        enabled: !tonex.fx[b].enabled,
                    }));
                }
                if settings {
                    open = if open == Some(b) { None } else { Some(b) };
                }
            }
        });
    }
    ui.ctx().data_mut(|d| d.insert_temp(open_id, open));
    let shown = open.or_else(|| {
        (footswitch(tonex) == Footswitch::Pedalboard)
            .then_some(tonex.pb_focus as usize)
            .filter(|b| fx.contains(b))
    });
    if let Some(b) = shown {
        ui.add_space(6.0);
        fx_settings(ui, tonex, b, interactive, m, out);
    }
}

fn slider_defaults(block: usize, model: u8) -> [u8; 4] {
    if fx_effective_block(block, model) == FX_DYNEQ {
        pod_midi::tonex::ext_circuit_defaults(pod_midi::tonex::fx_sub_model(block, model))
    } else {
        default_fx_blocks()[block].p
    }
}

fn fx_settings(ui: &mut egui::Ui, tonex: &TonexManager, block: usize, interactive: bool, m: StageMetrics, out: &mut Vec<Intent>) {
    let fb = tonex.fx[block];
    let eff = fx_effective_block(block, fb.model);
    let (cat, _, col) = model_meta(block, fb.model);
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.07))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(
            if m.compact || m.short { 12 } else { 18 },
            if m.short { 8 } else { 12 },
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let unsaved_block = crate::views::unsaved::node_changes(
                    ui.ctx(),
                    tonex,
                    openrig_core::rig::NodeId::Block(block),
                );
                let title_col = if unsaved_block.is_empty() {
                    col
                } else {
                    openrig_core::rig::unsaved::UNSAVED
                };
                let title_txt = if unsaved_block.is_empty() {
                    cat.to_owned()
                } else {
                    format!("{cat} *")
                };
                bold_label(ui, &title_txt, if m.compact || m.short { 16.0 } else { 20.0 }, title_col);
                ui.label(
                    RichText::new(block_subtitle(tonex, block))
                        .size(if m.compact || m.short { 15.0 } else { 18.0 })
                        .strong()
                        .color(theme::TEXT),
                );
                if !fb.enabled {
                    ui.label(RichText::new("(off)").size(13.0).color(theme::MUTED));
                }
            });
            ui.add_space(6.0);
            let avail = ui.available_width().max(120.0);
            let gap = if m.compact || m.short { 10.0 } else { 20.0 };
            let cols: f32 = if avail >= 380.0 { 4.0 } else { 2.0 };
            let w = ((avail - gap * (cols - 1.0)) / cols).floor().max(72.0).min(avail);
            let def_b = slider_defaults(block, fb.model);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, 8.0);
                let is_delay = eff == FX_DELAY;
                let sub_m = pod_midi::tonex::fx_sub_model(block, fb.model);
                for pidx in 0..4 {
                    if !knob_menu::param_used(eff, sub_m, pidx) {
                        continue;
                    }
                    let label = knob_menu::setting_label(ui.ctx(), block, fb.model, pidx).to_uppercase();
                    let value = fb.p[pidx];
                    let max = if is_delay && pidx == 0 {
                        tonex.delay_time_limit(block).map_or(127, |(lim, _)| lim)
                    } else {
                        127
                    };
                    let def_v = def_b[pidx];
                    let fmt = |v| format_fx_param(tonex, block, pidx, v);
                    let saved_value = unsaved::saved_param(ui.ctx(), block, pidx, value);
                    let (next, resp) = big_slider(
                        ui,
                        ("fx_drawer_s", block, pidx),
                        w,
                        &label,
                        None,
                        value,
                        def_v.min(max),
                        &fmt,
                        max,
                        col,
                        interactive,
                        TileRenderOpts {
                            saved_value,
                            ..TileRenderOpts::default()
                        },
                        m,
                    );
                    if interactive {
                        map_control(&resp, Target::TonexFxParam { block, pidx }, &label, out);
                    }
                    if let Some(v) = next {
                        out.push(Intent::Tonex(TonexIntent::SetFxParam { block, pidx, value: v }));
                    }
                }
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn canvas_slider(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    w: f32,
    h: f32,
    label: &str,
    sub_label: Option<&str>,
    value: u8,
    default_value: u8,
    fmt: &dyn Fn(u8) -> String,
    limit: u8,
    col: Color32,
    enabled: bool,
    opts: TileRenderOpts,
    m: StageMetrics,
) -> (Option<u8>, egui::Response) {
    let vertical = match opts.slider_style {
        StageSliderStyle::Vertical => true,
        StageSliderStyle::Horizontal => false,
        StageSliderStyle::Auto => h > w * 1.15 && h >= 100.0,
    };
    if vertical {
        return vertical_fader(
            ui,
            id_salt,
            w,
            h,
            label,
            sub_label,
            value,
            default_value,
            fmt,
            limit,
            col,
            enabled,
            opts,
        );
    }

    let alloc_h = if opts.fill_tile {
        h.max(38.0)
    } else if h >= 82.0 {
        return big_slider(
            ui,
            id_salt,
            w,
            label,
            sub_label,
            value,
            default_value,
            fmt,
            limit,
            col,
            enabled,
            opts,
            m,
        );
    } else {
        h.clamp(38.0, 81.0)
    };
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, alloc_h),
        if enabled { Sense::click_and_drag() } else { Sense::hover() },
    );
    let c = if enabled { col } else { theme::MUTED };
    let p = ui.painter();
    let max_lbl_w = (w - 10.0).max(20.0);
    let sc = opts.content_scale.clamp(0.5, 2.5);
    let scale = (alloc_h / 100.0).clamp(0.75, 2.2) * sc;

    let mut top_y = rect.top() + 2.0;
    if opts.show_label {
        let lbl_sz = if alloc_h < 68.0 {
            (12.0 * sc).clamp(9.5, 22.0)
        } else {
            (17.0 * scale).clamp(11.0, 38.0)
        };
        let unsaved = opts.saved_value.is_some_and(|s| s != value);
        let lbl_col = if unsaved {
            openrig_core::rig::unsaved::UNSAVED
        } else {
            c
        };
        let lbl_txt = if unsaved {
            format!("{label} *")
        } else {
            label.to_owned()
        };
        let lbl = fit_galley(ui, &lbl_txt, lbl_sz, lbl_col, max_lbl_w);
        bold_galley(p, pos2(rect.center().x - lbl.size().x * 0.5, top_y), &lbl, lbl_col);
        top_y += lbl.size().y + 2.0;
        if let Some(sub) = sub_label {
            if alloc_h >= 72.0 {
                let sub_sz = (11.0 * scale).clamp(9.0, 22.0);
                let sub_g = fit_galley(ui, sub, sub_sz, theme::MUTED, max_lbl_w);
                p.galley(pos2(rect.center().x - sub_g.size().x * 0.5, top_y), sub_g, theme::MUTED);
                top_y += sub_sz + 2.0;
            }
        }
    }

    let val_col = if enabled { Color32::WHITE } else { theme::MUTED };
    let val_sz = if alloc_h < 68.0 {
        (12.0 * sc).clamp(9.5, 22.0)
    } else {
        (16.0 * scale).clamp(11.0, 36.0)
    };
    let val_g = opts.show_value.then(|| fit_galley(ui, &fmt(value), val_sz, val_col, max_lbl_w));
    let val_h = val_g.as_ref().map_or(0.0, |g| g.size().y + 4.0);
    let bot_y = (rect.bottom() - val_h).max(top_y + 12.0);

    let inset = (12.0_f32 * scale.min(1.5)).min(w * 0.14);
    let avail_track = (bot_y - top_y - 2.0).max(8.0);
    let track_h = if opts.fill_tile {
        ((bot_y - top_y) * 0.34 * sc).clamp(6.0, avail_track.clamp(6.0, 34.0))
    } else {
        (10.0 * sc).clamp(6.0, avail_track.clamp(6.0, 24.0))
    };
    let cy = (top_y + bot_y) * 0.5;
    let track = egui::Rect::from_min_max(
        pos2(rect.left() + inset, cy - track_h * 0.5),
        pos2(rect.right() - inset, cy + track_h * 0.5),
    );
    let frac = value as f32 / 127.0;
    let cr = (track_h * 0.5).round().clamp(4.0, 14.0) as u8;
    p.rect_filled(track, CornerRadius::same(cr), Color32::from_rgb(34, 37, 46));
    let fill = egui::Rect::from_min_max(track.min, pos2(track.left() + track.width() * frac, track.bottom()));
    p.rect_filled(fill, CornerRadius::same(cr), c.gamma_multiply(if enabled { 0.85 } else { 0.4 }));
    let thumb = pos2(track.left() + track.width() * frac, track.center().y);
    let active = resp.hovered() || resp.dragged();
    let thumb_r = (track_h * 0.95).clamp(7.0, 20.0) + if active { 2.0 } else { 0.0 };
    p.circle_filled(thumb, thumb_r, Color32::WHITE);
    p.circle_stroke(thumb, thumb_r, Stroke::new(2.0_f32, c));

    let mut typed = None;
    if let Some(vg) = val_g {
        let vy = (track.bottom() + 4.0).min(rect.bottom() - vg.size().y);
        let area = egui::Rect::from_min_max(pos2(rect.left(), (rect.bottom() - val_h.max(19.0)).max(track.bottom() + 3.0)), rect.max);
        if enabled && area.width() >= 52.0 && area.height() >= 18.0 {
            typed = slider_readout(ui, id_salt, area, value, limit, fmt, val_sz);
        } else {
            bold_galley(p, pos2(rect.center().x - vg.size().x * 0.5, vy), &vg, val_col);
        }
    }
    slider_interaction(ui, resp, track, value, default_value, enabled, false, opts.saved_value, limit, fmt, typed)
}

#[allow(clippy::too_many_arguments)]
fn vertical_fader(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    w: f32,
    h: f32,
    label: &str,
    sub_label: Option<&str>,
    value: u8,
    default_value: u8,
    fmt: &dyn Fn(u8) -> String,
    limit: u8,
    col: Color32,
    enabled: bool,
    opts: TileRenderOpts,
) -> (Option<u8>, egui::Response) {
    let alloc_h = h.max(20.0);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, alloc_h),
        if enabled { Sense::click_and_drag() } else { Sense::hover() },
    );
    let c = if enabled { col } else { theme::MUTED };
    let p = ui.painter();
    let max_txt_w = (w - 8.0).max(20.0);
    let sc = opts.content_scale.clamp(0.5, 2.5);
    let val_col = if enabled { Color32::WHITE } else { theme::MUTED };
    let val_sz = (w * 0.13 * sc).clamp(9.5, 24.0);
    let mut budget = alloc_h - 44.0; // 28 pt rail plus room for the cap at both ends
    let val_g = opts.show_value.then(|| fit_galley(ui, &fmt(value), val_sz, val_col, max_txt_w))
        .filter(|g| g.size().y + 4.0 <= budget);
    let val_h = val_g.as_ref().map_or(0.0, |g| (g.size().y + 4.0).max(20.0).min(budget));
    budget -= val_h;
    let mut top_y = rect.top();
    if opts.show_label {
        let lbl_sz = (w * 0.14 * sc).clamp(9.5, 26.0);
        let unsaved = opts.saved_value.is_some_and(|s| s != value);
        let lbl_col = if unsaved {
            openrig_core::rig::unsaved::UNSAVED
        } else {
            c
        };
        let lbl_txt = if unsaved {
            format!("{label} *")
        } else {
            label.to_owned()
        };
        let lbl = fit_galley(ui, &lbl_txt, lbl_sz, lbl_col, max_txt_w);
        if lbl.size().y + 4.0 <= budget {
            top_y += 2.0;
            bold_galley(p, pos2(rect.center().x - lbl.size().x * 0.5, top_y), &lbl, lbl_col);
            top_y += lbl.size().y + 2.0;
            budget -= lbl.size().y + 4.0;
            if let Some(sub) = sub_label.filter(|_| alloc_h >= 120.0) {
                let sub_g = fit_galley(ui, sub, (10.0 * sc).clamp(8.5, 18.0), theme::MUTED, max_txt_w);
                if sub_g.size().y + 2.0 <= budget {
                    let height = sub_g.size().y;
                    p.galley(pos2(rect.center().x - sub_g.size().x * 0.5, top_y), sub_g, theme::MUTED);
                    top_y += height + 2.0;
                }
            }
        }
    }
    let track_top = top_y + 8.0;
    let track_bot = rect.bottom() - val_h - 8.0;
    let track_w = if opts.fill_tile {
        (w * 0.22 * sc).clamp(8.0, (w - 14.0).clamp(8.0, 36.0))
    } else {
        (12.0 * sc).clamp(8.0, (w - 14.0).clamp(8.0, 28.0))
    };
    let track = egui::Rect::from_min_max(
        pos2(rect.center().x - track_w * 0.5, track_top),
        pos2(rect.center().x + track_w * 0.5, track_bot),
    );
    let frac = value as f32 / 127.0;
    p.rect_filled(track, CornerRadius::same(6), Color32::from_rgb(32, 35, 44));
    let knob_y = track.bottom() - track.height() * frac;
    let fill = egui::Rect::from_min_max(pos2(track.left(), knob_y), track.max);
    p.rect_filled(fill, CornerRadius::same(6), c.gamma_multiply(if enabled { 0.85 } else { 0.4 }));

    let active = resp.hovered() || resp.dragged();
    let cap_w = (track_w * 2.2).clamp(24.0, (w - 8.0).max(24.0));
    let cap_h = if active { 14.0 } else { 11.0 };
    let cap_r = egui::Rect::from_center_size(pos2(track.center().x, knob_y), vec2(cap_w, cap_h));
    p.rect_filled(cap_r, CornerRadius::same(4), Color32::WHITE);
    p.rect_stroke(cap_r, CornerRadius::same(4), Stroke::new(1.5_f32, c), egui::StrokeKind::Inside);
    p.line_segment(
        [pos2(cap_r.left() + 4.0, knob_y), pos2(cap_r.right() - 4.0, knob_y)],
        Stroke::new(1.5_f32, Color32::from_rgb(20, 24, 32)),
    );

    let mut typed = None;
    if let Some(vg) = val_g {
        let vy = (rect.bottom() - vg.size().y - 2.0).max(track.bottom() + 2.0);
        let area = egui::Rect::from_min_max(pos2(rect.left(), rect.bottom() - val_h), rect.max);
        if enabled && area.width() >= 52.0 && area.height() >= 18.0 {
            typed = slider_readout(ui, id_salt, area, value, limit, fmt, val_sz);
        } else {
            bold_galley(p, pos2(rect.center().x - vg.size().x * 0.5, vy), &vg, val_col);
        }
    }
    slider_interaction(ui, resp, track, value, default_value, enabled, true, opts.saved_value, limit, fmt, typed)
}

#[allow(clippy::too_many_arguments)]
fn big_slider(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    w: f32,
    label: &str,
    sub_label: Option<&str>,
    value: u8,
    default_value: u8,
    fmt: &dyn Fn(u8) -> String,
    limit: u8,
    col: Color32,
    enabled: bool,
    opts: TileRenderOpts,
    m: StageMetrics,
) -> (Option<u8>, egui::Response) {
    let dense = m.compact || m.short;
    let extra = if opts.show_label && sub_label.is_some() {
        if dense { 13.0 } else { 15.0 }
    } else {
        0.0
    };
    let base_h = if m.short { 64.0 } else if m.compact { 72.0 } else { 88.0 };
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, base_h + extra),
        if enabled { Sense::click_and_drag() } else { Sense::hover() },
    );
    let col = if enabled { col } else { theme::MUTED };
    let p = ui.painter();
    let sc = opts.content_scale.clamp(0.5, 2.5);
    if opts.show_label {
        let lbl_sz = ((if dense { 15.0 } else { 20.0 }) * sc).clamp(11.0, 34.0);
        let unsaved = opts.saved_value.is_some_and(|s| s != value);
        let lbl_col = if unsaved {
            openrig_core::rig::unsaved::UNSAVED
        } else {
            col
        };
        let lbl_txt = if unsaved {
            format!("{label} *")
        } else {
            label.to_owned()
        };
        let lbl = fit_galley(ui, &lbl_txt, lbl_sz, lbl_col, w);
        bold_galley(p, pos2(rect.center().x - lbl.size().x / 2.0, rect.top()), &lbl, lbl_col);
        if let Some(sub) = sub_label {
            let sub_sz = ((if dense { 10.5 } else { 12.0 }) * sc).clamp(9.0, 20.0);
            let sub_y = (if dense { 18.0 } else { 24.0 }) * sc.min(1.3);
            let sub_g = fit_galley(ui, sub, sub_sz, theme::MUTED, w);
            p.galley(pos2(rect.center().x - sub_g.size().x / 2.0, rect.top() + sub_y), sub_g, theme::MUTED);
        }
    }
    let inset = if dense { 10.0 } else { 14.0 };
    let track_top = if !opts.show_label {
        rect.height() * 0.35
    } else if m.short {
        28.0 * sc.min(1.25)
    } else if m.compact {
        32.0 * sc.min(1.25)
    } else {
        38.0 * sc.min(1.25)
    };
    let track_h = ((if dense { 10.0 } else { 12.0 }) * sc).clamp(6.0, 24.0);
    let track = egui::Rect::from_min_max(
        pos2(rect.left() + inset, rect.top() + track_top + extra),
        pos2(rect.right() - inset, rect.top() + track_top + track_h + extra),
    );
    let frac = value as f32 / 127.0;
    p.rect_filled(track, CornerRadius::same(6), Color32::from_rgb(34, 37, 46));
    let fill = egui::Rect::from_min_max(track.min, pos2(track.left() + track.width() * frac, track.bottom()));
    p.rect_filled(fill, CornerRadius::same(6), col.gamma_multiply(if enabled { 0.85 } else { 0.4 }));
    let thumb = pos2(track.left() + track.width() * frac, track.center().y);
    let active = resp.hovered() || resp.dragged();
    let r = (if dense {
        if active { 12.0 } else { 10.0 }
    } else if active {
        14.0
    } else {
        12.0
    } * sc)
        .clamp(6.0, 24.0);
    p.circle_filled(thumb, r, Color32::WHITE);
    p.circle_stroke(thumb, r, Stroke::new(2.0_f32, col));
    let mut typed = None;
    if opts.show_value {
        let val_col = if enabled { Color32::WHITE } else { theme::MUTED };
        let val_sz = ((if dense { 14.5 } else { 18.0 }) * sc).clamp(10.5, 32.0);
        let val_y = if m.short { 45.0 } else if m.compact { 51.0 } else { 60.0 };
        let val = fit_galley(ui, &fmt(value), val_sz, val_col, w);
        let area = egui::Rect::from_min_max(pos2(rect.left(), (rect.top() + val_y + extra).max(track.bottom() + 3.0)), rect.max);
        if enabled && area.width() >= 52.0 && area.height() >= 18.0 {
            typed = slider_readout(ui, id_salt, area, value, limit, fmt, val_sz);
        } else {
            bold_galley(ui.painter(), pos2(rect.center().x - val.size().x / 2.0, rect.top() + val_y + extra), &val, val_col);
        }
    }
    slider_interaction(ui, resp, track, value, default_value, enabled, false, opts.saved_value, limit, fmt, typed)
}

fn slider_readout(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    area: egui::Rect,
    mut value: u8,
    limit: u8,
    fmt: &dyn Fn(u8) -> String,
    size: f32,
) -> Option<u8> {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(salt).max_rect(area)
        .layout(egui::Layout::top_down(egui::Align::Center)));
    child.shrink_clip_rect(area);
    child.spacing_mut().interact_size.y = area.height();
    let size = size.min(area.height() * 0.8);
    let width = child.painter().layout_no_wrap(fmt(value), egui::FontId::proportional(size), Color32::WHITE).size().x;
    let font = size * (area.width() / width.max(1.0)).min(1.0);
    let id = child.id().with("value").with("typable");
    let editing = || ui.data(|d| d.get_temp::<String>(id).is_some());
    let was_editing = editing();
    let changed = openrig_core::rig::typable_u8(&mut child, "value", width.clamp(52.0, area.width()), &mut value, 0..=limit, fmt,
        |text| RichText::new(text).size(font).strong().color(Color32::WHITE));
    if was_editing || editing() {
        super::set_inline_readout_editing(ui.ctx(), true);
    }
    changed.then_some(value)
}

#[allow(clippy::too_many_arguments)]
fn slider_interaction(
    ui: &egui::Ui,
    mut resp: egui::Response,
    track: egui::Rect,
    value: u8,
    default_value: u8,
    enabled: bool,
    vertical: bool,
    saved: Option<u8>,
    limit: u8,
    fmt: &dyn Fn(u8) -> String,
    typed: Option<u8>,
) -> (Option<u8>, egui::Response) {
    let tick = |v: u8| {
        let frac = v as f32 / 127.0;
        if vertical {
            let y = track.bottom() - track.height() * frac;
            [pos2(track.left(), y), pos2(track.right(), y)]
        } else {
            let x = track.left() + track.width() * frac;
            [pos2(x, track.top()), pos2(x, track.bottom())]
        }
    };
    let mut hints = Vec::new();
    if limit < 127 {
        let line = tick(limit);
        let blocked = egui::Rect::from_two_pos(track.right_top(), if vertical { line[0] } else { line[1] });
        ui.painter().rect_filled(blocked, 2.0, theme::BG.gamma_multiply(0.85));
        ui.painter().line_segment(line, Stroke::new(2.0_f32, theme::WARN));
        hints.push(format!("Stops at {}: the delay memory the other delay leaves free", fmt(limit)));
    }
    if let Some(sv) = saved.filter(|&sv| sv != value) {
        ui.painter().line_segment(tick(sv), Stroke::new(2.0_f32, openrig_core::rig::unsaved::UNSAVED.gamma_multiply(0.85)));
        hints.push(format!("Saved: {}", fmt(sv)));
    }
    if !enabled {
        return (None, resp);
    }
    if !hints.is_empty() {
        resp = resp.on_hover_text(hints.join("\n"));
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(if vertical {
            egui::CursorIcon::ResizeVertical
        } else {
            egui::CursorIcon::ResizeHorizontal
        });
    }
    // Stage reserves the arrow keys for preset navigation.
    let steps = openrig_core::widgets::wheel_steps(ui, &resp);
    let next = if resp.double_clicked() {
        Some(default_value)
    } else if steps != 0 {
        Some(openrig_core::widgets::step_u8_distinct(value, 0..=limit, steps, fmt))
    } else if resp.dragged_by(egui::PointerButton::Primary) || resp.clicked() {
        resp.interact_pointer_pos().map(|pos| {
            let norm = if vertical {
                (track.bottom() - pos.y) / track.height().max(1.0)
            } else {
                (pos.x - track.left()) / track.width().max(1.0)
            };
            (norm.clamp(0.0, 1.0) * 127.0).round() as u8
        })
    } else {
        typed
    };
    (next.map(|v| v.min(limit)).filter(|&v| v != value), resp)
}

#[allow(clippy::too_many_arguments)]
fn fx_chip(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    block: usize,
    n: usize,
    focused: bool,
    open: bool,
    forced: Option<(f32, f32)>,
    interactive: bool,
    opts: TileRenderOpts,
    m: StageMetrics,
    out: &mut Vec<Intent>,
) -> (bool, bool) {
    let fb = tonex.fx[block];
    let (cat, _, base) = model_meta(block, fb.model);
    let on = fb.enabled;
    let col = if on && tonex.bypass { theme::MUTED } else { base };
    let dense = m.compact || m.short;
    let unsaved_changes = crate::views::unsaved::node_changes(
        ui.ctx(),
        tonex,
        openrig_core::rig::NodeId::Block(block),
    );
    let cat_label = if unsaved_changes.is_empty() {
        cat.to_owned()
    } else {
        format!("{cat} *")
    };
    let cat_col = if unsaved_changes.is_empty() {
        col
    } else {
        openrig_core::rig::unsaved::UNSAVED
    };
    let name = block_subtitle(tonex, block);
    let key_w = if forced.is_none() && n <= 9 {
        if dense { 20.0 } else { 26.0 }
    } else {
        0.0
    };
    let gear_w = if forced.is_some() {
        0.0
    } else if dense {
        34.0
    } else {
        40.0
    };
    let max_w = ui.available_width().max(60.0);
    let max_text_w = (max_w - 24.0 - key_w - gear_w).max(40.0);
    let w = forced
        .map(|(fw, _)| fw)
        .unwrap_or_else(|| {
            let cat_g = fit_galley(ui, &cat_label, if dense { 14.0 } else { 18.0 }, cat_col, max_text_w);
            let name_g = fit_galley(ui, &name, if dense { 13.0 } else { 16.0 }, Color32::WHITE, max_text_w);
            (16.0 + key_w + cat_g.size().x.max(name_g.size().x) + 12.0 + gear_w).min(max_w)
        })
        .min(max_w);
    let h = forced
        .map(|(_, fh)| if opts.fill_tile { fh.max(38.0) } else { fh.clamp(38.0, 96.0) })
        .unwrap_or(if dense { 52.0 } else { 66.0 });
    let sc = opts.content_scale.clamp(0.5, 2.5);
    let h_scale = if forced.is_some() && opts.fill_tile {
        (h / 66.0).clamp(0.75, 2.2) * sc
    } else {
        sc
    };
    let peak = if on && w - gear_w >= 40.0 && openrig_core::ui_prefs::stage_block_meters(ui.ctx()) {
        tonex.block_peak(block)
    } else {
        None
    };
    let lines = if opts.show_label && opts.show_value { 2.0 } else { 1.0 };
    let max_font = if peak.is_some() { (h - 14.0) / (lines * 1.25) } else { f32::INFINITY };
    let cat_g = fit_galley(
        ui,
        &cat_label,
        ((if dense { 14.0 } else { 18.0 }) * h_scale).clamp(10.0, 42.0).min(max_font),
        cat_col,
        max_text_w,
    );
    let name_g = fit_galley(
        ui,
        &name,
        ((if dense { 13.0 } else { 16.0 }) * h_scale).clamp(9.5, 38.0).min(max_font),
        if on { Color32::WHITE } else { theme::MUTED },
        max_text_w,
    );

    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let main_rect = egui::Rect::from_min_max(rect.min, pos2(rect.right() - gear_w, rect.bottom()));
    let gear_rect = egui::Rect::from_min_max(pos2(rect.right() - gear_w, rect.top()), rect.max);
    let sense = if interactive { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(main_rect, egui::Id::new(("stage_chip", block, n)), sense);
    let gear = if gear_w > 0.0 && interactive {
        Some(ui.interact(gear_rect, egui::Id::new(("stage_chip_gear", block, n)), Sense::click()))
    } else {
        None
    };
    let hovered = interactive && resp.hovered();
    let p = ui.painter();
    let fill = if on {
        col.gamma_multiply(if hovered { 0.30 } else { 0.22 })
    } else if hovered {
        Color32::from_rgb(26, 29, 37)
    } else {
        CARD_BG
    };
    p.rect_filled(rect, CornerRadius::same(12), fill);
    let edge = if on { Stroke::new(2.0_f32, col) } else { Stroke::new(1.0_f32, col.gamma_multiply(0.35)) };
    p.rect_stroke(rect, CornerRadius::same(12), edge, egui::StrokeKind::Inside);
    if focused {
        p.rect_stroke(
            rect.expand(4.0),
            CornerRadius::same(15),
            Stroke::new(2.0_f32, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + if dense { 10.0 } else { 14.0 };
    if key_w > 0.0 {
        let r_dot = if dense { 8.0 } else { 10.0 };
        let c = pos2(x + r_dot, rect.center().y);
        if on {
            p.circle_filled(c, r_dot, col);
        } else {
            p.circle_stroke(c, r_dot, Stroke::new(1.2_f32, col.gamma_multiply(0.5)));
        }
        let key_col = if on { Color32::from_rgb(12, 13, 17) } else { col.gamma_multiply(0.7) };
        p.text(
            c,
            egui::Align2::CENTER_CENTER,
            n.to_string(),
            egui::FontId::monospace(if dense { 10.5 } else { 12.0 }),
            key_col,
        );
        x += key_w;
    }
    let inner_left = if forced.is_some() { rect.left() + 8.0 } else { x };
    let text_w = if forced.is_some() {
        (rect.width() - 16.0).max(20.0)
    } else {
        cat_g.size().x.max(name_g.size().x)
    };
    let mut label_center = rect.center().y;
    if let Some(peak) = peak {
        let strip = if dense { 4.0 } else { 5.0 };
        let vu_rect = egui::Rect::from_min_max(
            pos2(main_rect.left() + 10.0, rect.bottom() - strip * 2.0),
            pos2(main_rect.right() - 10.0, rect.bottom() - strip),
        );
        openrig_core::rig::paint_inline_vu(p, vu_rect, peak, on && !tonex.bypass);
        label_center -= strip;
    }
    let show_cat = opts.show_label;
    let show_name = opts.show_value;
    match (show_cat, show_name) {
        (true, true) => {
            let total_h = cat_g.size().y + 2.0 + name_g.size().y;
            let ty = label_center - total_h * 0.5;
            bold_galley(p, pos2(inner_left + (text_w - cat_g.size().x) * 0.5, ty), &cat_g, cat_col);
            p.galley(
                pos2(inner_left + (text_w - name_g.size().x) * 0.5, ty + cat_g.size().y + 2.0),
                name_g,
                Color32::WHITE,
            );
        }
        (true, false) => {
            let ty = label_center - cat_g.size().y * 0.5;
            bold_galley(p, pos2(inner_left + (text_w - cat_g.size().x) * 0.5, ty), &cat_g, cat_col);
        }
        (false, true) => {
            let ty = label_center - name_g.size().y * 0.5;
            p.galley(pos2(inner_left + (text_w - name_g.size().x) * 0.5, ty), name_g, Color32::WHITE);
        }
        (false, false) => {}
    }
    let gear_clicked = if let Some(g) = gear {
        let sep_x = gear_rect.left();
        p.line_segment(
            [pos2(sep_x, rect.top() + 10.0), pos2(sep_x, rect.bottom() - 10.0)],
            Stroke::new(1.0_f32, col.gamma_multiply(0.35)),
        );
        if g.hovered() || open {
            p.rect_filled(
                gear_rect.shrink(4.0),
                CornerRadius::same(9),
                col.gamma_multiply(if open { 0.35 } else { 0.2 }),
            );
        }
        let gear_col = if open { Color32::WHITE } else { col.gamma_multiply(0.8) };
        p.text(
            gear_rect.center(),
            egui::Align2::CENTER_CENTER,
            "⚙",
            egui::FontId::proportional(if dense { 15.0 } else { 18.0 }),
            gear_col,
        );
        g.on_hover_text(format!("{cat} settings")).clicked()
    } else {
        false
    };
    if interactive {
        map_control(&resp, Target::TonexToggleBlock { block }, "", out);
    }
    let base_hover = format!("{cat}: click to switch it {}", if on { "off" } else { "on" });
    let toggle = interactive
        && resp
            .on_hover_text(openrig_core::rig::unsaved::with_hover(&base_hover, &unsaved_changes))
            .clicked();
    (toggle, gear_clicked)
}

fn stat(
    ui: &mut egui::Ui,
    label: &str,
    value: &str,
    col: Color32,
    h: f32,
    opts: TileRenderOpts,
    m: StageMetrics,
) {
    let dense = m.compact || m.short;
    let sc = opts.content_scale.clamp(0.5, 2.5);
    let scale = (if opts.fill_tile { (h / 54.0).clamp(0.85, 2.0) } else { 1.0 }) * sc;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        if opts.show_label {
            bold_label(ui, label, ((if dense { 11.5 } else { 13.0 }) * scale).clamp(9.5, 30.0), col);
        }
        if opts.show_value {
            let max_w = ui.available_width().max(80.0);
            let g = fit_galley(ui, value, ((if dense { 14.5 } else { 20.0 }) * scale).clamp(10.5, 42.0), theme::TEXT, max_w);
            let (r, _) = ui.allocate_exact_size(g.size(), Sense::hover());
            bold_galley(ui.painter(), r.min, &g, theme::TEXT);
        }
    });
}

fn footswitch_bar(
    ui: &mut egui::Ui,
    tonex: &TonexManager,
    m: StageMetrics,
    nav_h: f32,
    opts: TileRenderOpts,
    out: &mut Vec<Intent>,
) {
    let gap = if m.compact || m.short { 8.0 } else { 14.0 };
    let full = ui.available_width().max(120.0);
    let split = |n: f32| ((full - gap * (n - 1.0)) / n).max(40.0);
    let slot_btn = |ui: &mut egui::Ui, w: f32, caption: &str, slot: Option<u8>, lit: bool| {
        let num = opts.show_label.then(|| slot.map(|s| (format!("{:02}  ", s + 1), slot_pedal_led_color(tonex, s).0))).flatten();
        let title = if opts.show_value { slot.map_or("-".to_owned(), |s| slot_title(tonex, s)) } else { String::new() };
        let lit = (lit && slot.is_some()).then(|| slot.map_or(theme::OK, |s| slot_pedal_led_color(tonex, s).0));
        big_button(ui, w, nav_h, if opts.show_label { caption } else { "" }, num, &title, lit, slot.is_some(), opts)
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        match footswitch(tonex) {
            Footswitch::AB => {
                let w = split(2.0);
                for (i, slot) in [tonex.ab_slot_a, tonex.ab_slot_b].into_iter().enumerate() {
                    let caption = if m.compact {
                        if i == 0 { "A · TAP" } else { "B · TAP" }
                    } else if i == 0 {
                        "A   ·   TAP TO SWITCH"
                    } else {
                        "B   ·   TAP TO SWITCH"
                    };
                    let on = tonex.active_slot == slot;
                    let target = slot_usable(tonex, tonex.is_connected(), slot as usize).then_some(slot);
                    if slot_btn(ui, w, caption, target, on)
                        .on_hover_text("Space / <- / -> switch A <-> B")
                        .clicked()
                        && !on
                    {
                        out.push(Intent::Tonex(TonexIntent::SelectSlot(slot)));
                    }
                }
            }
            Footswitch::Cycle => {
                let w = split(2.0);
                let cycle = super::cycle_slots(tonex);
                for forward in [false, true] {
                    let target = neighbour_slot(tonex, forward);
                    let step = target
                        .and_then(|t| cycle.iter().position(|&s| s == t as usize))
                        .map_or(String::new(), |i| format!(" · {}", (b'A' + i as u8) as char));
                    let caption = if forward { format!("NEXT ▶{step}") } else { format!("◀ PREV{step}") };
                    let resp = slot_btn(ui, w, &caption, target, false);
                    if resp.clicked() {
                        if let Some(s) = target {
                            out.push(Intent::Tonex(TonexIntent::SelectSlot(s)));
                        }
                    }
                    map_step_button(&resp, forward, out);
                }
            }
            Footswitch::Stomp => {
                let side = (split(3.0) * 1.05).min((full - 2.0 * gap) * 0.36);
                let mid = (full - 2.0 * (side + gap)).max(40.0);
                let prev = neighbour_slot(tonex, false);
                let prev_cap = if m.compact { "◀ PREV" } else { "◀  PREVIOUS   ·   ALT + HOLD" };
                let resp = slot_btn(ui, side, prev_cap, prev, false).on_hover_text("Left / Page Up");
                if resp.clicked() {
                    if let Some(s) = prev {
                        out.push(Intent::Tonex(TonexIntent::SelectSlot(s)));
                    }
                }
                map_step_button(&resp, false, out);
                let title = if !opts.show_value { "" } else if tonex.bypass { "Bypassed" } else { "Rig active" };
                let lit = tonex.bypass.then_some(theme::WARN);
                let mid_cap = if !opts.show_label { "" } else if m.compact { "BYPASS" } else { "TAP: BYPASS" };
                let resp = big_button(ui, mid, nav_h, mid_cap, None, title, lit, true, opts)
                    .on_hover_text("Space / B");
                map_control(&resp, Target::TonexBypass, "", out);
                if resp.clicked() {
                    out.push(Intent::Tonex(TonexIntent::ToggleBypass));
                }
                let next = neighbour_slot(tonex, true);
                let next_cap = if m.compact { "NEXT ▶" } else { "NEXT  ▶   ·   HOLD" };
                let resp = slot_btn(ui, side, next_cap, next, false).on_hover_text("Right / Page Down");
                if resp.clicked() {
                    if let Some(s) = next {
                        out.push(Intent::Tonex(TonexIntent::SelectSlot(s)));
                    }
                }
                map_step_button(&resp, true, out);
            }
            Footswitch::Looper => {
                let w = split(3.0);
                for i in 0..3u8 {
                    let state = tonex.looper_loops[i as usize].0;
                    let (word, col) = match state {
                        1 => ("Recording", Color32::from_rgb(220, 70, 70)),
                        2 => ("Playing", theme::OK),
                        3 => ("Muted", Color32::from_rgb(210, 170, 70)),
                        _ => (if m.compact { "Empty" } else { "Empty: tap to record" }, theme::MUTED),
                    };
                    let sel = tonex.looper_sel == i;
                    let caption = if !opts.show_label {
                        String::new()
                    } else if sel && !m.compact {
                        format!("LOOP {}   ·   SELECTED", i + 1)
                    } else {
                        format!("LOOP {}", i + 1)
                    };
                    let lit = (state != 0 || sel).then_some(if state == 0 { theme::TEXT } else { col });
                    let resp = big_button(ui, w, nav_h, &caption, None, if opts.show_value { word } else { "" }, lit, true, opts);
                    map_control(&resp, Target::TonexLoopTap { index: i }, "", out);
                    if resp.clicked() {
                        out.push(Intent::ControlAction(TonexAction::LooperTap(i)));
                    }
                }
            }
            Footswitch::Pedalboard => {
                let side = (split(3.0) * 0.9).min((full - 2.0 * gap) * 0.32);
                let mid = (full - 2.0 * (side + gap)).max(40.0);
                let block_title = |b: usize| {
                    let (cat, _, col) = model_meta(b, tonex.fx[b].model);
                    (format!("{cat}  {}", block_subtitle(tonex, b)), col)
                };
                for forward in [false, true] {
                    if forward {
                        let f = (tonex.pb_focus as usize).min(tonex.fx.len() - 1);
                        let on = tonex.fx[f].enabled;
                        let (title, col) = block_title(f);
                        let caption = if !opts.show_label {
                            ""
                        } else if m.compact {
                            if on { "ON" } else { "OFF" }
                        } else if on {
                            "FOCUSED   ·   HOLD: SWITCH OFF"
                        } else {
                            "FOCUSED   ·   HOLD: SWITCH ON"
                        };
                        let resp = big_button(ui, mid, nav_h, caption, None, if opts.show_value { &title } else { "" }, on.then_some(col), true, opts);
                        map_control(&resp, Target::TonexToggleBlock { block: f }, "", out);
                        if resp.clicked() {
                            out.push(Intent::Tonex(TonexIntent::SetFxEnable { block: f, enabled: !on }));
                        }
                    }
                    let b = super::focus_step(tonex, forward);
                    let (title, _) = block_title(b);
                    let caption = if !opts.show_label {
                        ""
                    } else if m.compact {
                        if forward { "NEXT ▶" } else { "◀ PREV" }
                    } else if forward {
                        "FOCUS NEXT  ▶   ·   TAP"
                    } else {
                        "◀  FOCUS PREVIOUS"
                    };
                    if big_button(ui, side, nav_h, caption, None, if opts.show_value { &title } else { "" }, None, true, opts).clicked() {
                        out.push(Intent::Tonex(TonexIntent::SetCc { cc: CC_PB_FOCUS, value: b as u8 }));
                    }
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn big_button(
    ui: &mut egui::Ui,
    w: f32,
    h: f32,
    caption: &str,
    num: Option<(String, Color32)>,
    title: &str,
    lit: Option<Color32>,
    enabled: bool,
    opts: TileRenderOpts,
) -> egui::Response {
    let sc = opts.content_scale.clamp(0.5, 2.5);
    let hk = if opts.fill_tile {
        (h / 112.0).clamp(0.42, 2.2)
    } else {
        (h / 112.0).clamp(0.42, 1.0)
    };
    let wk = if openrig_core::layout::get(ui.ctx()).compact() || w < 260.0 {
        (w / 280.0).clamp(0.46, 1.0)
    } else if opts.fill_tile {
        (w / 320.0).clamp(1.0, 1.6)
    } else {
        1.0
    };
    let k = hk.min(wk) * sc;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let p = ui.painter();
    let radius = (14.0 * hk.min(1.3)).round().clamp(8.0, 18.0) as u8;
    let fill = match lit {
        Some(c) => c.gamma_multiply(if hovered { 0.30 } else { 0.22 }),
        None if hovered => Color32::from_rgb(27, 31, 40),
        None => CARD_BG,
    };
    p.rect_filled(rect, CornerRadius::same(radius), fill);
    let edge = lit.map_or(Stroke::new(1.0_f32, CARD_EDGE), |c| Stroke::new(2.0_f32, c));
    p.rect_stroke(rect, CornerRadius::same(radius), edge, egui::StrokeKind::Inside);

    let pad = (16.0 * k.min(1.3)).clamp(6.0, 22.0);
    let inner_w = (w - pad * 2.0).max(16.0);
    let cap_col = lit.unwrap_or(Color32::from_rgb(170, 176, 190));
    let has_cap = !caption.is_empty();
    let has_val = !title.is_empty() || num.is_some();
    let max_text_sz = (h * 0.42).clamp(14.0, 48.0);
    let cap = has_cap.then(|| fit_galley(ui, caption, (22.0 * k).clamp(9.0, max_text_sz), cap_col, inner_w));
    let galley = if has_val {
        let mut job = egui::text::LayoutJob::default();
        if let Some((n, c)) = &num {
            job.append(n, 0.0, egui::TextFormat::simple(egui::FontId::monospace((21.0 * k).clamp(9.5, max_text_sz)), *c));
        }
        let title_col = if enabled { Color32::WHITE } else { theme::MUTED };
        job.append(title, 0.0, egui::TextFormat::simple(egui::FontId::proportional((24.0 * k).clamp(10.0, max_text_sz)), title_col));
        job.wrap = egui::text::TextWrapping::truncate_at_width(inner_w);
        Some(ui.fonts(|f| f.layout_job(job)))
    } else {
        None
    };

    match (cap, galley) {
        (Some(c), Some(g)) => {
            let mid_gap = (6.0 * hk).clamp(2.0, 12.0);
            let total_h = c.size().y + mid_gap + g.size().y;
            let top_y = rect.center().y - total_h * 0.5;
            bold_galley(p, pos2(rect.center().x - c.size().x / 2.0, top_y), &c, cap_col);
            p.galley(pos2(rect.center().x - g.size().x / 2.0, top_y + c.size().y + mid_gap), g, Color32::WHITE);
        }
        (Some(c), None) => {
            bold_galley(p, pos2(rect.center().x - c.size().x / 2.0, rect.center().y - c.size().y * 0.5), &c, cap_col);
        }
        (None, Some(g)) => {
            p.galley(pos2(rect.center().x - g.size().x / 2.0, rect.center().y - g.size().y * 0.5), g, Color32::WHITE);
        }
        (None, None) => {}
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput, Shape};

    #[test]
    fn escape_cancels_inline_readout_without_exiting_stage() {
        use crate::views::stage;
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(pos2(20.0, 20.0), vec2(100.0, 30.0));
        let frame = |events| {
            let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                stage::surrender_non_text_focus(ctx);
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    let mut out = Vec::new();
                    stage::handle_escape(ctx, ctx.wants_keyboard_input(), &mut out);
                    assert!(out.is_empty());
                }
                stage::set_inline_readout_editing(ctx, false);
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(slider_readout(ui, "gain", area, 42, 127, &|v| v.to_string(), 14.0), None);
                });
            });
        };
        frame(vec![]);
        frame(click(area.center()));
        assert!(stage::inline_readout_editing(&ctx));
        frame(vec![]);
        assert!(ctx.wants_keyboard_input());
        frame(vec![Event::Text("77".into())]);
        frame(vec![Event::Key {
            key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false,
            modifiers: Default::default(),
        }]);
        frame(vec![]);
        assert!(!stage::inline_readout_editing(&ctx));
        assert!(!ctx.wants_keyboard_input());
    }

    fn click(pos: egui::Pos2) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos, button: PointerButton::Primary, pressed, modifiers: Default::default(),
            });
        }
        events
    }

    fn metrics(ctx: &egui::Context) -> StageMetrics {
        StageMetrics::from_ctx(ctx, openrig_core::layout::Layout::classify(vec2(1280.0, 800.0), false))
    }

    fn frame(ctx: &egui::Context, vertical: bool, value: u8, events: Vec<Event>) -> (Option<u8>, egui::FullOutput) {
        let mut next = None;
        let output = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let area = egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    let opts = TileRenderOpts {
                        slider_style: if vertical { StageSliderStyle::Vertical } else { StageSliderStyle::Horizontal },
                        saved_value: Some(20),
                        ..Default::default()
                    };
                    next = canvas_slider(ui, "test", 160.0, 180.0, "FX", None, value, 100,
                        &|v| format!("{v} ms"), 60, theme::OK, true, opts, metrics(ctx)).0;
                    ui.input(|i| {
                        assert_eq!(i.smooth_scroll_delta, egui::Vec2::ZERO);
                        assert_eq!(i.raw_scroll_delta, egui::Vec2::ZERO);
                        assert!(!i.events.iter().any(|e| matches!(e, Event::MouseWheel { .. })));
                    });
                    ui.add_space(600.0);
                });
                assert_eq!(area.state.offset.y, 0.0);
            });
        });
        (next, output)
    }

    #[test]
    fn wheel_stays_with_slider_even_at_boundary() {
        for vertical in [true, false] {
            let ctx = egui::Context::default();
            frame(&ctx, vertical, 40, vec![]);
            for (value, y, expected) in [(40, 90.0, Some(39)), (0, 90.0, None), (40, 174.0, Some(39))] {
                let events = vec![Event::PointerMoved(pos2(88.0, y)), Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, -1.0), modifiers: Default::default(),
                }];
                assert_eq!(frame(&ctx, vertical, value, events).0, expected);
            }
        }
    }

    #[test]
    fn saved_and_delay_ticks_follow_track_and_limit_clicks() {
        for vertical in [true, false] {
            let ctx = egui::Context::default();
            ctx.style_mut(|style| style.interaction.tooltip_delay = 0.0);
            let (_, output) = frame(&ctx, vertical, 40, vec![]);
            let tick = |color| output.shapes.iter().find_map(|s| match &s.shape {
                Shape::LineSegment { points, stroke } if stroke.color == color && stroke.width == 2.0 => Some(*points),
                _ => None,
            }).unwrap();
            let saved = tick(openrig_core::rig::unsaved::UNSAVED.gamma_multiply(0.85));
            let limit = tick(theme::WARN);
            for line in [saved, limit] {
                assert_eq!(line[0].y == line[1].y, vertical);
                assert_eq!(line[0].x == line[1].x, !vertical);
            }
            assert!(if vertical { saved[0].y > limit[0].y } else { saved[0].x < limit[0].x });
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "FX *")));
            let pos = if vertical { pos2(80.0, 52.0) } else { pos2(150.0, 90.0) };
            frame(&ctx, vertical, 40, vec![Event::PointerMoved(pos)]);
            let (_, hover) = frame(&ctx, vertical, 40, vec![]);
            for hint in ["Saved: 20 ms", "Stops at 60 ms"] {
                assert!(hover.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(hint))), "{hint}");
            }
            assert_eq!(frame(&ctx, vertical, 40, click(pos)).0, Some(60));
            assert_eq!(frame(&ctx, vertical, 40, click(pos)).0, Some(60));
        }
    }

    #[test]
    fn readout_click_focuses_editor_and_typing_respects_limit() {
        for vertical in [true, false] {
            let ctx = egui::Context::default();
            frame(&ctx, vertical, 40, vec![]);
            assert_eq!(frame(&ctx, vertical, 40, click(pos2(88.0, 174.0))).0, None);
            frame(&ctx, vertical, 40, vec![]);
            assert!(ctx.wants_keyboard_input());
            let enter = Event::Key {
                key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default(),
            };
            assert_eq!(frame(&ctx, vertical, 40, vec![Event::Text("105".into()), enter]).0, Some(60));
        }
    }

    #[test]
    fn gain_mapping_opens_only_in_play_mode_without_changing_gain() {
        for edit in [false, true] {
            let ctx = egui::Context::default();
            let tonex = TonexManager::new(ctx.clone());
            knob_menu::publish(&ctx, &tonex);
            midi_menu::publish(&ctx, None);
            let ctrl = StageControlId::GlobalCc(GlobalCcKind::Gain);
            let mut events = click(pos2(90.0, 50.0));
            for event in &mut events {
                if let Event::PointerButton { button, .. } = event {
                    *button = PointerButton::Secondary;
                }
            }
            let mut labels = Vec::new();
            for events in [vec![], events, vec![]] {
                let output = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut out = vec![];
                        draw_canvas_item_content(ui, 0, &ctrl, 180.0, 100.0, !edit, edit,
                            TileRenderOpts::default(), &tonex, metrics(ctx), &mut out);
                        assert!(out.is_empty());
                    });
                });
                for shape in output.shapes {
                    if let Shape::Text(t) = shape.shape {
                        labels.push(t.galley.text().to_owned());
                    }
                }
            }
            for expected in ["Pedal knob", "No MIDI controller connected"] {
                assert_eq!(labels.iter().any(|t| t.contains(expected)), !edit, "{labels:?}");
            }
        }
    }

    #[test]
    fn double_click_restores_selected_dynamic_eq_band() {
        let ctx = egui::Context::default();
        let mut tonex = TonexManager::new(ctx.clone());
        let band = 1;
        let mut cfg = TonexDynEqCfg::default();
        let expected = cfg.bands[band].freq_cc;
        cfg.bands[band].freq_cc = expected ^ 1;
        tonex.dyneq.set_block(FX_EQ, cfg);
        let ctrl = StageControlId::DynEqBandParam { block: FX_EQ, band, kind: DynEqParamKind::Freq };
        let mut out = vec![];
        let events = click(pos2(120.0, 50.0));
        for events in [vec![], events.clone(), events] {
            out.clear();
            let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_single_control(ui, 0, &ctrl, 180.0, 100.0, true, TileRenderOpts::default(),
                        &tonex, metrics(ctx), &mut out);
                });
            });
        }
        assert!(matches!(out.as_slice(), [Intent::Tonex(TonexIntent::SetDynEq { cfg, .. })]
            if cfg.bands[band].freq_cc == expected));
    }
}
