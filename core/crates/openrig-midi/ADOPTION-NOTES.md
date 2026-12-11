# Moving OpenRig for ToneX One onto `openrig-midi`

These notes cover what the ToneX app (`tonex-one/software-wave`) would change to use `openrig-midi`
for the generic controller parts it gets from its own `pod-midi` crate. **Status (2026-12-10, ToneX
`feat/android` c10f949):** sections 0 and 3 are done (ports on `MidiService`, one wired controller
picked with `PortFilter::only` plus every Bluetooth one, map files by profile with the old name as a
fallback, MMC through `MidiConfig::sysex`); the maps and router (sections 1, 2, 4) stay pod-midi's. The pedal protocol (`pod-midi::tonex`, `tonex_comp`, `resample`) stays in `pod-midi`.

## 0. Why switch: the controller is opened on the UI thread today (rule 5)

`TonexOneRig::connect_midi` (`app/src/app.rs`) runs on the egui thread at startup and again on
**Intent::MidiReconnect**. It calls `MidiSurface::connect`, then `Controller::open_preferred`, then:

- `input_names()`: enumerates WinMM ports (`MidiInput::new` + `ports()` + `port_name()`);
- `Controller::open`: runs `MidiInput::connect` and `MidiOutput::connect`.

WinMM `connect` can block for seconds on a stalled USB driver, and that freezes the window.
`Controller::show_leds` also sends `midiOutShortMsg` on the UI thread every frame a light changes.
Only the close is already moved off it (`impl Drop for Controller`).

With `openrig-midi`, all of that (enumeration, open, close, LED sends, hot-plug) runs on the
service's worker thread or on close threads. The UI thread only drains a channel.

A side gain: today a controller plugged in after start-up isn't noticed until the user presses
Reconnect. The service picks it up within a second.

## 1. What moves from `pod-midi` to `openrig-midi`

| `pod-midi` today | `openrig-midi` | Notes |
|---|---|---|
| `lib.rs` `Message { Note, Cc }`, `Message::parse`, `Message::control` | `Message` (adds `Program`), `parse`, `control`, `is_press`, `value` | `match` on `Message` gains a `Program` arm. Use `msg.is_press()` instead of the hand-written `pressed` in `MidiSurface::pump`. |
| `lib.rs` `init_os_midi` | `openrig_midi::init_os_midi` | Same code. |
| `map.rs` `Control` | `Control` (adds `Program`, `ProgramAny`) | Same JSON. |
| `map.rs` `Light`, `Mapping`, `MidiMap` | `Light`, `Mapping<Target>`, `MidiMap<Target>` | Same JSON (new fields are left out when unset). `MidiMap::from_json` returns a `Result`: add `.ok()` where an `Option` is expected. |
| `map.rs` `Target` | stays in the app (or `pod-midi`) | Add `impl MidiTarget for Target` (section 2). Keep the legacy POD variants: the files are shared with OpenRig for POD HD Pro. |
| `device.rs` `Controller`, `input_names`, `open_preferred`, `Waker` | `MidiService`, `MidiConfig`, `PortFilter`, `Waker` | Section 3. |
| `device.rs` `is_controller_port` | `PortFilter` + `MidiConfig::client_name` | `PortFilter::default().exclude_containing(tonex::PORT_MATCH).exclude_prefix(tonex::MIDI_IN_CLIENT).exclude_prefix(tonex::MIDI_OUT_CLIENT)`. `Midi Through` and the service's own ports are skipped by default. |
| `device.rs` `lit_velocity` | `known_lit_value` / `DeviceId::lit_value` | Same table. |
| `router.rs` `Router` (learn, forget, clear, replace, `take_changed`, lights, `import`) | `MidiMap<Target>` (or `MidiMaps<Target>`) | `learn` → `start_learn`, `handle_tonex` → `handle` + section 4, `tonex_leds` → `lights(\|t\| tonex::target_is_on(t, state), lit)`, `import` → `assign` + `set_light` per mapping. |
| `router.rs` `TonexAction`, `press_action` | stay in the app | Still shared with the keyboard map. |
| `views/midi_menu.rs` `light_hint` | `known_light_hint` | Same text. |
| `views/midi_menu.rs` `describe`, `short` | `Control::describe`, `Control::short_label` | Core says "note 36" where ToneX says "pad 36". Keep the app's wording if preferred, but cover `Program` / `ProgramAny`. |

The pedal's own mapping table stays ToneX code but works on `MidiMap<Target>` unchanged:
`pedal_stored`, `pedal_map_entry`, `pedal_map_full_for`, `sync_midi_map_to_device`, and the
import of mappings made on the pedal.

## 2. `impl MidiTarget for Target`

| Kind | Targets | Behaviour vs today |
|---|---|---|
| `Trigger` | `TonexPreset`, `TonexSave`, `TonexStompMode`, `TonexAbCompare`, `TonexTapTempo`, `TonexDiRec`, `TonexDiPlay`, `TonexTogglePanel`, `TonexLoopTap`, `TonexLoopStop`, `TonexLoopClear`, the legacy POD button targets | Same: fires on press. |
| `OnOff`, `Latching` default | `TonexBypass`, `TonexTuner`, `TonexTrails`, `TonexToggleBlock`, `TonexSplitToggle`, `TonexDelayKillDry`, `TonexAutosave` | Same by default (flip on 64+, ignore below 64). New: the user can pick Momentary per mapping. |
| `OnOff`, `default_mode() = Momentary` | `TonexFreezeTrigger` | Same as today's `FreezeTrigger(pressed)` on both edges. |
| `Continuous` | `TonexParam`, `TonexFxParam`, `TonexSplitBlend`, `TonexLoopLevel`, `TonexLoopTone`, legacy `Param` | Same for CCs. New: input and output ranges per mapping. |

Lights don't depend on the kind: `lights()` lights every mapping for which `target_is_on` returns
`Some`, presets and stomp modes included, as today.

## 3. `MidiSurface` on `MidiService`

- Start the service once in `TonexOneRig::new`, after `init_os_midi()`. Use
  `MidiConfig { client_name: "pod-hd-open".into(), filter: <section 1>, ..Default::default() }`
  and a waker of `ctx.request_repaint()`. Keeping the old client name means ALSA port names stay
  the same.
- Each frame, `MidiSurface::pump` drains `midi.poll()`:
  - **Connected:** load that controller's map from `pod_store::midi_map_path(data_dir, device.profile())`.
  - **Message:** run it through the map (section 4), and record it as `last_pressed` when `message.is_press()`.
  - **Disconnected:** drop the map after saving it if it changed.
- **Lights:** `midi.show_lights(&device, &map.lights(...))` every frame. Only changes go out, and
  everything is sent again after a replug.
- **Reconnect:** `Intent::MidiReconnect` → `midi.reconnect()`. It no longer needs to rebuild the surface.
- **Map file names:** `device.profile()` is the port name without OS decorations. On Windows and
  macOS that matches today's file names for a single controller. On Linux, today's names carry the
  ALSA `client:port` numbers, so every replug lost its file; read the old name once as a fallback
  when the profile file is missing. A second identical controller gets `… #2`.
- **Several controllers:** the service opens every controller, not only an APC first. The top-bar
  pill shows one device name today: either show "MIDI · n controllers" with a list, or use
  `MidiMaps<Target>` and keep showing the controller last pressed. Learn should go through
  `MidiMaps` so it binds on whichever controller sends first.

## 4. Message → `TonexAction`

`Router::handle_tonex` becomes `map.handle(msg)` followed by one match:

- `Action::Trigger(t)` → `press_action(&t)`.
- `Action::Toggle(t)` → `press_action(&t)`. Every OnOff target's press action is already a toggle.
- `Action::Set(t, on)` → for `TonexFreezeTrigger`, `FreezeTrigger(on)`. For the others, toggle only
  when `tonex::target_is_on(&t, state) != Some(on)`, which keeps a latching switch in step.
- `Action::Value(t, v)` → `SetCc`, `SetFxParam`, `SetSplitBlend`, `SetLooperLevel` or `SetLooperTone`.
- `MapOutcome::Learned { .. }` → today's learn path (pedal-memory check, save).

Non-ToneX targets keep returning nothing, as today.

## 5. Behaviour differences to check when switching

- **Learn for a continuous target ignores pads.** Today a Note On binds to a knob target and then
  does nothing. A Program Change learned for a continuous target binds "any program" on its
  channel.
- **A note mapped to a continuous target** (only possible from an old or hand-edited file) now
  sets the value from the velocity. Today it does nothing.
- **Learning a target onto a new control keeps its light, mode and ranges.** Today the light is dropped.
- **Mappings the pedal runs by itself ignore Momentary and the ranges.** This covers a controller
  plugged into the pedal, and mappings synced to its table. The firmware flips on 64+ and passes
  values through unscaled (`fw/main.c` `dispatch_midi_map`). Until the firmware reads a mode
  (tracker r28 suggests `arg1` of `midi_map_entry_t`, unused for toggles), don't store mappings
  that use a mode or range on the pedal: `pedal_stored` should count them as app-only. The Keys /
  MIDI pill should say why.
- **The mapping UI** (`openrig_core::mapping`) needs a Latching / "Momentary (on/off by value)"
  choice for on/off mappings, and input/output range fields for continuous ones. That is a core UI
  change of its own (its own ledger row).

## 6. Dependencies

- `openrig-midi` uses midir 0.10, the same version as `pod-midi`, so switching adds no second midir.
- Once `device.rs`, `map.rs`' generic types and `router.rs` are gone, `pod-midi` keeps midir only
  for the pedal itself.
