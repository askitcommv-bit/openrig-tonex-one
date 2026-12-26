//! Maps `openrig_device::RigState` + `Capabilities` onto `openrig_core::rig::FlowView` and turns
//! `RigEvent`s into `DeviceCommand`s.

use eframe::egui::Color32;
use openrig_device::{
    BlockState, Capabilities, DeviceCommand, Lane, MeterFrame, ModelRef, RigState,
};

use crate::mapping::{MappingAction, MappingInfo};
use crate::rig::{
    BlockActions, BlockTile, ChainActions, ChainEvent, FlowHost, FlowLayout, FlowView, IoTile,
    LaneId, LaneSpec, NodeId, NodeTile, RigEvent,
};
use crate::theme;

use super::controls::{UnifiedControls, UnifiedTarget};

pub const LANE_PRE: LaneId = 0;
pub const LANE_A: LaneId = 1;
pub const LANE_B: LaneId = 2;
pub const LANE_POST: LaneId = 3;

pub fn lane_to_id(l: Lane) -> LaneId {
    match l {
        Lane::Pre => LANE_PRE,
        Lane::A => LANE_A,
        Lane::B => LANE_B,
        Lane::Post => LANE_POST,
    }
}

pub fn id_to_lane(id: LaneId) -> Lane {
    match id {
        LANE_A => Lane::A,
        LANE_B => Lane::B,
        LANE_POST => Lane::Post,
        _ => Lane::Pre,
    }
}

pub fn block_color(category: &str) -> Color32 {
    match category.to_ascii_uppercase().as_str() {
        "GATE" => Color32::from_rgb(130, 175, 195),
        "COMP" => Color32::from_rgb(80, 195, 200),
        "DRIVE" | "BOOST / FUZZ" => Color32::from_rgb(235, 145, 70),
        "AMP" | "NAM" => Color32::from_rgb(235, 100, 95),
        "CAB" => Color32::from_rgb(195, 130, 85),
        "EQ" => Color32::from_rgb(110, 205, 135),
        "MOD" | "MOD 2" => Color32::from_rgb(110, 165, 240),
        "DELAY" => Color32::from_rgb(160, 135, 240),
        "REVERB" => Color32::from_rgb(210, 125, 220),
        "PITCH" | "FILTER" => Color32::from_rgb(225, 195, 85),
        _ => theme::CYAN,
    }
}

pub fn block_display_name(b: &BlockState) -> String {
    if let Some(asset) = &b.asset {
        if !asset.name.is_empty() {
            return asset.name.clone();
        }
    }
    match &b.model {
        ModelRef::Fx { id } => {
            #[cfg(feature = "fx")]
            if let Some(spec) = openrig_fx::catalog::model(id) {
                if !spec.short.is_empty() {
                    return spec.short.to_string();
                }
            }
            id.split('.').nth(1).unwrap_or(id).replace('_', " ")
        }
        ModelRef::Generic { name, .. } => name.clone(),
    }
}

/// Build the shared [`FlowView`] from a device-neutral [`RigState`].
pub fn build_flow_view(
    state: &RigState,
    caps: &Capabilities,
    meters: &MeterFrame,
    selected: Option<NodeId>,
) -> FlowView {
    let can_reorder = caps.chain.topology.can_reorder();
    let show_meters = caps.live.io_meters;
    let active_audio = state
        .io
        .audio_engine
        .as_ref()
        .map(|a| a.running)
        .unwrap_or_else(|| state.connection.is_connected());

    let blocks = state
        .chain
        .blocks
        .iter()
        .map(|b| BlockTile {
            id: b.id as usize,
            lane: lane_to_id(b.lane),
            category: b.category_label.clone(),
            name: block_display_name(b),
            color: block_color(&b.category_label),
            enabled: b.on,
            lit: b.on && !state.bypass,
            toggleable: b.toggleable,
            draggable: b.draggable && can_reorder,
            peak: None,
            hover: if can_reorder {
                "Click to edit - Drag onto another block to reorder - Click dot for on/off".into()
            } else {
                "Click to edit - Click dot for on/off".into()
            },
        })
        .collect();

    let in_peak = if show_meters {
        meters.input_peak[0].max(meters.input_peak[1])
    } else {
        0.0
    };
    let out_peak = if show_meters {
        meters.output_peak[0].max(meters.output_peak[1])
    } else {
        0.0
    };

    let input_badge = state
        .globals
        .first()
        .map(|g| match &g.spec.unit {
            openrig_device::ParamUnit::Db => format!("{:+.1} dB", g.value),
            openrig_device::ParamUnit::Percent => format!("{:.0}%", g.value),
            _ => format!("{:.0}", g.value),
        })
        .unwrap_or_else(|| "+0.0 dB".into());

    let input = IoTile {
        tag: "INPUT".into(),
        title: "Guitar In".into(),
        badge: input_badge,
        color: Color32::from_rgb(75, 200, 220),
        fill: Color32::from_rgb(26, 32, 40),
        peak: in_peak,
        active: show_meters && active_audio,
        hover: "Click for input settings".into(),
    };

    let output = IoTile {
        tag: "OUTPUT".into(),
        title: "Out - Stereo".into(),
        badge: if state.bypass {
            "Bypass".into()
        } else {
            "Active".into()
        },
        color: Color32::from_rgb(75, 215, 130),
        fill: Color32::from_rgb(24, 34, 30),
        peak: out_peak,
        active: show_meters && active_audio,
        hover: "Click for output and audio settings".into(),
    };

    let split_on =
        caps.chain.parallel_split && state.chain.split.as_ref().is_some_and(|s| s.enabled);

    let layout = if split_on {
        let mode_lbl = if state.chain.split.as_ref().is_some_and(|s| s.crossover) {
            "SPLIT A/B\nCrossover"
        } else {
            "SPLIT A/B\nY-Split"
        };
        FlowLayout::Parallel {
            lanes: LaneSpec::standard(LANE_PRE, LANE_A, LANE_B, LANE_POST),
            split: NodeTile {
                label: mode_lbl.into(),
                color: Color32::from_rgb(75, 200, 220),
                fill: Color32::from_rgb(24, 32, 40),
                hover: "Click to edit parallel split".into(),
            },
            merge: NodeTile {
                label: "MERGE\nMix A+B".into(),
                color: Color32::from_rgb(100, 210, 145),
                fill: Color32::from_rgb(24, 34, 30),
                hover: "Click to edit parallel merge".into(),
            },
        }
    } else {
        FlowLayout::Serial
    };

    FlowView {
        id_salt: "openrig_unified_flow",
        input,
        output,
        blocks,
        layout,
        selected,
    }
}

/// [`FlowHost`] driven from [`RigState`] dirty tracking and [`UnifiedControls`] MIDI/Key mappings.
pub struct UnifiedFlowHost<'a> {
    pub state: &'a RigState,
    pub caps: &'a Capabilities,
    pub controls: &'a UnifiedControls,
    pub clipboard_label: Option<&'a str>,
    pub rig_events: Vec<RigEvent>,
    pub chain_events: Vec<ChainEvent>,
    pub mapping_picks: Vec<(UnifiedTarget, String, MappingAction)>,
}

impl FlowHost for UnifiedFlowHost<'_> {
    fn event(&mut self, ev: RigEvent) {
        self.rig_events.push(ev);
    }

    fn chain_event(&mut self, ev: ChainEvent) {
        self.chain_events.push(ev);
    }

    fn mapping(&self, _ctx: &eframe::egui::Context, node: NodeId) -> Option<MappingInfo> {
        let NodeId::Block(id) = node else {
            return None;
        };
        let b = self
            .state
            .chain
            .blocks
            .iter()
            .find(|b| b.id as usize == id)?;
        if !b.toggleable {
            return None;
        }
        Some(
            self.controls
                .mapping_info(&UnifiedTarget::ToggleBlock(b.id)),
        )
    }

    fn mapping_action(&mut self, node: NodeId, action: MappingAction) {
        if let NodeId::Block(id) = node {
            let target = UnifiedTarget::ToggleBlock(id as u32);
            let label = target.label(Some(self.state));
            self.mapping_picks.push((target, label, action));
        }
    }

    fn unsaved(&self, _ctx: &eframe::egui::Context, node: NodeId) -> Vec<String> {
        match node {
            NodeId::Block(id) => {
                let Some(b) = self.state.chain.blocks.iter().find(|b| b.id as usize == id) else {
                    return Vec::new();
                };
                if !b.is_dirty() {
                    return Vec::new();
                }
                let mut labels = Vec::new();
                if b.on != b.saved_on {
                    labels.push("On/Off".into());
                }
                for p in &b.params {
                    if p.is_dirty() {
                        labels.push(p.spec.label.clone());
                    }
                }
                if !b.unsaved_types.is_empty() {
                    labels.push("Other types".into());
                }
                labels
            }
            _ => Vec::new(),
        }
    }

    fn block_actions(&self, block: usize) -> BlockActions {
        if !self.caps.chain.block_copy_paste {
            return BlockActions::default();
        }
        let b = self
            .state
            .chain
            .blocks
            .iter()
            .find(|b| b.id as usize == block);
        let copy_name = b.and_then(|blk| blk.fx_block.as_ref().map(|_| blk.category_label.clone()));
        let paste = b
            .filter(|blk| blk.fx_block.is_some())
            .and_then(|_| self.clipboard_label.map(|s| s.to_string()));
        BlockActions {
            copy_name,
            paste,
            types: Vec::new(),
        }
    }

    fn chain_actions(&self, _block: usize) -> ChainActions {
        ChainActions {
            insert: Vec::new(),
            paste_after: None,
            duplicate: false,
            remove: self.caps.chain.topology.can_add_remove(),
        }
    }
}

/// Convert a [`RigEvent`] into a [`DeviceCommand`] (and/or local selection update).
pub fn map_rig_event(
    ev: RigEvent,
    state: &RigState,
    selected: &mut Option<NodeId>,
) -> Option<DeviceCommand> {
    match ev {
        RigEvent::Select(node) => {
            *selected = Some(node);
            None
        }
        RigEvent::Toggle(id) => {
            let cur_on = state
                .chain
                .blocks
                .iter()
                .find(|b| b.id as usize == id)
                .map(|b| b.on)
                .unwrap_or(false);
            Some(DeviceCommand::SetBlockOn {
                block: id as u32,
                on: !cur_on,
            })
        }
        RigEvent::MoveOnto { block, target } => {
            let (lane, index) = state
                .chain
                .blocks
                .iter()
                .enumerate()
                .find(|(_, b)| b.id as usize == target)
                .map(|(i, b)| (b.lane, i))?;
            Some(DeviceCommand::MoveBlock {
                block: block as u32,
                lane,
                index,
            })
        }
        RigEvent::MoveToLane { block, lane } => Some(DeviceCommand::MoveBlock {
            block: block as u32,
            lane: id_to_lane(lane),
            index: state.chain.blocks.len(),
        }),
        RigEvent::Copy(_) | RigEvent::Paste(_) | RigEvent::ChangeType { .. } => None,
    }
}
