//! Shared persistence and UI helpers for host MIDI controller port selection (`#37`), stored in
//! `<data_dir>/midi/controller_selection.json` so v1 and unified OpenRig apps share the exact
//! same user choices across restarts.

use std::path::Path;

use eframe::egui::{self, RichText};

use crate::{store, theme};

pub const CONTROLLER_SELECTION_FILE: &str = "controller_selection.json";

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ControllerSelection {
    #[serde(default)]
    pub ignored_ports: Vec<String>,
    #[serde(default)]
    pub preferred_wired_port: Option<String>,
}

/// One wired MIDI input port option for [`show_wired_port_picker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WiredPortOption<'a> {
    pub name: &'a str,
    pub active: bool,
    pub ignored: bool,
}

/// Loads both ignored MIDI ports and the preferred wired controller port from
/// `<midi_dir>/controller_selection.json`.
pub fn load_selection(midi_dir: &Path) -> ControllerSelection {
    let path = midi_dir.join(CONTROLLER_SELECTION_FILE);
    let Ok(text) = std::fs::read_to_string(path) else {
        return ControllerSelection::default();
    };
    let mut sel = serde_json::from_str::<ControllerSelection>(&text).unwrap_or_default();
    sel.preferred_wired_port = sel
        .preferred_wired_port
        .take()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    sel
}

/// Saves ignored MIDI ports and the preferred wired controller port atomically.
pub fn save_selection(midi_dir: &Path, selection: &ControllerSelection) {
    let _ = std::fs::create_dir_all(midi_dir);
    let path = midi_dir.join(CONTROLLER_SELECTION_FILE);
    if let Ok(json) = serde_json::to_string_pretty(selection) {
        let _ = store::write_atomic(&path, json.as_bytes());
    }
}

/// Loads the list of MIDI input port names the user chose to ignore.
pub fn load_ignored_ports(midi_dir: &Path) -> Vec<String> {
    load_selection(midi_dir).ignored_ports
}

/// Saves the list of ignored MIDI input port names atomically (preserving the preferred wired pick).
pub fn save_ignored_ports(midi_dir: &Path, ignored_ports: &[String]) {
    let mut sel = load_selection(midi_dir);
    sel.ignored_ports = ignored_ports.to_vec();
    save_selection(midi_dir, &sel);
}

/// Adds or removes `port_name` from `ignored_ports`. Returns `true` if the list changed.
pub fn set_ignored(ignored_ports: &mut Vec<String>, port_name: &str, ignored: bool) -> bool {
    if ignored {
        if ignored_ports.iter().any(|p| p == port_name) {
            return false;
        }
        ignored_ports.push(port_name.to_string());
        true
    } else if let Some(pos) = ignored_ports.iter().position(|p| p == port_name) {
        ignored_ports.remove(pos);
        true
    } else {
        false
    }
}

/// Draws a compact, touch-friendly wired MIDI input selector (`Auto` or a specific port).
/// Returns `Some(None)` when the user selects `Auto`, or `Some(Some(port_name))` when a port is
/// picked.
pub fn show_wired_port_picker(
    ui: &mut egui::Ui,
    max_w: f32,
    ports: &[WiredPortOption<'_>],
    preferred: Option<&str>,
) -> Option<Option<String>> {
    if ports.is_empty() && preferred.is_none() {
        return None;
    }
    let mut changed: Option<Option<String>> = None;
    let selected_label = match preferred {
        Some(p) if ports.iter().any(|o| o.name == p) => p.to_string(),
        Some(p) => format!("{p} (unplugged)"),
        None => "Auto (APC first, else first connected)".to_string(),
    };
    ui.horizontal(|ui| {
        ui.set_max_width(max_w);
        ui.label(RichText::new("Wired MIDI input:").size(11.5).strong().color(theme::MUTED));
        let combo_w = (max_w - 118.0).clamp(110.0, 290.0);
        let has_unplugged = preferred.is_some_and(|p| !ports.iter().any(|o| o.name == p));
        crate::widgets::dynamic_combo_box(ui, "openrig_wired_midi_input_pick", (ports.len(), has_unplugged))
            .width(combo_w)
            .truncate()
            .selected_text(RichText::new(&selected_label).size(12.0).color(theme::TEXT))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(preferred.is_none(), "Auto (APC first, else first connected)")
                    .clicked()
                    && preferred.is_some()
                {
                    changed = Some(None);
                }
                for p in ports {
                    let suffix = if p.active {
                        " [Active]"
                    } else if p.ignored {
                        " [Ignored]"
                    } else {
                        ""
                    };
                    let row_lbl = format!("{}{}", p.name, suffix);
                    if ui
                        .selectable_label(preferred == Some(p.name), row_lbl)
                        .clicked()
                        && preferred != Some(p.name)
                    {
                        changed = Some(Some(p.name.to_string()));
                    }
                }
                if let Some(p) = preferred {
                    if !ports.iter().any(|o| o.name == p)
                        && ui
                            .selectable_label(true, format!("{p} (unplugged)"))
                            .clicked()
                    {
                        changed = Some(None);
                    }
                }
            });
    })
    .response
    .on_hover_text("Choose which wired MIDI controller OpenRig listens to when audio interfaces or multiple controllers appear");
    ui.add_space(4.0);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_round_trips_and_save_ignored_preserves_preferred_port() {
        let dir = std::env::temp_dir().join(format!("openrig_midi_sel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sel = ControllerSelection {
            ignored_ports: vec!["MOTU M2 MIDI".into()],
            preferred_wired_port: Some("Launchkey Mini MK3".into()),
        };
        save_selection(&dir, &sel);
        save_ignored_ports(&dir, &["MOTU M2 MIDI".into(), "LoopBe".into()]);
        let loaded = load_selection(&dir);
        assert_eq!(loaded.ignored_ports, vec!["MOTU M2 MIDI", "LoopBe"]);
        assert_eq!(
            loaded.preferred_wired_port.as_deref(),
            Some("Launchkey Mini MK3")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
