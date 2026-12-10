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
use pod_midi::tonex::{fx_effective_block, CC_BASS, CC_GAIN, CC_MID, CC_TREBLE, CC_VOLUME, FX_CAB1, FX_CAB2, FX_EQ, FX_NAM1, FX_NUM_BLOCKS};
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
            let eff = fx_effective_block(b, tonex.fx[b].model);
            if c.eq_ext && eff == FX_EQ {
                out.push("EQ bands".to_string());
            }
            if let Some(saved) = &c.fx_tone {
                out.extend(crate::tonex::fx_tone_changes(eff, saved, &tonex.fx_tone).into_iter().map(String::from));
            }
            if c.mtap[b] {
                out.push("Taps".to_string());
            }
            if c.tempo[b].is_some() {
                out.push("Tempo Sync".to_string());
            }
        }
        NodeId::Output => {
            if c.volume.is_some() {
                out.push("Master volume".to_string());
            }
            if c.color_idx.is_some() {
                out.push("LED colour".to_string());
            }
            if c.route_mode.is_some() {
                out.push("Routing".to_string());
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
