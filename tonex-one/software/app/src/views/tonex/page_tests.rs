//! The rig page as a whole, clicked the way a player does.

use super::*;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
use openrig_core::rig::InspectorFilter;
use pod_midi::map::{Control, MidiMap};
use pod_midi::router::Router;
use pod_midi::tonex::{TonexSplitCfg, FX_NUM_BLOCKS};
use pod_midi::tonex_extras::{self, EXTRA_INTERVAL, OUTPUT_LEVEL};

/// The page in a desktop window.
struct Screen {
    ctx: egui::Context,
    tonex: TonexManager,
    midi: Option<Router>,
    time: f64,
}

const SIZE: Vec2 = vec2(1600.0, 1000.0);

impl Screen {
    fn new() -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut tonex = TonexManager::new(ctx.clone());
        tonex.empty_blocks = [false; FX_NUM_BLOCKS];
        Self { ctx, tonex, midi: None, time: 0.0 }
    }

    /// Draws the page and does what it asks for, as the app does.
    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += 0.02;
        let (tonex, midi, mut out) = (&mut self.tonex, self.midi.as_ref(), Vec::new());
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)), time: Some(self.time), events, ..Default::default() };
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show_workspace(ui, ctx, Layout::classify(SIZE, false), WorkspacePane::All, tonex, midi, &mut out);
            });
        });
        for intent in out {
            if let Intent::Tonex(t) = intent {
                self.tonex.apply(t);
            }
        }
        full
    }

    fn click(&mut self, pos: Pos2) {
        self.press(PointerButton::Primary, pos);
    }

    fn press(&mut self, button: PointerButton, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        self.time += 1.0; // long enough after the last one not to be a double-click
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }

    /// Where a text that starts with `text` stands on the page, if it does.
    fn find(&mut self, text: &str) -> Option<Rect> {
        self.frame(vec![]);
        self.frame(vec![]).shapes.into_iter().find_map(|s| match s.shape {
            Shape::Text(t) if t.galley.text().trim().starts_with(text) => Some(t.visual_bounding_rect()),
            _ => None,
        })
    }

    fn click_text(&mut self, text: &str) {
        let at = self.find(text).unwrap_or_else(|| panic!("no {text:?} on the page"));
        self.click(at.center());
    }

    /// Clicks the `text` on the same line as `name` (the tempo row has a "1/2" too).
    fn click_beside(&mut self, name: &str, text: &str) {
        let texts = self.texts();
        let line = texts.iter().find(|t| t.0 == name).unwrap_or_else(|| panic!("no {name:?} on the page")).1.center().y;
        let at = texts.iter().find(|t| t.0 == text && (t.1.center().y - line).abs() < 8.0);
        self.click(at.unwrap_or_else(|| panic!("no {text:?} beside {name:?}")).1.center());
    }

    /// Every text on the page and where it stands.
    fn texts(&mut self) -> Vec<(String, Rect)> {
        self.frame(vec![]);
        let shapes = self.frame(vec![]).shapes;
        shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                Shape::Text(t) => Some((t.galley.text().trim().to_string(), t.visual_bounding_rect())),
                _ => None,
            })
            .collect()
    }

    /// The selected card in the list under the signal flow, and the part of the list on screen, once
    /// the list has glided to its place. None when that card is out of view.
    fn selected_card(&mut self) -> Option<(Rect, Rect)> {
        for _ in 0..60 {
            self.frame(vec![]);
        }
        self.frame(vec![]).shapes.into_iter().find_map(|s| match s.shape {
            Shape::Rect(r) if r.stroke.width == 1.5 && r.rect.width() > SIZE.x / 2.0 => Some((r.rect, s.clip_rect)),
            _ => None,
        })
    }

    /// The middle of every tile in the signal flow above `list`.
    fn tiles(&mut self, list: Rect) -> Vec<Pos2> {
        let view = flow_view(&self.tonex, 0.0, 0.0, true, true);
        let is_tile = |t: &str| view.blocks.iter().any(|b| b.category == t) || ["INPUT", "SPLIT", "MERGE", "OUTPUT"].iter().any(|io| t.starts_with(io));
        self.frame(vec![]);
        let texts = self.frame(vec![]).shapes.into_iter().filter_map(|s| match s.shape {
            Shape::Text(t) if is_tile(t.galley.text().trim()) => Some(t.visual_bounding_rect()),
            _ => None,
        });
        texts.filter(|r| r.bottom() < list.top()).map(|r| r.center()).collect()
    }
}

/// On the POD page a click lit the tile, but the list went to the block picked before (2026-12-23).
#[test]
fn one_click_on_a_tile_brings_its_card_into_view() {
    let mut s = Screen::new();
    for filter in [InspectorFilter::All, InspectorFilter::ActiveOnly, InspectorFilter::SelectedOnly] {
        for split in [false, true] {
            s.tonex.split.enabled = split;
            s.tonex.inspector_filter = filter;
            s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Input));
            let list = s.selected_card().expect("the input's card").1;
            let tiles = s.tiles(list);
            let mut picked = Vec::new();
            // To and fro, so the next card is far from the last one.
            for i in 0..tiles.len() {
                let tile = if i % 2 == 0 { tiles[i / 2] } else { tiles[tiles.len() - 1 - i / 2] };
                let before = s.tonex.selected_node;
                s.click(tile);
                let node = s.tonex.selected_node;
                picked.push(node);
                let what = format!("{filter:?}, split {split}: {before:?} -> {node:?}");
                let (card, list) = s.selected_card().unwrap_or_else(|| panic!("{what}: not on screen"));
                let whole = card.top() >= list.top() - 1.0 && card.bottom() <= list.bottom() + 1.0;
                let at_the_top = (card.top() - list.top()).abs() < 12.0;
                assert!(whole || at_the_top, "{what}: card {card:?} in {list:?}");
            }
            picked.sort_by_key(|n| format!("{n:?}"));
            picked.dedup();
            assert!(picked.len() >= FX_NUM_BLOCKS + 2, "{filter:?}, split {split}: only {picked:?}");
        }
    }
}

/// Split A/B off and on again leaves both paths as they were, also after another preset.
#[test]
fn a_split_switched_off_and_on_keeps_both_paths() {
    let mut s = Screen::new();
    let button = |s: &mut Screen| {
        s.frame(vec![]);
        let shapes = s.frame(vec![]).shapes;
        let at = shapes.into_iter().find_map(|c| match c.shape {
            Shape::Text(t) if t.galley.text().starts_with("Split A/B") => Some(t.visual_bounding_rect().center()),
            _ => None,
        });
        s.click(at.expect("the Split A/B button"));
    };
    button(&mut s);
    assert!(s.tonex.split.enabled);
    s.tonex.apply(TonexIntent::SetSplitCfg(TonexSplitCfg { level_b: 70, pan_a: 10, pan_b: 117, ..s.tonex.split }));
    s.tonex.block_lane[FX_CAB2] = 2;
    let (split, lanes) = (s.tonex.split, s.tonex.block_lane);
    button(&mut s);
    assert!(!s.tonex.split.enabled);
    s.tonex.apply(TonexIntent::SaveSlot(s.tonex.active_slot));
    s.tonex.apply(TonexIntent::SelectSlot(4));
    s.tonex.apply(TonexIntent::SelectSlot(0));
    button(&mut s);
    assert_eq!((s.tonex.split, s.tonex.block_lane), (split, lanes));
}

/// Cycle through the bank you're in, then through its first four slots, then through a list again.
#[test]
fn the_cycle_drawer_picks_how_many_slots_of_the_bank() {
    let mut s = Screen::new();
    s.tonex.show_hardware_drawer = true;
    s.tonex.stomp_mode = 2;
    s.tonex.fs_opts_supported = true;
    let limit = |s: &Screen| s.tonex.fs_opts_cfg.bank_cycle_limit();
    assert_eq!(limit(&s), None);
    assert!(s.find("Slots:").is_none(), "a list has its own number of steps");

    s.click_text("The bank I'm in");
    assert_eq!(limit(&s), Some(15));
    s.click_text("All 15 slots");
    s.click_text("First 4 slots");
    assert_eq!(limit(&s), Some(4));
    assert!(s.find("The footswitch steps through the filled presets of the first 4 slots").is_some());
    s.click_text("The bank I'm in"); // on already: keeps the four
    assert_eq!(limit(&s), Some(4));

    s.click_text("My list");
    assert_eq!(limit(&s), None);
}

/// The Twin Echo from its chip to its last setting, on the Delay's own slot.
#[test]
fn the_twin_echo_is_chosen_and_set_on_the_delay_card() {
    use pod_midi::tonex::FX_MODEL_TWIN_ECHO;
    let mut s = Screen::new();
    s.tonex.inspector_filter = InspectorFilter::SelectedOnly;
    s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Block(FX_DELAY)));
    let rows = ["Mod Depth", "Mod Rate", "Saturation", "Spacing"];
    assert!(rows.iter().all(|r| s.find(r).is_none()), "another Delay has none of them");
    s.click_text("Twin Echo");
    assert_eq!(s.tonex.fx[FX_DELAY].model, FX_MODEL_TWIN_ECHO);
    for r in rows {
        assert!(s.find(r).is_some(), "no {r} on the card");
    }
    // never set: the defaults show, and nothing is stored
    assert!(s.find("0.50 Hz").is_some() && s.find("30%").is_some(), "{:?}", s.texts());
    assert_eq!(s.tonex.v16_extras.fx_ext_p[FX_DELAY], [0; 4]);
    for (i, &(name, _)) in openrig_fx::dsp::twin::SPACINGS.iter().enumerate().rev() {
        s.click_beside("Spacing", name);
        assert_eq!(s.tonex.v16_extras.fx_ext_p[FX_DELAY], [0, 0, 0, i as u8], "{name}");
    }
    s.click_text("Reverse");
    assert_eq!(s.tonex.fx[FX_DELAY].model, pod_midi::tonex::DELAY_REVERSE);
}

/// A damaged file can bring a Spacing past the last: the pedal plays the first, and that chip is lit.
#[test]
fn a_spacing_past_the_last_lights_the_first() {
    let mut s = Screen::new();
    s.tonex.inspector_filter = InspectorFilter::SelectedOnly;
    s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Block(FX_DELAY)));
    s.tonex.fx[FX_DELAY].model = pod_midi::tonex::FX_MODEL_TWIN_ECHO;
    let row = |s: &mut Screen| {
        let line = s.find("Spacing").expect("the Spacing row").center().y;
        let shapes = s.frame(vec![]).shapes;
        shapes.into_iter().filter(|c| (c.shape.visual_bounding_rect().center().y - line).abs() < 12.0).map(|c| format!("{:?}", c.shape)).collect::<Vec<_>>()
    };
    let first = row(&mut s);
    s.tonex.v16_extras.fx_ext_p[FX_DELAY][3] = 2;
    assert_ne!(row(&mut s), first, "another chip is lit");
    s.tonex.v16_extras.fx_ext_p[FX_DELAY][3] = 90;
    assert_eq!(row(&mut s), first);
}

/// Every Delay type has a name of its own on its tile, and its knobs have the names its card gives them,
/// also before that card was ever shown.
#[test]
fn every_delay_type_has_its_own_tile_name_and_its_cards_knob_names() {
    let mut s = Screen::new();
    s.tonex.fw_ver = Some(pod_midi::tonex::TWIN_ECHO_FW);
    s.tonex.inspector_filter = InspectorFilter::SelectedOnly;
    s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Block(FX_DELAY)));
    let mut names = std::collections::BTreeSet::new();
    for sub in 0..pod_midi::tonex_models::DELAY_MODELS.len() as u8 {
        s.tonex.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_DELAY, sub);
        let name = block_subtitle(&s.tonex, FX_DELAY);
        assert!(names.insert(name.clone()), "{name} twice");
        s.frame(vec![]);
        s.frame(vec![]);
        let on_the_card: [_; 4] = std::array::from_fn(|i| knob_menu::setting_name(&s.ctx, FX_DELAY, i).expect("shown"));
        assert_eq!(on_the_card.each_ref().map(|n| n.split(" (").next().unwrap()), knob_menu::default_param_labels_for(FX_DELAY, sub), "{name}");
    }
    assert!(names.contains("Twin Echo"));
}

/// A pedal whose firmware has no Twin Echo isn't offered one; a preset that brings it says what to do.
#[test]
fn older_firmware_is_not_offered_the_twin_echo() {
    use pod_midi::tonex::{FX_MODEL_TWIN_ECHO, TWIN_ECHO_FW};
    const NOTE: &str = "The pedal's firmware plays this as a Gate";
    let mut s = Screen::new();
    s.tonex.inspector_filter = InspectorFilter::SelectedOnly;
    s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Block(FX_DELAY)));
    s.tonex.fw_ver = Some((1, 4, 15));
    assert!(s.find("Reverse").is_some() && s.find("Twin Echo").is_none() && s.find(NOTE).is_none());
    s.tonex.fx[FX_DELAY].model = FX_MODEL_TWIN_ECHO;
    assert!(s.find(NOTE).is_some());
    s.click_beside("Spacing", "1/2");
    assert_eq!(s.tonex.v16_extras.fx_ext_p[FX_DELAY], [0; 4], "its settings wait for the firmware");
    s.tonex.fw_ver = Some(TWIN_ECHO_FW);
    assert!(s.find(NOTE).is_none() && s.find("Mod Rate").is_some());
}

/// Every setting on an effect's card besides its knobs can be mapped (#158): with a controller on each
/// possible one, a type's card shows exactly the mappings it has settings for, each beside its own name, and
/// a right-click on the name opens the menu.
#[test]
fn every_extra_setting_has_its_midi_mapping_on_its_card() {
    let mut s = Screen::new();
    s.tonex.inspector_filter = InspectorFilter::SelectedOnly;
    let block = FX_DRIVE;
    let mut map = MidiMap::default();
    for idx in 0..=EXTRA_INTERVAL {
        map.assign(Control::Cc { channel: 0, cc: 100 + idx }, Target::TonexFxExtra { block, idx });
    }
    s.midi = Some(Router::new(map));
    s.tonex.apply(TonexIntent::SelectNode(TonexSelection::Block(block)));
    let (mut seen, mut with_level) = (0, Vec::new());
    for &(cat, sub, id) in pod_midi::tonex_models::CATALOG_IDS.iter().filter(|e| e.0 <= 15) {
        s.tonex.fx[block].model = pod_midi::tonex::fx_type_byte(cat, sub);
        let texts = s.texts();
        let badge = |idx: u8| texts.iter().find(|t| t.0 == format!("CC {}", 100 + idx)).map(|t| t.1);
        for idx in 0..=EXTRA_INTERVAL {
            let setting = tonex_extras::of_type(cat, sub).chain([&OUTPUT_LEVEL]).find(|e| e.idx == idx);
            let at = badge(idx);
            let Some(e) = setting else {
                assert_eq!(at, None, "{id}: the card has a setting {idx} that a controller can't reach");
                continue;
            };
            let Some(at) = at else {
                assert_eq!(e.idx, OUTPUT_LEVEL.idx, "{id}: {} can't be mapped on its card", e.name);
                continue;
            };
            let beside = |t: &&(String, Rect)| t.0 == e.name && (t.1.center().y - at.center().y).abs() < 8.0;
            let name = texts.iter().find(beside).unwrap_or_else(|| panic!("{id}: no {} beside its CC", e.name)).1;
            s.press(PointerButton::Secondary, name.center());
            assert!(s.find("Forget MIDI").is_some(), "{id}: no menu on {}", e.name);
            s.frame(vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
            if e.idx == OUTPUT_LEVEL.idx {
                with_level.push((cat, sub));
            } else {
                seen += 1;
            }
        }
    }
    assert!(seen > 50, "{seen}");
    // the effects without a level of their own
    for cat in [pod_midi::tonex::FXCAT_DELAY, pod_midi::tonex::FXCAT_REVERB, pod_midi::tonex::FXCAT_PITCH, pod_midi::tonex::FXCAT_FILTER, pod_midi::tonex::FXCAT_MOD, pod_midi::tonex::FXCAT_EQ] {
        let types: Vec<_> = pod_midi::tonex_models::CATALOG_IDS.iter().filter(|e| e.0 == cat).map(|e| (e.0, e.1)).collect();
        assert!(!types.is_empty() && types.iter().all(|t| with_level.contains(t)), "category {cat}: {with_level:?}");
    }
}
