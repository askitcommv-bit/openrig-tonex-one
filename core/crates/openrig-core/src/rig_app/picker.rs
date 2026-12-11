//! Device Picker screen, Top-Bar Device Switcher menu, and Standalone hot-plug banner.

use eframe::egui::{self, Color32, RichText};
use openrig_device::{Candidate, ClaimStatus, DeviceEntry, SwitchTarget};

use crate::theme;

/// Action emitted by the Device Picker screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerAction {
    Open(Candidate),
    ShowWindow(String),
    Rescan,
}

/// Full-pane Device Picker shown at startup when 2+ free physical devices are connected (or opened
/// manually from the top-bar Device Switcher).
pub fn show_device_picker(
    ui: &mut egui::Ui,
    devices: &[DeviceEntry],
    fallback: &Candidate,
    selected_key: &mut Option<String>,
) -> Option<PickerAction> {
    let mut action = None;

    ui.vertical_centered(|ui| {
        ui.add_space(28.0);
        ui.label(
            RichText::new("Choose a Device")
                .size(22.0)
                .strong()
                .color(theme::TEXT),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Multiple OpenRig devices are connected. Pick one to open, or run Standalone without hardware.")
                .size(13.0)
                .color(theme::MUTED),
        );
        ui.add_space(20.0);

        let card_w = ui.available_width().min(520.0);
        ui.allocate_ui(egui::vec2(card_w, ui.available_height()), |ui| {
            for entry in devices {
                let key = entry.candidate.claim_key();
                let in_use = entry.claim == ClaimStatus::InUseByOtherWindow;
                let is_sel = selected_key.as_deref() == Some(key.as_str());

                let stroke_col = if is_sel && !in_use {
                    theme::CYAN
                } else {
                    theme::LINE
                };
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, stroke_col))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&entry.candidate.label)
                                        .size(15.0)
                                        .strong()
                                        .color(if in_use { theme::MUTED } else { theme::TEXT }),
                                );
                                if let Some(detail) = &entry.candidate.detail {
                                    ui.label(RichText::new(detail).size(12.0).color(theme::MUTED));
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if in_use {
                                    if ui
                                        .small_button("Show window")
                                        .on_hover_text("Focus the OpenRig window currently using this device")
                                        .clicked()
                                    {
                                        action = Some(PickerAction::ShowWindow(
                                            entry.candidate.label.clone(),
                                        ));
                                    }
                                    ui.label(
                                        RichText::new("In use by another window")
                                            .size(12.0)
                                            .color(theme::WARN),
                                    );
                                } else {
                                    if ui
                                        .add(egui::Button::new(
                                            RichText::new("Open").strong().color(theme::CYAN),
                                        ))
                                        .clicked()
                                    {
                                        *selected_key = Some(key.clone());
                                        action = Some(PickerAction::Open(entry.candidate.clone()));
                                    }
                                    if is_sel {
                                        ui.label(
                                            RichText::new("Last used")
                                                .size(11.0)
                                                .color(theme::MUTED),
                                        );
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(8.0);
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(10.0);

            // Standalone fallback card: always available.
            egui::Frame::default()
                .fill(theme::PANEL)
                .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&fallback.label)
                                    .size(15.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            ui.label(
                                RichText::new(
                                    fallback
                                        .detail
                                        .as_deref()
                                        .unwrap_or("Run without hardware (PC audio rig)"),
                                )
                                .size(12.0)
                                .color(theme::MUTED),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(
                                    RichText::new("Open Standalone").strong(),
                                ))
                                .clicked()
                            {
                                action = Some(PickerAction::Open(fallback.clone()));
                            }
                        });
                    });
                });

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Rescan Devices").clicked() {
                    action = Some(PickerAction::Rescan);
                }
            });
        });
    });

    action
}

/// Action from the top-bar Device Switcher dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitcherAction {
    SwitchTo(Candidate),
    Rescan,
}

/// Top-bar dropdown next to the OpenRig brand badge listing every connected supported device
/// plus the Standalone fallback.
pub fn show_device_switcher(
    ui: &mut egui::Ui,
    active_label: &str,
    targets: &[SwitchTarget],
) -> Option<SwitcherAction> {
    let mut action = None;
    let btn_label = format!("{active_label} v");
    ui.menu_button(
        RichText::new(btn_label).size(12.5).strong().color(theme::CYAN),
        |ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new("Switch Device").size(11.0).color(theme::MUTED));
            ui.separator();
            for t in targets {
                let in_use = t.claim == ClaimStatus::InUseByOtherWindow;
                let suffix = if t.is_current {
                    " (active)"
                } else if in_use {
                    " (in use)"
                } else {
                    ""
                };
                let text = format!("{}{}", t.candidate.label, suffix);
                let resp = ui.add_enabled(
                    !t.is_current && !in_use,
                    egui::Button::new(RichText::new(text).color(if t.is_current {
                        theme::OK
                    } else if in_use {
                        theme::MUTED
                    } else {
                        theme::TEXT
                    }))
                    .frame(false),
                );
                if resp.clicked() {
                    action = Some(SwitcherAction::SwitchTo(t.candidate.clone()));
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("Rescan devices").clicked() {
                action = Some(SwitcherAction::Rescan);
                ui.close_menu();
            }
        },
    );
    action
}

/// Action from the Standalone hot-plug banner when a supported physical pedal plugs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotplugBannerAction {
    OpenHere,
    OpenNewWindow,
    Ignore,
}

pub fn show_hotplug_banner(ui: &mut egui::Ui, candidate: &Candidate) -> Option<HotplugBannerAction> {
    let mut act = None;
    egui::Frame::default()
        .fill(Color32::from_rgb(22, 42, 52))
        .stroke(egui::Stroke::new(1.0_f32, theme::CYAN))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} connected", candidate.label))
                        .strong()
                        .color(theme::TEXT),
                );
                if let Some(detail) = &candidate.detail {
                    ui.label(RichText::new(detail).size(12.0).color(theme::MUTED));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Ignore").clicked() {
                        act = Some(HotplugBannerAction::Ignore);
                    }
                    if ui.button("Open in new window").clicked() {
                        act = Some(HotplugBannerAction::OpenNewWindow);
                    }
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Open here").strong().color(theme::CYAN),
                        ))
                        .clicked()
                    {
                        act = Some(HotplugBannerAction::OpenHere);
                    }
                });
            });
        });
    act
}
