//! The inspector stack under the signal flow: one card per node, in signal order, filtered by
//! All / Active Only / Focused. The app draws each card's body; this module owns the order, the
//! filtering, scrolling to the selection, and the shared card look (frame, header, rows).

use super::model::{FlowView, InspectorFilter, NodeId};
use crate::theme;
use eframe::egui::{self, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// The app draws one inspector card (use [`card_frame`] and [`card_header`] for the shared look).
pub trait InspectorHost {
    fn card(&mut self, ui: &mut egui::Ui, node: NodeId) -> egui::Response;
}

/// "View: Focused · Active Only · All": which cards the inspector stack below shows. Drawn right
/// above [`show_inspector_stack`], the thing it filters.
pub fn inspector_view_bar(ui: &mut egui::Ui, filter: &mut InspectorFilter) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("View:").size(11.0).color(theme::MUTED));
        ui.selectable_value(filter, InspectorFilter::SelectedOnly, "Focused")
            .on_hover_text("Show only the clicked tile below");
        ui.selectable_value(filter, InspectorFilter::ActiveOnly, "Active Only")
            .on_hover_text("Show only IN, enabled blocks, and OUT below");
        ui.selectable_value(filter, InspectorFilter::All, "All");
    });
}

/// Where the anchor card sat in the stack's content last frame (see [`show_inspector_stack`]).
#[derive(Clone, Copy)]
struct ScrollAnchor {
    node: NodeId,
    content_y: f32,
    /// Its distance from the top of the view (content_y minus the scroll offset then).
    view_y: f32,
}

/// Draws every visible card in signal order. `scroll_to_selected` is cleared once the selected
/// card has been scrolled into view.
///
/// Scroll anchoring: the selected card (or, when it is off screen, the top card in view) keeps
/// its place on screen when the cards above it change, e.g. on a preset switch where other blocks
/// are on or off. Only layout changes are compensated, so the user's own scrolling is untouched;
/// the corrected frame is drawn again before it is shown, so nothing visibly jumps.
pub fn show_inspector_stack(ui: &mut egui::Ui, view: &FlowView, filter: InspectorFilter, scroll_to_selected: &mut bool, host: &mut dyn InspectorHost) {
    let anchor_id = egui::Id::new((view.id_salt, "inspector_stack_anchor"));
    let offset_id = anchor_id.with("offset");
    let prev: Option<ScrollAnchor> = ui.ctx().data(|d| d.get_temp(anchor_id));
    let pending_offset: Option<f32> = ui.ctx().data_mut(|d| d.remove_temp(offset_id));

    let mut area = egui::ScrollArea::vertical().id_salt((view.id_salt, "inspector_stack")).auto_shrink(false);
    if let Some(y) = pending_offset {
        area = area.vertical_scroll_offset(y);
    }
    let mut cards: Vec<(NodeId, egui::Rect)> = Vec::new();
    let mut origin = 0.0_f32;
    let mut scrolled_to_selected = false;
    let out = area.show(ui, |ui| {
        origin = ui.min_rect().top();
        for node in view.signal_order() {
            let selected = view.selected == Some(node);
            let visible = match filter {
                InspectorFilter::All => true,
                InspectorFilter::SelectedOnly => selected,
                InspectorFilter::ActiveOnly => match node {
                    NodeId::Block(id) => selected || view.block(id).is_some_and(|b| b.enabled),
                    _ => true,
                },
            };
            if !visible {
                continue;
            }
            let resp = host.card(ui, node);
            cards.push((node, resp.rect));
            if selected && *scroll_to_selected {
                resp.scroll_to_me(Some(egui::Align::TOP));
                *scroll_to_selected = false;
                scrolled_to_selected = true;
            }
            ui.add_space(10.0);
        }
    });
    if scrolled_to_selected {
        ui.ctx().data_mut(|d| d.remove::<ScrollAnchor>(anchor_id));
        return;
    }

    let offset = out.state.offset.y;
    let view_rect = out.inner_rect;
    let content_y = |r: &egui::Rect| r.top() - origin;

    // The anchor moved within the content (cards above it changed): scroll by the same amount.
    if let Some(a) = prev {
        if let Some((_, r)) = cards.iter().find(|(n, _)| *n == a.node) {
            let y = content_y(r);
            // Only a layout change moves the anchor within the content; then put it back at its
            // place in the view (the offset itself may already have been clamped to shorter content).
            let max = (out.content_size.y - view_rect.height()).max(0.0);
            let target = (y - a.view_y).clamp(0.0, max);
            if (y - a.content_y).abs() > 0.5 && (target - offset).abs() > 0.5 {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(anchor_id, ScrollAnchor { node: a.node, content_y: y, view_y: a.view_y });
                    d.insert_temp(offset_id, target);
                });
                ui.ctx().request_discard("inspector scroll anchor");
                return;
            }
        }
    }

    let in_view = |r: &egui::Rect| r.bottom() > view_rect.top() && r.top() < view_rect.bottom();
    let anchor = cards
        .iter()
        .find(|(n, r)| view.selected == Some(*n) && in_view(r))
        .or_else(|| cards.iter().find(|(_, r)| r.bottom() > view_rect.top() + 1.0));
    ui.ctx().data_mut(|d| match anchor {
        Some((node, r)) => d.insert_temp(anchor_id, ScrollAnchor { node: *node, content_y: content_y(r), view_y: content_y(r) - offset }),
        None => d.remove::<ScrollAnchor>(anchor_id),
    });
}

/// The shared card frame: highlighted in `color` while selected.
pub fn card_frame(selected: bool, color: Color32) -> egui::Frame {
    egui::Frame::default()
        .fill(theme::PANEL)
        .corner_radius(CornerRadius::same(12))
        .stroke(if selected { Stroke::new(1.5_f32, color) } else { Stroke::new(1.0_f32, Color32::from_rgb(45, 48, 56)) })
        .inner_margin(egui::Margin::symmetric(16, 12))
}

/// Colour bar + small overline + big title, as every card starts. Call inside a horizontal row
/// so controls (ON button, model picker…) can follow it.
pub fn card_header(ui: &mut egui::Ui, color: Color32, lit: bool, overline: &str, title: &str) {
    let (bar, _) = ui.allocate_exact_size(vec2(5.0, 30.0), Sense::hover());
    ui.painter().rect_filled(bar, CornerRadius::same(3), if lit { color } else { theme::MUTED });
    ui.vertical(|ui| {
        ui.label(RichText::new(overline).size(10.0).color(theme::MUTED));
        ui.label(RichText::new(title).size(16.5).strong().color(if lit { theme::TEXT } else { theme::MUTED }));
    });
}

/// True when the card was clicked anywhere (select it).
pub fn clicked_inside(ui: &egui::Ui, resp: &egui::Response) -> bool {
    resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked())
}

/// Fixed-width flush-left label vertically centred to match adjacent sliders / controls.
pub fn left_label(ui: &mut egui::Ui, width: f32, text: RichText) {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(ui, Some(egui::TextWrapMode::Truncate), width, egui::TextStyle::Body);
    let row_h = ui.spacing().interact_size.y.max(galley.size().y);
    let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
}

/// A single-line label vertically centred in the standard control row height, so labels in a
/// `horizontal_wrapped` row sit level with pills, combo boxes and sliders.
pub fn inline_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
    let row_h = ui.spacing().interact_size.y.max(galley.size().y + ui.spacing().button_padding.y * 2.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
    resp
}

/// The ON / Bypassed button every block card has.
pub fn on_button(ui: &mut egui::Ui, enabled: bool, color: Color32) -> egui::Response {
    let label = if enabled { "ON" } else { "Bypassed" };
    ui.add(egui::Button::new(RichText::new(label).color(if enabled { color } else { theme::MUTED })).min_size(vec2(76.0, 26.0)))
}

/// A card body line in muted text (explanations, "not available yet"…).
pub fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(theme::MUTED));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::model::{BlockTile, FlowLayout, IoTile};
    use std::cell::Cell;

    fn io(tag: &str) -> IoTile {
        IoTile { tag: tag.into(), title: tag.into(), badge: String::new(), color: Color32::GRAY, fill: Color32::BLACK, peak: 0.0, active: false, hover: String::new() }
    }

    fn view(enabled: &[bool], selected: NodeId) -> FlowView {
        let blocks = enabled
            .iter()
            .enumerate()
            .map(|(id, &en)| BlockTile {
                id,
                lane: 0,
                category: String::new(),
                name: String::new(),
                color: Color32::GRAY,
                enabled: en,
                lit: en,
                toggleable: true,
                draggable: true,
                hover: String::new(),
            })
            .collect();
        FlowView { id_salt: "test", input: io("IN"), output: io("OUT"), blocks, layout: FlowLayout::Serial, selected: Some(selected) }
    }

    /// Fixed-height cards (taller for even blocks, like real cards of different kinds); records
    /// where `probe`'s card lands on screen.
    struct Cards<'a> {
        probe: NodeId,
        top: &'a Cell<f32>,
    }
    impl InspectorHost for Cards<'_> {
        fn card(&mut self, ui: &mut egui::Ui, node: NodeId) -> egui::Response {
            let h = match node {
                NodeId::Block(i) if i % 2 == 0 => 260.0,
                NodeId::Block(_) => 140.0,
                _ => 120.0,
            };
            let r = ui.allocate_response(vec2(ui.available_width(), h), Sense::hover());
            if node == self.probe {
                self.top.set(r.rect.top());
            }
            r
        }
    }

    /// Runs one frame (with eframe's discard re-pass) and returns where `probe`'s card is on screen.
    fn frame(ctx: &egui::Context, t: &mut f64, v: &FlowView, scroll: &mut bool, probe: NodeId) -> f32 {
        *t += 1.0 / 60.0;
        let top = Cell::new(f32::NAN);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            time: Some(*t),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_inspector_stack(ui, v, InspectorFilter::ActiveOnly, scroll, &mut Cards { probe, top: &top });
            });
        });
        top.get()
    }

    #[test]
    fn selected_card_keeps_its_place_when_cards_above_change() {
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let sel = NodeId::Block(9);
        let preset_a = view(&[true, true, true, false, false, true, true, false, true, true, true, true], sel);
        // Preset B: more blocks on above the selected one, so its card moves down in the content.
        let preset_b = view(&[true; 12], sel);
        let mut scroll = true;
        let mut before = f32::NAN;
        for _ in 0..60 {
            before = frame(&ctx, &mut t, &preset_a, &mut scroll, sel);
        }
        assert!(before.is_finite() && (0.0..600.0).contains(&before), "selected card scrolled into view: {before}");
        let mut no_scroll = false;
        let switched = frame(&ctx, &mut t, &preset_b, &mut no_scroll, sel);
        let settled = frame(&ctx, &mut t, &preset_b, &mut no_scroll, sel);
        assert!((switched - before).abs() < 1.0, "switch frame: {before} -> {switched}");
        assert!((settled - before).abs() < 1.0, "next frame: {before} -> {settled}");
        let back = frame(&ctx, &mut t, &preset_a, &mut no_scroll, sel);
        assert!((back - before).abs() < 1.0, "back to A: {before} -> {back}");
    }
}
