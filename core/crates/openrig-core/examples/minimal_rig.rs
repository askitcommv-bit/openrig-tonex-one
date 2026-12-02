#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Standalone minimal OpenRig Core example with ZERO ToneX-specific code.
//!
//! Demonstrates how any new hardware module (e.g. OpenRig for POD HD Pro or a custom USB
//! processor) plugs into `openrig-core` + `openrig-audio` in ~100 lines of code and immediately
//! inherits:
//! - Dark OpenRig theme, saved window geometry, and single-instance lock
//! - ASIO-class WASAPI Exclusive / Low-Latency Shared audio monitoring & USB re-amp UI
//! - GitHub Releases SHA-256 auto-updater
//! - askit.fun Support & About modal + one-time welcome card

use openrig_core::eframe::{self, egui};
use openrig_core::openrig_audio::{
    AudioEndpoint, DualRigBridge, DualRigConfig, RigAudioProfile,
};
use openrig_core::views::audio_panel::{show_dual_rig_panel, AudioPanelLabels};
use openrig_core::{run_app, theme, AppMeta, CoreShell, CreditEntry, RigModule};

struct GenericRig {
    profile: RigAudioProfile,
    audio_cfg: DualRigConfig,
    audio_bridge: DualRigBridge,
    outputs: Vec<AudioEndpoint>,
    inputs: Vec<AudioEndpoint>,
    connected: bool,
}

impl RigModule for GenericRig {
    fn meta() -> AppMeta {
        let mut meta = AppMeta::generic(env!("CARGO_PKG_VERSION"));
        meta.product_name = "OpenRig Core".into();
        meta.target_subtitle = "Standalone Template".into();
        meta.credits = vec![CreditEntry::new(
            "OpenRig Audio",
            "https://askit.fun",
            "event-driven WASAPI Exclusive / IAudioClient3 low-latency audio router",
        )];
        meta
    }

    fn init(_cc: &eframe::CreationContext<'_>, _shell: &mut CoreShell) -> Self {
        let profile = RigAudioProfile::custom("USB Guitar Rig", vec!["USB Audio".into()]);
        let audio_cfg = DualRigConfig::default();
        let outputs = DualRigBridge::list_pc_outputs(&profile);
        let inputs = DualRigBridge::list_pc_inputs(&profile);
        let audio_bridge = DualRigBridge::start(profile.clone(), audio_cfg.clone());
        Self {
            profile,
            audio_cfg,
            audio_bridge,
            outputs,
            inputs,
            connected: false,
        }
    }

    fn update(&mut self, ctx: &egui::Context, shell: &mut CoreShell) {
        let tel = self.audio_bridge.telemetry();
        if tel.monitor.active || tel.input_send.active {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        // Top Bar
        egui::TopBottomPanel::top("top")
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    shell.show_brand_badge(ui, ctx, self.connected, |ui| {
                        let status = if self.connected { "(Connected)" } else { "(No hardware module loaded)" };
                        ui.label(egui::RichText::new(status).size(12.0).color(theme::MUTED));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        shell.show_update_button(ui, ctx);
                    });
                });
            });

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("OpenRig Core — add any pedal module to target hardware")
                            .size(12.0)
                            .color(theme::MUTED),
                    );
                    shell.show_footer_right(ui, ctx, "");
                });
            });

        shell.show_error_banner(ctx, None);

        // Left Sidebar (with one-time Welcome card)
        egui::SidePanel::left("sidebar")
            .default_width(240.0)
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                openrig_core::widgets::section(ui, "Hardware Module");
                ui.label(
                    egui::RichText::new(
                        "Attach a pedal-specific preset list & protocol module here (e.g. ToneX One, POD HD Pro).",
                    )
                    .size(12.0)
                    .color(theme::MUTED),
                );
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    shell.show_welcome_card(ui);
                });
            });

        // Main Workspace (Low-latency PC Audio Bridge ready out of the box)
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(theme::BG)
                    .inner_margin(16.0),
            )
            .show(ctx, |ui| {
                openrig_core::widgets::section(ui, "Low-Latency PC Audio Bridge (openrig-audio)");
                ui.add_space(6.0);
                let labels = AudioPanelLabels::for_rig(&self.profile.rig_name, "minimal_rig");
                let resp = show_dual_rig_panel(
                    ui,
                    &labels,
                    &mut self.audio_cfg,
                    &tel,
                    &self.outputs,
                    &self.inputs,
                );
                if resp.config_changed {
                    self.audio_bridge.update_config(&self.audio_cfg);
                }
                if resp.refresh_requested {
                    self.outputs = DualRigBridge::list_pc_outputs(&self.profile);
                    self.inputs = DualRigBridge::list_pc_inputs(&self.profile);
                }
            });
    }
}

fn main() -> eframe::Result {
    run_app::<GenericRig>(None)
}
