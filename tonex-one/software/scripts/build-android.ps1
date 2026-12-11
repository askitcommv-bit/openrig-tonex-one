# Builds the Android APK of OpenRig for ToneX One (proof of concept) and copies it, versioned, to
# the main checkout's dist\android-poc\ (also when run from a worktree).
#
#   powershell -ExecutionPolicy Bypass -File scripts\build-android.ps1            # next build number
#   powershell -ExecutionPolicy Bypass -File scripts\build-android.ps1 -Install   # + adb install
#
# No Gradle: the APK is a NativeActivity (Rust, eframe) plus OpenRig's small Java helpers, put
# together with the SDK's own tools (aapt2, javac, d8, zipalign, apksigner). Needs the Android SDK
# (build-tools, a platform), NDK r26+, a JDK 17+, `cargo install cargo-ndk` and
# `rustup target add aarch64-linux-android`. See packaging/android/README.md.
#
# Runs on Windows PowerShell 5.1 and on PowerShell 7 (Windows, Linux, macOS; the CI draft uses it).

param(
    # Build number (the N in 1.4.77-android-poc.N, and the APK's versionCode). Default: the next
    # one not yet in dist\android-poc\. An existing build is never overwritten.
    [int]$Build = 0,
    # Install on the connected device (adb) after building.
    [switch]$Install,
    # adb serial to install to, when several devices are connected.
    [string]$Device = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$workspace = (Resolve-Path (Join-Path $root "..\..")).Path
. (Join-Path $workspace "core\packaging\release-hygiene.ps1")
$onWindows = ($PSVersionTable.PSVersion.Major -lt 6) -or $IsWindows
$exe = if ($onWindows) { ".exe" } else { "" }
$bat = if ($onWindows) { ".bat" } else { "" }

$minSdk = 29      # Android 10: android.media.midi and everything eframe needs.
$targetSdk = 34
$abi = "arm64-v8a"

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
    $ndk = Get-ChildItem (Join-Path $sdk "ndk") -Directory | Where-Object { $_.Name -match '^(\d+)\.' -and [int]$Matches[1] -ge 26 } |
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

# --- Version ------------------------------------------------------------------------------------
$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches.Groups[1].Value
if (-not $version) { throw "No workspace version in Cargo.toml" }
$dist = Join-Path (Get-ReleaseDistDir -Root $root) "android-poc"
New-Item -ItemType Directory -Force $dist | Out-Null
if ($Build -le 0) {
    $Build = 1
    while (Test-Path (Join-Path $dist "OpenRig-for-ToneX-One-v$version-android-poc.$Build.apk")) { $Build++ }
}
$versionName = "$version-android-poc.$Build"
$out = Join-Path $dist "OpenRig-for-ToneX-One-v$versionName.apk"
if (Test-Path $out) { throw "Refusing to overwrite existing $out - pick another -Build or bump the version." }
Write-Host "Building $versionName (versionCode $Build)"

# --- Native library -----------------------------------------------------------------------------
$stage = Join-Path $root "target\android-stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

Set-ReleasePathRemap -Workspace $workspace
# 16 KB pages: Android 15+ devices may use them; 4 KB devices load such libraries too.
$env:CARGO_ENCODED_RUSTFLAGS = $env:CARGO_ENCODED_RUSTFLAGS + [char]0x1F + "-Clink-arg=-Wl,-z,max-page-size=16384"
$env:CARGO_PROFILE_RELEASE_STRIP = "symbols"
$env:OPENRIG_ANDROID_VERSION = $versionName
try {
    cargo ndk -t $abi --platform $minSdk -o (Join-Path $stage "lib") build --release --locked -p openrig-tonex-android
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed" }
} finally {
    Remove-Item Env:CARGO_PROFILE_RELEASE_STRIP, Env:OPENRIG_ANDROID_VERSION, Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
}
$so = Join-Path $stage "lib\$abi\libopenrig_tonex_one.so"
if (-not (Test-Path $so)) { throw "Expected $so" }
Assert-NoLocalPaths -Binary $so -Workspace $workspace

# --- Java helpers (openrig-midi, openrig-usb) -------------------------------------------------
# openrig-usb: the USB host helper the firmware loader (SDP over USB HID) goes through.
$javaSrc = @(foreach ($crate in @("openrig-midi", "openrig-usb")) {
    Get-ChildItem (Join-Path $workspace "core\crates\$crate\android\java") -Recurse -Filter *.java | ForEach-Object { $_.FullName }
})
$classes = Join-Path $stage "classes"
New-Item -ItemType Directory -Force $classes | Out-Null
& javac --release 11 -encoding UTF-8 '-implicit:none' -nowarn -classpath $androidJar -d $classes @javaSrc
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
$classFiles = @(Get-ChildItem $classes -Recurse -Filter *.class | ForEach-Object { $_.FullName })
& $d8 --release --min-api $minSdk --lib $androidJar --output $stage @classFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }
$dex = Join-Path $stage "classes.dex"
Assert-NoLocalPaths -Binary $dex -Workspace $workspace

# --- APK ----------------------------------------------------------------------------------------
$resZip = Join-Path $stage "res.zip"
& $aapt2 compile --dir (Join-Path $root "android\res") -o $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
$unsigned = Join-Path $stage "unsigned.apk"
& $aapt2 link -o $unsigned -I $androidJar --manifest (Join-Path $root "android\AndroidManifest.xml") `
    --min-sdk-version $minSdk --target-sdk-version $targetSdk --version-code $Build --version-name $versionName `
    --auto-add-overlay $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

# classes.dex and the library, with a fixed timestamp (same inputs -> same APK bytes before signing).
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, [System.IO.Compression.ZipArchiveMode]::Update)
try {
    foreach ($e in @(@($dex, "classes.dex"), @($so, "lib/$abi/libopenrig_tonex_one.so"))) {
        $entry = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $e[0], $e[1], [System.IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
    }
} finally { $zip.Dispose() }

$aligned = Join-Path $stage "aligned.apk"
& $zipalign -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

# Signing: OPENRIG_ANDROID_KEYSTORE (+ _PASS, _ALIAS) when set, else the SDK's debug key (a proof
# of concept: installable by adb, not for publishing).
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
    & adb @adbArgs shell am start -n fun.askit.openrig.tonexone/android.app.NativeActivity | Out-Null
    Write-Host "Installed and started on the device"
}
