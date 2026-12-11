//! Headless `openrig-device` driver for **ToneX One** running OpenRig Open Firmware (NAM A2-Lite)
//! or in NXP SDP Loader Mode.
//!
//! Zero `egui` dependencies: wraps `pod-midi` and `tonex-sdp` behind [`openrig_device::Driver`]
//! and [`openrig_device::Session`], passes the `openrig-device::testkit` conformance suite without
//! hardware, and registers directly into the unified OpenRig application.

pub mod caps;
pub mod convert;
pub mod di_looper;
pub mod flash;
pub mod maintenance;
pub mod session;
pub mod setlists;

use std::path::PathBuf;

use anyhow::Result;
use openrig_device::{
    Capabilities, Candidate, Driver, DriverInfo, PortSnapshot, RigState, Session, WakeFn,
};
use pod_midi::tonex::PORT_MATCH;
use tonex_sdp::{BUNDLED_FW_VER, SDP_PID, SDP_VID};

pub use caps::tonex_capabilities;
pub use session::TonexSession;

/// ToneX One USB VID/PID constants (IK Multimedia / Open Firmware + NXP SDP bootloader).
pub const TONEX_VID: u16 = 0x1963;
pub const TONEX_PID: u16 = 0x00D1;

/// Compiled-in [`Driver`] for IK Multimedia ToneX One.
#[derive(Debug, Default)]
pub struct TonexOneDriver {
    data_dir: Option<PathBuf>,
}

impl TonexOneDriver {
    pub fn new() -> Self {
        Self { data_dir: None }
    }

    /// Create a ToneX One driver that persists setlists and imported assets in `data_dir`.
    pub fn with_data_dir(data_dir: PathBuf) -> Self {
        Self {
            data_dir: Some(data_dir),
        }
    }

    /// Create a synthetic demo candidate for `--demo-tonex` / headless screenshot rendering.
    pub fn demo_candidate() -> Candidate {
        Candidate {
            driver_id: "tonex-one".into(),
            instance_key: "demo".into(),
            label: "ToneX One".into(),
            detail: Some(format!("Demo · Open Firmware {}", tonex_sdp::BUNDLED_FW_VERSION)),
            is_virtual: false,
        }
    }
}

impl Driver for TonexOneDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: "tonex-one",
            display_name: "ToneX One",
            vendor: "IK Multimedia",
            is_fallback: false,
            supports_offline_demo: true,
        }
    }

    fn probe(&self, ports: &PortSnapshot) -> Vec<Candidate> {
        let mut found = Vec::new();
        let mut seen_midi = false;

        // 1. Live Open Firmware ToneX One exposes a USB-MIDI port matching "ToneX One".
        for name in &ports.midi_in {
            if name.contains(PORT_MATCH) {
                let has_out = ports.midi_out.iter().any(|o| o.contains(PORT_MATCH));
                if has_out || ports.midi_out.is_empty() {
                    seen_midi = true;
                    found.push(Candidate {
                        driver_id: "tonex-one".into(),
                        instance_key: format!("midi:{name}"),
                        label: "ToneX One".into(),
                        detail: Some(format!("USB MIDI · {name}")),
                        is_virtual: false,
                    });
                    break;
                }
            }
        }

        // 2. USB fallback if ToneX One VID/PID is present before MIDI ports finish enumerating,
        //    OR if the pedal is plugged in NXP SDP Loader mode (1FC9:0135) for RAM boot.
        for u in &ports.usb {
            if u.vid == SDP_VID && u.pid == SDP_PID {
                found.push(Candidate {
                    driver_id: "tonex-one".into(),
                    instance_key: format!(
                        "sdp:{}",
                        u.serial.as_deref().unwrap_or(u.path.as_str())
                    ),
                    label: "ToneX One (SDP Loader)".into(),
                    detail: Some("NXP Bootloader · Ready for RAM Boot".into()),
                    is_virtual: false,
                });
            } else if !seen_midi && u.vid == TONEX_VID && u.pid == TONEX_PID {
                found.push(Candidate {
                    driver_id: "tonex-one".into(),
                    instance_key: u
                        .serial
                        .clone()
                        .unwrap_or_else(|| format!("usb:{}", u.path)),
                    label: "ToneX One".into(),
                    detail: u
                        .product
                        .clone()
                        .or_else(|| Some("USB Audio / MIDI Pedal".into())),
                    is_virtual: false,
                });
            }
        }

        found
    }

    fn connect(&self, candidate: &Candidate, wake: WakeFn) -> Result<Box<dyn Session>> {
        if candidate.instance_key == "demo" {
            return Ok(Box::new(TonexSession::new_offline(BUNDLED_FW_VER, wake)));
        }
        if candidate.instance_key.starts_with("sdp:") {
            return Ok(Box::new(TonexSession::connect_sdp_only(wake)));
        }
        let editor_name = format!("OpenRig {}", env!("CARGO_PKG_VERSION"));
        Ok(Box::new(TonexSession::connect_live_with_storage(
            wake,
            &editor_name,
            self.data_dir.clone(),
        )?))
    }

    fn demo_state(&self) -> Option<(Capabilities, RigState)> {
        let sess = TonexSession::new_offline(BUNDLED_FW_VER, openrig_device::driver::noop_wake());
        Some((sess.capabilities().clone(), sess.state().clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::driver::noop_wake;
    use openrig_device::testkit::{assert_driver_conformance, assert_session_conformance};
    use openrig_device::{DeviceCommand, Lane, ModelRef, TempoDiv, UsbDeviceInfo};

    #[test]
    fn tonex_driver_passes_openrig_device_conformance() {
        let driver = TonexOneDriver::new();
        assert_driver_conformance(&driver);
        let sess = driver
            .connect(&TonexOneDriver::demo_candidate(), noop_wake())
            .unwrap();
        assert_session_conformance(sess);
    }

    #[test]
    fn probe_matches_midi_and_sdp_loader() {
        let driver = TonexOneDriver::new();
        let ports = PortSnapshot {
            midi_in: vec!["ToneX One NAM A2-Lite".into()],
            midi_out: vec!["ToneX One NAM A2-Lite".into()],
            usb: vec![UsbDeviceInfo {
                vid: SDP_VID,
                pid: SDP_PID,
                serial: Some("SDP-1".into()),
                path: "usb-sdp".into(),
                ..Default::default()
            }],
            audio_devices: Vec::new(),
        };
        let found = driver.probe(&ports);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].driver_id, "tonex-one");
        assert!(found[1].instance_key.starts_with("sdp:"));
    }

    #[test]
    fn offline_session_handles_per_type_settings_tempo_and_undo() {
        let mut sess = TonexSession::new_offline(BUNDLED_FW_VER, noop_wake());
        let drive_blk = pod_midi::tonex::FX_DRIVE as u32;

        // Tweak drive knob 0, switch to Klon, then back to TS808 -> value remembered!
        sess.send(DeviceCommand::SetParam {
            block: drive_blk,
            param: 0,
            value: 111.0,
        })
        .unwrap();
        sess.send(DeviceCommand::ChangeModel {
            block: drive_blk,
            model: ModelRef::Fx {
                id: "drive.klon".into(),
            },
        })
        .unwrap();
        let blk = sess
            .state()
            .chain
            .blocks
            .iter()
            .find(|b| b.id == drive_blk)
            .unwrap();
        assert_eq!(blk.model, ModelRef::Fx { id: "drive.klon".into() });
        assert!(!blk.unsaved_types.is_empty());

        sess.send(DeviceCommand::ChangeModel {
            block: drive_blk,
            model: ModelRef::Fx {
                id: "drive.ts808".into(),
            },
        })
        .unwrap();
        let blk = sess
            .state()
            .chain
            .blocks
            .iter()
            .find(|b| b.id == drive_blk)
            .unwrap();
        assert!((blk.params[0].value - 111.0).abs() < 0.01);

        // Tempo sync + MoveBlock + Undo + Export
        let dly_blk = pod_midi::tonex::FX_DELAY as u32;
        sess.send(DeviceCommand::SetBlockTempoDiv {
            block: dly_blk,
            div: TempoDiv::DottedEighth,
        })
        .unwrap();
        sess.send(DeviceCommand::MoveBlock {
            block: dly_blk,
            lane: Lane::A,
            index: 2,
        })
        .unwrap();
        sess.send(DeviceCommand::Undo).unwrap();
        assert!(sess.export_preset(0).is_some());
    }

    #[test]
    fn slider_drag_coalesces_into_single_undo_step() {
        let mut sess = TonexSession::new_offline(tonex_sdp::BUNDLED_FW_VER, noop_wake());
        let drive_blk = pod_midi::tonex::FX_DRIVE as u32;
        let orig = sess
            .state()
            .chain
            .blocks
            .iter()
            .find(|b| b.id == drive_blk)
            .unwrap()
            .params[0]
            .value;

        // Simulate rapid continuous fader drag across 6 intermediate values.
        for v in [10.0, 25.0, 40.0, 65.0, 90.0, 115.0] {
            sess.send(DeviceCommand::SetParam {
                block: drive_blk,
                param: 0,
                value: v,
            })
            .unwrap();
        }
        // ONE Undo must return straight to the original value, not step through 90, 65, 40...
        sess.send(DeviceCommand::Undo).unwrap();
        let after = sess
            .state()
            .chain
            .blocks
            .iter()
            .find(|b| b.id == drive_blk)
            .unwrap()
            .params[0]
            .value;
        assert!(
            (after - orig).abs() < 1.0,
            "expected single undo to restore {orig}, got {after}"
        );
    }

    #[test]
    fn parity_controls_auto_level_foh_split_vol_mode_and_test_riff() {
        let mut sess = TonexSession::new_offline(tonex_sdp::BUNDLED_FW_VER, noop_wake());
        assert_eq!(sess.state().auto_level_nam, Some(true));
        sess.send(DeviceCommand::SetAutoLevelNam(false)).unwrap();
        assert_eq!(sess.state().auto_level_nam, Some(false));
        sess.send(DeviceCommand::SetAutoLevelNam(true)).unwrap();
        assert_eq!(sess.state().auto_level_nam, Some(true));

        assert_eq!(sess.state().io.vol_follow_knob, Some(true));
        sess.send(DeviceCommand::SetVolFollowKnob(false)).unwrap();
        assert_eq!(sess.state().io.vol_follow_knob, Some(false));

        assert!(sess.state().io.has_test_riff);
        assert!(!sess.state().test_riff);
        sess.send(DeviceCommand::SetTestRiff(true)).unwrap();
        assert!(sess.state().test_riff);

        assert!(!sess.state().io.foh_amp_split_active);
        sess.send(DeviceCommand::ApplyFohAmpSplit).unwrap();
        assert!(sess.state().io.foh_amp_split_active);
        sess.send(DeviceCommand::SetOutputStereoWet).unwrap();
        assert!(!sess.state().io.foh_amp_split_active);

        // PC Mirror & Re-Amp panel is advertised on ToneX One.
        assert!(sess.state().io.pc_mirror.is_some());
        assert!(sess.state().io.di_looper.is_some());
    }

    #[test]
    fn hardware_knobs_on_device_midi_and_delay_ram_cap_work() {
        let mut sess = TonexSession::new_offline(tonex_sdp::BUNDLED_FW_VER, noop_wake());

        // 1. Pedal Knobs: starts in Factory (0), assigning a knob switches to Custom (2).
        let knobs = sess.state().hardware_knobs.clone().expect("knobs present");
        assert_eq!(knobs.mode, 0);
        assert_eq!(knobs.slots.len(), 8);
        sess.send(DeviceCommand::SetHardwareKnob {
            layer: 0,
            knob: 0,
            target: Some((pod_midi::tonex::FX_DELAY as u8, 2)),
        })
        .unwrap();
        let knobs = sess.state().hardware_knobs.clone().unwrap();
        assert_eq!(knobs.mode, 2);
        assert!(knobs
            .slots
            .iter()
            .any(|s| s.layer == 0 && s.knob == 0 && s.assigned.is_some()));

        // 2. On-Device MIDI Map Quick Setup + Delete + Clear.
        sess.send(DeviceCommand::OnDeviceMidiQuickSetup {
            id: "pc_0_15".into(),
            channel: 1,
        })
        .unwrap();
        let dm = sess.state().on_device_midi.clone().expect("on-device midi");
        assert_eq!(dm.used, 16);
        sess.send(DeviceCommand::OnDeviceMidiDelete(0)).unwrap();
        assert_eq!(sess.state().on_device_midi.as_ref().unwrap().used, 15);
        sess.send(DeviceCommand::OnDeviceMidiClearAll).unwrap();
        assert_eq!(sess.state().on_device_midi.as_ref().unwrap().used, 0);

        // 3. DI Looper trim & gain controls update IoState cleanly.
        sess.send(DeviceCommand::DiLooper(openrig_device::DiLooperCmd::SetTrim {
            start: 0.1,
            end: 0.85,
        }))
        .unwrap();
        sess.send(DeviceCommand::DiLooper(openrig_device::DiLooperCmd::SetGainDb(
            3.5,
        )))
        .unwrap();
        let di = sess.state().io.di_looper.clone().unwrap();
        assert!((di.trim_start - 0.1).abs() < 0.01);
        assert!((di.gain_db - 3.5).abs() < 0.01);

        // 4. Shared 435 ms 2-delay RAM cap surfaces DevicePrompt and shortens when confirmed.
        let d1 = pod_midi::tonex::FX_DELAY as u32;
        let d2 = pod_midi::tonex::FX_MOD2 as u32;
        sess.send(DeviceCommand::SetBlockOn { block: d1, on: true })
            .unwrap();
        sess.send(DeviceCommand::SetParam {
            block: d1,
            param: 0,
            value: 120.0,
        })
        .unwrap();
        sess.send(DeviceCommand::ChangeModel {
            block: d2,
            model: ModelRef::Fx {
                id: "delay.digital".into(),
            },
        })
        .unwrap();
        sess.send(DeviceCommand::SetParam {
            block: d2,
            param: 0,
            value: 120.0,
        })
        .unwrap();
        sess.send(DeviceCommand::SetBlockOn { block: d2, on: true })
            .unwrap();
        let prompt = sess
            .state()
            .prompt
            .clone()
            .expect("delay cap prompt expected");
        assert_eq!(prompt.id, "delay_ram_cap");
        sess.send(DeviceCommand::AnswerPrompt {
            prompt_id: prompt.id,
            choice_id: "shorten".into(),
        })
        .unwrap();
        assert!(sess.state().prompt.is_none());
        let b2 = sess
            .state()
            .chain
            .blocks
            .iter()
            .find(|b| b.id == d2)
            .unwrap();
        assert!(b2.on);
        assert!(!b2.param_limits.is_empty());
    }
}
