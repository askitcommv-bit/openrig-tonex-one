//! The pieces of a phone or tablet layout, driven by [`crate::layout::Layout`]: the navigation
//! bar or rail of a compact window, a drawer that slides over the content, a bottom sheet, dialog
//! windows that become sheets on small screens, and a "more" button that opens a control's
//! right-click menu with a tap. Desktop layouts never call them (or get their input unchanged).

use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, Rect, RichText, Sense, Stroke};

use crate::icons::{self, Icon};
use crate::layout::{Layout, Nav};
use crate::theme;

/// Height of the bottom navigation bar (points, Material's 64 + a little for the label).
pub const NAV_BAR_H: f32 = 64.0;
/// Width of the navigation rail.
pub const NAV_RAIL_W: f32 = 76.0;
/// Size of a navigation icon.
const NAV_ICON: f32 = 22.0;
/// How long a drawer or sheet takes to slide in or out (seconds).
const SLIDE: f32 = 0.16;

/// One destination in the navigation bar.
#[derive(Clone, Copy, Debug)]
pub struct NavItem<'a> {
    pub icon: Icon,
    pub label: &'a str,
    /// A small dot on the icon (something waits there, e.g. unsaved edits).
    pub dot: Option<Color32>,
}

/// The navigation of a compact window: a bar along the bottom (upright) or a rail down the left
/// (sideways), as [`Layout::nav`] says; nothing otherwise. Call it before the central panel (and
/// after the top bar, so the rail sits under it). Returns the item tapped this frame.
pub fn nav(ctx: &egui::Context, layout: Layout, id: &str, items: &[NavItem<'_>], selected: usize) -> Option<usize> {
    let frame = egui::Frame::default().fill(theme::PANEL).stroke(Stroke::new(1.0_f32, theme::LINE));
    let mut picked = None;
    match layout.nav() {
        Nav::None => {}
        Nav::BottomBar => {
            egui::TopBottomPanel::bottom(egui::Id::new((id, "bar")))
                .exact_height(NAV_BAR_H)
                .resizable(false)
                .frame(frame)
                .show(ctx, |ui| {
                    let r = ui.max_rect();
                    let w = r.width() / items.len().max(1) as f32;
                    for (i, item) in items.iter().enumerate() {
                        let cell = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()));
                        if nav_item(ui, cell, item, i == selected, (id, i)) {
                            picked = Some(i);
                        }
                    }
                });
        }
        Nav::Rail => {
            egui::SidePanel::left(egui::Id::new((id, "rail")))
                .exact_width(NAV_RAIL_W)
                .resizable(false)
                .frame(frame)
                .show(ctx, |ui| {
                    let r = ui.max_rect();
                    let h = (r.height() / items.len().max(1) as f32).min(72.0);
                    let top = r.top() + ((r.height() - h * items.len() as f32) * 0.5).max(0.0);
                    for (i, item) in items.iter().enumerate() {
                        let cell = Rect::from_min_size(pos2(r.left(), top + h * i as f32), vec2(r.width(), h));
                        if nav_item(ui, cell, item, i == selected, (id, i)) {
                            picked = Some(i);
                        }
                    }
                });
        }
    }
    picked
}

/// One navigation destination: a pill behind the icon when selected (Material 3), the label under it.
fn nav_item(ui: &mut egui::Ui, cell: Rect, item: &NavItem<'_>, selected: bool, id: impl std::hash::Hash) -> bool {
    let resp = ui.interact(cell, ui.id().with(id), Sense::click());
    let p = ui.painter();
    let fg = if selected { theme::TEXT } else { theme::MUTED };
    let icon_c = pos2(cell.center().x, cell.center().y - 9.0);
    let pill = Rect::from_center_size(icon_c, vec2(56.0, 30.0));
    let t = ui.ctx().animate_bool_with_time(resp.id.with("sel"), selected, 0.12);
    if t > 0.0 {
        let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.55 * t);
        p.rect_filled(pill.shrink2(vec2(28.0 * (1.0 - t), 0.0)), CornerRadius::same(15), fill);
    } else if resp.is_pointer_button_down_on() {
        p.rect_filled(pill, CornerRadius::same(15), theme::CARD_HOVER);
    }
    icons::paint_sized(p, Rect::from_center_size(icon_c, vec2(NAV_ICON, NAV_ICON)), item.icon, fg, NAV_ICON);
    if let Some(dot) = item.dot {
        p.circle_filled(pos2(icon_c.x + NAV_ICON * 0.55, icon_c.y - NAV_ICON * 0.45), 4.0, dot);
    }
    p.text(
        pos2(cell.center().x, pill.bottom() + 11.0),
        Align2::CENTER_CENTER,
        item.label,
        egui::FontId::proportional(12.5),
        fg,
    );
    resp.clicked()
}

/// The dimmed layer under a drawer or sheet: a tap on it closes. `t` is how far it is in (0..1).
fn scrim(ctx: &egui::Context, id: egui::Id, t: f32) -> bool {
    let screen = ctx.screen_rect();
    egui::Area::new(id.with("scrim"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha((120.0 * t) as u8));
            resp.clicked()
        })
        .inner
}

/// A drawer `width` points wide that slides over the left of the window while `open`, over a
/// dimmed layer (a tap there closes it). For a list that lives beside the content on wide windows
/// and is only called up on narrower ones. Back should close it too (the app's `on_back`).
pub fn drawer(ctx: &egui::Context, id: &str, open: &mut bool, width: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    let id = egui::Id::new(("openrig_drawer", id));
    let t = ctx.animate_bool_with_time(id, *open, SLIDE);
    if t <= 0.0 {
        return;
    }
    if scrim(ctx, id, t) {
        *open = false;
    }
    let screen = ctx.screen_rect();
    let width = width.min(screen.width() - 56.0);
    let x = screen.left() - width * (1.0 - t);
    egui::Area::new(id.with("panel"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, screen.top()))
        .show(ctx, |ui| {
            egui::Frame::default()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    let inner = vec2(width - 24.0, screen.height() - 24.0);
                    ui.set_min_size(inner);
                    ui.set_max_size(inner);
                    add_contents(ui);
                });
        });
    // Clicking the scrim to close promotes scrim's Area inside Order::Foreground; always keep
    // the drawer panel strictly above the scrim so reopening never renders scrim on top.
    ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, id.with("panel")));
}

/// A sheet that slides up from the bottom while `open` (at most 640 points wide, centred), over a
/// dimmed layer (a tap there closes it), its content scrolling when taller than the window.
pub fn bottom_sheet(ctx: &egui::Context, id: &str, open: &mut bool, add_contents: impl FnOnce(&mut egui::Ui)) {
    let id = egui::Id::new(("openrig_sheet", id));
    let t = ctx.animate_bool_with_time(id, *open, SLIDE);
    if t <= 0.0 {
        return;
    }
    if scrim(ctx, id, t) {
        *open = false;
    }
    let screen = ctx.screen_rect();
    let width = screen.width().min(640.0);
    let max_h = screen.height() * 0.88;
    egui::Area::new(id.with("panel"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, max_h * (1.0 - t)))
        .show(ctx, |ui| {
            egui::Frame::default()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(CornerRadius { nw: 16, ne: 16, sw: 0, se: 0 })
                .inner_margin(egui::Margin { left: 16, right: 16, top: 8, bottom: 16 })
                .show(ui, |ui| {
                    ui.set_width(width - 32.0);
                    // The grab handle Material sheets show.
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
                    ui.painter().rect_filled(Rect::from_center_size(r.center(), vec2(36.0, 4.0)), CornerRadius::same(2), theme::LINE);
                    egui::ScrollArea::vertical().max_height(max_h - 44.0).auto_shrink([false, true]).show(ui, add_contents);
                });
        });
    // Clicking the scrim to close promotes scrim's Area inside Order::Foreground; always keep
    // the bottom sheet strictly above the scrim so reopening never renders scrim on top.
    ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, id.with("panel")));
}

/// A dialog window as the layout wants it: on a compact window, a full-width sheet along the
/// bottom (it scrolls when taller than the screen, and can't be moved off it); on a medium one,
/// no wider than the window; unchanged otherwise (desktop, tablets sideways). Apply it last, after
/// the window's own sizes.
pub fn sheet_window<'a>(layout: Layout, ctx: &egui::Context, window: egui::Window<'a>) -> egui::Window<'a> {
    let screen = ctx.screen_rect();
    if layout.compact() {
        // The window frame adds its margins and stroke around this.
        let w = (screen.width() - 18.0).max(200.0);
        window
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -2.0))
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .min_width(w)
            .max_width(w)
            .default_width(w)
            .max_height(screen.height() - 56.0)
            .vscroll(true)
    } else if layout.medium() {
        window.max_width(screen.width() - 40.0).max_height(screen.height() - 40.0).vscroll(true)
    } else {
        window
    }
}

/// `w`, or less on a window narrower than it (24 points free on each side): for a dialog that sets
/// its own width. Unchanged on every desktop window.
pub fn dialog_width(ctx: &egui::Context, w: f32) -> f32 {
    w.min(ctx.screen_rect().width() - 48.0).max(200.0)
}

/// A combo box `w` wide, but on a phone (compact) at most what's left of the row, its text cut
/// short with … (a combo box otherwise grows to fit its text and runs off the screen). Unchanged
/// on other windows.
/// In a wrapping row with too little room left, it starts a new row first.
pub trait FitWidth: Sized {
    fn fit_width(self, ui: &mut egui::Ui, w: f32) -> Self;
}

impl FitWidth for egui::ComboBox {
    fn fit_width(self, ui: &mut egui::Ui, w: f32) -> Self {
        if !crate::layout::get(ui.ctx()).compact() {
            return self.width(w);
        }
        // What's left of this row (a wrapping layout's `available_width` is a whole row).
        let mut room = ui.available_rect_before_wrap().width();
        if ui.layout().main_wrap() && room < w.min(160.0) {
            ui.end_row();
            room = ui.available_rect_before_wrap().width();
        }
        self.width(w.min(room).max(60.0)).truncate()
    }
}

/// On a phone (compact), narrows the sliders of the rest of this row so a slider and a value
/// `reserve` points wide still fit beside what's already in it; the style's width elsewhere.
/// Row-label helpers ([`crate::rig::left_label`], `setting_label`) call it.
pub fn fit_slider(ui: &mut egui::Ui, reserve: f32) {
    if crate::layout::get(ui.ctx()).compact() {
        let gaps = 2.0 * ui.spacing().item_spacing.x;
        let mut room = ui.available_rect_before_wrap().width() - reserve - gaps;
        if room < 80.0 && ui.layout().main_wrap() {
            // Too little left of a wrapping row for a usable slider: it starts the next row.
            ui.end_row();
            room = ui.available_rect_before_wrap().width() - reserve - gaps;
        }
        let w = ui.spacing().slider_width;
        ui.spacing_mut().slider_width = room.clamp(60.0_f32.min(w), w);
    }
}

/// A row: wrapping on phones, tablets, foldables, and touch screens so a line of choices never
/// runs off the screen; a plain `ui.horizontal` on expanded desktop windows (unchanged).
pub fn row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    if !crate::layout::get(ui.ctx()).desktop() {
        ui.horizontal_wrapped(add)
    } else {
        ui.horizontal(add)
    }
}

/// A finger-sized "⋯" button (the button height on desktop). Pair it with
/// [`open_context_menu`] to open a control's right-click menu with a tap.
pub fn more_button(ui: &mut egui::Ui, layout: Layout) -> egui::Response {
    let side = layout.target().max(ui.spacing().interact_size.y);
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    more_button_at(ui, rect, resp)
}

/// [`more_button`] drawn over `rect` (inside a row that's painted by hand), on top of the row.
pub fn more_button_over(ui: &mut egui::Ui, rect: Rect, id: impl std::hash::Hash) -> egui::Response {
    let resp = ui.interact(rect, ui.id().with(("openrig_more", id)), Sense::click());
    more_button_at(ui, rect, resp)
}

fn more_button_at(ui: &mut egui::Ui, rect: Rect, resp: egui::Response) -> egui::Response {
    if ui.is_rect_visible(rect) {
        if resp.is_pointer_button_down_on() || resp.hovered() {
            ui.painter().rect_filled(rect.shrink(3.0), CornerRadius::same(8), theme::CARD_HOVER);
        }
        icons::paint_sized(ui.painter(), rect, Icon::More, theme::MUTED, 18.0);
    }
    resp.on_hover_text("More")
}

/// Opens `resp`'s context menu (the one its `context_menu` call draws) at `at`, as a right-click
/// or a long press would. Call it before that `context_menu` call in the same frame.
pub fn open_context_menu(resp: &egui::Response, at: egui::Pos2) {
    use egui::menu::{BarState, MenuRoot};
    // egui keeps every context menu under this id (`egui::menu::CONTEXT_MENU_ID_STR`, crate-private).
    let menu_id = egui::Id::new("__egui::context_menu");
    let mut bar = BarState::load(&resp.ctx, menu_id);
    **bar = Some(MenuRoot::new(at, resp.id));
    bar.store(&resp.ctx, menu_id);
}

/// A full-width row button for sheets and menus: icon-less text on the left, `layout.target()`
/// tall (finger-sized on touch).
pub fn sheet_button(ui: &mut egui::Ui, layout: Layout, text: impl Into<egui::WidgetText>) -> egui::Response {
    let h = layout.target().max(ui.spacing().interact_size.y);
    ui.add_sized(vec2(ui.available_width(), h), egui::Button::new(text).frame(true).wrap_mode(egui::TextWrapMode::Truncate))
}

/// A small muted heading over a group in a sheet.
pub fn sheet_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text.to_uppercase()).size(11.0).strong().color(theme::MUTED));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(size: egui::Vec2, mut f: impl FnMut(&egui::Context)) {
        let ctx = egui::Context::default();
        for _ in 0..4 {
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
            let _ = ctx.run(raw, |ctx| f(ctx));
        }
    }

    fn items() -> [NavItem<'static>; 3] {
        [
            NavItem { icon: Icon::List, label: "One", dot: None },
            NavItem { icon: Icon::Flow, label: "Two", dot: None },
            NavItem { icon: Icon::Sliders, label: "Three", dot: None },
        ]
    }

    #[test]
    fn the_nav_is_a_bar_upright_a_rail_sideways_and_nothing_on_wide_windows() {
        for (size, want) in [
            (vec2(412.0, 915.0), Some(egui::Rect::from_min_max(pos2(0.0, 915.0 - NAV_BAR_H), pos2(412.0, 915.0)))),
            (vec2(915.0, 412.0), Some(egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(NAV_RAIL_W, 412.0)))),
            (vec2(1280.0, 800.0), None),
        ] {
            let layout = Layout::classify(size, true);
            let mut central = Rect::NOTHING;
            run(size, |ctx| {
                let _ = nav(ctx, layout, "t", &items(), 0);
                central = egui::CentralPanel::default().show(ctx, |_| {}).response.rect;
            });
            match want {
                Some(bar) => assert!(!central.intersects(bar.shrink(1.0)), "{size:?}: content {central:?} under the nav {bar:?}"),
                None => assert_eq!(central.size(), size, "{size:?}: no nav"),
            }
        }
    }

    #[test]
    fn sheets_fit_a_phone_and_leave_wide_windows_alone() {
        let show = |size: egui::Vec2, adapt: bool| {
            let layout = Layout::classify(size, true);
            let mut rect = Rect::NOTHING;
            run(size, |ctx| {
                let w = egui::Window::new("dialog").default_width(700.0);
                let w = if adapt { sheet_window(layout, ctx, w) } else { w };
                rect = w.show(ctx, |ui| ui.label("hello")).map(|r| r.response.rect).unwrap_or(Rect::NOTHING);
            });
            rect
        };
        let phone = show(vec2(412.0, 915.0), true);
        assert!(Rect::from_min_size(egui::Pos2::ZERO, vec2(412.0, 915.0)).expand(0.5).contains_rect(phone), "phone sheet {phone:?} inside the screen");
        assert!(phone.width() > 400.0 && (phone.bottom() - 915.0).abs() < 4.0, "full width, along the bottom: {phone:?}");
        let tablet = vec2(1280.0, 800.0);
        assert_eq!(show(tablet, true), show(tablet, false), "tablet sideways: unchanged");
    }

    #[test]
    fn a_closed_drawer_or_sheet_draws_nothing() {
        let mut open = false;
        let mut drawn = false;
        run(vec2(412.0, 915.0), |ctx| {
            drawer(ctx, "d", &mut open, 320.0, |_| drawn = true);
            bottom_sheet(ctx, "s", &mut open, |_| drawn = true);
        });
        assert!(!drawn);
    }
}
