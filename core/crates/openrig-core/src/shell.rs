//! Core OpenRig application shell (`CoreShell`), plugin trait (`RigModule`), and native runner (`run_app`).
//!
//! Hardware-specific applications (such as OpenRig for ToneX One or OpenRig for POD HD Pro)
//! implement [`RigModule`] and call [`run_app`]. Everything common to all OpenRig apps — single-instance
//! enforcement, window state persistence, dark theme, GitHub auto-updater, askit.fun Support & About
//! modal, welcome card, error banner, and status footer — is managed automatically by [`CoreShell`].

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText};

use crate::meta::{AppMeta, LicenseNotice};
use crate::single_instance;
use crate::support::Support;
use crate::theme;
use crate::ui_prefs::{self, UiPrefs};
use crate::updater::{UpdateStatus, Updater};
use crate::views::support::{self as support_view, SupportModalAction, WelcomeAction};
use crate::views::updater::{self as updater_view, UpdaterAction};
use crate::window_state::{self, WindowState};

/// Shared application-shell services owned by `openrig-core` and passed into a [`RigModule`] each frame.
pub struct CoreShell {
    pub meta: AppMeta,
    pub license_notices: Vec<LicenseNotice>,
    pub updater: Updater,
    pub support: Support,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub demo_mode: bool,
    window_state: Option<WindowState>,
    last_window_save: Instant,
    /// The UI preferences as last written to disk (see [`crate::ui_prefs`]).
    ui_prefs_saved: UiPrefs,
    last_prefs_save: Instant,
}

impl CoreShell {
    pub fn new(meta: AppMeta) -> Self {
        let ws_path = meta.window_state_path();
        let updater = Updater::from_meta(&meta);
        let support = Support::from_meta(&meta);
        let window_state = WindowState::load(&ws_path);
        Self {
            meta,
            license_notices: Vec::new(),
            updater,
            support,
            notice: None,
            error: None,
            demo_mode: false,
            window_state,
            last_window_save: Instant::now(),
            ui_prefs_saved: UiPrefs::default(),
            last_prefs_save: Instant::now(),
        }
    }

    /// True if any modal owned by `CoreShell` should suppress global keyboard shortcuts.
    pub fn modal_blocks_shortcuts(&self) -> bool {
        self.support.open || self.updater.open
    }

    /// True if the one-time sidebar welcome card should still be displayed.
    pub fn show_welcome(&self) -> bool {
        !self.support.prompt_seen()
    }

    /// Opens the GitHub updater modal and triggers an immediate check if still `Idle`.
    pub fn open_updater(&mut self, ctx: &egui::Context) {
        self.updater.open = true;
        if matches!(self.updater.status(), UpdateStatus::Idle) {
            self.updater.start_check(ctx.clone(), false);
        }
    }

    /// Opens the Support & About modal (and triggers a background shout-outs refresh).
    pub fn open_support(&mut self, ctx: &egui::Context) {
        self.support.open_modal(ctx.clone());
    }

    /// Renders the OpenRig top-bar brand badge (`● OpenRig <subtitle>`) + heart button.
    pub fn show_brand_badge(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        connected: bool,
        status_extra: impl FnOnce(&mut egui::Ui),
    ) {
        let dot_col = if connected { theme::OK } else { theme::MUTED };
        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 4.5, dot_col);
        let mut brand = egui::text::LayoutJob::default();
        brand.append(
            "OpenRig",
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(15.0),
                color: theme::TEXT,
                ..Default::default()
            },
        );
        if !self.meta.target_subtitle.is_empty() {
            brand.append(
                &format!("  {}", self.meta.target_subtitle),
                0.0,
                egui::TextFormat {
                    font_id: egui::FontId::proportional(12.0),
                    color: theme::MUTED,
                    ..Default::default()
                },
            );
        }
        ui.label(brand);
        status_extra(ui);
        if support_view::top_bar_heart_button(ui, self.support.open) {
            self.open_support(ctx);
        }
    }

    /// Renders the top-bar Update pill whenever a newer GitHub release is available or downloading.
    pub fn show_update_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        match self.updater.status() {
            UpdateStatus::Available(info) => {
                let ver = if info.tag.starts_with('v') || info.tag.starts_with('V') {
                    info.tag.clone()
                } else {
                    format!("v{}", info.tag)
                };
                let upd_btn = egui::Button::new(
                    RichText::new(format!("Update {ver}"))
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(0x1b, 0x6f, 0x4b));
                if ui
                    .add(upd_btn)
                    .on_hover_text(format!(
                        "New OpenRig release {ver} available on GitHub — click to view release notes & update"
                    ))
                    .clicked()
                {
                    self.open_updater(ctx);
                }
            }
            UpdateStatus::Downloading { .. }
            | UpdateStatus::ReadyToRestart { .. }
            | UpdateStatus::Building { .. } => {
                let upd_btn = egui::Button::new(
                    RichText::new("Updating…")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(0x19, 0x6f, 0x8a));
                if ui
                    .add(upd_btn)
                    .on_hover_text("View update progress")
                    .clicked()
                {
                    self.open_updater(ctx);
                }
            }
            UpdateStatus::Built { info, .. } => {
                let upd_btn = egui::Button::new(
                    RichText::new("Restart to update")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(0x1b, 0x6f, 0x4b));
                if ui
                    .add(upd_btn)
                    .on_hover_text(format!("{} is built and ready; restarting takes a second", info.tag))
                    .clicked()
                {
                    self.open_updater(ctx);
                }
            }
            _ => {}
        }
    }

    /// Renders the right-aligned footer controls (`by askit.fun | Updates | <shortcuts_hint>`).
    pub fn show_footer_right(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        shortcuts_hint: &str,
    ) {
        let update_status = self.updater.status();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.hyperlink_to(
                RichText::new("by askit.fun")
                    .size(11.5)
                    .strong()
                    .color(theme::CYAN),
                "https://askit.fun",
            )
            .on_hover_text("Visit askit.fun");
            ui.separator();
            let (upd_lbl, upd_col) = match &update_status {
                UpdateStatus::Available(info) => (format!("Update {}", info.tag), theme::OK),
                UpdateStatus::Checking => ("Checking…".to_string(), theme::CYAN),
                UpdateStatus::Downloading { .. }
                | UpdateStatus::ReadyToRestart { .. }
                | UpdateStatus::Building { .. } => ("Updating…".to_string(), theme::CYAN),
                UpdateStatus::Built { .. } => ("Restart to update".to_string(), theme::OK),
                _ => ("Updates".to_string(), theme::MUTED),
            };
            if ui
                .add(egui::Button::new(RichText::new(upd_lbl).size(11.5).color(upd_col)).frame(false))
                .on_hover_text("Check for OpenRig software updates on GitHub")
                .clicked()
            {
                self.open_updater(ctx);
            }
            ui.separator();
            self.show_zoom_control(ui, ctx);
            // The hint takes only the room the status on the left leaves (elided with "…", or
            // gone when there is almost none), so a long status message never runs under it.
            if !shortcuts_hint.is_empty() && ui.available_width() > 80.0 {
                ui.separator();
                ui.add(egui::Label::new(RichText::new(shortcuts_hint).size(12.0).color(theme::MUTED)).truncate())
                    .on_hover_text(shortcuts_hint);
            }
        });
    }

    /// Renders the one-time sidebar Welcome card if not yet dismissed.
    pub fn show_welcome_card(&mut self, ui: &mut egui::Ui) {
        if self.support.prompt_seen() {
            return;
        }
        if let Some(act) = support_view::show_welcome_card(ui, &self.meta) {
            match act {
                WelcomeAction::OpenSupportPageAndDismiss => {
                    self.support.open_support_page();
                    self.support.dismiss_prompt();
                }
                WelcomeAction::Dismiss => {
                    self.support.dismiss_prompt();
                }
            }
        }
    }

    /// Renders a dismissible top error banner if either `self.error` or `extra_error` is `Some`.
    /// Returns `true` if the user clicked Dismiss (so the rig module can also clear its own error).
    pub fn show_error_banner(&mut self, ctx: &egui::Context, extra_error: Option<&str>) -> bool {
        let Some(err) = self
            .error
            .clone()
            .or_else(|| extra_error.map(str::to_string))
        else {
            return false;
        };
        let mut dismissed = false;
        egui::TopBottomPanel::top("openrig_error_banner")
            .frame(
                egui::Frame::default()
                    .fill(Color32::from_rgb(0x4a, 0x1d, 0x1d))
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&err).color(theme::TEXT));
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                        dismissed = true;
                    }
                });
            });
        dismissed
    }

    /// Renders the shared GitHub Updater modal and Support & About OpenRig modal.
    pub fn show_modals(&mut self, ctx: &egui::Context) {
        self.show_modals_with(ctx, |_| {});
    }

    /// Like [`Self::show_modals`], invoking `before_update` right before the updater downloads,
    /// applies, or restarts into an update so the host app can snapshot setlists & settings first.
    pub fn show_modals_with(
        &mut self,
        ctx: &egui::Context,
        mut before_update: impl FnMut(&mut CoreShell),
    ) {
        if let Some(act) = updater_view::show(ctx, &mut self.updater) {
            match act {
                UpdaterAction::CheckNow => self.updater.start_check(ctx.clone(), false),
                UpdaterAction::DownloadAndInstall => {
                    before_update(self);
                    self.updater.start_download_and_install(ctx.clone())
                }
                UpdaterAction::RestartToUpdate => {
                    before_update(self);
                    self.updater.restart_to_update()
                }
                UpdaterAction::CancelBuild => self.updater.cancel_build(),
                UpdaterAction::UpdateAnyway => {
                    before_update(self);
                    self.updater.update_anyway(ctx.clone())
                }
            }
        }
        if let Some(act) = support_view::show_modal_with_licenses(
            ctx,
            &self.meta,
            &mut self.support,
            &self.license_notices,
        ) {
            match act {
                SupportModalAction::OpenSupportPage => self.support.open_support_page(),
                SupportModalAction::Close => self.support.close_modal(),
            }
        }
    }

    fn begin_frame(&mut self, ctx: &egui::Context) {
        if self.updater.take_want_exit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.demo_mode {
            if let Some(ws) = WindowState::capture(
                ctx,
                self.window_state.as_ref(),
                self.meta.default_window_size,
            ) {
                if self.window_state.as_ref() != Some(&ws) {
                    self.window_state = Some(ws.clone());
                    if self.last_window_save.elapsed() >= Duration::from_millis(400) {
                        ws.save(&self.meta.window_state_path());
                        self.last_window_save = Instant::now();
                    }
                }
            }
        }
        // Ctrl − / + / 0 (egui's own zoom keys) change the zoom: keep it in range and remember it.
        let zoom = ctx.zoom_factor();
        if (zoom - ui_prefs::get(ctx).zoom).abs() > 0.001 {
            ui_prefs::set_zoom(ctx, zoom);
        }
        if !self.demo_mode && self.last_prefs_save.elapsed() >= Duration::from_millis(400) {
            self.save_ui_prefs(ctx);
        }
    }

    /// Writes the UI preferences, only when they changed since the last write.
    fn save_ui_prefs(&mut self, ctx: &egui::Context) {
        let now = ui_prefs::get(ctx);
        if now != self.ui_prefs_saved && !self.demo_mode {
            now.save(&self.meta.ui_prefs_path());
            self.ui_prefs_saved = now;
            self.last_prefs_save = Instant::now();
        }
    }

    /// The UI zoom read-out for the status bar: click for − / 100 % / +.
    fn show_zoom_control(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let zoom = ctx.zoom_factor();
        let pct = (zoom * 100.0).round() as i32;
        let col = if pct == 100 { theme::MUTED } else { theme::CYAN };
        let btn = ui
            .add(egui::Button::new(RichText::new(format!("Zoom {pct}%")).size(11.5).color(col)).frame(false))
            .on_hover_text("Make everything smaller or larger (Ctrl − / Ctrl + / Ctrl 0). Remembered.");
        let popup = ui.make_persistent_id("openrig_zoom_popup");
        if btn.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        egui::popup_above_or_below_widget(ui, popup, &btn, egui::AboveOrBelow::Above, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(zoom > ui_prefs::MIN_ZOOM + 0.001, egui::Button::new(RichText::new(" − ").strong())).on_hover_text("Smaller (Ctrl −)").clicked() {
                    ui_prefs::set_zoom(ctx, zoom - 0.1);
                }
                if ui.button("100%").on_hover_text("As the operating system scales it (Ctrl 0)").clicked() {
                    ui_prefs::set_zoom(ctx, 1.0);
                }
                if ui.add_enabled(zoom < ui_prefs::MAX_ZOOM - 0.001, egui::Button::new(RichText::new(" + ").strong())).on_hover_text("Larger (Ctrl +)").clicked() {
                    ui_prefs::set_zoom(ctx, zoom + 0.1);
                }
            });
        });
    }

    fn save_on_exit(&mut self, ctx: &egui::Context) {
        if !self.demo_mode {
            if let Some(ws) = &self.window_state {
                ws.save(&self.meta.window_state_path());
            }
            self.save_ui_prefs(ctx);
        }
    }
}

/// Trait implemented by any hardware-specific OpenRig module (ToneX One, POD HD Pro, etc.).
pub trait RigModule: Sized + 'static {
    /// Static product identity, GitHub repository, credits, and storage paths.
    fn meta() -> AppMeta;

    /// Optional application window icon (`128x128` RGBA).
    fn icon() -> Option<egui::IconData> {
        None
    }

    /// Optional full project / third-party license notices shown in the About & Credits modal.
    fn license_notices() -> Vec<LicenseNotice> {
        Vec::new()
    }

    /// Where this app's source checkout is, so the Linux updater can rebuild it in place.
    /// Implement as `openrig_core::source_build!("<cargo package>")` (it's `None` off Linux).
    fn source_build() -> Option<crate::updater::SourceBuild> {
        None
    }

    /// Initializes the hardware module once the egui context and [`CoreShell`] are ready.
    /// Set `shell.demo_mode = true` here if running deterministic screenshot capture.
    fn init(cc: &eframe::CreationContext<'_>, shell: &mut CoreShell) -> Self;

    /// Called once per frame after [`CoreShell`] checks auto-exit and captures window geometry.
    fn update(&mut self, ctx: &egui::Context, shell: &mut CoreShell);

    /// Optional hook called right before the in-app updater applies or restarts into an update,
    /// so the app can create an automatic backup of its setlists and settings beforehand.
    fn before_app_update(&mut self, _shell: &mut CoreShell) {}

    /// Optional shutdown hook called right before the window exits.
    fn on_exit(&mut self, _shell: &mut CoreShell) {}
}

struct OpenRigHost<R: RigModule> {
    shell: CoreShell,
    rig: R,
    ctx: egui::Context,
}

impl<R: RigModule> OpenRigHost<R> {
    fn new(cc: &eframe::CreationContext<'_>, meta: AppMeta) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut shell = CoreShell::new(meta);
        shell.license_notices = R::license_notices();
        shell.updater.set_source_build(R::source_build());
        let rig = R::init(cc, &mut shell);
        // Screenshot (demo) runs use the defaults, plus whatever the scene set (a view switch, say),
        // and never write the file.
        let prefs = if shell.demo_mode { ui_prefs::get(&cc.egui_ctx) } else { UiPrefs::load(&shell.meta.ui_prefs_path()) };
        shell.ui_prefs_saved = prefs.clone();
        ui_prefs::install(&cc.egui_ctx, prefs);
        if !shell.demo_mode {
            shell.updater.start_check(cc.egui_ctx.clone(), true);
        }
        Self { shell, rig, ctx: cc.egui_ctx.clone() }
    }
}

impl<R: RigModule> eframe::App for OpenRigHost<R> {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.rig.on_exit(&mut self.shell);
        self.shell.save_on_exit(&self.ctx);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.shell.begin_frame(ctx);
        self.rig.update(ctx, &mut self.shell);
        self.shell
            .show_modals_with(ctx, |shell| self.rig.before_app_update(shell));
    }
}

/// Launches any [`RigModule`] inside the standard OpenRig desktop shell.
///
/// Automatically acquires the single-instance guard, restores saved window geometry (unless
/// `viewport_size_override` is provided), applies the OpenRig theme, starts background
/// update checks, and hosts the module's UI + shared modals.
pub fn run_app<R: RigModule>(viewport_size_override: Option<[f32; 2]>) -> eframe::Result {
    let meta = R::meta();
    let Some(_single_instance) =
        single_instance::acquire(&meta.single_instance_mutex, &meta.window_title_match)
    else {
        return Ok(());
    };

    let mut base_vp = egui::ViewportBuilder::default()
        .with_title(meta.window_title())
        .with_min_inner_size(meta.min_window_size);
    if let Some(icon) = R::icon() {
        base_vp = base_vp.with_icon(icon);
    }
    let viewport = if let Some(size) = viewport_size_override {
        base_vp.with_inner_size(size)
    } else {
        window_state::apply_to_viewport(base_vp, &meta.window_state_path(), meta.default_window_size)
    };

    let app_name = meta.product_name.clone();
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        &app_name,
        options,
        Box::new(move |cc| Ok(Box::new(OpenRigHost::<R>::new(cc, meta)))),
    )
}
