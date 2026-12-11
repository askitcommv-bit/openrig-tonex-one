//! Who is calling TONE3000: the app passes this in (as `openrig_core::AppMeta` carries it), so
//! this crate names no product itself.

/// The calling app's identity.
///
/// ```
/// let app = pod_tone3000::AppInfo::new(
///     "OpenRig Standalone",
///     format!("OpenRig-Standalone/{}", env!("CARGO_PKG_VERSION")),
///     "fun.askit.openrig.standalone",
/// );
/// assert_eq!(pod_tone3000::crypto::Vault::for_app(&app).service(), "fun.askit.openrig.standalone.tone3000");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// Display name (`AppMeta::product_name`): the browser's "Back to …" page after signing
    /// in, and the label of the saved sign-in in the Keychain / desktop keyring.
    pub name: String,
    /// HTTP `User-Agent` for every TONE3000 request (`AppMeta::user_agent`).
    pub user_agent: String,
    /// Reverse-DNS id of the app. The saved sign-in lives in the macOS Keychain / Secret
    /// Service under `<vault_id>.tone3000`, so each app keeps (and signs out of) its own.
    pub vault_id: String,
    /// A link that brings the app back to the front (Android: `openrig_core::platform::app_link`).
    /// The browser's "Back to …" page after signing in follows it at once and offers it as a
    /// button. `None` (desktop): the page just says the tab can be closed.
    pub return_link: Option<String>,
}

impl AppInfo {
    /// The neutral defaults, used by the constructors that take no `AppInfo`. Their vault name
    /// (`fun.askit.openrig.tone3000`, label "OpenRig · TONE3000 sign-in") is the one apps used
    /// before `AppInfo` existed, so a saved sign-in made with them is still found.
    pub const GENERIC_NAME: &'static str = "OpenRig";
    pub const GENERIC_VAULT_ID: &'static str = "fun.askit.openrig";

    pub fn new(name: impl Into<String>, user_agent: impl Into<String>, vault_id: impl Into<String>) -> AppInfo {
        AppInfo { name: name.into(), user_agent: user_agent.into(), vault_id: vault_id.into(), return_link: None }
    }

    /// The same app, its "Back to …" page leading back through `link` ([`AppInfo::return_link`]).
    pub fn with_return_link(mut self, link: Option<String>) -> AppInfo {
        self.return_link = link;
        self
    }

    /// "OpenRig", user agent `OpenRig/<this crate's version>`, vault `fun.askit.openrig`.
    pub fn generic() -> AppInfo {
        AppInfo::new(Self::GENERIC_NAME, crate::http::DEFAULT_USER_AGENT, Self::GENERIC_VAULT_ID)
    }
}

impl Default for AppInfo {
    fn default() -> AppInfo {
        AppInfo::generic()
    }
}
