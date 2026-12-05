//! Product identity & attribution metadata for any OpenRig desktop application.
//!
//! Hardware-specific apps (e.g. OpenRig for ToneX One, OpenRig for POD HD Pro) supply an
//! [`AppMeta`] instance so the core shell, updater, support modal, window persistence, and
//! single-instance guard stay 100% hardware-agnostic.

use std::path::PathBuf;

use crate::store;

/// A single attribution bullet rendered in the **About & Credits** card of the Support modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditEntry {
    pub name: String,
    pub url: String,
    pub description: String,
}

impl CreditEntry {
    pub fn new(
        name: impl Into<String>,
        url: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            description: description.into(),
        }
    }
}

/// Compact inline credit link rendered on the one-time sidebar Welcome card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeCreditLink {
    pub label: String,
    pub url: String,
    pub hover: String,
}

impl WelcomeCreditLink {
    pub fn new(
        label: impl Into<String>,
        url: impl Into<String>,
        hover: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            url: url.into(),
            hover: hover.into(),
        }
    }
}

/// Full third-party or project license text shown in the Support & About modal's
/// collapsible **Licenses** viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseNotice {
    pub title: String,
    pub text: String,
}

impl LicenseNotice {
    pub fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
        }
    }
}

/// Complete identity and configuration for an OpenRig desktop application.
#[derive(Debug, Clone)]
pub struct AppMeta {
    /// Full display name (e.g. `"OpenRig for ToneX One"`, `"OpenRig for POD HD Pro"`).
    pub product_name: String,
    /// Short target suffix shown beside the bold `"OpenRig"` brand in the top bar
    /// (e.g. `"for ToneX One"`, `"for POD HD Pro"`, or `""` for generic OpenRig).
    pub target_subtitle: String,
    /// Semver string without leading `v` (usually `env!("CARGO_PKG_VERSION")`).
    pub version: String,
    /// Default GitHub `owner/repo` slug for releases auto-updating (overridable via `OPENRIG_UPDATE_REPO`).
    pub github_repo: String,
    /// Filename prefix used to detect versioned portable `.exe` binaries for clean in-place swap
    /// (e.g. `"OpenRig-for-ToneX-One-v"`, `"OpenRig-for-POD-HD-Pro-v"`).
    pub exe_prefix: String,
    /// HTTP User-Agent string sent to GitHub Releases and askit.fun APIs.
    pub user_agent: String,
    /// OS named mutex for single-instance enforcement (Windows `Local\...`).
    pub single_instance_mutex: String,
    /// Substring matched against existing top-level window titles when focusing an already-running instance.
    pub window_title_match: String,
    /// Subdirectory name under `%APPDATA%` / `$XDG_DATA_HOME` for persistent user data.
    pub data_dir_name: String,
    /// Filename inside the data directory storing persisted window geometry.
    pub window_state_file: String,
    /// Minimum window inner size `[width, height]`.
    pub min_window_size: [f32; 2],
    /// Default window inner size `[width, height]` on first launch.
    pub default_window_size: [f32; 2],
    /// Upstream open-source project credits shown in the Support & About modal.
    pub credits: Vec<CreditEntry>,
    /// Compact upstream credit links shown on the one-time Welcome card (optional).
    pub welcome_credits: Vec<WelcomeCreditLink>,
    /// Footer attribution/disclaimer line in the About & Credits box.
    pub credits_footer: String,
}

impl AppMeta {
    /// Creates a clean generic OpenRig Core default metadata bundle (zero pedal-specific values).
    pub fn generic(version: impl Into<String>) -> Self {
        let ver = version.into();
        Self {
            product_name: "OpenRig".into(),
            target_subtitle: "Core".into(),
            user_agent: format!("OpenRig/{ver}"),
            version: ver,
            github_repo: "askitcommv-bit/openrig".into(),
            exe_prefix: "OpenRig-v".into(),
            single_instance_mutex: "Local\\OpenRigCore_SingleInstance_v1".into(),
            window_title_match: "OpenRig".into(),
            data_dir_name: "openrig".into(),
            window_state_file: "openrig_window_state.json".into(),
            min_window_size: [900.0, 560.0],
            default_window_size: [1280.0, 800.0],
            credits: Vec::new(),
            welcome_credits: Vec::new(),
            credits_footer: "Built with egui/eframe, serde, and windows-rs. Independent MIT open-source software by askit.fun.".into(),
        }
    }

    /// Formatted version label with leading `v` (e.g. `"v1.2.5"`).
    pub fn version_tag(&self) -> String {
        if self.version.starts_with('v') || self.version.starts_with('V') {
            self.version.clone()
        } else {
            format!("v{}", self.version)
        }
    }

    /// Full OS window title (e.g. `"OpenRig for ToneX One v1.2.5 — by askit.fun"`).
    pub fn window_title(&self) -> String {
        format!("{} {} — by askit.fun", self.product_name, self.version_tag())
    }

    /// Root per-user data directory for this application.
    pub fn data_dir(&self) -> PathBuf {
        store::data_dir_for(&self.data_dir_name)
    }

    /// Path to the persisted window geometry JSON file.
    pub fn window_state_path(&self) -> PathBuf {
        self.data_dir().join(&self.window_state_file)
    }

    /// Path to the remembered UI choices (zoom, chain / settings divider, folded panels), next
    /// to the window geometry and named after it (`x.json` → `x.ui.json`).
    pub fn ui_prefs_path(&self) -> PathBuf {
        self.window_state_path().with_extension("ui.json")
    }

    /// This app's key on askit.fun's shared OpenRig support page, read from its repository name
    /// (`openrig-tonex-one` → `tonexone`, `openrig-standalone` → `standalone`,
    /// `openrig-pod-hd-pro` → `podhdpro`), so a supporter is recorded under the app they came from.
    /// Empty for generic OpenRig (no `openrig-<app>` repository).
    pub fn support_app_key(&self) -> String {
        let repo = self.github_repo.rsplit('/').next().unwrap_or("");
        repo.strip_prefix("openrig-")
            .map(|app| {
                app.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_app_key_follows_the_repository() {
        let mut meta = AppMeta::generic("1.0.0");
        assert_eq!(meta.support_app_key(), "");
        for (repo, key) in [
            ("askitcommv-bit/openrig-tonex-one", "tonexone"),
            ("askitcommv-bit/openrig-standalone", "standalone"),
            ("askitcommv-bit/openrig-pod-hd-pro", "podhdpro"),
            ("someone/fork", ""),
        ] {
            meta.github_repo = repo.into();
            assert_eq!(meta.support_app_key(), key, "{repo}");
        }
    }
}
