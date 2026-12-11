//! How Android's audio devices become OpenRig endpoints: which types are offered, their names,
//! stable keys and the default guess. Pure (no JNI), so the tests also run on desktop.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use crate::types::{AudioEndpoint, Flow};

/// `android.media.AudioDeviceInfo.TYPE_*`.
pub mod ty {
    pub const BUILTIN_EARPIECE: i32 = 1;
    pub const BUILTIN_SPEAKER: i32 = 2;
    pub const WIRED_HEADSET: i32 = 3;
    pub const WIRED_HEADPHONES: i32 = 4;
    pub const LINE_ANALOG: i32 = 5;
    pub const LINE_DIGITAL: i32 = 6;
    pub const BLUETOOTH_A2DP: i32 = 8;
    pub const HDMI: i32 = 9;
    pub const HDMI_ARC: i32 = 10;
    pub const USB_DEVICE: i32 = 11;
    pub const USB_ACCESSORY: i32 = 12;
    pub const DOCK: i32 = 13;
    pub const BUILTIN_MIC: i32 = 15;
    pub const AUX_LINE: i32 = 19;
    pub const USB_HEADSET: i32 = 22;
    pub const HEARING_AID: i32 = 23;
    pub const BLE_HEADSET: i32 = 26;
    pub const BLE_SPEAKER: i32 = 27;
    pub const HDMI_EARC: i32 = 29;
    pub const DOCK_ANALOG: i32 = 31;
}

/// One device as Android lists it, with what opening it needs.
#[derive(Debug, Clone)]
pub struct Device {
    /// AAudio's device id for this plug-in (changes on replug).
    pub aaudio_id: i32,
    pub kind: i32,
    pub endpoint: AudioEndpoint,
    /// Sample rates it supports; empty = any (Android resamples).
    pub rates: Vec<i32>,
    /// Channel counts it supports; empty = any.
    pub channels: Vec<i32>,
}

impl Device {
    /// The rate to ask for: 48 kHz when the device has it (OpenRig's rate, no resampling), else
    /// the device's highest listed rate, else Android's choice.
    pub fn preferred_rate(&self) -> Option<i32> {
        if self.rates.is_empty() {
            None
        } else if self.rates.contains(&48_000) {
            Some(48_000)
        } else {
            self.rates.iter().copied().max()
        }
    }

    /// Two channels when it has them (L/R), one on a mono device, else stereo by default.
    pub fn preferred_channels(&self) -> i32 {
        if self.channels.is_empty() || self.channels.iter().any(|&c| c >= 2) {
            2
        } else {
            1
        }
    }

    /// True for USB audio interfaces / headsets / accessories.
    pub fn is_usb(&self) -> bool {
        matches!(self.kind, ty::USB_DEVICE | ty::USB_HEADSET | ty::USB_ACCESSORY)
    }
}

/// Raw facts read over JNI for one `AudioDeviceInfo`.
pub struct Raw {
    pub id: i32,
    pub kind: i32,
    pub product: String,
    pub address: String,
    pub rates: Vec<i32>,
    pub channels: Vec<i32>,
}

/// Android names USB cards "USB-Audio - ToneX One"; the device's own name is what people know.
fn clean_product(product: &str) -> String {
    let p = product.trim();
    let p = p.strip_prefix("USB-Audio - ").unwrap_or(p);
    p.trim().to_string()
}

/// `(stable key, display name, likely Bluetooth)` for a device type, or `None` for devices
/// OpenRig never routes to (earpiece, telephony, Bluetooth SCO voice links, buses, ...).
fn describe(flow: Flow, raw: &Raw) -> Option<(String, String, bool)> {
    let product = clean_product(&raw.product);
    let named = |fallback: &str| if product.is_empty() { fallback.to_string() } else { product.clone() };
    let input = flow == Flow::Recording;
    Some(match raw.kind {
        ty::USB_DEVICE | ty::USB_HEADSET | ty::USB_ACCESSORY => {
            let name = named("USB audio");
            (format!("usb:{name}"), format!("{name} (USB)"), false)
        }
        ty::BUILTIN_SPEAKER if !input => ("speaker".into(), "Speaker (built-in)".into(), false),
        ty::BUILTIN_MIC if input => {
            // Tablets list several mics (bottom, back, ...); their addresses are stable names.
            let addr = raw.address.trim();
            if addr.is_empty() {
                ("mic".into(), "Microphone (built-in)".into(), false)
            } else {
                (format!("mic:{addr}"), format!("Microphone (built-in, {addr})"), false)
            }
        }
        ty::WIRED_HEADSET if input => ("headset-mic".into(), "Headset microphone (wired)".into(), false),
        ty::WIRED_HEADSET => ("wired".into(), "Wired headset".into(), false),
        ty::WIRED_HEADPHONES => ("wired".into(), "Wired headphones".into(), false),
        ty::LINE_ANALOG | ty::AUX_LINE => ("line".into(), if input { "Line in" } else { "Line out" }.into(), false),
        ty::LINE_DIGITAL => ("line-digital".into(), "Digital line".into(), false),
        ty::BLUETOOTH_A2DP if !input => {
            let name = named("Bluetooth audio");
            (format!("bt:{name}"), format!("{name} (Bluetooth)"), true)
        }
        ty::BLE_HEADSET | ty::BLE_SPEAKER => {
            let name = named("Bluetooth LE audio");
            (format!("ble:{name}"), format!("{name} (Bluetooth LE Audio)"), true)
        }
        ty::HEARING_AID if !input => ("hearing-aid".into(), format!("{} (hearing aid)", named("Hearing aid")), true),
        ty::HDMI | ty::HDMI_ARC | ty::HDMI_EARC if !input => ("hdmi".into(), format!("HDMI ({})", named("display")), false),
        ty::DOCK | ty::DOCK_ANALOG => ("dock".into(), "Dock".into(), false),
        ty::BUILTIN_EARPIECE => return None,
        _ => return None,
    })
}

/// Where Android sends media by default, best first: what the default endpoint guesses.
fn default_rank(flow: Flow, kind: i32) -> u8 {
    match (flow, kind) {
        (_, ty::USB_DEVICE | ty::USB_HEADSET | ty::USB_ACCESSORY) => 0,
        (_, ty::WIRED_HEADSET | ty::WIRED_HEADPHONES) => 1,
        (Flow::Playback, ty::BLUETOOTH_A2DP | ty::BLE_HEADSET | ty::BLE_SPEAKER | ty::HEARING_AID) => 2,
        (_, ty::LINE_ANALOG | ty::LINE_DIGITAL | ty::AUX_LINE | ty::DOCK | ty::DOCK_ANALOG) => 3,
        (Flow::Playback, ty::BUILTIN_SPEAKER) | (Flow::Recording, ty::BUILTIN_MIC) => 4,
        _ => 9,
    }
}

/// Every device OpenRig can route to, in Android's order, with stable keys.
pub fn build(flow: Flow, raw: &[Raw]) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::with_capacity(raw.len());
    for r in raw {
        let Some((mut key, mut name, bt)) = describe(flow, r) else { continue };
        // Two of a kind (two identical USB interfaces): number the later ones.
        let base = key.clone();
        let mut n = 2;
        while out.iter().any(|d| d.endpoint.id == key) {
            key = format!("{base}#{n}");
            name = format!("{} #{n}", name.trim_end_matches(&format!(" #{}", n - 1)));
            n += 1;
        }
        out.push(Device {
            aaudio_id: r.id,
            kind: r.kind,
            endpoint: AudioEndpoint { id: key, name, is_default: false, likely_bluetooth: bt },
            rates: r.rates.clone(),
            channels: r.channels.clone(),
        });
    }
    if let Some(best) = out.iter().enumerate().min_by_key(|(i, d)| (default_rank(flow, d.kind), *i)).map(|(i, _)| i) {
        out[best].endpoint.is_default = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: i32, product: &str, address: &str) -> Raw {
        Raw { id: 7, kind, product: product.into(), address: address.into(), rates: vec![], channels: vec![] }
    }

    #[test]
    fn usb_names_drop_androids_card_prefix_and_keep_the_device_name() {
        let (key, name, bt) = describe(Flow::Recording, &raw(ty::USB_DEVICE, "USB-Audio - ToneX One", "card=1;device=0")).unwrap();
        assert_eq!(key, "usb:ToneX One");
        assert_eq!(name, "ToneX One (USB)");
        assert!(!bt);
        assert!(name.contains("ToneX One"), "the app's name match must still find it");
    }

    #[test]
    fn voice_only_and_internal_devices_are_left_out() {
        assert!(describe(Flow::Playback, &raw(ty::BUILTIN_EARPIECE, "x", "")).is_none());
        assert!(describe(Flow::Playback, &raw(7, "headset", "")).is_none()); // Bluetooth SCO
        assert!(describe(Flow::Playback, &raw(25, "", "")).is_none()); // remote submix
    }

    #[test]
    fn bluetooth_outputs_are_flagged() {
        let (_, name, bt) = describe(Flow::Playback, &raw(ty::BLUETOOTH_A2DP, "WH-1000XM5", "")).unwrap();
        assert!(bt);
        assert!(crate::types::is_likely_bluetooth_name(&name));
    }

    #[test]
    fn usb_ranks_as_androids_default_route() {
        assert!(default_rank(Flow::Playback, ty::USB_DEVICE) < default_rank(Flow::Playback, ty::BUILTIN_SPEAKER));
        assert!(default_rank(Flow::Recording, ty::USB_DEVICE) < default_rank(Flow::Recording, ty::BUILTIN_MIC));
    }

    #[test]
    fn two_identical_interfaces_get_distinct_stable_keys_and_usb_is_the_default() {
        let devs = build(
            Flow::Playback,
            &[
                raw(ty::BUILTIN_SPEAKER, "HEY-W09", ""),
                raw(ty::USB_DEVICE, "USB-Audio - ToneX One", "card=1;device=0"),
                raw(ty::USB_DEVICE, "USB-Audio - ToneX One", "card=2;device=0"),
                raw(ty::BUILTIN_EARPIECE, "HEY-W09", ""),
            ],
        );
        let ids: Vec<_> = devs.iter().map(|d| d.endpoint.id.as_str()).collect();
        assert_eq!(ids, ["speaker", "usb:ToneX One", "usb:ToneX One#2"]);
        assert_eq!(devs[2].endpoint.name, "ToneX One (USB) #2");
        let defaults: Vec<_> = devs.iter().filter(|d| d.endpoint.is_default).map(|d| d.endpoint.id.as_str()).collect();
        assert_eq!(defaults, ["usb:ToneX One"]);
    }

    #[test]
    fn rate_and_channel_choice_prefers_48k_stereo() {
        let mut d = build(Flow::Recording, &[raw(ty::USB_DEVICE, "ToneX One", "")]).remove(0);
        assert_eq!(d.preferred_rate(), None);
        assert_eq!(d.preferred_channels(), 2);
        d.rates = vec![44_100, 48_000, 96_000];
        d.channels = vec![2];
        assert_eq!(d.preferred_rate(), Some(48_000));
        d.rates = vec![44_100];
        d.channels = vec![1];
        assert_eq!(d.preferred_rate(), Some(44_100));
        assert_eq!(d.preferred_channels(), 1);
    }
}
