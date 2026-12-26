//! What a pedal app hands the shared rig screen each frame: a description of its signal chain.
//!
//! The app builds a [`FlowView`] from its own state (cheap, plain data), the shared views draw it,
//! and user actions come back as [`RigEvent`]s that the app maps onto its own device commands.
//! Nothing here knows about any particular pedal.

use eframe::egui::Color32;

/// A block's identity, chosen by the app (e.g. its block or slot index).
pub type BlockId = usize;

/// A lane of a parallel layout, chosen by the app (e.g. ToneX `LANE_PRE`, or a POD section).
pub type LaneId = u8;

/// Anything on the signal-flow row that can be selected and has an inspector card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeId {
    Input,
    Output,
    /// The A/B split point of a parallel layout.
    Split,
    /// The A/B merge (mixer) of a parallel layout.
    Merge,
    Block(BlockId),
}

/// One effect / amp / cab tile.
#[derive(Debug, Clone)]
pub struct BlockTile {
    pub id: BlockId,
    /// Lane in a parallel layout; ignored by the serial layout.
    pub lane: LaneId,
    /// Small upper-case caption, e.g. "DRIVE" or "AMP A".
    pub category: String,
    /// Model or capture name.
    pub name: String,
    pub color: Color32,
    /// The block's own on/off switch.
    pub enabled: bool,
    /// Actually sounding (enabled, not globally bypassed, has a model/capture).
    pub lit: bool,
    /// Show the power dot (empty slots have none).
    pub toggleable: bool,
    /// Can be dragged to reorder / move between lanes.
    pub draggable: bool,
    /// Optional live post-block output peak (linear 0..1) drawn as the same inline VU meter as
    /// IN / OUT whenever the block is active (`enabled`). `None` hides the meter.
    pub peak: Option<f32>,
    /// Hover text for the tile.
    pub hover: String,
}

/// The IN or OUT tile (with a live level meter).
#[derive(Debug, Clone)]
pub struct IoTile {
    /// "INPUT" / "OUTPUT".
    pub tag: String,
    /// e.g. "Guitar In", "Out · Stereo".
    pub title: String,
    /// Small right-aligned value, e.g. "-6.1 dB" or "50%".
    pub badge: String,
    pub color: Color32,
    pub fill: Color32,
    /// Linear peak 0..1 for the meter.
    pub peak: f32,
    /// Meter colours only when audio is actually flowing.
    pub active: bool,
    pub hover: String,
}

/// The SPLIT or MERGE node of a parallel layout.
#[derive(Debug, Clone)]
pub struct NodeTile {
    /// Two short lines, e.g. "SPLIT A/B\nY-Split".
    pub label: String,
    pub color: Color32,
    pub fill: Color32,
    pub hover: String,
}

/// Which part of a parallel layout a lane is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneRole {
    /// Shared, before the split: starts with IN, ends with SPLIT.
    Pre,
    PathA,
    PathB,
    /// Shared, after the merge: starts with MERGE, ends with OUT.
    Post,
}

#[derive(Debug, Clone)]
pub struct LaneSpec {
    pub id: LaneId,
    pub role: LaneRole,
    /// Two short lines, e.g. "PATH A\n(Top)".
    pub tag: String,
    pub color: Color32,
    pub bg: Color32,
    /// Shown when the lane holds no blocks.
    pub empty_hint: String,
}

impl LaneSpec {
    /// The standard four lanes, in the standard colours, so every OpenRig app looks the same.
    pub fn standard(pre: LaneId, a: LaneId, b: LaneId, post: LaneId) -> Vec<LaneSpec> {
        vec![
            LaneSpec {
                id: pre,
                role: LaneRole::Pre,
                tag: "PRE\n(Shared)".into(),
                color: Color32::from_rgb(130, 180, 210),
                bg: Color32::from_rgb(22, 24, 30),
                empty_hint: "(Empty — Split starts at IN · drop block here)".into(),
            },
            LaneSpec {
                id: a,
                role: LaneRole::PathA,
                tag: "PATH A\n(Top)".into(),
                color: Color32::from_rgb(75, 200, 220),
                bg: Color32::from_rgb(24, 30, 38),
                empty_hint: "(Clean Thru · drop blocks onto Path A)".into(),
            },
            LaneSpec {
                id: b,
                role: LaneRole::PathB,
                tag: "PATH B\n(Bottom)".into(),
                color: Color32::from_rgb(225, 130, 210),
                bg: Color32::from_rgb(32, 26, 36),
                empty_hint: "(Clean Thru · drop blocks onto Path B)".into(),
            },
            LaneSpec {
                id: post,
                role: LaneRole::Post,
                tag: "POST\n(Shared)".into(),
                color: Color32::from_rgb(100, 210, 145),
                bg: Color32::from_rgb(22, 26, 26),
                empty_hint: "(Empty — Merge goes straight to OUT · drop here)".into(),
            },
        ]
    }
}

/// How the chain is drawn.
#[derive(Debug, Clone)]
pub enum FlowLayout {
    /// One wrapping row: IN → blocks → OUT.
    Serial,
    /// PRE / PATH A / PATH B / POST lanes with SPLIT and MERGE nodes.
    Parallel {
        lanes: Vec<LaneSpec>,
        split: NodeTile,
        merge: NodeTile,
    },
}

/// Which inspector cards the stack shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum InspectorFilter {
    #[default]
    All,
    ActiveOnly,
    SelectedOnly,
}

/// Everything the shared rig screen needs to draw the signal flow and order the inspector stack.
#[derive(Debug, Clone)]
pub struct FlowView {
    /// Unique per app, keeps egui ids apart.
    pub id_salt: &'static str,
    pub input: IoTile,
    pub output: IoTile,
    /// Blocks in signal order (within each lane for parallel layouts).
    pub blocks: Vec<BlockTile>,
    pub layout: FlowLayout,
    pub selected: Option<NodeId>,
}

impl FlowView {
    pub fn block(&self, id: BlockId) -> Option<&BlockTile> {
        self.blocks.iter().find(|b| b.id == id)
    }

    /// True when `b` is shown with "Active Only": it's on, or it's `keep`, the selected block that
    /// was on while Active Only showed it ([`FlowView::active_only_keep`]): turned off while you
    /// edit it, it stays until you pick another. A block that was already off when Active Only
    /// came on is hidden even when it's selected (#60).
    pub fn is_active(&self, b: &BlockTile, keep: Option<BlockId>) -> bool {
        b.enabled || keep == Some(b.id)
    }

    /// Which off block "Active Only" keeps on screen, given the one it kept last frame (`prev`):
    /// the selected block if it's on (remembered for when it's turned off), or if it was kept
    /// before; nothing otherwise.
    pub fn active_only_keep(&self, prev: Option<BlockId>) -> Option<BlockId> {
        let NodeId::Block(id) = self.selected? else {
            return None;
        };
        let b = self.block(id)?;
        (b.enabled || prev == Some(id)).then_some(id)
    }

    /// The same chain with only its active blocks ([`FlowView::is_active`]), and how many it hid.
    /// IN, OUT, SPLIT, MERGE and the lanes always stay.
    pub fn active_only(&self, keep: Option<BlockId>) -> (FlowView, usize) {
        let mut v = self.clone();
        v.blocks.retain(|b| self.is_active(b, keep));
        let hidden = self.blocks.len() - v.blocks.len();
        (v, hidden)
    }

    pub fn lane_blocks(&self, lane: LaneId) -> impl Iterator<Item = &BlockTile> {
        self.blocks.iter().filter(move |b| b.lane == lane)
    }

    /// Every node in the order the signal passes it (= inspector stack order).
    pub fn signal_order(&self) -> Vec<NodeId> {
        let mut order = vec![NodeId::Input];
        match &self.layout {
            FlowLayout::Serial => order.extend(self.blocks.iter().map(|b| NodeId::Block(b.id))),
            FlowLayout::Parallel { lanes, .. } => {
                for role in [
                    LaneRole::Pre,
                    LaneRole::PathA,
                    LaneRole::PathB,
                    LaneRole::Post,
                ] {
                    if role == LaneRole::PathA {
                        order.push(NodeId::Split);
                    }
                    if role == LaneRole::Post {
                        order.push(NodeId::Merge);
                    }
                    for lane in lanes.iter().filter(|l| l.role == role) {
                        order.extend(self.lane_blocks(lane.id).map(|b| NodeId::Block(b.id)));
                    }
                }
            }
        }
        order.push(NodeId::Output);
        order
    }
}

/// What the user did on the shared rig screen. The app maps each onto its own device commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RigEvent {
    Select(NodeId),
    /// The power dot of a block was clicked.
    Toggle(BlockId),
    /// `block` was dropped onto `target`: put it at `target`'s place (same lane as `target`).
    MoveOnto {
        block: BlockId,
        target: BlockId,
    },
    /// `block` was dropped onto a lane's background (parallel layout): append it to that lane.
    MoveToLane {
        block: BlockId,
        lane: LaneId,
    },
    /// Copy the block's type and settings to the app's clipboard.
    Copy(BlockId),
    /// Paste the clipboard (type and settings) onto the block.
    Paste(BlockId),
    /// Switch the block to another type (an id from [`BlockActions::types`]).
    ChangeType {
        block: BlockId,
        type_id: u32,
    },
}

/// What a block's right-click menu offers, as the app decides for its device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockActions {
    /// Name used in "Copy <name>"; `None` hides Copy (e.g. an empty slot).
    pub copy_name: Option<String>,
    /// What the clipboard holds, when it can be pasted onto this block.
    pub paste: Option<String>,
    /// Types this block can switch to; empty hides "Change Effect Type".
    pub types: Vec<BlockType>,
}

/// Adding and removing blocks, for apps whose chain is free-form (a PC rig) rather than a fixed
/// set of slots. Asked separately from [`BlockActions`] so the pedal apps need no change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChainActions {
    /// Types that can be inserted after this block; empty hides "Insert After".
    pub insert: Vec<BlockType>,
    /// What the clipboard holds, when it can be inserted as a new block after this one.
    pub paste_after: Option<String>,
    pub duplicate: bool,
    pub remove: bool,
}

/// What the user picked from [`ChainActions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainEvent {
    InsertAfter { block: BlockId, type_id: u32 },
    PasteAfter(BlockId),
    Duplicate(BlockId),
    Remove(BlockId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockType {
    pub id: u32,
    pub label: String,
    pub current: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io() -> IoTile {
        IoTile {
            tag: String::new(),
            title: String::new(),
            badge: String::new(),
            color: Color32::WHITE,
            fill: Color32::BLACK,
            peak: 0.0,
            active: false,
            hover: String::new(),
        }
    }

    fn blk(id: BlockId, lane: LaneId) -> BlockTile {
        BlockTile {
            id,
            lane,
            category: String::new(),
            name: String::new(),
            color: Color32::WHITE,
            enabled: true,
            lit: true,
            toggleable: true,
            draggable: true,
            peak: None,
            hover: String::new(),
        }
    }

    fn node() -> NodeTile {
        NodeTile {
            label: String::new(),
            color: Color32::WHITE,
            fill: Color32::BLACK,
            hover: String::new(),
        }
    }

    #[test]
    fn serial_order_is_in_blocks_out() {
        let v = FlowView {
            id_salt: "t",
            input: io(),
            output: io(),
            blocks: vec![blk(3, 0), blk(1, 0)],
            layout: FlowLayout::Serial,
            selected: None,
        };
        assert_eq!(
            v.signal_order(),
            vec![
                NodeId::Input,
                NodeId::Block(3),
                NodeId::Block(1),
                NodeId::Output
            ]
        );
    }

    #[test]
    fn parallel_order_puts_split_and_merge_between_lanes() {
        let lanes = LaneSpec::standard(10, 11, 12, 13);
        let v = FlowView {
            id_salt: "t",
            input: io(),
            output: io(),
            // Signal order within each lane; lanes may be interleaved in the list.
            blocks: vec![blk(1, 13), blk(2, 10), blk(3, 12), blk(4, 11), blk(5, 10)],
            layout: FlowLayout::Parallel {
                lanes,
                split: node(),
                merge: node(),
            },
            selected: None,
        };
        use NodeId::*;
        assert_eq!(
            v.signal_order(),
            vec![
                Input,
                Block(2),
                Block(5),
                Split,
                Block(4),
                Block(3),
                Merge,
                Block(1),
                Output
            ]
        );
    }

    /// Renders the flow and the inspector stack headlessly for both layouts: no panics, every
    /// tile drawn (decorated) once per frame, every visible card drawn in signal order.
    #[test]
    fn renders_headless() {
        use crate::rig::{show_inspector_stack, show_signal_flow, FlowHost, InspectorHost};
        use eframe::egui;

        #[derive(Default)]
        struct Host {
            decorated: std::cell::RefCell<Vec<NodeId>>,
            cards: Vec<NodeId>,
        }
        impl Host {
            fn saw(&self, node: NodeId) {
                let mut d = self.decorated.borrow_mut();
                if !d.contains(&node) {
                    d.push(node);
                }
            }
        }
        impl FlowHost for Host {
            fn event(&mut self, _ev: RigEvent) {}
            fn decorate(&mut self, node: NodeId, _resp: &egui::Response) {
                self.saw(node);
            }
            // Block tiles ask how they are mapped (menu + badges) every frame.
            fn mapping(
                &self,
                _ctx: &egui::Context,
                node: NodeId,
            ) -> Option<crate::mapping::MappingInfo> {
                self.saw(node);
                Some(crate::mapping::MappingInfo {
                    key: Some("1".into()),
                    midi: Some("CC 20".into()),
                    ..Default::default()
                })
            }
        }
        impl InspectorHost for Host {
            fn card(&mut self, ui: &mut egui::Ui, node: NodeId) -> egui::Response {
                self.cards.push(node);
                ui.label(format!("{node:?}"))
            }
        }

        let serial = FlowView {
            id_salt: "t",
            input: io(),
            output: io(),
            blocks: vec![blk(3, 0), blk(1, 0)],
            layout: FlowLayout::Serial,
            selected: Some(NodeId::Block(1)),
        };
        let parallel = FlowView {
            id_salt: "t",
            input: io(),
            output: io(),
            blocks: vec![blk(2, 10), blk(4, 11), blk(1, 13)],
            layout: FlowLayout::Parallel {
                lanes: LaneSpec::standard(10, 11, 12, 13),
                split: node(),
                merge: node(),
            },
            selected: Some(NodeId::Split),
        };
        for view in [serial, parallel] {
            let ctx = egui::Context::default();
            let mut host = Host::default();
            let mut scroll = true;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_signal_flow(ui, &view, &mut host);
                        show_inspector_stack(
                            ui,
                            &view,
                            InspectorFilter::All,
                            &mut scroll,
                            &mut host,
                        );
                    });
                },
            );
            let mut want = view.signal_order();
            assert_eq!(host.cards, want, "inspector cards in signal order");
            want.retain(|n| {
                matches!(n, NodeId::Block(_) | NodeId::Input | NodeId::Output)
                    || matches!(view.layout, FlowLayout::Parallel { .. })
            });
            for n in &want {
                assert!(host.decorated.borrow().contains(n), "{n:?} tile not drawn");
            }
            assert!(!scroll, "selected card scrolled into view");
        }
    }

    #[test]
    fn active_only_draws_the_blocks_that_are_on_and_the_selected_one() {
        use crate::rig::{show_signal_flow, FlowHost};
        use eframe::egui;
        struct Host(std::cell::RefCell<Vec<BlockId>>);
        impl FlowHost for Host {
            fn event(&mut self, _ev: RigEvent) {}
            fn mapping(
                &self,
                _ctx: &egui::Context,
                node: NodeId,
            ) -> Option<crate::mapping::MappingInfo> {
                if let NodeId::Block(id) = node {
                    if !self.0.borrow().contains(&id) {
                        self.0.borrow_mut().push(id);
                    }
                }
                None
            }
        }
        let off = |id| BlockTile {
            enabled: false,
            lit: false,
            ..blk(id, 0)
        };
        let view = FlowView {
            id_salt: "flow-filter",
            input: io(),
            output: io(),
            blocks: vec![blk(1, 0), off(2), off(3), blk(4, 0)],
            layout: FlowLayout::Serial,
            selected: Some(NodeId::Block(3)),
        };
        // #60: block 3 was already off when it was selected: Active Only hides it too.
        assert_eq!(view.active_only_keep(None), None);
        let (active, hidden) = view.active_only(None);
        assert_eq!(
            (
                active.blocks.iter().map(|b| b.id).collect::<Vec<_>>(),
                hidden
            ),
            (vec![1, 4], 2),
            "an off block goes, selected or not"
        );
        // Turned off while Active Only showed it (kept last frame): it stays until another is picked.
        assert_eq!(view.active_only_keep(Some(3)), Some(3));
        let (active, _) = view.active_only(Some(3));
        assert_eq!(
            active.blocks.iter().map(|b| b.id).collect::<Vec<_>>(),
            vec![1, 3, 4],
            "the block being edited stays"
        );
        let on_selected = FlowView {
            selected: Some(NodeId::Block(4)),
            ..view.clone()
        };
        assert_eq!(
            on_selected.active_only_keep(Some(3)),
            Some(4),
            "picking another block lets the old one go"
        );
        assert_eq!(
            FlowView {
                selected: Some(NodeId::Input),
                ..view.clone()
            }
            .active_only_keep(Some(3)),
            None
        );

        let drawn = |active_only: bool| {
            let ctx = egui::Context::default();
            crate::ui_prefs::set_flow_active_only(&ctx, view.id_salt, active_only);
            let mut host = Host(Default::default());
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| show_signal_flow(ui, &view, &mut host));
                },
            );
            host.0.into_inner()
        };
        assert_eq!(drawn(false), vec![1, 2, 3, 4]);
        assert_eq!(
            drawn(true),
            vec![1, 4],
            "#60: the selected block was already off"
        );
    }
}
