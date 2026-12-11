//! Clean, calm centered GitHub Auto-Updater modal shared across all OpenRig apps.

use crate::theme;
use crate::updater::{ReleaseInfo, UpdateStatus, Updater};
use crate::widgets::{card, status_badge};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Vec2};

const CARD_W: f32 = 460.0;
const CARD_PAD: f32 = 12.0;

/// User action emitted by the updater modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdaterAction {
    CheckNow,
    DownloadAndInstall,
    /// Linux: swap in the freshly built version and relaunch.
    RestartToUpdate,
    /// Linux: stop the running rebuild.
    CancelBuild,
    /// Linux: go on despite local edits, as offered (keep them, or set them aside).
    UpdateAnyway,
    /// Android: stop the download, or the wait for "Install unknown apps".
    #[cfg(target_os = "android")]
    CancelDownload,
    /// Android: open the "Install unknown apps" settings screen for this app.
    #[cfg(target_os = "android")]
    OpenInstallSettings,
    /// Android: install the downloaded update, or try again after a failure.
    #[cfg(target_os = "android")]
    Install,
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
            | UpdateStatus::Building { .. }
    ) {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    // As wide as the window leaves room for: a phone held upright (desktop windows are wider).
    let card_w = CARD_W.min(ctx.screen_rect().width() - 2.0 * CARD_PAD - 32.0).max(240.0);
    // How a release is named: its tag; on Android its full build (`v1.4.81-android.3`).
    #[cfg(target_os = "android")]
    let shown = |info: &ReleaseInfo| updater.release_label(info);
    #[cfg(not(target_os = "android"))]
    let shown = |info: &ReleaseInfo| info.tag.clone();

    let cfg = updater.config().clone();
    let current_version = cfg.current_version_tag();
    let cyan = theme::CYAN;
    let slug = cfg.repo_slug();
    let releases_url = cfg.releases_page_url();
    let github_url = match &status {
        UpdateStatus::Available(info)
        | UpdateStatus::Downloading { info, .. }
        | UpdateStatus::Building { info, .. }
        | UpdateStatus::Built { info, .. } => info.html_url.clone(),
        #[cfg(target_os = "android")]
        UpdateStatus::ReadyToInstall { info, .. }
        | UpdateStatus::Installing { info, .. }
        | UpdateStatus::InstallFailed { info: Some(info), .. } => info.html_url.clone(),
        _ => releases_url.clone(),
    };

    let (badge_text, badge_col) = match &status {
        UpdateStatus::Idle => ("READY".to_string(), theme::MUTED),
        UpdateStatus::Checking => ("CHECKING…".to_string(), cyan),
        UpdateStatus::UpToDate { .. } => ("UP TO DATE".to_string(), theme::OK),
        UpdateStatus::Available(info) => (format!("UPDATE AVAILABLE: {}", shown(info)), cyan),
        UpdateStatus::Downloading { .. } => ("DOWNLOADING…".to_string(), cyan),
        UpdateStatus::ReadyToRestart { .. } => ("RESTARTING…".to_string(), theme::OK),
        UpdateStatus::Building { .. } => ("BUILDING…".to_string(), cyan),
        UpdateStatus::Built { .. } => ("READY TO RESTART".to_string(), theme::OK),
        UpdateStatus::ManualSteps { .. } => ("ACTION NEEDED".to_string(), theme::WARN),
        UpdateStatus::Error(_) => ("CHECK FAILED".to_string(), theme::ERR),
        #[cfg(target_os = "android")]
        UpdateStatus::ReadyToInstall { .. } => ("READY TO INSTALL".to_string(), theme::OK),
        #[cfg(target_os = "android")]
        UpdateStatus::Installing { .. } => ("INSTALLING…".to_string(), cyan),
        #[cfg(target_os = "android")]
        UpdateStatus::InstallFailed { .. } => ("NOT INSTALLED".to_string(), theme::ERR),
    };
    #[cfg(target_os = "android")]
    let needs_permission = updater.needs_install_permission();

    let layout = crate::layout::get(ctx);
    let touch = layout.touch;
    let btn_h = if touch { 40.0 } else { 28.0 };

    let mut open = updater.open;
    let mut close_clicked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut action = None;

    // Dimmed clickable backdrop: tapping/clicking outside closes the updater easily on touch.
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("updater_modal_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, 120),
            );
            if resp.clicked() {
                close_clicked = true;
            }
        });

    let mut win = egui::Window::new("OpenRig Updater - by askit.fun")
        .id(egui::Id::new("openrig_updater_window"))
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(card_w + 24.0);
    if touch {
        win = win.title_bar(false);
    } else {
        win = win.open(&mut open);
    }

    crate::adaptive::sheet_window(layout, ctx, win)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            if touch {
                ui.horizontal(|ui| {
                    ui.set_min_width(card_w);
                    ui.label(
                        RichText::new("OpenRig Updater")
                            .strong()
                            .size(16.0)
                            .color(theme::TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("Close").min_size(Vec2::new(88.0, btn_h)))
                            .clicked()
                        {
                            close_clicked = true;
                        }
                    });
                });
            }

            card(
                ui,
                card_w,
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
                        card_w,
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
                        card_w,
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
                        card_w,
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
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("New version {} available", shown(info)))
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
                            let what = if cfg!(target_os = "linux") {
                                "Rebuilds this copy from source in the background (git + cargo). You can keep playing while it builds.".to_string()
                            } else {
                                let size_str = if info.asset_size > 0 {
                                    format!(" · {}", fmt_mb(info.asset_size))
                                } else {
                                    String::new()
                                };
                                format!("Asset: {}{size_str}", info.asset_name)
                            };
                            ui.label(RichText::new(what).size(11.5).color(theme::MUTED));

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
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Updating to {} ({})",
                                    shown(info), info.asset_name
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
                    #[cfg(target_os = "android")]
                    if needs_permission && install_permission_card(ui, card_w, &cfg.product_name, true) {
                        action = Some(UpdaterAction::OpenInstallSettings);
                    }
                }
                UpdateStatus::ReadyToRestart { version } => {
                    card(
                        ui,
                        card_w,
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
                UpdateStatus::Building { info, done, total, phase } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!("Building {} from source", info.tag))
                                    .strong()
                                    .size(12.5)
                                    .color(theme::TEXT),
                            );
                            // Cargo.lock's package count is an estimate, so never show 100% early.
                            let frac = if *total > 0 {
                                (*done as f32 / *total as f32).clamp(0.0, 0.99)
                            } else {
                                0.0
                            };
                            let bar_text = if *total > 0 {
                                format!("{}% · {done} of ~{total} crates", (frac * 100.0).round() as u32)
                            } else {
                                "Preparing…".to_string()
                            };
                            ui.add_space(2.0);
                            ui.add(egui::ProgressBar::new(frac).text(bar_text).animate(true));
                            ui.label(RichText::new(phase).size(11.5).color(cyan));
                            ui.label(
                                RichText::new("OpenRig keeps running meanwhile. You'll restart once it's built.")
                                    .size(11.0)
                                    .color(theme::MUTED),
                            );
                        },
                    );
                }
                UpdateStatus::Built { info, note } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x22, 0x1d),
                        theme::OK.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!("{} is built and ready", info.tag))
                                    .strong()
                                    .size(12.5)
                                    .color(theme::OK),
                            );
                            ui.label(
                                RichText::new("Restart to switch to it. OpenRig closes and reopens in about a second.")
                                    .size(11.5)
                                    .color(theme::TEXT),
                            );
                            if let Some(note) = note {
                                ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
                            }
                        },
                    );
                }
                UpdateStatus::ManualSteps { reason, details, commands, anyway } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x26, 0x22, 0x18),
                        theme::WARN.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new("Nothing was changed")
                                    .strong()
                                    .size(12.5)
                                    .color(theme::WARN),
                            );
                            ui.label(RichText::new(reason).size(11.5).color(theme::TEXT));
                            for d in details {
                                ui.label(RichText::new(format!("  {d}")).monospace().size(11.0).color(theme::MUTED));
                            }
                            ui.add_space(2.0);
                            egui::Frame::NONE
                                .fill(theme::BG)
                                .stroke(Stroke::new(1.0_f32, theme::LINE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(egui::Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(commands).monospace().size(11.0).color(theme::TEXT),
                                        )
                                        .wrap(),
                                    );
                                });
                            if ui.button("Copy commands").clicked() {
                                ui.ctx().copy_text(commands.clone());
                            }
                            if let Some(a) = anyway {
                                ui.label(
                                    RichText::new(format!("{}: {}", a.label, a.hint))
                                        .size(11.0)
                                        .color(theme::MUTED),
                                );
                            }
                        },
                    );
                }
                UpdateStatus::Error(err) => {
                    card(
                        ui,
                        card_w,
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
                #[cfg(target_os = "android")]
                UpdateStatus::ReadyToInstall { info, note } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x22, 0x1d),
                        theme::OK.gamma_multiply(0.55),
                        |ui| {
                            ui.label(
                                RichText::new(format!("{} is downloaded and verified", shown(info)))
                                    .strong()
                                    .size(12.5)
                                    .color(theme::OK),
                            );
                            if let Some(note) = note {
                                ui.label(RichText::new(note).size(11.5).color(theme::TEXT));
                            } else if !needs_permission {
                                ui.label(
                                    RichText::new("Tap Install to update. Android may ask you to confirm.")
                                        .size(11.5)
                                        .color(theme::TEXT),
                                );
                            }
                        },
                    );
                    if needs_permission {
                        install_permission_card(ui, card_w, &cfg.product_name, false);
                    }
                }
                #[cfg(target_os = "android")]
                UpdateStatus::Installing { info, phase } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x17, 0x20, 0x29),
                        cyan.gamma_multiply(0.55),
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(format!("Installing {}", shown(info)))
                                        .strong()
                                        .size(12.5)
                                        .color(theme::TEXT),
                                );
                            });
                            ui.label(RichText::new(phase).size(11.5).color(cyan));
                            ui.label(
                                RichText::new("The app closes while Android replaces it. If it doesn't reopen by itself, open it again.")
                                    .size(11.0)
                                    .color(theme::MUTED),
                            );
                        },
                    );
                }
                #[cfg(target_os = "android")]
                UpdateStatus::InstallFailed { title, detail, .. } => {
                    card(
                        ui,
                        card_w,
                        CARD_PAD,
                        Color32::from_rgb(0x28, 0x1b, 0x1b),
                        theme::ERR.gamma_multiply(0.55),
                        |ui| {
                            ui.label(RichText::new(title).strong().size(12.5).color(theme::ERR));
                            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(detail).size(11.5).color(theme::TEXT)).wrap());
                            });
                        },
                    );
                }
            }

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.set_min_width(card_w);
                if ui
                    .add(egui::Button::new("View on GitHub").min_size(Vec2::new(112.0, btn_h)))
                    .on_hover_text(&github_url)
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(&github_url));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Close").min_size(Vec2::new(if touch { 88.0 } else { 72.0 }, btn_h)))
                        .clicked()
                    {
                        close_clicked = true;
                    }

                    match &status {
                        UpdateStatus::Available(_) => {
                            let dl_btn = egui::Button::new(
                                RichText::new(updater.install_label())
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                            .min_size(Vec2::new(148.0, btn_h));
                            if ui.add(dl_btn).clicked() {
                                action = Some(UpdaterAction::DownloadAndInstall);
                            }
                        }
                        UpdateStatus::Built { .. } => {
                            let restart_btn = egui::Button::new(
                                RichText::new("Restart to update").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x1b, 0x6f, 0x4b))
                            .min_size(Vec2::new(148.0, btn_h));
                            if ui.add(restart_btn).clicked() {
                                action = Some(UpdaterAction::RestartToUpdate);
                            }
                        }
                        UpdateStatus::Building { .. } => {
                            if ui
                                .add(egui::Button::new("Cancel build").min_size(Vec2::new(104.0, btn_h)))
                                .on_hover_text("Stop the build. The running app is untouched; you can update again later.")
                                .clicked()
                            {
                                action = Some(UpdaterAction::CancelBuild);
                            }
                        }
                        UpdateStatus::ManualSteps { anyway: Some(a), .. } => {
                            let anyway_btn = egui::Button::new(
                                RichText::new(&a.label).strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x8a, 0x5c, 0x14))
                            .min_size(Vec2::new(148.0, btn_h));
                            if ui.add(anyway_btn).on_hover_text(&a.hint).clicked() {
                                action = Some(UpdaterAction::UpdateAnyway);
                            }
                        }
                        UpdateStatus::Idle
                        | UpdateStatus::UpToDate { .. }
                        | UpdateStatus::ManualSteps { anyway: None, .. }
                        | UpdateStatus::Error(_) => {
                            let check_btn = egui::Button::new(
                                RichText::new("Check Now").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x28, 0x35, 0x42))
                            .min_size(Vec2::new(96.0, btn_h));
                            if ui.add(check_btn).clicked() {
                                action = Some(UpdaterAction::CheckNow);
                            }
                        }
                        UpdateStatus::Checking | UpdateStatus::ReadyToRestart { .. } => {}
                        #[cfg(not(target_os = "android"))]
                        UpdateStatus::Downloading { .. } => {}
                        #[cfg(target_os = "android")]
                        UpdateStatus::Downloading { .. } => {
                            if ui
                                .add(egui::Button::new("Cancel").min_size(Vec2::new(84.0, btn_h)))
                                .on_hover_text("Stop the download. Nothing is installed; you can update later.")
                                .clicked()
                            {
                                action = Some(UpdaterAction::CancelDownload);
                            }
                        }
                        #[cfg(target_os = "android")]
                        UpdateStatus::ReadyToInstall { .. } => {
                            let (label, act) = if needs_permission {
                                ("Open settings", UpdaterAction::OpenInstallSettings)
                            } else {
                                ("Install", UpdaterAction::Install)
                            };
                            let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                                .fill(Color32::from_rgb(0x1b, 0x6f, 0x4b))
                                .min_size(Vec2::new(120.0, btn_h));
                            if ui.add(btn).clicked() {
                                action = Some(act);
                            }
                            if needs_permission
                                && ui
                                    .add(egui::Button::new("Cancel").min_size(Vec2::new(72.0, btn_h)))
                                    .on_hover_text("Don't install now. You can update later.")
                                    .clicked()
                            {
                                action = Some(UpdaterAction::CancelDownload);
                            }
                        }
                        #[cfg(target_os = "android")]
                        UpdateStatus::Installing { .. } => {}
                        #[cfg(target_os = "android")]
                        UpdateStatus::InstallFailed { info, .. } => {
                            let (label, act) = if info.is_some() {
                                ("Try again", UpdaterAction::Install)
                            } else {
                                ("Check Now", UpdaterAction::CheckNow)
                            };
                            let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                                .fill(Color32::from_rgb(0x28, 0x35, 0x42))
                                .min_size(Vec2::new(96.0, btn_h));
                            if ui.add(btn).clicked() {
                                action = Some(act);
                            }
                        }
                    }
                });
            });
        });

    updater.open = open && !close_clicked;
    action
}

/// Android: why the update waits for "Install unknown apps", and what to do. `meanwhile`: the
/// download is still running (the card then has its own "Open settings" button; returns whether it
/// was tapped).
#[cfg(target_os = "android")]
fn install_permission_card(ui: &mut egui::Ui, card_w: f32, product: &str, meanwhile: bool) -> bool {
    let mut open = false;
    card(
        ui,
        card_w,
        CARD_PAD,
        Color32::from_rgb(0x26, 0x22, 0x18),
        theme::WARN.gamma_multiply(0.55),
        |ui| {
            ui.label(
                RichText::new("Android needs your OK once")
                    .strong()
                    .size(12.5)
                    .color(theme::WARN),
            );
            let then = if meanwhile {
                "While it downloads, tap Open settings"
            } else {
                "Tap Open settings"
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Updates install from inside {product}, so Android asks you to allow \"Install unknown apps\" for it. {then}, turn on \"Allow from this source\", then come back here: the update installs by itself."
                    ))
                    .size(11.5)
                    .color(theme::TEXT),
                )
                .wrap(),
            );
            if meanwhile && ui.button("Open settings").clicked() {
                open = true;
            }
        },
    );
    open
}
