//! Open context menus behave cleanly across touch and desktop (#41, ToneX One on Android):
//! Back closes them on every platform. On touch screens, a tap that lands outside an open menu
//! only closes it (egui on its own would also click whatever is underneath, which could select,
//! bypass or drag another block). On desktop with a mouse, clicking outside closes the open menu
//! and lets that click go straight through, so right-clicking another item opens its menu and
//! left-clicking activates the control underneath in one click.
//!
//! [`OutsideTapGuard::filter`] runs on the raw input before egui sees it (eframe's
//! `raw_input_hook`). Presses inside the menu, or inside a sub-menu or popup it opened, pass
//! untouched.

use eframe::egui;
use egui::menu::BarState;

/// egui keeps every context menu under this id (`egui::menu::CONTEXT_MENU_ID_STR`, crate-private).
fn context_menu_id() -> egui::Id {
    egui::Id::new("__egui::context_menu")
}

/// A context menu (right-click, long press, [`crate::adaptive::open_context_menu`]) is open.
pub fn context_menu_open(ctx: &egui::Context) -> bool {
    BarState::load(ctx, context_menu_id()).is_some()
}

/// Closes the open context menu. `true` if one was open.
pub fn close_context_menu(ctx: &egui::Context) -> bool {
    let id = context_menu_id();
    let mut bar = BarState::load(ctx, id);
    if bar.is_none() {
        return false;
    }
    **bar = None;
    bar.store(ctx, id);
    ctx.request_repaint();
    true
}

/// What Back closes before the app gets it: an open context menu, else an open popup (a combo
/// box's list). `true` if it closed something.
pub fn close_menu_on_back(ctx: &egui::Context) -> bool {
    if close_context_menu(ctx) {
        return true;
    }
    if ctx.memory(|m| m.any_popup_open()) {
        ctx.memory_mut(|m| m.close_popup());
        ctx.request_repaint();
        return true;
    }
    false
}

/// `pos` is on a menu, a sub-menu or a popup (egui's foreground layers), as drawn last frame.
fn on_menu(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    ctx.layer_id_at(pos).is_some_and(|l| {
        matches!(
            l.order,
            egui::Order::Foreground | egui::Order::Tooltip | egui::Order::Debug
        )
    })
}

/// Closes an open context menu on an outside press; on touch screens, also drops that press and
/// the rest of its gesture so closing a menu cannot accidentally hit a control underneath.
#[derive(Default)]
pub struct OutsideTapGuard {
    /// Inside a dropped touch gesture: its presses, releases and touches are dropped until it lets go.
    swallowing: bool,
}

impl OutsideTapGuard {
    pub fn filter(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if !self.swallowing && context_menu_open(ctx) {
            let touch_outside = raw.events.iter().any(|e| match e {
                egui::Event::Touch {
                    phase: egui::TouchPhase::Start,
                    pos,
                    ..
                } => !on_menu(ctx, *pos),
                _ => false,
            });
            let pointer_outside = raw.events.iter().any(|e| match e {
                egui::Event::PointerButton {
                    pos, pressed: true, ..
                } => !on_menu(ctx, *pos),
                _ => false,
            });
            if touch_outside || (pointer_outside && crate::layout::get(ctx).touch) {
                close_context_menu(ctx);
                self.swallowing = true;
            } else if pointer_outside {
                close_context_menu(ctx);
            }
        }
        if !self.swallowing {
            return;
        }
        let mut ended = false;
        raw.events.retain(|e| match e {
            egui::Event::PointerButton { pressed, .. } => {
                ended |= !*pressed;
                false
            }
            egui::Event::Touch { phase, .. } => {
                ended |= matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel);
                false
            }
            egui::Event::PointerGone => {
                ended = true;
                true
            }
            _ => true,
        });
        if ended {
            self.swallowing = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, PointerButton, Rect};

    /// One frame: a button filling the screen with a context menu; returns whether it was clicked.
    fn frame(
        ctx: &egui::Context,
        guard: &mut OutsideTapGuard,
        events: Vec<egui::Event>,
        open_menu_at: Option<egui::Pos2>,
    ) -> bool {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        guard.filter(ctx, &mut raw);
        let mut clicked = false;
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add_sized(ui.available_size(), egui::Button::new("block"));
                clicked = resp.clicked();
                if let Some(at) = open_menu_at {
                    crate::adaptive::open_context_menu(&resp, at);
                }
                resp.context_menu(|ui| {
                    let _ = ui.button("Bypass");
                    let _ = ui.button("Delete");
                });
            });
        });
        clicked
    }

    /// One frame with two side-by-side items (A on the left, B on the right), returning which
    /// item's context menu is open (`Some(0)` = A, `Some(1)` = B, `None` = closed) and clicks.
    fn two_item_frame(
        ctx: &egui::Context,
        guard: &mut OutsideTapGuard,
        events: Vec<egui::Event>,
        reverse_order: bool,
    ) -> (Option<usize>, [bool; 2]) {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        guard.filter(ctx, &mut raw);
        let mut open = None;
        let mut clicked = [false; 2];
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let order: [usize; 2] = if reverse_order { [1, 0] } else { [0, 1] };
                for idx in order {
                    let rect = if idx == 0 {
                        Rect::from_min_size(pos2(40.0, 40.0), vec2(200.0, 120.0))
                    } else {
                        Rect::from_min_size(pos2(340.0, 40.0), vec2(200.0, 120.0))
                    };
                    let resp = ui.put(rect, egui::Button::new(if idx == 0 { "A" } else { "B" }));
                    clicked[idx] = resp.clicked();
                    resp.context_menu(|ui| {
                        let _ = ui.button(if idx == 0 { "Menu A" } else { "Menu B" });
                    });
                    if resp.context_menu_opened() {
                        open = Some(idx);
                    }
                }
            });
        });
        (open, clicked)
    }

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        button_press(pos, PointerButton::Primary, pressed)
    }

    fn button_press(pos: egui::Pos2, button: PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Default::default(),
        }
    }

    fn touch_event(pos: egui::Pos2, phase: egui::TouchPhase) -> egui::Event {
        egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(1),
            phase,
            pos,
            force: None,
        }
    }

    #[test]
    fn a_touch_tap_outside_an_open_menu_only_closes_it() {
        let ctx = egui::Context::default();
        crate::layout::set(&ctx, crate::layout::Layout::classify(vec2(800.0, 600.0), true));
        let mut g = OutsideTapGuard::default();
        frame(&ctx, &mut g, vec![], Some(pos2(100.0, 100.0)));
        frame(&ctx, &mut g, vec![], None);
        assert!(context_menu_open(&ctx));
        // Simulated pointer click on touch layout: closes menu and swallows the tap.
        let at = pos2(600.0, 500.0);
        let clicked = frame(
            &ctx,
            &mut g,
            vec![egui::Event::PointerMoved(at), press(at, true)],
            None,
        ) | frame(&ctx, &mut g, vec![press(at, false)], None);
        assert!(
            !clicked,
            "the touch tap that closed the menu reached the block underneath"
        );
        assert!(!context_menu_open(&ctx));
        // The next tap is a normal one again.
        let clicked = frame(&ctx, &mut g, vec![press(at, true)], None)
            | frame(&ctx, &mut g, vec![press(at, false)], None);
        assert!(clicked);

        // Real Touch event even without touch layout: closes menu and swallows the gesture.
        let ctx = egui::Context::default();
        assert!(!crate::layout::get(&ctx).touch);
        let mut g = OutsideTapGuard::default();
        frame(&ctx, &mut g, vec![], Some(pos2(100.0, 100.0)));
        frame(&ctx, &mut g, vec![], None);
        assert!(context_menu_open(&ctx));
        let clicked = frame(
            &ctx,
            &mut g,
            vec![touch_event(at, egui::TouchPhase::Start), press(at, true)],
            None,
        ) | frame(
            &ctx,
            &mut g,
            vec![touch_event(at, egui::TouchPhase::End), press(at, false)],
            None,
        );
        assert!(!clicked);
        assert!(!context_menu_open(&ctx));
    }

    #[test]
    fn desktop_left_click_outside_closes_menu_and_clicks_underneath() {
        let ctx = egui::Context::default();
        let mut g = OutsideTapGuard::default();
        let a_pt = pos2(120.0, 100.0);
        let b_pt = pos2(420.0, 100.0);
        // Warm up widget rects, then open menu on A with right-click.
        two_item_frame(&ctx, &mut g, vec![], false);
        two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(a_pt), button_press(a_pt, PointerButton::Secondary, true)], false);
        let (open, _) = two_item_frame(&ctx, &mut g, vec![button_press(a_pt, PointerButton::Secondary, false)], false);
        assert_eq!(open, Some(0));
        assert!(context_menu_open(&ctx));

        // Left-click B directly: closes menu A AND clicks B in one click.
        let (_, c1) = two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(b_pt), press(b_pt, true)], false);
        let (open, c2) = two_item_frame(&ctx, &mut g, vec![press(b_pt, false)], false);
        assert_eq!(open, None);
        assert!(!context_menu_open(&ctx));
        assert!(c1[1] || c2[1], "left-click on B must register while closing menu A");
    }

    #[test]
    fn desktop_right_click_switches_context_menu_in_one_click() {
        for reverse in [false, true] {
            let ctx = egui::Context::default();
            let mut g = OutsideTapGuard::default();
            let a_pt = pos2(120.0, 100.0);
            let b_pt = pos2(420.0, 100.0);
            let empty_pt = pos2(700.0, 500.0);

            // Warm up widget rects, then open menu A.
            two_item_frame(&ctx, &mut g, vec![], reverse);
            two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(a_pt), button_press(a_pt, PointerButton::Secondary, true)], reverse);
            let (open, _) = two_item_frame(&ctx, &mut g, vec![button_press(a_pt, PointerButton::Secondary, false)], reverse);
            assert_eq!(open, Some(0), "reverse={reverse}: initial menu A");

            // Right-click B directly: closes A AND opens B.
            two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(b_pt), button_press(b_pt, PointerButton::Secondary, true)], reverse);
            let (open, _) = two_item_frame(&ctx, &mut g, vec![button_press(b_pt, PointerButton::Secondary, false)], reverse);
            assert_eq!(open, Some(1), "reverse={reverse}: right-click B must switch straight from A to B");

            // Right-click A back from B: closes B AND opens A.
            two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(a_pt), button_press(a_pt, PointerButton::Secondary, true)], reverse);
            let (open, _) = two_item_frame(&ctx, &mut g, vec![button_press(a_pt, PointerButton::Secondary, false)], reverse);
            assert_eq!(open, Some(0), "reverse={reverse}: right-click A must switch straight from B to A");

            // Right-click empty space: closes menu A cleanly with nothing open.
            two_item_frame(&ctx, &mut g, vec![egui::Event::PointerMoved(empty_pt), button_press(empty_pt, PointerButton::Secondary, true)], reverse);
            let (open, _) = two_item_frame(&ctx, &mut g, vec![button_press(empty_pt, PointerButton::Secondary, false)], reverse);
            assert_eq!(open, None, "reverse={reverse}: right-click empty space closes menu");
            assert!(!context_menu_open(&ctx));
        }
    }

    #[test]
    fn a_tap_inside_the_menu_still_works() {
        let ctx = egui::Context::default();
        let mut g = OutsideTapGuard::default();
        frame(&ctx, &mut g, vec![], Some(pos2(100.0, 100.0)));
        frame(&ctx, &mut g, vec![], None);
        // Just inside the menu's first entry: not dropped.
        let mut raw = egui::RawInput {
            events: vec![press(pos2(110.0, 110.0), true)],
            ..Default::default()
        };
        g.filter(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 1);
        assert!(!g.swallowing);
    }

    #[test]
    fn back_closes_an_open_menu_first() {
        let ctx = egui::Context::default();
        let mut g = OutsideTapGuard::default();
        assert!(
            !close_menu_on_back(&ctx),
            "nothing open: Back goes to the app"
        );
        frame(&ctx, &mut g, vec![], Some(pos2(100.0, 100.0)));
        assert!(close_menu_on_back(&ctx));
        assert!(!context_menu_open(&ctx));
    }
}
