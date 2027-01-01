//! Reusable OpenRig UI drawing primitives shared across all hardware modules.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, Pos2, RichText, Sense, Shape, Stroke};

/// Small uppercase muted section label.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title.to_uppercase())
            .size(11.0)
            .strong()
            .color(theme::MUTED),
    );
}

/// Text size of choice rows ([`choice_label`] + [`choice`]), the same in every app and panel.
const CHOICE_TEXT: f32 = 12.0;

/// Height of the controls in a choice or toolbar row. Small items in such a row (lights, colour
/// swatches, [`choice_label`]) take this height and draw centred in it, so they line up with the
/// buttons' middle instead of the top of the row.
pub fn choice_row_height(ui: &egui::Ui) -> f32 {
    let text_h = ui.fonts(|f| f.row_height(&egui::FontId::proportional(CHOICE_TEXT)));
    (text_h + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y)
}

/// Size of a form row's label text (muted, like "Monitor Vol:").
pub const FORM_LABEL_TEXT: f32 = 11.5;

/// Width of a form's label column: its widest label, so every row's controls start at one x.
pub fn form_label_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    ui.fonts(|f| {
        labels
            .iter()
            .map(|t| {
                f.layout_no_wrap(
                    t.to_string(),
                    egui::FontId::proportional(FORM_LABEL_TEXT),
                    theme::MUTED,
                )
                .size()
                .x
            })
            .fold(0.0, f32::max)
    })
}

/// One form row: a label in a column `label_w` wide, then the row's controls, all on one centre
/// line. The row's height is fixed up front (a button's height): egui lays a row out in one pass,
/// so a label centred before a taller dropdown or chip is added would otherwise sit above it.
pub fn form_row<R>(
    ui: &mut egui::Ui,
    label_w: f32,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let button_h =
        ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
    let h = choice_row_height(ui).max(button_h);
    if crate::layout::get(ui.ctx()).compact() {
        // A phone: the name over its choices, which wrap, so no row runs off the screen.
        if !label.is_empty() {
            ui.label(
                RichText::new(label)
                    .size(FORM_LABEL_TEXT)
                    .color(theme::MUTED),
            );
        }
        return ui
            .horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = h;
                add(ui)
            })
            .inner;
    }
    let w = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let controls_w = (w - label_w - gap).max(120.0);
    // Keep the label column fixed on the left and wrap controls cleanly inside the right column
    // whenever a tablet/foldable window is narrower than a full single line (stays on one exact
    // centerline when everything fits, e.g. desktop).
    ui.allocate_ui_with_layout(
        vec2(w, h),
        egui::Layout::left_to_right(egui::Align::TOP),
        |ui| {
            ui.set_min_height(h);
            ui.spacing_mut().interact_size.y = h;
            ui.allocate_ui_with_layout(
                vec2(label_w, h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(label_w);
                    ui.label(
                        RichText::new(label)
                            .size(FORM_LABEL_TEXT)
                            .color(theme::MUTED),
                    );
                },
            );
            ui.allocate_ui_with_layout(
                vec2(controls_w, h),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.set_min_height(h);
                    ui.set_max_width(controls_w);
                    ui.spacing_mut().interact_size.y = h;
                    add(ui)
                },
            )
            .inner
        },
    )
    .inner
}

/// Label in front of a row of exclusive choices, e.g. "View:" or "Footswitch:".
pub fn choice_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    // Centred on the height of the controls next to it, so its text lines up with theirs.
    let h = choice_row_height(ui);
    // In the parent's direction, so it also sits right in a right-to-left row.
    let layout = if ui.layout().prefer_right_to_left() {
        egui::Layout::right_to_left(egui::Align::Center)
    } else {
        egui::Layout::left_to_right(egui::Align::Center)
    };
    ui.allocate_ui_with_layout(vec2(0.0, h), layout, |ui| {
        ui.label(RichText::new(text).size(CHOICE_TEXT).color(theme::MUTED))
    })
    .inner
}

/// One exclusive choice in such a row ("Focused · Active Only · All", "A/B Dual · Stomp Bypass ·
/// Extended Cycle"): uses bordered clickable chips so inactive options clearly read as controls.
pub fn choice<V: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut V,
    value: V,
    text: &str,
) -> egui::Response {
    let accent = ui.visuals().selection.bg_fill;
    let selected = *current == value;
    let mut r = choice_chip(ui, selected, text, accent);
    if r.clicked() && !selected {
        *current = value;
        r.mark_changed();
    }
    r
}

/// Compact pill button for secondary inline actions ("Pull from Pedal", "EQ block ->") that
/// would otherwise read like static text when unhovered.
pub fn action_link(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
    accent: Color32,
) -> egui::Response {
    let h = choice_row_height(ui);
    // Avoid `ui.scope(...)` here: in egui 0.31 a nested Ui breaks `horizontal_wrapped` line
    // wrapping across sibling controls on narrow viewports.
    let style = ui.style_mut();
    let prev_btn_font = style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(CHOICE_TEXT),
    );
    let prev_override = style.visuals.override_text_color;
    let prev_inactive = style.visuals.widgets.inactive;
    let prev_hovered = style.visuals.widgets.hovered;
    let prev_active = style.visuals.widgets.active;

    let v = &mut style.visuals;
    v.override_text_color = None;
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
    ] {
        w.corner_radius = CornerRadius::same(6);
    }
    v.widgets.inactive.weak_bg_fill = theme::CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, accent.gamma_multiply(0.35));
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.hovered.weak_bg_fill = theme::CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.weak_bg_fill = accent.gamma_multiply(0.25);
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    let resp = ui.add(
        egui::Button::new(label)
            .min_size(vec2(0.0, h))
            .wrap_mode(egui::TextWrapMode::Extend),
    );

    let style = ui.style_mut();
    match prev_btn_font {
        Some(f) => {
            style.text_styles.insert(egui::TextStyle::Button, f);
        }
        None => {
            style.text_styles.remove(&egui::TextStyle::Button);
        }
    }
    style.visuals.override_text_color = prev_override;
    style.visuals.widgets.inactive = prev_inactive;
    style.visuals.widgets.hovered = prev_hovered;
    style.visuals.widgets.active = prev_active;
    resp
}

/// Explains a disabled control on pointer hover and (when `notice` is provided) on touch/primary tap.
pub fn disabled_hint(
    ui: &egui::Ui,
    resp: egui::Response,
    reason: &str,
    notice: Option<&mut Option<String>>,
) -> egui::Response {
    if let Some(slot) = notice {
        let tapped = ui.input(|i| {
            i.pointer.primary_clicked()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| resp.rect.contains(p))
        });
        if tapped {
            *slot = Some(reason.to_string());
        }
    }
    resp.on_disabled_hover_text(reason)
}

/// Interactive pill/chip for mutually-exclusive choices. Unlike `ui.selectable_value` (which
/// draws inactive options as plain text with no fill or border), inactive chips keep a resting
/// fill and crisp 1px border so they clearly read as clickable controls, while active chips use
/// `accent` for clear contrast and hover feedback.
pub fn choice_chip(
    ui: &mut egui::Ui,
    selected: bool,
    label: impl Into<egui::WidgetText>,
    accent: Color32,
) -> egui::Response {
    let h = choice_row_height(ui);
    // Avoid `ui.scope(...)` here: in egui 0.31 a nested Ui breaks `horizontal_wrapped` line
    // wrapping across sibling chips, laying long chip rows out on one line past narrow viewports.
    let style = ui.style_mut();
    let prev_btn_font = style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(CHOICE_TEXT),
    );
    let prev_override = style.visuals.override_text_color;
    let prev_inactive = style.visuals.widgets.inactive;
    let prev_hovered = style.visuals.widgets.hovered;
    let prev_active = style.visuals.widgets.active;

    let v = &mut style.visuals;
    v.override_text_color = None;
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
    ] {
        w.corner_radius = CornerRadius::same(6);
    }
    if selected {
        v.widgets.inactive.weak_bg_fill = accent.gamma_multiply(0.36);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, accent);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, theme::TEXT);
        v.widgets.hovered.weak_bg_fill = accent.gamma_multiply(0.50);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
        v.widgets.active.weak_bg_fill = accent.gamma_multiply(0.60);
        v.widgets.active.bg_stroke = Stroke::new(1.2_f32, accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    } else {
        let resting_fg = Color32::from_rgb(0xc4, 0xc9, 0xd4);
        v.widgets.inactive.weak_bg_fill = theme::CARD;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::LINE);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, resting_fg);
        v.widgets.hovered.weak_bg_fill = theme::CARD_HOVER;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent.gamma_multiply(0.6));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, theme::TEXT);
        v.widgets.active.weak_bg_fill = theme::CARD_HOVER;
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, theme::TEXT);
    }

    let resp = ui.add(
        egui::Button::new(label)
            .min_size(vec2(0.0, h))
            .wrap_mode(egui::TextWrapMode::Extend),
    );

    let style = ui.style_mut();
    match prev_btn_font {
        Some(f) => {
            style.text_styles.insert(egui::TextStyle::Button, f);
        }
        None => {
            style.text_styles.remove(&egui::TextStyle::Button);
        }
    }
    style.visuals.override_text_color = prev_override;
    style.visuals.widgets.inactive = prev_inactive;
    style.visuals.widgets.hovered = prev_hovered;
    style.visuals.widgets.active = prev_active;
    resp
}

/// Framed card container with a fixed outer width and inner padding.
pub fn card(
    ui: &mut egui::Ui,
    outer_w: f32,
    pad: f32,
    fill: Color32,
    border: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let inner_w = (outer_w - pad * 2.0).max(40.0);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui);
        });
}

/// Compact pill status badge (e.g. `"UP TO DATE"`, `"SHA-256"`, `"ACTIVE"`).
pub fn status_badge(ui: &mut egui::Ui, label: &str, color: Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.16))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).strong().size(10.5).color(color));
        });
}

/// Paints a crisp, anti-aliased vector heart using native egui primitives (two circular lobes
/// + a 45°-rotated square) so it never depends on Unicode font glyphs.
pub fn paint_heart(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let d = size * 0.41;
    let cx = center.x;
    let cy = center.y + 0.1035 * d;
    let r = d * std::f32::consts::FRAC_1_SQRT_2;

    painter.circle_filled(pos2(cx - 0.5 * d, cy - 0.5 * d), r, color);
    painter.circle_filled(pos2(cx + 0.5 * d, cy - 0.5 * d), r, color);
    painter.add(Shape::convex_polygon(
        vec![
            pos2(cx, cy - d),
            pos2(cx + d, cy),
            pos2(cx, cy + d),
            pos2(cx - d, cy),
        ],
        color,
        Stroke::NONE,
    ));
}

/// Paints single-line text inside `clip_rect`.
///
/// - If it fits within `clip_rect.width()`, renders statically and left-aligned.
/// - If it overflows and the pointer is **not** hovering `clip_rect` (idle), ALWAYS starts from
///   the first character at `clip_rect.left()` and truncates cleanly on the right with `"…"`.
/// - If it overflows and the pointer **is** hovering `clip_rect`, smoothly ping-pong scrolls
///   starting cleanly from character 0 so the user can read the full name.
pub fn paint_scrolling_text(
    ui: &egui::Ui,
    clip_rect: egui::Rect,
    text: &str,
    font_id: egui::FontId,
    color: Color32,
) {
    if clip_rect.width() <= 1.0 || !ui.is_rect_visible(clip_rect) {
        return;
    }
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_id.clone(), color);
    let text_w = galley.size().x;
    let box_w = clip_rect.width();
    let y = clip_rect.center().y - galley.size().y * 0.5;
    let painter = ui
        .painter()
        .with_clip_rect(clip_rect.intersect(ui.clip_rect()));

    if text_w <= box_w + 0.5 {
        painter.galley(pos2(clip_rect.left(), y), galley, color);
        return;
    }

    let hover_id = ui.id().with(("openrig_scroll_hover", text));
    let hovered = ui.rect_contains_pointer(clip_rect);
    if !hovered {
        ui.ctx().data_mut(|d| {
            d.remove::<f64>(hover_id);
        });
        let truncated =
            truncate_galley_with_ellipsis(ui.painter(), &galley, text, font_id, color, box_w);
        let ty = clip_rect.center().y - truncated.size().y * 0.5;
        painter.galley(pos2(clip_rect.left(), ty), truncated, color);
        return;
    }

    let now = ui.input(|i| i.time);
    let start_t = ui.ctx().data_mut(|d| *d.get_temp_mut_or(hover_id, now));
    let elapsed = (now - start_t).max(0.0);

    let overflow = (text_w - box_w) as f64;
    let pause_start = 0.45_f64;
    let speed_fwd = 42.0_f64; // px/s
    let pause_end = 1.0_f64;
    let speed_back = 56.0_f64; // px/s
    let dur_fwd = (overflow / speed_fwd).max(0.25);
    let dur_back = (overflow / speed_back).max(0.25);
    let period = pause_start + dur_fwd + pause_end + dur_back;
    let t = elapsed % period;

    let frac = if t < pause_start {
        0.0
    } else if t < pause_start + dur_fwd {
        (t - pause_start) / dur_fwd
    } else if t < pause_start + dur_fwd + pause_end {
        1.0
    } else {
        1.0 - (t - pause_start - dur_fwd - pause_end) / dur_back
    };
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
    let offset = (overflow * frac) as f32;
    painter.galley(pos2(clip_rect.left() - offset, y), galley, color);
}

/// Finds the longest UTF-8 prefix of `text` that fits inside `max_w` with a trailing `"…"` using
/// the already-shaped `galley` glyph positions (O(N) scan + 1 final layout instead of binary search).
fn truncate_galley_with_ellipsis(
    painter: &egui::Painter,
    galley: &egui::Galley,
    text: &str,
    font_id: egui::FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    if text.is_empty() {
        return painter.layout_no_wrap(String::new(), font_id, color);
    }
    let ellipsis = painter.layout_no_wrap("…".to_owned(), font_id.clone(), color);
    let budget = max_w + 0.5 - ellipsis.size().x;
    if budget <= 0.0 {
        return ellipsis;
    }
    let mut end_byte = 0usize;
    if let Some(row) = galley.rows.first() {
        let mut x = 0.0f32;
        for ((byte_idx, ch), glyph) in text.char_indices().zip(row.glyphs.iter()) {
            x += glyph.advance_width;
            if x <= budget {
                end_byte = byte_idx + ch.len_utf8();
            } else {
                break;
            }
        }
    }
    if end_byte == 0 {
        return ellipsis;
    }
    let prefix = text[..end_byte].trim_end();
    if prefix.is_empty() {
        return ellipsis;
    }
    let mut candidate = String::with_capacity(prefix.len() + '…'.len_utf8());
    candidate.push_str(prefix);
    candidate.push('…');
    painter.layout_no_wrap(candidate, font_id, color)
}

/// A clickable sidebar row: optional dim tag (e.g. `"2B"` or `"01"`), scrolling text,
/// selection highlight, and active accent bar.
pub fn row(
    ui: &mut egui::Ui,
    tag: Option<&str>,
    text: &str,
    selected: bool,
    active: bool,
    accent: Color32,
) -> egui::Response {
    row_with(ui, Sense::click(), tag, text, selected, active, accent)
}

/// [`row`] with a custom `Sense` (e.g. click-and-drag for reorderable presets).
pub fn row_with(
    ui: &mut egui::Ui,
    sense: Sense,
    tag: Option<&str>,
    text: &str,
    selected: bool,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let row_w = (ui.available_width() - 4.0).max(100.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 26.0), sense);
    let p = ui.painter();
    if selected || resp.hovered() {
        p.rect_filled(
            rect,
            CornerRadius::same(6),
            if selected {
                theme::CARD
            } else {
                theme::CARD_HOVER
            },
        );
    }
    if active {
        p.rect_filled(
            egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
            CornerRadius::same(2),
            accent,
        );
    }
    let mut x = rect.left() + 12.0;
    if let Some(tag) = tag {
        p.text(
            pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            tag,
            egui::FontId::monospace(12.0),
            theme::MUTED,
        );
        x += 36.0;
    }
    let color = if selected || active {
        theme::TEXT
    } else {
        theme::MUTED
    };
    let text_rect = egui::Rect::from_min_max(
        pos2(x, rect.top()),
        pos2((rect.right() - 8.0).max(x), rect.bottom()),
    );
    paint_scrolling_text(ui, text_rect, text, egui::FontId::proportional(14.0), color);
    resp
}

/// Reads discrete mouse-wheel ticks while the pointer hovers `resp`, consuming the wheel event
/// and zeroing `smooth_scroll_delta` / `raw_scroll_delta` so enclosing `ScrollArea`s do not
/// scroll while fine-tuning a slider.
///
/// Scroll up returns positive steps (`+1` per detent); scroll down returns negative steps (`-1`).
pub fn wheel_steps(ui: &egui::Ui, resp: &egui::Response) -> i32 {
    if !resp.hovered() {
        return 0;
    }

    let mut line_steps: i32 = 0;
    let mut point_delta: f32 = 0.0;

    ui.input_mut(|i| {
        let mut kept = Vec::with_capacity(i.events.len());
        for ev in i.events.drain(..) {
            match ev {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } if !modifiers.ctrl && !modifiers.mac_cmd && !modifiers.command => {
                    let d = if delta.y.abs() >= delta.x.abs() {
                        delta.y
                    } else {
                        delta.x
                    };
                    if d != 0.0 {
                        match unit {
                            egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => {
                                line_steps += d.signum() as i32;
                            }
                            egui::MouseWheelUnit::Point => {
                                point_delta += d;
                            }
                        }
                    }
                }
                other => kept.push(other),
            }
        }
        i.events = kept;
        // Swallow any smoothed scroll tail while hovering a slider so the ScrollArea stays put.
        i.smooth_scroll_delta = egui::Vec2::ZERO;
        i.raw_scroll_delta = egui::Vec2::ZERO;
    });

    let mut point_steps = 0i32;
    if point_delta != 0.0 {
        let acc_id = resp.id.with("openrig_wheel_pt_acc");
        ui.ctx().data_mut(|d| {
            let acc = d.get_temp_mut_or(acc_id, 0.0_f32);
            *acc += point_delta;
            const PTS_PER_STEP: f32 = 12.0;
            let whole = (*acc / PTS_PER_STEP).trunc() as i32;
            if whole != 0 {
                *acc -= whole as f32 * PTS_PER_STEP;
                point_steps = whole;
            }
        });
    }

    line_steps + point_steps
}

/// Keyboard arrow fine-tuning (`ArrowLeft`/`ArrowDown` = -1, `ArrowRight`/`ArrowUp` = +1;
/// hold `Shift` for ±5) on a hovered or most-recently-clicked slider when no text input is active.
///
/// Clicking or dragging a slider remembers it as the active keyboard target so the user can fine-tune
/// it with arrow keys without holding the cursor over it. Hovering a different slider takes priority
/// immediately, and `Escape` clears the active target.
fn arrow_steps(ui: &egui::Ui, resp: &egui::Response) -> i32 {
    let active_key = egui::Id::new("openrig_slider_arrow_active");
    let hover_key = egui::Id::new("openrig_slider_arrow_hover");
    let frame = ui.ctx().cumulative_pass_nr();

    if resp.clicked_by(egui::PointerButton::Primary)
        || resp.dragged_by(egui::PointerButton::Primary)
    {
        ui.ctx().data_mut(|d| d.insert_temp(active_key, resp.id));
    }
    if resp.hovered() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(hover_key, (frame, resp.id)));
    }
    if ui.ctx().wants_keyboard_input() {
        return 0;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.ctx().data_mut(|d| d.remove::<egui::Id>(active_key));
        return 0;
    }

    let is_target = if resp.hovered() {
        true
    } else {
        let active: Option<egui::Id> = ui.ctx().data(|d| d.get_temp(active_key));
        let last_hover: Option<(u64, egui::Id)> = ui.ctx().data(|d| d.get_temp(hover_key));
        let another_hovered =
            last_hover.is_some_and(|(f, id)| id != resp.id && frame.saturating_sub(f) <= 1);
        active == Some(resp.id) && !another_hovered
    };
    if !is_target || resp.has_focus() {
        // When egui itself focused the slider (e.g. Tab), egui::Slider already handled arrow keys
        // for this frame; skip here to avoid double-stepping.
        return 0;
    }

    let mut delta = 0i32;
    ui.input_mut(|i| {
        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight)
            || i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp)
        {
            delta += 5;
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
            || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
        {
            delta += 1;
        }
        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft)
            || i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown)
        {
            delta -= 5;
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
            || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
        {
            delta -= 1;
        }
    });
    if delta != 0 {
        ui.ctx().data_mut(|d| d.insert_temp(active_key, resp.id));
    }
    delta
}

/// Pure helper: steps `value` by `steps * step` snapped cleanly to `step` multiples inside `range`
/// with no floating-point drift or `-0.0`.
pub fn step_f32_quantized(
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    steps: i32,
) -> f32 {
    if steps == 0 || step <= 0.0 {
        return value.clamp(*range.start(), *range.end());
    }
    let inv = 1.0 / step;
    let next_idx = (value * inv).round() + steps as f32;
    let clean = (next_idx / inv).clamp(*range.start(), *range.end());
    let clean = (clean * inv).round() / inv;
    let clean = clean.clamp(*range.start(), *range.end());
    if clean == 0.0 {
        0.0
    } else {
        clean
    }
}

/// Applies mouse-wheel fine stepping to an `f32` slider or drag value while hovered.
pub fn apply_wheel_f32(
    ui: &egui::Ui,
    resp: &mut egui::Response,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
) -> bool {
    let steps = wheel_steps(ui, resp) + arrow_steps(ui, resp);
    if steps == 0 {
        return false;
    }
    let next = step_f32_quantized(*value, range, step, steps);
    if (next - *value).abs() > 1e-6 {
        *value = next;
        resp.mark_changed();
        true
    } else {
        false
    }
}

/// Applies mouse-wheel & keyboard-arrow stepping to a `u8` slider by `step` units per detent.
pub fn apply_wheel_u8(
    ui: &egui::Ui,
    resp: &mut egui::Response,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    step: u8,
) -> bool {
    let steps = wheel_steps(ui, resp) + arrow_steps(ui, resp);
    if steps == 0 {
        return false;
    }
    let step_i = step.max(1) as i32;
    let next =
        (*value as i32 + steps * step_i).clamp(*range.start() as i32, *range.end() as i32) as u8;
    if next != *value {
        *value = next;
        resp.mark_changed();
        true
    } else {
        false
    }
}

/// Pure helper: advances a `u8` parameter by `steps` discrete displayed values according to `fmt`,
/// so every wheel detent moves by the smallest visible step (e.g. `1%`, `0.5 dB`, `1 st`) and
/// cleanly reaches exact `range.start()` / `range.end()` at the boundaries.
pub fn step_u8_distinct(
    value: u8,
    range: std::ops::RangeInclusive<u8>,
    steps: i32,
    fmt: impl Fn(u8) -> String,
) -> u8 {
    let lo = *range.start();
    let hi = *range.end();
    let mut cur = value.clamp(lo, hi);
    if steps == 0 || lo >= hi {
        return cur;
    }
    let dir = steps.signum();
    let lo_lbl = fmt(lo);
    let hi_lbl = fmt(hi);
    for _ in 0..steps.unsigned_abs() {
        let cur_lbl = fmt(cur);
        let mut cand = cur as i32;
        loop {
            cand += dir;
            if cand < lo as i32 {
                cur = lo;
                break;
            }
            if cand > hi as i32 {
                cur = hi;
                break;
            }
            let c = cand as u8;
            let lbl = fmt(c);
            if lbl != cur_lbl {
                if dir < 0 && lbl == lo_lbl {
                    cur = lo;
                } else if dir > 0 && lbl == hi_lbl {
                    cur = hi;
                } else {
                    cur = c;
                }
                break;
            }
            if (dir < 0 && c == lo) || (dir > 0 && c == hi) {
                cur = c;
                break;
            }
        }
    }
    cur
}

/// Applies mouse-wheel stepping to a `u8` slider, moving by the smallest distinct formatted value
/// on every detent while hovered.
pub fn apply_wheel_u8_distinct(
    ui: &egui::Ui,
    resp: &mut egui::Response,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    fmt: impl Fn(u8) -> String,
) -> bool {
    let steps = wheel_steps(ui, resp) + arrow_steps(ui, resp);
    if steps == 0 {
        return false;
    }
    let next = step_u8_distinct(*value, range, steps, fmt);
    if next != *value {
        *value = next;
        resp.mark_changed();
        true
    } else {
        false
    }
}

/// A `ComboBox` whose popup height resizes cleanly whenever `dynamic_key` (e.g. row count or
/// mode flag) changes, without ever orphaning `egui::Memory::popup` if `dynamic_key` changes
/// while the popup is open (which would otherwise leave `any_popup_open()` stuck `true` and
/// disable keyboard shortcuts and Modal `Escape`).
pub fn dynamic_combo_box<B: std::hash::Hash + Copy, K: std::hash::Hash + Copy>(
    ui: &egui::Ui,
    base_salt: B,
    dynamic_key: K,
) -> egui::ComboBox {
    let salt = (base_salt, dynamic_key);
    let cur_popup_id = ui.make_persistent_id(egui::Id::new(salt)).with("popup");
    let track_id = ui.make_persistent_id(("openrig_dyn_combo_popup", base_salt));
    if let Some(prev) = ui.ctx().data(|d| d.get_temp::<egui::Id>(track_id)) {
        if prev != cur_popup_id && ui.memory(|m| m.is_popup_open(prev)) {
            ui.memory_mut(|m| m.open_popup(cur_popup_id));
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(track_id, cur_popup_id));
    egui::ComboBox::from_id_salt(salt)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `dynamic_combo_box` resizes cleanly when rows are added/removed while closed AND when the
    /// dynamic key changes while the popup is open (never leaking `any_popup_open()`).
    #[test]
    fn dynamic_combo_box_resizes_closed_and_open_without_leaking_popup_state() {
        use egui::{pos2, vec2, Event, PointerButton, Rect};
        let ctx = egui::Context::default();
        let mut button = Rect::NOTHING;
        let mut shown = 0usize;
        let run = |n: usize, events: Vec<Event>, button: &mut Rect, shown: &mut usize| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 600.0))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                ctx.style_mut(|s| {
                    s.spacing.item_spacing = vec2(8.0, 8.0);
                    s.spacing.button_padding = vec2(10.0, 5.0);
                });
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = super::dynamic_combo_box(ui, "dyn_combo_test", n)
                        .selected_text("x")
                        .show_ui(ui, |ui| {
                            let clip = ui.clip_rect();
                            (0..n)
                                .filter(|i| {
                                    clip.contains_rect(ui.selectable_label(false, format!("Row {i}")).rect)
                                })
                                .count()
                        });
                    *button = r.response.rect;
                    *shown = r.inner.unwrap_or(0);
                });
            });
        };
        let click = |at: egui::Pos2| {
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };

        // 1. Open with 2 rows -> both visible.
        run(2, vec![], &mut button, &mut shown);
        let at = button.center();
        run(2, click(at), &mut button, &mut shown);
        for _ in 0..3 {
            run(2, vec![], &mut button, &mut shown);
        }
        assert_eq!(shown, 2);
        assert!(ctx.memory(|m| m.any_popup_open()));

        // 2. While STILL OPEN, row count grows 2 -> 4: popup migrates, stays open, shows all 4 rows.
        for _ in 0..4 {
            run(4, vec![], &mut button, &mut shown);
        }
        assert!(ctx.memory(|m| m.any_popup_open()), "popup must stay open across live key change");
        assert_eq!(shown, 4, "migrated popup must show all 4 rows");

        // 3. Clicking the button closes the migrated popup cleanly with zero leaked popup state.
        run(4, click(at), &mut button, &mut shown);
        run(4, vec![], &mut button, &mut shown);
        assert!(!ctx.memory(|m| m.any_popup_open()), "closing migrated popup must clear Memory::popup");

        // 4. Reopening after growing 4 -> 6 while closed also shows all 6 rows.
        run(6, vec![], &mut button, &mut shown);
        run(6, click(at), &mut button, &mut shown);
        for _ in 0..3 {
            run(6, vec![], &mut button, &mut shown);
        }
        assert_eq!(shown, 6);
    }

    /// A form row's label, checkbox, chip and dropdown share one centre line with the shipped theme.
    /// egui places a dropdown as if it were `interact_size.y` tall: this caught it 3 px low.
    #[test]
    fn form_row_items_share_one_centre_line() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::form_row(ui, 120.0, "Engine:", |ui| {
                            ui.checkbox(&mut true, "Mix");
                            let _ = ui.selectable_label(true, "Stereo amp");
                            egui::ComboBox::from_id_salt("c")
                                .selected_text("Auto")
                                .show_ui(ui, |_| {});
                        });
                    });
                })
                .shapes;
        }
        let centres: Vec<(String, f32)> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.pos.y + t.galley.rect.center().y,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(centres.len(), 4, "{centres:?}");
        for (t, y) in &centres {
            assert!(
                (y - centres[0].1).abs() <= 0.5,
                "{t:?} at {y} vs label at {}: {centres:?}",
                centres[0].1
            );
        }
    }

    #[test]
    fn choice_chip_draws_resting_fill_and_border_when_inactive() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let accent = theme::CYAN;
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let _ = super::choice_chip(ui, true, "Active Only", accent);
                    let _ = super::choice_chip(ui, false, "All", accent);
                });
            });
        });
        let has_inactive_rect = out.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => {
                r.fill == theme::CARD && r.stroke.width >= 1.0 && r.stroke.color == theme::LINE
            }
            _ => false,
        });
        let has_active_rect = out.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.stroke.width >= 1.0 && r.stroke.color == accent,
            _ => false,
        });
        assert!(
            has_inactive_rect,
            "inactive choice_chip must paint resting CARD fill and LINE border"
        );
        assert!(
            has_active_rect,
            "active choice_chip must paint accent border"
        );
    }

    #[test]
    fn choice_chip_wraps_to_next_row_without_vertical_character_squeezing() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(260.0, 300.0))),
            ..Default::default()
        };
        let mut heights = Vec::new();
        let mut max_h = 0.0_f32;
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_max_width(240.0);
                max_h = choice_row_height(ui) + 6.0;
                ui.horizontal_wrapped(|ui| {
                    for label in [
                        "All",
                        "Widgets",
                        "Global & Actions",
                        "Block Knobs",
                        "Cab / Split / Delay & Rev",
                    ] {
                        let resp = super::choice_chip(ui, label == "All", label, theme::CYAN);
                        heights.push(resp.rect.height());
                    }
                });
            });
        });
        assert!(!heights.is_empty());
        for (i, h) in heights.into_iter().enumerate() {
            assert!(
                h <= max_h,
                "choice_chip #{i} height {h:.1} exceeded single-line cap {max_h:.1}"
            );
        }
    }

    #[test]
    fn choice_draws_resting_fill_and_border_for_unselected_options() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut selected = 0u8;
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let _ = super::choice(ui, &mut selected, 0, "Focused");
                    let _ = super::choice(ui, &mut selected, 1, "Active Only");
                    let _ = super::choice(ui, &mut selected, 2, "All");
                });
            });
        });
        let inactive_rects = out
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::Rect(r) => {
                    r.fill == theme::CARD && r.stroke.width >= 1.0 && r.stroke.color == theme::LINE
                }
                _ => false,
            })
            .count();
        assert!(
            inactive_rects >= 2,
            "unselected widgets::choice options must draw resting fill and border (got {inactive_rects})"
        );
    }

    #[test]
    fn wheel_f32_steps_by_exact_tenth_db() {
        let mut v = -6.1_f32;
        v = step_f32_quantized(v, -24.0..=24.0, 0.1, 1);
        assert_eq!(format!("{v:+.1}"), "-6.0");
        v = step_f32_quantized(v, -24.0..=24.0, 0.1, 1);
        assert_eq!(format!("{v:+.1}"), "-5.9");
        v = step_f32_quantized(v, -24.0..=24.0, 0.1, -1);
        assert_eq!(format!("{v:+.1}"), "-6.0");

        // Unsnapped dragged value still steps cleanly to the next 0.1 dB
        let snapped = step_f32_quantized(-6.1342, -24.0..=24.0, 0.1, 1);
        assert_eq!(format!("{snapped:+.1}"), "-6.0");

        // Crossing zero never produces "-0.0"
        let zero = step_f32_quantized(-0.1, -24.0..=24.0, 0.1, 1);
        assert_eq!(zero, 0.0);
        assert!(zero.is_sign_positive());
    }

    #[test]
    fn wheel_u8_distinct_steps_percent_and_boost_cleanly() {
        let pct = |v: u8| format!("{}%", (v as u32 * 100) / 127);
        let mut v = 0u8;
        for expected in 1..=100u32 {
            v = step_u8_distinct(v, 0..=127, 1, pct);
            assert_eq!(pct(v), format!("{expected}%"));
        }
        assert_eq!(v, 127);
        for expected in (0..100u32).rev() {
            v = step_u8_distinct(v, 0..=127, -1, pct);
            assert_eq!(pct(v), format!("{expected}%"));
        }
        assert_eq!(v, 0);

        let boost = |cc: u8| {
            let db = ((cc as u32 * 24 + 63) / 127) as f32 * 0.5;
            format!("+{db:.1} dB")
        };
        let mut b = 0u8;
        b = step_u8_distinct(b, 0..=127, 1, boost);
        assert_eq!(boost(b), "+0.5 dB");
        b = step_u8_distinct(b, 0..=127, 1, boost);
        assert_eq!(boost(b), "+1.0 dB");
        b = step_u8_distinct(b, 0..=127, -2, boost);
        assert_eq!(b, 0);
        assert_eq!(boost(b), "+0.0 dB");
    }

    #[test]
    fn panels_menu_right_click_context_menu_fires_cleanly() {
        let ctx = egui::Context::default();
        let panels = [
            PanelToggle {
                key: "p_a",
                label: "Panel A",
                hint: "",
            },
            PanelToggle {
                key: "p_b",
                label: "Panel B",
                hint: "",
            },
        ];
        let mut t = 0.0;
        let mut clicked_map = false;

        let mut step = |clicked_map: &mut bool,
                        events: Vec<egui::Event>|
         -> (egui::Rect, Option<egui::Rect>, Option<egui::Rect>) {
            t += 1.0 / 60.0;
            let mut btn_rect = egui::Rect::NOTHING;
            let mut row_rect = None;
            let mut menu_item_rect = None;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(600.0, 400.0),
                )),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("t").show(ctx, |ui| {
                    panels_menu_button_with(ui, "test_panels", &panels, None, |_ui, p, r| {
                        if p.key == "p_a" {
                            row_rect = Some(r.rect);
                            r.context_menu(|ui| {
                                let b = ui.button("Map Key");
                                menu_item_rect = Some(b.rect);
                                if b.clicked() {
                                    *clicked_map = true;
                                }
                            });
                        }
                    });
                    btn_rect = ui.min_rect();
                });
            });
            (btn_rect, row_rect, menu_item_rect)
        };

        // 1. Open Panels popup
        let (btn, _, _) = step(&mut clicked_map, vec![]);
        let btn_pt = pos2(btn.left() + 10.0, btn.center().y);
        step(
            &mut clicked_map,
            vec![
                egui::Event::PointerMoved(btn_pt),
                egui::Event::PointerButton {
                    pos: btn_pt,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let (_, row_r, _) = step(
            &mut clicked_map,
            vec![egui::Event::PointerButton {
                pos: btn_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            row_r.is_some(),
            "Panels popup should open and render Panel A"
        );

        // 2. Hover, then right-click Panel A checkbox inside popup
        let (_, r2, _) = step(&mut clicked_map, vec![]);
        let row_pt = r2.expect("settled row rect").center();
        step(&mut clicked_map, vec![egui::Event::PointerMoved(row_pt)]);
        step(
            &mut clicked_map,
            vec![egui::Event::PointerButton {
                pos: row_pt,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let (_, _, item_r) = step(
            &mut clicked_map,
            vec![egui::Event::PointerButton {
                pos: row_pt,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let (_, _, item_r2) = step(&mut clicked_map, vec![]);
        let item_pt = item_r2
            .or(item_r)
            .expect("Right-click on Panel A must open context_menu")
            .center();

        // 3. Hover, then left-click "Map Key" inside the context menu
        let (_, _, ir_h) = step(&mut clicked_map, vec![egui::Event::PointerMoved(item_pt)]);
        let (_, _, ir_p) = step(
            &mut clicked_map,
            vec![egui::Event::PointerButton {
                pos: item_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let (_, _, ir_r) = step(
            &mut clicked_map,
            vec![egui::Event::PointerButton {
                pos: item_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(clicked_map, "Clicking 'Map Key' inside Panels row context_menu must fire (item_pt={item_pt:?} ir_h={ir_h:?} ir_p={ir_p:?} ir_r={ir_r:?})");
    }

    #[test]
    fn slider_arrow_keys_fine_tune_hovered_and_last_clicked() {
        let ctx = egui::Context::default();
        let mut a: u8 = 50;
        let mut b: u8 = 50;
        let mut t = 0.0;
        let pct = |v: u8| format!("{}%", (v as u32 * 100) / 127);

        let mut step = |a: &mut u8,
                        b: &mut u8,
                        shift: bool,
                        events: Vec<egui::Event>|
         -> (egui::Rect, egui::Rect) {
            t += 1.0 / 60.0;
            let mut ra = egui::Rect::NOTHING;
            let mut rb = egui::Rect::NOTHING;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(400.0, 200.0),
                )),
                time: Some(t),
                modifiers: if shift {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                },
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut r1 =
                        ui.add(crate::rig::primary_slider(ui, a, 0..=127).show_value(false));
                    apply_wheel_u8_distinct(ui, &mut r1, a, 0..=127, pct);
                    ra = r1.rect;
                    let mut r2 =
                        ui.add(crate::rig::primary_slider(ui, b, 0..=127).show_value(false));
                    apply_wheel_u8_distinct(ui, &mut r2, b, 0..=127, pct);
                    rb = r2.rect;
                });
            });
            (ra, rb)
        };

        let key = |k: egui::Key, shift: bool| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: if shift {
                egui::Modifiers::SHIFT
            } else {
                egui::Modifiers::NONE
            },
        };

        let (ra, rb) = step(&mut a, &mut b, false, vec![]);
        // Hover slider A and tap ArrowRight -> advances A by 1 distinct %, leaves B alone.
        let p0 = pct(a);
        step(
            &mut a,
            &mut b,
            false,
            vec![
                egui::Event::PointerMoved(ra.center()),
                key(egui::Key::ArrowRight, false),
            ],
        );
        assert_ne!(pct(a), p0, "hovered slider must step on ArrowRight");
        assert_eq!(b, 50);

        // Move mouse completely away from both sliders: A is still the active target -> ArrowLeft steps it back.
        let after_right = a;
        step(
            &mut a,
            &mut b,
            false,
            vec![
                egui::Event::PointerMoved(pos2(380.0, 180.0)),
                key(egui::Key::ArrowLeft, false),
            ],
        );
        assert!(
            a < after_right,
            "last-adjusted slider stays arrow-tunable after pointer leaves"
        );

        // Now hover slider B and tap Shift+ArrowRight -> B takes priority and steps coarsely (+5%).
        let a_before_b = a;
        step(
            &mut a,
            &mut b,
            false,
            vec![egui::Event::PointerMoved(rb.center())],
        );
        step(&mut a, &mut b, true, vec![key(egui::Key::ArrowRight, true)]);
        assert_eq!(
            a, a_before_b,
            "hovering B must prevent A from consuming arrow key"
        );
        assert!(b >= 55, "Shift+ArrowRight must step B coarsely, got {b}");
    }
}

/// Badges showing how a control is mapped: its keyboard key (green) and/or its MIDI control
/// (cyan), e.g. `1` and `CC 20`. Every OpenRig app draws mappings with this, so they look the
/// same everywhere. Laid out from `anchor` (vertical centre) to the right, or to the left when
/// `align_right`; returns the width used.
pub fn paint_mapping_badges(
    painter: &egui::Painter,
    anchor: Pos2,
    align_right: bool,
    key: Option<&str>,
    midi: Option<&str>,
) -> f32 {
    let badges = [
        (key, theme::OK, Color32::from_rgb(28, 42, 34)),
        (midi, theme::CYAN, Color32::from_rgb(22, 38, 44)),
    ];
    let mut x = anchor.x;
    let mut used = 0.0;
    let items: Vec<_> = if align_right {
        badges.iter().rev().collect()
    } else {
        badges.iter().collect()
    };
    for (text, fg, bg) in items {
        let Some(text) = text else { continue };
        let g = painter.layout_no_wrap(text.to_string(), egui::FontId::monospace(9.0), *fg);
        let w = g.size().x + 6.0;
        let left = if align_right { x - w } else { x };
        let r = egui::Rect::from_min_size(pos2(left, anchor.y - 6.5), vec2(w, 13.0));
        painter.rect_filled(r, CornerRadius::same(3), *bg);
        painter.rect_stroke(
            r,
            CornerRadius::same(3),
            egui::Stroke::new(1.0_f32, fg.gamma_multiply(0.65)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            pos2(r.left() + 3.0, r.center().y - g.size().y * 0.5),
            g,
            *fg,
        );
        x = if align_right {
            left - 3.0
        } else {
            r.right() + 3.0
        };
        used += w + 3.0;
    }
    used
}

/// One toggleable workspace section controlled from [`panels_menu_button`], persisted in
/// [`crate::ui_prefs`] under `key` (visible by default).
pub struct PanelToggle<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
}

/// True when the section identified by `key` is currently shown (visible by default).
pub fn panel_visible(ctx: &egui::Context, key: &str) -> bool {
    !crate::ui_prefs::panel_folded(ctx, key)
}

/// A compact top-bar `Panels ▾` menu button that toggles visibility of any number of workspace
/// sections in one place (instead of scattered collapse buttons), persisted via [`crate::ui_prefs`].
pub fn panels_menu_button(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    panels: &[PanelToggle<'_>],
) {
    panels_menu_button_with(ui, id_salt, panels, None, |_, _, _| {});
}

/// Like [`panels_menu_button`], but calls `decorate_row(ui, panel, &checkbox_response)` on each
/// section row so apps can attach right-click Key / MIDI mapping menus and inline shortcut badges
/// while keeping `openrig-core` hardware-agnostic.
pub fn panels_menu_button_with(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    panels: &[PanelToggle<'_>],
    footer_hint: Option<&str>,
    mut decorate_row: impl FnMut(&mut egui::Ui, &PanelToggle<'_>, &egui::Response),
) {
    let ctx = ui.ctx().clone();
    let hidden_count = panels
        .iter()
        .filter(|p| !panel_visible(&ctx, p.key))
        .count();
    // An icon, tinted as a warning while some sections are hidden (the hover says how many).
    let tint = (hidden_count > 0).then_some(theme::WARN);
    let hover = if hidden_count > 0 {
        format!(
            "Panels: show or hide workspace sections ({} of {} shown)",
            panels.len() - hidden_count,
            panels.len()
        )
    } else {
        "Panels: show or hide workspace sections".to_string()
    };
    let btn = crate::icons::icon_button_colored(ui, crate::icons::Icon::Panels, true, tint)
        .on_hover_text(hover);
    let popup_id = ui.make_persistent_id((id_salt, "panels_menu"));
    if btn.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let mut any_ctx_open = false;
    let popup_rect = egui::popup_below_widget(
        ui,
        popup_id,
        &btn,
        egui::PopupCloseBehavior::IgnoreClicks,
        |ui| {
            ui.set_min_width(210.0);
            ui.label(
                RichText::new("Visible Sections")
                    .size(10.5)
                    .strong()
                    .color(theme::MUTED),
            );
            ui.add_space(2.0);
            for p in panels {
                let mut visible = panel_visible(&ctx, p.key);
                ui.horizontal(|ui| {
                    let r = ui.checkbox(&mut visible, p.label).on_hover_text(p.hint);
                    if r.changed() {
                        crate::ui_prefs::set_panel_folded(&ctx, p.key, !visible);
                    }
                    decorate_row(ui, p, &r);
                    if r.context_menu_opened() {
                        any_ctx_open = true;
                    }
                });
            }
            if hidden_count > 0 {
                ui.separator();
                if ui.button("Show all sections").clicked() {
                    for p in panels {
                        crate::ui_prefs::set_panel_folded(&ctx, p.key, false);
                    }
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            if let Some(hint) = footer_hint {
                ui.add_space(3.0);
                ui.label(RichText::new(hint).size(10.0).color(theme::MUTED));
            }
            ui.min_rect()
        },
    );
    // Close on outside press only when no row context_menu is open (otherwise clicking an item
    // in the right-click Key/MIDI menu closes the parent popup before the menu click fires).
    if let Some(rect) = popup_rect {
        let outside_press = !any_ctx_open
            && !btn.hovered()
            && ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|pos| !rect.expand(12.0).contains(pos))
            });
        if outside_press {
            ui.memory_mut(|m| m.close_popup());
        }
    }
}

/// A left side panel the user can fold away to a thin strip, to give the rig the full width
/// (remembered in [`crate::ui_prefs`] under `key`). `panel` is the app's configured panel (width,
/// frame…); `label` runs up the folded strip, which unfolds it on click.
pub fn foldable_left_panel(
    ctx: &egui::Context,
    key: &str,
    label: &str,
    panel: egui::SidePanel,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    if crate::ui_prefs::panel_folded(ctx, key) {
        egui::SidePanel::left(egui::Id::new((key, "folded")))
            .exact_width(28.0)
            .resizable(false)
            .frame(egui::Frame::default().fill(theme::PANEL))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let resp = ui
                    .interact(rect, ui.id().with("unfold"), Sense::click())
                    .on_hover_text(format!("Show {label}"));
                let col = if resp.hovered() {
                    theme::TEXT
                } else {
                    theme::MUTED
                };
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(rect, CornerRadius::ZERO, theme::CARD_HOVER);
                }
                p.text(
                    pos2(rect.center().x, rect.top() + 18.0),
                    egui::Align2::CENTER_CENTER,
                    "»",
                    egui::FontId::proportional(16.0),
                    col,
                );
                // The label reads bottom to top, starting under the arrow.
                let g =
                    p.layout_no_wrap(label.to_uppercase(), egui::FontId::proportional(10.5), col);
                let origin = pos2(
                    rect.center().x - g.size().y * 0.5,
                    rect.top() + 36.0 + g.size().x,
                );
                p.add(
                    egui::epaint::TextShape::new(origin, g, col)
                        .with_angle(-std::f32::consts::FRAC_PI_2),
                );
                if resp.clicked() {
                    crate::ui_prefs::set_panel_folded(ctx, key, false);
                }
            });
    } else {
        panel.show(ctx, |ui| {
            let r = ui.max_rect();
            add_contents(ui);
            // Hit-test and paint only: allocating space here would widen the panel a little every
            // frame (a resizable panel takes the width its content used).
            let at =
                egui::Rect::from_min_size(pos2(r.right() - 20.0, r.top() - 6.0), vec2(20.0, 20.0));
            let fold = ui
                .interact(at, ui.id().with((key, "fold")), Sense::click())
                .on_hover_text(format!("Hide {label} (more room for the rig)"));
            let col = if fold.hovered() {
                theme::TEXT
            } else {
                theme::MUTED
            };
            if fold.hovered() {
                ui.painter()
                    .rect_filled(at, CornerRadius::same(4), theme::CARD_HOVER);
            }
            ui.painter().text(
                at.center(),
                egui::Align2::CENTER_CENTER,
                "«",
                egui::FontId::proportional(16.0),
                col,
            );
            if fold.clicked() {
                crate::ui_prefs::set_panel_folded(ctx, key, true);
            }
        });
    }
}
