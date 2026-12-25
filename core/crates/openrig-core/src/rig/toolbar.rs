//! The rig toolbar above the signal flow (bypass, tuner, tap tempo, DSP load…). Each app puts its
//! own controls in it; these pieces keep the frame, the pills and the load read-out identical.

use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

/// The toolbar frame. Put pills in `add_contents`; use [`right_side`] for status at the far right.
pub fn toolbar<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::default()
        .fill(theme::PANEL)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, add_contents)
        .inner
}

/// How tall a toolbar button is (its text plus padding).
pub fn button_height(ui: &egui::Ui) -> f32 {
    let text = ui.fonts(|f| f.row_height(&egui::FontId::proportional(12.0)));
    (text + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y)
}

/// A row of toolbar items that wraps, every item on one centre line: the row is as tall as a
/// button from the start, so it doesn't grow under the items already placed (which left the
/// first ones higher than the later ones).
pub fn row<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal_wrapped(|ui| {
        ui.set_row_height(button_height(ui));
        add_contents(ui)
    })
    .inner
}

/// Items kept together in a [`row`] (they never wrap apart), centred on the row's line like
/// the rest: a plain `ui.horizontal` there is a button-and-a-bit lower.
pub fn group<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    whole(ui, "group", |ui| {
        let size = egui::vec2(ui.available_size_before_wrap().x, button_height(ui));
        ui.allocate_ui_with_layout(
            size,
            egui::Layout::left_to_right(egui::Align::Center),
            add_contents,
        )
    })
}

/// A toolbar button: bold text in `color`.
pub fn pill(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    ui.add(egui::Button::new(
        RichText::new(label).strong().size(11.5).color(color),
    ))
}

/// The A/B compare button, with its × while comparing (they never wrap apart). `listening_b` is the
/// side that plays; `None` while not comparing. Returns the button and whether × was clicked.
pub fn ab_compare(ui: &mut egui::Ui, listening_b: Option<bool>) -> (egui::Response, bool) {
    group(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let (label, color) = match listening_b {
            None => ("A/B", theme::MUTED),
            Some(true) => ("B · Ref", theme::WARN),
            Some(false) => ("A · Live", theme::OK),
        };
        let button = pill(ui, label, color);
        let exit = listening_b.is_some() && ui.small_button("×").on_hover_text("Exit A/B Compare (keep current tone)").clicked();
        (button, exit)
    })
}

/// An on/off toolbar button: `on_color` when on, muted when off.
pub fn toggle_pill(
    ui: &mut egui::Ui,
    on: bool,
    on_label: &str,
    off_label: &str,
    on_color: Color32,
) -> egui::Response {
    pill(
        ui,
        if on { on_label } else { off_label },
        if on { on_color } else { theme::MUTED },
    )
}

/// Lays out `add_contents` from the right edge of the current row, or of the next one when what
/// is already on this row leaves too little room.
pub fn right_side<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    whole(ui, "right_side", |ui| {
        ui.with_layout(
            egui::Layout::right_to_left(egui::Align::Center),
            add_contents,
        )
    })
}

/// Draws `add` in one piece in a wrapping row: on the next line when it doesn't fit on this one.
/// Its width is only known once drawn, so it is remembered from the frame before; the first time,
/// and when it stops fitting, the frame is drawn again.
fn whole<R>(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui) -> egui::InnerResponse<R>) -> R {
    let id = ui.id().with((name, ui.next_auto_id()));
    let room = ui.available_size_before_wrap().x;
    let can_wrap = ui.layout().main_wrap() && room < ui.max_rect().width() - 0.5;
    let too_wide = |width: f32| can_wrap && width > room + 0.5;
    let next_line = ui.data(|d| d.get_temp(id)).is_some_and(too_wide);
    if next_line {
        ui.end_row();
    }
    let drawn = add(ui);
    let width = drawn.response.rect.width();
    ui.data_mut(|d| d.insert_temp(id, width));
    if too_wide(width) != next_line {
        ui.ctx().request_discard("toolbar: a group moved to another line");
    }
    drawn.inner
}

/// Colour for a DSP / CPU load percentage.
pub fn load_color(pct: u8) -> Color32 {
    if pct >= 90 {
        theme::ERR
    } else if pct >= 75 {
        theme::WARN
    } else {
        theme::OK
    }
}

/// "DSP 54%" in the load colour.
pub fn dsp_badge(ui: &mut egui::Ui, pct: u8, hover: &str) -> egui::Response {
    ui.label(
        RichText::new(format!("DSP {pct}%"))
            .monospace()
            .strong()
            .size(12.0)
            .color(load_color(pct)),
    )
    .on_hover_text(hover)
}

/// A strip over the page that says something the player should know now, with what `buttons` adds
/// to do about it.
pub fn notice_banner(ui: &mut egui::Ui, color: Color32, text: &str, buttons: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.55)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(text).size(11.5).strong().color(color));
                buttons(ui);
            });
        });
}

/// The red warning strip shown under the toolbar when the DSP is nearly out of headroom.
pub fn high_load_banner(ui: &mut egui::Ui, text: &str) {
    egui::Frame::default()
        .fill(Color32::from_rgb(72, 32, 32))
        .stroke(Stroke::new(1.2_f32, theme::ERR))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(text).strong().size(11.5).color(theme::ERR));
            });
        });
}

/// What the tuner bar shows.
#[derive(Debug, Clone, Default)]
pub struct TunerReadout {
    /// A note is locked (a single string is ringing).
    pub locked: bool,
    /// The note, e.g. "E2".
    pub note: String,
    /// How far off, in cents (−50..50).
    pub cents: i32,
    /// The exact pitch, when the app knows it.
    pub freq_hz: Option<f32>,
    /// The output is muted while tuning.
    pub muted: bool,
    /// The app can switch muting from the bar (the header then works as a button).
    pub can_mute: bool,
}

/// What the user did on the tuner bar.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TunerBarResponse {
    pub exit: bool,
    pub toggle_mute: bool,
}

/// The cyan tuner strip under the rig toolbar: header, note, an LED-style cents bar and how to
/// turn the peg. Every OpenRig app shows its tuner with this.
pub fn tuner_bar(ui: &mut egui::Ui, t: &TunerReadout) -> TunerBarResponse {
    const CYAN: Color32 = Color32::from_rgb(65, 225, 235);
    let mut r = TunerBarResponse::default();
    egui::Frame::default()
        .fill(Color32::from_rgb(22, 28, 34))
        .stroke(Stroke::new(1.0_f32, CYAN))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            crate::adaptive::row(ui, |ui| {
                let hdr = RichText::new(if t.muted {
                    "TUNER (MUTED)"
                } else {
                    "TUNER (LIVE)"
                })
                .strong()
                .size(11.5)
                .color(CYAN);
                if t.can_mute {
                    let hover = if t.muted {
                        "Output is muted while tuning - click to hear guitar while tuning"
                    } else {
                        "Output stays live while tuning - click to mute output while tuning"
                    };
                    if ui
                        .add(egui::Button::new(hdr).frame(false))
                        .on_hover_text(hover)
                        .clicked()
                    {
                        r.toggle_mute = true;
                    }
                } else {
                    ui.label(hdr);
                }
                ui.add_space(8.0);
                let in_tune = t.locked && t.cents.abs() <= 4;
                let note_col = if in_tune {
                    theme::OK
                } else if t.locked {
                    theme::TEXT
                } else {
                    theme::MUTED
                };
                let note = if t.locked { t.note.as_str() } else { "--" };
                ui.add_sized(
                    [52.0, 20.0],
                    egui::Label::new(
                        RichText::new(note)
                            .strong()
                            .monospace()
                            .size(18.0)
                            .color(note_col),
                    ),
                );

                let (rect, _) = ui.allocate_exact_size(vec2(220.0, 16.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(16, 18, 24));
                let cx = rect.center().x;
                p.line_segment(
                    [pos2(cx, rect.top() + 1.0), pos2(cx, rect.bottom() - 1.0)],
                    Stroke::new(1.5_f32, theme::OK),
                );
                if t.locked {
                    let frac = (t.cents as f32 / 50.0).clamp(-1.0, 1.0);
                    let nx = cx + frac * (rect.width() * 0.46);
                    let ncol = if in_tune {
                        theme::OK
                    } else if t.cents.abs() <= 15 {
                        theme::WARN
                    } else {
                        theme::ERR
                    };
                    p.circle_filled(pos2(nx, rect.center().y), 5.5, ncol);
                }
                p.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.0_f32, Color32::from_rgb(55, 62, 72)),
                    egui::StrokeKind::Inside,
                );

                let mut txt = if !t.locked {
                    "Pluck a string…".to_string()
                } else if in_tune {
                    format!("{:+}c · IN TUNE", t.cents)
                } else if t.cents < 0 {
                    format!("{:+}c · FLAT (tune up)", t.cents)
                } else {
                    format!("{:+}c · SHARP (tune down)", t.cents)
                };
                if let (true, Some(hz)) = (t.locked, t.freq_hz) {
                    txt.push_str(&format!(" · {hz:.1} Hz"));
                }
                ui.label(RichText::new(txt).monospace().size(11.5).color(if in_tune {
                    theme::OK
                } else {
                    theme::MUTED
                }));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Exit Tuner").clicked() {
                        r.exit = true;
                    }
                    if t.can_mute {
                        let mute_col = if t.muted { theme::OK } else { theme::ERR };
                        let mute_lbl = if t.muted { "Mute: ON" } else { "Mute: OFF" };
                        let hover = "Toggle tuner mute: ON mutes output while tuning, OFF keeps output live while tuning";
                        let mute_btn = egui::Button::new(
                            RichText::new(mute_lbl)
                                .size(11.5)
                                .strong()
                                .color(mute_col),
                        )
                        .fill(mute_col.gamma_multiply(0.18))
                        .stroke(Stroke::new(1.0_f32, mute_col.gamma_multiply(0.75)));
                        if ui.add(mute_btn).on_hover_text(hover).clicked() {
                            r.toggle_mute = true;
                        }
                    }
                });
            });
        });
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toolbar in a window `width` wide: where the last item before the right side ends, and the
    /// right side's first item.
    fn toolbar_at(width: f32) -> (egui::Rect, egui::Rect) {
        let ctx = egui::Context::default();
        let mut placed = None;
        for _ in 0..3 {
            let screen_rect = Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 300.0)));
            let _ = ctx.run(egui::RawInput { screen_rect, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    toolbar(ui, |ui| {
                        row(ui, |ui| {
                            for name in ["Rig Active", "Trails: ON", "Tuner"] {
                                let _ = pill(ui, name, theme::OK);
                            }
                            let last = group(ui, |ui| {
                                let _ = pill(ui, "Tap", theme::OK);
                                pill(ui, "120 BPM", theme::OK).rect
                            });
                            let right = right_side(ui, |ui| {
                                let _ = ui.button("Disconnect");
                                ui.button("Reload").rect
                            });
                            placed = Some((last, right));
                        });
                    });
                });
            });
        }
        placed.unwrap()
    }

    #[test]
    fn what_doesnt_fit_goes_to_the_next_line_instead_of_on_top() {
        let (last, right) = toolbar_at(900.0);
        assert!((last.center().y - right.center().y).abs() < 1.0, "one line when there is room");
        for width in [280.0, 330.0, 380.0, 430.0, 480.0] {
            let (last, right) = toolbar_at(width);
            assert!(!last.intersects(right), "{width}: {last:?} under {right:?}");
            assert!(last.right() <= width && right.right() <= width, "{width}: past the window's edge");
        }
    }

    #[test]
    fn tuner_bar_shows_mute_button_and_emits_toggle_when_clicked() {
        let ctx = egui::Context::default();
        let mut readout = TunerReadout {
            locked: true,
            note: "A2".to_owned(),
            cents: 0,
            freq_hz: Some(110.0),
            muted: true,
            can_mute: true,
        };
        let frame_on = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = tuner_bar(ui, &readout);
            });
        });
        let btn_pos = frame_on
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.text() == "Mute: ON" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("tuner_bar should render Mute: ON when muted and can_mute");

        let mut toggled = false;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(btn_pos),
                    egui::Event::PointerButton {
                        pos: btn_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                    egui::Event::PointerButton {
                        pos: btn_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    toggled = tuner_bar(ui, &readout).toggle_mute;
                });
            },
        );
        assert!(toggled, "clicking Mute: ON must set toggle_mute");

        readout.muted = false;
        let frame_off = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = tuner_bar(ui, &readout);
            });
        });
        assert!(frame_off.shapes.iter().any(|cs| {
            matches!(&cs.shape, egui::Shape::Text(t) if t.galley.text() == "Mute: OFF")
        }));
    }
}
