# Builds an OpenRig Android app's APK without Gradle: a NativeActivity (Rust, eframe) plus the
# app's and OpenRig's small Java helpers, put together with the Android SDK's own tools.
#
#   powershell -ExecutionPolicy Bypass -File core\packaging\android\build-apk.ps1 -App <app dir> [-Release] [-Install] [-Device <serial>]
#
# <app dir> holds android\app.psd1, which says what to build (see README.md next to this script
# and apps\openrig-bt-midi\android\app.psd1). Steps: cargo-ndk (release, path remapping, 16 KB
# pages, stripped) -> javac --release 11 -> d8 -> aapt2 compile/link -> add classes.dex and the
# libraries with fixed timestamps -> zipalign -> apksigner -> strings scan of the .so and the
# .dex for local paths -> dist\<folder>\, versioned, with a .sha256 sidecar.
#
# Versions, as openrig-core's Android updater reads them: the version is the app crate's
# Cargo.toml version; file is <DistName>-v<version>.apk (+ .sha256), matching the desktop .exe
# 1-to-1. versionCode is MAJOR*10^7 + MINOR*10^5 + PATCH*10^3 (with -tNNN prereleases sitting
# directly below at baseCode - 1000 + NNN*10 so 1.x -> 2.0.0-t005 -> 2.0.0-t006 -> 2.0.0 always
# upgrades monotonically on Android). -Release refuses to sign with anything but the release key.
# An existing APK is never overwritten: bump Cargo.toml version for every new build.
#
# Signing: the release key from OPENRIG_ANDROID_KEYSTORE / OPENRIG_ANDROID_KEYSTORE_PASS /
# OPENRIG_ANDROID_KEY_ALIAS / OPENRIG_ANDROID_KEY_PASS, else from the git-ignored
# core\packaging\android\keystore.properties (storeFile, storePassword, keyAlias, keyPassword;
# copy keystore.properties.example). Passwords reach apksigner through its environment, never on
# a command line, and are never printed. Without a release key, development builds use the SDK's
# debug key.
#
# Needs: the Android SDK (build-tools, a platform), NDK r26+, JDK 17+, `cargo install cargo-ndk`,
# `rustup target add aarch64-linux-android`. Runs on Windows PowerShell 5.1 and PowerShell 7
# (Windows, Linux, macOS).

param(
    [Parameter(Mandatory)][string]$App,
    [switch]$Release,
    [switch]$Install,
    [string]$Device = "",
    # Skip the Rust build and reuse the last libraries (Java / resource-only changes while developing).
    [switch]$JavaOnly,
    # Build without a TONE3000 publishable key on purpose (only for apps with Tone3000Key = $true).
    [switch]$AllowNoKey
)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$core = (Resolve-Path (Join-Path $here "..\..")).Path
. (Join-Path $core "packaging\release-hygiene.ps1")
. (Join-Path $core "packaging\tone3000-key.ps1")
$appDir = (Resolve-Path $App).Path
$cfgPath = Join-Path $appDir "android\app.psd1"
if (-not (Test-Path $cfgPath)) { throw "No android\app.psd1 in $appDir" }
$cfg = Import-PowerShellDataFile $cfgPath
foreach ($k in @("Name", "DistName", "DistFolder", "Package", "Crate", "LibName", "MinSdk", "TargetSdk", "Workspace")) {
    if (-not $cfg.ContainsKey($k)) { throw "app.psd1 lacks $k" }
}
function AppPath([string]$rel) { (Resolve-Path (Join-Path $appDir $rel)).Path }
$workspace = AppPath $cfg.Workspace
$remapRoot = if ($cfg.RemapRoot) { AppPath $cfg.RemapRoot } else { $workspace }
$onWindows = ($PSVersionTable.PSVersion.Major -lt 6) -or $IsWindows
$exe = if ($onWindows) { ".exe" } else { "" }
$bat = if ($onWindows) { ".bat" } else { "" }
$abis = if ($cfg.Abis) { @($cfg.Abis) } else { @("arm64-v8a") }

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
$platform = Join-Path $sdk "platforms\android-$($cfg.TargetSdk)"
if (-not (Test-Path $platform)) { $platform = (Newest (Join-Path $sdk "platforms") "android-*").FullName }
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

# --- Signing key (before building: a release without its key stops here) ------------------------
function Read-Properties([string]$path) {
    $p = @{}
    foreach ($line in Get-Content $path) {
        if ($line -match '^\s*([^#=\s][^=]*?)\s*=\s*(.*)$') { $p[$Matches[1]] = $Matches[2] }
    }
    $p
}
$key = $null
if ($env:OPENRIG_ANDROID_KEYSTORE) {
    $key = @{ Store = $env:OPENRIG_ANDROID_KEYSTORE; StorePass = $env:OPENRIG_ANDROID_KEYSTORE_PASS; Alias = $env:OPENRIG_ANDROID_KEY_ALIAS
        KeyPass = $(if ($env:OPENRIG_ANDROID_KEY_PASS) { $env:OPENRIG_ANDROID_KEY_PASS } else { $env:OPENRIG_ANDROID_KEYSTORE_PASS }); From = "environment" }
} else {
    $propsPath = Join-Path $here "keystore.properties"
    if (Test-Path $propsPath) {
        $p = Read-Properties $propsPath
        $store = $p["storeFile"]
        if ($store -and -not [IO.Path]::IsPathRooted($store)) { $store = Join-Path $here $store }
        $key = @{ Store = $store; StorePass = $p["storePassword"]; Alias = $p["keyAlias"]
            KeyPass = $(if ($p["keyPassword"]) { $p["keyPassword"] } else { $p["storePassword"] }); From = "keystore.properties" }
    }
}
if ($key) {
    foreach ($f in @("Store", "StorePass", "Alias")) { if (-not $key[$f]) { throw "Release key from $($key.From) lacks $f" } }
    if (-not (Test-Path $key.Store)) { throw "Release keystore not found (from $($key.From))" }
    Write-Host "Signing with the release key (alias $($key.Alias), from $($key.From))"
} elseif ($Release) {
    throw "-Release needs the OpenRig release key: set OPENRIG_ANDROID_KEYSTORE* or create $(Join-Path $here 'keystore.properties') (see keystore.properties.example). A debug-signed release would block real updates."
} else {
    $debugKs = Join-Path $HOME ".android/debug.keystore"
    if (-not (Test-Path $debugKs)) {
        New-Item -ItemType Directory -Force (Split-Path $debugKs) | Out-Null
        & keytool -genkeypair -keystore $debugKs -storepass android -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
        if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
    }
    $key = @{ Store = $debugKs; StorePass = "android"; KeyPass = "android"; Alias = "androiddebugkey"; From = "debug" }
    Write-Host "No release key: signing with the SDK's debug key (development build, installable by adb)"
}

# --- Version ------------------------------------------------------------------------------------
$cargoToml = if ($cfg.CargoToml) { AppPath $cfg.CargoToml } else { Join-Path $appDir "Cargo.toml" }
$version = (Select-String -Path $cargoToml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches.Groups[1].Value
if (-not $version) { throw "No version in $cargoToml" }
$dist = if ($cfg.DistDir) { Join-Path $appDir $cfg.DistDir } else { Join-Path (Get-ReleaseDistDir -Root $workspace) $cfg.DistFolder }
New-Item -ItemType Directory -Force $dist | Out-Null
$ledger = Join-Path $dist "builds.tsv"
$build = 0
if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$') { throw "Version $version isn't MAJOR.MINOR.PATCH[-prerelease]" }
$major, $minor, $patch, $prerelease = [int]$Matches[1], [int]$Matches[2], [int]$Matches[3], $Matches[4]
if ($minor -gt 99 -or $patch -gt 99) { throw "The versionCode scheme holds MINOR and PATCH up to 99 ($version)" }
$baseCode = $major * 10000000 + $minor * 100000 + $patch * 1000
if ($prerelease) {
    # Prerelease versions (e.g. 2.0.0-t006) sit immediately below X.Y.Z's release code so
    # 1.x -> 2.0.0-t005 -> 2.0.0-t006 -> 2.0.0 always upgrade monotonically on Android.
    if ($prerelease -match '^t(\d+)$' -and [int]$Matches[1] -lt 100) {
        $versionCode = $baseCode - 1000 + ([int]$Matches[1] * 10)
    } elseif ($prerelease -match '^rc\.?(\d+)$' -and [int]$Matches[1] -ge 1 -and [int]$Matches[1] -lt 100) {
        $versionCode = $baseCode - 100 + [int]$Matches[1]
    } else {
        $versionCode = $baseCode - 1
    }
} else {
    $versionCode = $baseCode
}
$versionName = $version
$out = Join-Path $dist "$($cfg.DistName)-v$versionName.apk"
if (Test-Path $out) { throw "Refusing to overwrite existing $out (bump version in $cargoToml first)" }
$commit = ""
try { $commit = (git -C $appDir rev-parse --short=10 HEAD 2>$null) } catch { }
if ($LASTEXITCODE -eq 0 -and $commit) {
    $dirty = git -C $appDir status --porcelain 2>$null
    if ($dirty) { $commit += "-dirty" }
} else { $commit = "unknown" }
$global:LASTEXITCODE = 0
Write-Host "Building $($cfg.Name) $versionName (versionCode $versionCode, commit $commit)"

# --- Native library -----------------------------------------------------------------------------
$stage = Join-Path $workspace "target\android-stage\$($cfg.Crate)"
$libDir = Join-Path $stage "lib"
if ($JavaOnly) {
    if (-not (Test-Path $libDir)) { throw "-JavaOnly needs an earlier full build" }
    Get-ChildItem $stage -Exclude "lib" | Remove-Item -Recurse -Force
} else {
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Force $stage | Out-Null
    $t3kBaked = $false
    if ($cfg.Tone3000Key) {
        $keyRoot = if (Test-Path (Join-Path $workspace "tone3000.key")) { $workspace } else { Split-Path -Parent (Get-ReleaseDistDir -Root $workspace) }
        $t3kBaked = Import-Tone3000Key -Root $keyRoot -AllowNoKey:$AllowNoKey
    }
    Set-ReleasePathRemap -Workspace $remapRoot
    # 16 KB pages: Android 15+ devices may use them; 4 KB devices load such libraries too.
    $pageFlag = "-Clink-arg=-Wl,-z,max-page-size=16384"
    $env:CARGO_ENCODED_RUSTFLAGS = if ($env:CARGO_ENCODED_RUSTFLAGS) { $env:CARGO_ENCODED_RUSTFLAGS + [char]0x1F + $pageFlag } else { $pageFlag }
    $env:OPENRIG_ANDROID_VERSION = $versionName
    $env:OPENRIG_ANDROID_BUILD = "$build"
    $env:OPENRIG_ANDROID_COMMIT = $commit
    Push-Location $workspace
    try {
        $targets = foreach ($a in $abis) { @("-t", $a) }
        # The library is asked for here, not in the app's Cargo.toml: there it would be made, unused,
        # by every desktop build too (5 of its 13 minutes). Cargo then skips the profile's strip,
        # so rustc is told itself (or the library keeps 5 MB of symbols).
        cargo ndk @targets --platform $cfg.MinSdk -o $libDir rustc --release --locked -p $cfg.Crate --lib --crate-type cdylib -- -Cstrip=symbols
        if ($LASTEXITCODE -ne 0) { throw "cargo ndk rustc failed" }
    } finally {
        Pop-Location
        Remove-Item Env:OPENRIG_ANDROID_VERSION, Env:OPENRIG_ANDROID_BUILD, Env:OPENRIG_ANDROID_COMMIT, Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    }
}
$libs = @()
foreach ($a in $abis) {
    $so = Join-Path $libDir "$a\lib$($cfg.LibName).so"
    if (-not (Test-Path $so)) { throw "Expected $so" }
    Assert-NoLocalPaths -Binary $so -Workspace $remapRoot
    if ($cfg.Tone3000Key -and -not $JavaOnly -and $t3kBaked) {
        Assert-Tone3000KeyBaked -Binary $so
    }
    $libs += , @($so, "lib/$a/lib$($cfg.LibName).so")
}
if ($cfg.Tone3000Key) {
    Remove-Item Env:TONE3000_PUBLISHABLE_KEY -ErrorAction SilentlyContinue
}

# --- Java ---------------------------------------------------------------------------------------
$javaDirs = @($cfg.Java | ForEach-Object { AppPath $_ })
$javaSrc = @($javaDirs | ForEach-Object { Get-ChildItem $_ -Recurse -Filter *.java } | ForEach-Object { $_.FullName })
$entries = @()
if ($javaSrc.Count -gt 0) {
    $classes = Join-Path $stage "classes"
    New-Item -ItemType Directory -Force $classes | Out-Null
    & javac --release 11 -encoding UTF-8 '-implicit:none' -nowarn -classpath $androidJar -d $classes @javaSrc
    if ($LASTEXITCODE -ne 0) { throw "javac failed" }
    $classFiles = @(Get-ChildItem $classes -Recurse -Filter *.class | ForEach-Object { $_.FullName })
    & $d8 --release --min-api $cfg.MinSdk --lib $androidJar --output $stage @classFiles
    if ($LASTEXITCODE -ne 0) { throw "d8 failed" }
    $dex = Join-Path $stage "classes.dex"
    Assert-NoLocalPaths -Binary $dex -Workspace $remapRoot
    $entries += , @($dex, "classes.dex")
}

# --- APK ----------------------------------------------------------------------------------------
$resZip = Join-Path $stage "res.zip"
$res = if ($cfg.Res) { AppPath $cfg.Res } else { Join-Path $appDir "android\res" }
& $aapt2 compile --dir $res -o $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
$manifest = if ($cfg.Manifest) { AppPath $cfg.Manifest } else { Join-Path $appDir "android\AndroidManifest.xml" }
$unsigned = Join-Path $stage "unsigned.apk"
& $aapt2 link -o $unsigned -I $androidJar --manifest $manifest `
    --min-sdk-version $cfg.MinSdk --target-sdk-version $cfg.TargetSdk --version-code $versionCode --version-name $versionName `
    --auto-add-overlay $resZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

# classes.dex (compressed) and the libraries (stored, so Android maps them in place once zipalign has
# page-aligned them), with a fixed timestamp: same inputs, same APK bytes before signing. The JDK's
# jar does it: Windows PowerShell's ZipArchive writes "no compression" entries as Deflate, which
# Android then refuses to load with extractNativeLibs="false".
$jar = Join-Path (Split-Path -Parent (Get-Command javac).Source) "jar$exe"
$pack = Join-Path $stage "pack"
if (Test-Path $pack) { Remove-Item -Recurse -Force $pack }
foreach ($e in ($entries + $libs)) {
    $dst = Join-Path $pack ($e[1] -replace '/', [IO.Path]::DirectorySeparatorChar)
    New-Item -ItemType Directory -Force (Split-Path -Parent $dst) | Out-Null
    Copy-Item $e[0] $dst
}
$date = @()
if ((& $jar --help 2>&1 | Out-String) -match '--date') { $date = @("--date=2000-01-01T00:00:02Z") }
& $jar --update --no-manifest @date --file $unsigned -C $pack "classes.dex"
if ($LASTEXITCODE -ne 0) { throw "jar (classes.dex) failed" }
& $jar --update --no-manifest --no-compress @date --file $unsigned -C $pack "lib"
if ($LASTEXITCODE -ne 0) { throw "jar (lib) failed" }

$aligned = Join-Path $stage "aligned.apk"
& $zipalign -f -P 16 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

$signed = Join-Path $stage "signed.apk"
$env:OPENRIG_APKSIGNER_KS_PASS = $key.StorePass
$env:OPENRIG_APKSIGNER_KEY_PASS = $key.KeyPass
try {
    & $apksigner sign --ks $key.Store --ks-pass env:OPENRIG_APKSIGNER_KS_PASS --key-pass env:OPENRIG_APKSIGNER_KEY_PASS --ks-key-alias $key.Alias --out $signed $aligned
    if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }
} finally {
    Remove-Item Env:OPENRIG_APKSIGNER_KS_PASS, Env:OPENRIG_APKSIGNER_KEY_PASS -ErrorAction SilentlyContinue
}
& $apksigner verify $signed
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }

Copy-Item $signed $out
$hash = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$out.sha256" -Value "$hash  $(Split-Path -Leaf $out)" -Encoding Ascii
Add-Content -Path $ledger -Value ("{0}`t{1}`t{2}`t{3}`t{4}`t{5}" -f $build, $versionName, (Split-Path -Leaf $out), $commit, $key.From, (Get-Date -Format "yyyy-MM-dd HH:mm")) -Encoding Ascii
$mb = [Math]::Round((Get-Item $out).Length / 1MB, 1)
Write-Host "Built $out ($mb MB, signed: $($key.From))"
Write-Host "SHA256 $hash"

if ($Install) {
    $adb = Join-Path $sdk "platform-tools\adb$exe"
    $adbArgs = @()
    if ($Device) { $adbArgs += @("-s", $Device) }
    & $adb @adbArgs install -r $out
    if ($LASTEXITCODE -ne 0) { throw "adb install failed (a build signed with another key needs the old one uninstalled first)" }
    if ($cfg.LaunchActivity) {
        & $adb @adbArgs shell am start -n "$($cfg.Package)/$($cfg.LaunchActivity)" | Out-Null
        Write-Host "Installed and started on the device"
    }
}
