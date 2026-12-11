# Builds the Android APK of OpenRig for ToneX One (the full app: the `app` crate) and copies it,
# versioned, to the main checkout's dist\android\ (also when run from a worktree).
#
#   powershell -ExecutionPolicy Bypass -File scripts\build-android-app.ps1            # next build number
#   powershell -ExecutionPolicy Bypass -File scripts\build-android-app.ps1 -Install   # + adb install
#
# Interim: a shared Android builder in core replaces this. No Gradle: the APK is core's
# OpenRigActivity (a NativeActivity) running this crate as its native library, plus the Java
# helpers of openrig-core and openrig-midi, put together with the SDK's own tools (aapt2, javac,
# d8, zipalign, apksigner). Needs the Android SDK (build-tools, a platform), NDK r26+, a JDK 17+,
# `cargo install cargo-ndk` and `rustup target add aarch64-linux-android`.
#
# Version name: the workspace version plus -android.N (1.4.81-android.3). N is the next number not
# yet built for that version, and an existing APK is never overwritten. versionCode:
# MAJOR*10^7 + MINOR*10^5 + PATCH*10^3 + N, so each build installs over every earlier one (the
# proof of concept's too: same package).
#
# TONE3000: the publishable key is baked in (core's tone3000-key.ps1, as on Windows), from
# TONE3000_PUBLISHABLE_KEY or tone3000.key (this checkout's, else the main checkout's). No key is an
# error unless -AllowNoKey. The key is never printed.

param(
    # Build number (the N in 1.4.81-android.N). Default: the next one not yet in dist\android\.
    [int]$Build = 0,
    # Install on the connected device (adb) after building, and start it.
    [switch]$Install,
    # adb serial to install to, when several devices are connected.
    [string]$Device = "",
    # Build without a TONE3000 key on purpose (users would paste their own).
    [switch]$AllowNoKey
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$workspace = (Resolve-Path (Join-Path $root "..\..")).Path
. (Join-Path $workspace "core\packaging\release-hygiene.ps1")
. (Join-Path $workspace "core\packaging\tone3000-key.ps1")
$onWindows = ($PSVersionTable.PSVersion.Major -lt 6) -or $IsWindows
$exe = if ($onWindows) { ".exe" } else { "" }
$bat = if ($onWindows) { ".bat" } else { "" }

$package = "com.askit.openrig"
$activity = "fun.askit.openrig.core.OpenRigActivity"
$libName = "tonex_one_software"   # the app crate's [lib] name = the manifest's android.app.lib_name
$minSdk = 29      # Android 10: android.media.midi and everything eframe needs.
$targetSdk = 34
$abi = "arm64-v8a"
$triple = "aarch64-linux-android"
$androidDir = Join-Path $root "app\android"

# --- Tools --------------------------------------------------------------------------------------
function Find-Sdk {
    foreach ($c in @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "Android\Sdk"), (Join-Path $HOME "Android/Sdk"), (Join-Path $HOME "Library/Android/sdk"))) {
        if ($c -and (Test-Path (Join-Path $c "platforms"))) { return (Resolve-Path $c).Path }
    }
    throw "Android SDK not found: set ANDROID_HOME"
}
function Newest([string]$dir, [string]$filter = "*") {
    Get-ChildItem $dir -Directory -Filter $filter | Where-Object { $_.Name -match '^\d+(\.\d+)*$' -or $_.Name -match '^android-\d+$' } |
        Sort-Object { [version](($_.Name -replace '^android-', '') + $(if ($_.Name -match '^android-') { '.0' } else { '' })) } |
        Select-Object -Last 1
}
$sdk = Find-Sdk
$buildTools = (Newest (Join-Path $sdk "build-tools")).FullName
$platform = (Newest (Join-Path $sdk "platforms") "android-*").FullName
$androidJar = Join-Path $platform "android.jar"
if (-not $env:ANDROID_NDK_HOME) {
    $ndk = Get-ChildItem (Join-Path $sdk "ndk") -Directory | Where-Object { $_.Name -match '^(\d+)\.\d+\.\d+$' -and [int]$Matches[1] -ge 26 } |
        Sort-Object { [version]$_.Name } | Select-Object -Last 1
    if (-not $ndk) { throw "No NDK r26+ under $sdk\ndk: install one (sdkmanager 'ndk;27.0.12077973') or set ANDROID_NDK_HOME" }
    $env:ANDROID_NDK_HOME = $ndk.FullName
}
$aapt2 = Join-Path $buildTools "aapt2$exe"
$d8 = Join-Path $buildTools "d8$bat"
$zipalign = Join-Path $buildTools "zipalign$exe"
$apksigner = Join-Path $buildTools "apksigner$bat"
foreach ($t in @($aapt2, $d8, $zipalign, $apksigner, $androidJar)) { if (-not (Test-Path $t)) { throw "Missing $t" } }
Write-Host "SDK $sdk | build-tools $(Split-Path -Leaf $buildTools) | $(Split-Path -Leaf $platform) | NDK $(Split-Path -Leaf $env:ANDROID_NDK_HOME)"

# --- Java sources (before the long native build, so a missing activity fails at once) -----------
$javaDirs = @(
    (Join-Path $workspace "core\crates\openrig-core\android\java"),
    (Join-Path $workspace "core\crates\openrig-midi\android\java"),
    (Join-Path $workspace "core\crates\openrig-usb\android\java")
)
foreach ($d in $javaDirs) { if (-not (Test-Path $d)) { throw "Missing $d (core's Android Java helpers): update core to 1.26.0+" } }
$javaSrc = @($javaDirs | ForEach-Object { Get-ChildItem $_ -Recurse -Filter *.java } | ForEach-Object { $_.FullName })
$activityFile = "$($activity.Replace('.', [IO.Path]::DirectorySeparatorChar)).java"
if (-not ($javaSrc | Where-Object { $_.EndsWith($activityFile) })) {
    throw "Missing $activityFile under core\crates\openrig-core\android\java: the manifest's activity ($activity) comes from core 1.26.0+"
}

# --- Version ------------------------------------------------------------------------------------
$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches.Groups[1].Value
if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)$') { throw "Workspace version '$version' isn't MAJOR.MINOR.PATCH" }
$major = [int]$Matches[1]; $minor = [int]$Matches[2]; $patch = [int]$Matches[3]
if ($minor -gt 99 -or $patch -gt 99) { throw "versionCode scheme holds MINOR and PATCH up to 99 ($version)" }
$dist = Join-Path (Get-ReleaseDistDir -Root $root) "android"
New-Item -ItemType Directory -Force $dist | Out-Null
$apkName = { param($n) "OpenRig-for-ToneX-One-v$version-android.$n.apk" }
if ($Build -le 0) {
    $Build = 1
    while (Test-Path (Join-Path $dist (& $apkName $Build))) { $Build++ }
}
if ($Build -gt 999) { throw "Build number $Build is past 999: bump the version" }
$versionName = "$version-android.$Build"
$versionCode = $major * 10000000 + $minor * 100000 + $patch * 1000 + $Build
$out = Join-Path $dist (& $apkName $Build)
if (Test-Path $out) { throw "Refusing to overwrite existing $out - pick another -Build or bump the version." }
Write-Host "Building $versionName (versionCode $versionCode)"

# --- Native library -----------------------------------------------------------------------------
$stage = Join-Path $root "target\android-app-stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

# The TONE3000 key (gitignored tone3000.key lives in the main checkout, not in worktrees).
$keyRoot = if (Test-Path (Join-Path $root "tone3000.key")) { $root } else { Split-Path -Parent (Get-ReleaseDistDir -Root $root) }
$null = Import-Tone3000Key -Root $keyRoot -AllowNoKey:$AllowNoKey

# No local paths in the library: workspace, user folder, cargo and rustup homes remapped.
Set-ReleasePathRemap -Workspace $workspace
# 16 KB pages: Android 15+ devices may use them; 4 KB devices load such libraries too.
$env:CARGO_ENCODED_RUSTFLAGS = $env:CARGO_ENCODED_RUSTFLAGS + [char]0x1F + "-Clink-arg=-Wl,-z,max-page-size=16384"
$env:CARGO_PROFILE_RELEASE_STRIP = "symbols"
try {
    # The crate is an rlib for desktop; here it links as the APK's cdylib.
    cargo ndk -t $abi --platform $minSdk rustc --release --locked -p tonex-one-software --lib --crate-type cdylib
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk rustc failed" }
} finally {
    Remove-Item Env:CARGO_PROFILE_RELEASE_STRIP, Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
}
$built = Join-Path $root "target\$triple\release\lib$libName.so"
if (-not (Test-Path $built)) { throw "Expected $built" }
$so = Join-Path $stage "lib$libName.so"
Copy-Item $built $so

# Release builds carry no local paths: core's check (workspace, user folder, cargo/rustup homes,
# user name), plus any C:\AIdev path at all (another checkout or worktree than this one).
function Assert-NoAidevPaths([string]$Binary) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($Binary))
    foreach ($n in @("C:\AIdev", "C:/AIdev", "/mnt/c/AIdev")) {
        $i = $text.IndexOf($n, [StringComparison]::OrdinalIgnoreCase)
        if ($i -ge 0) {
            $around = $text.Substring([Math]::Max(0, $i - 20), [Math]::Min(100, $text.Length - [Math]::Max(0, $i - 20))) -replace '[^\x20-\x7e]', '.'
            throw "Refusing to package ${Binary}: it contains a local path: ...$around..."
        }
    }
}
Assert-NoLocalPaths -Binary $so -Workspace $workspace
Assert-NoAidevPaths $so
Assert-Tone3000KeyBaked -Binary $so
Remove-Item Env:TONE3000_PUBLISHABLE_KEY -ErrorAction SilentlyContinue

# --- Java helpers (openrig-core, openrig-midi, openrig-usb) --------------------------------------------------
$classes = Join-Path $stage "classes"
New-Item -ItemType Directory -Force $classes | Out-Null
& javac --release 11 -encoding UTF-8 '-implicit:none' -nowarn -classpath $androidJar -d $classes @javaSrc
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
$classFiles = @(Get-ChildItem $classes -Recurse -Filter *.class | ForEach-Object { $_.FullName })
& $d8 --release --min-api $minSdk --lib $androidJar --output $stage @classFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }
$dex = Join-Path $stage "classes.dex"
Assert-NoLocalPaths -Binary $dex -Workspace $workspace
Assert-NoAidevPaths $dex

# --- APK ----------------------------------------------------------------------------------------
$resZip = Join-Path $stage "res.zip"
& $aapt2 compile --dir (Join-Path $androidDir "res") -o $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
$unsigned = Join-Path $stage "unsigned.apk"
& $aapt2 link -o $unsigned -I $androidJar --manifest (Join-Path $androidDir "AndroidManifest.xml") `
    --min-sdk-version $minSdk --target-sdk-version $targetSdk --version-code $versionCode --version-name $versionName `
    --auto-add-overlay $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

# classes.dex and the library, with a fixed timestamp (same inputs -> same APK bytes before signing).
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, [System.IO.Compression.ZipArchiveMode]::Update)
try {
    foreach ($e in @(@($dex, "classes.dex"), @($so, "lib/$abi/lib$libName.so"))) {
        $entry = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $e[0], $e[1], [System.IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
    }
} finally { $zip.Dispose() }

$aligned = Join-Path $stage "aligned.apk"
& $zipalign -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

# Signing: OPENRIG_ANDROID_KEYSTORE (+ _PASS, _ALIAS) when set, else the SDK's debug key
# (installable by adb, not for publishing).
$ks = $env:OPENRIG_ANDROID_KEYSTORE
$ksPass = $env:OPENRIG_ANDROID_KEYSTORE_PASS
$alias = $env:OPENRIG_ANDROID_KEY_ALIAS
if (-not $ks) {
    $ks = Join-Path $HOME ".android/debug.keystore"
    $ksPass = "android"
    $alias = "androiddebugkey"
    if (-not (Test-Path $ks)) {
        New-Item -ItemType Directory -Force (Split-Path $ks) | Out-Null
        & keytool -genkeypair -keystore $ks -storepass android -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
        if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
    }
}
$signed = Join-Path $stage "signed.apk"
& $apksigner sign --ks $ks --ks-pass "pass:$ksPass" --key-pass "pass:$ksPass" --ks-key-alias $alias --out $signed $aligned
if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }
& $apksigner verify $signed
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }

Copy-Item $signed $out
$hash = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$out.sha256" -Value "$hash  $(Split-Path -Leaf $out)" -Encoding Ascii
$mb = [Math]::Round((Get-Item $out).Length / 1MB, 1)
Write-Host "Built $out ($mb MB)"
Write-Host "SHA256 $hash"

if ($Install) {
    $adbArgs = @()
    if ($Device) { $adbArgs += @("-s", $Device) }
    & adb @adbArgs install -r $out
    if ($LASTEXITCODE -ne 0) { throw "adb install failed" }
    & adb @adbArgs shell am start -n "$package/$activity" | Out-Null
    Write-Host "Installed and started on the device"
}
