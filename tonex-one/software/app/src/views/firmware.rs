//! Clean, simplified 3-step Firmware Manager (`1 ↓ 2 ↓ 3`) with equal-width cards.
//!   Step 1 — Test in RAM (Zero Risk, native USB HID FastSDP)
//!   Step 2 — Stock Firmware Backup (`Backup Now` + `Restore Stock`)
//!   Step 3 — Install OpenRig to Pedal (Reversible anytime via Step 2)

use crate::flash_backup::BackupStatus;
use crate::flash_ops::{FlashOpKind, FlashOpStatus};
use crate::intent::Intent;
use crate::sdp::{FirmwareBootState, BUNDLED_FW_VERSION};
use crate::theme;
use crate::tonex::TonexManager;
use eframe::egui::{self, Color32, CornerRadius, Pos2, RichText, Stroke, Vec2};

const CARD_W: f32 = 468.0;
const CARD_PAD: f32 = 12.0;

fn step_card(
    ui: &mut egui::Ui,
    fill: Color32,
    border: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let inner_w = CARD_W - CARD_PAD * 2.0;
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(CARD_PAD as i8))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui);
        });
}

fn step_header(
    ui: &mut egui::Ui,
    num: &str,
    num_bg: Color32,
    title: &str,
    title_col: Color32,
    badge: &str,
    badge_col: Color32,
) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 9.5, num_bg);
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            num,
            egui::FontId::proportional(11.5),
            Color32::WHITE,
        );
        ui.label(RichText::new(title).strong().size(13.5).color(title_col));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::NONE
                .fill(badge_col.gamma_multiply(0.16))
                .stroke(Stroke::new(1.0_f32, badge_col.gamma_multiply(0.45)))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(badge).strong().size(10.0).color(badge_col));
                });
        });
    });
}

fn flow_arrow(ui: &mut egui::Ui, active: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(CARD_W, 16.0), egui::Sense::hover());
    let cx = rect.center().x;
    let col = if active {
        Color32::from_rgb(75, 215, 235)
    } else {
        Color32::from_rgb(82, 92, 108)
    };
    let p = ui.painter();
    let y0 = rect.top() + 2.0;
    let y1 = rect.bottom() - 3.0;
    p.line_segment([Pos2::new(cx, y0), Pos2::new(cx, y1)], Stroke::new(1.8_f32, col));
    p.line_segment([Pos2::new(cx - 4.5, y1 - 4.5), Pos2::new(cx, y1)], Stroke::new(1.8_f32, col));
    p.line_segment([Pos2::new(cx + 4.5, y1 - 4.5), Pos2::new(cx, y1)], Stroke::new(1.8_f32, col));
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
            ui.add_space(2.0);
            ui.add(egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).text(headline).animate(true));
            ui.horizontal(|ui| {
                ui.label(RichText::new(detail).size(11.0).color(Color32::from_rgb(80, 215, 235)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Cancel").clicked() {
                        out.push(Intent::FirmwareCancelFlashOp);
                    }
                });
            });
        }
        FlashOpStatus::Done { kind, summary, sha256_hex, .. } if matches_card(kind) => {
            let short_sha = &sha256_hex[..sha256_hex.len().min(12)];
            ui.label(
                RichText::new(format!("{summary} (SHA {short_sha})"))
                    .size(11.0)
                    .color(theme::OK),
            );
        }
        FlashOpStatus::Failed { kind, error } if matches_card(kind) => {
            ui.label(RichText::new(error).size(11.0).color(theme::ERR));
        }
        _ => {}
    }
}

pub fn show(
    ctx: &egui::Context,
    tonex: &TonexManager,
    fw: &mut FirmwareBootState,
    out: &mut Vec<Intent>,
) {
    if !fw.open {
        return;
    }

    let connected = tonex.is_connected();
    let fw_ready_v24 = connected && tonex.is_fw_current();
    let fw_newer = connected && tonex.fw_newer_than_bundled();
    let needs_v24_update = connected && !tonex.is_fw_current() && !fw_newer;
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
    if !fw_ready_v24 || busy {
        fw.confirm_install = false;
        fw.confirm_restore = false;
        fw.risk_accepted = false;
    }

    let has_backup =
        fw.verified_backup_path.is_some() || matches!(backup_st, BackupStatus::Verified { .. });

    // "Upgrade": Step 1 is done once the bundled firmware runs; continue with Step 3's confirmation.
    if fw.pending_upgrade && fw_ready_v24 && !busy {
        fw.pending_upgrade = false;
        if has_backup {
            fw.confirm_install = true;
            fw.confirm_restore = false;
        } else {
            fw.backup_notice = Some("To finish upgrading, make a stock backup in Step 2, then install in Step 3.".into());
        }
    }

    let mut open = fw.open;
    let mut close_clicked = false;

    egui::Window::new(format!("OpenRig Firmware ({BUNDLED_FW_VERSION}) — by askit.fun"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(CARD_W + 24.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            // ── Compact Status Strip (exact same width as all step cards) ─────────
            // Where the running firmware came from (v1.2.13+), and what's installed (v1.2.14+).
            use pod_midi::tonex::InstalledFirmware;
            let installed_same = tonex.fw_installed == Some(InstalledFirmware::Same);
            let source = match (tonex.fw_from_flash, tonex.fw_installed) {
                (Some(true), _) => " (installed)",
                (Some(false), Some(InstalledFirmware::Same)) => " (running from RAM · same version installed)",
                (Some(false), Some(InstalledFirmware::Different)) => " (running from RAM · a different version is installed)",
                (Some(false), Some(InstalledFirmware::NotInstalled)) => " (running from RAM · stock firmware installed)",
                (Some(false), _) => " (running from RAM)",
                (None, _) => "",
            };
            let (dot_col, status_line) = if fw_ready_v24 {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| BUNDLED_FW_VERSION.into());
                (theme::OK, format!("Ready · OpenRig {ver} connected{source}"))
            } else if fw_newer {
                let ver = tonex.fw_version_label().unwrap_or_default();
                (
                    theme::OK,
                    format!("Connected · OpenRig {ver}{source} · newer than this app's {BUNDLED_FW_VERSION}: nothing to update"),
                )
            } else if needs_v24_update && tonex.fw_update_available() {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| "older".into());
                (theme::WARN, format!("Connected · OpenRig {ver}{source} → {BUNDLED_FW_VERSION} available"))
            } else if needs_v24_update {
                let ver = tonex
                    .fw_version_label()
                    .unwrap_or_else(|| "older".into());
                (theme::WARN, format!("Connected ({ver}) · Click Step 1 to load {BUNDLED_FW_VERSION}"))
            } else if reconnecting {
                (Color32::from_rgb(65, 225, 235), format!("Booted {BUNDLED_FW_VERSION} · Connecting over USB…"))
            } else if fw.sdp_present {
                (Color32::from_rgb(65, 225, 235), "SDP Mode Detected · Click Step 1 to boot".into())
            } else {
                (theme::WARN, "Waiting for pedal · Hold stomp button while plugging USB-C".into())
            };

            step_card(
                ui,
                Color32::from_rgb(0x1a, 0x1f, 0x27),
                dot_col.gamma_multiply(0.5),
                |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 14.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, dot_col);
                        ui.label(RichText::new(status_line).strong().size(12.5).color(theme::TEXT));
                    });
                },
            );

            ui.add_space(4.0);

            // ── STEP 1: Test in RAM ───────────────────────────────────────────────
            let s1_accent = Color32::from_rgb(56, 189, 215);
            let s1_can_click = !busy && (fw.sdp_present || connected);
            step_card(
                ui,
                Color32::from_rgb(0x17, 0x20, 0x29),
                if fw_ready_v24 {
                    theme::OK.gamma_multiply(0.45)
                } else if needs_v24_update {
                    theme::WARN.gamma_multiply(0.6)
                } else {
                    s1_accent.gamma_multiply(0.55)
                },
                |ui| {
                    step_header(
                        ui,
                        "1",
                        if fw_ready_v24 {
                            Color32::from_rgb(0x22, 0x7d, 0x4c)
                        } else if needs_v24_update {
                            Color32::from_rgb(0x8a, 0x62, 0x19)
                        } else {
                            Color32::from_rgb(0x19, 0x6f, 0x8a)
                        },
                        "Test Firmware in RAM",
                        theme::TEXT,
                        if fw_ready_v24 {
                            "READY"
                        } else if fw_newer {
                            "NEWER ON PEDAL"
                        } else if needs_v24_update {
                            "UPDATE NEEDED"
                        } else {
                            "ZERO RISK"
                        },
                        if fw_ready_v24 {
                            theme::OK
                        } else if needs_v24_update {
                            theme::WARN
                        } else {
                            theme::OK
                        },
                    );
                    ui.label(
                        RichText::new("Runs in RAM only. Unplugging reverts to stock firmware; PC presets stay safe.")
                            .size(11.5)
                            .color(theme::MUTED),
                    );
                    if !connected && !fw.sdp_present && !reconnecting {
                        ui.label(
                            RichText::new("How to connect: unplug USB-C -> hold stomp button -> plug USB-C back in.")
                                .size(11.0)
                                .color(Color32::from_rgb(120, 210, 230)),
                        );
                    }
                    ui.add_space(3.0);

                    let btn_label = if prog.running {
                        format!("Booting {BUNDLED_FW_VERSION} to RAM…")
                    } else if reconnecting {
                        "Connecting over USB…".to_string()
                    } else if fw_newer {
                        format!("Load this app's older {BUNDLED_FW_VERSION} in RAM")
                    } else if needs_v24_update {
                        format!("Load {BUNDLED_FW_VERSION} in RAM (Required First)")
                    } else if fw_ready_v24 {
                        format!("Reload {BUNDLED_FW_VERSION} in RAM")
                    } else if fw.sdp_present {
                        format!("Boot {BUNDLED_FW_VERSION} to RAM")
                    } else {
                        "Hold Stomp + Plug USB-C to Enable".to_string()
                    };
                    let btn = egui::Button::new(
                        RichText::new(btn_label)
                            .strong()
                            .size(13.0)
                            .color(if s1_can_click { Color32::WHITE } else { theme::MUTED }),
                    )
                    .fill(if s1_can_click {
                        if fw_ready_v24 {
                            Color32::from_rgb(0x28, 0x2c, 0x34)
                        } else {
                            Color32::from_rgb(0x19, 0x6f, 0x8a)
                        }
                    } else {
                        Color32::from_rgb(0x22, 0x26, 0x2d)
                    })
                    .min_size(Vec2::new(ui.available_width(), 30.0));

                    if ui.add_enabled(s1_can_click, btn).clicked() {
                        out.push(Intent::FirmwareBootRam);
                    }

                    if prog.running {
                        ui.add(egui::ProgressBar::new(prog.fraction.clamp(0.0, 1.0)).text(&prog.message).animate(true));
                    } else if let Some(err) = &prog.last_err {
                        ui.label(RichText::new(err).size(11.0).color(theme::ERR));
                    }
                },
            );

            flow_arrow(ui, fw_ready_v24);

            // ── STEP 2: Stock Firmware Backup & Restore ───────────────────────────
            let restore_running = matches!(
                flash_st,
                FlashOpStatus::Running { kind: FlashOpKind::RestoreStock(_), .. }
            );
            step_card(
                ui,
                Color32::from_rgb(0x1b, 0x1d, 0x23),
                if has_backup {
                    theme::OK.gamma_multiply(0.5)
                } else {
                    theme::WARN.gamma_multiply(0.5)
                },
                |ui| {
                    step_header(
                        ui,
                        "2",
                        if has_backup { Color32::from_rgb(0x22, 0x7d, 0x4c) } else { Color32::from_rgb(0x8a, 0x62, 0x19) },
                        "Stock Firmware Backup",
                        theme::TEXT,
                        if has_backup { "VERIFIED" } else { "REQUIRED" },
                        if has_backup { theme::OK } else { theme::WARN },
                    );
                    ui.label(
                        RichText::new("Read-only SHA-256 backup so you can restore factory stock firmware anytime.")
                            .size(11.5)
                            .color(theme::MUTED),
                    );

                    match &backup_st {
                        BackupStatus::Running { fraction, headline, detail } => {
                            ui.add_space(2.0);
                            ui.add(egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).text(headline).animate(true));
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(detail).size(11.0).color(Color32::from_rgb(80, 215, 235)));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("Cancel").clicked() {
                                        out.push(Intent::FirmwareCancelBackup);
                                    }
                                });
                            });
                        }
                        BackupStatus::Verified { sha256_hex, chip_summary, elapsed_s, .. } => {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Verified · {chip_summary} ({elapsed_s:.1}s) · SHA {}",
                                        &sha256_hex[..12]
                                    ))
                                    .size(11.0)
                                    .color(theme::OK),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.add_enabled(!busy, egui::Button::new("Save Copy…").small()).clicked() {
                                        out.push(Intent::FirmwareExportBackupCopy);
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Load Backup…").small())
                                        .on_hover_text("Load and verify an existing OpenRig stock backup (.bin + .sha256)")
                                        .clicked()
                                    {
                                        out.push(Intent::FirmwareImportBackup);
                                    }
                                });
                            });
                        }
                        BackupStatus::Failed(err) => {
                            ui.label(RichText::new(err).size(11.0).color(theme::ERR));
                        }
                        BackupStatus::Idle => {
                            if let Some(path) = &fw.verified_backup_path {
                                let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("stock_backup.bin");
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(format!("Saved: {fname}")).size(11.0).color(theme::OK));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.add_enabled(!busy, egui::Button::new("Save Copy…").small()).clicked() {
                                            out.push(Intent::FirmwareExportBackupCopy);
                                        }
                                        if ui
                                            .add_enabled(!busy, egui::Button::new("Load Backup…").small())
                                            .on_hover_text("Load and verify an existing OpenRig stock backup (.bin + .sha256)")
                                            .clicked()
                                        {
                                            out.push(Intent::FirmwareImportBackup);
                                        }
                                    });
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("No local backup yet — run Backup Now or load a saved one.")
                                            .size(11.0)
                                            .color(theme::MUTED),
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add_enabled(!busy, egui::Button::new("Load Backup…").small())
                                            .on_hover_text("Load and verify an existing OpenRig stock backup (.bin + .sha256)")
                                            .clicked()
                                        {
                                            out.push(Intent::FirmwareImportBackup);
                                        }
                                    });
                                });
                            }
                        }
                    }

                    render_flash_op_status(ui, &flash_st, false, out);

                    ui.add_space(3.0);
                    let half_w = (ui.available_width() - 8.0) * 0.5;
                    ui.horizontal(|ui| {
                        let b_lbl = if backup_running { "Backing Up…" } else { "Backup Now" };
                        let b_btn = egui::Button::new(RichText::new(b_lbl).strong().size(12.5))
                            .fill(if !has_backup && connected {
                                Color32::from_rgb(0x4f, 0x3e, 0x16)
                            } else {
                                Color32::from_rgb(0x28, 0x2c, 0x34)
                            })
                            .min_size(Vec2::new(half_w, 30.0));
                        if ui.add_enabled(connected && !busy, b_btn).clicked() {
                            out.push(Intent::FirmwareBackupStock);
                        }

                        let r_lbl = if restore_running { "Restoring…" } else { "Restore Stock" };
                        let r_enabled = fw_ready_v24 && has_backup && !busy;
                        let r_btn = egui::Button::new(RichText::new(r_lbl).strong().size(12.5))
                            .fill(if r_enabled {
                                Color32::from_rgb(0x3a, 0x2a, 0x24)
                            } else {
                                Color32::from_rgb(0x23, 0x26, 0x2d)
                            })
                            .min_size(Vec2::new(half_w, 30.0));
                        let r_resp = ui.add_enabled(r_enabled, r_btn);
                        if r_resp.clicked() {
                            fw.confirm_restore = true;
                            fw.confirm_install = false;
                            fw.risk_accepted = false;
                        }
                        if !r_enabled {
                            let tip = if !has_backup {
                                "Create or load a verified stock backup first.".to_string()
                            } else {
                                format!("Load OpenRig {BUNDLED_FW_VERSION} in Step 1 first.")
                            };
                            r_resp.on_disabled_hover_text(tip);
                        }
                    });

                    if let Some(note) = &fw.backup_notice {
                        ui.label(RichText::new(note).size(11.0).color(theme::WARN));
                    }
                },
            );

            flow_arrow(ui, has_backup);

            // ── STEP 3: Install to Pedal (Reversible) ─────────────────────────────
            let install_running = matches!(
                flash_st,
                FlashOpStatus::Running { kind: FlashOpKind::InstallOpenRig, .. }
            );
            let install_done = matches!(
                flash_st,
                FlashOpStatus::Done { kind: FlashOpKind::InstallOpenRig, .. }
            );
            let s3_cyan = Color32::from_rgb(75, 215, 235);
            step_card(
                ui,
                if has_backup { Color32::from_rgb(0x16, 0x1e, 0x26) } else { Color32::from_rgb(0x18, 0x19, 0x1f) },
                if install_done {
                    theme::OK.gamma_multiply(0.55)
                } else if has_backup {
                    s3_cyan.gamma_multiply(0.55)
                } else {
                    Color32::from_rgb(0x32, 0x35, 0x40)
                },
                |ui| {
                    step_header(
                        ui,
                        "3",
                        if install_done {
                            Color32::from_rgb(0x22, 0x7d, 0x4c)
                        } else if has_backup {
                            Color32::from_rgb(0x19, 0x6f, 0x8a)
                        } else {
                            Color32::from_rgb(0x3a, 0x3f, 0x4b)
                        },
                        "Install OpenRig to Pedal",
                        if has_backup { theme::TEXT } else { theme::MUTED },
                        if has_backup { "REVERSIBLE" } else { "LOCKED" },
                        if has_backup { s3_cyan } else { theme::MUTED },
                    );
                    ui.label(
                        RichText::new("Boot standalone without a PC and keep presets on pedal. Reversible anytime via Step 2.")
                            .size(11.5)
                            .color(theme::MUTED),
                    );

                    render_flash_op_status(ui, &flash_st, true, out);

                    ui.add_space(3.0);
                    // Older OpenRig installed: one button upgrades (Step 1, then this install).
                    let upgrade = connected && !fw_ready_v24 && tonex.fw_update_available();
                    // Rescue: holding Shift unlocks Install without a Step 2 backup (pedal whose flash can't be backed up).
                    let rescue = !has_backup && fw_ready_v24 && ui.input(|i| i.modifiers.shift);
                    let f_enabled = (fw_ready_v24 || upgrade) && (has_backup || rescue) && !busy && !fw.pending_upgrade;
                    let f_lbl = if install_running {
                        format!("Installing OpenRig {BUNDLED_FW_VERSION}…")
                    } else if rescue {
                        format!("Rescue Install {BUNDLED_FW_VERSION} (no backup)")
                    } else if !has_backup {
                        "Complete Step 2 Backup First".to_string()
                    } else if fw.pending_upgrade {
                        format!("Upgrading: loading {BUNDLED_FW_VERSION} in RAM…")
                    } else if upgrade {
                        let ver = tonex.fw_version_label().unwrap_or_else(|| "older".into());
                        format!("Upgrade {ver} → {BUNDLED_FW_VERSION}")
                    } else if !fw_ready_v24 {
                        format!("Complete Step 1 ({BUNDLED_FW_VERSION}) First")
                    } else if tonex.fw_from_flash == Some(true) || installed_same {
                        format!("Reinstall OpenRig {BUNDLED_FW_VERSION}")
                    } else {
                        format!("Install OpenRig {BUNDLED_FW_VERSION} to Pedal")
                    };
                    let f_btn = egui::Button::new(
                        RichText::new(f_lbl)
                            .strong()
                            .size(12.5)
                            .color(if f_enabled { Color32::WHITE } else { theme::MUTED }),
                    )
                    .fill(if f_enabled {
                        Color32::from_rgb(0x19, 0x6f, 0x8a)
                    } else {
                        Color32::from_rgb(0x23, 0x26, 0x2d)
                    })
                    .min_size(Vec2::new(ui.available_width(), 30.0));
                    let f_resp = ui.add_enabled(f_enabled, f_btn);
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
                    if !has_backup {
                        f_resp.on_disabled_hover_text("Complete Step 2 stock backup first to unlock.");
                    }
                },
            );

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.set_min_width(CARD_W);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close_clicked = true;
                    }
                });
            });
        });

    // ── Clickwrap Risk & Responsibility Confirmation Modal ────────────────────────
    if (fw.confirm_install || (fw.confirm_restore && has_backup)) && fw_ready_v24 && !busy {
        let is_install = fw.confirm_install;
        let title = if is_install {
            format!("Confirm Install OpenRig {BUNDLED_FW_VERSION}")
        } else {
            "Confirm Restore Stock Firmware".to_string()
        };
        let action_desc = if is_install {
            format!(
                "This writes OpenRig {BUNDLED_FW_VERSION} and your current 16 slots to the pedal's internal QSPI flash."
            )
        } else {
            "This writes your verified stock firmware backup back to the pedal's internal QSPI flash.".to_string()
        };

        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.set_min_width(406.0);
                ui.set_max_width(406.0);
                ui.spacing_mut().item_spacing.y = 8.0;

                ui.label(RichText::new(action_desc).strong().size(12.5).color(theme::TEXT));

                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x28, 0x1c, 0x1a))
                    .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.65)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("PROCEED AT YOUR OWN RISK")
                                .strong()
                                .size(11.5)
                                .color(theme::WARN),
                        );
                        ui.label(
                            RichText::new(
                                "Flashing firmware modifies your pedal's internal memory and may void the \
                                 manufacturer's warranty. This free open-source software is provided \"AS IS\" \
                                 without warranty of any kind. To the maximum extent permitted by applicable \
                                 law, askit.fun / OpenRig and its contributors are not responsible or liable \
                                 for any hardware damage, bricked device, or data loss.",
                            )
                            .size(11.5)
                            .color(theme::TEXT),
                        );
                        ui.label(
                            RichText::new("Independent open-source software (MIT License) — not affiliated with IK Multimedia.")
                                .size(10.5)
                                .color(theme::MUTED),
                        );
                    });

                ui.checkbox(
                    &mut fw.risk_accepted,
                    RichText::new("I understand this is at my own risk and accept full responsibility for my device.")
                        .strong()
                        .size(11.5)
                        .color(theme::TEXT),
                );

                ui.add_space(2.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirm_lbl = if is_install { "Confirm & Flash" } else { "Confirm & Restore" };
                    let confirm_col = if is_install {
                        Color32::from_rgb(0x19, 0x6f, 0x8a)
                    } else {
                        Color32::from_rgb(0x9a, 0x4b, 0x1e)
                    };
                    let confirm_btn = egui::Button::new(
                        RichText::new(confirm_lbl)
                            .strong()
                            .size(12.5)
                            .color(if fw.risk_accepted { Color32::WHITE } else { theme::MUTED }),
                    )
                    .fill(if fw.risk_accepted { confirm_col } else { Color32::from_rgb(0x28, 0x2c, 0x34) })
                    .min_size(Vec2::new(140.0, 30.0));

                    if ui.add_enabled(fw.risk_accepted, confirm_btn).clicked() {
                        fw.confirm_install = false;
                        fw.confirm_restore = false;
                        fw.risk_accepted = false;
                        if is_install {
                            out.push(Intent::FirmwareInstallOpenRig);
                        } else {
                            out.push(Intent::FirmwareRestoreStock);
                        }
                    }
                    if ui
                        .add(egui::Button::new("Cancel").min_size(Vec2::new(80.0, 30.0)))
                        .clicked()
                    {
                        fw.confirm_install = false;
                        fw.confirm_restore = false;
                        fw.risk_accepted = false;
                    }
                });
            });
    }

    fw.open = open && !close_clicked;
}
