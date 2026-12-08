//! ToneX One keyboard shortcut adapter built on `openrig_core::KeyMap`.

use crate::intent::Intent;
use crate::tonex::TonexManager;
use eframe::egui;
use openrig_core::key_map::{KeyMap as CoreKeyMap, KeyMapData};
use pod_midi::map::Target;
use pod_midi::router::{press_action, TonexAction};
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

    /// Learns a key that runs `target` when held 0.6 s; a tap on it keeps running what it did.
    pub fn start_learn_hold(&mut self, target: Target) {
        self.inner.start_learn_press(target, openrig_core::Press::Hold);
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

/// A mapped key does what a MIDI button mapped to the same function does
/// ([`pod_midi::router::press_action`]). Only Audio Freeze differs: a key has no release, so in
/// Momentary mode each press toggles the hold.
fn dispatch_target(target: &Target, tonex: &TonexManager, out: &mut Vec<Intent>) {
    let action = match target {
        Target::TonexFreezeTrigger => Some(TonexAction::FreezeTrigger(if tonex.freeze_trigger_holds() { !tonex.freeze_active } else { true })),
        t => press_action(t),
    };
    if let Some(a) = action {
        out.push(Intent::ControlAction(a));
    }
}
