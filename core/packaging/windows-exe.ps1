# Checks and builds an OpenRig app's Windows .exe and puts it, versioned, in dist\ with its .sha256
# (dot-source it):
#
#   . "$workspace\core\packaging\windows-exe.ps1"
#   New-OpenRigExe -Root $root -Workspace $workspace -Package openrig-v2 -Bin openrig -Name OpenRig
#
# The checks (app-checks.ps1) run while the program is built. Refused: a version that is in dist\
# already, an app that fails a check, and a binary with local paths or without the TONE3000 key it
# was built with.
#
# What was compiled is kept as build-cache.ps1 says; with CARGO_TARGET_DIR set, or in CI, cargo's own
# way applies.

. (Join-Path $PSScriptRoot "release-hygiene.ps1")
. (Join-Path $PSScriptRoot "tone3000-key.ps1")
. (Join-Path $PSScriptRoot "app-checks.ps1")

function New-OpenRigExe {
    param(
        # The cargo workspace of the app.
        [Parameter(Mandatory)][string]$Root,
        # The folder with core\ and the apps.
        [Parameter(Mandatory)][string]$Workspace,
        [Parameter(Mandatory)][string]$Package,
        [Parameter(Mandatory)][string]$Bin,
        # The file is <Name>-v<version>.exe.
        [Parameter(Mandatory)][string]$Name,
        # Where tone3000.key is, when not in Root.
        [string]$KeyRoot = $Root,
        [switch]$AllowNoKey,
        # The checks ran already. In CI they never run here: it has steps of its own for them.
        [switch]$SkipChecks
    )
    $ErrorActionPreference = "Stop"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $version = (Select-String -Path (Join-Path $Root "Cargo.toml") -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches.Groups[1].Value
    if (-not $version) { throw "No workspace version in $Root\Cargo.toml" }
    $out = Join-Path (Get-ReleaseDistDir -Root $Root) "$Name-v$version.exe"
    if (Test-Path $out) { throw "Refusing to overwrite existing $out - bump version in Cargo.toml first." }

    # Before the settings below, which are for the release only.
    $checks = if (-not $SkipChecks -and -not $env:CI) { Start-AppChecks -Root $Root -Workspace $Workspace -Package $Package }
    $ownCache = -not $env:CARGO_TARGET_DIR -and -not $env:CI
    if ($ownCache) { $env:CARGO_TARGET_DIR = Get-BuildCache $Workspace "windows" }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "target" }
    Push-Location $Root
    try {
        Import-Tone3000Key -Root $KeyRoot -AllowNoKey:$AllowNoKey | Out-Null
        Set-ReleasePathRemap -Workspace $Workspace
        # --locked: the committed Cargo.lock must match the committed sources.
        cargo build --release --locked -p $Package --bin $Bin
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
        $built = Join-Path $target "release\$Bin.exe"
        if (-not (Test-Path $built)) { throw "Expected built binary at $built" }
        Assert-NoLocalPaths -Binary $built -Workspace $Workspace
        Assert-Tone3000KeyBaked -Binary $built
        if ($checks) { Wait-AppChecks $checks }
        Copy-Item $built $out
    } finally {
        if ($checks) { Stop-AppChecks $checks }
        Remove-Item Env:CARGO_ENCODED_RUSTFLAGS, Env:TONE3000_PUBLISHABLE_KEY -ErrorAction SilentlyContinue
        if ($ownCache) { Remove-Item Env:CARGO_TARGET_DIR }
        Pop-Location
    }

    $hash = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLower()
    Set-Content -Path "$out.sha256" -Value "$hash  $(Split-Path -Leaf $out)" -Encoding Ascii
    Write-Host ("Built {0} in {1:N0} s" -f $out, $clock.Elapsed.TotalSeconds)
    Write-Host "SHA256 $out.sha256 ($hash)"

    if ($ownCache) { Clear-OwnCrates $Root $target @("--release") }
    if ($checks) { Clear-AppChecks $checks }
}
