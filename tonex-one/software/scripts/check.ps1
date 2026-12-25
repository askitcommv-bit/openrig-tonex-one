# Runs every check OpenRig for ToneX One has to pass, side by side: tests, clippy, macOS and Android.
#   powershell -ExecutionPolicy Bypass -File scripts\check.ps1

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$workspace = (Resolve-Path (Join-Path $root "..\..")).Path
. (Join-Path $workspace "core\packaging\app-checks.ps1")

$checks = Start-AppChecks -Root $root -Workspace $workspace -Package tonex-one-software
try { Wait-AppChecks $checks } finally { Stop-AppChecks $checks }
