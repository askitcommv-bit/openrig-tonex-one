//! External MIDI controllers (e.g. an Akai APC mini, an M-VAVE Chocolate, a phone running OpenRig
//! BT Midi) driving ToneX One live, with pad LED feedback.
//!
//! Ports run on core's `openrig_midi::MidiService` on every OS: it lists, opens and closes them on
//! its own thread (hot-plug included), so the UI never waits on a USB MIDI driver; this surface
//! only drains its events each frame. Which ports it opens ([`port_pick`]): one wired controller,
//! picked as OpenRig always has (the first APC, else the first other one), plus every Bluetooth
//! controller ([`bluetooth`]). Each has its own map ([`controller_map`]).
//!
//! The wired controller's map is the pedal's: it goes to the pedal's own mapping table, and stays
//! editable with no controller on the computer (assigned by hand, for a controller plugged into the
//! pedal or one that isn't here yet). The surface then edits the map of the controller used last,
//! and a controller with no map of its own starts from that one. Bluetooth controllers' maps run
//! in the app only.
//!
//! The MIDI menu shows one map at a time ([`MidiSurface::router`]): the wired one, or the
//! controller pressed or connected last, or the one picked in the menu. MIDI Learn maps whichever
//! controller sends first.

pub mod bluetooth;
pub mod controller_map;
pub mod port_pick;

use bluetooth::BluetoothControllers;
use controller_map::{last_controller, last_controller_path, map_name, pedal_pending_path, read_map, ControllerMap, NO_CONTROLLER_YET};
use openrig_midi::{DeviceId, MidiConfig, MidiEvent, MidiService, Waker};
use pod_midi::map::{Control, MidiMap, Target};
use pod_midi::router::{Router, TonexAction};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A wired controller that wouldn't open (often another program holding it) is tried again this
/// often, as OpenRig always has.
const RETRY_EVERY: Duration = Duration::from_secs(2);

/// How long the live MIDI activity LED stays lit green after each incoming message.
pub const ACTIVITY_FLASH: Duration = Duration::from_millis(450);

/// The most recent MIDI message received from any connected controller (mapped or unmapped).
#[derive(Debug, Clone)]
pub struct MidiActivity {
    pub source_key: String,
    pub source_name: String,
    pub message: pod_midi::Message,
    pub at: Instant,
}

/// Which map the MIDI menu shows and edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// The wired controller's (the pedal's) map, connected or not.
    Wired,
    /// A connected Bluetooth controller's, by port key.
    Bluetooth(String),
}

/// One controller in the menu's "map shown" list.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuEntry {
    pub shown: Shown,
    pub name: String,
    /// "USB · goes to the pedal", "Bluetooth"…
    pub detail: String,
    pub selected: bool,
}

/// One detected host MIDI input port shown in the MIDI menu's device ignore checklist (#37).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortChoice {
    pub name: String,
    pub active: bool,
    pub ignored: bool,
    pub is_bluetooth: bool,
}

/// What the MIDI menu's own section draws ([`crate::views::controllers_menu`]).
pub struct ControllersMenu<'a> {
    /// Only listed when there is more than one map to pick from.
    pub entries: Vec<MenuEntry>,
    /// The map shown is the pedal's (the pedal's memory and limits apply to it).
    pub pedal_map_shown: bool,
    /// Detected non-pedal MIDI inputs on this computer/device (check/uncheck to ignore).
    pub ports: Vec<PortChoice>,
    /// Explicitly chosen preferred wired MIDI input port (`None` = Auto).
    pub preferred_wired: Option<String>,
    /// Remembered ignored ports that are currently unplugged.
    pub ignored_unplugged: Vec<String>,
    pub bluetooth: Option<&'a openrig_midi::bluetooth::Bluetooth>,
}

/// A connected Bluetooth controller and its map.
struct Wireless {
    device: DeviceId,
    map: ControllerMap,
}

pub struct MidiSurface {
    data_dir: PathBuf,
    /// The ports (`None` in tests).
    service: Option<MidiService>,
    /// `None` in tests.
    bluetooth: Option<BluetoothControllers>,
    /// Every input present, as last listed.
    ports: Vec<DeviceId>,
    /// Exact OS MIDI input port names the user chose to ignore (persisted across restarts, #37).
    ignored_ports: Vec<String>,
    /// Explicitly chosen wired MIDI input port name (`None` = Auto: APC first, else first connected).
    preferred_wired: Option<String>,
    /// Port key (e.g. `ble:<id>`) currently claimed as the pedal link so it is never
    /// double-opened as an external controller.
    claimed_pedal_port: Option<String>,
    /// Newly connected ToneX One+ onboard BLE link `(link_id, name)` ready for 1-click auto-attach.
    connected_ble_pedal: Option<(String, String)>,
    /// The wired controller picked (port name), open or opening.
    wired_pick: Option<String>,
    /// The pick made from the very first port list: its connection is no news.
    quiet_pick: Option<String>,
    /// "Look for a controller again" closes them all first: that unplug is no news either.
    quiet_unplug: bool,
    /// The wired pick failed to open: tried again at this time.
    retry_at: Option<Instant>,
    /// The filter the service has, to send a new one only when it changes.
    filter: Option<openrig_midi::PortFilter>,
    /// The wired controller connected now.
    wired: Option<DeviceId>,
    /// The wired controller's map (the connected one's, else the one used last): the pedal's.
    pedal: ControllerMap,
    wireless: Vec<Wireless>,
    shown: Shown,
    /// Currently active 0-based hardware preset slot on the pedal (for per-preset MIDI resolution).
    active_slot: Option<u8>,
    /// Light value sent last per control, per port key: only changes go out.
    leds: HashMap<String, HashMap<Control, u8>>,
    /// The control last pressed or moved on a controller, and when.
    last_pressed: Option<(Control, Instant)>,
    /// The last incoming MIDI message from any connected controller (for the live monitor).
    last_activity: Option<MidiActivity>,
    /// Notes currently held down `(port_key, control)` across connected controllers.
    held_notes: Vec<(String, Control)>,
    /// The pedal's map was changed while no wired controller was connected and the pedal hasn't
    /// had it since (only then is it sent to the pedal without one: a pedal map set up elsewhere is
    /// never replaced unasked). Kept on disk ([`pedal_pending_path`]) until the pedal has it.
    edited_offline: bool,
    /// Something to tell the user (a learn, a controller plugged in or out), until [`MidiSurface::take_notice`].
    notice: Option<String>,
}

/// A controller's message in pod-midi's terms (the router's).
fn message(m: openrig_midi::Message) -> pod_midi::Message {
    match m {
        openrig_midi::Message::Note { channel, note, velocity } => pod_midi::Message::Note { channel, note, velocity },
        openrig_midi::Message::Cc { channel, cc, value } => pod_midi::Message::Cc { channel, cc, value },
        openrig_midi::Message::Program { channel, program } => pod_midi::Message::Pc { channel, program },
    }
}

impl MidiSurface {
    /// Ready at once on the last used controller's map; the service opens controllers in the
    /// background as soon as they are there.
    pub fn open(waker: Waker) -> MidiSurface {
        let data_dir = pod_store::data_dir();
        let mut s = Self::open_in(&data_dir);
        let config = MidiConfig {
            client_name: port_pick::CLIENT.into(),
            // Nothing until the first port list is in and the wired controller picked.
            filter: port_pick::filter_for(None, &[]),
            // MIDI Machine Control buttons (a factory-fresh FBV Shortboard) come as SysEx.
            sysex: true,
            ..Default::default()
        };
        s.filter = Some(config.filter.clone());
        s.service = Some(MidiService::start(config, waker.clone()));
        s.bluetooth = Some(BluetoothControllers::new(&data_dir, waker));
        s
    }

    fn open_in(data_dir: &Path) -> MidiSurface {
        let last = last_controller(data_dir);
        let pedal = ControllerMap::offline(data_dir, last.as_deref().unwrap_or(NO_CONTROLLER_YET));
        let selection = openrig_core::midi_ports::load_selection(&data_dir.join("midi"));
        MidiSurface {
            data_dir: data_dir.to_path_buf(),
            service: None,
            bluetooth: None,
            ports: Vec::new(),
            ignored_ports: selection.ignored_ports,
            preferred_wired: selection.preferred_wired_port,
            claimed_pedal_port: None,
            connected_ble_pedal: None,
            wired_pick: None,
            quiet_pick: None,
            quiet_unplug: false,
            retry_at: None,
            filter: None,
            wired: None,
            pedal,
            wireless: Vec::new(),
            shown: Shown::Wired,
            active_slot: None,
            leds: HashMap::new(),
            last_pressed: None,
            last_activity: None,
            held_notes: Vec::new(),
            edited_offline: pedal_pending_path(data_dir).exists(),
            notice: None,
        }
    }

    /// "Look for a controller again": closes every controller, picks the wired one afresh and
    /// opens them again, in the background.
    pub fn rescan(&mut self) {
        self.wired_pick = None;
        self.retry_at = None;
        self.last_activity = None;
        self.held_notes.clear();
        if let Some(svc) = self.service.as_mut() {
            svc.reconnect();
            self.quiet_unplug = self.wired.is_some();
        }
        self.repick();
    }

    // --- Which map -------------------------------------------------------------------------

    fn shown_map(&self) -> &ControllerMap {
        match &self.shown {
            Shown::Wired => &self.pedal,
            Shown::Bluetooth(key) => self.wireless.iter().find(|w| w.device.key() == key).map_or(&self.pedal, |w| &w.map),
        }
    }

    fn shown_map_mut(&mut self) -> &mut ControllerMap {
        let i = match &self.shown {
            Shown::Wired => None,
            Shown::Bluetooth(key) => self.wireless.iter().position(|w| w.device.key() == key),
        };
        match i {
            Some(i) => &mut self.wireless[i].map,
            None => &mut self.pedal,
        }
    }

    /// Syncs the pedal's currently active 0-based hardware preset slot into every controller's
    /// router so per-preset MIDI overrides resolve cleanly across wired and Bluetooth controllers.
    pub fn set_active_slot(&mut self, slot: u8) {
        if self.active_slot == Some(slot) {
            return;
        }
        self.active_slot = Some(slot);
        self.pedal.set_active_slot(Some(slot));
        for w in &mut self.wireless {
            w.map.set_active_slot(Some(slot));
        }
    }

    /// Shows (and edits) this controller's map in the menu.
    pub fn show(&mut self, shown: Shown) {
        let valid = match &shown {
            Shown::Wired => true,
            Shown::Bluetooth(key) => self.wireless.iter().any(|w| w.device.key() == key),
        };
        if valid {
            self.shown = shown;
        }
    }

    /// The menu shows the pedal's map (so the pedal's memory and limits apply to it).
    pub fn shows_pedal_map(&self) -> bool {
        match &self.shown {
            Shown::Wired => true,
            Shown::Bluetooth(key) => !self.wireless.iter().any(|w| w.device.key() == key),
        }
    }

    /// The controller whose map is shown (connected or not, see [`MidiSurface::is_connected`]).
    pub fn name(&self) -> &str {
        &self.shown_map().name
    }

    /// The controller whose map is shown is connected (MIDI Learn and lights need one).
    pub fn is_connected(&self) -> bool {
        !self.shows_pedal_map() || self.wired.is_some()
    }

    /// The map shown in the menu (learn, edits, import / export).
    pub fn router(&self) -> &Router {
        &self.shown_map().router
    }

    /// The pedal's map: the wired controller's.
    pub fn pedal_router(&self) -> &Router {
        &self.pedal.router
    }

    /// The value the wired controller expects for a lit pad (for the pedal's table).
    pub fn pedal_lit_velocity(&self) -> u8 {
        pod_midi::map::lit_velocity(&self.pedal.name)
    }

    /// The value the controller shown expects for a lit pad.
    pub fn lit_velocity(&self) -> u8 {
        pod_midi::map::lit_velocity(&self.shown_map().name)
    }

    pub fn menu(&self) -> ControllersMenu<'_> {
        let mut entries = Vec::new();
        if !self.wireless.is_empty() {
            let wired_detail = if self.wired.is_some() { "USB · its map goes to the pedal" } else { "not connected · its map goes to the pedal" };
            entries.push(MenuEntry { shown: Shown::Wired, name: self.pedal.name.clone(), detail: wired_detail.into(), selected: self.shows_pedal_map() });
            for w in &self.wireless {
                let shown = Shown::Bluetooth(w.device.key().to_string());
                entries.push(MenuEntry { selected: shown == self.shown, shown, name: w.map.name.clone(), detail: "Bluetooth · runs in OpenRig".into() });
            }
        }
        let mut ports = Vec::new();
        for p in &self.ports {
            if self.is_claimed_pedal_port(p) {
                continue;
            }
            let name = p.name();
            if !port_pick::is_controller_port(name) {
                continue;
            }
            if ports.iter().any(|existing: &PortChoice| existing.name == name) {
                continue;
            }
            let is_bluetooth = self.is_bluetooth_port(p);
            let ignored = self.ignored_ports.iter().any(|ig| ig == name);
            let active = !ignored
                && (self.wired.as_ref().is_some_and(|w| w.name() == name)
                    || self.wireless.iter().any(|w| w.device.name() == name));
            ports.push(PortChoice {
                name: name.to_string(),
                active,
                ignored,
                is_bluetooth,
            });
        }
        let ignored_unplugged = self
            .ignored_ports
            .iter()
            .filter(|ig| !ports.iter().any(|p| &p.name == *ig))
            .cloned()
            .collect();
        ControllersMenu {
            entries,
            pedal_map_shown: self.shows_pedal_map(),
            ports,
            preferred_wired: self.preferred_wired.clone(),
            ignored_unplugged,
            bluetooth: self.bluetooth.as_ref().and_then(BluetoothControllers::handle),
        }
    }

    fn save_port_selection(&self) {
        openrig_core::midi_ports::save_selection(
            &self.data_dir.join("midi"),
            &openrig_core::midi_ports::ControllerSelection {
                ignored_ports: self.ignored_ports.clone(),
                preferred_wired_port: self.preferred_wired.clone(),
            },
        );
    }

    /// Selects a preferred wired MIDI input port (`None` = Auto), clears ignored if explicitly chosen,
    /// persists the choice, and immediately updates the background service filter.
    pub fn set_preferred_wired_port(&mut self, port: Option<String>) {
        let normalized = port.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Some(ref p) = normalized {
            openrig_core::midi_ports::set_ignored(&mut self.ignored_ports, p, false);
        }
        self.preferred_wired = normalized;
        self.save_port_selection();
        self.repick();
    }

    /// Ignores or re-enables a host MIDI controller port, persists the choice in
    /// `midi/controller_selection.json`, and immediately re-applies the port filter (#37).
    pub fn set_port_ignored(&mut self, port_name: &str, ignored: bool) {
        if openrig_core::midi_ports::set_ignored(&mut self.ignored_ports, port_name, ignored) {
            if ignored && self.preferred_wired.as_deref() == Some(port_name) {
                self.preferred_wired = None;
            }
            self.save_port_selection();
            self.repick();
        }
    }

    /// Re-enables all previously ignored host MIDI controller ports (#37).
    pub fn clear_ignored_ports(&mut self) {
        if !self.ignored_ports.is_empty() {
            self.ignored_ports.clear();
            self.save_port_selection();
            self.repick();
        }
    }

    /// Starts Bluetooth (the user opened its section of the MIDI menu).
    pub fn start_bluetooth(&mut self) {
        if let Some(b) = self.bluetooth.as_mut() {
            b.start();
        }
    }

    // --- The pedal's map ------------------------------------------------------------------

    /// The pedal's map should go to the pedal: a wired controller is connected, or it was edited
    /// without one (also before a restart).
    pub fn syncs_to_pedal(&self) -> bool {
        self.wired.is_some() || self.edited_offline
    }

    /// The pedal has the map now: edits made without a controller are no longer waiting for it.
    pub fn synced_to_pedal(&mut self) {
        if self.edited_offline {
            self.edited_offline = false;
            let _ = std::fs::remove_file(pedal_pending_path(&self.data_dir));
        }
    }

    /// The pedal's map has mappings the pedal can store (and run without the computer).
    pub fn has_pedal_mappings(&self, fw: pod_midi::tonex::PedalFw) -> bool {
        pod_midi::tonex::pedal_stored(self.pedal.router.map(), fw).contains(&true)
    }

    /// Takes in mappings made on the pedal (ALT + controller button). That is the pedal's own map,
    /// so it isn't sent back to it.
    pub fn take_in_from_pedal(&mut self, learned: &[pod_midi::map::Mapping]) {
        self.pedal.edit(|r| r.import(learned));
        self.save_pedal(false);
    }

    // --- Edits ----------------------------------------------------------------------------

    /// The control pressed or moved on a controller within the last 2 seconds.
    pub fn just_pressed(&self) -> Option<Control> {
        self.last_pressed.filter(|(_, t)| t.elapsed() < Duration::from_secs(2)).map(|(c, _)| c)
    }

    /// True when at least one wired or Bluetooth MIDI controller is currently connected.
    pub fn any_connected(&self) -> bool {
        self.wired.is_some() || !self.wireless.is_empty()
    }

    /// True when more than one controller is connected (so the live monitor labels the source).
    pub fn has_multiple_controllers(&self) -> bool {
        usize::from(self.wired.is_some()) + self.wireless.len() > 1
    }

    /// The last MIDI message received from any connected controller (mapped or unmapped).
    pub fn last_activity(&self) -> Option<&MidiActivity> {
        self.last_activity.as_ref()
    }

    /// Notes currently held down on any connected controller.
    pub fn held_controls(&self) -> Vec<Control> {
        let mut out = Vec::new();
        for &(_, c) in &self.held_notes {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// The router that handles messages from `source_key`, or `None` if that controller is no
    /// longer connected (prevents misattributing stale activity to a different controller's map).
    pub fn router_for_key(&self, source_key: &str) -> Option<&Router> {
        if self.wired.as_ref().is_some_and(|w| w.key() == source_key) {
            Some(&self.pedal.router)
        } else {
            self.wireless
                .iter()
                .find(|w| w.device.key() == source_key)
                .map(|w| &w.map.router)
        }
    }

    /// When the current live-activity green flash expires, so the UI schedules a clean repaint.
    pub fn activity_flash_due(&self) -> Option<Instant> {
        let act = self.last_activity.as_ref()?;
        let due = act.at + ACTIVITY_FLASH;
        (Instant::now() < due).then_some(due)
    }

    pub fn export(&self, path: &Path) -> std::io::Result<()> {
        pod_store::write_atomic(path, self.router().map().to_json().as_bytes())
    }

    pub fn import(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        let map = MidiMap::from_json(&text).ok_or_else(|| format!("{} isn't a MIDI mapping file", path.display()))?;
        self.edit(|r| r.replace(map));
        Ok(())
    }

    /// Changes the map shown (and saves it).
    pub fn edit(&mut self, f: impl FnOnce(&mut Router)) {
        self.shown_map_mut().edit(f);
        self.save_all();
    }

    pub fn take_learn_notice(&mut self) -> Option<String> {
        let (control, target, scope) = self.shown_map_mut().router.take_learned_scoped()?;
        learn_notice(self.router().map(), control, &target, scope)
    }

    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// Saves the pedal's map if it changed; `for_pedal`: an edit the pedal should get, which
    /// waits on disk while no wired controller is connected.
    fn save_pedal(&mut self, for_pedal: bool) {
        let changed = self.pedal.save_if_changed();
        if changed && for_pedal && self.wired.is_none() && !self.edited_offline {
            self.edited_offline = true;
            let _ = pod_store::write_atomic(&pedal_pending_path(&self.data_dir), b"1");
        }
    }

    fn save_all(&mut self) {
        self.save_pedal(true);
        for w in &mut self.wireless {
            w.map.save_if_changed();
        }
    }

    // --- Controllers coming and going -----------------------------------------------------

    fn is_bluetooth_port(&self, device: &DeviceId) -> bool {
        self.bluetooth.as_ref().is_some_and(|b| b.is_bluetooth_port(device.key(), device.name()))
    }

    /// Marks a port key (e.g. `ble:<id>`) as claimed by the pedal link so `MidiService` does not
    /// double-open it as a foot controller.
    pub fn set_claimed_pedal_port(&mut self, key: Option<String>) {
        if self.claimed_pedal_port != key {
            if let Some(ref k) = key {
                self.leds.remove(k);
                self.held_notes.retain(|(port, _)| port != k);
                if let Some(i) = self.wireless.iter().position(|w| w.device.key() == k) {
                    let mut w = self.wireless.remove(i);
                    w.map.save_if_changed();
                    if self.shown == Shown::Bluetooth(k.clone()) {
                        self.shown = Shown::Wired;
                    }
                }
                if self.last_activity.as_ref().is_some_and(|a| a.source_key == *k) || !self.any_connected() {
                    self.last_activity = None;
                }
            }
            self.claimed_pedal_port = key;
            self.repick();
        }
    }

    /// Resolves a stable Bluetooth `Link::id` to its currently connected OS MIDI port key.
    pub fn resolve_bluetooth_port_key(&self, link_id: &str) -> Option<String> {
        self.bluetooth.as_ref()?.resolve_port_key(link_id)
    }

    /// Returns an already-connected native BLE pedal `(link_id, name)` not in `suppressed`.
    pub fn connected_ble_pedal(&self, suppressed: &std::collections::HashSet<String>) -> Option<(String, String)> {
        self.bluetooth.as_ref()?.connected_ble_pedal(suppressed)
    }

    /// Returns `true` when Bluetooth has a connected link owning `port_key`.
    pub fn is_bluetooth_port_connected(&self, port_key: &str) -> bool {
        self.bluetooth
            .as_ref()
            .and_then(|b| b.link_for_port(port_key))
            .is_some_and(|l| l.state == openrig_midi::bluetooth::LinkState::Connected)
    }

    /// Returns `true` once Bluetooth is running and `link_id` has been explicitly disconnected
    /// (`!enabled` / `LinkState::Idle`) or forgotten (removed from remembered links).
    /// Stays `false` while the link is connected or actively reconnecting (`Lost`/`Waiting`/`Connecting`/`Failed`).
    pub fn is_bluetooth_link_disabled_or_gone(&self, link_id: &str) -> bool {
        let Some(bt) = self.bluetooth.as_ref().and_then(|b| b.handle()) else {
            return false;
        };
        !bt.state()
            .links
            .iter()
            .any(|l| l.id == link_id && l.enabled && l.state != openrig_midi::bluetooth::LinkState::Idle)
    }

    fn is_claimed_pedal_port(&self, device: &DeviceId) -> bool {
        self.claimed_pedal_port.as_deref().is_some_and(|k| k == device.key())
    }

    /// Picks the wired controller from the ports present and gives the service its filter.
    fn repick(&mut self) {
        let ports: Vec<(&str, bool)> = self
            .ports
            .iter()
            .filter(|p| !self.is_claimed_pedal_port(p))
            .map(|p| (p.name(), self.is_bluetooth_port(p)))
            .collect();
        let pick = port_pick::pick_wired_with_preference(
            &ports,
            self.preferred_wired.as_deref(),
            self.wired_pick.as_deref(),
            &self.ignored_ports,
        );
        let filter = port_pick::filter_for_ignoring(pick.as_deref(), &ports, &self.ignored_ports);
        if pick != self.wired_pick {
            self.retry_at = None;
        }
        self.wired_pick = pick;
        if self.filter.as_ref() != Some(&filter) {
            if let Some(svc) = self.service.as_ref() {
                svc.set_filter(filter.clone());
            }
            self.filter = Some(filter);
        }
    }

    /// A controller opened by the service: its own map (or the last one, for a new controller)
    /// takes over, as the pedal's when it is the wired one.
    fn attach(&mut self, device: DeviceId, bluetooth: bool, quiet: bool) {
        self.leds.remove(device.key());
        self.held_notes.retain(|(k, _)| k != device.key());
        if self.last_activity.as_ref().is_some_and(|a| a.source_key == device.key()) {
            self.last_activity = None;
        }
        self.save_all();
        let name = map_name(&self.data_dir, &device);
        let last = last_controller(&self.data_dir);
        let data_dir = self.data_dir.clone();
        let start_from = || read_map(&pod_store::midi_map_path(&data_dir, last.as_deref().unwrap_or(NO_CONTROLLER_YET)));
        if bluetooth {
            self.wireless.retain(|w| w.device.key() != device.key());
            let mut map = ControllerMap::load(&self.data_dir, &name, start_from);
            map.router.set_active_slot(self.active_slot);
            self.shown = Shown::Bluetooth(device.key().to_string());
            self.wireless.push(Wireless { device, map });
        } else {
            if let Some(prev) = self.wired.as_ref().filter(|w| w.key() != device.key()) {
                let prev_key = prev.key().to_string();
                self.leds.remove(&prev_key);
                self.held_notes.retain(|(k, _)| k != &prev_key);
                if self.last_activity.as_ref().is_some_and(|a| a.source_key == prev_key) {
                    self.last_activity = None;
                }
            }
            self.pedal = ControllerMap::load(&self.data_dir, &name, start_from);
            self.pedal.router.set_active_slot(self.active_slot);
            if last.as_deref() != Some(name.as_str()) {
                let _ = pod_store::write_atomic(&last_controller_path(&self.data_dir), name.as_bytes());
            }
            self.wired = Some(device);
            self.shown = Shown::Wired;
            if !quiet {
                self.notice = Some(format!("MIDI controller connected: {name}."));
            }
        }
        self.save_all(); // a new controller's map, saved under its own name
    }

    fn detach(&mut self, device: &DeviceId) {
        self.leds.remove(device.key());
        self.held_notes.retain(|(k, _)| k != device.key());
        let clear_last = |s: &mut Self| {
            if s.last_activity.as_ref().is_some_and(|a| a.source_key == device.key()) || !s.any_connected() {
                s.last_activity = None;
            }
        };
        if self.wired.as_ref().is_some_and(|w| w.key() == device.key()) {
            self.wired = None;
            if std::mem::take(&mut self.quiet_unplug) {
                clear_last(self);
                return;
            }
            self.notice = Some(format!("MIDI controller unplugged: {}. Its mappings stored on the pedal keep working there.", self.pedal.name));
        }
        if let Some(i) = self.wireless.iter().position(|w| w.device.key() == device.key()) {
            let mut w = self.wireless.remove(i);
            w.map.save_if_changed();
            if self.shown == Shown::Bluetooth(device.key().to_string()) {
                self.shown = Shown::Wired;
            }
        }
        clear_last(self);
    }

    /// A message from the controller on port `key`: through its own map. A press on a controller
    /// whose map isn't shown shows it, and carries a waiting MIDI Learn over to it.
    fn handle_from(&mut self, key: &str, msg: pod_midi::Message, now: Instant) -> Vec<TonexAction> {
        let (from, source_name) = if self.wired.as_ref().is_some_and(|w| w.key() == key) {
            (Shown::Wired, self.pedal.name.clone())
        } else if let Some(w) = self.wireless.iter().find(|w| w.device.key() == key) {
            (Shown::Bluetooth(key.to_string()), w.map.name.clone())
        } else {
            return Vec::new(); // just before its `Connected`, or closed meanwhile
        };
        self.last_activity = Some(MidiActivity {
            source_key: key.to_string(),
            source_name,
            message: msg,
            at: now,
        });
        if let pod_midi::Message::Note { velocity, .. } = msg {
            let ctrl = msg.control();
            if velocity > 0 {
                if !self.held_notes.iter().any(|(k, c)| k == key && *c == ctrl) {
                    self.held_notes.push((key.to_string(), ctrl));
                }
            } else {
                self.held_notes.retain(|(k, c)| !(k == key && *c == ctrl));
            }
        }
        let touched = match msg {
            pod_midi::Message::Note { velocity, .. } => velocity > 0,
            pod_midi::Message::Cc { .. } | pod_midi::Message::Pc { .. } | pod_midi::Message::Mmc { .. } => true,
        };
        if touched {
            self.last_pressed = Some((msg.control(), now));
            if from != self.shown {
                let learning = self.router().learning().cloned().zip(self.router().learning_press());
                let scope = self.router().learning_scope();
                if let Some((target, press)) = learning {
                    self.shown_map_mut().edit(|r| r.cancel_learn());
                    self.shown = from.clone();
                    self.shown_map_mut().edit(|r| {
                        if press == pod_midi::map::Press::Hold {
                            r.learn_hold_in(target, scope)
                        } else {
                            r.learn_in(target, scope)
                        }
                    });
                } else {
                    self.shown = from.clone();
                }
            }
        }
        let actions = match &from {
            Shown::Wired => self.pedal.handle(msg, now),
            Shown::Bluetooth(k) => match self.wireless.iter_mut().find(|w| w.device.key() == k) {
                Some(w) => w.map.handle(msg, now),
                None => return Vec::new(),
            },
        };
        for act in &actions {
            match *act {
                TonexAction::SelectSlot(slot) | TonexAction::SelectSlotScene { slot, .. } => {
                    self.set_active_slot(slot);
                }
                _ => {}
            }
        }
        actions
    }

    /// Runs the shown map's message handling (tests: a controller with no port).
    #[cfg(test)]
    fn handle(&mut self, msg: pod_midi::Message, now: Instant) -> Vec<TonexAction> {
        self.shown_map_mut().handle(msg, now)
    }

    #[cfg(test)]
    fn holds(&mut self, now: Instant) -> (Vec<TonexAction>, Option<Instant>) {
        self.shown_map_mut().holds(now)
    }

    fn holds_all(&mut self, now: Instant) -> (Vec<TonexAction>, Option<Instant>) {
        let (mut actions, mut due) = self.pedal.holds(now);
        for w in &mut self.wireless {
            let (a, d) = w.map.holds(now);
            actions.extend(a);
            due = match (due, d) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
        }
        (actions, due)
    }

    // --- Sending ----------------------------------------------------------------------------

    /// Sends `bytes` to the controller on `port` (a display port name) through its own open
    /// output, if it is one of ours: `false` when it isn't (send it some other way). On Windows a
    /// port opens for one program at a time, so a controller this app reads from only takes bytes
    /// through here.
    pub fn send_to_port(&mut self, port: &str, bytes: &[u8]) -> bool {
        use openrig_midi::device::base_name;
        let Some(svc) = self.service.as_ref() else { return false };
        let ours = self.wired.iter().chain(self.wireless.iter().map(|w| &w.device)).find(|d| base_name(d.name()) == base_name(port));
        match ours {
            Some(d) => {
                svc.send(d, bytes);
                true
            }
            None => false,
        }
    }

    /// The light messages for the shown map's buttons (for controller displays that want them).
    pub fn light_messages(&self, state: &pod_midi::tonex::TonexLedState) -> Vec<[u8; 3]> {
        self.router().tonex_leds(state, self.lit_velocity()).into_iter().filter_map(|(c, v)| c.light_message(v)).collect()
    }

    /// Lights every connected controller's buttons from its own map; only changes go out, and
    /// any previously lit control whose mapping became inactive (e.g. after switching presets) is
    /// turned off (`0`) so pad LEDs never stay stuck lit.
    fn show_lights(&mut self, state: &pod_midi::tonex::TonexLedState) {
        let Some(svc) = self.service.as_ref() else { return };
        let maps = self.wired.iter().map(|d| (d, &self.pedal)).chain(self.wireless.iter().map(|w| (&w.device, &w.map)));
        for (device, map) in maps {
            let lit = pod_midi::map::lit_velocity(device.name());
            let sent = self.leds.entry(device.key().to_string()).or_default();
            let mut active: HashMap<Control, u8> = HashMap::new();
            for (control, value) in map.router.tonex_leds(state, lit) {
                let phys = control.with_channel(control.send_channel());
                if phys.light_message(0).is_some() {
                    active.insert(phys, value);
                }
            }
            // Turn off previously lit pads that no longer have an active stateful mapping.
            let stale: Vec<Control> = sent
                .iter()
                .filter(|(c, &v)| v != 0 && !active.contains_key(c))
                .map(|(&c, _)| c)
                .collect();
            for control in stale {
                if let Some(msg) = control.light_message(0) {
                    svc.send(device, &msg);
                    sent.insert(control, 0);
                }
            }
            for (control, value) in active {
                if sent.get(&control) == Some(&value) {
                    continue;
                }
                if let Some(msg) = control.light_message(value) {
                    svc.send(device, &msg);
                    sent.insert(control, value);
                }
            }
        }
    }

    // --- Each frame -----------------------------------------------------------------------

    /// Takes a newly connected onboard BLE pedal `(link_id, name)` once so `app.rs` can attach to it.
    pub fn take_connected_ble_pedal(&mut self) -> Option<(String, String)> {
        self.connected_ble_pedal.take()
    }

    /// Takes in controllers plugged in or out and Bluetooth news, runs their messages and holds,
    /// saves changed maps and lights the pads. Returns the actions and when to wake for a hold.
    pub fn pump(&mut self, tonex_state: Option<&pod_midi::tonex::TonexLedState>) -> (Vec<TonexAction>, Option<Instant>) {
        let now = Instant::now();
        let mut actions = Vec::new();

        if let Some(b) = self.bluetooth.as_mut() {
            let (notes, changed, ble_pedal) = b.poll();
            if let Some(n) = notes.into_iter().last() {
                self.notice = Some(n);
            }
            if ble_pedal.is_some() {
                self.connected_ble_pedal = ble_pedal;
            }
            if changed {
                self.repick();
            }
        }

        let events: Vec<MidiEvent> = self.service.as_mut().map(|s| s.drain().collect()).unwrap_or_default();
        for ev in events {
            match ev {
                MidiEvent::Ports(ports) => {
                    let first = self.quiet_pick.is_none() && self.ports.is_empty();
                    self.ports = ports;
                    self.repick();
                    if first {
                        self.quiet_pick = Some(self.wired_pick.clone().unwrap_or_default());
                    }
                }
                MidiEvent::Connected { device, .. } => {
                    if self.is_claimed_pedal_port(&device) {
                        continue;
                    }
                    let bluetooth = self.is_bluetooth_port(&device);
                    let quiet = self.quiet_pick.as_deref() == Some(device.name());
                    if quiet {
                        self.quiet_pick = Some(String::new());
                    }
                    if !bluetooth && self.wired_pick.as_deref() == Some(device.name()) {
                        self.retry_at = None;
                    }
                    self.attach(device, bluetooth, quiet);
                }
                MidiEvent::Disconnected { device } => self.detach(&device),
                MidiEvent::OpenFailed { device, .. } => {
                    if self.wired_pick.as_deref() == Some(device.name()) {
                        self.retry_at = Some(now + RETRY_EVERY);
                    }
                }
                MidiEvent::Message { device, message: m } => {
                    if !self.is_claimed_pedal_port(&device) {
                        actions.extend(self.handle_from(device.key(), message(m), now));
                    }
                }
                MidiEvent::SysEx { device, bytes } => {
                    if !self.is_claimed_pedal_port(&device) {
                        if let Some(m) = pod_midi::Message::parse(&bytes) {
                            actions.extend(self.handle_from(device.key(), m, now));
                        }
                    }
                }
            }
        }
        if self.retry_at.is_some_and(|t| now >= t) {
            self.retry_at = None;
            if let Some(svc) = self.service.as_ref() {
                svc.rescan();
            }
        }

        if let Some(note) = self.take_learn_notice() {
            self.notice = Some(note);
        }
        let (holds, due) = self.holds_all(now);
        actions.extend(holds);
        self.save_all();
        if let Some(state) = tonex_state {
            self.show_lights(state);
        }
        let due = match (due, self.retry_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        (actions, due)
    }
}

fn learn_notice(map: &MidiMap, control: Control, target: &Target, scope: Option<u8>) -> Option<String> {
    use pod_midi::map::Press;
    let place = crate::views::midi_menu::describe(control);
    let scope_suffix = scope.map(|s| format!(" (Preset {:02})", s + 1)).unwrap_or_default();
    if map.mapping_for_target_exact(target, scope).is_some_and(|m| m.press == Press::Hold) {
        let taps: Vec<String> = map
            .others_on_in(control, target, scope)
            .into_iter()
            .filter(|m| m.press == Press::Tap)
            .map(|m| m.target.label())
            .collect();
        return Some(match taps.as_slice() {
            [] => format!("{place} hold → {}{scope_suffix}. Hold the button 0.6 s; a tap does nothing yet (map one to it).", target.label()),
            t => format!("{place} hold → {}{scope_suffix}. A tap runs {}.", target.label(), t.join(", ")),
        });
    }
    if map.mapping_for_target_exact(target, scope).is_some_and(|m| m.press == Press::Tap) {
        let holds: Vec<String> = map
            .others_on_in(control, target, scope)
            .into_iter()
            .filter(|m| m.press == Press::Hold)
            .map(|m| m.target.label())
            .collect();
        if !holds.is_empty() {
            return Some(format!("{place} tap → {}{scope_suffix}. Holding it 0.6 s runs {}.", target.label(), holds.join(", ")));
        }
    }
    let others: Vec<String> = map
        .others_on_in(control, target, scope)
        .into_iter()
        .map(|m| format!("{}{}", m.target.label(), m.press.suffix()))
        .collect();
    if let Some(also) = openrig_core::mapping::also_runs_text(&others) {
        return Some(format!("{place} → {}{scope_suffix}. {also}", target.label()));
    }
    if let Some(slot) = scope {
        let shadowed: Vec<String> = map
            .global_overridden_by(control, Some(slot))
            .into_iter()
            .map(|m| m.target.label())
            .collect();
        if !shadowed.is_empty() {
            return Some(format!(
                "{place} → {} (Preset {:02} only; overrides Global {} on this preset).",
                target.label(),
                slot + 1,
                shadowed.join(", ")
            ));
        }
        return Some(format!("{place} → {} (Preset {:02} only).", target.label(), slot + 1));
    }
    None
}

#[cfg(test)]
mod tests;
