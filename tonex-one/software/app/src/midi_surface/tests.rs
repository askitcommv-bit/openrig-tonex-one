use super::*;
use pod_midi::map::{Control, Press, Target};
use pod_midi::Message;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("openrig-midi-surface-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn device(key: &str, name: &str) -> DeviceId {
    openrig_midi::device::assign_profiles(&[(key.to_string(), name.to_string())]).remove(0)
}

#[test]
fn mappings_set_up_without_a_controller_carry_over_to_the_next_one() {
    let dir = temp_dir("carry");

    let mut s = MidiSurface::open_in(&dir);
    assert!(!s.is_connected());
    assert!(!s.syncs_to_pedal(), "an untouched map never replaces the pedal's");
    let c = Control::Pc { channel: 0, program: 3 };
    s.edit(|r| r.assign(c, Target::TonexBypass, false, Press::Any));
    assert!(s.syncs_to_pedal(), "edited without a controller: goes to the pedal");

    let s = MidiSurface::open_in(&dir);
    assert_eq!(s.router().map().control_of(&Target::TonexBypass), Some(c));

    std::fs::create_dir_all(dir.join("midi")).unwrap();
    std::fs::write(last_controller_path(&dir), "FCB1010").unwrap();
    let mut s = MidiSurface::open_in(&dir);
    assert_eq!(s.name(), "FCB1010");
    assert!(s.router().map().mappings.is_empty(), "the FCB1010 has no map yet");
    s.edit(|r| r.assign(c, Target::TonexTuner, false, Press::Any));
    assert!(dir.join("midi").join("FCB1010.json").exists());
    s.edit(|r| r.assign(c, Target::TonexTrails, false, Press::Any));
    let note = learn_notice(s.router().map(), c, &Target::TonexTrails, None).expect("shares the control");
    assert!(note.contains("Also runs ToneX tuner on/off: both will run."), "{note}");
    assert_eq!(learn_notice(s.router().map(), Control::Note { channel: 0, note: 1 }, &Target::TonexSave, None), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edits_made_without_a_controller_still_reach_the_pedal_after_a_restart() {
    let dir = temp_dir("pending");
    let fw = pod_midi::tonex::PedalFw::CURRENT;

    let mut s = MidiSurface::open_in(&dir);
    assert!(!s.has_pedal_mappings(fw));
    for program in 0..16u8 {
        s.edit(|r| r.assign(Control::Pc { channel: 0, program }, Target::TonexPreset { slot: program }, false, Press::Any));
    }
    assert!(s.has_pedal_mappings(fw), "presets on Program Change run on the pedal");

    let mut s = MidiSurface::open_in(&dir); // OpenRig restarted
    assert!(s.syncs_to_pedal(), "still waiting for the pedal after a restart");
    s.synced_to_pedal();
    assert!(!s.syncs_to_pedal());
    let mut s = MidiSurface::open_in(&dir);
    assert!(!s.syncs_to_pedal(), "once the pedal has them, a restart doesn't send them again unasked");

    let learned = pod_midi::map::Mapping { control: Control::Cc { channel: 0, cc: 70 }, target: Target::TonexBypass, ..s.router().map().mappings[0].clone() };
    s.take_in_from_pedal(&[learned]);
    assert_eq!(s.router().map().control_of(&Target::TonexBypass), Some(Control::Cc { channel: 0, cc: 70 }));
    assert!(!s.syncs_to_pedal());
    assert!(!MidiSurface::open_in(&dir).syncs_to_pedal());

    s.edit(|r| r.assign(Control::Cc { channel: 0, cc: 71 }, Target::TonexTuner, false, Press::Any));
    assert!(s.syncs_to_pedal() && MidiSurface::open_in(&dir).syncs_to_pedal());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_controller_button_taps_and_holds() {
    let dir = temp_dir("taphold");
    let mut s = MidiSurface::open_in(&dir);
    let stomp = Control::Cc { channel: 0, cc: 80 };
    s.edit(|r| r.assign(stomp, Target::TonexTapTempo, false, Press::Any));
    s.edit(|r| r.learn_hold(Target::TonexTuner));
    let down = Message::Cc { channel: 0, cc: 80, value: 127 };
    let up = Message::Cc { channel: 0, cc: 80, value: 0 };
    let t0 = Instant::now();
    assert!(s.handle(down, t0).is_empty(), "the press learns the hold");
    let note = s.take_learn_notice().unwrap();
    assert!(note.contains("hold → ToneX tuner on/off. A tap runs ToneX tap tempo."), "{note}");
    let ms = Duration::from_millis;

    assert!(s.handle(down, t0).is_empty(), "a tap / hold button waits");
    assert_eq!(s.holds(t0 + ms(100)).1, Some(t0 + openrig_core::press::HOLD), "and asks to be woken for the hold");
    assert_eq!(s.handle(up, t0 + ms(200)), vec![TonexAction::TapTempo], "quick release = tap");

    assert!(s.handle(down, t0 + ms(1000)).is_empty());
    let (held, due) = s.holds(t0 + ms(1000) + openrig_core::press::HOLD);
    assert_eq!(held, vec![TonexAction::ToggleTuner], "held 0.6 s = tuner, while still down");
    assert_eq!(due, None);
    assert!(s.handle(up, t0 + ms(3000)).is_empty(), "no tap after the hold");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn learning_an_assigned_control_waits_for_replace_add_or_tap_hold() {
    use pod_midi::router::SharedChoice;
    let dir = temp_dir("shared");
    let mut s = MidiSurface::open_in(&dir);
    let c64 = Control::Cc { channel: 0, cc: 64 };
    s.edit(|r| r.assign(c64, Target::TonexPreset { slot: 0 }, false, Press::Any));
    s.edit(|r| r.learn(Target::TonexPreset { slot: 1 }));
    assert!(s.handle(Message::Cc { channel: 0, cc: 64, value: 127 }, Instant::now()).is_empty());
    assert!(s.take_learn_notice().is_none(), "nothing changed yet: the prompt asks first");
    assert!(s.router().pending_learn().is_some());
    s.edit(|r| r.resolve_learn(SharedChoice::TapHold));
    let note = s.take_learn_notice().unwrap();
    assert!(note.contains("tap → ToneX slot 2. Holding it 0.6 s runs ToneX slot 1."), "{note}");
    let saved = MidiMap::from_json(&std::fs::read_to_string(&s.pedal.map_path).unwrap()).unwrap();
    assert_eq!(saved.mapping_for_target(&Target::TonexPreset { slot: 0 }).unwrap().press, Press::Hold, "and it's saved");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The wired controller as before: its own file, a new one starts from the last map, it becomes
/// the one used last, and plugging in or out is news (but not the controller found at start).
#[test]
fn a_wired_controller_brings_its_own_map_and_is_remembered() {
    let dir = temp_dir("wired");
    let mut s = MidiSurface::open_in(&dir);
    s.edit(|r| r.assign(Control::Note { channel: 0, note: 56 }, Target::TonexBypass, false, Press::Any));
    assert_eq!(s.name(), NO_CONTROLLER_YET);

    let apc = device("usb-1", "APC MINI");
    s.attach(apc.clone(), false, true);
    assert!(s.take_notice().is_none(), "found at start: no news");
    assert!(s.is_connected() && s.syncs_to_pedal() && s.shows_pedal_map());
    assert_eq!(s.name(), "APC MINI");
    assert_eq!(s.router().map().control_of(&Target::TonexBypass), Some(Control::Note { channel: 0, note: 56 }), "a new controller starts from the last map");
    assert!(pod_store::midi_map_path(&dir, "APC MINI").exists(), "saved under its own name");
    assert_eq!(last_controller(&dir).as_deref(), Some("APC MINI"));
    assert_eq!(s.pedal_lit_velocity(), 1, "an APC mini lights with 1");

    let t0 = Instant::now();
    assert_eq!(s.handle_from("usb-1", Message::Note { channel: 0, note: 56, velocity: 127 }, t0), vec![TonexAction::ToggleBypass]);
    assert_eq!(s.just_pressed(), Some(Control::Note { channel: 0, note: 56 }));
    assert!(s.handle_from("someone-else", Message::Note { channel: 0, note: 56, velocity: 127 }, t0).is_empty(), "a port with no controller does nothing");

    s.detach(&apc);
    assert!(!s.is_connected());
    assert!(s.take_notice().unwrap().contains("MIDI controller unplugged: APC MINI."));
    assert_eq!(s.name(), "APC MINI", "its map stays shown, to edit without it");
    s.attach(apc, false, false);
    assert_eq!(s.take_notice().as_deref(), Some("MIDI controller connected: APC MINI."));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mmc_buttons_arrive_as_sysex_and_run_their_mapping() {
    let dir = temp_dir("mmc");
    let mut s = MidiSurface::open_in(&dir);
    let fbv = device("usb-2", "FBV Shortboard Mk II");
    s.attach(fbv, false, true);
    s.edit(|r| r.assign(Control::Mmc { cmd: 2 }, Target::TonexTapTempo, false, Press::Any));
    let play = pod_midi::Message::parse(&[0xF0, 0x7F, 0x7F, 0x06, 0x02, 0xF7]).expect("MMC Play");
    assert_eq!(s.handle_from("usb-2", play, Instant::now()), vec![TonexAction::TapTempo]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Several controllers at once: each Bluetooth one has its own map, run in the app; the menu shows
/// the controller touched or connected last; a learn goes to whichever controller sends first; the
/// pedal only ever gets the wired controller's map.
#[test]
fn bluetooth_controllers_each_run_their_own_map_beside_the_wired_one() {
    let dir = temp_dir("bt");
    let mut s = MidiSurface::open_in(&dir);
    let apc = device("usb-1", "APC MINI");
    s.attach(apc, false, true);
    s.edit(|r| r.assign(Control::Note { channel: 0, note: 56 }, Target::TonexBypass, false, Press::Any));
    let pedal_map = s.pedal_router().map().clone();

    let phone = device("ble:AA", "OpenRig BT Midi · Moto");
    s.attach(phone.clone(), true, false);
    assert!(s.take_notice().is_none(), "Bluetooth says so itself");
    assert_eq!(s.name(), "OpenRig BT Midi · Moto", "the controller connected last is shown");
    assert!(!s.shows_pedal_map() && s.is_connected());
    assert_eq!(s.router().map().mappings.len(), 4, "its default map, not the APC's");
    assert_eq!(s.pedal_router().map(), &pedal_map, "the pedal's map is untouched");
    assert!(pod_store::midi_map_path(&dir, "OpenRig BT Midi · Moto").exists());
    assert_eq!(last_controller(&dir).as_deref(), Some("APC MINI"), "the pedal's controller stays the one used last");

    let choc = device("ble:BB", "M-VAVE Chocolate");
    s.attach(choc.clone(), true, false);
    assert_eq!(s.router().map(), &pedal_map, "an unknown controller starts from the last wired map");

    let t0 = Instant::now();
    let next = Message::Cc { channel: 0, cc: 21, value: 127 };
    assert_eq!(s.handle_from("ble:AA", next, t0), vec![TonexAction::StepPreset { forward: true }]);
    assert_eq!(s.name(), "OpenRig BT Midi · Moto", "a press shows the controller pressed");
    assert_eq!(s.handle_from("usb-1", Message::Note { channel: 0, note: 56, velocity: 127 }, t0), vec![TonexAction::ToggleBypass]);
    assert!(s.shows_pedal_map());

    // Learn started on the APC's map, then a Chocolate switch pressed: it maps the Chocolate.
    s.edit(|r| r.learn(Target::TonexTuner));
    let choc_switch = Message::Cc { channel: 0, cc: 80, value: 127 };
    assert!(s.handle_from("ble:BB", choc_switch, t0).is_empty(), "the press is learned, not run");
    assert_eq!(s.name(), "M-VAVE Chocolate");
    assert_eq!(s.router().map().control_of(&Target::TonexTuner), Some(Control::Cc { channel: 0, cc: 80 }));
    assert!(s.pedal_router().learning().is_none(), "nothing left waiting on the APC's map");
    assert_eq!(s.pedal_router().map().control_of(&Target::TonexTuner), None);
    assert_eq!(s.take_learn_notice(), None, "the control runs nothing else: nothing more to say");
    s.save_all();
    let saved = MidiMap::from_json(&std::fs::read_to_string(pod_store::midi_map_path(&dir, "M-VAVE Chocolate")).unwrap()).unwrap();
    assert_eq!(saved.control_of(&Target::TonexTuner), Some(Control::Cc { channel: 0, cc: 80 }));

    let menu = s.menu();
    assert_eq!(menu.entries.iter().map(|e| (e.name.as_str(), e.selected)).collect::<Vec<_>>(), vec![
        ("APC MINI", false),
        ("OpenRig BT Midi · Moto", false),
        ("M-VAVE Chocolate", true)
    ]);
    s.show(Shown::Wired);
    assert!(s.shows_pedal_map());
    s.show(Shown::Bluetooth("ble:nobody".into()));
    assert!(s.shows_pedal_map(), "only a connected controller can be shown");

    s.show(Shown::Bluetooth("ble:BB".into()));
    s.detach(&choc);
    assert!(s.shows_pedal_map(), "back to the wired map when the one shown goes");
    assert!(s.handle_from("ble:BB", choc_switch, t0).is_empty());
    s.detach(&phone);
    assert!(s.menu().entries.is_empty(), "one map left: nothing to pick");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preferred_wired_port_persists_unignores_and_switches_from_interface() {
    let dir = temp_dir("openrig_pref_wired");
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = MidiSurface::open_in(&dir);
    s.ports = vec![device("usb:0", "MOTU M2 MIDI"), device("usb:1", "Launchkey Mini MK3")];
    s.repick();
    assert_eq!(s.wired_pick.as_deref(), Some("MOTU M2 MIDI"));

    s.set_port_ignored("Launchkey Mini MK3", true);
    s.set_preferred_wired_port(Some("Launchkey Mini MK3".into()));
    assert_eq!(s.wired_pick.as_deref(), Some("Launchkey Mini MK3"));
    assert!(!s.ignored_ports.iter().any(|p| p == "Launchkey Mini MK3"));
    assert_eq!(s.menu().preferred_wired.as_deref(), Some("Launchkey Mini MK3"));

    let reloaded = MidiSurface::open_in(&dir);
    assert_eq!(reloaded.preferred_wired.as_deref(), Some("Launchkey Mini MK3"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn live_activity_tracks_unmapped_cc_sliders_and_held_notes_and_clears_on_detach() {
    let dir = temp_dir("openrig_live_activity");
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = MidiSurface::open_in(&dir);
    let apc = device("usb:apc", "APC MINI");
    s.attach(apc.clone(), false, true);
    let t0 = Instant::now();

    assert!(s.any_connected());
    assert!(s.last_activity().is_none());
    assert!(s.held_controls().is_empty());

    // Unmapped CC slider sweep is recorded with exact value.
    let cc = pod_midi::Message::Cc { channel: 0, cc: 48, value: 92 };
    assert!(s.handle_from("usb:apc", cc, t0).is_empty());
    let act = s.last_activity().expect("unmapped CC recorded");
    assert_eq!(act.message, cc);
    assert_eq!(act.source_name, "APC MINI");

    // Unmapped Note On marks control as held; Note Off (velocity 0) clears held and updates last_activity.
    let note_on = pod_midi::Message::Note { channel: 0, note: 36, velocity: 127 };
    let note_off = pod_midi::Message::Note { channel: 0, note: 36, velocity: 0 };
    s.handle_from("usb:apc", note_on, t0);
    assert_eq!(s.held_controls(), vec![Control::Note { channel: 0, note: 36 }]);
    s.handle_from("usb:apc", note_off, t0);
    assert!(s.held_controls().is_empty());
    assert_eq!(s.last_activity().unwrap().message, note_off);

    // Detaching clears held notes and last activity when no controllers remain.
    s.handle_from("usb:apc", note_on, t0);
    assert_eq!(s.held_controls().len(), 1);
    s.detach(&apc);
    assert!(s.held_controls().is_empty());
    assert!(s.last_activity().is_none());

    // Partial detach / claimed pedal port clears only the removed controller's held notes & stale activity.
    let bt = device("ble:pedal", "BT Controller");
    s.attach(apc.clone(), false, true);
    s.attach(bt.clone(), true, true);
    s.handle_from("ble:pedal", note_on, t0);
    assert_eq!(s.held_controls().len(), 1);
    assert!(s.last_activity().is_some());
    s.set_claimed_pedal_port(Some("ble:pedal".into()));
    assert!(s.held_controls().is_empty(), "claimed pedal port must clear held notes");
    assert!(s.last_activity().is_none(), "claimed pedal port must clear its own stale activity");
    assert!(s.any_connected(), "wired controller remains connected");

    // Replacing wired controller or re-attaching same key clears prior held notes and stale activity.
    s.handle_from("usb:apc", note_on, t0);
    assert_eq!(s.held_controls().len(), 1);
    let other_wired = device("usb:fcb", "FCB1010");
    s.attach(other_wired.clone(), false, true);
    assert!(s.held_controls().is_empty(), "replacing wired controller clears previous held notes");
    assert!(s.last_activity().is_none(), "replacing wired controller clears previous activity");
    assert!(s.router_for_key("usb:apc").is_none(), "replaced key has no router");
    assert!(s.router_for_key("usb:fcb").is_some());

    s.handle_from("usb:fcb", note_on, t0);
    assert!(s.last_activity().is_some());
    s.attach(other_wired, false, true);
    assert!(s.held_controls().is_empty(), "same-key re-attach clears held notes");
    assert!(s.last_activity().is_none(), "same-key re-attach clears stale activity");

    let _ = std::fs::remove_dir_all(&dir);
}
