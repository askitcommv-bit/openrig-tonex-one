//! The shared rig screen every OpenRig app uses, so all pedals look and work the same:
//! a toolbar, the signal flow (IN → blocks → OUT, or PRE / PATH A / PATH B / POST lanes) and the
//! inspector stack of cards below it.
//!
//! An app describes its chain as a [`FlowView`] every frame, draws it with
//! [`show_signal_flow_with`] and [`show_inspector_stack`] inside a [`FlowSplit`] (which shrinks the
//! tiles on short screens and gives the user a divider), and maps the [`RigEvent`]s it gets back onto
//! its own device commands. Only the card bodies and the toolbar contents are app-specific.

pub mod dialogs;
pub mod flow;
pub mod inspector;
pub mod library;
pub mod model;
pub mod presets_menu;
pub mod split;
pub mod stepper;
pub mod toolbar;
pub mod unsaved;

pub use dialogs::{notes_dialog, Answer, ConfirmDialog, DuplicateDialog, DuplicateTo, SlotChoice, SlotDialog, SlotSearch};
pub use flow::{
    flow_blocks_choice, flow_header, flow_title_bar, flow_title_bar_with_scenes, flow_title_row,
    level_meter, paint_inline_vu, scene_tabs_bar, show_signal_flow, show_signal_flow_with,
    small_arrow, touch_drag_active, DraggedRigBlock, FlowDensity, FlowHost, FlowMetrics, SceneTab,
    SceneTabEvent, SceneTabHost,
};
pub use inspector::{
    card_frame, card_header, card_header_unsaved, clicked_inside, inline_label, inspector_view_bar,
    left_label, note, on_button, primary_slider, reset_on_double_click, secondary_pointer_active,
    show_inspector_stack, slider_change_is_primary, typable_f32, typable_f32_parse, typable_u8, typable_u8_parse,
    InspectorHost,
};
pub use library::{
    drag_ghost, preset_filter, preset_row, preset_row_with_notes, NameLimit, PresetRow, PresetRowResponse, RenameDraft,
    RenameOutcome,
};
pub use model::{
    BlockActions, BlockId, BlockTile, BlockType, ChainActions, ChainEvent, FlowLayout, FlowView,
    InspectorFilter, IoTile, LaneId, LaneRole, LaneSpec, NodeId, NodeTile, RigEvent,
};
pub use split::FlowSplit;
pub use stepper::with_block_stepper;
