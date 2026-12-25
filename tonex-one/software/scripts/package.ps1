# Checks and builds OpenRig for ToneX One and puts it, versioned, in the main checkout's dist\
# (tonex-one\software\dist), also when run from a worktree such as software-v16.
#   powershell -ExecutionPolicy Bypass -File scripts\package.ps1

param(
    # When every check has passed already (scripts\check.ps1).
    [switch]$SkipChecks,
    # Build without a TONE3000 key on purpose (users would paste their own).
    [switch]$AllowNoKey
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
# Workspace root holding core\ and tonex-one\ (same layout in the public mirror).
$workspace = (Resolve-Path (Join-Path $root "..\..")).Path
. (Join-Path $workspace "core\packaging\windows-exe.ps1")

# tone3000.key is in this checkout or, for a worktree, in the main one.
$keyRoot = if (Test-Path (Join-Path $root "tone3000.key")) { $root } else { Join-Path $workspace "tonex-one\software" }
New-OpenRigExe -Root $root -Workspace $workspace -Package tonex-one-software -Bin openrig-tonex-one `
    -Name OpenRig-for-ToneX-One -KeyRoot $keyRoot -SkipChecks:$SkipChecks -AllowNoKey:$AllowNoKey
