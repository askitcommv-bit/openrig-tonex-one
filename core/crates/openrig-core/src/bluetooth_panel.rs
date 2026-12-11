//! The Bluetooth LE MIDI controllers panel every OpenRig app shows in its MIDI menu (through
//! [`crate::mapping::mapping_pills_with_section`]): the adapter / permission line with the action
//! that moves it on, Scan, the devices found, and the remembered controllers with their live state
//! and Connect / Disconnect / Forget.
//!
//! It draws [`openrig_midi::bluetooth::Bluetooth::state`] and only queues commands on the handle,
//! so it never blocks the UI thread. The handle may not exist yet: an app can start Bluetooth on
//! first use, when the user opens the section ([`bluetooth_panel`] says so).
//!
//! Sized for menus on phones as well as desktops: at most [`PANEL_WIDTH`] wide, rows that wrap,
//! and finger-sized buttons on touch screens.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, Rect, RichText, Sense};
use openrig_midi::bluetooth::{Adapter, Bluetooth, BluetoothState, Found, Link, LinkState, Permission};

/// The panel's widest: fits a phone held upright, inside a menu.
pub const PANEL_WIDTH: f32 = 320.0;

/// A button's least height: finger-sized where the screen is touched.
const BUTTON_HEIGHT: f32 = if cfg!(target_os = "android") { 40.0 } else { 0.0 };

/// Where Bluetooth stands before anything can be scanned or connected, worst first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// No snapshot from the worker yet, or the radio not checked yet.
    Checking,
    Unsupported,
    Missing,
    /// The radio is off: [`Bluetooth::turn_on`] switches it on (Windows, Linux) or asks (Android).
    Off,
    /// [`Bluetooth::request_permission`] shows the OS prompt.
    Ask,
    /// Only the system settings can allow it now.
    Denied,
    /// Can never be asked, and why.
    Unavailable(String),
    Ready,
}

/// Where `s` stands (the same order the worker refuses commands in).
pub fn readiness(s: &BluetoothState) -> Readiness {
    if s.generation == 0 {
        return Readiness::Checking;
    }
    match (&s.adapter, &s.permission) {
        (Adapter::Unsupported, _) => Readiness::Unsupported,
        (Adapter::Missing, _) => Readiness::Missing,
        (Adapter::Off, _) => Readiness::Off,
        (_, Permission::NotAsked) => Readiness::Ask,
        (_, Permission::Denied) => Readiness::Denied,
        (_, Permission::Unavailable(why)) => Readiness::Unavailable(why.clone()),
        (Adapter::Unknown, _) => Readiness::Checking,
        (Adapter::On, Permission::Granted) => Readiness::Ready,
    }
}

/// The line shown for `r` (`None` when ready) and its colour.
pub fn readiness_text(r: &Readiness) -> Option<(String, Color32)> {
    Some(match r {
        Readiness::Checking => ("Checking Bluetooth…".into(), theme::MUTED),
        Readiness::Unsupported => ("Bluetooth MIDI isn't available on this system.".into(), theme::MUTED),
        Readiness::Missing => ("No Bluetooth LE radio found.".into(), theme::WARN),
        Readiness::Off => ("Bluetooth is off.".into(), theme::WARN),
        Readiness::Ask => ("OpenRig needs your permission to use Bluetooth.".into(), theme::WARN),
        Readiness::Denied => ("Bluetooth isn't allowed: allow it for OpenRig in the system settings.".into(), theme::ERR),
        Readiness::Unavailable(why) => (format!("Bluetooth can't be used: {why}"), theme::ERR),
        Readiness::Ready => return None,
    })
}

/// A remembered controller's state as the panel words it, and its colour.
pub fn link_status(state: &LinkState) -> (String, Color32) {
    match state {
        LinkState::Connected => ("Connected".into(), theme::OK),
        LinkState::Connecting => ("Connecting…".into(), theme::CYAN),
        LinkState::Waiting => ("Waiting · switch it on, in range".into(), theme::MUTED),
        LinkState::Lost => ("Lost · reconnecting".into(), theme::WARN),
        LinkState::Failed(why) if why.trim().is_empty() => ("Failed · retrying".into(), theme::ERR),
        LinkState::Failed(why) => (format!("Failed · retrying ({why})"), theme::ERR),
        LinkState::Idle => ("Disconnected by you".into(), theme::MUTED),
    }
}

/// The section header: how many remembered controllers are connected.
pub fn header_text(s: Option<&BluetoothState>) -> String {
    let Some(s) = s else { return "Bluetooth controllers".into() };
    let on = s.links.iter().filter(|l| l.state == LinkState::Connected).count();
    match (s.links.len(), on) {
        (0, _) => "Bluetooth controllers".into(),
        (n, 0) => format!("Bluetooth controllers · {n} remembered"),
        (_, on) => format!("Bluetooth controllers · {on} connected"),
    }
}

/// Classifies BLE RSSI (dBm) into `(active_bars 1..=4, label, theme color)`.
pub fn signal_quality(rssi: i16) -> (u8, &'static str, Color32) {
    match rssi {
        r if r >= -60 => (4, "Strong", theme::OK),
        r if r >= -72 => (3, "Good", theme::OK),
        r if r >= -84 => (2, "Fair", theme::WARN),
        _ => (1, "Weak", theme::ERR),
    }
}

/// Draws a 4-bar wireless signal-quality indicator inside `rect`.
pub fn signal_bars(painter: &egui::Painter, rect: Rect, rssi: i16) {
    let (active, _, color) = signal_quality(rssi);
    let gap = 2.0;
    let bar_w = ((rect.width() - gap * 3.0) / 4.0).max(2.0);
    for i in 0..4u8 {
        let frac = 0.30 + 0.70 * (f32::from(i) / 3.0);
        let h = (rect.height() * frac).max(3.0);
        let x = rect.left() + f32::from(i) * (bar_w + gap);
        let r = Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + bar_w, rect.bottom()));
        let fill = if i < active { color } else { theme::LINE };
        painter.rect_filled(r, CornerRadius::same(1), fill);
    }
}

/// Weakest live BLE RSSI among connected controllers, paired with its display name.
pub fn worst_connected_signal(state: &BluetoothState) -> Option<(i16, String)> {
    state
        .links
        .iter()
        .filter(|l| l.state == LinkState::Connected)
        .filter_map(|l| {
            let dbm = l.rssi?;
            let name = if l.name.trim().is_empty() { l.id.clone() } else { l.name.clone() };
            Some((dbm, name))
        })
        .min_by_key(|(dbm, _)| *dbm)
}

/// A found device's signal in words (RSSI in dBm).
pub fn signal_text(rssi: i16) -> &'static str {
    match rssi {
        r if r >= -60 => "strong signal",
        r if r >= -75 => "good signal",
        _ => "weak signal",
    }
}

fn button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(text).min_size(egui::vec2(0.0, BUTTON_HEIGHT)))
}

fn small(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text).size(11.5).color(color)
}

/// Draws the Bluetooth panel contents directly (without a collapsible header), for dedicated
/// Bluetooth dialogs/popovers. Returns `true` when `bt` is `None` (caller should start Bluetooth).
pub fn bluetooth_panel_body(ui: &mut egui::Ui, bt: Option<&Bluetooth>) -> bool {
    ui.set_max_width(PANEL_WIDTH.min(ui.available_width().max(160.0)));
    match bt {
        None => {
            ui.label(small("Starting Bluetooth…", theme::MUTED));
            true
        }
        Some(bt) => {
            body(ui, bt);
            false
        }
    }
}

/// The panel, as a collapsible section. `bt`: the running handle, `None` until the app starts
/// Bluetooth. Returns `true` when the section is open and `bt` is `None`: start Bluetooth now
/// (the panel says "Starting…" meanwhile). Hidden once the handle reports
/// [`Adapter::Unsupported`] with nothing remembered.
pub fn bluetooth_panel(ui: &mut egui::Ui, bt: Option<&Bluetooth>) -> bool {
    let state = bt.map(Bluetooth::state);
    if state.is_some_and(|s| s.adapter == Adapter::Unsupported && s.links.is_empty()) {
        return false;
    }
    let open_at_first = state.is_some_and(|s| !s.links.is_empty());
    let r = egui::CollapsingHeader::new(header_text(state))
        .id_salt("openrig_bluetooth_controllers")
        .default_open(open_at_first)
        .show(ui, |ui| bluetooth_panel_body(ui, bt));
    r.body_returned.unwrap_or(false)
}

/// Top-bar Bluetooth pill (`Bluetooth` or `Bluetooth (N)` in green) paired with a live 4-bar
/// wireless signal-quality indicator when at least one controller is connected.
/// Hidden once Bluetooth reports [`Adapter::Unsupported`] with nothing remembered.
/// Returns `true` when clicked.
pub fn bluetooth_button(ui: &mut egui::Ui, bt: Option<&Bluetooth>, open: bool) -> bool {
    let bt_state = bt.map(Bluetooth::state);
    if bt_state.is_some_and(|s| s.adapter == Adapter::Unsupported && s.links.is_empty()) {
        return false;
    }
    let bt_connected = bt_state
        .map(|s| s.links.iter().filter(|l| l.state == LinkState::Connected).count())
        .unwrap_or(0);
    let bt_sig = bt_state.and_then(worst_connected_signal);
    let bt_label = if bt_connected > 0 {
        RichText::new(format!("Bluetooth ({bt_connected})")).color(theme::OK).strong()
    } else if open {
        RichText::new("Bluetooth").color(theme::CYAN).strong()
    } else {
        RichText::new("Bluetooth")
    };
    let mut clicked = false;
    if let Some((dbm, ref dev_name)) = bt_sig {
        let (_, q, _) = signal_quality(dbm);
        let (sr, sresp) = ui.allocate_exact_size(vec2(18.0, 14.0), Sense::click());
        signal_bars(ui.painter(), sr, dbm);
        if sresp.on_hover_text(format!("{dev_name}: {q} signal ({dbm} dBm)")).clicked() {
            clicked = true;
        }
    }
    if ui.button(bt_label).on_hover_text("Connect Bluetooth LE MIDI controllers or pedals").clicked() {
        clicked = true;
    }
    clicked
}

/// Standalone dimmed-scrim Bluetooth LE MIDI modal (centered on desktop, bottom sheet on compact
/// phones, with finger-sized 40 pt Close button on touch and Escape/backdrop dismissal).
/// Returns `true` when open and `bt` is `None` so the caller can lazily start Bluetooth.
pub fn show_bluetooth_modal(ctx: &egui::Context, open: &mut bool, bt: Option<&Bluetooth>) -> bool {
    if !*open {
        return false;
    }
    let layout = crate::layout::get(ctx);
    let touch = layout.touch;
    let mut win_open = *open;
    let mut close_clicked = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut need_start = false;

    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("bluetooth_modal_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, 120),
            );
            if resp.clicked() {
                close_clicked = true;
            }
        });

    let mut win = egui::Window::new("Bluetooth")
        .id(egui::Id::new("openrig_bluetooth_modal"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .collapsible(false)
        .resizable(false)
        .min_width(PANEL_WIDTH)
        .default_width(PANEL_WIDTH + 24.0);
    if touch {
        win = win.title_bar(false);
    } else {
        win = win.open(&mut win_open);
    }
    crate::adaptive::sheet_window(layout, ctx, win).show(ctx, |ui| {
        ui.set_min_width(PANEL_WIDTH);
        if touch {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bluetooth").strong().size(16.0).color(theme::TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("Close").min_size(vec2(88.0, 40.0))).clicked() {
                        close_clicked = true;
                    }
                });
            });
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new("Connect Bluetooth LE MIDI controllers or pedals.")
                .size(12.0)
                .color(theme::MUTED),
        );
        ui.add_space(6.0);
        if bluetooth_panel_body(ui, bt) {
            need_start = true;
        }
    });
    *open = win_open && !close_clicked;
    need_start
}

fn body(ui: &mut egui::Ui, bt: &Bluetooth) {
    let s = bt.state();
    let ready = readiness(s);
    if let Some((text, color)) = readiness_text(&ready) {
        ui.label(small(text, color));
        match ready {
            Readiness::Off if button(ui, "Turn Bluetooth on").clicked() => bt.turn_on(),
            Readiness::Ask if button(ui, "Allow Bluetooth").clicked() => bt.request_permission(),
            _ => {}
        }
    }

    if !s.links.is_empty() {
        ui.add_space(4.0);
        ui.label(small("Remembered (connected again whenever they're on):", theme::MUTED));
        for link in &s.links {
            link_row(ui, bt, link);
        }
    }

    if ready == Readiness::Ready {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if s.scanning {
                ui.spinner();
                ui.label(small("Looking for Bluetooth MIDI controllers…", theme::MUTED));
                if button(ui, "Stop").clicked() {
                    bt.stop_scan();
                }
            } else if button(ui, "Scan for controllers").on_hover_text("Switch the controller on (or open OpenRig BT Midi on a phone) first.").clicked() {
                bt.scan();
            }
        });
        let new: Vec<&Found> = s.found.iter().filter(|f| !f.remembered).collect();
        if !new.is_empty() {
            ui.label(small("Found · tap one to connect:", theme::MUTED));
            for f in new {
                found_row(ui, bt, f);
            }
        } else if s.scanning {
            ui.label(small("Nothing found yet.", theme::MUTED));
        }
    }
}

fn link_row(ui: &mut egui::Ui, bt: &Bluetooth, link: &Link) {
    let (status, color) = link_status(&link.state);
    let name = if link.name.trim().is_empty() { link.id.as_str() } else { link.name.as_str() };
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("●").color(color));
            ui.label(RichText::new(name).strong());
            ui.label(small(status, color));
            if link.state == LinkState::Connected {
                if let Some(dbm) = link.rssi {
                    let (_, _, scol) = signal_quality(dbm);
                    let (sr, _) = ui.allocate_exact_size(vec2(16.0, 12.0), Sense::hover());
                    signal_bars(ui.painter(), sr, dbm);
                    ui.label(small(format!("{dbm} dBm"), scol));
                }
            }
        });
        if let Some(note) = &link.note {
            ui.label(small(note, theme::WARN));
        }
        ui.horizontal_wrapped(|ui| {
            if link.state == LinkState::Idle {
                if button(ui, "Connect").clicked() {
                    bt.connect(&link.id, &link.name);
                }
            } else if button(ui, "Disconnect").on_hover_text("Stays remembered: Connect brings it back.").clicked() {
                bt.disconnect(&link.id);
            }
            if button(ui, "Forget").on_hover_text("Not connected again until you scan and pick it.").clicked() {
                bt.forget(&link.id);
            }
        });
    });
}

fn found_row(ui: &mut egui::Ui, bt: &Bluetooth, f: &Found) {
    let name = if f.name.trim().is_empty() { "Unnamed device" } else { f.name.as_str() };
    let (_, _, q_col) = signal_quality(f.rssi);
    let w = ui.available_width();
    let h = BUTTON_HEIGHT.max(28.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let fill = if resp.is_pointer_button_down_on() || resp.hovered() {
        theme::CARD_HOVER
    } else {
        theme::CARD
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        egui::Stroke::new(1.0_f32, theme::LINE),
        egui::StrokeKind::Inside,
    );
    let bars_rect = Rect::from_min_size(pos2(rect.left() + 10.0, rect.center().y - 6.0), vec2(16.0, 12.0));
    signal_bars(ui.painter(), bars_rect, f.rssi);
    let text_x = bars_rect.right() + 8.0;
    let right_text = format!("{} dBm", f.rssi);
    let right_galley = ui.painter().layout_no_wrap(right_text, egui::FontId::proportional(11.5), q_col);
    let right_x = (rect.right() - 10.0 - right_galley.size().x).max(text_x + 40.0);
    ui.painter().galley(pos2(right_x, rect.center().y - right_galley.size().y / 2.0), right_galley, q_col);
    let name_galley = ui.painter().layout_no_wrap(name.to_string(), egui::FontId::proportional(13.0), theme::TEXT);
    ui.painter().with_clip_rect(Rect::from_min_max(pos2(text_x, rect.top()), pos2((right_x - 6.0).max(text_x), rect.bottom()))).galley(
        pos2(text_x, rect.center().y - name_galley.size().y / 2.0),
        name_galley,
        theme::TEXT,
    );
    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        bt.connect(&f.id, &f.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn state(adapter: Adapter, permission: Permission) -> BluetoothState {
        BluetoothState { adapter, permission, generation: 1, ..Default::default() }
    }

    fn link(name: &str, state: LinkState) -> Link {
        Link {
            id: format!("id-{name}"),
            name: name.into(),
            enabled: state != LinkState::Idle,
            state,
            since: Instant::now(),
            route: openrig_midi::bluetooth::Route::Bridge,
            ports: Vec::new(),
            rssi: None,
            note: None,
        }
    }

    #[test]
    fn every_link_state_has_its_own_words_and_colour() {
        assert_eq!(link_status(&LinkState::Connected), ("Connected".into(), theme::OK));
        assert_eq!(link_status(&LinkState::Connecting), ("Connecting…".into(), theme::CYAN));
        assert_eq!(link_status(&LinkState::Waiting), ("Waiting · switch it on, in range".into(), theme::MUTED));
        assert_eq!(link_status(&LinkState::Lost), ("Lost · reconnecting".into(), theme::WARN));
        assert_eq!(link_status(&LinkState::Failed("timed out".into())), ("Failed · retrying (timed out)".into(), theme::ERR));
        assert_eq!(link_status(&LinkState::Failed(" ".into())).0, "Failed · retrying");
        assert_eq!(link_status(&LinkState::Idle), ("Disconnected by you".into(), theme::MUTED));
    }

    #[test]
    fn readiness_puts_the_radio_before_the_permission_and_waits_for_the_first_snapshot() {
        assert_eq!(readiness(&BluetoothState::default()), Readiness::Checking, "no snapshot yet: never offer Allow by mistake");
        assert_eq!(readiness(&state(Adapter::Unsupported, Permission::Unavailable("x".into()))), Readiness::Unsupported);
        assert_eq!(readiness(&state(Adapter::Missing, Permission::Granted)), Readiness::Missing);
        assert_eq!(readiness(&state(Adapter::Off, Permission::NotAsked)), Readiness::Off);
        assert_eq!(readiness(&state(Adapter::On, Permission::NotAsked)), Readiness::Ask);
        assert_eq!(readiness(&state(Adapter::On, Permission::Denied)), Readiness::Denied);
        assert_eq!(readiness(&state(Adapter::On, Permission::Unavailable("no Info.plist key".into()))), Readiness::Unavailable("no Info.plist key".into()));
        assert_eq!(readiness(&state(Adapter::Unknown, Permission::Granted)), Readiness::Checking);
        assert_eq!(readiness(&state(Adapter::On, Permission::Granted)), Readiness::Ready);
        assert_eq!(readiness_text(&Readiness::Ready), None);
        assert!(readiness_text(&Readiness::Unavailable("no Info.plist key".into())).unwrap().0.contains("no Info.plist key"));
    }

    #[test]
    fn the_header_counts_connected_controllers() {
        assert_eq!(header_text(None), "Bluetooth controllers");
        let mut s = state(Adapter::On, Permission::Granted);
        assert_eq!(header_text(Some(&s)), "Bluetooth controllers");
        s.links = vec![link("M-VAVE Chocolate", LinkState::Waiting), link("OpenRig BT Midi · Moto", LinkState::Idle)];
        assert_eq!(header_text(Some(&s)), "Bluetooth controllers · 2 remembered");
        s.links[0].state = LinkState::Connected;
        assert_eq!(header_text(Some(&s)), "Bluetooth controllers · 1 connected");
    }

    #[test]
    fn signal_strength_in_words() {
        assert_eq!(signal_text(-50), "strong signal");
        assert_eq!(signal_text(-70), "good signal");
        assert_eq!(signal_text(-90), "weak signal");
    }

    #[test]
    fn signal_quality_and_worst_connected() {
        assert_eq!(signal_quality(-55), (4, "Strong", theme::OK));
        assert_eq!(signal_quality(-68), (3, "Good", theme::OK));
        assert_eq!(signal_quality(-78), (2, "Fair", theme::WARN));
        assert_eq!(signal_quality(-91), (1, "Weak", theme::ERR));

        let mut s = state(Adapter::On, Permission::Granted);
        let mut a = link("Phone", LinkState::Connected);
        a.rssi = Some(-58);
        let mut b = link("Pedal", LinkState::Connected);
        b.rssi = Some(-79);
        let mut c = link("Idle", LinkState::Idle);
        c.rssi = Some(-95);
        s.links = vec![a, b, c];
        assert_eq!(worst_connected_signal(&s), Some((-79, "Pedal".into())));
    }
}
