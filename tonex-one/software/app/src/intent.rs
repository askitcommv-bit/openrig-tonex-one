//! UI intents & transient window state for OpenRig for ToneX One.

use pod_midi::map::{Control, Light, Target};

pub enum Intent {
    Tone3000(crate::tone3000::Request),
    MidiReconnect,
    MidiLearn(Target),
    /// Learn even though the pedal's MIDI memory is full (the mapping then works only with the app).
    MidiLearnAnyway(Target),
    MidiCancelLearn,
    MidiForget(Target),
    MidiClear,
    MidiExport,
    MidiImport,
    /// The light values of the mapping on this control (`None` = automatic).
    MidiSetLight(Control, Option<Light>),
    /// The default light of the controller's mappings.
    MidiSetDefaultLight(Option<Light>),
    /// Every mapping back to the default light.
    MidiResetLights,
    KeyLearn(Target),
    KeyCancelLearn,
    KeyForget(Target),
    KeyClear,
    Tonex(crate::tonex::TonexIntent),
    /// What a mapped key does: the same as a MIDI button mapped to that function.
    ControlAction(pod_midi::router::TonexAction),
    OpenFirmware,
    FirmwareBootRam,
    FirmwareBackupStock,
    FirmwareCancelBackup,
    FirmwareExportBackupCopy,
    FirmwareImportBackup,
    FirmwareInstallOpenRig,
    FirmwareRestoreStock,
    FirmwareCancelFlashOp,
}

#[derive(Default)]
pub struct UiState {
    pub tone3000: crate::views::tone3000::Draft,
    /// A MIDI learn waiting on "the pedal's MIDI memory is full".
    pub midi_full_prompt: Option<Target>,
    /// Screenshot scenes: a stand-in MIDI controller and its mappings (`OPENRIG_SHOT` only).
    pub demo_midi: Option<pod_midi::router::Router>,
}
