# The TONE3000 publishable key in an OpenRig app's Windows release (dot-source it), used next to
# release-hygiene.ps1:
#
#   . "$workspace\core\packaging\tone3000-key.ps1"
#   Import-Tone3000Key -Root $root               # before `cargo build --release`
#   Assert-Tone3000KeyBaked -Binary $built       # after it, before copying to dist\
#
# The key comes from TONE3000_PUBLISHABLE_KEY when it is already set (a CI secret), otherwise from
# <Root>\tone3000.key (gitignored, one line: t3k_pub_...). The app bakes it in with
# pod_tone3000::key::built_in(); pod-tone3000's build script refuses anything but a publishable key.
#
# A release without a key is refused: its TONE3000 sign-in would need every user to paste a key.
# Build one on purpose with -AllowNoKey (or OPENRIG_ALLOW_NO_TONE3000_KEY=1). Plain
# `cargo build --release` from source never needs a key.
#
# The key is never printed, and is only read in-process (no command line carries it).

# $null when $Key may be baked in, else why not. Same rules as pod_tone3000::key::check.
function Test-Tone3000PublishableKey([string]$Key) {
    $k = "$Key".Trim()
    $lower = $k.ToLowerInvariant()
    if (-not $k) { return "it is empty" }
    if ($lower.StartsWith("t3k_sec_") -or $lower.StartsWith("t3k_cs_") -or $lower.Contains("_secret")) {
        return "that is a secret key: never put it in an app. Use the publishable key (t3k_pub_...)"
    }
    if ($k -cnotmatch '^t3k_pub_[\x21-\x7e]+$') { return "a TONE3000 publishable key starts with t3k_pub_" }
    $null
}

# Sets TONE3000_PUBLISHABLE_KEY for the build. $true with a key; $false only with -AllowNoKey.
function Import-Tone3000Key([Parameter(Mandatory)][string]$Root, [switch]$AllowNoKey) {
    $file = Join-Path $Root "tone3000.key"
    $key = $env:TONE3000_PUBLISHABLE_KEY
    $source = "TONE3000_PUBLISHABLE_KEY"
    if (-not "$key".Trim() -and (Test-Path $file)) {
        $key = [IO.File]::ReadAllText($file)
        $source = $file
    }
    if (-not "$key".Trim()) {
        if ($AllowNoKey -or $env:OPENRIG_ALLOW_NO_TONE3000_KEY -eq "1") {
            Remove-Item Env:TONE3000_PUBLISHABLE_KEY -ErrorAction SilentlyContinue
            Write-Warning "Building WITHOUT a TONE3000 key (allowed): users will have to paste their own publishable key."
            return $false
        }
        throw ("No TONE3000 key: put the publishable key (t3k_pub_...) in $file or set TONE3000_PUBLISHABLE_KEY. " +
            "To release without TONE3000 sign-in on purpose, pass -AllowNoKey (or set OPENRIG_ALLOW_NO_TONE3000_KEY=1).")
    }
    $why = Test-Tone3000PublishableKey $key
    if ($why) { throw "${source}: $why" }
    $env:TONE3000_PUBLISHABLE_KEY = $key.Trim()
    Write-Host "TONE3000 publishable key from $source (not shown)"
    $true
}

# Refuses a binary that was built with a key but doesn't carry it (GitHub issue #5: a build with a
# blank client_id). Skipped only when Import-Tone3000Key allowed a release without a key.
function Assert-Tone3000KeyBaked([Parameter(Mandatory)][string]$Binary) {
    $key = "$env:TONE3000_PUBLISHABLE_KEY".Trim()
    if (-not $key) {
        Write-Warning "No TONE3000 key in this build (allowed): not checking $(Split-Path -Leaf $Binary)."
        return
    }
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($Binary))
    if ($text.IndexOf($key, [StringComparison]::Ordinal) -lt 0) {
        throw ("Refusing to package ${Binary}: TONE3000_PUBLISHABLE_KEY was set but the key is not in the binary " +
            "(sign-in would send a blank client_id). Does the app read pod_tone3000::key::built_in()?")
    }
    Write-Host "TONE3000 publishable key present in $(Split-Path -Leaf $Binary)"
}
