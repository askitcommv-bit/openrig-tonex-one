//! ALSA endpoint discovery: the sound-server PCMs (`default`, `pipewire`, `pulse`) and every
//! card's PCM devices, plus the endpoint-id grammar and the lookup of the sound server's own
//! node for a card (used when the card is busy because the server holds it).
//!
//! Listing only talks to the cards' control interfaces and reads the ALSA configuration's name
//! hints; it never opens a PCM, so it takes milliseconds, can't fail with "device busy", and is
//! safe to call from a UI thread.

use crate::types::{AudioEndpoint, Flow};
use ::alsa::card;
use ::alsa::ctl::{Ctl, DeviceIter};
use ::alsa::device_name::HintIter;
use ::alsa::Direction;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn direction(flow: Flow) -> Direction {
    match flow {
        Flow::Playback => Direction::Playback,
        Flow::Recording => Direction::Capture,
    }
}

/// A sound server reachable through an ALSA plugin PCM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Server {
    PipeWire,
    Pulse,
}

impl Server {
    /// The plugin PCM's name in the ALSA configuration.
    pub fn pcm(self) -> &'static str {
        match self {
            Server::PipeWire => "pipewire",
            Server::Pulse => "pulse",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Server::PipeWire => "PipeWire",
            Server::Pulse => "PulseAudio",
        }
    }

    /// The plugin PCM aimed at one server node (sink or source name). Both plugins take the
    /// node as a configuration argument (`pipewire:NODE=…`, `pulse:DEVICE=…`).
    pub fn pcm_for_node(self, node: &str) -> String {
        match self {
            Server::PipeWire => format!("pipewire:NODE={node}"),
            Server::Pulse => format!("pulse:DEVICE={node}"),
        }
    }

    /// The server whose plugin PCM `name` is (`pipewire`, `pulse:DEVICE=x`, …).
    pub fn of_pcm(name: &str) -> Option<Server> {
        let base = name.split(':').next().unwrap_or(name);
        match base {
            "pipewire" => Some(Server::PipeWire),
            "pulse" => Some(Server::Pulse),
            _ => None,
        }
    }
}

/// What an endpoint id names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// One PCM device of a card, opened directly. `card` is the card's id string (stable across
    /// reboots and replugging, unlike its index), or an index if that's what the id held.
    Hw { card: String, dev: u32 },
    /// A PCM from the ALSA configuration: `default`, `pipewire`, `pulse`, or any other name.
    Virtual(String),
}

impl Target {
    /// Parses an endpoint id: `hw:CARD=<id>,DEV=<n>` (what [`list_endpoints`] hands out), the
    /// short forms `hw:<id|index>[,<n>]`, the same with `plughw:`, or anything else as a
    /// configuration PCM name.
    pub fn parse(id: &str) -> Target {
        let id = id.trim();
        let rest = id.strip_prefix("hw:").or_else(|| id.strip_prefix("plughw:"));
        let Some(rest) = rest else { return Target::Virtual(id.to_string()) };
        let mut card = None;
        let mut dev = 0u32;
        for (i, part) in rest.split(',').enumerate() {
            let (key, value) = match part.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_uppercase(), v.trim()),
                None => (if i == 0 { "CARD" } else { "DEV" }.to_string(), part.trim()),
            };
            match key.as_str() {
                "CARD" => card = Some(value.trim_matches('"').to_string()),
                "DEV" => match value.parse() {
                    Ok(n) => dev = n,
                    Err(_) => return Target::Virtual(id.to_string()),
                },
                _ => {}
            }
        }
        match card {
            Some(card) if !card.is_empty() => Target::Hw { card, dev },
            _ => Target::Virtual(id.to_string()),
        }
    }
}

/// The endpoint id of a card's PCM device.
pub(super) fn hw_id(card: &str, dev: u32) -> String {
    format!("hw:CARD={card},DEV={dev}")
}

/// Sound-server plugin PCMs the ALSA configuration offers for `dir`, PipeWire first.
pub(super) fn servers(dir: Direction) -> Vec<Server> {
    let mut found = Vec::new();
    if let Ok(hints) = HintIter::new_str(None, "pcm") {
        for hint in hints {
            let usable = hint.direction.is_none_or(|d| d == dir);
            if let (Some(name), true) = (hint.name.as_deref(), usable) {
                if let Some(server) = Server::of_pcm(name).filter(|_| !name.contains(':')) {
                    if !found.contains(&server) {
                        found.push(server);
                    }
                }
            }
        }
    }
    found.sort_by_key(|s| *s != Server::PipeWire);
    found
}

/// A card's display name and index, from its id (or index) string.
pub(super) fn card_info(card: &str) -> Option<(String, i32)> {
    let ctl = Ctl::new(&format!("hw:{card}"), false).ok()?;
    let info = ctl.card_info().ok()?;
    let name = info.get_name().ok().filter(|n| !n.is_empty()).unwrap_or(card).to_string();
    Some((name, info.get_card().get_index()))
}

/// Display name of the card behind a `hw:` target, for messages.
pub(super) fn card_name(card: &str) -> String {
    card_info(card).map(|(name, _)| name).unwrap_or_else(|| card.to_string())
}

/// Every card's PCM devices that can run in `dir`: (endpoint id, display name).
fn card_endpoints(dir: Direction) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for card in card::Iter::new().flatten() {
        let Ok(ctl) = Ctl::from_card(&card, false) else { continue };
        let Ok(info) = ctl.card_info() else { continue };
        let card_id = match info.get_id() {
            Ok(id) if !id.is_empty() => id.to_string(),
            _ => card.get_index().to_string(),
        };
        let card_label = info.get_name().ok().filter(|n| !n.is_empty()).unwrap_or(&card_id).to_string();
        let devices: Vec<(u32, String)> = DeviceIter::new(&ctl)
            .filter_map(|d| {
                let d = u32::try_from(d).ok()?;
                let pcm = ctl.pcm_info(d, 0, dir).ok()?;
                Some((d, pcm.get_name().unwrap_or("").trim().to_string()))
            })
            .collect();
        let several = devices.len() > 1;
        for (dev, pcm_name) in devices {
            let name = if several && !pcm_name.is_empty() && pcm_name != card_label {
                format!("{card_label}: {pcm_name}")
            } else if several {
                format!("{card_label} (device {dev})")
            } else {
                card_label.clone()
            };
            out.push((hw_id(&card_id, dev), name));
        }
    }
    out
}

/// All endpoints for `flow`: the system default first (the default selection: it always works
/// and other apps keep playing), then the sound servers, then every card's devices opened
/// directly (lowest latency; ALSA gives a `hw:` device to one program at a time).
pub fn list_endpoints(flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    let dir = direction(flow);
    let mut out = vec![AudioEndpoint {
        id: "default".into(),
        name: "System default".into(),
        is_default: true,
        likely_bluetooth: false,
    }];
    for server in servers(dir) {
        out.push(AudioEndpoint {
            id: server.pcm().into(),
            name: format!("{} (shared)", server.label()),
            is_default: false,
            likely_bluetooth: false,
        });
    }
    for (id, name) in card_endpoints(dir) {
        // Bluetooth audio never appears as an ALSA card (BlueZ hands it to the sound server),
        // so a card is never a Bluetooth device; the name check only catches odd drivers.
        let likely_bluetooth = crate::types::is_likely_bluetooth_name(&name);
        out.push(AudioEndpoint { id, name, is_default: false, likely_bluetooth });
    }
    Ok(out)
}

/// The sound server's node (sink, or source when capturing) for card `card_index` device
/// `dev`, as `pactl -f json list sinks|sources` reports it (PulseAudio 16+ and PipeWire's pulse
/// server both answer). `None` when pactl is missing, too old, slow or knows no such node.
pub(super) fn server_node(card_index: i32, dev: u32, flow: Flow) -> Option<String> {
    let kind = match flow {
        Flow::Playback => "sinks",
        Flow::Recording => "sources",
    };
    let mut cmd = Command::new("pactl");
    cmd.args(["-f", "json", "list", kind]).env("LC_ALL", "C");
    let json = run_bounded(cmd, Duration::from_millis(1500))?;
    node_in_pactl_json(&json, card_index, dev)
}

/// Finds the node of `card_index`/`dev` in `pactl -f json list …` output, skipping monitors.
pub(super) fn node_in_pactl_json(json: &str, card_index: i32, dev: u32) -> Option<String> {
    let nodes: serde_json::Value = serde_json::from_str(json).ok()?;
    let prop = |node: &serde_json::Value, key: &str| -> Option<String> {
        node.get("properties")?.get(key)?.as_str().map(str::to_string)
    };
    nodes.as_array()?.iter().find_map(|node| {
        let is_monitor = prop(node, "device.class").as_deref() == Some("monitor");
        let card_ok = prop(node, "alsa.card")?.parse::<i32>().ok()? == card_index;
        let dev_ok = prop(node, "alsa.device").map_or(dev == 0, |d| d.parse::<u32>().ok() == Some(dev));
        (!is_monitor && card_ok && dev_ok).then(|| node.get("name")?.as_str().map(str::to_string)).flatten()
    })
}

/// Runs a helper program with a deadline (killed when it overruns); its stdout on success.
fn run_bounded(mut cmd: Command, limit: Duration) -> Option<String> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a helper thread so a chatty child can never fill the pipe and stall.
    let reader = thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let out = reader.join().ok()?;
    ok.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_endpoint_ids() {
        let hw = |card: &str, dev| Target::Hw { card: card.into(), dev };
        assert_eq!(Target::parse("hw:CARD=One,DEV=0"), hw("One", 0));
        assert_eq!(Target::parse("hw:CARD=PCH,DEV=3"), hw("PCH", 3));
        assert_eq!(Target::parse("plughw:CARD=One,DEV=1"), hw("One", 1));
        assert_eq!(Target::parse("hw:1,2"), hw("1", 2));
        assert_eq!(Target::parse("hw:One"), hw("One", 0));
        assert_eq!(Target::parse(&hw_id("ToneXOne", 0)), hw("ToneXOne", 0));
        assert_eq!(Target::parse("default"), Target::Virtual("default".into()));
        assert_eq!(Target::parse("pipewire"), Target::Virtual("pipewire".into()));
        assert_eq!(Target::parse("pulse:DEVICE=x.monitor"), Target::Virtual("pulse:DEVICE=x.monitor".into()));
        assert_eq!(Target::parse("hw:CARD=One,DEV=x"), Target::Virtual("hw:CARD=One,DEV=x".into()));
    }

    #[test]
    fn servers_from_pcm_names() {
        assert_eq!(Server::of_pcm("pipewire"), Some(Server::PipeWire));
        assert_eq!(Server::of_pcm("pulse:DEVICE=@DEFAULT_MONITOR@"), Some(Server::Pulse));
        assert_eq!(Server::of_pcm("default"), None);
        assert_eq!(Server::Pulse.pcm_for_node("alsa_output.usb-x"), "pulse:DEVICE=alsa_output.usb-x");
        assert_eq!(Server::PipeWire.pcm_for_node("n"), "pipewire:NODE=n");
    }

    #[test]
    fn finds_the_server_node_of_a_card() {
        let json = r#"[
            {"index":1,"name":"alsa_input.pci.analog-stereo.monitor","properties":{"device.class":"monitor","alsa.card":"1","alsa.device":"0"}},
            {"index":2,"name":"alsa_input.usb-IK_Multimedia_ToneX_One-00.analog-stereo","properties":{"device.class":"sound","alsa.card":"1","alsa.device":"0"}},
            {"index":3,"name":"alsa_input.pci-0000_00_1f.3.analog-stereo","properties":{"alsa.card":"0","alsa.device":"0"}},
            {"index":4,"name":"bluez_input.xx","properties":{}}
        ]"#;
        assert_eq!(
            node_in_pactl_json(json, 1, 0).as_deref(),
            Some("alsa_input.usb-IK_Multimedia_ToneX_One-00.analog-stereo")
        );
        assert_eq!(node_in_pactl_json(json, 0, 0).as_deref(), Some("alsa_input.pci-0000_00_1f.3.analog-stereo"));
        assert_eq!(node_in_pactl_json(json, 1, 1), None);
        assert_eq!(node_in_pactl_json(json, 7, 0), None);
        assert_eq!(node_in_pactl_json("not json", 1, 0), None);
    }
}
