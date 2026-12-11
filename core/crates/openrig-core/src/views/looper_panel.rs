//! Three-loop transport card. The app sends commands and paints the hardware's latest state.
//!
//! Each loop has its own tap (record / play / mute), Stop and Clear buttons, its record and
//! playback levels and, when the hardware has it, its own Bass / Mid / Treble and Reverse / Half
//! speed; "All loops" is a fourth selection that stops / starts and clears every loop at once.
//! [`show_looper_card_with`] hands those widgets to the app, which can attach its own context
//! menus (key / MIDI mapping) without this card knowing about them.

use crate::theme;
use eframe::egui::{self, vec2, Align, Button, Color32, CornerRadius, Frame, Layout, Margin, Response, RichText, Sense, Stroke, Ui};

/// The fourth selection: every loop at once (in [`LooperSnapshot::selected`] and in commands).
pub const ALL_LOOPS: u8 = 3;

#[derive(Clone, Copy, Debug)]
pub struct LooperLoop {
    pub state: u8,
    /// Playback level, 0..127.
    pub level: u8,
    /// Record level, 0..127.
    pub in_level: u8,
    pub tenths: u16,
    /// Live linear peak level (0.0..=1.0) for this loop (record level while recording,
    /// playback level while playing, 0.0 when muted/empty).
    pub peak: f32,
    /// Bass / Mid / Treble, 0..127, [`TONE_FLAT`] = flat.
    pub tone: [u8; 3],
    /// Plays backwards.
    pub reverse: bool,
    /// Plays at half speed (an octave down, a lap twice as long).
    pub half_speed: bool,
}

/// A tone band value that leaves the loop as recorded.
pub const TONE_FLAT: u8 = 64;
const TONE_BANDS: [&str; 3] = ["Bass", "Mid", "Treble"];

#[derive(Clone, Copy, Debug)]
pub struct LooperSnapshot {
    /// 0..2, or [`ALL_LOOPS`].
    pub selected: u8,
    pub mem_pct: u8,
    /// The loops were stopped together; the next tap starts them again from the top.
    pub restart: bool,
    pub loops: [LooperLoop; 3],
    pub tone: LoopTone,
    /// Each loop's Reverse / Half speed buttons.
    pub modes: LoopModes,
}

/// Each loop's Reverse / Half speed buttons.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoopModes {
    Available,
    /// Like [`LoopTone::Unavailable`]: the note stands in for the buttons (empty: hidden).
    Unavailable(&'static str),
}

/// Each loop's Bass / Mid / Treble rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoopTone {
    /// The bands reach +/- this many dB (0 at [`TONE_FLAT`]).
    Db(f32),
    /// The connected hardware can't do it (e.g. older firmware): this note stands in for the
    /// rows, so the feature never just disappears. An empty note hides them.
    Unavailable(&'static str),
}

/// How the same action is done on the hardware, shown when a control is hovered.
#[derive(Clone, Copy, Debug)]
pub struct LooperHelp {
    /// A loop's tap button (record, play, mute).
    pub tap: &'static str,
    pub stop_one: &'static str,
    pub clear_one: &'static str,
    /// The "All loops" selection and its play / stop button.
    pub all_tap: &'static str,
    pub all_clear: &'static str,
    /// A loop's playback level slider.
    pub level: &'static str,
    /// A loop's Bass / Mid / Treble sliders.
    pub tone: [&'static str; 3],
    /// A loop's Reverse and Half speed buttons.
    pub reverse: &'static str,
    pub half_speed: &'static str,
    /// Added to the hover of every control handed to the app's decorator, e.g.
    /// "Right-click: Map Key / MIDI".
    pub mapping: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LooperCommand {
    /// Select loop 0..2 or [`ALL_LOOPS`].
    Select(u8),
    /// Select loop 0..2 (or [`ALL_LOOPS`]) and tap the footswitch on it.
    Tap(u8),
    StopOne(u8),
    /// Clear loop 0..2, or every loop with [`ALL_LOOPS`].
    Clear(u8),
    Level(u8, u8),
    InputLevel(u8, u8),
    /// Loop 0..2's tone band 0..2 (Bass / Mid / Treble) to 0..127.
    Tone(u8, u8, u8),
    /// Loop 0..2 (or [`ALL_LOOPS`]) plays backwards, or forwards again.
    Reverse(u8, bool),
    /// Loop 0..2 (or [`ALL_LOOPS`]) plays at half speed, or normal speed again.
    HalfSpeed(u8, bool),
}

/// The controls the app may decorate (context menus, badges). The number is a loop 0..2 or
/// [`ALL_LOOPS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LooperWidget {
    Tap(u8),
    Stop(u8),
    Clear(u8),
    Level(u8),
    /// Loop, band.
    Tone(u8, u8),
    Reverse(u8),
    HalfSpeed(u8),
}

fn state_label(state: u8) -> &'static str {
    match state {
        1 => "Recording",
        2 => "Playing",
        3 => "Muted",
        _ => "Empty",
    }
}

fn state_color(state: u8) -> Color32 {
    match state {
        1 => Color32::from_rgb(220, 70, 70),
        2 => Color32::from_rgb(70, 200, 110),
        3 => Color32::from_rgb(210, 170, 70),
        _ => Color32::from_rgb(120, 124, 132),
    }
}

/// What a tap on a loop does now.
fn tap_label(state: u8, restart: bool) -> &'static str {
    if restart {
        return "Start all";
    }
    match state {
        0 => "Record",
        2 => "Mute",
        _ => "Play", // recording: close the loop and play it; muted: play
    }
}

fn any_playing(snap: &LooperSnapshot) -> bool {
    snap.loops.iter().any(|l| l.state == 1 || l.state == 2)
}

fn any_audio(snap: &LooperSnapshot) -> bool {
    snap.loops.iter().any(|l| l.state != 0)
}

fn hover(text: &str, help: &LooperHelp) -> String {
    match help.mapping {
        Some(m) => format!("{text}\n{m}"),
        None => text.to_owned(),
    }
}

/// What a tap on a loop does now, coloured like the state it leads to.
/// The header's all-loops button: after "Stop all" the next tap starts them again from the top.
fn all_tap_label(playing: bool, restart: bool) -> &'static str {
    match (playing, restart) {
        (true, _) => "Stop all",
        (false, true) => "Start all",
        (false, false) => "Play all",
    }
}

fn tap_color(state: u8, restart: bool) -> Color32 {
    if restart {
        return theme::CYAN;
    }
    match state {
        0 => state_color(1), // Record
        2 => state_color(3), // Mute
        _ => state_color(2), // Play
    }
}

const GAP: f32 = 8.0;
const PAD: f32 = 10.0;
const ROW_H: f32 = 24.0;
const LABEL_W: f32 = 40.0;
const VALUE_W: f32 = 48.0;

/// A tone band value in dB, for bands that reach +/- `range` dB.
fn tone_db(v: u8, range: f32) -> f32 {
    let d = (v & 0x7F) as f32 - TONE_FLAT as f32;
    if d <= 0.0 { d * range / 64.0 } else { d * range / 63.0 }
}

fn tone_text(v: u8, range: f32) -> String {
    let db = tone_db(v, range);
    if db.abs() < 0.05 { "0 dB".into() } else { format!("{db:+.1} dB") }
}

pub fn show_looper_card(ui: &mut Ui, snap: &LooperSnapshot, help: &LooperHelp, cmd: &mut impl FnMut(LooperCommand)) {
    show_looper_card_with(ui, snap, help, cmd, &mut |_, _| {});
}

/// [`show_looper_card`], handing each loop's tap, Stop, Clear, level and tone controls (and the
/// all-loops ones) to `decorate`.
pub fn show_looper_card_with(
    ui: &mut Ui,
    snap: &LooperSnapshot,
    help: &LooperHelp,
    cmd: &mut impl FnMut(LooperCommand),
    decorate: &mut impl FnMut(LooperWidget, &Response),
) {
    ui.group(|ui| {
        header(ui, snap, help, cmd, decorate);
        ui.add_space(6.0);
        let w = ((ui.available_width() - 2.0 * GAP) / 3.0).floor().max(150.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for i in 0..3u8 {
                ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                    loop_card(ui, w, i, snap, help, cmd, decorate);
                });
            }
        });
    });
}

/// "Looper", the selection (Loop 1 · Loop 2 · Loop 3 · All, the order ALT steps through), memory,
/// and the all-loops buttons on the right.
fn header(
    ui: &mut Ui,
    snap: &LooperSnapshot,
    help: &LooperHelp,
    cmd: &mut impl FnMut(LooperCommand),
    decorate: &mut impl FnMut(LooperWidget, &Response),
) {
    crate::adaptive::row(ui, |ui| {
        crate::rig::inline_label(ui, RichText::new("Looper").strong());
        ui.add_space(6.0);
        let mut sel = snap.selected;
        for (v, text) in [(0u8, "Loop 1"), (1, "Loop 2"), (2, "Loop 3"), (ALL_LOOPS, "All")] {
            let r = crate::widgets::choice(ui, &mut sel, v, text);
            let r = if v == ALL_LOOPS { r.on_hover_text(help.all_tap) } else { r };
            if r.clicked() {
                cmd(LooperCommand::Select(v));
            }
        }
        ui.add_space(6.0);
        let mem = if snap.restart {
            format!("memory {}% · next tap starts them again", snap.mem_pct)
        } else {
            format!("memory {}%", snap.mem_pct)
        };
        crate::rig::inline_label(ui, RichText::new(mem).small().color(if snap.restart { theme::CYAN } else { theme::MUTED }));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let clear = ui.button("Clear all").on_hover_text(hover(help.all_clear, help));
            if clear.clicked() {
                cmd(LooperCommand::Clear(ALL_LOOPS));
            }
            decorate(LooperWidget::Clear(ALL_LOOPS), &clear);
            let playing = any_playing(snap);
            let label = all_tap_label(playing, snap.restart);
            let tap = ui
                .add_enabled(playing || any_audio(snap), Button::new(label))
                .on_hover_text(hover(help.all_tap, help))
                .on_disabled_hover_text("Nothing recorded yet.");
            if tap.clicked() {
                cmd(LooperCommand::Tap(ALL_LOOPS));
            }
            decorate(LooperWidget::Tap(ALL_LOOPS), &tap);
        });
    });
}

/// One loop as a card of width `w`: name and state, meter, tap / Stop / Clear, record and playback
/// levels, tone. Outlined while it is selected (all three with All).
fn loop_card(
    ui: &mut Ui,
    w: f32,
    i: u8,
    snap: &LooperSnapshot,
    help: &LooperHelp,
    cmd: &mut impl FnMut(LooperCommand),
    decorate: &mut impl FnMut(LooperWidget, &Response),
) {
    let l = snap.loops[i as usize];
    let selected = snap.selected == i || snap.selected == ALL_LOOPS;
    let iw = w - 2.0 * PAD;
    Frame::NONE
        .fill(theme::BG) // darker than the buttons, so they read as buttons
        .stroke(if selected { Stroke::new(1.5_f32, ui.visuals().selection.bg_fill) } else { Stroke::new(1.0_f32, theme::LINE) })
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(PAD as i8))
        .show(ui, |ui| {
            ui.set_width(iw);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Name (click: select) and state with length.
            crate::adaptive::row(ui, |ui| {
                let name = ui
                    .add(egui::Label::new(RichText::new(format!("Loop {}", i + 1)).strong()).sense(Sense::click()))
                    .on_hover_text("Select this loop");
                if name.clicked() {
                    cmd(LooperCommand::Select(i));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:.1} s", l.tenths as f32 / 10.0)).small().color(theme::MUTED));
                    ui.label(RichText::new(state_label(l.state)).small().color(state_color(l.state)));
                    let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, state_color(l.state));
                });
            });

            let active = l.state == 1 || l.state == 2;
            let (vu, vu_resp) = ui.allocate_exact_size(vec2(iw, 6.0), Sense::hover());
            crate::rig::paint_inline_vu(ui.painter(), vu, l.peak, active);
            vu_resp.on_hover_text("Live audio level for this loop (record level while Recording, playback level while Playing).");

            // Tap / Stop / Clear: one row, equal widths.
            let bw = ((iw - 2.0 * 6.0) / 3.0).floor();
            crate::adaptive::row(ui, |ui| {
                let tap = ui
                    .add_sized([bw, ROW_H], Button::new(RichText::new(tap_label(l.state, snap.restart)).color(tap_color(l.state, snap.restart))))
                    .on_hover_text(hover(help.tap, help));
                if tap.clicked() {
                    cmd(LooperCommand::Tap(i));
                }
                decorate(LooperWidget::Tap(i), &tap);
                // Never greyed out: a disabled button opens no right-click menu, and Stop is
                // worth mapping before anything is recorded.
                let stop = ui.add_sized([bw, ROW_H], Button::new("Stop")).on_hover_text(hover(help.stop_one, help));
                if stop.clicked() {
                    cmd(LooperCommand::StopOne(i));
                }
                decorate(LooperWidget::Stop(i), &stop);
                let clear = ui.add_sized([bw, ROW_H], Button::new("Clear")).on_hover_text(hover(help.clear_one, help));
                if clear.clicked() {
                    cmd(LooperCommand::Clear(i));
                }
                decorate(LooperWidget::Clear(i), &clear);
            });

            // Reverse / Half speed: toggles, filled while on (never greyed out: they can be mapped).
            match snap.modes {
                LoopModes::Available => {
                    let mw = ((iw - 6.0) / 2.0).floor();
                    crate::adaptive::row(ui, |ui| {
                        for (on, text, tip, widget) in [
                            (l.reverse, "Reverse", help.reverse, LooperWidget::Reverse(i)),
                            (l.half_speed, "Half speed", help.half_speed, LooperWidget::HalfSpeed(i)),
                        ] {
                            let r = ui.add_sized([mw, ROW_H], egui::Button::new(text).selected(on)).on_hover_text(hover(tip, help));
                            if r.clicked() {
                                cmd(match widget {
                                    LooperWidget::Reverse(_) => LooperCommand::Reverse(i, !on),
                                    _ => LooperCommand::HalfSpeed(i, !on),
                                });
                            }
                            decorate(widget, &r);
                        }
                    });
                }
                LoopModes::Unavailable("") => {}
                LoopModes::Unavailable(note) => {
                    ui.add(egui::Label::new(RichText::new(note).small().color(theme::MUTED)).wrap());
                }
            }

            // Record and playback levels: label, slider, value, aligned in every card.
            let slider_w = (iw - LABEL_W - VALUE_W - 2.0 * 6.0).max(40.0);
            let mut inn = l.in_level;
            let r_in = level_row(ui, "In", &mut inn, slider_w, "Record level for this loop. New audio is stored at this level. Double-click: 100%.", None);
            if r_in.changed() {
                cmd(LooperCommand::InputLevel(i, inn));
            }
            let mut out = l.level;
            let r_out = level_row(ui, "Out", &mut out, slider_w, &hover(&format!("{} Double-click: 100%.", help.level), help), None);
            if r_out.changed() {
                cmd(LooperCommand::Level(i, out));
            }
            decorate(LooperWidget::Level(i), &r_out);

            // Tone, played back through it (the recording stays as it was): 0 dB in the middle.
            match snap.tone {
                LoopTone::Db(range) => {
                    ui.add_space(2.0);
                    for b in 0..3u8 {
                        let mut v = l.tone[b as usize];
                        let tip = hover(&format!("{} Double-click: flat.", help.tone[b as usize]), help);
                        let r = level_row(ui, TONE_BANDS[b as usize], &mut v, slider_w, &tip, Some(range));
                        if r.changed() {
                            cmd(LooperCommand::Tone(i, b, v));
                        }
                        decorate(LooperWidget::Tone(i, b), &r);
                    }
                }
                LoopTone::Unavailable("") => {}
                LoopTone::Unavailable(note) => {
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(note).small().color(theme::MUTED)).wrap());
                }
            }
        });
}

/// Label, slider, value. `tone_range`: a tone band (+/- dB, flat in the middle) instead of a level.
fn level_row(ui: &mut Ui, label: &str, value: &mut u8, slider_w: f32, tip: &str, tone_range: Option<f32>) -> Response {
    crate::adaptive::row(ui, |ui| {
        ui.add_sized([LABEL_W, ROW_H], egui::Label::new(RichText::new(label).small().color(theme::MUTED)));
        ui.spacing_mut().slider_width = slider_w;
        let mut r = ui.add(crate::rig::primary_slider(ui, value, 0..=127).show_value(false)).on_hover_text(tip);
        crate::rig::reset_on_double_click(ui, &mut r, value, if tone_range.is_some() { TONE_FLAT } else { 127 });
        let text = match tone_range {
            Some(range) => tone_text(*value, range),
            None => format!("{}%", (*value as u32 * 100 + 63) / 127),
        };
        ui.add_sized([VALUE_W, ROW_H], egui::Label::new(RichText::new(text).small().color(theme::MUTED)));
        r
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    fn snap(selected: u8, states: [u8; 3], restart: bool) -> LooperSnapshot {
        let l = |state| LooperLoop { state, level: 110, in_level: 127, tenths: 51, peak: 0.5, tone: [TONE_FLAT; 3], reverse: false, half_speed: false };
        LooperSnapshot {
            selected,
            mem_pct: 18,
            restart,
            loops: [l(states[0]), l(states[1]), l(states[2])],
            tone: LoopTone::Db(12.0),
            modes: LoopModes::Available,
        }
    }

    const HELP: LooperHelp = LooperHelp {
        tap: "tap",
        stop_one: "one",
        clear_one: "clr",
        all_tap: "all",
        all_clear: "allclr",
        level: "lvl",
        tone: ["b", "m", "t"],
        reverse: "rev",
        half_speed: "half",
        mapping: Some("map"),
    };

    #[test]
    fn looper_card_hands_every_mappable_control_to_the_app() {
        let ctx = egui::Context::default();
        let mut seen = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_looper_card_with(ui, &snap(ALL_LOOPS, [1, 2, 3], false), &HELP, &mut |_| {}, &mut |w, _| seen.push(w));
            });
        });
        for i in 0..3 {
            for w in [LooperWidget::Tap(i), LooperWidget::Stop(i), LooperWidget::Clear(i), LooperWidget::Level(i)] {
                assert!(seen.contains(&w), "{w:?}");
            }
            for b in 0..3 {
                assert!(seen.contains(&LooperWidget::Tone(i, b)), "tone {i} {b}");
            }
            assert!(seen.contains(&LooperWidget::Reverse(i)) && seen.contains(&LooperWidget::HalfSpeed(i)), "modes {i}");
        }
        assert!(seen.contains(&LooperWidget::Tap(ALL_LOOPS)));
        assert!(seen.contains(&LooperWidget::Clear(ALL_LOOPS)));
    }

    #[test]
    fn tone_rows_show_db_or_say_why_they_are_missing() {
        assert_eq!(tone_text(TONE_FLAT, 12.0), "0 dB");
        assert_eq!(tone_text(127, 12.0), "+12.0 dB");
        assert_eq!(tone_text(0, 12.0), "-12.0 dB");
        assert_eq!(tone_text(80, 12.0), "+3.0 dB");
        // User report 2026-12-07: on older firmware the rows vanished without a word. Now a note
        // stands in for them.
        const NOTE: &str = "Bass / Mid / Treble need newer firmware.";
        let ctx = egui::Context::default();
        let mut seen = Vec::new();
        let mut s = snap(0, [2, 0, 0], false);
        s.tone = LoopTone::Unavailable(NOTE);
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_looper_card_with(ui, &s, &HELP, &mut |_| {}, &mut |w, _| seen.push(w));
            });
        });
        assert!(!seen.iter().any(|w| matches!(w, LooperWidget::Tone(..))));
        assert!(seen.contains(&LooperWidget::Level(0)));
        let shown = format!("{:?}", out.shapes);
        assert!(shown.contains("need newer firmware"), "the note is drawn");
    }

    #[test]
    fn mode_buttons_flip_the_mode_or_say_why_they_are_missing() {
        let ctx = egui::Context::default();
        let mut s = snap(0, [2, 2, 0], false);
        s.loops[1].reverse = true;
        // Click Loop 2's Reverse button (on: turns it off) by finding it among the decorated widgets.
        let mut rects = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_looper_card_with(ui, &s, &HELP, &mut |_| {}, &mut |w, r| rects.push((w, r.rect)));
            });
        });
        let rev1 = rects.iter().find(|(w, _)| *w == LooperWidget::Reverse(1)).unwrap().1;
        let half0 = rects.iter().find(|(w, _)| *w == LooperWidget::HalfSpeed(0)).unwrap().1;
        let mut sent = Vec::new();
        for at in [rev1.center(), half0.center()] {
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(at),
                        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
                    ],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_looper_card_with(ui, &s, &HELP, &mut |c| sent.push(c), &mut |_, _| {});
                    });
                });
            }
        }
        assert_eq!(sent, vec![LooperCommand::Reverse(1, false), LooperCommand::HalfSpeed(0, true)]);

        const NOTE: &str = "Reverse / Half speed need newer firmware.";
        s.modes = LoopModes::Unavailable(NOTE);
        let mut seen = Vec::new();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_looper_card_with(ui, &s, &HELP, &mut |_| {}, &mut |w, _| seen.push(w));
            });
        });
        assert!(!seen.iter().any(|w| matches!(w, LooperWidget::Reverse(_) | LooperWidget::HalfSpeed(_))));
        assert!(format!("{:?}", out.shapes).contains("Reverse / Half speed need newer firmware"));
    }

    #[test]
    fn tap_buttons_say_what_a_tap_does() {
        assert_eq!(tap_label(0, false), "Record");
        assert_eq!(tap_label(1, false), "Play");
        assert_eq!(tap_label(2, false), "Mute");
        assert_eq!(tap_label(3, false), "Play");
        assert_eq!(tap_label(3, true), "Start all");
        assert_eq!(all_tap_label(false, true), "Start all");
        assert_eq!(all_tap_label(false, false), "Play all");
        assert_eq!(all_tap_label(true, true), "Stop all");
        assert!(any_playing(&snap(0, [0, 2, 0], false)));
        assert!(!any_playing(&snap(0, [3, 3, 0], true)));
        assert!(any_audio(&snap(0, [3, 0, 0], false)));
        assert!(!any_audio(&snap(0, [0, 0, 0], false)));
    }
}
