# What an OpenRig app must pass before it ships, all at once (dot-source it):
#
#   . "$workspace\core\packaging\app-checks.ps1"
#   $checks = Start-AppChecks -Root $root -Workspace $workspace -Package openrig-v2
#   Wait-AppChecks $checks          # says how each went; throws when one failed
#
# Or by hand, from an app's folder:  powershell -File scripts\check.ps1
#
# The tests of the app's workspace and of the core crates it uses, clippy, and a type check of the
# app for macOS and Android (each only when its Rust target is installed). They use the `quick`
# profile (Cargo.toml): optimized like a release, but without the slow last steps.
#
# Each check has its own folder in the build cache, because two cargo runs in one folder wait for
# each other. The next run compiles only what changed, until Clear-AppChecks.

. (Join-Path $PSScriptRoot "build-cache.ps1")

function Start-AppChecks {
    param(
        [Parameter(Mandatory)][string]$Root,
        [Parameter(Mandatory)][string]$Workspace,
        [Parameter(Mandatory)][string]$Package
    )
    $core = Join-Path $Workspace "core"
    $metadata = cargo metadata --format-version 1 --locked --offline --manifest-path (Join-Path $Root "Cargo.toml") | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed" }
    $crates = Join-Path $core "crates"
    $used = $metadata.packages | Where-Object { $_.manifest_path.StartsWith($crates, [StringComparison]::OrdinalIgnoreCase) }
    $coreTests = @("test", "--locked", "--profile", "quick") + ($used | ForEach-Object { "-p"; $_.name })
    $targets = rustup target list --installed

    New-CargoRun "app tests" $Root @("test", "--locked", "--profile", "quick", "--workspace") $Workspace
    New-CargoRun "core tests" $core $coreTests $Workspace
    New-CargoRun "clippy" $Root @("clippy", "--locked", "--profile", "quick", "--workspace", "--all-targets") $Workspace
    foreach ($os in @(@("macos", "aarch64-apple-darwin"), @("android", "aarch64-linux-android"))) {
        if ($targets -contains $os[1]) {
            New-CargoRun $os[0] $Root @("check", "--locked", "--profile", "quick", "--target", $os[1], "-p", $Package, "--lib") $Workspace
        } else {
            Write-Warning "$($os[0]) isn't checked: rustup target add $($os[1])"
        }
    }
}

# Starts cargo in the background; what it says goes to a file.
function New-CargoRun([string]$Name, [string]$Folder, [string[]]$Arguments, [string]$Workspace) {
    $cache = Get-BuildCache $Workspace "checks\$($Name.Replace(' ', '-'))"
    $log = Join-Path $cache "log.txt"
    $before = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = $cache
    try {
        $process = Start-Process cmd.exe -ArgumentList "/d /c cargo $($Arguments -join ' ') > `"$log`" 2>&1" -WorkingDirectory $Folder -WindowStyle Hidden -PassThru
        $process.Handle | Out-Null   # without it, ExitCode stays empty
    } finally {
        $env:CARGO_TARGET_DIR = $before
    }
    [pscustomobject]@{ Name = $Name; Process = $process; Log = $log; Folder = $Folder; Cache = $cache; Arguments = $Arguments }
}

function Wait-AppChecks([Parameter(Mandatory)][object[]]$Checks) {
    $failed = @()
    foreach ($check in $Checks) {
        $check.Process.WaitForExit()
        $time = "{0,4:N0} s" -f ($check.Process.ExitTime - $check.Process.StartTime).TotalSeconds
        $lines = Get-Content $check.Log
        if ($check.Process.ExitCode -eq 0) {
            $passed = ($lines | Select-String '^test result: ok\. (\d+) passed' | ForEach-Object { [int]$_.Matches[0].Groups[1].Value } | Measure-Object -Sum).Sum
            Write-Host ("  ok     {0} {1}{2}" -f $time, $check.Name, $(if ($passed) { ": $passed tests" }))
        } else {
            Write-Host "  FAILED $time $($check.Name): $($check.Log)"
            $lines | Select-String '^error|panicked at|^test .* FAILED$|^thread ' -Context 0, 6 | Select-Object -First 8 | Out-Host
            $failed += $check.Name
        }
    }
    if ($failed) { throw "Not everything passed: $($failed -join ', ')" }
}

# Ends the checks that still run, with everything they started.
function Stop-AppChecks([object[]]$Checks) {
    foreach ($check in $Checks | Where-Object { -not $_.Process.HasExited }) {
        taskkill.exe /T /F /PID $check.Process.Id | Out-Null
    }
}

# Leaves only the compiled libraries for the next time.
function Clear-AppChecks([object[]]$Checks) {
    foreach ($check in $Checks) {
        $at = [array]::IndexOf($check.Arguments, "--target")
        $options = @("--profile", "quick") + $(if ($at -ge 0) { $check.Arguments[$at..($at + 1)] })
        Clear-OwnCrates $check.Folder $check.Cache $options
    }
}
