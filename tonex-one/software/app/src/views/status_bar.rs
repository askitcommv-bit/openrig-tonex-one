//! Bottom status bar for OpenRig for ToneX One (uses shared `openrig_core::CoreShell` footer).

use crate::intent::Intent;
use crate::theme;
use crate::tonex::TonexManager;
use eframe::egui::{self, RichText};
use openrig_core::layout::Layout;
use openrig_core::CoreShell;
use pod_midi::map::Target;

/// The status bar. On a phone (compact) only notices and MIDI / key learning show, in a strip above
/// the navigation bar; the pedal line and the footer links move to the "more" sheet.
pub fn show(
    ctx: &egui::Context,
    layout: Layout,
    shell: &mut CoreShell,
    tonex: &TonexManager,
    learning: Option<&Target>,
    key_learning: Option<&Target>,
    out: &mut Vec<Intent>,
) {
    if layout.compact() && shell.notice.is_none() && learning.is_none() && key_learning.is_none() {
        return;
    }
    egui::TopBottomPanel::bottom("status")
        .frame(
            egui::Frame::default()
                .fill(theme::PANEL)
                .inner_margin(egui::Margin::symmetric(16, 6)),
        )
        .show(ctx, |ui| {
            let small = |s: String| RichText::new(s).size(12.0).color(theme::MUTED);
            if let Some(n) = shell.notice.as_deref() {
                ui.label(RichText::new(n).size(13.0).color(theme::OK));
                ui.add_space(4.0);
            }
            if let Some(t) = key_learning {
                row(ui, layout.compact(), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Press any keyboard key to map -> {}  (e.g. A, 1, Space, F1)",
                            t.label()
                        ))
                        .strong()
                        .size(13.0)
                        .color(egui::Color32::from_rgb(65, 225, 235)),
                    );
                    if ui.add(cancel_button(layout)).clicked() {
                        out.push(Intent::KeyCancelLearn);
                    }
                });
                ui.add_space(4.0);
            }
            if let Some(t) = learning {
                row(ui, layout.compact(), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Learning MIDI for {}: touch a pad, knob or fader on the controller",
                            t.label()
                        ))
                        .size(13.0)
                        .color(theme::WARN),
                    );
                    if ui.add(cancel_button(layout)).clicked() {
                        out.push(Intent::MidiCancelLearn);
                    }
                });
                ui.add_space(4.0);
            }
            if layout.compact() {
                return;
            }
            ui.horizontal(|ui| {
                let fw = tonex
                    .fw_version_label()
                    .map(|ver| format!("ToneX One · fw {ver} · 14-Block DSP · 16 Amps · 16 Cabs"))
                    .unwrap_or_else(|| "ToneX One not connected (plug in via USB-C)".into());
                ui.label(small(fw));
                if let Some(st) = &tonex.status {
                    ui.separator();
                    ui.label(small(st.clone()));
                }
                if layout.touch {
                    shell.show_footer_right(ui, ctx, "Long-press: more options & Map MIDI · Drag a block, or a preset by its grip, to reorder");
                } else {
                    shell.show_footer_right(
                        ui,
                        ctx,
                        &format!(
                            "{} save · Drag blocks/presets · Right-click: Map Key / MIDI",
                            openrig_core::key_map::command_shortcut_label("S")
                        ),
                    );
                }
            });
        });
}

/// "Cancel (Esc)" with a keyboard, a plain finger-sized "Cancel" on touch.
fn cancel_button(layout: Layout) -> egui::Button<'static> {
    if layout.touch {
        egui::Button::new("Cancel").min_size(egui::vec2(72.0, layout.target() - 8.0))
    } else {
        egui::Button::new("Cancel (Esc)").small()
    }
}

/// A row that wraps on a phone (the learn prompts are longer than its width).
fn row(ui: &mut egui::Ui, wrap: bool, add: impl FnOnce(&mut egui::Ui)) {
    if wrap {
        ui.horizontal_wrapped(add);
    } else {
        ui.horizontal(add);
    }
}
