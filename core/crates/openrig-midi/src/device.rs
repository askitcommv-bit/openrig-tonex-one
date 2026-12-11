//! Controller identity, port filtering and known controller light values.
//!
//! # Stable ids
//!
//! The OS's own port id ([`DeviceId::key`]) is what the service opens, but it isn't equally
//! stable everywhere:
//!
//! | OS | `key` (midir port id) | survives a replug? |
//! |---|---|---|
//! | Windows | device interface path | same USB socket: yes; another socket: no |
//! | macOS | CoreMIDI unique ID | yes |
//! | Linux | ALSA `client:port` | no (new client number each time) |
//!
//! Port *names* also shift: Windows names a second identical device `2- APC mini`, and ALSA
//! appends the `client:port` numbers. So each device also gets a [`DeviceId::profile`]: its name
//! with those decorations removed, plus ` #2`, ` #3`… for further identical devices (ordered by
//! `key`, which keeps the order steady while they stay in the same sockets). Key per-controller
//! files (mappings, lights) by the profile and a controller finds them again after a replug, a
//! port renumbering or a move to another socket.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One MIDI port as the service sees it. Cheap to clone (shared strings).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId {
    key: Arc<str>,
    name: Arc<str>,
    profile: Arc<str>,
}

impl DeviceId {
    /// The OS port id: opaque, unique while the port exists (see the module docs for how long).
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The port name exactly as the OS lists it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The stable name: for display, and to key per-controller files.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// The value this controller expects for a lit pad (see [`known_lit_value`]).
    pub fn lit_value(&self) -> u8 {
        known_lit_value(&self.name)
    }

    pub(crate) fn key_arc(&self) -> Arc<str> {
        self.key.clone()
    }
}

/// `name` without the decorations the OS adds: Windows' `2- ` prefix for a further identical
/// device and ALSA's trailing ` client:port` numbers.
pub fn base_name(name: &str) -> &str {
    let mut s = name.trim();
    if let Some((num, rest)) = s.split_once("- ") {
        if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) && !rest.trim().is_empty() {
            s = rest.trim();
        }
    }
    if let Some((head, tail)) = s.rsplit_once(' ') {
        if let Some((c, p)) = tail.split_once(':') {
            let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
            if digits(c) && digits(p) && !head.trim().is_empty() {
                s = head.trim();
            }
        }
    }
    s
}

/// Builds the [`DeviceId`]s for a port list of `(key, name)` pairs, in the same order, giving
/// identical devices ` #2`, ` #3`… profiles in `key` order.
pub fn assign_profiles(ports: &[(String, String)]) -> Vec<DeviceId> {
    ports
        .iter()
        .map(|(key, name)| {
            let base = base_name(name);
            let rank = ports.iter().filter(|(k, n)| base_name(n) == base && k < key).count();
            let profile = if rank == 0 { base.to_string() } else { format!("{base} #{}", rank + 1) };
            DeviceId { key: key.as_str().into(), name: name.as_str().into(), profile: profile.into() }
        })
        .collect()
}

/// The output port that belongs to `input`: the same name, else the same profile.
pub fn pair_output<'a>(input: &DeviceId, outputs: &'a [DeviceId]) -> Option<&'a DeviceId> {
    outputs.iter().find(|o| o.name == input.name).or_else(|| outputs.iter().find(|o| o.profile == input.profile))
}

/// Which inputs the service opens. Every input is opened except the Linux `Midi Through`
/// loopback, the service's own ports and the ones excluded here (e.g. a pedal the app talks to
/// itself). Matching ignores case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortFilter {
    /// Skip ports whose name contains any of these.
    pub exclude_containing: Vec<String>,
    /// Skip ports whose exact OS name matches any of these (user-ignored MIDI devices).
    pub exclude_exact: Vec<String>,
    /// Skip ports whose name starts with any of these (e.g. the app's other MIDI clients on Linux).
    pub exclude_prefixes: Vec<String>,
    /// Opt-in: open only the ports named exactly one of these (as [`DeviceId::name`] gives
    /// them), and still none the rules above skip. `None` (the default): every port. For an app
    /// that picks its controllers itself from [`MidiEvent::Ports`](crate::MidiEvent::Ports) and
    /// leaves the others free for other programs (on Windows a port opens for one program at a
    /// time).
    pub only: Option<Vec<String>>,
}

impl PortFilter {
    pub fn exclude_containing(mut self, text: impl Into<String>) -> Self {
        self.exclude_containing.push(text.into());
        self
    }

    /// Skip ports whose exact name matches `name` (used for user-ignored MIDI devices).
    pub fn exclude_exact(mut self, name: impl Into<String>) -> Self {
        self.exclude_exact.push(name.into());
        self
    }

    /// Skip every port whose exact name is in `names`.
    pub fn exclude_all(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exclude_exact.extend(names.into_iter().map(Into::into));
        self
    }

    pub fn exclude_prefix(mut self, text: impl Into<String>) -> Self {
        self.exclude_prefixes.push(text.into());
        self
    }

    /// Opens only the ports named exactly one of `names` (see [`PortFilter::only`]).
    pub fn only(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.only = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// Whether a port called `name` is opened.
    pub fn allows(&self, name: &str) -> bool {
        if self.only.as_ref().is_some_and(|only| !only.iter().any(|o| o == name)) {
            return false;
        }
        if self.exclude_exact.iter().any(|x| x == name) {
            return false;
        }
        let n = name.to_lowercase();
        let base = base_name(&n);
        !n.starts_with("midi through")
            && !self.exclude_containing.iter().any(|x| n.contains(&x.to_lowercase()))
            && !self.exclude_prefixes.iter().any(|x| {
                let x = x.to_lowercase();
                n.starts_with(&x) || base.starts_with(&x)
            })
    }
}

/// The light value a controller expects for a lit pad: Akai APC mini (mk1) uses 1 for green, the
/// APC mini mk2 a colour palette where 21 is green, and most other controllers 127. From Akai's
/// documentation.
pub fn known_lit_value(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n.contains("apc mini mk2") {
        21
    } else if n.contains("apc mini") {
        1
    } else {
        127
    }
}

/// What light values mean on the controller called `name`, for the lights editor.
pub fn known_light_hint(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    if n.contains("apc mini mk2") {
        "APC mini mk2: colour palette index (21 green, 5 red, 13 yellow, 45 blue; 0 off)."
    } else if n.contains("apc mini") {
        "APC mini: 1 green, 3 red, 5 yellow (2, 4, 6 blink); 0 off."
    } else {
        "Depends on the controller: usually 0 is dark and 127 fully lit; colour pads use their own palette."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, n)| (k.to_string(), n.to_string())).collect()
    }

    #[test]
    fn base_names_drop_os_decorations() {
        assert_eq!(base_name("APC mini"), "APC mini");
        assert_eq!(base_name("2- APC mini"), "APC mini");
        assert_eq!(base_name("12- FCB1010"), "FCB1010");
        assert_eq!(base_name("APC mini mk2:APC mini mk2 MIDI 1 24:0"), "APC mini mk2:APC mini mk2 MIDI 1");
        assert_eq!(base_name("Midi Through:Midi Through Port-0 14:0"), "Midi Through:Midi Through Port-0");
        // Names that only look a bit like it stay as they are.
        assert_eq!(base_name("X- Touch"), "X- Touch");
        assert_eq!(base_name("Model 12:34"), "Model");
        assert_eq!(base_name("Ratio 3:a"), "Ratio 3:a");
        assert_eq!(base_name("7- "), "7-");
    }

    #[test]
    fn a_replug_keeps_the_profile_even_when_the_os_renames_or_renumbers() {
        // Linux: the ALSA client number changes on replug.
        let before = assign_profiles(&ports(&[("24:0", "nanoKONTROL2:nanoKONTROL2 MIDI 1 24:0")]));
        let after = assign_profiles(&ports(&[("28:0", "nanoKONTROL2:nanoKONTROL2 MIDI 1 28:0")]));
        assert_ne!(before[0].key(), after[0].key());
        assert_eq!(before[0].profile(), after[0].profile());
        // Windows: another socket can bring a "2- " prefix and a new interface path.
        let before = assign_profiles(&ports(&[(r"\\?\usb#a", "FS-1-WL")]));
        let after = assign_profiles(&ports(&[(r"\\?\usb#b", "2- FS-1-WL")]));
        assert_eq!(before[0].profile(), after[0].profile());
        assert_eq!(after[0].name(), "2- FS-1-WL");
    }

    #[test]
    fn identical_devices_are_numbered_in_key_order() {
        let ids = assign_profiles(&ports(&[("k2", "2- APC mini"), ("k9", "Footswitch"), ("k1", "APC mini")]));
        assert_eq!(ids[0].profile(), "APC mini #2");
        assert_eq!(ids[1].profile(), "Footswitch");
        assert_eq!(ids[2].profile(), "APC mini");
        // Enumeration order doesn't matter, only the keys.
        let again = assign_profiles(&ports(&[("k1", "APC mini"), ("k2", "2- APC mini")]));
        assert_eq!(again[1].profile(), "APC mini #2");
    }

    #[test]
    fn outputs_pair_by_name_then_profile() {
        let ins = assign_profiles(&ports(&[("i1", "APC mini"), ("i2", "2- APC mini"), ("i3", "Pedal only in")]));
        let outs = assign_profiles(&ports(&[("o2", "APC mini"), ("o1", "MIDIOUT2 (APC mini)"), ("o3", "3- APC mini")]));
        assert_eq!(pair_output(&ins[0], &outs).map(DeviceId::key), Some("o2"));
        assert_eq!(pair_output(&ins[1], &outs).map(DeviceId::key), Some("o3"), "second device pairs with the second output");
        assert_eq!(pair_output(&ins[2], &outs), None);
    }

    #[test]
    fn the_filter_skips_loopbacks_and_exclusions() {
        let f = PortFilter::default().exclude_containing("my pedal").exclude_prefix("my-app-");
        assert!(!f.allows("Midi Through:Midi Through Port-0 14:0"));
        assert!(!f.allows("My Pedal MIDI 1"), "contains, ignoring case");
        assert!(!f.allows("2- My Pedal"));
        assert!(!f.allows("my-app-out:out 129:0"));
        assert!(f.allows("APC mini mk2:APC mini mk2 MIDI 1 24:0"));
        assert!(f.allows("nanoKONTROL2"));
        assert!(PortFilter::default().allows("anything"));
    }

    #[test]
    fn an_allow_list_opens_only_the_ports_named_and_never_an_excluded_one() {
        let f = PortFilter::default().exclude_containing("my pedal").only(["APC MINI", "My Pedal", "OpenRig BT Midi · Moto"]);
        assert!(f.allows("APC MINI"));
        assert!(f.allows("OpenRig BT Midi · Moto"));
        assert!(!f.allows("2- APC MINI"), "exact names: another APC stays free for other programs");
        assert!(!f.allows("apc mini"), "exact, case included");
        assert!(!f.allows("nanoKONTROL2"));
        assert!(!f.allows("My Pedal"), "the exclusions still apply");
        assert!(!PortFilter::default().only(Vec::<String>::new()).allows("APC MINI"), "an empty list opens nothing");
    }

    #[test]
    fn an_ignore_list_skips_exact_names_and_allows_everything_else() {
        let f = PortFilter::default()
            .exclude_containing("my pedal")
            .exclude_all(["MIDI 1", "Arturia KeyStep"]);
        assert!(!f.allows("MIDI 1"));
        assert!(f.allows("MIDI 10"), "exact ignore must not block prefix/substring siblings");
        assert!(!f.allows("Arturia KeyStep"));
        assert!(f.allows("M-VAVE Chocolate"));
        assert!(!f.allows("My Pedal MIDI 1"));
    }

    #[test]
    fn known_controllers_light_with_their_own_values() {
        assert_eq!(known_lit_value("APC mini mk2"), 21);
        assert_eq!(known_lit_value("2- APC MINI"), 1);
        assert_eq!(known_lit_value("FCB1010"), 127);
        assert!(known_light_hint("APC mini mk2").contains("palette"));
    }
}
