//! Sending the preset name, its number and on/off states to MIDI controllers with a display or
//! lights, on any MIDI output, with nothing built in for one device: the user writes each message
//! as a byte template ("F0 7D 01 {name:16} F7", "C0 {num}") from the controller's manual.
//!
//! [`DisplaySettings`] is what the user set up (saved by the app), [`render`] turns a template into
//! bytes, [`DisplayFeed`] decides what to send when the preset, the setlist or a light changes
//! (only what changed, per output), and [`display_window`] is the editor. Sending is the app's job
//! (e.g. `openrig_midi::MidiOut`, which never blocks the UI).

use crate::text_field::TextField;
use crate::theme;
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// When a message is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// The preset changes (another preset, or its name).
    #[default]
    Preset,
    /// The setlist changes.
    Setlist,
}

impl When {
    fn label(self) -> &'static str {
        match self {
            When::Preset => "Preset changes",
            When::Setlist => "Setlist changes",
        }
    }
}

/// One message of an output: a byte template and when it is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMessage {
    pub when: When,
    pub template: String,
}

/// One MIDI output that gets the messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayOutput {
    /// The user's name for it, e.g. "Board display".
    pub label: String,
    /// The output port's stable name (profile).
    pub port: String,
    pub enabled: bool,
    pub messages: Vec<DisplayMessage>,
    /// Also send the lights of the mapped buttons (on/off states, as CC / note values) here.
    #[serde(default)]
    pub lights: bool,
}

/// Everything the user set up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySettings {
    pub outputs: Vec<DisplayOutput>,
}

/// What the templates can show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayVars {
    pub preset_name: String,
    /// 0-based.
    pub preset_number: u8,
    pub setlist_name: String,
}

/// Bytes for one output port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySend {
    pub port: String,
    pub bytes: Vec<u8>,
}

/// The template placeholders, for help texts.
pub const PLACEHOLDERS: &[(&str, &str)] = &[
    ("{name}", "the preset name"),
    ("{name:16}", "the preset name cut or padded with spaces to 16 characters (any length)"),
    ("{num}", "the preset number from 0 (0-127)"),
    ("{num1}", "the preset number from 1"),
    ("{setlist}", "the setlist name ({setlist:16} works too)"),
];

/// Text as 7-bit ASCII for a display: accents dropped (é → e), anything else → '?'.
fn ascii(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| {
            let base = match c {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'A',
                'è' | 'é' | 'ê' | 'ë' => 'e',
                'È' | 'É' | 'Ê' | 'Ë' => 'E',
                'ì' | 'í' | 'î' | 'ï' => 'i',
                'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
                'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'O',
                'ù' | 'ú' | 'û' | 'ü' => 'u',
                'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
                'ç' => 'c',
                'Ç' => 'C',
                'ñ' => 'n',
                'Ñ' => 'N',
                'ß' => 's',
                '–' | '—' => '-',
                '‘' | '’' => '\'',
                '“' | '”' => '"',
                c => c,
            };
            if (' '..='~').contains(&base) {
                base as u8
            } else {
                b'?'
            }
        })
        .collect()
}

fn text_field(text: &str, width: Option<&str>) -> Result<Vec<u8>, String> {
    let mut b = ascii(text);
    if let Some(w) = width {
        let w: usize = w.parse().map_err(|_| format!("\"{w}\" isn't a length"))?;
        if w == 0 || w > 120 {
            return Err(format!("a length of {w} isn't possible (1-120)"));
        }
        b.resize(w, b' ');
    }
    Ok(b)
}

/// The bytes `template` makes with `vars`. Hex bytes ("F0", "0x7D", "7") and placeholders
/// ([`PLACEHOLDERS`]), separated by spaces. A SysEx message (F0 ... F7) must end with F7 and keep
/// every byte inside below 0x80; any other message starts with a status byte (0x80-0xEF).
pub fn render(template: &str, vars: &DisplayVars) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for tok in template.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
            let (name, width) = match inner.split_once(':') {
                Some((n, w)) => (n, Some(w)),
                None => (inner, None),
            };
            match (name, width) {
                ("name", w) => out.extend(text_field(&vars.preset_name, w)?),
                ("setlist", w) => out.extend(text_field(&vars.setlist_name, w)?),
                ("num", None) => out.push(vars.preset_number & 0x7F),
                ("num1", None) => out.push(vars.preset_number.saturating_add(1) & 0x7F),
                _ => return Err(format!("unknown placeholder {tok}")),
            }
        } else {
            let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
            match u8::from_str_radix(hex, 16) {
                Ok(b) if hex.len() <= 2 => out.push(b),
                _ => return Err(format!("\"{tok}\" isn't a byte (write bytes in hex: F0 7D 00) or a placeholder")),
            }
        }
    }
    check_message(&out)?;
    Ok(out)
}

fn check_message(b: &[u8]) -> Result<(), String> {
    match b {
        [] => Err("empty".into()),
        [0xF0, .., 0xF7] if b[1..b.len() - 1].iter().all(|&x| x < 0x80) => Ok(()),
        [0xF0, .., 0xF7] => Err("inside a SysEx message every byte must be below 80 (hex)".into()),
        [0xF0, ..] => Err("a SysEx message must end with F7".into()),
        [s, rest @ ..] if (0x80..0xF0).contains(s) && rest.iter().all(|&x| x < 0x80) => Ok(()),
        [s, ..] if (0x80..0xF0).contains(s) => Err("after the status byte every byte must be below 80 (hex)".into()),
        _ => Err("a message starts with a status byte (80-EF) or F0 for SysEx".into()),
    }
}

/// Bytes as "F0 7D 01 …" for previews.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
struct Sent {
    preset: Option<(String, u8)>,
    setlist: Option<String>,
    /// The last value sent per light (its status and number).
    lights: HashMap<[u8; 2], u8>,
}

/// Decides what to send: an output gets its preset messages when the preset changes, its setlist
/// messages when the setlist changes, and the lights that changed, nothing else.
#[derive(Default)]
pub struct DisplayFeed {
    sent: Vec<Sent>,
}

impl DisplayFeed {
    /// What to send now for `vars` and `lights` (each a 3-byte light message of the mapped buttons).
    pub fn update(&mut self, settings: &DisplaySettings, vars: &DisplayVars, lights: &[[u8; 3]]) -> Vec<DisplaySend> {
        self.sent.resize_with(settings.outputs.len(), Sent::default);
        let mut out = Vec::new();
        for (o, sent) in settings.outputs.iter().zip(self.sent.iter_mut()) {
            if !o.enabled || o.port.is_empty() {
                *sent = Sent::default();
                continue;
            }
            let preset = (vars.preset_name.clone(), vars.preset_number);
            let new_preset = sent.preset.as_ref() != Some(&preset);
            let new_setlist = sent.setlist.as_deref() != Some(vars.setlist_name.as_str());
            for m in &o.messages {
                if (m.when == When::Preset && new_preset) || (m.when == When::Setlist && new_setlist) {
                    if let Ok(bytes) = render(&m.template, vars) {
                        out.push(DisplaySend { port: o.port.clone(), bytes });
                    }
                }
            }
            sent.preset = Some(preset);
            sent.setlist = Some(vars.setlist_name.clone());
            if o.lights {
                for l in lights {
                    if sent.lights.insert([l[0], l[1]], l[2]) != Some(l[2]) {
                        out.push(DisplaySend { port: o.port.clone(), bytes: l.to_vec() });
                    }
                }
            } else {
                sent.lights.clear();
            }
        }
        out
    }

    /// Sends everything again on the next update (settings edited, a port came back).
    pub fn resend(&mut self) {
        self.sent.clear();
    }

    /// Every message of output `i` now, for its Test button.
    pub fn test(settings: &DisplaySettings, i: usize, vars: &DisplayVars) -> Vec<DisplaySend> {
        let Some(o) = settings.outputs.get(i) else { return Vec::new() };
        o.messages
            .iter()
            .filter_map(|m| render(&m.template, vars).ok())
            .map(|bytes| DisplaySend { port: o.port.clone(), bytes })
            .collect()
    }
}

/// What the user did in [`display_window`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayAction {
    /// The settings changed (save them, send again).
    pub changed: bool,
    /// "Test" on output `i`: send its messages now.
    pub test: Option<usize>,
    /// "Refresh" the port list.
    pub refresh: bool,
}

/// Examples the "Add message" menu starts from; the user edits them to their controller's manual.
const EXAMPLES: &[(&str, When, &str)] = &[
    ("Preset name as SysEx", When::Preset, "F0 7D 01 {name:16} F7"),
    ("Preset number as Program Change", When::Preset, "C0 {num}"),
    ("Preset number as CC", When::Preset, "B0 20 {num}"),
    ("Setlist name as SysEx", When::Setlist, "F0 7D 02 {setlist:16} F7"),
];

/// The "Send to controller displays" window, while `open`. `ports`: output port names to pick
/// from; `errors`: the last error per port; `vars`: what is playing now (for the previews).
pub fn display_window(
    ctx: &egui::Context,
    open: &mut bool,
    s: &mut DisplaySettings,
    ports: &[String],
    errors: &HashMap<String, String>,
    vars: &DisplayVars,
) -> DisplayAction {
    let mut act = DisplayAction::default();
    let before = s.clone();
    let window = egui::Window::new("Send to controller displays")
        .open(open)
        .default_width(600.0)
        .max_width(720.0)
        .resizable(true)
        .collapsible(false);
    crate::adaptive::sheet_window(crate::layout::get(ctx), ctx, window)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Sends the preset name, its number and on/off states to controllers with a display or lights. \
                     Write each message the way your controller's manual describes it.",
                )
                .size(11.5)
                .color(theme::MUTED),
            );
            ui.label(
                RichText::new("Some controllers only send MIDI over USB and ignore what they receive: check the manual first.")
                    .size(11.0)
                    .color(theme::MUTED),
            );
            egui::CollapsingHeader::new(RichText::new("How to write a message").size(11.5)).show(ui, |ui| {
                ui.label(RichText::new("Bytes in hex separated by spaces, with these placeholders:").size(11.0));
                for (p, what) in PLACEHOLDERS {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(*p).monospace().size(11.0).color(theme::CYAN));
                        ui.label(RichText::new(*what).size(11.0));
                    });
                }
                ui.label(RichText::new("Names are sent as plain ASCII (accents dropped). Example: C0 {num} = Program Change on channel 1.").size(11.0).color(theme::MUTED));
            });
            ui.separator();
            let mut remove = None;
            egui::ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                for (i, o) in s.outputs.iter_mut().enumerate() {
                    egui::Frame::new().fill(theme::CARD).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut o.enabled, "").on_hover_text("Send to this output");
                            TextField::singleline(&mut o.label).title("Output name").hint("Name").with(|te| te.desired_width(130.0)).show(ui);
                            let shown = if o.port.is_empty() { "Pick an output…".to_string() } else { o.port.clone() };
                            egui::ComboBox::from_id_salt(("openrig-display-port", i)).selected_text(shown).width(190.0).show_ui(ui, |ui| {
                                for p in ports {
                                    ui.selectable_value(&mut o.port, p.clone(), p);
                                }
                                if !o.port.is_empty() && !ports.contains(&o.port) {
                                    ui.label(RichText::new(format!("{} (not connected)", o.port)).color(theme::MUTED));
                                }
                            });
                            if ui.small_button("Test").on_hover_text("Send its messages now, with what is playing").clicked() {
                                act.test = Some(i);
                            }
                            if ui.small_button("×").on_hover_text("Remove this output").clicked() {
                                remove = Some(i);
                            }
                        });
                        if let Some(e) = errors.get(&o.port) {
                            ui.label(RichText::new(format!("{}: {e}", o.port)).size(11.0).color(theme::WARN));
                        } else if !o.port.is_empty() && !ports.contains(&o.port) {
                            ui.label(RichText::new("Not connected: it gets the messages when it's back.").size(11.0).color(theme::MUTED));
                        }
                        ui.checkbox(&mut o.lights, RichText::new("Lights of the mapped buttons (on/off states)").size(11.5)).on_hover_text(
                            "Also sends each mapped button's light value here (the CC or note it is mapped to, with its on / off value), \
                             so a controller's LEDs follow bypass, effects, tuner…",
                        );
                        let mut drop_msg = None;
                        for (j, m) in o.messages.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(("openrig-display-when", i, j)).selected_text(m.when.label()).width(120.0).show_ui(ui, |ui| {
                                    for w in [When::Preset, When::Setlist] {
                                        ui.selectable_value(&mut m.when, w, w.label());
                                    }
                                });
                                TextField::singleline(&mut m.template)
                                    .title("Message")
                                    .hint("F0 7D 01 {name:16} F7")
                                    .with(|te| te.font(egui::TextStyle::Monospace).desired_width(330.0))
                                    .show(ui);
                                if ui.small_button("×").clicked() {
                                    drop_msg = Some(j);
                                }
                            });
                            let preview = match render(&m.template, vars) {
                                Ok(b) => RichText::new(format!("→ {} ({} bytes)", hex(&b), b.len())).monospace().size(10.5).color(theme::MUTED),
                                Err(e) => RichText::new(format!("✗ {e}")).size(10.5).color(theme::WARN),
                            };
                            ui.label(preview);
                        }
                        if let Some(j) = drop_msg {
                            o.messages.remove(j);
                        }
                        ui.menu_button(RichText::new("+ Add message").size(11.5), |ui| {
                            for (label, when, template) in EXAMPLES {
                                if ui.button(*label).clicked() {
                                    o.messages.push(DisplayMessage { when: *when, template: template.to_string() });
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
            });
            if let Some(i) = remove {
                s.outputs.remove(i);
            }
            ui.horizontal(|ui| {
                if ui.button("+ Add output").clicked() {
                    s.outputs.push(DisplayOutput {
                        label: format!("Display {}", s.outputs.len() + 1),
                        enabled: true,
                        port: ports.first().cloned().unwrap_or_default(),
                        messages: vec![DisplayMessage { when: When::Preset, template: EXAMPLES[0].2.into() }],
                        lights: false,
                    });
                }
                if ui.button("Refresh outputs").clicked() {
                    act.refresh = true;
                }
            });
        });
    act.changed = *s != before;
    act
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> DisplayVars {
        DisplayVars { preset_name: "Crème Lead".into(), preset_number: 4, setlist_name: "Gig".into() }
    }

    #[test]
    fn templates_make_the_bytes_a_controller_expects() {
        let v = vars();
        assert_eq!(render("C0 {num}", &v).unwrap(), vec![0xC0, 4]);
        assert_eq!(render("0xB2 20 {num1}", &v).unwrap(), vec![0xB2, 0x20, 5]);
        let b = render("F0 7D 01 {name:12} F7", &v).unwrap();
        assert_eq!(&b[3..15], b"Creme Lead  ", "accents dropped, padded to 12");
        assert_eq!(b.len(), 16);
        assert_eq!(render("F0 7D {name:4} F7", &v).unwrap()[2..6], *b"Crem", "cut to 4");
        assert_eq!(&render("F0 7D {setlist} F7", &v).unwrap()[2..5], b"Gig");
        assert!(render("F0 7D {name}", &v).unwrap_err().contains("end with F7"));
        assert!(render("F0 7D 80 F7", &v).unwrap_err().contains("below 80"));
        assert!(render("C0 GG", &v).unwrap_err().contains("isn't a byte"));
        assert!(render("C0 {colour}", &v).unwrap_err().contains("unknown"));
        assert!(render("7F 01", &v).is_err(), "a message starts with a status byte");
        assert!(render("", &v).is_err());
        assert_eq!(ascii("日本"), b"??");
    }

    #[test]
    fn the_feed_sends_only_what_changed_per_output() {
        let mut s = DisplaySettings::default();
        s.outputs.push(DisplayOutput {
            label: "A".into(),
            port: "Board".into(),
            enabled: true,
            messages: vec![
                DisplayMessage { when: When::Preset, template: "C0 {num}".into() },
                DisplayMessage { when: When::Setlist, template: "F0 7D {setlist:3} F7".into() },
                DisplayMessage { when: When::Preset, template: "broken".into() },
            ],
            lights: true,
        });
        s.outputs.push(DisplayOutput { label: "off".into(), port: "Other".into(), enabled: false, messages: s.outputs[0].messages.clone(), lights: true });
        let mut f = DisplayFeed::default();
        let mut v = vars();
        let first = f.update(&s, &v, &[[0xB0, 80, 127]]);
        assert_eq!(first.len(), 3, "preset, setlist and the light, once; the broken template and the disabled output send nothing");
        assert!(first.iter().all(|x| x.port == "Board"));
        assert!(f.update(&s, &v, &[[0xB0, 80, 127]]).is_empty(), "nothing changed");
        v.preset_number = 5;
        assert_eq!(f.update(&s, &v, &[[0xB0, 80, 127]]), vec![DisplaySend { port: "Board".into(), bytes: vec![0xC0, 5] }]);
        assert_eq!(f.update(&s, &v, &[[0xB0, 80, 0]]), vec![DisplaySend { port: "Board".into(), bytes: vec![0xB0, 80, 0] }]);
        v.preset_name = "Renamed".into();
        assert_eq!(f.update(&s, &v, &[[0xB0, 80, 0]]).len(), 1, "a rename is a preset change");
        f.resend();
        assert_eq!(f.update(&s, &v, &[[0xB0, 80, 0]]).len(), 3, "everything again after resend");
        assert_eq!(DisplayFeed::test(&s, 0, &v).len(), 2, "Test sends every working message");
    }

    #[test]
    fn settings_save_and_load() {
        let mut s = DisplaySettings::default();
        s.outputs.push(DisplayOutput { label: "A".into(), port: "P".into(), enabled: true, messages: vec![DisplayMessage::default()], lights: false });
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<DisplaySettings>(&json).unwrap(), s);
        for (_, _, t) in EXAMPLES {
            assert!(render(t, &vars()).is_ok(), "{t}");
        }
    }
}
