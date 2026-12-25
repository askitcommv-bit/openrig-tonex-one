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
        crate::widgets::choice_label(ui, "View:");
        crate::widgets::choice(ui, filter, InspectorFilter::SelectedOnly, "Focused")
            .on_hover_text("Show only the clicked tile below");
        crate::widgets::choice(ui, filter, InspectorFilter::ActiveOnly, "Active Only")
            .on_hover_text("Show only IN, enabled blocks, and OUT below");
        crate::widgets::choice(ui, filter, InspectorFilter::All, "All");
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

/// Draws every visible card in signal order. `scroll_to_selected`: a tile was clicked; its card is
/// shown, also when "Active Only" would hide it, and scrolled into view, which clears this.
/// `view.selected` must be the clicked tile already: an app that selects while it draws the flow
/// has to update the view before it draws this.
///
/// Scroll anchoring: the selected card (or, when it is off screen, the top card in view) keeps
/// its place on screen when the cards above it change, e.g. on a preset switch where other blocks
/// are on or off. Only layout changes are compensated, so the user's own scrolling is untouched;
/// the corrected frame is drawn again before it is shown, so nothing visibly jumps.
pub fn show_inspector_stack(
    ui: &mut egui::Ui,
    view: &FlowView,
    filter: InspectorFilter,
    scroll_to_selected: &mut bool,
    host: &mut dyn InspectorHost,
) {
    let anchor_id = egui::Id::new((view.id_salt, "inspector_stack_anchor"));
    let offset_id = anchor_id.with("offset");
    let prev: Option<ScrollAnchor> = ui.ctx().data(|d| d.get_temp(anchor_id));
    let pending_offset: Option<f32> = ui.ctx().data_mut(|d| d.remove_temp(offset_id));

    let popup_open = popup_or_menu_open(ui.ctx());
    if popup_open {
        let _ = clear_touch_gesture(ui.ctx());
    } else if touch_gesture_cancelled(ui)
        && clear_touch_gesture(ui.ctx()).is_some_and(|g| g.started_on_slider)
    {
        ui.ctx().stop_dragging();
    }
    let mut area = egui::ScrollArea::vertical()
        .id_salt((view.id_salt, "inspector_stack"))
        .auto_shrink(false)
        .enable_scrolling(!popup_open);
    if let Some(y) = pending_offset {
        area = area.vertical_scroll_offset(y);
    }
    let keep = if filter == InspectorFilter::ActiveOnly {
        super::flow::active_only_keep(ui.ctx(), view, "inspector", *scroll_to_selected)
    } else {
        super::flow::forget_active_only_keep(ui.ctx(), view, "inspector");
        None
    };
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
                    NodeId::Block(id) => view.block(id).is_some_and(|b| view.is_active(b, keep)),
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
                    d.insert_temp(
                        anchor_id,
                        ScrollAnchor {
                            node: a.node,
                            content_y: y,
                            view_y: a.view_y,
                        },
                    );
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
        .or_else(|| {
            cards
                .iter()
                .find(|(_, r)| r.bottom() > view_rect.top() + 1.0)
        });
    ui.ctx().data_mut(|d| match anchor {
        Some((node, r)) => d.insert_temp(
            anchor_id,
            ScrollAnchor {
                node: *node,
                content_y: content_y(r),
                view_y: content_y(r) - offset,
            },
        ),
        None => d.remove::<ScrollAnchor>(anchor_id),
    });
}

/// The shared card frame: highlighted in `color` while selected.
pub fn card_frame(selected: bool, color: Color32) -> egui::Frame {
    egui::Frame::default()
        .fill(theme::PANEL)
        .corner_radius(CornerRadius::same(12))
        .stroke(if selected {
            Stroke::new(1.5_f32, color)
        } else {
            Stroke::new(1.0_f32, Color32::from_rgb(45, 48, 56))
        })
        .inner_margin(egui::Margin::symmetric(16, 12))
}

/// Colour bar + small overline + big title, as every card starts. Call inside a horizontal row
/// so controls (ON button, model picker…) can follow it.
pub fn card_header(ui: &mut egui::Ui, color: Color32, lit: bool, overline: &str, title: &str) {
    card_header_unsaved(ui, color, lit, overline, title, &[]);
}

/// [`card_header`] for a card with unsaved changes (`changes` = what differs from the saved
/// preset; empty = none): the title turns red with a `*`, and its hover lists them.
pub fn card_header_unsaved(
    ui: &mut egui::Ui,
    color: Color32,
    lit: bool,
    overline: &str,
    title: &str,
    changes: &[String],
) {
    let (bar, _) = ui.allocate_exact_size(vec2(5.0, 30.0), Sense::hover());
    ui.painter().rect_filled(
        bar,
        CornerRadius::same(3),
        if lit { color } else { theme::MUTED },
    );
    ui.vertical(|ui| {
        ui.label(RichText::new(overline).size(10.0).color(theme::MUTED));
        match super::unsaved::hover_line(changes) {
            None => {
                ui.label(RichText::new(title).size(16.5).strong().color(if lit {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
            }
            Some(line) => {
                ui.label(
                    RichText::new(format!("{title} *"))
                        .size(16.5)
                        .strong()
                        .color(super::unsaved::UNSAVED),
                )
                .on_hover_text(line);
            }
        }
    });
}

/// True when the card was clicked anywhere (select it).
pub fn clicked_inside(ui: &egui::Ui, resp: &egui::Response) -> bool {
    resp.contains_pointer() && ui.input(|i| i.pointer.primary_clicked())
}

/// Fixed-width flush-left label vertically centred to match adjacent sliders / controls.
pub fn left_label(ui: &mut egui::Ui, width: f32, text: RichText) -> egui::Response {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width,
        egui::TextStyle::Body,
    );
    let row_h = ui.spacing().interact_size.y.max(galley.size().y);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
    crate::adaptive::fit_slider(ui, 64.0);
    resp
}

/// The first number in a value readout ("217 ms" -> 217, "+3.0 dB" -> 3, "L 30" -> 30) and the
/// letters before it ("l"), lower-cased.
fn readout_number(s: &str) -> Option<(String, f64)> {
    let b = s.as_bytes();
    let start = b.iter().position(|c| c.is_ascii_digit())?;
    let mut i = start;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
        i += 1;
    }
    let mut v: f64 = s[start..i].parse().ok()?;
    let head = s[..start].trim_end();
    if head.ends_with('-') || head.ends_with('\u{2212}') {
        v = -v;
    }
    let letters: String = head
        .chars()
        .filter(|c| c.is_alphabetic())
        .collect::<String>()
        .to_lowercase();
    Some((letters, v))
}

/// The value in `range` whose readout best matches what was typed: the same text, else the
/// nearest number (with the same leading letters, e.g. "L" / "R", when typed).
fn value_for_typed(
    typed: &str,
    range: std::ops::RangeInclusive<u8>,
    fmt: &dyn Fn(u8) -> String,
) -> Option<u8> {
    let t = typed.trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Some(v) = range.clone().find(|&v| fmt(v).trim().to_lowercase() == t) {
        return Some(v);
    }
    let (t_letters, t_num) = readout_number(&t)?;
    range
        .filter_map(|v| readout_number(&fmt(v).to_lowercase()).map(|(l, n)| (v, l, n)))
        .min_by(|a, b| {
            let cost = |(_, l, n): &(u8, String, f64)| {
                (n - t_num).abs()
                    + if !t_letters.is_empty() && *l != t_letters {
                        1e6
                    } else {
                        0.0
                    }
            };
            cost(a).total_cmp(&cost(b))
        })
        .map(|(v, _, _)| v)
}

/// Draws a value readout that can be clicked to type into (shared by [`typable_u8`] and
/// [`typable_f32`]). Returns the text being typed when in edit mode, plus whether Enter committed.
fn typable_readout(
    ui: &mut egui::Ui,
    id: egui::Id,
    width: f32,
    shown: String,
    style: &dyn Fn(String) -> RichText,
) -> Option<String> {
    let row_h = ui.spacing().interact_size.y;
    let editing: Option<String> = ui.data(|d| d.get_temp(id));
    let Some(mut text) = editing else {
        let widget_text: egui::WidgetText = style(shown.clone()).into();
        // `width` is the least it takes: a longer value ("Pent Minor", "50% (Dual)") widens it rather than being cut.
        let galley = widget_text.into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        );
        let (rect, resp) = ui.allocate_exact_size(
            vec2(width.max(galley.size().x), row_h.max(galley.size().y)),
            Sense::click(),
        );
        if ui.is_rect_visible(rect) {
            let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
            if resp.hovered() {
                let r = egui::Rect::from_min_size(pos, galley.size()).expand(2.0);
                let stroke =
                    egui::Stroke::new(1.0_f32, ui.visuals().widgets.hovered.bg_stroke.color);
                ui.painter()
                    .rect_stroke(r, 3.0, stroke, egui::StrokeKind::Outside);
            }
            ui.painter().galley(pos, galley, ui.visuals().text_color());
        }
        let resp = resp
            .on_hover_cursor(egui::CursorIcon::Text)
            .on_hover_text("Click to type a value");
        if resp.clicked() {
            // A plain number ("300 ms", "-6.0 dB") types on the number pad; "L 20", "Pent Minor" on the keyboard.
            let numeric = readout_number(&shown).is_some_and(|(letters, _)| letters.is_empty());
            ui.data_mut(|d| d.insert_temp(id.with("numeric"), numeric));
            let start = readout_number(&shown).map(|(_, n)| {
                let n = (n * 100.0).round() / 100.0;
                if n.fract() == 0.0 {
                    format!("{n:.0}")
                } else {
                    format!("{n}")
                }
            });
            ui.data_mut(|d| {
                d.insert_temp(id, start.unwrap_or(shown));
                d.insert_temp(id.with("focus"), true);
            });
        }
        return None;
    };
    let numeric = ui
        .data(|d| d.get_temp::<bool>(id.with("numeric")))
        .unwrap_or(false);
    let field = crate::text_field::TextField::singleline(&mut text)
        .title("Value")
        .with(|te| te.font(egui::TextStyle::Monospace));
    let out = if numeric { field.number() } else { field }.show_sized(ui, vec2(width, row_h));
    let resp = &out.response;
    if ui.data_mut(|d| d.remove_temp::<bool>(id.with("focus")).unwrap_or(false)) {
        resp.request_focus();
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
            let n = text.chars().count();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(n),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), resp.id);
        }
    }
    // Enter (or the native prompt's OK) commits; Esc, Cancel or clicking away cancels. Focus leaves
    // for the native prompt while it's up (Android): that's still editing.
    if out.submitted || out.cancelled || (resp.lost_focus() && !out.prompting) {
        ui.data_mut(|d| d.remove_temp::<String>(id));
        return out.submitted.then_some(text);
    }
    ui.data_mut(|d| d.insert_temp(id, text));
    None
}

/// [`left_label`] for a slider's value that can also be typed: click it, type a number in the
/// unit it shows ("300" for 300 ms, "-6" for -6.0 dB, "L 20" for a pan), Enter sets the nearest
/// step, Esc or clicking away cancels. Returns true when the value changed. `style` styles the
/// readout text like the label it replaces.
/// True while the secondary (right) button is pressed, held, or released this frame.
pub fn secondary_pointer_active(ui: &egui::Ui) -> bool {
    ui.input(|i| {
        i.pointer.button_down(egui::PointerButton::Secondary)
            || i.pointer.button_pressed(egui::PointerButton::Secondary)
            || i.pointer.button_released(egui::PointerButton::Secondary)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TouchSlideAxis {
    Undecided,
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug)]
struct TouchSlideGesture {
    origin: egui::Pos2,
    axis: TouchSlideAxis,
    started_on_slider: bool,
    last_scroll_pass: u64,
}

fn popup_or_menu_open(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.any_popup_open()) || crate::menu_guard::context_menu_open(ctx)
}

fn touch_gesture_cancelled(ui: &egui::Ui) -> bool {
    if !crate::layout::get(ui.ctx()).touch {
        return false;
    }
    ui.input(|i| {
        let mut cancelled = false;
        let mut saw_primary_release = false;
        let mut saw_fresh_press = false;
        for ev in &i.events {
            match ev {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                }
                | egui::Event::Touch {
                    phase: egui::TouchPhase::Start,
                    ..
                } => {
                    cancelled = false;
                    saw_primary_release = false;
                    saw_fresh_press = true;
                }
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    saw_primary_release = true;
                    cancelled = false;
                }
                egui::Event::Touch {
                    phase: egui::TouchPhase::Cancel,
                    ..
                } => {
                    cancelled = true;
                }
                egui::Event::PointerGone => {
                    if !saw_primary_release {
                        cancelled = true;
                    }
                }
                _ => {}
            }
        }
        cancelled
            || (!saw_fresh_press && i.pointer.primary_down() && i.pointer.latest_pos().is_none())
    })
}

fn clear_touch_gesture(ctx: &egui::Context) -> Option<TouchSlideGesture> {
    let id = egui::Id::new("openrig_touch_slide_axis");
    ctx.data_mut(|d| {
        let prev = d.get_temp::<TouchSlideGesture>(id);
        if prev.is_some() {
            d.remove::<TouchSlideGesture>(id);
        }
        prev
    })
}

fn touch_slider_allows_edit(ui: &egui::Ui) -> bool {
    let id = egui::Id::new("openrig_touch_slide_axis");
    if popup_or_menu_open(ui.ctx()) {
        let _ = clear_touch_gesture(ui.ctx());
        return false;
    }
    if touch_gesture_cancelled(ui) {
        if clear_touch_gesture(ui.ctx()).is_some_and(|g| g.started_on_slider) {
            ui.ctx().stop_dragging();
        }
        return false;
    }
    let (primary_down, primary_pressed, primary_released, press_origin, cur_pos) = ui.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.press_origin(),
            i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
        )
    });
    if !primary_down && !primary_released {
        ui.ctx().data_mut(|d| d.remove::<TouchSlideGesture>(id));
        return true;
    }
    let stored = ui.ctx().data(|d| d.get_temp::<TouchSlideGesture>(id));
    let Some(origin) = press_origin.or_else(|| stored.map(|g| g.origin)) else {
        return !primary_released;
    };
    let pos = cur_pos.unwrap_or(origin);
    let dx = (pos.x - origin.x).abs();
    let dy = (pos.y - origin.y).abs();
    let dist = pos.distance(origin);
    let mut g = stored
        .filter(|prev| {
            !primary_pressed
                && (prev.origin.x - origin.x).abs() <= 0.5
                && (prev.origin.y - origin.y).abs() <= 0.5
        })
        .unwrap_or(TouchSlideGesture {
            origin,
            axis: TouchSlideAxis::Undecided,
            started_on_slider: false,
            last_scroll_pass: u64::MAX,
        });
    if g.axis == TouchSlideAxis::Undecided && dist > 6.0 {
        if dx >= dy * 1.15 {
            g.axis = TouchSlideAxis::Horizontal;
        } else if dy > dx * 1.15 {
            g.axis = TouchSlideAxis::Vertical;
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, g));
    if primary_down {
        g.axis == TouchSlideAxis::Horizontal
    } else {
        g.axis == TouchSlideAxis::Horizontal || (g.axis == TouchSlideAxis::Undecided && dist <= 8.0)
    }
}

fn touch_slide_gesture(ui: &egui::Ui) -> Option<TouchSlideGesture> {
    let id = egui::Id::new("openrig_touch_slide_axis");
    ui.ctx().data(|d| d.get_temp::<TouchSlideGesture>(id))
}

fn slider_allows_edit(ui: &egui::Ui) -> bool {
    let non_primary = ui.input(|i| {
        [
            egui::PointerButton::Secondary,
            egui::PointerButton::Middle,
            egui::PointerButton::Extra1,
            egui::PointerButton::Extra2,
        ]
        .into_iter()
        .any(|b| {
            i.pointer.button_down(b)
                || i.pointer.button_pressed(b)
                || i.pointer.button_released(b)
                || i.pointer.button_clicked(b)
        })
    });
    if non_primary {
        return false;
    }
    if crate::layout::get(ui.ctx()).touch {
        touch_slider_allows_edit(ui)
    } else {
        true
    }
}

/// An [`egui::Slider`] that only accepts edits from the primary (left) mouse button or keyboard.
///
/// egui's stock [`egui::Slider::new`] responds to *any* pointer button, so right-clicking a slider
/// to open its context menu (Pedal knob / MIDI map) drags the handle toward the cursor, and
/// disabling the widget while RMB is held stops `Response::context_menu` from opening. Gating
/// writes inside `from_get_set` keeps the slider enabled (context menus work normally) while
/// leaving both the value and the painted handle untouched on right- or middle-click.
pub fn primary_slider<'a, Num: egui::emath::Numeric>(
    ui: &egui::Ui,
    value: &'a mut Num,
    range: std::ops::RangeInclusive<Num>,
) -> egui::Slider<'a> {
    let popup_open = popup_or_menu_open(ui.ctx());
    let allow_edit = !popup_open && slider_allows_edit(ui);
    let touch = !popup_open && crate::layout::get(ui.ctx()).touch;
    let gesture = if touch { touch_slide_gesture(ui) } else { None };
    let touch_vertical = gesture.is_some_and(|g| g.axis == TouchSlideAxis::Vertical);
    if touch_vertical {
        let pass_nr = ui.ctx().cumulative_pass_nr();
        let (primary_down, delta) = ui.input(|i| (i.pointer.primary_down(), i.pointer.delta()));
        if primary_down
            && gesture.is_some_and(|g| g.started_on_slider && g.last_scroll_pass != pass_nr)
            && delta.y != 0.0_f32
        {
            let id = egui::Id::new("openrig_touch_slide_axis");
            ui.ctx().data_mut(|d| {
                if let Some(mut g) = d.get_temp::<TouchSlideGesture>(id) {
                    g.last_scroll_pass = pass_nr;
                    d.insert_temp(id, g);
                }
            });
            ui.scroll_with_delta(egui::vec2(0.0, delta.y));
        }
    }
    let ctx_for_drag = ui.ctx().clone();
    let range_min = range.start().to_f64();
    let range_max = range.end().to_f64();
    let (clamp_lo, clamp_hi) = if range_min <= range_max {
        (range_min, range_max)
    } else {
        (range_max, range_min)
    };
    let range_f64 = range_min..=range_max;
    let slf = egui::Slider::from_get_set(range_f64, move |v: Option<f64>| {
        if let Some(v) = v {
            if touch {
                let id = egui::Id::new("openrig_touch_slide_axis");
                ctx_for_drag.data_mut(|d| {
                    if let Some(mut g) = d.get_temp::<TouchSlideGesture>(id) {
                        if g.axis != TouchSlideAxis::Horizontal {
                            g.started_on_slider = true;
                            d.insert_temp(id, g);
                        }
                    }
                });
            }
            if touch_vertical {
                // Release only when this slider itself received the vertical swipe write.
                ctx_for_drag.stop_dragging();
            } else if allow_edit {
                *value = Num::from_f64(v);
            }
        }
        value.to_f64().clamp(clamp_lo, clamp_hi)
    })
    // Avoid egui's unconditional set_value(old_value) on every frame (SliderClamping::Always),
    // which otherwise falsely marks TouchSlideGesture.started_on_slider for non-slider drags.
    .clamping(egui::SliderClamping::Edits);
    if Num::INTEGRAL {
        slf.integer()
    } else {
        slf
    }
}

#[derive(Clone, Copy, Default)]
struct SliderDblClick {
    last_press_t: f64,
    last_press_pos: egui::Pos2,
    snapped_until_release: bool,
}

/// Resets `value` to `default` when the user double-clicks the slider with the primary button.
/// Uses per-slider primary-press timing (480 ms / 10 px, matching Windows double-click cadence)
/// and holds `default` until Click 2 releases so `egui::Slider`'s drag sense can't pull the thumb
/// back to the cursor mid-click.
pub fn reset_on_double_click<Num: Copy + PartialEq>(
    ui: &egui::Ui,
    response: &mut egui::Response,
    value: &mut Num,
    default: Num,
) -> bool {
    let key = response.id.with("dbl_reset");
    let mut state: SliderDblClick = ui.ctx().data(|d| d.get_temp(key)).unwrap_or_default();
    let touch = crate::layout::get(ui.ctx()).touch;
    let (now, pressed, released, down, press_pos, press_origin, egui_dbl) = ui.input(|i| {
        let pos = i.pointer.interact_pos().or_else(|| i.pointer.hover_pos());
        (
            i.time,
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.pointer.button_released(egui::PointerButton::Primary),
            i.pointer.button_down(egui::PointerButton::Primary),
            pos,
            i.pointer.press_origin(),
            i.pointer
                .button_double_clicked(egui::PointerButton::Primary),
        )
    });
    let in_rect = press_pos.is_some_and(|p| response.rect.expand(4.0).contains(p));
    let mut snapped = false;

    if state.snapped_until_release {
        if *value != default {
            *value = default;
            response.mark_changed();
        }
        snapped = true;
        if !down {
            state.snapped_until_release = false;
        }
    }

    if touch {
        // On touch devices, only count completed short taps (<= 8 px, never vertical swipes)
        // as double-tap reset candidates. Fall back to stored gesture origin when egui has
        // already cleared press_origin() on release; reject if no origin is available.
        let stored_gesture = ui
            .ctx()
            .data(|d| d.get_temp::<TouchSlideGesture>(egui::Id::new("openrig_touch_slide_axis")));
        let axis_vertical = stored_gesture.is_some_and(|g| g.axis == TouchSlideAxis::Vertical);
        if released && !axis_vertical {
            if let (Some(origin), Some(p)) = (
                press_origin.or_else(|| stored_gesture.map(|g| g.origin)),
                press_pos,
            ) {
                let dist = p.distance(origin);
                if dist <= 8.0 && response.rect.expand(4.0).contains(origin) {
                    if state.last_press_t > 0.0
                        && (now - state.last_press_t) <= 0.48
                        && origin.distance(state.last_press_pos) <= 10.0
                    {
                        if *value != default {
                            *value = default;
                            response.mark_changed();
                        }
                        state.last_press_t = 0.0;
                        snapped = true;
                    } else {
                        state.last_press_t = now;
                        state.last_press_pos = origin;
                    }
                }
            }
        }
    } else if pressed && in_rect {
        let p = press_pos.unwrap();
        if state.last_press_t > 0.0
            && (now - state.last_press_t) <= 0.48
            && p.distance(state.last_press_pos) <= 10.0
        {
            if *value != default {
                *value = default;
                response.mark_changed();
            }
            state.last_press_t = 0.0;
            state.snapped_until_release = true;
            snapped = true;
        } else {
            state.last_press_t = now;
            state.last_press_pos = p;
        }
    } else if response.double_clicked_by(egui::PointerButton::Primary) || (in_rect && egui_dbl) {
        if *value != default {
            *value = default;
            response.mark_changed();
        }
        state.last_press_t = 0.0;
        snapped = true;
    }

    ui.ctx().data_mut(|d| d.insert_temp(key, state));
    snapped
}

/// egui's [`Slider`] treats a secondary-button press as a value edit. Right-click menus
/// (Pedal knob / MIDI map) need the value left alone — call this after `ui.add(Slider…)`
/// and only apply the change when it returns `true`.
///
/// Prefer [`primary_slider`], which keeps the widget enabled (so `context_menu` opens) while
/// preventing both value edits and handle movement on non-primary pointer buttons.
pub fn slider_change_is_primary(ui: &egui::Ui, response: &egui::Response) -> bool {
    if !response.changed() {
        return false;
    }
    let secondary =
        response.clicked_by(egui::PointerButton::Secondary) || secondary_pointer_active(ui);
    !secondary
}

pub fn typable_u8(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    fmt: impl Fn(u8) -> String,
    style: impl Fn(String) -> RichText,
) -> bool {
    let r = range.clone();
    typable_u8_parse(
        ui,
        id_salt,
        width,
        value,
        range,
        &fmt,
        |t| value_for_typed(t, r.clone(), &fmt),
        style,
    )
}

/// [`typable_u8`] with its own parser for the typed text (e.g. a catalogue knob's
/// `ParamSpec::parse`, which knows its units and words); the result is clamped to `range`.
#[allow(clippy::too_many_arguments)]
pub fn typable_u8_parse(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    fmt: impl Fn(u8) -> String,
    parse: impl Fn(&str) -> Option<u8>,
    style: impl Fn(String) -> RichText,
) -> bool {
    let id = ui.id().with(id_salt).with("typable");
    let Some(typed) = typable_readout(ui, id, width, fmt(*value), &style) else {
        return false;
    };
    match parse(typed.trim()).map(|v| v.clamp(*range.start(), *range.end())) {
        Some(v) if v != *value => {
            *value = v;
            true
        }
        _ => false,
    }
}

/// [`typable_u8`] for a continuous value: `to_value` turns the typed number (in the shown unit)
/// into the value, which is then clamped to `range`.
#[allow(clippy::too_many_arguments)]
pub fn typable_f32(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    fmt: impl Fn(f32) -> String,
    to_value: impl Fn(f64) -> f32,
    style: impl Fn(String) -> RichText,
) -> bool {
    let parse = |typed: &str| {
        readout_number(&typed.replace(',', ".")).map(|(_, n)| to_value(n))
    };
    typable_f32_parse(ui, id_salt, width, value, range, fmt, parse, style)
}

/// [`typable_f32`] with its own parser for the typed text (e.g. "L 30" on a pan knob, "1.2 kHz").
#[allow(clippy::too_many_arguments)]
pub fn typable_f32_parse(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    fmt: impl Fn(f32) -> String,
    parse: impl Fn(&str) -> Option<f32>,
    style: impl Fn(String) -> RichText,
) -> bool {
    let id = ui.id().with(id_salt).with("typable");
    let Some(typed) = typable_readout(ui, id, width, fmt(*value), &style) else {
        return false;
    };
    let Some(v) = parse(typed.trim()) else {
        return false;
    };
    let v = v.clamp(*range.start(), *range.end());
    let changed = v != *value;
    *value = v;
    changed
}

#[cfg(test)]
mod typable_tests {
    use super::*;

    #[test]
    fn typed_values_map_back_through_the_readout() {
        let ms = |v: u8| format!("{:.0} ms", 40.0 + v as f32 * (395.0 / 127.0));
        assert_eq!(value_for_typed("300", 0..=127, &ms), Some(84));
        assert_eq!(value_for_typed("300 ms", 0..=127, &ms), Some(84));
        let db = |v: u8| format!("{:+.1} dB", (v as f32 - 64.0) * 12.0 / 64.0);
        assert_eq!(db(value_for_typed("-6", 0..=127, &db).unwrap()), "-6.0 dB");
        assert_eq!(db(value_for_typed("4.5", 0..=127, &db).unwrap()), "+4.5 dB");
        let pan = |v: u8| {
            if v == 64 {
                "C".to_string()
            } else if v < 64 {
                format!("L {}", 64 - v)
            } else {
                format!("R {}", v - 64)
            }
        };
        assert_eq!(value_for_typed("r 10", 0..=127, &pan), Some(74));
        assert_eq!(value_for_typed("L10", 0..=127, &pan), Some(54));
        assert_eq!(value_for_typed("c", 0..=127, &pan), Some(64));
        assert_eq!(value_for_typed("", 0..=127, &ms), None);
        assert_eq!(value_for_typed("abc", 0..=127, &ms), None);
        assert_eq!(
            value_for_typed("9999", 0..=56, &ms),
            Some(56),
            "clamps to the slider's range"
        );
    }

    /// The width a readout of `shown` takes in a 64-wide value column.
    fn readout_width(shown: &str) -> f32 {
        let ctx = egui::Context::default();
        let mut w = 0.0;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let mut v = 64u8;
                    let before = ui.cursor().left();
                    typable_u8(
                        ui,
                        "t",
                        64.0,
                        &mut v,
                        0..=127,
                        |_| shown.to_string(),
                        |t: String| RichText::new(t).monospace().size(11.5),
                    );
                    w = ui.cursor().left() - before;
                });
            });
        });
        w
    }

    #[test]
    fn a_long_value_widens_its_readout_instead_of_being_cut() {
        let short = readout_width("50%");
        let long = readout_width("Momentary (Hold to Sustain)");
        assert!(long > short + 40.0, "short {short}, long {long}");
        assert!(
            (readout_width("A") - short).abs() < 0.5,
            "short values keep the column's width"
        );
    }
}

/// A single-line label vertically centred in the standard control row height, so labels in a
/// `horizontal_wrapped` row sit level with pills, combo boxes and sliders.
pub fn inline_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let row_h = ui
        .spacing()
        .interact_size
        .y
        .max(galley.size().y + ui.spacing().button_padding.y * 2.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
    crate::adaptive::fit_slider(ui, 48.0);
    resp
}

/// The ON / Bypassed button every block card has.
pub fn on_button(ui: &mut egui::Ui, enabled: bool, color: Color32) -> egui::Response {
    let label = if enabled { "ON" } else { "Bypassed" };
    ui.add(
        egui::Button::new(RichText::new(label).color(if enabled { color } else { theme::MUTED }))
            .min_size(vec2(76.0, 26.0)),
    )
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
        IoTile {
            tag: tag.into(),
            title: tag.into(),
            badge: String::new(),
            color: Color32::GRAY,
            fill: Color32::BLACK,
            peak: 0.0,
            active: false,
            hover: String::new(),
        }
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
                peak: None,
                hover: String::new(),
            })
            .collect();
        FlowView {
            id_salt: "test",
            input: io("IN"),
            output: io("OUT"),
            blocks,
            layout: FlowLayout::Serial,
            selected: Some(selected),
        }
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
    fn frame(
        ctx: &egui::Context,
        t: &mut f64,
        v: &FlowView,
        scroll: &mut bool,
        probe: NodeId,
    ) -> f32 {
        *t += 1.0 / 60.0;
        let top = Cell::new(f32::NAN);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(800.0, 600.0),
            )),
            time: Some(*t),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_inspector_stack(
                    ui,
                    v,
                    InspectorFilter::ActiveOnly,
                    scroll,
                    &mut Cards { probe, top: &top },
                );
            });
        });
        top.get()
    }

    #[test]
    fn selected_card_keeps_its_place_when_cards_above_change() {
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let sel = NodeId::Block(9);
        let preset_a = view(
            &[
                true, true, true, false, false, true, true, false, true, true, true, true,
            ],
            sel,
        );
        // Preset B: more blocks on above the selected one, so its card moves down in the content.
        let preset_b = view(&[true; 12], sel);
        let mut scroll = true;
        let mut before = f32::NAN;
        for _ in 0..60 {
            before = frame(&ctx, &mut t, &preset_a, &mut scroll, sel);
        }
        assert!(
            before.is_finite() && (0.0..600.0).contains(&before),
            "selected card scrolled into view: {before}"
        );
        let mut no_scroll = false;
        let switched = frame(&ctx, &mut t, &preset_b, &mut no_scroll, sel);
        let settled = frame(&ctx, &mut t, &preset_b, &mut no_scroll, sel);
        assert!(
            (switched - before).abs() < 1.0,
            "switch frame: {before} -> {switched}"
        );
        assert!(
            (settled - before).abs() < 1.0,
            "next frame: {before} -> {settled}"
        );
        let back = frame(&ctx, &mut t, &preset_a, &mut no_scroll, sel);
        assert!((back - before).abs() < 1.0, "back to A: {before} -> {back}");
    }

    #[test]
    fn active_only_shows_an_off_block_you_click_until_you_click_another() {
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let on = [true, false, true];
        let (off, other) = (NodeId::Block(1), NodeId::Block(2));
        // Selected, but not clicked: hidden (#60).
        let shown = frame(&ctx, &mut t, &view(&on, off), &mut false, off);
        assert!(shown.is_nan(), "an off block isn't shown by itself");
        let mut scroll = true;
        let shown = frame(&ctx, &mut t, &view(&on, off), &mut scroll, off);
        assert!(shown.is_finite() && !scroll, "a click shows it");
        let shown = frame(&ctx, &mut t, &view(&on, off), &mut scroll, off);
        assert!(shown.is_finite(), "and it stays");
        frame(&ctx, &mut t, &view(&on, other), &mut true, other);
        let shown = frame(&ctx, &mut t, &view(&on, other), &mut false, off);
        assert!(shown.is_nan(), "until another is clicked");
    }

    #[test]
    fn touch_primary_slider_ignores_vertical_swipe_and_tracks_horizontal_drag() {
        let ctx = egui::Context::default();
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 400.0), true),
            );
        });
        let mut t = 0.0;
        let mut run = |val: &mut u8, events: Vec<egui::Event>| -> egui::Rect {
            t += 1.0 / 60.0;
            let mut rect = egui::Rect::NOTHING;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(360.0, 400.0),
                )),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = ui.add(primary_slider(ui, val, 0..=127).show_value(false)).rect;
                });
            });
            rect
        };

        let mut val: u8 = 50;
        let rect = run(&mut val, vec![]);
        let start = egui::pos2(rect.left() + 20.0, rect.center().y);
        // Vertical swipe across the slider must NOT change value.
        let _ = run(
            &mut val,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run(&mut val, vec![egui::Event::PointerMoved(egui::pos2(start.x + 2.0, start.y + 40.0))]);
        let _ = run(
            &mut val,
            vec![egui::Event::PointerButton {
                pos: egui::pos2(start.x + 2.0, start.y + 40.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(val, 50, "vertical touch swipe must not alter slider value");

        // Clear idle frame, then horizontal drag must update value.
        let _ = run(&mut val, vec![]);
        let _ = run(
            &mut val,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let far_right = egui::pos2(rect.right() - 10.0, start.y + 2.0);
        let _ = run(&mut val, vec![egui::Event::PointerMoved(far_right)]);
        let _ = run(
            &mut val,
            vec![egui::Event::PointerButton {
                pos: far_right,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(val > 80, "horizontal touch drag should move slider toward right, got {val}");
    }

    #[test]
    fn touch_vertical_swipes_in_scroll_area_do_not_edit_or_double_tap_reset() {
        let ctx = egui::Context::default();
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 240.0), true),
            );
        });
        let mut t = 0.0;
        let mut run = |val: &mut u8, events: Vec<egui::Event>| -> (egui::Rect, f32) {
            t += 0.05;
            let mut slider_rect = egui::Rect::NOTHING;
            let mut scroll_y = 0.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(360.0, 240.0),
                )),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = egui::ScrollArea::vertical()
                        .id_salt("touch_slider_scroll")
                        .show(ui, |ui| {
                            ui.add_space(40.0);
                            let mut r = ui.add(primary_slider(ui, val, 0..=127).show_value(false));
                            reset_on_double_click(ui, &mut r, val, 64);
                            slider_rect = r.rect;
                            ui.add_space(600.0);
                        });
                    scroll_y = out.state.offset.y;
                });
            });
            (slider_rect, scroll_y)
        };

        let mut val: u8 = 20;
        let _ = run(&mut val, vec![]);
        let (rect, offset_before) = run(&mut val, vec![]);
        let start = egui::pos2(rect.center().x, rect.center().y);
        let mut max_offset = offset_before;
        // Perform two consecutive multi-step vertical swipes within 480ms.
        for _ in 0..2 {
            let _ = run(
                &mut val,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton {
                        pos: start,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for dy in [12.0_f32, 24.0, 36.0, 48.0] {
                let (_, y) = run(
                    &mut val,
                    vec![egui::Event::PointerMoved(egui::pos2(start.x, start.y - dy))],
                );
                max_offset = max_offset.max(y);
            }
            let (_, y2) = run(
                &mut val,
                vec![egui::Event::PointerButton {
                    pos: egui::pos2(start.x, start.y - 48.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            max_offset = max_offset.max(y2);
            let _ = run(&mut val, vec![]);
        }
        assert_eq!(val, 20, "two vertical swipes must neither drag nor double-tap reset slider");
        assert!(
            max_offset >= offset_before + 30.0,
            "vertical swipe over slider must keep scrolling past frame 2 (before={offset_before}, max={max_offset})"
        );

        // Background swipe on empty ScrollArea (fresh context so no momentum remains)
        // must scroll ~1x (not ~2x) the swipe delta.
        let bg_ctx = egui::Context::default();
        bg_ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 240.0), true),
            );
        });
        let mut bg_t = 0.0;
        let mut bg_run = |val: &mut u8, events: Vec<egui::Event>| -> (egui::Rect, f32) {
            bg_t += 0.05;
            let mut slider_rect = egui::Rect::NOTHING;
            let mut scroll_y = 0.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(360.0, 240.0),
                )),
                time: Some(bg_t),
                events,
                ..Default::default()
            };
            let _ = bg_ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = egui::ScrollArea::vertical()
                        .id_salt("touch_slider_scroll_bg")
                        .show(ui, |ui| {
                            ui.add_space(40.0);
                            let mut r = ui.add(primary_slider(ui, val, 0..=127).show_value(false));
                            reset_on_double_click(ui, &mut r, val, 64);
                            slider_rect = r.rect;
                            ui.add_space(600.0);
                        });
                    scroll_y = out.state.offset.y;
                });
            });
            (slider_rect, scroll_y)
        };
        let _ = bg_run(&mut val, vec![]);
        let (bg_rect, bg_before) = bg_run(&mut val, vec![]);
        let bg_start = egui::pos2(bg_rect.center().x, bg_rect.bottom() + 60.0);
        let _ = bg_run(
            &mut val,
            vec![
                egui::Event::PointerMoved(bg_start),
                egui::Event::PointerButton {
                    pos: bg_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut bg_after = bg_before;
        for dy in [12.0_f32, 24.0, 36.0, 48.0] {
            let (_, y) = bg_run(
                &mut val,
                vec![egui::Event::PointerMoved(egui::pos2(bg_start.x, bg_start.y - dy))],
            );
            bg_after = y;
        }
        let _ = bg_run(
            &mut val,
            vec![egui::Event::PointerButton {
                pos: egui::pos2(bg_start.x, bg_start.y - 48.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let bg_scrolled = bg_after - bg_before;
        assert!(
            bg_scrolled > 20.0 && bg_scrolled <= 56.0,
            "background ScrollArea swipe must scroll ~1x delta (48 px), not 2x (got {bg_scrolled})"
        );
        assert_eq!(val, 20, "background swipe must not touch slider value");
    }

    #[test]
    fn primary_slider_ignores_right_click_but_keeps_context_menu_and_left_drag() {
        let ctx = egui::Context::default();
        let mut val: u8 = 20;
        let mut t = 0.0;

        let mut step = |val: &mut u8, events: Vec<egui::Event>| -> (egui::Rect, bool, bool, bool) {
            t += 1.0 / 60.0;
            let mut rect = egui::Rect::NOTHING;
            let mut changed = false;
            let mut menu_drawn = false;
            let mut enabled = false;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(400.0, 200.0),
                )),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.add(primary_slider(ui, val, 0..=127).show_value(false));
                    rect = r.rect;
                    changed = r.changed();
                    enabled = r.enabled();
                    r.context_menu(|ui| {
                        menu_drawn = true;
                        ui.label("Map MIDI");
                    });
                });
            });
            (rect, changed, menu_drawn, enabled)
        };

        // Initial layout frame
        let (slider_rect, _, _, _) = step(&mut val, vec![]);
        assert!(slider_rect.width() > 20.0);
        let right_spot = egui::pos2(slider_rect.right() - 6.0, slider_rect.center().y);

        // Right-click press on the far right of the slider: value must not budge, widget stays enabled.
        let (_, changed, _, enabled) = step(
            &mut val,
            vec![
                egui::Event::PointerMoved(right_spot),
                egui::Event::PointerButton {
                    pos: right_spot,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(val, 20, "right-click press must not change slider value");
        assert!(!changed, "right-click press must not mark slider changed");
        assert!(enabled, "slider must stay enabled so context_menu can open");

        // Right-click release: still unchanged, and context_menu opens!
        let (_, changed, menu_drawn, enabled) = step(
            &mut val,
            vec![egui::Event::PointerButton {
                pos: right_spot,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(val, 20, "right-click release must not change slider value");
        assert!(!changed);
        assert!(enabled);
        assert!(menu_drawn, "right-click release must open context_menu");

        // Left-click press at the same spot (after closing menu with Esc) DOES move the slider.
        let _ = step(
            &mut val,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let (_, changed, _, _) = step(
            &mut val,
            vec![egui::Event::PointerButton {
                pos: right_spot,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            val > 100,
            "left-click should move slider toward right edge, got {val}"
        );
        assert!(changed);
    }

    #[test]
    fn double_click_resets_slider_to_default() {
        let ctx = egui::Context::default();
        let mut val: u8 = 110;
        let mut t = 1.0_f64;
        let mut step = |v: &mut u8, dt: f64, events: Vec<egui::Event>| -> (egui::Rect, bool) {
            t += dt;
            let mut rect = egui::Rect::NOTHING;
            let mut changed = false;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 200.0),
                )),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut r = ui.add(primary_slider(ui, v, 0..=127).show_value(false));
                    reset_on_double_click(ui, &mut r, v, 64);
                    rect = r.rect;
                    changed = r.changed();
                });
            });
            (rect, changed)
        };
        let (r, _) = step(&mut val, 0.05, vec![]);
        let far_right = egui::pos2(r.right() - 6.0, r.center().y);
        let jittered = egui::pos2(far_right.x - 4.0, far_right.y + 1.0);
        // Click 1 press + release
        let _ = step(
            &mut val,
            0.05,
            vec![
                egui::Event::PointerMoved(far_right),
                egui::Event::PointerButton {
                    pos: far_right,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = step(
            &mut val,
            0.06,
            vec![egui::Event::PointerButton {
                pos: far_right,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        // Click 2 press 340 ms after Click 1 with 4 px mouse jitter (normal Windows double-click)
        let (_, changed) = step(
            &mut val,
            0.28,
            vec![
                egui::Event::PointerMoved(jittered),
                egui::Event::PointerButton {
                    pos: jittered,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(
            val, 64,
            "primary double-click should reset slider to default 64"
        );
        assert!(changed);
        // Holding Click 2 for another frame with mouse still at right edge must keep default 64!
        let _ = step(&mut val, 0.05, vec![egui::Event::PointerMoved(far_right)]);
        assert_eq!(
            val, 64,
            "holding Click 2 must not drag slider back off default"
        );
        let _ = step(
            &mut val,
            0.05,
            vec![egui::Event::PointerButton {
                pos: far_right,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(val, 64);
    }

    #[test]
    fn issue77_combobox_touch_scroll_moves_popup_1to1_and_locks_inspector_stack() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        theme::apply_touch(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 780.0));
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 780.0), true),
            );
        });

        let mut selected_item: usize = 0;
        let items: Vec<String> = (0..22).map(|i| format!("Block Type Item {i}")).collect();
        let mut sliders = [50u8; 6];
        let v = view(&[true], NodeId::Block(0));
        let mut scroll_to_sel = false;
        let mut t = 1.0_f64;

        struct TallCard<'a> {
            selected_item: &'a mut usize,
            items: &'a [String],
            sliders: &'a mut [u8; 6],
            combo_rect: egui::Rect,
            popup_rect: egui::Rect,
            popup_item_ys: Vec<(usize, egui::Rect)>,
            card_top_y: f32,
            slider_rects: Vec<egui::Rect>,
        }

        impl InspectorHost for TallCard<'_> {
            fn card(&mut self, ui: &mut egui::Ui, _node: NodeId) -> egui::Response {
                let frame_resp = card_frame(true, Color32::from_rgb(100, 180, 255)).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    card_header(
                        ui,
                        Color32::from_rgb(100, 180, 255),
                        true,
                        "EFFECT",
                        "Noise Gate",
                    );
                    ui.add_space(6.0);
                    let combo_out = egui::ComboBox::from_id_salt(("test_fx_cat", 0usize))
                        .height(260.0)
                        .selected_text(&self.items[*self.selected_item])
                        .show_ui(ui, |ui| {
                            self.popup_rect = ui.clip_rect();
                            for (idx, name) in self.items.iter().enumerate() {
                                let r = ui.selectable_value(self.selected_item, idx, name);
                                self.popup_item_ys.push((idx, r.rect));
                            }
                        });
                    self.combo_rect = combo_out.response.rect;
                    ui.add_space(12.0);
                    for (i, val) in self.sliders.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            left_label(ui, 80.0, RichText::new(format!("Param {i}")));
                            let sr = ui.add(primary_slider(ui, val, 0..=127).show_value(false));
                            self.slider_rects.push(sr.rect);
                        });
                        ui.add_space(120.0);
                    }
                });
                self.card_top_y = frame_resp.response.rect.top();
                frame_resp.response
            }
        }

        let mut step = |events: Vec<egui::Event>| {
            t += 1.0 / 60.0;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut c_rect = egui::Rect::NOTHING;
            let mut p_rect = egui::Rect::NOTHING;
            let mut item_rects = Vec::new();
            let mut card_y = f32::NAN;
            let mut s_rects = Vec::new();
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut host = TallCard {
                        selected_item: &mut selected_item,
                        items: &items,
                        sliders: &mut sliders,
                        combo_rect: egui::Rect::NOTHING,
                        popup_rect: egui::Rect::NOTHING,
                        popup_item_ys: Vec::new(),
                        card_top_y: f32::NAN,
                        slider_rects: Vec::new(),
                    };
                    show_inspector_stack(
                        ui,
                        &v,
                        InspectorFilter::SelectedOnly,
                        &mut scroll_to_sel,
                        &mut host,
                    );
                    c_rect = host.combo_rect;
                    p_rect = host.popup_rect;
                    item_rects = host.popup_item_ys;
                    card_y = host.card_top_y;
                    s_rects = host.slider_rects;
                });
            });
            (c_rect, p_rect, item_rects, card_y, s_rects, selected_item, sliders)
        };

        let touch_events = |phase: egui::TouchPhase, pos: egui::Pos2| -> Vec<egui::Event> {
            let te = egui::Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase,
                pos,
                force: Some(1.0),
            };
            match phase {
                egui::TouchPhase::Start => vec![
                    te,
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                egui::TouchPhase::Move => vec![te, egui::Event::PointerMoved(pos)],
                egui::TouchPhase::End => vec![
                    te,
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerGone,
                ],
                egui::TouchPhase::Cancel => vec![te, egui::Event::PointerGone],
            }
        };

        // 1. Settle layout and open ComboBox popup via touch tap.
        step(vec![]);
        let (c_rect, _, _, initial_card_y, s_rects, _, _) = step(vec![]);
        let tap_combo = c_rect.center();
        step(touch_events(egui::TouchPhase::Start, tap_combo));
        step(touch_events(egui::TouchPhase::End, tap_combo));
        step(vec![]);
        let (_, p_rect, item_rects0, card_y_open, _, _, _) = step(vec![]);
        assert!(ctx.memory(|m| m.any_popup_open()), "popup should be open");
        assert!(
            ctx.data(|d| d.get_temp::<TouchSlideGesture>(egui::Id::new("openrig_touch_slide_axis")))
                .is_none(),
            "stale TouchSlideGesture must be cleared while popup is open"
        );
        let item0_start = item_rects0[0].1.top();

        // 2. Two consecutive vertical swipes inside the popup (overlapping sliders behind it).
        let start = egui::pos2(c_rect.center().x, p_rect.center().y);
        assert!(
            ctx.layer_id_at(start)
                .is_some_and(|l| l.order == egui::Order::Foreground),
            "swipe start must land on popup layer"
        );

        let mut last_item0 = item0_start;
        for swipe_dist in [120.0_f32, 90.0_f32] {
            let before = last_item0;
            step(touch_events(egui::TouchPhase::Start, start));
            let steps = (swipe_dist / 15.0) as usize;
            for k in 1..=steps {
                let (_, _, _, card_y_now, _, _, _) = step(touch_events(
                    egui::TouchPhase::Move,
                    egui::pos2(start.x, start.y - k as f32 * 15.0),
                ));
                assert!(
                    (card_y_now - card_y_open).abs() < 0.01,
                    "background inspector_stack must not scroll behind open popup ({card_y_open} -> {card_y_now})"
                );
            }
            let (_, _, items_end, card_y_end, _, _, sliders_end) = step(touch_events(
                egui::TouchPhase::End,
                egui::pos2(start.x, start.y - swipe_dist),
            ));
            last_item0 = items_end[0].1.top();
            assert!(
                (card_y_end - card_y_open).abs() < 0.01,
                "background inspector_stack must not scroll on popup swipe end"
            );
            assert_eq!(sliders_end, [50u8; 6], "background sliders must stay untouched");
            let scrolled = before - last_item0;
            assert!(
                (scrolled - swipe_dist).abs() <= 20.0,
                "popup should scroll ~1:1 with finger drag (expected ~{swipe_dist}, got {scrolled})"
            );
            step(vec![]);
        }

        // 3. Tap a visible scrolled-in item inside the popup to select it and close popup.
        let (_, _, visible_items, _, _, _, _) = step(vec![]);
        let (target_idx, target_rect) = visible_items
            .iter()
            .find(|(idx, r)| *idx >= 8 && p_rect.contains(r.center()))
            .copied()
            .expect("should find a scrolled-in item inside the popup");
        let tap_item = egui::pos2(c_rect.center().x, target_rect.center().y);
        step(touch_events(egui::TouchPhase::Start, tap_item));
        step(touch_events(egui::TouchPhase::End, tap_item));
        let (_, _, _, _, _, sel_after, _) = step(vec![]);
        assert_eq!(sel_after, target_idx, "tapping popup item should select it");
        assert!(!ctx.memory(|m| m.any_popup_open()), "tapping item should close popup");

        // 4. With popup closed, vertical swipe over a primary_slider still scrolls inspector_stack
        //    without changing the slider value (#130).
        let slider_pos = s_rects[1].center();
        step(touch_events(egui::TouchPhase::Start, slider_pos));
        for dy in [15.0_f32, 30.0, 45.0, 60.0, 75.0, 90.0, 105.0, 120.0] {
            step(touch_events(
                egui::TouchPhase::Move,
                egui::pos2(slider_pos.x, slider_pos.y - dy),
            ));
        }
        let (_, _, _, card_y_after_swipe, _, _, sliders_after) = step(touch_events(
            egui::TouchPhase::End,
            egui::pos2(slider_pos.x, slider_pos.y - 120.0),
        ));
        assert!(
            initial_card_y - card_y_after_swipe >= 30.0,
            "with popup closed, vertical swipe over slider must scroll inspector_stack (before={initial_card_y}, after={card_y_after_swipe})"
        );
        assert_eq!(sliders_after, [50u8; 6], "vertical swipe over slider must not edit slider value");
    }

    #[test]
    fn touch_cancel_and_pointer_gone_clear_gesture_and_drag_state() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        theme::apply_touch(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 400.0));
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 400.0), true),
            );
        });
        let mut t = 1.0_f64;
        let mut val: u8 = 40;
        let mut step = |val: &mut u8, events: Vec<egui::Event>| -> (egui::Rect, f32) {
            t += 1.0 / 60.0;
            let mut slider_rect = egui::Rect::NOTHING;
            let mut scroll_y = 0.0_f32;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = egui::ScrollArea::vertical()
                        .id_salt("cancel_test_scroll")
                        .show(ui, |ui| {
                            ui.add_space(40.0);
                            slider_rect = ui
                                .add(primary_slider(ui, val, 0..=127).show_value(false))
                                .rect;
                            ui.add_space(600.0);
                        });
                    scroll_y = out.state.offset.y;
                });
            });
            (slider_rect, scroll_y)
        };

        let (rect, _) = step(&mut val, vec![]);
        let start = rect.center();
        let te = |phase: egui::TouchPhase, pos: egui::Pos2| egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos,
            force: Some(1.0),
        };

        // 1. Begin touch drag on the slider.
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::Start, start),
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(ctx.dragged_id().is_some(), "slider press should start a drag");
        assert!(
            ctx.data(|d| d.get_temp::<TouchSlideGesture>(egui::Id::new("openrig_touch_slide_axis")))
                .is_some(),
            "gesture state should be active during touch drag"
        );

        // 2. Android TouchPhase::Cancel + PointerGone WITHOUT PointerButton release.
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::Cancel, egui::pos2(start.x, start.y - 20.0)),
                egui::Event::PointerGone,
            ],
        );
        assert!(
            ctx.data(|d| d.get_temp::<TouchSlideGesture>(egui::Id::new("openrig_touch_slide_axis")))
                .is_none(),
            "TouchPhase::Cancel must clear TouchSlideGesture"
        );
        assert!(
            ctx.dragged_id().is_none(),
            "TouchPhase::Cancel must clear active drag"
        );
        assert_eq!(val, 40, "cancelled touch must not edit slider value");

        // 3. Subsequent touch horizontal drag still works cleanly.
        let far_right = egui::pos2(rect.right() - 10.0, start.y);
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::Start, start),
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::Move, far_right),
                egui::Event::PointerMoved(far_right),
            ],
        );
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::End, far_right),
                egui::Event::PointerButton {
                    pos: far_right,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerGone,
            ],
        );
        assert!(
            val > 80,
            "subsequent horizontal touch drag should work after cancel, got {val}"
        );

        // 4. On touch, PointerGone followed by a fresh press in the same frame must NOT cancel the new drag.
        step(
            &mut val,
            vec![
                egui::Event::PointerGone,
                te(egui::TouchPhase::Start, start),
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            ctx.dragged_id().is_some(),
            "same-frame PointerGone followed by fresh touch press must keep new drag active"
        );
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::End, start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerGone,
            ],
        );

        // 5. On desktop (touch: false), PointerGone must NOT cancel an active drag.
        let desk_ctx = egui::Context::default();
        desk_ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(1280.0, 720.0), false),
            );
        });
        let mut dt = 1.0_f64;
        let mut dval: u8 = 50;
        let mut dstep = |v: &mut u8, events: Vec<egui::Event>| -> egui::Rect {
            dt += 1.0 / 60.0;
            let mut r = egui::Rect::NOTHING;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1280.0, 720.0),
                )),
                time: Some(dt),
                events,
                ..Default::default()
            };
            let _ = desk_ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    r = ui.add(primary_slider(ui, v, 0..=127).show_value(false)).rect;
                });
            });
            r
        };
        let drect = dstep(&mut dval, vec![]);
        let dpos = drect.center();
        dstep(
            &mut dval,
            vec![
                egui::Event::PointerMoved(dpos),
                egui::Event::PointerButton {
                    pos: dpos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(desk_ctx.dragged_id().is_some());
        dstep(&mut dval, vec![egui::Event::PointerGone]);
        assert!(
            desk_ctx.dragged_id().is_some(),
            "desktop PointerGone must not invoke touch cancellation stop_dragging"
        );

        // 6. Same-frame [Touch::Start, PointerMoved, PointerButton(true), Touch::Cancel, PointerGone]
        //    cancels the slider drag cleanly.
        step(
            &mut val,
            vec![
                te(egui::TouchPhase::Start, start),
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                te(egui::TouchPhase::Cancel, start),
                egui::Event::PointerGone,
            ],
        );
        assert!(
            ctx.data(|d| d.get_temp::<TouchSlideGesture>(egui::Id::new("openrig_touch_slide_axis")))
                .is_none(),
            "same-frame press followed by cancel must clear TouchSlideGesture"
        );
        assert!(
            ctx.dragged_id().is_none(),
            "same-frame press followed by cancel must cancel slider drag"
        );

        // 7. Unrelated draggable widget (started_on_slider == false) must NOT have its drag
        //    cancelled by primary_slider's touch-cancel cleanup when PointerGone fires.
        let unrel_ctx = egui::Context::default();
        theme::apply(&unrel_ctx);
        theme::apply_touch(&unrel_ctx);
        unrel_ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("openrig_layout"),
                crate::layout::Layout::classify(vec2(360.0, 400.0), true),
            );
        });
        let mut ut = 1.0_f64;
        let mut uval: u8 = 40;
        let mut ustep = |v: &mut u8, events: Vec<egui::Event>| -> (egui::Rect, egui::Id) {
            ut += 1.0 / 60.0;
            let mut drag_rect = egui::Rect::NOTHING;
            let mut drag_id = egui::Id::NULL;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(ut),
                events,
                ..Default::default()
            };
            let _ = unrel_ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.allocate_response(vec2(120.0, 40.0), Sense::drag());
                    drag_rect = r.rect;
                    drag_id = r.id;
                    ui.add_space(20.0);
                    let _ = ui.add(primary_slider(ui, v, 0..=127).show_value(false));
                });
            });
            (drag_rect, drag_id)
        };
        let (urect, uid) = ustep(&mut uval, vec![]);
        let upos = urect.center();
        ustep(
            &mut uval,
            vec![
                te(egui::TouchPhase::Start, upos),
                egui::Event::PointerMoved(upos),
                egui::Event::PointerButton {
                    pos: upos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(unrel_ctx.dragged_id(), Some(uid));
        ustep(&mut uval, vec![egui::Event::PointerGone]);
        assert_eq!(
            unrel_ctx.dragged_id(),
            Some(uid),
            "unrelated widget drag (started_on_slider == false) must not be cancelled by primary_slider"
        );
    }
}
