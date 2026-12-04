//! Reusable low-latency PC Audio Monitor & USB Re-Amp Routing panel powered by `openrig-audio`.
//!
//! Drop this into any OpenRig hardware module (ToneX One, POD HD Pro, etc.) to get full
//! ASIO-class WASAPI Exclusive / IAudioClient3 Shared monitoring, buffer controls, Bluetooth
//! latency warnings, and live clock-drift/xrun telemetry in ~10 lines of code.

use crate::theme;
use eframe::egui::{self, RichText};
use openrig_audio::{
    AudioEndpoint, BufferPreference, ChannelMix, DualRigConfig, DualRigTelemetry, LatencyMode,
};

/// Labels customizing the audio panel for a specific hardware processor.
#[derive(Debug, Clone)]
pub struct AudioPanelLabels<'a> {
    pub rig_name: &'a str,
    pub id_salt: &'a str,
    pub left_mono_label: &'a str,
    pub right_mono_label: &'a str,
    pub show_reamp_send: bool,
    /// The monitor runs on the `openrig-audio` WASAPI engine: show its Engine / Buffer choices
    /// and engine telemetry. Apps whose rig streams audio another way (e.g. the POD HD Pro's
    /// USB hub) turn this off; the panel then shows the backend's own status note.
    pub show_engine_controls: bool,
}

impl<'a> AudioPanelLabels<'a> {
    pub fn for_rig(rig_name: &'a str, id_salt: &'a str) -> Self {
        Self {
            rig_name,
            id_salt,
            left_mono_label: "Left Centered",
            right_mono_label: "Right Centered",
            show_reamp_send: true,
            show_engine_controls: true,
        }
    }
}

/// Result of rendering [`show_dual_rig_panel`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AudioPanelResponse {
    /// True if any field of `cfg` was modified by the user.
    pub config_changed: bool,
    /// True if the user clicked "Refresh" to re-enumerate OS audio endpoints.
    pub refresh_requested: bool,
    /// Set when the user toggled `input_send_enabled` (lets hardware modules send a USB re-amp CC).
    pub input_send_toggled: Option<bool>,
}

fn inline_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let row_h = ui
        .spacing()
        .interact_size
        .y
        .max(galley.size().y + ui.spacing().button_padding.y * 2.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(galley.size().x, row_h), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
    resp
}

/// Renders the complete OpenRig low-latency audio monitoring & USB re-amp routing controls.
pub fn show_dual_rig_panel(
    ui: &mut egui::Ui,
    labels: &AudioPanelLabels<'_>,
    cfg: &mut DualRigConfig,
    telemetry: &DualRigTelemetry,
    outputs: &[AudioEndpoint],
    inputs: &[AudioEndpoint],
) -> AudioPanelResponse {
    let mut resp = AudioPanelResponse::default();
    let salt = labels.id_salt;
    let rig = labels.rig_name;

    // 1. Monitor toggle + PC output selector + Refresh
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(
                &mut cfg.listen_enabled,
                format!("Mirror {rig} to PC Output:"),
            )
            .changed()
        {
            resp.config_changed = true;
        }
        let selected_out_name = cfg
            .output_device_id
            .as_deref()
            .and_then(|id| outputs.iter().find(|d| d.id == id))
            .map(|d| d.name.as_str())
            .unwrap_or("(Select output device)");
        egui::ComboBox::from_id_salt(format!("{salt}_listen_out"))
            .selected_text(selected_out_name)
            .width(220.0)
            .show_ui(ui, |ui| {
                for dev in outputs {
                    let is_sel = cfg.output_device_id.as_deref() == Some(dev.id.as_str());
                    let label = if dev.likely_bluetooth {
                        format!("{} (BT)", dev.name)
                    } else {
                        dev.name.clone()
                    };
                    if ui.selectable_label(is_sel, label).clicked() {
                        cfg.output_device_id = Some(dev.id.clone());
                        resp.config_changed = true;
                    }
                }
            });
        if ui.small_button("Refresh").clicked() {
            resp.refresh_requested = true;
        }
    });

    // 1b. Live Monitor Volume (-24 .. +24 dB with transparent soft-limiter) + aligned dB readout & peak meter
    ui.horizontal(|ui| {
        ui.label(RichText::new("Monitor Vol:").size(11.5).color(theme::MUTED));
        let mut slider_resp = ui
            .add(
                egui::Slider::new(&mut cfg.monitor_gain_db, -24.0..=24.0)
                    .show_value(false),
            )
            .on_hover_text("Live PC mirror output volume (-24 to +24 dB with transparent soft safety limiter; scroll wheel: ±0.1 dB; double-click to reset to 0.0 dB). Affects the PC mirror output only.");
        crate::widgets::apply_wheel_f32(
            ui,
            &mut slider_resp,
            &mut cfg.monitor_gain_db,
            -24.0..=24.0,
            0.1,
        );
        if slider_resp.double_clicked() {
            cfg.monitor_gain_db = 0.0;
            resp.config_changed = true;
        } else if slider_resp.changed() {
            resp.config_changed = true;
        }
        if crate::rig::typable_f32(ui, "monitor_gain", 58.0, &mut cfg.monitor_gain_db, -24.0..=24.0, |db| format!("{db:+.1} dB"), |n| n as f32, |t: String| {
            RichText::new(t).monospace().size(11.5).color(theme::TEXT)
        }) {
            resp.config_changed = true;
        }
        if telemetry.monitor.active {
            let (slot, _) = ui.allocate_exact_size(egui::vec2(64.0, 18.0), egui::Sense::hover());
            let mrect = egui::Rect::from_center_size(slot.center(), egui::vec2(slot.width(), 8.0));
            let p = ui.painter();
            p.rect_filled(mrect, 3.0, theme::BG);
            let lvl = telemetry.monitor.peak.clamp(0.0, 1.0);
            if lvl > 0.01 {
                let col = if lvl > 0.90 {
                    theme::ERR
                } else if lvl > 0.72 {
                    theme::WARN
                } else {
                    theme::OK
                };
                p.rect_filled(
                    egui::Rect::from_min_size(mrect.min, egui::vec2(mrect.width() * lvl, mrect.height())),
                    3.0,
                    col,
                );
            }
        }
    });

    // 2. Engine mode + Buffer size + DAW-shareable policy
    if labels.show_engine_controls {
        ui.horizontal_wrapped(|ui| {
        inline_label(ui, RichText::new("Engine:").size(11.5).color(theme::MUTED));
        let prev_mode = cfg.latency_mode;
        egui::ComboBox::from_id_salt(format!("{salt}_latency_mode"))
            .selected_text(cfg.latency_mode.label())
            .width(185.0)
            .show_ui(ui, |ui| {
                for candidate in [
                    LatencyMode::SharedLowLatency,
                    LatencyMode::Exclusive,
                    LatencyMode::SharedStandard,
                ] {
                    ui.selectable_value(&mut cfg.latency_mode, candidate, candidate.label());
                }
            });
        if cfg.latency_mode != prev_mode {
            resp.config_changed = true;
        }

        inline_label(ui, RichText::new("Buffer:").size(11.5).color(theme::MUTED));
        let prev_buf = cfg.buffer_preference;
        egui::ComboBox::from_id_salt(format!("{salt}_buffer_pref"))
            .selected_text(cfg.buffer_preference.label())
            .width(110.0)
            .show_ui(ui, |ui| {
                for candidate in [
                    BufferPreference::AutoLowest,
                    BufferPreference::Samples32,
                    BufferPreference::Samples64,
                    BufferPreference::Samples128,
                    BufferPreference::Samples256,
                    BufferPreference::Samples512,
                ] {
                    ui.selectable_value(&mut cfg.buffer_preference, candidate, candidate.label());
                }
            });
        if cfg.buffer_preference != prev_buf {
            resp.config_changed = true;
        }

        if cfg.latency_mode == LatencyMode::Exclusive {
            if ui
                .checkbox(
                    &mut cfg.keep_rig_daw_shareable,
                    format!("Keep {rig} DAW-shareable"),
                )
                .on_hover_text(format!(
                    "Leave unchecked for lowest possible latency (both {rig} USB capture and PC output in Exclusive DMA). Check this if you want a DAW to record {rig} simultaneously."
                ))
                .changed()
            {
                resp.config_changed = true;
            }
        }
    });
    }

    // 3. Channel mix
    ui.horizontal_wrapped(|ui| {
        inline_label(
            ui,
            RichText::new("Monitor Mix:").size(11.5).color(theme::MUTED),
        );
        let prev_mix = cfg.monitor_mix;
        ui.selectable_value(&mut cfg.monitor_mix, ChannelMix::Stereo, "Stereo");
        ui.selectable_value(
            &mut cfg.monitor_mix,
            ChannelMix::LeftMono,
            labels.left_mono_label,
        );
        ui.selectable_value(
            &mut cfg.monitor_mix,
            ChannelMix::RightMono,
            labels.right_mono_label,
        );
        if cfg.monitor_mix != prev_mix {
            resp.config_changed = true;
        }
    });

    // 4. Optional USB Re-Amp / Input Send
    if labels.show_reamp_send {
        ui.horizontal_wrapped(|ui| {
            let prev_send = cfg.input_send_enabled;
            if ui
                .checkbox(
                    &mut cfg.input_send_enabled,
                    format!("Send PC Audio Input to {rig} (USB Re-Amp):"),
                )
                .changed()
            {
                resp.config_changed = true;
                if cfg.input_send_enabled != prev_send {
                    resp.input_send_toggled = Some(cfg.input_send_enabled);
                }
            }
            let selected_in_name = cfg
                .input_device_id
                .as_deref()
                .and_then(|id| inputs.iter().find(|d| d.id == id))
                .map(|d| d.name.as_str())
                .unwrap_or("(Select guitar interface)");
            egui::ComboBox::from_id_salt(format!("{salt}_input_src"))
                .selected_text(selected_in_name)
                .width(210.0)
                .show_ui(ui, |ui| {
                    for dev in inputs {
                        let is_sel = cfg.input_device_id.as_deref() == Some(dev.id.as_str());
                        if ui.selectable_label(is_sel, &dev.name).clicked() {
                            cfg.input_device_id = Some(dev.id.clone());
                            resp.config_changed = true;
                        }
                    }
                });
        });
    }

    // 5. Live telemetry & status notes
    if telemetry.monitor.active && labels.show_engine_controls {
        let color = if telemetry.monitor.destination_is_bluetooth {
            theme::WARN
        } else {
            theme::OK
        };
        ui.label(
            RichText::new(format!("Monitor: {}", telemetry.monitor.summary_line()))
                .size(11.0)
                .color(color),
        );
    }
    if let Some(note) = &telemetry.monitor.status_note {
        ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
    }
    if labels.show_reamp_send {
        if telemetry.input_send.active {
            ui.label(
                RichText::new(format!("Re-Amp: {}", telemetry.input_send.summary_line()))
                    .size(11.0)
                    .color(theme::OK),
            );
        }
        if let Some(note) = &telemetry.input_send.status_note {
            ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        }
    }

    resp
}
