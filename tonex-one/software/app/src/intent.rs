//! UI intents & transient window state for OpenRig for ToneX One.

use pod_midi::map::{Control, Light, Press, Target};
use std::path::PathBuf;

pub enum Intent {
    Tone3000(openrig_tone3000::Request),
    /// A TONE3000 file to load (already on this computer: the window's Load).
    Tone3000Load(openrig_tone3000::Loaded),
    /// Open the starter-pack window.
    StarterPackOpen,
    /// Download the starter pack and make it a setlist.
    StarterPackInstall,
    MidiReconnect,
    /// Show (and edit) this controller's map in the MIDI menu.
    MidiShowController(crate::midi_surface::Shown),
    /// Select a preferred wired MIDI input port (`None` = Auto), persisted across restarts.
    MidiSelectWiredPort(Option<String>),
    /// Pause (`true`) or resume (`false`) continuous live meter & spectrum SysEx streaming (DAW mode).
    SetLiveMetersPaused(bool),
    /// Ignore or re-enable a host MIDI input port (remembered across restarts, #37).
    MidiSetPortIgnored { port: String, ignored: bool },
    /// Re-enable all previously ignored host MIDI input ports (#37).
    MidiClearIgnoredPorts,
    /// The Controllers panel's Bluetooth section showed with Bluetooth not started: start it.
    BluetoothStart,
    /// Open the Controllers panel (MIDI, Bluetooth, keys) and start Bluetooth.
    OpenControllers,
    MidiLearn(Target),
    /// Learn a MIDI control scoped to the active preset only (overrides Global on that control).
    MidiLearnForPreset(Target),
    /// "Learn MIDI for Hold…": the button learned runs this when held 0.6 s.
    MidiLearnHold(Target),
    /// Learn a MIDI hold button scoped to the active preset only.
    MidiLearnHoldForPreset(Target),
    /// Learn even though the pedal's MIDI memory is full (the mapping then works only with the app).
    MidiLearnAnyway { target: Target, scope: Option<u8>, hold: bool },
    MidiCancelLearn,
    /// The answer to "already assigned: replace, add or tap / hold?" after a learn.
    MidiResolveLearn(pod_midi::router::SharedChoice),
    MidiForget(Target, Option<u8>),
    /// Remove the per-preset MIDI override on the active preset (leaving Global untouched).
    MidiForgetForPreset(Target),
    /// Open "Assign MIDI manually" for this function.
    MidiAssignOpen(Target),
    /// Map `control` to `target` by hand (`preset_slot`: `None` = Global, `Some(slot)` = per-preset);
    /// `replace`: `control` then runs nothing else in that scope.
    MidiAssign { target: Target, control: Control, by_value: bool, press: Press, preset_slot: Option<u8>, replace: bool },
    /// When this function's mapping runs (press, tap or hold).
    MidiSetPress(Target, Option<u8>, Press),
    /// Change an existing mapping's scope in place (`None` = Global, `Some(slot)` = per-preset).
    MidiSetScope { target: Target, old_scope: Option<u8>, new_scope: Option<u8> },
    /// Open the "Send to controller displays" window.
    ControllerDisplays,
    /// One of the MIDI pill's quick setups, on `channel` (0..=15, or `ANY_CHANNEL`).
    MidiQuickSetup { setup: pod_midi::quick_setup::QuickSetup, channel: u8 },
    MidiClear,
    MidiExport,
    MidiImport,
    /// The light values of this function's mapping (`None` = automatic).
    MidiSetLight(Target, Option<u8>, Option<Light>),
    /// "On/Off by value" for this function's mapping (latching switches).
    MidiSetByValue(Target, Option<u8>, bool),
    /// The default light of the controller's mappings.
    MidiSetDefaultLight(Option<Light>),
    /// Every mapping back to the default light.
    MidiResetLights,
    KeyLearn(Target),
    /// "Map Key for Hold…": the key learned runs this when held 0.6 s.
    KeyLearnHold(Target),
    KeyCancelLearn,
    KeyForget(Target),
    KeyClear,
    /// Enter (`true`) or leave Stage view, the live performance screen.
    StageView(bool),
    /// Switch Stage view between full screen (`true`) and a resizable window (`false`).
    StageFullscreen(bool),
    Tonex(crate::tonex::TonexIntent),
    /// What a mapped key does: the same as a MIDI button mapped to that function.
    ControlAction(pod_midi::router::TonexAction),
    OpenFirmware,
    /// Step 1 (and the hardware check's boot): this app's firmware for the pedal, into RAM.
    FirmwareBootRam,
    FirmwareBackupStock,
    FirmwareCancelBackup,
    /// Keep (`true`) or discard a stock backup that was waiting for the user's OK (#31).
    FirmwareSettleBackup(std::path::PathBuf, bool),
    FirmwareExportBackupCopy,
    /// Opens the file manager on the stock backup's folder, the file selected.
    FirmwareShowBackupFile(std::path::PathBuf),
    FirmwareImportBackup,
    FirmwareInstallOpenRig,
    FirmwareRestoreStock,
    FirmwareCancelFlashOp,
    /// The file a dialog above asked for was picked: carry on with it.
    FilePicked(PickedFile),
}

/// A file picked in a dialog an [`Intent`] asked for (`MidiExport`, `FirmwareImportBackup`…),
/// with what to do with it (see [`crate::file_requests`]).
pub enum PickedFile {
    MidiExport(PathBuf),
    MidiImport(PathBuf),
    /// Copy the verified stock backup `src` to `dst`.
    FirmwareBackupExport { src: PathBuf, dst: PathBuf },
    FirmwareBackupImport(PathBuf),
}

#[derive(Default)]
pub struct UiState {
    pub tone3000: openrig_tone3000::BrowserUi,
    pub starter_pack: crate::views::starter_pack::Draft,
    /// A MIDI learn waiting on "the pedal's MIDI memory is full" `(target, scope, hold)`.
    pub midi_full_prompt: Option<(Target, Option<u8>, bool)>,
    /// The "Assign MIDI manually" dialog, while open.
    pub manual_midi: Option<crate::views::midi_menu::ManualAssign>,
    /// The "Send to controller displays" window is open.
    pub displays_open: bool,
    /// Screenshot scenes: a stand-in MIDI controller and its mappings (`OPENRIG_SHOT` only).
    pub demo_midi: Option<pod_midi::router::Router>,
    /// Stage view (full screen, for playing live) is showing instead of the editor.
    pub stage_view: bool,
    /// The window was already full screen when Stage view opened.
    pub was_fullscreen: bool,
    /// Phone and tablet layouts: the pane shown, the setlist drawer, the "more" sheet.
    pub chrome: crate::views::panes::Chrome,
}
