# Android APKs for OpenRig apps

`build-apk.ps1` builds any OpenRig Android app into a signed APK with the Android SDK's own
tools, no Gradle. An app says what to build in `<app>/android/app.psd1` (see
`apps/openrig-bt-midi/android/app.psd1`, the first user).

```powershell
powershell -ExecutionPolicy Bypass -File core\packaging\android\build-apk.ps1 -App core\apps\openrig-bt-midi -Install
```

| Option | |
|---|---|
| `-App <dir>` | the app's folder (holds `android/app.psd1`) |
| `-Release` | release key only (refuses the debug key) |
| `-Install [-Device <serial>]` | `adb install -r` and start it |
| `-JavaOnly` | reuse the last native library (Java, manifest or resource changes while developing) |

## What it does

1. **Native library:** `cargo ndk rustc --release --lib --crate-type cdylib` for each ABI (so the
   app's Cargo.toml needs only `crate-type = ["rlib"]`, and desktop builds don't make it), with `--remap-path-prefix`
   (no local paths in the binary, see `../release-hygiene.ps1`), 16 KB ELF pages (Android 15+
   devices may use 16 KB pages) and stripped symbols. The version, build number and commit reach
   Rust as `OPENRIG_ANDROID_VERSION` / `_BUILD` / `_COMMIT` (read with `option_env!`).
2. **Java:** every `.java` under the `Java` folders → `javac --release 11` → `d8` → `classes.dex`.
3. **Resources and manifest:** `aapt2 compile` + `aapt2 link` (min / target SDK, versionCode,
   versionName).
4. **Assembly:** `classes.dex` compressed and the libraries **stored**, both added with the
   JDK's `jar` and a fixed timestamp. Stored libraries plus `extractNativeLibs="false"` let
   Android map them straight from the APK. (Windows PowerShell's ZipArchive can't store: its
   "no compression" is still Deflate, and Android then refuses to install.)
5. `zipalign -P 16` (16 KB page alignment), `apksigner sign` + `verify`.
6. A local-path scan of the `.so` and `classes.dex`, then
   `dist/<DistFolder>/<DistName>-v<version>.apk` + `.sha256`, never overwriting a file.

## Versions and build numbers

The scheme openrig-core's Android updater reads (1.27.0): every build of a version (the app
crate's Cargo.toml version) is `<version>-android.<N>`, N the next number not yet built for that
version, in `<DistName>-v<version>-android.<N>.apk`, with versionCode
`MAJOR·10⁷ + MINOR·10⁵ + PATCH·10³ + N`. So a rebuild (`-android.3` over `.2`) installs as an
update, and so does any build of a newer version. `dist/<DistFolder>/builds.tsv` lists every
build (N, version name, file, commit, key, date); a number is never reused and an APK never
overwritten. Publish a release's APK with its `.sha256` next to it: the updater refuses one
without.

## Signing

The release key comes from the environment:

    OPENRIG_ANDROID_KEYSTORE        path to the .jks
    OPENRIG_ANDROID_KEYSTORE_PASS   its password
    OPENRIG_ANDROID_KEY_ALIAS       the key's alias
    OPENRIG_ANDROID_KEY_PASS        the key's password (often the same)

or from `core/packaging/android/keystore.properties` (git-ignored; copy
`keystore.properties.example`). The passwords reach apksigner through its environment, never a
command line, and are never printed. Without a release key, development builds are signed with
the SDK's debug key (installable with adb; Android refuses to update a debug-signed install with
a release-signed APK and the other way round, so uninstall once when switching).

Make the release key once, and keep the file and its passwords safe: every update of a
published app must be signed with the same key.

    keytool -genkeypair -v -keystore openrig-release.jks -alias openrig -keyalg RSA -keysize 4096 -validity 36500

## Needs

The Android SDK (build-tools, the target platform; found through `ANDROID_HOME`,
`ANDROID_SDK_ROOT` or the default install folder), NDK r26+, JDK 17+ (`javac` and `jar` on the
PATH), Rust with the Android targets (`rustup target add aarch64-linux-android`) and
`cargo install cargo-ndk`. Windows PowerShell 5.1 or PowerShell 7 on Windows, Linux or macOS.

## app.psd1

| Key | |
|---|---|
| `Name` | shown in the build output |
| `DistName`, `DistFolder` | `dist/<DistFolder>/<DistName>-v<version>.apk` (an in-app updater looks for this name) |
| `Package` | the application id |
| `Crate`, `LibName` | the cargo package and its `lib<LibName>.so` (the manifest's `android.app.lib_name`) |
| `MinSdk`, `TargetSdk` | |
| `Workspace` | the cargo workspace root, relative to the app |
| `Abis` | default `arm64-v8a` |
| `Java` | folders of Java sources (e.g. openrig-midi's and openrig-core's helpers) |
| `Res`, `Manifest`, `CargoToml` | defaults `android/res`, `android/AndroidManifest.xml`, `Cargo.toml` |
| `LaunchActivity` | started by `-Install` |
