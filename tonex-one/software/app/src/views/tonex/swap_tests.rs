//! "Swap with…" from a preset's menu to the swap, clicked the way a player does; and what the bars
//! say before the pedal has told its firmware.

use super::*;
use crate::views::{status_bar, top_bar};
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

const SIZE: egui::Vec2 = vec2(1600.0, 1000.0);

struct Screen {
    ctx: egui::Context,
    shell: CoreShell,
    tonex: TonexManager,
    time: f64,
}

impl Screen {
    fn new() -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let shell = CoreShell::new(openrig_core::AppMeta::generic("1.0.0"));
        let tonex = TonexManager::new(ctx.clone());
        Self { ctx, shell, tonex, time: 0.0 }
    }

    /// One frame: the texts on screen, once what was asked for is done.
    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        self.time += 0.05;
        let layout = Layout::classify(SIZE, false);
        self.ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), layout));
        let (shell, tonex, mut out) = (&mut self.shell, &mut self.tonex, Vec::new());
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)), time: Some(self.time), events, ..Default::default() };
        let full = self.ctx.run(input, |ctx| {
            top_bar::show(ctx, layout, shell, None, None, tonex, false, &mut Default::default(), &mut out);
            status_bar::show(ctx, layout, shell, tonex, None, None, &mut out);
            egui::SidePanel::left("library").exact_width(300.0).show(ctx, |ui| library_body(ui, shell, layout, tonex, None, &mut out));
            show_swap_dialog(ctx, tonex, &mut out);
        });
        for intent in out {
            if let Intent::Tonex(t) = intent {
                self.tonex.apply(t);
            }
        }
        let text = |s: egui::epaint::ClippedShape| match s.shape {
            Shape::Text(t) => Some((t.galley.text().trim().to_string(), t.visual_bounding_rect())),
            _ => None,
        };
        full.shapes.into_iter().filter_map(text).collect()
    }

    fn click(&mut self, text: &str, button: PointerButton) {
        self.frame(vec![]);
        let shown = self.frame(vec![]);
        // The last one drawn is on top.
        let at = shown.iter().rev().find(|t| t.0 == text).unwrap_or_else(|| panic!("no {text:?} on screen")).1.center();
        let press = |pressed| Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE };
        self.time += 1.0;
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]);
    }

    fn shows(&mut self, part: &str) -> bool {
        self.frame(vec![]);
        self.frame(vec![]).iter().any(|t| t.0.contains(part))
    }
}

fn two_setlists() -> Screen {
    let mut s = Screen::new();
    s.tonex.apply(TonexIntent::NewSetlist);
    s.tonex.apply(TonexIntent::SelectSetlist(0));
    for (sl, tag) in s.tonex.setlists.iter_mut().zip(["Home", "Gig", "More", "More", "More"]) {
        sl.slots = vec![Default::default(); 16];
        for (i, p) in sl.slots.iter_mut().enumerate() {
            p.name = format!("{tag} {}", i + 1);
        }
    }
    s
}

#[test]
fn a_preset_trades_places_with_one_that_is_not_in_view() {
    let mut s = two_setlists();
    s.click("Home 3", PointerButton::Secondary);
    s.click("Swap with…", PointerButton::Primary);
    assert!(s.shows("Swap Slot 03 \"Home 3\" with…"));
    s.click("14  Home 14", PointerButton::Primary);
    assert!(s.tonex.swap_modal.is_none());
    assert_eq!((s.tonex.presets()[2].name.as_str(), s.tonex.presets()[13].name.as_str()), ("Home 14", "Home 3"));

    s.click("Home 5", PointerButton::Secondary);
    s.click("Swap with…", PointerButton::Primary);
    s.tonex.swap_modal.as_mut().unwrap().with.set_list = 1;
    s.click("09  Gig 9", PointerButton::Primary);
    assert_eq!(s.tonex.error, None);
    assert_eq!((s.tonex.setlists[0].slots[4].name.as_str(), s.tonex.setlists[1].slots[8].name.as_str()), ("Gig 9", "Home 5"));
}

#[test]
fn swap_with_is_greyed_out_while_a_pull_waits() {
    let mut s = two_setlists();
    s.tonex.silent_for(std::time::Duration::ZERO);
    s.tonex.apply(TonexIntent::PullSlotFromPedal(4));
    s.click("Home 3", PointerButton::Secondary);
    s.click("Swap with…", PointerButton::Primary);
    assert!(s.tonex.swap_modal.is_none());
}

#[test]
fn a_pedal_that_has_not_said_its_firmware_is_connected_and_not_old() {
    let mut s = Screen::new();
    s.tonex.demo_connected = true;
    assert!(s.tonex.firmware_unknown());
    assert!(!s.shows("not connected") && s.shows("connected"));
    assert!(!s.tonex.needs_other_firmware(), "no dot on the Firmware button");
    s.tonex.fw_ver = Some((1, 3, 60));
    assert!(s.shows("fw v1.3.60"));
    assert!(s.tonex.needs_other_firmware());
}
