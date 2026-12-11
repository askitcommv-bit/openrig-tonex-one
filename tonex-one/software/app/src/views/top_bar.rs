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
    sdp_present: bool,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
    if layout.expanded() {
        desktop_bar(ctx, layout, shell, midi, controllers, tonex, sdp_present, chrome, out);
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
    sdp_present: bool,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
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
                    shell.show_brand_badge(ui, ctx, connected, |ui| {
                        if connected {
                            let cpu_col = if tonex.cpu_pct >= 88 {
                                theme::ERR
                            } else if tonex.cpu_pct >= 72 {
                                theme::WARN
                            } else {
                                Color32::from_rgb(75, 200, 225)
                            };
                            ui.label(
                                RichText::new(format!("{}% CPU", tonex.cpu_pct))
                                    .monospace()
                                    .size(12.0)
                                    .strong()
                                    .color(cpu_col),
                            );
                        } else {
                            // No pedal to measure it: the same number worked out from the chain (r/tonex #114)
                            let est = tonex.cpu_estimate();
                            let pct = est.percent();
                            let col = if pct >= 88 { theme::ERR } else if pct >= 72 { theme::WARN } else { theme::MUTED };
                            let mut tip = format!(
                                "Estimated: the pedal isn't connected, so this adds up what each block costs on it                                  (measured on firmware v1.3.46). Bypassed blocks cost nothing.

Base  {:.0}%",
                                pod_midi::tonex_cpu::BASE
                            );
                            for &(blk, eff, cost) in &est.parts {
                                tip.push_str(&format!("
{}  {:.0}%", cpu_part_name(blk, eff), cost));
                            }
                            if pct >= 95 {
                                tip.push_str("

Over ~95% the pedal can crackle: bypass a block or use one amp.");
                            }
                            ui.label(RichText::new(format!("≈{pct}% CPU")).monospace().size(12.0).strong().color(col))
                                .on_hover_text(tip);
                            ui.label(RichText::new("(Offline)").size(12.0).color(theme::MUTED));
                        }
                    });

                    ui.separator();
                    midi_pills(ui, midi, controllers, connected, out);
                    let bt = controllers.and_then(|c| c.bluetooth);
                    if openrig_core::bluetooth_panel::bluetooth_button(ui, bt, chrome.bluetooth_open) {
                        chrome.bluetooth_open = !chrome.bluetooth_open;
                        if chrome.bluetooth_open {
                            out.push(Intent::BluetoothStart);
                        }
                    }

                    let fw_update_available =
                        connected && !tonex.is_fw_current() && !tonex.fw_newer_than_bundled();

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if layout.touch && adaptive::more_button(ui, layout).clicked() {
                            chrome.more_open = true;
                        }
                        let fw_btn = if !connected && sdp_present {
                            egui::Button::new(
                                RichText::new("Firmware · SDP Ready!")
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
                            format!(
                                "Newer firmware {BUNDLED_FW_VERSION} available (pedal runs {cur}) — click to update"
                            )
                        } else {
                            "Boot Open Firmware to RAM (zero risk), backup stock firmware, or manage custom firmware"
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
                        let tight_touch = layout.touch && layout.size.x < 1080.0;
                        if !tight_touch
                            && ui
                                .button("Stage")
                                .on_hover_text("Stage view: full screen with the current preset, its notes and big previous / next buttons, for playing live (Esc to leave)")
                                .clicked()
                        {
                            out.push(Intent::StageView(true));
                        }
                        if !tight_touch
                            && ui
                                .button("Reconnect")
                                .on_hover_text("Reconnect ToneX One USB MIDI")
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
                                if info.key.is_some() || info.midi.is_some() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(m) = &info.midi {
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

/// The MIDI (and Keys) pills: the controller, its mappings, the controller picker and Bluetooth
/// (in the MIDI menu, as intents after it).
pub fn midi_pills(
    ui: &mut egui::Ui,
    midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    connected: bool,
    out: &mut Vec<Intent>,
) {
    let mut from_section = Vec::new();
    let mut draw_section = |ui: &mut egui::Ui| match controllers {
        Some(c) => super::controllers_menu::section(ui, c, &mut from_section),
        None => false,
    };
    midi_menu::pills(
        ui,
        midi.map(|(name, _, _)| name),
        midi.and_then(|(_, r, _)| r),
        midi.and_then(|(_, _, p)| p),
        connected && controllers.is_none_or(|c| c.pedal_map_shown),
        controllers.is_some().then_some(&mut draw_section as &mut dyn FnMut(&mut egui::Ui) -> bool),
        out,
    );
    out.extend(from_section);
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
    _midi: MidiBar<'_>,
    controllers: Option<&crate::midi_surface::ControllersMenu>,
    tonex: &TonexManager,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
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
                    if let Some((dbm, dev_name)) = controllers
                        .and_then(|c| c.bluetooth)
                        .and_then(|b| openrig_core::bluetooth_panel::worst_connected_signal(b.state()))
                    {
                        let (_, q, _) = openrig_core::bluetooth_panel::signal_quality(dbm);
                        let (sr, sresp) = ui.allocate_exact_size(egui::vec2(18.0, 14.0), egui::Sense::click());
                        openrig_core::bluetooth_panel::signal_bars(ui.painter(), sr, dbm);
                        if sresp.on_hover_text(format!("{dev_name}: {q} signal ({dbm} dBm)")).clicked() {
                            out.push(Intent::OpenBluetooth);
                        }
                    }
                }
                if layout.medium()
                    && ui
                        .button("Stage")
                        .on_hover_text("Stage view: the current preset in large type with big previous / next buttons, for playing live")
                        .clicked()
                {
                    out.push(Intent::StageView(true));
                }
                let side = egui::vec2(h, h);
                let redo = tonex.redo_label();
                if icon_square(ui, Icon::Redo, redo.is_some(), side).on_hover_text("Redo").clicked() {
                    out.push(Intent::Tonex(TonexIntent::Redo));
                }
                let undo = tonex.undo_label();
                if icon_square(ui, Icon::Undo, undo.is_some(), side).on_hover_text("Undo").clicked() {
                    out.push(Intent::Tonex(TonexIntent::Undo));
                }
                let slot = tonex.active_slot;
                let dirty = tonex.is_active_setlist_on_pedal() && tonex.is_slot_dirty(slot);
                if dirty
                    && ui
                        .add(egui::Button::new(RichText::new("Save").strong().color(theme::OK)).min_size(egui::vec2(64.0, h)))
                        .on_hover_text("Save this preset's edits to ToneX One")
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
        (format!("{setlist} · {}% CPU", tonex.cpu_pct), cpu_color(tonex.cpu_pct))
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

fn cpu_color(pct: u8) -> Color32 {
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
