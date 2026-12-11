//! What an OpenRig app asks the operating system for: open a web page, show a folder, and (on
//! Android) HTTP. One call per need, the right mechanism per OS:
//!
//! | | Windows | macOS | Linux | Android |
//! |---|---|---|---|---|
//! | [`open_url`] | `cmd /C start` | `open` | `xdg-open` | `ACTION_VIEW` intent |
//! | [`open_folder`] | Explorer | Finder | `xdg-open` | the Files app at the app's own files (see [`crate::android`]) |
//! | [`http`] | — (WinHTTP in `support` / `updater`) | — (`curl`) | — (`curl`) | `HttpURLConnection` |
//! | [`window`], [`haptic`], [`share_text`], [`motion`] | — | — | — | `OpenRigWindow`, `OpenRigShare`, `OpenRigMotion` |
//! | [`prompt`] | — (an egui field) | — | — | Android's text dialog (`OpenRigPrompt`) |
//! | [`vault`] | — (the app's own: DPAPI, …) | — | — | Android Keystore (`OpenRigVault`) |
//! | [`take_links`], [`app_link`] | — | — | — | `VIEW` of the app's scheme (`OpenRigLinks`) |
//!
//! Every call here returns at once; nothing waits on the OS on the caller's thread except
//! [`http`]'s and [`vault`]'s, which are for worker threads.

use std::path::Path;

#[cfg(target_os = "android")]
pub mod http;
pub mod motion;
pub mod prompt;
pub mod vault;
pub mod window;

/// A haptic pulse ([`haptic`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Haptic {
    /// A light tick (a key, a pad).
    Tick,
    /// A firmer click (a mode change, a confirmed action).
    Click,
}

/// A haptic pulse; returns at once. Android only (the manifest needs `VIBRATE`); nothing on
/// desktop.
pub fn haptic(h: Haptic) {
    #[cfg(target_os = "android")]
    crate::android::window::haptic(h);
    #[cfg(not(target_os = "android"))]
    let _ = h;
}

/// Shares plain text through Android's share sheet, `subject` as its title. `false` where there's
/// no share sheet (desktop, or an APK with older core Java): offer a save or copy instead.
pub fn share_text(subject: &str, text: &str) -> bool {
    #[cfg(target_os = "android")]
    return crate::android::window::share_text(subject, text);
    #[cfg(not(target_os = "android"))]
    {
        let _ = (subject, text);
        false
    }
}

/// Opens `url` in the default browser. Returns at once; a failure is logged, not reported
/// (there's nothing useful the caller can do about a missing browser). The log names the URL's
/// scheme and host only: a query can carry keys.
pub fn open_url(url: &str) {
    imp::open_url(url)
}

/// `url` without its path, query and fragment (`https://host`), for logs.
pub fn url_for_log(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let end = url[after_scheme..].find(['/', '?', '#']).map_or(url.len(), |i| after_scheme + i);
    &url[..end]
}

/// A link a web page can use to bring the app back to the front (an `intent://` URL for the
/// app's own scheme, its package name), carrying `path` (`"tone3000/done"`), which arrives in
/// [`take_links`] as `<package>://<path>`. The manifest needs the intent filter on the activity:
/// `<intent-filter><action android:name="android.intent.action.VIEW" /><category
/// android:name="android.intent.category.DEFAULT" /><category
/// android:name="android.intent.category.BROWSABLE" /><data android:scheme="<package>"
/// /></intent-filter>`. `None` on desktop, or with older core Java in the APK.
pub fn app_link(path: &str) -> Option<String> {
    #[cfg(target_os = "android")]
    {
        if !crate::android::links::available() {
            return None;
        }
        let pkg = crate::android::links::package()?;
        Some(format!("intent://{path}#Intent;scheme={pkg};package={pkg};end"))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = path;
        None
    }
}

/// Links into the app that came in since the last call ([`app_link`]), oldest first, as
/// `<package>://<path>`. Always empty on desktop. Call it every frame (opening such a link already
/// brings the app to the front; this says which one it was).
pub fn take_links() -> Vec<String> {
    #[cfg(target_os = "android")]
    return crate::android::links::take();
    #[cfg(not(target_os = "android"))]
    Vec::new()
}

/// Shows the folder `path` in the system file manager.
///
/// On Android this opens the system Files app at the app's own files, which core shows there as
/// a storage location named after the product (`OpenRigDocuments`); `path` must be inside the
/// app's data folder. Best effort: the error says why it can't (path outside the app's files, or
/// the app's manifest lacks the provider); a Files app that ignores the request is not seen.
pub fn open_folder(path: &Path) -> Result<(), String> {
    imp::open_folder(path)
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    pub fn open_url(url: &str) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd.exe")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    pub fn open_folder(path: &Path) -> Result<(), String> {
        std::process::Command::new("explorer.exe").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(all(not(windows), not(target_os = "android")))]
mod imp {
    use std::path::Path;

    #[cfg(target_os = "macos")]
    const OPENER: &str = "open";
    #[cfg(not(target_os = "macos"))]
    const OPENER: &str = "xdg-open";

    pub fn open_url(url: &str) {
        let _ = std::process::Command::new(OPENER).arg(url).spawn();
    }

    pub fn open_folder(path: &Path) -> Result<(), String> {
        std::process::Command::new(OPENER).arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "android")]
mod imp {
    pub use crate::android::documents::open_folder;
    pub use crate::android::intents::open_url;
}

#[cfg(test)]
mod tests {
    #[test]
    fn logged_urls_keep_scheme_and_host_only() {
        assert_eq!(super::url_for_log("https://www.tone3000.com/api/v1/oauth/authorize?client_id=t3k_pub_x"), "https://www.tone3000.com");
        assert_eq!(super::url_for_log("http://127.0.0.1:9?code=1"), "http://127.0.0.1:9");
        assert_eq!(super::url_for_log("intent://tone3000#Intent;end"), "intent://tone3000");
        assert_eq!(super::url_for_log("example.com/x"), "example.com");
    }
}
