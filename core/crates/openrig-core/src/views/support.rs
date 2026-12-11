//! Hardware-agnostic Support & About OpenRig UI:
//! - Crisp vector heart button for the top bar
//! - One-time welcome card for the left sidebar
//! - Centered Support & About modal with dimmed backdrop, shout-outs wall, and parameterized credits

use crate::meta::{AppMeta, LicenseNotice};
use crate::support::{
    self, format_meta, frequency_badge, is_recurring, Shoutout, Support, SUPPORT_HOST, SUPPORT_URL,
};
use crate::theme;
use crate::widgets::paint_heart;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};

pub const HEART_COLOR: Color32 = theme::HEART;
const HEART_HOVER_COLOR: Color32 = Color32::from_rgb(0xf4, 0x4b, 0x4f);
const PRIMARY_FILL: Color32 = Color32::from_rgb(0xc8, 0x2c, 0x32);
const BODY_TEXT: Color32 = Color32::from_rgb(0xc8, 0xce, 0xd8);
const LINK_COLOR: Color32 = Color32::from_rgb(0x88, 0xc8, 0xe8);

/// Action triggered from the one-time welcome card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeAction {
    OpenSupportPageAndDismiss,
    Dismiss,
}

/// Action triggered from the Support & About modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportModalAction {
    OpenSupportPage,
    Close,
}

/// Red heart icon button for the top bar; optically centered to the text baseline.
/// Returns `true` when clicked.
pub fn top_bar_heart_button(ui: &mut egui::Ui, modal_open: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let hovered = resp.hovered();
    if hovered || modal_open {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::CARD_HOVER);
    }
    let col = if hovered || modal_open {
        HEART_HOVER_COLOR
    } else {
        HEART_COLOR
    };
    paint_heart(
        ui.painter(),
        pos2(rect.center().x, rect.center().y),
        13.0,
        col,
    );

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(
            "Support & About OpenRig — OpenRig is free. See supporters' shout-outs, credits, or support it yourself.",
        )
        .clicked()
}

/// One-time welcome card shown at the bottom of the left sidebar until dismissed once.
pub fn show_welcome_card(ui: &mut egui::Ui, meta: &AppMeta) -> Option<WelcomeAction> {
    let mut action = None;
    egui::Frame::NONE
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;

                ui.horizontal(|ui| {
                    let (heart_rect, _) =
                        ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    paint_heart(
                        ui.painter(),
                        pos2(heart_rect.center().x, heart_rect.center().y - 1.0),
                        12.5,
                        HEART_COLOR,
                    );
                    ui.label(
                        RichText::new("OpenRig is free")
                            .strong()
                            .size(13.0)
                            .color(theme::TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let x_btn = ui
                            .add(
                                egui::Button::new(
                                    RichText::new("×").size(14.0).color(theme::MUTED),
                                )
                                .frame(false)
                                .min_size(vec2(18.0, 18.0)),
                            )
                            .on_hover_text("Close");
                        if x_btn.clicked() {
                            action = Some(WelcomeAction::Dismiss);
                        }
                    });
                });

                ui.label(
                    RichText::new(
                        "No ads, no tracking, nothing to pay. If it's useful to you, you can support its development.",
                    )
                    .size(11.5)
                    .color(BODY_TEXT),
                );
                ui.label(
                    RichText::new(
                        "OpenRig only asks this once. The heart at the top opens About, Credits & shout-outs anytime.",
                    )
                    .size(10.8)
                    .italics()
                    .color(theme::MUTED),
                );

                if !meta.welcome_credits.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new("Built on").size(10.5).color(theme::MUTED));
                        for (idx, link) in meta.welcome_credits.iter().enumerate() {
                            if idx > 0 {
                                ui.label(RichText::new("&").size(10.5).color(theme::MUTED));
                            }
                            ui.hyperlink_to(
                                RichText::new(&link.label).size(10.5).color(LINK_COLOR),
                                &link.url,
                            )
                            .on_hover_text(&link.hover);
                        }
                    });
                }

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let support_btn = egui::Button::new(
                        RichText::new("Support OpenRig")
                            .strong()
                            .size(11.5)
                            .color(Color32::WHITE),
                    )
                    .fill(PRIMARY_FILL)
                    .min_size(vec2(0.0, 24.0));
                    if ui.add(support_btn).clicked() {
                        action = Some(WelcomeAction::OpenSupportPageAndDismiss);
                    }
                    let not_now_btn = egui::Button::new(
                        RichText::new("Not now").size(11.5).color(theme::MUTED),
                    )
                    .min_size(vec2(0.0, 24.0));
                    if ui.add(not_now_btn).clicked() {
                        action = Some(WelcomeAction::Dismiss);
                    }
                });
            });
        });
    action
}

/// Centered Support & About OpenRig modal with dimmed backdrop, shout-outs wall, and credits.
pub fn show_modal(
    ctx: &egui::Context,
    meta: &AppMeta,
    support: &mut Support,
) -> Option<SupportModalAction> {
    show_modal_with_licenses(ctx, meta, support, &[])
}

/// Centered Support & About OpenRig modal with optional collapsible open-source license notices.
pub fn show_modal_with_licenses(
    ctx: &egui::Context,
    meta: &AppMeta,
    support: &mut Support,
    license_notices: &[LicenseNotice],
) -> Option<SupportModalAction> {
    if !support.open {
        return None;
    }

    let snap = support.wall_snapshot();
    if snap.loading {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    let mut should_close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut open_page = false;

    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("support_modal_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, 150),
            );
            if resp.clicked() {
                should_close = true;
            }
        });

    let modal_w = 540.0_f32.min((screen.width() - 32.0).max(320.0));
    let max_modal_h = (screen.height() * 0.88).max(360.0);
    let max_wall_h = (screen.height() * 0.34).clamp(130.0, 280.0);
    let focus_primary = support.take_just_opened();

    let frame = egui::Frame::window(&ctx.style())
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(18));

    crate::adaptive::sheet_window(crate::layout::get(ctx), ctx, egui::Window::new("Support & About OpenRig")
        .id(egui::Id::new("support_openrig_modal"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .default_width(modal_w)
        .max_width(modal_w)
        .max_height(max_modal_h)
        .frame(frame))
        .show(ctx, |ui| {
            ui.set_width(modal_w - 36.0);
            ui.spacing_mut().item_spacing.y = 9.0;

            ui.horizontal(|ui| {
                let (heart_rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                paint_heart(
                    ui.painter(),
                    pos2(heart_rect.center().x, heart_rect.center().y - 1.0),
                    17.5,
                    HEART_COLOR,
                );
                ui.label(
                    RichText::new("Support & About OpenRig")
                        .strong()
                        .size(17.5)
                        .color(theme::TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} · MIT · askit.fun", meta.version_tag()))
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                });
            });

            ui.label(
                RichText::new(
                    "OpenRig is free, with no ads and no tracking. Support from the people who use it keeps it that way and pays for the time that goes into it.",
                )
                .size(12.5)
                .color(BODY_TEXT),
            );

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let primary_btn = egui::Button::new(
                    RichText::new("Support OpenRig")
                        .strong()
                        .size(13.0)
                        .color(Color32::WHITE),
                )
                .fill(PRIMARY_FILL)
                .min_size(Vec2::new(142.0, 30.0));
                let primary_resp = ui.add(primary_btn);
                if focus_primary {
                    primary_resp.request_focus();
                }
                if primary_resp.clicked() {
                    open_page = true;
                }

                let link_galley = ui.painter().layout_no_wrap(
                    SUPPORT_HOST.to_string(),
                    egui::FontId::proportional(12.0),
                    theme::MUTED,
                );
                let (link_rect, link_resp) =
                    ui.allocate_exact_size(link_galley.size() + vec2(4.0, 4.0), Sense::click());
                let link_col = if link_resp.hovered() {
                    theme::TEXT
                } else {
                    theme::MUTED
                };
                let link_galley = ui.painter().layout_no_wrap(
                    SUPPORT_HOST.to_string(),
                    egui::FontId::proportional(12.0),
                    link_col,
                );
                let text_pos = pos2(
                    link_rect.left() + 2.0,
                    link_rect.center().y - link_galley.size().y * 0.5,
                );
                ui.painter().galley(text_pos, link_galley, link_col);
                let under_y = link_rect.bottom() - 2.0;
                ui.painter().line_segment(
                    [
                        pos2(link_rect.left() + 2.0, under_y),
                        pos2(link_rect.right() - 2.0, under_y),
                    ],
                    Stroke::new(1.0_f32, link_col.gamma_multiply(0.8)),
                );
                let link_resp = link_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(SUPPORT_URL);
                if link_resp.clicked() {
                    open_page = true;
                }
            });

            ui.add_space(2.0);

            let shoutouts = snap
                .wall
                .as_ref()
                .map(|w| w.shoutouts.as_slice())
                .unwrap_or(&[]);
            let count = snap.wall.as_ref().map(|w| {
                if w.total > 0 {
                    w.total as usize
                } else {
                    w.shoutouts.len()
                }
            });

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Supporters' shout-outs")
                        .strong()
                        .size(13.0)
                        .color(theme::TEXT),
                );
                if let Some(c) = count.filter(|_| !shoutouts.is_empty()) {
                    ui.label(RichText::new(format!("({c})")).size(12.0).color(theme::MUTED));
                }
            });

            egui::Frame::NONE
                .fill(theme::BG)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(0, 2))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("support_shoutouts_wall_scroll")
                        .max_height(max_wall_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if shoutouts.is_empty() {
                                ui.add_space(20.0);
                                ui.vertical_centered(|ui| {
                                    if snap.loading {
                                        ui.horizontal(|ui| {
                                            ui.add_space((ui.available_width() * 0.34).max(8.0));
                                            ui.spinner();
                                            ui.label(
                                                RichText::new("Loading shout-outs…")
                                                    .size(12.0)
                                                    .color(theme::MUTED),
                                            );
                                        });
                                    } else {
                                        ui.label(
                                            RichText::new(
                                                "No shout-outs yet. Be among the first to support OpenRig.",
                                            )
                                            .size(12.0)
                                            .color(theme::MUTED),
                                        );
                                    }
                                });
                                ui.add_space(20.0);
                            } else {
                                for (idx, item) in shoutouts.iter().enumerate() {
                                    if idx > 0 {
                                        paint_subtle_divider(ui);
                                    }
                                    shoutout_row(ui, item);
                                }
                                if !snap.loading && !snap.live {
                                    if let Some(fetched_at) = snap
                                        .wall
                                        .as_ref()
                                        .map(|w| w.fetched_at)
                                        .filter(|&t| t > 0)
                                    {
                                        paint_subtle_divider(ui);
                                        egui::Frame::NONE
                                            .inner_margin(egui::Margin::symmetric(12, 7))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(support::stale_notice(
                                                        fetched_at,
                                                        support::now_ms(),
                                                    ))
                                                    .size(11.0)
                                                    .color(theme::MUTED),
                                                );
                                            });
                                    }
                                }
                            }
                        });
                });

            // Parameterized About & Credits card
            egui::Frame::NONE
                .fill(theme::BG)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(
                        RichText::new("About & Credits")
                            .strong()
                            .size(12.5)
                            .color(theme::TEXT),
                    );
                    for entry in &meta.credits {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(RichText::new("•").size(11.5).color(theme::MUTED));
                            ui.hyperlink_to(
                                RichText::new(&entry.name)
                                    .strong()
                                    .size(11.5)
                                    .color(LINK_COLOR),
                                &entry.url,
                            )
                            .on_hover_text(&entry.url);
                            ui.label(
                                RichText::new(format!("— {}", entry.description))
                                    .size(11.5)
                                    .color(BODY_TEXT),
                            );
                        });
                    }
                    if !meta.credits_footer.is_empty() {
                        ui.label(
                            RichText::new(&meta.credits_footer)
                                .size(10.5)
                                .color(theme::MUTED),
                        );
                    }
                    if !license_notices.is_empty() {
                        ui.add_space(2.0);
                        egui::CollapsingHeader::new(
                            RichText::new("MIT License Notices")
                                .size(11.0)
                                .strong()
                                .color(LINK_COLOR),
                        )
                        .id_salt("openrig_mit_license_notices")
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("openrig_mit_license_scroll")
                                .max_height(150.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (idx, lic) in license_notices.iter().enumerate() {
                                        if idx > 0 {
                                            ui.add_space(6.0);
                                            paint_subtle_divider(ui);
                                            ui.add_space(4.0);
                                        }
                                        ui.label(
                                            RichText::new(&lic.title)
                                                .strong()
                                                .size(11.0)
                                                .color(theme::TEXT),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&lic.text)
                                                    .monospace()
                                                    .size(9.8)
                                                    .color(theme::MUTED),
                                            )
                                            .wrap(),
                                        );
                                    }
                                });
                        });
                    }
                });

            ui.horizontal(|ui| {
                ui.set_width(ui.available_width());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Close").min_size(Vec2::new(76.0, 28.0)))
                        .clicked()
                    {
                        should_close = true;
                    }
                });
            });
        });

    if open_page {
        Some(SupportModalAction::OpenSupportPage)
    } else if should_close {
        Some(SupportModalAction::Close)
    } else {
        None
    }
}

fn paint_subtle_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(rect.left(), rect.center().y),
            pos2(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0_f32, theme::LINE.gamma_multiply(0.55)),
    );
}

fn shoutout_row(ui: &mut egui::Ui, s: &Shoutout) {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;

            let badge = frequency_badge(s);
            let recurring = is_recurring(s);
            let meta = format_meta(s);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(s.name.trim())
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );

                let (badge_col, badge_fill, badge_stroke) = if recurring {
                    (
                        HEART_COLOR,
                        HEART_COLOR.gamma_multiply(0.12),
                        HEART_COLOR.gamma_multiply(0.45),
                    )
                } else {
                    (theme::MUTED, Color32::TRANSPARENT, theme::LINE)
                };
                egui::Frame::NONE
                    .fill(badge_fill)
                    .stroke(Stroke::new(1.0_f32, badge_stroke))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(7, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(badge).size(10.5).color(badge_col));
                    });

                if !meta.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(meta).size(11.5).color(theme::MUTED));
                    });
                }
            });

            let msg = s.message.trim();
            if !msg.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("\"{msg}\""))
                            .size(12.0)
                            .color(BODY_TEXT),
                    )
                    .wrap()
                    .selectable(true),
                );
            }
        });
}
