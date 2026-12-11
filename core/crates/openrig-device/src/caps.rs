//! Binary device capabilities: what features a connected [`crate::Session`] supports.
//!
//! **Hide-when-unavailable contract:** every capability defaults to `false` / `None`.
//! When a capability is `false` or `None`, `openrig-core`'s UI hides that control, menu item,
//! card section, or panel completely rather than showing disabled placeholders.
//!
//! Because capabilities are queried from the live [`crate::Session`], a driver can adapt them to
//! the detected firmware version at runtime without leaking version checks into the UI.

use serde::{Deserialize, Serialize};

/// Complete capability set for a connected session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    pub presets: PresetCaps,
    pub chain: ChainCaps,
    pub assets: AssetCaps,
    pub live: LiveCaps,
    pub control: ControlCaps,
    pub audio: AudioIoCaps,
}

/// How preset storage is organized on the device or host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresetSlots {
    /// Device has no preset slots (single live rig only).
    #[default]
    None,
    /// Fixed hardware slot table (e.g. 16 slots, or 512 slots across 8 banks).
    Fixed {
        count: u16,
        /// Optional bank count (e.g. `Some(8)` for 8 banks × 64 presets).
        banks: Option<u16>,
    },
    /// Unlimited software-managed preset library (e.g. Standalone).
    Unlimited,
}

impl PresetSlots {
    pub fn is_available(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Preset management capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetCaps {
    pub slots: PresetSlots,
    pub rename: bool,
    pub save: bool,
    pub reorder: bool,
    /// Empty/clear a preset slot so footswitch stepping skips it.
    pub clear_slot: bool,
    /// Per-slot LED/badge color swatches.
    pub slot_colors: bool,
    /// Free-text notes attached to presets (song, capo, cues).
    pub preset_notes: bool,
    /// Multiple named setlists.
    pub setlists: bool,
    /// Instant A/B comparison buffer.
    pub ab_compare: bool,
    /// Per-preset undo / redo history.
    pub undo_redo: bool,
    /// Bulk-import all stored presets (and names/settings) from the hardware device into OpenRig.
    pub pull_all_from_device: bool,
}

/// How the signal chain can be mutated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChainTopology {
    /// Fixed block slots in a fixed order.
    #[default]
    Fixed,
    /// Fixed set of blocks that can be dragged/reordered (and moved across lanes if split is on).
    Reorderable,
    /// Arbitrary blocks can be added, removed, and reordered.
    FreeForm {
        max_blocks: Option<usize>,
    },
}

impl ChainTopology {
    pub fn can_reorder(self) -> bool {
        !matches!(self, Self::Fixed)
    }

    pub fn can_add_remove(self) -> bool {
        matches!(self, Self::FreeForm { .. })
    }
}

/// Signal chain & block editing capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChainCaps {
    pub topology: ChainTopology,
    /// Two-path parallel routing (PRE / Path A / Path B / POST with Split & Merge).
    pub parallel_split: bool,
    /// Switching a block's effect category or sub-model.
    pub change_block_type: bool,
    /// Each type remembers its own settings per preset (with red `*` on unsaved types).
    pub per_type_settings: bool,
    /// Copy and paste a block's type and settings across blocks/presets.
    pub block_copy_paste: bool,
    /// Live or estimated DSP CPU % meter in the top bar.
    pub cpu_budget: bool,
}

/// Capture / IR / online library asset capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetCaps {
    pub nam_load: bool,
    pub ir_load: bool,
    /// TONE3000 cloud browser & direct download-to-block integration.
    pub tone3000: bool,
}

/// Looper feature flags when a device exposes a looper.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LooperCaps {
    pub tracks: u8,
    pub reverse: bool,
    pub half_speed: bool,
    pub undo: bool,
    pub cycle_sync: bool,
}

/// Live performance, metering, and timing capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveCaps {
    pub tuner: bool,
    pub tuner_mute: bool,
    /// Live IN / OUT peak meters on flow tiles.
    pub io_meters: bool,
    /// Per-block gain-reduction / level meters (e.g. compressor, gate).
    pub block_meters: bool,
    /// Real-time 64-band FFT spectrum behind EQ curves and graphic faders.
    pub live_eq_spectrum: bool,
    /// Full-screen Stage View for live performance.
    pub stage_view: bool,
    /// Tap tempo button and BPM control.
    pub tap_tempo: bool,
    /// Per-block rhythmic division sync (1/4, 1/8d, 1/8, 1/8t, 1/2).
    pub tempo_sync: bool,
    /// Present only if the device has a looper.
    pub looper: Option<LooperCaps>,
}

/// Hardware-stored MIDI mapping capabilities (for pedals that act as USB-MIDI host standalone).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnDeviceMidiCaps {
    pub max_entries: u16,
    pub tap_hold: bool,
    pub mmc: bool,
    pub multi_action: bool,
    pub block_type_action: bool,
}

/// Keyboard, MIDI, and footswitch control capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlCaps {
    /// Computer keyboard shortcuts & key learning.
    pub host_keys: bool,
    /// Host-side external MIDI controllers (`openrig-midi`).
    pub host_midi: bool,
    /// Learned MIDI mappings persisted onto the device itself.
    pub on_device_midi_map: Option<OnDeviceMidiCaps>,
    /// Outbound MIDI SysEx/CC templates for controller displays and LEDs.
    pub controller_displays: bool,
    /// Hardware footswitch / LED mode configuration bar.
    pub footswitch_config: bool,
}

/// Audio interface and output-routing capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioIoCaps {
    /// Local PC audio engine (`openrig-audio`: Start/Stop Audio + device picker).
    pub host_audio_engine: bool,
    /// Independent USB-to-computer and Headphones/line-out routing (Global or Per-preset).
    pub output_routing: bool,
    /// Switchable USB audio format (e.g. 24-bit UAC2 High-Speed vs 16-bit UAC1).
    pub usb_audio_format: bool,
    /// PC dual-rig mirror and USB re-amp monitor panel.
    pub pc_mirror_reamp: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_capabilities_hide_everything() {
        let caps = Capabilities::default();
        assert!(!caps.presets.slots.is_available());
        assert!(!caps.chain.topology.can_reorder());
        assert!(!caps.chain.topology.can_add_remove());
        assert!(!caps.chain.per_type_settings);
        assert!(!caps.live.tuner);
        assert!(!caps.live.live_eq_spectrum);
        assert!(caps.live.looper.is_none());
        assert!(caps.control.on_device_midi_map.is_none());
        assert!(!caps.audio.host_audio_engine);
    }

    #[test]
    fn capabilities_round_trip_json() {
        let mut caps = Capabilities::default();
        caps.presets.slots = PresetSlots::Fixed { count: 16, banks: None };
        caps.chain.topology = ChainTopology::Reorderable;
        caps.live.looper = Some(LooperCaps {
            tracks: 3,
            reverse: true,
            half_speed: true,
            undo: true,
            cycle_sync: true,
        });
        let json = serde_json::to_string(&caps).unwrap();
        let back: Capabilities = serde_json::from_str(&json).unwrap();
        assert_eq!(caps, back);
    }
}
