//! InstaTone: type a song, an artist or an amp, press Enter, and the top TONE3000 pick plays in
//! a NAM block of the slot. The pick is the most downloaded of TONE3000's best name matches (an
//! amp + cab capture where there is one); Next ▸ loads the one after it. The full TONE3000
//! window stays one click away for browsing, previews and choosing a capture by hand.

use super::widgets::section;
use crate::intent::Intent;
use crate::theme;
use crate::tone3000::{Request, Tone3000};
use eframe::egui::{self, RichText};
use openrig_core::text_field::TextField;

/// What's typed in the window and where its pick goes.
#[derive(Default)]
pub struct Draft {
    pub open: bool,
    pub query: String,
    pub slot: u8,
    /// 0 = NAM 1, 1 = NAM 2.
    pub unit: u8,
    /// Put the cursor in the search box (the window just opened).
    pub focus: bool,
}

pub fn show(ctx: &egui::Context, t: &Tone3000, draft: &mut Draft, out: &mut Vec<Intent>) {
    let mut open = draft.open;
    // Taken, so a TONE3000 window under this one stays open.
    if open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }
    let mut close = false;
    let layout = openrig_core::layout::get(ctx);
    let target = format!("Slot {} · NAM {}", draft.slot + 1, (draft.unit & 1) + 1);
    openrig_core::adaptive::sheet_window(
        layout,
        ctx,
        egui::Window::new("⚡ InstaTone").open(&mut open).default_width(420.0).collapsible(false).resizable(false),
    )
    .show(ctx, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new("Powered by").size(11.0).color(theme::MUTED));
            ui.hyperlink_to(RichText::new("TONE3000").size(11.0).strong(), "https://www.tone3000.com");
        });
        ui.label(
            RichText::new(format!("Type a song, an artist or an amp, then Load (or Enter): the top TONE3000 pick plays in {target}."))
                .size(11.5)
                .color(theme::MUTED),
        );
        ui.add_space(4.0);

        if t.key.is_none() || !t.signed_in {
            ui.label("InstaTone needs a free TONE3000 account.");
            if ui.button(RichText::new("Sign in to TONE3000…").strong()).clicked() {
                out.push(Intent::Tonex(crate::tonex::TonexIntent::BrowseTone3000 { slot: draft.slot, nam_unit: draft.unit }));
                close = true;
            }
            return;
        }

        let busy = t.busy.is_some();
        ui.horizontal(|ui| {
            let input_w = (ui.available_width() - 64.0).clamp(120.0, 320.0);
            let field = TextField::singleline(&mut draft.query)
                .title("InstaTone")
                .hint("Back in Black, Gilmour lead, Plexi crunch…")
                .char_limit(80)
                .with(|te| te.desired_width(input_w))
                .show(ui);
            if std::mem::take(&mut draft.focus) {
                field.response.request_focus();
            }
            let go = ui
                .add_enabled(!busy, egui::Button::new(RichText::new("Load").strong()))
                .on_hover_text(format!("Find it on TONE3000 and play the top pick in {target} (Enter)"))
                .clicked();
            let query = draft.query.trim();
            if (go || field.submitted) && !busy && !query.is_empty() {
                out.push(Intent::Tone3000(Request::Insta { query: query.to_string(), slot: draft.slot, unit: draft.unit }));
            }
        });

        if let Some(b) = &t.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(b).color(theme::MUTED));
                if ui.small_button("Cancel").clicked() {
                    out.push(Intent::Tone3000(Request::Cancel));
                }
            });
        }
        if let Some(e) = &t.error {
            ui.label(RichText::new(e).color(theme::ERR));
        }
        if let Some(i) = &t.info {
            ui.label(RichText::new(i).color(theme::MUTED));
        }

        // Only this preset's result (a search for another one may have finished meanwhile).
        if let Some(insta) = t.insta.as_ref().filter(|i| (i.slot, i.unit) == (draft.slot, draft.unit & 1)) {
            if let Some((n, capture)) = &insta.loaded {
                if let Some(tone) = insta.picks.get(*n) {
                    ui.add_space(6.0);
                    section(ui, &format!("Loaded in Slot {} · NAM {}", insta.slot + 1, insta.unit + 1));
                    ui.label(RichText::new(&tone.title).strong().size(14.0).color(theme::OK));
                    ui.horizontal_wrapped(|ui| {
                        if !tone.creator().is_empty() {
                            ui.label(format!("by {}", tone.creator()));
                        }
                        if let Some(d) = tone.downloads_count {
                            ui.label(RichText::new(format!("· {d} downloads")).color(theme::MUTED));
                        }
                        ui.hyperlink_to("Open on TONE3000", tone.page());
                    });
                    ui.label(RichText::new(format!("Capture: {capture}")).size(11.0).color(theme::MUTED));
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let more = n + 1 < insta.picks.len() && !insta.exhausted;
                        let next = ui
                            .add_enabled(!busy && more, egui::Button::new("Next pick ▸"))
                            .on_hover_text(format!("Pick {} of {}: load the next one instead", n + 1, insta.picks.len()));
                        if next.clicked() {
                            out.push(Intent::Tone3000(Request::InstaNext));
                        }
                        let browse = ui
                            .add_enabled(!busy, egui::Button::new("More in TONE3000…"))
                            .on_hover_text("All results, with previews and every capture of a tone");
                        if browse.clicked() {
                            out.push(Intent::Tonex(crate::tonex::TonexIntent::BrowseTone3000 { slot: insta.slot, nam_unit: insta.unit }));
                            out.push(Intent::Tone3000(Request::Search(insta.query.clone())));
                            close = true;
                        }
                    });
                    ui.label(
                        RichText::new("The sound is unsaved: Save keeps it, Reset brings the old sound back (the new name and notes stay).")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                }
            }
        }
    });
    draft.open = open && !close;
}
