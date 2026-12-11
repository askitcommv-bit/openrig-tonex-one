//! Minimal OpenRig device driver template.
//!
//! Copy this file as the starting point for a new driver crate under `drivers/<your-pedal>/`.
//! Run it with `cargo run -p openrig-device --example driver-template` to verify it passes
//! `openrig_device::testkit`.

use std::collections::VecDeque;

use anyhow::Result;
use openrig_device::driver::noop_wake;
use openrig_device::testkit::{assert_driver_conformance, assert_session_conformance};
use openrig_device::{
    BlockState, Candidate, Capabilities, ChainState, ChainTopology, ConnectionState, DeviceCommand,
    DeviceEvent, Driver, DriverInfo, Lane, ModelRef, Param, ParamCurve, ParamSpec, ParamUnit,
    PortSnapshot, PresetSlot, PresetSlots, PresetTable, RigState, Session, StateDelta, WakeFn,
};

struct ExamplePedalDriver;

impl Driver for ExamplePedalDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            id: "example-pedal",
            display_name: "Example Pedal",
            vendor: "Example Audio",
            is_fallback: false,
            supports_offline_demo: true,
        }
    }

    fn probe(&self, ports: &PortSnapshot) -> Vec<Candidate> {
        ports
            .midi_in
            .iter()
            .filter(|name| name.contains("Example Pedal"))
            .map(|name| Candidate {
                driver_id: "example-pedal".into(),
                instance_key: name.clone(),
                label: "Example Pedal".into(),
                detail: Some(format!("MIDI · {name}")),
                is_virtual: false,
            })
            .collect()
    }

    fn connect(&self, _candidate: &Candidate, wake: WakeFn) -> Result<Box<dyn Session>> {
        let (caps, state) = self.demo_state().unwrap();
        Ok(Box::new(ExamplePedalSession { caps, state, events: VecDeque::new(), wake }))
    }

    fn demo_state(&self) -> Option<(Capabilities, RigState)> {
        // Declare ONLY what this pedal genuinely supports; everything else stays false/None
        // and will be completely hidden by OpenRig's UI.
        let mut caps = Capabilities::default();
        caps.presets.slots = PresetSlots::Fixed { count: 8, banks: None };
        caps.presets.save = true;
        caps.chain.topology = ChainTopology::Fixed;
        caps.live.tuner = true;

        let state = RigState {
            connection: ConnectionState::Connected { firmware: Some("1.0.0".into()) },
            presets: PresetTable {
                setlist_name: Some("Bank A".into()),
                active_index: 0,
                slots: (0..8)
                    .map(|i| PresetSlot {
                        index: i,
                        name: format!("Patch {}", i + 1),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            chain: ChainState {
                split: None,
                blocks: vec![BlockState {
                    id: 1,
                    lane: Lane::Pre,
                    category_label: "AMP".into(),
                    model: ModelRef::Generic {
                        category: "Amp".into(),
                        id: "clean-twin".into(),
                        name: "Clean Twin".into(),
                    },
                    on: true,
                    saved_on: true,
                    toggleable: true,
                    draggable: false,
                    params: vec![Param {
                        id: 0,
                        spec: ParamSpec {
                            label: "Gain".into(),
                            min: 0.0,
                            max: 10.0,
                            default: 4.0,
                            unit: ParamUnit::None,
                            curve: ParamCurve::Linear,
                            steps: None,
                            choices: Vec::new(),
                        },
                        value: 4.0,
                        saved: 4.0,
                    }],
                    tempo_div: None,
                    asset: None,
                    asset_note: None,
                    unsaved_types: Vec::new(),
                    fx_block: None,
                    saved_fx_block: None,
                    locked: None,
                    allowed_families: Vec::new(),
                    param_limits: Vec::new(),
                }],
            },
            ..Default::default()
        };

        Some((caps, state))
    }
}

struct ExamplePedalSession {
    caps: Capabilities,
    state: RigState,
    events: VecDeque<DeviceEvent>,
    wake: WakeFn,
}

impl Session for ExamplePedalSession {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn state(&self) -> &RigState {
        &self.state
    }

    fn send(&mut self, cmd: DeviceCommand) -> Result<()> {
        match cmd {
            DeviceCommand::SelectPreset(slot) => {
                self.state.presets.active_index = slot;
                self.events.push_back(DeviceEvent::StateChanged(StateDelta::Presets));
            }
            DeviceCommand::SetBlockOn { block, on } => {
                if let Some(b) = self.state.chain.blocks.iter_mut().find(|b| b.id == block) {
                    b.on = on;
                    self.events.push_back(DeviceEvent::StateChanged(StateDelta::Block(block)));
                }
            }
            DeviceCommand::SetParam { block, param, value } => {
                if let Some(b) = self.state.chain.blocks.iter_mut().find(|b| b.id == block) {
                    if let Some(p) = b.params.iter_mut().find(|p| p.id == param) {
                        p.value = value.clamp(p.spec.min, p.spec.max);
                        self.events.push_back(DeviceEvent::StateChanged(StateDelta::Block(block)));
                    }
                }
            }
            DeviceCommand::SetTuner(on) => {
                self.state.tuner_on = on;
                self.events.push_back(DeviceEvent::StateChanged(StateDelta::Full));
            }
            _ => {}
        }
        (self.wake)();
        Ok(())
    }

    fn poll(&mut self) -> Option<DeviceEvent> {
        self.events.pop_front()
    }

    fn close(self: Box<Self>) {
        // Real drivers: signal I/O thread to exit, join with <= 400 ms timeout, detach port drops.
    }
}

fn main() {
    let driver = ExamplePedalDriver;
    assert_driver_conformance(&driver);

    let ports = PortSnapshot {
        midi_in: vec!["Example Pedal USB".into()],
        ..Default::default()
    };
    let candidate = driver.probe(&ports).pop().expect("probe should find pedal");
    let session = driver.connect(&candidate, noop_wake()).expect("connect");
    assert_session_conformance(session);

    println!("ExamplePedalDriver passed openrig-device conformance checks.");
}
