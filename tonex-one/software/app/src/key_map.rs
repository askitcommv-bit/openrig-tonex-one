//! ToneX One keyboard shortcut adapter built on `openrig_core::KeyMap`.

use crate::intent::Intent;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui;
use openrig_core::key_map::{KeyMap as CoreKeyMap, KeyMapData};
use pod_midi::map::Target;
use pod_midi::tonex::{CC_STOMP_MODE, CC_TRAILS, CC_TUNER};
use std::sync::Arc;

const CTX_KEY: &str = "tonex_one_key_map_data";

pub fn current(ctx: &egui::Context) -> Option<Arc<KeyMapData<Target>>> {
    CoreKeyMap::<Target>::current(ctx, CTX_KEY)
}

pub fn label_for(ctx: &egui::Context, target: &Target) -> Option<String> {
    CoreKeyMap::<Target>::label_for(ctx, CTX_KEY, target)
}

pub struct KeyMap {
    inner: CoreKeyMap<Target>,
}

impl KeyMap {
    pub fn load() -> Self {
        let path = pod_store::data_dir().join("key_mappings.json");
        Self {
            inner: CoreKeyMap::load(path, CTX_KEY),
        }
    }

    pub fn publish(&self, ctx: &egui::Context) {
        self.inner.publish(ctx);
    }

    pub fn learning(&self) -> Option<&Target> {
        self.inner.learning()
    }

    pub fn start_learn(&mut self, target: Target) {
        self.inner.start_learn(target);
    }

    pub fn cancel_learn(&mut self) {
        self.inner.cancel_learn();
    }

    pub fn forget_target(&mut self, target: &Target) {
        self.inner.forget_target(target);
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    pub fn handle_input(
        &mut self,
        ctx: &egui::Context,
        tonex: &TonexManager,
        typing: bool,
        out: &mut Vec<Intent>,
        notice: &mut Option<String>,
    ) -> bool {
        let outcome = self.inner.poll(ctx, typing, Target::label);
        if let Some(msg) = outcome.notice {
            *notice = Some(msg);
        }
        for target in &outcome.triggered {
            dispatch_target(target, tonex, out);
        }
        outcome.consumed
    }
}

fn dispatch_target(target: &Target, tonex: &TonexManager, out: &mut Vec<Intent>) {
    match target {
        Target::TonexPreset { slot } => out.push(Intent::Tonex(TonexIntent::SelectSlot(*slot))),
        Target::TonexBypass => out.push(Intent::Tonex(TonexIntent::ToggleBypass)),
        Target::TonexTuner => {
            let val = if tonex.tuner_active { 0 } else { 127 };
            out.push(Intent::Tonex(TonexIntent::SetCc {
                cc: CC_TUNER,
                value: val,
            }));
        }
        Target::TonexTrails => {
            let val = if tonex.trails_enabled { 0 } else { 127 };
            out.push(Intent::Tonex(TonexIntent::SetCc {
                cc: CC_TRAILS,
                value: val,
            }));
        }
        Target::TonexToggleBlock { block } => {
            if *block < tonex.fx.len() {
                out.push(Intent::Tonex(TonexIntent::SetFxEnable {
                    block: *block,
                    enabled: !tonex.fx[*block].enabled,
                }));
            }
        }
        Target::TonexSave => out.push(Intent::Tonex(TonexIntent::SaveSlot(tonex.active_slot))),
        Target::TonexStompMode { mode } => {
            let val = match mode {
                0 => 0,
                1 => 64,
                _ => 127,
            };
            out.push(Intent::Tonex(TonexIntent::SetCc {
                cc: CC_STOMP_MODE,
                value: val,
            }));
        }
        Target::TonexAbCompare => out.push(Intent::Tonex(TonexIntent::ToggleAbCompare)),
        Target::TonexTapTempo => out.push(Intent::Tonex(TonexIntent::TapTempo)),
        Target::TonexSplitToggle => {
            let mut sp = tonex.split;
            sp.enabled = !sp.enabled;
            out.push(Intent::Tonex(TonexIntent::SetSplitCfg(sp)));
        }
        Target::TonexDiRec => out.push(Intent::Tonex(TonexIntent::DiLoopToggleRecord)),
        Target::TonexDiPlay => out.push(Intent::Tonex(TonexIntent::DiLoopTogglePlay)),
        Target::TonexTogglePanel { panel } => out.push(Intent::TogglePanel(panel.clone())),
        _ => {}
    }
}
