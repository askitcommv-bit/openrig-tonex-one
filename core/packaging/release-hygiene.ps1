# Release hygiene shared by every OpenRig app's Windows packaging script (dot-source it).
#
#   . "$workspace\core\packaging\release-hygiene.ps1"
#   Set-ReleasePathRemap -Workspace $workspace      # before `cargo build --release`
#   Assert-NoLocalPaths  -Binary $built -Workspace $workspace   # before copying to dist\
#   $dist = Get-ReleaseDistDir -Root $root          # where versioned builds go
#
# Release binaries must not carry the builder's local paths (workspace, user folder, cargo home):
# scanners pull them out of published files and request them as URLs. rustc embeds source paths
# in panic messages and file!(); --remap-path-prefix rewrites them at compile time.

function Get-LocalPathPrefixes([string]$Workspace) {
    $userHome = [Environment]::GetFolderPath("UserProfile")
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userHome ".cargo" }
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $userHome ".rustup" }
    # Ordered broad -> specific: rustc applies the LAST matching --remap-path-prefix.
    [ordered]@{
        $userHome   = "~"
        $cargoHome  = "cargo"
        $rustupHome = "rustup"
        (Resolve-Path $Workspace).Path.TrimEnd('\') = "openrig"
    }
}

function Set-ReleasePathRemap([Parameter(Mandatory)][string]$Workspace) {
    if ($env:RUSTFLAGS) { throw "RUSTFLAGS is set; release-hygiene sets CARGO_ENCODED_RUSTFLAGS and would ignore it" }
    $flags = foreach ($p in (Get-LocalPathPrefixes $Workspace).GetEnumerator()) {
        "--remap-path-prefix=$($p.Key)=$($p.Value)"
    }
    # 0x1F-separated, so paths with spaces survive.
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
}

function Assert-NoLocalPaths([Parameter(Mandatory)][string]$Binary, [Parameter(Mandatory)][string]$Workspace) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($Binary))
    $needles = @((Get-LocalPathPrefixes $Workspace).Keys) + @([Environment]::UserName)
    $needles = $needles | Where-Object { $_ -and $_.Length -ge 4 } |
        ForEach-Object { $_; $_.Replace('\', '/') } | Select-Object -Unique
    $hits = foreach ($n in $needles) {
        $i = $text.IndexOf($n, [StringComparison]::OrdinalIgnoreCase)
        if ($i -ge 0) { "  '$n' e.g. ...$($text.Substring([Math]::Max(0, $i - 20), [Math]::Min(100, $text.Length - [Math]::Max(0, $i - 20))) -replace '[^\x20-\x7e]', '.')..." }
    }
    if ($hits) { throw "Refusing to package ${Binary}: it contains local paths:`n$($hits -join "`n")" }
    Write-Host "No local paths in $(Split-Path -Leaf $Binary)"
}

# The app's dist\ in its main checkout. A build made in a git worktree (a branch checked out next
# to the main folder, e.g. software-wave) lands there too, so every version sits in one place and
# the "never overwrite a version" check sees them all. Outside git (a source download): $Root\dist.
function Get-ReleaseDistDir([Parameter(Mandatory)][string]$Root) {
    $main = $Root
    $common = $null
    # Not a git checkout (or no git): stderr would throw under $ErrorActionPreference = "Stop".
    try { $common = git -C $Root rev-parse --path-format=absolute --git-common-dir 2>$null } catch { $common = $null }
    if ($LASTEXITCODE -eq 0 -and $common) {
        $common = $common.Trim()
        # git prints forward slashes; only Windows wants them turned (Linux / macOS runners don't).
        if (($PSVersionTable.PSVersion.Major -lt 6) -or $IsWindows) { $common = $common.Replace('/', '\') }
        $main = Split-Path -Parent $common
    }
    $global:LASTEXITCODE = 0
    $dist = Join-Path $main "dist"
    New-Item -ItemType Directory -Force $dist | Out-Null
    (Resolve-Path $dist).Path
}
