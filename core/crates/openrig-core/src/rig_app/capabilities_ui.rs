//! Pure binary capability visibility mapping for [`super::RigApp`].
//!
//! Policy: anything `false` or `None` in `openrig_device::Capabilities` is completely hidden from
//! the UI rather than shown greyed out or disabled.

use openrig_device::Capabilities;

/// Exact set of UI controls visible for a live [`openrig_device::Session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleControls {
    pub presets_sidebar: bool,
    pub preset_save: bool,
    pub preset_rename: bool,
    pub preset_notes: bool,
    pub preset_clear_slot: bool,
    pub preset_colors: bool,
    pub preset_reorder: bool,
    pub setlists: bool,
    pub ab_compare: bool,
    pub undo_redo: bool,
    pub pull_all_from_device: bool,

    pub parallel_split: bool,
    pub reorder_blocks: bool,
    pub add_remove_blocks: bool,
    pub change_block_type: bool,
    pub per_type_settings: bool,
    pub block_copy_paste: bool,
    pub cpu_budget: bool,

    pub nam_load: bool,
    pub ir_load: bool,
    pub tone3000: bool,

    pub tuner: bool,
    pub io_meters: bool,
    pub live_eq_spectrum: bool,
    pub stage_view: bool,
    pub tap_tempo: bool,
    pub tempo_sync: bool,
    pub looper: bool,
    pub footswitch_config: bool,
    pub controller_displays: bool,

    pub host_audio_engine: bool,
    pub output_routing: bool,
    pub usb_audio_format: bool,
    pub maintenance: bool,
}

impl VisibleControls {
    pub fn from_caps(caps: &Capabilities, has_maintenance_jobs: bool) -> Self {
        Self {
            presets_sidebar: caps.presets.slots.is_available(),
            preset_save: caps.presets.save,
            preset_rename: caps.presets.rename,
            preset_notes: caps.presets.preset_notes,
            preset_clear_slot: caps.presets.clear_slot,
            preset_colors: caps.presets.slot_colors,
            preset_reorder: caps.presets.reorder,
            setlists: caps.presets.setlists,
            ab_compare: caps.presets.ab_compare,
            undo_redo: caps.presets.undo_redo,
            pull_all_from_device: caps.presets.pull_all_from_device,

            parallel_split: caps.chain.parallel_split,
            reorder_blocks: caps.chain.topology.can_reorder(),
            add_remove_blocks: caps.chain.topology.can_add_remove(),
            change_block_type: caps.chain.change_block_type,
            per_type_settings: caps.chain.per_type_settings,
            block_copy_paste: caps.chain.block_copy_paste,
            cpu_budget: caps.chain.cpu_budget,

            nam_load: caps.assets.nam_load,
            ir_load: caps.assets.ir_load,
            tone3000: caps.assets.tone3000,

            tuner: caps.live.tuner,
            io_meters: caps.live.io_meters,
            live_eq_spectrum: caps.live.live_eq_spectrum,
            stage_view: caps.live.stage_view,
            tap_tempo: caps.live.tap_tempo,
            tempo_sync: caps.live.tempo_sync,
            looper: caps.live.looper.is_some(),
            footswitch_config: caps.control.footswitch_config,
            controller_displays: caps.control.controller_displays,

            host_audio_engine: caps.audio.host_audio_engine,
            output_routing: caps.audio.output_routing,
            usb_audio_format: caps.audio.usb_audio_format,
            maintenance: has_maintenance_jobs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::{ChainTopology, LooperCaps, PresetSlots};

    #[test]
    fn default_caps_hide_every_optional_control() {
        let vis = VisibleControls::from_caps(&Capabilities::default(), false);
        assert!(!vis.presets_sidebar);
        assert!(!vis.preset_save);
        assert!(!vis.ab_compare);
        assert!(!vis.undo_redo);
        assert!(!vis.pull_all_from_device);
        assert!(!vis.parallel_split);
        assert!(!vis.reorder_blocks);
        assert!(!vis.add_remove_blocks);
        assert!(!vis.tuner);
        assert!(!vis.tap_tempo);
        assert!(!vis.tempo_sync);
        assert!(!vis.looper);
        assert!(!vis.host_audio_engine);
        assert!(!vis.output_routing);
        assert!(!vis.usb_audio_format);
        assert!(!vis.maintenance);
    }

    #[test]
    fn selective_caps_enable_only_declared_controls() {
        let mut caps = Capabilities::default();
        caps.presets.slots = PresetSlots::Fixed { count: 16, banks: None };
        caps.presets.save = true;
        caps.chain.topology = ChainTopology::Reorderable;
        caps.live.tuner = true;
        caps.live.looper = Some(LooperCaps {
            tracks: 3,
            reverse: true,
            half_speed: true,
            undo: false,
            cycle_sync: true,
        });

        let vis = VisibleControls::from_caps(&caps, true);
        assert!(vis.presets_sidebar);
        assert!(vis.preset_save);
        assert!(!vis.preset_rename);
        assert!(vis.reorder_blocks);
        assert!(!vis.add_remove_blocks);
        assert!(vis.tuner);
        assert!(vis.looper);
        assert!(!vis.host_audio_engine);
        assert!(vis.maintenance);
    }
}
