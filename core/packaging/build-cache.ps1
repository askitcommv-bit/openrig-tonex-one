# Where builds and checks keep what cargo compiled between runs: <workspace>\.build\<name>, shared
# by all OpenRig apps (dot-source it).
#
# The libraries from crates.io are most of a build from nothing and are the same from one version to
# the next, so they stay. Our own crates change every time and are cleaned up after packaging.
# .build can be deleted at any time; the next build is only slower.

function Get-BuildCache([Parameter(Mandatory)][string]$Workspace, [Parameter(Mandatory)][string]$Name) {
    $folder = Join-Path $Workspace ".build\$Name"
    New-Item -ItemType Directory -Force $folder | Out-Null
    # Cargo marks only the folders it made itself, and cleans no others. Backup programs skip them too.
    $tag = Join-Path $folder "CACHEDIR.TAG"
    if (-not (Test-Path $tag)) { Set-Content $tag "Signature: 8a477f597d28d172789f06886806bc55" -Encoding Ascii }
    $folder
}

# Removes what cargo compiled of our own crates. $Folder: the cargo workspace that was built;
# $Options: how (--release, --profile quick, --target ...).
function Clear-OwnCrates([Parameter(Mandatory)][string]$Folder, [Parameter(Mandatory)][string]$Cache, [string[]]$Options) {
    Push-Location $Folder
    try {
        $packages = (cargo metadata --format-version 1 --locked --offline | ConvertFrom-Json).packages
        $own = $packages | Where-Object { -not $_.source -and $_.manifest_path -notmatch '[\\/]vendor[\\/]' }
        $names = foreach ($p in $own) { "-p"; $p.name }
        cargo clean --quiet --target-dir $Cache @Options @names
        if ($LASTEXITCODE -ne 0) { Write-Warning "Couldn't clean up $Cache; it can be deleted by hand." }
        # cargo clean leaves most of these, and only our own crates have them.
        Get-ChildItem $Cache -Recurse -Depth 3 -Directory -Filter incremental | Remove-Item -Recurse -Force
    } finally {
        Pop-Location
    }
}
