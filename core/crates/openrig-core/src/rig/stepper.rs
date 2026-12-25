//! The Previous / Next block bar of a phone's Edit pane, where the chain isn't on screen: it steps
//! through the blocks in signal order, sits at the bottom within thumb's reach on touch, and moves
//! to the other end of the pane with its arrow button.

use super::NodeId;
use crate::layout;
use eframe::egui::{self, vec2, Align, Layout, RichText, TextWrapMode};

const GAP: f32 = 4.0;

/// Draws `body` with the bar above or below it; on a wider window only `body`. `nodes` is the chain
/// in signal order, with names. Returns the block to go to when the user stepped.
pub fn with_block_stepper(
    ui: &mut egui::Ui,
    id_salt: &str,
    nodes: &[(NodeId, String)],
    selected: Option<NodeId>,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<NodeId> {
    let layout = layout::get(ui.ctx());
    if !layout.compact() {
        body(ui);
        return None;
    }
    let dock_id = egui::Id::new(("openrig_block_stepper_bottom", id_salt));
    let bottom = ui.ctx().data(|d| d.get_temp::<bool>(dock_id)).unwrap_or(layout.touch);
    let bar_h = if layout.touch { layout.target().min(36.0) } else { 26.0 };
    if !bottom {
        let step = bar(ui, dock_id, bar_h, nodes, selected, false);
        ui.add_space(GAP);
        body(ui);
        return step;
    }
    let body_size = vec2(ui.available_width(), (ui.available_height() - bar_h - 2.0 * GAP).max(120.0));
    ui.allocate_ui_with_layout(body_size, Layout::top_down(Align::LEFT), |ui| {
        // The bar stays put when a card is shorter than the pane.
        ui.set_min_size(body_size);
        body(ui);
    });
    ui.add_space(GAP);
    bar(ui, dock_id, bar_h, nodes, selected, true)
}

fn bar(ui: &mut egui::Ui, dock_id: egui::Id, h: f32, nodes: &[(NodeId, String)], selected: Option<NodeId>, at_bottom: bool) -> Option<NodeId> {
    let here = nodes.iter().position(|(n, _)| Some(*n) == selected).unwrap_or(0);
    let previous = here.checked_sub(1).and_then(|i| nodes.get(i));
    let next = nodes.get(here + 1);
    let mut step = None;
    ui.horizontal(|ui| {
        let w = ((ui.available_width() - h - 12.0) * 0.5).max(72.0);
        let mut button = |ui: &mut egui::Ui, node: Option<&(NodeId, String)>, label: String| {
            let button = egui::Button::new(RichText::new(label).size(11.5)).min_size(vec2(w, h)).wrap_mode(TextWrapMode::Truncate);
            // Exactly this wide: a long name is cut short instead of pushing the rest off screen.
            let clicked = ui.add_enabled_ui(node.is_some(), |ui| ui.add_sized(vec2(w, h), button).clicked()).inner;
            if clicked {
                step = node.map(|(n, _)| *n);
            }
        };
        button(ui, previous, previous.map_or("< Prev".into(), |(_, name)| format!("< {name}")));
        button(ui, next, next.map_or("Next >".into(), |(_, name)| format!("{name} >")));
        let (arrow, hover) = match at_bottom {
            true => ("↑", "Move Prev/Next bar to top"),
            false => ("↓", "Move Prev/Next bar to bottom"),
        };
        if ui.add(egui::Button::new(RichText::new(arrow).size(13.0)).min_size(vec2(h, h))).on_hover_text(hover).clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(dock_id, !at_bottom));
        }
    });
    step
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

    fn nodes() -> Vec<(NodeId, String)> {
        vec![
            (NodeId::Input, "Input".into()),
            (NodeId::Block(3), "A block with a name that is much too long for half a phone".into()),
            (NodeId::Output, "Output".into()),
        ]
    }

    /// One click at `at` in a window `size` big, then what the bar said.
    fn click(ctx: &egui::Context, size: egui::Vec2, at: Pos2, selected: NodeId) -> Option<NodeId> {
        let mut step = None;
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                layout::publish(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let to = with_block_stepper(ui, "test", &nodes(), Some(selected), |ui| {
                        ui.label("body");
                    });
                    assert!(ui.min_rect().right() <= size.x, "{:?}", ui.min_rect());
                    step = step.or(to);
                });
            });
        }
        step
    }

    #[test]
    fn a_phone_steps_through_the_chain_and_stops_at_its_ends() {
        let ctx = egui::Context::default();
        let phone = vec2(400.0, 800.0);
        let (previous, next, move_it) = (pos2(60.0, 20.0), pos2(250.0, 20.0), pos2(380.0, 20.0));
        assert_eq!(click(&ctx, phone, next, NodeId::Input), Some(NodeId::Block(3)));
        assert_eq!(click(&ctx, phone, previous, NodeId::Block(3)), Some(NodeId::Input));
        assert_eq!(click(&ctx, phone, next, NodeId::Block(3)), Some(NodeId::Output));
        assert_eq!(click(&ctx, phone, previous, NodeId::Input), None);
        assert_eq!(click(&ctx, phone, next, NodeId::Output), None);
        // To the bottom and back in reach there.
        assert_eq!(click(&ctx, phone, move_it, NodeId::Input), None);
        assert_eq!(click(&ctx, phone, next, NodeId::Input), None, "the bar left the top");
        assert_eq!(click(&ctx, phone, pos2(250.0, 775.0), NodeId::Input), Some(NodeId::Block(3)));
    }

    #[test]
    fn a_wide_window_shows_only_the_body() {
        assert_eq!(click(&egui::Context::default(), vec2(1400.0, 900.0), pos2(250.0, 20.0), NodeId::Input), None);
    }
}
