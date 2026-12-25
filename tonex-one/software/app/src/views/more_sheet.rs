//! The "more" sheet of touch screens (the ⋯ in the top bar): what the desktop keeps in its top
//! and status bars but a phone or tablet has no room or no hover for. The Controllers panel, Stage
//! view, the firmware, reconnecting, updates, support & about, the interface size, and the
//! "Updates | by askit.fun" links.

use eframe::egui::{self, RichText};
use openrig_core::adaptive;
use openrig_core::layout::Layout;
use openrig_core::CoreShell;

use super::panes::Chrome;
use super::top_bar::MidiBar;
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};

#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    layout: Layout,
    shell: &mut CoreShell,
    chrome: &mut Chrome,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    tonex: &TonexManager,
    boot_ready: bool,
    out: &mut Vec<Intent>,
) {
    if !layout.touch {
        return;
    }
    let mut open = chrome.more_open;
    let mut done = false;
    adaptive::bottom_sheet(ctx, "tonex_more", &mut open, |ui| {
        let connected = tonex.is_connected();
        ui.horizontal(|ui| {
            ui.label(RichText::new("OpenRig").size(18.0).strong());
            if !shell.meta.target_subtitle.is_empty() {
                ui.label(RichText::new(&shell.meta.target_subtitle).size(13.0).color(theme::MUTED));
            }
            if !shell.meta.version.is_empty() {
                ui.label(
                    RichText::new(format!("v{}", shell.meta.version))
                        .size(12.0)
                        .color(theme::MUTED),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                openrig_core::status_widgets::show_status_clock_and_battery(ui, None);
            });
        });
        let name = tonex.pedal_name();
        let pedal = tonex
            .fw_version_label()
            .map(|ver| format!("{name} connected · firmware {ver}"))
            .unwrap_or_else(|| match tonex.firmware_unknown() {
                true => format!("{name} connected"),
                false => format!("{name} not connected (plug it in over USB-C)"),
            });
        ui.label(RichText::new(pedal).size(12.5).color(if connected { theme::OK } else { theme::MUTED }));

        // One row for every controller: it opens the Controllers panel (MIDI, Bluetooth, keys).
        adaptive::sheet_heading(ui, "Controllers");
        let st = super::midi_menu::status(ctx, midi.map(|(name, _, _)| name), midi.and_then(|(_, r, _)| r));
        let bt = controllers.and_then(|c| c.bluetooth).map(|b| b.state());
        let (text, live) = openrig_core::controllers::button_text(&st, bt, false);
        let text = RichText::new(text).color(if live { theme::OK } else { theme::TEXT });
        if adaptive::sheet_button(ui, layout, text).clicked() {
            out.push(Intent::OpenControllers);
            done = true;
        }

        adaptive::sheet_heading(ui, "Pedal");
        if adaptive::sheet_button(ui, layout, "Stage view").clicked() {
            out.push(Intent::StageView(true));
            done = true;
        }
        let fw = if !connected && boot_ready { "Firmware · Ready to boot" } else { "Firmware" };
        if adaptive::sheet_button(ui, layout, fw).clicked() {
            out.push(Intent::OpenFirmware);
            done = true;
        }
        if adaptive::sheet_button(ui, layout, "Reconnect").clicked() {
            out.push(Intent::Tonex(TonexIntent::Reconnect));
            done = true;
        }
        let meters_paused = openrig_core::ui_prefs::live_meters_paused(ctx);
        let meter_row = if meters_paused {
            RichText::new("Live meters: Paused (DAW mode - tap to resume)").color(theme::WARN)
        } else {
            RichText::new("Pause live meters & spectrum (DAW mode)").color(theme::TEXT)
        };
        if adaptive::sheet_button(ui, layout, meter_row).clicked() {
            out.push(Intent::SetLiveMetersPaused(!meters_paused));
            done = true;
        }

        adaptive::sheet_heading(ui, "App");
        if adaptive::sheet_button(ui, layout, "Updates").clicked() {
            shell.open_updater(ctx);
            done = true;
        }
        if adaptive::sheet_button(ui, layout, "Support & About").clicked() {
            shell.open_support(ctx);
            done = true;
        }
        shell.show_size_row(ui, ctx);
        ui.separator();
        shell.show_footer_links(ui, ctx);
    });
    chrome.more_open = open && !done;
}
