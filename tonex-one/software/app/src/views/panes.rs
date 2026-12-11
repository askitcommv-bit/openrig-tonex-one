//! How the editor is put together for the window's size class (`openrig_core::layout`, decided
//! once per frame by the shell and passed down from `app.rs`):
//!
//! - **Expanded** (desktop, tablet sideways): setlist sidebar beside the rig (chain over settings),
//!   exactly the desktop layout. With touch, controls are finger-sized and hints say "long-press".
//! - **Medium** (tablet upright): the rig full width; the setlist slides in as a drawer from the
//!   top bar's preset button.
//! - **Compact** (phone, either way up): one pane at a time, Presets / Chain / Edit, with Stage
//!   view as the fourth destination of the navigation bar (rail when sideways). Tapping a block in
//!   Chain opens its settings in Edit; picking a preset stays on Presets (pick and play).

use eframe::egui;
use openrig_core::adaptive::{self, NavItem};
use openrig_core::icons::Icon;
use openrig_core::layout::Layout;
use openrig_core::CoreShell;

use super::midi_menu::Midi;
use super::tonex::{self as tonex_view, WorkspacePane};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};

/// The pane a phone shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Presets,
    Chain,
    Edit,
}

impl Pane {
    /// From a screenshot run's `OPENRIG_SHOT_PANE` (`presets`, `chain`, `edit`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "presets" => Some(Pane::Presets),
            "chain" => Some(Pane::Chain),
            "edit" => Some(Pane::Edit),
            _ => None,
        }
    }
}

/// Navigation and overlay state of the phone and tablet layouts (unused on desktop).
#[derive(Default)]
pub struct Chrome {
    pub pane: Pane,
    /// Tablet upright: the setlist drawer is open.
    pub presets_drawer: bool,
    /// The "more" sheet (MIDI, firmware, updates, interface size, about) is open.
    pub more_open: bool,
    /// The standalone Bluetooth LE MIDI modal is open.
    pub bluetooth_open: bool,
}

impl Chrome {
    /// Android's Back inside the editor: closes the Bluetooth modal, sheet, or drawer, or goes
    /// from a block's settings back to the chain. `false` when there's nothing to go back from.
    pub fn back(&mut self, layout: Layout) -> bool {
        if self.bluetooth_open {
            self.bluetooth_open = false;
        } else if self.more_open {
            self.more_open = false;
        } else if self.presets_drawer {
            self.presets_drawer = false;
        } else if layout.compact() && self.pane == Pane::Edit {
            self.pane = Pane::Chain;
        } else {
            return false;
        }
        true
    }
}

/// The phone's navigation (bar upright, rail sideways; nothing on wider windows). Call after the
/// top bar and before the status bar and the editor.
pub fn show_nav(ctx: &egui::Context, layout: Layout, chrome: &mut Chrome, tonex: &TonexManager, out: &mut Vec<Intent>) {
    if !layout.compact() {
        return;
    }
    let dirty = tonex.is_active_setlist_on_pedal() && tonex.is_slot_dirty(tonex.active_slot);
    let items = [
        NavItem { icon: Icon::List, label: "Presets", dot: dirty.then_some(theme::ERR) },
        NavItem { icon: Icon::Flow, label: "Chain", dot: None },
        NavItem { icon: Icon::Sliders, label: "Edit", dot: None },
        NavItem { icon: Icon::Stage, label: "Stage", dot: None },
    ];
    let selected = match chrome.pane {
        Pane::Presets => 0,
        Pane::Chain => 1,
        Pane::Edit => 2,
    };
    match adaptive::nav(ctx, layout, "tonex_nav", &items, selected) {
        Some(0) => chrome.pane = Pane::Presets,
        Some(1) => chrome.pane = Pane::Chain,
        Some(2) => chrome.pane = Pane::Edit,
        Some(3) => out.push(Intent::StageView(true)),
        _ => {}
    }
}

/// The editor (setlist and rig) for the layout. The panels around it (top bar, navigation,
/// status bar) are already shown.
pub fn show_editor(
    ctx: &egui::Context,
    layout: Layout,
    shell: &mut CoreShell,
    tonex: &mut TonexManager,
    midi: Midi,
    chrome: &mut Chrome,
    out: &mut Vec<Intent>,
) {
    let central = |margin: f32| egui::CentralPanel::default().frame(egui::Frame::default().fill(theme::BG).inner_margin(margin));
    match layout.class {
        openrig_core::layout::SizeClass::Expanded => {
            tonex_view::show_library(ctx, shell, layout, tonex, midi, out);
            central(16.0).show(ctx, |ui| {
                tonex_view::show_workspace(ui, ctx, layout, WorkspacePane::All, tonex, midi, out);
            });
        }
        openrig_core::layout::SizeClass::Medium => {
            central(16.0).show(ctx, |ui| {
                tonex_view::show_workspace(ui, ctx, layout, WorkspacePane::All, tonex, midi, out);
            });
            adaptive::drawer(ctx, "tonex_library", &mut chrome.presets_drawer, 360.0, |ui| {
                tonex_view::library_body(ui, shell, layout, tonex, midi, out);
            });
        }
        openrig_core::layout::SizeClass::Compact => {
            central(12.0).show(ctx, |ui| match chrome.pane {
                Pane::Presets => tonex_view::library_body(ui, shell, layout, tonex, midi, out),
                Pane::Chain => {
                    let from = out.len();
                    egui::ScrollArea::vertical()
                        .id_salt("tonex_phone_chain")
                        .enable_scrolling(!openrig_core::rig::touch_drag_active(ctx))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            tonex_view::show_workspace(ui, ctx, layout, WorkspacePane::Chain, tonex, midi, out);
                        });
                    // A tapped block opens its settings.
                    if out[from..].iter().any(|i| matches!(i, Intent::Tonex(TonexIntent::SelectNode(_)))) {
                        chrome.pane = Pane::Edit;
                    }
                }
                Pane::Edit => tonex_view::show_workspace(ui, ctx, layout, WorkspacePane::Edit, tonex, midi, out),
            });
        }
    }
}
