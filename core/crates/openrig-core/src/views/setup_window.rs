//! A window that sets hardware up in steps: an overview of what is on the device first, then one
//! step per page.
//!
//! The app describes each page as data ([`Page`]), with its own type `A` for what a button does, and
//! gets the pressed one back from [`show`]. So what a page offers can be tested without drawing it,
//! and nothing here knows which device it is about.

use crate::adaptive::dialog_width;
use crate::theme;
use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Frame, Layout, Margin, Painter, Pos2, Rect,
    Response, RichText, Sense, Shape, Stroke, Ui,
};

const WIDTH: f32 = 560.0;
/// Pages shorter than this get room below, so the buttons stay in place from page to page.
const MIN_BODY_H: f32 = 336.0;
/// What the title, the buttons and the frame need besides the page.
const AROUND_BODY_H: f32 = 160.0;
/// Narrower than this, the buttons go below each other.
const NARROW: f32 = 440.0;
const TEXT_SIZE: f32 = 13.5;
const SMALL_SIZE: f32 = 12.0;
const SMALL_LINE: f32 = 17.0;
/// Clicks this soon after other buttons appeared were meant for the ones before: the second half of a
/// double click never presses what the first one opened.
const SETTLE_SECS: f64 = 0.5;

/// How something stands; it gives a tag, note or status its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Not known, or nothing to say about it.
    Neutral,
    Good,
    /// Going on, or waiting to be done.
    Info,
    Warn,
    Bad,
}

impl Tone {
    pub fn color(self) -> Color32 {
        match self {
            Self::Neutral => theme::MUTED,
            Self::Good => theme::OK,
            Self::Info => theme::CYAN,
            Self::Warn => theme::WARN,
            Self::Bad => theme::ERR,
        }
    }
}

/// The picture of an overview row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    /// The firmware itself.
    Chip,
    /// A copy to fall back on, in the device.
    Shield,
    /// The connection to the computer.
    Usb,
    /// Files on this computer.
    Disk,
}

/// One line of the overview. With `open` it can be clicked.
#[derive(Clone, Debug, PartialEq)]
pub struct Row<A> {
    pub symbol: Symbol,
    pub title: String,
    pub text: String,
    pub tag: String,
    pub tone: Tone,
    pub open: Option<A>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub tone: Tone,
    pub text: String,
}

impl Note {
    pub fn new(tone: Tone, text: impl Into<String>) -> Self {
        Self { tone, text: text.into() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button<A> {
    pub label: String,
    pub act: A,
    pub enabled: bool,
    /// It replaces what is on the device: drawn in a warm colour.
    pub caution: bool,
}

impl<A> Button<A> {
    pub fn new(label: impl Into<String>, act: A) -> Self {
        Self { label: label.into(), act, enabled: true, caution: false }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn caution(mut self) -> Self {
        self.caution = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check<A> {
    pub label: String,
    pub on: bool,
    pub enabled: bool,
    pub toggle: A,
}

/// The work that goes on now.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress<A> {
    pub text: String,
    /// 0..=1.
    pub fraction: f32,
    /// The user has to do something for it to go on.
    pub needs: Option<String>,
    /// Missing while it can't be stopped safely.
    pub cancel: Option<Button<A>>,
}

/// One of several separate things on a page, with its own buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct Section<A> {
    pub title: String,
    pub text: String,
    pub notes: Vec<Note>,
    pub buttons: Vec<Button<A>>,
}

/// Which step a page is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepMark {
    /// From 1.
    pub number: usize,
    pub of: usize,
    pub optional: bool,
}

/// All there is on a page, from top to bottom. Leave out what it doesn't have.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<A> {
    pub step: Option<StepMark>,
    pub title: String,
    pub status: Option<Note>,
    /// Paragraphs.
    pub text: Vec<String>,
    pub rows: Vec<Row<A>>,
    pub sections: Vec<Section<A>>,
    pub progress: Option<Progress<A>>,
    pub notes: Vec<Note>,
    pub checks: Vec<Check<A>>,
    /// Smaller buttons in the page, for what isn't the way forward.
    pub more: Vec<Button<A>>,
    /// Below the page, on the left.
    pub back: Option<Button<A>>,
    /// Beside the main button.
    pub other: Option<Button<A>>,
    pub main: Option<Button<A>>,
}

impl<A> Default for Page<A> {
    fn default() -> Self {
        Self {
            step: None,
            title: String::new(),
            status: None,
            text: Vec::new(),
            rows: Vec::new(),
            sections: Vec::new(),
            progress: None,
            notes: Vec::new(),
            checks: Vec::new(),
            more: Vec::new(),
            back: None,
            other: None,
            main: None,
        }
    }
}

impl<A: Copy> Page<A> {
    /// Every button, also those that are disabled now.
    pub fn buttons(&self) -> impl Iterator<Item = &Button<A>> {
        (self.sections.iter().flat_map(|s| &s.buttons))
            .chain(self.progress.iter().filter_map(|p| p.cancel.as_ref()))
            .chain(&self.more)
            .chain([&self.back, &self.other, &self.main].into_iter().flatten())
    }

    /// Everything that can be done on this page now.
    pub fn acts(&self) -> Vec<A> {
        (self.rows.iter().filter_map(|r| r.open))
            .chain(self.checks.iter().filter(|c| c.enabled).map(|c| c.toggle))
            .chain(self.buttons().filter(|b| b.enabled).map(|b| b.act))
            .collect()
    }
}

/// The window around the pages.
#[derive(Clone, Copy, Debug)]
pub struct Window<'a> {
    pub id: &'a str,
    pub title: &'a str,
    /// Another number for every page: each starts at its top.
    pub page: usize,
    /// Why it can't be closed now.
    pub locked: Option<&'a str>,
}

/// What came of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown<A> {
    pub act: Option<A>,
    pub close: bool,
}

/// Draws `page` in its window; `extra` goes at the end of the page (see [`details`]).
pub fn show<A: Copy>(
    ctx: &egui::Context,
    window: Window,
    page: &Page<A>,
    extra: impl FnOnce(&mut Ui) -> Option<A>,
) -> Shown<A> {
    let w = dialog_width(ctx, WIDTH);
    let id = egui::Id::new(("openrig_setup_window", window.id));
    let pad = if w < NARROW { 12 } else { 14 };
    let frame = Frame::popup(&ctx.style()).inner_margin(Margin::same(pad));
    let modal = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        ui.set_width(w);
        // Text is read here, not selected: a click on a row's text is a click on the row.
        ui.style_mut().interaction.selectable_labels = false;
        let close = title_bar(ui, window);
        ui.add_space(10.0);
        let max_h = (ctx.screen_rect().height() - AROUND_BODY_H).max(200.0);
        let in_page = egui::ScrollArea::vertical()
            .id_salt((id, window.page))
            .max_height(max_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(w);
                // A page doesn't get shorter while it's open: the buttons below a question are
                // where those of its page were.
                let at = id.with("tallest");
                let before = ui.data(|d| d.get_temp::<(usize, f32)>(at)).filter(|(number, _)| *number == window.page);
                let tallest = before.map_or(MIN_BODY_H, |(_, h)| h);
                let act = ui
                    .scope(|ui| {
                        ui.set_min_height(tallest.min(max_h));
                        let act = body(ui, page);
                        ui.data_mut(|d| d.insert_temp(at, (window.page, tallest.max(ui.min_rect().height()))));
                        act
                    })
                    .inner;
                act.or(extra(ui))
            })
            .inner;
        ui.add_space(12.0);
        let below = footer(ui, page);
        (in_page.or(below), close)
    });
    let dismissed = modal.should_close();
    let (act, close) = modal.inner;
    let settled = settled(ctx, id, window.page, page);
    let act = act.filter(|_| settled);
    Shown { act, close: window.locked.is_none() && (close || dismissed) }
}

/// Whether these buttons have been there long enough for a click to be meant for them. Call it every
/// frame. A press that began too early doesn't count either, however late it's let go.
fn settled<A: Copy>(ctx: &egui::Context, id: egui::Id, number: usize, page: &Page<A>) -> bool {
    #[derive(Clone, Copy)]
    struct Shown {
        buttons: egui::Id,
        since: f64,
        early_press: bool,
    }
    let labels: Vec<&str> = page.buttons().map(|b| b.label.as_str()).collect();
    let buttons = egui::Id::new((number, labels));
    let (now, pressed, held) = ctx.input(|i| {
        let keys = [egui::Key::Enter, egui::Key::Space];
        let pressed = i.pointer.primary_pressed() || keys.iter().any(|k| i.key_pressed(*k));
        (i.time, pressed, i.pointer.primary_down() || keys.iter().any(|k| i.key_down(*k)))
    });
    let at = id.with("settled");
    let mut shown = ctx.data(|d| d.get_temp::<Shown>(at)).filter(|s| s.buttons == buttons).unwrap_or(Shown {
        buttons,
        since: now,
        early_press: held,
    });
    let early = now - shown.since < SETTLE_SECS;
    shown.early_press |= early && pressed;
    let ok = !early && !shown.early_press;
    shown.early_press &= held;
    ctx.data_mut(|d| d.insert_temp(at, shown));
    ok
}

fn title_bar(ui: &mut Ui, window: Window) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(window.title).strong().size(15.0).color(theme::TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let side = ui.spacing().interact_size.y.max(26.0);
            let (rect, close) = ui.allocate_exact_size(vec2(side, side), Sense::click());
            let locked = window.locked.is_some();
            if close.hovered() && !locked {
                ui.painter().rect_filled(rect, CornerRadius::same(6), theme::CARD_HOVER);
            }
            let color = if locked { theme::LINE } else { theme::MUTED };
            let (c, r) = (rect.center(), 5.0);
            for d in [vec2(r, r), vec2(r, -r)] {
                ui.painter().line_segment([c - d, c + d], Stroke::new(1.6_f32, color));
            }
            close.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, !locked, "Close"));
            close.on_hover_text(window.locked.unwrap_or("Close")).clicked()
        })
        .inner
    })
    .inner
}

fn body<A: Copy>(ui: &mut Ui, page: &Page<A>) -> Option<A> {
    let mut act = None;
    let gap = |ui: &mut Ui| ui.add_space(6.0);
    if let Some(step) = page.step {
        step_bar(ui, step);
        ui.add_space(8.0);
    }
    if !page.title.is_empty() {
        wrapped(ui, RichText::new(&page.title).strong().size(20.0).color(theme::TEXT));
        gap(ui);
    }
    if let Some(status) = &page.status {
        status_line(ui, status);
        gap(ui);
    }
    for text in &page.text {
        wrapped(ui, RichText::new(text).size(TEXT_SIZE).line_height(Some(20.0)).color(theme::TEXT));
        gap(ui);
    }
    if !page.rows.is_empty() {
        act = act.or(rows(ui, &page.rows));
        gap(ui);
    }
    for s in &page.sections {
        act = act.or(section(ui, s));
        gap(ui);
    }
    if let Some(p) = &page.progress {
        act = act.or(progress(ui, p));
        gap(ui);
    }
    for n in &page.notes {
        note(ui, n);
        gap(ui);
    }
    for c in &page.checks {
        let mut on = c.on;
        ui.spacing_mut().icon_width = 18.0;
        if ui.add_enabled(c.enabled, egui::Checkbox::new(&mut on, RichText::new(&c.label).size(TEXT_SIZE))).changed() {
            act = Some(c.toggle);
        }
        gap(ui);
    }
    act.or(button_row(ui, &page.more))
}

fn wrapped(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).wrap());
}

fn step_bar(ui: &mut Ui, step: StepMark) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    let gap = 6.0;
    let w = (rect.width() - gap * (step.of.max(1) - 1) as f32) / step.of.max(1) as f32;
    for i in 0..step.of {
        let part = Rect::from_min_size(pos2(rect.left() + i as f32 * (w + gap), rect.top()), vec2(w, rect.height()));
        let color = if i < step.number { theme::CYAN } else { theme::LINE };
        ui.painter().rect_filled(part, CornerRadius::same(2), color);
    }
    let optional = if step.optional { " · Optional" } else { "" };
    let text = format!("Step {} of {}{optional}", step.number, step.of);
    ui.label(RichText::new(text).size(SMALL_SIZE).color(theme::MUTED));
}

/// A mark in the tone's colour and the text beside it.
fn status_line(ui: &mut Ui, status: &Note) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
        tone_mark(ui.painter(), rect.center(), status.tone);
        let color = if status.tone == Tone::Neutral { theme::MUTED } else { theme::TEXT };
        wrapped(ui, RichText::new(&status.text).size(TEXT_SIZE + 0.5).line_height(Some(20.0)).color(color));
    });
}

fn tone_mark(p: &Painter, c: Pos2, tone: Tone) {
    let color = tone.color();
    let stroke = Stroke::new(1.8_f32, theme::BG);
    match tone {
        Tone::Neutral | Tone::Info => {
            p.circle_filled(c, 4.5, color);
        }
        Tone::Good => {
            p.circle_filled(c, 8.0, color);
            p.add(Shape::line(vec![c + vec2(-3.6, 0.2), c + vec2(-1.0, 2.8), c + vec2(3.8, -2.6)], stroke));
        }
        Tone::Warn | Tone::Bad => {
            p.circle_filled(c, 8.0, color);
            p.line_segment([c + vec2(0.0, -4.0), c + vec2(0.0, 1.0)], stroke);
            p.circle_filled(c + vec2(0.0, 3.8), 1.1, theme::BG);
        }
    }
}

fn note(ui: &mut Ui, note: &Note) {
    let color = note.tone.color();
    Frame::NONE
        .fill(color.gamma_multiply(0.10))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = if note.tone == Tone::Neutral { theme::TEXT } else { color };
            wrapped(ui, RichText::new(&note.text).size(12.5).line_height(Some(SMALL_LINE)).color(text));
        });
}

fn progress<A: Copy>(ui: &mut Ui, p: &Progress<A>) -> Option<A> {
    let color = if p.needs.is_some() { theme::WARN } else { theme::CYAN };
    ui.add_space(6.0);
    let bar = egui::ProgressBar::new(p.fraction).fill(color).desired_height(8.0).corner_radius(CornerRadius::same(4));
    ui.add(bar);
    ui.horizontal_top(|ui| {
        let percent = format!("{:.0}%", p.fraction * 100.0);
        ui.label(RichText::new(percent).size(TEXT_SIZE).strong().color(theme::TEXT));
        wrapped(ui, RichText::new(&p.text).size(TEXT_SIZE).color(theme::MUTED));
    });
    if let Some(needs) = &p.needs {
        note(ui, &Note::new(Tone::Warn, needs));
    }
    p.cancel.as_ref().and_then(|b| button_row(ui, std::slice::from_ref(b)))
}

fn rows<A: Copy>(ui: &mut Ui, rows: &[Row<A>]) -> Option<A> {
    let mut act = None;
    Frame::NONE.fill(theme::CARD).corner_radius(CornerRadius::same(10)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (i, r) in rows.iter().enumerate() {
            if i > 0 {
                let x = ui.max_rect().x_range();
                ui.painter().hline(x, ui.cursor().top(), Stroke::new(1.0_f32, theme::BG));
            }
            let clicked = row(ui, i, r).clicked();
            act = act.or(r.open.filter(|_| clicked));
        }
    });
    act
}

fn row<A>(ui: &mut Ui, index: usize, r: &Row<A>) -> Response {
    let behind = ui.painter().add(Shape::Noop);
    let inner = Frame::NONE.inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let (icon, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            symbol(ui.painter(), icon, r.symbol, theme::MUTED);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 3.0);
                ui.spacing_mut().interact_size.y = 20.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&r.title).strong().size(14.0).color(theme::TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (arrow, _) = ui.allocate_exact_size(vec2(7.0, 14.0), Sense::hover());
                        if r.open.is_some() {
                            chevron(ui.painter(), arrow.center(), vec2(3.0, 0.0), theme::MUTED);
                        }
                        tag(ui, &r.tag, r.tone);
                    });
                });
                ui.set_max_width(ui.available_width() - 15.0);
                wrapped(ui, RichText::new(&r.text).size(12.5).line_height(Some(SMALL_LINE)).color(theme::MUTED));
            });
        });
    });
    let sense = if r.open.is_some() { Sense::click() } else { Sense::hover() };
    let response = ui.interact(inner.response.rect, ui.id().with(("row", index)), sense);
    if r.open.is_some() && (response.hovered() || response.has_focus()) {
        ui.painter().set(behind, Shape::rect_filled(response.rect, CornerRadius::same(10), theme::CARD_HOVER));
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.open.is_some(), format!("{}: {}", r.title, r.tag)));
    response
}

fn tag(ui: &mut Ui, text: &str, tone: Tone) {
    if text.is_empty() {
        return;
    }
    let color = tone.color();
    Frame::NONE
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(RichText::new(text).size(11.5).strong().color(color)));
}

/// An arrow head whose tip points along `dir`.
fn chevron(p: &Painter, c: Pos2, dir: egui::Vec2, color: Color32) {
    let side = vec2(dir.y, dir.x) * 1.5;
    p.add(Shape::line(vec![c - dir * 0.7 - side, c + dir * 0.7, c - dir * 0.7 + side], Stroke::new(1.6_f32, color)));
}

fn symbol(p: &Painter, rect: Rect, symbol: Symbol, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.5_f32, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    let boxed = |w: f32, h: f32, y: f32| {
        p.rect_stroke(Rect::from_center_size(at(0.0, y), vec2(w, h)), 2.0, stroke, egui::StrokeKind::Middle);
    };
    match symbol {
        Symbol::Chip => {
            boxed(12.0, 12.0, 0.0);
            for i in [-3.0, 3.0] {
                for side in [-1.0, 1.0] {
                    p.line_segment([at(i, side * 6.0), at(i, side * 9.0)], stroke);
                    p.line_segment([at(side * 6.0, i), at(side * 9.0, i)], stroke);
                }
            }
        }
        Symbol::Shield => {
            let outline = [(0.0, -9.0), (7.5, -6.0), (7.0, 1.5), (4.0, 6.0), (0.0, 9.0), (-4.0, 6.0), (-7.0, 1.5), (-7.5, -6.0)];
            p.add(Shape::closed_line(outline.map(|(x, y)| at(x, y)).to_vec(), stroke));
        }
        Symbol::Usb => {
            // The fork: a stem from the round end to the arrow, with a branch on either side.
            p.line_segment([at(0.0, 7.0), at(0.0, -6.5)], stroke);
            p.circle_filled(at(0.0, 7.5), 2.6, color);
            p.add(Shape::convex_polygon(vec![at(0.0, -10.0), at(3.0, -5.5), at(-3.0, -5.5)], color, Stroke::NONE));
            p.add(Shape::line(vec![at(0.0, 4.0), at(-5.5, 0.5), at(-5.5, -2.0)], stroke));
            p.circle_filled(at(-5.5, -3.0), 1.9, color);
            p.add(Shape::line(vec![at(0.0, 1.5), at(5.5, -2.0), at(5.5, -4.0)], stroke));
            p.rect_filled(Rect::from_center_size(at(5.5, -5.0), vec2(3.6, 3.6)), 0.5, color);
        }
        Symbol::Disk => {
            boxed(17.0, 7.0, 5.0);
            p.circle_filled(at(5.0, 5.0), 1.3, color);
            p.line_segment([at(0.0, -9.0), at(0.0, -1.5)], stroke);
            p.add(Shape::line(vec![at(-3.2, -4.5), at(0.0, -1.3), at(3.2, -4.5)], stroke));
        }
    }
}

fn section<A: Copy>(ui: &mut Ui, s: &Section<A>) -> Option<A> {
    Frame::NONE
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&s.title).strong().size(14.0).color(theme::TEXT));
            wrapped(ui, RichText::new(&s.text).size(12.5).line_height(Some(SMALL_LINE)).color(theme::MUTED));
            for n in &s.notes {
                note(ui, n);
            }
            ui.add_space(2.0);
            // A card has the colour of a button, so these get another.
            ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::LINE;
            button_row(ui, &s.buttons)
        })
        .inner
}

/// Buttons next to each other, as many to a line as fit.
pub fn button_row<A: Copy>(ui: &mut Ui, buttons: &[Button<A>]) -> Option<A> {
    if buttons.is_empty() {
        return None;
    }
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        for b in buttons {
            let text = RichText::new(&b.label).size(12.5);
            let widget = if b.caution { caution(text) } else { egui::Button::new(text) };
            if ui.add_enabled(b.enabled, widget.min_size(vec2(0.0, 28.0))).clicked() {
                act = Some(b.act);
            }
        }
    });
    act
}

fn caution(text: RichText) -> egui::Button<'static> {
    egui::Button::new(text.color(Color32::from_rgb(0xf6, 0xd3, 0xc6)))
        .fill(Color32::from_rgb(0x4a, 0x2d, 0x26))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x8a, 0x4d, 0x3c)))
}

#[derive(Clone, Copy, PartialEq)]
enum Rank {
    Main,
    Other,
}

fn big_button<A: Copy>(ui: &mut Ui, b: &Button<A>, rank: Rank, width: Option<f32>) -> Option<A> {
    let text = RichText::new(&b.label).size(13.5);
    let widget = match rank {
        _ if b.caution => caution(text.strong()),
        Rank::Main if b.enabled => egui::Button::new(text.strong().color(Color32::WHITE)).fill(Color32::from_rgb(0x19, 0x6f, 0x8a)),
        _ => egui::Button::new(text),
    };
    let size = vec2(width.unwrap_or(0.0), ui.spacing().interact_size.y.max(36.0));
    ui.add_enabled(b.enabled, widget.corner_radius(CornerRadius::same(8)).min_size(size)).clicked().then_some(b.act)
}

fn footer<A: Copy>(ui: &mut Ui, page: &Page<A>) -> Option<A> {
    let mut act = None;
    let mut add = |ui: &mut Ui, b: &Option<Button<A>>, rank, width| {
        if let Some(pressed) = b.as_ref().and_then(|b| big_button(ui, b, rank, width)) {
            act = Some(pressed);
        }
    };
    let w = ui.available_width();
    ui.spacing_mut().button_padding.x = if w < NARROW { 8.0 } else { 16.0 };
    if w < NARROW {
        ui.horizontal(|ui| add(ui, &page.main, Rank::Main, Some(w)));
        let beside = [&page.back, &page.other].into_iter().filter(|b| b.is_some()).count().max(1) as f32;
        let part = (w - ui.spacing().item_spacing.x * (beside - 1.0)) / beside;
        ui.horizontal(|ui| {
            add(ui, &page.back, Rank::Other, Some(part));
            add(ui, &page.other, Rank::Other, Some(part));
        });
    } else {
        ui.horizontal(|ui| {
            // Kept free when there is none: the window doesn't change size.
            ui.set_min_height(36.0);
            add(ui, &page.back, Rank::Other, None);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                add(ui, &page.main, Rank::Main, Some(150.0));
                add(ui, &page.other, Rank::Other, None);
            });
        });
    }
    act
}

/// Something to open below a page for those who want to know more. Returns what `contents` does.
pub fn details<R>(ui: &mut Ui, title: &str, open: &mut bool, contents: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let height = ui.spacing().interact_size.y.max(26.0);
    let head = ui.horizontal(|ui| {
        ui.set_min_height(height);
        let (arrow, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        let dir = if *open { vec2(0.0, 3.0) } else { vec2(3.0, 0.0) };
        chevron(ui.painter(), arrow.center(), dir, theme::MUTED);
        ui.label(RichText::new(title).size(12.5).color(theme::MUTED));
    });
    let response = ui.interact(head.response.rect, ui.id().with(("details", title)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, title));
    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        *open = !*open;
    }
    open.then(|| contents(ui))
}

/// A line in [`details`]: what it is, and its value, which can be selected.
pub fn fact(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(118.0, 16.0), Sense::hover());
        let font = egui::FontId::proportional(SMALL_SIZE);
        ui.painter().text(rect.left_top(), egui::Align2::LEFT_TOP, label, font, theme::MUTED);
        let value = RichText::new(value).monospace().size(11.0).color(theme::TEXT);
        ui.add(egui::Label::new(value).wrap().selectable(true));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Modifiers, PointerButton, RawInput};

    const LOCKED: &str = "Wait for it";

    fn full() -> Page<u8> {
        Page {
            step: Some(StepMark { number: 2, of: 4, optional: true }),
            title: "Install it".into(),
            status: Some(Note::new(Tone::Good, "All fine")),
            text: vec!["One sentence. Another that is a bit longer, so that it has to wrap in a narrow window.".into()],
            rows: vec![
                Row { symbol: Symbol::Chip, title: "Main".into(), text: "What runs".into(), tag: "Known".into(), tone: Tone::Good, open: Some(1) },
                Row { symbol: Symbol::Shield, title: "Copy".into(), text: "In reserve".into(), tag: "Unknown".into(), tone: Tone::Neutral, open: None },
            ],
            sections: vec![Section {
                title: "A part".into(),
                text: "Of its own".into(),
                notes: vec![],
                buttons: vec![Button::new("Do part", 2), Button::new("Not now part", 90).enabled(false)],
            }],
            progress: Some(Progress { text: "Writing".into(), fraction: 0.4, needs: Some("Press it".into()), cancel: Some(Button::new("Stop", 3)) }),
            notes: vec![Note::new(Tone::Warn, "Mind this")],
            checks: vec![
                Check { label: "With extras".into(), on: true, enabled: true, toggle: 4 },
                Check { label: "Not possible".into(), on: false, enabled: false, toggle: 91 },
            ],
            more: vec![Button::new("Smaller thing", 5)],
            back: Some(Button::new("Go back", 6)),
            other: Some(Button::new("Not now", 7)),
            main: Some(Button::new("Go on", 8)),
        }
    }

    struct Ui4 {
        ctx: egui::Context,
        size: egui::Vec2,
        page: Page<u8>,
        locked: Option<&'static str>,
        time: std::cell::Cell<f64>,
    }

    impl Ui4 {
        fn new(size: egui::Vec2) -> Self {
            Self { ctx: egui::Context::default(), size, page: full(), locked: None, time: Default::default() }
        }

        fn frame(&self, events: Vec<Event>) -> (egui::FullOutput, Shown<u8>) {
            self.time.set(self.time.get() + 0.02);
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.size));
            let input = RawInput { screen_rect, time: Some(self.time.get()), events, ..Default::default() };
            let mut shown = Shown { act: None, close: false };
            let out = self.ctx.run(input, |ctx| {
                let window = Window { id: "test", title: "Device firmware", page: 0, locked: self.locked };
                shown = show(ctx, window, &self.page, |_| None);
            });
            (out, shown)
        }

        fn texts(&self) -> Vec<(String, Rect)> {
            // Until the window has faded in.
            for _ in 0..12 {
                self.frame(vec![]);
            }
            let shapes = self.frame(vec![]).0.shapes;
            shapes.into_iter().filter_map(|s| match s.shape {
                Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                _ => None,
            }).collect()
        }

        fn button(&self, pos: Pos2, pressed: bool) -> Shown<u8> {
            self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]).1
        }

        /// Long enough after the last one not to be a double click.
        fn click(&self, pos: Pos2) -> Shown<u8> {
            self.time.set(self.time.get() + 1.0);
            self.frame(vec![Event::PointerMoved(pos)]);
            self.button(pos, true);
            self.button(pos, false)
        }

        fn click_on(&self, text: &str) -> Shown<u8> {
            let texts = self.texts();
            self.click(texts.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("no {text:?} in {texts:?}")).1.center())
        }
    }

    #[test]
    fn every_control_returns_its_own_act_wide_and_narrow() {
        for size in [vec2(1000.0, 1100.0), vec2(420.0, 1300.0)] {
            let ui = Ui4::new(size);
            let controls = [("What runs", 1), ("Main", 1), ("Do part", 2), ("Stop", 3), ("With extras", 4), ("Smaller thing", 5), ("Go back", 6), ("Not now", 7), ("Go on", 8)];
            for (text, act) in controls {
                assert_eq!(ui.click_on(text), Shown { act: Some(act), close: false }, "{text} at {size:?}");
            }
            for text in ["In reserve", "Not now part", "Not possible", "All fine", "Writing"] {
                assert_eq!(ui.click_on(text).act, None, "{text} at {size:?}");
            }
        }
    }

    #[test]
    fn a_click_meant_for_the_buttons_before_does_nothing() {
        let mut ui = Ui4::new(vec2(1000.0, 1100.0));
        let pos = ui.texts().iter().find(|(t, _)| t == "Go on").unwrap().1.center();
        assert_eq!(ui.click(pos).act, Some(8));
        // It leads to other buttons, with another one in the same place.
        ui.page.main = Some(Button::new("Write", 9));
        ui.button(pos, true);
        assert_eq!(ui.button(pos, false).act, None, "the second half of a double click");
        ui.button(pos, true);
        ui.time.set(ui.time.get() + 2.0);
        assert_eq!(ui.button(pos, false).act, None, "pressed too early, let go later");
        ui.button(pos, true);
        assert_eq!(ui.button(pos, false).act, Some(9), "the next one counts");
        // A progress or a text that changes doesn't hold anything up.
        ui.page.status = Some(Note::new(Tone::Info, "Now something else"));
        ui.button(pos, true);
        assert_eq!(ui.button(pos, false).act, Some(9));
    }

    #[test]
    fn a_held_enter_key_does_not_run_through_the_pages() {
        let mut ui = Ui4::new(vec2(1000.0, 1100.0));
        let key = |pressed, repeat| Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE };
        let tab = Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        ui.texts();
        ui.time.set(1.0);
        ui.frame(vec![tab]);
        ui.frame(vec![]);
        let first = ui.frame(vec![key(true, false)]).1;
        assert!(first.act.is_some() || first.close, "something has the focus");
        ui.page.main = Some(Button::new("Write", 9));
        for _ in 0..60 {
            assert_eq!(ui.frame(vec![key(true, true)]).1.act, None);
        }
        ui.frame(vec![key(false, false)]);
        ui.frame(vec![]);
        let again = ui.frame(vec![key(true, false)]).1;
        assert_eq!((again.act, again.close), (first.act, first.close));
    }

    #[test]
    fn the_acts_of_a_page_are_those_of_its_enabled_controls() {
        let mut acts = full().acts();
        acts.sort_unstable();
        assert_eq!(acts, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(Page::<u8>::default().acts().is_empty());
    }

    #[test]
    fn nothing_sticks_out_of_the_window_on_a_phone() {
        let ui = Ui4::new(vec2(360.0, 1400.0));
        for (text, rect) in ui.texts() {
            assert!(rect.left() >= 0.0 && rect.right() <= 360.0, "{text:?} at {rect:?}");
        }
    }

    #[test]
    fn it_closes_by_escape_and_beside_it_unless_it_is_locked() {
        let mut ui = Ui4::new(vec2(1000.0, 1100.0));
        let escape = || vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
        ui.texts();
        assert!(ui.frame(escape()).1.close);
        assert!(ui.click(pos2(20.0, 20.0)).close);
        ui.locked = Some(LOCKED);
        assert!(!ui.frame(escape()).1.close);
        assert!(!ui.click(pos2(20.0, 20.0)).close);
    }

    #[test]
    fn details_open_and_close() {
        let ctx = egui::Context::default();
        let mut open = false;
        let mut frame = |events: Vec<Event>| {
            let mut inside = None;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))), events, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| inside = details(ui, "More", &mut open, |ui| fact(ui, "Size", "12 B")));
            });
            (inside.is_some(), format!("{:?}", out.shapes).contains("12 B"))
        };
        assert_eq!(frame(vec![]), (false, false));
        let pos = pos2(40.0, 20.0);
        for expected in [true, false] {
            for pressed in [true, false] {
                frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
            }
            assert_eq!(frame(vec![]), (expected, expected));
        }
    }
}
