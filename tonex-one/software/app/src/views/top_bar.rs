//! Top Bar for OpenRig for ToneX One (uses shared `openrig_core::CoreShell` brand & updater chrome).

use super::midi_menu::{self, Midi};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use openrig_core::CoreShell;
use pod_midi::map::Target;

pub fn show(
    ctx: &egui::Context,
    shell: &mut CoreShell,
    midi: Option<(&str, Midi, Option<pod_midi::map::Control>)>,
    tonex: &TonexManager,
    sdp_present: bool,
    out: &mut Vec<Intent>,
) {
    egui::TopBottomPanel::top("top")
        .frame(
            egui::Frame::default()
                .fill(theme::PANEL)
                .inner_margin(egui::Margin::symmetric(16, 10)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let connected = tonex.is_connected();
                shell.show_brand_badge(ui, ctx, connected, |ui| {
                    if connected {
                        let cpu_col = if tonex.cpu_pct >= 88 {
                            theme::ERR
                        } else if tonex.cpu_pct >= 72 {
                            theme::WARN
                        } else {
                            Color32::from_rgb(75, 200, 225)
                        };
                        ui.label(
                            RichText::new(format!("{}% CPU", tonex.cpu_pct))
                                .monospace()
                                .size(12.0)
                                .strong()
                                .color(cpu_col),
                        );
                    } else {
                        ui.label(RichText::new("(Offline)").size(12.0).color(theme::MUTED));
                    }
                });

                ui.separator();
                midi_menu::pills(ui, midi.map(|(name, _, _)| name), midi.and_then(|(_, r, _)| r), midi.and_then(|(_, _, p)| p), tonex.is_connected(), out);
                ui.add_space(10.0);

                // Active Preset Name + Unsaved indicator
                let slot = tonex.selected_slot;
                let dirty = tonex.is_dirty();
                let mut name_draft = tonex.current_preset().name.clone();
                let edit = egui::TextEdit::singleline(&mut name_draft)
                    .font(egui::FontId::proportional(18.0))
                    .char_limit(48)
                    .desired_width(240.0)
                    .hint_text(format!("Slot {} name", slot + 1));
                if ui.add(edit).on_hover_text("ToneX One preset name").changed() {
                    out.push(Intent::Tonex(TonexIntent::RenameSlot {
                        slot,
                        name: name_draft,
                    }));
                }
                if dirty {
                    ui.label(RichText::new("• unsaved").strong().color(theme::ERR))
                        .on_hover_text(
                            "Edits are live on ToneX One — click Save to ToneX (Ctrl+S) to keep them",
                        );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save_lbl = if dirty {
                        RichText::new("Save to ToneX *").strong().color(theme::ERR)
                    } else {
                        RichText::new("Save to ToneX")
                    };
                    let save_btn = ui.button(save_lbl).on_hover_text(
                        "Save current FX chain, order, and knobs to this preset slot (Ctrl+S) · right-click: Map Key / MIDI",
                    );
                    if save_btn.clicked() {
                        out.push(Intent::Tonex(TonexIntent::SaveSlot(tonex.active_slot)));
                    }
                    midi_menu::attach(
                        &save_btn,
                        Target::TonexSave,
                        midi.and_then(|(_, m, _)| m),
                        out,
                    );
                    if dirty {
                        if ui
                            .button(RichText::new("Reset").color(theme::WARN))
                            .on_hover_text("Discard unsaved edits and restore this preset slot")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::RevertSlot(tonex.active_slot)));
                        }
                    }
                    let fw_btn = if !connected && sdp_present {
                        egui::Button::new(
                            RichText::new("Firmware · SDP Ready!")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                    } else {
                        egui::Button::new(
                            RichText::new("Firmware")
                                .strong()
                                .color(Color32::from_rgb(75, 215, 235)),
                        )
                    };
                    if ui
                        .add(fw_btn)
                        .on_hover_text(
                            "Boot Open Firmware to RAM (zero risk), backup stock firmware, or manage custom firmware",
                        )
                        .clicked()
                    {
                        out.push(Intent::OpenFirmware);
                    }
                    shell.show_update_button(ui, ctx);
                    if ui
                        .button("Reconnect")
                        .on_hover_text("Reconnect ToneX One USB MIDI")
                        .clicked()
                    {
                        out.push(Intent::Tonex(TonexIntent::Reconnect));
                    }
                });
            });
        });
}

