//! The starter-pack window: the app downloads the pack's captures with the user's TONE3000
//! sign-in and makes them a setlist of their own, which Push to Pedal then sends to the pedal.

use crate::intent::Intent;
use crate::starter_pack::{Install, Outcome, PackItem, Phase, Step, SETLIST_NAME};
use crate::theme;
use crate::tonex::TonexManager;
use eframe::egui::{self, RichText};
use openrig_core::text_field::TextField;
use openrig_tone3000::{Browser, Request};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingSignIn {
    /// Whether a Starter pack setlist existed when OAuth started, so mid-OAuth creation or
    /// removal cancels auto-download and lets the user confirm the Replace state explicitly.
    pub replace_existed: bool,
}

/// The window's own state.
#[derive(Default)]
pub struct Draft {
    pub open: bool,
    /// "Replace the Starter pack setlist" was ticked (it exists already).
    pub replace: bool,
    /// The pack, read (off the UI thread) when the window opens.
    pub items: Vec<PackItem>,
    /// That read, while it runs.
    items_rx: Option<std::sync::mpsc::Receiver<Vec<PackItem>>>,
    /// The TONE3000 key being typed (a build without one).
    pub key: String,
    /// "Sign in and download" was clicked: the download starts once the sign-in comes back.
    pub pending_sign_in: Option<PendingSignIn>,
    /// Tap-explanation callout when a disabled button is tapped on touchscreens.
    pub notice: Option<String>,
}

impl Draft {
    /// Reads the pack's list on a worker thread (see [`Self::poll_items`]).
    pub fn read_items(&mut self, ctx: egui::Context) {
        self.items_rx = Some(crate::starter_pack::items_in_background(ctx));
    }

    /// Takes in the list once it is read.
    pub fn poll_items(&mut self) {
        if let Some(items) = self.items_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.items = items;
            self.items_rx = None;
        }
    }

    /// Consumes a completed "Sign in and download" once OAuth finishes, returning `true` only if
    /// the download should start automatically.
    pub fn take_ready_sign_in(&mut self, busy_none: bool, signed_in: bool, exists_now: bool, has_items: bool) -> bool {
        if !busy_none {
            return false;
        }
        let Some(pending) = self.pending_sign_in.take() else {
            return false;
        };
        signed_in && pending.replace_existed == exists_now && has_items
    }
}

pub fn show(ctx: &egui::Context, tonex: &TonexManager, t: &Browser, install: Option<&Install>, draft: &mut Draft, out: &mut Vec<Intent>) {
    let mut open = draft.open;
    let items = std::mem::take(&mut draft.items);
    let running = install.is_some_and(Install::running);
    if open && !running && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }
    let exists = tonex.setlists.iter().any(|s| s.name.eq_ignore_ascii_case(SETLIST_NAME));
    let layout = openrig_core::layout::get(ctx);
    openrig_core::adaptive::sheet_window(
        layout,
        ctx,
        egui::Window::new("Starter pack").open(&mut open).default_width(460.0).collapsible(false),
    )
    .show(ctx, |ui| {
        ui.label(
            RichText::new(format!(
                "Eighteen well-known amp + cab captures from TONE3000, from clean to metal and bass, as a setlist of their own (\"{SETLIST_NAME}\"). Push to Pedal sends it to the pedal.\n\nEach capture is a full rig: amp, cab and mic are in the capture, so the presets keep Cab 1 and Cab 2 off. Turning a cab on would add a second one."
            ))
            .size(12.5),
        );
        ui.label(
            RichText::new("They download with your TONE3000 sign-in. Their licences (T3K) allow your own use; the files are not to be shared.")
                .size(11.0)
                .color(theme::MUTED),
        );
        ui.add_space(8.0);

        // An install again replaces the setlist, edits included.
        if exists && !running {
            ui.checkbox(&mut draft.replace, RichText::new(format!("Replace the \"{SETLIST_NAME}\" setlist")).color(theme::WARN))
                .on_hover_text("Your changes to its presets are lost. Your other setlists stay as they are.");
        }
        ui.add_space(6.0);

        // The presets and, during a download, where each stands.
        let shown = install.map(|i| i.items.as_slice()).unwrap_or(&items);
        egui::Grid::new("starter_pack_items").num_columns(4).spacing([10.0, 3.0]).striped(true).show(ui, |ui| {
            for (i, it) in shown.iter().enumerate() {
                ui.label(RichText::new(format!("{:02}", i + 1)).monospace().color(theme::MUTED));
                ui.label(RichText::new(&it.name).strong()).on_hover_text(&it.gear);
                ui.label(RichText::new(format!("{} · {}", it.style, it.creator)).size(11.0).color(theme::MUTED));
                let (text, color) = match install.and_then(|ins| ins.steps.get(i)) {
                    None => (String::new(), theme::MUTED),
                    Some(Step::Waiting) => ("…".into(), theme::MUTED),
                    Some(Step::Downloaded(_)) => ("downloaded".into(), theme::MUTED),
                    Some(Step::Done(_)) => ("✓".into(), theme::OK),
                    Some(Step::Failed(e)) => (format!("✗ {e}"), theme::ERR),
                    Some(Step::Skipped) => ("skipped".into(), theme::MUTED),
                };
                ui.label(RichText::new(text).size(11.0).color(color));
                ui.end_row();
            }
        });
        ui.add_space(8.0);

        if items.is_empty() && install.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the pack…");
            });
        }
        match install.and_then(Install::outcome) {
            Some(Outcome::Installed { loaded, setlist }) => {
                let of = install.map_or(0, |i| i.items.len());
                // The setlist may have been renamed or deleted since: then say no name.
                let text = if tonex.setlists.iter().any(|s| s.name == *setlist) {
                    format!("{loaded} of {of} presets are in the \"{setlist}\" setlist. Click Push to Pedal to load it onto the pedal.")
                } else {
                    format!("{loaded} of {of} presets were installed.")
                };
                ui.label(RichText::new(text).color(theme::OK));
            }
            Some(Outcome::Unchanged(why)) => {
                ui.label(RichText::new(why).color(theme::WARN));
            }
            None => {}
        }
        ui.horizontal(|ui| {
            if install.is_some_and(|i| matches!(i.phase, Phase::Reading(_))) {
                ui.spinner();
                ui.label("Reading the captures…");
                return;
            }
            if running {
                ui.spinner();
                let n = install.map_or(0, |i| i.steps.iter().filter(|s| **s != Step::Waiting).count());
                ui.label(format!("Downloading {n} / {}…", shown.len()));
                if ui.button("Stop").clicked() {
                    out.push(Intent::Tone3000(Request::Cancel));
                }
                return;
            }
            if t.key.is_none() {
                // Step 1 of 2, once: the app's TONE3000 key (each user's own; builds carry none).
                ui.vertical(|ui| {
                    ui.label(RichText::new("1. Connect this app to TONE3000 (once)").strong());
                    ui.label("On tone3000.com: sign in (or create a free account), then Settings → API Keys → create a key and copy the publishable one (t3k_pub_…).");
                    ui.hyperlink_to("Open TONE3000 settings", "https://www.tone3000.com/settings");
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 80.0).clamp(120.0, 300.0);
                        TextField::singleline(&mut draft.key).title("TONE3000 publishable key").hint("t3k_pub_…").with(move |te| te.desired_width(w)).show(ui);
                        if ui.add_enabled(!draft.key.trim().is_empty(), egui::Button::new("Save")).clicked() {
                            out.push(Intent::Tone3000(Request::SetKey(std::mem::take(&mut draft.key))));
                        }
                    });
                    ui.label(RichText::new("Never paste the secret key (t3k_cs_…) into any app.").size(11.0).color(theme::MUTED));
                    ui.label(RichText::new("2. Then: sign in and download.").color(theme::MUTED));
                });
                return;
            }
            if !t.signed_in && t.busy.is_some() {
                // The browser has TONE3000's sign-in open: say so, the dialog is not stuck.
                ui.spinner();
                ui.vertical(|ui| {
                    ui.label(RichText::new("Sign in on the TONE3000 page in your browser and allow this app.").strong());
                    ui.label(
                        RichText::new(if draft.pending_sign_in.is_some() {
                            "It comes back here by itself and the download starts."
                        } else {
                            "It comes back here by itself."
                        })
                        .color(theme::MUTED),
                    );
                    ui.horizontal(|ui| {
                        if let Some(url) = &t.waiting {
                            ui.hyperlink_to("Open the page again", url).on_hover_text("If the tab was closed or didn't open");
                        }
                        if ui.small_button("Cancel").clicked() {
                            draft.pending_sign_in = None;
                            out.push(Intent::Tone3000(Request::Cancel));
                        }
                    });
                });
                return;
            }
            if draft.take_ready_sign_in(t.busy.is_none(), t.signed_in, exists, !items.is_empty()) {
                out.push(Intent::StarterPackInstall);
            }
            let ok = (!exists || draft.replace) && t.busy.is_none() && !items.is_empty();
            if draft.replace {
                draft.notice = None;
            }
            let label = match (t.signed_in, exists) {
                (false, _) => "Sign in and download…",
                (true, true) => "Download again",
                (true, false) => "Download",
            };
            // Light green like Push to Pedal: the step forward.
            let go = egui::Button::new(RichText::new(label).strong().color(egui::Color32::from_rgb(10, 36, 18)))
                .fill(egui::Color32::from_rgb(120, 222, 150))
                .min_size(egui::vec2(0.0, 26.0));
            let button = ui.add_enabled(ok, go);
            let button = if !ok && exists && !draft.replace {
                openrig_core::widgets::disabled_hint(
                    ui,
                    button,
                    "Tick \"Replace...\" above first.",
                    Some(&mut draft.notice),
                )
            } else if !ok && items.is_empty() {
                openrig_core::widgets::disabled_hint(
                    ui,
                    button,
                    "Loading Starter Pack list...",
                    Some(&mut draft.notice),
                )
            } else if !ok {
                openrig_core::widgets::disabled_hint(
                    ui,
                    button,
                    "Wait for the current TONE3000 download to finish.",
                    Some(&mut draft.notice),
                )
            } else if !t.signed_in {
                button.on_hover_text("Opens TONE3000's sign-in in your browser (new? your email and the code they send is the whole account); the download starts when it comes back")
            } else {
                button
            };
            if button.clicked() {
                draft.notice = None;
                if t.signed_in {
                    out.push(Intent::StarterPackInstall);
                } else {
                    draft.pending_sign_in = Some(PendingSignIn { replace_existed: exists });
                    out.push(Intent::Tone3000(Request::SignIn));
                }
                draft.replace = false;
            }
        });
        if let Some(note) = &draft.notice {
            ui.label(RichText::new(note).size(11.0).color(theme::WARN));
        }
        if let Some(e) = &t.error {
            ui.label(RichText::new(e).size(11.0).color(theme::ERR));
        }
    });
    if !running {
        draft.open = open;
        if !open {
            draft.pending_sign_in = None;
        }
    }
    draft.items = items;
}
