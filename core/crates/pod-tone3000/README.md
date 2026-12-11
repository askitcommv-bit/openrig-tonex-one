# pod-tone3000

The [TONE3000](https://www.tone3000.com) client shared by OpenRig apps. It handles sign-in (or
sign-up) in the system browser with OAuth 2 and PKCE, TONE3000's own tone picker, search and the
user's lists, and downloads of NAM captures and IRs, each with a note of its creator and licence.
Each user signs in with their own account. The app only carries a **publishable** key.

All calls block: run them on a worker thread.

> The crate name still has the `pod-` prefix from the project it started in. It names no device,
> and a rename to `openrig-tone3000` is planned.

## Platforms

| | Windows | macOS | Linux / other Unix | Android |
|---|---|---|---|---|
| HTTPS | WinHTTP (system proxy and certificates) | system `curl` | system `curl` | the app's (`openrig_core::platform::http`: `HttpURLConnection`) |
| PKCE random / SHA-256 | BCrypt | `getentropy` / CommonCrypto | `/dev/urandom` / built-in SHA-256 | `/dev/urandom` / built-in SHA-256 |
| Saved sign-in | DPAPI-encrypted file | login Keychain (the file holds a marker) | Secret Service: GNOME Keyring, KWallet, KeePassXC (the file holds a marker) | app-private file sealed with an Android Keystore key (`openrig_core::platform::vault`) |
| Open the browser | `ShellExecuteW` | `/usr/bin/open` | `xdg-open` | the app's (`ACTION_VIEW`) |

Android: everything goes through openrig-core's platform calls (its only dependency on
openrig-core, Android only), so the app wires nothing. An app whose manifest takes its own links
sets `AppInfo::with_return_link(openrig_core::platform::app_link("tone3000"))` so the browser's
page after signing in leads back into the app. The sign-in still returns to
the loopback listener; Android's browser reaches it like a desktop one. If the Keystore can't
seal the sign-in, it lasts the session, as on Linux without a keyring.

What the app needs at runtime on Linux: `curl` and `xdg-open`, plus a Secret Service provider for
the sign-in to persist. Without a keyring, nothing is written to disk: the sign-in lasts until the
app closes. `zbus` is pure Rust, so the build needs no C headers.

## Using it

Say who the app is once, with an `AppInfo` built from the app's `openrig_core::AppMeta`:

```rust
use pod_tone3000::{key, oauth, AppInfo, Client, Filter, Format, TokenStore};

let app = AppInfo::new(
    meta.product_name.clone(),      // "OpenRig Standalone": "Back to …" page, Keychain label
    meta.user_agent.clone(),        // "OpenRig-Standalone/1.0.2"
    "fun.askit.openrig.standalone", // vault: the sign-in is kept as "<vault_id>.tone3000"
);

// The publishable key: baked in at build time, else one the user pasted (checked the same way).
let api_key = key::built_in().map(str::to_string).or_else(|| key::check(&pasted).ok().map(str::to_string));

let store = || TokenStore::for_app(data_dir.join("tone3000-session.bin"), &app);
let signed_in = store().is_saved(); // UI thread: never prompts, never blocks

// On the worker thread:
let mut client = match store().load() {        // may ask to unlock the Keychain / keyring
    Some(tokens) => Client::with_app(app.clone(), api_key.clone(), tokens, store()),
    None => {
        let picked = oauth::select_tone_for(&app, &api_key, Filter { format: Format::Nam, a2: true }, &cancel, |url| {
            /* show "waiting for the browser", keep `url` to reopen it */
        })?;
        store().save(&picked.tokens)?;
        Client::with_app(app.clone(), api_key.clone(), picked.tokens, store())
    }
};
let tones = client.search("plexi", Format::Nam, true, 1)?;
```

On the UI thread, use `TokenStore::is_saved()` and never `load()`. `load()` may bring up a
Keychain or keyring unlock prompt, which would freeze the window.

The older constructors still work. `TokenStore::new`, `Client::new`, `oauth::select_tone`,
`oauth::select_tone_as` and `oauth::refresh` act as the generic app ("OpenRig", user agent
`OpenRig/<version>`, vault `fun.askit.openrig`). That vault keeps the names used before
`AppInfo` existed (`fun.askit.openrig.tone3000`, "OpenRig · TONE3000 sign-in"), so an app that
switches to this crate without an `AppInfo` keeps its users signed in.

### Safety built in

- **The token only goes to TONE3000.** The bearer token goes to `tone3000.com` and its
  subdomains, over HTTPS only (`http::may_carry_token`), and never follows a redirect to another
  host. Download links (`model_url`) are signed URLs on file storage and never receive it.
- **Redirects are followed here**, not by WinHTTP or curl, and a redirect from HTTPS to HTTP is
  refused.
- **curl gets the token through a private file.** Request headers, the token among them, go
  through a `0600` temporary file and never appear on curl's command line. The request body goes
  through stdin.
- **Header injection is refused.** A header name or value with a control character (a smuggled
  line break) is rejected before anything is sent.
- **Each app has its own vault.** Signing out of one app (`TokenStore::clear`) removes only that
  app's Keychain or keyring item. The removal runs on its own thread, and is skipped if a new
  sign-in was saved before it ran.
- **The token file is replaced atomically:** written beside the old one, then renamed.
- **Only publishable keys are accepted.** `select_tone_for` refuses a secret or malformed key
  before opening the browser.

## The TONE3000 key in release builds

TONE3000 gives each app a publishable key (`t3k_pub_…`), which is meant to ship inside the app,
and a secret key, which never leaves the developer. Official releases have the publishable key
baked in, so users can sign in right away. Without it, each user would have to create and paste
a key of their own.

**How the key gets in.** `pod_tone3000::key::built_in()` reads `TONE3000_PUBLISHABLE_KEY` with
`option_env!` when the crate is compiled. Set that variable for `cargo build --release` and the
key is in the binary. Leave it unset and `built_in()` returns `None`, and the app asks the user
for a key. Changing the variable rebuilds the crate.

**Three guards:**

1. **The crate's build script** (`build.rs`) stops the build when `TONE3000_PUBLISHABLE_KEY` holds
   anything but a publishable key (a secret key, a typo, a stray space). A secret key can never be
   compiled into a public binary. The value is never printed.
2. **The release guard** (`core/packaging/tone3000-key.ps1` / `.sh`, `Import-Tone3000Key` /
   `tone3000_import_key`) makes the packaging script fail when there is no key. An app is never
   published without TONE3000 sign-in by accident. A release without a key needs an explicit
   opt-out: `-AllowNoKey` / `--allow-no-key`, or `OPENRIG_ALLOW_NO_TONE3000_KEY=1`.
3. **The baked-key check** (`Assert-Tone3000KeyBaked` / `tone3000_assert_key_baked`) runs after the
   build and refuses a binary that doesn't contain the key, so a build with a blank `client_id`
   can't ship (GitHub issue #5).

Plain `cargo build --release` from source never needs a key: people building the public source
just paste their own.

**Where the key lives.** Keep it in `<app>/tone3000.key`, one line, and make sure `.gitignore`
lists `tone3000.key`. In CI, store it as a repository secret named `TONE3000_PUBLISHABLE_KEY`.
When that variable is set, the helpers use it and skip the file. Each app uses its own key file;
never copy one app's key into another.

### Windows packaging (`scripts/package.ps1` of the app)

```powershell
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot                       # the app folder (holds tone3000.key)
$workspace = (Resolve-Path (Join-Path $root "..")).Path        # holds core\ (one more ..\ if the app sits deeper)
. (Join-Path $workspace "core\packaging\release-hygiene.ps1")
. (Join-Path $workspace "core\packaging\tone3000-key.ps1")

Import-Tone3000Key -Root $root            # throws without a key; -AllowNoKey to release without one
Set-ReleasePathRemap -Workspace $workspace
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$built = Join-Path $root "target\release\openrig-standalone.exe"
Assert-NoLocalPaths -Binary $built -Workspace $workspace
Assert-Tone3000KeyBaked -Binary $built    # throws if the key isn't in the exe
# ...then copy to dist\ under a new version number, and write the .sha256
```

### macOS / Linux packaging (`scripts/package-macos.sh` / `package-linux.sh`)

```sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
workspace=$(cd "$root/.." && pwd)
. "$workspace/core/packaging/release-hygiene.sh"
. "$workspace/core/packaging/tone3000-key.sh"

tone3000_import_key "$root"               # fails without a key; add --allow-no-key to release without one
release_path_remap "$workspace"
cargo build --release
bin="$root/target/release/openrig-standalone"
assert_no_local_paths "$workspace" "$bin"
tone3000_assert_key_baked "$bin"          # fails if the key isn't in the binary
```

In CI (GitHub Actions), pass the secret to the packaging step:

```yaml
      - name: Package
        run: ./scripts/package-macos.sh
        env:
          TONE3000_PUBLISHABLE_KEY: ${{ secrets.TONE3000_PUBLISHABLE_KEY }}
```

Keep signing and notarization secrets out of `cargo build`'s environment (`env -u …`): only the
publishable key may be compiled in.

### In the app

```rust
let key = pod_tone3000::key::built_in()
    .map(str::to_string)
    .or_else(|| saved_key_text.and_then(|k| pod_tone3000::key::check(&k).ok().map(str::to_string)));
// For a pasted key, show `key::check`'s error: it names a secret key as such.
```

## Changes

- **1.2.0:**
  - Android, through openrig-core's `platform::{http, vault, open_url}`; no `zbus` there.
  - `AppInfo::return_link` / `with_return_link`: the "Back to …" page opens the app by itself
    and as a button.
  - `api::is_ir` (from the ToneX copy): whether a model downloads as an IR, before downloading;
    a URL's `#fragment` no longer hides its extension.
  - `http::Url` prints as text (`Display`).

- **1.1.0:**
  - Runs on macOS and Linux: Keychain and Secret Service vaults, curl, `getentropy` and
    `/dev/urandom`, and `open` / `xdg-open`.
  - The bearer token only goes to TONE3000 (`may_carry_token`).
  - `AppInfo`, giving each app its own user agent, "Back to …" page and vault.
  - A `key` module (`check`, `built_in`) and the build-script guard.
  - `TokenStore::is_saved`, `for_app` and `vault`; `Client::with_app`; `oauth::select_tone_for`
    and `refresh_for`; `http::get_as`; `crypto::Vault`.
  - Atomic token file writes, and the sign-out race fix.
  - curl fixes: replies behind a proxy are parsed correctly, and a stalled transfer times out
    instead of a fixed 30 s cap on every transfer.
  - The hard-coded user agent is gone.
- **1.0.0:** Windows only.
