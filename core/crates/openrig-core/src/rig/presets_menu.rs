//! The "Presets ▾" menu on a block's card: the ready-made settings for this kind of block, and the
//! player's own favorites with a line to save the current settings as one.
//!
//! Core draws it; the app names what is on offer and acts on the [`PresetPick`].

use crate::adaptive;
use crate::text_field::TextField;
use crate::theme;
use eframe::egui::{self, RichText};

/// What was picked, by its place in the lists given to [`presets_menu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetPick {
    Studio(usize),
    Favorite(usize),
    DeleteFavorite(usize),
    /// Save the block's settings as a favorite of this name (never empty).
    Save(String),
}

/// Draws the menu button; `draft` is the name being typed for a new favorite.
pub fn presets_menu(
    ui: &mut egui::Ui,
    studio: &[&str],
    favorites: &[&str],
    draft: &mut String,
) -> Option<PresetPick> {
    let mut pick = None;
    let button = RichText::new("Presets ▾").size(11.5).color(theme::MUTED);
    ui.menu_button(button, |ui| {
        ui.set_min_width(205.0);
        egui::ScrollArea::vertical()
            .max_height(420.0)
            .show(ui, |ui| pick = lists(ui, studio, favorites));
        if !studio.is_empty() || !favorites.is_empty() {
            ui.separator();
        }
        pick = pick.take().or_else(|| save_line(ui, draft));
        if pick
            .as_ref()
            .is_some_and(|p| !matches!(p, PresetPick::DeleteFavorite(_)))
        {
            ui.close_menu();
        }
    });
    pick
}

fn lists(ui: &mut egui::Ui, studio: &[&str], favorites: &[&str]) -> Option<PresetPick> {
    let heading = |ui: &mut egui::Ui, text: &str, color| {
        ui.label(RichText::new(text).size(10.5).strong().color(color));
    };
    let mut pick = None;
    if !studio.is_empty() {
        heading(ui, "Studio Presets", theme::MUTED);
    }
    for (i, name) in studio.iter().enumerate() {
        if ui.button(*name).clicked() {
            pick = Some(PresetPick::Studio(i));
        }
    }
    if favorites.is_empty() {
        return pick;
    }
    if !studio.is_empty() {
        ui.separator();
    }
    heading(ui, "My Favorites", theme::OK);
    for (i, name) in favorites.iter().enumerate() {
        adaptive::row(ui, |ui| {
            if ui.button(*name).clicked() {
                pick = Some(PresetPick::Favorite(i));
            }
            if ui
                .small_button("×")
                .on_hover_text("Delete favorite")
                .clicked()
            {
                pick = Some(PresetPick::DeleteFavorite(i));
            }
        });
    }
    pick
}

fn save_line(ui: &mut egui::Ui, draft: &mut String) -> Option<PresetPick> {
    ui.label(
        RichText::new("Save current as Favorite:")
            .size(10.5)
            .color(theme::MUTED),
    );
    let mut save = false;
    adaptive::row(ui, |ui| {
        save = TextField::singleline(draft)
            .title("Favorite name")
            .hint("Favorite name…")
            .with(|te| te.desired_width(135.0))
            .show(ui)
            .submitted;
        save |= ui.small_button("Save").clicked();
    });
    let name = draft.trim().to_string();
    if !save || name.is_empty() {
        return None;
    }
    draft.clear();
    Some(PresetPick::Save(name))
}
