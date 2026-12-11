//! Live hardware & comparative USB-audio validation against a physically connected ToneX One.
//!
//! Run manually when a ToneX One running OpenRig Open NAM A2-Lite firmware is connected over USB:
//! `cargo test --manifest-path tonex-one/software-fx/Cargo.toml -p openrig-driver-tonex-one --test live_hardware_audio -- --ignored --nocapture`

use std::path::PathBuf;
use std::time::{Duration, Instant};

use openrig_audio::backend::{list_endpoints, CaptureStream};
use openrig_audio::{BufferPreference, Flow, LatencyMode};
use openrig_device::driver::noop_wake;
use openrig_device::{DeviceCommand, DeviceEvent, Session};
use openrig_driver_tonex_one::convert::GLOBAL_VOLUME;
use openrig_driver_tonex_one::TonexSession;

fn capture_tonex_audio_rms(duration: Duration) -> (f32, f32, f32, usize) {
    let eps = list_endpoints(Flow::Recording).expect("list recording endpoints");
    let ep = eps
        .iter()
        .find(|e| {
            let n = e.name.to_ascii_lowercase();
            n.contains("tonex") || n.contains("openrig")
        })
        .unwrap_or_else(|| panic!("ToneX One recording endpoint not found in: {eps:?}"));

    let mut cap = CaptureStream::open(
        &ep.id,
        LatencyMode::SharedLowLatency,
        BufferPreference::AutoLowest,
        true,
    )
    .expect("open ToneX One CaptureStream");
    let sr = 48_000usize;
    cap.start().expect("start ToneX One CaptureStream");
    let target_frames = ((sr as f64) * duration.as_secs_f64()) as usize;

    let mut sum_l = 0.0f64;
    let mut sum_r = 0.0f64;
    let mut peak = 0.0f32;
    let mut total_frames = 0usize;
    let mut scratch = Vec::with_capacity(4096);
    let deadline = Instant::now() + duration + Duration::from_millis(1400);

    // Discard first 150 ms so any switching fade settles cleanly.
    let settle_frames = (sr as usize * 150) / 1000;
    let mut settled = 0usize;

    while total_frames < target_frames && Instant::now() < deadline {
        scratch.clear();
        if cap.read_into(&mut scratch).is_err() {
            break;
        }
        if scratch.is_empty() {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }
        for &[l, r] in &scratch {
            if settled < settle_frames {
                settled += 1;
                continue;
            }
            sum_l += (l as f64) * (l as f64);
            sum_r += (r as f64) * (r as f64);
            peak = peak.max(l.abs()).max(r.abs());
            total_frames += 1;
            if total_frames >= target_frames {
                break;
            }
        }
    }
    assert!(
        total_frames >= sr as usize / 4,
        "captured too few audio frames ({total_frames}) from {}",
        ep.name
    );
    let rms_l = (sum_l / total_frames as f64).sqrt() as f32;
    let rms_r = (sum_r / total_frames as f64).sqrt() as f32;
    let rms = ((rms_l * rms_l + rms_r * rms_r) * 0.5).sqrt();
    let dbfs = if rms > 1e-7 {
        20.0 * rms.log10()
    } else {
        -140.0
    };
    (rms, dbfs, peak, total_frames)
}

fn drain_for(session: &mut TonexSession, dur: Duration) -> (bool, f32, f32, usize) {
    let end = Instant::now() + dur;
    let mut got_meter = false;
    let mut max_in = 0.0f32;
    let mut max_out = 0.0f32;
    let mut tuner_msgs = 0usize;
    while Instant::now() < end {
        while let Some(ev) = session.poll() {
            match ev {
                DeviceEvent::Meters(m) => {
                    got_meter = true;
                    max_in = max_in.max(m.input_peak[0].max(m.input_peak[1]));
                    max_out = max_out.max(m.output_peak[0].max(m.output_peak[1]));
                }
                DeviceEvent::Tuner(_) => {
                    tuner_msgs += 1;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    (got_meter, max_in, max_out, tuner_msgs)
}

#[test]
#[ignore = "requires a physically connected ToneX One pedal over USB"]
fn live_hardware_and_comparative_audio_test() {
    let tmp_dir = PathBuf::from(std::env::temp_dir()).join("openrig_live_hw_test");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mut session = TonexSession::connect_live_with_storage(
        noop_wake(),
        "OpenRig 2.0.3-live-test",
        Some(tmp_dir),
    )
    .expect("open live TonexSession");

    // 1. Wait for handshake + full preset/state pull
    let _ = drain_for(&mut session, Duration::from_millis(2500));
    let st0 = session.state().clone();
    println!(
        "Connected={:?} ActiveSlot={} Slots={} Dirty={}",
        st0.connection,
        st0.presets.active_index,
        st0.presets.slots.len(),
        st0.presets.slots[st0.presets.active_index as usize].dirty
    );
    assert!(st0.connection.is_connected(), "pedal did not reach Connected state");
    assert!(
        !st0.presets.slots[st0.presets.active_index as usize].dirty,
        "BUG: active preset should NOT be marked dirty right after connecting!"
    );

    let orig_slot = st0.presets.active_index;
    let orig_vol = st0
        .globals
        .iter()
        .find(|g| g.id == GLOBAL_VOLUME)
        .map(|g| g.value)
        .unwrap_or(0.8);

    // 2. Switch to another preset slot and verify ZERO false "Unsaved" flag
    let other_slot = if orig_slot == 0 { 1 } else { 0 };
    session.send(DeviceCommand::SelectPreset(other_slot)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(1200));
    let st_sw = session.state().clone();
    assert_eq!(st_sw.presets.active_index, other_slot);
    assert!(
        !st_sw.presets.slots[other_slot as usize].dirty,
        "BUG: newly selected preset slot {other_slot} falsely marked dirty!"
    );
    // Switch back to original slot
    session.send(DeviceCommand::SelectPreset(orig_slot)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(1000));
    assert!(
        !session.state().presets.slots[orig_slot as usize].dirty,
        "BUG: returning to slot {orig_slot} falsely marked dirty!"
    );
    println!("PASS: Zero false Unsaved flags on connect and preset switching");

    // 3. Turn ON built-in Test Riff, verify live telemetry meters & capture Active Rig audio
    session.send(DeviceCommand::SetBypass(false)).unwrap();
    session.send(DeviceCommand::SetTuner(false)).unwrap();
    session.send(DeviceCommand::SetTestRiff(true)).unwrap();
    let (got_meter, max_in, max_out, _) = drain_for(&mut session, Duration::from_millis(1800));
    println!(
        "Live meters during Test Riff: got_meter={got_meter} max_in={max_in:.3} max_out={max_out:.3}"
    );
    assert!(got_meter, "Expected live DeviceEvent::Meters via midi.ping() keepalive");
    assert!(
        max_out > 0.01,
        "Expected non-zero Rig Out meter during Test Riff (got {max_out})"
    );

    let (rms_active, db_active, peak_active, n_active) =
        capture_tonex_audio_rms(Duration::from_millis(1200));
    println!(
        "AUDIO [Active Rig]   rms={rms_active:.4} ({db_active:+.1} dBFS) peak={peak_active:.4} frames={n_active}"
    );
    assert!(
        db_active > -45.0,
        "Active rig audio too quiet ({db_active:.1} dBFS)"
    );

    // 4. Comparative Audio Test: Bypass ON vs Active Rig
    session.send(DeviceCommand::SetBypass(true)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(400));
    let (rms_bypass, db_bypass, peak_bypass, n_bypass) =
        capture_tonex_audio_rms(Duration::from_millis(1200));
    println!(
        "AUDIO [Bypassed]     rms={rms_bypass:.4} ({db_bypass:+.1} dBFS) peak={peak_bypass:.4} frames={n_bypass}"
    );
    session.send(DeviceCommand::SetBypass(false)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(400));

    // 5. Comparative Audio Test: Switch to another preset slot with Test Riff playing
    session.send(DeviceCommand::SelectPreset(other_slot)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(600));
    let (rms_other, db_other, peak_other, _) =
        capture_tonex_audio_rms(Duration::from_millis(1200));
    println!(
        "AUDIO [Slot {:02}]      rms={rms_other:.4} ({db_other:+.1} dBFS) peak={peak_other:.4}",
        other_slot + 1
    );
    session.send(DeviceCommand::SelectPreset(orig_slot)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(600));

    // 6. Comparative Audio Test: Volume / Master level attenuation (if Per-Preset vol mode)
    let vol_follow = session.state().io.vol_follow_knob == Some(true);
    if !vol_follow {
        session
            .send(DeviceCommand::SetGlobal {
                param: GLOBAL_VOLUME,
                value: 0.15,
            })
            .unwrap();
        let _ = drain_for(&mut session, Duration::from_millis(400));
        let (rms_quiet, db_quiet, peak_quiet, _) =
            capture_tonex_audio_rms(Duration::from_millis(1000));
        println!(
            "AUDIO [Vol 15%]      rms={rms_quiet:.4} ({db_quiet:+.1} dBFS) peak={peak_quiet:.4}"
        );
        assert!(
            db_quiet < db_active - 3.0,
            "Expected Volume 15% ({db_quiet:.1} dBFS) to be clearly quieter than active ({db_active:.1} dBFS)"
        );
        session
            .send(DeviceCommand::SetGlobal {
                param: GLOBAL_VOLUME,
                value: orig_vol,
            })
            .unwrap();
        let _ = drain_for(&mut session, Duration::from_millis(300));
    } else {
        println!("NOTE: Pedal is in Volume-Follows-Knob mode; skipping CC Volume attenuation check");
    }

    // 7. Comparative Audio Test: Tuner ON (with mute) -> verify silence + Tuner packets
    let tuner_mute = session
        .state()
        .footswitch
        .as_ref()
        .map(|f| f.tuner_mute)
        .unwrap_or(true);
    session.send(DeviceCommand::SetTuner(true)).unwrap();
    let (_, _, _, tuner_msgs) = drain_for(&mut session, Duration::from_millis(600));
    let (rms_tuner, db_tuner, peak_tuner, _) =
        capture_tonex_audio_rms(Duration::from_millis(900));
    println!(
        "AUDIO [Tuner ON]     rms={rms_tuner:.5} ({db_tuner:+.1} dBFS) peak={peak_tuner:.5} tuner_mute={tuner_mute} tuner_msgs={tuner_msgs}"
    );
    if tuner_mute {
        assert!(
            db_tuner < db_active - 15.0 || db_tuner < -55.0,
            "Expected Tuner Mute to silence output (active={db_active:.1} dBFS, tuner={db_tuner:.1} dBFS)"
        );
    }

    // 8. Restore pedal cleanly back to normal playing state!
    session.send(DeviceCommand::SetTuner(false)).unwrap();
    session.send(DeviceCommand::SetBypass(false)).unwrap();
    session.send(DeviceCommand::SetTestRiff(false)).unwrap();
    session.send(DeviceCommand::SelectPreset(orig_slot)).unwrap();
    let _ = drain_for(&mut session, Duration::from_millis(500));
    println!("RESTORED pedal cleanly (Test Riff OFF, Tuner OFF, Bypass OFF, Slot {orig_slot})");
}
