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
use eframe::egui::{self, Color32, RichText};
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
        .show(ui, |ui| {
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
        });
    r.body_returned.unwrap_or(false)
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
    let text = format!("{name}  ·  {}", signal_text(f.rssi));
    let w = ui.available_width();
    if ui.add(egui::Button::new(text).min_size(egui::vec2(w, BUTTON_HEIGHT.max(22.0)))).clicked() {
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
}
