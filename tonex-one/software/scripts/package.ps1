# Builds an optimized standalone ToneX One Software binary and copies it, versioned, to the main
# checkout's dist\ (tonex-one\software\dist), also when run from a worktree such as software-wave.
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\package.ps1

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
# Workspace root holding core\ and tonex-one\ (same layout in the public mirror).
$workspace = (Resolve-Path (Join-Path $root "..\..")).Path
. (Join-Path $workspace "core\packaging\release-hygiene.ps1")

$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches.Groups[1].Value
if (-not $version) { throw "No workspace version in Cargo.toml" }

if (Test-Path "tone3000.key") {
    $key = (Get-Content "tone3000.key" -Raw).Trim()
    if (-not $key.StartsWith("t3k_pub_")) { throw "tone3000.key must hold the publishable key (t3k_pub_...)" }
    $env:TONE3000_PUBLISHABLE_KEY = $key
} else {
    Write-Host "No tone3000.key: the app will ask for a TONE3000 publishable key if used"
}

# The main checkout's dist\ (tonex-one\software\dist), also when building in a worktree.
$dist = Get-ReleaseDistDir -Root $root
$out = Join-Path $dist "OpenRig-for-ToneX-One-v$version.exe"
if (Test-Path $out) { throw "Refusing to overwrite existing $out - bump version in Cargo.toml first." }

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$built = Join-Path $targetDir "release\tonex-one-software.exe"

Set-ReleasePathRemap -Workspace $workspace
cargo build --release -p tonex-one-software --bin tonex-one-software
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
if (-not (Test-Path $built)) { throw "Expected built binary at $built" }
Assert-NoLocalPaths -Binary $built -Workspace $workspace

Copy-Item $built $out -Force

# Guard against issue #5: empty client_id when a key was supposed to be baked in.
if ($env:TONE3000_PUBLISHABLE_KEY) {
    $key = $env:TONE3000_PUBLISHABLE_KEY.Trim()
    findstr.exe /C:"$key" /M "$out" > $null
    if ($LASTEXITCODE -ne 0) {
        throw "Packaged $out is missing baked TONE3000 key (TONE3000_PUBLISHABLE_KEY was set). Refusing to ship a blank client_id build."
    }
    Write-Host "TONE3000 publishable key present in packaged binary"
}

$hash = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLower()
$leaf = Split-Path -Leaf $out
$shaOut = "$out.sha256"
Set-Content -Path $shaOut -Value "$hash  $leaf" -Encoding Ascii
Write-Host "Built $out"
Write-Host "SHA256 $shaOut ($hash)"
