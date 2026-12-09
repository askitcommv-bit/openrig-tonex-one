//! Top Bar for OpenRig for ToneX One (uses shared `openrig_core::CoreShell` brand & updater chrome).

use super::midi_menu::{self, Midi};
use crate::intent::Intent;
use crate::sdp::BUNDLED_FW_VERSION;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use openrig_core::CoreShell;

const TOP_BAR_H: f32 = 26.0;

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
            // Fixed row height keeps brand text, CPU readout, heart, pills, and buttons on one centerline.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), TOP_BAR_H),
                Layout::left_to_right(Align::Center),
                |ui| {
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
                            // No pedal to measure it: the same number worked out from the chain (r/tonex #114)
                            let est = tonex.cpu_estimate();
                            let pct = est.percent();
                            let col = if pct >= 88 { theme::ERR } else if pct >= 72 { theme::WARN } else { theme::MUTED };
                            let mut tip = format!(
                                "Estimated: the pedal isn't connected, so this adds up what each block costs on it                                  (measured on firmware v1.3.46). Bypassed blocks cost nothing.

Base  {:.0}%",
                                pod_midi::tonex_cpu::BASE
                            );
                            for &(blk, eff, cost) in &est.parts {
                                tip.push_str(&format!("
{}  {:.0}%", cpu_part_name(blk, eff), cost));
                            }
                            if pct >= 95 {
                                tip.push_str("

Over ~95% the pedal can crackle: bypass a block or use one amp.");
                            }
                            ui.label(RichText::new(format!("≈{pct}% CPU")).monospace().size(12.0).strong().color(col))
                                .on_hover_text(tip);
                            ui.label(RichText::new("(Offline)").size(12.0).color(theme::MUTED));
                        }
                    });

                    ui.separator();
                    midi_menu::pills(
                        ui,
                        midi.map(|(name, _, _)| name),
                        midi.and_then(|(_, r, _)| r),
                        midi.and_then(|(_, _, p)| p),
                        connected,
                        out,
                    );

                    let fw_update_available =
                        connected && !tonex.is_fw_current() && !tonex.fw_newer_than_bundled();

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let fw_btn = if !connected && sdp_present {
                            egui::Button::new(
                                RichText::new("Firmware · SDP Ready!")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                        } else {
                            let label = if fw_update_available {
                                "Firmware   "
                            } else {
                                "Firmware"
                            };
                            egui::Button::new(
                                RichText::new(label)
                                    .strong()
                                    .color(Color32::from_rgb(75, 215, 235)),
                            )
                        };
                        let fw_hover = if fw_update_available {
                            let cur = tonex
                                .fw_version_label()
                                .unwrap_or_else(|| "an older version".into());
                            format!(
                                "Newer firmware {BUNDLED_FW_VERSION} available (pedal runs {cur}) — click to update"
                            )
                        } else {
                            "Boot Open Firmware to RAM (zero risk), backup stock firmware, or manage custom firmware"
                                .into()
                        };
                        let fw_resp = ui.add(fw_btn).on_hover_text(fw_hover);
                        if fw_update_available {
                            let dot_pos = egui::pos2(
                                fw_resp.rect.right() - 10.0,
                                fw_resp.rect.center().y,
                            );
                            ui.painter().circle_filled(dot_pos, 3.5, theme::WARN);
                        }
                        if fw_resp.clicked() {
                            out.push(Intent::OpenFirmware);
                        }
                        shell.show_update_button(ui, ctx);
                        if ui
                            .button("Stage")
                            .on_hover_text("Stage view: full screen with the current preset, its notes and big previous / next buttons, for playing live (Esc to leave)")
                            .clicked()
                        {
                            out.push(Intent::StageView(true));
                        }
                        if ui
                            .button("Reconnect")
                            .on_hover_text("Reconnect ToneX One USB MIDI")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Reconnect));
                        }
                        // Right to left: Redo sits right of Undo. Shortcut names as the platform
                        // writes them (Cmd on macOS).
                        let short = |shift: bool| {
                            let mods = if shift { egui::Modifiers::COMMAND | egui::Modifiers::SHIFT } else { egui::Modifiers::COMMAND };
                            ctx.format_shortcut(&egui::KeyboardShortcut::new(mods, egui::Key::Z))
                        };
                        let redo = tonex.redo_label();
                        if openrig_core::icons::icon_button(ui, openrig_core::icons::Icon::Redo, redo.is_some())
                            .on_hover_text(format!("Redo: {} ({})", redo.unwrap_or_default(), short(true)))
                            .on_disabled_hover_text("Nothing to redo on this preset")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Redo));
                        }
                        let undo = tonex.undo_label();
                        if openrig_core::icons::icon_button(ui, openrig_core::icons::Icon::Undo, undo.is_some())
                            .on_hover_text(format!("Undo: {} ({})", undo.unwrap_or_default(), short(false)))
                            .on_disabled_hover_text("Nothing to undo on this preset")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Undo));
                        }
                        let midi_router = midi.and_then(|(_, r, _)| r);
                        openrig_core::widgets::panels_menu_button_with(
                            ui,
                            "tonex_top_panels",
                            &[
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_library",
                                    label: "Setlists & Presets",
                                    hint: "Left sidebar with PC setlists and 16 hardware preset slots · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_toolbar",
                                    label: "Rig Controls",
                                    hint: "Play bar (Bypass, Trails, Tuner, A/B, Tap Tempo, Footswitch & Pedal Knobs) · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_flow",
                                    label: "Signal Flow",
                                    hint: "Interactive effect chain diagram · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_inspector",
                                    label: "Block Settings",
                                    hint: "Bottom inspector cards for the selected block(s) · right-click: Map Key / MIDI",
                                },
                            ],
                            Some("Right-click any section to map Key / MIDI"),
                            |ui, panel, resp| {
                                let target = pod_midi::map::Target::TonexTogglePanel {
                                    panel: panel.key.to_string(),
                                };
                                let info = midi_menu::info(&resp.ctx, &target, midi_router);
                                if info.key.is_some() || info.midi.is_some() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(m) = &info.midi {
                                            ui.label(
                                                RichText::new(m)
                                                    .monospace()
                                                    .size(10.0)
                                                    .color(Color32::from_rgb(75, 215, 235)),
                                            );
                                        }
                                        if let Some(k) = &info.key {
                                            ui.label(
                                                RichText::new(k)
                                                    .monospace()
                                                    .size(10.0)
                                                    .color(theme::OK),
                                            );
                                        }
                                    });
                                }
                                midi_menu::attach(resp, target, midi_router, out);
                            },
                        );
                    });
                },
            );
        });
}

/// A line of the offline CPU estimate's breakdown: the block's type (its slot when that differs).
fn cpu_part_name(blk: usize, eff: usize) -> String {
    let kind = crate::tonex::block_category_title(eff);
    if blk == eff { kind.to_string() } else { format!("{kind} (in {}'s slot)", crate::tonex::block_category_title(blk)) }
}
