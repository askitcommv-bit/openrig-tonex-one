//! The effect inspector card every OpenRig app draws for one block of an effect chain, driven
//! entirely by the `openrig_fx` catalogue: names, knobs, readouts, typed entry, defaults,
//! presets, extras and tempo sync all come from [`catalog::ModelSpec`], so a new family or model
//! shows up here with no card code.
//!
//! The card edits the block it is given directly (knobs, on / off, model and type, presets,
//! favourites, sync, wet cuts, EQ bands and cuts, cab mics, 4-tap taps) and says so in
//! [`CardOutput::changed`]; the host compares it with its own copy and applies the edit through
//! its session (undo, drafts, engine). Anything that needs files, the whole chain or app state is
//! a [`CardAction`] instead. Key / MIDI mapping, app-specific controls and limits come from the
//! [`CardHost`].
//!
//! Layout:
//! - header: colour bar, ON / Bypassed, gate light, Lock, effect type (or overline + title),
//!   unsaved `*`, Presets ▾, NAM / IR loaders with Recent ▾ and TONE3000, Path switcher;
//! - body: model picker, blurb, loaded file, the family's extras, tempo sync, the knobs (label
//!   column, slider, typable readout, mapping badges), then the extras that follow the knobs.

mod cab;
mod changes;
mod eq;
mod extras;
mod knob;
mod mtap;
mod picker;
mod style;
mod sync;
#[cfg(test)]
mod tests;

pub use style::{style, title, FamilyStyle};

use crate::rig::{self, card_frame, unsaved};
use crate::theme;
use eframe::egui::{self, vec2, CornerRadius, RichText, Sense};
use openrig_fx::bundle::Favorite;
use openrig_fx::catalog::{self, Family, ModelSpec, UiExtra};
use openrig_fx::chain::{ChainBlock, Lane};
use std::path::PathBuf;

/// Width of the label column of every setting row (matches the rest of the rig screen).
pub(crate) const LABEL_W: f32 = 128.0;
/// Least width of a setting's typable readout.
pub(crate) const READOUT_W: f32 = 64.0;

/// What the card needs to know besides the block.
#[derive(Clone, Copy, Debug, Default)]
pub struct CardCtx<'a> {
    /// The block as saved, for unsaved markers and saved ticks (`None` = nothing to compare).
    pub saved: Option<&'a ChainBlock>,
    /// The chain's tempo, for the tempo sync row (`None` hides it).
    pub bpm: Option<f32>,
    pub selected: bool,
    /// The split is on: show the Path switcher.
    pub lanes: bool,
    /// `Some(locked)` shows the Lock toggle (stomp lock); `None` hides it.
    pub lock: Option<bool>,
    /// The block's place in the chain (0-based), for the "DELAY · POSITION 3" overline.
    pub position: Option<usize>,
    pub meters: CardMeters,
    /// Shown next to the loaded NAM / IR file: "Loading…", an error.
    pub asset_status: Option<&'a str>,
    /// Recent files for this block's loader (NAM captures or IRs).
    pub recent: &'a [PathBuf],
    /// Saved favourites of this block's family.
    pub favorites: &'a [Favorite],
    /// Effect types the type picker offers; one or none shows the overline and title instead.
    pub families: &'a [Family],
    /// Offer TONE3000 next to the NAM and IR loaders.
    pub tone3000: bool,
    /// Optional live 64-band EQ spectrum feed (`Some(feed)` draws the live In / Out signal behind
    /// the EQ curve and graphic faders; `None` hides the live-signal picker).
    pub spectrum: Option<Option<crate::views::eq_spectrum::SpectrumFeed<'a>>>,
}

/// Live values from the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CardMeters {
    /// Compressor: what it does to the level against bypass, dB (negative = turned down).
    pub comp_gain_db: Option<f32>,
    /// Compressor input / output peak, dBFS.
    pub comp_in_db: Option<f32>,
    pub comp_out_db: Option<f32>,
    /// Gate: `Some(open)` shows a light in the header.
    pub gate_open: Option<bool>,
    /// Freeze: the pad is held.
    pub frozen: bool,
}

/// A file a block plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetKind {
    /// NAM capture (`.nam` / `.namb`).
    Nam,
    /// Impulse response (custom cab).
    Ir,
    /// Second impulse response (custom cab's dual IR mix).
    Ir2,
}

impl AssetKind {
    /// The [`openrig_fx::chain::AssetRef::role`] it is stored under.
    pub fn role(self) -> &'static str {
        match self {
            AssetKind::Nam => "nam",
            AssetKind::Ir => "ir",
            AssetKind::Ir2 => "ir2",
        }
    }

    /// Name in unsaved hovers.
    pub fn label(self) -> &'static str {
        match self {
            AssetKind::Nam => "Capture",
            AssetKind::Ir => "IR",
            AssetKind::Ir2 => "IR 2",
        }
    }

    pub fn from_role(role: &str) -> Option<AssetKind> {
        [AssetKind::Nam, AssetKind::Ir, AssetKind::Ir2]
            .into_iter()
            .find(|k| k.role() == role)
    }
}

/// What the host does for the card (the card has already applied everything else to the block).
#[derive(Clone, Debug, PartialEq)]
pub enum CardAction {
    /// Open a file dialog for this asset.
    LoadAsset(AssetKind),
    /// Load a file from the Recent menu.
    OpenRecent(AssetKind, PathBuf),
    /// Unload the asset.
    ClearAsset(AssetKind),
    /// Open TONE3000 to pick this asset.
    BrowseTone3000(AssetKind),
    /// Save the block as a favourite with this name.
    SaveFavorite(String),
    DeleteFavorite(String),
    /// Flip the stomp lock.
    ToggleLock,
    /// Move the block to another lane (`Chain::move_to_lane`).
    MoveToLane(Lane),
    /// Freeze trigger pressed (`true`) or released (`false`); a latching Freeze sends only presses.
    FreezeTrigger(bool),
}

/// Something a key or MIDI control can be mapped to (right-click menu, badges).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MapTarget {
    OnOff,
    /// Knob `p[i]`.
    Knob(usize),
    KillDry,
    FreezeTrigger,
    Setting(SettingKey),
}

/// A setting outside the four knobs that can be mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SettingKey {
    WetLowCut,
    WetHighCut,
    Mic1Pos,
    Mic1Dist,
    Mic2Pos,
    Mic2Dist,
    /// Mic 1 / Mic 2 blend, or IR 1 / IR 2 blend in a dual IR mix (the same setting).
    MicBlend,
    RoomMix,
    TwinRate,
    TwinSaturation,
}

impl SettingKey {
    pub const ALL: [SettingKey; 10] = [
        SettingKey::WetLowCut,
        SettingKey::WetHighCut,
        SettingKey::Mic1Pos,
        SettingKey::Mic1Dist,
        SettingKey::Mic2Pos,
        SettingKey::Mic2Dist,
        SettingKey::MicBlend,
        SettingKey::RoomMix,
        SettingKey::TwinRate,
        SettingKey::TwinSaturation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingKey::WetLowCut => "Wet Low Cut",
            SettingKey::WetHighCut => "Wet High Cut",
            SettingKey::Mic1Pos => "Mic 1 Position",
            SettingKey::Mic1Dist => "Mic 1 Distance",
            SettingKey::Mic2Pos => "Mic 2 Position",
            SettingKey::Mic2Dist => "Mic 2 Distance",
            SettingKey::MicBlend => "Mic Blend",
            SettingKey::RoomMix => "Room",
            SettingKey::TwinRate => "Mod Rate",
            SettingKey::TwinSaturation => "Saturation",
        }
    }
}

/// Where [`CardHost::extra`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// End of the header row (before the Path switcher).
    Header,
    /// Under the model picker, blurb and loaded file.
    AfterPicker,
    /// After everything else.
    AfterKnobs,
}

/// A knob that can't go past `max` here (e.g. a delay's Time while another delay uses part of
/// the delay memory): a mark shows where it stops and the rest of the slider is dimmed.
#[derive(Clone, Debug, PartialEq)]
pub struct KnobLimit {
    pub max: u8,
    /// Hover on the slider.
    pub hover: String,
    /// A line under the row.
    pub note: Option<String>,
}

/// What the host adds to the card. Every method has a default, so `()` is a host with nothing.
pub trait CardHost {
    /// The host has a right-click menu (key / MIDI mapping) for `target`.
    fn mappable(&self, _target: MapTarget) -> bool {
        false
    }
    /// Draws the right-click menu of `target` (only called when [`CardHost::mappable`]).
    fn context_menu(&mut self, _ui: &mut egui::Ui, _target: MapTarget) {}
    /// Draws `target`'s mapping badges right of its readout.
    fn badges(&mut self, _ui: &mut egui::Ui, _target: MapTarget) {}
    /// Draws app-specific controls at `place` (Auto-Level Match, a long-IR note…).
    fn extra(&mut self, _ui: &mut egui::Ui, _block: &ChainBlock, _place: Place) {}
    /// Knob `pidx` stops below its full range.
    fn knob_limit(&self, _block: &ChainBlock, _pidx: usize) -> Option<KnobLimit> {
        None
    }
}

impl CardHost for () {}

/// What [`show`] did.
pub struct CardOutput {
    /// The whole card (select the block on [`rig::clicked_inside`]).
    pub response: egui::Response,
    /// The block was edited.
    pub changed: bool,
    pub actions: Vec<CardAction>,
}

/// Draws the card for `block` and applies the user's edits to it.
pub fn show(
    ui: &mut egui::Ui,
    block: &mut ChainBlock,
    ctx: &CardCtx,
    host: &mut dyn CardHost,
) -> CardOutput {
    let uid = block.uid;
    let mut card = Card::new(block, ctx, host);
    let response = ui
        .push_id(("fx_card", uid), |ui| {
            card_frame(ctx.selected, card.style.color)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    card.header(ui);
                    ui.add_space(6.0);
                    card.body(ui);
                })
                .response
        })
        .inner;
    CardOutput {
        response,
        changed: card.changed,
        actions: card.actions,
    }
}

/// One card being drawn: the block, what the host passed and what happened so far.
pub(crate) struct Card<'a> {
    pub block: &'a mut ChainBlock,
    pub ctx: &'a CardCtx<'a>,
    pub host: &'a mut dyn CardHost,
    pub spec: Option<&'static ModelSpec>,
    pub family: Option<Family>,
    pub style: FamilyStyle,
    pub actions: Vec<CardAction>,
    pub changed: bool,
}

impl<'a> Card<'a> {
    pub fn new(
        block: &'a mut ChainBlock,
        ctx: &'a CardCtx<'a>,
        host: &'a mut dyn CardHost,
    ) -> Self {
        let mut c = Card {
            block,
            ctx,
            host,
            spec: None,
            family: None,
            style: FamilyStyle::UNKNOWN,
            actions: Vec::new(),
            changed: false,
        };
        c.resolve();
        c
    }

    /// Looks the block's model up again (after a model, type, preset or favourite change).
    fn resolve(&mut self) {
        self.spec = catalog::model(&self.block.model);
        self.family = self.spec.map(|m| m.family).or_else(|| self.block.family());
        self.style = self.family.map_or(FamilyStyle::UNKNOWN, style);
    }

    pub fn has(&self, extra: UiExtra) -> bool {
        self.spec.is_some_and(|m| m.extras.ui.contains(&extra))
    }

    pub fn momentary_freeze(&self) -> Option<bool> {
        self.spec?.extras.ui.iter().find_map(|e| match e {
            UiExtra::FreezeTrigger { momentary } => Some(*momentary),
            _ => None,
        })
    }

    /// The saved block when it is the same family (so its knobs mean the same thing).
    pub fn saved(&self) -> Option<&'a ChainBlock> {
        self.ctx.saved.filter(|s| s.family() == self.block.family())
    }

    pub fn act(&mut self, a: CardAction) {
        self.actions.push(a);
    }

    /// Switches to `m` with `ChainBlock::set_model` semantics (within a family the knobs stay,
    /// across families they take `m`'s defaults and the old settings go).
    pub fn pick_model(&mut self, m: &'static ModelSpec) {
        if self.block.set_model(m.id, m.default_params()) {
            self.changed = true;
            self.resolve();
        }
    }

    /// Switches to another effect type: its default model.
    pub fn pick_family(&mut self, f: Family) {
        if self.family != Some(f) {
            self.pick_model(catalog::family(f).default_model());
        }
    }

    /// A studio preset of model `m`: its model and knobs (sync goes back to Free).
    pub fn apply_preset(&mut self, m: &'static ModelSpec, p: [u8; 4]) {
        self.pick_model(m);
        if self.block.p != p || self.block.sync.is_some() {
            self.block.p = p;
            self.block.sync = None;
            self.changed = true;
        }
    }

    /// A favourite, the way paste does: its model, knobs and settings; the block keeps its uid,
    /// lane and on / off.
    pub fn apply_favorite(&mut self, f: &Favorite) {
        let before = self.block.clone();
        self.block.paste_from(&f.block);
        if *self.block != before {
            self.changed = true;
            self.resolve();
        }
    }

    /// Right-click menu and badges of `target` on `responses` (badges drawn where the cursor is).
    pub fn mapping(&mut self, ui: &mut egui::Ui, target: MapTarget, responses: &[&egui::Response]) {
        self.host.badges(ui, target);
        if self.host.mappable(target) {
            for r in responses {
                r.context_menu(|ui| self.host.context_menu(ui, target));
            }
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        crate::adaptive::row(ui, |ui| {
            ui.spacing_mut().interact_size.y = 26.0;
            let type_picker = self.ctx.families.len() > 1;
            let changes = self
                .ctx
                .saved
                .map(|s| changes::list(self.block, s, self.spec, self.ctx.lanes))
                .unwrap_or_default();
            let lit = self.block.enabled;
            let (bar, _) = ui.allocate_exact_size(
                vec2(5.0, if type_picker { 26.0 } else { 30.0 }),
                Sense::hover(),
            );
            ui.painter().rect_filled(
                bar,
                CornerRadius::same(3),
                if lit { self.style.color } else { theme::MUTED },
            );

            if !type_picker {
                let title = self.family.map_or("Unknown effect", title);
                ui.vertical(|ui| {
                    let over = match self.ctx.position {
                        Some(n) => format!("{} · POSITION {}", self.style.overline, n + 1),
                        None => self.style.overline.to_string(),
                    };
                    ui.label(RichText::new(over).size(10.0).color(theme::MUTED));
                    card_title(ui, title, lit, &changes);
                });
                ui.add_space(10.0);
            }

            self.on_button(ui);
            if let Some(open) = self.ctx.meters.gate_open {
                gate_light(ui, open);
            }
            if let Some(locked) = self.ctx.lock {
                let (text, col) = if locked {
                    ("Locked", theme::WARN)
                } else {
                    ("Lock", theme::MUTED)
                };
                if ui
                    .selectable_label(locked, RichText::new(text).size(11.0).color(col))
                    .on_hover_text(
                        "Stomp Lock: keep this block's on / off state across preset switches",
                    )
                    .clicked()
                {
                    self.act(CardAction::ToggleLock);
                }
            }
            if type_picker {
                picker::type_combo(self, ui);
                // No title on these cards (the type picker names the block): the red `*` stands alone.
                if let Some(line) = unsaved::hover_line(&changes) {
                    ui.label(
                        RichText::new("*")
                            .size(16.5)
                            .strong()
                            .color(unsaved::UNSAVED),
                    )
                    .on_hover_text(line);
                }
            }
            if self.spec.is_some() {
                picker::presets_menu(self, ui);
            }
            extras::loaders(self, ui);
            self.host.extra(ui, self.block, Place::Header);
            if self.ctx.lanes {
                self.path_switcher(ui);
            }
        });
    }

    fn on_button(&mut self, ui: &mut egui::Ui) {
        let on = self.block.enabled;
        let saved_on = self.ctx.saved.map(|s| s.enabled).filter(|s| *s != on);
        let col = if saved_on.is_some() {
            unsaved::UNSAVED
        } else if on {
            self.style.color
        } else {
            theme::MUTED
        };
        let mut hover = String::from("Turn the block on or off");
        if self.host.mappable(MapTarget::OnOff) {
            hover.push_str(" · right-click: map a key or MIDI");
        }
        if let Some(s) = saved_on {
            hover.push_str(if s {
                "\n\nSaved: ON"
            } else {
                "\n\nSaved: Bypassed"
            });
        }
        let r = ui
            .add(
                egui::Button::new(RichText::new(if on { "ON" } else { "Bypassed" }).color(col))
                    .min_size(vec2(76.0, 26.0)),
            )
            .on_hover_text(hover);
        if r.clicked() {
            self.block.enabled = !on;
            self.changed = true;
        }
        if self.host.mappable(MapTarget::OnOff) {
            r.context_menu(|ui| self.host.context_menu(ui, MapTarget::OnOff));
        }
    }

    fn path_switcher(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        let lane = self.block.lane;
        let saved = self.ctx.saved.map(|s| s.lane).filter(|l| *l != lane);
        let label = ui.label(RichText::new("Path:").size(11.0).color(if saved.is_some() {
            unsaved::UNSAVED
        } else {
            theme::MUTED
        }));
        if let Some(l) = saved {
            label.on_hover_text(format!("Saved: {}", lane_name(l)));
        }
        for l in [Lane::Pre, Lane::A, Lane::B, Lane::Post] {
            if ui.selectable_label(lane == l, lane_name(l)).clicked() && lane != l {
                self.act(CardAction::MoveToLane(l));
            }
        }
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        let Some(spec) = self.spec else {
            rig::note(ui, &format!("Unknown effect \"{}\": this OpenRig doesn't have it. Pick a type to replace it.", self.block.model));
            if self.ctx.families.len() <= 1 {
                // No type picker in the header: offer one here so the block can still be replaced.
                ui.horizontal(|ui| picker::type_combo(self, ui));
            }
            return;
        };
        picker::model_picker(self, ui);
        let spec = self.spec.unwrap_or(spec);
        extras::asset_line(self, ui);
        self.host.extra(ui, self.block, Place::AfterPicker);

        if self.has(UiExtra::GateSidechain) {
            extras::gate_sidechain(self, ui);
        }
        if let Some(momentary) = self.momentary_freeze() {
            extras::freeze_trigger(self, ui, momentary);
        }
        if self.has(UiExtra::IrLoader) {
            ui.add_space(4.0);
            cab::dual_ir(self, ui);
        }
        if spec.extras.cab_mics {
            ui.add_space(6.0);
            cab::studio(self, ui);
            ui.add_space(6.0);
        }
        eq::panel(self, ui);
        sync::row(self, ui);

        for pidx in 0..4 {
            if spec.params[pidx].hidden {
                continue;
            }
            knob::knob_row(self, ui, pidx);
            if pidx == 0 && self.has(UiExtra::DropTuneSteps) {
                extras::drop_tune_steps(self, ui);
            }
            if pidx == 1 && self.has(UiExtra::CabCutSlopes) {
                cab::cut_slopes(self, ui);
            }
        }

        if self.has(UiExtra::ShimmerInterval) {
            extras::shimmer_interval(self, ui);
        }
        if self.has(UiExtra::TwinEcho) {
            extras::twin_echo(self, ui);
        }
        if self.has(UiExtra::FourTap) {
            mtap::editor(self, ui);
        }
        if spec.extras.kill_dry {
            extras::kill_dry(self, ui);
        }
        if spec.extras.wet_cuts {
            extras::wet_cuts(self, ui);
        }
        eq::tone_stack_cuts(self, ui);
        if self.has(UiExtra::CompMeters) {
            extras::comp_meters(self, ui);
        }
        self.host.extra(ui, self.block, Place::AfterKnobs);
    }
}

pub(crate) fn lane_name(l: Lane) -> &'static str {
    match l {
        Lane::Pre => "Pre",
        Lane::A => "A",
        Lane::B => "B",
        Lane::Post => "Post",
    }
}

/// A card's big title: red with a `*` (and what changed on hover) when it has unsaved changes.
fn card_title(ui: &mut egui::Ui, title: &str, lit: bool, changes: &[String]) {
    match unsaved::hover_line(changes) {
        Some(line) => {
            ui.label(
                RichText::new(format!("{title} *"))
                    .size(16.5)
                    .strong()
                    .color(unsaved::UNSAVED),
            )
            .on_hover_text(line);
        }
        None => {
            ui.label(RichText::new(title).size(16.5).strong().color(if lit {
                theme::TEXT
            } else {
                theme::MUTED
            }));
        }
    }
}

/// The gate's open / closed light.
fn gate_light(ui: &mut egui::Ui, open: bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(12.0, 26.0), Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    if open {
        p.circle_filled(c, 6.5, theme::OK.gamma_multiply(0.25));
        p.circle_filled(c, 4.5, theme::OK);
    } else {
        p.circle_filled(c, 4.5, egui::Color32::from_rgb(58, 62, 72));
        p.circle_stroke(
            c,
            4.5,
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(78, 82, 94)),
        );
    }
    resp.on_hover_text(if open {
        "Gate open: the signal passes"
    } else {
        "Gate closed: the signal is held down"
    });
}
