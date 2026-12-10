//! Small layout choices the user makes with the mouse (UI zoom, where the chain / settings
//! divider sits, folded side panels), remembered between runs.
//!
//! Widgets read and write them through the egui context ([`get`] / [`update`]), so they need no
//! access to the shell; [`crate::CoreShell`] loads the file at start-up, applies the zoom, and
//! writes the file back only when something changed.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::store;

/// Smallest and largest UI zoom offered (Ctrl − / Ctrl + step by 10 %).
pub const MIN_ZOOM: f32 = 0.6;
pub const MAX_ZOOM: f32 = 2.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    /// UI zoom on top of the OS display scaling (1.0 = as Windows / macOS scale it).
    pub zoom: f32,
    /// Height of the signal-flow area as a share of the rig body, per screen id; absent = automatic.
    pub flow_split: BTreeMap<String, f32>,
    /// Side panels the user folded away, by panel id.
    pub folded_panels: BTreeMap<String, bool>,
    /// Signal flows that show only the blocks that are on ("Active Only"), by screen id.
    pub flow_active_only: BTreeMap<String, bool>,
    /// What the EQ panel shows live behind its curve and faders.
    pub eq_spectrum: crate::views::eq_spectrum::SpectrumShow,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            flow_split: BTreeMap::new(),
            folded_panels: BTreeMap::new(),
            flow_active_only: BTreeMap::new(),
            eq_spectrum: Default::default(),
        }
    }
}

impl UiPrefs {
    pub fn load(path: &Path) -> Self {
        let mut p: UiPrefs = store::read_text(path).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        p.zoom = clamp_zoom(p.zoom);
        p.flow_split.retain(|_, f| f.is_finite() && (0.05..=0.95).contains(f));
        p
    }

    pub fn save(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = store::write_atomic(path, json.as_bytes());
        }
    }
}

pub fn clamp_zoom(z: f32) -> f32 {
    if z.is_finite() {
        z.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

fn id() -> egui::Id {
    egui::Id::new("openrig_ui_prefs")
}

/// The current preferences (defaults until the shell has loaded them).
pub fn get(ctx: &egui::Context) -> UiPrefs {
    ctx.data(|d| d.get_temp::<UiPrefs>(id())).unwrap_or_default()
}

/// Changes the preferences; the shell saves them on its next frame.
pub fn update<R>(ctx: &egui::Context, f: impl FnOnce(&mut UiPrefs) -> R) -> R {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default::<UiPrefs>(id())))
}

pub(crate) fn install(ctx: &egui::Context, prefs: UiPrefs) {
    ctx.set_zoom_factor(prefs.zoom);
    ctx.data_mut(|d| d.insert_temp(id(), prefs));
}

/// Sets the UI zoom (clamped) and remembers it.
pub fn set_zoom(ctx: &egui::Context, zoom: f32) {
    let z = (clamp_zoom(zoom) * 10.0).round() / 10.0;
    ctx.set_zoom_factor(z);
    update(ctx, |p| p.zoom = z);
}

pub fn panel_folded(ctx: &egui::Context, panel: &str) -> bool {
    get(ctx).folded_panels.get(panel).copied().unwrap_or(false)
}

pub fn set_panel_folded(ctx: &egui::Context, panel: &str, folded: bool) {
    update(ctx, |p| {
        if folded {
            p.folded_panels.insert(panel.to_string(), true);
        } else {
            p.folded_panels.remove(panel);
        }
    });
}

/// True when the signal flow of screen `flow` shows only the blocks that are on.
pub fn flow_active_only(ctx: &egui::Context, flow: &str) -> bool {
    get(ctx).flow_active_only.get(flow).copied().unwrap_or(false)
}

pub fn set_flow_active_only(ctx: &egui::Context, flow: &str, on: bool) {
    update(ctx, |p| {
        if on {
            p.flow_active_only.insert(flow.to_string(), true);
        } else {
            p.flow_active_only.remove(flow);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_repairs_bad_values() {
        let dir = std::env::temp_dir().join(format!("openrig_ui_prefs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("w.ui.json");
        let mut p = UiPrefs { zoom: 0.9, ..UiPrefs::default() };
        p.flow_split.insert("tonex".into(), 0.4);
        p.folded_panels.insert("tonex_library".into(), true);
        p.flow_active_only.insert("tonex".into(), true);
        p.save(&path);
        assert_eq!(UiPrefs::load(&path), p);

        std::fs::write(&path, r#"{"zoom": 9.0, "flow_split": {"a": 3.0, "b": 0.5}}"#).unwrap();
        let q = UiPrefs::load(&path);
        assert_eq!(q.zoom, MAX_ZOOM);
        assert_eq!(q.flow_split.len(), 1);
        assert!(UiPrefs::load(&dir.join("missing.json")) == UiPrefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
