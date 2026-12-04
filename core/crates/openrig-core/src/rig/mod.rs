//! The shared rig screen every OpenRig app uses, so all pedals look and work the same:
//! a toolbar, the signal flow (IN → blocks → OUT, or PRE / PATH A / PATH B / POST lanes) and the
//! inspector stack of cards below it.
//!
//! An app describes its chain as a [`FlowView`] every frame, draws it with
//! [`show_signal_flow`] and [`show_inspector_stack`], and maps the [`RigEvent`]s it gets back onto
//! its own device commands. Only the card bodies and the toolbar contents are app-specific.

pub mod flow;
pub mod inspector;
pub mod model;
pub mod toolbar;

pub use flow::{flow_header, flow_title_row, paint_inline_vu, show_signal_flow, small_arrow, DraggedRigBlock, FlowHost};
pub use inspector::{card_frame, card_header, clicked_inside, inline_label, inspector_view_bar, left_label, note, on_button, show_inspector_stack, typable_f32, typable_u8, InspectorHost};
pub use model::{BlockActions, BlockId, BlockTile, BlockType, FlowLayout, FlowView, InspectorFilter, IoTile, LaneId, LaneRole, LaneSpec, NodeId, NodeTile, RigEvent};
