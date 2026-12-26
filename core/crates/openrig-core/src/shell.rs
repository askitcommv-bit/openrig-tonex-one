//! Core OpenRig application shell (`CoreShell`), plugin trait (`RigModule`), and native runners
//! (`run_app` on desktop, `run_app_android` on Android).
//!
//! Hardware-specific applications (such as OpenRig for ToneX One or OpenRig for POD HD Pro)
//! implement [`RigModule`] and call [`run_app`] (or `run_app_android`, the same app on Android). Everything common to all OpenRig apps — single-instance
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

/// The "OpenRig" name in the top bar's brand badge.
fn brand_name() -> egui::text::LayoutJob {
    egui::text::LayoutJob::single_section(
        "OpenRig".to_owned(),
        egui::TextFormat {
            font_id: egui::FontId::proportional(15.0),
            color: theme::TEXT,
            ..Default::default()
        },
    )
}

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
    /// Whether the window's geometry is remembered (not on Android, which sizes the window).
    persist_window: bool,
    last_window_save: Instant,
    /// The UI preferences as last written to disk (see [`crate::ui_prefs`]).
    ui_prefs_saved: UiPrefs,
    last_prefs_save: Instant,
    /// A screenshot run is capturing (it owns the zoom: one pixel per point).
    capturing: bool,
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
            persist_window: true,
            last_window_save: Instant::now(),
            ui_prefs_saved: UiPrefs::default(),
            last_prefs_save: Instant::now(),
            capturing: false,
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

    /// Opens the GitHub updater modal and triggers an immediate check if still `Idle`. Where the
    /// app can't update itself ([`Updater::supported`]), opens the GitHub releases page in the
    /// browser instead.
    pub fn open_updater(&mut self, ctx: &egui::Context) {
        if !self.updater.supported() {
            crate::platform::open_url(&self.updater.config().releases_page_url());
            return;
        }
        self.updater.open = true;
        if matches!(self.updater.status(), UpdateStatus::Idle) {
            self.updater.start_check(ctx.clone(), false);
        }
    }

    /// Closes the topmost modal core shows (the updater, then Support & About). Returns whether one
    /// was open. Android's Back button does this first.
    pub fn close_top_modal(&mut self) -> bool {
        if self.updater.open {
            self.updater.open = false;
            true
        } else if self.support.open {
            self.support.close_modal();
            true
        } else {
            false
        }
    }

    /// Opens the Support & About modal (and triggers a background shout-outs refresh).
    pub fn open_support(&mut self, ctx: &egui::Context) {
        self.support.open_modal(ctx.clone());
    }

    /// Renders the OpenRig top-bar brand badge (`● OpenRig <subtitle>`) + heart button.
    /// `status_extra` adds read-outs in between; [`Self::badge_readout`] keeps them level with the name.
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
        let mut brand = brand_name();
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

    /// One read-out inside the brand badge: `add` draws one line of text in `font`, on the text
    /// line of the "OpenRig" name.
    pub fn badge_readout<R>(
        ui: &mut egui::Ui,
        font: egui::FontId,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        let name = ui.fonts(|f| f.layout_job(brand_name()));
        crate::baseline::beside(ui, &name, &font, add)
    }

    /// Renders the top-bar Update pill whenever a newer GitHub release is available or downloading.
    pub fn show_update_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        match self.updater.status() {
            UpdateStatus::Available(info) => {
                #[cfg(not(target_os = "android"))]
                let ver = if info.tag.starts_with('v') || info.tag.starts_with('V') {
                    info.tag.clone()
                } else {
                    format!("v{}", info.tag)
                };
                #[cfg(target_os = "android")]
                let ver = self.updater.status_label(&info);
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
                self.show_updating_button(ui, ctx);
            }
            #[cfg(target_os = "android")]
            UpdateStatus::Installing { .. } => self.show_updating_button(ui, ctx),
            #[cfg(target_os = "android")]
            UpdateStatus::ReadyToInstall { info, .. } => {
                let upd_btn = egui::Button::new(
                    RichText::new("Install update")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(0x1b, 0x6f, 0x4b));
                if ui
                    .add(upd_btn)
                    .on_hover_text(format!(
                        "{} is downloaded and verified",
                        self.updater.release_label(&info)
                    ))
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
                    .on_hover_text(format!(
                        "{} is built and ready; restarting takes a second",
                        info.tag
                    ))
                    .clicked()
                {
                    self.open_updater(ctx);
                }
            }
            _ => {}
        }
    }

    /// The top-bar "Updating…" pill (opens the updater window).
    fn show_updating_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let upd_btn = egui::Button::new(RichText::new("Updating…").strong().color(Color32::WHITE))
            .fill(Color32::from_rgb(0x19, 0x6f, 0x8a));
        if ui
            .add(upd_btn)
            .on_hover_text("View update progress")
            .clicked()
        {
            self.open_updater(ctx);
        }
    }

    /// Renders the right-aligned footer controls (`by askit.fun | Updates | <shortcuts_hint>`).
    /// On touch screens the zoom read-out moves to [`Self::show_size_row`] (in the app's "more"
    /// sheet), and the running version stands beside `Updates`: Android has no window title to show it.
    pub fn show_footer_right(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        shortcuts_hint: &str,
    ) {
        let touch = crate::layout::get(ctx).touch;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.footer_links_rtl(ui, ctx);
            ui.separator();
            if touch && !self.meta.version.is_empty() {
                ui.label(
                    RichText::new(self.meta.version_tag())
                        .size(11.5)
                        .color(theme::MUTED),
                )
                .on_hover_text(format!("The {} version you are running", self.meta.product_name));
                ui.separator();
            }
            crate::status_widgets::show_status_clock_and_battery(ui, None);
            if !touch {
                ui.separator();
                self.show_zoom_control(ui, ctx);
            }
            // The hint takes only the room the status on the left leaves (elided with "…", or
            // gone when there is almost none), so a long status message never runs under it.
            if !shortcuts_hint.is_empty() && ui.available_width() > 80.0 {
                ui.separator();
                ui.add(
                    egui::Label::new(RichText::new(shortcuts_hint).size(12.0).color(theme::MUTED))
                        .truncate(),
                )
                .on_hover_text(shortcuts_hint);
            }
        });
    }

    /// `Updates | by askit.fun`, right-aligned: the end of the status bar, for the footer of a
    /// sheet or menu on screens that have no status bar (phones).
    pub fn show_footer_links(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.footer_links_rtl(ui, ctx)
            });
        });
    }

    /// `by askit.fun`, then `Updates` to its left (in a right-to-left layout).
    fn footer_links_rtl(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let update_status = self.updater.status();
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
            #[cfg(not(target_os = "android"))]
            UpdateStatus::Available(info) => (format!("Update {}", info.tag), theme::OK),
            #[cfg(target_os = "android")]
            UpdateStatus::Available(info) => (
                format!("Update {}", self.updater.status_label(info)),
                theme::OK,
            ),
            #[cfg(target_os = "android")]
            UpdateStatus::ReadyToInstall { .. } => ("Install update".to_string(), theme::OK),
            #[cfg(target_os = "android")]
            UpdateStatus::Installing { .. } => ("Updating…".to_string(), theme::CYAN),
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
                #[cfg(target_os = "android")]
                UpdaterAction::CancelDownload => self.updater.cancel_download(),
                #[cfg(target_os = "android")]
                UpdaterAction::OpenInstallSettings => self.updater.open_install_settings(),
                #[cfg(target_os = "android")]
                UpdaterAction::Install => {
                    before_update(self);
                    self.updater.install(ctx.clone())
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
        crate::text_field::route(ctx);
        if self.updater.take_want_exit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        #[cfg(target_os = "android")]
        if let Some(notice) = self.updater.android_frame(ctx) {
            self.notice = Some(notice);
        }
        if !self.demo_mode && self.persist_window {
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
        crate::layout::publish(ctx);
        // Ctrl + scroll wheel zooms the UI in 10% steps (like browsers/IDEs), matching Ctrl +/-/0.
        if !self.capturing {
            let mut wheel_steps = 0i32;
            let mut point_delta = 0.0f32;
            ctx.input_mut(|i| {
                let mut kept = Vec::with_capacity(i.events.len());
                for ev in i.events.drain(..) {
                    match ev {
                        egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } if modifiers.ctrl || modifiers.command => {
                            let d = if delta.y.abs() >= delta.x.abs() {
                                delta.y
                            } else {
                                delta.x
                            };
                            if d != 0.0 {
                                match unit {
                                    egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => {
                                        wheel_steps += d.signum() as i32;
                                    }
                                    egui::MouseWheelUnit::Point => {
                                        point_delta += d;
                                    }
                                }
                            }
                        }
                        other => kept.push(other),
                    }
                }
                i.events = kept;
                if wheel_steps != 0 || point_delta != 0.0 {
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                    i.raw_scroll_delta = egui::Vec2::ZERO;
                }
            });
            if point_delta != 0.0 {
                let acc_id = egui::Id::new("openrig_ctrl_wheel_zoom_acc");
                let mut acc: f32 = ctx.data(|d| d.get_temp(acc_id).unwrap_or(0.0)) + point_delta;
                const POINT_STEP: f32 = 40.0;
                while acc >= POINT_STEP {
                    wheel_steps += 1;
                    acc -= POINT_STEP;
                }
                while acc <= -POINT_STEP {
                    wheel_steps -= 1;
                    acc += POINT_STEP;
                }
                ctx.data_mut(|d| d.insert_temp(acc_id, acc));
            }
            if wheel_steps != 0 {
                let cur = ui_prefs::get(ctx).zoom;
                ui_prefs::set_zoom(ctx, cur + wheel_steps as f32 * 0.1);
            }
        }
        // Ctrl − / + / 0 (egui's own zoom keys) change the zoom: keep it in range and remember it.
        let zoom = ctx.zoom_factor();
        if !self.capturing && (zoom - ui_prefs::get(ctx).zoom).abs() > 0.001 {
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
        // The remembered zoom (the same as egui's, except while a screenshot run owns the zoom).
        let zoom = ui_prefs::get(ctx).zoom;
        let pct = (zoom * 100.0).round() as i32;
        let col = if pct == 100 {
            theme::MUTED
        } else {
            theme::CYAN
        };
        let btn = ui
            .add(egui::Button::new(RichText::new(format!("Zoom {pct}%")).size(11.5).color(col)).frame(false))
            .on_hover_text("Make everything smaller or larger (Ctrl + scroll / Ctrl - / Ctrl + / Ctrl 0). Remembered.");
        let popup = ui.make_persistent_id("openrig_zoom_popup");
        if btn.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        egui::popup_above_or_below_widget(
            ui,
            popup,
            &btn,
            egui::AboveOrBelow::Above,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            zoom > ui_prefs::MIN_ZOOM + 0.001,
                            egui::Button::new(RichText::new(" − ").strong()),
                        )
                        .on_hover_text("Smaller (Ctrl −)")
                        .clicked()
                    {
                        ui_prefs::set_zoom(ctx, zoom - 0.1);
                    }
                    if ui
                        .button("100%")
                        .on_hover_text("As the operating system scales it (Ctrl 0)")
                        .clicked()
                    {
                        ui_prefs::set_zoom(ctx, 1.0);
                    }
                    if ui
                        .add_enabled(
                            zoom < ui_prefs::MAX_ZOOM - 0.001,
                            egui::Button::new(RichText::new(" + ").strong()),
                        )
                        .on_hover_text("Larger (Ctrl +)")
                        .clicked()
                    {
                        ui_prefs::set_zoom(ctx, zoom + 0.1);
                    }
                });
            },
        );
    }

    /// "Interface size  −  100 %  +" as a row, finger-sized: the status bar's zoom read-out for a
    /// touch screen's "more" sheet. Remembered like the zoom.
    pub fn show_size_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let zoom = ui_prefs::get(ctx).zoom;
        let pct = (zoom * 100.0).round() as i32;
        let side = crate::layout::get(ctx)
            .target()
            .max(ui.spacing().interact_size.y);
        ui.horizontal(|ui| {
            ui.label("Interface size");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = |ui: &mut egui::Ui, text: &str, enabled: bool| {
                    ui.add_enabled(
                        enabled,
                        egui::Button::new(RichText::new(text).strong())
                            .min_size(egui::vec2(side, side)),
                    )
                };
                if btn(ui, "+", zoom < ui_prefs::MAX_ZOOM - 0.001).clicked() {
                    ui_prefs::set_zoom(ctx, zoom + 0.1);
                }
                let col = if pct == 100 { theme::TEXT } else { theme::CYAN };
                if ui
                    .add(
                        egui::Button::new(RichText::new(format!("{pct}%")).color(col))
                            .frame(false)
                            .min_size(egui::vec2(56.0, side)),
                    )
                    .clicked()
                {
                    ui_prefs::set_zoom(ctx, 1.0);
                }
                if btn(ui, "−", zoom > ui_prefs::MIN_ZOOM + 0.001).clicked() {
                    ui_prefs::set_zoom(ctx, zoom - 0.1);
                }
            });
        });
    }

    fn save_on_exit(&mut self, ctx: &egui::Context) {
        if !self.demo_mode {
            if let Some(ws) = self.window_state.as_ref().filter(|_| self.persist_window) {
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

    /// Android: one or two sentences on how to export a full backup out of the app (e.g. "Open
    /// Backups and tap Export all to save them to Downloads."), shown when an update is signed
    /// with another key than the installed app and the user must reinstall, which deletes the
    /// app's data. `None` uses core's generic advice. Not used on desktop.
    fn update_backup_hint() -> Option<String> {
        None
    }

    /// Optional shutdown hook called right before the window exits.
    fn on_exit(&mut self, _shell: &mut CoreShell) {}

    /// Android's Back button or gesture, when no core modal was open to close. Return `true` if
    /// the app used it (closed its own dialog or menu, left a sub-view); `false` sends the app to
    /// the background (it keeps running, like Home). Called before [`Self::update`] in the frame.
    /// Never called on desktop.
    fn on_back(&mut self, _ctx: &egui::Context, _shell: &mut CoreShell) -> bool {
        false
    }
}

struct OpenRigHost<R: RigModule> {
    shell: CoreShell,
    rig: R,
    ctx: egui::Context,
    /// Screenshot runs only (`OPENRIG_SHOT_PNG`).
    shot: Option<crate::shot::ShotCapture>,
    /// The tap or click that closes a context menu from outside does nothing else (#41).
    menu_guard: crate::menu_guard::OutsideTapGuard,
}

impl<R: RigModule> OpenRigHost<R> {
    /// `persist_window`: remember the window's geometry (desktop).
    fn new(
        cc: &eframe::CreationContext<'_>,
        meta: AppMeta,
        persist_window: bool,
        shot_size: Option<[f32; 2]>,
    ) -> Self {
        theme::apply(&cc.egui_ctx);
        crate::wake::set(&cc.egui_ctx);
        let mut shell = CoreShell::new(meta);
        shell.persist_window = persist_window;
        shell.license_notices = R::license_notices();
        shell
            .license_notices
            .extend(crate::fonts::license_notices());
        shell.updater.set_source_build(R::source_build());
        #[cfg(target_os = "android")]
        shell.updater.set_backup_hint(R::update_backup_hint());
        let rig = R::init(cc, &mut shell);
        // Screenshot (demo) runs use the defaults, plus whatever the scene set (a view switch, say),
        // and never write the file.
        let prefs = if shell.demo_mode {
            ui_prefs::get(&cc.egui_ctx)
        } else {
            UiPrefs::load(&shell.meta.ui_prefs_path())
        };
        shell.ui_prefs_saved = prefs.clone();
        ui_prefs::install(&cc.egui_ctx, prefs);
        if !shell.demo_mode && shell.updater.supported() {
            shell.updater.start_check(cc.egui_ctx.clone(), true);
        }
        let shot = if shell.demo_mode {
            crate::shot::ShotCapture::from_env(shot_size)
        } else {
            None
        };
        shell.capturing = shot.is_some();
        Self {
            shell,
            rig,
            ctx: cc.egui_ctx.clone(),
            shot,
            menu_guard: Default::default(),
        }
    }

    /// Android's Back: an open menu or dropdown (#41), else the top core modal, else the app, else
    /// to the background (never finish).
    #[cfg(target_os = "android")]
    fn handle_back(&mut self, ctx: &egui::Context) {
        if crate::menu_guard::close_menu_on_back(ctx) {
            return;
        }
        if !self.shell.close_top_modal() && !self.rig.on_back(ctx, &mut self.shell) {
            crate::android::back::to_background();
        }
    }
}

impl<R: RigModule> eframe::App for OpenRigHost<R> {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.rig.on_exit(&mut self.shell);
        self.shell.save_on_exit(&self.ctx);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(shot) = self.shot.as_mut() {
            shot.frame(ctx);
        }
        self.shell.begin_frame(ctx);
        #[cfg(target_os = "android")]
        if crate::android::back::take() {
            self.handle_back(ctx);
        }
        self.rig.update(ctx, &mut self.shell);
        self.shell
            .show_modals_with(ctx, |shell| self.rig.before_app_update(shell));
        #[cfg(target_os = "android")]
        crate::android::window::copy_requested(ctx);
    }

    /// On touch, a tap outside a context menu only closes it (#41); on desktop mouse, it closes
    /// the menu and passes the click through. Android: egui's screen is the part left free.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "android")]
        crate::android::insets::apply(ctx, raw_input);
        if let Some(shot) = &self.shot {
            shot.raw_input(raw_input);
        }
        self.menu_guard.filter(ctx, raw_input);
    }

    /// Android: the area under the system bars shows the app's background.
    #[cfg(target_os = "android")]
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

/// Launches any [`RigModule`] inside the standard OpenRig desktop shell.
///
/// Automatically acquires the single-instance guard, restores saved window geometry (unless
/// `viewport_size_override` is provided), applies the OpenRig theme, starts background
/// update checks, and hosts the module's UI + shared modals.
pub fn run_app<R: RigModule>(viewport_size_override: Option<[f32; 2]>) -> eframe::Result {
    let meta = R::meta();
    let _single_instance = if meta.single_instance_mutex.is_empty() {
        None
    } else {
        match single_instance::acquire(&meta.single_instance_mutex, &meta.window_title_match) {
            Some(g) => Some(g),
            None => return Ok(()),
        }
    };

    let mut base_vp = egui::ViewportBuilder::default()
        .with_title(meta.window_title())
        // Screenshot runs may ask for a phone-sized window, below the app's desktop minimum.
        .with_min_inner_size(if viewport_size_override.is_some() {
            [100.0, 100.0]
        } else {
            meta.min_window_size
        });
    if let Some(icon) = R::icon() {
        base_vp = base_vp.with_icon(icon);
    }
    let viewport = if let Some(size) = viewport_size_override {
        base_vp.with_inner_size(size)
    } else {
        window_state::apply_to_viewport(
            base_vp,
            &meta.window_state_path(),
            meta.default_window_size,
        )
    };

    let app_name = meta.product_name.clone();
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        &app_name,
        options,
        Box::new(move |cc| {
            Ok(Box::new(OpenRigHost::<R>::new(
                cc,
                meta,
                true,
                viewport_size_override,
            )))
        }),
    )
}

/// Launches any [`RigModule`] on Android, inside the same shell as [`run_app`]. Call it from the
/// app's `android_main` (see [`crate::android`] for the entry point, the manifest and the Java the
/// APK needs).
///
/// Before the first frame it points the app's data, temp and home folders at its Android storage,
/// starts logcat logging and the crash log, registers the activity with openrig-midi, keeps the
/// screen on and keeps the UI clear of the system bars and cutout. It has no single-instance
/// guard or window geometry (Android owns the window). The updater installs the release's APK for
/// the app (see `updater/android.rs`; the manifest lines are in [`crate::android`]). Back closes
/// the top core modal, else goes to [`RigModule::on_back`], else sends the app to the background.
#[cfg(target_os = "android")]
pub fn run_app_android<R: RigModule>(app: crate::android::AndroidApp) -> eframe::Result {
    let meta = crate::android::start::<R>(&app);
    let app_name = meta.product_name.clone();
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let r = eframe::run_native(
        &app_name,
        options,
        Box::new(move |cc| Ok(Box::new(OpenRigHost::<R>::new(cc, meta, false, None)))),
    );
    if let Err(e) = &r {
        log::error!("eframe: {e}");
    }
    r
}
