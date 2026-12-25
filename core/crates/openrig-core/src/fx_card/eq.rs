//! The EQ block: the shared multi-band panel (`views::eq_panel`) for the multi-band models, the
//! 5 / 10 band switch, and the Low / High Cut rows under a tone stack. The panel edits a
//! `MultiBandEqCfg`; the block keeps bands, cuts and cut slopes in three settings, so only the
//! ones that changed are written.

use super::Card;
use crate::rig::{inline_label, unsaved};
use crate::theme;
use crate::views::eq_panel::{
    cut_sliders_saved, show_multiband_eq_panel_with, EqBandCfg, EqPanelApp, EqPanelMode, MultiBandEqCfg,
};
use eframe::egui::{self, RichText};
use openrig_fx::block::{
    EqBand, EqCut, EqExtCfg, ToneCfg, EQ_FLAG_PARAM5, TONE_EQ_HI_SLOPE_SH, TONE_EQ_LO_SLOPE_SH,
};
use openrig_fx::catalog::{settings, EqPanel, UiExtra};
use openrig_fx::chain::ChainBlock;

/// The block's EQ as the panel edits it (what the engine plays: defaults filled in).
pub(crate) fn to_cfg(b: &ChainBlock) -> MultiBandEqCfg {
    let ext = b.eq.unwrap_or_default();
    let cut = b.eq_cut.unwrap_or_default();
    let tone = b.tone.unwrap_or_default();
    let mut cfg = MultiBandEqCfg::default_10band();
    for (c, e) in cfg.bands.iter_mut().zip(ext.bands) {
        *c = EqBandCfg {
            freq_cc: e.freq_cc,
            gain_cc: e.gain_cc,
            q_cc: e.q_cc,
        };
    }
    cfg.level_cc = ext.level_cc;
    cfg.flags = ext.flags;
    cfg.low_cut_cc = cut.lo_cc;
    cfg.high_cut_cc = cut.hi_cc;
    cfg.low_cut_slope = tone.eq_lo_slope();
    cfg.high_cut_slope = tone.eq_hi_slope();
    cfg
}

/// Writes back what `cfg` changed against the block. Returns whether anything did.
pub(crate) fn write_back(b: &mut ChainBlock, cfg: &MultiBandEqCfg) -> bool {
    let mut changed = false;
    let mut ext = b.eq.unwrap_or_default();
    let before = ext;
    for (e, c) in ext.bands.iter_mut().zip(cfg.bands) {
        *e = EqBand {
            freq_cc: c.freq_cc,
            gain_cc: c.gain_cc,
            q_cc: c.q_cc,
        };
    }
    ext.level_cc = cfg.level_cc;
    ext.flags = cfg.flags;
    if ext != before {
        b.eq = Some(ext);
        changed = true;
    }
    let cut = EqCut {
        lo_cc: cfg.low_cut_cc,
        hi_cc: cfg.high_cut_cc,
    };
    if cut != b.eq_cut.unwrap_or_default() {
        b.eq_cut = Some(cut);
        changed = true;
    }
    let mut tone: ToneCfg = b.tone.unwrap_or_default();
    let slopes = (cfg.low_cut_slope & 3) << TONE_EQ_LO_SLOPE_SH
        | (cfg.high_cut_slope & 3) << TONE_EQ_HI_SLOPE_SH;
    let mask = 3 << TONE_EQ_LO_SLOPE_SH | 3 << TONE_EQ_HI_SLOPE_SH;
    if tone.flags & mask != slopes {
        tone.flags = (tone.flags & !mask) | slopes;
        b.tone = Some(tone);
        changed = true;
    }
    changed
}

fn mode(p: EqPanel) -> Option<EqPanelMode> {
    match p {
        EqPanel::ToneStack => None,
        EqPanel::Parametric3 => Some(EqPanelMode::Parametric3),
        EqPanel::Parametric5 => Some(EqPanelMode::Parametric5),
        EqPanel::Parametric10 => Some(EqPanelMode::Parametric10),
        EqPanel::Graphic10 => Some(EqPanelMode::Graphic10),
        EqPanel::Graphic5Mesa => Some(EqPanelMode::Graphic5Mesa),
    }
}

/// The 5 / 10 band switch. Bands still at one layout's starting centres move to the other's, so
/// switching an untouched EQ gives musical bands either way.
pub(crate) fn set_param5(b: &mut ChainBlock, five: bool) -> bool {
    let mut ext = b.eq.unwrap_or_default();
    if (ext.flags & EQ_FLAG_PARAM5 != 0) == five {
        return false;
    }
    let (from, to) = if five {
        (EqPanel::Parametric10, EqPanel::Parametric5)
    } else {
        (EqPanel::Parametric5, EqPanel::Parametric10)
    };
    let start = |p| settings::eq_start(p).map(|c: EqExtCfg| c.bands);
    if start(from) == Some(ext.bands) {
        if let Some(t) = settings::eq_start(to) {
            ext.bands = t.bands;
            ext.flags = t.flags;
        }
    }
    if five {
        ext.flags |= EQ_FLAG_PARAM5;
    } else {
        ext.flags &= !EQ_FLAG_PARAM5;
    }
    b.eq = Some(ext);
    true
}

/// The multi-band panel (multi-band models only).
pub(crate) fn panel(card: &mut Card, ui: &mut egui::Ui) {
    let Some(p) = card.spec.and_then(|m| m.extras.eq_panel) else {
        return;
    };
    if p == EqPanel::ToneStack {
        return;
    }
    let flags = card.block.eq.unwrap_or_default().flags;
    if p.offers_band_toggle() {
        let five = flags & EQ_FLAG_PARAM5 != 0;
        let saved = card
            .saved()
            .map(|s| s.eq.unwrap_or_default().flags & EQ_FLAG_PARAM5 != 0)
            .filter(|s| *s != five);
        let mut pick = five;
        ui.horizontal(|ui| {
            let col = if saved.is_some() {
                unsaved::UNSAVED
            } else {
                theme::MUTED
            };
            let l = inline_label(ui, RichText::new("Bands:").size(11.5).color(col));
            if let Some(s) = saved {
                l.on_hover_text(if s {
                    "Saved: 5-Band Parametric"
                } else {
                    "Saved: 10-Band Parametric"
                });
            }
            ui.selectable_value(&mut pick, true, "5-Band Parametric");
            ui.selectable_value(&mut pick, false, "10-Band Parametric");
        });
        if pick != five && set_param5(card.block, pick) {
            card.changed = true;
        }
    }
    let flags = card.block.eq.unwrap_or_default().flags;
    let Some(m) = mode(p.with_param5(flags & EQ_FLAG_PARAM5 != 0)) else {
        return;
    };
    let mut cfg = to_cfg(card.block);
    let saved = card.saved().map(to_cfg);
    ui.add_space(4.0);
    let app = EqPanelApp { saved: saved.as_ref(), live: card.ctx.spectrum, level_menu: None };
    if show_multiband_eq_panel_with(ui, "fx_eq", m, &mut cfg, card.style.color, app)
        && write_back(card.block, &cfg)
    {
        card.changed = true;
    }
}

/// Low / High Cut with slopes for models without the band panel (its footer has them).
pub(crate) fn tone_stack_cuts(card: &mut Card, ui: &mut egui::Ui) {
    let Some(spec) = card.spec else { return };
    if !spec.extras.ui.contains(&UiExtra::EqCuts)
        || spec
            .extras
            .eq_panel
            .is_some_and(|p| p != EqPanel::ToneStack)
    {
        return;
    }
    let mut cfg = to_cfg(card.block);
    let saved = card.saved().map(to_cfg);
    if cut_sliders_saved(ui, &mut cfg, saved.as_ref()) && write_back(card.block, &cfg) {
        card.changed = true;
    }
}
