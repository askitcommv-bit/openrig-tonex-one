//! Top Bar for OpenRig for ToneX One (uses shared `openrig_core::CoreShell` brand & updater chrome).

use super::midi_menu::{self, Midi};
use crate::intent::Intent;
use crate::sdp::BUNDLED_FW_VERSION;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use openrig_core::adaptive;
use openrig_core::icons::{self, Icon};
use openrig_core::layout::Layout as Screen;
use openrig_core::CoreShell;

use super::panes::{Chrome, Pane};

const TOP_BAR_H: f32 = 26.0;

/// What the top bar shows of the MIDI controller: its name, router and the control just pressed.
pub type MidiBar<'a> = Option<(&'a str, Midi<'a>, Option<pod_midi::map::Control>)>;

/// The top bar for the layout: the desktop bar on expanded windows (with a ⋯ for the "more" sheet
/// on touch), a compact app bar on tablets upright and phones.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    layout: Screen,
    shell: &mut CoreShell,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    tonex: &TonexManager,
    boot_ready: bool,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
    if layout.expanded() {
        desktop_bar(ctx, layout, shell, midi, controllers, tonex, boot_ready, chrome, out);
    } else {
        app_bar(ctx, layout, shell, midi, controllers, tonex, chrome, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn desktop_bar(
    ctx: &egui::Context,
    layout: Screen,
    shell: &mut CoreShell,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    tonex: &TonexManager,
    boot_ready: bool,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
    let pedal = tonex.pedal_name();
    // Touch: as tall as its finger-sized buttons.
    let (bar_h, margin_y) = if layout.touch { (layout.target() - 4.0, 6) } else { (TOP_BAR_H, 10) };
    egui::TopBottomPanel::top("top")
        .frame(
            egui::Frame::default()
                .fill(theme::PANEL)
                .inner_margin(egui::Margin::symmetric(16, margin_y)),
        )
        .show(ctx, |ui| {
            // Fixed row height keeps brand text, CPU readout, heart, pills, and buttons on one centerline.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), bar_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let connected = tonex.is_connected();
                    let meters_paused = openrig_core::ui_prefs::live_meters_paused(ctx);
                    shell.show_brand_badge(ui, ctx, connected, |ui| {
                        // Every read-out on the text line of the "OpenRig" name beside it.
                        let mono = |size| egui::FontId::monospace(size);
                        if connected {
                            let cpu_col = if tonex.cpu_pct >= 88 {
                                theme::ERR
                            } else if tonex.cpu_pct >= 72 {
                                theme::WARN
                            } else {
                                Color32::from_rgb(75, 200, 225)
                            };
                            let cpu_resp = CoreShell::badge_readout(ui, mono(12.0), |ui| {
                                ui.label(
                                    RichText::new(format!("{}% CPU", tonex.cpu_pct))
                                        .monospace()
                                        .size(12.0)
                                        .strong()
                                        .color(cpu_col),
                                )
                            });
                            if !meters_paused {
                                cpu_resp.on_hover_text(
                                    "Live meters & spectrum active (pause under Controllers -> MIDI for DAWs)",
                                );
                            }
                            if let Some(temp_c) = tonex.temp_c {
                                CoreShell::badge_readout(ui, mono(12.0), |ui| {
                                    openrig_core::status_widgets::show_die_temp(ui, temp_c, 12.0, Color32::from_rgb(75, 200, 225))
                                });
                            }
                            if tonex.is_ble_transport() {
                                let (badge, tip) = if tonex.board == Some(pod_midi::tonex::Board::ToneXOnePlus) {
                                    ("BLE", "Connected to ToneX One+ over onboard Bluetooth LE")
                                } else {
                                    ("BLE-MIDI", "Connected to pedal over Bluetooth LE MIDI adapter (Beta)")
                                };
                                CoreShell::badge_readout(ui, mono(10.5), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(badge)
                                                .monospace()
                                                .size(10.5)
                                                .strong()
                                                .color(Color32::from_rgb(75, 215, 235)),
                                        )
                                        .sense(egui::Sense::hover()),
                                    )
                                })
                                .on_hover_text(tip);
                            }
                        } else {
                            // No pedal to measure it: the same number worked out from the chain (r/tonex #114)
                            let est = tonex.cpu_estimate();
                            let pct = est.percent();
                            let col = if pct >= 88 { theme::ERR } else if pct >= 72 { theme::WARN } else { theme::MUTED };
                            let tip = cpu_estimate_tip(&est);
                            CoreShell::badge_readout(ui, mono(12.0), |ui| {
                                ui.label(RichText::new(format!("≈{pct}% CPU")).monospace().size(12.0).strong().color(col))
                            })
                            .on_hover_text(tip);
                            CoreShell::badge_readout(ui, egui::FontId::proportional(12.0), |ui| {
                                ui.label(RichText::new("(Offline)").size(12.0).color(theme::MUTED))
                            });
                        }
                        if meters_paused {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("DAW: Meters Paused")
                                            .size(11.0)
                                            .strong()
                                            .color(theme::WARN),
                                    )
                                    .min_size(egui::vec2(0.0, 20.0)),
                                )
                                .on_hover_text("Live meter & spectrum SysEx streaming is paused - click to resume")
                                .clicked()
                            {
                                out.push(Intent::SetLiveMetersPaused(false));
                            }
                        }
                    });

                    // One Controllers button (MIDI, Bluetooth, keys); on narrow touch tablets and
                    // unfolded foldables (< 1080 pt) just "Controllers (n)", so Undo/Redo on the
                    // right never collide with the left cluster.
                    ui.separator();
                    let tight_touch = layout.touch && layout.size.x < 1080.0;
                    controllers_button(ui, midi, controllers, chrome, tight_touch);
                    pedals_button(ui, tonex);

                    let fw_update_available = tonex.needs_other_firmware();

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if layout.touch && adaptive::more_button(ui, layout).clicked() {
                            chrome.more_open = true;
                        }
                        let fw_btn = if !connected && boot_ready {
                            egui::Button::new(
                                RichText::new("Firmware · Ready to Boot!")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
                        } else {
                            let label = if fw_update_available {
                                "Firmware   "
                            } else {
                                "Firmware"
                            };
                            egui::Button::new(
                                RichText::new(label)
                                    .strong()
                                    .color(Color32::from_rgb(75, 215, 235)),
                            )
                        };
                        let fw_hover = if fw_update_available {
                            let cur = tonex
                                .fw_version_label()
                                .unwrap_or_else(|| "an older version".into());
                            let new = tonex.bundled_fw().map_or(BUNDLED_FW_VERSION, |fw| fw.version);
                            format!(
                                "Newer firmware {new} available (pedal runs {cur}) - click to update"
                            )
                        } else {
                            "Boot OpenRig Firmware to RAM (RAM only), back up stock firmware, or manage custom firmware"
                                .into()
                        };
                        let fw_resp = ui.add(fw_btn).on_hover_text(fw_hover);
                        if fw_update_available {
                            let dot_pos = egui::pos2(
                                fw_resp.rect.right() - 10.0,
                                fw_resp.rect.center().y,
                            );
                            ui.painter().circle_filled(dot_pos, 3.5, theme::WARN);
                        }
                        if fw_resp.clicked() {
                            out.push(Intent::OpenFirmware);
                        }
                        shell.show_update_button(ui, ctx);
                        // On narrow touch tablets / unfolded foldables (< 1080 pt), keep Stage,
                        // Reconnect, and Panels in the ⋯ More sheet so the top bar never collides
                        // with the MIDI controller section on the left.
                        if !tight_touch
                            && ui
                                .button("Stage")
                                .on_hover_text("Stage View: live performance screen (windowed or full screen, F toggles, Esc leaves)")
                                .clicked()
                        {
                            out.push(Intent::StageView(true));
                        }
                        if !tight_touch
                            && ui
                                .button("Reconnect")
                                .on_hover_text(format!("Reconnect {pedal} USB MIDI"))
                                .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Reconnect));
                        }
                        // Right to left: Redo sits right of Undo. Shortcut names as the platform
                        // writes them (Cmd on macOS).
                        let short = |shift: bool| {
                            let mods = if shift { egui::Modifiers::COMMAND | egui::Modifiers::SHIFT } else { egui::Modifiers::COMMAND };
                            ctx.format_shortcut(&egui::KeyboardShortcut::new(mods, egui::Key::Z))
                        };
                        let redo = tonex.redo_label();
                        if openrig_core::icons::icon_button(ui, openrig_core::icons::Icon::Redo, redo.is_some())
                            .on_hover_text(format!("Redo: {} ({})", redo.unwrap_or_default(), short(true)))
                            .on_disabled_hover_text("Nothing to redo on this preset")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Redo));
                        }
                        let undo = tonex.undo_label();
                        if openrig_core::icons::icon_button(ui, openrig_core::icons::Icon::Undo, undo.is_some())
                            .on_hover_text(format!("Undo: {} ({})", undo.unwrap_or_default(), short(false)))
                            .on_disabled_hover_text("Nothing to undo on this preset")
                            .clicked()
                        {
                            out.push(Intent::Tonex(TonexIntent::Undo));
                        }
                        let midi_router = midi.and_then(|(_, r, _)| r);
                        if !tight_touch {
                        openrig_core::widgets::panels_menu_button_with(
                            ui,
                            "tonex_top_panels",
                            &[
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_library",
                                    label: "Setlists & Presets",
                                    hint: "Left sidebar with PC setlists and 16 hardware preset slots · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_toolbar",
                                    label: "Rig Controls",
                                    hint: "Play bar (Bypass, Trails, Tuner, A/B, Tap Tempo, Footswitch & Pedal Knobs) · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_flow",
                                    label: "Signal Flow",
                                    hint: "Interactive effect chain diagram · right-click: Map Key / MIDI",
                                },
                                openrig_core::widgets::PanelToggle {
                                    key: "tonex_inspector",
                                    label: "Block Settings",
                                    hint: "Bottom inspector cards for the selected block(s) · right-click: Map Key / MIDI",
                                },
                            ],
                            Some("Right-click any section to map Key / MIDI"),
                            |ui, panel, resp| {
                                let target = pod_midi::map::Target::TonexTogglePanel {
                                    panel: panel.key.to_string(),
                                };
                                let info = midi_menu::info(&resp.ctx, &target, midi_router);
                                let midi_badge = info.effective_midi();
                                if info.key.is_some() || midi_badge.is_some() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(m) = midi_badge {
                                            ui.label(
                                                RichText::new(m)
                                                    .monospace()
                                                    .size(10.0)
                                                    .color(Color32::from_rgb(75, 215, 235)),
                                            );
                                        }
                                        if let Some(k) = &info.key {
                                            ui.label(
                                                RichText::new(k)
                                                    .monospace()
                                                    .size(10.0)
                                                    .color(theme::OK),
                                            );
                                        }
                                    });
                                }
                                midi_menu::attach(resp, target, midi_router, out);
                            },
                        );
                        }
                    });
                },
            );
        });
}

/// The Controllers button (core's): toggles the Controllers panel, which the app draws.
/// One window per pedal: which pedal this window is, and the other plugged-in pedals to open in a
/// window of their own or switch this one to. Only there while another pedal is plugged in or
/// this is a pedal window ([`crate::window_pedal`]).
fn pedals_button(ui: &mut egui::Ui, tonex: &TonexManager) {
    use crate::window_pedal as wp;
    let others = wp::others();
    if !others.several && others.free.is_empty() && wp::profile() == wp::Profile::Base {
        return;
    }
    let model = tonex.board.map(|b| b.usb_name());
    let this = match tonex.chip_uid {
        Some(uid) => wp::pedal_label(model.unwrap_or("Pedal"), uid),
        None => "Pedals".to_string(),
    };
    ui.separator();
    ui.menu_button(format!("{this} ▾"), |ui| {
        ui.label(RichText::new("Each pedal has its own window, with its own setlists and settings.").size(12.0).color(theme::MUTED));
        if others.free.is_empty() {
            ui.label(RichText::new("Every plugged-in pedal has a window.").size(12.0));
        }
        for &uid in &others.free {
            let name = wp::pedal_label("Pedal", uid);
            if ui.button(format!("Open {name} in a new window")).clicked() {
                let _ = wp::open_window_for(uid);
                ui.close_menu();
            }
            if ui.button(format!("Switch this window to {name}")).clicked() {
                wp::switch_to(ui.ctx(), uid);
                ui.close_menu();
            }
        }
    });
}

pub fn controllers_button(
    ui: &mut egui::Ui,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    chrome: &mut Chrome,
    short: bool,
) {
    let st = midi_menu::status(ui.ctx(), midi.map(|(name, _, _)| name), midi.and_then(|(_, r, _)| r));
    let bt = controllers.and_then(|c| c.bluetooth);
    if openrig_core::controllers::controllers_button(ui, &st, bt, chrome.controllers_open, short) {
        chrome.controllers_open = !chrome.controllers_open;
    }
}

/// Tablet upright and phone: one finger-sized row. On the left the current preset, with its
/// setlist and the pedal's state under it (a tablet opens the setlist drawer from it, a phone its
/// Presets pane). On the right ⋯ (the "more" sheet: MIDI, firmware, updates, size, about), Stage
/// on a tablet (a phone has it in the navigation), redo, undo, Save while the preset has unsaved
/// edits, and Update when a release is out.
#[allow(clippy::too_many_arguments)]
fn app_bar(
    ctx: &egui::Context,
    layout: Screen,
    shell: &mut CoreShell,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    tonex: &TonexManager,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
    let pedal = tonex.pedal_name();
    let h = layout.target().max(32.0);
    egui::TopBottomPanel::top("top")
        .frame(egui::Frame::default().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(8, 4)))
        .show(ctx, |ui| {
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), h), Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if adaptive::more_button(ui, layout).clicked() {
                    chrome.more_open = true;
                }
                if layout.medium() {
                    openrig_core::status_widgets::show_status_clock_and_battery(ui, None);
                    if tonex.is_connected() {
                        if let Some(temp_c) = tonex.temp_c {
                            ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
                            openrig_core::status_widgets::show_die_temp(ui, temp_c, 11.5, theme::MUTED);
                        }
                    }
                    // A tablet upright: the Controllers button in the bar; a phone: in the ⋯ sheet.
                    controllers_button(ui, midi, controllers, chrome, true);
                }
                if layout.medium()
                    && ui
                        .button("Stage")
                        .on_hover_text("Stage View: the current preset in large type with big previous / next buttons, for playing live")
                        .clicked()
                {
                    out.push(Intent::StageView(true));
                }
                let side = egui::vec2(h, h);
                let redo = tonex.redo_label();
                let redo_tip = match redo {
                    Some(lbl) => format!("Redo: {lbl}"),
                    None => "Nothing to redo on this preset".to_string(),
                };
                if icon_square(ui, Icon::Redo, redo.is_some(), side)
                    .on_hover_text(&redo_tip)
                    .on_disabled_hover_text("Nothing to redo on this preset")
                    .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::Redo));
                }
                let undo = tonex.undo_label();
                let undo_tip = match undo {
                    Some(lbl) => format!("Undo: {lbl}"),
                    None => "Nothing to undo on this preset".to_string(),
                };
                if icon_square(ui, Icon::Undo, undo.is_some(), side)
                    .on_hover_text(&undo_tip)
                    .on_disabled_hover_text("Nothing to undo on this preset")
                    .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::Undo));
                }
                let slot = tonex.active_slot;
                let dirty = tonex.is_active_setlist_on_pedal() && tonex.is_slot_dirty(slot);
                if dirty
                    && ui
                        .add(egui::Button::new(RichText::new("Save").strong().color(theme::OK)).min_size(egui::vec2(64.0, h)))
                        .on_hover_text(format!("Save this preset's edits to {pedal}"))
                        .clicked()
                {
                    out.push(Intent::Tonex(TonexIntent::SaveSlot(slot)));
                }
                shell.show_update_button(ui, ctx);
                // The rest of the row: the preset.
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
                let hover_fill = resp.is_pointer_button_down_on().then_some(theme::CARD_HOVER);
                if let Some(fill) = hover_fill {
                    ui.painter().rect_filled(rect, 8.0, fill);
                }
                let mut left = rect.left() + 6.0;
                if layout.medium() {
                    let icon = egui::Rect::from_min_size(egui::pos2(left, rect.top()), egui::vec2(28.0, h));
                    icons::paint_sized(ui.painter(), icon, Icon::Menu, theme::TEXT, 18.0);
                    left = icon.right() + 8.0;
                }
                paint_preset_title(ui, egui::Rect::from_min_max(egui::pos2(left, rect.top()), rect.max), tonex, dirty);
                if resp.clicked() {
                    if layout.medium() {
                        chrome.presets_drawer = true;
                    } else {
                        chrome.pane = Pane::Presets;
                    }
                }
            });
        });
}

/// The app bar's title: "01  Preset name" (red with * when unsaved) over "Setlist · 54% CPU"
/// (or "Offline"), each cut short with … when too long.
fn paint_preset_title(ui: &egui::Ui, rect: egui::Rect, tonex: &TonexManager, dirty: bool) {
    let slot = tonex.active_slot as usize;
    let name = tonex.presets().get(slot).map(|p| p.name.as_str()).unwrap_or("");
    let shown = if name.is_empty() { "Empty slot" } else { name };
    let title = if dirty { format!("{:02}  {shown} *", slot + 1) } else { format!("{:02}  {shown}", slot + 1) };
    let connected = tonex.is_connected();
    let setlist = tonex.setlists.get(tonex.active_setlist).map(|s| s.name.as_str()).unwrap_or("");
    let (sub, sub_col) = if connected {
        if tonex.is_ble_transport() {
            let tag = if tonex.board == Some(pod_midi::tonex::Board::ToneXOnePlus) { "BLE" } else { "BLE-MIDI" };
            (format!("{setlist} · {}% CPU · {tag}", tonex.cpu_pct), cpu_color(tonex.cpu_pct))
        } else {
            (format!("{setlist} · {}% CPU", tonex.cpu_pct), cpu_color(tonex.cpu_pct))
        }
    } else {
        (format!("{setlist} · Offline"), theme::MUTED)
    };
    let one_line = |text: String, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text, egui::FontId::proportional(size), color);
        job.wrap.max_width = (rect.width() - 16.0).max(10.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('…');
        ui.painter().layout_job(job)
    };
    let top = one_line(title, 15.5, if dirty { theme::ERR } else { theme::TEXT });
    let bottom = one_line(sub, 11.5, sub_col);
    let total = top.size().y + bottom.size().y;
    let y = rect.center().y - total * 0.5;
    let dot_x = rect.left() + 4.0;
    ui.painter().circle_filled(egui::pos2(dot_x, y + top.size().y * 0.5), 4.0, if connected { theme::OK } else { theme::MUTED });
    let x = dot_x + 12.0;
    ui.painter().galley(egui::pos2(x, y), top, theme::TEXT);
    ui.painter().galley(egui::pos2(x, y + total - bottom.size().y), bottom, sub_col);
}

pub(super) fn cpu_estimate_tip(est: &pod_midi::tonex_cpu::CpuEstimate) -> String {
    let mut tip = format!(
        "Estimated CPU load from block costs measured on firmware v1.3.46. Bypassed blocks cost nothing.\n\nBase  {:.0}%",
        pod_midi::tonex_cpu::BASE
    );
    for &(blk, eff, cost) in &est.parts {
        tip.push_str(&format!("\n{}  {:.0}%", cpu_part_name(blk, eff), cost));
    }
    if est.percent() >= 95 {
        tip.push_str("\n\nOver ~95% the pedal can crackle: bypass a block or use one amp.");
    }
    tip
}

pub(super) fn cpu_color(pct: u8) -> Color32 {
    if pct >= 88 {
        theme::ERR
    } else if pct >= 72 {
        theme::WARN
    } else {
        Color32::from_rgb(75, 200, 225)
    }
}

/// A square icon button `side` big (finger-sized in the app bar).
fn icon_square(ui: &mut egui::Ui, icon: Icon, enabled: bool, side: egui::Vec2) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new("").frame(false).min_size(side));
    let col = if enabled { theme::TEXT } else { ui.visuals().weak_text_color().gamma_multiply(0.6) };
    icons::paint_sized(ui.painter(), resp.rect, icon, col, 18.0);
    resp
}

/// A line of the offline CPU estimate's breakdown: the block's type (its slot when that differs).
fn cpu_part_name(blk: usize, eff: usize) -> String {
    let kind = crate::tonex::block_category_title(eff);
    if blk == eff { kind.to_string() } else { format!("{kind} (in {}'s slot)", crate::tonex::block_category_title(blk)) }
}
