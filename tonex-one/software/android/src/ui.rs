//! The proof of concept's one screen, landscape tablet first: the pedal's 16 presets as large
//! touch tiles (left), the link check (right), OpenRig's top bar and status bar.

use crate::checks::{CheckKind, CheckResult};
use crate::controller::{Controller, CtlCmd, CtlView};
use crate::link::{Cmd, Link, Status, View};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
};
use openrig_core::theme;
use pod_midi::tonex::NUM_SLOTS;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a tile glows after the pedal switched to it.
const PEDAL_GLOW: Duration = Duration::from_millis(1600);

pub struct PocApp {
    link: Link,
    controller: Controller,
    logo: egui::TextureHandle,
}

impl PocApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::apply(&ctx);
        ctx.style_mut(|s| {
            // Finger-sized controls.
            s.spacing.interact_size.y = 44.0;
            s.spacing.button_padding = vec2(18.0, 10.0);
            s.spacing.item_spacing = vec2(10.0, 10.0);
            s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(17.0));
            s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(16.0));
        });
        let logo = egui::ColorImage::from_rgba_unmultiplied([128, 128], include_bytes!("../../assets/logo/icon-128.rgba"));
        let logo = ctx.load_texture("openrig-logo", logo, egui::TextureOptions::LINEAR);
        let repaint_ctx = ctx.clone();
        let repaint: pod_midi::tonex::Waker = Arc::new(move || repaint_ctx.request_repaint());
        let link = Link::start(Arc::clone(&repaint));
        let controller = Controller::start(link.sender(), Arc::clone(&link.view), repaint);
        PocApp { link, controller, logo }
    }
}

impl eframe::App for PocApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let v = self.link.snapshot();
        let c = self.controller.snapshot();
        let animating = v.pending.is_some()
            || v.from_pedal.is_some_and(|(_, t)| t.elapsed() < PEDAL_GLOW)
            || v.status != Status::Connected
            || c.scanning
            || c.last.as_ref().is_some_and(|(_, t)| t.elapsed() < PEDAL_GLOW);
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            // Uptime clock.
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        system_bar_insets(ctx);
        top_bar(ctx, &v, &self.logo);
        status_bar(ctx, &v);
        egui::SidePanel::right("checks")
            .exact_width((ctx.screen_rect().width() * 0.36).clamp(360.0, 560.0))
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(16.0))
            .show(ctx, |ui| checks_panel(ui, &v, &self.link, &c, &self.controller));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(20.0))
            .show(ctx, |ui| presets_panel(ui, &v, &self.link));
    }
}

/// Keeps the UI out from under Android's status and navigation bars (the fullscreen theme hides
/// the status bar; MagicUI still draws the navigation bar over the window's bottom 58 px).
fn system_bar_insets(ctx: &egui::Context) {
    let Some([_, top, _, bottom]) = crate::content_rect_px() else { return };
    let ppp = ctx.pixels_per_point();
    let screen = ctx.screen_rect();
    let top = top as f32 / ppp;
    let bottom = (screen.height() * ppp - bottom as f32).max(0.0) / ppp;
    for (id, h, is_top) in [("inset_top", top, true), ("inset_bottom", bottom, false)] {
        if h >= 1.0 {
            let panel = if is_top { egui::TopBottomPanel::top(id) } else { egui::TopBottomPanel::bottom(id) };
            panel.exact_height(h).show_separator_line(false).frame(egui::Frame::new().fill(theme::BG)).show(ctx, |_| {});
        }
    }
}

fn version_line() -> String {
    format!("v{} — by askit.fun", crate::version())
}

fn top_bar(ctx: &egui::Context, v: &View, logo: &egui::TextureHandle) {
    egui::TopBottomPanel::top("bar")
        .exact_height(68.0)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(18, 0)))
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add(egui::Image::new(logo).fit_to_exact_size(vec2(42.0, 42.0)).corner_radius(CornerRadius::same(9)));
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    ui.label(RichText::new("OpenRig for ToneX One").size(21.0).strong().color(theme::TEXT));
                    ui.label(RichText::new(version_line()).size(13.0).color(theme::MUTED));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| status_pill(ui, v));
            });
        });
}

fn status_pill(ui: &mut Ui, v: &View) {
    let (dot, text) = match v.status {
        Status::Connected => {
            let fw = v.fw().map(|(a, b, c)| format!(" · firmware v{a}.{b}.{c}")).unwrap_or_default();
            (theme::OK, format!("{}{fw}", v.port))
        }
        Status::Connecting => (theme::WARN, "Opening the ToneX One…".to_string()),
        Status::Searching => (theme::MUTED, "Plug in the ToneX One (USB-C)".to_string()),
    };
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(egui::Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                let pulse = if v.status == Status::Connected {
                    1.0
                } else {
                    0.55 + 0.45 * ((ui.input(|i| i.time) * 3.0).sin() as f32 * 0.5 + 0.5)
                };
                ui.painter().circle_filled(r.center(), 6.0, dot.gamma_multiply(pulse));
                ui.label(RichText::new(text).size(15.0).color(theme::TEXT));
            });
        });
}

fn status_bar(ctx: &egui::Context, v: &View) {
    egui::TopBottomPanel::bottom("status")
        .exact_height(34.0)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(16, 0)))
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                if let Some((_, line)) = v.log.front() {
                    ui.label(RichText::new(line).size(13.0).color(theme::MUTED));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Label::new(RichText::new("by askit.fun").size(13.0).color(theme::CYAN)).sense(Sense::click())).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab("https://askit.fun"));
                    }
                    ui.label(RichText::new("Android proof of concept |").size(13.0).color(theme::MUTED));
                });
            });
        });
}

fn presets_panel(ui: &mut Ui, v: &View, link: &Link) {
    // Header: the active preset, big, and the link's timings.
    ui.horizontal(|ui| {
        let (num, name) = match v.active {
            Some(s) => (format!("{:02}", s + 1), v.presets.get(s as usize).map(|p| p.name.clone()).unwrap_or_default()),
            None => ("--".into(), String::new()),
        };
        ui.label(RichText::new(num).size(44.0).strong().color(theme::CYAN));
        ui.vertical(|ui| {
            ui.label(RichText::new("ACTIVE PRESET").size(12.0).color(theme::MUTED));
            let name = if name.is_empty() && v.status != Status::Connected { "Waiting for the pedal".to_string() } else { name };
            ui.label(RichText::new(name).size(26.0).strong());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some((slot, t)) = v.from_pedal {
                if t.elapsed() < Duration::from_secs(6) {
                    chip(ui, &format!("Footswitch → {:02}", slot + 1), theme::OK);
                }
            }
            if let Some(ms) = median(&v.select_ms) {
                chip(ui, &format!("switch {ms:.0} ms"), theme::MUTED);
            }
            if let Some(ms) = v.list_ms {
                chip(ui, &format!("list {ms:.0} ms"), theme::MUTED);
            }
            if let Some(ms) = v.connect_ms {
                chip(ui, &format!("connect {ms:.0} ms"), theme::MUTED);
            }
        });
    });
    ui.add_space(14.0);

    let connected = v.status == Status::Connected;
    let avail = ui.available_size();
    let cols = 4usize;
    let rows = NUM_SLOTS.div_ceil(cols);
    let gap = 14.0;
    let w = (avail.x - gap * (cols as f32 - 1.0)) / cols as f32;
    let h = ((avail.y - gap * (rows as f32 - 1.0)) / rows as f32).clamp(64.0, 150.0);
    let origin = ui.cursor().min;
    for slot in 0..NUM_SLOTS {
        let (c, r) = (slot % cols, slot / cols);
        let rect = Rect::from_min_size(origin + vec2(c as f32 * (w + gap), r as f32 * (h + gap)), vec2(w, h));
        let resp = ui.interact(rect, ui.id().with(("slot", slot)), if connected { Sense::click() } else { Sense::hover() });
        preset_tile(ui, rect, slot as u8, v, resp.is_pointer_button_down_on());
        if resp.clicked() {
            link.send(Cmd::Select(slot as u8));
        }
    }
    ui.allocate_rect(Rect::from_min_size(origin, vec2(avail.x, rows as f32 * (h + gap))), Sense::hover());
}

fn preset_tile(ui: &Ui, rect: Rect, slot: u8, v: &View, pressed: bool) {
    let p = ui.painter();
    let entry = v.presets.get(slot as usize);
    let filled = entry.is_some_and(|e| e.filled);
    let active = v.active == Some(slot);
    let pending = v.pending.is_some_and(|(s, _)| s == slot);
    let glow = v
        .from_pedal
        .filter(|&(s, t)| s == slot && t.elapsed() < PEDAL_GLOW)
        .map(|(_, t)| 1.0 - t.elapsed().as_secs_f32() / PEDAL_GLOW.as_secs_f32());
    let rect = if pressed { rect.shrink(3.0) } else { rect };
    let radius = CornerRadius::same(14);

    let fill = if active {
        theme::CYAN.gamma_multiply(0.16)
    } else if filled {
        theme::CARD
    } else {
        theme::PANEL
    };
    p.rect_filled(rect, radius, fill);
    if let Some(g) = glow {
        p.rect_filled(rect.expand(4.0 * g), CornerRadius::same(18), theme::OK.gamma_multiply(0.22 * g));
        p.rect_stroke(rect, radius, Stroke::new(3.0_f32, theme::OK.gamma_multiply(g.max(0.3))), StrokeKind::Inside);
    } else if pending {
        let t = (ui.input(|i| i.time) * 6.0).sin() as f32 * 0.5 + 0.5;
        p.rect_stroke(rect, radius, Stroke::new(2.5_f32, theme::WARN.gamma_multiply(0.5 + 0.5 * t)), StrokeKind::Inside);
    } else if active {
        p.rect_stroke(rect, radius, Stroke::new(2.5_f32, theme::CYAN), StrokeKind::Inside);
    } else {
        p.rect_stroke(rect, radius, Stroke::new(1.0_f32, theme::LINE), StrokeKind::Inside);
    }

    let pad = 14.0;
    p.text(
        rect.left_top() + vec2(pad, pad - 2.0),
        Align2::LEFT_TOP,
        format!("{:02}", slot + 1),
        FontId::proportional(15.0),
        if active { theme::CYAN } else { theme::MUTED },
    );
    if entry.is_some_and(|e| e.unsaved) {
        p.text(rect.right_top() + vec2(-pad, pad - 2.0), Align2::RIGHT_TOP, "edited", FontId::proportional(13.0), theme::WARN);
    }
    let (name, color) = match entry {
        Some(e) if filled && !e.name.is_empty() => (e.name.clone(), theme::TEXT),
        Some(_) if filled => (format!("Preset {}", slot + 1), theme::TEXT),
        Some(_) => ("empty".to_string(), theme::MUTED.gamma_multiply(0.6)),
        None => (String::new(), theme::MUTED),
    };
    let galley = p.layout(name, FontId::proportional(if rect.height() > 100.0 { 21.0 } else { 18.0 }), color, rect.width() - 2.0 * pad);
    p.galley(pos2(rect.left() + pad, rect.bottom() - pad - galley.size().y), galley, color);
}

fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(13.0).color(color));
        });
}

fn median(xs: &[f32]) -> Option<f32> {
    (!xs.is_empty()).then(|| crate::checks::Stats::of(xs).median)
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

/// The Bluetooth controller card: permission, scan, pick one, then its state and last message.
fn controller_card(ui: &mut Ui, v: &View, c: &CtlView, ctl: &Controller) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Bluetooth controller").size(17.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if c.remembered.is_some() && ui.button("Forget").clicked() {
                    ctl.send(CtlCmd::Forget);
                }
            });
        });
        if let Some(why) = &c.blocked {
            ui.label(RichText::new(why).size(14.0).color(theme::WARN));
            if c.needs_permission && ui.button("Allow").clicked() {
                ctl.send(CtlCmd::AskPermission);
            }
            return;
        }
        match &c.remembered {
            Some((_, name)) => {
                let color = if c.listening { theme::CYAN } else { theme::WARN };
                ui.label(RichText::new(name).size(16.0).color(theme::TEXT));
                ui.label(RichText::new(if c.listening { "Connected: listening" } else { c.state.as_str() }).size(13.0).color(color));
                match &c.last {
                    Some((what, t)) => {
                        let fresh = t.elapsed() < PEDAL_GLOW;
                        ui.label(
                            RichText::new(format!("{}  ·  {} messages", what, c.messages))
                                .size(14.0)
                                .color(if fresh { theme::CYAN } else { theme::MUTED }),
                        );
                    }
                    None => {
                        ui.label(RichText::new("A, B = previous / next preset · C, D = presets 1, 2 · Program n = preset n").size(13.0).color(theme::MUTED));
                    }
                }
                if let Some(ms) = median(&v.controller_ms) {
                    kv(ui, "Message in → pedal confirmed", &format!("{ms:.0} ms median ({} presses)", v.controller_ms.len()));
                }
            }
            None => {
                ui.label(RichText::new("A Bluetooth MIDI footswitch (or a phone running the OpenRig test pedal) switches the pedal's presets through the tablet.").size(13.0).color(theme::MUTED));
                let label = if c.scanning { "Looking…" } else { "Find controllers" };
                if ui.add_enabled(!c.scanning, egui::Button::new(label)).clicked() {
                    ctl.send(CtlCmd::Scan);
                }
                for (address, name, rssi) in &c.found {
                    ui.horizontal(|ui| {
                        let shown = if name.is_empty() { address.as_str() } else { name.as_str() };
                        ui.label(RichText::new(shown).size(15.0));
                        ui.label(RichText::new(format!("{rssi} dBm")).size(12.0).color(theme::MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Use").clicked() {
                                ctl.send(CtlCmd::Use(address.clone(), shown.to_string()));
                            }
                        });
                    });
                }
                if !c.scanning && c.found.is_empty() {
                    ui.label(RichText::new("None found yet: switch the controller on (or open the test pedal app) and look again.").size(13.0).color(theme::MUTED));
                }
            }
        }
    });
}

fn checks_panel(ui: &mut Ui, v: &View, link: &Link, c: &CtlView, ctl: &Controller) {
    controller_card(ui, v, c, ctl);
    ui.add_space(8.0);
    ui.label(RichText::new("LINK CHECK").size(12.0).color(theme::MUTED));
    ui.label(RichText::new("Does Android's MIDI carry the app's largest SysEx intact?").size(15.0));
    ui.add_space(6.0);
    let connected = v.status == Status::Connected;
    let busy = v.check.is_some();

    let full = egui::Button::new(RichText::new("Run the full link check").size(18.0).strong().color(theme::BG))
        .fill(if connected && !busy { theme::CYAN } else { theme::LINE })
        .min_size(vec2(ui.available_width(), 52.0));
    if ui.add_enabled(connected && !busy, full).clicked() {
        link.send(Cmd::RunSuite);
    }
    ui.label(
        RichText::new(match v.suite {
            Some("running") => "Setlist ×100, flash ×1000, switching ×40: about 2 minutes. Results are saved on the tablet.",
            Some(_) => "Done: results saved on the tablet. Press the pedal's footswitch to check the other direction.",
            None => "Setlist ×100, flash ×1000, switching ×40, then back to the preset you're on.",
        })
        .size(13.0)
        .color(theme::MUTED),
    );
    ui.add_space(8.0);
    ui.label(RichText::new("FIRMWARE PROBE").size(12.0).color(theme::MUTED));
    let probing = v.probe.as_deref() == Some("running");
    let probe = egui::Button::new(RichText::new("Run the firmware probe (RAM only)").size(16.0).strong())
        .min_size(vec2(ui.available_width(), 44.0));
    if ui.add_enabled(connected && !busy && !probing, probe).clicked() {
        link.send(Cmd::FirmwareProbe);
    }
    ui.label(
        RichText::new(match v.probe.as_deref() {
            None => "Loader identity, then the bundled firmware booted to RAM, then back to the installed firmware and this preset. Never writes flash. Android asks for USB permission once.",
            Some(s) => s,
        })
        .size(13.0)
        .color(if v.probe.as_deref().is_some_and(|s| s.starts_with("failed")) { theme::ERR } else { theme::MUTED }),
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if let Some(p) = &v.check {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  {}/{}", p.kind.title(), p.done, p.total)).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Stop").clicked() {
                            link.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    });
                });
                let frac = if p.total == 0 { 0.0 } else { p.done as f32 / p.total as f32 };
                ui.add(egui::ProgressBar::new(frac).fill(if p.failures == 0 { theme::CYAN } else { theme::ERR }));
                if p.failures > 0 {
                    ui.label(RichText::new(format!("{} failed so far", p.failures)).color(theme::ERR));
                }
            });
        }

        let checks: [(&str, &str, [CheckKind; 2]); 3] = [
            (
                "Setlist read",
                "All 16 stored presets, byte-compared with the first run.",
                [CheckKind::SetlistRead { runs: 25 }, CheckKind::SetlistRead { runs: 100 }],
            ),
            (
                "Flash read",
                "Largest replies (512 B chunks, 604 B SysEx), checked against the pedal's CRC32.",
                [CheckKind::FlashRead { runs: 200 }, CheckKind::FlashRead { runs: 1000 }],
            ),
            (
                "Preset switching",
                "App → pedal → confirmed. Refused if a preset has unsaved edits.",
                [CheckKind::Switching { rounds: 20 }, CheckKind::Switching { rounds: 60 }],
            ),
        ];
        for (title, desc, kinds) in checks {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(title).size(17.0).strong());
                        ui.label(RichText::new(desc).size(13.0).color(theme::MUTED));
                    });
                });
                ui.horizontal(|ui| {
                    for kind in kinds {
                        let n = match kind {
                            CheckKind::SetlistRead { runs } | CheckKind::FlashRead { runs } => runs,
                            CheckKind::Switching { rounds } => rounds,
                        };
                        if ui.add_enabled(connected && !busy, egui::Button::new(format!("Run ×{n}"))).clicked() {
                            link.send(Cmd::Run(kind));
                        }
                    }
                });
                if let Some(r) = v.results.iter().find(|r| r.name.starts_with(title.split(' ').next().unwrap_or(title))) {
                    result_rows(ui, r);
                }
            });
        }

        card(ui, |ui| {
            ui.label(RichText::new("Link").size(17.0).strong());
            let up = if v.status == Status::Connected { fmt_dur(v.since.elapsed()) } else { "—".into() };
            kv(ui, "Connected for", &up);
            kv(ui, "Connections / drops", &format!("{} / {}", v.connects, v.drops));
            kv(ui, "Longest silence", &if v.max_silence_ms > 0.0 { format!("{:.1} s", v.max_silence_ms / 1000.0) } else { "under 2.5 s".into() });
            kv(ui, "Received", &format!("{} ({} B largest)", fmt_bytes(v.rx_bytes), v.rx_largest));
            kv(ui, "Sent", &format!("{} ({} B largest)", fmt_bytes(v.tx_bytes), v.tx_largest));
            if let Some(e) = &v.error {
                ui.label(RichText::new(e).size(13.0).color(theme::ERR));
            }
            if ui.add_enabled(connected && !busy, egui::Button::new("Read preset list")).clicked() {
                link.send(Cmd::Refresh);
            }
        });

        card(ui, |ui| {
            ui.label(RichText::new("Events").size(17.0).strong());
            let now = Instant::now();
            for (t, line) in v.log.iter().take(14) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{:>4}s", now.duration_since(*t).as_secs())).monospace().size(12.0).color(theme::MUTED));
                    ui.label(RichText::new(line).size(13.0));
                });
            }
        });
    });
}

fn result_rows(ui: &mut Ui, r: &CheckResult) {
    ui.add_space(4.0);
    let (badge, color) = if r.runs == 0 {
        ("NOT RUN", theme::WARN)
    } else if r.passed() {
        ("PASS", theme::OK)
    } else {
        ("FAIL", theme::ERR)
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(badge).strong().color(color));
        if r.runs > 0 {
            ui.label(RichText::new(format!("{}/{} ok · {} corrupt · {} missing", r.ok, r.runs, r.corrupt, r.missing)).size(14.0));
        }
    });
    if r.runs > 0 {
        kv(ui, "Time per run", &format!("{:.0} ms median · {:.0} p95 · {:.0} max", r.ms.median, r.ms.p95, r.ms.max));
        if r.bytes_per_run > 0 {
            kv(ui, "Received per run", &format!("{} msgs · {} · largest {} B", r.msgs_per_run, fmt_bytes(r.bytes_per_run), r.largest_msg));
            kv(ui, "Throughput", &format!("{:.1} KB/s", r.kb_per_s));
        }
    }
    if !r.note.is_empty() {
        ui.label(RichText::new(&r.note).size(13.0).color(theme::WARN));
    }
}

fn kv(ui: &mut Ui, k: &str, val: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).size(13.0).color(theme::MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(val).size(14.0));
        });
    });
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1 << 20) as f64)
    } else if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
