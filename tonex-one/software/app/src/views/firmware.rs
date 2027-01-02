//! Clean, structured 3-step Firmware Manager (`1 → 2 → 3`) with locked uniform widths.
//!   Step 1 - Test in RAM (RAM Only, native USB HID FastSDP)
//!   Step 2 - Stock Firmware Backup (`Back Up Now` + `Restore Stock`)
//!   Step 3 — Install OpenRig to Pedal (Reversible anytime via Step 2)

use crate::flash_backup::BackupStatus;
use crate::flash_ops::{FlashOpKind, FlashOpStatus};
use crate::intent::Intent;
use crate::sdp::{FirmwareBootState, BUNDLED_FW_VERSION};
use crate::theme;
use crate::tonex::TonexManager;
use eframe::egui::{self, Color32, CornerRadius, Pos2, RichText, Stroke, Vec2};
use pod_midi::tonex::InstalledFirmware;

mod hw_check;
pub use hw_check::HwCheckUi;

/// The hardware check card is for testers, not public releases: a build with the `hw-check` feature,
/// or any pre-release (v1.5.17-pedal.10), so every platform's test build has it with no build flag.
const SHOW_HW_CHECK: bool = cfg!(feature = "hw-check") || is_prerelease(env!("CARGO_PKG_VERSION"));

const fn is_prerelease(version: &str) -> bool {
    let b = version.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'-' {
            return true;
        }
        i += 1;
    }
    false
}

const MODAL_W: f32 = 500.0;

/// The dialog's content width: [`MODAL_W`], narrower on a phone.
fn modal_w(ctx: &egui::Context) -> f32 {
    openrig_core::adaptive::dialog_width(ctx, MODAL_W)
}
const CARD_PAD_X: i8 = 14;
const CARD_PAD_Y: i8 = 11;
const BTN_H: f32 = 32.0;

#[derive(Clone, Copy)]
enum CardTone {
    Done,
    ActiveCyan,
    ActiveWarn,
    Locked,
}

impl CardTone {
    fn fill(self) -> Color32 {
        match self {
            Self::Done => Color32::from_rgb(0x1c, 0x20, 0x28),
            Self::ActiveCyan => Color32::from_rgb(0x16, 0x22, 0x2c),
            Self::ActiveWarn => Color32::from_rgb(0x23, 0x1e, 0x17),
            Self::Locked => Color32::from_rgb(0x17, 0x1a, 0x20),
        }
    }

    fn border(self) -> Color32 {
        match self {
            Self::Done => Color32::from_rgb(0x2e, 0x34, 0x40),
            Self::ActiveCyan => theme::CYAN.gamma_multiply(0.55),
            Self::ActiveWarn => theme::WARN.gamma_multiply(0.55),
            Self::Locked => Color32::from_rgb(0x26, 0x2b, 0x34),
        }
    }

    fn circle_bg(self) -> Color32 {
        match self {
            Self::Done => Color32::from_rgb(0x1f, 0x6b, 0x43),
            Self::ActiveCyan => Color32::from_rgb(0x19, 0x6f, 0x8a),
            Self::ActiveWarn => Color32::from_rgb(0x8e, 0x62, 0x18),
            Self::Locked => Color32::from_rgb(0x30, 0x35, 0x40),
        }
    }
}

#[derive(Clone, Copy)]
enum BtnStyle {
    PrimaryCyan,
    PrimaryWarn,
    Secondary,
    WarmCaution,
    Disabled,
}

impl BtnStyle {
    fn palette(self) -> (Color32, Color32, Color32) {
        // (fill, stroke, text)
        match self {
            Self::PrimaryCyan => (
                Color32::from_rgb(0x19, 0x6f, 0x8a),
                Color32::from_rgb(0x2c, 0x96, 0xb8),
                Color32::WHITE,
            ),
            Self::PrimaryWarn => (
                Color32::from_rgb(0x7c, 0x55, 0x15),
                Color32::from_rgb(0xb8, 0x83, 0x27),
                Color32::WHITE,
            ),
            Self::Secondary => (
                Color32::from_rgb(0x25, 0x2a, 0x34),
                Color32::from_rgb(0x3a, 0x42, 0x52),
                theme::TEXT,
            ),
            Self::WarmCaution => (
                Color32::from_rgb(0x2c, 0x20, 0x1d),
                Color32::from_rgb(0x6e, 0x3e, 0x30),
                Color32::from_rgb(0xf2, 0xc2, 0xb2),
            ),
            Self::Disabled => (
                Color32::from_rgb(0x1d, 0x20, 0x27),
                Color32::from_rgb(0x2a, 0x2f, 0x39),
                theme::MUTED,
            ),
        }
    }
}

fn pill(ui: &mut egui::Ui, label: &str, col: Color32) {
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.42)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).strong().size(10.0).color(col));
        });
}

fn step_card(ui: &mut egui::Ui, tone: CardTone, add_contents: impl FnOnce(&mut egui::Ui)) {
    let inner_w = modal_w(ui.ctx()) - (CARD_PAD_X as f32) * 2.0;
    egui::Frame::NONE
        .fill(tone.fill())
        .stroke(Stroke::new(1.0_f32, tone.border()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(CARD_PAD_X, CARD_PAD_Y))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 6.0;
            add_contents(ui);
        });
}

fn step_header(
    ui: &mut egui::Ui,
    num: &str,
    tone: CardTone,
    title: &str,
    title_col: Color32,
    badge: &str,
    badge_col: Color32,
) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(21.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 10.0, tone.circle_bg());
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            num,
            egui::FontId::proportional(11.5),
            Color32::WHITE,
        );
        ui.add_space(2.0);
        ui.label(RichText::new(title).strong().size(13.5).color(title_col));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            pill(ui, badge, badge_col);
        });
    });
}

fn action_button(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    enabled: bool,
    style: BtnStyle,
) -> egui::Response {
    let eff = if enabled { style } else { BtnStyle::Disabled };
    let (fill, stroke, text_col) = eff.palette();
    let btn = egui::Button::new(RichText::new(label).strong().size(12.5).color(text_col))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(6));
    ui.allocate_ui_with_layout(
        Vec2::new(width, BTN_H),
        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| ui.add_enabled(enabled, btn),
    )
    .inner
}

fn backup_disabled_reason(
    connected: bool,
    busy: bool,
    openrig_in_flash: bool,
    is_ble: bool,
    fw_label: &str,
) -> Option<String> {
    if is_ble {
        Some("Firmware Backup & Install require a direct USB-C connection.".to_string())
    } else if openrig_in_flash && connected {
        Some(
            "OpenRig is already installed in flash, not factory stock. Step 2 only backs up \
             factory stock firmware so Restore Stock stays safe. Use Load... to import your \
             stock backup, or Restore Stock first to take a fresh stock backup."
                .into(),
        )
    } else if !connected {
        Some(format!("Connect the pedal and boot {fw_label} in Step 1 first."))
    } else if busy {
        Some("Wait for the current firmware operation to finish.".into())
    } else {
        None
    }
}

fn inline_callout(ui: &mut egui::Ui, col: Color32, text: &str) {
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.32)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).size(11.0).color(col)).wrap());
        });
}

/// A stock backup that read fine except for a few flash bits that changed between reads (#31):
/// what they are, and Keep / Discard. It counts as the stock backup only once kept.
fn pending_backup_card(ui: &mut egui::Ui, busy: bool, path: &std::path::Path, notes: &[String], out: &mut Vec<Intent>) {
    const SHOWN: usize = 4;
    let col = theme::WARN;
    let n = notes.iter().filter(|l| !l.starts_with("...")).count().max(1);
    let more: usize = notes
        .iter()
        .find_map(|l| l.strip_prefix("... and ").and_then(|r| r.strip_suffix(" more")).and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    let bits = n + more;
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.32)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Backup saved · waiting for your OK").size(12.0).strong().color(col));
            ui.add_space(2.0);
            let what = if bits == 1 { "1 flash bit" } else { "some flash bits" };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} on this pedal read differently from one read to the next: a weak spot in the \
                         flash chip, which some pedals have. Each was saved as most of the pedal's 17 reads \
                         gave it, and Restore would put exactly that back. Keep this backup, or discard it \
                         and run Step 2 again.",
                        if bits == 1 { what.to_string() } else { format!("{bits} flash bits") }
                    ))
                    .size(11.0)
                    .color(theme::TEXT),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            for l in notes.iter().filter(|l| !l.starts_with("...")).take(SHOWN) {
                ui.label(RichText::new(l).size(10.5).monospace().color(theme::MUTED));
            }
            if bits > SHOWN {
                ui.label(RichText::new(format!("… and {} more (listed in the .sha256 file)", bits - SHOWN)).size(10.5).color(theme::MUTED));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new(RichText::new("Keep backup").strong()).fill(col.gamma_multiply(0.30)))
                    .on_hover_text("Use this backup for Restore Stock, the weak bits as listed")
                    .clicked()
                {
                    out.push(Intent::FirmwareSettleBackup(path.to_path_buf(), true));
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Discard"))
                    .on_hover_text("Delete this backup; then run Back Up Now to read the flash again")
                    .clicked()
                {
                    out.push(Intent::FirmwareSettleBackup(path.to_path_buf(), false));
                }
                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("backup.bin");
                if ui
                    .add(egui::Label::new(RichText::new(name).size(10.5).monospace().color(theme::MUTED)).truncate().sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Show in folder")
                    .clicked()
                {
                    out.push(Intent::FirmwareShowBackupFile(path.to_path_buf()));
                }
            });
        });
}

fn step_connector(ui: &mut egui::Ui, complete: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(modal_w(ui.ctx()), 14.0), egui::Sense::hover());
    let cx = rect.center().x;
    let col = if complete {
        theme::OK.gamma_multiply(0.65)
    } else {
        Color32::from_rgb(0x3a, 0x41, 0x4f)
    };
    let p = ui.painter();
    let y0 = rect.top() + 1.5;
    let y1 = rect.bottom() - 2.0;
    p.line_segment([Pos2::new(cx, y0), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
    p.line_segment([Pos2::new(cx - 3.8, y1 - 3.8), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
    p.line_segment([Pos2::new(cx + 3.8, y1 - 3.8), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
}

fn status_banner(
    ui: &mut egui::Ui,
    dot_col: Color32,
    headline: &str,
    subline: Option<&str>,
    right_pill: Option<(&str, Color32)>,
) {
    let inner_w = modal_w(ui.ctx()) - (CARD_PAD_X as f32) * 2.0;
    egui::Frame::NONE
        .fill(Color32::from_rgb(0x13, 0x16, 0x1b))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x2b, 0x31, 0x3d)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(CARD_PAD_X, 9))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 3.0;

            ui.horizontal(|ui| {
                ui.set_min_width(inner_w);
                if let Some((tag, tag_col)) = right_pill {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        pill(ui, tag, tag_col);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(10.0, 14.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.2, dot_col);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(headline).strong().size(12.5).color(theme::TEXT),
                                )
                                .truncate(),
                            );
                        });
                    });
                } else {
                    let (r, _) =
                        ui.allocate_exact_size(Vec2::new(10.0, 14.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.2, dot_col);
                    ui.add(
                        egui::Label::new(
                            RichText::new(headline).strong().size(12.5).color(theme::TEXT),
                        )
                        .truncate(),
                    );
                }
            });

            if let Some(sub) = subline {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.add(
                        egui::Label::new(RichText::new(sub).size(11.0).color(theme::MUTED)).wrap(),
                    );
                });
            }
        });
}

fn backup_file_strip(
    ui: &mut egui::Ui,
    busy: bool,
    has_backup: bool,
    label_text: &str,
    label_col: Color32,
    monospace: bool,
    hover_tip: Option<&str>,
    file: Option<&std::path::Path>,
    actions: bool,
    out: &mut Vec<Intent>,
) {
    let strip_w = ui.available_width();
    egui::Frame::NONE
        .fill(Color32::from_rgb(0x13, 0x16, 0x1b))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x28, 0x2d, 0x37)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            let inner_w = (strip_w - 20.0).max(0.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                ui.set_min_width(inner_w);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if has_backup && actions {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Save Copy…").small())
                            .on_hover_text(
                                "Export a copy of your verified stock backup (.bin + .sha256)",
                            )
                            .clicked()
                        {
                            out.push(Intent::FirmwareExportBackupCopy);
                        }
                    }
                    if actions
                        && ui
                        .add_enabled(!busy, egui::Button::new("Load…").small())
                        .on_hover_text(
                            "Load and verify an existing OpenRig stock backup (.bin + .sha256)",
                        )
                        .clicked()
                    {
                        out.push(Intent::FirmwareImportBackup);
                    }

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if has_backup {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(8.0, 12.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 3.5, theme::OK);
                        }
                        let mut rt = RichText::new(label_text).size(11.0).color(label_col);
                        if monospace {
                            rt = rt.monospace();
                        }
                        // The backup's name opens its folder, the file selected.
                        let sense = if file.is_some() { egui::Sense::click() } else { egui::Sense::hover() };
                        let mut resp = ui.add(egui::Label::new(rt).truncate().sense(sense));
                        if file.is_some() && resp.hovered() {
                            ui.painter().hline(resp.rect.x_range(), resp.rect.bottom(), Stroke::new(1.0_f32, label_col));
                            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        }
                        let tip = match (hover_tip, file) {
                            (Some(t), Some(_)) => Some(format!("{t}
Click to show it in its folder")),
                            (Some(t), None) => Some(t.to_string()),
                            (None, _) => None,
                        };
                        let resp = match tip {
                            Some(t) => resp.on_hover_text(t),
                            None => resp,
                        };
                        if let Some(f) = file.filter(|_| resp.clicked()) {
                            out.push(Intent::FirmwareShowBackupFile(f.to_path_buf()));
                        }
                    });
                });
            });
        });
}

fn render_flash_op_status(
    ui: &mut egui::Ui,
    st: &FlashOpStatus,
    for_install: bool,
    out: &mut Vec<Intent>,
) {
    let matches_card = |kind: &FlashOpKind| {
        if for_install {
            matches!(kind, FlashOpKind::InstallOpenRig)
        } else {
            matches!(kind, FlashOpKind::RestoreStock(_))
        }
    };
    match st {
        FlashOpStatus::Running { kind, fraction, headline, detail } if matches_card(kind) => {
            ui.add(
                egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                    .text(headline),
            );
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Cancel").clicked() {
                        out.push(Intent::FirmwareCancelFlashOp);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(detail).size(11.0).color(theme::CYAN))
                                .truncate(),
                        );
                    });
                });
            });
        }
        FlashOpStatus::Done { kind, summary, sha256_hex, .. } if matches_card(kind) => {
            let short_sha = &sha256_hex[..sha256_hex.len().min(12)];
            inline_callout(ui, theme::OK, &format!("{summary}  ·  SHA {short_sha}"));
        }
        FlashOpStatus::Failed { kind, error } if matches_card(kind) => {
            inline_callout(ui, theme::ERR, error);
        }
        _ => {}
    }
}

/// The backup's live state: progress with Cancel, the verified file, weak bits waiting for an OK,
/// or the error. False when there is nothing to show (idle, no backup waiting), so the caller shows
/// its own idle line. `actions` adds Save Copy / Load… to the file strip (ToneX One only).
fn backup_status_view(
    ui: &mut egui::Ui,
    backup_st: &BackupStatus,
    pending: Option<&std::path::Path>,
    busy: bool,
    actions: bool,
    out: &mut Vec<Intent>,
) -> bool {
    match backup_st {
            BackupStatus::Running { fraction, headline, detail } => {
                ui.add(
                    egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                        .text(headline),
                );
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Cancel").clicked() {
                            out.push(Intent::FirmwareCancelBackup);
                        }
                        ui.with_layout(
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(detail)
                                            .size(11.0)
                                            .color(theme::CYAN),
                                    )
                                    .truncate(),
                                );
                            },
                        );
                    });
                });
            }
            BackupStatus::Verified { path, sha256_hex, chip_summary, elapsed_s, .. } => {
                let tip = format!(
                    "{}\n{chip_summary} · {elapsed_s:.1}s\nSHA-256: {sha256_hex}",
                    path.display()
                );
                let summary = format!(
                    "{chip_summary} ({elapsed_s:.1}s) · {}",
                    &sha256_hex[..sha256_hex.len().min(10)]
                );
                backup_file_strip(ui, busy, true, &summary, theme::OK, true, Some(&tip), Some(path.as_path()), actions, out);
            }
            BackupStatus::NeedsOk { path, notes } => {
                pending_backup_card(ui, busy, path, notes, out);
            }
            BackupStatus::Idle if pending.is_some() => {
                if let Some(path) = pending {
                    let notes = pod_midi::tonex_flash::pending_backup_notes(path).unwrap_or_default();
                    pending_backup_card(ui, busy, path, &notes, out);
                }
            }
            BackupStatus::Failed(err) => {
                inline_callout(ui, theme::ERR, err);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.small_button("Copy error details").clicked() {
                        ui.ctx().copy_text(err.clone());
                    }
                });
            }
        BackupStatus::Idle => return false,
    }
    true
}

/// Step 2 for a pedal this app's build only runs in RAM on: a read-only backup of its boot flash
/// (IK's firmware), so a later install or restore has it. No Load, Save Copy or Restore here.
/// `can_back_up`: connected, and running a build that reads flash.
#[allow(clippy::too_many_arguments)]
fn pedal_backup_step(
    ui: &mut egui::Ui,
    backup_st: &BackupStatus,
    fw: &mut FirmwareBootState,
    board: pod_midi::tonex::Board,
    busy: bool,
    can_back_up: bool,
    is_ble: bool,
    fw_label: &str,
    out: &mut Vec<Intent>,
) {
    let done = matches!(backup_st, BackupStatus::Verified { .. });
    let tone = if done { CardTone::Done } else { CardTone::ActiveCyan };
    step_card(ui, tone, |ui| {
        let (badge, badge_col) = if done { ("VERIFIED", theme::OK) } else { ("READ-ONLY", theme::CYAN) };
        step_header(ui, "2", tone, "Stock Firmware Backup", theme::TEXT, badge, badge_col);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Reads the pedal's boot flash (IK's firmware, 16 MB) into a verified file on this device, \
                     about 1½ minutes. Nothing is written to the pedal.",
                )
                .size(11.5)
                .color(theme::MUTED),
            )
            .wrap(),
        );
        if backup_status_view(ui, backup_st, fw.pending_backup(board).map(|p| p.as_path()), busy, false, out) {
            ui.add_space(4.0);
        }
        let running = matches!(backup_st, BackupStatus::Running { .. });
        let label = if running { "Backing Up…" } else { "Back Up Now" };
        let style = if done { BtnStyle::Secondary } else { BtnStyle::PrimaryCyan };
        let enabled = can_back_up && !busy && !is_ble;
        let resp = action_button(ui, ui.available_width(), label, enabled, style);
        if resp.clicked() {
            out.push(Intent::FirmwareBackupStock);
        } else if !enabled {
            let reason = if is_ble {
                "Firmware Backup & Install require a direct USB-C connection.".to_string()
            } else if !can_back_up {
                format!("Boot {fw_label} in Step 1 first.")
            } else {
                "Wait for the current firmware operation to finish.".to_string()
            };
            openrig_core::widgets::disabled_hint(ui, resp, &reason, Some(&mut fw.backup_notice));
        }
        if let Some(note) = &fw.backup_notice {
            inline_callout(ui, theme::WARN, note);
        }
    });
}

/// The window's last row: this app's version and bundled firmware, and Close. True when clicked.
fn window_footer(ui: &mut egui::Ui, fw_label: &str) -> bool {
    let mut clicked = false;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.set_min_width(modal_w(ui.ctx()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close_btn = egui::Button::new(RichText::new("Close").size(12.0)).min_size(Vec2::new(76.0, 28.0));
            clicked = ui.add(close_btn).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("OpenRig v{} · Bundled FW {fw_label}", env!("CARGO_PKG_VERSION")))
                        .size(11.0)
                        .color(theme::MUTED),
                );
            });
        });
    });
    clicked
}

pub fn show(
    ctx: &egui::Context,
    tonex: &TonexManager,
    fw: &mut FirmwareBootState,
    out: &mut Vec<Intent>,
) {
    let pedal = tonex.pedal_name();
    if !fw.open {
        return;
    }

    let connected = tonex.is_connected();
    let is_ble = tonex.is_ble_transport();
    // The pedal this window is about: the connected one says, in loader mode the user picks.
    let board = if connected { tonex.board.unwrap_or_default() } else { fw.loader_board };
    let image = crate::sdp::bundled_image(board);
    let has_bundled = image.is_some();
    let fw_label: &str = image.map_or(BUNDLED_FW_VERSION, |i| i.version);
    // This app's build for the pedal can't install itself on it: RAM only, a read-only backup.
    let ram_only = !board.can_install(image.map_or(0, |i| i.board_build));
    let is_pedal = board == pod_midi::tonex::Board::ToneXPedal;
    let is_one_plus = board == pod_midi::tonex::Board::ToneXOnePlus;
    let fw_ready_v24 = connected && tonex.is_fw_current();
    let fw_newer = connected && tonex.fw_newer_than_bundled();
    let needs_v24_update = has_bundled && tonex.needs_other_firmware();
    let unknown = tonex.firmware_unknown();
    let asking = tonex.firmware_asking();
    let prog = fw.snapshot();
    let reconnecting = !connected
        && prog
            .finished_ok_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(7));
    let backup_st = tonex.backup_status();
    let backup_running = matches!(backup_st, BackupStatus::Running { .. });
    let flash_st = tonex.flash_op_status();
    let flash_running = matches!(flash_st, FlashOpStatus::Running { .. });
    let busy = prog.running || reconnecting || backup_running || flash_running;

    if busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
    if !fw_ready_v24 || busy || is_ble {
        fw.confirm_install = false;
        fw.confirm_restore = false;
        fw.risk_accepted = false;
    }

    let has_backup =
        fw.verified_backup(board).is_some() || matches!(backup_st, BackupStatus::Verified { .. });
    let installed_same = tonex.fw_installed == Some(InstalledFirmware::Same);
    let openrig_in_flash = tonex.fw_from_flash == Some(true)
        || matches!(
            tonex.fw_installed,
            Some(InstalledFirmware::Same | InstalledFirmware::Different)
        );
    let already_installed = tonex.fw_from_flash == Some(true) || installed_same;
    let install_unlocked = has_backup || openrig_in_flash;

    // "Upgrade": Step 1 is done once the bundled firmware runs; continue with Step 3's confirmation.
    // Wait for `fw_installed` if no local backup is present so an existing OpenRig flash install
    // on a second device (e.g. tablet) unlocks Step 3 cleanly without a race.
    if fw.pending_upgrade && fw_ready_v24 && !busy && (install_unlocked || tonex.fw_installed.is_some()) {
        fw.pending_upgrade = false;
        if install_unlocked {
            fw.confirm_install = true;
            fw.confirm_restore = false;
        } else {
            fw.backup_notice = Some(
                "To finish upgrading, make a stock backup in Step 2, then install in Step 3.".into(),
            );
        }
    }

    let mut open = fw.open;
    let mut close_clicked = false;

    openrig_core::adaptive::sheet_window(openrig_core::layout::get(ctx), ctx, egui::Window::new("OpenRig Firmware").id(egui::Id::new("openrig_firmware"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(modal_w(ctx) + 20.0))
        .show(ctx, |ui| {
            ui.set_min_width(modal_w(ui.ctx()));
            ui.set_max_width(modal_w(ui.ctx()));
            ui.spacing_mut().item_spacing.y = 4.0;
            if is_ble {
                inline_callout(
                    ui,
                    theme::WARN,
                    "Connected over Bluetooth MIDI. Firmware Backup & Install require a direct USB-C connection.",
                );
            }

            let install_running = matches!(
                flash_st,
                FlashOpStatus::Running { kind: FlashOpKind::InstallOpenRig, .. }
            );
            let install_done = matches!(
                flash_st,
                FlashOpStatus::Done { kind: FlashOpKind::InstallOpenRig, .. }
            );
            let restore_running = matches!(
                flash_st,
                FlashOpStatus::Running { kind: FlashOpKind::RestoreStock(_), .. }
            );

            // ── Top Status Banner ─────────────────────────────────────────────
            let source_pill: Option<(String, Color32)> = if !connected {
                None
            } else {
                match (tonex.fw_from_flash, tonex.fw_installed) {
                    (Some(true), _) => Some(("INSTALLED ON FLASH".into(), theme::OK)),
                    (Some(false), Some(InstalledFirmware::Same)) => {
                        Some((format!("RAM · FLASH: {fw_label}"), theme::OK))
                    }
                    (Some(false), Some(InstalledFirmware::Different)) => {
                        Some(("RAM · FLASH: OTHER VER".into(), theme::WARN))
                    }
                    (Some(false), Some(InstalledFirmware::NotInstalled)) => {
                        Some(("RAM · FLASH: STOCK".into(), theme::CYAN))
                    }
                    (Some(false), _) => Some(("RUNNING FROM RAM".into(), theme::CYAN)),
                    (None, _) => None,
                }
            };

            let (dot_col, headline, subline): (Color32, String, Option<String>) = if fw_ready_v24 {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| fw_label.into());
                // A TONEX Pedal names its board version, so testers can say which one they ran on.
                let variant = tonex.board.and_then(|b| b.variant_label(tonex.board_variant));
                (theme::OK, format!("OpenRig {ver} connected"), variant.map(str::to_owned))
            } else if fw_newer {
                let ver = tonex.fw_version_label().unwrap_or_default();
                (
                    theme::OK,
                    format!("OpenRig {ver} connected"),
                    Some(format!(
                        "Newer than this app's {fw_label} — nothing to update."
                    )),
                )
            } else if connected && !has_bundled {
                let ver = tonex.fw_version_label().unwrap_or_default();
                (
                    theme::OK,
                    format!("OpenRig {ver} connected"),
                    Some("Running from RAM (no bundled firmware image for this pedal yet).".into()),
                )
            } else if needs_v24_update && tonex.fw_update_available() {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| "older".into());
                (
                    theme::WARN,
                    format!("OpenRig {ver} → {fw_label} update available"),
                    Some("Run Step 1 to test in RAM, or click Upgrade in Step 3.".into()),
                )
            } else if needs_v24_update {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| "older".into());
                (
                    theme::WARN,
                    format!("Connected ({ver})"),
                    Some(format!("Load {fw_label} in Step 1 first.")),
                )
            } else if asking {
                (theme::CYAN, format!("{pedal} connected"), Some("Asking which firmware it runs…".into()))
            } else if unknown {
                (theme::WARN, format!("{pedal} connected"), Some("It doesn't say which firmware it runs. Load OpenRig's in Step 1.".into()))
            } else if reconnecting {
                (
                    theme::CYAN,
                    format!("Booted {fw_label} to RAM"),
                    Some("Waiting for USB MIDI reconnection…".into()),
                )
            } else if fw.sdp_present {
                (
                    theme::CYAN,
                    "Pedal detected in SDP recovery mode".into(),
                    Some("Click Step 1 below to boot OpenRig into RAM.".into()),
                )
            } else if let Some(p) = fw.stock {
                (
                    theme::CYAN,
                    format!("{} found, running IK's firmware", p.name),
                    Some("Click Step 1 below: OpenRig switches it to loader mode and boots into RAM.".into()),
                )
            } else if is_pedal {
                (
                    theme::WARN,
                    "Waiting for the ToneX Pedal".into(),
                    Some("Unplug its power, hold footswitch B, plug the power back in, then release it.".into()),
                )
            } else {
                (
                    theme::WARN,
                    format!("Waiting for {pedal}"),
                    Some("Unplug USB-C, hold the stomp switch, and plug USB-C back in.".into()),
                )
            };

            status_banner(
                ui,
                dot_col,
                &headline,
                subline.as_deref(),
                source_pill.as_ref().map(|(s, c)| (s.as_str(), *c)),
            );

            ui.add_space(6.0);

            // Both pedals' loaders look the same over USB, and a stock pedal isn't seen at all: with
            // no pedal connected the user says which one it is, so the loader-mode steps fit it.
            if !connected && fw.stock.is_none() {
                ui.horizontal(|ui| {
                    let prompt = if fw.sdp_present { "Pedal in loader mode:" } else { "Your pedal:" };
                    ui.label(RichText::new(prompt).size(12.0).color(theme::MUTED));
                    for b in crate::sdp::LOADER_BOARDS {
                        let mut picked = fw.loader_board;
                        let resp = ui.radio_value(&mut picked, b, b.usb_name());
                        if resp.changed() || (resp.clicked() && !fw.last_board_persisted) {
                            fw.select_loader_board(picked);
                        }
                    }
                });
                ui.add_space(4.0);
            }

            // ── STEP 1: Test Firmware in RAM ──────────────────────────────────
            let s1_tone = if fw_ready_v24 || fw_newer {
                CardTone::Done
            } else if needs_v24_update {
                CardTone::ActiveWarn
            } else {
                CardTone::ActiveCyan
            };
            let s1_can_click = !busy && !is_ble && !asking && (fw.sdp_present || connected || fw.stock.is_some());
            step_card(ui, s1_tone, |ui| {
                let (badge, badge_col) = if fw_ready_v24 {
                    ("READY", theme::OK)
                } else if fw_newer {
                    ("NEWER ON PEDAL", theme::OK)
                } else if needs_v24_update {
                    ("UPDATE NEEDED", theme::WARN)
                } else {
                    ("RAM ONLY", theme::CYAN)
                };
                step_header(ui, "1", s1_tone, "Test Firmware in RAM", theme::TEXT, badge, badge_col);

                let s1_desc = if ram_only && !is_pedal {
                    "This test build runs in RAM only. Nothing is written to the pedal: unplugging it brings back the firmware installed on it."
                } else if ram_only {
                    "Runs in RAM only, the only way OpenRig runs on the ToneX Pedal for now. Nothing is written to it: unplugging its power brings back IK's firmware and presets."
                } else if already_installed {
                    "Loads into RAM for testing or reflashing — does not write to flash."
                } else if tonex.openrig_installed() {
                    "Runs in RAM only. Unplugging returns to the installed OpenRig; PC presets stay safe."
                } else {
                    "Runs in RAM only. Unplugging returns to stock firmware; PC presets stay safe."
                };
                ui.add(egui::Label::new(RichText::new(s1_desc).size(11.5).color(theme::MUTED)).wrap());

                let btn_label = if prog.running {
                    format!("Booting {fw_label} to RAM…")
                } else if reconnecting {
                    "Connecting over USB…".to_string()
                } else if unknown {
                    format!("Load {fw_label} in RAM")
                } else if fw_newer {
                    format!("Load this app's older {fw_label} in RAM")
                } else if needs_v24_update {
                    format!("Load {fw_label} in RAM (Required First)")
                } else if fw_ready_v24 {
                    format!("Reload {fw_label} in RAM")
                } else if fw.sdp_present || fw.stock.is_some() {
                    format!("Boot {fw_label} to RAM")
                } else if is_pedal {
                    "Hold Footswitch B + Plug Power to Enable".to_string()
                } else {
                    "Hold Stomp + Plug USB-C to Enable".to_string()
                };
                let s1_btn_style = if fw_ready_v24 || fw_newer {
                    BtnStyle::Secondary
                } else if needs_v24_update {
                    BtnStyle::PrimaryWarn
                } else {
                    BtnStyle::PrimaryCyan
                };
                let s1_resp = action_button(ui, ui.available_width(), &btn_label, s1_can_click, s1_btn_style);
                if s1_resp.clicked() {
                    out.push(Intent::FirmwareBootRam);
                } else if is_ble {
                    s1_resp.on_disabled_hover_text(
                        "Connect directly over USB-C to load, back up, restore, or install firmware.",
                    );
                }

                if prog.running {
                    ui.add(
                        egui::ProgressBar::new(prog.fraction.clamp(0.0, 1.0))
                            .text(&prog.message),
                    );
                } else if let Some(err) = &prog.last_err {
                    inline_callout(ui, theme::ERR, err);
                }

                ui.add_space(4.0);
                let mut prefs_changed = false;
                let auto_cb = ui
                    .checkbox(
                        &mut fw.prefs.auto_boot_on_connect,
                        RichText::new("Auto-boot OpenRig to RAM when pedal connects (Loader / Stock mode)")
                            .size(11.5)
                            .color(theme::TEXT),
                    )
                    .on_hover_text(
                        "Strictly RAM-only (zero flash writes). Automatically boots the bundled OpenRig firmware when a pedal connects in NXP SDP loader or IK stock mode.",
                    );
                if auto_cb.changed() {
                    prefs_changed = true;
                }
                if fw.prefs.auto_boot_on_connect {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label(
                            RichText::new("Auto-push setlist after RAM boot:")
                                .size(11.0)
                                .color(theme::MUTED),
                        );
                        let selected_label = match fw.prefs.auto_push_setlist.as_ref() {
                            None => "Off".to_string(),
                            Some(crate::sdp::AutoPushTarget::Active) => "Active Setlist".to_string(),
                            Some(crate::sdp::AutoPushTarget::Named(name)) => name.clone(),
                        };
                        let prev = fw.prefs.auto_push_setlist.clone();
                        openrig_core::widgets::dynamic_combo_box(ui, "fw_auto_push_setlist", tonex.setlists.len())
                            .selected_text(selected_label)
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut fw.prefs.auto_push_setlist, None, "Off");
                                ui.selectable_value(
                                    &mut fw.prefs.auto_push_setlist,
                                    Some(crate::sdp::AutoPushTarget::Active),
                                    "Active Setlist",
                                );
                                for sl in &tonex.setlists {
                                    ui.selectable_value(
                                        &mut fw.prefs.auto_push_setlist,
                                        Some(crate::sdp::AutoPushTarget::Named(sl.name.clone())),
                                        &sl.name,
                                    );
                                }
                            });
                        if fw.prefs.auto_push_setlist != prev {
                            prefs_changed = true;
                        }
                    });
                }
                if prefs_changed {
                    fw.prefs.save_async();
                }

                // Running from RAM: the way back to what is installed, without a replug.
                if connected && tonex.fw_from_flash == Some(false) && !prog.running {
                    ui.add_space(2.0);
                    let what = tonex.installed_fw_phrase();
                    if tonex.can_run_installed() {
                        let label = format!("Back to {what}");
                        let r = action_button(ui, ui.available_width(), &label, !busy, BtnStyle::Secondary).on_hover_text(
                            "Leaves the firmware in RAM and restarts the pedal with the one in its memory, as \
                             unplugging it would. Nothing is written to the pedal. It drops off USB for a moment.",
                        );
                        if r.clicked() {
                            out.push(Intent::Tonex(crate::tonex::TonexIntent::RunInstalledFirmware));
                        }
                    } else {
                        let text = if is_ble {
                            format!("To go back to {what}, connect over USB-C or power-cycle the pedal.")
                        } else {
                            format!("To go back to {what}, unplug the pedal and plug it back in.")
                        };
                        ui.add(egui::Label::new(RichText::new(text).size(11.5).color(theme::MUTED)).wrap());
                    }
                }
            });

            // A build that can't install on this pedal: a read-only backup (when supported), no install or restore.
            if ram_only {
                if !is_one_plus {
                    step_connector(ui, fw_ready_v24);
                    pedal_backup_step(ui, &backup_st, fw, board, busy, connected && tonex.supports_flash_backup(), is_ble, fw_label, out);
                }
                ui.add_space(6.0);
                inline_callout(
                    ui,
                    theme::CYAN,
                    if is_one_plus {
                        "ToneX One+ RAM-only build: presets and settings last until the pedal powers off. \
                         OpenRig never reads or writes this pedal's flash, so IK's stock firmware and presets \
                         stay completely untouched."
                    } else if is_pedal {
                        "ToneX Pedal test build: presets and settings last until the pedal powers off. Nothing is \
                         ever written to this pedal: no install or restore yet, so its flash and IK's presets are \
                         never touched. Please report what works and what doesn't in GitHub issue #32."
                    } else {
                        "ToneX One test build, for the hardware check: it runs from RAM and is never installed, so \
                         the firmware on your pedal stays as it is. Please paste your hardware report in GitHub \
                         issue #25."
                    },
                );
                if connected && SHOW_HW_CHECK {
                    ui.add_space(6.0);
                    hw_check::card(ui, tonex, &mut fw.hw_ui, busy, out);
                }
                close_clicked |= window_footer(ui, fw_label);
                return;
            }

            step_connector(ui, fw_ready_v24 || fw_newer);

            // ── STEP 2: Stock Firmware Backup & Restore ───────────────────────
            let s2_tone = if has_backup {
                CardTone::Done
            } else if openrig_in_flash {
                CardTone::Locked
            } else if fw_ready_v24 {
                CardTone::ActiveWarn
            } else {
                CardTone::Locked
            };
            step_card(ui, s2_tone, |ui| {
                let (badge, badge_col) = if has_backup {
                    ("VERIFIED", theme::OK)
                } else if openrig_in_flash {
                    ("OPTIONAL (UPGRADE)", theme::MUTED)
                } else {
                    ("REQUIRED", theme::WARN)
                };
                step_header(
                    ui,
                    "2",
                    s2_tone,
                    "Stock Firmware Backup",
                    theme::TEXT,
                    badge,
                    badge_col,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Read-only, verified backup so you can restore factory stock firmware anytime.",
                        )
                        .size(11.5)
                        .color(theme::MUTED),
                    )
                    .wrap(),
                );

                if !backup_status_view(ui, &backup_st, fw.pending_backup(board).map(|p| p.as_path()), busy, true, out) {
                        if let Some(path) = fw.verified_backup(board) {
                            let fname = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("stock_backup.bin");
                            let tip = path.display().to_string();
                            backup_file_strip(
                                ui,
                                busy,
                                true,
                                fname,
                                theme::TEXT,
                                true,
                                Some(&tip),
                                Some(path.as_path()),
                                true,
                                out,
                            );
                        } else {
                            let empty_msg = if openrig_in_flash {
                                "OpenRig already in flash · use Load... to import your stock backup."
                            } else {
                                "No local backup yet - run Back Up Now or load a saved one."
                            };
                            backup_file_strip(
                                ui,
                                busy,
                                false,
                                empty_msg,
                                theme::MUTED,
                                false,
                                None,
                                None,
                                true,
                                out,
                            );
                        }
                    }

                render_flash_op_status(ui, &flash_st, false, out);

                let gap = 8.0;
                let half_w = (ui.available_width() - gap) * 0.5;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let b_lbl = if backup_running { "Backing Up…" } else { "Back Up Now" };
                    let b_enabled = connected && !busy && !openrig_in_flash && !is_ble;
                    let b_style = if !has_backup && b_enabled {
                        BtnStyle::PrimaryWarn
                    } else {
                        BtnStyle::Secondary
                    };
                    let b_resp = action_button(ui, half_w, b_lbl, b_enabled, b_style);
                    if b_resp.clicked() {
                        out.push(Intent::FirmwareBackupStock);
                    } else if !b_enabled {
                        if let Some(reason) = backup_disabled_reason(connected, busy, openrig_in_flash, is_ble, &fw_label) {
                            openrig_core::widgets::disabled_hint(ui, b_resp, &reason, Some(&mut fw.backup_notice));
                        }
                    }

                    let r_lbl = if restore_running { "Restoring…" } else { "Restore Stock" };
                    let r_enabled = fw_ready_v24 && has_backup && !busy && !is_ble;
                    let r_resp = action_button(ui, half_w, r_lbl, r_enabled, BtnStyle::WarmCaution);
                    if r_resp.clicked() {
                        fw.confirm_restore = true;
                        fw.confirm_install = false;
                        fw.risk_accepted = false;
                    } else if !r_enabled {
                        let tip = if is_ble {
                            "Firmware Backup & Install require a direct USB-C connection.".to_string()
                        } else if !has_backup {
                            "Create or load a verified stock backup first.".to_string()
                        } else if !fw_ready_v24 {
                            format!("Load OpenRig {fw_label} in Step 1 first.")
                        } else {
                            "Wait for the current firmware operation to finish.".to_string()
                        };
                        openrig_core::widgets::disabled_hint(ui, r_resp, &tip, Some(&mut fw.backup_notice));
                    }
                });

                if let Some(note) = &fw.backup_notice {
                    inline_callout(ui, theme::WARN, note);
                }
            });

            let upgrade = connected && !fw_ready_v24 && tonex.fw_update_available();
            step_connector(ui, install_unlocked && (fw_ready_v24 || fw_newer || upgrade));

            // ── STEP 3: Install OpenRig to Pedal (Reversible) ─────────────────
            // Shift: install without a backup, a ToneX One rescue. Never on ToneX Pedal or ToneX One+:
            // their first install always has their own verified backup to go back to.
            let rescue = !install_unlocked && fw_ready_v24 && !is_pedal && !is_one_plus && !is_ble && ui.input(|i| i.modifiers.shift);
            let f_enabled =
                (fw_ready_v24 || upgrade) && (install_unlocked || rescue) && !busy && !fw.pending_upgrade && !is_ble;

            let s3_tone = if install_done || (already_installed && fw_ready_v24) {
                CardTone::Done
            } else if install_unlocked && (fw_ready_v24 || upgrade) {
                CardTone::ActiveCyan
            } else {
                CardTone::Locked
            };
            step_card(ui, s3_tone, |ui| {
                let (badge, badge_col) = if install_done || (already_installed && fw_ready_v24) {
                    ("INSTALLED", theme::OK)
                } else if !has_backup && openrig_in_flash {
                    ("UPDATE READY", theme::CYAN)
                } else if has_backup {
                    ("REVERSIBLE", theme::CYAN)
                } else {
                    ("LOCKED", theme::MUTED)
                };
                step_header(
                    ui,
                    "3",
                    s3_tone,
                    "Install OpenRig to Pedal",
                    if install_unlocked || rescue { theme::TEXT } else { theme::MUTED },
                    badge,
                    badge_col,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Boot standalone without a PC and keep presets on pedal. Reversible anytime via Step 2.",
                        )
                        .size(11.5)
                        .color(theme::MUTED),
                    )
                    .wrap(),
                );

                render_flash_op_status(ui, &flash_st, true, out);

                let f_lbl = if install_running {
                    format!("Installing OpenRig {fw_label}…")
                } else if rescue {
                    format!("Rescue Install {fw_label} (no backup)")
                } else if !install_unlocked {
                    "Complete Step 2 Backup First".to_string()
                } else if fw.pending_upgrade {
                    format!("Upgrading: loading {fw_label} in RAM…")
                } else if upgrade {
                    let ver = tonex.fw_version_label().unwrap_or_else(|| "older".into());
                    format!("Upgrade {ver} → {fw_label}")
                } else if !fw_ready_v24 {
                    format!("Complete Step 1 ({fw_label}) First")
                } else if already_installed {
                    format!("Reinstall OpenRig {fw_label}")
                } else if tonex.fw_installed == Some(InstalledFirmware::Different) {
                    format!("Update Flash to OpenRig {fw_label}")
                } else {
                    format!("Install OpenRig {fw_label} to Pedal")
                };
                let f_style = if already_installed && !upgrade && !rescue {
                    BtnStyle::Secondary
                } else {
                    BtnStyle::PrimaryCyan
                };
                let f_resp = action_button(ui, ui.available_width(), &f_lbl, f_enabled, f_style);
                if f_resp.clicked() {
                    if upgrade {
                        fw.pending_upgrade = true;
                        out.push(Intent::FirmwareBootRam);
                    } else {
                        fw.confirm_install = true;
                        fw.confirm_restore = false;
                        fw.risk_accepted = false;
                    }
                }
                if is_ble {
                    f_resp.on_disabled_hover_text(
                        "Connect directly over USB-C to load, back up, restore, or install firmware.",
                    );
                } else if !install_unlocked && !rescue {
                    f_resp.on_disabled_hover_text("Complete Step 2 stock backup first to unlock.");
                }
            });

            if connected && SHOW_HW_CHECK {
                ui.add_space(6.0);
                hw_check::card(ui, tonex, &mut fw.hw_ui, busy, out);
            }

            // ── Footer ────────────────────────────────────────────────────────
            close_clicked |= window_footer(ui, fw_label);
        });

    // ── Clickwrap Risk & Responsibility Confirmation Modal ────────────────────────
    if (fw.confirm_install || (fw.confirm_restore && has_backup)) && fw_ready_v24 && !busy && !is_ble {
        let is_install = fw.confirm_install;
        let title = if is_install {
            format!("Confirm Install OpenRig {fw_label}")
        } else {
            "Confirm Restore Stock Firmware".to_string()
        };
        let action_desc = if is_install {
            format!(
                "This writes OpenRig {fw_label} and your current 16 slots to the pedal's internal QSPI flash."
            )
        } else {
            "This writes your verified stock firmware backup back to the pedal's internal QSPI flash."
                .to_string()
        };

        openrig_core::adaptive::sheet_window(openrig_core::layout::get(ctx), ctx, egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(440.0))
            .show(ctx, |ui| {
                ui.set_min_width(openrig_core::adaptive::dialog_width(ui.ctx(), 416.0));
                ui.set_max_width(openrig_core::adaptive::dialog_width(ui.ctx(), 416.0));
                ui.spacing_mut().item_spacing.y = 9.0;

                ui.add(
                    egui::Label::new(
                        RichText::new(action_desc).strong().size(12.5).color(theme::TEXT),
                    )
                    .wrap(),
                );
                if is_pedal {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "ToneX Pedal: install and restore are in beta, first tried on a few testers' \
                                 pedals. If it ever doesn't start, hold footswitch B while plugging in its power: \
                                 it always comes up in loader mode, and Step 1 then Restore Stock bring IK's \
                                 firmware back.",
                            )
                            .size(11.5)
                            .color(theme::CYAN),
                        )
                        .wrap(),
                    );
                } else if is_one_plus {
                    let bt_note = if tonex_sdp::TONEX_ONE_PLUS_FW.cybt_hcd.is_some() {
                        "ToneX One+: install and restore are in beta (the onboard Bluetooth module stays \
                         RAM-only with local dual-role BLE-MIDI Central and is never flashed). If it ever \
                         doesn't start, hold the stomp switch while plugging in USB-C: it always comes up in \
                         loader mode, and Step 1 then Restore Stock bring IK's firmware back."
                    } else {
                        "ToneX One+: install and restore are in beta (the onboard Bluetooth module stays \
                         on IK's stock firmware and is never flashed). If it ever doesn't start, hold the \
                         stomp switch while plugging in USB-C: it always comes up in loader mode, and \
                         Step 1 then Restore Stock bring IK's firmware back."
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(bt_note)
                            .size(11.5)
                            .color(theme::CYAN),
                        )
                        .wrap(),
                    );
                }

                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x26, 0x1b, 0x18))
                    .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.55)))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.label(
                            RichText::new("PROCEED AT YOUR OWN RISK")
                                .strong()
                                .size(11.5)
                                .color(theme::WARN),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Flashing firmware modifies your pedal's internal memory and may void the \
                                     manufacturer's warranty. This free open-source software is provided \"AS IS\" \
                                     without warranty of any kind. To the maximum extent permitted by applicable \
                                     law, askit.fun / OpenRig and its contributors are not responsible or liable \
                                     for any hardware damage, bricked device, or data loss.",
                                )
                                .size(11.5)
                                .color(theme::TEXT),
                            )
                            .wrap(),
                        );
                        ui.label(
                            RichText::new(
                                "Independent open-source software (MIT License) — not affiliated with IK Multimedia.",
                            )
                            .size(10.5)
                            .color(theme::MUTED),
                        );
                    });

                ui.checkbox(
                    &mut fw.risk_accepted,
                    RichText::new(
                        "I understand this is at my own risk and accept full responsibility for my device.",
                    )
                    .strong()
                    .size(11.5)
                    .color(theme::TEXT),
                );

                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.set_min_width(openrig_core::adaptive::dialog_width(ui.ctx(), 416.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let confirm_lbl =
                            if is_install { "Confirm & Flash" } else { "Confirm & Restore" };
                        let confirm_style =
                            if is_install { BtnStyle::PrimaryCyan } else { BtnStyle::PrimaryWarn };
                        if action_button(ui, 150.0, confirm_lbl, fw.risk_accepted, confirm_style)
                            .clicked()
                        {
                            fw.confirm_install = false;
                            fw.confirm_restore = false;
                            fw.risk_accepted = false;
                            if is_install {
                                out.push(Intent::FirmwareInstallOpenRig);
                            } else {
                                out.push(Intent::FirmwareRestoreStock);
                            }
                        }
                        if action_button(ui, 88.0, "Cancel", true, BtnStyle::Secondary).clicked() {
                            fw.confirm_install = false;
                            fw.confirm_restore = false;
                            fw.risk_accepted = false;
                        }
                    });
                });
            });
    }

    fw.open = open && !close_clicked;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Clicks Step 1's button in the Firmware window; whether it asked for the boot.
    fn step_1_boots(tonex: &TonexManager) -> bool {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let size = egui::vec2(1400.0, 1000.0);
        let layout = openrig_core::layout::Layout::classify(size, false);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), layout));
        let mut fw = FirmwareBootState::new();
        fw.open = true;
        let mut out = Vec::new();
        let mut time = 0.0;
        let mut frame = |events| {
            time += 0.1;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), time: Some(time), events, ..Default::default() };
            let full = ctx.run(input, |ctx| show(ctx, tonex, &mut fw, &mut out));
            full.shapes.into_iter().find_map(|s| match s.shape {
                Shape::Text(t) if t.galley.text().starts_with("Load v") => Some(t.visual_bounding_rect().center()),
                _ => None,
            })
        };
        let mut at = None;
        for _ in 0..5 {
            at = frame(vec![]);
        }
        let pos = at.expect("Step 1's button");
        let press = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for event in [Event::PointerMoved(pos), press(true), press(false)] {
            frame(vec![event]);
        }
        out.iter().any(|i| matches!(i, Intent::FirmwareBootRam))
    }

    #[test]
    fn step_1_waits_for_the_pedals_answer_but_not_forever() {
        let mut tonex = TonexManager::new(egui::Context::default());
        tonex.silent_for(Duration::ZERO);
        assert!(!step_1_boots(&tonex));
        tonex.silent_for(Duration::from_secs(6));
        assert!(step_1_boots(&tonex));
    }

    #[test]
    fn backup_disabled_reason_covers_all_states() {
        let ble = backup_disabled_reason(true, false, false, true, "v1.3.79").unwrap();
        assert!(ble.contains("USB-C"), "{ble}");

        let installed = backup_disabled_reason(true, false, true, false, "v1.3.79").unwrap();
        assert!(installed.contains("already installed in flash"), "{installed}");
        assert!(installed.contains("Restore Stock"), "{installed}");

        let disconnected = backup_disabled_reason(false, false, false, false, "v1.3.79").unwrap();
        assert!(disconnected.contains("Connect the pedal"), "{disconnected}");
        assert!(disconnected.contains("v1.3.79"), "{disconnected}");

        let busy = backup_disabled_reason(true, true, false, false, "v1.3.79").unwrap();
        assert!(busy.contains("Wait for the current firmware operation"), "{busy}");

        assert_eq!(backup_disabled_reason(true, false, false, false, "v1.3.79"), None);
    }
}
