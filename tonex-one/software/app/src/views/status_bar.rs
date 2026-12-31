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
    learning: Option<(&Target, Option<u8>)>,
    key_learning: Option<&Target>,
    out: &mut Vec<Intent>,
) {
    // Auto-dismiss transient notices after 5 seconds so the bottom status bar never stays
    // permanently double-height (still dismissible immediately via the tiny `x` button).
    let notice_timer_id = egui::Id::new("status_bar_notice_timer");
    let now = ctx.input(|i| i.time);
    if let Some(cur) = shell.notice.as_deref() {
        let (prev_text, shown_at): (String, f64) = ctx
            .data(|d| d.get_temp(notice_timer_id))
            .unwrap_or_else(|| (String::new(), now));
        let started = if prev_text == cur { shown_at } else { now };
        ctx.data_mut(|d| d.insert_temp(notice_timer_id, (cur.to_string(), started)));
        let rem = 5.0 - (now - started);
        if rem <= 0.0 {
            shell.notice = None;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(rem.min(1.0)));
        }
    }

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
            if let Some(n) = shell.notice.clone() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(n).size(13.0).color(theme::OK));
                    if ui
                        .small_button("×")
                        .on_hover_text("Dismiss notice")
                        .clicked()
                    {
                        shell.notice = None;
                    }
                });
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
            if let Some((t, scope)) = learning {
                let scope_note = scope
                    .map(|s| format!(" (Preset {:02} only)", s + 1))
                    .unwrap_or_default();
                row(ui, layout.compact(), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Learning MIDI for {}{scope_note}: touch a pad, knob or fader on the controller",
                            t.label()
                        ))
                        .size(13.0)
                        .color(if scope.is_some() { theme::CYAN } else { theme::WARN }),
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
                let narrow = layout.size.x < 1100.0;
                let pedal = tonex.pedal_name();
                let fw = tonex
                    .fw_version_label()
                    .map(|ver| {
                        if narrow {
                            format!("{pedal} · fw {ver}")
                        } else {
                            format!("{pedal} · fw {ver} · 14-Block DSP · 16 Amps · 16 Cabs")
                        }
                    })
                    .unwrap_or_else(|| {
                        if tonex.firmware_unknown() {
                            format!("{pedal} connected")
                        } else if narrow {
                            format!("{pedal} offline")
                        } else {
                            format!("{pedal} not connected (plug in via USB-C)")
                        }
                    });
                ui.label(small(fw));
                if !narrow {
                    if let Some(st) = &tonex.status {
                        ui.separator();
                        ui.label(small(st.clone()));
                    }
                }
                if narrow {
                    // Keep the right footer free of verbose hints on tablets / unfolded foldables
                    // so left and right bottom-bar labels never overlap.
                    shell.show_footer_right(ui, ctx, "");
                } else if layout.touch {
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
