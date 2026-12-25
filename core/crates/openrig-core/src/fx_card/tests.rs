//! Headless egui tests of the effect card: every model draws, and the controls edit the block
//! the way the catalogue and `ChainBlock::set_model` say.

use super::*;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
use openrig_fx::catalog::{TempoDiv, TEMPO_DIVS};
use openrig_fx::chain::AssetRef;
use openrig_fx::dsp::delay::MtapUnit;
use openrig_fx::dsp::twin::{TwinCfg, SPACINGS};

/// A headless egui context with a clock.
struct Harness {
    ctx: egui::Context,
    t: f64,
}

impl Harness {
    fn new() -> Self {
        Harness {
            ctx: egui::Context::default(),
            t: 1.0,
        }
    }

    /// One frame of `draw` in a big central panel (no scrolling needed for any card).
    fn frame(
        &mut self,
        dt: f64,
        events: Vec<Event>,
        mut draw: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        self.t += dt;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 3000.0))),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| draw(ui));
        })
    }

    /// One frame of the whole card.
    fn card(
        &mut self,
        dt: f64,
        events: Vec<Event>,
        block: &mut ChainBlock,
        cctx: &CardCtx,
        host: &mut dyn CardHost,
    ) -> (bool, Vec<CardAction>, egui::FullOutput) {
        let mut changed = false;
        let mut actions = Vec::new();
        let out = self.frame(dt, events, |ui| {
            let o = show(ui, block, cctx, host);
            changed = o.changed;
            actions = o.actions;
        });
        (changed, actions, out)
    }

    /// Clicks `pos` on the card (press frame, release frame); returns what both frames did.
    fn click_card(
        &mut self,
        pos: Pos2,
        block: &mut ChainBlock,
        cctx: &CardCtx,
        host: &mut dyn CardHost,
    ) -> (bool, Vec<CardAction>) {
        let (c1, mut a1, _) = self.card(
            0.05,
            vec![Event::PointerMoved(pos), press(pos, true)],
            block,
            cctx,
            host,
        );
        let (c2, a2, _) = self.card(0.05, vec![press(pos, false)], block, cctx, host);
        a1.extend(a2);
        (c1 || c2, a1)
    }
}

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// Where text `pred` matches was painted (the first match), from the frame's shapes.
fn find_text(out: &egui::FullOutput, pred: impl Fn(&str) -> bool) -> Option<Rect> {
    fn walk(s: &egui::Shape, pred: &dyn Fn(&str) -> bool) -> Option<Rect> {
        match s {
            egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, pred)),
            egui::Shape::Text(t) if pred(t.galley.text()) => Some(s.visual_bounding_rect()),
            _ => None,
        }
    }
    out.shapes.iter().find_map(|c| walk(&c.shape, &pred))
}

fn text_at(out: &egui::FullOutput, text: &str) -> Option<Pos2> {
    find_text(out, |t| t == text).map(|r| r.center())
}

fn all_families() -> Vec<Family> {
    catalog::families().iter().map(|f| f.family).collect()
}

/// A block of `m` at its defaults, with the files its loaders show.
fn block_of(m: &ModelSpec) -> ChainBlock {
    let mut b = ChainBlock::new(7, m.id, m.default_params());
    let asset = |role: &str| AssetRef {
        role: role.into(),
        name: format!("{role} file"),
        sha256: String::new(),
        path: format!("x/{role}.bin"),
    };
    if m.extras.ui.contains(&UiExtra::NamLoader) {
        b.assets.push(asset("nam"));
    }
    if m.extras.ui.contains(&UiExtra::IrLoader) {
        b.assets.push(asset("ir"));
        b.assets.push(asset("ir2"));
    }
    b
}

#[test]
fn every_model_of_every_family_draws_without_editing_anything() {
    let families = all_families();
    let recent = [
        PathBuf::from("x/recent one.nam"),
        PathBuf::from("x/recent two.wav"),
    ];
    let meters = CardMeters {
        comp_gain_db: Some(-4.5),
        comp_in_db: Some(-12.0),
        comp_out_db: Some(-16.0),
        gate_open: Some(true),
        frozen: true,
    };
    let mut models = 0;
    for m in catalog::models() {
        models += 1;
        let block = block_of(m);
        // Saved: a different knob and on / off state, so every unsaved marker draws.
        let mut saved = block.clone();
        saved.p[0] = saved.p[0].wrapping_add(9) % 128;
        saved.enabled = false;
        saved.lane = Lane::B;
        let favorites = [Favorite {
            name: "Mine".into(),
            block: block.clone(),
        }];
        let full = CardCtx {
            saved: Some(&saved),
            bpm: Some(120.0),
            selected: true,
            lanes: true,
            lock: Some(true),
            position: Some(2),
            meters,
            asset_status: Some("Loading…"),
            recent: &recent,
            favorites: &favorites,
            families: &families,
            tone3000: true,
            spectrum: None,
        };
        let other_family = ChainBlock::new(
            7,
            if m.family == Family::Delay {
                "reverb.hall"
            } else {
                "delay.tape"
            },
            [64; 4],
        );
        let foreign = CardCtx {
            saved: Some(&other_family),
            ..CardCtx::default()
        };
        for cctx in [full, CardCtx::default(), foreign] {
            let mut h = Harness::new();
            let mut b = block.clone();
            for _ in 0..3 {
                let (changed, actions, _) = h.card(1.0 / 60.0, vec![], &mut b, &cctx, &mut ());
                assert!(!changed, "{}: drawing must not edit the block", m.id);
                assert!(
                    actions.is_empty(),
                    "{}: drawing must not ask for anything: {actions:?}",
                    m.id
                );
            }
            assert_eq!(b, block, "{}: the block is untouched", m.id);
        }
    }
    assert!(
        models > 100,
        "the whole catalogue was drawn ({models} models)"
    );
}

#[test]
fn an_unknown_model_draws_a_note_and_a_way_to_replace_it() {
    for id in ["warp.drive", "delay.from_the_future"] {
        let mut h = Harness::new();
        let mut b = ChainBlock::new(3, id, [1, 2, 3, 4]);
        let (changed, actions, out) = h.card(0.1, vec![], &mut b, &CardCtx::default(), &mut ());
        assert!(!changed && actions.is_empty());
        assert!(
            find_text(&out, |t| t.starts_with("Unknown effect \"")).is_some(),
            "{id}: the note says what's wrong"
        );
        assert!(
            find_text(&out, |t| t.contains(id)).is_some(),
            "{id}: the note names the model"
        );
    }
}

/// Draws knob `pidx` of `block` alone (as the card does) and returns where it landed.
fn knob_frame(
    h: &mut Harness,
    dt: f64,
    events: Vec<Event>,
    block: &mut ChainBlock,
    host: &mut dyn CardHost,
    pidx: usize,
) -> (knob::RowRects, bool) {
    let cctx = CardCtx::default();
    let mut rects = None;
    let mut changed = false;
    h.frame(dt, events, |ui| {
        let mut card = Card::new(block, &cctx, host);
        rects = Some(knob::knob_row(&mut card, ui, pidx));
        changed = card.changed;
    });
    (rects.unwrap(), changed)
}

/// A host that stops knob 0 at 40.
struct Limit40;
impl CardHost for Limit40 {
    fn knob_limit(&self, _b: &ChainBlock, pidx: usize) -> Option<KnobLimit> {
        (pidx == 0).then(|| KnobLimit {
            max: 40,
            hover: "Delay memory is shared".into(),
            note: None,
        })
    }
}

/// Double-clicks knob 0's slider near its right end; returns the knob afterwards.
fn double_click_knob0(block: &mut ChainBlock, host: &mut dyn CardHost) -> bool {
    let mut h = Harness::new();
    let (r, _) = knob_frame(&mut h, 0.05, vec![], block, host, 0);
    let at = egui::pos2(r.slider.right() - 6.0, r.slider.center().y);
    let jitter = egui::pos2(at.x - 4.0, at.y + 1.0);
    let mut changed = false;
    changed |= knob_frame(
        &mut h,
        0.05,
        vec![Event::PointerMoved(at), press(at, true)],
        block,
        host,
        0,
    )
    .1;
    changed |= knob_frame(&mut h, 0.06, vec![press(at, false)], block, host, 0).1;
    changed |= knob_frame(
        &mut h,
        0.28,
        vec![Event::PointerMoved(jitter), press(jitter, true)],
        block,
        host,
        0,
    )
    .1;
    changed |= knob_frame(&mut h, 0.05, vec![press(jitter, false)], block, host, 0).1;
    changed
}

#[test]
fn double_click_resets_a_knob_to_its_models_default() {
    let tape = catalog::model("delay.tape").unwrap();
    let mut b = ChainBlock::new(1, tape.id, tape.default_params());
    b.p[0] = 5;
    assert!(double_click_knob0(&mut b, &mut ()), "the reset is an edit");
    assert_eq!(
        b.p[0], tape.params[0].default,
        "back to Tape's own default, not the middle"
    );

    // A knob that stops short resets to its default only as far as the stop.
    let mut b = ChainBlock::new(1, tape.id, tape.default_params());
    b.p[0] = 5;
    double_click_knob0(&mut b, &mut Limit40);
    assert_eq!(b.p[0], tape.params[0].default.min(40));
}

#[test]
fn typed_entry_maps_through_the_readout_and_frees_the_tempo() {
    let tape = catalog::model("delay.tape").unwrap();
    let time = &tape.params[0];
    let mut b = ChainBlock::new(1, tape.id, tape.default_params());
    b.p[0] = 0;
    b.sync = Some("1/4".into());
    let want = time
        .parse("450 ms")
        .expect("Tape's Time takes milliseconds");
    assert_ne!(want, 0);

    let mut h = Harness::new();
    let (r, _) = knob_frame(&mut h, 0.05, vec![], &mut b, &mut (), 0);
    let at = r.readout.center();
    knob_frame(
        &mut h,
        0.05,
        vec![Event::PointerMoved(at), press(at, true)],
        &mut b,
        &mut (),
        0,
    );
    knob_frame(&mut h, 0.05, vec![press(at, false)], &mut b, &mut (), 0);
    knob_frame(&mut h, 0.05, vec![], &mut b, &mut (), 0); // the text field takes focus
    knob_frame(
        &mut h,
        0.05,
        vec![
            key(Key::A, Modifiers::COMMAND),
            Event::Text("450 ms".into()),
        ],
        &mut b,
        &mut (),
        0,
    );
    let mut changed = knob_frame(
        &mut h,
        0.05,
        vec![key(Key::Enter, Modifiers::NONE)],
        &mut b,
        &mut (),
        0,
    )
    .1;
    changed |= knob_frame(&mut h, 0.05, vec![], &mut b, &mut (), 0).1;
    assert!(changed);
    assert_eq!(
        b.p[0], want,
        "the typed value maps through the catalogue's readout"
    );
    assert_eq!(b.sync, None, "typing a time goes back to Free");
}

#[test]
fn the_sync_row_writes_sync_and_moves_the_knob() {
    let tape = catalog::model("delay.tape").unwrap();
    let i = tape.tempo_param().unwrap();
    let mut b = ChainBlock::new(1, tape.id, tape.default_params());
    let cctx = CardCtx {
        bpm: Some(120.0),
        ..CardCtx::default()
    };
    let mut h = Harness::new();
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    assert!(find_text(&out, |t| t == "Tempo Sync (120 BPM):").is_some());
    let quarter = text_at(&out, "1/4").expect("1/4 chip");
    let (changed, actions) = h.click_card(quarter, &mut b, &cctx, &mut ());
    assert!(changed && actions.is_empty());
    assert_eq!(b.sync.as_deref(), Some("1/4"));
    let div = TempoDiv::by_id("1/4").unwrap();
    assert_eq!(
        Some(b.p[i]),
        tape.params[i].synced_value(div, 120.0),
        "the knob shows the note's time"
    );

    // Free keeps the knob where the note put it.
    let p = b.p;
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    let (changed, _) = h.click_card(text_at(&out, "Free").unwrap(), &mut b, &cctx, &mut ());
    assert!(changed);
    assert_eq!(b.sync, None);
    assert_eq!(b.p, p);

    // No tempo, no row.
    let (_, _, out) = h.card(0.05, vec![], &mut b, &CardCtx::default(), &mut ());
    assert!(find_text(&out, |t| t.starts_with("Tempo Sync")).is_none());
}

#[test]
fn note_values_a_knob_cannot_reach_are_left_out() {
    let slap = catalog::model("delay.slapback").unwrap(); // 35..150 ms
    let i = slap.tempo_param().unwrap();
    let range = slap.params[i].range();
    let div = |id| TempoDiv::by_id(id).unwrap();
    assert!(
        sync::reachable(slap, i, range, div("1/16"), 120.0),
        "125 ms fits"
    );
    assert!(
        !sync::reachable(slap, i, range, div("1/8"), 120.0),
        "250 ms doesn't"
    );

    let mut b = ChainBlock::new(1, slap.id, slap.default_params());
    let cctx = CardCtx {
        bpm: Some(120.0),
        ..CardCtx::default()
    };
    let (_, _, out) = Harness::new().card(0.05, vec![], &mut b, &cctx, &mut ());
    for chip in sync::MAIN {
        assert!(
            text_at(&out, chip).is_none(),
            "{chip} is out of Slapback's reach at 120 BPM"
        );
    }
    assert!(
        text_at(&out, "More ▾").is_some(),
        "the short notes are under More"
    );

    // A rate knob syncs by Hz.
    let rate = catalog::models()
        .find(|m| {
            m.tempo_param()
                .is_some_and(|i| m.params[i].tempo == Some(catalog::TempoSync::Rate))
        })
        .expect("a model with a synced rate");
    let ri = rate.tempo_param().unwrap();
    let mut b = ChainBlock::new(1, rate.id, rate.default_params());
    let reach = TEMPO_DIVS
        .iter()
        .find(|d| sync::reachable(rate, ri, rate.params[ri].range(), d, 120.0))
        .expect("some note fits a rate knob");
    assert!(sync::set_sync(&mut b, rate, Some(reach), 120.0));
    assert_eq!(b.sync.as_deref(), Some(reach.id));
    assert_eq!(Some(b.p[ri]), rate.params[ri].synced_value(reach, 120.0));
    assert!(
        !sync::set_sync(&mut b, rate, Some(reach), 120.0),
        "the same note again changes nothing"
    );
}

#[test]
fn picking_a_model_follows_set_model() {
    let digital = catalog::model("delay.digital").unwrap();
    let mut b = ChainBlock::new(4, "delay.tape", [10, 20, 30, 40]);
    b.sync = Some("1/8".into());
    b.lane = Lane::A;
    let cctx = CardCtx::default();
    let mut h = Harness::new();
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    let chip = text_at(&out, digital.name).expect("Delay picks models with chips");
    let (changed, _) = h.click_card(chip, &mut b, &cctx, &mut ());
    assert!(changed);
    assert_eq!(b.model, digital.id);
    assert_eq!(b.p, [10, 20, 30, 40], "within a family the knobs stay");
    assert_eq!(b.sync.as_deref(), Some("1/8"), "and so do its settings");

    // Another type: its default model at its defaults, the old settings gone, uid and lane kept.
    let mut host = ();
    let mut card = Card::new(&mut b, &cctx, &mut host);
    card.pick_family(Family::Reverb);
    assert!(card.changed);
    let reverb = catalog::family(Family::Reverb).default_model();
    assert_eq!(
        card.spec.map(|m| m.id),
        Some(reverb.id),
        "the card draws the new model for the rest of the frame"
    );
    assert_eq!(b.model, reverb.id);
    assert_eq!(b.p, reverb.default_params());
    assert_eq!((b.sync.clone(), b.uid, b.lane), (None, 4, Lane::A));
}

#[test]
fn a_multi_band_eq_brings_its_bands_and_the_card_plays_them_as_they_are() {
    let mut b = ChainBlock::new(2, "eq.tilt", [64; 4]);
    let cctx = CardCtx::default();
    let mut host = ();
    let param3 = catalog::model("eq.param3").unwrap();
    Card::new(&mut b, &cctx, &mut host).pick_model(param3);
    assert!(
        b.eq.is_some(),
        "the panel's starting bands are in the block, so the card equals the engine"
    );
    let seeded = b.clone();
    let mut h = Harness::new();
    for _ in 0..3 {
        let (changed, _, _) = h.card(1.0 / 60.0, vec![], &mut b, &cctx, &mut ());
        assert!(!changed);
    }
    assert_eq!(b, seeded);
}

#[test]
fn presets_and_favourites_apply_like_paste() {
    let cctx = CardCtx::default();
    let mut host = ();

    let digital = catalog::model("delay.digital").unwrap();
    let (name, p) = (digital.presets[0].name, digital.presets[0].p);
    let mut b = ChainBlock::new(5, "delay.tape", [1, 2, 3, 4]);
    b.sync = Some("1/4".into());
    let mut card = Card::new(&mut b, &cctx, &mut host);
    card.apply_preset(digital, p);
    assert!(card.changed, "{name}");
    assert_eq!(
        (b.model.as_str(), b.p, b.sync.clone()),
        (digital.id, p, None),
        "a preset is a model and its knobs, sync Free"
    );

    let mut fav = ChainBlock::new(99, "reverb.plate", [9, 8, 7, 6]);
    fav.lane = Lane::Post;
    fav.enabled = false;
    let fav = Favorite {
        name: "Big plate".into(),
        block: fav,
    };
    let mut b = ChainBlock::new(5, "delay.tape", [1, 2, 3, 4]);
    b.lane = Lane::A;
    let mut card = Card::new(&mut b, &cctx, &mut host);
    card.apply_favorite(&fav);
    assert!(card.changed);
    assert_eq!(card.family, Some(Family::Reverb));
    assert_eq!((b.model.as_str(), b.p), ("reverb.plate", [9, 8, 7, 6]));
    assert_eq!(
        (b.uid, b.lane, b.enabled),
        (5, Lane::A, true),
        "the block keeps its place and on / off"
    );
}

#[test]
fn header_buttons_edit_the_block_or_ask_the_host() {
    let nam = catalog::models()
        .find(|m| m.extras.ui.contains(&UiExtra::NamLoader))
        .unwrap();
    let mut b = ChainBlock::new(6, nam.id, nam.default_params());
    let cctx = CardCtx {
        lanes: true,
        lock: Some(false),
        tone3000: true,
        ..CardCtx::default()
    };
    let mut h = Harness::new();
    let click = |h: &mut Harness, b: &mut ChainBlock, text: &str| {
        let (_, _, out) = h.card(0.05, vec![], b, &cctx, &mut ());
        let at = text_at(&out, text).unwrap_or_else(|| panic!("{text} is on the card"));
        h.click_card(at, b, &cctx, &mut ())
    };
    assert_eq!(click(&mut h, &mut b, "ON"), (true, vec![]));
    assert!(!b.enabled);
    assert_eq!(
        click(&mut h, &mut b, "Lock"),
        (false, vec![CardAction::ToggleLock])
    );
    assert_eq!(
        click(&mut h, &mut b, "B"),
        (false, vec![CardAction::MoveToLane(Lane::B)]),
        "the host moves blocks between lanes"
    );
    assert_eq!(
        click(&mut h, &mut b, "Load .nam / .namb…"),
        (false, vec![CardAction::LoadAsset(AssetKind::Nam)])
    );
}

#[test]
fn the_unsaved_list_names_what_the_card_shows() {
    let tape = catalog::model("delay.tape").unwrap();
    let saved = ChainBlock::new(1, tape.id, tape.default_params());
    let mut b = saved.clone();
    assert!(changes::list(&b, &saved, Some(tape), true).is_empty());
    b.p[0] ^= 1;
    b.enabled = false;
    b.sync = Some("1/4".into());
    b.lane = Lane::B;
    let got = changes::list(&b, &saved, Some(tape), true);
    assert_eq!(
        got,
        vec![
            "On/Off".to_string(),
            tape.params[0].label.into(),
            "Path".into(),
            "Tempo Sync".into()
        ]
    );
    assert!(
        !changes::list(&b, &saved, Some(tape), false).contains(&"Path".to_string()),
        "no split, no Path"
    );

    let other = ChainBlock::new(1, "reverb.hall", [0; 4]);
    assert_eq!(
        changes::list(&b, &other, Some(tape), false),
        vec!["Type".to_string(), "On/Off".into()],
        "another type says only that"
    );
}

#[test]
fn the_twin_echos_settings_edit_the_block_and_show_as_unsaved() {
    let twin = catalog::model("delay.twin").unwrap();
    let saved = ChainBlock::new(1, twin.id, twin.default_params());
    let mut b = saved.clone();
    let cctx = CardCtx {
        saved: Some(&saved),
        ..CardCtx::default()
    };
    let mut h = Harness::new();
    let (_, _, out) = h.card(0.1, vec![], &mut b, &cctx, &mut ());
    for text in ["Mod Rate", "0.50 Hz", "Saturation", "30%", "Spacing:"] {
        assert!(text_at(&out, text).is_some(), "{text}");
    }
    for (i, (name, _)) in SPACINGS.iter().enumerate().rev() {
        let at = text_at(&out, name).expect(name);
        let (changed, _) = h.click_card(at, &mut b, &cctx, &mut ());
        assert!(changed, "{name}");
        assert_eq!(b.twin.unwrap().spacing, i as u8, "{name}");
    }

    // The far left of a slider is its lowest setting, not the 0 that plays the default
    let (_, _, out) = h.card(0.1, vec![], &mut b, &cctx, &mut ());
    for label in ["Mod Rate", "Saturation"] {
        let y = text_at(&out, label).unwrap().y;
        for x in 0..40 {
            let at = egui::pos2(LABEL_W + 10.0 + x as f32, y);
            h.click_card(at, &mut b, &cctx, &mut ());
        }
        let (first, _, _) = h.card(0.1, vec![], &mut b, &cctx, &mut ());
        assert!(!first, "{label}: drawing it again edits nothing");
    }
    let t = b.twin.unwrap();
    assert!(t.rate >= 1 && t.rate < 45 && t.sat >= 1 && t.sat < 39, "{t:?}");

    b.twin = Some(TwinCfg {
        rate: 45,
        sat: 39,
        spacing: 0,
    });
    assert!(
        changes::list(&b, &saved, Some(twin), true).is_empty(),
        "the defaults spelled out are the defaults"
    );
    b.twin = Some(TwinCfg {
        rate: 1,
        sat: 2,
        spacing: 3,
    });
    assert_eq!(
        changes::list(&b, &saved, Some(twin), true),
        ["Mod Rate", "Saturation", "Spacing"]
    );
}

#[test]
fn drop_tune_steps_one_readout_at_a_time() {
    let drop = catalog::model("pitch.drop").unwrap();
    let p = &drop.params[0];
    let v = p.default;
    let down = extras::step(p, v, 1);
    let up = extras::step(p, down, -1);
    assert_ne!(p.format(down), p.format(v));
    assert_eq!(
        p.format(up),
        p.format(v),
        "down then up is where it started"
    );
    assert_eq!(extras::step(p, 0, -1), 0, "nothing past the end");
}

#[test]
fn dragging_a_tap_makes_the_taps_the_blocks_own_without_moving_the_others() {
    let four = catalog::model("delay.four_tap").unwrap();
    let mut b = ChainBlock::new(8, four.id, four.default_params());
    let saved = b.clone();
    let cctx = CardCtx {
        saved: Some(&saved),
        ..CardCtx::default()
    };
    let mut h = Harness::new();
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    assert!(text_at(&out, "Original · drag a tap to make it yours").is_some());
    let head = text_at(&out, "4").expect("tap 4 on the timeline");
    let mv = |dx: f32| Event::PointerMoved(egui::pos2(head.x - dx, head.y));
    h.card(
        0.05,
        vec![Event::PointerMoved(head), press(head, true)],
        &mut b,
        &cctx,
        &mut (),
    );
    for dx in [8.0, 20.0, 40.0] {
        h.card(0.05, vec![mv(dx)], &mut b, &cctx, &mut ());
    }
    let (changed, _, _) = h.card(
        0.05,
        vec![press(egui::pos2(head.x - 40.0, head.y), false)],
        &mut b,
        &cctx,
        &mut (),
    );
    assert!(changed || b.mtap.is_some());
    let unit = b.mtap.expect("the first edit gives the block its own taps");
    let orig = MtapUnit::legacy();
    let t_ms = mtap::time_ms(&Card::new(&mut b.clone(), &cctx, &mut ()));
    for i in 0..3 {
        assert!(
            (unit.tap_ms(i, t_ms) - orig.tap_ms(i, t_ms)).abs() < 1.0,
            "tap {} stays where it played",
            i + 1
        );
        assert_eq!(unit.taps[i].lvl_cc, orig.taps[i].lvl_cc);
    }
    assert!(
        unit.tap_ms(3, t_ms) < orig.tap_ms(3, t_ms) - 10.0,
        "tap 4 moved earlier"
    );
    assert!(changes::list(&b, &saved, Some(four), false).contains(&"Taps".to_string()));

    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    let (changed, _) = h.click_card(
        text_at(&out, "Original taps").unwrap(),
        &mut b,
        &cctx,
        &mut (),
    );
    assert!(changed);
    assert_eq!(b.mtap, None, "back to the original taps");
}

#[test]
fn a_momentary_trigger_sends_press_and_release_a_latch_only_presses() {
    let held = catalog::models()
        .find(|m| {
            m.extras
                .ui
                .contains(&UiExtra::FreezeTrigger { momentary: true })
        })
        .unwrap();
    let mut b = ChainBlock::new(9, held.id, held.default_params());
    let cctx = CardCtx::default();
    let mut h = Harness::new();
    let words = extras::trigger_words(Some(held.family));
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    let at = text_at(&out, words.hold).unwrap();
    let (_, a, out) = h.card(
        0.05,
        vec![Event::PointerMoved(at), press(at, true)],
        &mut b,
        &cctx,
        &mut (),
    );
    assert_eq!(a, vec![CardAction::FreezeTrigger(true)]);
    let (_, a, out2) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    assert!(a.is_empty(), "held: nothing new");
    assert!(
        text_at(&out, words.holding).is_some() || text_at(&out2, words.holding).is_some(),
        "the button says it is held"
    );
    let (_, a, _) = h.card(0.05, vec![press(at, false)], &mut b, &cctx, &mut ());
    assert_eq!(a, vec![CardAction::FreezeTrigger(false)]);

    let latch = catalog::models()
        .find(|m| {
            m.extras
                .ui
                .contains(&UiExtra::FreezeTrigger { momentary: false })
        })
        .unwrap();
    let mut b = ChainBlock::new(9, latch.id, latch.default_params());
    let (_, _, out) = h.card(0.05, vec![], &mut b, &cctx, &mut ());
    let at = text_at(&out, extras::trigger_words(Some(latch.family)).latch).unwrap();
    assert_eq!(
        h.click_card(at, &mut b, &cctx, &mut ()).1,
        vec![CardAction::FreezeTrigger(true)]
    );

    // A family without its own words (one added later) gets neutral ones, not Freeze's.
    assert_eq!(extras::trigger_words(Some(Family::Delay)).hold, "Hold");
}
