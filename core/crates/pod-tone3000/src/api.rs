//! The TONE3000 REST API as OpenRig apps use it: tones, their models (the files), search and
//! the user's lists, and downloading a model next to a note of where it came from.

use crate::crypto::{self, Vault};
use crate::oauth::{self, Format, Tokens};
use crate::{http, AppInfo, Error, API};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub username: String,
    pub display_name: Option<String>,
    pub url: Option<String>,
}

impl User {
    pub fn name(&self) -> &str {
        self.display_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.username)
    }
}

/// A tone: a capture someone shared (one or more model files).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    pub id: u64,
    pub title: String,
    pub description: Option<String>,
    pub gear: Option<String>,
    pub format: Option<String>,
    pub license: Option<String>,
    pub user: Option<User>,
    pub url: Option<String>,
    pub downloads_count: Option<u64>,
    pub favorites_count: Option<u64>,
}

impl Tone {
    pub fn creator(&self) -> &str {
        self.user.as_ref().map_or("", User::name)
    }

    pub fn page(&self) -> String {
        self.url.clone().unwrap_or_else(|| format!("https://www.tone3000.com/tones/{}", self.id))
    }
}

/// One file of a tone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: u64,
    pub name: String,
    pub model_url: String,
    pub size: serde_json::Value,
    pub tone_id: u64,
    pub architecture_version: serde_json::Value,
}

impl Model {
    /// "A1 · standard", "A2", … for the list.
    pub fn detail(&self) -> String {
        let text = |v: &serde_json::Value| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        let arch = text(&self.architecture_version).map(|a| if a.chars().all(|c| c.is_ascii_digit()) { format!("A{a}") } else { a });
        [arch, text(&self.size)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Page<T> {
    pub data: Vec<T>,
    pub page: u32,
    pub total: u64,
    pub total_pages: u32,
}

/// Where a downloaded file came from, kept next to it (`<file>.tone3000.json`): the credit and
/// licence travel with the capture.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provenance {
    pub tone_id: u64,
    pub model_id: u64,
    pub title: String,
    pub creator: String,
    pub license: Option<String>,
    pub url: String,
}

pub fn provenance_path(file: &Path) -> PathBuf {
    let mut p = file.as_os_str().to_owned();
    p.push(".tone3000.json");
    PathBuf::from(p)
}

/// Reads a downloaded file's note, if it has one.
pub fn provenance(file: &Path) -> Option<Provenance> {
    serde_json::from_slice(&std::fs::read(provenance_path(file)).ok()?).ok()
}

/// Keeps the sign-in in one file, readable only by this user: encrypted with DPAPI on Windows;
/// on macOS and Linux the file only points at the app's item in the login Keychain / desktop
/// keyring (its [`Vault`]). Without a keyring nothing is written: the sign-in lasts the session.
pub struct TokenStore {
    path: PathBuf,
    vault: Vault,
}

impl TokenStore {
    /// A store in the generic app's vault (`fun.askit.openrig.tone3000`).
    pub fn new(path: PathBuf) -> TokenStore {
        TokenStore { path, vault: Vault::default() }
    }

    /// A store in `app`'s own vault (`<vault_id>.tone3000`).
    pub fn for_app(path: PathBuf, app: &AppInfo) -> TokenStore {
        TokenStore { path, vault: Vault::for_app(app) }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Whether a sign-in is saved, answered without unlocking it where unlocking could prompt
    /// the user (the macOS Keychain, the desktop keyring); on Windows it is unlocked and parsed,
    /// as `load` does. Safe on the UI thread; `load` is not.
    pub fn is_saved(&self) -> bool {
        let Ok(sealed) = std::fs::read(&self.path) else { return false };
        self.vault.saved_without_unlocking(&sealed).unwrap_or_else(|| self.load().is_some())
    }

    /// The saved sign-in. May ask the user to unlock the Keychain / keyring: call it off the UI
    /// thread (a worker), and use [`is_saved`](TokenStore::is_saved) to draw "signed in".
    pub fn load(&self) -> Option<Tokens> {
        let plain = self.vault.unprotect(&std::fs::read(&self.path).ok()?)?;
        serde_json::from_slice(&plain).ok()
    }

    /// Saves the sign-in. The file is replaced in one step (written beside it, then renamed),
    /// so a crash mid-write never leaves a broken sign-in behind.
    pub fn save(&self, tokens: &Tokens) -> Result<(), Error> {
        let plain = serde_json::to_vec(tokens).expect("tokens serialize");
        let sealed = self.vault.protect(&plain).ok_or_else(|| Error::Other("couldn't encrypt the sign-in".into()))?;
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".part");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, sealed).and_then(|_| std::fs::rename(&tmp, &self.path)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Error::Other(format!("couldn't save the sign-in: {e}"))
        })
    }

    /// Signs out: removes the file and the app's Keychain / keyring item. Returns at once.
    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
        self.vault.forget();
    }
}

/// A signed-in client. Refreshes the access token as needed (and saves it).
pub struct Client {
    app: AppInfo,
    key: String,
    tokens: Tokens,
    store: TokenStore,
}

impl Client {
    /// A client as the generic app ([`AppInfo::generic`]).
    pub fn new(key: String, tokens: Tokens, store: TokenStore) -> Client {
        Client::with_app(AppInfo::generic(), key, tokens, store)
    }

    /// A client as `app`: its user agent on every request. Give it `TokenStore::for_app` with
    /// the same `app`, so refreshed tokens go to the app's own vault.
    pub fn with_app(app: AppInfo, key: String, tokens: Tokens, store: TokenStore) -> Client {
        Client { app, key, tokens, store }
    }

    fn fresh_token(&mut self, force: bool) -> Result<String, Error> {
        if force || self.tokens.stale() {
            self.tokens = oauth::refresh_for(&self.app, &self.key, &self.tokens)?;
            // Best effort: without a keyring the fresh token still works for this session.
            let _ = self.store.save(&self.tokens);
        }
        Ok(self.tokens.access_token.clone())
    }

    /// GET with the bearer token; one retry after refreshing on 401.
    fn get(&mut self, url: &str, json: bool) -> Result<Vec<u8>, Error> {
        let mut force = false;
        loop {
            let token = self.fresh_token(force)?;
            let r = http::get_as(&self.app.user_agent, url, Some(&token), json).map_err(Error::Network)?;
            match r.status {
                401 if !force => force = true,
                401 => return Err(Error::SignedOut),
                _ if r.ok() => return Ok(r.body),
                s => return Err(Error::from_status(s, &r.body)),
            }
        }
    }

    fn get_json<T: DeserializeOwned>(&mut self, path_and_query: &str) -> Result<T, Error> {
        let body = self.get(&format!("{API}{path_and_query}"), true)?;
        serde_json::from_slice(&body).map_err(|e| Error::Other(format!("unexpected reply from TONE3000: {e}")))
    }

    pub fn tone(&mut self, id: u64) -> Result<Tone, Error> {
        self.get_json(&format!("/tones/{id}"))
    }

    /// Every file of a tone, A1/custom and A2 alike (TONE3000 lists A2 only when asked).
    pub fn models(&mut self, tone_id: u64) -> Result<Vec<Model>, Error> {
        let mut all: Vec<Model> = self.get_json::<Page<Model>>(&format!("/models?tone_id={tone_id}&page_size=100"))?.data;
        for m in self.get_json::<Page<Model>>(&format!("/models?tone_id={tone_id}&page_size=100&architecture=2"))?.data {
            if !all.iter().any(|a| a.id == m.id) {
                all.push(m);
            }
        }
        Ok(all)
    }

    pub fn search(&mut self, query: &str, format: Format, a2: bool, page: u32) -> Result<Page<Tone>, Error> {
        let mut q = format!("/tones/search?query={}&format={}&page={page}&page_size=25", crypto::url_encode(query), format.param());
        if a2 && format == Format::Nam {
            q.push_str("&architecture=2");
        }
        self.get_json(&q)
    }

    /// NAM A2 tones for `query`: only `gears` ("amp-cab"; several joined by "_"; None = any),
    /// in `sort` order ("best-match", "downloads-all-time", "trending", "newest"), the first
    /// `page_size` (1..=25).
    pub fn search_a2(&mut self, query: &str, gears: Option<&str>, sort: &str, page_size: u32) -> Result<Page<Tone>, Error> {
        self.get_json(&search_a2_path(query, gears, sort, page_size))
    }

    /// The user's favorites or downloads on TONE3000 (`list`: "favorited", "downloaded").
    pub fn list(&mut self, list: &str, page: u32) -> Result<Page<Tone>, Error> {
        self.get_json(&format!("/tones/{list}?page={page}&page_size=50"))
    }

    /// Downloads one file of `tone` into `dir/<tone id>-<title>/` with its provenance note.
    /// Returns the file's path (re-downloads replace it).
    pub fn download(&mut self, tone: &Tone, model: &Model, dir: &Path) -> Result<PathBuf, Error> {
        let bytes = self.get(&model.model_url, false)?;
        let folder = dir.join(format!("{}-{}", tone.id, safe_name(&tone.title)));
        std::fs::create_dir_all(&folder).map_err(|e| Error::Other(format!("couldn't create {}: {e}", folder.display())))?;
        let file = folder.join(file_name(tone, model, &bytes));
        let tmp = file.with_extension("part");
        std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| Error::Other(format!("couldn't save {}: {e}", file.display())))?;
        let note = Provenance {
            tone_id: tone.id,
            model_id: model.id,
            title: tone.title.clone(),
            creator: tone.creator().to_string(),
            license: tone.license.clone(),
            url: tone.page(),
        };
        let _ = std::fs::write(provenance_path(&file), serde_json::to_vec_pretty(&note).expect("note serializes"));
        Ok(file)
    }
}

/// The request [`Client::search_a2`] sends.
fn search_a2_path(query: &str, gears: Option<&str>, sort: &str, page_size: u32) -> String {
    let mut q = format!(
        "/tones/search?query={}&format=nam&architecture=2&sort={}&page=1&page_size={}",
        crypto::url_encode(query),
        crypto::url_encode(sort),
        page_size.clamp(1, 25)
    );
    if let Some(g) = gears {
        q.push_str(&format!("&gears={}", crypto::url_encode(g)));
    }
    q
}

/// Whether `model` is a NAM A2 file (A2 files are slimmable: one file serves every size).
/// TONE3000 sends the architecture as `2`; `2.0`, `"2"` and `"A2"` are taken too.
pub fn is_a2(model: &Model) -> bool {
    match &model.architecture_version {
        serde_json::Value::Number(n) => n.as_f64() == Some(2.0),
        serde_json::Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "2" | "a2"),
        _ => false,
    }
}

/// Letters, digits, spaces, `-` and `_` (others become `_`), trimmed and kept short.
fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).take(60).collect();
    let n = n.trim().to_string();
    if n.is_empty() {
        "tone".into()
    } else {
        n
    }
}

/// The extension a model's name or URL gives it (`nam`, `wav` or `json`), if either names one.
fn named_ext(model: &Model) -> Option<String> {
    let ext_of = |s: &str| s.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| matches!(e.as_str(), "nam" | "wav" | "json"));
    let url_file = model.model_url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    ext_of(&model.name).or_else(|| ext_of(url_file))
}

/// Whether downloading `model` gives an IR (a `.wav`) rather than a NAM capture, judged before
/// downloading: from its name or URL, else from the tone's format. Matches `file_name`, so an
/// app can say "Cab" or "NAM" on the Download button.
pub fn is_ir(tone: &Tone, model: &Model) -> bool {
    match named_ext(model) {
        Some(ext) => ext == "wav",
        None => tone.format.as_deref() == Some("ir"),
    }
}

/// The model's own name with the right extension: from the name, the URL, or the contents
/// (a `.nam` file is JSON; an IR is a RIFF/WAVE file).
fn file_name(tone: &Tone, model: &Model, bytes: &[u8]) -> String {
    let ext = named_ext(model).unwrap_or_else(|| {
        if bytes.starts_with(b"RIFF") || tone.format.as_deref() == Some("ir") {
            "wav".into()
        } else {
            "nam".into()
        }
    });
    let stem = model.name.strip_suffix(&format!(".{ext}")).unwrap_or(&model.name);
    let stem = if stem.trim().is_empty() { format!("model-{}", model.id) } else { safe_name(stem) };
    format!("{stem}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app labels a download "Cab" or "NAM" before it's fetched: from the name or URL, else
    /// the tone's format, the same way `file_name` names the file afterwards.
    #[test]
    fn is_ir_is_known_before_downloading() {
        let ir_tone = Tone { format: Some("ir".into()), ..Tone::default() };
        let nam_tone = Tone { format: Some("nam".into()), ..Tone::default() };
        let m = |name: &str, url: &str| Model { id: 3, name: name.into(), model_url: url.into(), ..Model::default() };
        assert!(is_ir(&nam_tone, &m("4x12 V30.wav", "https://x/a")));
        assert!(is_ir(&Tone::default(), &m("4x12", "https://x/files/abc.WAV?sig=1#t")));
        assert!(is_ir(&ir_tone, &m("4x12 / SM57", "https://x/abc")));
        assert!(!is_ir(&ir_tone, &m("Crunch.nam", "https://x/abc")));
        assert!(!is_ir(&nam_tone, &m("Crunch", "https://x/abc")));
        assert!(!is_ir(&Tone::default(), &m("Crunch", "https://x/abc")));
    }

    #[test]
    fn a2_search_asks_for_a2_nam_in_the_given_order() {
        assert_eq!(
            search_a2_path("back in black", Some("amp-cab"), "best-match", 5),
            "/tones/search?query=back%20in%20black&format=nam&architecture=2&sort=best-match&page=1&page_size=5&gears=amp-cab"
        );
        // Any gear; the page size stays within what TONE3000 allows.
        assert_eq!(
            search_a2_path("plexi", None, "downloads-all-time", 99),
            "/tones/search?query=plexi&format=nam&architecture=2&sort=downloads-all-time&page=1&page_size=25"
        );
    }

    #[test]
    fn a2_is_told_from_the_architecture_version() {
        let m = |v: serde_json::Value| Model { architecture_version: v, ..Model::default() };
        assert!(is_a2(&m(serde_json::json!(2))) && is_a2(&m(serde_json::json!("2"))));
        assert!(is_a2(&m(serde_json::json!(2.0))) && is_a2(&m(serde_json::json!("A2"))));
        assert!(!is_a2(&m(serde_json::json!(1))) && !is_a2(&m(serde_json::json!("custom"))) && !is_a2(&Model::default()));
    }

    #[test]
    fn api_json_parses_with_missing_fields() {
        let page: Page<Tone> = serde_json::from_str(
            r#"{"data":[{"id":5,"title":"Plexi","user":{"username":"amp_guy","display_name":"Amp Guy"},"license":"t3k","format":"nam","extra":1}],"page":1,"page_size":10,"total":1,"total_pages":1}"#,
        )
        .unwrap();
        assert_eq!((page.data[0].id, page.data[0].creator()), (5, "Amp Guy"));
        assert_eq!(page.data[0].page(), "https://www.tone3000.com/tones/5");
        let m: Model = serde_json::from_str(r#"{"id":9,"name":"Crunch.nam","model_url":"https://x/y","architecture_version":2,"size":"standard"}"#).unwrap();
        assert_eq!(m.detail(), "A2 · standard");
    }

    /// DPAPI only: on macOS and Linux saving would touch the user's real Keychain / keyring.
    #[cfg(windows)]
    #[test]
    fn token_store_round_trips_and_replaces_in_one_step() {
        let dir = std::env::temp_dir().join(format!("pod-tone3000-test-{}", std::process::id()));
        let path = dir.join("session.bin");
        let store = TokenStore::for_app(path.clone(), &AppInfo::new("Test", "t/1", "test.pod-tone3000"));
        assert!(!store.is_saved() && store.load().is_none());
        let tokens = Tokens { access_token: "a".into(), refresh_token: "r".into(), expires_at: 1 };
        store.save(&tokens).unwrap();
        store.save(&Tokens { access_token: "b".into(), ..tokens }).unwrap();
        assert!(store.is_saved());
        assert_eq!(store.load().unwrap().access_token, "b");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no .part file left behind");
        std::fs::write(&path, b"garbage").unwrap();
        assert!(!store.is_saved() && store.load().is_none());
        store.clear();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names_get_the_right_extension() {
        let tone = Tone { format: Some("ir".into()), ..Tone::default() };
        let m = |name: &str, url: &str| Model { id: 3, name: name.into(), model_url: url.into(), ..Model::default() };
        assert_eq!(file_name(&Tone::default(), &m("Clean Channel.nam", "https://x/a"), b"{"), "Clean Channel.nam");
        assert_eq!(file_name(&Tone::default(), &m("Clean", "https://x/files/abc.nam?sig=1"), b"{"), "Clean.nam");
        assert_eq!(file_name(&tone, &m("4x12 / SM57", "https://x/abc"), b"RIFF"), "4x12 _ SM57.wav");
        assert_eq!(file_name(&Tone::default(), &m("", "https://x/abc"), b"{"), "model-3.nam");
    }
}
