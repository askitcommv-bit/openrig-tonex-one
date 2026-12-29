//! One Controllers panel for every OpenRig app: the MIDI controller and its mappings, the
//! Bluetooth LE MIDI controllers and the keyboard keys, behind one button. On a phone the ⋯ sheet
//! opens it. It replaces the MIDI and Keys pills plus a separate Bluetooth button. Gear Forum
//! feedback, ToneX v1.5.12: the MIDI list opened behind the ⋯ sheet, and "BT" didn't look like a
//! button and appeared twice.
//!
//! The panel draws the same lists as the pills ([`crate::mapping`]) and the Bluetooth panel
//! ([`crate::bluetooth_panel`]), so an app passes the data it passed to them and handles the
//! same [`PillAction`]s. It is a [`crate::adaptive::modal_panel`]: a centred window on desktops and
//! tablets, a bottom sheet on phones, and the combo boxes inside it open above it.

use crate::bluetooth_panel::{
    bluetooth_panel_body, signal_bars, signal_quality, worst_connected_signal,
};
use crate::mapping::{
    keys_body, midi_body, DeviceMidiMemory, MappingSummary, MidiMenuSection, MidiRows, PillAction,
    QuickMaps,
};
use crate::theme;
use eframe::egui::{self, vec2, Color32, RichText, Sense};
use openrig_midi::bluetooth::{Adapter, Bluetooth, BluetoothState, LinkState};

/// The panel's width on desktops and tablets (a phone uses its whole width).
pub const PANEL_WIDTH: f32 = 420.0;

/// What the Controllers button sums up.
#[derive(Debug, Clone, Copy, Default)]
pub struct ControllersStatus<'a> {
    /// The USB / computer MIDI controller in use, if any.
    pub midi_device: Option<&'a str>,
    /// It is connected right now.
    pub midi_connected: bool,
    /// Its mappings.
    pub midi_mappings: usize,
    /// Keyboard key mappings.
    pub keys: usize,
}

fn bt_connected(bt: Option<&BluetoothState>) -> usize {
    bt.map(|s| {
        s.links
            .iter()
            .filter(|l| l.state == LinkState::Connected)
            .count()
    })
    .unwrap_or(0)
}

/// Bluetooth has nothing to show: no adapter, nothing remembered.
fn bt_hidden(bt: Option<&BluetoothState>) -> bool {
    bt.is_some_and(|s| s.adapter == Adapter::Unsupported && s.links.is_empty())
}

/// The button's text, and whether anything is connected. `short`: "Controllers (n)" only, for
/// a narrow bar; otherwise "Controllers · APC MINI (5) · BT 1 · Keys 3".
pub fn button_text(
    st: &ControllersStatus,
    bt: Option<&BluetoothState>,
    short: bool,
) -> (String, bool) {
    let n_bt = bt_connected(bt);
    let midi = st.midi_device.filter(|_| st.midi_connected);
    let live = midi.is_some() || n_bt > 0;
    if short {
        let n = usize::from(midi.is_some()) + n_bt;
        return (
            if n > 0 {
                format!("Controllers ({n})")
            } else {
                "Controllers".into()
            },
            live,
        );
    }
    let mut parts = Vec::new();
    if let Some(d) = midi {
        parts.push(if st.midi_mappings > 0 {
            format!("{d} ({})", st.midi_mappings)
        } else {
            d.to_string()
        });
    }
    if n_bt > 0 {
        parts.push(format!("BT {n_bt}"));
    }
    if st.keys > 0 {
        parts.push(format!("Keys {}", st.keys));
    }
    let text = if parts.is_empty() {
        "Controllers".to_string()
    } else {
        format!("Controllers · {}", parts.join(" · "))
    };
    (text, live)
}

/// The Controllers button: a framed button (lit while the panel is open, green text while a
/// controller is connected), with the weakest Bluetooth controller's signal bars in front of it.
/// Returns `true` when clicked.
pub fn controllers_button(
    ui: &mut egui::Ui,
    st: &ControllersStatus,
    bt: Option<&Bluetooth>,
    open: bool,
    short: bool,
) -> bool {
    let state = bt.map(Bluetooth::state);
    let mut clicked = false;
    if let Some((dbm, dev)) = state.and_then(worst_connected_signal) {
        let (_, q, _) = signal_quality(dbm);
        let (r, resp) = ui.allocate_exact_size(vec2(18.0, 14.0), Sense::click());
        signal_bars(ui.painter(), r, dbm);
        clicked |= resp
            .on_hover_text(format!("{dev}: {q} signal ({dbm} dBm)"))
            .clicked();
    }
    let (text, live) = button_text(st, state, short);
    let rich = RichText::new(text).size(12.5);
    // Green while a controller is connected; the selected fill's own text colour while open.
    let rich = if live && !open {
        rich.color(theme::OK)
    } else {
        rich
    };
    let resp = ui
        .add(
            egui::Button::new(rich)
                .selected(open)
                .min_size(vec2(0.0, ui.spacing().interact_size.y + 4.0)),
        )
        .on_hover_text("MIDI and Bluetooth controllers, their mappings and keyboard keys");
    clicked | resp.clicked()
}

/// What happened in the panel this frame.
#[derive(Debug, Default)]
pub struct PanelOutcome {
    /// An action from the MIDI or Keys lists, handled as the pills' actions are.
    pub picked: Option<PillAction>,
    /// The Bluetooth section is showing and `bt` is `None`: start Bluetooth now.
    pub start_bluetooth: bool,
}

fn heading(ui: &mut egui::Ui, title: &str, status: Option<(String, Color32)>) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(14.0).strong().color(theme::TEXT));
        if let Some((text, col)) = status {
            ui.label(RichText::new(text).size(12.0).color(col));
        }
    });
    ui.separator();
}

/// The Controllers panel while `open`: MIDI (the controller, its mappings and the app's
/// `section`), Bluetooth, then Keyboard keys. The arguments are those of
/// [`crate::mapping::mapping_pills_with_section`], plus the Bluetooth handle (`None` until the
/// app starts Bluetooth). Removing a mapping or applying a Quick setup keeps it open. It closes for
/// an action that opens another window (export, import, controller displays) or when `section`
/// asks to.
#[allow(clippy::too_many_arguments)]
pub fn show_controllers_panel(
    ctx: &egui::Context,
    open: &mut bool,
    s: &MappingSummary,
    mem: Option<&DeviceMidiMemory>,
    extra: Option<&mut MidiRows>,
    switches: Option<&mut [Option<bool>]>,
    quick: Option<&mut QuickMaps>,
    mut section: Option<MidiMenuSection>,
    bt: Option<&Bluetooth>,
) -> PanelOutcome {
    let mut outcome = PanelOutcome::default();
    if !*open {
        return outcome;
    }
    let mut close = false;
    let touch = crate::layout::get(ctx).touch;
    crate::adaptive::modal_panel(
        ctx,
        "controllers",
        "Controllers",
        "",
        PANEL_WIDTH,
        open,
        |ui| {
            let midi_status = match (&s.midi_device, mem) {
                (None, _) => ("none found".to_string(), theme::MUTED),
                (Some(d), Some(m)) if m.is_full() => (format!("{d} · memory full"), theme::WARN),
                (Some(d), _) => (
                    d.clone(),
                    if d.ends_with("(not connected)") {
                        theme::MUTED
                    } else {
                        theme::OK
                    },
                ),
            };
            heading(ui, "MIDI", Some(midi_status));
            close |= midi_body(
                ui,
                s,
                mem,
                extra,
                switches,
                quick,
                section.as_mut(),
                &mut outcome.picked,
            );

            let state = bt.map(Bluetooth::state);
            if !bt_hidden(state) {
                let n = bt_connected(state);
                let status = (n > 0).then(|| (format!("{n} connected"), theme::OK));
                heading(ui, "Bluetooth", status);
                outcome.start_bluetooth = bluetooth_panel_body(ui, bt);
            }

            // A touch screen shows keys once some are mapped (a keyboard or page turner is in use).
            if !s.keys.is_empty() || !touch {
                let status =
                    (!s.keys.is_empty()).then(|| (format!("{} mapped", s.keys.len()), theme::CYAN));
                heading(ui, "Keyboard keys", status);
                keys_body(ui, s, &mut outcome.picked);
            }
        },
    );
    let opens_window = matches!(
        outcome.picked,
        Some(PillAction::ExportMidi | PillAction::ImportMidi | PillAction::ControllerDisplays)
    );
    if close || opens_window {
        *open = false;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::MappingRow;

    #[test]
    fn the_button_sums_up_what_is_connected() {
        let none = ControllersStatus::default();
        assert_eq!(
            button_text(&none, None, false),
            ("Controllers".into(), false)
        );
        assert_eq!(
            button_text(&none, None, true),
            ("Controllers".into(), false)
        );
        let apc = ControllersStatus {
            midi_device: Some("APC MINI"),
            midi_connected: true,
            midi_mappings: 5,
            keys: 3,
        };
        assert_eq!(
            button_text(&apc, None, false),
            ("Controllers · APC MINI (5) · Keys 3".into(), true)
        );
        assert_eq!(
            button_text(&apc, None, true),
            ("Controllers (1)".into(), true)
        );
        // A remembered controller that isn't plugged in isn't named.
        let gone = ControllersStatus {
            midi_connected: false,
            ..apc
        };
        assert_eq!(
            button_text(&gone, None, false),
            ("Controllers · Keys 3".into(), false)
        );
    }

    #[test]
    fn the_panel_shows_midi_and_keys_and_closes_on_esc() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let s = MappingSummary {
            keys: vec![MappingRow {
                trigger: "Space".into(),
                action: "Bypass".into(),
            }],
            midi_device: Some("APC MINI".into()),
            midi: vec![MappingRow {
                trigger: "CC 20".into(),
                action: "Tuner".into(),
            }],
            midi_files: true,
            midi_displays: false,
        };
        let mut open = true;
        let mut texts = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                show_controllers_panel(ctx, &mut open, &s, None, None, None, None, None, None);
            });
            texts = out
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>();
        }
        for want in [
            "MIDI",
            "APC MINI",
            "[CC 20]",
            "Keyboard keys",
            "[Space]",
            "Look for a controller again",
        ] {
            assert!(
                texts.iter().any(|t| t == want),
                "{want:?} not drawn in {texts:?}"
            );
        }
        assert!(open);
        let esc = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(esc, |ctx| {
            show_controllers_panel(ctx, &mut open, &s, None, None, None, None, None, None);
        });
        assert!(!open, "Esc closes the panel");
    }

    /// On a phone the panel stays inside the screen, its mapping rows wrapping (Gear Forum, v1.5.12).
    #[test]
    fn on_a_phone_the_panel_fits_the_screen() {
        panel_fits(vec2(412.0, 915.0));
    }

    /// On a tablet upright it shows all it can: as tall as its content, up to most of the screen.
    #[test]
    fn on_a_tablet_the_panel_is_as_tall_as_its_content() {
        let r = panel_fits(vec2(820.0, 1180.0));
        assert!(r.height() > 600.0, "panel {r:?} shows more than a few rows");
        assert!(
            r.width() < 600.0,
            "panel {r:?} keeps to its rows, not the screen's width"
        );
    }

    fn panel_fits(size: egui::Vec2) -> egui::Rect {
        use crate::mapping::{MidiLight, MidiRows, QuickMap, QuickMaps};
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        crate::theme::apply_touch(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let layout = crate::layout::Layout::classify(screen.size(), true);
        let rows = |n: usize| {
            (0..n)
                .map(|i| MappingRow {
                    trigger: format!("CC {}", 20 + i),
                    action: "ToneX Overdrive on/off".into(),
                })
                .collect::<Vec<_>>()
        };
        let s = MappingSummary {
            keys: vec![],
            midi_device: Some("MIDI Controller".into()),
            midi: rows(4),
            midi_files: true,
            midi_displays: true,
        };
        let mut open = true;
        let mut extra = MidiRows {
            lights: vec![Some(MidiLight { on: 127, off: 0 }); 4],
            default_light: Some(MidiLight { on: 127, off: 0 }),
            presses: vec![Some(crate::Press::Any); 4],
            ..Default::default()
        };
        let mut switches = vec![Some(false); 4];
        let mut quick = QuickMaps {
            items: vec![QuickMap {
                label: "Restore the classic CC chart (CC 14–36)".into(),
                detail: vec![],
                note: String::new(),
            }],
            picked: None,
        };
        let mut window = None;
        for _ in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), layout));
                show_controllers_panel(
                    ctx,
                    &mut open,
                    &s,
                    None,
                    Some(&mut extra),
                    Some(&mut switches),
                    Some(&mut quick),
                    None,
                    None,
                );
            });
            let id = egui::Id::new(("openrig_modal_panel", "controllers")).with("window");
            window = ctx.memory(|m| m.area_rect(id));
        }
        let r = window.expect("the panel window was drawn");
        assert!(
            r.left() >= 0.0 && r.right() <= screen.right(),
            "panel {r:?} inside the {screen:?} screen"
        );
        r
    }

    #[test]
    fn live_midi_activity_monitor_renders_listening_and_unmapped_cc_and_held_notes() {
        use crate::mapping::{MidiInputActivity, MidiRows};
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let s = MappingSummary {
            keys: vec![],
            midi_device: Some("APC MINI".into()),
            midi: vec![],
            midi_files: true,
            midi_displays: false,
        };
        let render = |act: MidiInputActivity| -> Vec<String> {
            let mut open = true;
            let mut extra = MidiRows {
                activity: Some(act),
                ..Default::default()
            };
            let mut texts = Vec::new();
            for _ in 0..2 {
                let out = ctx.run(egui::RawInput::default(), |ctx| {
                    show_controllers_panel(ctx, &mut open, &s, None, Some(&mut extra), None, None, None, None);
                });
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                        _ => None,
                    })
                    .collect();
            }
            texts
        };
        let idle = render(MidiInputActivity::default());
        assert!(
            idle.iter().any(|t| t.contains("listening...")),
            "idle monitor shows listening state: {idle:?}"
        );
        let active = render(MidiInputActivity {
            source: Some("APC MINI".into()),
            last_message: Some("CC 48 = 92 (ch 1)".into()),
            value: Some(92),
            mapped_to: None,
            held: vec!["Note 36 (ch 1)".into()],
            flash: true,
        });
        for want in ["CC 48 = 92 (ch 1)", "unmapped", "Held:", "Note 36 (ch 1)"] {
            assert!(
                active.iter().any(|t| t.contains(want)),
                "{want:?} missing from {active:?}"
            );
        }
    }
}
