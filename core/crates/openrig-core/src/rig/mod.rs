//! The shared rig screen every OpenRig app uses, so all pedals look and work the same:
//! a toolbar, the signal flow (IN → blocks → OUT, or PRE / PATH A / PATH B / POST lanes) and the
//! inspector stack of cards below it.
//!
//! An app describes its chain as a [`FlowView`] every frame, draws it with
//! [`show_signal_flow_with`] and [`show_inspector_stack`] inside a [`FlowSplit`] (which shrinks the
//! tiles on short screens and gives the user a divider), and maps the [`RigEvent`]s it gets back onto
//! its own device commands. Only the card bodies and the toolbar contents are app-specific.

pub mod flow;
pub mod inspector;
pub mod model;
pub mod split;
pub mod toolbar;
pub mod unsaved;

pub use flow::{flow_header, flow_title_row, paint_inline_vu, show_signal_flow, show_signal_flow_with, small_arrow, DraggedRigBlock, FlowDensity, FlowHost, FlowMetrics};
pub use inspector::{card_frame, card_header, card_header_unsaved, clicked_inside, inline_label, inspector_view_bar, left_label, note, on_button, primary_slider, reset_on_double_click, secondary_pointer_active, show_inspector_stack, slider_change_is_primary, typable_f32, typable_u8, InspectorHost};
pub use split::FlowSplit;
pub use model::{BlockActions, BlockId, BlockTile, BlockType, FlowLayout, FlowView, InspectorFilter, IoTile, LaneId, LaneRole, LaneSpec, NodeId, NodeTile, RigEvent};
