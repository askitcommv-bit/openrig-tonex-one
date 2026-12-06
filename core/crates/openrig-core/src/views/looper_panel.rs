//! Three-loop transport card. The app sends commands and paints the pedal's latest state.

use eframe::egui::{Color32, RichText, Ui};

#[derive(Clone, Copy, Debug)]
pub struct LooperLoop {
    pub state: u8,
    /// Playback level, 0..127.
    pub level: u8,
    /// Record level, 0..127.
    pub in_level: u8,
    pub tenths: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct LooperSnapshot {
    pub selected: u8,
    pub mem_pct: u8,
    pub restart: bool,
    pub loops: [LooperLoop; 3],
}

/// How the same action is done on the pedal. Shown when a button is hovered.
#[derive(Clone, Copy, Debug)]
pub struct LooperHelp {
    pub record: &'static str,
    pub clear: &'static str,
    pub stop_all: &'static str,
    pub stop_one: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub enum LooperCommand {
    Select(u8),
    Press,
    Clear,
    StopAll,
    StopOne(u8),
    Level(u8, u8),
    InputLevel(u8, u8),
}

fn state_label(state: u8) -> &'static str {
    match state {
        1 => "Recording",
        2 => "Playing",
        3 => "Muted",
        _ => "Empty",
    }
}

fn state_color(state: u8) -> Color32 {
    match state {
        1 => Color32::from_rgb(220, 70, 70),
        2 => Color32::from_rgb(70, 200, 110),
        3 => Color32::from_rgb(210, 170, 70),
        _ => Color32::from_rgb(120, 124, 132),
    }
}

pub fn show_looper_card(
    ui: &mut Ui,
    snap: &LooperSnapshot,
    help: &LooperHelp,
    cmd: &mut impl FnMut(LooperCommand),
) {
    ui.group(|ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Looper").strong());
            ui.label(
                RichText::new(format!("memory {}%", snap.mem_pct))
                    .small()
                    .color(Color32::from_rgb(160, 164, 172)),
            );
            if snap.restart {
                ui.label(
                    RichText::new("next tap restarts")
                        .small()
                        .color(Color32::from_rgb(160, 200, 255)),
                );
            }
            let record = ui.button("Record / Play").on_hover_text(help.record);
            if record.clicked() {
                cmd(LooperCommand::Press);
            }
            let clear = ui.button("Clear").on_hover_text(help.clear);
            if clear.clicked() {
                cmd(LooperCommand::Clear);
            }
            let stop_all = ui.button("Stop all").on_hover_text(help.stop_all);
            if stop_all.clicked() {
                cmd(LooperCommand::StopAll);
            }
        });
        ui.horizontal(|ui| {
            for i in 0..3 {
                let loop_ = snap.loops[i];
                let sel = snap.selected == i as u8;
                ui.vertical(|ui| {
                    let title = format!("Loop {}", i + 1);
                    if ui.selectable_label(sel, title).clicked() {
                        cmd(LooperCommand::Select(i as u8));
                    }
                    ui.label(RichText::new(state_label(loop_.state)).color(state_color(loop_.state)));
                    let secs = loop_.tenths as f32 / 10.0;
                    ui.label(RichText::new(format!("{secs:.1} s")).small());
                    let stop = ui.button("Stop").on_hover_text(help.stop_one);
                    if stop.clicked() {
                        cmd(LooperCommand::StopOne(i as u8));
                    }
                    ui.label(RichText::new("In").small());
                    let mut inn = loop_.in_level;
                    if ui
                        .add(crate::rig::primary_slider(ui, &mut inn, 0..=127).show_value(false))
                        .on_hover_text("Record level for this loop. New audio is stored at this level.")
                        .changed()
                    {
                        cmd(LooperCommand::InputLevel(i as u8, inn));
                    }
                    ui.label(RichText::new("Out").small());
                    let mut level = loop_.level;
                    if ui
                        .add(crate::rig::primary_slider(ui, &mut level, 0..=127).show_value(false))
                        .on_hover_text("Playback level for this loop. On the pedal, the Volume knob sets this for the selected loop.")
                        .changed()
                    {
                        cmd(LooperCommand::Level(i as u8, level));
                    }
                });
            }
        });
    });
}
