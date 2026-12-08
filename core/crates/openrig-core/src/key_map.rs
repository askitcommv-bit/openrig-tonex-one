//! Generic keyboard shortcut map usable by any OpenRig hardware module.
//!
//! Hardware modules supply their own serializable `Target` type (implementing `KeyTarget`)
//! while `openrig-core` handles learning, JSON persistence, egui context publishing, and
//! non-typing key dispatch.

use eframe::egui::{self, Key, Modifiers};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::press::{Press, PressTimer, Timed};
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
    /// When it runs ([`Press`]): on the press (default), on a tap, or on a 0.6 s hold. A key can
    /// carry a tap and a hold, e.g. tap = tap tempo, hold = tuner.
    #[serde(default, skip_serializing_if = "Press::is_any")]
    pub press: Press,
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
        self.mapping_of(target).map(|m| &m.binding)
    }

    pub fn mapping_of(&self, target: &T) -> Option<&KeyMapping<T>> {
        self.mappings.iter().find(|m| &m.target == target)
    }

    /// The key's label with its press, e.g. "T", "T tap", "T hold".
    pub fn label_of(&self, target: &T) -> Option<String> {
        self.mapping_of(target).map(|m| format!("{}{}", m.binding.label(), m.press.suffix()))
    }

    /// The target `binding` runs on the press (or, with only tap / hold mappings, the first of them).
    pub fn target_of(&self, binding: &KeyBinding) -> Option<&T> {
        let on = |p: fn(&Press) -> bool| self.mappings.iter().find(|m| &m.binding == binding && p(&m.press));
        on(Press::is_any).or_else(|| on(|_| true)).map(|m| &m.target)
    }

    /// The targets `binding` runs at `press`.
    pub fn targets_at<'a>(&'a self, binding: &'a KeyBinding, press: Press) -> impl Iterator<Item = &'a T> + 'a {
        self.mappings.iter().filter(move |m| &m.binding == binding && m.press == press).map(|m| &m.target)
    }

    fn is_timed(&self, binding: &KeyBinding) -> bool {
        self.mappings.iter().any(|m| &m.binding == binding && !m.press.is_any())
    }

    /// Maps `binding` to `target` at `press`: `target` moves here from any other key. A key does
    /// one thing on the press, or a tap and a hold: an on-press mapping replaces what the key did,
    /// a tap or a hold replaces only the same half and turns an on-press mapping on the key into the
    /// other half (so pressing the key never runs both).
    fn put(&mut self, binding: KeyBinding, target: T, press: Press) {
        self.mappings.retain(|m| m.target != target);
        if press.is_any() {
            self.mappings.retain(|m| m.binding != binding);
        } else {
            self.mappings.retain(|m| m.binding != binding || m.press != press);
            for m in self.mappings.iter_mut().filter(|m| m.binding == binding && m.press.is_any()) {
                m.press = press.partner();
            }
        }
        self.mappings.push(KeyMapping { binding, target, press });
    }
}

/// Result of polling keyboard input for one frame.
pub struct KeyPollOutcome<T> {
    /// True if any key press was consumed (learning capture or mapped shortcut).
    pub consumed: bool,
    /// Targets triggered during this frame, in press order (taps on their release, holds after 0.6 s).
    pub triggered: Vec<T>,
    /// Optional status notice produced by finishing/cancelling learn mode.
    pub notice: Option<String>,
}

impl<T> KeyPollOutcome<T> {
    fn none() -> Self {
        KeyPollOutcome { consumed: false, triggered: Vec::new(), notice: None }
    }
}

/// Generic persistent keyboard shortcut manager.
pub struct KeyMap<T> {
    path: PathBuf,
    ctx_key: &'static str,
    data: KeyMapData<T>,
    learning: Option<(T, Press)>,
    timer: PressTimer<KeyBinding>,
}

impl<T> KeyMap<T>
where
    T: Clone + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    pub fn load(path: PathBuf, ctx_key: &'static str) -> Self {
        // An unreadable file is set aside (store::take_set_aside lists it), never saved over.
        let mut data = store::read_json_or_set_aside::<KeyMapData<T>>(&path).ok().flatten().unwrap_or_default();
        // Bindings saved under another name egui knows ("ArrowRight", "Esc", "Return") are stored
        // by egui's own name ("Right", "Escape", "Enter"), which is what a key press produces.
        for m in &mut data.mappings {
            if let Some(k) = Key::from_name(&m.binding.key) {
                m.binding.key = k.name().to_string();
            }
        }
        Self {
            path,
            ctx_key,
            data,
            learning: None,
            timer: PressTimer::default(),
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

    /// Returns the formatted key label currently bound to `target`, if any ("T", "T hold").
    pub fn label_for(ctx: &egui::Context, ctx_key: &'static str, target: &T) -> Option<String> {
        Self::current(ctx, ctx_key).and_then(|km| km.label_of(target))
    }

    pub fn data(&self) -> &KeyMapData<T> {
        &self.data
    }

    pub fn learning(&self) -> Option<&T> {
        self.learning.as_ref().map(|(t, _)| t)
    }

    /// The press the key being learned will run on.
    pub fn learning_press(&self) -> Option<Press> {
        self.learning.as_ref().map(|(_, p)| *p)
    }

    pub fn start_learn(&mut self, target: T) {
        self.start_learn_press(target, Press::Any);
    }

    /// Learns a key for `target` at `press` (e.g. "Map key (hold)…").
    pub fn start_learn_press(&mut self, target: T, press: Press) {
        self.learning = Some((target, press));
    }

    pub fn cancel_learn(&mut self) {
        self.learning = None;
    }

    pub fn assign(&mut self, binding: KeyBinding, target: T) {
        self.assign_press(binding, target, Press::Any);
    }

    /// Maps `binding` to `target` at `press` (see [`KeyMapData`]: a key carries one on-press
    /// function, or a tap and a hold).
    pub fn assign_press(&mut self, binding: KeyBinding, target: T, press: Press) {
        self.data.put(binding, target, press);
        self.timer.clear();
        self.save();
    }

    pub fn forget_target(&mut self, target: &T) {
        let before = self.data.mappings.len();
        self.data.mappings.retain(|m| &m.target != target);
        if self.data.mappings.len() != before {
            self.timer.clear();
            self.save();
        }
    }

    pub fn clear(&mut self) {
        if !self.data.mappings.is_empty() {
            self.data.mappings.clear();
            self.timer.clear();
            self.save();
        }
    }

    /// Processes this frame's keys: learn capture, mapped shortcuts on the press, taps on their
    /// release and holds once a key has been down 0.6 s (the UI is woken for it).
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        typing: bool,
        target_label: impl Fn(&T) -> String,
    ) -> KeyPollOutcome<T> {
        let (events, focused): (Vec<(Key, Modifiers, bool)>, bool) = ctx.input(|i| {
            let ev = i
                .events
                .iter()
                .filter_map(|ev| match ev {
                    egui::Event::Key { key, pressed, repeat: false, modifiers, .. } => Some((*key, *modifiers, *pressed)),
                    _ => None,
                })
                .collect();
            (ev, i.focused)
        });
        if !focused {
            self.timer.clear(); // a key let go in another window never sends its release here
        }
        let now = Instant::now();
        let mut out = self.handle_keys(&events, typing, now, &target_label);
        for t in self.timer.tick(now) {
            if let Timed::Hold(b) = t {
                out.triggered.extend(self.data.targets_at(&b, Press::Hold).cloned());
            }
        }
        if let Some(due) = self.timer.next_deadline() {
            ctx.request_repaint_after(due.saturating_duration_since(now));
        }
        out
    }

    fn handle_keys(&mut self, events: &[(Key, Modifiers, bool)], typing: bool, now: Instant, target_label: &impl Fn(&T) -> String) -> KeyPollOutcome<T> {
        let presses: Vec<(Key, Modifiers)> = events.iter().filter(|e| e.2).map(|e| (e.0, e.1)).collect();
        if let Some((target, press)) = self.learning.clone() {
            let Some(&(key, mods)) = presses.first() else { return KeyPollOutcome::none() };
            self.learning = None;
            let notice = if key == Key::Escape {
                Some("Key mapping cancelled".into())
            } else {
                let binding = KeyBinding::from_egui(key, mods);
                let mut msg = format!("Mapped key [{}{}] -> {}", binding.label(), press.suffix(), target_label(&target));
                self.assign_press(binding.clone(), target.clone(), press);
                if let Some(other) = self.data.targets_at(&binding, press.partner()).find(|t| **t != target) {
                    if !press.is_any() {
                        msg.push_str(&format!(" · {} = {}", press.partner().label().trim_end_matches(" (0.6 s)"), target_label(other)));
                    }
                }
                Some(msg)
            };
            return KeyPollOutcome { consumed: true, triggered: Vec::new(), notice };
        }
        if typing || self.data.mappings.is_empty() {
            return KeyPollOutcome::none();
        }
        let mut out = KeyPollOutcome::none();
        for &(key, mods, pressed) in events {
            if pressed {
                let binding = KeyBinding::from_egui(key, mods);
                let before = out.triggered.len();
                out.triggered.extend(self.data.targets_at(&binding, Press::Any).cloned());
                if self.data.is_timed(&binding) {
                    self.timer.press(binding, now);
                    out.consumed = true;
                }
                out.consumed |= out.triggered.len() > before;
            } else {
                // The key's release, whatever modifiers are still down by then.
                let name = key.name();
                let timed: Vec<KeyBinding> =
                    self.data.mappings.iter().filter(|m| m.binding.key == name && !m.press.is_any()).map(|m| m.binding.clone()).collect();
                for b in timed {
                    if let Some(Timed::Tap(b)) = self.timer.release(&b, now) {
                        out.triggered.extend(self.data.targets_at(&b, Press::Tap).cloned());
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_can_tap_one_thing_and_hold_another() {
        let mut d = KeyMapData::<&str>::default();
        let t = KeyBinding::from_egui(Key::T, Modifiers::NONE);
        d.put(t.clone(), "tap tempo", Press::Any);
        d.put(t.clone(), "tuner", Press::Hold);
        assert_eq!(d.mapping_of(&"tap tempo").unwrap().press, Press::Tap, "the key's press mapping became its tap");
        assert_eq!(d.label_of(&"tuner").as_deref(), Some("T hold"));
        assert_eq!(d.label_of(&"tap tempo").as_deref(), Some("T tap"));
        d.put(t.clone(), "bypass", Press::Hold);
        assert!(d.mapping_of(&"tuner").is_none(), "a new hold replaces the key's hold");
        assert_eq!(d.targets_at(&t, Press::Tap).count(), 1, "and leaves the tap");
        d.put(t.clone(), "save", Press::Any);
        assert_eq!(d.mappings.len(), 1, "an on-press mapping takes the whole key");
        d.put(KeyBinding::from_egui(Key::Y, Modifiers::NONE), "save", Press::Hold);
        assert!(d.targets_at(&t, Press::Any).next().is_none(), "a function lives on one key");
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"press\":\"Hold\""));
        let old: KeyMapData<String> = serde_json::from_str(r#"{"mappings":[{"binding":{"key":"A"},"target":"x"}]}"#).unwrap();
        assert_eq!(old.mappings[0].press, Press::Any, "older files run on the press");
    }

    #[test]
    fn keys_tap_on_release_and_hold_after_the_hold_time() {
        let dir = std::env::temp_dir().join(format!("openrig-keymap-tap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut map: KeyMap<String> = KeyMap::load(dir.join("k.json"), "test_keymap_tap");
        let t = KeyBinding::from_egui(Key::T, Modifiers::NONE);
        map.assign_press(t.clone(), "tap".into(), Press::Tap);
        map.assign_press(t.clone(), "hold".into(), Press::Hold);
        map.assign(KeyBinding::from_egui(Key::B, Modifiers::NONE), "bypass".into());
        let t0 = Instant::now();
        let lbl = |s: &String| s.clone();
        let down = [(Key::T, Modifiers::NONE, true), (Key::B, Modifiers::NONE, true)];
        let out = map.handle_keys(&down, false, t0, &lbl);
        assert_eq!(out.triggered, vec!["bypass".to_string()], "only the on-press key runs at once");
        assert!(out.consumed);
        // Shift pressed meanwhile: the release still belongs to T
        let up = [(Key::T, Modifiers::SHIFT, false)];
        let out = map.handle_keys(&up, false, t0 + std::time::Duration::from_millis(150), &lbl);
        assert_eq!(out.triggered, vec!["tap".to_string()]);
        map.handle_keys(&down[..1], false, t0, &lbl);
        let held = map.timer.tick(t0 + crate::press::HOLD);
        assert_eq!(held.len(), 1);
        let out = map.handle_keys(&up, false, t0 + crate::press::HOLD * 2, &lbl);
        assert!(out.triggered.is_empty(), "no tap after a hold");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bindings_saved_under_other_key_names_still_fire() {
        let dir = std::env::temp_dir().join(format!("openrig-keymap-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("key_map.json");
        let json = r#"{"mappings":[{"binding":{"key":"ArrowRight","ctrl":false,"alt":false,"shift":false},"target":"next"},
                                    {"binding":{"key":"Esc","ctrl":false,"alt":false,"shift":false},"target":"stop"}]}"#;
        std::fs::write(&path, json).unwrap();
        let map: KeyMap<String> = KeyMap::load(path, "test_keymap");
        let pressed = |k| map.data().target_of(&KeyBinding::from_egui(k, Modifiers::NONE)).cloned();
        assert_eq!(pressed(Key::ArrowRight).as_deref(), Some("next"));
        assert_eq!(pressed(Key::Escape).as_deref(), Some("stop"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
