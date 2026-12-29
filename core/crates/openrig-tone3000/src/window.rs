//! The TONE3000 window. Desktop and tablet: tabs (Search · Favorites · Downloads · On this
//! computer) over two panes, the results on the left and the open tone with its files on the
//! right, and one bar along the bottom that says where Load puts a file. Phone: the same as one
//! full-width sheet, the tone replacing the list until Back.
//!
//! It only draws and reports: requests go to [`Browser::request`], files to load go back to the
//! app as [`Action::Load`], which decides what loading means on its device.

use crate::browser::{Browser, FileKind, Listing, Loaded, Local, Placement, Request, Source, Tab};
use crate::pick;
use openrig_core::eframe::egui::{self, text::LayoutJob, text::TextWrapping, Align, Color32, FontId, Layout, RichText, Sense, Stroke, StrokeKind, TextFormat};
use openrig_core::text_field::TextField;
use openrig_core::theme;
use pod_tone3000::{Creator, Filter, Format, Gear, Model, Search, Sort, Tone, User};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where this app loads files, as the bottom bar shows it.
pub struct TargetSpec<'a> {
    /// The device name shown in load instructions.
    pub device: &'a str,
    /// The preset slots' names, in order; empty: no slot to choose.
    pub slots: &'a [String],
    /// Per unit: its name for a capture, then for an IR (e.g. "NAM 1", "Cab 1"). One unit
    /// or none: nothing to choose.
    pub units: &'a [[&'a str; 2]],
    /// One line under the title (what runs on the device).
    pub note: Option<&'a str>,
    /// What the bar's slot and unit hold now: the capture, then the IR (its row gets a border).
    pub loaded: [Option<&'a Path>; 2],
    /// A load is still on its way to the device (its row spins).
    pub sending: bool,
}

impl TargetSpec<'_> {
    pub fn slot_label(&self, slot: usize) -> String {
        match self.slots.get(slot).map(|s| s.trim()) {
            Some("") | None => format!("Slot {:02}", slot + 1),
            Some(name) => format!("{:02} · {name}", slot + 1),
        }
    }

    fn holds(&self, l: &Local) -> bool {
        self.loaded[usize::from(l.kind == FileKind::Ir)] == Some(l.path.as_path())
    }

    fn unit_label(&self, unit: u8, kind: FileKind) -> Option<&str> {
        self.units.get(unit as usize).map(|u| if kind == FileKind::Ir { u[1] } else { u[0] })
    }

    /// "03 · Clean · NAM 1": where a file of `kind` goes.
    pub fn place_label(&self, into: Placement, kind: FileKind) -> String {
        let mut parts = Vec::new();
        if !self.slots.is_empty() {
            parts.push(self.slot_label(into.slot));
        }
        if let Some(u) = self.unit_label(into.unit, kind).filter(|_| self.units.len() > 1) {
            parts.push(u.to_string());
        }
        if parts.is_empty() {
            self.device.to_string()
        } else {
            parts.join(" · ")
        }
    }
}

/// What the window asks the app for.
#[derive(Debug)]
pub enum Action {
    /// Pass to [`Browser::request`].
    Request(Request),
    /// Load a file now (one already on this computer).
    Load(Loaded),
    /// The bar's slot changed: select it on the device too.
    SelectSlot(usize),
}

/// The two panes of Search, Favorites and Download history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Results,
    Files,
}

/// The window's own state: what's typed and chosen.
pub struct BrowserUi {
    pub open: bool,
    pub tab: Tab,
    pub query: String,
    /// Narrows the "On this computer" list.
    pub local_filter: String,
    pub format: Format,
    /// NAM A2 captures only.
    pub a2: bool,
    pub gears: Vec<Gear>,
    pub sort: Sort,
    /// Where Load puts a file.
    pub into: Placement,
    /// After a load, the bar moves to the next slot (fill a setlist without closing, #65).
    pub advance: bool,
    /// "Loaded … into …", under the bar.
    pub last_loaded: Option<String>,
    /// The file last sent to the device, and when (its row spins until the device has it).
    loading: Option<(PathBuf, f64)>,
    /// Up / Down pressed (taken before the app's own shortcuts): the next row of the pane with
    /// the keys.
    step: i32,
    /// Left / Right pressed: the results, or the open tone's files.
    hop: i32,
    /// Which pane Up / Down move in (Search, Favorites, Download history).
    pane: Pane,
    /// The file focused in the right pane (`Model::id`), kept across frames so the focus box stays
    /// clearly visible and Right/Left/Up/Down move predictably.
    selected_file: Option<u64>,
    /// User pressed Right from Results -> Files; lands on the first usable file (or already-loaded
    /// file) as soon as the selected tone's files are open.
    pending_enter_files: bool,
    /// User pressed Enter while focused in the right pane's file list.
    activate_focused_file: bool,
    /// A tone the keys (or a click) asked to open while the worker was busy, and whether the
    /// request has gone: it goes once the worker is free.
    want_open: Option<(u64, bool)>,
    /// Scroll to the row the keys moved to (Local tab).
    scroll_to_loading: bool,
    /// Scroll to the selected tone card in Results.
    scroll_to_tone: bool,
    /// Scroll to the focused file card in Files.
    scroll_to_file: bool,
    /// Android: the file whose bin was tapped once (a second tap deletes it; there's no bin).
    confirm_remove: Option<PathBuf>,
    key: String,
    /// The tone picked in the list (its files show once it's open).
    selected: Option<u64>,
    /// The open tone the window last saw (one the worker opened by itself is shown too).
    seen_open: Option<u64>,
    /// Phone: the tone fills the sheet.
    detail: bool,
    /// The tone whose long description is shown whole.
    read_more: Option<u64>,
    was_signed_out: bool,
    focus_query: bool,
}

impl Default for BrowserUi {
    fn default() -> BrowserUi {
        BrowserUi {
            open: false,
            tab: Tab::Search,
            query: String::new(),
            local_filter: String::new(),
            format: Format::Nam,
            a2: true,
            gears: Vec::new(),
            sort: Sort::BestMatch,
            into: Placement::default(),
            advance: false,
            last_loaded: None,
            loading: None,
            step: 0,
            hop: 0,
            pane: Pane::Results,
            selected_file: None,
            pending_enter_files: false,
            activate_focused_file: false,
            want_open: None,
            scroll_to_loading: false,
            scroll_to_tone: false,
            scroll_to_file: false,
            confirm_remove: None,
            key: String::new(),
            selected: None,
            seen_open: None,
            detail: false,
            read_more: None,
            was_signed_out: false,
            focus_query: false,
        }
    }
}

impl BrowserUi {
    /// Opens the window to look for `format`, loading into `into`.
    pub fn open_for(&mut self, format: Format, into: Placement) {
        if self.format != format {
            self.format = format;
            self.gears.clear();
        }
        self.into = into;
        if self.tab == Tab::Local {
            self.tab = Tab::Search;
        }
        self.open = true;
        self.focus_query = true;
    }

    /// The search the controls describe.
    pub fn search(&self) -> Search {
        Search { query: self.query.trim().to_string(), creator: None, format: self.format, a2: self.a2, gears: self.gears.clone(), sort: self.sort, page: 1 }
    }

    /// Everything by one creator, with the filters as they are.
    fn search_by(&mut self, creator: &User) -> Search {
        self.query.clear();
        self.tab = Tab::Search;
        self.detail = false;
        self.pane = Pane::Results;
        self.pending_enter_files = false;
        self.activate_focused_file = false;
        Search { creator: Some(creator.clone()), ..self.search() }
    }

    pub fn filter(&self) -> Filter {
        Filter { format: self.format, a2: self.a2 }
    }

    /// Back (Android, Escape): from a tone to the list on a phone. Returns whether it did
    /// anything; if not, the caller closes the window.
    pub fn back(&mut self) -> bool {
        self.pending_enter_files = false;
        self.activate_focused_file = false;
        self.pane = Pane::Results;
        std::mem::take(&mut self.detail)
    }

    /// A file was loaded (the app did it): note it, and step the bar to the next slot when asked.
    /// Returns the slot to select on the device then.
    pub fn loaded(&mut self, l: &Loaded, target: &TargetSpec) -> Option<usize> {
        self.loading = Some((l.path.clone(), now()));
        let name = l.path.file_stem().map_or_else(|| l.credit.title.clone(), |s| s.to_string_lossy().into_owned());
        self.last_loaded = Some(format!("Loaded “{name}” into {}", target.place_label(l.into, l.kind)));
        // Only while the bar still points where this load went (not if it was moved meanwhile).
        if self.advance && l.into == self.into && l.into.slot + 1 < target.slots.len() {
            self.into.slot += 1;
            return Some(self.into.slot);
        }
        None
    }

    /// Takes the arrow keys while the window is open: Up / Down load the next file of "On this
    /// computer", or move in the pane that has the keys (the next tone, or load the next file);
    /// Left / Right pick that pane. Call before the app's own keyboard shortcuts, so a key
    /// mapped there doesn't fire too. Not while typing in the search box (the caret moves); the
    /// local filter gives Up / Down away.
    pub fn take_keys(&mut self, ctx: &egui::Context) {
        if !self.open
            || ctx.memory(|m| m.top_modal_layer().is_some() || m.any_popup_open())
            || openrig_core::menu_guard::context_menu_open(ctx)
        {
            return;
        }
        let local = self.tab == Tab::Local;
        if ctx.wants_keyboard_input() && !local {
            return;
        }
        let in_files = !local && self.pane == Pane::Files && ctx.memory(|m| m.focused().is_none());
        ctx.input_mut(|i| {
            let (mut step, mut hop) = (0, 0);
            let mut activate = false;
            i.events.retain(|e| match e {
                egui::Event::Key { key, pressed, modifiers, .. } if modifiers.is_none() => {
                    let (s, h, act) = match key {
                        egui::Key::ArrowUp => (-1, 0, false),
                        egui::Key::ArrowDown => (1, 0, false),
                        egui::Key::ArrowLeft if !local => (0, -1, false),
                        egui::Key::ArrowRight if !local => (0, 1, false),
                        egui::Key::Enter if in_files => (0, 0, true),
                        _ => return true,
                    };
                    if *pressed {
                        step += s;
                        hop += h;
                        activate |= act;
                    }
                    false
                }
                _ => true,
            });
            self.step += step;
            self.hop += hop;
            self.activate_focused_file |= activate;
        });
    }

    /// Opens a tone in the right pane (once the worker is free, if it's busy).
    fn open_tone(&mut self, b: &Browser, id: u64) {
        if self.selected != Some(id) {
            self.selected_file = None;
            self.pending_enter_files = false;
        }
        self.selected = Some(id);
        self.detail = true;
        self.want_open = (b.opened.as_ref().map(|(t, _)| t.id) != Some(id)).then_some((id, false));
    }
}

fn now() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// Draws the window while it's open.
pub fn show(ctx: &egui::Context, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    if !st.open {
        return;
    }
    let layout = openrig_core::layout::get(ctx);
    let phone = layout.compact();
    // All catalog tabs share the sign-in screen. Return to search once on login.
    if st.was_signed_out && b.signed_in && !b.picking {
        st.tab = Tab::Search;
        st.detail = false;
        st.pane = Pane::Results;
        st.hop = 0;
        st.focus_query = true;
    }
    st.was_signed_out = !b.signed_in;
    // A tone the worker opened by itself (top match, the browser picker) is the one shown.
    let open_id = b.opened.as_ref().map(|(t, _)| t.id);
    if open_id != st.seen_open {
        st.seen_open = open_id;
        // Not a tone the keys have moved past meanwhile.
        if open_id.is_some() && st.want_open.is_none_or(|(w, _)| Some(w) == open_id) {
            st.selected = open_id;
            st.detail = true;
        }
    }
    match st.want_open {
        Some((w, _)) if open_id == Some(w) => st.want_open = None,
        Some((w, false)) if b.busy.is_none() => {
            out.push(Action::Request(Request::Open(w)));
            st.want_open = Some((w, true));
        }
        // Sent, and the worker is done without opening it (it failed): stop asking.
        Some((_, true)) if b.busy.is_none() => st.want_open = None,
        _ => {}
    }
    // The spinner stays until the device has the file (and at least a moment, so a load that
    // waits a frame before it's sent doesn't flicker).
    if st.loading.as_ref().is_some_and(|(_, t)| !target.sending && now() - t > 0.4) {
        st.loading = None;
    }
    let mut open = true;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !st.back() {
        open = false;
    }
    let screen = ctx.screen_rect();
    let mut window = egui::Window::new("TONE3000").id(egui::Id::new("openrig_tone3000_window")).open(&mut open).collapsible(false);
    window = if phone {
        openrig_core::adaptive::sheet_window(layout, ctx, window)
    } else {
        let max = egui::vec2((screen.width() - 24.0).max(400.0), (screen.height() - 24.0).max(320.0));
        window.default_size(egui::vec2(920.0, 640.0).min(max)).min_size(egui::vec2(560.0, 420.0).min(max)).max_size(max).resizable(true)
    };
    let mut close = false;
    window.show(ctx, |ui| {
        header(ui, b, st, target, phone, &mut close, out);
        if b.key.is_none() {
            key_setup(ui, st, out);
            status(ui, b, target, out);
            return;
        }
        tabs(ui, b, st, out);
        status(ui, b, target, out);
        if phone {
            phone_body(ui, b, st, target, out);
        } else {
            egui::TopBottomPanel::bottom("t3k_target_bar").frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6))).show_inside(ui, |ui| target_bar(ui, st, target, out));
            two_panes(ui, b, st, target, out);
        }
    });
    st.open = open && !close;
}

fn header(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, phone: bool, close: &mut bool, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new("Powered by").size(11.0).color(theme::MUTED));
        ui.hyperlink_to(RichText::new("TONE3000").size(11.0).strong(), "https://www.tone3000.com");
        ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
        ui.hyperlink_to(RichText::new("NAM").size(11.0), "https://github.com/sdatkinson/neural-amp-modeler").on_hover_text("Neural Amp Modeler by Steven Atkinson");
        if let Some(note) = target.note.filter(|_| !phone) {
            ui.label(RichText::new(format!("· {note}")).size(11.0).color(theme::MUTED));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if phone && ui.button(RichText::new("Close").strong()).clicked() {
                *close = true;
            }
            if b.signed_in && ui.small_button("Sign out").on_hover_text("Forget the TONE3000 sign-in on this device").clicked() {
                out.push(Action::Request(Request::SignOut));
                st.selected = None;
                st.selected_file = None;
                st.detail = false;
                st.pane = Pane::Results;
                st.pending_enter_files = false;
                st.activate_focused_file = false;
            }
        });
    });
    ui.add_space(2.0);
}

fn tabs(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        let local = if b.scanned { format!("On this device ({})", b.local.len()) } else { "On this device".into() };
        for (tab, label) in [(Tab::Search, "Search".to_string()), (Tab::Favorites, "Favorites".into()), (Tab::Downloads, "Download history".into()), (Tab::Local, local)] {
            let tip = match tab {
                Tab::Search => "Search the TONE3000 catalog",
                Tab::Favorites => "Your favorites on TONE3000",
                Tab::Downloads => "Your download history on TONE3000, from any device: files may need downloading here",
                Tab::Local => "Files saved here: click one to load it (Up / Down: the next one), no sign-in needed",
            };
            if openrig_core::widgets::choice_chip(ui, st.tab == tab, RichText::new(label).strong(), theme::CYAN)
                .on_hover_text(tip)
                .clicked()
                && st.tab != tab
            {
                st.tab = tab;
                st.detail = false;
                st.pane = Pane::Results;
                st.pending_enter_files = false;
                st.activate_focused_file = false;
                if matches!(tab, Tab::Favorites | Tab::Downloads) && b.signed_in && b.listing(tab).is_none() && b.busy.is_none() {
                    out.push(Action::Request(Request::List(tab)));
                }
            }
        }
    });
    ui.separator();
}

fn status(ui: &mut egui::Ui, b: &Browser, target: &TargetSpec, out: &mut Vec<Action>) {
    if let Some(url) = &b.waiting {
        waiting(ui, url, b.picking, target, out);
    } else if let Some(busy) = &b.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(busy).color(theme::MUTED));
            if ui.small_button("Cancel").clicked() {
                out.push(Action::Request(Request::Cancel));
            }
        });
    }
    if let Some(e) = &b.error {
        ui.label(RichText::new(e).color(theme::ERR));
    }
    if let Some(i) = &b.info {
        ui.label(RichText::new(i).color(theme::MUTED));
    }
}

fn two_panes(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    if st.tab == Tab::Local {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| local_list(ui, b, st, target, out));
        return;
    }
    if !b.signed_in {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| sign_in(ui, b, target, out));
        return;
    }
    if st.tab == Tab::Search {
        search_controls(ui, b, st, out);
    }
    match std::mem::take(&mut st.hop).signum() {
        -1 => {
            st.pane = Pane::Results;
            st.pending_enter_files = false;
            st.activate_focused_file = false;
            st.scroll_to_tone = true;
        }
        1 => {
            if st.selected.is_none() {
                if let Some(first) = b.listing(st.tab).and_then(|l| l.tones.first()) {
                    st.open_tone(b, first.id);
                    st.scroll_to_tone = true;
                }
            }
            if st.selected.is_some() {
                st.pending_enter_files = true;
                // If the selected tone is already open with at least one usable file, flip the
                // active pane before SidePanel::left renders so Results dims on the very same frame.
                if let Some((tone, models)) = b.opened.as_ref().filter(|(t, _)| st.selected == Some(t.id)) {
                    let has_usable = models.iter().any(|m| file_state(b, st, tone, m).1.is_none());
                    if has_usable {
                        st.pane = Pane::Files;
                    }
                }
            }
        }
        _ => {}
    }
    if st.pane == Pane::Results && !st.pending_enter_files {
        step_tone(b, st);
    }
    let w = ui.available_width();
    egui::SidePanel::left("t3k_results")
        .resizable(true)
        .default_width((w * 0.46).clamp(300.0, 520.0))
        .width_range(260.0..=(w - 260.0).max(280.0))
        .frame(egui::Frame::NONE.inner_margin(egui::Margin { right: 8, ..Default::default() }))
        .show_inside(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("t3k_results_scroll").auto_shrink(false).show(ui, |ui| results(ui, b, st, target, out));
        });
    egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 10, ..Default::default() })).show_inside(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("t3k_tone_scroll").auto_shrink(false).show(ui, |ui| tone_pane(ui, b, st, target, out));
    });
}

fn phone_body(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    target_bar(ui, st, target, out);
    ui.separator();
    if st.tab == Tab::Local {
        local_list(ui, b, st, target, out);
    } else if !b.signed_in {
        sign_in(ui, b, target, out);
    } else {
        // One pane at a time: Right opens the tone and focuses its first file, Left goes back to the list.
        match std::mem::take(&mut st.hop).signum() {
            -1 => {
                st.detail = false;
                st.pending_enter_files = false;
                st.activate_focused_file = false;
                st.scroll_to_tone = true;
            }
            1 => {
                if st.selected.is_none() {
                    if let Some(first) = b.listing(st.tab).and_then(|l| l.tones.first()) {
                        st.open_tone(b, first.id);
                    }
                }
                if st.selected.is_some() {
                    st.detail = true;
                    st.pending_enter_files = true;
                }
            }
            _ => {}
        }
        st.pane = if st.detail && st.selected.is_some() { Pane::Files } else { Pane::Results };
        if st.pane == Pane::Files {
            if ui.button("‹ Back to the list").clicked() {
                st.back();
                st.scroll_to_tone = true;
                return;
            }
            tone_pane(ui, b, st, target, out);
        } else {
            if st.tab == Tab::Search {
                search_controls(ui, b, st, out);
            }
            step_tone(b, st);
            results(ui, b, st, target, out);
        }
    }
}

fn sign_in(ui: &mut egui::Ui, b: &Browser, target: &TargetSpec, out: &mut Vec<Action>) {
    ui.add_space(8.0);
    card(ui, |ui| {
        ui.label(RichText::new("Sign in to TONE3000").size(16.0).strong());
        ui.add_space(4.0);
        ui.label(format!(
            "Thousands of free NAM captures and IRs, shared by players and creators. Sign in once (new? your email and the code they send is the whole account) and search them here: Load puts one straight into your {}.",
            target.device
        ));
        ui.add_space(8.0);
        // Sign in only: it comes back as soon as the user is in, and the search is here (TONE3000's
        // own picker is "Browse on tone3000.com…" after it). The picker as the sign-in waited
        // for a tone to be downloaded there, and being signed in on the page looked stuck.
        let btn = egui::Button::new(RichText::new("Sign in or create a free account…").strong().color(Color32::WHITE))
            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a))
            .stroke(Stroke::new(1.0_f32, theme::CYAN))
            .min_size(egui::vec2(0.0, 30.0));
        if ui.add_enabled(b.busy.is_none(), btn).clicked() {
            out.push(Action::Request(Request::SignIn));
        }
        ui.label(RichText::new("Opens TONE3000 in your browser. Your password never passes through this app.").size(11.0).color(theme::MUTED));
    });
}

fn search_controls(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, out: &mut Vec<Action>) {
    let idle = b.busy.is_none();
    let before = st.search();
    // Words typed while the results are one creator's look in that creator's tones.
    let creator = b.search_creator();
    let typed = |st: &BrowserUi| Search { creator: creator.cloned(), ..st.search() };
    ui.horizontal(|ui| {
        let buttons = 196.0;
        let w = (ui.available_width() - buttons).clamp(140.0, 520.0);
        let field = TextField::singleline(&mut st.query)
            .title("Search TONE3000")
            .hint("Search: plexi, tube screamer, 4x12 v30, a creator…")
            .with(move |te| te.desired_width(w).id_salt("t3k_query"))
            .show(ui);
        if std::mem::take(&mut st.focus_query) && !openrig_core::layout::get(ui.ctx()).touch {
            field.response.request_focus();
        }
        let shift = ui.input(|i| i.modifiers.shift);
        let search = ui.add_enabled(idle, egui::Button::new(RichText::new("Search").strong())).on_hover_text("Enter");
        let top = ui
            .add_enabled(idle && !st.query.trim().is_empty(), egui::Button::new("Load top match"))
            .on_hover_text("Shift+Enter: loads the first result's suggested file straight away (the middle of a gain ladder)");
        if idle && (top.clicked() || (field.submitted && shift && !st.query.trim().is_empty())) {
            field.response.surrender_focus();
            out.push(Action::Request(Request::TopMatch { search: typed(st), into: st.into }));
            st.tab = Tab::Search;
        } else if idle && (search.clicked() || (field.submitted && !shift)) {
            field.response.surrender_focus();
            out.push(Action::Request(Request::Search(typed(st))));
            st.detail = false;
            st.pane = Pane::Results;
            st.pending_enter_files = false;
            st.activate_focused_file = false;
        }
    });
    if let Some(c) = creator {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Only tones by").color(theme::MUTED));
            if ui.add_enabled(idle, egui::Button::new(format!("{}  ×", c.name()))).on_hover_text("Search everyone's tones again").clicked() {
                if c.is_called(&st.query) {
                    st.query.clear();
                }
                out.push(Action::Request(Request::Search(st.search())));
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if openrig_core::widgets::choice_chip(ui, st.format == Format::Nam, "Captures", theme::CYAN)
            .on_hover_text("NAM captures: amps, pedals, full rigs")
            .clicked()
        {
            st.format = Format::Nam;
        }
        if openrig_core::widgets::choice_chip(ui, st.format == Format::Ir, "IRs", theme::CYAN)
            .on_hover_text("Impulse responses: cabinets and rooms")
            .clicked()
        {
            st.format = Format::Ir;
        }
        ui.add_space(4.0);
        if st.format == Format::Nam {
            ui.checkbox(&mut st.a2, "A2 only").on_hover_text("NAM A2 captures only. Off: the A1 and custom ones too.");
        }
        ui.label(RichText::new("·").color(theme::MUTED));
        let gears: &[Gear] = if st.format == Format::Nam { &Gear::NAM } else { &Gear::IR };
        for g in gears {
            let on = st.gears.contains(g);
            let tip = match g {
                Gear::FullRig => "Amp and cab together: sounds right without a cab IR",
                Gear::Amp => "Amp only: pair it with a cab IR",
                Gear::Pedal => "Drives, boosts and other pedals",
                Gear::Outboard => "Preamps, compressors and other studio gear",
                Gear::Cab => "Speaker cabinets",
                Gear::Space => "Rooms and spaces",
            };
            if openrig_core::widgets::choice_chip(ui, on, g.label(), theme::CYAN).on_hover_text(tip).clicked() {
                if on {
                    st.gears.retain(|x| x != g);
                } else {
                    st.gears.push(*g);
                }
            }
        }
        ui.label(RichText::new("·").color(theme::MUTED));
        egui::ComboBox::from_id_salt("t3k_sort").selected_text(st.sort.label()).width(128.0).show_ui(ui, |ui| {
            for s in Sort::ALL {
                ui.selectable_value(&mut st.sort, s, s.label());
            }
        });
        ui.label(RichText::new("·").color(theme::MUTED));
        if ui.add_enabled(idle, egui::Button::new("Browse on tone3000.com…")).on_hover_text("TONE3000's own picker in your browser, with sound samples").clicked() {
            out.push(Action::Request(Request::Pick(st.filter())));
        }
    });
    if st.format != before.format {
        st.gears.clear();
    }
    // New options apply to the results on screen at once (one request per change).
    let after = st.search();
    if after != before && idle {
        if let Some(Source::Search(shown)) = b.search.as_ref().map(|l| &l.source) {
            out.push(Action::Request(Request::Search(Search { query: shown.query.clone(), creator: shown.creator.clone(), ..after })));
        }
    }
    ui.add_space(4.0);
}

fn listing_title(l: &Listing) -> String {
    let words = match &l.source {
        Source::Search(s) => s.words(),
        Source::List(_) => "",
    };
    match &l.source {
        Source::Search(Search { creator: Some(c), .. }) if words.is_empty() => format!("By {} · {} found", c.name(), count(l.total)),
        Source::Search(Search { creator: Some(c), .. }) => format!("“{}” by {} · {} found", words, c.name(), count(l.total)),
        Source::Search(s) if words.is_empty() => format!("{} on TONE3000 · {}", if s.sort == Sort::BestMatch { "Trending" } else { s.sort.label() }, count(l.total)),
        Source::Search(_) => format!("“{words}” · {} found", count(l.total)),
        Source::List("favorited") => format!("Your favorites · {}", count(l.total)),
        Source::List(_) => format!("Your TONE3000 downloads · {}", count(l.total)),
    }
}

/// Up / Down in the results: open the tone above or below.
fn step_tone(b: &Browser, st: &mut BrowserUi) {
    let step = std::mem::take(&mut st.step);
    let Some(l) = b.listing(st.tab).filter(|_| step != 0) else { return };
    let Some(last) = l.tones.len().checked_sub(1) else { return };
    let cur = st.selected.and_then(|s| l.tones.iter().position(|t| t.id == s));
    let next = match cur {
        Some(i) => (i as i32 + step).clamp(0, last as i32) as usize,
        None if step > 0 => 0,
        None => last,
    };
    if Some(next) != cur {
        st.open_tone(b, l.tones[next].id);
        st.scroll_to_tone = true;
    }
}

fn results(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    let Some(l) = b.listing(st.tab) else {
        st.scroll_to_tone = false;
        empty_results(ui, b, st, out);
        return;
    };
    ui.horizontal(|ui| {
        let keys = st.pane == Pane::Results;
        ui.label(RichText::new(listing_title(l)).strong().color(if keys { theme::CYAN } else { theme::TEXT }))
            .on_hover_text("Up / Down: the tone above or below · Right: its files");
        if matches!(st.tab, Tab::Favorites | Tab::Downloads) {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(b.busy.is_none(), egui::Button::new("↻").small()).on_hover_text("Fetch again").clicked() {
                    out.push(Action::Request(Request::List(st.tab)));
                }
            });
        }
    });
    ui.add_space(4.0);
    if st.tab == Tab::Search {
        creators(ui, b, st, out);
    }
    if l.tones.is_empty() {
        let why = match (st.tab, b.search_creator()) {
            (Tab::Search, Some(c)) => format!("Nothing by {} with these filters.", c.name()),
            (Tab::Search, None) => "Nothing found. Fewer words, or fewer filters?".to_string(),
            _ => "Nothing here yet.".to_string(),
        };
        ui.label(RichText::new(why).color(theme::MUTED));
    }
    for tone in &l.tones {
        let here = b.local_of(tone.id);
        let held = here.iter().any(|f| target.holds(f));
        let selected = st.selected == Some(tone.id);
        let active_pane = st.pane == Pane::Results;
        let (rect, open) = tone_row(ui, tone, selected, active_pane, !here.is_empty(), held);
        if selected && st.scroll_to_tone {
            ui.scroll_to_rect(rect, None);
            st.scroll_to_tone = false;
        }
        if open {
            st.pane = Pane::Results;
            st.pending_enter_files = false;
            st.activate_focused_file = false;
            st.open_tone(b, tone.id);
        }
        ui.add_space(3.0);
    }
    st.scroll_to_tone = false;
    if l.has_more() {
        ui.add_space(4.0);
        let label = format!("Show more ({} of {})", l.tones.len(), count(l.total));
        if ui.add_enabled(b.busy.is_none(), egui::Button::new(label).min_size(egui::vec2(ui.available_width(), 28.0))).clicked() {
            out.push(Action::Request(Request::More(st.tab)));
        }
    }
}

/// The creators whose name has the words searched for in it: a click shows their tones.
fn creators(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, out: &mut Vec<Action>) {
    let shown = b.search_creator().map(|c| &c.username);
    let mut others = b.creators.iter().filter(|c| Some(&c.user.username) != shown).take(5).peekable();
    if others.peek().is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new("Creators:").color(theme::MUTED));
        for Creator { user: c, tones_count } in others {
            let label = match tones_count {
                Some(n) => format!("{} · {}", c.name(), count(*n)),
                None => c.name().to_string(),
            };
            if ui.add_enabled(b.busy.is_none(), egui::Button::new(label)).on_hover_text(format!("Everything {} shares", c.name())).clicked() {
                out.push(Action::Request(Request::Search(st.search_by(c))));
            }
        }
    });
    ui.add_space(4.0);
}

fn empty_results(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, out: &mut Vec<Action>) {
    let idle = b.busy.is_none();
    ui.add_space(6.0);
    match st.tab {
        Tab::Search => {
            ui.label(RichText::new("Type an amp, a pedal, a cab or a creator, then Enter.").color(theme::MUTED));
            ui.label(RichText::new("Shift+Enter loads the best match straight away.").color(theme::MUTED));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(idle, egui::Button::new("What's trending")).clicked() {
                    out.push(Action::Request(Request::Search(Search { query: String::new(), sort: Sort::Trending, ..st.search() })));
                }
                if ui.add_enabled(idle, egui::Button::new("Most downloaded")).clicked() {
                    out.push(Action::Request(Request::Search(Search { query: String::new(), sort: Sort::MostDownloaded, ..st.search() })));
                }
            });
        }
        _ if b.busy.is_some() => {}
        tab => {
            if ui.add_enabled(idle, egui::Button::new("Fetch the list")).clicked() {
                out.push(Action::Request(Request::List(tab)));
            }
        }
    }
}

/// One result: a card that opens the tone (title, gear, creator, licence, popularity, whether
/// it's on this computer, and "Loaded" when the bar's slot plays one of its files). Returns its
/// rect and whether it was clicked.
fn tone_row(ui: &mut egui::Ui, tone: &Tone, selected: bool, active_pane: bool, here: bool, held: bool) -> (egui::Rect, bool) {
    let h = if here { 62.0 } else { 46.0 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(120.0), h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let fill = if selected && active_pane {
            theme::CARD_HOVER
        } else if selected || resp.hovered() {
            theme::CARD
        } else {
            theme::PANEL
        };
        let stroke = if selected && active_pane {
            Stroke::new(2.0_f32, theme::CYAN)
        } else if selected {
            Stroke::new(1.5_f32, theme::CYAN.gamma_multiply(0.35))
        } else if held {
            Stroke::new(1.5_f32, theme::OK)
        } else {
            Stroke::new(1.0_f32, theme::LINE)
        };
        ui.painter().rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
        let inner = rect.shrink2(egui::vec2(10.0, 7.0));
        let chip_w = tone_gear(tone).map_or(0.0, |(label, color)| chip(ui, egui::pos2(inner.right(), inner.top()), label, color));
        let title = galley(ui, &tone.title, 13.5, theme::TEXT, inner.width() - chip_w - 8.0);
        ui.painter().galley(inner.left_top(), title, theme::TEXT);
        let stats = popularity(tone);
        let stats_g = galley(ui, &stats, 11.5, theme::MUTED, 140.0);
        let stats_w = stats_g.size().x;
        ui.painter().galley(egui::pos2(inner.right() - stats_w, inner.top() + 20.0), stats_g, theme::MUTED);
        let by = byline(tone);
        let by_g = galley(ui, &by, 11.5, theme::MUTED, inner.width() - stats_w - 10.0);
        ui.painter().galley(egui::pos2(inner.left(), inner.top() + 20.0), by_g, theme::MUTED);
        if here {
            let g = galley(ui, "✓ On this device", 11.0, theme::OK, inner.width());
            let w = g.size().x;
            ui.painter().galley(egui::pos2(inner.left(), inner.top() + 36.0), g, theme::OK);
            if held {
                chip(ui, egui::pos2(inner.left() + w + 8.0 + 46.0, inner.top() + 35.0), "Loaded", theme::OK);
            }
        }
    }
    (rect, resp.clicked())
}

/// The right pane: the open tone, its credits and its files, each with Load.
fn tone_pane(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    let shown = b.opened.as_ref().filter(|(t, _)| st.selected.is_none_or(|s| s == t.id));
    let Some((tone, models)) = shown else {
        if st.pane == Pane::Files {
            st.step = 0;
            st.activate_focused_file = false;
        }
        if st.selected.is_none() || (b.busy.is_none() && st.want_open.is_none()) {
            st.pending_enter_files = false;
        }
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            if st.selected.is_some() && (b.busy.is_some() || st.want_open.is_some()) {
                ui.spinner();
                ui.label(RichText::new("Opening the tone…").color(theme::MUTED));
            } else {
                ui.label(RichText::new("Pick a tone to see its files.").color(theme::MUTED));
                ui.label(RichText::new(format!("Load puts a file straight into {}.", target.place_label(st.into, kind_of_search(st)))).size(11.5).color(theme::MUTED));
            }
        });
        return;
    };
    ui.label(RichText::new(&tone.title).size(17.0).strong());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if !tone.creator().is_empty() {
            match tone.user.as_ref().and_then(|u| u.url.clone()) {
                Some(url) => ui.hyperlink_to(format!("by {}", tone.creator()), url),
                None => ui.label(format!("by {}", tone.creator())),
            };
        }
        if let Some(l) = &tone.license {
            ui.label(RichText::new(format!("· licence {l}")).color(theme::MUTED));
        }
        if let Some((g, _)) = tone_gear(tone) {
            ui.label(RichText::new(format!("· {g}")).color(theme::MUTED));
        }
        let pop = popularity(tone);
        if !pop.is_empty() {
            ui.label(RichText::new(format!("· {pop}")).color(theme::MUTED));
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to("Open on TONE3000 ↗", tone.page()).on_hover_text("Its page: sound samples, comments, all its files");
        // Not while the list beside it is theirs already.
        let listed = b.search_creator().filter(|_| st.tab == Tab::Search).map(|c| c.username.as_str());
        if let Some(c) = tone.user.as_ref().filter(|c| !c.username.is_empty() && Some(c.username.as_str()) != listed) {
            ui.label(RichText::new("·").color(theme::MUTED));
            if ui.add_enabled(b.busy.is_none(), egui::Button::new("More by this creator")).on_hover_text(format!("Everything {} shares, here", c.name())).clicked() {
                out.push(Action::Request(Request::Search(st.search_by(c))));
            }
        }
    });
    if let Some(d) = tone.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        ui.add_space(4.0);
        let whole = st.read_more == Some(tone.id);
        let start = beginning(d);
        let text = start.as_deref().filter(|_| !whole).unwrap_or(d);
        ui.label(RichText::new(text).size(12.0).color(theme::MUTED));
        if start.is_some() && ui.button(if whole { "Read less" } else { "Read more" }).clicked() {
            st.read_more = (!whole).then_some(tone.id);
        }
    }
    ui.add_space(8.0);
    let format = tone_format(tone, models, st.format);
    let suggested = pick::best(tone, models, format, st.a2 && format == Format::Nam).map(|m| m.id);
    let mut files: Vec<&Model> = models.iter().collect();
    files.sort_by_key(|m| pick_order(tone, models, format, st.a2, m));
    let usable: Vec<&Model> = files.iter().copied().filter(|m| file_state(b, st, tone, m).1.is_none()).collect();
    if st.selected_file.is_some_and(|id| !usable.iter().any(|m| m.id == id)) {
        st.selected_file = None;
    }
    let pane_before = st.pane;
    if st.pending_enter_files {
        st.pending_enter_files = false;
        if usable.is_empty() {
            st.pane = Pane::Results;
            st.step = 0;
        } else {
            st.pane = Pane::Files;
            if st.step == 0 {
                let loading = st.loading.as_ref().map(|(p, _)| p.as_path());
                let cur = st
                    .selected_file
                    .and_then(|id| usable.iter().position(|m| m.id == id))
                    .or_else(|| usable.iter().position(|m| b.local_model(m.id).is_some_and(|l| Some(l.path.as_path()) == loading)))
                    .or_else(|| usable.iter().position(|m| b.local_model(m.id).is_some_and(|l| target.holds(l))));
                let idx = cur.unwrap_or(0);
                let chosen = usable[idx];
                st.selected_file = Some(chosen.id);
                st.scroll_to_file = true;
                if cur.is_none() && b.busy.is_none() {
                    activate_file(b, st, chosen, out);
                }
            }
        }
    }
    if st.pane == Pane::Files {
        if st.step != 0 {
            step_file(b, st, target, tone, &files, out);
        } else if st.selected_file.is_none() {
            let loading = st.loading.as_ref().map(|(p, _)| p.as_path());
            st.selected_file = usable
                .iter()
                .find(|m| b.local_model(m.id).is_some_and(|l| Some(l.path.as_path()) == loading))
                .or_else(|| usable.iter().find(|m| b.local_model(m.id).is_some_and(|l| target.holds(l))))
                .or_else(|| usable.first())
                .map(|m| m.id);
        }
        if std::mem::take(&mut st.activate_focused_file) {
            if let Some(m) = st.selected_file.and_then(|id| usable.iter().copied().find(|m| m.id == id)) {
                activate_file(b, st, m, out);
            }
        }
    } else {
        st.activate_focused_file = false;
    }
    ui.horizontal(|ui| {
        let keys = st.pane == Pane::Files;
        ui.label(RichText::new(format!("Files · {}", files.len())).strong().color(if keys { theme::CYAN } else { theme::TEXT }))
            .on_hover_text("Up / Down: load the file above or below · Left: back to results");
        ui.label(RichText::new(format!("Click one to load it into {}", target.place_label(st.into, kind_for(format)))).size(11.5).color(theme::MUTED));
    });
    ui.add_space(2.0);
    if files.is_empty() {
        ui.label(RichText::new("This tone has no files this app can use.").color(theme::MUTED));
    }
    for m in files {
        file_row(ui, b, st, target, tone, m, suggested == Some(m.id), out);
    }
    st.scroll_to_file = false;
    if st.pane != pane_before {
        ui.ctx().request_repaint();
    }
}

/// The first words of a description that would push the files far down; `None` if it's short enough
/// to show whole.
fn beginning(description: &str) -> Option<String> {
    const SHOWN: usize = 600;
    // Not worth a click for a line or two.
    const SPARE: usize = 150;
    description.char_indices().nth(SHOWN + SPARE)?;
    let (end, _) = description.char_indices().nth(SHOWN)?;
    let cut = &description[..end];
    let cut = cut.rfind(char::is_whitespace).map_or(cut, |at| &cut[..at]);
    Some(format!("{}…", cut.trim_end()))
}

/// The order files are listed in: the ones this app loads first (as the picker sorts them),
/// then the rest by name.
fn pick_order(tone: &Tone, models: &[Model], format: Format, a2: bool, m: &Model) -> (usize, String) {
    let usable = pick::usable(tone, models, format, a2 && format == Format::Nam);
    match usable.iter().position(|u| u.id == m.id) {
        Some(i) => (i, String::new()),
        None => (usize::MAX, m.name.to_lowercase()),
    }
}

/// A file's kind, and whether this app loads it: with "A2 only" on, a capture must be A2; a
/// file already here must pass the app's check.
fn file_state(b: &Browser, st: &BrowserUi, tone: &Tone, m: &Model) -> (FileKind, Option<String>) {
    let kind = if pod_tone3000::api::is_ir(tone, m) { FileKind::Ir } else { FileKind::Nam };
    let why = if kind == FileKind::Nam && st.a2 && !pick::is_a2(m) {
        Some("Not an A2 capture (untick A2 only to load it anyway)".to_string())
    } else {
        b.local_model(m.id).and_then(|l| l.unplayable.clone())
    };
    (kind, why)
}

/// Loads a file of the open tone: at once when it's here, else downloads it first.
fn activate_file(b: &Browser, st: &mut BrowserUi, m: &Model, out: &mut Vec<Action>) {
    st.pane = Pane::Files;
    st.selected_file = Some(m.id);
    match b.local_model(m.id) {
        Some(l) => load_local(l, st, out),
        None if b.busy.is_none() => out.push(Action::Request(Request::Download { model: Box::new(m.clone()), into: st.into })),
        None => {}
    }
}

/// Up / Down in the files: load the one above or below (downloading it if need be); not while
/// a download runs.
fn step_file(b: &Browser, st: &mut BrowserUi, target: &TargetSpec, tone: &Tone, files: &[&Model], out: &mut Vec<Action>) {
    let step = std::mem::take(&mut st.step);
    if step == 0 || b.busy.is_some() {
        return;
    }
    let usable: Vec<&Model> = files.iter().copied().filter(|m| file_state(b, st, tone, m).1.is_none()).collect();
    let Some(last) = usable.len().checked_sub(1) else { return };
    let loading = st.loading.as_ref().map(|(p, _)| p.as_path());
    let at = |m: &Model| b.local_model(m.id).is_some_and(|l| Some(l.path.as_path()) == loading);
    let held = |m: &Model| b.local_model(m.id).is_some_and(|l| target.holds(l));
    let cur = st
        .selected_file
        .and_then(|id| usable.iter().position(|m| m.id == id))
        .or_else(|| usable.iter().position(|m| at(m)))
        .or_else(|| usable.iter().position(|m| held(m)));
    let next = match cur {
        Some(i) => (i as i32 + step).clamp(0, last as i32) as usize,
        None if step > 0 => 0,
        None => last,
    };
    if Some(next) != cur {
        activate_file(b, st, usable[next], out);
        st.scroll_to_file = true;
    }
}

/// One file of the open tone: click to load it (downloading it first if it isn't here). The
/// focused row in the Files pane has a cyan border; the one the bar's slot holds has a green
/// border; one downloading or on its way to the device spins.
#[allow(clippy::too_many_arguments)]
fn file_row(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, tone: &Tone, m: &Model, suggested: bool, out: &mut Vec<Action>) {
    let local = b.local_model(m.id);
    let (kind, why) = file_state(b, st, tone, m);
    let usable = why.is_none();
    let holds = local.is_some_and(|l| target.holds(l));
    let focused = st.pane == Pane::Files && st.selected_file == Some(m.id);
    let busy_here = b.downloading == Some(m.id) || local.is_some_and(|l| st.loading.as_ref().is_some_and(|(p, _)| *p == l.path));
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 44.0), if usable { Sense::click() } else { Sense::hover() });
    if focused && st.scroll_to_file {
        ui.scroll_to_rect(rect, None);
        st.scroll_to_file = false;
    }
    if ui.is_rect_visible(rect) {
        let fill = if focused || (resp.hovered() && usable) { theme::CARD_HOVER } else { theme::PANEL };
        let stroke = if focused || busy_here {
            Stroke::new(2.0_f32, theme::CYAN)
        } else if holds {
            Stroke::new(1.5_f32, theme::OK)
        } else {
            Stroke::new(1.0_f32, theme::LINE)
        };
        ui.painter().rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
        let inner = rect.shrink2(egui::vec2(10.0, 6.0));
        let mut right = inner.right();
        if suggested {
            right -= chip(ui, egui::pos2(right, inner.top()), "Suggested", theme::OK) + 6.0;
        }
        if busy_here {
            let r = egui::Rect::from_center_size(egui::pos2(right - 8.0, inner.top() + 9.0), egui::vec2(16.0, 16.0));
            egui::Spinner::new().size(15.0).color(theme::CYAN).paint_at(ui, r);
            right -= 22.0;
        } else if holds {
            right -= chip(ui, egui::pos2(right, inner.top()), "Loaded", theme::OK) + 6.0;
        }
        let name_c = if usable { theme::TEXT } else { theme::MUTED };
        let name = galley(ui, &m.name, 13.0, name_c, right - inner.left() - 4.0);
        ui.painter().galley(inner.left_top(), name, name_c);
        let mut detail = m.detail();
        if kind == FileKind::Ir {
            detail = if detail.is_empty() { "IR".into() } else { format!("IR · {detail}") };
        }
        if b.downloading == Some(m.id) {
            detail = if detail.is_empty() { "Downloading…".into() } else { format!("{detail} · Downloading…") };
        } else if local.is_some() {
            detail = if detail.is_empty() { "✓ on this device".into() } else { format!("{detail} · ✓ on this device") };
        }
        let (line, c) = match &why {
            Some(w) => (format!("{detail} · {w}"), theme::WARN),
            None if b.downloading == Some(m.id) => (detail, theme::CYAN),
            None if local.is_some() => (detail, theme::OK),
            None => (detail, theme::MUTED),
        };
        let d = galley(ui, &line, 11.5, c, inner.width());
        ui.painter().galley(egui::pos2(inner.left(), inner.top() + 18.0), d, c);
    }
    let place = target.place_label(st.into, kind);
    let tip = match (&why, local) {
        (Some(w), _) => w.clone(),
        (None, Some(_)) if holds => format!("In {place} now · click to load it again · Up / Down: the next file"),
        (None, Some(_)) => format!("Click to load it into {place} · Up / Down: the next file"),
        (None, None) => format!("Click to download it (once) and load it into {place}"),
    };
    let tip = if suggested && usable { format!("The suggested file: the middle of a gain ladder, a good first try. {tip}") } else { tip };
    if resp.on_hover_cursor(if usable { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default }).on_hover_text(tip).clicked() {
        activate_file(b, st, m, out);
    }
    ui.add_space(3.0);
}

/// "On this computer": starred files first, then the rest, by title. Click a row to load it,
/// Up / Down for the one above or below; the file the bar's slot holds has a green border, one
/// on its way to the device spins. The star and the bin sit at the row's ends.
fn local_list(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let w = ui.available_width().min(360.0);
        TextField::singleline(&mut st.local_filter).title("Filter").hint("Filter by name or creator").with(move |te| te.desired_width(w).id_salt("t3k_local_filter")).show(ui);
    });
    ui.add_space(4.0);
    if !b.scanned {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Looking…").color(theme::MUTED));
        });
        return;
    }
    if b.local.is_empty() {
        ui.label(RichText::new("Nothing downloaded yet: files you load from TONE3000 are kept here, to load again without downloading.").color(theme::MUTED));
        return;
    }
    let files = local_order(b, &st.local_filter);
    if files.is_empty() {
        ui.label(RichText::new("No file matches.").color(theme::MUTED));
    }
    let step = std::mem::take(&mut st.step);
    if step != 0 {
        if let Some(next) = step_from(&files, st.loading.as_ref().map(|(p, _)| p.as_path()), target, step) {
            load_local(next, st, out);
            st.scroll_to_loading = true;
        }
    }
    let starred = files.iter().take_while(|l| b.is_starred(&l.path)).count();
    egui::ScrollArea::vertical().id_salt("t3k_local_scroll").auto_shrink(false).show(ui, |ui| {
        for (i, l) in files.iter().enumerate() {
            if starred > 0 && (i == 0 || i == starred) {
                let title = if i == 0 { "Locally Starred" } else { "All files" };
                ui.add_space(if i == 0 { 0.0 } else { 6.0 });
                ui.label(RichText::new(title).size(11.0).strong().color(theme::MUTED));
            }
            local_row(ui, b, st, target, l, out);
        }
    });
}

/// The files "On this computer" lists, in order: those matching `filter`, starred first, each
/// part by title.
fn local_order<'b>(b: &'b Browser, filter: &str) -> Vec<&'b Local> {
    let needle = filter.trim().to_lowercase();
    let mut files: Vec<&Local> = b
        .local
        .iter()
        .filter(|l| needle.is_empty() || l.name().to_lowercase().contains(&needle) || l.credit.title.to_lowercase().contains(&needle) || l.credit.creator.to_lowercase().contains(&needle))
        .collect();
    files.sort_by_key(|l| !b.is_starred(&l.path)); // stable: titles stay in order
    files
}

/// Up / Down: the playable file `step` rows from the one loading (else the one the bar's slot
/// holds; else the first or last). `None` at either end.
fn step_from<'a>(files: &[&'a Local], loading: Option<&Path>, target: &TargetSpec, step: i32) -> Option<&'a Local> {
    let playable: Vec<&Local> = files.iter().copied().filter(|l| l.unplayable.is_none()).collect();
    let last = playable.len().checked_sub(1)? as i32;
    let cur = loading.and_then(|p| playable.iter().position(|l| l.path == p)).or_else(|| playable.iter().position(|l| target.holds(l)));
    let next = match cur {
        Some(i) => (i as i32 + step).clamp(0, last) as usize,
        None if step > 0 => 0,
        None => last as usize,
    };
    (Some(next) != cur).then(|| playable[next])
}

fn load_local(l: &Local, st: &mut BrowserUi, out: &mut Vec<Action>) {
    st.loading = Some((l.path.clone(), now()));
    out.push(Action::Load(Loaded::from_local(l, st.into)));
}

fn local_row(ui: &mut egui::Ui, b: &Browser, st: &mut BrowserUi, target: &TargetSpec, l: &Local, out: &mut Vec<Action>) {
    let h = 44.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(200.0), h), Sense::hover());
    let star_r = egui::Rect::from_min_size(rect.min, egui::vec2(34.0, h));
    let bin_r = egui::Rect::from_min_size(egui::pos2(rect.right() - 38.0, rect.top()), egui::vec2(38.0, h));
    let body_r = egui::Rect::from_min_max(egui::pos2(star_r.right(), rect.top()), egui::pos2(bin_r.left(), rect.bottom()));
    let playable = l.unplayable.is_none();
    let id = egui::Id::new(("t3k_local", &l.path));
    let body = ui.interact(body_r, id.with("row"), if playable { Sense::click() } else { Sense::hover() });
    let star = playable.then(|| ui.interact(star_r, id.with("star"), Sense::click()));
    let bin = ui.interact(bin_r, id.with("bin"), Sense::click());
    let starred = b.is_starred(&l.path);
    let holds = target.holds(l);
    let loading = st.loading.as_ref().is_some_and(|(p, _)| *p == l.path);
    let confirming = st.confirm_remove.as_deref() == Some(l.path.as_path());
    if st.scroll_to_loading && loading {
        ui.scroll_to_rect(rect, None);
        st.scroll_to_loading = false;
    }

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if body.hovered() && playable { theme::CARD_HOVER } else { theme::PANEL };
        let stroke = if loading {
            Stroke::new(2.0_f32, theme::CYAN)
        } else if holds {
            Stroke::new(2.0_f32, theme::OK)
        } else {
            Stroke::new(1.0_f32, theme::LINE)
        };
        p.rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
        if let Some(s) = &star {
            let c = if starred { theme::WARN } else if s.hovered() { theme::TEXT } else { theme::MUTED.gamma_multiply(0.7) };
            paint_star(p, star_r.center(), 7.5, starred, c);
        }
        let bin_c = if confirming { Color32::WHITE } else if bin.hovered() { theme::ERR } else { theme::MUTED.gamma_multiply(0.7) };
        if confirming {
            p.rect_filled(bin_r.shrink(5.0), 6.0, theme::ERR);
        }
        paint_bin(p, bin_r.center(), bin_c);

        let inner = body_r.shrink2(egui::vec2(4.0, 6.0));
        let mut right = inner.right();
        let tag = if l.kind == FileKind::Ir { ("IR", theme::MUTED) } else { ("NAM", theme::CYAN) };
        right -= chip(ui, egui::pos2(right, inner.top()), tag.0, tag.1) + 6.0;
        if loading {
            let r = egui::Rect::from_center_size(egui::pos2(right - 8.0, inner.top() + 9.0), egui::vec2(16.0, 16.0));
            egui::Spinner::new().size(15.0).color(theme::CYAN).paint_at(ui, r);
            right -= 22.0;
        } else if holds {
            right -= chip(ui, egui::pos2(right, inner.top()), "Loaded", theme::OK) + 6.0;
        }
        let name_c = if playable { theme::TEXT } else { theme::MUTED };
        let name = galley(ui, &l.name(), 13.0, name_c, right - inner.left() - 4.0);
        ui.painter().galley(inner.left_top(), name, name_c);
        let (line, c) = match &l.unplayable {
            Some(why) => (format!("{why} · {}", crate::credit_line(&l.credit)), theme::WARN),
            None => (crate::credit_line(&l.credit), theme::MUTED),
        };
        let credit = galley(ui, &line, 11.5, c, inner.width());
        ui.painter().galley(egui::pos2(inner.left(), inner.top() + 18.0), credit, c);
    }

    let place = target.place_label(st.into, l.kind);
    let body = match &l.unplayable {
        Some(why) => body.on_hover_text(why.as_str()),
        None if holds => body.on_hover_text(format!("In {place} now · click to load it again · Up / Down: the next file")),
        None => body.on_hover_text(format!("Click to load into {place} · Up / Down: the next file")),
    };
    if body.clicked() {
        load_local(l, st, out);
    }
    let (remove_label, remove_tip) = remove_words();
    let mut remove = false;
    body.context_menu(|ui| {
        if playable && ui.button(if starred { "Unstar" } else { "Star" }).clicked() {
            out.push(Action::Request(Request::Star(l.path.clone())));
            ui.close_menu();
        }
        if ui.button(remove_label).on_hover_text(remove_tip).clicked() {
            remove = true;
            ui.close_menu();
        }
    });
    if let Some(s) = star {
        let tip = if starred { "Locally Starred: listed first, and in the app's model menus. Click to unstar" } else { "Star locally: starred files are listed first, and in the app's model menus" };
        if s.on_hover_text(tip).clicked() {
            out.push(Action::Request(Request::Star(l.path.clone())));
        }
    }
    let bin_tip = if confirming { "Tap again to delete it" } else { remove_tip };
    if bin.on_hover_text(bin_tip).clicked() {
        if cfg!(target_os = "android") && !confirming {
            st.confirm_remove = Some(l.path.clone());
        } else {
            remove = true;
        }
    }
    if remove {
        st.confirm_remove = None;
        if loading {
            st.loading = None;
        }
        out.push(Action::Request(Request::Remove(l.path.clone())));
    }
}

/// The bin's menu entry and hover text, in the words of each system.
fn remove_words() -> (&'static str, &'static str) {
    if cfg!(target_os = "android") {
        ("Delete from this device", "Delete it from this device (TONE3000 still has it)")
    } else if cfg!(windows) {
        ("Remove from this device", "Remove it from this device: it goes to the Recycle Bin")
    } else {
        ("Remove from this device", "Remove it from this device: it goes to the Trash")
    }
}

/// A five-pointed star, outlined or filled.
fn paint_star(p: &egui::Painter, c: egui::Pos2, r: f32, filled: bool, color: Color32) {
    let pts: Vec<egui::Pos2> = (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let rr = if i % 2 == 0 { r } else { r * 0.42 };
            c + egui::vec2(a.cos(), a.sin()) * rr
        })
        .collect();
    if filled {
        let inner: Vec<egui::Pos2> = pts.iter().skip(1).step_by(2).copied().collect();
        p.add(egui::Shape::convex_polygon(inner, color, Stroke::NONE));
        for i in (0..10).step_by(2) {
            p.add(egui::Shape::convex_polygon(vec![pts[(i + 9) % 10], pts[i], pts[i + 1]], color, Stroke::NONE));
        }
    }
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.3_f32, color)));
}

/// A small bin: lid, handle, body with two ribs.
fn paint_bin(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let s = Stroke::new(1.3_f32, color);
    let at = |x: f32, y: f32| c + egui::vec2(x, y);
    p.line_segment([at(-6.0, -4.5), at(6.0, -4.5)], s);
    p.add(egui::Shape::line(vec![at(-2.0, -4.5), at(-2.0, -6.5), at(2.0, -6.5), at(2.0, -4.5)], s));
    p.add(egui::Shape::closed_line(vec![at(-4.5, -3.0), at(-3.5, 6.5), at(3.5, 6.5), at(4.5, -3.0)], s));
    p.line_segment([at(-1.3, -1.0), at(-1.0, 4.5)], s);
    p.line_segment([at(1.3, -1.0), at(1.0, 4.5)], s);
}

/// "Loads into [03 · Clean ▾] ‹ › [NAM 1 | NAM 2] ☐ then the next slot", and the last load.
fn target_bar(ui: &mut egui::Ui, st: &mut BrowserUi, target: &TargetSpec, out: &mut Vec<Action>) {
    if let Some(t) = &st.last_loaded {
        ui.label(RichText::new(format!("✓ {t}")).size(12.0).strong().color(theme::OK));
    }
    ui.horizontal_wrapped(|ui| {
        // Centred in a box as tall as the combo box, so it sits level with it.
        let h = ui.spacing().interact_size.y.max(26.0);
        ui.set_row_height(h);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let w = ui.fonts(|f| f.layout_no_wrap("Loads into".into(), font, theme::OK).size().x) + 2.0;
        ui.add_sized(egui::vec2(w, h), egui::Label::new(RichText::new("Loads into").strong().color(theme::OK)));
        let n = target.slots.len();
        if n > 0 {
            let mut slot = st.into.slot.min(n - 1);
            egui::ComboBox::from_id_salt("t3k_slot").selected_text(target.slot_label(slot)).width(150.0).show_ui(ui, |ui| {
                for s in 0..n {
                    if ui.selectable_value(&mut slot, s, target.slot_label(s)).clicked() {
                        out.push(Action::SelectSlot(s));
                    }
                }
            });
            let step = egui::vec2(26.0, 0.0);
            if ui.add_enabled(slot > 0, egui::Button::new("‹").min_size(step)).on_hover_text("Previous slot").clicked() {
                slot -= 1;
                out.push(Action::SelectSlot(slot));
            }
            if ui.add_enabled(slot + 1 < n, egui::Button::new("›").min_size(step)).on_hover_text("Next slot").clicked() {
                slot += 1;
                out.push(Action::SelectSlot(slot));
            }
            st.into.slot = slot;
        }
        if target.units.len() > 1 {
            let kind = kind_of_search(st);
            for (i, u) in target.units.iter().enumerate() {
                let label = if kind == FileKind::Ir { u[1] } else { u[0] };
                if openrig_core::widgets::choice_chip(ui, st.into.unit == i as u8, label, theme::CYAN)
                    .on_hover_text(format!("A capture goes into {}, an IR into {}", u[0], u[1]))
                    .clicked()
                {
                    st.into.unit = i as u8;
                }
            }
        }
        if n > 1 {
            ui.checkbox(&mut st.advance, "then the next slot").on_hover_text("After each load, move on to the next slot: fill a setlist without closing this window");
        }
    });
}

/// First run: the app needs a TONE3000 publishable key (until builds carry one).
fn key_setup(ui: &mut egui::Ui, st: &mut BrowserUi, out: &mut Vec<Action>) {
    ui.label(RichText::new("Connect this app to TONE3000").strong());
    ui.label("This build has no TONE3000 app key yet. Once, on tone3000.com:");
    ui.label("1. Sign in (or create a free account: your email, then the code they send).");
    ui.label("2. Settings → API Keys → create a key, and copy the publishable one (t3k_pub_…).");
    ui.hyperlink_to("Open TONE3000 settings", "https://www.tone3000.com/settings");
    ui.horizontal_wrapped(|ui| {
        let w = (ui.available_width() - 80.0).clamp(120.0, 300.0);
        TextField::singleline(&mut st.key).title("TONE3000 publishable key").hint("t3k_pub_…").with(move |te| te.desired_width(w)).show(ui);
        if ui.button("Save").clicked() {
            out.push(Action::Request(Request::SetKey(std::mem::take(&mut st.key))));
        }
    });
    ui.label(RichText::new("Never paste the secret key (t3k_cs_…) into any app.").size(11.0).color(theme::MUTED));
}

/// While TONE3000's page is open in the browser: what to do there, step by step.
fn waiting(ui: &mut egui::Ui, url: &str, picking: bool, target: &TargetSpec, out: &mut Vec<Action>) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("TONE3000 is open in your browser").strong());
        });
        ui.add_space(4.0);
        if picking {
            ui.label("1. Sign in, or create an account: your email, then the code they send.");
            ui.label("2. Find a tone. Its Sample player lets you hear it.");
            ui.label("3. Click its picture or title to open its page.");
            ui.label(RichText::new(format!("4. Click Download Tone: it comes back here, ready to load into your {}.", target.device)).strong());
        } else {
            ui.label("Sign in there, or create a free account: your email, then the code they send.");
            ui.label(RichText::new("Then allow this app: it comes back here by itself, signed in.").strong());
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.hyperlink_to("Open the page again", url).on_hover_text("If the tab was closed or didn't open");
            if ui.small_button("Cancel").clicked() {
                out.push(Action::Request(Request::Cancel));
            }
        });
    });
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::default().fill(theme::CARD).corner_radius(8.0).inner_margin(12.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
}

fn kind_for(format: Format) -> FileKind {
    if format == Format::Ir {
        FileKind::Ir
    } else {
        FileKind::Nam
    }
}

fn kind_of_search(st: &BrowserUi) -> FileKind {
    kind_for(st.format)
}

/// The kind of files a tone is about: its own format, else what the window looks for.
fn tone_format(tone: &Tone, models: &[Model], fallback: Format) -> Format {
    match tone.format.as_deref() {
        Some("ir") => Format::Ir,
        Some("nam") => Format::Nam,
        _ if !models.is_empty() && models.iter().all(|m| pod_tone3000::api::is_ir(tone, m)) => Format::Ir,
        _ => fallback,
    }
}

/// The tone's gear as a tag, with its colour.
fn tone_gear(tone: &Tone) -> Option<(&str, Color32)> {
    let raw = tone.gear.as_deref()?.trim();
    match Gear::from_param(raw) {
        Some(g @ Gear::FullRig) => Some((g.label(), theme::CYAN)),
        Some(g @ (Gear::Amp | Gear::Outboard)) => Some((g.label(), theme::WARN)),
        Some(g @ Gear::Pedal) => Some((g.label(), theme::OK)),
        Some(g) => Some((g.label(), theme::MUTED)),
        None if raw.is_empty() => None,
        None => Some((raw, theme::MUTED)),
    }
}

fn byline(tone: &Tone) -> String {
    let mut s = String::new();
    if !tone.creator().is_empty() {
        s.push_str(&format!("by {}", tone.creator()));
    }
    if let Some(l) = tone.license.as_deref().filter(|l| !l.is_empty()) {
        if !s.is_empty() {
            s.push_str(" · ");
        }
        s.push_str(l);
    }
    s
}

fn popularity(tone: &Tone) -> String {
    let mut parts = Vec::new();
    if let Some(d) = tone.downloads_count {
        parts.push(format!("↓ {}", count(d)));
    }
    if let Some(f) = tone.favorites_count {
        parts.push(format!("♥ {}", count(f)));
    }
    parts.join("   ")
}

/// 815, 3.4k, 34k, 1.2M.
pub fn count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1_000.0).replace(".0k", "k"),
        10_000..=999_999 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

/// One line of text cut to `max_w` with "…".
fn galley(ui: &egui::Ui, text: &str, size: f32, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_string(), TextFormat { font_id: FontId::proportional(size), color, ..Default::default() });
    job.wrap = TextWrapping::truncate_at_width(max_w.max(10.0));
    ui.painter().layout_job(job)
}

/// A small tag, right-aligned at `right_top`; returns its width.
fn chip(ui: &egui::Ui, right_top: egui::Pos2, text: &str, color: Color32) -> f32 {
    let g = galley(ui, text, 10.5, color, 160.0);
    let size = g.size() + egui::vec2(12.0, 4.0);
    let r = egui::Rect::from_min_size(egui::pos2(right_top.x - size.x, right_top.y), size);
    ui.painter().rect(r, 8.0, color.gamma_multiply(0.12), Stroke::new(1.0_f32, color.gamma_multiply(0.6)), StrokeKind::Inside);
    ui.painter().galley(r.min + egui::vec2(6.0, 2.0), g, color);
    size.x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Dirs;
    use pod_tone3000::{AppInfo, Provenance};
    use std::path::PathBuf;

    const UNITS: &[[&str; 2]] = &[["NAM 1", "Cab 1"], ["NAM 2", "Cab 2"]];

    fn browser(name: &str) -> (Browser, PathBuf) {
        let data = std::env::temp_dir().join(format!("openrig-t3k-win-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let mut b = Browser::new(egui::Context::default(), AppInfo::new("OpenRig", "OpenRig/test", "test"), Dirs { data: data.clone() }, None);
        b.key = Some("t3k_pub_test".into());
        b.signed_in = true;
        b.replace_local(vec![Local {
            path: PathBuf::from("t/plexi.nam"),
            kind: FileKind::Nam,
            credit: Provenance { tone_id: 42, model_id: 420, title: "Plexi".into(), creator: "c".into(), license: None, url: "u".into() },
            modified: std::time::SystemTime::now(),
            unplayable: None,
        }]);
        b.search = Some(Listing {
            source: Source::Search(Search { query: "plexi".into(), ..Search::default() }),
            tones: vec![Tone { id: 42, title: "Plexi".into(), ..Tone::default() }, Tone { id: 43, title: "Twin".into(), ..Tone::default() }],
            page: 1,
            total: 2,
            total_pages: 1,
        });
        (b, data)
    }

    fn frame(ctx: &egui::Context, size: egui::Vec2, b: &Browser, st: &mut BrowserUi, slots: &[String], click: Option<egui::Pos2>) -> Vec<Action> {
        let target = TargetSpec { device: "Test Rig", slots, units: UNITS, note: None, loaded: [None, None], sending: false };
        let mut out = Vec::new();
        // A click as a person makes it: move there, press, release (one frame each).
        let steps: Vec<Vec<egui::Event>> = match click {
            None => vec![vec![]],
            Some(p) => vec![
                vec![egui::Event::PointerMoved(p)],
                vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
                vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            ],
        };
        for events in steps {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), events, ..Default::default() };
            let _ = ctx.run(raw, |ctx| show(ctx, b, st, &target, &mut out));
        }
        out
    }

    #[test]
    fn the_bar_says_where_a_file_goes_and_steps_to_the_next_slot_after_a_load() {
        let slots: Vec<String> = ["Clean", "", "Lead"].iter().map(|s| s.to_string()).collect();
        let target = TargetSpec { device: "Test Rig", slots: &slots, units: UNITS, note: None, loaded: [None, None], sending: false };
        assert_eq!(target.place_label(Placement { slot: 0, unit: 1 }, FileKind::Ir), "01 · Clean · Cab 2");
        assert_eq!(target.place_label(Placement { slot: 1, unit: 0 }, FileKind::Nam), "Slot 02 · NAM 1");
        let mut st = BrowserUi { advance: true, into: Placement { slot: 1, unit: 0 }, ..BrowserUi::default() };
        let credit = Provenance { tone_id: 1, model_id: 2, title: "Plexi".into(), creator: String::new(), license: None, url: String::new() };
        let l = Loaded { path: PathBuf::from("a/plexi.nam"), kind: FileKind::Nam, credit, into: st.into };
        assert_eq!(st.loaded(&l, &target), Some(2));
        assert_eq!(st.last_loaded.as_deref(), Some("Loaded “plexi” into Slot 02 · NAM 1"));
        // At the last slot it stays; and a load for another target doesn't move the bar.
        assert_eq!(st.loaded(&Loaded { into: st.into, ..l.clone() }, &target), None);
        st.into.slot = 0;
        assert_eq!(st.loaded(&Loaded { into: Placement { slot: 1, unit: 0 }, ..l }, &target), None);
        assert_eq!(st.into.slot, 0);
    }

    #[test]
    fn desktop_shows_results_and_the_tone_side_by_side() {
        let (b, data) = browser("panes");
        let ctx = egui::Context::default();
        let mut st = BrowserUi { open: true, ..BrowserUi::default() };
        let slots = vec!["Clean".to_string(); 16];
        let size = egui::vec2(1280.0, 800.0);
        frame(&ctx, size, &b, &mut st, &slots, None);
        frame(&ctx, size, &b, &mut st, &slots, None);
        let win = ctx.memory(|m| m.area_rect(egui::Id::new("openrig_tone3000_window"))).expect("window shown");
        assert!(win.width() > 800.0, "two panes get a wide window: {win:?}");
        assert!(st.open);
        let _ = std::fs::remove_dir_all(data);
    }

    /// No Load buttons: a result opens on click, and a file of the open tone loads on click
    /// (one already here at once, another after downloading it).
    #[test]
    fn clicking_a_result_opens_it_and_clicking_a_file_loads_it() {
        let (mut b, data) = browser("click");
        let tone = b.search.as_ref().unwrap().tones[0].clone();
        let a2 = serde_json::json!(2);
        b.opened = Some((
            tone,
            vec![
                Model { id: 420, name: "plexi.nam".into(), architecture_version: a2.clone(), ..Model::default() },
                Model { id: 421, name: "plexi hot.nam".into(), architecture_version: a2, ..Model::default() },
            ],
        ));
        let ctx = egui::Context::default();
        let mut st = BrowserUi { open: true, into: Placement { slot: 4, unit: 1 }, ..BrowserUi::default() };
        let slots = vec!["Preset".to_string(); 16];
        let size = egui::vec2(1280.0, 800.0);
        frame(&ctx, size, &b, &mut st, &slots, None);
        frame(&ctx, size, &b, &mut st, &slots, None);
        let win = ctx.memory(|m| m.area_rect(egui::Id::new("openrig_tone3000_window"))).unwrap();
        // The results pane (left) and the files (right), scanned top to bottom.
        let (mut opened, mut loaded, mut download) = (false, None, None);
        // The files first: opening another tone replaces them.
        for x in [win.left() + 700.0, win.left() + 120.0] {
            let mut y = win.top() + 150.0;
            while y < win.bottom() - 60.0 {
                for a in frame(&ctx, size, &b, &mut st, &slots, Some(egui::pos2(x, y))) {
                    match a {
                        Action::Load(l) => loaded = Some(l),
                        Action::Request(Request::Download { model, into }) => download = download.or(Some((model.id, into))),
                        _ => {}
                    }
                }
                opened |= st.selected == Some(43);
                y += 8.0;
            }
        }
        assert!(opened, "the second result opens on click");
        let l = loaded.expect("the file on this computer loads on click");
        assert_eq!((l.credit.model_id, l.into), (420, Placement { slot: 4, unit: 1 }), "where the bar points");
        assert_eq!(download, Some((421, Placement { slot: 4, unit: 1 })), "the other one downloads, then loads");
        let _ = std::fs::remove_dir_all(data);
    }

    fn local(name: &str, kind: FileKind, unplayable: bool) -> Local {
        Local {
            path: PathBuf::from(format!("t/{name}")),
            kind,
            credit: Provenance { tone_id: 1, model_id: 1, title: name.into(), creator: "c".into(), license: None, url: "u".into() },
            modified: std::time::SystemTime::now(),
            unplayable: unplayable.then(|| "Not an A2 capture".to_string()),
        }
    }

    /// Up / Down step through the files the device plays (skipping the others), from the one
    /// loading, else the one the bar's slot holds; at either end they stop.
    #[test]
    fn up_and_down_step_through_the_playable_files() {
        let files = [local("a.nam", FileKind::Nam, false), local("b.nam", FileKind::Nam, true), local("c.wav", FileKind::Ir, false), local("d.nam", FileKind::Nam, false)];
        let refs: Vec<&Local> = files.iter().collect();
        let mut target = TargetSpec { device: "Test Rig", slots: &[], units: UNITS, note: None, loaded: [None, None], sending: false };
        let name = |l: Option<&Local>| l.map(|l| l.name());
        // Nothing loaded: Down takes the first, Up the last.
        assert_eq!(name(step_from(&refs, None, &target, 1)), Some("a".into()));
        assert_eq!(name(step_from(&refs, None, &target, -1)), Some("d".into()));
        // From the one the slot holds; the unplayable one is skipped.
        target.loaded = [Some(Path::new("t/a.nam")), None];
        assert_eq!(name(step_from(&refs, None, &target, 1)), Some("c".into()));
        assert_eq!(step_from(&refs, None, &target, -1).map(|l| l.name()), None, "stops at the top");
        // The one loading wins over the one held (keys pressed quickly).
        assert_eq!(name(step_from(&refs, Some(Path::new("t/c.wav")), &target, 1)), Some("d".into()));
    }

    /// While "On this computer" is shown, Up / Down belong to the list: the app's own shortcuts
    /// don't see them.
    /// The arrows belong to the window while it's open: the app's own shortcuts don't see
    /// them. "On this computer" takes Up / Down only (one list); the other tabs Left / Right too.
    #[test]
    fn the_window_takes_the_arrows_before_the_apps_shortcuts() {
        let ctx = egui::Context::default();
        let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let all = || vec![key(egui::Key::ArrowDown), key(egui::Key::ArrowDown), key(egui::Key::ArrowUp), key(egui::Key::ArrowRight), key(egui::Key::A)];
        let mut st = BrowserUi { open: true, tab: Tab::Local, ..BrowserUi::default() };
        let _ = ctx.run(egui::RawInput { events: all(), ..Default::default() }, |ctx| {
            st.take_keys(ctx);
            assert_eq!(ctx.input(|i| i.events.len()), 2, "Right and A are left for the app");
        });
        assert_eq!((st.step, st.hop), (1, 0));
        let mut st = BrowserUi { open: true, tab: Tab::Search, ..BrowserUi::default() };
        let _ = ctx.run(egui::RawInput { events: all(), ..Default::default() }, |ctx| {
            st.take_keys(ctx);
            assert_eq!(ctx.input(|i| i.events.len()), 1, "only A is left");
        });
        assert_eq!((st.step, st.hop), (1, 1));
        // Closed: all the app's.
        let mut st = BrowserUi::default();
        let _ = ctx.run(egui::RawInput { events: all(), ..Default::default() }, |ctx| st.take_keys(ctx));
        assert_eq!((st.step, st.hop), (0, 0));
    }

    /// Up / Down in the results open the tone below or above (once the worker is free);
    /// Right gives the keys to its files, where Down loads the next one.
    #[test]
    fn arrows_move_through_the_results_and_the_files() {
        let (mut b, data) = browser("arrows");
        let a2 = serde_json::json!(2);
        let tone = b.search.as_ref().unwrap().tones[0].clone();
        b.opened = Some((tone, vec![Model { id: 420, name: "plexi.nam".into(), architecture_version: a2, ..Model::default() }]));
        let ctx = egui::Context::default();
        let slots = vec!["Preset".to_string(); 16];
        let size = egui::vec2(1280.0, 800.0);
        let mut st = BrowserUi { open: true, ..BrowserUi::default() };
        st.selected = Some(42);
        st.seen_open = Some(42);
        st.step = 1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.selected, Some(43), "Down: the next tone");
        assert!(out.is_empty() || !out.iter().any(|a| matches!(a, Action::Load(_))));
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert!(out.iter().any(|a| matches!(a, Action::Request(Request::Open(43)))), "opened once the worker is free: {out:?}");
        // Back up to the open tone, then Right and Down: its file loads.
        st.step = -1;
        frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.selected, Some(42));
        st.hop = 1;
        st.step = 1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert!(out.iter().any(|a| matches!(a, Action::Load(l) if l.credit.model_id == 420)), "Right, Down: the file loads: {out:?}");
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn right_jumps_straight_to_first_file_and_left_returns_focus_box_to_results() {
        let (mut b, data) = browser("right_focus");
        let a2 = serde_json::json!(2);
        let tone = b.search.as_ref().unwrap().tones[0].clone();
        b.opened = Some((
            tone,
            vec![
                Model { id: 420, name: "Clean.nam".into(), architecture_version: a2.clone(), ..Model::default() },
                Model { id: 421, name: "Crunch.nam".into(), architecture_version: a2, ..Model::default() },
            ],
        ));
        let ctx = egui::Context::default();
        let slots = vec!["Preset".to_string(); 16];
        let size = egui::vec2(1280.0, 800.0);
        let mut st = BrowserUi { open: true, ..BrowserUi::default() };
        st.selected = Some(42);
        st.seen_open = Some(42);

        // Press Right alone: enters Files pane, focuses first usable NAM profile (420), and loads it.
        st.hop = 1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.pane, Pane::Files);
        assert_eq!(st.selected_file, Some(420), "Right lands directly on the first usable file");
        assert!(
            out.iter().any(|a| matches!(a, Action::Load(l) if l.credit.model_id == 420)),
            "Right loads the first usable file immediately: {out:?}"
        );

        // Press Down: moves focus box to second file (421) and requests download/load.
        st.step = 1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.selected_file, Some(421));
        assert!(
            out.iter().any(|a| matches!(a, Action::Request(Request::Download { model, .. }) if model.id == 421)),
            "Down moves to and activates the next file: {out:?}"
        );

        // Press Left: focus box returns cleanly to Results pane.
        st.hop = -1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.pane, Pane::Results);
        assert!(out.is_empty(), "Left does not trigger a spurious load: {out:?}");

        // Press Right again on the same tone: restores focus on 421 without re-downloading.
        st.hop = 1;
        let out = frame(&ctx, size, &b, &mut st, &slots, None);
        assert_eq!(st.pane, Pane::Files);
        assert_eq!(st.selected_file, Some(421));
        assert!(out.is_empty(), "returning Right to already-selected file does not double-load: {out:?}");

        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn clicking_a_file_on_this_computer_loads_it() {
        let (mut b, data) = browser("local");
        b.replace_local(vec![local("plexi.nam", FileKind::Nam, false), local("v1.nam", FileKind::Nam, true)]);
        let ctx = egui::Context::default();
        let mut st = BrowserUi { open: true, tab: Tab::Local, into: Placement { slot: 2, unit: 0 }, ..BrowserUi::default() };
        let slots = vec!["Preset".to_string(); 16];
        let size = egui::vec2(1280.0, 800.0);
        frame(&ctx, size, &b, &mut st, &slots, None);
        frame(&ctx, size, &b, &mut st, &slots, None);
        let win = ctx.memory(|m| m.area_rect(egui::Id::new("openrig_tone3000_window"))).unwrap();
        let mut loads = Vec::new();
        let mut y = win.top() + 100.0;
        while y < win.bottom() - 60.0 {
            for a in frame(&ctx, size, &b, &mut st, &slots, Some(egui::pos2(win.center().x, y))) {
                if let Action::Load(l) = a {
                    loads.push(l);
                }
            }
            y += 10.0;
        }
        assert!(!loads.is_empty(), "a row loads on click");
        assert!(loads.iter().all(|l| l.path == Path::new("t/plexi.nam") && l.into == Placement { slot: 2, unit: 0 }), "only the playable one: {loads:?}");
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn on_a_phone_back_goes_from_the_tone_to_the_list_before_closing() {
        let mut st = BrowserUi { open: true, detail: true, ..BrowserUi::default() };
        assert!(st.back());
        assert!(!st.back(), "then the caller closes the window");
    }

    #[test]
    fn counts_read_short() {
        assert_eq!(count(815), "815");
        assert_eq!(count(3420), "3.4k");
        assert_eq!(count(1000), "1k");
        assert_eq!(count(34_200), "34k");
        assert_eq!(count(1_250_000), "1.2M");
    }

    /// Clicks the button (or anything) whose text starts with `text`; `None` when it isn't there.
    fn click(ctx: &egui::Context, size: egui::Vec2, b: &Browser, st: &mut BrowserUi, text: &str) -> Option<Vec<Action>> {
        click_that(ctx, size, b, st, |t| t.starts_with(text), false)
    }

    /// The last thing drawn with exactly this text ("Search": the button, not the tab above it).
    fn click_last(ctx: &egui::Context, size: egui::Vec2, b: &Browser, st: &mut BrowserUi, text: &str) -> Option<Vec<Action>> {
        click_that(ctx, size, b, st, |t| t == text, true)
    }

    fn click_that(ctx: &egui::Context, size: egui::Vec2, b: &Browser, st: &mut BrowserUi, is_it: impl Fn(&str) -> bool, last: bool) -> Option<Vec<Action>> {
        let slots = vec!["Preset".to_string(); 16];
        let target = TargetSpec { device: "Test Rig", slots: &slots, units: UNITS, note: None, loaded: [None, None], sending: false };
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
            shapes = ctx.run(raw, |ctx| show(ctx, b, st, &target, &mut Vec::new())).shapes;
        }
        let mut hits = shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if is_it(t.galley.text()) => Some(t.pos + t.galley.rect.center().to_vec2()),
            _ => None,
        });
        let at = if last { hits.last() } else { hits.next() }?;
        Some(frame(ctx, size, b, st, &slots, Some(at)))
    }

    /// A long description was cut off for good, with nothing to scroll to.
    #[test]
    fn all_of_a_long_description_can_be_read() {
        let (mut b, data) = browser("read");
        let long = format!("{}Über the end.", "Größer words of a creator. ".repeat(60));
        let tone = |id, text: &str| Tone { id, title: "Plexi".into(), description: Some(text.into()), ..Tone::default() };
        let ctx = egui::Context::default();
        for size in [egui::vec2(1280.0, 800.0), egui::vec2(400.0, 800.0)] {
            let mut st = BrowserUi { open: true, detail: true, ..BrowserUi::default() };
            let mut shows = |b: &Browser, st: &mut BrowserUi, text: &str| click(&ctx, size, b, st, text).is_some();
            b.opened = Some((tone(42, &long), Vec::new()));
            assert!(!shows(&b, &mut st, &long));
            assert!(shows(&b, &mut st, "Read more"));
            assert!(shows(&b, &mut st, &long), "all of it: {size:?}");
            // Another tone starts short again.
            b.opened = Some((tone(43, &long), Vec::new()));
            st.selected = Some(43);
            assert!(!shows(&b, &mut st, &long));
            b.opened = Some((tone(43, "Short."), Vec::new()));
            assert!(shows(&b, &mut st, "Short.") && !shows(&b, &mut st, "Read"));
        }
        let start = beginning(&long).unwrap();
        assert!(start.ends_with("…") && long.starts_with(start.trim_end_matches('…')) && start.chars().count() <= 601);
        let _ = std::fs::remove_dir_all(data);
    }

    fn searched(out: Vec<Action>) -> Search {
        out.into_iter()
            .find_map(|a| match a {
                Action::Request(Request::Search(s)) => Some(s),
                _ => None,
            })
            .expect("a search was asked for")
    }

    fn found(s: Search, tones: Vec<Tone>) -> Listing {
        Listing { source: Source::Search(s), total: tones.len() as u64, tones, page: 1, total_pages: 1 }
    }

    /// GitHub #155: it was only there before the first search.
    #[test]
    fn browsing_on_tone3000_stays_on_offer_after_a_search() {
        for (name, size, touch) in [("browse-desktop", egui::vec2(1000.0, 700.0), false), ("browse-phone", egui::vec2(390.0, 820.0), true)] {
            let (mut b, data) = browser(name);
            b.signed_in = true;
            let ctx = egui::Context::default();
            openrig_core::theme::apply(&ctx);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("openrig_layout"), openrig_core::layout::Layout::classify(size, touch)));
            let mut st = BrowserUi { open: true, ..BrowserUi::default() };
            for listing in [None, Some(found(Search { query: "plexi".into(), ..Search::default() }, vec![Tone { id: 1, title: "Plexi".into(), ..Tone::default() }]))] {
                b.search = listing;
                let out = click(&ctx, size, &b, &mut st, "Browse on tone3000.com").unwrap_or_else(|| panic!("{name}: no Browse button"));
                assert!(out.iter().any(|a| matches!(a, Action::Request(Request::Pick(f)) if *f == st.filter())), "{name}: {out:?}");
            }
            let _ = std::fs::remove_dir_all(data);
        }
    }

    /// GitHub #154: from a name to that creator's tones, words within them, and back.
    #[test]
    fn a_creator_is_one_click_away_and_can_be_let_go_again() {
        let (mut b, data) = browser("creators");
        b.signed_in = true;
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let size = egui::vec2(1000.0, 700.0);
        let amalgam = User { username: "amalgamaudio".into(), display_name: Some("AmalgamAudio".into()), ..User::default() };
        let tone = Tone { id: 1, title: "Plexi".into(), user: Some(amalgam.clone()), ..Tone::default() };
        let mut st = BrowserUi { open: true, query: "amalgam".into(), ..BrowserUi::default() };
        b.search = Some(found(st.search(), vec![]));
        b.creators = vec![Creator { user: amalgam.clone(), tones_count: Some(213) }];
        let theirs = searched(click(&ctx, size, &b, &mut st, "AmalgamAudio · 213").expect("the creator is offered"));
        assert_eq!((theirs.creator.as_ref(), theirs.query.as_str(), st.query.as_str()), (Some(&amalgam), "", ""));
        // Their tones: no longer offered, words look in them, and × lets go.
        b.search = Some(found(theirs, vec![tone.clone()]));
        assert_eq!(listing_title(b.search.as_ref().unwrap()), "By AmalgamAudio · 1 found");
        assert!(click(&ctx, size, &b, &mut st, "AmalgamAudio · 213").is_none());
        st.query = "plexi".into();
        let within = searched(click_last(&ctx, size, &b, &mut st, "Search").expect("the Search button"));
        assert_eq!((within.query.as_str(), within.creator.as_ref()), ("plexi", Some(&amalgam)));
        let all = searched(click(&ctx, size, &b, &mut st, "AmalgamAudio  ×").expect("the creator can be let go"));
        assert_eq!((all.query.as_str(), all.creator.as_ref()), ("plexi", None));
        // From an open tone too, unless the list is theirs already.
        b.opened = Some((tone, vec![]));
        st.selected = Some(1);
        assert!(click(&ctx, size, &b, &mut st, "More by this creator").is_none());
        b.search = Some(found(all, vec![]));
        assert_eq!(searched(click(&ctx, size, &b, &mut st, "More by this creator").unwrap()).creator, Some(amalgam));
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn sign_in_button_has_interactive_chrome_and_requests_sign_in() {
        let (mut b, data) = browser("signin");
        b.signed_in = false;
        let ctx = egui::Context::default();
        openrig_core::theme::apply(&ctx);
        let mut st = BrowserUi { open: true, ..BrowserUi::default() };
        let slots = vec!["Preset".to_string(); 16];
        let size = egui::vec2(1000.0, 600.0);
        let target = TargetSpec { device: "Test Rig", slots: &slots, units: UNITS, note: None, loaded: [None, None], sending: false };
        let mut shapes = Vec::new();
        for i in 0..3 {
            let mut out = Vec::new();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(i as f64 * 0.5),
                ..Default::default()
            };
            shapes = ctx.run(raw, |ctx| show(ctx, &b, &mut st, &target, &mut out)).shapes;
        }
        let rects: Vec<_> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) => Some((r.fill, r.stroke)),
                _ => None,
            })
            .collect();
        let has_cta_chrome = rects.iter().any(|&(fill, stroke)| fill == Color32::from_rgb(0x19, 0x6f, 0x8a) && stroke.color == theme::CYAN && stroke.width >= 1.0);
        assert!(has_cta_chrome, "sign-in CTA must paint distinct fill and CYAN stroke on CARD; got {rects:?}");
        let btn_pos = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Sign in or create") => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
            .expect("sign-in button drawn");
        let out = frame(&ctx, size, &b, &mut st, &slots, Some(btn_pos));
        assert!(out.iter().any(|a| matches!(a, Action::Request(Request::SignIn))), "clicked sign-in requests SignIn: {out:?}");
        let _ = std::fs::remove_dir_all(data);
    }
}
