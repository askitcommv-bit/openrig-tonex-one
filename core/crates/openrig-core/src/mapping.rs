//! Keyboard and MIDI mapping UI shared by every OpenRig app: the mapping section of right-click
//! menus, the badges on mapped controls, and the Keys / MIDI pills in the top bar.
//!
//! Apps keep their own target and MIDI types; they describe a target as [`MappingInfo`] and map
//! the returned [`MappingAction`] / [`PillAction`] onto their own intents.

use crate::adaptive::FitWidth;
use crate::press::Press;
use crate::theme;
use eframe::egui::{self, Color32, RichText};

/// How one mappable control is mapped right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MappingInfo {
    /// The control can take a keyboard key (some, like continuous knobs, can't).
    pub key_mappable: bool,
    /// The bound key, e.g. "1" or "Ctrl+S".
    pub key: Option<String>,
    /// A MIDI controller is connected.
    pub midi_connected: bool,
    /// The bound Global MIDI control, short (badge), e.g. "CC 20" or "N 36".
    pub midi: Option<String>,
    /// The same, spelled out for the menu, e.g. "control 20 (ch 1)".
    pub midi_long: Option<String>,
    /// Optional active preset label (e.g. "Preset 01") when per-preset MIDI learning is available
    /// for this control. `None` keeps the classic Global-only menu.
    pub midi_preset_label: Option<String>,
    /// Short badge of the per-preset MIDI mapping for this control on the active preset, if any.
    pub midi_preset: Option<String>,
    /// Spelled-out per-preset MIDI mapping for the menu, if any.
    pub midi_preset_long: Option<String>,
    /// True when the Global mapping (`midi`) is shadowed on the active preset by another control's
    /// per-preset override on the same MIDI message.
    pub midi_shadowed: bool,
    /// The MIDI messages that can be assigned by hand ("Assign MIDI manually…", see
    /// [`ManualMidiDialog`]); empty = not offered. It works with no controller connected.
    pub midi_manual: Vec<MidiKind>,
    /// A button (not a knob): it can run on a tap or a 0.6 s hold ([`Press`]), so the menu also
    /// offers "Map Key for Hold…" / "Learn MIDI for Hold…".
    pub press_modes: bool,
}

impl MappingInfo {
    /// Short MIDI badge currently active for this control on the active preset: the per-preset
    /// override when present, else the Global mapping only when it is not shadowed.
    pub fn effective_midi(&self) -> Option<&str> {
        self.midi_preset
            .as_deref()
            .or_else(|| (!self.midi_shadowed).then_some(self.midi.as_deref()).flatten())
    }
}

/// A kind of MIDI message a control can be assigned to by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiKind {
    Cc,
    Note,
    Program,
    /// A MIDI Machine Control transport command (Play, Stop…; `openrig_midi::mmc`), as some foot
    /// controllers send. [`ManualMidi::number`] is the command; it has no channel.
    Mmc,
}

impl MidiKind {
    fn name(self) -> &'static str {
        match self {
            MidiKind::Cc => "CC",
            MidiKind::Note => "Note",
            MidiKind::Program => "Program Change",
            MidiKind::Mmc => "MMC",
        }
    }

    fn number_name(self) -> &'static str {
        match self {
            MidiKind::Cc => "CC number",
            MidiKind::Note => "Note number",
            MidiKind::Program => "Program number",
            MidiKind::Mmc => "Command",
        }
    }

    /// Program changes and MMC commands have no release: each one is a press (no tap / hold, no
    /// following the value).
    pub fn has_release(self) -> bool {
        matches!(self, MidiKind::Cc | MidiKind::Note)
    }
}

/// A MIDI assignment typed in by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManualMidi {
    pub kind: MidiKind,
    /// 0..=15 (shown 1..16); `None` = any channel (omni).
    pub channel: Option<u8>,
    /// CC, note or program number, 0..=127, or an MMC command (`openrig_midi::mmc::COMMANDS`).
    pub number: u8,
    /// On/off functions: follow the value (64..127 / Note On = on, 0..63 / Note Off = off)
    /// instead of flipping on every press.
    pub by_value: bool,
    /// Buttons: on the press, on a tap or on a 0.6 s hold. A program change has no release, so it
    /// always runs on the press; "follow the value" does too.
    pub press: Press,
}

/// What the user picked in the mapping section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingAction {
    LearnKey,
    /// Learn a key that runs this when held 0.6 s (a tap on it runs what it did before).
    LearnKeyHold,
    ForgetKey,
    LearnMidi,
    /// Learn a MIDI control scoped to the active preset only (overrides Global on that control).
    LearnMidiForPreset,
    /// Learn a MIDI button that runs this when held 0.6 s.
    LearnMidiHold,
    /// Learn a MIDI button scoped to the active preset only that runs this when held 0.6 s.
    LearnMidiHoldForPreset,
    ForgetMidi,
    /// Remove the per-preset MIDI override on the active preset (leaving Global untouched).
    ForgetMidiForPreset,
    /// Open the "Assign MIDI manually" dialog.
    AssignMidi,
}

/// The Keyboard / MIDI section of a context menu (call inside `context_menu`).
pub fn mapping_menu_items(ui: &mut egui::Ui, info: &MappingInfo) -> Option<MappingAction> {
    let mut picked = None;
    if info.key_mappable {
        if let Some(k) = &info.key {
            ui.label(RichText::new(format!("Key: [{k}]")).color(theme::OK));
        }
        if ui
            .button("Map Keyboard Key…")
            .on_hover_text(
                "Then press any key on your keyboard (e.g. A, 1, Space, F1) to trigger this",
            )
            .clicked()
        {
            picked = Some(MappingAction::LearnKey);
        }
        if info.press_modes
            && ui
                .button("Map Key for Hold…")
                .on_hover_text("Then press a key. Holding it 0.6 s runs this; a tap still runs what the key did before (e.g. tap = tap tempo, hold = tuner).")
                .clicked()
        {
            picked = Some(MappingAction::LearnKeyHold);
        }
        if info.key.is_some() && ui.button("Clear Keyboard Key").clicked() {
            picked = Some(MappingAction::ForgetKey);
        }
        ui.separator();
    }
    let manual = !info.midi_manual.is_empty();
    let preset_lbl = info.midi_preset_label.as_deref();
    let preset_midi = info.midi_preset_long.as_ref().or(info.midi_preset.as_ref());
    let global_midi = info.midi_long.as_ref().or(info.midi.as_ref());
    if info.midi_connected || manual {
        if let (Some(pl), Some(pm)) = (preset_lbl, preset_midi) {
            ui.label(RichText::new(format!("MIDI ({pl}): {pm}")).color(theme::CYAN));
        }
        if let Some(m) = global_midi {
            if preset_midi.is_some() {
                ui.label(RichText::new(format!("MIDI (Global): {m}")).color(theme::MUTED));
            } else {
                ui.label(RichText::new(format!("MIDI: {m}")).color(theme::CYAN));
            }
        }
    }
    if info.midi_connected {
        let learn_label = if preset_lbl.is_some() {
            "Learn MIDI (Global)…"
        } else {
            "Learn MIDI…"
        };
        let learn_tip = if preset_lbl.is_some() {
            "Global: works on every preset unless overridden. Then touch a pad, knob or fader on the controller."
        } else {
            "Then touch a pad, knob or fader on the controller"
        };
        if ui.button(learn_label).on_hover_text(learn_tip).clicked() {
            picked = Some(MappingAction::LearnMidi);
        }
        if let Some(pl) = preset_lbl {
            if ui
                .button(format!("Learn MIDI for {pl}…"))
                .on_hover_text(format!(
                    "Per-preset: active only on {pl}. Overrides any Global mapping on the same button or expression pedal; other presets keep Global."
                ))
                .clicked()
            {
                picked = Some(MappingAction::LearnMidiForPreset);
            }
        }
        if info.press_modes {
            let hold_label = if preset_lbl.is_some() {
                "Learn MIDI for Hold (Global)…"
            } else {
                "Learn MIDI for Hold…"
            };
            if ui
                .button(hold_label)
                .on_hover_text(
                    "Then press a button on the controller. Holding it 0.6 s runs this; a tap still runs what the button did before. \
                     Needs a momentary button (it sends a release).",
                )
                .clicked()
            {
                picked = Some(MappingAction::LearnMidiHold);
            }
            if let Some(pl) = preset_lbl {
                if ui
                    .button(format!("Learn MIDI for Hold ({pl})…"))
                    .on_hover_text(format!(
                        "Per-preset hold on {pl}: holding the button 0.6 s runs this on {pl} only. Needs a momentary button."
                    ))
                    .clicked()
                {
                    picked = Some(MappingAction::LearnMidiHoldForPreset);
                }
            }
        }
    } else {
        ui.label(RichText::new("No MIDI controller connected").color(theme::MUTED));
    }
    if manual
        && ui
            .button("Assign MIDI manually…")
            .on_hover_text(
                "Type in the message yourself: CC, note or program change, its channel and number.                  No controller needed: set it up here, then program any controller to send it.",
            )
            .clicked()
    {
        picked = Some(MappingAction::AssignMidi);
    }
    if (info.midi_connected || manual) && preset_midi.is_some() {
        if let Some(pl) = preset_lbl {
            if ui.button(format!("Forget MIDI ({pl})")).clicked() {
                picked = Some(MappingAction::ForgetMidiForPreset);
            }
        }
    }
    if info.midi.is_some() && (info.midi_connected || manual) {
        let forget_label = if preset_midi.is_some() {
            "Forget Global MIDI"
        } else {
            "Forget MIDI"
        };
        if ui.button(forget_label).clicked() {
            picked = Some(MappingAction::ForgetMidi);
        }
    }
    if picked.is_some() {
        ui.close_menu();
    }
    picked
}

/// Adds a context menu to `resp`: `extra` items first (copy / paste…, anything the app needs),
/// then the mapping section. Returns what was picked in the mapping section.
pub fn attach_mapping_menu(
    resp: &egui::Response,
    info: &MappingInfo,
    extra: impl FnOnce(&mut egui::Ui),
) -> Option<MappingAction> {
    let mut picked = None;
    resp.context_menu(|ui| {
        extra(ui);
        picked = mapping_menu_items(ui, info);
    });
    picked
}

/// Screenshot scenes: draws `resp`'s context menu open, as if it had just been right-clicked in its
/// middle (unless another context menu is open). Call it each frame before the `context_menu` /
/// [`attach_mapping_menu`] call on `resp`; the menu follows `resp` if the layout moves.
pub fn show_context_menu_open(resp: &egui::Response) {
    use egui::menu::{BarState, MenuRoot};
    // egui keeps every context menu under this id (`egui::menu::CONTEXT_MENU_ID_STR`, crate-private).
    let menu_id = egui::Id::new("__egui::context_menu");
    let anchor_id = egui::Id::new("openrig_shown_context_menu_at");
    let at = resp.rect.center();
    let mut bar = BarState::load(&resp.ctx, menu_id);
    let open_here = bar.as_ref().is_some_and(|root| root.id == resp.id);
    let moved = resp.ctx.data(|d| d.get_temp::<egui::Pos2>(anchor_id)) != Some(at);
    if bar.is_none() || (open_here && moved) {
        **bar = Some(MenuRoot::new(at, resp.id));
        bar.store(&resp.ctx, menu_id);
        resp.ctx.data_mut(|d| d.insert_temp(anchor_id, at));
    }
}

/// One mapping listed in a pill: what triggers it and what it does.
#[derive(Debug, Clone)]
pub struct MappingRow {
    pub trigger: String,
    pub action: String,
}

/// Everything the Keys / MIDI pills show.
#[derive(Debug, Clone, Default)]
pub struct MappingSummary {
    pub keys: Vec<MappingRow>,
    /// The connected MIDI controller's name.
    pub midi_device: Option<String>,
    pub midi: Vec<MappingRow>,
    /// Offer export / import of the MIDI mappings.
    pub midi_files: bool,
    /// Offer "Send to controller displays…" ([`PillAction::ControllerDisplays`]).
    pub midi_displays: bool,
}

/// MIDI mappings the hardware keeps in its own memory and runs without the app (when it can).
#[derive(Debug, Clone, Default)]
pub struct DeviceMidiMemory {
    /// What to call the hardware, e.g. "pedal".
    pub device: String,
    /// How many mappings it holds.
    pub capacity: usize,
    /// For each row of [`MappingSummary::midi`]: is it in the hardware's memory?
    pub stored: Vec<bool>,
}

impl DeviceMidiMemory {
    pub fn used(&self) -> usize {
        self.stored.iter().filter(|&&s| s).count()
    }

    pub fn is_full(&self) -> bool {
        self.used() >= self.capacity
    }
}

/// The values a MIDI mapping sends back to its control's light on the controller (a pad colour on
/// boards like the APC mini, brightness on others): `on` while the mapped function is on, `off`
/// while it is off. MIDI values 0..=127; their meaning depends on the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiLight {
    pub on: u8,
    pub off: u8,
}

/// Live telemetry of incoming MIDI controller messages for the Controllers panel monitor.
/// Shows every incoming button press/release, slider/knob CC, Program Change, or MMC command even
/// when unmapped, so the user can immediately verify whether the controller is sending MIDI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiInputActivity {
    /// Controller name that sent the last message (shown when multiple controllers are connected).
    pub source: Option<String>,
    /// Human-readable summary of the last received message, e.g. `"CC 48 = 92 (ch 1)"` or
    /// `"Note 36 = 127 (ch 1)"`. `None` while connected and listening with no messages yet.
    pub last_message: Option<String>,
    /// Optional 0..=127 value (CC value or note velocity) rendered as a compact live level bar.
    pub value: Option<u8>,
    /// Mapped action label if the last message's control is mapped, or `None` if unmapped.
    pub mapped_to: Option<String>,
    /// Controls currently held down (e.g. `["Note 36 (ch 1)"]`), cleared on release/disconnect.
    pub held: Vec<String>,
    /// `true` during the brief flash window right after a message arrives.
    pub flash: bool,
}

/// Scope filter for the Controllers -> MIDI mapping list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MidiScopeKind {
    #[default]
    All,
    Global,
    PerPreset,
}

/// Combinable scope + preset filter state shown above the MIDI mappings list in Controllers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiFilter {
    pub scope: MidiScopeKind,
    /// Selectable preset choices: `(None, "All presets")` followed by `(Some(slot), "Preset XX ...")`.
    pub preset_options: Vec<(Option<u8>, String)>,
    /// Selected preset (`None` = all presets, `Some(slot)` = mappings applying to `slot`).
    pub preset: Option<u8>,
}

/// Live extras for the MIDI rows of [`mapping_pills_with_lights`].
#[derive(Debug, Clone, Default)]
pub struct MidiRows {
    /// For each row of [`MappingSummary::midi`]: its light values, or `None` when the mapping has
    /// no on/off state to show (continuous controls, momentary actions). Edited in place.
    pub lights: Vec<Option<MidiLight>>,
    /// Shown on hover, e.g. which values give which colour on the connected controller.
    pub hint: String,
    /// The row of the control just pressed on the controller, highlighted.
    pub pressed: Option<usize>,
    /// The control just pressed when it isn't mapped, e.g. "pad 60 (ch 1)".
    pub pressed_unmapped: Option<String>,
    /// Always-visible live MIDI input monitor (buttons, sliders, held state, mapped or unmapped).
    pub activity: Option<MidiInputActivity>,
    /// Light values for mappings without their own, shown above the list when `Some`. Edited in place.
    pub default_light: Option<MidiLight>,
    /// Set when the user asks every mapping to go back to the default light.
    pub apply_default_to_all: bool,
    /// For each row: when it runs ([`Press`]: on press, tap or 0.6 s hold), or `None` for rows
    /// where that means nothing (knobs, program changes, follow-the-value). Edited in place.
    pub presses: Vec<Option<Press>>,
    /// Optional combinable scope + preset filter bar shown above the MIDI rows. Edited in place.
    pub filter: Option<MidiFilter>,
    /// Optional per-row scope badge (`None` = Global, `Some("Preset 01")` = per-preset).
    pub row_scopes: Vec<Option<String>>,
    /// Selectable scope options offered in per-row scope dropdowns (`(None, "Global")`,
    /// `(Some(0), "Preset 01 (current)")`, ...). Empty = read-only scope labels.
    pub scope_options: Vec<(Option<u8>, String)>,
    /// Optional per-row editable scope: `None` = read-only (e.g. Global-only navigation targets),
    /// `Some(slot)` = editable in place (`None` = Global, `Some(s)` = per-preset slot `s`).
    pub row_scope_edit: Vec<Option<Option<u8>>>,
    /// Optional per-row overridden flag (true when a Global row is shadowed on the selected preset).
    pub row_overridden: Vec<bool>,
    /// Optional per-row visibility mask from `filter` (empty = all rows visible).
    pub row_visible: Vec<bool>,
}

/// A one-click set of MIDI mappings the MIDI pill offers (e.g. "Map presets to Program Change
/// 0–15"), on a channel the user picks. `detail` lists exactly what it maps, so the user can check
/// it or make the same mappings by hand.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuickMap {
    pub label: String,
    /// One line per mapping it makes, e.g. "PC 0 → preset 1".
    pub detail: Vec<String>,
    /// Said under the list, e.g. what happens to mappings already on those messages.
    pub note: String,
}

/// The quick maps for [`mapping_pills_full`], and the one picked this frame.
#[derive(Debug, Clone, Default)]
pub struct QuickMaps {
    pub items: Vec<QuickMap>,
    /// Set when the user applies one: its index, and the channel (`None` = any channel).
    pub picked: Option<(usize, Option<u8>)>,
}

/// What the user picked in a pill. Indices refer to [`MappingSummary`]'s lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillAction {
    ForgetKey(usize),
    ClearKeys,
    ForgetMidi(usize),
    ClearMidi,
    ExportMidi,
    ImportMidi,
    ReconnectMidi,
    /// Open the controller displays window (preset names and states sent to controllers).
    ControllerDisplays,
}

impl PillAction {
    /// Removing one mapping keeps its list open, so several can go in a row; the list closes on a
    /// click outside it or Esc.
    fn keeps_list_open(&self) -> bool {
        matches!(self, PillAction::ForgetKey(_) | PillAction::ForgetMidi(_))
    }
}

/// Closes the open pill list on Esc (egui closes it on a click outside).
fn close_on_escape(ui: &mut egui::Ui) {
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.close_menu();
    }
}

fn short_scope_label(slot: Option<u8>, options: &[(Option<u8>, String)]) -> String {
    match slot {
        None => "Global".to_string(),
        Some(s) => options
            .iter()
            .find(|(opt, _)| *opt == Some(s))
            .map(|(_, lbl)| lbl.split(" (").next().unwrap_or(lbl).to_string())
            .unwrap_or_else(|| format!("Preset {:02}", u16::from(s) + 1)),
    }
}

/// `grid_salt`: unique per-list salt (`"midi"` / `"keys"`) so MIDI and Keyboard grids never share
/// egui's persisted column-width state when both appear in the Controllers panel.
/// `app_only(i)`: a note shown after row `i` when it doesn't run on the hardware by itself.
/// `extra`: per-row light values (edited in place) and the pressed control (see [`MidiRows`]).
/// `switches`: per row, "On/Off by value" for mappings to something that is on or off (`None` for
/// the others), edited in place (see [`mapping_pills_with_switches`]).
#[allow(clippy::too_many_arguments)]
fn rows(
    ui: &mut egui::Ui,
    grid_salt: &str,
    list: &[MappingRow],
    color: Color32,
    forget: impl Fn(usize) -> PillAction,
    app_only: impl Fn(usize) -> Option<String>,
    mut extra: Option<&mut MidiRows>,
    mut switches: Option<&mut [Option<bool>]>,
    picked: &mut Option<PillAction>,
) {
    let visible_indices: Vec<usize> = (0..list.len())
        .filter(|&i| {
            extra
                .as_ref()
                .is_none_or(|x| x.row_visible.is_empty() || x.row_visible.get(i).copied().unwrap_or(true))
        })
        .collect();
    if visible_indices.is_empty() {
        if !list.is_empty() {
            ui.label(
                RichText::new("No mappings match this filter.")
                    .size(11.0)
                    .color(theme::MUTED),
            );
        }
        return;
    }

    let show_scope_col = extra.as_ref().is_some_and(|x| {
        x.filter.is_some()
            || !x.row_scope_edit.is_empty()
            || x.row_scopes.iter().any(Option::is_some)
    });
    let has_lights = extra
        .as_ref()
        .is_some_and(|x| visible_indices.iter().any(|&i| x.lights.get(i).and_then(|v| *v).is_some()));
    let has_presses = extra
        .as_ref()
        .is_some_and(|x| visible_indices.iter().any(|&i| x.presses.get(i).and_then(|v| *v).is_some()));
    let has_switches = switches
        .as_ref()
        .is_some_and(|sw| visible_indices.iter().any(|&i| sw.get(i).and_then(|v| *v).is_some()));
    let scope_options: Vec<(Option<u8>, String)> = extra
        .as_ref()
        .map(|x| x.scope_options.clone())
        .unwrap_or_default();
    let layout = crate::layout::get(ui.ctx());
    let wrapped = layout.compact() || layout.touch;
    let short_press = |p: Press| match p {
        Press::Any => "press",
        Press::Tap => "tap",
        Press::Hold => "hold",
    };

    if wrapped {
        for &i in &visible_indices {
            let m = &list[i];
            let pressed = extra.as_ref().is_some_and(|x| x.pressed == Some(i));
            let overridden = extra.as_ref().is_some_and(|x| x.row_overridden.get(i).copied().unwrap_or(false));
            let scope_tag = extra.as_ref().and_then(|x| x.row_scopes.get(i).cloned()).flatten();
            let frame = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(4, 2))
                .corner_radius(4.0)
                .fill(if pressed {
                    color.gamma_multiply(0.28)
                } else {
                    Color32::TRANSPARENT
                });
            frame.show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let trig_col = if overridden { theme::MUTED } else { color };
                    let act_col = if overridden { theme::MUTED } else { theme::TEXT };
                    ui.label(RichText::new(format!("[{}]", m.trigger)).monospace().strong().size(11.5).color(trig_col));
                    ui.label(RichText::new(format!("→ {}", m.action)).size(11.5).color(act_col));
                    if show_scope_col {
                        if let Some(Some(slot_ref)) = extra
                            .as_deref_mut()
                            .filter(|_| !scope_options.is_empty())
                            .and_then(|x| x.row_scope_edit.get_mut(i))
                        {
                            let min_scope_w = 86.0 + 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_width + 8.0;
                            if ui.available_size_before_wrap().x < min_scope_w {
                                ui.end_row();
                            }
                            let sel_txt = short_scope_label(*slot_ref, &scope_options);
                            let sel_col = if slot_ref.is_some() { theme::CYAN } else { theme::TEXT };
                            egui::ComboBox::from_id_salt(("openrig-pill-scope", grid_salt, i))
                                .selected_text(RichText::new(sel_txt).size(10.5).color(sel_col))
                                .fit_width(ui, 86.0)
                                .show_ui(ui, |ui| {
                                    for (opt_slot, opt_lbl) in &scope_options {
                                        ui.selectable_value(slot_ref, *opt_slot, opt_lbl);
                                    }
                                })
                                .response
                                .on_hover_text("Change whether this mapping runs globally on every preset or only on one specific preset.");
                        } else {
                            match scope_tag.as_deref() {
                                Some(lbl) => {
                                    ui.label(RichText::new(lbl).size(10.5).strong().color(theme::CYAN))
                                        .on_hover_text(format!("Per-preset mapping: active only on {lbl} (overrides Global on the same control)."));
                                }
                                None => {
                                    ui.label(RichText::new("Global").size(10.0).color(theme::MUTED))
                                        .on_hover_text("Global mapping: navigation and panel controls always stay Global so switching presets never strands them.");
                                }
                            }
                        }
                    }
                    if overridden {
                        ui.label(RichText::new("overridden").size(10.0).color(theme::WARN))
                            .on_hover_text("Shadowed on the selected preset by a per-preset mapping on the same MIDI control.");
                    }
                    if let Some(note) = app_only(i) {
                        ui.label(RichText::new("app only").size(10.5).color(theme::WARN)).on_hover_text(note);
                    }
                    if let Some(l) = extra.as_deref_mut() {
                        let hint = l.hint.clone();
                        if let Some(Some(light)) = l.lights.get_mut(i) {
                            ui.label(RichText::new("light").size(10.5).color(theme::MUTED)).on_hover_text(&hint);
                            ui.add(egui::DragValue::new(&mut light.on).range(0..=127).speed(0.2))
                                .on_hover_text(format!("Value sent to the control's light while this function is on.\n{hint}"));
                            ui.add(egui::DragValue::new(&mut light.off).range(0..=127).speed(0.2))
                                .on_hover_text(format!("Value sent while it is off (0 is usually dark).\n{hint}"));
                        }
                    }
                    if let Some(Some(p)) = extra.as_deref_mut().and_then(|x| x.presses.get_mut(i)) {
                        if ui.available_size_before_wrap().x < 56.0 + 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_width + 8.0 {
                            ui.end_row();
                        }
                        egui::ComboBox::from_id_salt(("openrig-pill-press", grid_salt, i))
                            .selected_text(RichText::new(short_press(*p)).size(10.5))
                            .fit_width(ui, 56.0)
                            .show_ui(ui, |ui| {
                                for q in Press::ALL {
                                    ui.selectable_value(p, q, q.label());
                                }
                            })
                            .response
                            .on_hover_text("When it runs: on the press, on a tap (let go within 0.6 s) or on a 0.6 s hold.");
                    }
                    if let Some(Some(by_value)) = switches.as_deref_mut().and_then(|sw| sw.get_mut(i)) {
                        let r = ui.selectable_label(*by_value, RichText::new("by value").size(10.5)).on_hover_text(
                            "On/Off by value: 127 (or a held note) turns it on, 0 turns it off. For latching switches.\nOff: every press flips it.",
                        );
                        if r.clicked() {
                            *by_value = !*by_value;
                        }
                    }
                    if ui.small_button("×").on_hover_text("Remove this mapping").clicked() {
                        *picked = Some(forget(i));
                    }
                });
            });
        }
        return;
    }

    let pressed_vis_row = extra
        .as_ref()
        .and_then(|x| x.pressed)
        .and_then(|pi| visible_indices.iter().position(|&i| i == pi));
    let num_cols = 3
        + usize::from(show_scope_col)
        + usize::from(has_lights)
        + usize::from(has_presses)
        + usize::from(has_switches);

    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(5.0, 3.0);
        let grid_row_h = (ui.text_style_height(&egui::TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.y)
            .max(ui.spacing().interact_size.y);
        ui.spacing_mut().interact_size.y = grid_row_h;
        let max_trig_chars = visible_indices
            .iter()
            .map(|&i| list[i].trigger.chars().count() + 2)
            .max()
            .unwrap_or(6);
        let trig_est_w = ((max_trig_chars as f32) * 7.2 + 4.0).clamp(48.0, 96.0);
        let reserved_cols_w = trig_est_w
            + if show_scope_col { 86.0 } else { 0.0 }
            + if has_lights { 90.0 } else { 0.0 }
            + if has_presses { 60.0 } else { 0.0 }
            + if has_switches { 54.0 } else { 0.0 }
            + 24.0
            + 6.0 * (num_cols.saturating_sub(1) as f32);
        let action_max_w = (ui.available_width() - reserved_cols_w).max(80.0);

        egui::Grid::new(ui.id().with(("openrig-mapping-rows-grid", grid_salt)))
            .num_columns(num_cols)
            .spacing([6.0, 4.0])
            .min_row_height(grid_row_h)
            .with_row_color(move |row, _| {
                if pressed_vis_row == Some(row) {
                    Some(color.gamma_multiply(0.28))
                } else if row % 2 == 1 {
                    Some(Color32::from_white_alpha(6))
                } else {
                    None
                }
            })
            .show(ui, |ui| {
                for &i in &visible_indices {
                    let m = &list[i];
                    let overridden = extra.as_ref().is_some_and(|x| x.row_overridden.get(i).copied().unwrap_or(false));
                    let scope_tag = extra.as_ref().and_then(|x| x.row_scopes.get(i).cloned()).flatten();
                    let trig_col = if overridden { theme::MUTED } else { color };
                    let act_col = if overridden { theme::MUTED } else { theme::TEXT };

                    ui.label(
                        RichText::new(format!("[{}]", m.trigger))
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(trig_col),
                    );

                    ui.allocate_ui_with_layout(
                        egui::vec2(action_max_w, grid_row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let note = app_only(i);
                            let tags_w = if overridden { 58.0 } else { 0.0 }
                                + if note.is_some() { 48.0 } else { 0.0 };
                            let label_w = (action_max_w - tags_w).max(24.0).min(action_max_w);
                            ui.allocate_ui_with_layout(
                                egui::vec2(label_w, grid_row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("→ {}", m.action)).size(11.5).color(act_col),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&m.action);
                                },
                            );
                            if overridden && ui.available_width() >= 48.0 {
                                ui.label(RichText::new("overridden").size(10.0).color(theme::WARN))
                                    .on_hover_text("Shadowed on the selected preset by a per-preset mapping on the same MIDI control.");
                            }
                            if let Some(note) = note {
                                if ui.available_width() >= 40.0 {
                                    ui.label(RichText::new("app only").size(10.0).color(theme::WARN))
                                        .on_hover_text(note);
                                }
                            }
                        },
                    );

                    if show_scope_col {
                        if let Some(Some(slot_ref)) = extra
                            .as_deref_mut()
                            .filter(|_| !scope_options.is_empty())
                            .and_then(|x| x.row_scope_edit.get_mut(i))
                        {
                            let sel_txt = short_scope_label(*slot_ref, &scope_options);
                            let sel_col = if slot_ref.is_some() { theme::CYAN } else { theme::TEXT };
                            egui::ComboBox::from_id_salt(("openrig-pill-scope", grid_salt, i))
                                .selected_text(RichText::new(sel_txt).size(10.5).color(sel_col))
                                .width(78.0)
                                .show_ui(ui, |ui| {
                                    for (opt_slot, opt_lbl) in &scope_options {
                                        ui.selectable_value(slot_ref, *opt_slot, opt_lbl);
                                    }
                                })
                                .response
                                .on_hover_text("Change whether this mapping runs globally on every preset or only on one specific preset.");
                        } else {
                            match scope_tag.as_deref() {
                                Some(lbl) => {
                                    ui.label(RichText::new(lbl).size(10.5).strong().color(theme::CYAN))
                                        .on_hover_text(format!("Per-preset mapping: active only on {lbl} (overrides Global on the same control)."));
                                }
                                None => {
                                    ui.label(RichText::new("Global").size(10.5).color(theme::MUTED))
                                        .on_hover_text("Global mapping: navigation and panel controls always stay Global so switching presets never strands them.");
                                }
                            }
                        }
                    }

                    if has_lights {
                        if let Some(l) = extra.as_deref_mut() {
                            let hint = l.hint.clone();
                            if let Some(Some(light)) = l.lights.get_mut(i) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    ui.spacing_mut().interact_size.x = 28.0;
                                    ui.label(RichText::new("light").size(10.5).color(theme::MUTED)).on_hover_text(&hint);
                                    ui.add(egui::DragValue::new(&mut light.on).range(0..=127).speed(0.2))
                                        .on_hover_text(format!("Value sent to the control's light while this function is on.\n{hint}"));
                                    ui.add(egui::DragValue::new(&mut light.off).range(0..=127).speed(0.2))
                                        .on_hover_text(format!("Value sent while it is off (0 is usually dark).\n{hint}"));
                                });
                            } else {
                                ui.label("");
                            }
                        } else {
                            ui.label("");
                        }
                    }

                    if has_presses {
                        if let Some(Some(p)) = extra.as_deref_mut().and_then(|x| x.presses.get_mut(i)) {
                            egui::ComboBox::from_id_salt(("openrig-pill-press", grid_salt, i))
                                .selected_text(RichText::new(short_press(*p)).size(10.5))
                                .width(52.0)
                                .show_ui(ui, |ui| {
                                    for q in Press::ALL {
                                        ui.selectable_value(p, q, q.label());
                                    }
                                })
                                .response
                                .on_hover_text(
                                    "When it runs: on the press, on a tap (let go within 0.6 s) or on a 0.6 s hold.\nOne button can tap one function and hold another (e.g. tap tempo / tuner).\nTap and hold need a momentary button (it sends a release).",
                                );
                        } else {
                            ui.label("");
                        }
                    }

                    if has_switches {
                        if let Some(Some(by_value)) = switches.as_deref_mut().and_then(|sw| sw.get_mut(i)) {
                            let r = ui
                                .add(
                                    egui::Button::new(RichText::new("by value").size(10.5))
                                        .selected(*by_value)
                                        .min_size(egui::vec2(0.0, grid_row_h)),
                                )
                                .on_hover_text(
                                    "On/Off by value: 127 (or a held note) turns it on, 0 turns it off. For latching switches, which send 127 on one press and 0 on the next.\nOff: every press flips it.",
                                );
                            if r.clicked() {
                                *by_value = !*by_value;
                            }
                        } else {
                            ui.label("");
                        }
                    }

                    if ui
                        .add(egui::Button::new("×").min_size(egui::vec2(20.0, grid_row_h)))
                        .on_hover_text("Remove this mapping")
                        .clicked()
                    {
                        *picked = Some(forget(i));
                    }

                    ui.end_row();
                }
            });
    });
}

/// The "Quick setup" rows of the MIDI pill: each set with its channel and an Apply button, and a
/// fold-out listing exactly what it maps.
fn quick_maps(ui: &mut egui::Ui, q: &mut QuickMaps) {
    ui.label(RichText::new("Quick setup").size(11.5).strong());
    for (i, item) in q.items.iter().enumerate() {
        let ch_id = ui.id().with(("openrig-quick-map-ch", &item.label));
        let mut ch: Option<u8> = ui.data(|d| d.get_temp(ch_id)).unwrap_or(Some(0));
        let button_h = ui.text_style_height(&egui::TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.y;
        let row_h = crate::widgets::choice_row_height(ui).max(button_h);
        let mut add = |ui: &mut egui::Ui| {
            ui.spacing_mut().interact_size.y = row_h;
            ui.label(RichText::new(&item.label).size(11.5));
            let ch_text = |c: Option<u8>| {
                c.map(|c| format!("ch {}", c + 1))
                    .unwrap_or_else(|| "any channel".into())
            };
            egui::ComboBox::from_id_salt(ch_id)
                .selected_text(ch_text(ch))
                .width(96.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut ch, None, ch_text(None));
                    for c in 0..16u8 {
                        ui.selectable_value(&mut ch, Some(c), ch_text(Some(c)));
                    }
                });
            if ui
                .add(egui::Button::new("Apply").min_size(egui::vec2(0.0, row_h)))
                .clicked()
            {
                q.picked = Some((i, ch));
            }
        };
        // A phone wraps the row rather than running off the screen.
        let layout = crate::layout::get(ui.ctx());
        if layout.compact() || layout.touch {
            ui.horizontal_wrapped(|ui| add(ui));
        } else {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| add(ui),
            );
        }
        ui.data_mut(|d| d.insert_temp(ch_id, ch));
        egui::CollapsingHeader::new(RichText::new("What it maps").size(10.5).color(theme::MUTED))
            .id_salt(("openrig-quick-map-detail", &item.label))
            .show(ui, |ui| {
                for line in &item.detail {
                    ui.label(RichText::new(line).monospace().size(10.5));
                }
                if !item.note.is_empty() {
                    ui.label(RichText::new(&item.note).size(10.5).color(theme::MUTED));
                }
            });
    }
}

/// "MIDI · <device> (n)" and "Keys (n)", each opening the list of its mappings.
pub fn mapping_pills(ui: &mut egui::Ui, s: &MappingSummary) -> Option<PillAction> {
    mapping_pills_with_memory(ui, s, None)
}

/// [`mapping_pills`] for hardware that stores MIDI mappings itself: the MIDI pill also says how
/// much of that memory is used ("12/64 on pedal"), and marks the mappings that only work while
/// the app runs.
pub fn mapping_pills_with_memory(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
) -> Option<PillAction> {
    mapping_pills_with_lights(ui, s, mem, None)
}

/// [`mapping_pills_with_memory`] with live MIDI rows: each can set the values sent back to the
/// control's light on the controller (pad colours; `extra.lights` is edited in place, so the caller
/// sees a change by comparing it with what it passed in), and the control just pressed on the
/// controller is highlighted (or named, when it isn't mapped).
pub fn mapping_pills_with_lights(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    extra: Option<&mut MidiRows>,
) -> Option<PillAction> {
    mapping_pills_with_switches(ui, s, mem, extra, None)
}

/// [`mapping_pills_with_lights`] where each MIDI row to something that is on or off (bypass, an
/// effect...) can follow the controller's value instead of flipping on every press, for latching
/// switches: `switches[i]` is row `i`'s setting (`None` for rows without on/off), edited in place.
pub fn mapping_pills_with_switches(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    extra: Option<&mut MidiRows>,
    switches: Option<&mut [Option<bool>]>,
) -> Option<PillAction> {
    mapping_pills_full(ui, s, mem, extra, switches, None)
}

/// [`mapping_pills_with_switches`] with one-click sets of mappings in the MIDI pill (see
/// [`QuickMap`]): `quick.picked` is set when the user applies one.
pub fn mapping_pills_full(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    extra: Option<&mut MidiRows>,
    switches: Option<&mut [Option<bool>]>,
    quick: Option<&mut QuickMaps>,
) -> Option<PillAction> {
    mapping_pills_with_section(ui, s, mem, extra, switches, quick, None)
}

/// The app's own part of the MIDI menu (see [`mapping_pills_with_section`]): drawn into the open
/// menu, it returns `true` to close the menu (after an action that leaves it, e.g. opening a window).
pub type MidiMenuSection<'a> = &'a mut dyn FnMut(&mut egui::Ui) -> bool;

/// [`mapping_pills_full`] with a section of the app's own in the MIDI menu, above "Look for a
/// controller again", shown whether or not a controller is connected: e.g. a controller picker
/// when several are, or Bluetooth controllers ([`crate::bluetooth_panel`]).
pub fn mapping_pills_with_section(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    mut extra: Option<&mut MidiRows>,
    mut switches: Option<&mut [Option<bool>]>,
    mut quick: Option<&mut QuickMaps>,
    mut section: Option<MidiMenuSection>,
) -> Option<PillAction> {
    let mut picked = None;

    let on_device = mem
        .map(|m| format!(" · {}/{} on {}", m.used(), m.capacity, m.device))
        .unwrap_or_default();
    let midi_text = match (&s.midi_device, s.midi.len()) {
        (Some(d), 0) => format!("MIDI · {d}{on_device}"),
        (Some(d), n) => format!("MIDI · {d} ({n}){on_device}"),
        (None, _) => "No MIDI".to_string(),
    };
    let midi_color = match (&s.midi_device, mem) {
        (None, _) => theme::MUTED,
        (Some(_), Some(m)) if m.is_full() => theme::WARN,
        _ => theme::OK,
    };
    ui.menu_button(
        RichText::new(midi_text).size(12.0).color(midi_color),
        |ui| {
            let close = midi_body(
                ui,
                s,
                mem,
                extra.as_deref_mut(),
                switches.as_deref_mut(),
                quick.as_deref_mut(),
                section.as_mut(),
                &mut picked,
            );
            if close
                || picked.as_ref().is_some_and(|p| !p.keeps_list_open())
                || quick.as_ref().is_some_and(|q| q.picked.is_some())
            {
                ui.close_menu();
            }
            close_on_escape(ui);
        },
    )
    .response
    .on_hover_text("MIDI controller and its mappings · right-click any control to map it");

    let n = s.keys.len();
    // A touch screen shows Keys only once keys are mapped (a keyboard or page turner is in use).
    if n == 0 && crate::layout::get(ui.ctx()).touch {
        return picked;
    }
    let key_text = if n > 0 {
        format!("Keys ({n})")
    } else {
        "Keys".to_string()
    };
    let key_color = if n > 0 { theme::CYAN } else { theme::MUTED };
    ui.menu_button(RichText::new(key_text).size(12.0).color(key_color), |ui| {
        keys_body(ui, s, &mut picked);
        if picked.as_ref().is_some_and(|p| !p.keeps_list_open()) {
            ui.close_menu();
        }
        close_on_escape(ui);
    })
    .response
    .on_hover_text("Keyboard key mappings · right-click any control to bind a key");
    picked
}

/// What the MIDI pill's list holds, drawn into `ui` (a menu or the Controllers panel): how to map,
/// the device's memory, the default light, the mappings, Quick setup, displays, export / import,
/// clear, the app's `section` and "Look for a controller again". Returns `true` when the section
/// asks to close (it opened a window).
#[allow(clippy::too_many_arguments)]
pub(crate) fn midi_body(
    ui: &mut egui::Ui,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    mut extra: Option<&mut MidiRows>,
    mut switches: Option<&mut [Option<bool>]>,
    mut quick: Option<&mut QuickMaps>,
    section: Option<&mut MidiMenuSection>,
    picked: &mut Option<PillAction>,
) -> bool {
    if s.midi_device.is_some() {
        let how = crate::layout::get(ui.ctx()).hint(
            "Right-click any preset, block, knob or button → Learn MIDI… or Assign MIDI manually…",
            "Long-press any preset, block, knob or button → Learn MIDI… or Assign MIDI manually…",
        );
        ui.label(RichText::new(how).size(11.5).color(theme::MUTED));
        if let Some(m) = mem {
            let text = format!(
                "{} of {} mappings stored on the {}: these work without the computer.",
                m.used(),
                m.capacity,
                m.device
            );
            ui.label(RichText::new(text).size(11.5).color(if m.is_full() {
                theme::WARN
            } else {
                theme::MUTED
            }));
        }
        if let Some(x) = extra.as_deref_mut() {
            let hint = x.hint.clone();
            if let Some(d) = x.default_light.as_mut() {
                let mut apply = false;
                let row_h = ui.spacing().interact_size.y;
                let layout = crate::layout::get(ui.ctx());
                let mut draw_default_light = |ui: &mut egui::Ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new("Default light").size(11.5)).on_hover_text(format!(
                        "Used by every mapping that has no light values of its own.\n{hint}"
                    ));
                    ui.label(RichText::new("on").size(10.5).color(theme::MUTED));
                    ui.add(egui::DragValue::new(&mut d.on).range(0..=127).speed(0.2));
                    ui.label(RichText::new("off").size(10.5).color(theme::MUTED));
                    ui.add(egui::DragValue::new(&mut d.off).range(0..=127).speed(0.2));
                    apply = ui
                        .add(egui::Button::new(RichText::new("Apply to all").size(11.0)).min_size(egui::vec2(0.0, row_h)))
                        .on_hover_text("Every mapping goes back to the default light (removes the values set per mapping).")
                        .clicked();
                };
                if layout.compact() || layout.touch {
                    ui.horizontal_wrapped(|ui| draw_default_light(ui));
                } else {
                    ui.horizontal(|ui| draw_default_light(ui));
                }
                x.apply_default_to_all |= apply;
            }
        }
        if let Some(act) = extra.as_ref().and_then(|x| x.activity.as_ref()) {
            show_midi_activity_strip(ui, act);
        } else if let Some(name) = extra.as_ref().and_then(|x| x.pressed_unmapped.as_ref()) {
            ui.label(
                RichText::new(format!("Just pressed: {name} · not mapped"))
                    .size(11.5)
                    .color(theme::WARN),
            );
        }
        if !s.midi.is_empty() {
            ui.separator();
            if let Some(f) = extra.as_deref_mut().and_then(|x| x.filter.as_mut()) {
                let layout = crate::layout::get(ui.ctx());
                let wrapped = layout.compact() || layout.touch;
                let button_h = ui.text_style_height(&egui::TextStyle::Button)
                    + 2.0 * ui.spacing().button_padding.y;
                let row_h = crate::widgets::choice_row_height(ui).max(button_h);
                let draw_pills = |ui: &mut egui::Ui, scope: &mut MidiScopeKind| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().interact_size.y = row_h;
                    ui.label(RichText::new("Show:").size(11.0).color(theme::MUTED));
                    for (kind, lbl) in [
                        (MidiScopeKind::All, "All"),
                        (MidiScopeKind::Global, "Global"),
                        (MidiScopeKind::PerPreset, "Per-preset"),
                    ] {
                        let resp = ui.add(
                            egui::Button::new(RichText::new(lbl).size(11.0))
                                .selected(*scope == kind)
                                .min_size(egui::vec2(0.0, row_h)),
                        );
                        if resp.clicked() {
                            *scope = kind;
                        }
                    }
                };
                let draw_preset = |ui: &mut egui::Ui, f: &mut MidiFilter| {
                    let cur_label = f
                        .preset_options
                        .iter()
                        .find(|(slot, _)| *slot == f.preset)
                        .map(|(_, s)| s.as_str())
                        .unwrap_or("All presets");
                    crate::widgets::dynamic_combo_box(ui, "openrig-midi-preset-filter", f.preset_options.len())
                        .selected_text(RichText::new(cur_label).size(11.0))
                        .fit_width(ui, 136.0)
                        .show_ui(ui, |ui| {
                            for (slot, lbl) in &f.preset_options {
                                ui.selectable_value(&mut f.preset, *slot, lbl);
                            }
                        });
                };
                if wrapped {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| draw_pills(ui, &mut f.scope),
                    );
                    if f.preset_options.len() > 1 {
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().interact_size.y = row_h;
                                ui.label(RichText::new("Preset:").size(11.0).color(theme::MUTED));
                                draw_preset(ui, f);
                            },
                        );
                    }
                } else {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            draw_pills(ui, &mut f.scope);
                            if f.preset_options.len() > 1 {
                                ui.add_space(6.0);
                                draw_preset(ui, f);
                            }
                        },
                    );
                }
                ui.add_space(4.0);
            }
            let app_only = |i: usize| {
                let m = mem?;
                (!m.stored.get(i).copied().unwrap_or(true)).then(|| {
                    format!(
                        "Not stored on the {0} (its memory is full, or the {0} can't do this by itself): works only while this app is running.",
                        m.device
                    )
                })
            };
            rows(
                ui,
                "midi",
                &s.midi,
                theme::CYAN,
                PillAction::ForgetMidi,
                app_only,
                extra.as_deref_mut(),
                switches.as_deref_mut(),
                picked,
            );
            ui.separator();
        }
        if let Some(q) = quick.as_deref_mut().filter(|q| !q.items.is_empty()) {
            quick_maps(ui, q);
            ui.separator();
        }
        if s.midi_displays
            && ui
                .button("Send to controller displays…")
                .on_hover_text("Send the preset name, its number and on/off states to controllers with a display or lights, on any MIDI output.")
                .clicked()
        {
            *picked = Some(PillAction::ControllerDisplays);
        }
        if s.midi_files {
            if ui.button("Export mappings…").clicked() {
                *picked = Some(PillAction::ExportMidi);
            }
            if ui.button("Import mappings…").clicked() {
                *picked = Some(PillAction::ImportMidi);
            }
        }
        if !s.midi.is_empty() && ui.button("Clear all MIDI mappings").clicked() {
            *picked = Some(PillAction::ClearMidi);
        }
    }
    let mut close = false;
    if let Some(section) = section {
        if s.midi_device.is_some() {
            ui.separator();
        }
        close = section(ui);
        ui.separator();
    }
    if ui.button("Look for a controller again").clicked() {
        *picked = Some(PillAction::ReconnectMidi);
    }
    close
}

/// Compact live MIDI input monitor strip inside the Controllers -> MIDI section.
fn show_midi_activity_strip(ui: &mut egui::Ui, act: &MidiInputActivity) {
    let active = act.flash || !act.held.is_empty();
    let dot_col = if active {
        theme::OK
    } else if act.last_message.is_some() {
        theme::CYAN.gamma_multiply(0.8)
    } else {
        theme::MUTED.gamma_multiply(0.45)
    };
    let border_col = if active {
        theme::OK.gamma_multiply(0.75)
    } else {
        theme::LINE
    };
    let compact = crate::layout::get(ui.ctx()).compact();
    let resp = egui::Frame::NONE
        .fill(theme::CARD)
        .stroke(egui::Stroke::new(1.0_f32, border_col))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(0.0));
            let draw_line = |ui: &mut egui::Ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 4.0, dot_col);
                match act.last_message.as_deref() {
                    None => {
                        ui.label(
                            RichText::new("Live input: listening... (press a button or move a slider)")
                                .size(11.5)
                                .color(theme::MUTED),
                        );
                    }
                    Some(msg) => {
                        ui.label(RichText::new("Last input:").size(11.0).color(theme::MUTED));
                        ui.label(
                            RichText::new(msg)
                                .size(11.5)
                                .strong()
                                .color(if active { theme::OK } else { theme::TEXT }),
                        );
                        if let Some(val) = act.value {
                            let (bar_rect, _) =
                                ui.allocate_exact_size(egui::vec2(48.0, 14.0), egui::Sense::hover());
                            let track = egui::Rect::from_center_size(
                                bar_rect.center(),
                                egui::vec2(48.0, 7.0),
                            );
                            ui.painter().rect_filled(track, 3.0, theme::PANEL);
                            let frac = (val.min(127) as f32) / 127.0;
                            if frac > 0.0 {
                                let fill_w = (track.width() * frac).max(3.0);
                                let fill = egui::Rect::from_min_size(
                                    track.min,
                                    egui::vec2(fill_w, track.height()),
                                );
                                let fill_col = if active { theme::OK } else { theme::CYAN };
                                ui.painter().rect_filled(fill, 3.0, fill_col);
                            }
                        }
                        match act.mapped_to.as_deref() {
                            Some(target) => {
                                let label_txt = match act.source.as_deref() {
                                    Some(src) => format!("· {target} ({src})"),
                                    None => format!("· {target}"),
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(label_txt).size(11.0).color(theme::CYAN),
                                    )
                                    .truncate(),
                                );
                            }
                            None => {
                                let label_txt = match act.source.as_deref() {
                                    Some(src) => format!("· unmapped ({src})"),
                                    None => "· unmapped".to_string(),
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(label_txt).size(11.0).color(theme::WARN),
                                    )
                                    .truncate(),
                                );
                            }
                        }
                    }
                }
            };
            if compact {
                ui.horizontal_wrapped(|ui| draw_line(ui));
            } else {
                ui.horizontal(|ui| draw_line(ui));
            }
            if !act.held.is_empty() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(RichText::new("Held:").size(10.5).strong().color(theme::OK));
                    ui.label(
                        RichText::new(act.held.join(", "))
                            .size(11.0)
                            .color(theme::OK),
                    );
                });
            }
        })
        .response;
    resp.on_hover_text(
        "Shows every MIDI message received from your controller, even unmapped buttons and sliders. If nothing appears here when you press controls, click 'Look for a controller again' or replug the controller.",
    );
    ui.add_space(2.0);
}

/// What the Keys pill's list holds: how to map a key, the key mappings and "Clear all".
pub(crate) fn keys_body(ui: &mut egui::Ui, s: &MappingSummary, picked: &mut Option<PillAction>) {
    let how = crate::layout::get(ui.ctx()).hint(
        "Right-click any preset, block or button → Map Keyboard Key…",
        "Long-press any preset, block or button → Map Keyboard Key…",
    );
    ui.label(RichText::new(how).size(11.5).color(theme::MUTED));
    if !s.keys.is_empty() {
        ui.separator();
        rows(
            ui,
            "keys",
            &s.keys,
            theme::OK,
            PillAction::ForgetKey,
            |_| None,
            None,
            None,
            picked,
        );
        ui.separator();
        if ui.button("Clear all key mappings").clicked() {
            *picked = Some(PillAction::ClearKeys);
        }
    }
}

/// Asked before learning a MIDI mapping when the hardware's mapping memory is full: the mapping can
/// still be learned, but then works only while the app runs. `Some(true)` = learn it anyway,
/// `Some(false)` = cancel, `None` = still open.
pub fn device_memory_full_prompt(ctx: &egui::Context, mem: &DeviceMidiMemory) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("openrig-midi-memory-full")).show(ctx, |ui| {
        ui.set_width(crate::adaptive::dialog_width(ui.ctx(), 440.0));
        ui.heading(format!("The {}'s MIDI memory is full", mem.device));
        ui.add_space(6.0);
        ui.label(format!(
            "All {} mappings the {} stores are in use. A new mapping would work only while this app is \
             running on the computer, not when the {} is used on its own.",
            mem.capacity, mem.device, mem.device
        ));
        ui.label(
            RichText::new("To free a place, remove a mapping from the MIDI list in the top bar.")
                .size(11.5)
                .color(theme::MUTED),
        );
        ui.add_space(10.0);
        if ui.button(RichText::new("Learn it anyway (app only)").strong()).clicked() {
            answer = Some(true);
        }
        if ui.button("Cancel").clicked() {
            answer = Some(false);
        }
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    answer
}

/// A learned control that already runs other functions: asked before the learn changes anything.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SharedControlPrompt {
    /// The control, e.g. "CC 64 (ch 1)".
    pub control: String,
    /// What is being learned, e.g. "ToneX slot 2".
    pub function: String,
    /// What the control already runs (at least one).
    pub others: Vec<String>,
    /// The one function the control runs, when "tap = the new one, hold = that one" is offered.
    pub tap_hold: Option<String>,
}

/// The answer to [`shared_control_prompt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedControlChoice {
    /// The control runs only the new function.
    Replace,
    /// The control runs the new function along with the others.
    Add,
    /// A tap runs the new function, a hold the one it already ran ([`SharedControlPrompt::tap_hold`]).
    TapHold,
    Cancel,
}

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "Already runs X." for a control or message that runs other functions (`None` when it runs nothing).
pub fn already_runs_text(others: &[String]) -> Option<String> {
    (!others.is_empty()).then(|| format!("Already runs {}.", and_list(others)))
}

/// Asked when a learn lands on a control that already runs something: replace it (the default, and
/// Enter), add to it, split tap / hold, or cancel (Esc). `None` while it's open.
pub fn shared_control_prompt(
    ctx: &egui::Context,
    p: &SharedControlPrompt,
) -> Option<SharedControlChoice> {
    let mut answer = None;
    let others = and_list(&p.others);
    let modal = egui::Modal::new(egui::Id::new("openrig-midi-shared-control")).show(ctx, |ui| {
        ui.set_width(crate::adaptive::dialog_width(ui.ctx(), 440.0));
        ui.heading(format!("{} is already assigned", p.control));
        ui.add_space(6.0);
        ui.label(format!("It runs {others}. What should it run now?"));
        ui.add_space(10.0);
        let wide = |ui: &mut egui::Ui, text: RichText| {
            ui.add_sized([ui.available_width(), 28.0], egui::Button::new(text))
        };
        if wide(
            ui,
            RichText::new(format!("Replace: run only {}", p.function)).strong(),
        )
        .on_hover_text(format!("{others} stops running on {}.", p.control))
        .clicked()
            || ui.input(|i| i.key_pressed(egui::Key::Enter))
        {
            answer = Some(SharedControlChoice::Replace);
        }
        let both = if p.others.len() == 1 {
            "both"
        } else {
            "all of them"
        };
        if wide(ui, RichText::new(format!("Add: run {both}")))
            .on_hover_text(format!(
                "{} runs {others} and {} together.",
                p.control, p.function
            ))
            .clicked()
        {
            answer = Some(SharedControlChoice::Add);
        }
        if let Some(hold) = &p.tap_hold {
            if wide(
                ui,
                RichText::new(format!("Tap: {}  ·  Hold: {hold}", p.function)),
            )
            .on_hover_text("A quick press runs the first, holding it 0.6 s runs the second.")
            .clicked()
            {
                answer = Some(SharedControlChoice::TapHold);
            }
        }
        ui.add_space(4.0);
        if ui.button("Cancel").clicked() {
            answer = Some(SharedControlChoice::Cancel);
        }
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(SharedControlChoice::Cancel);
    }
    answer
}

/// What a control does with its MIDI message, for the "Assign MIDI manually" dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiRole {
    /// Acts on a press (select a preset, tap tempo…).
    Button,
    /// Something that is on or off: can follow the value instead of flipping on every press.
    Switch,
    /// A knob or fader: the value 0..127 sets it.
    Knob,
}

/// The "Assign MIDI manually" dialog, kept by the app while it is open.
#[derive(Debug, Clone, PartialEq)]
pub struct ManualMidiDialog {
    /// What is being mapped, e.g. "ToneX bypass on/off".
    pub function: String,
    pub role: MidiRole,
    /// The messages it can take ([`MappingInfo::midi_manual`]).
    pub kinds: Vec<MidiKind>,
    /// What is typed in so far: the current mapping, or a suggestion.
    pub value: ManualMidi,
    /// Optional active preset label (e.g. "Preset 01") enabling the Global vs Per-preset Scope row.
    pub preset_label: Option<String>,
    /// When `preset_label` is `Some`: `true` = assign to this preset only, `false` = Global.
    pub for_preset: bool,
}

/// What the app says about the assignment typed in so far (recomputed every frame).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ManualMidiNotes {
    /// The other functions this message already runs, e.g. "ToneX tuner on/off" (counting a
    /// mapping on any channel and one on this exact channel as the same message). A control may run
    /// several: the dialog then asks to replace them (the default) or add this one so they all run.
    pub also_runs: Vec<String>,
    /// Anything else worth knowing about this message on the hardware.
    pub warning: Option<String>,
}

/// How the "Assign MIDI manually" dialog was closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualMidiOutcome {
    /// Map it; whatever else the message runs keeps running too.
    Assign(ManualMidi),
    /// Map it, and the message stops running anything else ([`ManualMidiNotes::also_runs`]).
    Replace(ManualMidi),
    Cancel,
}

/// "Also runs X: both will run." for [`ManualMidiNotes::also_runs`] (`None` when it runs nothing else).
pub fn also_runs_text(also_runs: &[String]) -> Option<String> {
    match also_runs {
        [] => None,
        [_] => Some(format!("Also runs {}: both will run.", and_list(also_runs))),
        _ => Some(format!(
            "Also runs {}: all of them will run.",
            and_list(also_runs)
        )),
    }
}

/// Note name with middle C (60) = C4.
fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[(n % 12) as usize], n as i32 / 12 - 1)
}

/// What the controller has to send for `v`, in words, and the message bytes.
pub fn manual_midi_recipe(v: &ManualMidi, role: MidiRole) -> (String, String) {
    let ch = match v.channel {
        Some(c) => format!("on channel {}", c + 1),
        None => "on any channel".to_string(),
    };
    let nib = v
        .channel
        .map(|c| format!("{c:X}"))
        .unwrap_or_else(|| "n".into());
    let n = v.number & 0x7f;
    let follow = role == MidiRole::Switch && v.by_value;
    let timed = match v.press {
        _ if follow || role == MidiRole::Knob || !v.kind.has_release() => None,
        Press::Any => None,
        Press::Tap => Some("a tap (let go within 0.6 s) runs it, on the release"),
        Press::Hold => Some("holding it 0.6 s runs it"),
    };
    match v.kind {
        MidiKind::Cc => {
            let what = match (role, follow, timed) {
                (MidiRole::Knob, _, _) => "its value 0–127 sets it".to_string(),
                (_, true, _) => "value 127 = on, 0 = off (latching), or 127 while held and 0 on release (momentary)".into(),
                (_, _, Some(t)) => format!("127 while held, 0 on release (a momentary button): {t}"),
                _ => "value 127 for each press (anything from 64 counts; the release is ignored)".into(),
            };
            let val = if role == MidiRole::Knob { "vv" } else { "7F" };
            (format!("CC {n} {ch} · {what}"), format!("B{nib} {n:02X} {val}"))
        }
        MidiKind::Note => {
            let what = match (follow, timed) {
                (true, _) => "on while held (Note On), off on release (Note Off)".to_string(),
                (_, Some(t)) => format!("Note On while held, Note Off on release: {t}"),
                _ => "each Note On is a press (the Note Off is ignored)".to_string(),
            };
            (format!("Note {n} ({}) {ch} · {what}", note_name(n)), format!("9{nib} {n:02X} 7F"))
        }
        MidiKind::Program => (
            format!("Program Change {n} {ch} · each one is a press (on controllers that count from 1: program {})", n as u16 + 1),
            format!("C{nib} {n:02X}"),
        ),
        MidiKind::Mmc => (
            format!("{} (MIDI Machine Control, any device id) · each one is a press", openrig_midi::mmc::label(n)),
            format!("F0 7F 7F 06 {n:02X} F7"),
        ),
    }
}

/// Draws the "Assign MIDI manually" dialog. `notes` describe `d.value` (the app recomputes them each
/// frame). `None` while it stays open.
pub fn manual_midi_dialog(
    ctx: &egui::Context,
    d: &mut ManualMidiDialog,
    notes: &ManualMidiNotes,
) -> Option<ManualMidiOutcome> {
    let mut outcome = None;
    let modal = egui::Modal::new(egui::Id::new("openrig-manual-midi")).show(ctx, |ui| {
        ui.set_width(crate::adaptive::dialog_width(ui.ctx(), 480.0));
        ui.heading("Assign MIDI");
        ui.label(RichText::new(&d.function).strong().color(theme::CYAN));
        ui.add_space(8.0);
        if !d.kinds.contains(&d.value.kind) {
            d.value.kind = d.kinds.first().copied().unwrap_or(MidiKind::Cc);
        }
        if d.value.kind == MidiKind::Mmc && !openrig_midi::mmc::COMMANDS.contains(&d.value.number) {
            d.value.number = openrig_midi::mmc::COMMANDS[0];
        }
        let kinds = |ui: &mut egui::Ui, d: &mut ManualMidiDialog| {
            for &k in &d.kinds {
                ui.selectable_value(&mut d.value.kind, k, k.name());
            }
        };
        let compact = crate::layout::get(ui.ctx()).compact();
        let mut grid = egui::Grid::new("openrig-manual-midi-grid").num_columns(2).spacing([14.0, 8.0]);
        if compact {
            // A phone: the message kinds over the grid, wrapping; the grid stops at the sheet's edge.
            ui.label("Message");
            ui.horizontal_wrapped(|ui| kinds(ui, d));
            ui.add_space(4.0);
            grid = grid.max_col_width(ui.available_width() - 110.0);
        }
        grid.show(ui, |ui| {
            if let Some(pl) = &d.preset_label {
                ui.label("Scope");
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut d.for_preset, false, "Global (all presets)")
                        .on_hover_text("Applies on every preset unless overridden by a per-preset mapping on the same control.");
                    ui.selectable_value(&mut d.for_preset, true, format!("This preset ({pl})"))
                        .on_hover_text(format!("Active only on {pl}. Overrides any Global mapping on the same control while {pl} is selected."));
                });
                ui.end_row();
            }
            if !compact {
                ui.label("Message");
                ui.horizontal(|ui| kinds(ui, d));
                ui.end_row();
            }

            if d.value.kind == MidiKind::Mmc {
                ui.label("Device");
                ui.label(RichText::new("Any").color(theme::MUTED))
                    .on_hover_text("An MMC command names the device that should obey (7F = all). OpenRig answers every one.");
                ui.end_row();

                ui.label(d.value.kind.number_name());
                egui::ComboBox::from_id_salt("openrig-manual-midi-mmc")
                    .selected_text(openrig_midi::mmc::name(d.value.number))
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        for cmd in openrig_midi::mmc::COMMANDS {
                            ui.selectable_value(&mut d.value.number, cmd, openrig_midi::mmc::name(cmd));
                        }
                    });
                ui.end_row();
            } else {
            ui.label("Channel");
            let ch_text = |c: Option<u8>| c.map(|c| (c + 1).to_string()).unwrap_or_else(|| "Any (omni)".into());
            egui::ComboBox::from_id_salt("openrig-manual-midi-ch")
                .selected_text(ch_text(d.value.channel))
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.value.channel, None, ch_text(None))
                        .on_hover_text("Answers this message on every channel");
                    for c in 0..16u8 {
                        ui.selectable_value(&mut d.value.channel, Some(c), ch_text(Some(c)));
                    }
                });
            ui.end_row();

            ui.label(d.value.kind.number_name());
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut d.value.number).range(0..=127).speed(0.25));
                let n = d.value.number;
                match d.value.kind {
                    MidiKind::Note => {
                        ui.label(RichText::new(note_name(n)).color(theme::MUTED))
                            .on_hover_text("With middle C (60) = C4. Some brands call 60 C3.");
                    }
                    MidiKind::Program => {
                        ui.label(RichText::new(format!("= {} on controllers that count from 1", n as u16 + 1)).color(theme::MUTED));
                    }
                    MidiKind::Cc | MidiKind::Mmc => {}
                }
            });
            ui.end_row();
            }

            if !d.value.kind.has_release() {
                d.value.by_value = false;
            }
            if !d.value.kind.has_release() || d.role == MidiRole::Knob || (d.role == MidiRole::Switch && d.value.by_value) {
                d.value.press = Press::Any;
            }
            if d.role == MidiRole::Switch && d.value.kind.has_release() {
                ui.label("Behaviour");
                ui.vertical(|ui| {
                    ui.radio_value(&mut d.value.by_value, false, "Toggle: each press flips it on or off");
                    ui.radio_value(&mut d.value.by_value, true, "Follow the value: 64–127 on, 0–63 off")
                        .on_hover_text(
                            "For latching switches (127 on one press, 0 on the next) and for momentary \
                             hold-to-engage buttons (127 while held, 0 on release).",
                        );
                });
                ui.end_row();
            }
            if d.role != MidiRole::Knob && d.value.kind.has_release() && !(d.role == MidiRole::Switch && d.value.by_value) {
                ui.label("Runs on");
                ui.horizontal(|ui| {
                    for p in Press::ALL {
                        let hint = match p {
                            Press::Any => "At once, on every press.",
                            Press::Tap => "When the button is let go within 0.6 s. Give the same button a Hold to do two things with it.",
                            Press::Hold => "Once the button has been held 0.6 s. A tap on it can run something else.",
                        };
                        ui.selectable_value(&mut d.value.press, p, p.label()).on_hover_text(hint);
                    }
                });
                ui.end_row();
            }
        });

        ui.add_space(8.0);
        let (words, bytes) = manual_midi_recipe(&d.value, d.role);
        egui::Frame::new().fill(theme::CARD).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Set your controller to send").size(11.5).color(theme::MUTED));
            ui.label(RichText::new(words).size(12.5));
            ui.label(RichText::new(bytes).monospace().size(11.5).color(theme::MUTED))
                .on_hover_text("The MIDI bytes, in hexadecimal (n = any channel, vv = the value)");
        });
        if !d.value.kind.has_release() && d.role == MidiRole::Switch {
            let what = if d.value.kind == MidiKind::Mmc { "An MMC command" } else { "A program change" };
            ui.label(RichText::new(format!("{what} has no release: each one flips it.")).size(11.5).color(theme::MUTED));
        }
        if let Some(t) = already_runs_text(&notes.also_runs) {
            ui.label(RichText::new(format!("{t} Replace it, or add this one so they run together?")).size(11.5).color(theme::WARN));
        }
        if let Some(w) = &notes.warning {
            ui.label(RichText::new(w).size(11.5).color(theme::WARN));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if notes.also_runs.is_empty() {
                if ui.button(RichText::new("Assign").strong()).clicked() || enter {
                    outcome = Some(ManualMidiOutcome::Assign(d.value));
                }
            } else {
                if ui
                    .button(RichText::new("Replace").strong())
                    .on_hover_text("This message then runs only this function: the others lose this mapping.")
                    .clicked()
                    || enter
                {
                    outcome = Some(ManualMidiOutcome::Replace(d.value));
                }
                let both = if notes.also_runs.len() == 1 { "both" } else { "all" };
                if ui.button(format!("Add: {both} run")).on_hover_text("This message runs this function too, along with the others.").clicked() {
                    outcome = Some(ManualMidiOutcome::Assign(d.value));
                }
            }
            if ui.button("Cancel").clicked() {
                outcome = Some(ManualMidiOutcome::Cancel);
            }
        });
    });
    if modal.should_close() && outcome.is_none() {
        outcome = Some(ManualMidiOutcome::Cancel);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_one_mapping_keeps_its_list_open_for_the_next() {
        assert!(PillAction::ForgetMidi(0).keeps_list_open());
        assert!(PillAction::ForgetKey(3).keeps_list_open());
        for closes in [
            PillAction::ClearMidi,
            PillAction::ClearKeys,
            PillAction::ImportMidi,
            PillAction::ReconnectMidi,
        ] {
            assert!(!closes.keeps_list_open(), "{closes:?}");
        }
    }

    #[test]
    fn the_dialog_says_every_function_a_message_also_runs() {
        assert_eq!(also_runs_text(&[]), None);
        assert_eq!(
            also_runs_text(&["Tuner".into()]).as_deref(),
            Some("Also runs Tuner: both will run.")
        );
        assert_eq!(
            also_runs_text(&["Tuner".into(), "Bypass".into(), "Trails".into()]).as_deref(),
            Some("Also runs Tuner, Bypass and Trails: all of them will run.")
        );
        assert_eq!(already_runs_text(&[]), None);
        assert_eq!(
            already_runs_text(&["Tuner".into(), "Bypass".into()]).as_deref(),
            Some("Already runs Tuner and Bypass.")
        );
    }

    /// Draws buttons A and B (B `offset` lower) with mapping menus, B's shown open; returns the
    /// "Learn MIDI…" item's rect, if drawn, and B's rect.
    fn frame(ctx: &egui::Context, t: f64, offset: f32) -> (Option<egui::Rect>, egui::Rect) {
        let info = MappingInfo {
            midi_connected: true,
            ..Default::default()
        };
        let mut item = None;
        let mut b_rect = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            time: Some(t),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let a = ui.button("A");
                ui.add_space(offset);
                let b = ui.button("B");
                b_rect = b.rect;
                show_context_menu_open(&b);
                attach_mapping_menu(&a, &info, |_| {});
                attach_mapping_menu(&b, &info, |ui| {
                    item = Some(ui.button("item").rect);
                });
                assert!(!a.context_menu_opened());
            });
        });
        (item, b_rect)
    }

    #[test]
    fn a_scene_shows_a_context_menu_open_without_a_click() {
        let ctx = egui::Context::default();
        assert!(
            frame(&ctx, 0.0, 20.0).0.is_some(),
            "the menu is drawn on the first frame (egui sizes it unseen)"
        );
        let (item, b) = frame(&ctx, 0.1, 20.0);
        let item = item.expect("and stays open");
        assert!(
            item.top() >= b.center().y - 1.0,
            "the menu opens at the control: {item:?} vs {b:?}"
        );
    }

    #[test]
    fn the_shown_menu_follows_its_control_when_the_layout_moves() {
        let ctx = egui::Context::default();
        let _ = frame(&ctx, 0.0, 20.0);
        let (item, b) = frame(&ctx, 0.1, 120.0);
        let (item2, _) = frame(&ctx, 0.2, 120.0);
        let item = item2.or(item).expect("still open");
        assert!(
            item.top() >= b.center().y - 1.0,
            "moved with B: {item:?} vs {b:?}"
        );
    }

    #[test]
    fn the_recipe_says_what_to_send() {
        let v = ManualMidi {
            kind: MidiKind::Cc,
            channel: Some(0),
            number: 20,
            by_value: false,
            press: Press::Any,
        };
        let (w, b) = manual_midi_recipe(&v, MidiRole::Button);
        assert!(w.starts_with("CC 20 on channel 1"), "{w}");
        assert_eq!(b, "B0 14 7F");
        let v = ManualMidi {
            kind: MidiKind::Note,
            channel: None,
            number: 60,
            by_value: true,
            press: Press::Hold,
        };
        let (w, b) = manual_midi_recipe(&v, MidiRole::Switch);
        assert!(
            w.contains("C4") && w.contains("any channel") && w.contains("held"),
            "{w}"
        );
        assert_eq!(b, "9n 3C 7F");
        let v = ManualMidi {
            kind: MidiKind::Program,
            channel: Some(15),
            number: 4,
            by_value: false,
            press: Press::Tap,
        };
        let (w, b) = manual_midi_recipe(&v, MidiRole::Button);
        assert!(w.contains("program 5"), "{w}");
        assert_eq!(b, "CF 04");
        let v = ManualMidi {
            kind: MidiKind::Cc,
            channel: Some(0),
            number: 80,
            by_value: false,
            press: Press::Hold,
        };
        let (w, _) = manual_midi_recipe(&v, MidiRole::Button);
        assert!(
            w.contains("momentary") && w.contains("0.6 s"),
            "a hold needs a release: {w}"
        );
        let v = ManualMidi {
            press: Press::Tap,
            kind: MidiKind::Note,
            ..v
        };
        assert!(manual_midi_recipe(&v, MidiRole::Switch)
            .0
            .contains("let go within 0.6 s"));
        assert_eq!(note_name(0), "C-1");
        assert_eq!(note_name(127), "G9");
        // An MMC transport command: no channel, no release, the universal real-time bytes.
        let v = ManualMidi {
            kind: MidiKind::Mmc,
            channel: None,
            number: 0x02,
            by_value: false,
            press: Press::Hold,
        };
        let (words, bytes) = manual_midi_recipe(&v, MidiRole::Button);
        assert_eq!(bytes, "F0 7F 7F 06 02 F7");
        assert!(
            words.starts_with("MMC Play")
                && words.contains("each one is a press")
                && !words.contains("0.6 s"),
            "{words}"
        );
        assert!(
            !MidiKind::Mmc.has_release()
                && !MidiKind::Program.has_release()
                && MidiKind::Cc.has_release()
        );
    }

    #[test]
    fn manual_assignment_works_with_no_controller() {
        let ctx = egui::Context::default();
        let info = MappingInfo {
            midi_manual: vec![MidiKind::Cc],
            midi: Some("CC 20".into()),
            ..Default::default()
        };
        let mut labels = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let b = ui.button("B");
                show_context_menu_open(&b);
                attach_mapping_menu(&b, &info, |_| {});
            });
        });
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let b = ui.button("B");
                attach_mapping_menu(&b, &info, |_| {});
            });
        });
        for shape in out.shapes {
            if let egui::epaint::Shape::Text(t) = shape.shape {
                labels.push(t.galley.text().to_string());
            }
        }
        assert!(
            labels.iter().any(|l| l == "Assign MIDI manually…"),
            "{labels:?}"
        );
        assert!(labels.iter().any(|l| l == "Forget MIDI"), "{labels:?}");
        assert!(!labels.iter().any(|l| l == "Learn MIDI…"), "{labels:?}");
    }

    #[test]
    fn controllers_midi_filter_and_rows_align_cleanly_on_desktop_and_phone() {
        let summary = MappingSummary {
            midi_device: Some("APC MINI".into()),
            midi: vec![
                MappingRow { trigger: "N 56".into(), action: "Slot 1".into() },
                MappingRow { trigger: "CC 114".into(), action: "Stereo Reverb · High Cut Extra Long Name".into() },
                MappingRow { trigger: "N 57".into(), action: "Scene 1".into() },
            ],
            keys: vec![
                MappingRow { trigger: "1".into(), action: "Select Preset 01".into() },
                MappingRow { trigger: "Space".into(), action: "Bypass".into() },
            ],
            ..Default::default()
        };
        let mem = DeviceMidiMemory {
            device: "pedal".into(),
            capacity: 64,
            stored: vec![true, false, false],
        };
        let make_extra = || MidiRows {
            lights: vec![
                Some(MidiLight { on: 2, off: 3 }),
                Some(MidiLight { on: 2, off: 3 }),
                Some(MidiLight { on: 2, off: 3 }),
            ],
            hint: "APC".into(),
            default_light: Some(MidiLight { on: 2, off: 3 }),
            presses: vec![Some(Press::Any), Some(Press::Any), Some(Press::Hold)],
            filter: Some(MidiFilter {
                scope: MidiScopeKind::All,
                preset_options: vec![(None, "All presets".into()), (Some(0), "Preset 01 (current)".into())],
                preset: None,
            }),
            row_scopes: vec![None, Some("Preset 01".into()), None],
            scope_options: vec![
                (None, "Global".into()),
                (Some(0), "Preset 01 (current)".into()),
                (Some(1), "Preset 02".into()),
            ],
            row_scope_edit: vec![None, Some(Some(0)), Some(None)],
            row_overridden: vec![false, true, true],
            row_visible: vec![true, true, true],
            ..Default::default()
        };

        // Desktop with real theme: filter bar shares one midline, MIDI + Keys grids do not clash,
        // and all 7 columns (with overridden + app only + long labels) stay inside PANEL_WIDTH.
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let desktop = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..4 {
            let mut open = true;
            let mut extra = make_extra();
            let mut sw = vec![None, Some(true), None];
            last_out = Some(ctx.run(desktop.clone(), |ctx| {
                crate::layout::set(ctx, crate::layout::Layout::classify(egui::vec2(1280.0, 800.0), false));
                let _ = crate::controllers::show_controllers_panel(
                    ctx,
                    &mut open,
                    &summary,
                    Some(&mem),
                    Some(&mut extra),
                    Some(&mut sw),
                    None,
                    None,
                    None,
                );
            }));
        }
        let panel_rect = ctx
            .memory(|m| m.area_rect(egui::Id::new(("openrig_modal_panel", "controllers")).with("window")))
            .expect("controllers panel rect");
        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        for shape in last_out.unwrap().shapes {
            if let egui::epaint::Shape::Text(t) = shape.shape {
                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                assert!(
                    rect.right() <= panel_rect.right() + 2.0,
                    "desktop text {:?} clipped past panel right ({} > {})",
                    t.galley.text(),
                    rect.right(),
                    panel_rect.right()
                );
                texts.push((t.galley.text().to_string(), rect));
            }
        }
        let find_cy = |needle: &str| {
            texts
                .iter()
                .find(|(s, _)| s == needle)
                .map(|(_, r)| r.center().y)
                .unwrap_or_else(|| panic!("missing text {needle:?} in {texts:?}"))
        };
        let show_cy = find_cy("Show:");
        for lbl in ["All", "Global", "Per-preset", "All presets"] {
            let cy = find_cy(lbl);
            assert!(
                (cy - show_cy).abs() <= 2.5,
                "filter item {lbl:?} vertically misaligned: cy={cy} vs Show: cy={show_cy}"
            );
        }
        let midi_arrows_x: Vec<f32> = texts
            .iter()
            .filter(|(s, _)| s.starts_with("→ Slot 1") || s.starts_with("→ Stereo") || s.starts_with("→ Scene 1"))
            .map(|(_, r)| r.min.x)
            .collect();
        assert_eq!(midi_arrows_x.len(), 3, "expected 3 MIDI action arrows: {texts:?}");
        for &x in &midi_arrows_x {
            assert!((x - midi_arrows_x[0]).abs() <= 1.0, "MIDI action column misaligned: {midi_arrows_x:?}");
        }
        // First 3 row remove buttons belong to MIDI rows (excluding window close button at top).
        let midi_row_xs: Vec<f32> = texts
            .iter()
            .filter(|(s, r)| s == "×" && r.center().y > show_cy)
            .take(3)
            .map(|(_, r)| r.center().x)
            .collect();
        assert_eq!(midi_row_xs.len(), 3, "expected 3 MIDI remove buttons: {midi_row_xs:?}");
        for &x in &midi_row_xs {
            assert!((x - midi_row_xs[0]).abs() <= 1.0, "MIDI remove column misaligned: {midi_row_xs:?}");
        }

        // Compact phone (360dp, real touch theme): zero overflow past 360px right edge.
        let phone_ctx = egui::Context::default();
        crate::theme::apply(&phone_ctx);
        crate::theme::apply_touch(&phone_ctx);
        let phone = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, 780.0))),
            ..Default::default()
        };
        let mut phone_out = None;
        for _ in 0..3 {
            let mut open = true;
            let mut extra = make_extra();
            let mut sw = vec![None, Some(true), None];
            phone_out = Some(phone_ctx.run(phone.clone(), |ctx| {
                crate::layout::set(ctx, crate::layout::Layout::classify(egui::vec2(360.0, 780.0), true));
                let _ = crate::controllers::show_controllers_panel(
                    ctx,
                    &mut open,
                    &summary,
                    Some(&mem),
                    Some(&mut extra),
                    Some(&mut sw),
                    None,
                    None,
                    None,
                );
            }));
        }
        for shape in phone_out.unwrap().shapes {
            if let egui::epaint::Shape::Text(t) = shape.shape {
                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                assert!(
                    rect.right() <= 360.5,
                    "phone text {:?} overflowed 360dp right edge: {}",
                    t.galley.text(),
                    rect.right()
                );
            }
        }
    }
}
