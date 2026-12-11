//! The rig body under the toolbar: the signal flow on top, the inspector below, and a divider
//! between them the user can drag.
//!
//! On its own the split keeps the inspector in charge of the height: the chain keeps full-size
//! tiles only while it takes at most [`AUTO_SHARE`] of the body, otherwise it switches to compact
//! tiles (same widths, so it wraps the same way). Dragging the divider sets the chain's share
//! (remembered in [`crate::ui_prefs`]); a chain taller than that scrolls. Double-click the divider
//! to go back to automatic.
//!
//! ```ignore
//! let split = rig::FlowSplit::begin(ui, view.id_salt);
//! split.top(ui, |ui, density| {
//!     rig::flow_title_row(ui, "Signal Flow", |_| {});
//!     rig::show_signal_flow_with(ui, &view, &mut my_flow_host, density)
//! });
//! split.bottom(ui, |ui| {
//!     rig::inspector_view_bar(ui, &mut filter);
//!     rig::show_inspector_stack(ui, &view, filter, &mut scroll, &mut my_cards);
//! });
//! ```

use super::flow::{FlowDensity, FlowMetrics};
use crate::{theme, ui_prefs};
use eframe::egui::{self, pos2, vec2, CornerRadius, Sense, Stroke};

/// While full-size tiles take at most this share of the rig body, they stay full-size.
pub const AUTO_SHARE: f32 = 0.30;
/// In automatic mode a chain taller than this share scrolls.
const AUTO_MAX_SHARE: f32 = 0.45;
const HANDLE_H: f32 = 12.0;
const MIN_FLOW: f32 = 64.0;
const MIN_INSPECTOR: f32 = 160.0;

/// What the top area looked like last frame: its content height and the flow inside it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Measured {
    top_h: f32,
    flow: FlowMetrics,
}

impl Measured {
    fn top_h_at(&self, d: FlowDensity) -> f32 {
        self.top_h + self.flow.height_at(d) - self.flow.height
    }
}

/// How this frame's split is laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plan {
    density: FlowDensity,
    /// Most height the top area may take.
    max_top: f32,
    /// The user placed the divider: the top area takes exactly `max_top`, so the divider stays
    /// under the pointer while dragging (automatic mode shrinks the area to its content).
    fill: bool,
}

fn plan(avail: f32, m: Option<Measured>, user_share: Option<f32>) -> Plan {
    let inspector_floor = MIN_INSPECTOR.min(avail * 0.5);
    let ceiling = (avail - inspector_floor).max(MIN_FLOW);
    let Some(m) = m else {
        // Nothing measured yet: draw full-size once to measure (that frame is discarded).
        return Plan { density: FlowDensity::Full, max_top: (avail * AUTO_MAX_SHARE).max(MIN_FLOW), fill: false };
    };
    let full = m.top_h_at(FlowDensity::Full);
    match user_share {
        None => {
            let density = if full <= avail * AUTO_SHARE { FlowDensity::Full } else { FlowDensity::Compact };
            Plan { density, max_top: (avail * AUTO_MAX_SHARE).clamp(MIN_FLOW, ceiling), fill: false }
        }
        Some(share) => {
            // Never taller than the full-size chain: below that the divider follows the pointer,
            // and the tiles turn full-size as soon as they fit.
            let target = (share * avail).clamp(MIN_FLOW, ceiling).min(full.max(MIN_FLOW));
            let density = if full <= target + 0.5 { FlowDensity::Full } else { FlowDensity::Compact };
            Plan { density, max_top: target, fill: true }
        }
    }
}

/// Lays out the flow / inspector split for one frame: call [`Self::top`] then [`Self::bottom`].
pub struct FlowSplit {
    salt: &'static str,
    id: egui::Id,
    body_top: f32,
    avail: f32,
    plan: Plan,
    measured: Option<Measured>,
    user_share: Option<f32>,
}

impl FlowSplit {
    /// Starts the split in the space left in `ui`; `salt` names the screen (e.g. the
    /// [`super::FlowView::id_salt`]) and keys the remembered divider position.
    pub fn begin(ui: &mut egui::Ui, salt: &'static str) -> Self {
        let id = egui::Id::new((salt, "flow_split"));
        let body = ui.available_rect_before_wrap();
        let avail = (body.height() - HANDLE_H).max(0.0);
        let measured: Option<Measured> = ui.ctx().data(|d| d.get_temp(id));
        let user_share = ui_prefs::get(ui.ctx()).flow_split.get(salt).copied();
        let plan = plan(avail, measured, user_share);
        Self { salt, id, body_top: body.top(), avail, plan, measured, user_share }
    }

    /// The tile density the flow is drawn in this frame.
    pub fn density(&self) -> FlowDensity {
        self.plan.density
    }

    /// The top area: draw the flow's title row and [`super::show_signal_flow_with`] in the given
    /// density, and return its [`FlowMetrics`].
    pub fn top(&self, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, FlowDensity) -> FlowMetrics) {
        let density = self.plan.density;
        let mut flow = FlowMetrics::default();
        let out = egui::ScrollArea::vertical()
            .id_salt(self.id.with("scroll"))
            .max_height(self.plan.max_top)
            .auto_shrink([false, !self.plan.fill])
            .enable_scrolling(!super::flow::touch_drag_active(ui.ctx()))
            .show(ui, |ui| flow = add(ui, density));
        let m = Measured { top_h: out.content_size.y, flow };
        if self.measured != Some(m) {
            ui.ctx().data_mut(|d| d.insert_temp(self.id, m));
            // Redo the frame before it is shown if the new measurement changes the layout.
            if plan(self.avail, Some(m), self.user_share) != self.plan {
                ui.ctx().request_discard("flow split re-plan");
            }
        }
    }

    /// The divider, then the inspector in the rest of the height.
    pub fn bottom<R>(self, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        self.divider(ui);
        add(ui)
    }

    fn divider(&self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), HANDLE_H), Sense::click_and_drag());
        let resp = resp.on_hover_text("Drag to give the chain or the settings more room · double-click: automatic");
        let active = resp.hovered() || resp.dragged();
        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if resp.double_clicked() {
            ui_prefs::update(ui.ctx(), |p| p.flow_split.remove(self.salt));
        } else if resp.dragged() {
            if let Some(y) = ui.ctx().pointer_interact_pos().map(|p| p.y) {
                if self.avail > 1.0 {
                    let share = ((y - self.body_top - HANDLE_H * 0.5) / self.avail).clamp(0.05, 0.95);
                    ui_prefs::update(ui.ctx(), |p| p.flow_split.insert(self.salt.to_string(), share));
                }
            }
        }
        let p = ui.painter();
        let y = rect.center().y;
        let line = if active { theme::MUTED } else { theme::MUTED.gamma_multiply(0.35) };
        p.line_segment([pos2(rect.left() + 4.0, y), pos2(rect.right() - 4.0, y)], Stroke::new(1.0_f32, line));
        let grip = egui::Rect::from_center_size(pos2(rect.center().x, y), vec2(if active { 54.0 } else { 40.0 }, 4.0));
        p.rect_filled(grip, CornerRadius::same(2), if active { theme::TEXT } else { theme::MUTED.gamma_multiply(0.8) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(full_flow: f32, rows: u32) -> Measured {
        Measured { top_h: 30.0 + full_flow, flow: FlowMetrics { density: FlowDensity::Full, height: full_flow, tile_rows: rows, row_gaps: rows.saturating_sub(1), lanes: 0 } }
    }

    #[test]
    fn tall_screens_keep_full_tiles() {
        // 2 rows (158 px + 30 px title) in an 850 px body: 22 %.
        assert_eq!(plan(850.0, Some(m(158.0, 2)), None).density, FlowDensity::Full);
    }

    #[test]
    fn short_screens_go_compact() {
        // 1080p at 150 %: 3 rows in a ~470 px body.
        let p = plan(470.0, Some(m(248.0, 3)), None);
        assert_eq!(p.density, FlowDensity::Compact);
        assert!(m(248.0, 3).top_h_at(FlowDensity::Compact) < 470.0 * AUTO_MAX_SHARE);
    }

    #[test]
    fn compact_height_is_exact() {
        // 3 rows: 3 × (68 − 44) + 2 × (22 − 14) = 88 px shorter.
        assert_eq!(m(248.0, 3).top_h_at(FlowDensity::Compact), 30.0 + 248.0 - 88.0);
    }

    #[test]
    fn parallel_lanes_shrink_too() {
        // 4 lanes of one row: 4 × (68 − 44) + 4 × (24 − 12) = 144 px shorter.
        let f = FlowMetrics { density: FlowDensity::Full, height: 376.0, tile_rows: 4, row_gaps: 0, lanes: 4 };
        assert_eq!(f.height_at(FlowDensity::Compact), 376.0 - 144.0);
        assert_eq!(f.height_at(FlowDensity::Compact) - 376.0 + 376.0, Measured { top_h: 376.0, flow: f }.top_h_at(FlowDensity::Compact));
    }

    #[test]
    fn dragged_divider_wins_and_keeps_room_for_settings() {
        let p = plan(600.0, Some(m(158.0, 2)), Some(0.9));
        assert_eq!(p.density, FlowDensity::Full);
        assert!(p.max_top <= 600.0 - MIN_INSPECTOR);
        assert_eq!(plan(600.0, Some(m(158.0, 2)), Some(0.15)).density, FlowDensity::Compact);
        // Between the compact and full heights the area is exactly where the user dropped it.
        let mid = plan(600.0, Some(m(158.0, 2)), Some(160.0 / 600.0));
        assert_eq!((mid.density, mid.fill), (FlowDensity::Compact, true));
        assert!((mid.max_top - 160.0).abs() < 0.01);
        // Dragged past the full-size chain: no empty space below it.
        assert_eq!(plan(600.0, Some(m(158.0, 2)), Some(0.6)).max_top, 30.0 + 158.0);
    }
}
