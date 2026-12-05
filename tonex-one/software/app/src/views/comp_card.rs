//! The Compressor block's card: model picker, its four knobs and live meters (Firmware v1.3.8+):
//! a two-way Gain meter (turned down / lifted, against bypass) and In / Out levels
//! (`openrig_core::meters`, core 1.14.0).
//! Model names, knobs and readouts come from `pod_midi::tonex_comp`.

use super::tonex::{fx_slider, model_picker};
use crate::intent::Intent;
use crate::theme;
use eframe::egui::{self, RichText};
use openrig_core::meters;
use pod_midi::tonex_comp::{comp_model, comp_readout, CompMeter, COMP_MODELS};

/// Full scale of the Gain meter each way, dB.
const GAIN_SCALE_DB: f32 = 24.0;

pub fn show(
    ui: &mut egui::Ui,
    blk: usize,
    eff_blk: usize,
    sub: u8,
    p: [u8; 4],
    meter: CompMeter,
    enabled: bool,
    out: &mut Vec<Intent>,
) {
    let names: Vec<&str> = COMP_MODELS.iter().map(|m| m.name).collect();
    model_picker(ui, blk, eff_blk, "Circuit:", sub, &names, out);
    let model = comp_model(sub);
    ui.label(RichText::new(model.blurb).size(11.0).italics().color(theme::MUTED));
    ui.add_space(2.0);
    for (pidx, &label) in model.knobs.iter().enumerate() {
        fx_slider(ui, blk, pidx, label, p[pidx], |v| comp_readout(sub, pidx, v), out);
    }
    ui.add_space(4.0);
    let m = if enabled { meter } else { CompMeter::default() };
    meters::gain_meter(ui, "Gain", enabled.then_some(m.gain_db), GAIN_SCALE_DB);
    let lvl = |d: Option<f32>| if enabled { d } else { None };
    meters::level_row(ui, "In", lvl(m.in_db), "Level going into the compressor (peak).");
    meters::level_row(ui, "Out", lvl(m.out_db), "Level coming out of the compressor (peak): even picking shows as a steady Out.");
    if enabled && (m.gain_db != 0.0 || m.in_db.is_some()) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    }
}
