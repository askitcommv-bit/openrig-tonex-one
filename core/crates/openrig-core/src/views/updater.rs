//! Clean, calm centered GitHub Auto-Updater modal shared across all OpenRig apps.

use crate::theme;
use crate::updater::{UpdateStatus, Updater};
use crate::widgets::{card, status_badge};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Vec2};

const CARD_W: f32 = 460.0;
const CARD_PAD: f32 = 12.0;

/// User action emitted by the updater modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdaterAction {
    CheckNow,
    DownloadAndInstall,
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

pub fn show(ctx: &egui::Context, updater: &mut Updater) -> Option<UpdaterAction> {
    if !updater.open {
        return None;
    }

    let status = updater.status();
    if matches!(
        status,
        UpdateStatus::Checking
            | UpdateStatus::Downloading { .. }
            | UpdateStatus::ReadyToRestart { .. }
    ) {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    let cfg = updater.config().clone();
    let current_version = cfg.current_version_tag();
    let cyan = theme::CYAN;
    let slug = cfg.repo_slug();
    let releases_url = cfg.releases_page_url();
    let github_url = match &status {
        UpdateStatus::Available(info) | UpdateStatus::Downloading { info, .. } => {
            info.html_url.clone()
        }
        _ => releases_url.clone(),
    };

    let (badge_text, badge_col) = match &status {
        UpdateStatus::Idle => ("READY".to_string(), theme::MUTED),
        UpdateStatus::Checking => ("CHECKING…".to_string(), cyan),
        UpdateStatus::UpToDate { .. } => ("UP TO DATE".to_string(), theme::OK),
        UpdateStatus::Available(info) => (format!("UPDATE AVAILABLE: {}", info.tag), cyan),
        UpdateStatus::Downloading { .. } => ("DOWNLOADING…".to_string(), cyan),
        UpdateStatus::ReadyToRestart { .. } => ("RESTARTING…".to_string(), theme::OK),
        UpdateStatus::Error(_) => ("CHECK FAILED".to_string(), theme::ERR),
    };

    let mut open = updater.open;
    let mut close_clicked = false;
    let mut action = None;

    egui::Window::new("OpenRig Updater — by askit.fun")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(CARD_W + 24.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            card(
                ui,
                CARD_W,
                CARD_PAD,
                Color32::from_rgb(0x1a, 0x1f, 0x27),
                badge_col.gamma_multiply(0.45),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} {current_version}", cfg.product_name))
                                .strong()
                                .size(13.5)
                                .color(theme::TEXT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            status_badge(ui, &badge_text, badge_col);
                        });
                    });
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("GitHub repository:")
                                .size(11.5)
                                .color(theme::MUTED),
                        );
                        ui.hyperlink_to(RichText::new(&slug).size(11.5).color(cyan), &releases_url)
                            .on_hover_text("Open GitHub Releases page in your browser");
                    });
                },
            );

            match &status {
                UpdateStatus::Idle => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x18, 0x1b, 0x21),
                        theme::LINE,
                        |ui| {
                            ui.label(
                                RichText::new("Click Check Now to check GitHub for a newer release.")
                                    .size(12.0)
                                    .color(theme::MUTED),
                            );
                        },
                    );
                }
                UpdateStatus::Checking => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.45),
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Contacting GitHub Releases…")
                                        .size(12.5)
                                        .color(theme::TEXT),
                                );
                            });
                        },
                    );
                }
                UpdateStatus::UpToDate { checked_at, note } => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x22, 0x1d),
                        theme::OK.gamma_multiply(0.45),
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "You're running the latest version ({current_version})."
                                ))
                                .strong()
                                .size(12.5)
                                .color(theme::OK),
                            );
                            if let Some(n) = note {
                                ui.label(RichText::new(n).size(11.5).color(theme::MUTED));
                            }
                            ui.label(
                                RichText::new(format!("Last checked at {checked_at}"))
                                    .size(11.0)
                                    .color(theme::MUTED),
                            );
                        },
                    );
                }
                UpdateStatus::Available(info) => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("New version {} available", info.tag))
                                        .strong()
                                        .size(13.5)
                                        .color(theme::TEXT),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if info.sha256_url.is_some() {
                                            status_badge(ui, "SHA-256", theme::OK);
                                        }
                                    },
                                );
                            });
                            let size_str = if info.asset_size > 0 {
                                format!(" · {}", fmt_mb(info.asset_size))
                            } else {
                                String::new()
                            };
                            ui.label(
                                RichText::new(format!("Asset: {}{size_str}", info.asset_name))
                                    .size(11.5)
                                    .color(theme::MUTED),
                            );

                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Release Notes")
                                    .strong()
                                    .size(11.5)
                                    .color(theme::TEXT),
                            );
                            egui::Frame::NONE
                                .fill(theme::BG)
                                .stroke(Stroke::new(1.0_f32, theme::LINE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(egui::Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    egui::ScrollArea::vertical()
                                        .max_height(190.0)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            let body = if info.notes.is_empty() {
                                                "No release notes provided."
                                            } else {
                                                info.notes.as_str()
                                            };
                                            ui.label(
                                                RichText::new(body)
                                                    .size(11.5)
                                                    .color(theme::TEXT),
                                            );
                                        });
                                });
                        },
                    );
                }
                UpdateStatus::Downloading {
                    info,
                    downloaded,
                    total,
                    phase,
                } => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Updating to {} ({})",
                                    info.tag, info.asset_name
                                ))
                                .strong()
                                .size(12.5)
                                .color(theme::TEXT),
                            );
                            let frac = if *total > 0 {
                                (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let bar_text = if *total > 0 {
                                let pct = (frac * 100.0).round() as u32;
                                format!("{pct}% · {} / {}", fmt_mb(*downloaded), fmt_mb(*total))
                            } else {
                                fmt_mb(*downloaded)
                            };
                            ui.add_space(2.0);
                            ui.add(egui::ProgressBar::new(frac).text(bar_text).animate(true));
                            ui.label(RichText::new(phase).size(11.5).color(cyan));
                        },
                    );
                }
                UpdateStatus::ReadyToRestart { version } => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x22, 0x1d),
                        theme::OK.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Update {version} is verified — restarting OpenRig…"
                                ))
                                .strong()
                                .size(12.5)
                                .color(theme::OK),
                            );
                        },
                    );
                }
                UpdateStatus::Error(err) => {
                    card(
                        ui,
                        CARD_W,
                        CARD_PAD,
                        Color32::from_rgb(0x28, 0x1b, 0x1b),
                        theme::ERR.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new("Update check failed")
                                    .strong()
                                    .size(12.5)
                                    .color(theme::ERR),
                            );
                            ui.label(RichText::new(err).size(11.5).color(theme::TEXT));
                        },
                    );
                }
            }

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.set_min_width(CARD_W);
                if ui
                    .add(egui::Button::new("View on GitHub").min_size(Vec2::new(112.0, 28.0)))
                    .on_hover_text(&github_url)
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(&github_url));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Close").min_size(Vec2::new(72.0, 28.0)))
                        .clicked()
                    {
                        close_clicked = true;
                    }

                    match &status {
                        #[cfg(windows)]
                        UpdateStatus::Available(_) => {
                            let dl_btn = egui::Button::new(
                                RichText::new("Download & Restart")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                            .min_size(Vec2::new(148.0, 28.0));
                            if ui.add(dl_btn).clicked() {
                                action = Some(UpdaterAction::DownloadAndInstall);
                            }
                        }
                        #[cfg(not(windows))]
                        UpdateStatus::Available(_) => {
                            let open_btn = egui::Button::new(
                                RichText::new("Open Release")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                            .min_size(Vec2::new(124.0, 28.0));
                            if ui.add(open_btn).clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab(&github_url));
                            }
                        }
                        UpdateStatus::Idle
                        | UpdateStatus::UpToDate { .. }
                        | UpdateStatus::Error(_) => {
                            let check_btn = egui::Button::new(
                                RichText::new("Check Now").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x28, 0x35, 0x42))
                            .min_size(Vec2::new(96.0, 28.0));
                            if ui.add(check_btn).clicked() {
                                action = Some(UpdaterAction::CheckNow);
                            }
                        }
                        UpdateStatus::Checking
                        | UpdateStatus::Downloading { .. }
                        | UpdateStatus::ReadyToRestart { .. } => {}
                    }
                });
            });
        });

    updater.open = open && !close_clicked;
    action
}
