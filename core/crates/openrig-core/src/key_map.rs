//! Generic keyboard shortcut map usable by any OpenRig hardware module.
//!
//! Hardware modules supply their own serializable `Target` type (implementing `KeyTarget`)
//! while `openrig-core` handles learning, JSON persistence, egui context publishing, and
//! non-typing key dispatch.

use eframe::egui::{self, Key, Modifiers};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

use crate::store;

/// A keyboard shortcut binding (`A`, `1`, `Space`, `F1`, `Shift+A`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyBinding {
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}

impl KeyBinding {
    pub fn from_egui(key: Key, mods: Modifiers) -> Self {
        Self {
            key: key.name().to_string(),
            ctrl: mods.ctrl || mods.command,
            alt: mods.alt,
            shift: mods.shift,
        }
    }

    /// Shown the way the platform writes shortcuts: `Ctrl+Shift+S` on Windows, `⇧⌘S` on macOS.
    pub fn label(&self) -> String {
        let nice = self.key.strip_prefix("Num").unwrap_or(&self.key);
        let mut s = String::new();
        if cfg!(target_os = "macos") {
            for (on, glyph) in [(self.alt, "⌥"), (self.shift, "⇧"), (self.ctrl, "⌘")] {
                if on {
                    s.push_str(glyph);
                }
            }
        } else {
            for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
                if on {
                    s.push_str(name);
                }
            }
        }
        s.push_str(nice);
        s
    }
}

/// A Command/Ctrl shortcut as this platform writes it (`Ctrl+S` / `⌘S`), for hints in the UI.
pub fn command_shortcut_label(key: &str) -> String {
    KeyBinding { key: key.to_string(), ctrl: true, alt: false, shift: false }.label()
}

/// One persisted binding -> hardware target pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyMapping<T> {
    pub binding: KeyBinding,
    pub target: T,
}

/// Persisted collection of keyboard mappings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyMapData<T> {
    pub mappings: Vec<KeyMapping<T>>,
}

impl<T> Default for KeyMapData<T> {
    fn default() -> Self {
        Self {
            mappings: Vec::new(),
        }
    }
}

impl<T: PartialEq> KeyMapData<T> {
    pub fn binding_of(&self, target: &T) -> Option<&KeyBinding> {
        self.mappings
            .iter()
            .find(|m| &m.target == target)
            .map(|m| &m.binding)
    }

    pub fn target_of(&self, binding: &KeyBinding) -> Option<&T> {
        self.mappings
            .iter()
            .find(|m| &m.binding == binding)
            .map(|m| &m.target)
    }
}

/// Result of polling keyboard input for one frame.
pub struct KeyPollOutcome<T> {
    /// True if any key press was consumed (learning capture or mapped shortcut).
    pub consumed: bool,
    /// Targets triggered during this frame, in press order.
    pub triggered: Vec<T>,
    /// Optional status notice produced by finishing/cancelling learn mode.
    pub notice: Option<String>,
}

/// Generic persistent keyboard shortcut manager.
pub struct KeyMap<T> {
    path: PathBuf,
    ctx_key: &'static str,
    data: KeyMapData<T>,
    learning: Option<T>,
}

impl<T> KeyMap<T>
where
    T: Clone + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    pub fn load(path: PathBuf, ctx_key: &'static str) -> Self {
        let data = store::read_text(&path)
            .and_then(|t| serde_json::from_str::<KeyMapData<T>>(&t).ok())
            .unwrap_or_default();
        Self {
            path,
            ctx_key,
            data,
            learning: None,
        }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.data) {
            let _ = store::write_atomic(&self.path, json.as_bytes());
        }
    }

    /// Publishes an `Arc<KeyMapData<T>>` snapshot into `ctx` temp storage so any view can read labels.
    pub fn publish(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new(self.ctx_key), Arc::new(self.data.clone()));
        });
    }

    /// Reads the last published snapshot from `ctx`.
    pub fn current(ctx: &egui::Context, ctx_key: &'static str) -> Option<Arc<KeyMapData<T>>> {
        ctx.data(|d| d.get_temp::<Arc<KeyMapData<T>>>(egui::Id::new(ctx_key)))
    }

    /// Returns the formatted key label currently bound to `target`, if any.
    pub fn label_for(ctx: &egui::Context, ctx_key: &'static str, target: &T) -> Option<String> {
        Self::current(ctx, ctx_key).and_then(|km| km.binding_of(target).map(KeyBinding::label))
    }

    pub fn data(&self) -> &KeyMapData<T> {
        &self.data
    }

    pub fn learning(&self) -> Option<&T> {
        self.learning.as_ref()
    }

    pub fn start_learn(&mut self, target: T) {
        self.learning = Some(target);
    }

    pub fn cancel_learn(&mut self) {
        self.learning = None;
    }

    pub fn assign(&mut self, binding: KeyBinding, target: T) {
        self.data
            .mappings
            .retain(|m| m.binding != binding && m.target != target);
        self.data.mappings.push(KeyMapping { binding, target });
        self.save();
    }

    pub fn forget_target(&mut self, target: &T) {
        let before = self.data.mappings.len();
        self.data.mappings.retain(|m| &m.target != target);
        if self.data.mappings.len() != before {
            self.save();
        }
    }

    pub fn clear(&mut self) {
        if !self.data.mappings.is_empty() {
            self.data.mappings.clear();
            self.save();
        }
    }

    /// Processes keyboard presses for this frame, handling learn capture and triggering mapped targets.
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        typing: bool,
        target_label: impl Fn(&T) -> String,
    ) -> KeyPollOutcome<T> {
        let key_events: Vec<(Key, Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|ev| match ev {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        if key_events.is_empty() {
            return KeyPollOutcome {
                consumed: false,
                triggered: Vec::new(),
                notice: None,
            };
        }

        if let Some(target) = self.learning.clone() {
            let (key, mods) = key_events[0];
            self.learning = None;
            let notice = if key == Key::Escape {
                Some("Key mapping cancelled".into())
            } else {
                let binding = KeyBinding::from_egui(key, mods);
                let msg = format!(
                    "Mapped key [{}] -> {}",
                    binding.label(),
                    target_label(&target)
                );
                self.assign(binding, target);
                Some(msg)
            };
            return KeyPollOutcome {
                consumed: true,
                triggered: Vec::new(),
                notice,
            };
        }

        if typing || self.data.mappings.is_empty() {
            return KeyPollOutcome {
                consumed: false,
                triggered: Vec::new(),
                notice: None,
            };
        }

        let mut triggered = Vec::new();
        for (key, mods) in key_events {
            let binding = KeyBinding::from_egui(key, mods);
            if let Some(target) = self.data.target_of(&binding) {
                triggered.push(target.clone());
            }
        }
        KeyPollOutcome {
            consumed: !triggered.is_empty(),
            triggered,
            notice: None,
        }
    }
}
