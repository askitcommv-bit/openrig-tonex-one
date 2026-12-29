//! ToneX side of the rig screen's unsaved markers (openrig-core draws them, see
//! `openrig_core::rig::unsaved`): what the active preset changed compared with its saved copy,
//! per tile and per setting.
//!
//! The changes are published into the egui context once per frame (like the knob map), so the
//! setting sliders find their saved value without it being passed through every card.

use super::knob_menu;
use crate::tonex::{TonexManager, UnsavedChanges};
use eframe::egui;
use openrig_core::rig::NodeId;
use pod_midi::tonex::{fx_effective_block, CC_BASS, CC_GAIN, CC_MID, CC_TREBLE, CC_VOLUME, FX_CAB1, FX_CAB2, FX_DYNEQ, FX_EQ, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS};
use pod_midi::tonex_extras::{self, Extra};
use std::sync::Arc;

fn published_id() -> egui::Id {
    egui::Id::new("tonex_unsaved_changes")
}

/// Publishes this frame's unsaved changes (none when the preset is saved).
pub fn publish(ctx: &egui::Context, tonex: &TonexManager) {
    let changes = tonex.unsaved_changes().map(Arc::new);
    ctx.data_mut(|d| d.insert_temp(published_id(), changes));
}

fn current(ctx: &egui::Context) -> Option<Arc<UnsavedChanges>> {
    ctx.data(|d| d.get_temp::<Option<Arc<UnsavedChanges>>>(published_id())).flatten()
}

/// The block setting a built-in CC slider shows (Gain on the amp, Bass / Mid / Treble on the EQ).
pub fn cc_setting(cc: u8) -> Option<(usize, usize)> {
    match cc {
        CC_GAIN => Some((FX_NAM1, 0)),
        CC_BASS => Some((FX_EQ, 0)),
        CC_MID => Some((FX_EQ, 1)),
        CC_TREBLE => Some((FX_EQ, 2)),
        _ => None,
    }
}

/// Saved value of block `block` setting `pidx`, when it differs from `live`.
pub fn saved_param(ctx: &egui::Context, block: usize, pidx: usize, live: u8) -> Option<u8> {
    let c = current(ctx)?;
    if pidx == 0 && c.synced.get(block).copied().unwrap_or(false) {
        return None; // follows the tempo in both copies: the BPM moved it, not an edit
    }
    let saved = c.fx.get(block).copied().flatten()?.p.get(pidx).copied()?;
    (saved != live).then_some(saved)
}

/// Saved value behind a built-in CC slider, when it differs from `live`.
pub fn saved_cc(ctx: &egui::Context, cc: u8, live: u8) -> Option<u8> {
    if cc == CC_VOLUME {
        return current(ctx)?.volume.filter(|&v| v != live);
    }
    let (block, pidx) = cc_setting(cc)?;
    saved_param(ctx, block, pidx, live)
}

/// Saved beat division of block `block`, when the live one differs.
pub fn saved_tempo(ctx: &egui::Context, block: usize) -> Option<pod_midi::tonex_tempo::TempoSubdiv> {
    current(ctx)?.tempo.get(block).copied().flatten()
}

/// Saved on/off of block `block`, when it differs from `live`.
pub fn saved_enabled(ctx: &egui::Context, block: usize, live: bool) -> Option<bool> {
    let saved = current(ctx)?.fx.get(block).copied().flatten()?.enabled;
    (saved != live).then_some(saved)
}

/// Saved delay / reverb wet cuts, Kill Dry, gate key source and EQ cut slopes, when any differs.
pub fn saved_fx_tone(ctx: &egui::Context) -> Option<pod_midi::tonex::TonexFxToneCfg> {
    current(ctx)?.fx_tone
}

/// Saved v1.6 per-block output level trim, when it differs from `live` (treating 0 as 64 unity).
pub fn saved_v16_out_vol(ctx: &egui::Context, blk: usize, live: u8) -> Option<u8> {
    let saved = crate::tonex::norm_fx_out_vol(current(ctx)?.v16_extras?.fx_out_vol.get(blk).copied()?);
    (saved != live).then_some(saved)
}

/// The settings of `blk`'s type of its own that don't play as the saved preset has them, with what the saved
/// one plays: for the type `model` it plays now, so a type switched away from leaves nothing behind.
fn changed_own(c: &UnsavedChanges, blk: usize, model: u8, live: [u8; 4]) -> Vec<(&'static Extra, u8)> {
    let Some(saved) = c.v16_extras.as_ref().and_then(|v| v.fx_ext_p.get(blk)) else { return Vec::new() };
    let saved_model = c.fx.get(blk).copied().flatten().map_or(model, |f| f.model);
    let saved = tonex_extras::own_plays(blk, saved_model, *saved);
    (0..tonex_extras::EXTRA_OWN)
        .filter_map(|i| tonex_extras::of_block(blk, model, i))
        .map(|e| (e, e.plays(saved[usize::from(e.idx)])))
        .filter(|&(e, saved)| saved != e.plays(live[usize::from(e.idx)]))
        .collect()
}

/// What setting `idx` of `blk`'s type of its own plays in the saved preset, when it differs from the live one.
pub fn saved_own(ctx: &egui::Context, tonex: &TonexManager, blk: usize, idx: u8) -> Option<u8> {
    let changed = changed_own(&*current(ctx)?, blk, tonex.fx[blk].model, tonex.v16_extras.fx_ext_p[blk]);
    changed.into_iter().find(|(e, _)| e.idx == idx).map(|(_, saved)| saved)
}

/// Saved per-preset Output Phase Invert state, when it differs from `live`.
pub fn saved_out_phase_inv(ctx: &egui::Context, live: bool) -> Option<bool> {
    let saved = current(ctx)?.v16_extras?.out_phase_inv();
    (saved != live).then_some(saved)
}

/// Saved v1.4.4 Envelope / Level Trigger config, when it differs from `live`.
pub fn saved_env_trig(
    ctx: &egui::Context,
    live: &pod_midi::tonex::TonexEnvTrigCfg,
) -> Option<pod_midi::tonex::TonexEnvTrigCfg> {
    let saved = current(ctx)?.v16_extras?.env_trig;
    (saved != *live).then_some(saved)
}

/// Saved TONEX Pedal per-preset Stomp Mode FS A/B/C config, when it differs from `live`.
pub fn saved_pedal_fs(
    ctx: &egui::Context,
    live: &pod_midi::tonex::TonexPedalFsCfg,
) -> Option<pod_midi::tonex::TonexPedalFsCfg> {
    let saved = current(ctx)?.v16_extras?.pedal_fs.sanitized();
    (saved != live.sanitized()).then_some(saved)
}

/// Saved effective Delay Kill Dry state for block `blk`, when it differs from `live`.
pub fn saved_delay_kill_dry(
    ctx: &egui::Context,
    blk: usize,
    live_tone: &pod_midi::tonex::TonexFxToneCfg,
    live_ext_p0: u8,
    v148: bool,
) -> Option<bool> {
    let c = current(ctx)?;
    let saved_tone = c.fx_tone.as_ref().unwrap_or(live_tone);
    if !v148 {
        let saved_kd = saved_tone.dly_kill_dry();
        let live_kd = live_tone.dly_kill_dry();
        return (saved_kd != live_kd).then_some(saved_kd);
    }
    let saved_p0 = c
        .v16_extras
        .as_ref()
        .and_then(|v| v.fx_ext_p.get(blk))
        .map_or(live_ext_p0, |p| p[0]);
    let saved_kd = crate::tonex::resolve_delay_kill_dry(saved_tone, saved_p0);
    let live_kd = crate::tonex::resolve_delay_kill_dry(live_tone, live_ext_p0);
    (saved_kd != live_kd).then_some(saved_kd)
}

/// Type `model` of block `block` has settings that differ from the saved preset (whether it plays
/// now or not).
pub fn type_unsaved(ctx: &egui::Context, block: usize, model: u8) -> bool {
    let key = pod_midi::tonex::type_key(block, model);
    current(ctx).is_some_and(|c| c.types.contains(&(block as u8, key)))
}

/// "Bass (CC 15)" -> "Bass": slider labels without their technical suffix.
fn plain(label: &str) -> String {
    match label.rfind(" (") {
        Some(i) if label.ends_with(')') => label[..i].to_string(),
        _ => label.to_string(),
    }
}

/// What changed on a tile of the rig screen, by setting name; empty when nothing did.
pub fn node_changes(ctx: &egui::Context, tonex: &TonexManager, node: NodeId) -> Vec<String> {
    let Some(c) = current(ctx) else { return Vec::new() };
    let mut out = Vec::new();
    match node {
        NodeId::Input => {
            if let Some(saved) = &c.v16_extras {
                if saved.env_trig != tonex.v16_extras.env_trig {
                    out.push("Level Trigger".to_string());
                }
            }
        }
        NodeId::Block(b) if b < FX_NUM_BLOCKS => {
            if let Some(saved) = c.fx[b] {
                let live = tonex.fx[b];
                if saved.enabled != live.enabled {
                    out.push("On/Off".to_string());
                }
                if saved.model != live.model {
                    out.push("Type".to_string());
                }
                // A Time / Rate that follows the tempo in both copies moves with the BPM: not an edit.
                let synced = c.synced[b];
                for i in 0..4 {
                    if saved.p[i] != live.p[i] && !(synced && i == 0) {
                        let name = knob_menu::setting_name(ctx, b, i).map(|l| plain(&l)).unwrap_or_else(|| format!("Setting {}", i + 1));
                        out.push(name);
                    }
                }
            }
            if c.moved[b] {
                out.push("Position".to_string());
            }
            if (b == FX_CAB1 && c.cab_mics[0]) || (b == FX_CAB2 && c.cab_mics[1]) {
                out.push("Mic setup".to_string());
            }
            if (b == FX_NAM1 && c.nam_cal[0]) || (b == FX_NAM2 && c.nam_cal[1]) {
                out.push("Calibration".to_string());
            }
            let eff = fx_effective_block(b, tonex.fx[b].model);
            if c.eq_ext[b] && eff == FX_EQ {
                out.push("EQ bands".to_string());
            }
            if c.eq_cut_ext[b] && b != FX_EQ && eff == FX_EQ {
                out.push("EQ cuts".to_string());
            }
            if let Some(saved) = &c.fx_tone {
                if eff != FX_EQ || b == FX_EQ {
                    out.extend(
                        crate::tonex::fx_tone_changes(eff, saved, &tonex.fx_tone)
                            .into_iter()
                            .filter(|&name| eff != pod_midi::tonex::FX_DELAY || name != "Kill Dry")
                            .map(String::from),
                    );
                }
            }
            if eff == pod_midi::tonex::FX_DELAY {
                let saved_tone = c.fx_tone.as_ref().unwrap_or(&tonex.fx_tone);
                if tonex.supports_v148() {
                    let live_p0 = tonex.v16_extras.fx_ext_p[b][0];
                    let saved_p0 = c.v16_extras.as_ref().map_or(live_p0, |v| v.fx_ext_p[b][0]);
                    if crate::tonex::resolve_delay_kill_dry(saved_tone, saved_p0)
                        != crate::tonex::resolve_delay_kill_dry(&tonex.fx_tone, live_p0)
                    {
                        out.push("Kill Dry".to_string());
                    } else if saved_p0 != live_p0 {
                        out.push("Kill Dry mode".to_string());
                    }
                } else if saved_tone.dly_kill_dry() != tonex.fx_tone.dly_kill_dry() {
                    out.push("Kill Dry".to_string());
                }
            }
            if c.mtap[b] {
                out.push("Taps".to_string());
            }
            if c.dyneq[b] && eff == FX_DYNEQ && pod_midi::tonex::fx_sub_model(b, tonex.fx[b].model) == pod_midi::tonex::FXEXT_DYNEQ {
                out.push("Dynamic EQ".to_string());
            }
            if c.tempo[b].is_some() {
                out.push("Tempo Sync".to_string());
            }
            if let Some(saved) = &c.v16_extras {
                if crate::tonex::norm_fx_out_vol(saved.fx_out_vol[b])
                    != crate::tonex::norm_fx_out_vol(tonex.v16_extras.fx_out_vol[b])
                {
                    out.push("Output Level".to_string());
                }
            }
            let own = changed_own(&c, b, tonex.fx[b].model, tonex.v16_extras.fx_ext_p[b]);
            out.extend(own.into_iter().map(|(e, _)| e.name.to_string()));
        }
        NodeId::Output => {
            if c.volume.is_some() {
                out.push("Master volume".to_string());
            }
            if c.color_idx.is_some() {
                out.push("LED Color".to_string());
            }
            if c.route_mode.is_some() {
                out.push("Routing".to_string());
            }
            if let Some(saved) = &c.v16_extras {
                if saved.out_phase_inv() != tonex.v16_extras.out_phase_inv() {
                    out.push("Output phase".to_string());
                }
            }
        }
        NodeId::Split => {
            if let Some(s) = c.split {
                let l = &tonex.split;
                for (changed, name) in [(s.enabled != l.enabled, "Split on/off"), (s.split_type != l.split_type, "Split type"), (s.xover_cc != l.xover_cc, "Crossover")] {
                    if changed {
                        out.push(name.to_string());
                    }
                }
            }
        }
        NodeId::Merge => {
            if let Some(s) = c.split {
                let l = &tonex.split;
                for (changed, name) in [
                    (s.level_a != l.level_a, "Level A"),
                    (s.level_b != l.level_b, "Level B"),
                    (s.pan_a != l.pan_a, "Pan A"),
                    (s.pan_b != l.pan_b, "Pan B"),
                    (s.blend_cc != l.blend_cc, "Blend"),
                    (s.flags != l.flags, "Merge options"),
                ] {
                    if changed {
                        out.push(name.to_string());
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// The pedal-knob assignments differ from the saved preset.
pub fn knobs_changed(ctx: &egui::Context) -> bool {
    current(ctx).is_some_and(|c| c.knobs)
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn slider_labels_lose_their_cc_suffix() {
        assert_eq!(plain("Bass (CC 15)"), "Bass");
        assert_eq!(plain("Mix"), "Mix");
        assert_eq!(plain("Time (ms)"), "Time");
    }
}
