//! UI intents & transient window state for OpenRig for ToneX One.

use pod_midi::map::Target;

pub enum Intent {
    Tone3000(crate::tone3000::Request),
    MidiReconnect,
    MidiLearn(Target),
    MidiCancelLearn,
    MidiForget(Target),
    MidiClear,
    MidiExport,
    MidiImport,
    KeyLearn(Target),
    KeyCancelLearn,
    KeyForget(Target),
    KeyClear,
    Tonex(crate::tonex::TonexIntent),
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
}
