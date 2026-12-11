//! This app's section of the MIDI menu (core's `mapping_pills_with_section`): which controller's
//! map the menu shows when several are connected, and core's Bluetooth controllers panel.
//!
//! It only reads the surface (`ControllersMenu`) and returns intents; the Bluetooth panel's own
//! buttons queue commands on core's Bluetooth worker. Rows wrap and stay within a phone's width.

use crate::intent::Intent;
use crate::midi_surface::ControllersMenu;
use crate::theme;
use eframe::egui::{self, RichText};

/// Draws the section. Returns `true` when it opens the standalone Bluetooth modal so the small
/// MIDI popup closes cleanly.
pub fn section(ui: &mut egui::Ui, menu: &ControllersMenu, out: &mut Vec<Intent>) -> bool {
    if !menu.entries.is_empty() {
        ui.label(RichText::new("Map shown (each controller has its own):").size(11.5).color(theme::MUTED));
        for e in &menu.entries {
            let text = RichText::new(format!("{}  ·  {}", e.name, e.detail)).size(12.0);
            let row = egui::Button::new(text).selected(e.selected).min_size(egui::vec2(ui.available_width().min(openrig_core::bluetooth_panel::PANEL_WIDTH), 0.0));
            if ui.add(row).clicked() && !e.selected {
                out.push(Intent::MidiShowController(e.shown.clone()));
            }
        }
        ui.add_space(2.0);
    }
    let label = openrig_core::bluetooth_panel::header_text(menu.bluetooth.map(|b| b.state()));
    let bt_btn = egui::Button::new(RichText::new(format!("{label}…")).size(12.0))
        .min_size(egui::vec2(ui.available_width().min(openrig_core::bluetooth_panel::PANEL_WIDTH), 0.0));
    if ui.add(bt_btn).on_hover_text("Open the Bluetooth LE MIDI controllers window").clicked() {
        out.push(Intent::OpenBluetooth);
        return true;
    }
    false
}
