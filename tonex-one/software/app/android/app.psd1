# What core/packaging/android/build-apk.ps1 builds for OpenRig for ToneX One.
# Paths are relative to tonex-one/software/app/.
@{
    Name           = "OpenRig for ToneX One"
    # dist/android/OpenRig-for-ToneX-One-v<version>-android.<N>.apk (core's updater looks for it on GitHub).
    DistName       = "OpenRig-for-ToneX-One"
    DistFolder     = "android"
    Package        = "fun.askit.openrig.tonexone"
    Crate          = "tonex-one-software"
    LibName        = "tonex_one_software"
    # Android 10: android.media.midi, AAudio low-latency, USB host, and OpenGL ES 3.
    MinSdk         = 29
    TargetSdk      = 35
    Workspace      = ".."
    CargoToml      = "../Cargo.toml"
    # Parent workspace holds tonex-one/ and sibling core/, so remap both cleanly.
    RemapRoot      = "../../.."
    Tone3000Key    = $true
    Abis           = @("arm64-v8a")
    # OpenRig's Java helpers driven over JNI: activity/window/prompt/files/updater/vault/http (openrig-core),
    # USB/BLE MIDI (openrig-midi), and USB host SDP loader (openrig-usb).
    Java           = @(
        "../../../core/crates/openrig-core/android/java",
        "../../../core/crates/openrig-midi/android/java",
        "../../../core/crates/openrig-usb/android/java"
    )
    Res            = "android/res"
    Manifest       = "android/AndroidManifest.xml"
    LaunchActivity = "fun.askit.openrig.core.OpenRigActivity"
}
