//! What the Android updater decides, without Android: which APK of a release is this app's, how
//! Android builds compare, how they are named, and what an installer failure means to the user.
//! Built for Android and for tests (so it is tested on desktop), never into a desktop app.
//!
//! An Android build is named `<exe_prefix><MAJOR.MINOR.PATCH>.apk` (for example
//! `OpenRig-v2.0.0.apk`), with versionCode `MAJOR·10⁷ + MINOR·10⁵ + PATCH·10³`. Legacy
//! `<exe_prefix><MAJOR.MINOR.PATCH>-android.<N>.apk` assets are also accepted so older installs
//! upgrade smoothly.

use serde::{Deserialize, Serialize};

use super::{parse_semver, GhAsset, GhRelease, ReleaseInfo};

/// One Android build: the release version plus the Android build number `N`. Orders by version,
/// then build, which is the versionCode order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AndroidVersion {
    pub version: (u32, u32, u32),
    pub build: u32,
}

impl AndroidVersion {
    /// Reads `MAJOR·10⁷ + MINOR·10⁵ + PATCH·10³ + N`. `None` for a code that isn't one.
    pub fn from_version_code(code: i64) -> Option<Self> {
        if code <= 0 {
            return None;
        }
        Some(Self {
            version: (
                (code / 10_000_000) as u32,
                (code / 100_000 % 100) as u32,
                (code / 1_000 % 100) as u32,
            ),
            build: (code % 1_000) as u32,
        })
    }

    pub fn version_code(&self) -> i64 {
        let (major, minor, patch) = self.version;
        major as i64 * 10_000_000 + minor as i64 * 100_000 + patch as i64 * 1_000 + self.build as i64
    }

    /// `v1.4.91` (or legacy `v1.4.81-android.3` when `build > 0`).
    pub fn label(&self) -> String {
        let (major, minor, patch) = self.version;
        if self.build == 0 {
            format!("v{major}.{minor}.{patch}")
        } else {
            format!("v{major}.{minor}.{patch}-android.{}", self.build)
        }
    }
}

/// The running app's Android build: the app's version (`AppMeta::version`) with the build number
/// from its installed versionCode. Build 0 when the versionCode is unknown or belongs to another
/// version (a hand-made build), so any published build of that version counts as newer.
pub fn installed(app_version: &str, version_code: Option<i64>) -> AndroidVersion {
    let version = parse_semver(app_version).unwrap_or((0, 0, 0));
    match version_code.and_then(AndroidVersion::from_version_code) {
        Some(code) if code.version == version => code,
        _ => AndroidVersion { version, build: 0 },
    }
}

/// The build number `N` if `name` is this app's APK for `version`:
/// - `<exe_prefix><version>.apk` -> `Some(0)`
/// - legacy `<exe_prefix><version>-android.<N>.apk` -> `Some(N)`
/// (letter case ignored), else `None`.
pub fn apk_build(name: &str, exe_prefix: &str, version: (u32, u32, u32)) -> Option<u32> {
    let (major, minor, patch) = version;
    let low = name.to_ascii_lowercase();
    let plain = format!("{exe_prefix}{major}.{minor}.{patch}.apk").to_ascii_lowercase();
    if low == plain {
        return Some(0);
    }
    let legacy = format!("{exe_prefix}{major}.{minor}.{patch}-android.").to_ascii_lowercase();
    let digits = low.strip_prefix(&legacy)?.strip_suffix(".apk")?;
    // Up to 3 digits: N is the versionCode's last three.
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// This app's APK among a release's assets, the highest build if there are several.
pub(super) fn pick_apk<'a>(
    assets: &'a [GhAsset],
    exe_prefix: &str,
    version: (u32, u32, u32),
) -> Option<(&'a GhAsset, u32)> {
    assets
        .iter()
        .filter_map(|a| apk_build(&a.name, exe_prefix, version).map(|n| (a, n)))
        .max_by_key(|&(_, n)| n)
}

/// The APK's checksum: exactly `<apk name>.sha256` (letter case ignored), nothing looser.
pub(super) fn sha256_asset<'a>(assets: &'a [GhAsset], apk_name: &str) -> Option<&'a GhAsset> {
    let want = format!("{apk_name}.sha256").to_ascii_lowercase();
    assets.iter().find(|a| a.name.to_ascii_lowercase() == want)
}

/// What a release means for the running Android build.
#[derive(Debug, Clone)]
pub(super) enum Decision {
    UpToDate { note: Option<String> },
    Available(ReleaseInfo),
}

/// Compares the latest release with the installed build. A newer release without an APK for this
/// app is "up to date" with a note (its Android build isn't out yet).
pub(super) fn decide(
    rel: GhRelease,
    slug: &str,
    exe_prefix: &str,
    installed: AndroidVersion,
) -> Result<Decision, String> {
    let version = parse_semver(&rel.tag_name)
        .ok_or_else(|| format!("Unrecognized release tag version: {}", rel.tag_name))?;
    let Some((apk, build)) = pick_apk(&rel.assets, exe_prefix, version) else {
        let note = (version > installed.version).then(|| {
            let (major, minor, patch) = version;
            format!("v{major}.{minor}.{patch} has no Android build yet.")
        });
        return Ok(Decision::UpToDate { note });
    };
    if (AndroidVersion { version, build }) <= installed {
        return Ok(Decision::UpToDate { note: None });
    }
    let html_url = if rel.html_url.is_empty() {
        format!("https://github.com/{slug}/releases/tag/{}", rel.tag_name)
    } else {
        rel.html_url.clone()
    };
    Ok(Decision::Available(ReleaseInfo {
        version,
        notes: rel.body.clone().unwrap_or_default().trim().to_string(),
        html_url,
        asset_name: apk.name.clone(),
        asset_url: apk.browser_download_url.clone(),
        asset_size: apk.size,
        sha256_url: sha256_asset(&rel.assets, &apk.name).map(|a| a.browser_download_url.clone()),
        tag: rel.tag_name,
    }))
}

/// The release's Android build, if its asset is this app's APK.
pub fn release_build(info: &ReleaseInfo, exe_prefix: &str) -> Option<AndroidVersion> {
    apk_build(&info.asset_name, exe_prefix, info.version).map(|build| AndroidVersion { version: info.version, build })
}

/// How the updater window names a release: its full Android version (`v1.4.81-android.3`).
pub fn window_label(info: &ReleaseInfo, exe_prefix: &str) -> String {
    release_build(info, exe_prefix).map_or_else(|| info.tag.clone(), |v| v.label())
}

/// How the status bar names a release: the tag (`v1.4.82`), with the build only when the version
/// is the installed one (a rebuild: `v1.4.81-android.3`), so it never reads like the current version.
pub fn status_label(info: &ReleaseInfo, exe_prefix: &str, installed_version: (u32, u32, u32)) -> String {
    if info.version == installed_version {
        window_label(info, exe_prefix)
    } else {
        info.tag.clone()
    }
}

/// A downloaded and verified APK, kept in the cache with this record next to it, so an install
/// can go on after the app was restarted (Android 11 restarts it when "Install unknown apps" is
/// granted) and the next start knows an update went in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedApk {
    pub tag: String,
    pub version: (u32, u32, u32),
    pub notes: String,
    pub html_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_url: Option<String>,
    /// The verified SHA-256 (hex) of the APK.
    pub sha256: String,
    /// The APK's versionCode, as Android read it.
    pub version_code: i64,
}

impl CachedApk {
    pub fn new(info: &ReleaseInfo, sha256: String, version_code: i64) -> Self {
        Self {
            tag: info.tag.clone(),
            version: info.version,
            notes: info.notes.clone(),
            html_url: info.html_url.clone(),
            asset_name: info.asset_name.clone(),
            asset_url: info.asset_url.clone(),
            asset_size: info.asset_size,
            sha256_url: info.sha256_url.clone(),
            sha256,
            version_code,
        }
    }

    pub fn info(&self) -> ReleaseInfo {
        ReleaseInfo {
            tag: self.tag.clone(),
            version: self.version,
            notes: self.notes.clone(),
            html_url: self.html_url.clone(),
            asset_name: self.asset_name.clone(),
            asset_url: self.asset_url.clone(),
            asset_size: self.asset_size,
            sha256_url: self.sha256_url.clone(),
        }
    }

    /// The installed build's name once this APK is in (`v1.4.81-android.3`).
    pub fn label(&self) -> String {
        AndroidVersion::from_version_code(self.version_code).map_or_else(|| self.tag.clone(), |v| v.label())
    }
}

/// `PackageInstaller.STATUS_*` (and `-1`, `STATUS_PENDING_USER_ACTION`).
pub mod status {
    pub const PENDING_USER_ACTION: i32 = -1;
    pub const SUCCESS: i32 = 0;
    pub const FAILURE: i32 = 1;
    pub const BLOCKED: i32 = 2;
    pub const ABORTED: i32 = 3;
    pub const INVALID: i32 = 4;
    pub const CONFLICT: i32 = 5;
    pub const STORAGE: i32 = 6;
    pub const INCOMPATIBLE: i32 = 7;
    pub const TIMEOUT: i32 = 8;
}

/// Who an app is to the user, for messages.
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub product: String,
    /// The Android package (`fun.askit.openrig.tonexone`).
    pub package: String,
    /// The app's own words on exporting a full backup (`RigModule::update_backup_hint`).
    pub backup_hint: Option<String>,
}

/// Title and text for "the update is signed with another key than the installed app".
pub fn signature_mismatch(names: &Names) -> (String, String) {
    let package = if names.package.is_empty() { "<package>" } else { names.package.as_str() };
    let backup = names.backup_hint.clone().unwrap_or_else(|| {
        "Export a full backup to a place outside the app first (for example Downloads, through the app's backup export).".to_string()
    });
    (
        "This update is signed with a different key".to_string(),
        format!(
            "The installed {product} and this update were signed with different keys (for example, a test build is installed), so Android won't update it in place. Nothing was changed.\n\n\
             To move to the GitHub release you have to uninstall this copy first, and uninstalling deletes everything the app keeps on this device: settings, setlists and auto-backups (Android/data/{package}). {backup} Then uninstall, and install the APK from GitHub.",
            product = names.product,
        ),
    )
}

/// Title and text for an installer result that isn't success, pending or cancelled.
pub fn install_failure(status: i32, message: Option<&str>, names: &Names) -> (String, String) {
    let detail = message.map(str::trim).filter(|m| !m.is_empty());
    let with_detail = |text: &str| match detail {
        Some(d) => format!("{text}\n\nAndroid says: {d}"),
        None => text.to_string(),
    };
    let low = detail.unwrap_or("").to_ascii_lowercase();
    let signature = low.contains("signature") || low.contains("update_incompatible");
    match status {
        status::CONFLICT | status::INCOMPATIBLE if signature => signature_mismatch(names),
        status::CONFLICT => (
            "Android refused the update".into(),
            with_detail("It conflicts with the installed app. Nothing was changed."),
        ),
        status::INCOMPATIBLE => (
            "This update doesn't fit this device".into(),
            with_detail("Android reports it as incompatible (Android version or processor). Nothing was changed."),
        ),
        status::STORAGE => (
            "Not enough storage".into(),
            with_detail("Free some space on the device, then try again."),
        ),
        status::BLOCKED => (
            "Android blocked the update".into(),
            with_detail("A device policy or another app stopped it. Nothing was changed."),
        ),
        status::INVALID => (
            "Android says the update file is invalid".into(),
            with_detail("Nothing was changed. Try again; if it keeps failing, download the APK from GitHub."),
        ),
        status::TIMEOUT => (
            "The update timed out".into(),
            with_detail("Android took too long to install it. Nothing was changed; try again."),
        ),
        _ => ("The update wasn't installed".into(), with_detail("Nothing was changed; try again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "OpenRig-for-ToneX-One-v";

    fn asset(name: &str) -> GhAsset {
        GhAsset { name: name.into(), browser_download_url: format!("https://example.com/{name}"), size: 1234 }
    }

    fn release(tag: &str, names: &[&str]) -> GhRelease {
        GhRelease {
            tag_name: tag.into(),
            body: Some(" notes ".into()),
            html_url: String::new(),
            assets: names.iter().map(|n| asset(n)).collect(),
        }
    }

    fn v(major: u32, minor: u32, patch: u32, build: u32) -> AndroidVersion {
        AndroidVersion { version: (major, minor, patch), build }
    }

    #[test]
    fn version_codes_round_trip_and_order() {
        assert_eq!(v(1, 4, 81, 3).version_code(), 10_481_003);
        assert_eq!(AndroidVersion::from_version_code(10_481_003), Some(v(1, 4, 81, 3)));
        assert_eq!(AndroidVersion::from_version_code(0), None);
        assert_eq!(AndroidVersion::from_version_code(-5), None);
        assert_eq!(v(12, 99, 99, 999).version_code(), 129_999_999);
        assert_eq!(AndroidVersion::from_version_code(129_999_999), Some(v(12, 99, 99, 999)));
        // Ordering is versionCode ordering.
        assert!(v(1, 4, 81, 3) > v(1, 4, 81, 2));
        assert!(v(1, 4, 82, 1) > v(1, 4, 81, 999));
        assert!(v(2, 0, 0, 1) > v(1, 99, 99, 999));
        for (a, b) in [(v(1, 4, 81, 3), v(1, 4, 81, 2)), (v(1, 5, 0, 1), v(1, 4, 99, 9))] {
            assert_eq!(a > b, a.version_code() > b.version_code());
        }
        assert_eq!(v(1, 4, 81, 0).label(), "v1.4.81");
        assert_eq!(v(1, 4, 81, 3).label(), "v1.4.81-android.3");
    }

    #[test]
    fn installed_build_comes_from_a_matching_version_code() {
        assert_eq!(installed("1.4.81", Some(10_481_002)), v(1, 4, 81, 2));
        // A versionCode of another version (hand-made build) or none: build 0.
        assert_eq!(installed("1.4.81", Some(10_480_007)), v(1, 4, 81, 0));
        assert_eq!(installed("1.4.81", None), v(1, 4, 81, 0));
        assert_eq!(installed("v1.4.81", Some(10_481_005)), v(1, 4, 81, 5));
    }

    #[test]
    fn apk_names_match_exactly() {
        let ver = (1, 4, 81);
        assert_eq!(apk_build("OpenRig-for-ToneX-One-v1.4.81.apk", PREFIX, ver), Some(0));
        assert_eq!(apk_build("openrig-for-tonex-one-V1.4.81.APK", PREFIX, ver), Some(0));
        assert_eq!(apk_build("OpenRig-for-ToneX-One-v1.4.81-android.3.apk", PREFIX, ver), Some(3));
        assert_eq!(apk_build("openrig-for-tonex-one-V1.4.81-ANDROID.12.APK", PREFIX, ver), Some(12));
        assert_eq!(apk_build("OpenRig-for-ToneX-One-v1.4.81-android.999.apk", PREFIX, ver), Some(999));
        for bad in [
            "OpenRig-for-ToneX-One-v1.4.81-android.1000.apk", // beyond the versionCode's 3 digits
            "OpenRig-for-ToneX-One-v1.4.81-android..apk",
            "OpenRig-for-ToneX-One-v1.4.81-android.3.apk.sha256",
            "OpenRig-for-ToneX-One-v1.4.81.apk.sha256",
            "OpenRig-for-ToneX-One-v1.4.81-android.3a.apk",
            "OpenRig-for-ToneX-One-v1.4.80-android.3.apk", // another version than the tag
            "OpenRig-for-ToneX-One-v1.4.80.apk", // another version than the tag
            "OpenRig-for-ToneX-One-v1.4.81.exe",
            "OpenRig-for-POD-HD-Pro-v1.4.81-android.3.apk", // another app
            "OpenRig-for-POD-HD-Pro-v1.4.81.apk", // another app
            "x-OpenRig-for-ToneX-One-v1.4.81-android.3.apk",
        ] {
            assert_eq!(apk_build(bad, PREFIX, ver), None, "{bad}");
        }
    }

    #[test]
    fn the_highest_build_and_its_exact_checksum_are_picked() {
        let assets: Vec<GhAsset> = [
            "OpenRig-for-ToneX-One-v1.4.81.exe",
            "OpenRig-for-ToneX-One-v1.4.81.exe.sha256",
            "OpenRig-for-ToneX-One-v1.4.81-android.2.apk",
            "OpenRig-for-ToneX-One-v1.4.81-android.10.apk",
            "OpenRig-for-ToneX-One-v1.4.81-android.9.apk",
            "OpenRig-for-ToneX-One-v1.4.81-android.9.apk.sha256",
            "OpenRig-for-ToneX-One-v1.4.81-android.10.sha256", // not the exact name
            "SHA256SUMS.txt",
        ]
        .iter()
        .map(|n| asset(n))
        .collect();
        let (apk, n) = pick_apk(&assets, PREFIX, (1, 4, 81)).unwrap();
        assert_eq!((apk.name.as_str(), n), ("OpenRig-for-ToneX-One-v1.4.81-android.10.apk", 10));
        assert!(sha256_asset(&assets, &apk.name).is_none());
        assert_eq!(
            sha256_asset(&assets, "OpenRig-for-ToneX-One-v1.4.81-android.9.apk").unwrap().name,
            "OpenRig-for-ToneX-One-v1.4.81-android.9.apk.sha256"
        );
        assert!(pick_apk(&assets, PREFIX, (1, 4, 82)).is_none());
    }

    #[test]
    fn decisions_compare_version_then_build() {
        let names = ["OpenRig-for-ToneX-One-v1.4.81-android.3.apk", "OpenRig-for-ToneX-One-v1.4.81-android.3.apk.sha256"];
        let slug = "askitcommv-bit/openrig-tonex-one";
        let available = |installed| match decide(release("v1.4.81", &names), slug, PREFIX, installed).unwrap() {
            Decision::Available(info) => Some(info),
            Decision::UpToDate { note } => {
                assert_eq!(note, None);
                None
            }
        };
        // Same version, older build: a rebuild to install.
        let info = available(v(1, 4, 81, 2)).expect("newer build");
        assert_eq!(info.asset_name, names[0]);
        assert_eq!(info.sha256_url.as_deref(), Some("https://example.com/OpenRig-for-ToneX-One-v1.4.81-android.3.apk.sha256"));
        assert_eq!(info.html_url, "https://github.com/askitcommv-bit/openrig-tonex-one/releases/tag/v1.4.81");
        assert_eq!(info.notes, "notes");
        assert_eq!(info.version, (1, 4, 81));
        // Older version: available. Same build or newer installed: up to date.
        assert!(available(v(1, 4, 80, 7)).is_some());
        assert!(available(v(1, 4, 81, 3)).is_none());
        assert!(available(v(1, 4, 81, 4)).is_none());
        assert!(available(v(1, 4, 82, 1)).is_none());

        // Plain <prefix><version>.apk upgrades seamlessly from a legacy -android.N install.
        let plain = ["OpenRig-for-ToneX-One-v1.4.91.apk", "OpenRig-for-ToneX-One-v1.4.91.apk.sha256"];
        match decide(release("v1.4.91", &plain), slug, PREFIX, v(1, 4, 90, 1)).unwrap() {
            Decision::Available(info) => {
                assert_eq!(info.asset_name, "OpenRig-for-ToneX-One-v1.4.91.apk");
                assert_eq!(window_label(&info, PREFIX), "v1.4.91");
            }
            other => panic!("expected Available, got {other:?}"),
        }
        assert!(matches!(
            decide(release("v1.4.91", &plain), slug, PREFIX, v(1, 4, 91, 0)).unwrap(),
            Decision::UpToDate { note: None }
        ));
    }

    #[test]
    fn a_release_without_this_apps_apk_is_up_to_date_with_a_note() {
        let rel = release("v1.4.82", &["OpenRig-for-ToneX-One-v1.4.82.exe", "OpenRig-for-POD-HD-Pro-v1.4.82-android.1.apk"]);
        match decide(rel, "o/r", PREFIX, v(1, 4, 81, 3)).unwrap() {
            Decision::UpToDate { note } => assert_eq!(note.as_deref(), Some("v1.4.82 has no Android build yet.")),
            other => panic!("{other:?}"),
        }
        // The installed version itself without an APK: no note.
        match decide(release("v1.4.81", &[]), "o/r", PREFIX, v(1, 4, 81, 3)).unwrap() {
            Decision::UpToDate { note } => assert_eq!(note, None),
            other => panic!("{other:?}"),
        }
        assert!(decide(release("nightly", &[]), "o/r", PREFIX, v(1, 4, 81, 3)).is_err());
    }

    #[test]
    fn a_missing_checksum_is_left_for_the_install_step_to_refuse() {
        let rel = release("v1.4.82", &["OpenRig-for-ToneX-One-v1.4.82-android.1.apk"]);
        match decide(rel, "o/r", PREFIX, v(1, 4, 81, 3)).unwrap() {
            Decision::Available(info) => assert_eq!(info.sha256_url, None),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn labels_show_the_build_where_it_matters() {
        let info = |tag: &str, version, asset: &str| ReleaseInfo {
            tag: tag.into(),
            version,
            notes: String::new(),
            html_url: String::new(),
            asset_name: asset.into(),
            asset_url: String::new(),
            asset_size: 0,
            sha256_url: None,
        };
        let rebuild = info("v1.4.81", (1, 4, 81), "OpenRig-for-ToneX-One-v1.4.81-android.3.apk");
        let newer = info("v1.4.82", (1, 4, 82), "OpenRig-for-ToneX-One-v1.4.82-android.1.apk");
        assert_eq!(window_label(&rebuild, PREFIX), "v1.4.81-android.3");
        assert_eq!(window_label(&newer, PREFIX), "v1.4.82-android.1");
        assert_eq!(status_label(&rebuild, PREFIX, (1, 4, 81)), "v1.4.81-android.3");
        assert_eq!(status_label(&newer, PREFIX, (1, 4, 81)), "v1.4.82");
        assert_eq!(release_build(&newer, PREFIX), Some(v(1, 4, 82, 1)));
        let cached = CachedApk::new(&newer, "ab".repeat(32), 10_482_001);
        assert_eq!(cached.info().asset_name, newer.asset_name);
        assert_eq!(cached.label(), "v1.4.82-android.1");
        let json = serde_json::to_string(&cached).unwrap();
        assert_eq!(serde_json::from_str::<CachedApk>(&json).unwrap(), cached);
    }

    #[test]
    fn installer_failures_read_plainly() {
        let names = Names { product: "OpenRig for ToneX One".into(), package: "fun.askit.openrig.tonexone".into(), backup_hint: None };
        let sig = "INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package fun.askit.openrig.tonexone signatures do not match newer version; ignoring!";
        let (title, text) = install_failure(status::CONFLICT, Some(sig), &names);
        assert_eq!(title, "This update is signed with a different key");
        assert!(text.contains("Android/data/fun.askit.openrig.tonexone"));
        assert!(text.contains("settings, setlists and auto-backups"));
        assert!(text.contains("Downloads"));
        let hinted = Names { backup_hint: Some("Use Backups → Export all.".into()), ..names.clone() };
        assert!(signature_mismatch(&hinted).1.contains("Use Backups → Export all."));
        let (title, text) = install_failure(status::STORAGE, Some("INSTALL_FAILED_INSUFFICIENT_STORAGE"), &names);
        assert_eq!(title, "Not enough storage");
        assert!(text.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE"));
        assert_eq!(install_failure(status::CONFLICT, None, &names).0, "Android refused the update");
        assert_eq!(install_failure(42, None, &names).0, "The update wasn't installed");
    }
}
