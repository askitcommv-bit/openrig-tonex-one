//! The effect type picker, the model picker with its blurb, and the Presets ▾ menu (studio
//! presets of the family, saved favourites, save current as favourite).

use super::{Card, CardAction};
use crate::rig::inline_label;
use crate::theme;
use eframe::egui::{self, RichText};
use openrig_fx::catalog::{self, ModelSpec};

/// Families with at most this many models pick them with chips, larger ones with a list.
const CHIP_MAX: usize = 9;

/// The effect type ComboBox (header).
pub(crate) fn type_combo(card: &mut Card, ui: &mut egui::Ui) {
    let cur = card.family;
    let mut pick = None;
    let combo_w = ui.available_width().clamp(90.0, 175.0);
    egui::ComboBox::from_id_salt(ui.id().with("fx_type"))
        .selected_text(cur.map_or("Unknown effect", super::title))
        .width(combo_w)
        .height(260.0)
        .show_ui(ui, |ui| {
            for &f in card.ctx.families {
                if ui
                    .selectable_label(cur == Some(f), super::title(f))
                    .clicked()
                {
                    pick = Some(f);
                }
            }
        });
    if let Some(f) = pick {
        card.pick_family(f);
    }
}

/// The model picker under the header, then the model's blurb.
pub(crate) fn model_picker(card: &mut Card, ui: &mut egui::Ui) {
    let Some(f) = card.family else { return };
    let fam = catalog::family(f);
    let cur = card.spec.map(|m| m.id);
    let mut pick: Option<&'static ModelSpec> = None;
    let label = || RichText::new(fam.picker()).size(12.0).color(theme::MUTED);
    let chip = |ui: &mut egui::Ui, m: &'static ModelSpec, pick: &mut Option<&'static ModelSpec>| {
        if ui.selectable_label(cur == Some(m.id), m.name).clicked() {
            *pick = Some(m);
        }
    };
    let models = fam.models;
    if models.len() > CHIP_MAX {
        ui.horizontal_wrapped(|ui| {
            inline_label(ui, label());
            let model_w = ui.available_width().clamp(140.0, 360.0);
            egui::ComboBox::from_id_salt(ui.id().with("fx_model"))
                .selected_text(card.spec.map_or("Unknown model", |m| m.name))
                .width(model_w)
                .height(420.0)
                .show_ui(ui, |ui| {
                    let mut group = None;
                    for (i, m) in models.iter().enumerate() {
                        if m.group != group {
                            if i > 0 {
                                ui.separator();
                            }
                            if let Some(g) = m.group {
                                ui.label(RichText::new(g).size(10.5).strong().color(theme::MUTED));
                            }
                            group = m.group;
                        }
                        chip(ui, m, &mut pick);
                    }
                });
        });
    } else if models.len() > 1 {
        if models.iter().any(|m| m.group.is_some()) {
            // One row per group, its name in a fixed column (runs of the same group, in order).
            inline_label(ui, label());
            let mut i = 0;
            while i < models.len() {
                let g = models[i].group;
                let end = models[i..]
                    .iter()
                    .position(|m| m.group != g)
                    .map_or(models.len(), |n| i + n);
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(
                        [96.0, 18.0],
                        egui::Label::new(
                            RichText::new(g.unwrap_or(""))
                                .size(11.0)
                                .color(theme::MUTED),
                        ),
                    );
                    for m in &models[i..end] {
                        chip(ui, m, &mut pick);
                    }
                });
                i = end;
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, label());
                for m in models {
                    chip(ui, m, &mut pick);
                }
            });
        }
    }
    if let Some(m) = pick {
        card.pick_model(m);
    }
    if let Some(m) = card.spec {
        let lbl = egui::Label::new(
            RichText::new(m.blurb)
                .size(11.0)
                .italics()
                .color(theme::MUTED),
        );
        let lbl = if crate::layout::get(ui.ctx()).compact() {
            lbl.wrap()
        } else {
            lbl.truncate()
        };
        ui.add(lbl).on_hover_text(m.blurb);
    }
}

/// Presets ▾: the current model's studio presets, then the other models' (model name on hover),
/// the family's favourites (× deletes) and "Save current as Favorite".
pub(crate) fn presets_menu(card: &mut Card, ui: &mut egui::Ui) {
    let Some(spec) = card.spec else { return };
    let fam = catalog::family(spec.family);
    let draft_id = ui.id().with("fx_fav_draft");
    let favorites = card.ctx.favorites;
    let mut apply: Option<(&'static ModelSpec, [u8; 4])> = None;
    let mut fav: Option<usize> = None;
    ui.menu_button(
        RichText::new("Presets ▾").size(11.5).color(theme::MUTED),
        |ui| {
            ui.set_min_width(205.0);
            if fam.models.iter().any(|m| !m.presets.is_empty()) {
                ui.label(
                    RichText::new("Studio Presets")
                        .size(10.5)
                        .strong()
                        .color(theme::MUTED),
                );
                let others = fam.models.iter().filter(|m| m.id != spec.id);
                for m in std::iter::once(spec).chain(others) {
                    for p in m.presets {
                        if ui.button(p.name).on_hover_text(m.name).clicked() {
                            apply = Some((m, p.p));
                            ui.close_menu();
                        }
                    }
                }
            }
            if !favorites.is_empty() {
                ui.separator();
                ui.label(
                    RichText::new("My Favorites")
                        .size(10.5)
                        .strong()
                        .color(theme::OK),
                );
                for (i, f) in favorites.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let model = catalog::model(&f.block.model)
                            .map_or(f.block.model.as_str(), |m| m.name);
                        if ui.button(&f.name).on_hover_text(model).clicked() {
                            fav = Some(i);
                            ui.close_menu();
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete favorite")
                            .clicked()
                        {
                            card.actions
                                .push(CardAction::DeleteFavorite(f.name.clone()));
                        }
                    });
                }
            }
            ui.separator();
            ui.label(
                RichText::new("Save current as Favorite:")
                    .size(10.5)
                    .color(theme::MUTED),
            );
            ui.horizontal(|ui| {
                let mut draft: String = ui.data(|d| d.get_temp(draft_id)).unwrap_or_default();
                let enter = crate::text_field::TextField::singleline(&mut draft)
                    .title("Favorite name")
                    .hint("Favorite name…")
                    .with(|te| te.desired_width(135.0))
                    .show(ui)
                    .submitted;
                if (ui.small_button("Save").clicked() || enter) && !draft.trim().is_empty() {
                    card.actions
                        .push(CardAction::SaveFavorite(draft.trim().to_string()));
                    draft.clear();
                    ui.close_menu();
                }
                ui.data_mut(|d| d.insert_temp(draft_id, draft));
            });
        },
    );
    if let Some((m, p)) = apply {
        card.apply_preset(m, p);
    }
    if let Some(i) = fav {
        card.apply_favorite(&favorites[i]);
    }
}
