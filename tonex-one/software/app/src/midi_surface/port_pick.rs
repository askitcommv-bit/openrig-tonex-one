//! Which MIDI inputs the controller service opens: one USB (or other wired) controller, picked as
//! OpenRig always has (the first APC, else the first other controller), plus every Bluetooth
//! controller. Every other input stays closed, free for other programs (on Windows a port opens
//! for one program at a time). Pure functions over the port list, tested without hardware.

use openrig_midi::PortFilter;
use pod_midi::tonex::{MIDI_IN_CLIENT, MIDI_OUT_CLIENT, PORT_MATCH};

/// The OS client name the service opens ports as (unchanged, so ALSA lists the same names).
pub const CLIENT: &str = "pod-hd-open";

/// Never a controller: the pedal, the Linux "Midi Through" loopback (which the ALSA sequencer
/// lists first) and this app's own ports, which ALSA lists too ("pod-tonex-out" talks to the pedal).
pub fn base_filter() -> PortFilter {
    PortFilter::default().exclude_containing(PORT_MATCH).exclude_prefix(MIDI_IN_CLIENT).exclude_prefix(MIDI_OUT_CLIENT).exclude_prefix(CLIENT)
}

/// Whether a MIDI input can be a controller (see [`base_filter`]).
pub fn is_controller_port(name: &str) -> bool {
    base_filter().allows(name)
}

/// The wired controller to open among `names`: the first that looks like an APC mini, else the
/// first other input that can be a controller.
pub fn preferred_controller(names: &[&str]) -> Option<String> {
    let usable = || names.iter().filter(|n| is_controller_port(n));
    usable().find(|n| n.to_ascii_lowercase().contains("apc")).or_else(|| usable().next()).map(|n| n.to_string())
}

/// The wired controller to keep open, given the inputs present now (`(name, is_bluetooth)`) and
/// the one picked before: that one while it is still there (a controller in use isn't swapped for
/// a better one), else the preferred one.
pub fn pick_wired(ports: &[(&str, bool)], current: Option<&str>) -> Option<String> {
    let wired: Vec<&str> = ports.iter().filter(|(_, bt)| !bt).map(|(n, _)| *n).collect();
    match current {
        Some(c) if wired.contains(&c) => Some(c.to_string()),
        _ => preferred_controller(&wired),
    }
}

/// The service's filter: the wired pick and every Bluetooth controller's port, nothing else.
pub fn filter_for(wired: Option<&str>, ports: &[(&str, bool)]) -> PortFilter {
    let mut only: Vec<String> = wired.map(str::to_string).into_iter().collect();
    only.extend(ports.iter().filter(|(n, bt)| *bt && Some(*n) != wired).map(|(n, _)| n.to_string()));
    base_filter().only(only)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_ports_skip_loopbacks_the_pedal_and_our_own() {
        // Port names as midir lists them on Linux (ALSA sequencer "client:port c:p").
        assert!(!is_controller_port("Midi Through:Midi Through Port-0 14:0"));
        assert!(!is_controller_port("ToneX One:ToneX One MIDI 1 32:0"));
        assert!(!is_controller_port(&format!("{MIDI_OUT_CLIENT}:tonex-a2-out 129:0")));
        assert!(!is_controller_port(&format!("{MIDI_IN_CLIENT}:tonex-a2-in 128:0")));
        assert!(!is_controller_port(&format!("{CLIENT}:pod-hd-open-out 131:0")));
        assert!(is_controller_port("APC mini mk2:APC mini mk2 MIDI 1 24:0"));
        assert!(is_controller_port("nanoKONTROL2"));
    }

    #[test]
    fn the_wired_pick_prefers_an_apc_and_keeps_the_one_in_use() {
        let pedal = ("ToneX One:ToneX One MIDI 1 32:0", false);
        assert_eq!(pick_wired(&[pedal], None), None, "the pedal is not a controller");
        assert_eq!(pick_wired(&[pedal, ("nanoKONTROL2", false), ("APC mini mk2", false)], None).as_deref(), Some("APC mini mk2"));
        assert_eq!(pick_wired(&[pedal, ("nanoKONTROL2", false)], Some("nanoKONTROL2")).as_deref(), Some("nanoKONTROL2"));
        assert_eq!(pick_wired(&[pedal], Some("nanoKONTROL2")), None, "unplugged");
        assert_eq!(
            pick_wired(&[("nanoKONTROL2", false), ("APC mini mk2", false)], Some("nanoKONTROL2")).as_deref(),
            Some("nanoKONTROL2"),
            "a controller in use isn't swapped for a better one"
        );
        assert_eq!(pick_wired(&[("APC Bluetooth", true), ("FCB1010", false)], None).as_deref(), Some("FCB1010"), "Bluetooth ones are never the wired pick");
    }

    #[test]
    fn the_filter_opens_the_wired_pick_and_every_bluetooth_controller_only() {
        let ports = [("APC MINI", false), ("Keyboard", false), ("M-VAVE Chocolate", true), ("OpenRig BT Midi · Moto", true)];
        let f = filter_for(Some("APC MINI"), &ports);
        assert!(f.allows("APC MINI") && f.allows("M-VAVE Chocolate") && f.allows("OpenRig BT Midi · Moto"));
        assert!(!f.allows("Keyboard"), "left free for other programs");
        let none = filter_for(None, &[("Keyboard", false)]);
        assert!(!none.allows("Keyboard"));
        assert!(!filter_for(Some("ToneX One MIDI"), &[]).allows("ToneX One MIDI"), "the pedal never, whatever the pick");
    }
}
