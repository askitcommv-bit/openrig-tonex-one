//! Live end-to-end Rust Bluetooth LE test against a physical TONEX ONE+ running OpenRig in RAM.
//!
//! Exercises the exact desktop app BLE transport stack (`openrig_midi::bluetooth::Bluetooth` ->
//! `openrig_midi::OsBackend` -> `pod_midi::tonex::TonexMidi::ports_via_key(..., true)`).
//! Marked `#[ignore]` so `cargo test` never requires physical hardware.

use openrig_midi::bluetooth::{Bluetooth, BluetoothConfig, BluetoothEvent, LinkState};
use pod_midi::tonex::{
    pedal_of_port, Board, TonexEvent, TonexMidi, CAB_IR_SAMPLES, CC_BASS, CC_BYPASS, CC_GAIN, CC_MID, CC_TREBLE,
    CC_VOLUME, FX_DELAY, MIDI_IN_CLIENT,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn live_tonex_one_plus_ble_roundtrip() {
    let waker: openrig_midi::Waker = Arc::new(|| {});
    let config = BluetoothConfig {
        store: None,
        auto_connect: false,
        scan_time: Duration::from_secs(12),
        low_latency: true,
        raw_gatt_profiles: vec![pod_midi::tonex::tonex_one_plus_raw_gatt_profile()],
    };
    let mut bt = Bluetooth::start(config, Arc::clone(&waker));

    // Wait for BLE radio On, then scan for "ToneX One+ ... (Data)".
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        while bt.poll().is_some() {}
        if bt.state().adapter == openrig_midi::bluetooth::Adapter::On {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(bt.state().adapter, openrig_midi::bluetooth::Adapter::On, "Bluetooth adapter must be On");

    bt.scan();
    let scan_deadline = Instant::now() + Duration::from_secs(12);
    let mut target = None;
    while Instant::now() < scan_deadline {
        while bt.poll().is_some() {}
        if let Some(f) = bt.state().found.iter().find(|f| pedal_of_port(&f.name) == Some(Board::ToneXOnePlus)) {
            target = Some((f.id.clone(), f.name.clone(), f.rssi));
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let (id, name, rssi) = target.expect("No 'ToneX One+' BLE device found within 12 s");
    println!("[Rust BLE] Discovered: id={id} name={name:?} rssi={rssi} dBm");
    bt.stop_scan();

    bt.connect(&id, &name);
    let conn_deadline = Instant::now() + Duration::from_secs(12);
    let mut port_key = None;
    while Instant::now() < conn_deadline {
        while let Some(ev) = bt.poll() {
            if let BluetoothEvent::Failed { error, .. } = ev {
                panic!("Bluetooth connect failed: {error}");
            }
        }
        if let Some(l) = bt.state().links.iter().find(|l| l.id == id && l.state == LinkState::Connected) {
            if let Some(k) = l.ports.first() {
                port_key = Some((k.clone(), l.name.clone()));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let (key, conn_name) = port_key.expect("Timed out waiting for BLE bridge port");
    println!("[Rust BLE] Connected GATT bridge port: key={key:?} name={conn_name:?}");

    // Open through exact desktop app path: OsBackend + TonexMidi::ports_via_key(..., is_ble = true).
    let mut backend = openrig_midi::OsBackend::new(MIDI_IN_CLIENT);
    let mut ports = TonexMidi::ports_via_key(&mut backend, &key, &key, conn_name.clone(), waker, "OpenRig-BLE-Test", true)
        .expect("ports_via_key failed");
    let (uid, init_events) = ports.identify(Duration::from_millis(2500));
    let uid = uid.expect("TONEX ONE+ did not answer identify PING over Rust BLE bridge");
    let init_tel = init_events
        .iter()
        .find_map(|e| match e {
            TonexEvent::Telemetry(t) => Some(*t),
            _ => None,
        })
        .expect("identify must return Telemetry");
    assert_eq!(init_tel.board, Board::ToneXOnePlus);
    assert_eq!(init_tel.booted_from_flash, Some(false));
    println!(
        "[Rust BLE] Identified board={:?} fw={}.{}.{} uid={:016X} cpu={}% temp={:?}C",
        init_tel.board, init_tel.fw_major, init_tel.fw_minor, init_tel.fw_patch, uid, init_tel.cpu_pct, init_tel.temp_c
    );

    let mut dev = ports.open();
    assert!(dev.is_ble_transport());

    // Wait for HELLO_REPLY + FX_STATE + live Meters from open_session().
    let mut got_hello = false;
    let mut got_fx_state = false;
    let mut got_meters = 0usize;
    let hs_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < hs_deadline && !(got_hello && got_fx_state && got_meters >= 2) {
        if let Some(ev) = dev.poll_timeout(Duration::from_millis(200)) {
            match ev {
                TonexEvent::HelloReply(h) => {
                    println!("[Rust BLE] HelloReply: proto={}.{} role={:?} fw={:?}", h.proto_major, h.proto_minor, h.role, h.fw);
                    got_hello = true;
                }
                TonexEvent::FxState(fx) => {
                    println!("[Rust BLE] FxState received (slot={} blocks={})", fx.slot, fx.blocks.len());
                    got_fx_state = true;
                }
                TonexEvent::Meters { .. } => got_meters += 1,
                _ => {}
            }
        }
    }
    assert!(got_hello, "missing HelloReply over Rust BLE");
    assert!(got_fx_state, "missing FxState (332 B multi-MTU) over Rust BLE");
    assert!(got_meters >= 2, "missing live 25 Hz Meters over Rust BLE (got {got_meters})");

    // Live parameter edits + FX block edits through TonexMidi API over Bluetooth.
    dev.set_param(CC_GAIN, 88).unwrap();
    dev.set_param(CC_BASS, 42).unwrap();
    dev.set_param(CC_MID, 76).unwrap();
    dev.set_param(CC_TREBLE, 55).unwrap();
    dev.set_param(CC_VOLUME, 99).unwrap();
    dev.set_param(CC_BYPASS, 127).unwrap();
    dev.set_fx_enable(FX_DELAY as u8, true).unwrap();
    dev.set_fx_param(FX_DELAY as u8, 0, 81).unwrap();
    dev.flow_barrier().unwrap();
    std::thread::sleep(Duration::from_millis(120));

    // Read back Telemetry + FxState + PresetsPage (150 slots) + SdramStatus!
    dev.ping().unwrap();
    dev.request_fx_state().unwrap();
    dev.request_presets_page(0, 16).unwrap();
    dev.request_sdram_status().unwrap();

    let mut verified_tel = false;
    let mut verified_fx = false;
    let mut verified_page = false;
    let mut verified_sdram = false;
    let rb_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < rb_deadline && !(verified_tel && verified_fx && verified_page && verified_sdram) {
        if let Some(ev) = dev.poll_timeout(Duration::from_millis(200)) {
            match ev {
                TonexEvent::Telemetry(t) if t.gain == 88 && t.bypass => {
                    assert_eq!(t.bass, 42);
                    assert_eq!(t.mid, 76);
                    assert_eq!(t.treble, 55);
                    assert_eq!(t.volume, 99);
                    assert_eq!(t.board, Board::ToneXOnePlus);
                    println!("[Rust BLE] Verified SET_PARAM readback: gain={} bass={} mid={} treble={} vol={} bypass={}", t.gain, t.bass, t.mid, t.treble, t.volume, t.bypass);
                    verified_tel = true;
                }
                TonexEvent::FxState(fx) if fx.blocks[FX_DELAY].enabled && fx.blocks[FX_DELAY].p[0] == 81 => {
                    println!("[Rust BLE] Verified FX Delay edit readback: enabled={} p0={}", fx.blocks[FX_DELAY].enabled, fx.blocks[FX_DELAY].p[0]);
                    verified_fx = true;
                }
                TonexEvent::PresetsPage { total_slots, slots, .. } => {
                    assert_eq!(total_slots, 150);
                    println!("[Rust BLE] Verified PresetsPage: total_slots={total_slots} returned={}", slots.len());
                    verified_page = true;
                }
                TonexEvent::SdramStatus { ok, free_bytes, march_errs } => {
                    assert!(ok && march_errs == 0);
                    println!("[Rust BLE] Verified SdramStatus: ok={ok} free_bytes={free_bytes} march_errs={march_errs}");
                    verified_sdram = true;
                }
                _ => {}
            }
        }
    }
    assert!(verified_tel, "SET_PARAM Telemetry readback mismatch over Rust BLE");
    assert!(verified_fx, "FX Delay readback mismatch over Rust BLE");
    assert!(verified_page, "PresetsPage readback missing over Rust BLE");
    assert!(verified_sdram, "SdramStatus readback missing over Rust BLE");

    // Sustained multi-packet host->pedal BLE streaming test: upload a patterned 1024-sample CAB1 IR
    // (2.6 KB across 15 SysEx frames) and verify BOTH FxState readiness AND bit-exact content readback
    // via SlotAssetChunk (validates paced WinRT GATT writes + CYBT RTS flow control + contiguous upload).
    let mut impulse = [0i16; CAB_IR_SAMPLES];
    impulse[0] = 0x4123;
    impulse[1] = -0x2345;
    impulse[17] = 0x1357;
    impulse[CAB_IR_SAMPLES - 1] = -0x0BEE;
    let t_ir = Instant::now();
    dev.upload_ir_unit(0, 0, "BLE-Test-IR", &impulse, 1.0, false)
        .expect("upload_ir_unit over BLE failed");
    println!("[Rust BLE] Uploaded 1024-sample CAB1 IR (2.6 KB) in {} ms", t_ir.elapsed().as_millis());
    dev.request_fx_state().unwrap();
    let mut verified_ir = false;
    let ir_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < ir_deadline && !verified_ir {
        if let Some(TonexEvent::FxState(fx)) = dev.poll_timeout(Duration::from_millis(200)) {
            if fx.cab1_ir_ready {
                println!("[Rust BLE] Verified CAB1 IR ready over BLE (slot={})", fx.slot);
                verified_ir = true;
            }
        }
    }
    assert!(verified_ir, "CAB1 IR upload readback failed over Rust BLE");

    // Read back head and tail chunks of the uploaded CAB1 IR (kind=2 returns int16 PCM samples)
    // and check exact payload bytes!
    let mut expected_pcm = Vec::with_capacity(CAB_IR_SAMPLES * 2);
    for &s in &impulse {
        expected_pcm.extend_from_slice(&s.to_le_bytes());
    }
    for &(off, len) in &[(0u16, 64u16), ((expected_pcm.len() - 64) as u16, 64u16)] {
        dev.request_slot_asset_chunk(0, 2, off, len).unwrap();
        let mut got_chunk = None;
        let c_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < c_deadline && got_chunk.is_none() {
            if let Some(TonexEvent::SlotAssetChunk { ok, slot, kind, offset, data, .. }) =
                dev.poll_timeout(Duration::from_millis(200))
            {
                if slot == 0 && kind == 2 && offset == off {
                    assert!(ok, "SlotAssetChunk CRC/read failed at offset {off}");
                    got_chunk = Some(data);
                }
            }
        }
        let got = got_chunk.unwrap_or_else(|| panic!("missing CAB1 IR chunk readback at offset {off}"));
        assert_eq!(
            got.as_slice(),
            &expected_pcm[off as usize..(off + len) as usize],
            "CAB1 IR payload mismatch at offset {off}"
        );
    }
    println!("[Rust BLE] Verified bit-exact CAB1 IR head + tail readback via SlotAssetChunk");

    // Security boundary negative controls: flash (0x40), USB audio (0x51), and SDP reboot (0x7F)
    // MUST be refused over BLE.
    dev.set_param(CC_BYPASS, 0).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    while dev.poll().is_some() {}
    println!("[Rust BLE] Verifying flash info (0x40), usb audio (0x51), and reboot_to_sdp (0x7F) are refused over BLE...");
    dev.request_flash_info().unwrap();
    dev.request_usb_audio().unwrap();
    dev.reboot_to_sdp().unwrap();
    let mut refused_flash = false;
    let mut refused_usb_audio = false;
    let mut refused_sdp = false;
    let sec_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < sec_deadline && !(refused_flash && refused_usb_audio && refused_sdp) {
        if let Some(TonexEvent::PedalError { cmd, code }) = dev.poll_timeout(Duration::from_millis(200)) {
            if cmd == 0x40 && code == pod_midi::tonex::PedalErrorCode::NotAllowed {
                refused_flash = true;
            } else if cmd == 0x51 && code == pod_midi::tonex::PedalErrorCode::NotAllowed {
                refused_usb_audio = true;
            } else if cmd == 0x7F && code == pod_midi::tonex::PedalErrorCode::NotAllowed {
                refused_sdp = true;
            }
        }
    }
    assert!(refused_flash, "FLASH_RO_INFO (0x40) was not refused over BLE");
    assert!(refused_usb_audio, "USB_AUDIO (0x51) was not refused over BLE");
    assert!(refused_sdp, "REBOOT_TO_SDP (0x7F) was not refused over BLE");
    println!("[Rust BLE] Verified 0x40, 0x51, and 0x7F refused over BLE with NotAllowed");

    drop(dev);
    bt.disconnect(&id);
    drop(bt);
    println!("=== RUST OPENRIG DESKTOP BLE TRANSPORT LIVE TEST PASSED ===");
}
