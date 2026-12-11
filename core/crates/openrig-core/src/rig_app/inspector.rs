//! Generic capability-driven inspector cards (blocks, I/O, parallel split) and Maintenance modal.

use eframe::egui::{self, Color32, CornerRadius, Pos2, RichText, Stroke, Vec2};
use openrig_device::{
    AudioCmd, BlockState, DangerLevel, DeviceCommand, DiLooperCmd, DiLooperMode, DiLooperState,
    JobProgress, LooperCaps, LooperCmd, LossSeverity, MaintenanceJob, MaintenanceWizard,
    MeterFrame, ModelRef, OutputRouteMode, Param, ParamCurve, ParamUnit, PcMirrorConfig,
    PcMirrorState, RigState, TempoDiv, Translation, TunerReading, WizardBtnStyle, WizardButton,
    WizardCardTone, WizardConfirm, WizardFileStrip, WizardTone,
};

use super::capabilities_ui::VisibleControls;
use super::controls::{UnifiedControls, UnifiedTarget};
use super::flow::{block_color, block_display_name};
use super::library::SharedPresetEntry;

use crate::mapping::{attach_mapping_menu, MappingAction, MappingInfo};
use crate::rig::{self, NodeId};
use crate::theme;

fn format_param_value(p: &Param) -> String {
    match p.spec.curve {
        ParamCurve::Toggle => {
            if p.value >= 0.5 {
                "On".into()
            } else {
                "Off".into()
            }
        }
        ParamCurve::Discrete => {
            let idx = p.value.round().max(0.0) as usize;
            p.spec
                .choices
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("{:.0}", p.value))
        }
        _ => match &p.spec.unit {
            ParamUnit::Percent => format!("{:.0}%", p.value),
            ParamUnit::Db => format!("{:+.1} dB", p.value),
            ParamUnit::Hz => format!("{:.0} Hz", p.value),
            ParamUnit::Ms => format!("{:.0} ms", p.value),
            ParamUnit::Seconds => format!("{:.2} s", p.value),
            ParamUnit::Semitones => format!("{:+.0} st", p.value),
            ParamUnit::Bpm => format!("{:.0} BPM", p.value),
            ParamUnit::Custom(u) => format!("{:.1} {u}", p.value),
            ParamUnit::None => format!("{:.0}", p.value),
        },
    }
}

fn draw_param_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    p: &Param,
    formatted_override: Option<String>,
    mapping: Option<&MappingInfo>,
) -> (Option<f32>, Option<MappingAction>) {
    let mut changed = None;
    let mut mapped_action = None;
    let dirty = p.is_dirty();
    let label_col = if dirty {
        rig::unsaved::UNSAVED
    } else {
        theme::MUTED
    };

    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            let lbl_resp = ui
                .allocate_ui_with_layout(
                    egui::vec2(128.0, ui.spacing().interact_size.y),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&p.spec.label).size(12.0).color(label_col),
                            )
                            .sense(egui::Sense::click()),
                        )
                    },
                )
                .inner;
            if let Some(info) = mapping {
                if let Some(a) = attach_mapping_menu(&lbl_resp, info, |_| {}) {
                    mapped_action = Some(a);
                }
            }
            match p.spec.curve {
                ParamCurve::Toggle => {
                    let mut on = p.value >= 0.5;
                    let r = ui.checkbox(&mut on, "");
                    if r.changed() {
                        changed = Some(if on { 1.0 } else { 0.0 });
                    }
                    if let Some(info) = mapping {
                        if let Some(a) = attach_mapping_menu(&r, info, |_| {}) {
                            mapped_action = Some(a);
                        }
                    }
                }
                ParamCurve::Discrete if !p.spec.choices.is_empty() => {
                    let cur = (p.value.round().max(0.0) as usize).min(p.spec.choices.len() - 1);
                    let mut pick = cur;
                    let r = egui::ComboBox::from_id_salt("choice")
                        .selected_text(&p.spec.choices[cur])
                        .show_ui(ui, |ui| {
                            for (i, label) in p.spec.choices.iter().enumerate() {
                                ui.selectable_value(&mut pick, i, label);
                            }
                        })
                        .response;
                    if pick != cur {
                        changed = Some(pick as f32);
                    }
                    if let Some(info) = mapping {
                        if let Some(a) = attach_mapping_menu(&r, info, |_| {}) {
                            mapped_action = Some(a);
                        }
                    }
                }
                _ => {
                    let mut v = p.value;
                    let r = ui.add(
                        egui::Slider::new(&mut v, p.spec.min..=p.spec.max).show_value(false),
                    );
                    if let Some(info) = mapping {
                        if let Some(a) = attach_mapping_menu(&r, info, |_| {}) {
                            mapped_action = Some(a);
                        }
                    }
                    let span = (p.spec.max - p.spec.min).abs();
                    if dirty && span > 1e-6 {
                        let saved_frac = ((p.saved - p.spec.min) / span).clamp(0.0, 1.0);
                        rig::unsaved::saved_tick(ui, &r, saved_frac);
                    }
                    if r.double_clicked() {
                        changed = Some(p.spec.default);
                    } else if r.changed() {
                        changed = Some(v);
                    }
                    let readout = formatted_override.unwrap_or_else(|| format_param_value(p));
                    ui.label(
                        RichText::new(readout)
                            .monospace()
                            .size(11.5)
                            .color(label_col),
                    );
                    if let Some(midi_lbl) = mapping.and_then(|m| m.midi.as_deref()) {
                        ui.label(
                            RichText::new(format!("[{midi_lbl}]"))
                                .monospace()
                                .size(10.5)
                                .color(theme::CYAN),
                        );
                    }
                }
            }
        });
    });

    (changed, mapped_action)
}

fn tempo_div_label(d: TempoDiv) -> &'static str {
    match d {
        TempoDiv::Free => "Free",
        TempoDiv::Quarter => "1/4",
        TempoDiv::DottedEighth => "1/8d",
        TempoDiv::Eighth => "1/8",
        TempoDiv::TripletEighth => "1/8t",
        TempoDiv::Half => "1/2",
    }
}

/// Optional extra UI actions emitted by [`show_selected_inspector`] (asset pickers, favorites, TONE3000).
#[derive(Debug, Clone)]
pub enum InspectorAction {
    LoadNam(u32),
    LoadIr(u32),
    LoadIr2(u32),
    ImportDiWav,
    BrowseTone3000 { block: u32, is_ir: bool },
    #[cfg(feature = "fx")]
    SaveFavorite { name: String, block: openrig_fx::chain::ChainBlock },
    DeleteFavorite(String),
}

/// Draw the inspector card for the currently selected node (`Block`, `Input`, `Output`, `Split`, `Merge`).
#[allow(clippy::too_many_arguments)]
pub fn show_selected_inspector(
    ui: &mut egui::Ui,
    node: NodeId,
    state: &RigState,
    vis: &VisibleControls,
    meters: &MeterFrame,
    spectrum: Option<Option<crate::views::eq_spectrum::SpectrumFeed<'_>>>,
    #[cfg(feature = "fx")] favorites: &[openrig_fx::bundle::Favorite],
    controls: &UnifiedControls,
    cmds: &mut Vec<DeviceCommand>,
    mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
    inspector_actions: &mut Vec<InspectorAction>,
) {
    match node {
        NodeId::Block(id) => {
            let Some(block) = state.chain.blocks.iter().find(|b| b.id as usize == id) else {
                ui.label(
                    RichText::new("Select a block in the signal chain above to edit its parameters.")
                        .color(theme::MUTED),
                );
                return;
            };
            #[cfg(feature = "fx")]
            if let Some(fx_val) = &block.fx_block {
                if let Ok(mut cb) =
                    serde_json::from_value::<openrig_fx::chain::ChainBlock>(fx_val.clone())
                {
                    show_rich_fx_card(
                        ui,
                        block,
                        &mut cb,
                        state,
                        vis,
                        meters,
                        spectrum,
                        favorites,
                        controls,
                        cmds,
                        mapping_picks,
                        inspector_actions,
                    );
                    return;
                }
            }
            show_block_card(ui, block, state, vis, controls, cmds, mapping_picks);
        }
        NodeId::Input => show_input_card(
            ui,
            state,
            vis,
            meters,
            controls,
            cmds,
            mapping_picks,
            inspector_actions,
        ),
        NodeId::Output => show_output_card(ui, state, vis, meters, controls, cmds, mapping_picks),
        NodeId::Split | NodeId::Merge => {
            if vis.parallel_split {
                show_split_card(ui, state, cmds);
            }
        }
    }
}

#[cfg(feature = "fx")]
fn parse_fx_family(name: &str) -> Option<openrig_fx::block::Family> {
    use openrig_fx::block::Family;
    match name {
        "gate" => Some(Family::Gate),
        "comp" => Some(Family::Comp),
        "drive" => Some(Family::Drive),
        "drive2" => Some(Family::Drive2),
        "amp" => Some(Family::Amp),
        "nam" => Some(Family::Nam),
        "cab" => Some(Family::Cab),
        "eq" => Some(Family::Eq),
        "filter" => Some(Family::Filter),
        "mod" => Some(Family::Mod),
        "mod2" => Some(Family::Mod2),
        "pitch" => Some(Family::Pitch),
        "delay" => Some(Family::Delay),
        "reverb" => Some(Family::Reverb),
        "acoustic" => Some(Family::Acoustic),
        "freeze" => Some(Family::Freeze),
        "feedback" => Some(Family::Feedback),
        _ => None,
    }
}

#[cfg(feature = "fx")]
struct UnifiedCardHost<'a> {
    block_id: u32,
    asset_note: Option<&'a str>,
    param_limits: &'a [(u32, u8, String)],
    state: &'a RigState,
    controls: &'a UnifiedControls,
    mapping_picks: &'a mut Vec<(UnifiedTarget, String, MappingAction)>,
    extra_cmds: Vec<DeviceCommand>,
    extra_actions: Vec<InspectorAction>,
    can_load_ir: bool,
    can_tone3000: bool,
    can_remove: bool,
    remove_clicked: bool,
}

#[cfg(feature = "fx")]
impl UnifiedCardHost<'_> {
    fn to_unified_target(&self, target: crate::fx_card::MapTarget) -> Option<UnifiedTarget> {
        match target {
            crate::fx_card::MapTarget::OnOff => Some(UnifiedTarget::ToggleBlock(self.block_id)),
            crate::fx_card::MapTarget::Knob(i) => Some(UnifiedTarget::Param {
                block: self.block_id,
                param: i as u32,
            }),
            _ => None,
        }
    }
}

#[cfg(feature = "fx")]
impl crate::fx_card::CardHost for UnifiedCardHost<'_> {
    fn mappable(&self, target: crate::fx_card::MapTarget) -> bool {
        self.to_unified_target(target).is_some()
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, target: crate::fx_card::MapTarget) {
        if let (crate::fx_card::MapTarget::Knob(pidx), Some(knobs)) =
            (target, &self.state.hardware_knobs)
        {
            let blk_u8 = self.block_id as u8;
            let pidx_u8 = pidx as u8;
            let assigned = knobs.slots.iter().find(|s| {
                s.assigned
                    .as_ref()
                    .is_some_and(|t| t.block == blk_u8 && t.param == pidx_u8)
            });
            ui.label(RichText::new("Pedal knob").strong().size(12.0));
            for layer in 0..2u8 {
                let layer_hdr = if layer == 0 { "Main layer" } else { "ALT layer" };
                ui.label(RichText::new(layer_hdr).size(10.5).color(theme::MUTED));
                for k in [3u8, 0, 1, 2] {
                    if let Some(slot) = knobs.slots.iter().find(|s| s.layer == layer && s.knob == k)
                    {
                        let here = slot
                            .assigned
                            .as_ref()
                            .is_some_and(|t| t.block == blk_u8 && t.param == pidx_u8);
                        let cur_job = slot
                            .assigned
                            .as_ref()
                            .map(|t| t.label.as_str())
                            .unwrap_or(slot.builtin_job.as_str());
                        let txt = if here {
                            format!("{}: controls this", slot.name)
                        } else {
                            format!("{}: replaces {cur_job}", slot.name)
                        };
                        if ui
                            .add_enabled(slot.enabled, egui::SelectableLabel::new(here, txt))
                            .clicked()
                        {
                            if !here {
                                self.extra_cmds.push(DeviceCommand::SetHardwareKnob {
                                    layer,
                                    knob: k,
                                    target: Some((blk_u8, pidx_u8)),
                                });
                            }
                            ui.close_menu();
                        }
                    }
                }
            }
            if let Some(slot) = assigned {
                if ui
                    .button(format!(
                        "Remove from {} (back to {})",
                        slot.name, slot.builtin_job
                    ))
                    .clicked()
                {
                    self.extra_cmds.push(DeviceCommand::SetHardwareKnob {
                        layer: slot.layer,
                        knob: slot.knob,
                        target: None,
                    });
                    ui.close_menu();
                }
            }
            ui.separator();
        }
        let Some(ut) = self.to_unified_target(target) else {
            return;
        };
        let info = self.controls.mapping_info(&ut);
        if let Some(act) = crate::mapping::mapping_menu_items(ui, &info) {
            let lbl = ut.label(Some(self.state));
            self.mapping_picks.push((ut, lbl, act));
        }
    }

    fn badges(&mut self, ui: &mut egui::Ui, target: crate::fx_card::MapTarget) {
        if let (crate::fx_card::MapTarget::Knob(pidx), Some(knobs)) =
            (target, &self.state.hardware_knobs)
        {
            let blk_u8 = self.block_id as u8;
            let pidx_u8 = pidx as u8;
            if let Some(slot) = knobs.slots.iter().find(|s| {
                s.assigned
                    .as_ref()
                    .is_some_and(|t| t.block == blk_u8 && t.param == pidx_u8)
            }) {
                ui.label(
                    RichText::new(&slot.badge)
                        .size(10.5)
                        .strong()
                        .color(theme::CYAN),
                )
                .on_hover_text(format!(
                    "On the pedal, {} controls this setting (instead of {}).",
                    slot.name, slot.builtin_job
                ));
            }
        }
        let Some(ut) = self.to_unified_target(target) else {
            return;
        };
        let info = self.controls.mapping_info(&ut);
        if let Some(k) = info.key {
            ui.label(
                RichText::new(format!("[{k}]"))
                    .monospace()
                    .size(10.5)
                    .color(theme::OK),
            );
        }
        if let Some(m) = info.midi {
            ui.label(
                RichText::new(format!("[{m}]"))
                    .monospace()
                    .size(10.5)
                    .color(theme::CYAN),
            );
        }
    }

    fn knob_limit(
        &self,
        _block: &openrig_fx::chain::ChainBlock,
        pidx: usize,
    ) -> Option<crate::fx_card::KnobLimit> {
        self.param_limits
            .iter()
            .find(|(p, _, _)| *p as usize == pidx)
            .map(|(_, max, hover)| crate::fx_card::KnobLimit {
                max: *max,
                hover: hover.clone(),
                note: Some(hover.clone()),
            })
    }

    fn extra(
        &mut self,
        ui: &mut egui::Ui,
        block: &openrig_fx::chain::ChainBlock,
        place: crate::fx_card::Place,
    ) {
        if place == crate::fx_card::Place::Header {
            if self.can_load_ir
                && block.family() == Some(openrig_fx::block::Family::Cab)
                && block.model != "cab.ir"
            {
                ui.separator();
                if ui
                    .small_button("Load .wav IR...")
                    .on_hover_text("Load a custom cabinet impulse response (.wav)")
                    .clicked()
                {
                    self.extra_actions.push(InspectorAction::LoadIr(self.block_id));
                }
                if self.can_tone3000
                    && ui
                        .small_button("TONE3000...")
                        .on_hover_text("Find a cabinet IR on TONE3000")
                        .clicked()
                {
                    self.extra_actions.push(InspectorAction::BrowseTone3000 {
                        block: self.block_id,
                        is_ir: true,
                    });
                }
            }
            if self.can_remove {
                if ui
                    .small_button(RichText::new("Remove").color(theme::ERR))
                    .clicked()
                {
                    self.remove_clicked = true;
                }
            }
        }
        if place == crate::fx_card::Place::AfterPicker {
            if block.model == "nam.capture" {
                let show_note = self.asset_note.is_some_and(|s| !s.is_empty());
                let show_auto = self.state.auto_level_nam.is_some();
                if show_note || show_auto {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(note) = self.asset_note.filter(|s| !s.is_empty()) {
                            rig::inline_label(
                                ui,
                                RichText::new(note).size(11.0).color(theme::OK),
                            );
                        }
                        if let Some(mut auto_lvl) = self.state.auto_level_nam {
                            if ui
                                .checkbox(
                                    &mut auto_lvl,
                                    RichText::new("Auto-Level Match")
                                        .size(11.0)
                                        .color(theme::MUTED),
                                )
                                .on_hover_text(
                                    "Saved per preset: match NAM capture loudness using .nam/.namb LUFS metadata (toggles live between matched dB and 0.0 dB)",
                                )
                                .changed()
                            {
                                self.extra_cmds.push(DeviceCommand::SetAutoLevelNam(auto_lvl));
                            }
                        }
                    });
                }
            } else if block.family() == Some(openrig_fx::block::Family::Amp) {
                let any_cab_on = self
                    .state
                    .chain
                    .blocks
                    .iter()
                    .any(|b| b.category_label.eq_ignore_ascii_case("CAB") && b.on);
                let first_cab_id = self
                    .state
                    .chain
                    .blocks
                    .iter()
                    .find(|b| b.category_label.eq_ignore_ascii_case("CAB"))
                    .map(|b| b.id);
                if !any_cab_on {
                    if let Some(cab_id) = first_cab_id {
                        if ui
                            .small_button("+ Enable Cab & Mics")
                            .on_hover_text(
                                "Modeled amp heads do not include a speaker cabinet: click to turn ON Cabinet & Mics",
                            )
                            .clicked()
                        {
                            self.extra_cmds.push(DeviceCommand::SetBlockOn {
                                block: cab_id,
                                on: true,
                            });
                        }
                    }
                }
            }
        }
    }
}

#[cfg(feature = "fx")]
#[allow(clippy::too_many_arguments)]
fn show_rich_fx_card(
    ui: &mut egui::Ui,
    block: &BlockState,
    cb: &mut openrig_fx::chain::ChainBlock,
    state: &RigState,
    vis: &VisibleControls,
    meters: &MeterFrame,
    spectrum: Option<Option<crate::views::eq_spectrum::SpectrumFeed<'_>>>,
    favorites: &[openrig_fx::bundle::Favorite],
    controls: &UnifiedControls,
    cmds: &mut Vec<DeviceCommand>,
    mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
    inspector_actions: &mut Vec<InspectorAction>,
) {
    let saved_cb = block
        .saved_fx_block
        .as_ref()
        .and_then(|v| serde_json::from_value::<openrig_fx::chain::ChainBlock>(v.clone()).ok());
    let families: Vec<openrig_fx::block::Family> = if vis.change_block_type {
        block
            .allowed_families
            .iter()
            .filter_map(|s| parse_fx_family(s))
            .collect()
    } else {
        Vec::new()
    };
    let my_family = cb.family();
    let fam_favs: Vec<openrig_fx::bundle::Favorite> = favorites
        .iter()
        .filter(|f| my_family.is_some() && f.block.family() == my_family)
        .cloned()
        .collect();

    let comp_gain_db = meters
        .block_gain_db
        .iter()
        .find(|(id, _)| *id == block.id)
        .map(|(_, db)| *db);
    let card_meters = crate::fx_card::CardMeters {
        comp_gain_db,
        comp_in_db: meters.comp_io_db.map(|(i, _)| i),
        comp_out_db: meters.comp_io_db.map(|(_, o)| o),
        gate_open: meters.gate_open,
        frozen: meters.frozen,
    };

    let position = state.chain.blocks.iter().position(|b| b.id == block.id);
    let card_ctx = crate::fx_card::CardCtx {
        saved: saved_cb.as_ref(),
        bpm: if vis.tempo_sync { state.tempo_bpm } else { None },
        selected: true,
        lanes: vis.parallel_split && state.chain.split.as_ref().is_some_and(|s| s.enabled),
        lock: block.locked,
        position,
        meters: card_meters,
        asset_status: None,
        recent: &[],
        favorites: &fam_favs,
        families: &families,
        tone3000: vis.tone3000,
        spectrum,
    };

    let mut host = UnifiedCardHost {
        block_id: block.id,
        asset_note: block.asset_note.as_deref(),
        param_limits: &block.param_limits,
        state,
        controls,
        mapping_picks,
        extra_cmds: Vec::new(),
        extra_actions: Vec::new(),
        can_load_ir: vis.ir_load,
        can_tone3000: vis.tone3000,
        can_remove: vis.add_remove_blocks,
        remove_clicked: false,
    };

    let out = crate::fx_card::show(ui, cb, &card_ctx, &mut host);
    cmds.extend(host.extra_cmds);
    inspector_actions.extend(host.extra_actions);
    if host.remove_clicked {
        cmds.push(DeviceCommand::RemoveBlock(block.id));
        return;
    }
    if out.changed {
        if let Ok(val) = serde_json::to_value(&*cb) {
            cmds.push(DeviceCommand::ApplyFxBlock {
                block: block.id,
                fx_block: val,
            });
        }
    }
    for act in out.actions {
        match act {
            crate::fx_card::CardAction::LoadAsset(kind) => match kind {
                crate::fx_card::AssetKind::Nam => {
                    inspector_actions.push(InspectorAction::LoadNam(block.id));
                }
                crate::fx_card::AssetKind::Ir => {
                    inspector_actions.push(InspectorAction::LoadIr(block.id));
                }
                crate::fx_card::AssetKind::Ir2 => {
                    inspector_actions.push(InspectorAction::LoadIr2(block.id));
                }
            },
            crate::fx_card::CardAction::OpenRecent(kind, path) => {
                let p = path.to_string_lossy().to_string();
                match kind {
                    crate::fx_card::AssetKind::Nam => cmds.push(DeviceCommand::LoadNam {
                        block: block.id,
                        path: p,
                    }),
                    crate::fx_card::AssetKind::Ir => cmds.push(DeviceCommand::LoadIr {
                        block: block.id,
                        path: p,
                    }),
                    crate::fx_card::AssetKind::Ir2 => cmds.push(DeviceCommand::LoadIr2 {
                        block: block.id,
                        path: p,
                    }),
                }
            }
            crate::fx_card::CardAction::ClearAsset(kind) => {
                cmds.push(DeviceCommand::ClearAsset {
                    block: block.id,
                    role: kind.role().to_string(),
                });
            }
            crate::fx_card::CardAction::BrowseTone3000(kind) => {
                inspector_actions.push(InspectorAction::BrowseTone3000 {
                    block: block.id,
                    is_ir: kind != crate::fx_card::AssetKind::Nam,
                });
            }
            crate::fx_card::CardAction::SaveFavorite(name) => {
                inspector_actions.push(InspectorAction::SaveFavorite {
                    name,
                    block: cb.clone(),
                });
            }
            crate::fx_card::CardAction::DeleteFavorite(name) => {
                inspector_actions.push(InspectorAction::DeleteFavorite(name));
            }
            crate::fx_card::CardAction::ToggleLock => {
                cmds.push(DeviceCommand::ToggleBlockLock(block.id));
            }
            crate::fx_card::CardAction::MoveToLane(lane) => {
                let dev_lane = match lane {
                    openrig_fx::chain::Lane::Pre => openrig_device::Lane::Pre,
                    openrig_fx::chain::Lane::A => openrig_device::Lane::A,
                    openrig_fx::chain::Lane::B => openrig_device::Lane::B,
                    openrig_fx::chain::Lane::Post => openrig_device::Lane::Post,
                };
                let idx = state
                    .chain
                    .blocks
                    .iter()
                    .position(|b| b.id == block.id)
                    .unwrap_or(0);
                cmds.push(DeviceCommand::MoveBlock {
                    block: block.id,
                    lane: dev_lane,
                    index: idx,
                });
            }
            crate::fx_card::CardAction::FreezeTrigger(pressed) => {
                cmds.push(DeviceCommand::FreezeTrigger {
                    block: block.id,
                    pressed,
                });
            }
        }
    }
}

fn show_block_card(
    ui: &mut egui::Ui,
    block: &BlockState,
    state: &RigState,
    vis: &VisibleControls,
    controls: &UnifiedControls,
    cmds: &mut Vec<DeviceCommand>,
    mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
) {
    let tempo_bpm = state.tempo_bpm;
    let color = block_color(&block.category_label);
    let title = block_display_name(block);
    let dirty = block.is_dirty();

    rig::card_frame(true, color).show(ui, |ui| {
        ui.horizontal(|ui| {
            if block.toggleable {
                let btn_txt = if block.on { "ON" } else { "OFF" };
                let btn_col = if block.on { color } else { theme::MUTED };
                let target = UnifiedTarget::ToggleBlock(block.id);
                let info = controls.mapping_info(&target);
                let r = ui.add(egui::Button::new(RichText::new(btn_txt).strong().color(btn_col)));
                if r.clicked() {
                    cmds.push(DeviceCommand::SetBlockOn {
                        block: block.id,
                        on: !block.on,
                    });
                }
                if let Some(act) = attach_mapping_menu(&r, &info, |_| {}) {
                    let lbl = target.label(Some(state));
                    mapping_picks.push((target, lbl, act));
                }
            }
            ui.label(
                RichText::new(&block.category_label)
                    .size(11.0)
                    .strong()
                    .color(color),
            );
            ui.label(RichText::new(&title).size(14.5).strong().color(theme::TEXT));
            if dirty {
                ui.label(RichText::new("*").size(14.0).strong().color(rig::unsaved::UNSAVED));
            }
            if vis.per_type_settings && !block.unsaved_types.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "({} other type unsaved)",
                        block.unsaved_types.len()
                    ))
                    .size(11.0)
                    .color(rig::unsaved::UNSAVED),
                );
            }
            if vis.add_remove_blocks {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(RichText::new("Remove").color(theme::ERR))
                        .clicked()
                    {
                        cmds.push(DeviceCommand::RemoveBlock(block.id));
                    }
                });
            }
        });

        ui.add_space(6.0);

        #[cfg(feature = "fx")]
        if vis.change_block_type {
            if let ModelRef::Fx { id: cur_id } = &block.model {
                if let Some(cur_model) = openrig_fx::catalog::model(cur_id) {
                    let family = cur_model.family;
                    ui.horizontal(|ui| {
                        rig::left_label(ui, 128.0, RichText::new("Model").size(12.0).color(theme::MUTED));
                        egui::ComboBox::from_id_salt(("fx_model_pick", block.id))
                            .selected_text(cur_model.name)
                            .show_ui(ui, |ui| {
                                for m in openrig_fx::catalog::models().filter(|m| m.family == family) {
                                    let sel = m.id == cur_id.as_str();
                                    let lbl = if block.unsaved_types.iter().any(|u| u == m.id || u.contains(m.name)) {
                                        format!("{} *", m.name)
                                    } else {
                                        m.name.to_string()
                                    };
                                    if ui.selectable_label(sel, lbl).clicked() && !sel {
                                        cmds.push(DeviceCommand::ChangeModel {
                                            block: block.id,
                                            model: ModelRef::Fx { id: m.id.to_string() },
                                        });
                                    }
                                }
                            });
                    });
                    ui.add_space(4.0);
                }
            }
        }

        if (vis.nam_load || vis.ir_load) && block.asset.is_some() {
            if let Some(asset) = &block.asset {
                ui.horizontal(|ui| {
                    rig::left_label(ui, 128.0, RichText::new("Loaded File").size(12.0).color(theme::MUTED));
                    ui.label(RichText::new(&asset.name).size(12.0).color(theme::TEXT));
                });
                ui.add_space(4.0);
            }
        }

        if vis.tempo_sync {
            if let Some(cur_div) = block.tempo_div {
                ui.horizontal_wrapped(|ui| {
                    let bpm_lbl = tempo_bpm
                        .map(|b| format!("Tempo Sync ({b:.0} BPM)"))
                        .unwrap_or_else(|| "Tempo Sync".into());
                    rig::left_label(ui, 128.0, RichText::new(bpm_lbl).size(12.0).color(theme::MUTED));
                    for opt in [
                        TempoDiv::Free,
                        TempoDiv::Quarter,
                        TempoDiv::DottedEighth,
                        TempoDiv::Eighth,
                        TempoDiv::TripletEighth,
                        TempoDiv::Half,
                    ] {
                        if ui
                            .selectable_label(cur_div == opt, tempo_div_label(opt))
                            .clicked()
                            && cur_div != opt
                        {
                            cmds.push(DeviceCommand::SetBlockTempoDiv {
                                block: block.id,
                                div: opt,
                            });
                        }
                    }
                });
                ui.add_space(4.0);
            }
        }

        for p in &block.params {
            #[cfg(feature = "fx")]
            let fx_fmt = match &block.model {
                ModelRef::Fx { id } => openrig_fx::catalog::model(id)
                    .map(|m| m.format(p.id as usize, p.value.round().clamp(0.0, 255.0) as u8))
                    .filter(|s| !s.is_empty()),
                _ => None,
            };
            #[cfg(not(feature = "fx"))]
            let fx_fmt: Option<String> = None;

            let param_target = UnifiedTarget::Param {
                block: block.id,
                param: p.id,
            };
            let param_info = controls.mapping_info(&param_target);
            let (val_opt, map_act) =
                draw_param_row(ui, (block.id, p.id), p, fx_fmt, Some(&param_info));
            if let Some(val) = val_opt {
                cmds.push(DeviceCommand::SetParam {
                    block: block.id,
                    param: p.id,
                    value: val,
                });
            }
            if let Some(act) = map_act {
                let lbl = param_target.label(Some(state));
                mapping_picks.push((param_target, lbl, act));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_input_card(
    ui: &mut egui::Ui,
    state: &RigState,
    vis: &VisibleControls,
    meters: &MeterFrame,
    controls: &UnifiedControls,
    cmds: &mut Vec<DeviceCommand>,
    mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
    inspector_actions: &mut Vec<InspectorAction>,
) {
    let di_mode = state.io.di_looper.as_ref().map(|d| d.mode).unwrap_or(DiLooperMode::Idle);
    let color = match di_mode {
        DiLooperMode::Recording => theme::ERR,
        DiLooperMode::Armed => theme::WARN,
        DiLooperMode::Playing => theme::OK,
        DiLooperMode::Idle => {
            if state.test_riff {
                theme::WARN
            } else {
                theme::CYAN
            }
        }
    };
    rig::card_frame(true, color).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let (bar, _) = ui.allocate_exact_size(egui::vec2(5.0, 28.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(bar, egui::CornerRadius::same(3), color);
            ui.vertical(|ui| {
                ui.label(RichText::new("INPUT · STAGE 0").size(10.0).color(theme::MUTED));
                ui.label(
                    RichText::new(if state.io.di_looper.is_some() {
                        "Guitar Input, Test Riff & DI Riff Looper"
                    } else if state.io.has_test_riff {
                        "Guitar Input & Test Riff"
                    } else {
                        "Guitar Input & Level"
                    })
                    .size(16.0)
                    .strong()
                    .color(theme::TEXT),
                );
            });
            if vis.io_meters {
                ui.add_space(16.0);
                let peak = meters.input_peak[0].max(meters.input_peak[1]);
                let active = state
                    .io
                    .audio_engine
                    .as_ref()
                    .map(|a| a.running)
                    .unwrap_or_else(|| state.connection.is_connected());
                rig::flow::level_meter(ui, "Guitar In", peak, active);
            }
        });

        if state.io.has_test_riff {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                rig::inline_label(ui, RichText::new("Input Source:").size(12.0).color(theme::MUTED));
                let mut is_riff = state.test_riff;
                let prev = is_riff;
                ui.selectable_value(&mut is_riff, false, "1/4\" Guitar Jack")
                    .on_hover_text("Process live guitar from the 1/4\" instrument input");
                ui.selectable_value(&mut is_riff, true, "Test Riff -> Chain")
                    .on_hover_text("Feed built-in dry rock guitar DI riff straight into the signal chain");
                if is_riff != prev {
                    if di_mode != DiLooperMode::Idle {
                        cmds.push(DeviceCommand::DiLooper(DiLooperCmd::Stop));
                    }
                    cmds.push(DeviceCommand::SetTestRiff(is_riff));
                }
            });
        }

        ui.add_space(6.0);
        for g in &state.globals {
            let low = g.spec.label.to_ascii_lowercase();
            // Input card shows input trim / input-stage globals (not amp tone stack or master output).
            if low.contains("volume")
                || low.contains("headphone")
                || low.contains("boost")
                || low.contains("amp ")
            {
                continue;
            }
            let target = UnifiedTarget::Global(g.id);
            let info = controls.mapping_info(&target);
            let (val_opt, map_act) = draw_param_row(ui, ("global_in", g.id), g, None, Some(&info));
            if let Some(val) = val_opt {
                cmds.push(DeviceCommand::SetGlobal {
                    param: g.id,
                    value: val,
                });
            }
            if let Some(act) = map_act {
                let lbl = target.label(Some(state));
                mapping_picks.push((target, lbl, act));
            }
            if low.contains("trim") && (g.value - g.spec.default).abs() > 0.05 {
                ui.horizontal(|ui| {
                    ui.add_space(132.0);
                    if ui
                        .small_button("0 dB")
                        .on_hover_text("Reset Input Trim to 0.0 dB")
                        .clicked()
                    {
                        cmds.push(DeviceCommand::SetGlobal {
                            param: g.id,
                            value: g.spec.default,
                        });
                    }
                });
            }
        }
        if let Some(di) = &state.io.di_looper {
            show_di_looper_section(ui, di, color, cmds, inspector_actions);
        }
        if vis.host_audio_engine {
            if let Some(audio) = &state.io.audio_engine {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    rig::left_label(
                        ui,
                        128.0,
                        RichText::new("Audio Engine").size(12.0).color(theme::MUTED),
                    );
                    let status = if audio.running {
                        format!(
                            "Running ({} Hz, {} frames)",
                            audio.sample_rate_hz, audio.buffer_frames
                        )
                    } else {
                        "Stopped".into()
                    };
                    ui.label(
                        RichText::new(status)
                            .size(12.0)
                            .color(if audio.running { theme::OK } else { theme::MUTED }),
                    );
                });
            }
        }
    });
}

fn show_di_looper_section(
    ui: &mut egui::Ui,
    di: &DiLooperState,
    accent: egui::Color32,
    cmds: &mut Vec<DeviceCommand>,
    inspector_actions: &mut Vec<InspectorAction>,
) {
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);

    let has_loop = di.sample_count > 0 || !di.waveform.is_empty();
    let save_id = egui::Id::new("unified_di_save_name");
    let mut save_name: String = ui.data(|d| d.get_temp(save_id)).unwrap_or_default();

    ui.horizontal_wrapped(|ui| {
        rig::inline_label(
            ui,
            RichText::new("DI Riff Looper:").strong().size(12.0).color(theme::TEXT),
        );

        let is_rec = matches!(di.mode, DiLooperMode::Armed | DiLooperMode::Recording);
        let rec_lbl = match di.mode {
            DiLooperMode::Armed => "Cancel Arm",
            DiLooperMode::Recording => "Stop & Loop",
            _ => "Rec DI",
        };
        let rec_col = if is_rec {
            theme::ERR
        } else {
            egui::Color32::from_rgb(240, 110, 110)
        };
        if ui
            .add(egui::Button::new(
                RichText::new(rec_lbl).strong().size(11.5).color(rec_col),
            ))
            .on_hover_text(
                "Record your raw dry guitar DI (before amps/FX), then auto-loop it back through the rig so you can tweak hands-free",
            )
            .clicked()
        {
            cmds.push(DeviceCommand::DiLooper(DiLooperCmd::ToggleRecord));
        }

        let is_play = di.mode == DiLooperMode::Playing;
        let play_lbl = if is_play { "Stop Loop" } else { "Loop DI" };
        let play_col = if is_play { theme::OK } else { theme::TEXT };
        if ui
            .add_enabled(
                di.sample_count > 0 || is_play,
                egui::Button::new(RichText::new(play_lbl).strong().size(11.5).color(play_col)),
            )
            .on_hover_text("Loop the recorded or loaded Dry DI straight into Stage 0")
            .clicked()
        {
            cmds.push(DeviceCommand::DiLooper(DiLooperCmd::TogglePlay));
        }

        let mut auto_s = di.auto_start;
        if ui
            .checkbox(
                &mut auto_s,
                RichText::new("Auto-Start on Strum").size(11.5).color(theme::MUTED),
            )
            .on_hover_text(
                "Wait until you strum your guitar before starting the DI recording (includes 25 ms pre-roll)",
            )
            .changed()
        {
            cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SetAutoStart(auto_s)));
        }

        ui.separator();
        ui.menu_button(
            RichText::new(format!("My DI Riffs ({}) ▾", di.saved_riffs.len()))
                .size(11.5)
                .color(theme::MUTED),
            |ui| {
                ui.set_min_width(190.0);
                if di.saved_riffs.is_empty() {
                    ui.label(
                        RichText::new("No saved DI riffs yet")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                } else {
                    for riff in &di.saved_riffs {
                        crate::adaptive::row(ui, |ui| {
                            if ui.button(&riff.name).clicked() {
                                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::LoadPath(
                                    riff.path.clone(),
                                )));
                                ui.close_menu();
                            }
                            if ui
                                .small_button("x")
                                .on_hover_text("Delete saved DI riff")
                                .clicked()
                            {
                                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::DeleteSaved(
                                    riff.path.clone(),
                                )));
                            }
                        });
                    }
                }
                ui.separator();
                if ui.button("Import .wav DI file...").clicked() {
                    inspector_actions.push(InspectorAction::ImportDiWav);
                    ui.close_menu();
                }
            },
        );

        if has_loop {
            ui.separator();
            let enter = crate::text_field::TextField::singleline(&mut save_name)
                .title("Riff name")
                .hint("Save riff name...")
                .with(|te| te.desired_width(120.0))
                .show(ui)
                .submitted;
            if (ui.small_button("Save Riff").clicked() || enter) && !save_name.trim().is_empty() {
                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SaveAs(
                    save_name.trim().to_string(),
                )));
                save_name.clear();
            }
            if ui
                .small_button("Clear")
                .on_hover_text("Clear current DI loop buffer")
                .clicked()
            {
                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::Clear));
            }
        } else if let Some(note) = &di.note {
            ui.label(RichText::new(note).size(11.0).color(accent));
        }
    });
    ui.data_mut(|d| d.insert_temp(save_id, save_name));

    if has_loop {
        ui.add_space(6.0);
        let wf_w = ui.available_width().max(200.0);
        let (wf_rect, _) = ui.allocate_exact_size(egui::vec2(wf_w, 38.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(
            wf_rect,
            egui::CornerRadius::same(6),
            egui::Color32::from_rgb(16, 18, 24),
        );

        let x_s = wf_rect.left() + wf_rect.width() * di.trim_start;
        let x_e = wf_rect.left() + wf_rect.width() * di.trim_end;
        let active_rect = egui::Rect::from_min_max(
            egui::pos2(x_s, wf_rect.top()),
            egui::pos2(x_e, wf_rect.bottom()),
        );
        p.rect_filled(
            active_rect,
            egui::CornerRadius::same(2),
            egui::Color32::from_rgb(24, 34, 38),
        );

        if !di.waveform.is_empty() {
            let n = di.waveform.len() as f32;
            let cy = wf_rect.center().y;
            let max_h = wf_rect.height() * 0.44;
            for (i, &amp) in di.waveform.iter().enumerate() {
                let frac = (i as f32 + 0.5) / n;
                let x = wf_rect.left() + frac * wf_rect.width();
                let h = (amp * max_h).max(1.0);
                let in_range = frac >= di.trim_start && frac <= di.trim_end;
                let col = if di.mode == DiLooperMode::Recording {
                    theme::ERR
                } else if in_range {
                    egui::Color32::from_rgb(80, 200, 215)
                } else {
                    egui::Color32::from_rgb(60, 64, 74)
                };
                p.line_segment(
                    [egui::pos2(x, cy - h), egui::pos2(x, cy + h)],
                    egui::Stroke::new(1.8_f32, col),
                );
            }
        }
        p.line_segment(
            [egui::pos2(x_s, wf_rect.top()), egui::pos2(x_s, wf_rect.bottom())],
            egui::Stroke::new(1.5_f32, theme::WARN),
        );
        p.line_segment(
            [egui::pos2(x_e, wf_rect.top()), egui::pos2(x_e, wf_rect.bottom())],
            egui::Stroke::new(1.5_f32, theme::WARN),
        );
        if di.mode == DiLooperMode::Playing {
            let px = wf_rect.left() + wf_rect.width() * di.playhead;
            p.line_segment(
                [egui::pos2(px, wf_rect.top()), egui::pos2(px, wf_rect.bottom())],
                egui::Stroke::new(2.0_f32, theme::OK),
            );
        }
        p.rect_stroke(
            wf_rect,
            egui::CornerRadius::same(6),
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(50, 54, 64)),
            egui::StrokeKind::Inside,
        );
        if !di.active_name.is_empty() {
            p.text(
                egui::pos2(wf_rect.left() + 6.0, wf_rect.top() + 3.0),
                egui::Align2::LEFT_TOP,
                &di.active_name,
                egui::FontId::proportional(9.5),
                theme::TEXT.gamma_multiply(0.75),
            );
        }

        if let Some(v) = &di.os_volume {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&v.label).size(11.0).color(theme::MUTED));
                let mut pct = (v.level * 100.0).round();
                let mut r = ui.add(rig::primary_slider(ui, &mut pct, 0.0..=100.0).show_value(false));
                rig::reset_on_double_click(ui, &mut r, &mut pct, 100.0);
                if r.changed() {
                    cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SetOsVolume(pct / 100.0)));
                }
                ui.label(
                    RichText::new(format!("{pct:.0}%"))
                        .monospace()
                        .size(11.0)
                        .color(theme::TEXT),
                );
                if v.level >= 0.995 && !v.muted {
                    ui.label(
                        RichText::new("Loop plays at the level it was recorded")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                } else {
                    let msg = if v.muted {
                        v.muted_note.clone()
                    } else {
                        format!("Loop plays {:.0} dB quieter than recorded", -v.db)
                    };
                    ui.label(RichText::new(msg).size(11.0).color(theme::WARN));
                    if ui.small_button("Set to 100%").clicked() {
                        cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SetOsVolume(1.0)));
                    }
                }
            });
        } else if let Some(note) = &di.os_volume_absent_note {
            ui.add_space(4.0);
            ui.label(RichText::new(note).size(11.0).color(theme::MUTED));
        }

        let sr = di.sample_rate.max(1) as f32;
        let total_secs = di.sample_count as f32 / sr;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let mut ts = di.trim_start;
            let mut te = di.trim_end;
            ui.label(
                RichText::new(format!("Start {:.2}s", ts * total_secs))
                    .monospace()
                    .size(11.0)
                    .color(theme::MUTED),
            );
            let mut r_s = ui.add(egui::Slider::new(&mut ts, 0.0..=0.96).show_value(false));
            rig::reset_on_double_click(ui, &mut r_s, &mut ts, 0.0);
            ui.label(
                RichText::new(format!("End {:.2}s", te * total_secs))
                    .monospace()
                    .size(11.0)
                    .color(theme::MUTED),
            );
            let mut r_e = ui.add(egui::Slider::new(&mut te, 0.04..=1.0).show_value(false));
            rig::reset_on_double_click(ui, &mut r_e, &mut te, 1.0);
            if r_s.changed() || r_e.changed() {
                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SetTrim {
                    start: ts,
                    end: te,
                }));
            }

            let mut g_db = di.gain_db;
            ui.separator();
            ui.label(RichText::new("DI Level:").size(11.0).color(theme::MUTED));
            let g_r = ui
                .add(
                    egui::DragValue::new(&mut g_db)
                        .range(-12.0..=12.0)
                        .speed(0.2)
                        .fixed_decimals(1)
                        .suffix(" dB"),
                )
                .on_hover_text("Adjust looped DI level (-12 to +12 dB)");
            if g_r.changed() {
                cmds.push(DeviceCommand::DiLooper(DiLooperCmd::SetGainDb(g_db)));
            }

            if let Some(note) = &di.note {
                ui.separator();
                ui.label(RichText::new(note).size(11.0).color(accent));
            }
        });
    }
}

fn pc_mirror_to_dual_cfg(c: &PcMirrorConfig) -> openrig_audio::DualRigConfig {
    use openrig_audio::{BufferPreference, ChannelMix, LatencyMode};
    openrig_audio::DualRigConfig {
        listen_enabled: c.listen_enabled,
        output_device_id: c.output_device_id.clone(),
        monitor_mix: match c.monitor_mix {
            1 => ChannelMix::LeftMono,
            2 => ChannelMix::RightMono,
            _ => ChannelMix::Stereo,
        },
        latency_mode: if c.latency_mode == 1 {
            LatencyMode::Exclusive
        } else {
            LatencyMode::SharedLowLatency
        },
        buffer_preference: match c.buffer_preference {
            1 => BufferPreference::Samples32,
            2 => BufferPreference::Samples64,
            3 => BufferPreference::Samples128,
            4 => BufferPreference::Samples256,
            5 => BufferPreference::Samples512,
            _ => BufferPreference::AutoLowest,
        },
        keep_rig_daw_shareable: c.keep_rig_daw_shareable,
        monitor_gain_db: c.monitor_gain_db,
        input_send_enabled: c.input_send_enabled,
        input_device_id: c.input_device_id.clone(),
    }
}

fn dual_cfg_to_pc_mirror(c: &openrig_audio::DualRigConfig) -> PcMirrorConfig {
    use openrig_audio::{BufferPreference, ChannelMix, LatencyMode};
    PcMirrorConfig {
        listen_enabled: c.listen_enabled,
        output_device_id: c.output_device_id.clone(),
        monitor_mix: match c.monitor_mix {
            ChannelMix::LeftMono => 1,
            ChannelMix::RightMono => 2,
            _ => 0,
        },
        latency_mode: if c.latency_mode == LatencyMode::Exclusive {
            1
        } else {
            0
        },
        buffer_preference: match c.buffer_preference {
            BufferPreference::Samples32 => 1,
            BufferPreference::Samples64 => 2,
            BufferPreference::Samples128 => 3,
            BufferPreference::Samples256 => 4,
            BufferPreference::Samples512 => 5,
            BufferPreference::AutoLowest => 0,
        },
        keep_rig_daw_shareable: c.keep_rig_daw_shareable,
        monitor_gain_db: c.monitor_gain_db,
        input_send_enabled: c.input_send_enabled,
        input_device_id: c.input_device_id.clone(),
    }
}

fn show_pc_mirror_card(
    ui: &mut egui::Ui,
    mirror: &PcMirrorState,
    cmds: &mut Vec<DeviceCommand>,
) {
    let mut cfg = pc_mirror_to_dual_cfg(&mirror.config);
    let mut tel = openrig_audio::DualRigTelemetry::default();
    tel.monitor.active = mirror.telemetry.monitor_active;
    tel.monitor.peak = mirror.telemetry.monitor_peak;
    tel.monitor.destination_is_bluetooth = mirror.telemetry.monitor_is_bt;
    tel.monitor.status_note = mirror.telemetry.monitor_status_note.clone();
    tel.input_send.active = mirror.telemetry.input_send_active;
    tel.input_send.status_note = mirror.telemetry.input_send_status_note.clone();

    let outputs: Vec<openrig_audio::AudioEndpoint> = mirror
        .outputs
        .iter()
        .map(|e| openrig_audio::AudioEndpoint {
            id: e.id.clone(),
            name: e.name.clone(),
            is_default: false,
            likely_bluetooth: e.likely_bluetooth,
        })
        .collect();
    let inputs: Vec<openrig_audio::AudioEndpoint> = mirror
        .inputs
        .iter()
        .map(|e| openrig_audio::AudioEndpoint {
            id: e.id.clone(),
            name: e.name.clone(),
            is_default: false,
            likely_bluetooth: e.likely_bluetooth,
        })
        .collect();

    let labels = crate::views::audio_panel::AudioPanelLabels {
        rig_name: &mirror.rig_name,
        id_salt: "unified_mirror",
        left_mono_label: "Left (Wet) Centered",
        right_mono_label: "Right (Dry) Centered",
        show_reamp_send: mirror.show_reamp_send,
        show_engine_controls: mirror.show_engine_controls,
    };

    let resp = crate::views::audio_panel::show_dual_rig_panel(
        ui,
        &labels,
        &mut cfg,
        &tel,
        &outputs,
        &inputs,
    );
    if mirror.telemetry.monitor_active && !mirror.telemetry.monitor_summary.is_empty() {
        let col = if mirror.telemetry.monitor_is_bt {
            theme::WARN
        } else {
            theme::OK
        };
        ui.label(
            RichText::new(format!("Monitor: {}", mirror.telemetry.monitor_summary))
                .size(11.0)
                .color(col),
        );
    }
    if mirror.telemetry.input_send_active && !mirror.telemetry.input_send_summary.is_empty() {
        ui.label(
            RichText::new(format!("Re-Amp: {}", mirror.telemetry.input_send_summary))
                .size(11.0)
                .color(theme::CYAN),
        );
    }
    if resp.config_changed {
        cmds.push(DeviceCommand::SetPcMirrorConfig(dual_cfg_to_pc_mirror(&cfg)));
    }
    if resp.refresh_requested {
        cmds.push(DeviceCommand::RefreshPcMirrorDevices);
    }
}

#[allow(clippy::too_many_arguments)]
fn show_output_card(
    ui: &mut egui::Ui,
    state: &RigState,
    vis: &VisibleControls,
    meters: &MeterFrame,
    controls: &UnifiedControls,
    cmds: &mut Vec<DeviceCommand>,
    mapping_picks: &mut Vec<(UnifiedTarget, String, MappingAction)>,
) {
    let green = egui::Color32::from_rgb(75, 215, 130);
    rig::card_frame(true, green).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let (bar, _) = ui.allocate_exact_size(egui::vec2(5.0, 28.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(bar, egui::CornerRadius::same(3), green);
            ui.vertical(|ui| {
                ui.label(RichText::new("OUTPUT · FINAL STAGE").size(10.0).color(theme::MUTED));
                ui.label(
                    RichText::new("Master Output & Routing")
                        .size(16.0)
                        .strong()
                        .color(theme::TEXT),
                );
            });
            if vis.io_meters {
                ui.add_space(16.0);
                let peak = meters.output_peak[0].max(meters.output_peak[1]);
                let active = state
                    .io
                    .audio_engine
                    .as_ref()
                    .map(|a| a.running)
                    .unwrap_or_else(|| state.connection.is_connected());
                rig::flow::level_meter(ui, "Rig Out", peak, active);
            }
        });

        ui.add_space(10.0);

        // Sub-card 1: Pedal / Rig Outputs
        egui::Frame::NONE
            .fill(theme::CARD)
            .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(if vis.host_audio_engine {
                        "AUDIO OUTPUTS"
                    } else {
                        "PEDAL OUTPUTS"
                    })
                    .strong()
                    .size(11.0)
                    .color(green),
                );
                ui.add_space(6.0);

                if vis.host_audio_engine {
                    if let Some(audio) = &state.io.audio_engine {
                        ui.horizontal_wrapped(|ui| {
                            rig::left_label(
                                ui,
                                128.0,
                                RichText::new("PC Audio").size(12.0).color(theme::MUTED),
                            );
                            if audio.running {
                                if ui.button("Stop Audio").clicked() {
                                    cmds.push(DeviceCommand::AudioEngine(AudioCmd::Stop));
                                }
                            } else if ui
                                .add(egui::Button::new(
                                    RichText::new("Start Audio").strong().color(theme::CYAN),
                                ))
                                .clicked()
                            {
                                cmds.push(DeviceCommand::AudioEngine(AudioCmd::Start));
                            }
                            if ui.small_button("Refresh Devices").clicked() {
                                cmds.push(DeviceCommand::AudioEngine(AudioCmd::RefreshDevices));
                            }
                        });
                        if !audio.available_inputs.is_empty() {
                            ui.horizontal(|ui| {
                                rig::left_label(
                                    ui,
                                    128.0,
                                    RichText::new("Input Device").size(12.0).color(theme::MUTED),
                                );
                                let cur = audio.input_device.as_deref().unwrap_or("System Default");
                                egui::ComboBox::from_id_salt("sa_audio_in")
                                    .selected_text(cur)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                audio.input_device.is_none(),
                                                "System Default",
                                            )
                                            .clicked()
                                        {
                                            cmds.push(DeviceCommand::AudioEngine(
                                                AudioCmd::SelectInput(String::new()),
                                            ));
                                        }
                                        for name in &audio.available_inputs {
                                            if ui
                                                .selectable_label(
                                                    audio.input_device.as_deref()
                                                        == Some(name.as_str()),
                                                    name,
                                                )
                                                .clicked()
                                            {
                                                cmds.push(DeviceCommand::AudioEngine(
                                                    AudioCmd::SelectInput(name.clone()),
                                                ));
                                            }
                                        }
                                    });
                            });
                        }
                        if !audio.available_outputs.is_empty() {
                            ui.horizontal(|ui| {
                                rig::left_label(
                                    ui,
                                    128.0,
                                    RichText::new("Output Device").size(12.0).color(theme::MUTED),
                                );
                                let cur =
                                    audio.output_device.as_deref().unwrap_or("System Default");
                                egui::ComboBox::from_id_salt("sa_audio_out")
                                    .selected_text(cur)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                audio.output_device.is_none(),
                                                "System Default",
                                            )
                                            .clicked()
                                        {
                                            cmds.push(DeviceCommand::AudioEngine(
                                                AudioCmd::SelectOutput(String::new()),
                                            ));
                                        }
                                        for name in &audio.available_outputs {
                                            if ui
                                                .selectable_label(
                                                    audio.output_device.as_deref()
                                                        == Some(name.as_str()),
                                                    name,
                                                )
                                                .clicked()
                                            {
                                                cmds.push(DeviceCommand::AudioEngine(
                                                    AudioCmd::SelectOutput(name.clone()),
                                                ));
                                            }
                                        }
                                    });
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            rig::left_label(
                                ui,
                                128.0,
                                RichText::new("Input Channel").size(12.0).color(theme::MUTED),
                            );
                            for (idx, lbl) in
                                [(0u8, "Input 1"), (1, "Input 2"), (2, "1 + 2"), (3, "Stereo")]
                            {
                                if ui.selectable_label(audio.input_channel == idx, lbl).clicked()
                                    && audio.input_channel != idx
                                {
                                    cmds.push(DeviceCommand::AudioEngine(
                                        AudioCmd::SetInputChannel(idx),
                                    ));
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            rig::left_label(
                                ui,
                                128.0,
                                RichText::new("Latency Mode").size(12.0).color(theme::MUTED),
                            );
                            for (idx, lbl) in [(0u8, "Shared Low-Latency"), (1, "Exclusive")] {
                                if ui.selectable_label(audio.latency_mode == idx, lbl).clicked()
                                    && audio.latency_mode != idx
                                {
                                    cmds.push(DeviceCommand::AudioEngine(
                                        AudioCmd::SetLatencyMode(idx),
                                    ));
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            rig::left_label(
                                ui,
                                128.0,
                                RichText::new("Buffer Size").size(12.0).color(theme::MUTED),
                            );
                            for frames in [32u32, 64, 128, 256, 512] {
                                if ui
                                    .selectable_label(
                                        audio.buffer_frames == frames,
                                        format!("{frames}"),
                                    )
                                    .clicked()
                                    && audio.buffer_frames != frames
                                {
                                    cmds.push(DeviceCommand::AudioEngine(
                                        AudioCmd::SetBufferFrames(frames),
                                    ));
                                }
                            }
                        });
                        if audio.running {
                            ui.label(
                                RichText::new(format!(
                                    "Active: {} Hz | {:.1} ms latency | {:.0}% DSP",
                                    audio.sample_rate_hz, audio.latency_ms, audio.dsp_percent
                                ))
                                .size(11.5)
                                .color(theme::OK),
                            );
                        }
                    }
                }

                // Aligned Output Routing + USB Audio Format rows (ToneX One v1.4.90 form layout)
                let label_w = crate::widgets::form_label_width(
                    ui,
                    &[
                        "USB to computer",
                        "Headphones / line out",
                        "USB audio format",
                    ],
                ) + 12.0;

                if vis.output_routing {
                    if let Some(routing) = state.io.output_routing {
                        let mut next = routing;
                        let mode_lbl = |m: OutputRouteMode| match m {
                            OutputRouteMode::StereoWet => "Stereo Wet",
                            OutputRouteMode::LeftWetRightDry => "L Wet / R Dry",
                            OutputRouteMode::StereoDry => "Stereo Dry",
                            OutputRouteMode::Off => "Off",
                        };
                        crate::widgets::form_row(ui, label_w, "USB to computer", |ui| {
                            for m in [
                                OutputRouteMode::StereoWet,
                                OutputRouteMode::LeftWetRightDry,
                                OutputRouteMode::StereoDry,
                                OutputRouteMode::Off,
                            ] {
                                ui.selectable_value(&mut next.usb_mode, m, mode_lbl(m));
                            }
                            ui.add_space(10.0);
                            if ui
                                .selectable_label(!next.usb_per_preset, "Global")
                                .on_hover_text(
                                    "Same on every preset set to Global: a change here changes them all",
                                )
                                .clicked()
                            {
                                next.usb_per_preset = false;
                            }
                            if ui
                                .selectable_label(next.usb_per_preset, "Per preset")
                                .on_hover_text("This preset keeps its own mode (saved with the preset)")
                                .clicked()
                            {
                                next.usb_per_preset = true;
                            }
                        });
                        crate::widgets::form_row(ui, label_w, "Headphones / line out", |ui| {
                            for m in [
                                OutputRouteMode::StereoWet,
                                OutputRouteMode::LeftWetRightDry,
                                OutputRouteMode::StereoDry,
                                OutputRouteMode::Off,
                            ] {
                                ui.selectable_value(&mut next.phones_mode, m, mode_lbl(m));
                            }
                            ui.add_space(10.0);
                            if ui
                                .selectable_label(!next.phones_per_preset, "Global")
                                .on_hover_text(
                                    "Same on every preset set to Global: a change here changes them all",
                                )
                                .clicked()
                            {
                                next.phones_per_preset = false;
                            }
                            if ui
                                .selectable_label(next.phones_per_preset, "Per preset")
                                .on_hover_text("This preset keeps its own mode (saved with the preset)")
                                .clicked()
                            {
                                next.phones_per_preset = true;
                            }
                        });
                        crate::widgets::form_row(ui, label_w, "", |ui| {
                            ui.checkbox(
                                &mut next.mix_computer_playback,
                                "Mix in computer playback",
                            )
                            .on_hover_text(
                                "Hear what the computer plays (DAW, plugins, backing tracks) on the headphones / line out",
                            );
                        });
                        if next != routing {
                            cmds.push(DeviceCommand::SetOutputRouting(next));
                        }
                    }
                }

                if vis.usb_audio_format {
                    if let Some(fmt) = &state.io.usb_audio_format {
                        ui.add_space(4.0);
                        crate::widgets::form_row(ui, label_w, "USB audio format", |ui| {
                            if ui
                                .selectable_label(fmt.high_speed_24bit, "24-bit · High-Speed")
                                .on_hover_text(
                                    "USB Audio Class 2: 24-bit / 48 kHz over High-Speed USB. Switching reconnects the pedal (~2 s)",
                                )
                                .clicked()
                                && !fmt.high_speed_24bit
                            {
                                cmds.push(DeviceCommand::SetUsbAudioHighSpeed24Bit(true));
                            }
                            if ui
                                .selectable_label(!fmt.high_speed_24bit, "16-bit · Compatibility")
                                .on_hover_text(
                                    "USB Audio Class 1: 16-bit / 48 kHz over Full-Speed USB for older hubs or hosts",
                                )
                                .clicked()
                                && fmt.high_speed_24bit
                            {
                                cmds.push(DeviceCommand::SetUsbAudioHighSpeed24Bit(false));
                            }
                        });
                        crate::widgets::form_row(ui, label_w, "", |ui| {
                            let col = if fmt.high_speed_24bit {
                                theme::OK
                            } else {
                                theme::MUTED
                            };
                            ui.label(
                                RichText::new(format!("Now: {}", fmt.active_description))
                                    .size(11.0)
                                    .color(col),
                            );
                        });
                    }
                }

                // Split preset quick toggle (FOH L Cab / Stage Amp R No Cab)
                if vis.parallel_split {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        rig::inline_label(
                            ui,
                            RichText::new("Split preset:").size(12.0).color(theme::MUTED),
                        );
                        let is_foh = state.io.foh_amp_split_active;
                        if ui
                            .selectable_label(!is_foh, "None")
                            .on_hover_text("No split: one signal path, in stereo")
                            .clicked()
                            && is_foh
                        {
                            cmds.push(DeviceCommand::SetOutputStereoWet);
                        }
                        if ui
                            .selectable_label(is_foh, "FOH L (Cab) · Stage Amp R (No Cab)")
                            .on_hover_text(
                                "Parallel Split: Left output goes through Cab 1 to FOH, Right output bypasses Cab for a stage power amp / cab",
                            )
                            .clicked()
                            && !is_foh
                        {
                            cmds.push(DeviceCommand::ApplyFohAmpSplit);
                        }
                    });
                }

                // Master Volume Mode (Follow Knob vs Per-Preset)
                if let Some(follow_cur) = state.io.vol_follow_knob {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        rig::inline_label(
                            ui,
                            RichText::new("Volume Mode:").size(12.0).color(theme::MUTED),
                        );
                        let mut follow = follow_cur;
                        ui.selectable_value(&mut follow, true, "Follow Knob")
                            .on_hover_text("Keep current Master Volume level across preset switches");
                        ui.selectable_value(&mut follow, false, "Per-Preset")
                            .on_hover_text("Recall each preset's saved output volume on switch");
                        if follow != follow_cur {
                            cmds.push(DeviceCommand::SetVolFollowKnob(follow));
                        }
                    });
                }

                // Master Volume & Headphone Boost sliders (with MIDI/Key right-click mapping!)
                ui.add_space(6.0);
                for g in &state.globals {
                    let low = g.spec.label.to_ascii_lowercase();
                    if !(low.contains("volume")
                        || low.contains("headphone")
                        || low.contains("boost"))
                    {
                        continue;
                    }
                    let target = UnifiedTarget::Global(g.id);
                    let info = controls.mapping_info(&target);
                    let (val_opt, map_act) =
                        draw_param_row(ui, ("global_out", g.id), g, None, Some(&info));
                    if let Some(val) = val_opt {
                        cmds.push(DeviceCommand::SetGlobal {
                            param: g.id,
                            value: val,
                        });
                    }
                    if let Some(act) = map_act {
                        let lbl = target.label(Some(state));
                        mapping_picks.push((target, lbl, act));
                    }
                }
            });

        // Sub-card 2: Alternative PC Outputs (Mirror & Re-Amp) for hardware processors
        if let Some(mirror) = &state.io.pc_mirror {
            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(theme::CARD)
                .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("ALTERNATIVE PC OUTPUTS (MIRROR & RE-AMP)")
                            .strong()
                            .size(11.0)
                            .color(theme::CYAN),
                    );
                    ui.add_space(6.0);
                    show_pc_mirror_card(ui, mirror, cmds);
                });
        }
    });
}

fn show_split_card(ui: &mut egui::Ui, state: &RigState, cmds: &mut Vec<DeviceCommand>) {
    let Some(mut split) = state.chain.split.clone() else {
        return;
    };
    let before = split.clone();
    rig::card_frame(true, theme::CYAN).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let (bar, _) = ui.allocate_exact_size(egui::vec2(5.0, 28.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(bar, egui::CornerRadius::same(3), theme::CYAN);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("PARALLEL ROUTING · SPLIT & MERGE")
                        .size(10.0)
                        .color(theme::MUTED),
                );
                ui.label(
                    RichText::new("Signal Split & Path A/B Mixer")
                        .size(16.0)
                        .strong()
                        .color(theme::TEXT),
                );
            });
            ui.add_space(12.0);
            ui.checkbox(&mut split.enabled, "Enabled");
            ui.checkbox(&mut split.invert_b, "Invert Phase B (180 deg)")
                .on_hover_text(
                    "Flip polarity of Path B: fixes thin/hollow sound when blending two amps or two cab IRs",
                );
            if ui
                .small_button("Pan L / R")
                .on_hover_text("Quickly pan Path A Left and Path B Right for wide stereo")
                .clicked()
            {
                split.pan_a = -0.8;
                split.pan_b = 0.8;
            }
            if ui.small_button("Center Both").clicked() {
                split.pan_a = 0.0;
                split.pan_b = 0.0;
            }
            if ui
                .selectable_label(state.io.foh_amp_split_active, "FOH L (Cab) · Amp R (No Cab)")
                .on_hover_text(
                    "One-click stage split: Left = FOH with Cab 1 ON, Right = Stage Amp with no Cab",
                )
                .clicked()
            {
                cmds.push(DeviceCommand::ApplyFohAmpSplit);
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            rig::inline_label(ui, RichText::new("Split Type:").size(12.0).color(theme::MUTED));
            ui.selectable_value(&mut split.crossover, false, "Y-Split (Full Signal to A & B)")
                .on_hover_text(
                    "Sends identical full-range guitar signal to both Path A and Path B (classic dual-amp or dual-cab)",
                );
            ui.selectable_value(
                &mut split.crossover,
                true,
                "Crossover (Lows -> A · Highs -> B)",
            )
            .on_hover_text(
                "Splits by frequency: low frequencies go to Path A, highs go to Path B",
            );
        });
        if split.crossover {
            ui.horizontal(|ui| {
                rig::left_label(
                    ui,
                    128.0,
                    RichText::new("Crossover Freq").size(12.0).color(theme::MUTED),
                );
                let r = ui.add(
                    egui::Slider::new(&mut split.crossover_hz, 80.0..=4000.0)
                        .logarithmic(true)
                        .show_value(false),
                );
                if r.double_clicked() {
                    split.crossover_hz = 500.0;
                }
                ui.label(
                    RichText::new(format!("{:.0} Hz", split.crossover_hz))
                        .monospace()
                        .size(11.5)
                        .color(theme::MUTED),
                );
            });
        }
        ui.horizontal(|ui| {
            rig::left_label(
                ui,
                128.0,
                RichText::new("A / B Blend").size(12.0).color(theme::MUTED),
            );
            let r = ui.add(egui::Slider::new(&mut split.blend, 0.0..=1.0).show_value(false));
            if r.double_clicked() {
                split.blend = 0.5;
            }
            let blend_lbl = if (split.blend - 0.5).abs() <= 0.02 {
                "A + B".into()
            } else if split.blend < 0.5 {
                format!("A + {:.0}% B", split.blend * 200.0)
            } else {
                format!("{:.0}% A + B", (1.0 - split.blend) * 200.0)
            };
            ui.label(
                RichText::new(blend_lbl)
                    .monospace()
                    .size(11.5)
                    .color(theme::MUTED),
            );
        });
        let pan_fmt = |v: f32| -> String {
            if v.abs() <= 0.03 {
                "Center".into()
            } else if v < 0.0 {
                format!("L {:.0}", (-v * 100.0).round())
            } else {
                format!("R {:.0}", (v * 100.0).round())
            }
        };
        ui.horizontal(|ui| {
            rig::left_label(
                ui,
                128.0,
                RichText::new("Path A Level").size(12.0).color(theme::MUTED),
            );
            let r =
                ui.add(egui::Slider::new(&mut split.level_a_db, -24.0..=6.0).show_value(false));
            if r.double_clicked() {
                split.level_a_db = 0.0;
            }
            ui.label(
                RichText::new(format!("{:+.1} dB", split.level_a_db))
                    .monospace()
                    .size(11.5)
                    .color(theme::MUTED),
            );
        });
        ui.horizontal(|ui| {
            rig::left_label(
                ui,
                128.0,
                RichText::new("Path A Pan").size(12.0).color(theme::MUTED),
            );
            let r = ui.add(egui::Slider::new(&mut split.pan_a, -1.0..=1.0).show_value(false));
            if r.double_clicked() {
                split.pan_a = 0.0;
            }
            ui.label(
                RichText::new(pan_fmt(split.pan_a))
                    .monospace()
                    .size(11.5)
                    .color(theme::MUTED),
            );
        });
        ui.horizontal(|ui| {
            rig::left_label(
                ui,
                128.0,
                RichText::new("Path B Level").size(12.0).color(theme::MUTED),
            );
            let r =
                ui.add(egui::Slider::new(&mut split.level_b_db, -24.0..=6.0).show_value(false));
            if r.double_clicked() {
                split.level_b_db = 0.0;
            }
            ui.label(
                RichText::new(format!("{:+.1} dB", split.level_b_db))
                    .monospace()
                    .size(11.5)
                    .color(theme::MUTED),
            );
        });
        ui.horizontal(|ui| {
            rig::left_label(
                ui,
                128.0,
                RichText::new("Path B Pan").size(12.0).color(theme::MUTED),
            );
            let r = ui.add(egui::Slider::new(&mut split.pan_b, -1.0..=1.0).show_value(false));
            if r.double_clicked() {
                split.pan_b = 0.0;
            }
            ui.label(
                RichText::new(pan_fmt(split.pan_b))
                    .monospace()
                    .size(11.5)
                    .color(theme::MUTED),
            );
        });
    });
    if split != before {
        cmds.push(DeviceCommand::SetSplit(split));
    }
}

/// UI state owned by `RigApp` for the Maintenance / Firmware modal and clickwrap confirmation.
#[derive(Debug, Default)]
pub struct MaintenanceModalState {
    pub confirm_job: Option<String>,
    pub confirm_wizard: Option<(String, WizardConfirm)>,
    pub risk_accepted: bool,
}

/// Action emitted by [`show_maintenance_modal`] for `RigApp` to execute off the UI thread.
#[derive(Debug, Clone)]
pub enum MaintenanceAction {
    StartJob(String),
    CancelJob,
    ImportBackup,
    ExportBackup { suggested_name: String },
    RevealFile(String),
}

const FW_MODAL_W: f32 = 500.0;
const FW_CARD_PAD_X: i8 = 14;
const FW_CARD_PAD_Y: i8 = 11;
const FW_BTN_H: f32 = 32.0;

fn wiz_tone_color(t: WizardTone) -> Color32 {
    match t {
        WizardTone::Ok => theme::OK,
        WizardTone::Cyan => theme::CYAN,
        WizardTone::Warn => theme::WARN,
        WizardTone::Err => theme::ERR,
        WizardTone::Muted => theme::MUTED,
    }
}

fn wiz_card_palette(t: WizardCardTone) -> (Color32, Color32, Color32) {
    // (fill, border, step-circle bg)
    match t {
        WizardCardTone::Done => (
            Color32::from_rgb(0x1c, 0x20, 0x28),
            Color32::from_rgb(0x2e, 0x34, 0x40),
            Color32::from_rgb(0x1f, 0x6b, 0x43),
        ),
        WizardCardTone::ActiveCyan => (
            Color32::from_rgb(0x16, 0x22, 0x2c),
            theme::CYAN.gamma_multiply(0.55),
            Color32::from_rgb(0x19, 0x6f, 0x8a),
        ),
        WizardCardTone::ActiveWarn => (
            Color32::from_rgb(0x23, 0x1e, 0x17),
            theme::WARN.gamma_multiply(0.55),
            Color32::from_rgb(0x8e, 0x62, 0x18),
        ),
        WizardCardTone::Locked => (
            Color32::from_rgb(0x17, 0x1a, 0x20),
            Color32::from_rgb(0x26, 0x2b, 0x34),
            Color32::from_rgb(0x30, 0x35, 0x40),
        ),
    }
}

fn wiz_btn_palette(style: WizardBtnStyle, enabled: bool) -> (Color32, Color32, Color32) {
    if !enabled {
        return (
            Color32::from_rgb(0x1d, 0x20, 0x27),
            Color32::from_rgb(0x2a, 0x2f, 0x39),
            theme::MUTED,
        );
    }
    match style {
        WizardBtnStyle::PrimaryCyan => (
            Color32::from_rgb(0x19, 0x6f, 0x8a),
            Color32::from_rgb(0x2c, 0x96, 0xb8),
            Color32::WHITE,
        ),
        WizardBtnStyle::PrimaryWarn => (
            Color32::from_rgb(0x7c, 0x55, 0x15),
            Color32::from_rgb(0xb8, 0x83, 0x27),
            Color32::WHITE,
        ),
        WizardBtnStyle::Secondary => (
            Color32::from_rgb(0x25, 0x2a, 0x34),
            Color32::from_rgb(0x3a, 0x42, 0x52),
            theme::TEXT,
        ),
        WizardBtnStyle::WarmCaution => (
            Color32::from_rgb(0x2c, 0x20, 0x1d),
            Color32::from_rgb(0x6e, 0x3e, 0x30),
            Color32::from_rgb(0xf2, 0xc2, 0xb2),
        ),
    }
}

fn wiz_pill(ui: &mut egui::Ui, label: &str, col: Color32) {
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.42)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).strong().size(10.0).color(col));
        });
}

fn wiz_action_button(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    enabled: bool,
    style: WizardBtnStyle,
) -> egui::Response {
    let (fill, stroke, text_col) = wiz_btn_palette(style, enabled);
    let btn = egui::Button::new(RichText::new(label).strong().size(12.5).color(text_col))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(6));
    ui.allocate_ui_with_layout(
        Vec2::new(width, FW_BTN_H),
        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| ui.add_enabled(enabled, btn),
    )
    .inner
}

fn wiz_inline_callout(ui: &mut egui::Ui, col: Color32, text: &str) {
    egui::Frame::NONE
        .fill(col.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0_f32, col.gamma_multiply(0.32)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).size(11.0).color(col)).wrap());
        });
}

fn wiz_step_connector(ui: &mut egui::Ui, width: f32, complete: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), egui::Sense::hover());
    let cx = rect.center().x;
    let col = if complete {
        theme::OK.gamma_multiply(0.65)
    } else {
        Color32::from_rgb(0x3a, 0x41, 0x4f)
    };
    let p = ui.painter();
    let y0 = rect.top() + 1.5;
    let y1 = rect.bottom() - 2.0;
    p.line_segment([Pos2::new(cx, y0), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
    p.line_segment([Pos2::new(cx - 3.8, y1 - 3.8), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
    p.line_segment([Pos2::new(cx + 3.8, y1 - 3.8), Pos2::new(cx, y1)], Stroke::new(1.5_f32, col));
}

fn wiz_render_file_strip(
    ui: &mut egui::Ui,
    busy: bool,
    strip: &WizardFileStrip,
    action: &mut Option<MaintenanceAction>,
) {
    let strip_w = ui.available_width();
    egui::Frame::NONE
        .fill(Color32::from_rgb(0x13, 0x16, 0x1b))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x28, 0x2d, 0x37)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            let inner_w = (strip_w - 20.0).max(0.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                ui.set_min_width(inner_w);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some(exp_lbl) = &strip.export_label {
                        if ui
                            .add_enabled(!busy, egui::Button::new(exp_lbl).small())
                            .on_hover_text("Export a copy of your verified backup file")
                            .clicked()
                        {
                            *action = Some(MaintenanceAction::ExportBackup {
                                suggested_name: strip
                                    .export_suggested_name
                                    .clone()
                                    .unwrap_or_else(|| "stock_backup.bin".into()),
                            });
                        }
                    }
                    if let Some(imp_lbl) = &strip.import_label {
                        if ui
                            .add_enabled(!busy, egui::Button::new(imp_lbl).small())
                            .on_hover_text("Load and verify an existing backup file from disk")
                            .clicked()
                        {
                            *action = Some(MaintenanceAction::ImportBackup);
                        }
                    }

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if strip.verified {
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(8.0, 12.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(r.center(), 3.5, theme::OK);
                        }
                        let col = if strip.tone == WizardTone::Muted && strip.verified {
                            theme::TEXT
                        } else {
                            wiz_tone_color(strip.tone)
                        };
                        let mut rt = RichText::new(&strip.label).size(11.0).color(col);
                        if strip.monospace {
                            rt = rt.monospace();
                        }
                        let sense = if strip.reveal_path.is_some() {
                            egui::Sense::click()
                        } else {
                            egui::Sense::hover()
                        };
                        let mut resp = ui.add(egui::Label::new(rt).truncate().sense(sense));
                        if strip.reveal_path.is_some() && resp.hovered() {
                            ui.painter().hline(
                                resp.rect.x_range(),
                                resp.rect.bottom(),
                                Stroke::new(1.0_f32, col),
                            );
                            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        }
                        let tip = match (&strip.hover_tip, &strip.reveal_path) {
                            (Some(t), Some(_)) => Some(format!("{t}\nClick to show in folder")),
                            (Some(t), None) => Some(t.clone()),
                            (None, Some(_)) => Some("Click to show in folder".into()),
                            (None, None) => None,
                        };
                        let resp = match tip {
                            Some(t) => resp.on_hover_text(t),
                            None => resp,
                        };
                        if let Some(path) = strip.reveal_path.as_ref().filter(|_| resp.clicked()) {
                            *action = Some(MaintenanceAction::RevealFile(path.clone()));
                        }
                    });
                });
            });
        });
}

fn wiz_handle_btn_click(
    btn: &WizardButton,
    modal_state: &mut MaintenanceModalState,
    action: &mut Option<MaintenanceAction>,
) {
    if let Some(confirm) = &btn.confirm {
        modal_state.confirm_wizard = Some((btn.job_id.clone(), confirm.clone()));
        modal_state.risk_accepted = false;
    } else {
        *action = Some(MaintenanceAction::StartJob(btn.job_id.clone()));
    }
}

/// Shared Maintenance / Firmware modal driven by `openrig_device::Maintenance` (and optionally a
/// driver-supplied guided [`MaintenanceWizard`]).
#[allow(clippy::too_many_arguments)]
pub fn show_maintenance_modal(
    ctx: &egui::Context,
    open: &mut bool,
    app_version: &str,
    wizard: Option<&MaintenanceWizard>,
    jobs: &[MaintenanceJob],
    running: Option<&JobProgress>,
    modal_state: &mut MaintenanceModalState,
) -> Option<MaintenanceAction> {
    if !*open {
        return None;
    }
    let mut action: Option<MaintenanceAction> = None;

    if let Some(wiz) = wizard {
        let busy = running.is_some();
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
            modal_state.confirm_wizard = None;
            modal_state.risk_accepted = false;
        }
        let mw = crate::adaptive::dialog_width(ctx, FW_MODAL_W);
        let inner_w = mw - (FW_CARD_PAD_X as f32) * 2.0;
        let mut close_clicked = false;
        let mut win_open = *open;

        crate::adaptive::sheet_window(
            crate::layout::get(ctx),
            ctx,
            egui::Window::new(&wiz.window_title)
                .open(&mut win_open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .default_width(mw + 20.0),
        )
        .show(ctx, |ui| {
            ui.set_min_width(mw);
            ui.set_max_width(mw);
            ui.spacing_mut().item_spacing.y = 4.0;

            // --- Top Status Banner ---
            let dot_col = wiz_tone_color(wiz.status_tone);
            egui::Frame::NONE
                .fill(Color32::from_rgb(0x13, 0x16, 0x1b))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x2b, 0x31, 0x3d)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(FW_CARD_PAD_X, 9))
                .show(ui, |ui| {
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal(|ui| {
                        ui.set_min_width(inner_w);
                        if let Some((tag, tag_tone)) = &wiz.status_pill {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                wiz_pill(ui, tag, wiz_tone_color(*tag_tone));
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        let (r, _) = ui.allocate_exact_size(
                                            Vec2::new(10.0, 14.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(r.center(), 4.2, dot_col);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&wiz.status_headline)
                                                    .strong()
                                                    .size(12.5)
                                                    .color(theme::TEXT),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            });
                        } else {
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(10.0, 14.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(r.center(), 4.2, dot_col);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&wiz.status_headline)
                                        .strong()
                                        .size(12.5)
                                        .color(theme::TEXT),
                                )
                                .truncate(),
                            );
                        }
                    });
                    if let Some(sub) = &wiz.status_subline {
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            ui.add(
                                egui::Label::new(RichText::new(sub).size(11.0).color(theme::MUTED))
                                    .wrap(),
                            );
                        });
                    }
                });

            ui.add_space(6.0);

            // --- Numbered Step Cards (1 -> 2 -> 3) ---
            let last_idx = wiz.steps.len().saturating_sub(1);
            for (idx, step) in wiz.steps.iter().enumerate() {
                let (fill, border, circle_bg) = wiz_card_palette(step.tone);
                let title_col = if step.tone == WizardCardTone::Locked {
                    theme::MUTED
                } else {
                    theme::TEXT
                };
                egui::Frame::NONE
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(FW_CARD_PAD_X, FW_CARD_PAD_Y))
                    .show(ui, |ui| {
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 6.0;

                        // Step header: numbered circle + title + right status badge
                        ui.horizontal(|ui| {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::splat(21.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 10.0, circle_bg);
                            ui.painter().text(
                                r.center(),
                                egui::Align2::CENTER_CENTER,
                                &step.number,
                                egui::FontId::proportional(11.5),
                                Color32::WHITE,
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(&step.title)
                                    .strong()
                                    .size(13.5)
                                    .color(title_col),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                wiz_pill(ui, &step.badge, wiz_tone_color(step.badge_tone));
                            });
                        });

                        ui.add(
                            egui::Label::new(
                                RichText::new(&step.description)
                                    .size(11.5)
                                    .color(theme::MUTED),
                            )
                            .wrap(),
                        );

                        // Live progress bar inline inside the card whose job is running
                        let step_prog = running.filter(|p| {
                            step.progress_job_ids.iter().any(|id| id == &p.job_id)
                        });
                        if let Some(prog) = step_prog {
                            let frac = prog.fraction.unwrap_or(0.0).clamp(0.0, 1.0);
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .text(&prog.stage)
                                    .animate(true),
                            );
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Cancel").clicked() {
                                            action = Some(MaintenanceAction::CancelJob);
                                        }
                                        if let Some(detail) = &prog.detail {
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(detail)
                                                                .size(11.0)
                                                                .color(theme::CYAN),
                                                        )
                                                        .truncate(),
                                                    );
                                                },
                                            );
                                        }
                                    },
                                );
                            });
                        } else if let Some(strip) = &step.file_strip {
                            wiz_render_file_strip(ui, busy, strip, &mut action);
                        }

                        if let Some((ctone, ctext)) = &step.callout {
                            wiz_inline_callout(ui, wiz_tone_color(*ctone), ctext);
                        }

                        // Action button(s): 1 full-width or 2 equal-width side by side
                        if step.buttons.len() == 1 {
                            let btn = &step.buttons[0];
                            let eff_en = btn.enabled && !busy;
                            let mut resp = wiz_action_button(
                                ui,
                                ui.available_width(),
                                &btn.label,
                                eff_en,
                                btn.style,
                            );
                            if let Some(tip) = &btn.hover_hint {
                                resp = resp.on_hover_text(tip);
                            }
                            if !eff_en {
                                if let Some(tip) = &btn.disabled_hint {
                                    resp = resp.on_disabled_hover_text(tip);
                                }
                            }
                            if resp.clicked() {
                                wiz_handle_btn_click(btn, modal_state, &mut action);
                            }
                        } else if step.buttons.len() >= 2 {
                            let gap = 8.0;
                            let n = step.buttons.len() as f32;
                            let bw = ((ui.available_width() - gap * (n - 1.0)) / n).max(80.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for btn in &step.buttons {
                                    let eff_en = btn.enabled && !busy;
                                    let mut resp = wiz_action_button(
                                        ui,
                                        bw,
                                        &btn.label,
                                        eff_en,
                                        btn.style,
                                    );
                                    if let Some(tip) = &btn.hover_hint {
                                        resp = resp.on_hover_text(tip);
                                    }
                                    if !eff_en {
                                        if let Some(tip) = &btn.disabled_hint {
                                            resp = resp.on_disabled_hover_text(tip);
                                        }
                                    }
                                    if resp.clicked() {
                                        wiz_handle_btn_click(btn, modal_state, &mut action);
                                    }
                                }
                            });
                        }

                        if let Some(extra) = &step.extra_button {
                            ui.add_space(2.0);
                            let eff_en = extra.enabled && !busy;
                            let mut resp = wiz_action_button(
                                ui,
                                ui.available_width(),
                                &extra.label,
                                eff_en,
                                extra.style,
                            );
                            if let Some(tip) = &extra.hover_hint {
                                resp = resp.on_hover_text(tip);
                            }
                            if !eff_en {
                                if let Some(tip) = &extra.disabled_hint {
                                    resp = resp.on_disabled_hover_text(tip);
                                }
                            }
                            if resp.clicked() {
                                wiz_handle_btn_click(extra, modal_state, &mut action);
                            }
                        }
                    });

                if idx < last_idx {
                    wiz_step_connector(ui, mw, step.connector_done);
                }
            }

            // --- Footer ---
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.set_min_width(mw);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let close_btn = egui::Button::new(RichText::new("Close").size(12.0))
                        .min_size(Vec2::new(76.0, 28.0));
                    if ui.add(close_btn).clicked() {
                        close_clicked = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let footer = if wiz.footer_note.is_empty() {
                            format!("OpenRig v{app_version}")
                        } else {
                            format!("OpenRig v{app_version} · {}", wiz.footer_note)
                        };
                        ui.label(RichText::new(footer).size(11.0).color(theme::MUTED));
                    });
                });
            });
        });

        // --- Clickwrap Risk & Responsibility Confirmation Modal ---
        if let Some((job_id, confirm)) = modal_state.confirm_wizard.clone() {
            let mut dismiss = false;
            let mut fire = false;
            let cw = crate::adaptive::dialog_width(ctx, 416.0);
            crate::adaptive::sheet_window(
                crate::layout::get(ctx),
                ctx,
                egui::Window::new(&confirm.title)
                    .collapsible(false)
                    .resizable(false)
                    .order(egui::Order::Foreground)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .default_width(cw + 24.0),
            )
            .show(ctx, |ui| {
                ui.set_min_width(cw);
                ui.set_max_width(cw);
                ui.spacing_mut().item_spacing.y = 9.0;

                ui.add(
                    egui::Label::new(
                        RichText::new(&confirm.summary)
                            .strong()
                            .size(12.5)
                            .color(theme::TEXT),
                    )
                    .wrap(),
                );

                egui::Frame::NONE
                    .fill(Color32::from_rgb(0x26, 0x1b, 0x18))
                    .stroke(Stroke::new(1.0_f32, theme::WARN.gamma_multiply(0.55)))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.label(
                            RichText::new(&confirm.warning_heading)
                                .strong()
                                .size(11.5)
                                .color(theme::WARN),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&confirm.warning_body)
                                    .size(11.5)
                                    .color(theme::TEXT),
                            )
                            .wrap(),
                        );
                        if let Some(lic) = &confirm.license_note {
                            ui.label(RichText::new(lic).size(10.5).color(theme::MUTED));
                        }
                    });

                ui.checkbox(
                    &mut modal_state.risk_accepted,
                    RichText::new(&confirm.checkbox_label)
                        .strong()
                        .size(11.5)
                        .color(theme::TEXT),
                );

                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.set_min_width(cw);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if wiz_action_button(
                            ui,
                            150.0,
                            &confirm.confirm_label,
                            modal_state.risk_accepted,
                            confirm.confirm_style,
                        )
                        .clicked()
                        {
                            fire = true;
                        }
                        if wiz_action_button(ui, 88.0, "Cancel", true, WizardBtnStyle::Secondary)
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                });
            });
            if fire {
                modal_state.confirm_wizard = None;
                modal_state.risk_accepted = false;
                action = Some(MaintenanceAction::StartJob(job_id));
            } else if dismiss {
                modal_state.confirm_wizard = None;
                modal_state.risk_accepted = false;
            }
        }

        *open = win_open && !close_clicked;
        if !*open {
            modal_state.confirm_wizard = None;
            modal_state.risk_accepted = false;
        }
        return action;
    }

    // --- Fallback generic job list for drivers without a guided MaintenanceWizard ---
    egui::Window::new("Firmware")
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .collapsible(false)
        .resizable(false)
        .default_width(480.0)
        .open(open)
        .show(ctx, |ui| {
            if let Some(prog) = running {
                ui.label(RichText::new(&prog.stage).strong().color(theme::CYAN));
                if let Some(frac) = prog.fraction {
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                }
                if let Some(detail) = &prog.detail {
                    ui.label(RichText::new(detail).size(11.5).color(theme::MUTED));
                }
                ui.label(
                    RichText::new("Do not unplug the device while this job runs.")
                        .size(11.5)
                        .color(theme::WARN),
                );
                return;
            }
            for job in jobs {
                let danger_col = match job.danger {
                    DangerLevel::Safe => theme::OK,
                    DangerLevel::Caution => theme::WARN,
                    DangerLevel::Critical => theme::ERR,
                };
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                    .corner_radius(6.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&job.label).strong().color(theme::TEXT));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if modal_state.confirm_job.as_deref() == Some(job.id.as_str()) {
                                    if ui.button("Cancel").clicked() {
                                        modal_state.confirm_job = None;
                                    }
                                    if ui
                                        .add(egui::Button::new(
                                            RichText::new("Confirm").strong().color(danger_col),
                                        ))
                                        .clicked()
                                    {
                                        modal_state.confirm_job = None;
                                        action = Some(MaintenanceAction::StartJob(job.id.clone()));
                                    }
                                } else if ui.button("Run").clicked() {
                                    if job.needs_confirm {
                                        modal_state.confirm_job = Some(job.id.clone());
                                    } else {
                                        action = Some(MaintenanceAction::StartJob(job.id.clone()));
                                    }
                                }
                            });
                        });
                        ui.label(RichText::new(&job.description).size(12.0).color(theme::MUTED));
                    });
                ui.add_space(6.0);
            }
        });
    action
}

/// Live visual chromatic tuner bar (ToneX One v1.4.90 parity) shown when `vis.tuner && state.tuner_on`.
pub fn show_tuner_strip(
    ui: &mut egui::Ui,
    state: &RigState,
    reading: &TunerReading,
    cmds: &mut Vec<DeviceCommand>,
) {
    const NOTES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let tuner_col = egui::Color32::from_rgb(65, 225, 235);
    let muted = state
        .footswitch
        .as_ref()
        .map(|f| f.tuner_mute)
        .unwrap_or(true);

    egui::Frame::default()
        .fill(egui::Color32::from_rgb(22, 28, 34))
        .stroke(egui::Stroke::new(1.0_f32, tuner_col))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            crate::adaptive::row(ui, |ui| {
                let hdr = if muted { "TUNER (MUTED)" } else { "TUNER (LIVE)" };
                ui.label(RichText::new(hdr).strong().size(11.5).color(tuner_col));
                ui.add_space(8.0);

                let locked = reading.detected;
                let cents = reading.cents.round() as i32;
                let in_tune = locked && cents.abs() <= 4;
                let note_str = if locked {
                    let note = NOTES[(reading.midi_note as usize) % 12];
                    let oct = (reading.midi_note as i32 / 12) - 1;
                    format!("{note}{oct}")
                } else {
                    "--".into()
                };
                let note_col = if in_tune {
                    theme::OK
                } else if locked {
                    theme::TEXT
                } else {
                    theme::MUTED
                };
                ui.add_sized(
                    [44.0, 20.0],
                    egui::Label::new(
                        RichText::new(note_str)
                            .strong()
                            .monospace()
                            .size(18.0)
                            .color(note_col),
                    ),
                );

                // Visual chromatic cents bar (-50..+50c) with green center tick & live needle dot.
                let bar_w = ui.available_width().min(220.0).max(120.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(bar_w, 16.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(
                    rect,
                    egui::CornerRadius::same(4),
                    egui::Color32::from_rgb(16, 18, 24),
                );
                let cx = rect.center().x;
                p.line_segment(
                    [egui::pos2(cx, rect.top() + 1.0), egui::pos2(cx, rect.bottom() - 1.0)],
                    egui::Stroke::new(1.5_f32, theme::OK),
                );
                if locked {
                    let frac = (reading.cents / 50.0).clamp(-1.0, 1.0);
                    let nx = cx + frac * (rect.width() * 0.46);
                    let ncol = if in_tune {
                        theme::OK
                    } else if cents.abs() <= 15 {
                        theme::WARN
                    } else {
                        theme::ERR
                    };
                    p.circle_filled(egui::pos2(nx, rect.center().y), 5.5, ncol);
                }
                p.rect_stroke(
                    rect,
                    egui::CornerRadius::same(4),
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(55, 62, 72)),
                    egui::StrokeKind::Inside,
                );

                let cents_txt = if !locked {
                    "Pluck a string...".to_string()
                } else if in_tune {
                    format!("{cents:+}c · IN TUNE ({:.1} Hz)", reading.freq_hz)
                } else if cents < 0 {
                    format!("{cents:+}c · FLAT (tune up)")
                } else {
                    format!("{cents:+}c · SHARP (tune down)")
                };
                ui.label(
                    RichText::new(cents_txt)
                        .monospace()
                        .size(11.5)
                        .color(if in_tune { theme::OK } else { theme::MUTED }),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Exit Tuner").clicked() {
                        cmds.push(DeviceCommand::SetTuner(false));
                    }
                    if state.footswitch.is_some() {
                        let mut m = muted;
                        if ui
                            .checkbox(&mut m, "Mute")
                            .on_hover_text("Mute output while tuning")
                            .changed()
                        {
                            cmds.push(DeviceCommand::SetTunerMute(m));
                        }
                    }
                });
            });
        });
}

/// Full 3-track Looper card (via `views::looper_panel`) when `state.looper` is present, or
/// compact transport fallback for generic loopers.
pub fn show_looper_strip(
    ui: &mut egui::Ui,
    caps: LooperCaps,
    looper_state: Option<&openrig_device::LooperState>,
    cmds: &mut Vec<DeviceCommand>,
) {
    if let Some(ls) = looper_state {
        use crate::views::looper_panel::{
            show_looper_card, LoopModes, LoopTone, LooperCommand, LooperHelp, LooperLoop,
            LooperSnapshot, ALL_LOOPS,
        };
        let loops = std::array::from_fn(|i| {
            let t = ls.tracks[i];
            LooperLoop {
                state: t.state,
                level: t.level,
                in_level: t.in_level,
                tenths: t.tenths,
                peak: t.peak,
                tone: t.tone,
                reverse: t.reverse,
                half_speed: t.half_speed,
            }
        });
        let snap = LooperSnapshot {
            selected: ls.selected,
            mem_pct: ls.mem_pct,
            restart: ls.restart,
            loops,
            tone: match ls.tone_db {
                Some(db) => LoopTone::Db(db),
                None => LoopTone::Unavailable(""),
            },
            modes: if ls.modes_available && (caps.reverse || caps.half_speed) {
                LoopModes::Available
            } else {
                LoopModes::Unavailable("")
            },
        };
        let help = LooperHelp {
            tap: "Record / play / mute this loop",
            stop_one: "Stop this loop",
            clear_one: "Clear this loop",
            all_tap: "Start or stop all loops together",
            all_clear: "Clear all loops",
            level: "Loop playback level",
            tone: ["Loop Bass", "Loop Mid", "Loop Treble"],
            reverse: "Play loop backwards",
            half_speed: "Play loop at half speed (octave down)",
            mapping: None,
        };
        show_looper_card(ui, &snap, &help, &mut |lc| match lc {
            LooperCommand::Select(t) => cmds.push(DeviceCommand::Looper(LooperCmd::SelectTrack(t))),
            LooperCommand::Tap(t) => {
                if t == ALL_LOOPS {
                    cmds.push(DeviceCommand::Looper(LooperCmd::RecordOrOverdub));
                } else {
                    cmds.push(DeviceCommand::Looper(LooperCmd::TapTrack(t)));
                }
            }
            LooperCommand::StopOne(t) => {
                if t == ALL_LOOPS {
                    cmds.push(DeviceCommand::Looper(LooperCmd::StopAll));
                } else {
                    cmds.push(DeviceCommand::Looper(LooperCmd::StopTrack(t)));
                }
            }
            LooperCommand::Clear(t) => {
                if t == ALL_LOOPS {
                    cmds.push(DeviceCommand::Looper(LooperCmd::ClearAll));
                } else {
                    cmds.push(DeviceCommand::Looper(LooperCmd::ClearTrack(t)));
                }
            }
            LooperCommand::Level(t, v) => cmds.push(DeviceCommand::Looper(LooperCmd::SetLevel {
                track: t,
                value: v as f32 / 127.0,
            })),
            LooperCommand::InputLevel(t, v) => {
                cmds.push(DeviceCommand::Looper(LooperCmd::SetInLevel {
                    track: t,
                    value: v as f32 / 127.0,
                }))
            }
            LooperCommand::Tone(t, b, v) => cmds.push(DeviceCommand::Looper(LooperCmd::SetTone {
                track: t,
                band: b,
                value: v,
            })),
            LooperCommand::Reverse(t, en) => {
                cmds.push(DeviceCommand::Looper(LooperCmd::SetReverse {
                    track: (t != ALL_LOOPS).then_some(t),
                    enabled: en,
                }))
            }
            LooperCommand::HalfSpeed(t, en) => {
                cmds.push(DeviceCommand::Looper(LooperCmd::SetHalfSpeed {
                    track: (t != ALL_LOOPS).then_some(t),
                    enabled: en,
                }))
            }
        });
        return;
    }

    egui::Frame::default()
        .fill(theme::PANEL)
        .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("LOOPER ({} TRACKS)", caps.tracks))
                        .size(11.0)
                        .strong()
                        .color(theme::CYAN),
                );
                if ui.button("Rec / Overdub").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::RecordOrOverdub));
                }
                if ui.button("Play / Stop").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::PlayStop));
                }
                if ui.button("Stop All").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::StopAll));
                }
                if caps.undo && ui.button("Undo Loop").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::Undo));
                }
                if caps.reverse && ui.button("Reverse").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::SetReverse {
                        track: None,
                        enabled: true,
                    }));
                }
                if caps.half_speed && ui.button("Half Speed").clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::SetHalfSpeed {
                        track: None,
                        enabled: true,
                    }));
                }
                if ui.small_button(RichText::new("Clear All").color(theme::ERR)).clicked() {
                    cmds.push(DeviceCommand::Looper(LooperCmd::ClearAll));
                }
            });
        });
}

/// Actions emitted by the portable Shared Preset Library modal.
pub enum SharedLibraryAction {
    SaveCurrent,
    PreviewImport(usize),
    ConfirmApplyTranslation,
    DeleteEntry(String),
}

/// Shared cross-device preset library & translation loss preview modal.
pub fn show_shared_library_modal(
    ctx: &egui::Context,
    open: &mut bool,
    active_driver: &str,
    entries: &[SharedPresetEntry],
    pending_preview: &mut Option<(String, Translation)>,
) -> Option<SharedLibraryAction> {
    let mut act = None;
    if !*open {
        return None;
    }
    egui::Window::new("Shared Cross-Device Preset Library")
        .collapsible(false)
        .resizable(true)
        .default_width(540.0)
        .open(open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Active device: {active_driver}"))
                        .size(12.0)
                        .color(theme::MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Save Active Preset to Shared Library")
                                .strong()
                                .color(theme::CYAN),
                        ))
                        .clicked()
                    {
                        act = Some(SharedLibraryAction::SaveCurrent);
                    }
                });
            });
            ui.separator();

            if let Some((preset_name, tr)) = pending_preview.as_ref() {
                ui.label(
                    RichText::new(format!("Translation Preview for '{preset_name}'"))
                        .strong()
                        .color(theme::TEXT),
                );
                if tr.losses.is_empty() {
                    ui.label(
                        RichText::new("Exact lossless transfer (all blocks and parameters map 1:1).")
                            .color(theme::OK),
                    );
                } else {
                    ui.label(
                        RichText::new(format!(
                            "{} item(s) adjusted for this device (original preset stays untouched):",
                            tr.losses.len()
                        ))
                        .size(12.0)
                        .color(theme::WARN),
                    );
                    for l in &tr.losses {
                        let col = match l.severity {
                            LossSeverity::Minor => theme::MUTED,
                            LossSeverity::Approximated => theme::WARN,
                            LossSeverity::Dropped => theme::ERR,
                        };
                        ui.label(RichText::new(format!("- [{}] {}", l.subject, l.detail)).size(11.5).color(col));
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Apply to Active Device").strong().color(theme::CYAN),
                        ))
                        .clicked()
                    {
                        act = Some(SharedLibraryAction::ConfirmApplyTranslation);
                    }
                    if ui.button("Back").clicked() {
                        *pending_preview = None;
                    }
                });
                return;
            }

            if entries.is_empty() {
                ui.label(
                    RichText::new("No shared presets saved yet. Save any rig here to transfer it between Standalone, ToneX One, and POD HD Pro.")
                        .size(12.0)
                        .color(theme::MUTED),
                );
                return;
            }

            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, e) in entries.iter().enumerate() {
                    egui::Frame::default()
                        .fill(theme::PANEL)
                        .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                        .corner_radius(6.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&e.snapshot.name).strong().color(theme::TEXT));
                                ui.label(
                                    RichText::new(format!("[{}]", e.snapshot.source_driver))
                                        .monospace()
                                        .size(11.0)
                                        .color(theme::CYAN),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button(RichText::new("Delete").color(theme::ERR)).clicked() {
                                        act = Some(SharedLibraryAction::DeleteEntry(e.id.clone()));
                                    }
                                    let btn_lbl = if e.snapshot.source_driver == active_driver {
                                        "Load"
                                    } else {
                                        "Translate & Load"
                                    };
                                    if ui.button(btn_lbl).clicked() {
                                        act = Some(SharedLibraryAction::PreviewImport(i));
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            });
        });
    act
}
