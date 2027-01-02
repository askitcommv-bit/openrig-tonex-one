//! Firmware-adaptive binary capabilities for ToneX One.
//!
//! Every capability defaults to `false` / `None` in `openrig-device`. Anything unsupported by the
//! detected firmware version is left `false` / `None` so `RigApp` hides it cleanly without any
//! firmware version checks leaking into `openrig-core`.

use openrig_device::{
    AssetCaps, AudioIoCaps, Capabilities, ChainCaps, ChainTopology, ControlCaps, LiveCaps,
    LooperCaps, OnDeviceMidiCaps, PresetCaps, PresetSlots,
};
use pod_midi::tonex::{
    CLEAR_SLOT_FW, LOOP_MODES_FW, MIDI_MAP_V2_FW, MMC_MAP_FW, NUM_SLOTS, PEDAL_MIDI_MAP_MAX,
    PEDAL_MIDI_MAP_V2_MAX, SPECTRUM_FW, SYSEX_PARAMS_FW, TYPE_FW, USB_AUDIO_FW,
};
use pod_midi::tonex_out::OUT_MODES_FW;
use pod_midi::tonex_tempo::TEMPO_FW;

const LOOPER_FW: (u8, u8, u8) = (1, 3, 20);
const ON_DEVICE_MAP_FW: (u8, u8, u8) = (1, 2, 15);

#[inline]
pub fn fw_at_least(fw: Option<(u8, u8, u8)>, req: (u8, u8, u8)) -> bool {
    fw.is_some_and(|v| v >= req)
}

/// Build the live [`Capabilities`] advertised by a ToneX One running `fw` (`None` = SDP-only or
/// unprobed minimal fallback; pass `Some(tonex_sdp::BUNDLED_FW_VER)` for the latest bundled FW).
pub fn tonex_capabilities(fw: Option<(u8, u8, u8)>, sdp_only: bool) -> Capabilities {
    if sdp_only {
        // In SDP Loader mode only the Maintenance modal (RAM boot / loader status) is relevant.
        return Capabilities::default();
    }

    let has_sysex_v2 = fw_at_least(fw, SYSEX_PARAMS_FW);
    let has_looper = fw_at_least(fw, LOOPER_FW);
    let has_loop_modes = fw_at_least(fw, LOOP_MODES_FW);
    let has_on_device_map = fw_at_least(fw, ON_DEVICE_MAP_FW);

    Capabilities {
        presets: PresetCaps {
            slots: PresetSlots::Fixed {
                count: NUM_SLOTS as u16,
                banks: None,
            },
            rename: has_sysex_v2,
            save: true,
            reorder: true,
            clear_slot: fw_at_least(fw, CLEAR_SLOT_FW),
            slot_colors: true,
            preset_notes: true,
            setlists: true,
            ab_compare: true,
            undo_redo: true,
            pull_all_from_device: true,
        },
        chain: ChainCaps {
            topology: ChainTopology::Reorderable,
            parallel_split: true,
            change_block_type: true,
            per_type_settings: fw_at_least(fw, TYPE_FW),
            block_copy_paste: true,
            cpu_budget: true,
        },
        assets: AssetCaps {
            nam_load: true,
            ir_load: true,
            tone3000: true,
        },
        live: LiveCaps {
            tuner: true,
            tuner_mute: true,
            io_meters: true,
            block_meters: true,
            live_eq_spectrum: fw_at_least(fw, SPECTRUM_FW),
            stage_view: true,
            tap_tempo: true,
            tempo_sync: fw_at_least(fw, TEMPO_FW),
            looper: has_looper.then_some(LooperCaps {
                tracks: 3,
                reverse: has_loop_modes,
                half_speed: has_loop_modes,
                undo: false,
                cycle_sync: true,
            }),
        },
        control: ControlCaps {
            host_keys: true,
            host_midi: true,
            on_device_midi_map: has_on_device_map.then_some(OnDeviceMidiCaps {
                max_entries: if fw_at_least(fw, MIDI_MAP_V2_FW) {
                    PEDAL_MIDI_MAP_V2_MAX as u16
                } else {
                    PEDAL_MIDI_MAP_MAX as u16
                },
                tap_hold: true,
                mmc: fw_at_least(fw, MMC_MAP_FW),
                multi_action: has_sysex_v2,
                block_type_action: fw_at_least(fw, TYPE_FW),
            }),
            controller_displays: true,
            footswitch_config: true,
        },
        audio: AudioIoCaps {
            host_audio_engine: false,
            output_routing: fw_at_least(fw, OUT_MODES_FW),
            usb_audio_format: fw_at_least(fw, USB_AUDIO_FW),
            pc_mirror_reamp: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_fw_enables_modern_capabilities() {
        let caps = tonex_capabilities(Some(tonex_sdp::BUNDLED_FW_VER), false);
        assert!(caps.presets.rename);
        assert!(caps.presets.clear_slot);
        assert!(caps.chain.per_type_settings);
        assert!(caps.live.live_eq_spectrum);
        assert!(caps.live.tempo_sync);
        assert!(caps.live.looper.is_some());
        assert!(caps.audio.output_routing);
        assert!(caps.audio.usb_audio_format);
        assert!(!caps.audio.host_audio_engine);
    }

    #[test]
    fn older_fw_automatically_hides_newer_features() {
        let caps = tonex_capabilities(Some((1, 3, 50)), false);
        assert!(caps.presets.clear_slot);
        assert!(!caps.audio.output_routing);
        assert!(!caps.live.tempo_sync);
        assert!(!caps.audio.usb_audio_format);
        assert!(!caps.live.live_eq_spectrum);
        assert!(!caps.chain.per_type_settings);
    }

    #[test]
    fn sdp_loader_mode_hides_rig_controls() {
        let caps = tonex_capabilities(None, true);
        assert_eq!(caps, Capabilities::default());
    }
}
