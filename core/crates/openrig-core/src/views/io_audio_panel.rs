//! The audio settings of an app that is its own rig: guitar in from an interface input, the processed
//! signal out to speakers or headphones (OpenRig Standalone). Pedal apps, whose rig is the
//! hardware, use [`super::audio_panel`] instead.
//!
//! The settings ([`IoAudioConfig`]) are saved by the app; the panel only edits them. Device lists
//! come from the app, listed off the UI thread.

use crate::adaptive::FitWidth;

use eframe::egui::{self, RichText, Stroke, Vec2};
use openrig_audio::{AudioEndpoint, BufferPreference, ChannelMix, LatencyMode, RouteTelemetry};
use serde::{Deserialize, Serialize};

use crate::theme;

/// Saved input → output audio settings. Field names are stable (older saved files read as is).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IoAudioConfig {
    pub enabled: bool,
    /// `None` = the system default device.
    pub input_device_id: Option<String>,
    pub output_device_id: Option<String>,
    /// Which input channel the guitar is on.
    pub input_channel: ChannelMix,
    pub latency_mode: LatencyMode,
    pub buffer_preference: BufferPreference,
    /// Keep the input shared while the output runs exclusive (other apps can still record it).
    pub keep_input_shareable: bool,
    /// Output trim in dB.
    pub master_gain_db: f32,
    /// Input trim in dB, before the chain and the tuner.
    pub input_gain_db: f32,
}

impl Default for IoAudioConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            input_device_id: None,
            output_device_id: None,
            input_channel: ChannelMix::LeftMono,
            latency_mode: LatencyMode::SharedLowLatency,
            buffer_preference: BufferPreference::AutoLowest,
            keep_input_shareable: false,
            master_gain_db: 0.0,
            input_gain_db: 0.0,
        }
    }
}

/// What the user did in the panel.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IoAudioResponse {
    /// `cfg` changed: apply it (the app restarts the route only when the route itself changed).
    pub changed: bool,
    /// List the devices again.
    pub refresh: bool,
}

/// Extra figures the app knows and the route doesn't.
#[derive(Debug, Default, Clone, Copy)]
pub struct IoAudioStats {
    /// Share of the real-time budget the effect chain uses (0..100+).
    pub dsp_pct: f32,
    /// Latency the app adds on top of the device buffers (resampling, block FIFO), in ms.
    pub extra_latency_ms: f32,
    /// A device listing is running.
    pub listing: bool,
}

const CHANNELS: [(ChannelMix, &str, &str); 4] = [
    (ChannelMix::LeftMono, "Input 1", "The guitar is on input 1 (left): heard on both sides"),
    (ChannelMix::RightMono, "Input 2", "The guitar is on input 2 (right): heard on both sides"),
    (ChannelMix::SumMono, "1 + 2", "Inputs 1 and 2 mixed to one mono signal"),
    (ChannelMix::Stereo, "Stereo", "Inputs 1 and 2 as a stereo pair"),
];

const BUFFERS: [BufferPreference; 6] = [
    BufferPreference::AutoLowest,
    BufferPreference::Samples32,
    BufferPreference::Samples64,
    BufferPreference::Samples128,
    BufferPreference::Samples256,
    BufferPreference::Samples512,
];

fn caption(ui: &mut egui::Ui, text: &str) -> egui::Response {
    crate::rig::inline_label(ui, RichText::new(text).size(12.0).color(theme::MUTED))
}

fn device_combo(ui: &mut egui::Ui, salt: &str, width: f32, current: &mut Option<String>, devices: &[AudioEndpoint], default_label: &str) -> bool {
    let mut changed = false;
    let shown = current.as_deref().and_then(|id| devices.iter().find(|d| d.id == id)).map_or_else(
        || if current.is_some() { "(device not connected)".to_string() } else { default_label.to_string() },
        |d| d.name.clone(),
    );
    egui::ComboBox::from_id_salt(salt).fit_width(ui, width).selected_text(shown).truncate().show_ui(ui, |ui| {
        if ui.selectable_label(current.is_none(), default_label).clicked() {
            *current = None;
            changed = true;
        }
        for d in devices {
            let tag = if d.likely_bluetooth { "  (Bluetooth)" } else { "" };
            if ui.selectable_label(current.as_deref() == Some(d.id.as_str()), format!("{}{tag}", d.name)).clicked() {
                *current = Some(d.id.clone());
                changed = true;
            }
        }
    });
    changed
}

/// Width for a device picker in the row that's left: as wide as fits, at most 300 px.
fn combo_width(ui: &egui::Ui, reserve: f32) -> f32 {
    (ui.available_width() - reserve).clamp(140.0, 300.0)
}

/// The Start / Stop audio button; `full_width` for a panel, compact for a card row. Returns
/// whether it was clicked (`cfg.enabled` is flipped).
pub fn io_power_button(ui: &mut egui::Ui, cfg: &mut IoAudioConfig, full_width: bool) -> bool {
    let (txt, col) = if cfg.enabled { ("■  Stop Audio", theme::OK) } else { ("▶  Start Audio", theme::CYAN) };
    let mut btn = egui::Button::new(RichText::new(txt).strong().size(12.0).color(if full_width { theme::TEXT } else { col })).fill(col.gamma_multiply(0.22)).stroke(Stroke::new(1.0_f32, col));
    if full_width {
        btn = btn.min_size(Vec2::new(ui.available_width(), 32.0));
    }
    let hover = if cfg.enabled { "Stop the audio interface (frees it for other apps)" } else { "Start the audio interface: guitar in → rig → output" };
    let clicked = ui.add(btn).on_hover_text(hover).clicked();
    if clicked {
        cfg.enabled = !cfg.enabled;
    }
    clicked
}

/// The guitar input rows of an INPUT card: "Input Source:" (the interface input, with Refresh)
/// and "Channel:" (which input the guitar is on).
pub fn io_input_rows(ui: &mut egui::Ui, salt: &str, cfg: &mut IoAudioConfig, inputs: &[AudioEndpoint], listing: bool) -> IoAudioResponse {
    let mut r = IoAudioResponse::default();
    ui.horizontal_wrapped(|ui| {
        caption(ui, "Input Source:");
        let w = combo_width(ui, 70.0);
        r.changed |= device_combo(ui, &format!("{salt}_in"), w, &mut cfg.input_device_id, inputs, "System default input");
        let label = if listing { "Listing…" } else { "Refresh" };
        if ui.add_enabled(!listing, egui::Button::new(label).small()).on_hover_text("List the audio devices again").clicked() {
            r.refresh = true;
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        caption(ui, "Channel:");
        for (m, label, hover) in CHANNELS {
            if ui.selectable_label(cfg.input_channel == m, label).on_hover_text(hover).clicked() && cfg.input_channel != m {
                cfg.input_channel = m;
                r.changed = true;
            }
        }
    });
    r
}

/// The output row of an OUTPUT card: "Output:" (speakers / headphones).
pub fn io_output_rows(ui: &mut egui::Ui, salt: &str, cfg: &mut IoAudioConfig, outputs: &[AudioEndpoint]) -> IoAudioResponse {
    let mut r = IoAudioResponse::default();
    ui.horizontal_wrapped(|ui| {
        caption(ui, "Output:");
        let w = combo_width(ui, 0.0);
        r.changed |= device_combo(ui, &format!("{salt}_out"), w, &mut cfg.output_device_id, outputs, "System default output");
    });
    r
}

/// "Engine:" (driver mode) and "Buffer:", plus keeping the input shared in exclusive mode.
pub fn io_driver_rows(ui: &mut egui::Ui, salt: &str, cfg: &mut IoAudioConfig) -> IoAudioResponse {
    let mut r = IoAudioResponse::default();
    ui.horizontal_wrapped(|ui| {
        caption(ui, "Engine:");
        egui::ComboBox::from_id_salt(format!("{salt}_mode")).fit_width(ui, 185.0).selected_text(cfg.latency_mode.label()).show_ui(ui, |ui| {
            for &m in LatencyMode::available() {
                if ui.selectable_label(cfg.latency_mode == m, m.label()).clicked() && cfg.latency_mode != m {
                    cfg.latency_mode = m;
                    r.changed = true;
                }
            }
        });
        caption(ui, "Buffer:");
        egui::ComboBox::from_id_salt(format!("{salt}_buf")).fit_width(ui, 110.0).selected_text(cfg.buffer_preference.label()).show_ui(ui, |ui| {
            for b in BUFFERS {
                if ui.selectable_label(cfg.buffer_preference == b, b.label()).clicked() && cfg.buffer_preference != b {
                    cfg.buffer_preference = b;
                    r.changed = true;
                }
            }
        });
    });
    if cfg.latency_mode == LatencyMode::Exclusive && cfg!(windows) {
        r.changed |= ui
            .checkbox(&mut cfg.keep_input_shareable, "Keep the input shared (a DAW can record it too)")
            .on_hover_text("Leave unchecked for the lowest latency (input and output both exclusive)")
            .changed();
    }
    r
}

/// The engine's state in a few muted lines: round trip, buffers, rates, dropouts, effects load.
pub fn io_engine_status(ui: &mut egui::Ui, cfg: &IoAudioConfig, tel: &RouteTelemetry, stats: IoAudioStats) {
    let small = |s: String| RichText::new(s).size(11.5).color(theme::MUTED);
    if tel.active {
        let total = tel.estimated_latency_ms + stats.extra_latency_ms;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{total:.1} ms round trip")).strong().size(13.0).color(theme::TEXT));
            ui.label(small(format!("· buffers {} / {} frames · {} → {} Hz", tel.capture_period_frames, tel.render_period_frames, tel.capture_rate, tel.render_rate)));
        });
        ui.label(small(format!(
            "{} → {} · drift {:+.1} ppm · dropouts {} · effects {:.0}%",
            tel.capture_mode.map_or("—", |m| m.short_label()),
            tel.render_mode.map_or("—", |m| m.short_label()),
            tel.drift_ppm,
            tel.xruns,
            stats.dsp_pct
        )));
        if tel.destination_is_bluetooth {
            ui.label(RichText::new("Bluetooth adds about 120–250 ms. Use wired headphones or monitors to play.").size(11.0).color(theme::WARN));
        }
    } else {
        ui.label(small(tel.status_note.clone().unwrap_or_else(|| if cfg.enabled { "Starting…".into() } else { "Audio is stopped".into() })));
    }
}

/// The whole panel in one column (power, input, output, driver, engine), for an app that shows
/// its audio settings in one place. Apps with INPUT / OUTPUT cards put the rows in those instead.
pub fn show_io_audio_panel(
    ui: &mut egui::Ui,
    salt: &str,
    cfg: &mut IoAudioConfig,
    tel: &RouteTelemetry,
    inputs: &[AudioEndpoint],
    outputs: &[AudioEndpoint],
    stats: IoAudioStats,
) -> IoAudioResponse {
    let mut r = IoAudioResponse::default();
    r.changed |= io_power_button(ui, cfg, true);
    ui.add_space(10.0);
    let a = io_input_rows(ui, salt, cfg, inputs, stats.listing);
    ui.add_space(8.0);
    let b = io_output_rows(ui, salt, cfg, outputs);
    ui.add_space(8.0);
    let c = io_driver_rows(ui, salt, cfg);
    ui.add_space(10.0);
    io_engine_status(ui, cfg, tel, stats);
    r.changed |= a.changed || b.changed || c.changed;
    r.refresh |= a.refresh;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_saved_files_read_as_is() {
        let v102 = r#"{"enabled":true,"input_device_id":"in1","output_device_id":null,"input_channel":"RightMono","latency_mode":"Exclusive","buffer_preference":"Samples64","keep_input_shareable":true,"master_gain_db":3.0}"#;
        let c: IoAudioConfig = serde_json::from_str(v102).unwrap();
        assert!(c.enabled && c.keep_input_shareable);
        assert_eq!(c.input_channel, ChannelMix::RightMono);
        assert_eq!(c.input_gain_db, 0.0);
    }

    #[test]
    fn renders_headless() {
        let ctx = egui::Context::default();
        let mut cfg = IoAudioConfig::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = show_io_audio_panel(ui, "t", &mut cfg, &RouteTelemetry::default(), &[], &[], IoAudioStats::default());
                assert!(!r.changed);
            });
        });
    }
}
