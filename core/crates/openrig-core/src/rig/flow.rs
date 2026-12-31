//! The shared signal-flow row: IN → blocks → OUT as one wrapping row, or the PRE / PATH A /
//! PATH B / POST lanes of a parallel layout. Drawn from a [`FlowView`]; clicks, power dots and
//! drag-and-drop come back through a [`FlowHost`] as [`RigEvent`]s.

use super::model::{
    BlockActions, BlockId, BlockTile, ChainActions, ChainEvent, FlowLayout, FlowView,
    InspectorFilter, IoTile, LaneRole, LaneSpec, NodeId, NodeTile, RigEvent,
};
use crate::mapping::{mapping_menu_items, MappingAction, MappingInfo};
use crate::theme;
use crate::widgets::section;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// Tile width in the serial row (the same in both densities, so the row count never changes).
const CARD_W: f32 = 114.0;
/// Tile width inside parallel lanes.
const LANE_CARD_W: f32 = 110.0;
const IO_LANE_W: f32 = 108.0;
const ARROW_W: f32 = 16.0;
const BUS_PAD: f32 = 14.0;
const ARROW_COL: Color32 = Color32::from_rgb(120, 128, 146);
/// Side gutters of the PATH A / PATH B lanes, where the split and merge connectors run.
const PATH_GUTTER: f32 = 22.0;
/// Hold duration on touch screens before a chain tile arms for drag-reorder.
/// Immediate swipes scroll the parent `ScrollArea` naturally.
const TOUCH_HOLD_SECS: f64 = 0.32;
/// Extra stationary hold time after arming drag (~320 ms + 500 ms = 820 ms total) before opening
/// the block edit/context menu on touch screens, so pausing briefly after pickup never pops the
/// menu by accident (#41).
const TOUCH_MENU_GAP_SECS: f64 = 0.50;
/// Finger movement (in logical points) that cancels a pending hold so quick swipes scroll.
const TOUCH_MOVE_SLOP: f32 = 8.0;
/// Generous finger-jitter buffer (in logical points) once a block is picked up: slight natural
/// finger tremor within this radius still counts as holding still toward the edit menu, whereas
/// dragging past this threshold commits the reorder drag and cancels the menu completely (#41).
const TOUCH_DRAG_BUFFER: f32 = 18.0;

#[derive(Clone, Debug)]
enum TouchDragState {
    Pending {
        salt: &'static str,
        block: BlockId,
        origin: egui::Pos2,
        since: f64,
    },
    Active {
        salt: &'static str,
        block: BlockId,
        origin: egui::Pos2,
        armed_at: f64,
        moved: bool,
    },
}

#[derive(Clone, Copy, Default)]
struct TouchDragFrame {
    touch: bool,
    /// `(block_id, moved_past_buffer)` while touch-drag is armed for this flow.
    active: Option<(BlockId, bool)>,
    /// `(block_id, release_pos)` on the frame the finger lifts after moving an armed touch-drag.
    released: Option<(BlockId, egui::Pos2)>,
    /// `(block_id, menu_pos)` on the frame a stationary hold reaches `TOUCH_HOLD_SECS + TOUCH_MENU_GAP_SECS`.
    open_menu: Option<(BlockId, egui::Pos2)>,
    /// Pointer position for hover feedback and floating drag ghost.
    pointer_pos: Option<egui::Pos2>,
}

fn touch_drag_id() -> egui::Id {
    egui::Id::new("openrig_flow_touch_drag")
}

/// True while a touch hold-to-drag reorder is armed on any signal flow in `ctx`.
/// Parent `ScrollArea`s wrapping the chain should call `.enable_scrolling(!rig::touch_drag_active(ui.ctx()))`.
pub fn touch_drag_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        matches!(
            d.get_temp::<TouchDragState>(touch_drag_id()),
            Some(TouchDragState::Active { .. })
        )
    })
}

fn clear_touch_drag(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<TouchDragState>(touch_drag_id()));
}

fn step_touch_drag(ctx: &egui::Context, salt: &'static str) -> TouchDragFrame {
    let touch = crate::layout::get(ctx).touch;
    if !touch {
        clear_touch_drag(ctx);
        return TouchDragFrame::default();
    }
    let (now, primary_down, primary_released, pos) = ctx.input(|i| {
        (
            i.time,
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
        )
    });
    let mut state: Option<TouchDragState> = ctx.data(|d| d.get_temp(touch_drag_id()));
    let mut frame = TouchDragFrame {
        touch: true,
        active: None,
        released: None,
        open_menu: None,
        pointer_pos: pos,
    };

    if let Some(st) = state.take() {
        let same_salt = match &st {
            TouchDragState::Pending { salt: s, .. } | TouchDragState::Active { salt: s, .. } => {
                *s == salt
            }
        };
        if !same_salt {
            state = Some(st);
        } else {
            match st {
                TouchDragState::Pending {
                    salt,
                    block,
                    origin,
                    since,
                } => {
                    if !primary_down {
                        // Released before hold threshold -> quick tap or short swipe.
                    } else if pos.is_some_and(|p| p.distance(origin) >= TOUCH_MOVE_SLOP) {
                        // Finger swiped before hold threshold -> let parent ScrollArea scroll.
                    } else if now - since >= TOUCH_HOLD_SECS {
                        state = Some(TouchDragState::Active {
                            salt,
                            block,
                            origin,
                            armed_at: now,
                            moved: false,
                        });
                        frame.active = Some((block, false));
                        ctx.request_repaint_after(std::time::Duration::from_millis(32));
                    } else {
                        state = Some(TouchDragState::Pending {
                            salt,
                            block,
                            origin,
                            since,
                        });
                        ctx.request_repaint_after(std::time::Duration::from_millis(32));
                    }
                }
                TouchDragState::Active {
                    salt,
                    block,
                    origin,
                    armed_at,
                    mut moved,
                } => {
                    if primary_down {
                        if pos.is_some_and(|p| p.distance(origin) >= TOUCH_DRAG_BUFFER) {
                            moved = true;
                        }
                        if !moved && now - armed_at >= TOUCH_MENU_GAP_SECS {
                            // Finger stayed within the natural tremor buffer for the full extra gap:
                            // open the block's edit/context menu and disarm drag-reorder cleanly.
                            frame.open_menu = Some((block, pos.unwrap_or(origin)));
                        } else {
                            state = Some(TouchDragState::Active {
                                salt,
                                block,
                                origin,
                                armed_at,
                                moved,
                            });
                            frame.active = Some((block, moved));
                            if !moved {
                                ctx.request_repaint_after(std::time::Duration::from_millis(32));
                            }
                        }
                    } else if primary_released {
                        if moved {
                            if let Some(drop_pos) = pos {
                                frame.released = Some((block, drop_pos));
                            }
                        }
                        // Cleared on release.
                    }
                }
            }
        }
    }

    match state {
        Some(st) => ctx.data_mut(|d| d.insert_temp(touch_drag_id(), st)),
        None => clear_touch_drag(ctx),
    }
    frame
}

/// How tall the chain's tiles are drawn. Compact tiles keep the width (so the chain wraps into the
/// same rows) but drop the drag grip and the spare space, to leave the inspector more room on
/// short screens (1080p at 125–150 % scaling). [`super::FlowSplit`] picks one each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlowDensity {
    #[default]
    Full,
    Compact,
}

impl FlowDensity {
    pub fn card_h(self) -> f32 {
        match self {
            FlowDensity::Full => 68.0,
            FlowDensity::Compact => 44.0,
        }
    }

    /// Gap between wrapped rows of the serial chain (the wrap-back bus runs in it).
    fn row_gap(self) -> f32 {
        match self {
            FlowDensity::Full => 22.0,
            FlowDensity::Compact => 14.0,
        }
    }

    /// Top / bottom padding inside a parallel lane, and the gap under it.
    fn lane_pad(self) -> i8 {
        match self {
            FlowDensity::Full => 6,
            FlowDensity::Compact => 3,
        }
    }

    fn lane_gap(self) -> f32 {
        match self {
            FlowDensity::Full => 12.0,
            FlowDensity::Compact => 6.0,
        }
    }

    /// Height a parallel lane adds around its tile rows.
    fn lane_overhead(self) -> f32 {
        2.0 * self.lane_pad() as f32 + self.lane_gap()
    }
}

/// How a drawn signal flow came out, so its height in the other density is known exactly
/// without drawing it twice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FlowMetrics {
    pub density: FlowDensity,
    pub height: f32,
    /// Rows of tiles (every wrapped row of every lane).
    pub tile_rows: u32,
    /// Gaps between wrapped serial rows.
    pub row_gaps: u32,
    /// Parallel lanes drawn (0 for the serial row).
    pub lanes: u32,
}

impl FlowMetrics {
    /// The height the same flow takes in `d`.
    pub fn height_at(&self, d: FlowDensity) -> f32 {
        let from = self.density;
        self.height
            + self.tile_rows as f32 * (d.card_h() - from.card_h())
            + self.row_gaps as f32 * (d.row_gap() - from.row_gap())
            + self.lanes as f32 * (d.lane_overhead() - from.lane_overhead())
    }
}

/// Drag-and-drop payload for block tiles.
#[derive(Debug, Clone, Copy)]
pub struct DraggedRigBlock(pub BlockId);

/// What the app adds on top of the shared drawing. Block tiles get the shared right-click menu
/// (Copy / Paste / Change Effect Type, then Keyboard / MIDI mapping) and mapping badges; the app
/// only says what applies to its device.
pub trait FlowHost {
    fn event(&mut self, ev: RigEvent);
    /// Extra interaction on IN / OUT / SPLIT / MERGE tiles (block tiles use the shared menu).
    fn decorate(&mut self, _node: NodeId, _resp: &egui::Response) {}
    /// Copy / Paste / Change Effect Type for a block.
    fn block_actions(&self, _block: BlockId) -> BlockActions {
        BlockActions::default()
    }
    /// Insert / Duplicate / Remove for a block (free-form chains only).
    fn chain_actions(&self, _block: BlockId) -> ChainActions {
        ChainActions::default()
    }
    fn chain_event(&mut self, _ev: ChainEvent) {}
    /// How a node's on/off is mapped to keys / MIDI (menu section and badges); `None` = not mappable.
    fn mapping(&self, _ctx: &egui::Context, _node: NodeId) -> Option<MappingInfo> {
        None
    }
    fn mapping_action(&mut self, _node: NodeId, _action: MappingAction) {}
    /// What on this node differs from the preset as saved on the pedal (setting names, e.g. "Mix",
    /// "On/Off"); empty = nothing unsaved. The tile's name then turns red with a `*`, and its hover
    /// lists them (see [`super::unsaved`]).
    fn unsaved(&self, _ctx: &egui::Context, _node: NodeId) -> Vec<String> {
        Vec::new()
    }
}

/// Lays `text` out on one line (cut with "…") and paints it at `pos`, followed by a red `*` when
/// `unsaved`; the `*` always shows, the text is cut first.
#[allow(clippy::too_many_arguments)]
fn paint_title(
    ui: &egui::Ui,
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: &str,
    size: f32,
    color: Color32,
    max_w: f32,
    unsaved: bool,
) {
    let star_w = if unsaved { 12.0 } else { 0.0 };
    let color = if unsaved {
        super::unsaved::UNSAVED
    } else {
        color
    };
    let mut job = egui::text::LayoutJob::simple(
        text.to_string(),
        egui::FontId::proportional(size),
        color,
        (max_w - star_w).max(10.0),
    );
    job.wrap.max_rows = 1;
    job.wrap.overflow_character = Some('…');
    let galley = ui.fonts(|f| f.layout_job(job));
    let w = galley.size().x;
    painter.galley(pos, galley, color);
    if unsaved {
        painter.text(
            pos2(pos.x + w + 3.0, pos.y),
            egui::Align2::LEFT_TOP,
            "*",
            egui::FontId::proportional(size),
            super::unsaved::UNSAVED,
        );
    }
}

/// The shared block menu; picks are collected and handed to the host afterwards.
#[allow(clippy::too_many_arguments)]
fn block_menu(
    ui: &mut egui::Ui,
    actions: &BlockActions,
    chain: &ChainActions,
    info: Option<&MappingInfo>,
    block: BlockId,
    events: &mut Vec<RigEvent>,
    chain_events: &mut Vec<ChainEvent>,
    mapping: &mut Option<MappingAction>,
) {
    if let Some(name) = &actions.copy_name {
        if ui
            .button(format!("Copy {name}"))
            .on_hover_text("Copy this block and all its settings")
            .clicked()
        {
            events.push(RigEvent::Copy(block));
            ui.close_menu();
        }
    }
    if let Some(what) = &actions.paste {
        if ui
            .button(format!("Paste {what} (Overwrite)"))
            .on_hover_text("Overwrite this block with the copied block and all its settings")
            .clicked()
        {
            events.push(RigEvent::Paste(block));
            ui.close_menu();
        }
    }
    if let Some(what) = &chain.paste_after {
        if ui
            .button(format!("Paste {what} After"))
            .on_hover_text("Insert the copied block as a new block after this one")
            .clicked()
        {
            chain_events.push(ChainEvent::PasteAfter(block));
            ui.close_menu();
        }
    }
    if !actions.types.is_empty() {
        ui.menu_button("Change Effect Type ▸", |ui| {
            ui.set_min_width(190.0);
            for t in &actions.types {
                if ui.selectable_label(t.current, &t.label).clicked() && !t.current {
                    events.push(RigEvent::ChangeType {
                        block,
                        type_id: t.id,
                    });
                    ui.close_menu();
                }
            }
        });
    }
    if !chain.insert.is_empty() {
        ui.menu_button("Insert After ▸", |ui| {
            ui.set_min_width(190.0);
            for t in &chain.insert {
                if ui.button(&t.label).clicked() {
                    chain_events.push(ChainEvent::InsertAfter {
                        block,
                        type_id: t.id,
                    });
                    ui.close_menu();
                }
            }
        });
    }
    if chain.duplicate
        && ui
            .button("Duplicate Block")
            .on_hover_text("Insert a copy of this block right after it")
            .clicked()
    {
        chain_events.push(ChainEvent::Duplicate(block));
        ui.close_menu();
    }
    if chain.remove
        && ui
            .button(RichText::new("Delete Block").color(theme::ERR))
            .on_hover_text("Delete this block from the active signal flow (Del)")
            .clicked()
    {
        chain_events.push(ChainEvent::Remove(block));
        ui.close_menu();
    }
    if actions.copy_name.is_some()
        || actions.paste.is_some()
        || !actions.types.is_empty()
        || chain != &ChainActions::default()
    {
        ui.separator();
    }
    if let Some(info) = info {
        *mapping = mapping_menu_items(ui, info);
    }
}

/// Flow title row: whatever `extra` adds (a Split A/B toggle, an amp-placement picker…) first,
/// then the section title. Pair it with [`super::inspector_view_bar`] above the inspector stack.
pub fn flow_title_row(ui: &mut egui::Ui, title: &str, extra: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(|ui| {
        extra(ui);
        // Explicitly wrap long titles inside vertical ScrollAreas so portrait phone screens
        // never expand content_size.x past the viewport and crop the chain on frame 2+ (#52).
        ui.add(
            egui::Label::new(
                RichText::new(title.to_uppercase())
                    .size(11.0)
                    .strong()
                    .color(theme::MUTED),
            )
            .wrap(),
        );
    });
}

/// One tab in the shared per-preset Scene Tab Bar above the signal flow.
#[derive(Debug, Clone)]
pub struct SceneTab {
    /// Display label (e.g. `"Scene 1"` or `"Lead Boost"`).
    pub name: String,
    /// Raw custom name for inline editing (empty when using the default `"Scene N"` label).
    pub raw_name: String,
    /// True when this scene differs from the saved preset.
    pub unsaved: bool,
    /// True when this scene is the preset's saved Startup Scene (shows subtle cyan dot when `tabs.len() > 1`).
    pub is_startup: bool,
    /// Compact assignment badges shown on the tab (e.g. `"1"`, `"CC 4"`, `"FS A"`).
    pub badges: Vec<String>,
    /// Tooltip shown on hover.
    pub hover: String,
}

/// User actions emitted by [`scene_tabs_bar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneTabEvent {
    Select(usize),
    Add { copy_from: Option<usize> },
    Delete(usize),
    Rename { idx: usize, name: String },
}

/// Host callbacks for the shared Scene Tab Bar (events + optional extra context-menu items such as
/// Keyboard / MIDI / Footswitch / Knob mapping).
pub trait SceneTabHost {
    fn event(&mut self, ev: SceneTabEvent);
    fn tab_menu(&mut self, _ui: &mut egui::Ui, _idx: usize) {}
}

#[derive(Clone, Debug)]
struct SceneRenameState {
    salt: &'static str,
    idx: usize,
    buf: String,
    just_opened: bool,
}

fn scene_rename_id() -> egui::Id {
    egui::Id::new("openrig_scene_tab_rename")
}

/// Draws a sleek, spacious attached Scene Tab Bar (`[ 1 Scene 1 ] [ 2 Lead ] [ + ]`) directly
/// above the Signal Flow tiles, with a subtle bottom rail, active cyan top accent, inline rename,
/// right-click Duplicate / Delete / Rename menu, and optional right-aligned subtle hint.
#[allow(clippy::too_many_arguments)]
pub fn scene_tabs_bar(
    ui: &mut egui::Ui,
    id_salt: &'static str,
    tabs: &[SceneTab],
    active: usize,
    max_scenes: usize,
    max_name_len: usize,
    hint: &str,
    host: &mut dyn SceneTabHost,
) {
    scene_tabs_bar_inset(ui, id_salt, tabs, active, max_scenes, max_name_len, hint, BUS_PAD, host);
}

#[allow(clippy::too_many_arguments)]
fn scene_tabs_bar_inset(
    ui: &mut egui::Ui,
    id_salt: &'static str,
    tabs: &[SceneTab],
    active: usize,
    max_scenes: usize,
    max_name_len: usize,
    hint: &str,
    left_inset: f32,
    host: &mut dyn SceneTabHost,
) {
    let ctx = ui.ctx().clone();
    let touch = crate::layout::get(&ctx).touch;
    let tab_h = if touch { 34.0 } else { 28.0 };
    let mut rename: Option<SceneRenameState> = ctx.data(|d| d.get_temp(scene_rename_id()));
    let mut rename_dirty = false;
    if let Some(st) = &rename {
        if st.salt == id_salt && st.idx >= tabs.len() {
            rename = None;
            rename_dirty = true;
        }
    }

    let rail_col = theme::LINE;
    let inactive_fill = Color32::from_rgb(0x15, 0x18, 0x1e);
    let badge_col = Color32::from_rgba_unmultiplied(245, 195, 92, 215);
    let row_start_x = ui.cursor().left();
    let full_w = ui.available_width();
    let mut active_rect: Option<egui::Rect> = None;

    let row_resp = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        if left_inset > 0.0 {
            ui.add_space(left_inset);
        }
        for (idx, tab) in tabs.iter().enumerate() {
            let is_active = idx == active;
            let is_renaming = rename
                .as_ref()
                .is_some_and(|st| st.salt == id_salt && st.idx == idx);

            if is_renaming {
                let st = rename.as_mut().unwrap();
                let edit_id = ui.make_persistent_id((id_salt, "scene_rename", idx));
                let out = egui::TextEdit::singleline(&mut st.buf)
                    .id(edit_id)
                    .char_limit(max_name_len)
                    .desired_width(116.0)
                    .hint_text(format!("Scene {}", idx + 1))
                    .show(ui);
                let resp = out.response;
                let was_just_opened = st.just_opened;
                if st.just_opened {
                    resp.request_focus();
                    let mut state = out.state;
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(st.buf.chars().count()),
                    )));
                    state.store(ui.ctx(), edit_id);
                    st.just_opened = false;
                }
                if !was_just_opened {
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if esc {
                        rename = None;
                    } else if enter || resp.lost_focus() {
                        let new_name = st.buf.trim().to_string();
                        host.event(SceneTabEvent::Rename { idx, name: new_name });
                        rename = None;
                    }
                }
                rename_dirty = true;
                continue;
            }

            let num_text = format!("{}", idx + 1);
            let name_text = tab.name.as_str();
            let badge_str = if tab.badges.is_empty() {
                String::new()
            } else {
                tab.badges.join(" · ")
            };

            let font_num = egui::FontId::proportional(11.0);
            let font_name = egui::FontId::proportional(if is_active { 12.5 } else { 12.0 });
            let font_badge = egui::FontId::proportional(10.0);
            let name_galley = ui.fonts(|f| {
                f.layout_no_wrap(
                    name_text.to_string(),
                    font_name.clone(),
                    if tab.unsaved {
                        super::unsaved::UNSAVED
                    } else if is_active {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    },
                )
            });
            let badge_galley = (!badge_str.is_empty()).then(|| {
                ui.fonts(|f| f.layout_no_wrap(badge_str.clone(), font_badge.clone(), badge_col))
            });

            let pad_x = 12.0;
            let num_pill_w = 18.0;
            let pill_gap = 8.0;
            let show_startup = tab.is_startup && tabs.len() > 1;
            let dot_w = if show_startup { 11.0 } else { 0.0 };
            let star_w = if tab.unsaved { 10.0 } else { 0.0 };
            let badge_w = badge_galley.as_ref().map_or(0.0, |g| g.size().x + 10.0);
            let tab_w = (pad_x * 2.0 + num_pill_w + pill_gap + name_galley.size().x + dot_w + star_w + badge_w)
                .max(if touch { 96.0 } else { 88.0 });

            let (rect, resp) = ui.allocate_exact_size(vec2(tab_w, tab_h), Sense::click());
            let hovered = resp.hovered();
            let painter = ui.painter();

            let rounding = CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            };
            let fill = if is_active {
                theme::PANEL
            } else if hovered {
                theme::CARD_HOVER
            } else {
                inactive_fill
            };
            painter.rect_filled(rect, rounding, fill);

            // Subtle side/top outline; active tab opens cleanly downward into the Signal Flow.
            let stroke = if is_active {
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(80, 195, 220, 110))
            } else if hovered {
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 26))
            } else {
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 14))
            };
            painter.rect_stroke(rect, rounding, stroke, egui::StrokeKind::Inside);

            if is_active {
                active_rect = Some(rect);
                // Crisp 2 px cyan top accent bar on active tab.
                let bar = egui::Rect::from_min_max(
                    pos2(rect.left() + 3.0, rect.top()),
                    pos2(rect.right() - 3.0, rect.top() + 2.0),
                );
                painter.rect_filled(bar, CornerRadius::same(1), theme::CYAN);
                // Erase bottom border on active tab so it connects into the flow area below.
                painter.line_segment(
                    [
                        pos2(rect.left() + 1.0, rect.bottom() - 0.5),
                        pos2(rect.right() - 1.0, rect.bottom() - 0.5),
                    ],
                    Stroke::new(2.0_f32, fill),
                );
            } else {
                // Keep bottom edge clear of competing double stroke above the continuous 1 px rail.
                painter.line_segment(
                    [
                        pos2(rect.left() + 1.0, rect.bottom() - 0.5),
                        pos2(rect.right() - 1.0, rect.bottom() - 0.5),
                    ],
                    Stroke::new(1.0_f32, fill),
                );
            }

            // Number pill (`1`..`4`)
            let pill_rect = egui::Rect::from_center_size(
                pos2(rect.left() + pad_x + num_pill_w * 0.5, rect.center().y),
                vec2(num_pill_w, 18.0),
            );
            let pill_fill = if is_active {
                Color32::from_rgba_unmultiplied(64, 196, 224, 44)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 12)
            };
            painter.rect_filled(pill_rect, CornerRadius::same(4), pill_fill);
            painter.text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                &num_text,
                font_num,
                if is_active { theme::CYAN } else { theme::MUTED },
            );

            // Scene name
            let name_x = pill_rect.right() + pill_gap;
            let name_y = rect.center().y - name_galley.size().y * 0.5;
            let name_col = if tab.unsaved {
                super::unsaved::UNSAVED
            } else if is_active || hovered {
                theme::TEXT
            } else {
                theme::MUTED
            };
            let name_w = name_galley.size().x;
            painter.galley(pos2(name_x, name_y), name_galley, name_col);

            let mut cur_x = name_x + name_w;
            if show_startup {
                painter.circle_filled(
                    pos2(cur_x + 7.5, rect.center().y),
                    2.5,
                    theme::CYAN.gamma_multiply(0.9),
                );
                cur_x += dot_w;
            }
            if tab.unsaved {
                painter.text(
                    pos2(cur_x + 3.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "*",
                    font_name,
                    super::unsaved::UNSAVED,
                );
                cur_x += star_w;
            }
            if let Some(bg) = badge_galley {
                let by = rect.center().y - bg.size().y * 0.5;
                painter.galley(pos2(cur_x + 10.0, by), bg, badge_col);
            }

            if resp.double_clicked() {
                rename = Some(SceneRenameState {
                    salt: id_salt,
                    idx,
                    buf: tab.raw_name.clone(),
                    just_opened: true,
                });
                rename_dirty = true;
            } else if resp.clicked() && !is_active {
                host.event(SceneTabEvent::Select(idx));
            }

            let resp = if tab.hover.is_empty() {
                resp
            } else {
                resp.on_hover_text(&tab.hover)
            };

            let tab_raw = tab.raw_name.clone();
            let can_dup = tabs.len() < max_scenes;
            let can_del = tabs.len() > 1;
            resp.context_menu(|ui| {
                ui.set_min_width(210.0);
                if ui.button("Rename Scene...").clicked() {
                    rename = Some(SceneRenameState {
                        salt: id_salt,
                        idx,
                        buf: tab_raw.clone(),
                        just_opened: true,
                    });
                    rename_dirty = true;
                    ui.close_menu();
                }
                if can_dup
                    && ui
                        .button("Duplicate Scene")
                        .on_hover_text("Create a new scene copying this scene's signal chain")
                        .clicked()
                {
                    host.event(SceneTabEvent::Add { copy_from: Some(idx) });
                    ui.close_menu();
                }
                if can_del
                    && ui
                        .button(RichText::new("Delete Scene").color(theme::ERR))
                        .clicked()
                {
                    host.event(SceneTabEvent::Delete(idx));
                    ui.close_menu();
                }
                host.tab_menu(ui, idx);
            });
        }

        // `+` tab button to add a new scene duplicating the current scene (6 px gap after last tab).
        if tabs.len() < max_scenes {
            ui.add_space(2.0);
            let add_w = if touch { 36.0 } else { 30.0 };
            let (rect, resp) = ui.allocate_exact_size(vec2(add_w, tab_h), Sense::click());
            let hovered = resp.hovered();
            let rounding = CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            };
            let fill = if hovered {
                theme::CARD_HOVER
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 4)
            };
            ui.painter().rect_filled(rect, rounding, fill);
            ui.painter().rect_stroke(
                rect,
                rounding,
                Stroke::new(
                    1.0_f32,
                    if hovered {
                        theme::CYAN
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            ui.painter().line_segment(
                [
                    pos2(rect.left() + 1.0, rect.bottom() - 0.5),
                    pos2(rect.right() - 1.0, rect.bottom() - 0.5),
                ],
                Stroke::new(1.0_f32, theme::PANEL),
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "+",
                egui::FontId::proportional(15.0),
                if hovered { theme::CYAN } else { theme::MUTED },
            );
            if resp
                .on_hover_text(format!(
                    "Add Scene {} (copies the current scene; up to {max_scenes} gapless scenes per preset)",
                    tabs.len() + 1
                ))
                .clicked()
            {
                host.event(SceneTabEvent::Add { copy_from: None });
            }
        }

        // Subtle right-aligned hint when there is plenty of breathing room on the same row.
        if !hint.is_empty() && ui.available_width() >= 200.0 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(hint).size(10.5).color(theme::MUTED));
            });
        }
    });

    // Bottom hairline rail spanning the full width, interrupted cleanly under the active tab
    // (only when the active tab actually sits on the bottom row of a wrapped tab strip).
    let rail_y = row_resp.response.rect.bottom();
    let rail_left = row_start_x;
    let rail_right = row_start_x + full_w;
    let rail_stroke = Stroke::new(1.0_f32, rail_col);
    if let Some(ar) = active_rect.filter(|r| (r.bottom() - rail_y).abs() <= 2.0) {
        if ar.left() > rail_left {
            ui.painter()
                .line_segment([pos2(rail_left, rail_y), pos2(ar.left(), rail_y)], rail_stroke);
        }
        if rail_right > ar.right() {
            ui.painter()
                .line_segment([pos2(ar.right(), rail_y), pos2(rail_right, rail_y)], rail_stroke);
        }
    } else {
        ui.painter()
            .line_segment([pos2(rail_left, rail_y), pos2(rail_right, rail_y)], rail_stroke);
    }

    if rename_dirty {
        match rename {
            Some(st) => ctx.data_mut(|d| d.insert_temp(scene_rename_id(), st)),
            None => ctx.data_mut(|d| d.remove::<SceneRenameState>(scene_rename_id())),
        }
    }
}

/// Toolbar row (`Blocks: Active Only · All | extra`), generous breathing room, and the shared
/// attached [`scene_tabs_bar`] directly above the Signal Flow tiles.
#[allow(clippy::too_many_arguments)]
pub fn flow_title_bar_with_scenes(
    ui: &mut egui::Ui,
    view: &FlowView,
    tabs: &[SceneTab],
    active: usize,
    max_scenes: usize,
    max_name_len: usize,
    hint: &str,
    host: &mut dyn SceneTabHost,
    extra: impl FnOnce(&mut egui::Ui),
) {
    let left_inset = match view.layout {
        FlowLayout::Serial => BUS_PAD,
        FlowLayout::Parallel { .. } => 8.0,
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            flow_blocks_choice(ui, view);
            ui.separator();
            extra(ui);
        });
        ui.add_space(8.0);
        scene_tabs_bar_inset(
            ui,
            view.id_salt,
            tabs,
            active,
            max_scenes,
            max_name_len,
            hint,
            left_inset,
            host,
        );
    });
}

/// "Blocks: Active Only · All" together with `extra` (`Split A/B`, `+ Add Block`, ...) on a
/// relaxed toolbar row, then the muted uppercase `title` vertically centered between that row and
/// the Signal Flow tiles below.
pub fn flow_title_bar(
    ui: &mut egui::Ui,
    title: &str,
    view: &FlowView,
    extra: impl FnOnce(&mut egui::Ui),
) {
    let outer_gap = ui.spacing().item_spacing.y;
    let gap = outer_gap.max(8.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            flow_blocks_choice(ui, view);
            ui.separator();
            extra(ui);
        });
        ui.add_space(gap);
        ui.add(
            egui::Label::new(
                RichText::new(title.to_uppercase())
                    .size(11.0)
                    .strong()
                    .color(theme::MUTED),
            )
            .wrap(),
        );
        let below = (gap - outer_gap).max(0.0);
        if below > 0.0 {
            ui.add_space(below);
        }
    });
}

/// "Blocks: Active Only · All" for the signal flow of `view` (and, with Active Only, how many
/// blocks that are off it hides).
pub fn flow_blocks_choice(ui: &mut egui::Ui, view: &FlowView) {
    let ctx = ui.ctx().clone();
    let mut active = crate::ui_prefs::flow_active_only(&ctx, view.id_salt);
    let was = active;
    let keep = if active {
        active_only_keep(&ctx, view, "flow", false)
    } else {
        None
    };
    let hidden = view
        .blocks
        .iter()
        .filter(|b| !view.is_active(b, keep))
        .count();
    let all = if active && hidden > 0 {
        format!("All ({hidden} off)")
    } else {
        "All".to_string()
    };
    let accent = ui.visuals().selection.bg_fill;
    crate::widgets::choice_label(ui, "Blocks:");
    if crate::widgets::choice_chip(ui, active, "Active Only", accent)
        .on_hover_text(
            "Show only the blocks that are on (a block you turn off stays until you pick another)",
        )
        .clicked()
    {
        active = true;
    }
    if crate::widgets::choice_chip(ui, !active, &all, accent)
        .on_hover_text("Show every block in the signal flow, on or off")
        .clicked()
    {
        active = false;
    }
    if active != was {
        crate::ui_prefs::set_flow_active_only(&ctx, view.id_salt, active);
    }
}

/// Older layout (still used by OpenRig for POD HD Pro): title on the left; on the right the
/// inspector filter and, left of it, `extra`. New screens use [`flow_title_row`] +
/// [`super::inspector_view_bar`].
pub fn flow_header(
    ui: &mut egui::Ui,
    title: &str,
    filter: &mut InspectorFilter,
    extra: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal_wrapped(|ui| {
        section(ui, title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            crate::widgets::choice(ui, filter, InspectorFilter::All, "All");
            crate::widgets::choice(ui, filter, InspectorFilter::ActiveOnly, "Active Only")
                .on_hover_text("Show only IN, enabled blocks, and OUT in the editor list below");
            crate::widgets::choice(ui, filter, InspectorFilter::SelectedOnly, "Focused")
                .on_hover_text("Show only the single clicked tile below");
            crate::widgets::choice_label(ui, "View:");
            ui.separator();
            extra(ui);
        });
    });
}

/// Draws the whole signal flow with full-size tiles.
pub fn show_signal_flow(ui: &mut egui::Ui, view: &FlowView, host: &mut dyn FlowHost) {
    show_signal_flow_with(ui, view, host, FlowDensity::Full);
}

/// Draws the whole signal flow in `density` (see [`super::FlowSplit`]) and says how it came out.
/// With "Active Only" ([`flow_blocks_choice`]) the blocks that are off are left out.
pub fn show_signal_flow_with(
    ui: &mut egui::Ui,
    view: &FlowView,
    host: &mut dyn FlowHost,
    density: FlowDensity,
) -> FlowMetrics {
    if crate::ui_prefs::flow_active_only(ui.ctx(), view.id_salt) {
        let keep = active_only_keep(ui.ctx(), view, "flow", false);
        let (active, hidden) = view.active_only(keep);
        if hidden > 0 {
            return draw_flow(ui, &active, host, density);
        }
    } else {
        forget_active_only_keep(ui.ctx(), view, "flow");
    }
    draw_flow(ui, view, host, density)
}

fn keep_id(view: &FlowView, scope: &'static str) -> egui::Id {
    egui::Id::new(("active-only-keep", scope, view.id_salt))
}

/// The off block "Active Only" keeps drawing in `scope` ("flow", "inspector"): see
/// [`FlowView::active_only_keep`]. Remembered from frame to frame, so calling it again in the
/// same frame gives the same answer. `clicked`: the selected block was just clicked, so it is kept
/// even if it was off already.
pub(crate) fn active_only_keep(
    ctx: &egui::Context,
    view: &FlowView,
    scope: &'static str,
    clicked: bool,
) -> Option<BlockId> {
    let id = keep_id(view, scope);
    let prev = match view.selected {
        Some(NodeId::Block(block)) if clicked => Some(block),
        _ => ctx.data(|d| d.get_temp::<Option<BlockId>>(id)).flatten(),
    };
    let keep = view.active_only_keep(prev);
    ctx.data_mut(|d| d.insert_temp(id, keep));
    keep
}

/// Active Only is off in `scope`: a block that's off when it comes back on isn't kept.
pub(crate) fn forget_active_only_keep(ctx: &egui::Context, view: &FlowView, scope: &'static str) {
    ctx.data_mut(|d| d.remove::<Option<BlockId>>(keep_id(view, scope)));
}

fn draw_flow(
    ui: &mut egui::Ui,
    view: &FlowView,
    host: &mut dyn FlowHost,
    density: FlowDensity,
) -> FlowMetrics {
    let tdrag = step_touch_drag(ui.ctx(), view.id_salt);
    match &view.layout {
        FlowLayout::Serial => serial(ui, view, host, density, tdrag),
        FlowLayout::Parallel {
            lanes,
            split,
            merge,
        } => parallel(ui, view, lanes, split, merge, host, density, tdrag),
    }
}

/// Narrowest a serial tile gets on a phone.
const COMPACT_CARD_MIN_W: f32 = 96.0;

/// Width of a serial-chain tile: [`CARD_W`], except on a compact (phone) window where tiles
/// narrow so three fit comfortably when >= [`COMPACT_CARD_MIN_W`], or two fit without ever
/// overflowing narrow / zoomed portrait viewports (#52).
fn serial_card_w(avail_w: f32, compact: bool) -> f32 {
    let fits = |w: f32| (((avail_w - BUS_PAD * 2.0) + ARROW_W) / (w + ARROW_W)).floor();
    if !compact {
        return CARD_W;
    }
    if fits(CARD_W) >= 3.0 {
        return CARD_W;
    }
    let three = ((avail_w - BUS_PAD * 2.0) - 2.0 * ARROW_W) / 3.0;
    if three >= COMPACT_CARD_MIN_W {
        return three.floor().min(CARD_W);
    }
    let two = ((avail_w - BUS_PAD * 2.0) - ARROW_W) / 2.0;
    two.floor().clamp(80.0, CARD_W)
}

fn serial(
    ui: &mut egui::Ui,
    view: &FlowView,
    host: &mut dyn FlowHost,
    d: FlowDensity,
    tdrag: TouchDragFrame,
) -> FlowMetrics {
    let (card_h, row_gap) = (d.card_h(), d.row_gap());
    let total_tiles = view.blocks.len() + 2;
    let compact = crate::layout::get(ui.ctx()).compact();
    let visible_w = ui.clip_rect().width();
    let raw_w = if visible_w.is_finite() && visible_w > 0.0 {
        ui.available_width().min(visible_w)
    } else {
        ui.available_width()
    };
    let min_w = if compact {
        200.0
    } else {
        CARD_W * 2.0 + ARROW_W + BUS_PAD * 2.0
    };
    let avail_w = raw_w.max(min_w);
    let card_w = serial_card_w(avail_w, compact);
    let cols = (((avail_w - BUS_PAD * 2.0) + ARROW_W) / (card_w + ARROW_W))
        .floor()
        .clamp(2.0, total_tiles as f32) as usize;
    let num_rows = total_tiles.div_ceil(cols);
    let total_h = num_rows as f32 * card_h + (num_rows.saturating_sub(1)) as f32 * row_gap;
    let (flow_rect, _) = ui.allocate_exact_size(vec2(avail_w, total_h), Sense::hover());
    let stroke = Stroke::new(1.4_f32, ARROW_COL);

    let tile_rect_for = |idx: usize| -> egui::Rect {
        let r = idx / cols;
        let c = idx % cols;
        let x = flow_rect.left() + BUS_PAD + c as f32 * (card_w + ARROW_W);
        let y = flow_rect.top() + r as f32 * (card_h + row_gap);
        egui::Rect::from_min_size(pos2(x, y), vec2(card_w, card_h))
    };

    // Arrows and wrap-back buses first, so the tiles sit on top of them.
    {
        let p = ui.painter();
        for idx in 0..(total_tiles - 1) {
            let cur = tile_rect_for(idx);
            let next = tile_rect_for(idx + 1);
            if idx / cols == (idx + 1) / cols {
                let y = cur.center().y;
                let (x0, x1) = (cur.right() + 2.0, next.left() - 2.0);
                p.line_segment([pos2(x0, y), pos2(x1, y)], stroke);
                arrow_head(p, pos2(x1, y), stroke);
            } else {
                let y_r = cur.center().y;
                let y_bus = cur.bottom() + row_gap * 0.5;
                let x_right = cur.right() + 9.5;
                let x_left = flow_rect.left() + BUS_PAD - 9.5;
                let y_next = next.center().y;
                let x_next_in = next.left() - 2.0;
                let pts = [
                    pos2(cur.right() + 1.5, y_r),
                    pos2(x_right, y_r),
                    pos2(x_right, y_bus),
                    pos2(x_left, y_bus),
                    pos2(x_left, y_next),
                    pos2(x_next_in, y_next),
                ];
                for seg in pts.windows(2) {
                    p.line_segment([seg[0], seg[1]], stroke);
                }
                arrow_head(p, pos2(x_next_in, y_next), stroke);
            }
        }
    }

    io_tile(
        ui,
        tile_rect_for(0),
        view,
        NodeId::Input,
        &view.input,
        host,
        d,
    );
    for (pos, b) in view.blocks.iter().enumerate() {
        block_tile(ui, tile_rect_for(pos + 1), view, b, host, d, tdrag);
    }
    io_tile(
        ui,
        tile_rect_for(total_tiles - 1),
        view,
        NodeId::Output,
        &view.output,
        host,
        d,
    );
    FlowMetrics {
        density: d,
        height: total_h,
        tile_rows: num_rows as u32,
        row_gaps: num_rows.saturating_sub(1) as u32,
        lanes: 0,
    }
}

/// Where a lane row and its SPLIT / MERGE tile ended up, for the connectors.
#[derive(Default, Clone, Copy)]
struct LaneRects {
    frame: Option<egui::Rect>,
    split: Option<egui::Rect>,
    merge: Option<egui::Rect>,
    /// Wrapped rows of tiles in this lane.
    rows: u32,
}

#[allow(clippy::too_many_arguments)]
fn parallel(
    ui: &mut egui::Ui,
    view: &FlowView,
    lanes: &[LaneSpec],
    split: &NodeTile,
    merge: &NodeTile,
    host: &mut dyn FlowHost,
    d: FlowDensity,
    tdrag: TouchDragFrame,
) -> FlowMetrics {
    let top = ui.cursor().top();
    let mut rects = [LaneRects::default(); 4];
    let (mut tile_rows, mut lane_count) = (0, 0);
    for (i, role) in [
        LaneRole::Pre,
        LaneRole::PathA,
        LaneRole::PathB,
        LaneRole::Post,
    ]
    .into_iter()
    .enumerate()
    {
        for lane in lanes.iter().filter(|l| l.role == role) {
            let path = matches!(role, LaneRole::PathA | LaneRole::PathB);
            let margin = egui::Margin {
                left: if path { PATH_GUTTER as i8 } else { 0 },
                right: if path { PATH_GUTTER as i8 } else { 0 },
                top: 0,
                bottom: 0,
            };
            rects[i] = egui::Frame::NONE
                .inner_margin(margin)
                .show(ui, |ui| {
                    lane_row(ui, view, lane, split, merge, host, d, tdrag)
                })
                .inner;
            tile_rows += rects[i].rows;
            lane_count += 1;
            ui.add_space(d.lane_gap());
        }
    }
    paint_connectors(ui, &rects, split.color, merge.color);
    FlowMetrics {
        density: d,
        height: ui.cursor().top() - top,
        tile_rows,
        row_gaps: 0,
        lanes: lane_count,
    }
}

/// SPLIT branches down the left gutter into PATH A and PATH B; both paths leave through the
/// right gutter and join on the way down into MERGE. Arrow heads mark every entry.
fn paint_connectors(ui: &egui::Ui, r: &[LaneRects; 4], split_col: Color32, merge_col: Color32) {
    let (Some(pre), Some(a), Some(b), Some(post)) =
        (r[0].frame, r[1].frame, r[2].frame, r[3].frame)
    else {
        return;
    };
    let p = ui.painter();
    let (ya, yb) = (a.center().y, b.center().y);
    if let Some(sp) = r[0].split {
        let st = Stroke::new(1.6_f32, split_col.gamma_multiply(0.85));
        let x_l = a.left() - PATH_GUTTER * 0.5;
        let y1 = (pre.bottom() + a.top()) * 0.5;
        let sx = sp.center().x;
        for seg in [
            [pos2(sx, sp.bottom() + 1.0), pos2(sx, y1)],
            [pos2(sx, y1), pos2(x_l, y1)],
            [pos2(x_l, y1), pos2(x_l, yb)],
        ] {
            p.line_segment(seg, st);
        }
        for y in [ya, yb] {
            p.line_segment([pos2(x_l, y), pos2(a.left() - 1.0, y)], st);
            arrow_head(p, pos2(a.left() - 1.0, y), st);
        }
        p.circle_filled(pos2(x_l, ya), 2.2, st.color);
    }
    if let Some(mg) = r[3].merge {
        let st = Stroke::new(1.6_f32, merge_col.gamma_multiply(0.85));
        let x_r = a.right() + PATH_GUTTER * 0.5;
        let y2 = (b.bottom() + post.top()) * 0.5;
        let mx = mg.center().x;
        for y in [ya, yb] {
            p.line_segment([pos2(a.right() + 1.0, y), pos2(x_r, y)], st);
        }
        for seg in [
            [pos2(x_r, ya), pos2(x_r, y2)],
            [pos2(x_r, y2), pos2(mx, y2)],
            [pos2(mx, y2), pos2(mx, mg.top() - 1.0)],
        ] {
            p.line_segment(seg, st);
        }
        p.circle_filled(pos2(x_r, yb), 2.2, st.color);
        let tip = pos2(mx, mg.top() - 1.0);
        p.line_segment([pos2(tip.x - 3.5, tip.y - 4.0), tip], st);
        p.line_segment([pos2(tip.x + 3.5, tip.y - 4.0), tip], st);
    }
}

#[allow(clippy::too_many_arguments)]
fn lane_row(
    ui: &mut egui::Ui,
    view: &FlowView,
    lane: &LaneSpec,
    split: &NodeTile,
    merge: &NodeTile,
    host: &mut dyn FlowHost,
    d: FlowDensity,
    tdrag: TouchDragFrame,
) -> LaneRects {
    let card_h = d.card_h();
    let mut out = LaneRects::default();
    let frame = egui::Frame::default()
        .fill(lane.bg)
        .stroke(Stroke::new(1.0_f32, lane.color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(8, d.lane_pad()));
    let blocks: Vec<&BlockTile> = view.lane_blocks(lane.id).collect();
    let row_resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let rows = ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.add_sized(
                [56.0, card_h],
                egui::Label::new(
                    RichText::new(&lane.tag)
                        .strong()
                        .size(10.5)
                        .color(lane.color),
                ),
            );

            match lane.role {
                LaneRole::Pre => {
                    let (r, _) = ui.allocate_exact_size(vec2(IO_LANE_W, card_h), Sense::hover());
                    io_tile(ui, r, view, NodeId::Input, &view.input, host, d);
                    arrow(ui, card_h);
                }
                LaneRole::Post => {
                    out.merge = Some(node_tile(ui, view, NodeId::Merge, merge, 82.0, host, d));
                    arrow(ui, card_h);
                }
                _ => {}
            }

            if blocks.is_empty() {
                let (er, _) = ui.allocate_exact_size(vec2(260.0, card_h.min(44.0)), Sense::hover());
                ui.painter().rect_stroke(
                    er,
                    CornerRadius::same(6),
                    Stroke::new(1.0_f32, lane.color.gamma_multiply(0.35)),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    er.center(),
                    egui::Align2::CENTER_CENTER,
                    &lane.empty_hint,
                    egui::FontId::proportional(10.5),
                    theme::MUTED,
                );
            } else {
                for (i, b) in blocks.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(vec2(LANE_CARD_W, card_h), Sense::hover());
                    block_tile(ui, r, view, b, host, d, tdrag);
                    if i + 1 < blocks.len() {
                        arrow(ui, card_h);
                    }
                }
            }

            match lane.role {
                LaneRole::Pre => {
                    arrow(ui, card_h);
                    out.split = Some(node_tile(ui, view, NodeId::Split, split, 76.0, host, d));
                }
                LaneRole::Post => {
                    arrow(ui, card_h);
                    let (r, _) = ui.allocate_exact_size(vec2(IO_LANE_W, card_h), Sense::hover());
                    io_tile(ui, r, view, NodeId::Output, &view.output, host, d);
                }
                _ => {}
            }
        });
        // Wrapped rows: every row is one tile tall, rows are 6 apart.
        ((rows.response.rect.height() + 6.0) / (card_h + 6.0))
            .round()
            .max(1.0) as u32
    });
    out.rows = row_resp.inner;
    let row_resp = row_resp.response;

    // The whole lane accepts a dragged block (desktop DnD or touch hold-drag).
    if let Some(d) = row_resp.dnd_release_payload::<DraggedRigBlock>() {
        if view.block(d.0).is_some_and(|b| b.lane != lane.id) {
            host.event(RigEvent::MoveToLane {
                block: d.0,
                lane: lane.id,
            });
        }
    } else if let Some((drag_id, drop_pos)) = tdrag.released {
        if row_resp.rect.contains(drop_pos)
            && view.block(drag_id).is_some_and(|b| b.lane != lane.id)
        {
            host.event(RigEvent::MoveToLane {
                block: drag_id,
                lane: lane.id,
            });
        }
    }
    let touch_lane_hover = tdrag.active.is_some_and(|(id, moved)| {
        moved
            && tdrag.pointer_pos.is_some_and(|p| row_resp.rect.contains(p))
            && view.block(id).is_some_and(|b| b.lane != lane.id)
    });
    if row_resp.dnd_hover_payload::<DraggedRigBlock>().is_some() || touch_lane_hover {
        ui.painter().rect_stroke(
            row_resp.rect,
            CornerRadius::same(8),
            Stroke::new(2.0_f32, lane.color),
            egui::StrokeKind::Inside,
        );
    }
    out.frame = Some(row_resp.rect);
    out
}

#[allow(clippy::too_many_arguments)]
fn node_tile(
    ui: &mut egui::Ui,
    view: &FlowView,
    node: NodeId,
    tile: &NodeTile,
    width: f32,
    host: &mut dyn FlowHost,
    d: FlowDensity,
) -> egui::Rect {
    let sel = view.selected == Some(node);
    let changes = host.unsaved(ui.ctx(), node);
    let label = if changes.is_empty() {
        RichText::new(&tile.label)
            .strong()
            .size(11.0)
            .color(tile.color)
    } else {
        RichText::new(&tile.label)
            .strong()
            .size(11.0)
            .color(super::unsaved::UNSAVED)
    };
    let btn = egui::Button::new(label)
        .min_size(vec2(width, d.card_h()))
        .fill(tile.fill)
        .stroke(Stroke::new(if sel { 2.0_f32 } else { 1.1_f32 }, tile.color));
    let resp = ui
        .add(btn)
        .on_hover_text(super::unsaved::with_hover(&tile.hover, &changes));
    if !changes.is_empty() {
        ui.painter().circle_filled(
            egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0),
            3.5,
            super::unsaved::UNSAVED,
        );
    }
    if resp.clicked() {
        host.event(RigEvent::Select(node));
    }
    host.decorate(node, &resp);
    resp.rect
}

fn io_tile(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    view: &FlowView,
    node: NodeId,
    t: &IoTile,
    host: &mut dyn FlowHost,
    d: FlowDensity,
) {
    let compact = d == FlowDensity::Compact;
    let (head_y, title_y) = if compact { (5.0, 18.0) } else { (7.0, 23.0) };
    let selected = view.selected == Some(node);
    let resp = ui.interact(
        rect,
        ui.make_persistent_id((view.id_salt, "io", node == NodeId::Input)),
        Sense::click(),
    );
    if resp.clicked() {
        host.event(RigEvent::Select(node));
    }
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(8),
        if resp.hovered() {
            theme::CARD_HOVER
        } else {
            t.fill
        },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(
            if selected { 2.0_f32 } else { 1.1_f32 },
            if selected {
                t.color
            } else {
                t.color.gamma_multiply(0.6)
            },
        ),
        egui::StrokeKind::Inside,
    );
    p.text(
        pos2(rect.left() + 9.0, rect.top() + head_y),
        egui::Align2::LEFT_TOP,
        &t.tag,
        egui::FontId::proportional(9.5),
        t.color,
    );
    p.text(
        pos2(rect.right() - 8.0, rect.top() + head_y),
        egui::Align2::RIGHT_TOP,
        &t.badge,
        egui::FontId::monospace(9.5),
        theme::MUTED,
    );
    let changes = host.unsaved(ui.ctx(), node);
    paint_title(
        ui,
        p,
        pos2(rect.left() + 9.0, rect.top() + title_y),
        &t.title,
        12.5,
        theme::TEXT,
        rect.width() - 18.0,
        !changes.is_empty(),
    );
    let vu = if compact {
        egui::Rect::from_min_max(
            pos2(rect.left() + 9.0, rect.bottom() - 8.0),
            pos2(rect.right() - 9.0, rect.bottom() - 4.0),
        )
    } else {
        egui::Rect::from_min_max(
            pos2(rect.left() + 9.0, rect.bottom() - 17.0),
            pos2(rect.right() - 9.0, rect.bottom() - 8.0),
        )
    };
    paint_inline_vu(p, vu, t.peak, t.active);
    let resp = resp.on_hover_text(super::unsaved::with_hover(&t.hover, &changes));
    host.decorate(node, &resp);
}

fn block_tile(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    view: &FlowView,
    b: &BlockTile,
    host: &mut dyn FlowHost,
    d: FlowDensity,
    tdrag: TouchDragFrame,
) {
    let compact = d == FlowDensity::Compact;
    let (head_y, title_y, power_y) = if compact {
        (5.0, 19.0, 12.0)
    } else {
        (8.0, 26.0, 15.0)
    };
    let node = NodeId::Block(b.id);
    let selected = view.selected == Some(node);
    // On touch screens, use Sense::click() so immediate finger swipes scroll the parent ScrollArea
    // naturally instead of claiming the drag. Reordering arms after holding ~320 ms.
    let sense = if b.draggable && !tdrag.touch {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let resp = ui.interact(
        rect,
        ui.make_persistent_id((view.id_salt, "blk", b.id)),
        sense,
    );
    let power_rect = egui::Rect::from_center_size(
        pos2(rect.right() - 14.0, rect.top() + power_y),
        vec2(18.0, 18.0),
    );

    if tdrag.touch && b.draggable {
        let (pressed, pos, now) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
                i.time,
            )
        });
        if pressed {
            if let Some(p) = pos {
                let on_power = b.toggleable && power_rect.contains(p);
                if rect.contains(p) && !on_power {
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(
                            touch_drag_id(),
                            TouchDragState::Pending {
                                salt: view.id_salt,
                                block: b.id,
                                origin: p,
                                since: now,
                            },
                        );
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(32));
                }
            }
        }
    }

    let touch_dragged = matches!(tdrag.active, Some((id, _)) if id == b.id);
    let suppress_click = touch_dragged || tdrag.released.is_some() || tdrag.open_menu.is_some();

    if resp.clicked() && !suppress_click {
        host.event(RigEvent::Select(node));
    }
    if b.draggable && !tdrag.touch {
        resp.dnd_set_drag_payload(DraggedRigBlock(b.id));
    }
    if let Some(d) = resp.dnd_release_payload::<DraggedRigBlock>() {
        if d.0 != b.id {
            host.event(RigEvent::MoveOnto {
                block: d.0,
                target: b.id,
            });
        }
    } else if let Some((drag_id, drop_pos)) = tdrag.released {
        if drag_id != b.id && rect.contains(drop_pos) {
            host.event(RigEvent::MoveOnto {
                block: drag_id,
                target: b.id,
            });
        }
    }
    let pos_of = |id: BlockId| view.blocks.iter().position(|x| x.id == id);
    let hover_from = resp
        .dnd_hover_payload::<DraggedRigBlock>()
        .filter(|d| d.0 != b.id)
        .and_then(|d| pos_of(d.0))
        .or_else(|| {
            tdrag
                .active
                .filter(|&(id, moved)| {
                    moved && id != b.id && tdrag.pointer_pos.is_some_and(|p| rect.contains(p))
                })
                .and_then(|(id, _)| pos_of(id))
        });

    // The shared right-click / long-press menu, on the tile and on its power dot.
    // On touch screens, suppress egui's built-in ~500 ms long-press while drag-reorder is armed
    // so our own wider hold gap (TOUCH_HOLD_SECS + TOUCH_MENU_GAP_SECS = 820 ms within the
    // TOUCH_DRAG_BUFFER jitter radius) governs when the menu opens (#41).
    let actions = host.block_actions(b.id);
    let info = host.mapping(ui.ctx(), node);
    let chain_actions = host.chain_actions(b.id);
    let mut menu_events = Vec::new();
    let mut chain_events = Vec::new();
    let mut mapping_pick = None;
    let open_touch_menu = matches!(tdrag.open_menu, Some((id, _)) if id == b.id);
    if let Some((id, at)) = tdrag.open_menu {
        if id == b.id {
            crate::adaptive::open_context_menu(&resp, at);
        }
    }
    let suppress_touch_ctx = tdrag.touch && tdrag.active.is_some() && !open_touch_menu;
    if !suppress_touch_ctx {
        resp.context_menu(|ui| {
            block_menu(
                ui,
                &actions,
                &chain_actions,
                info.as_ref(),
                b.id,
                &mut menu_events,
                &mut chain_events,
                &mut mapping_pick,
            )
        });
        if tdrag.touch && resp.context_menu_opened() {
            clear_touch_drag(ui.ctx());
        }
    }

    if b.toggleable {
        let power_resp = ui.interact(power_rect, resp.id.with("pwr"), Sense::click());
        if power_resp.clicked() && !suppress_click {
            host.event(RigEvent::Toggle(b.id));
        }
        if !suppress_touch_ctx {
            power_resp.context_menu(|ui| {
                block_menu(
                    ui,
                    &actions,
                    &chain_actions,
                    info.as_ref(),
                    b.id,
                    &mut menu_events,
                    &mut chain_events,
                    &mut mapping_pick,
                )
            });
        }
    }
    for ev in menu_events {
        host.event(ev);
    }
    for ev in chain_events {
        host.chain_event(ev);
    }
    if let Some(a) = mapping_pick {
        host.mapping_action(node, a);
    }

    let painter = ui.painter();
    let dragged = resp.dragged() || touch_dragged;
    let border = if hover_from.is_some() || touch_dragged {
        theme::TEXT
    } else if selected {
        b.color
    } else if b.enabled {
        b.color.gamma_multiply(0.75)
    } else {
        Color32::from_rgb(65, 68, 76)
    };
    let fill = if dragged {
        theme::CARD.gamma_multiply(0.55)
    } else if resp.hovered() {
        theme::CARD_HOVER
    } else {
        theme::CARD
    };
    painter.rect_filled(rect, CornerRadius::same(8), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(
            if selected || hover_from.is_some() || touch_dragged {
                2.0_f32
            } else {
                1.0_f32
            },
            border,
        ),
        egui::StrokeKind::Inside,
    );
    if let (Some(from), Some(here)) = (hover_from, pos_of(b.id)) {
        let bar_x = if from < here {
            rect.right() + 2.0
        } else {
            rect.left() - 2.0
        };
        painter.line_segment(
            [
                pos2(bar_x, rect.top() + 4.0),
                pos2(bar_x, rect.bottom() - 4.0),
            ],
            Stroke::new(3.0_f32, b.color),
        );
    }

    painter.text(
        pos2(rect.left() + 10.0, rect.top() + head_y),
        egui::Align2::LEFT_TOP,
        &b.category,
        egui::FontId::proportional(9.5),
        if b.enabled { b.color } else { theme::MUTED },
    );
    let changes = host.unsaved(ui.ctx(), node);
    paint_title(
        ui,
        painter,
        pos2(rect.left() + 10.0, rect.top() + title_y),
        &b.name,
        12.5,
        if b.enabled { theme::TEXT } else { theme::MUTED },
        rect.width() - 18.0,
        !changes.is_empty(),
    );

    let show_vu = b.enabled && b.peak.is_some();
    if let Some(peak) = b.peak.filter(|_| b.enabled) {
        let vu = if compact {
            egui::Rect::from_min_max(
                pos2(rect.left() + 9.0, rect.bottom() - 8.0),
                pos2(rect.right() - 9.0, rect.bottom() - 4.0),
            )
        } else {
            egui::Rect::from_min_max(
                pos2(rect.left() + 9.0, rect.bottom() - 17.0),
                pos2(rect.right() - 9.0, rect.bottom() - 8.0),
            )
        };
        paint_inline_vu(painter, vu, peak, b.lit);
    }
    if let Some(m) = &info {
        if compact || show_vu {
            // Top right, left of the power dot (bottom band carries the name on compact or the VU meter).
            crate::widgets::paint_mapping_badges(
                painter,
                pos2(power_rect.left() - 2.0, rect.top() + head_y + 6.0),
                true,
                m.key.as_deref(),
                m.effective_midi(),
            );
        } else {
            crate::widgets::paint_mapping_badges(
                painter,
                pos2(rect.left() + 8.0, rect.bottom() - 11.5),
                false,
                m.key.as_deref(),
                m.effective_midi(),
            );
        }
    }
    if b.toggleable {
        // Switched on is a solid dot. A hollow grey ring is bypassed. `lit` (a loaded
        // model actually sounding) is stricter and was leaving an enabled amp looking off.
        painter.circle_filled(
            power_rect.center(),
            5.5,
            if b.enabled { b.color } else { theme::BG },
        );
        painter.circle_stroke(
            power_rect.center(),
            5.5,
            Stroke::new(
                if b.enabled { 2.0_f32 } else { 1.5_f32 },
                if b.enabled { b.color } else { theme::MUTED },
            ),
        );
    }

    if dragged {
        let ghost_ptr = ui.ctx().pointer_interact_pos().or(tdrag.pointer_pos);
        if let Some(ptr) = ghost_ptr {
            let layer = egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new((view.id_salt, "drag_ghost")),
            );
            let gp = ui.ctx().layer_painter(layer);
            let g = gp.layout_no_wrap(
                b.name.clone(),
                egui::FontId::proportional(12.0),
                theme::TEXT,
            );
            let offset = if touch_dragged {
                vec2(-g.size().x * 0.5, -42.0)
            } else {
                vec2(12.0, 10.0)
            };
            let grect = egui::Rect::from_min_size(ptr + offset, g.size() + vec2(18.0, 10.0));
            gp.rect_filled(
                grect,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(30, 34, 44, 235),
            );
            gp.rect_stroke(
                grect,
                CornerRadius::same(6),
                Stroke::new(1.5_f32, b.color),
                egui::StrokeKind::Inside,
            );
            gp.galley(grect.min + vec2(9.0, 5.0), g, theme::TEXT);
        }
    }

    resp.on_hover_text(super::unsaved::with_hover(&b.hover, &changes));
}

fn arrow_head(p: &egui::Painter, tip: egui::Pos2, stroke: Stroke) {
    p.line_segment([pos2(tip.x - 4.0, tip.y - 3.5), tip], stroke);
    p.line_segment([pos2(tip.x - 4.0, tip.y + 3.5), tip], stroke);
}

/// The small arrow between tiles inside a lane (full-size tile height).
pub fn small_arrow(ui: &mut egui::Ui) {
    arrow(ui, FlowDensity::Full.card_h());
}

fn arrow(ui: &mut egui::Ui, height: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, height), Sense::hover());
    let p = ui.painter();
    let y = r.center().y;
    let st = Stroke::new(1.4_f32, ARROW_COL);
    p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], st);
    arrow_head(p, pos2(r.right(), y), st);
}

/// A labelled live level bar for a card header ("Guitar In", "Rig Out"), as the INPUT and OUTPUT
/// cards show it.
pub fn level_meter(ui: &mut egui::Ui, label: &str, peak: f32, active: bool) {
    let size = vec2(104.0, 11.0);
    let text = egui::WidgetText::from(egui::RichText::new(label).size(11.0).color(theme::MUTED));
    let text = text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::FontId::proportional(11.0));
    let width = text.size().x + ui.spacing().item_spacing.x + size.x;
    let add = |ui: &mut egui::Ui| {
        ui.label(text);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        paint_inline_vu(ui.painter(), rect, peak, active);
    };
    // On phones, paint straight into the card's wrapping header so the meter wraps under the title,
    // with its name.
    if crate::layout::get(ui.ctx()).compact() {
        if ui.layout().main_wrap() && ui.available_size_before_wrap().x < width {
            ui.end_row();
        }
        add(ui);
    } else {
        ui.horizontal(add);
    }
}

/// Compact live level bar, as in the IN / OUT tiles.
pub fn paint_inline_vu(painter: &egui::Painter, rect: egui::Rect, peak: f32, active: bool) {
    painter.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(18, 20, 26));
    let db = if peak > 1e-5 {
        (20.0 * peak.log10()).clamp(-54.0, 0.0)
    } else {
        -54.0
    };
    let norm = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
    if norm > 0.005 {
        let fill_w = (rect.width() * norm).max(2.0);
        let fill_rect = egui::Rect::from_min_size(rect.min, vec2(fill_w, rect.height()));
        let col = if !active {
            Color32::from_rgb(70, 74, 84)
        } else if db > -3.0 {
            theme::ERR
        } else if db > -12.0 {
            theme::WARN
        } else {
            theme::OK
        };
        painter.rect_filled(fill_rect, CornerRadius::same(3), col);
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(0.8_f32, Color32::from_rgb(48, 52, 62)),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod card_width_tests {
    use super::*;

    #[test]
    fn phone_tiles_narrow_to_fit_three_a_row_and_other_windows_keep_theirs() {
        // A 412-point phone leaves about 388 for the chain.
        let w = serial_card_w(388.0, true);
        assert!((COMPACT_CARD_MIN_W..CARD_W).contains(&w), "{w}");
        let cols = (((388.0 - BUS_PAD * 2.0) + ARROW_W) / (w + ARROW_W)).floor();
        assert_eq!(cols, 3.0);
        assert_eq!(
            serial_card_w(388.0, false),
            CARD_W,
            "a narrow desktop chain is unchanged"
        );
        assert_eq!(
            serial_card_w(1200.0, true),
            CARD_W,
            "room for three already"
        );
        assert_eq!(
            serial_card_w(300.0, true),
            CARD_W,
            "too narrow for three readable tiles: two a row"
        );
    }

    #[test]
    fn touch_swipe_scrolls_and_hold_then_drag_reorders() {
        use crate::layout::{Layout, SizeClass};
        use crate::rig::model::{BlockTile, FlowLayout, FlowView, IoTile, NodeId, RigEvent};

        struct Collect(Vec<RigEvent>);
        impl FlowHost for Collect {
            fn event(&mut self, ev: RigEvent) {
                self.0.push(ev);
            }
        }

        let make_view = || FlowView {
            id_salt: "touch_flow_test",
            layout: FlowLayout::Serial,
            input: IoTile {
                tag: "INPUT".into(),
                badge: "".into(),
                title: "Guitar In".into(),
                color: theme::CYAN,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            output: IoTile {
                tag: "OUTPUT".into(),
                badge: "".into(),
                title: "Out".into(),
                color: theme::OK,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            blocks: (0..12)
                .map(|i| BlockTile {
                    id: i,
                    category: "FX".into(),
                    name: format!("Block {i}"),
                    color: theme::CYAN,
                    enabled: true,
                    lit: true,
                    lane: 0,
                    toggleable: true,
                    draggable: true,
                    peak: None,
                    hover: String::new(),
                })
                .collect(),
            selected: Some(NodeId::Block(0)),
        };

        let ctx = egui::Context::default();
        let phone = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(390.0, 260.0));
        let run_frame = |time: f64, events: Vec<egui::Event>| -> (Vec<RigEvent>, f32) {
            let mut host = Collect(Vec::new());
            let mut scroll_y = 0.0;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(phone),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    ctx.data_mut(|d| {
                        d.insert_temp(
                            egui::Id::new("openrig_layout"),
                            Layout {
                                class: SizeClass::Compact,
                                touch: true,
                                portrait: true,
                                size: phone.size(),
                            },
                        );
                    });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let out = egui::ScrollArea::vertical()
                            .id_salt("touch_flow_scroll")
                            .enable_scrolling(!touch_drag_active(ui.ctx()))
                            .show(ui, |ui| {
                                show_signal_flow(ui, &make_view(), &mut host);
                            });
                        scroll_y = out.state.offset.y;
                    });
                },
            );
            (host.0, scroll_y)
        };

        // Two initial layout passes: frame 0 measures content_is_too_large/interact_rect,
        // frame 1 registers ScrollArea's background drag-to-scroll hit rect for frame 2+.
        let _ = run_frame(0.0, vec![]);
        let _ = run_frame(0.1, vec![]);

        // 1. Immediate finger swipe starting directly on Block 0 (second tile in row 0) must scroll
        // the ScrollArea and NOT arm touch-drag or reorder anything.
        let tile0 = pos2(180.0, 40.0);
        let _ = run_frame(
            1.00,
            vec![
                egui::Event::PointerMoved(tile0),
                egui::Event::PointerButton {
                    pos: tile0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        let (ev1, y1) = run_frame(1.03, vec![egui::Event::PointerMoved(pos2(180.0, 10.0))]);
        let (ev2, y2) = run_frame(
            1.06,
            vec![
                egui::Event::PointerMoved(pos2(180.0, -40.0)),
                egui::Event::PointerButton {
                    pos: pos2(180.0, -40.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
        assert!(
            !touch_drag_active(&ctx),
            "immediate swipe must not arm touch-drag"
        );
        assert!(
            ev1.is_empty() && ev2.is_empty(),
            "immediate swipe must not trigger reorder/select"
        );
        assert!(
            y1 > 0.0 || y2 > 0.0,
            "ScrollArea must scroll on touch swipe over chain tile (y1={y1}, y2={y2})"
        );

        // Reset scroll to top by creating a fresh context for hold-and-drag reorder test.
        let ctx2 = egui::Context::default();
        let run2 = |time: f64, events: Vec<egui::Event>| -> Vec<RigEvent> {
            let mut host = Collect(Vec::new());
            let _ = ctx2.run(
                egui::RawInput {
                    screen_rect: Some(phone),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    ctx.data_mut(|d| {
                        d.insert_temp(
                            egui::Id::new("openrig_layout"),
                            Layout {
                                class: SizeClass::Compact,
                                touch: true,
                                portrait: true,
                                size: phone.size(),
                            },
                        );
                    });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("touch_flow_scroll_2")
                            .enable_scrolling(!touch_drag_active(ui.ctx()))
                            .show(ui, |ui| {
                                show_signal_flow(ui, &make_view(), &mut host);
                            });
                    });
                },
            );
            host.0
        };

        let _ = run2(0.0, vec![]);
        // Press on Block 0 (col 1, row 0) and hold for 0.36 s without moving.
        let _ = run2(
            2.00,
            vec![
                egui::Event::PointerMoved(tile0),
                egui::Event::PointerButton {
                    pos: tile0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        assert!(!touch_drag_active(&ctx2));
        let _ = run2(2.36, vec![egui::Event::PointerMoved(tile0)]);
        assert!(
            touch_drag_active(&ctx2),
            "holding >= 320 ms must arm touch-drag and pause ScrollArea"
        );

        // Drag onto Block 1 (col 2, row 0) and release.
        let tile1 = pos2(300.0, 40.0);
        let _ = run2(2.40, vec![egui::Event::PointerMoved(tile1)]);
        let drop_events = run2(
            2.45,
            vec![
                egui::Event::PointerMoved(tile1),
                egui::Event::PointerButton {
                    pos: tile1,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
        assert!(
            !touch_drag_active(&ctx2),
            "touch-drag must disarm on release"
        );
        assert!(
            drop_events.contains(&RigEvent::MoveOnto {
                block: 0,
                target: 1
            }),
            "hold-drag onto Block 1 must emit MoveOnto(0 -> 1), got {drop_events:?}"
        );

        // #41: Staying within the natural finger-jitter buffer (< 18 pt) after pickup must NOT
        // pop the context menu at 550 ms, and MUST open the menu once the +500 ms gap elapses (~850 ms).
        let jitter = pos2(tile0.x + 10.0, tile0.y - 6.0); // distance ~11.7 pt < TOUCH_DRAG_BUFFER (18 pt)
        let _ = run2(
            5.00,
            vec![
                egui::Event::PointerMoved(tile0),
                egui::Event::PointerButton {
                    pos: tile0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        let _ = run2(5.35, vec![egui::Event::PointerMoved(tile0)]);
        assert!(touch_drag_active(&ctx2), "350 ms hold arms drag");
        let _ = run2(5.60, vec![egui::Event::PointerMoved(jitter)]);
        assert!(
            touch_drag_active(&ctx2),
            "600 ms hold within jitter buffer must keep drag armed, not pop menu yet"
        );
        let _ = run2(5.90, vec![egui::Event::PointerMoved(jitter)]);
        assert!(
            !touch_drag_active(&ctx2),
            "holding +500 ms past pickup within jitter buffer opens menu & disarms drag"
        );
    }

    #[test]
    fn compact_portrait_chain_never_exceeds_viewport_width() {
        use crate::layout::{Layout, SizeClass};
        struct NoopHost;
        impl FlowHost for NoopHost {
            fn event(&mut self, _: RigEvent) {}
        }
        let view = FlowView {
            id_salt: "portrait_chain_test",
            layout: FlowLayout::Serial,
            input: IoTile {
                tag: "INPUT".into(),
                badge: "".into(),
                title: "Guitar In".into(),
                color: theme::CYAN,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            output: IoTile {
                tag: "OUTPUT".into(),
                badge: "".into(),
                title: "Out".into(),
                color: theme::OK,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            blocks: (0..12)
                .map(|i| BlockTile {
                    id: i,
                    category: "FX".into(),
                    name: format!("Block {i}"),
                    color: theme::CYAN,
                    enabled: true,
                    lit: true,
                    lane: 0,
                    toggleable: true,
                    draggable: true,
                    peak: None,
                    hover: String::new(),
                })
                .collect(),
            selected: Some(NodeId::Block(0)),
        };
        for width in [384.0_f32, 336.0, 264.0] {
            let ctx = egui::Context::default();
            let mut max_used_x = 0.0_f32;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(width, 700.0),
                )),
                ..Default::default()
            };
            // Run 3 frames so ScrollArea::vertical caches content_size from frame 1 (repro for #52).
            for _ in 0..3 {
                let _ = ctx.run(raw.clone(), |ctx| {
                    ctx.data_mut(|d| {
                        d.insert_temp(
                            egui::Id::new("openrig_layout"),
                            Layout {
                                class: SizeClass::Compact,
                                touch: true,
                                portrait: true,
                                size: vec2(width, 700.0),
                            },
                        );
                    });
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let max_w = ui.available_width();
                            egui::ScrollArea::vertical()
                                .id_salt(("portrait_chain_test", width as u32))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_max_width(max_w);
                                    flow_title_bar(
                                    ui,
                                    "Signal Flow (tap a block to edit · hold & drag to reorder)",
                                    &view,
                                    |ui| {
                                        let _ = ui.button("Split A/B");
                                    },
                                );
                                    let mut host = NoopHost;
                                    let _ = show_signal_flow_with(
                                        ui,
                                        &view,
                                        &mut host,
                                        FlowDensity::Full,
                                    );
                                    max_used_x = ui.min_rect().right();
                                });
                        });
                });
            }
            assert!(
                max_used_x <= width + 1.0,
                "portrait chain at {width} dp overflowed right edge: min_rect.right = {max_used_x}"
            );
        }
    }

    #[test]
    fn flow_title_bar_centers_label_vertically_between_controls_and_tiles() {
        struct NoopHost;
        impl FlowHost for NoopHost {
            fn event(&mut self, _: RigEvent) {}
        }
        let view = FlowView {
            id_salt: "title_center_test",
            layout: FlowLayout::Serial,
            input: IoTile {
                tag: "INPUT".into(),
                badge: "".into(),
                title: "Guitar In".into(),
                color: theme::CYAN,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            output: IoTile {
                tag: "OUTPUT".into(),
                badge: "".into(),
                title: "Out".into(),
                color: theme::OK,
                fill: theme::CARD,
                peak: 0.0,
                active: true,
                hover: String::new(),
            },
            blocks: vec![BlockTile {
                id: 0,
                category: "FX".into(),
                name: "Gate".into(),
                color: theme::CYAN,
                enabled: true,
                lit: true,
                lane: 0,
                toggleable: true,
                draggable: true,
                peak: None,
                hover: String::new(),
            }],
            selected: None,
        };
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(900.0, 400.0),
            )),
            ..Default::default()
        };
        let mut tiles_top = 0.0_f32;
        let out = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                flow_title_bar(ui, "Signal Flow", &view, |ui| {
                    let _ = ui.button("+ Add Block");
                });
                tiles_top = ui.cursor().top();
                let mut host = NoopHost;
                show_signal_flow(ui, &view, &mut host);
            });
        });
        let text_rect = |needle: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == needle => {
                        Some(s.shape.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing text {needle:?}"))
        };
        let active_text = text_rect("Active Only");
        let controls_bottom = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.contains(active_text.center()) && r.rect.height() < 40.0 => {
                    Some(r.rect.bottom())
                }
                _ => None,
            })
            .fold(active_text.bottom(), f32::max);
        let label_rect = text_rect("SIGNAL FLOW");
        let above = label_rect.top() - controls_bottom;
        let below = tiles_top - label_rect.bottom();
        assert!(
            (above - below).abs() <= 1.5,
            "SIGNAL FLOW label must be vertically centered: above={above:.2}, below={below:.2} (controls_bottom={controls_bottom:.2}, label={label_rect:?}, tiles_top={tiles_top:.2})"
        );
    }

    #[test]
    fn scene_tabs_bar_emits_select_and_add_and_hides_plus_at_max() {
        struct Rec(Vec<SceneTabEvent>);
        impl SceneTabHost for Rec {
            fn event(&mut self, ev: SceneTabEvent) {
                self.0.push(ev);
            }
        }
        let mk = |n: usize| -> Vec<SceneTab> {
            (0..n)
                .map(|i| SceneTab {
                    name: format!("Scene {}", i + 1),
                    raw_name: String::new(),
                    unsaved: i == 1,
                    is_startup: i == 0,
                    badges: Vec::new(),
                    hover: String::new(),
                })
                .collect()
        };
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 200.0))),
            ..Default::default()
        };
        let tabs2 = mk(2);
        let mut rec = Rec(Vec::new());
        let out = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                scene_tabs_bar(ui, "sc_test", &tabs2, 0, 4, 11, "Click to edit", &mut rec);
            });
        });
        let find_center = |shapes: &[egui::epaint::ClippedShape], needle: &str| {
            shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == needle => {
                    Some(s.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        let plus_pos = find_center(&out.shapes, "+").expect("+ button rendered when count < max");
        let s2_pos = find_center(&out.shapes, "Scene 2").expect("Scene 2 rendered");

        // Click Scene 2 -> Select(1)
        let click = |pos: egui::Pos2| -> Vec<SceneTabEvent> {
            let mut evs = Rec(Vec::new());
            for pressed in [true, false] {
                let mut r = raw.clone();
                r.events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ];
                let _ = ctx.run(r, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        scene_tabs_bar(ui, "sc_test", &tabs2, 0, 4, 11, "Click to edit", &mut evs);
                    });
                });
            }
            evs.0
        };
        assert_eq!(click(s2_pos), vec![SceneTabEvent::Select(1)]);
        assert_eq!(click(plus_pos), vec![SceneTabEvent::Add { copy_from: None }]);

        // At max_scenes (4), '+' button must NOT be rendered.
        let tabs4 = mk(4);
        let out4 = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                scene_tabs_bar(ui, "sc_test", &tabs4, 0, 4, 11, "", &mut rec);
            });
        });
        assert!(find_center(&out4.shapes, "+").is_none(), "+ must hide at max_scenes");
    }

    #[test]
    fn block_menu_emits_copy_paste_overwrite_paste_after_and_duplicate() {
        let click_label = |label: &str| {
            let ctx = egui::Context::default();
            let actions = BlockActions {
                copy_name: Some("Delay".into()),
                paste: Some("Reverb".into()),
                types: Vec::new(),
            };
            let chain = ChainActions {
                insert: Vec::new(),
                paste_after: Some("Reverb".into()),
                duplicate: true,
                remove: false,
            };
            let mut events = Vec::new();
            let mut chain_events = Vec::new();
            let mut mapping = None;
            let mut btn_center = None;
            let run = |events_in: Vec<egui::Event>,
                       ev: &mut Vec<RigEvent>,
                       cev: &mut Vec<ChainEvent>,
                       m: &mut Option<MappingAction>| {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
                    events: events_in,
                    ..Default::default()
                };
                ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let out = ui.vertical(|ui| {
                            block_menu(ui, &actions, &chain, None, 3, ev, cev, m);
                        });
                        let _ = out;
                    });
                })
            };
            let out = run(vec![], &mut events, &mut chain_events, &mut mapping);
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    if t.galley.text() == label {
                        btn_center = Some(s.shape.visual_bounding_rect().center());
                    }
                }
            }
            let pt = btn_center.unwrap_or_else(|| panic!("missing menu item {label:?}"));
            let _ = run(
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                &mut events,
                &mut chain_events,
                &mut mapping,
            );
            let _ = run(
                vec![egui::Event::PointerButton {
                    pos: pt,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                &mut events,
                &mut chain_events,
                &mut mapping,
            );
            (events, chain_events)
        };

        let (ev, _) = click_label("Copy Delay");
        assert!(ev.iter().any(|e| matches!(e, RigEvent::Copy(3))));
        let (ev, _) = click_label("Paste Reverb (Overwrite)");
        assert!(ev.iter().any(|e| matches!(e, RigEvent::Paste(3))));
        let (_, cev) = click_label("Paste Reverb After");
        assert_eq!(cev, vec![ChainEvent::PasteAfter(3)]);
        let (_, cev) = click_label("Duplicate Block");
        assert_eq!(cev, vec![ChainEvent::Duplicate(3)]);
    }
}
