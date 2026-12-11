//! Conformance testkit and mock drivers for verifying any [`Driver`] / [`Session`]
//! implementation headlessly in CI without physical hardware.
//!
//! Every driver PR in `drivers/<id>/` calls [`assert_driver_conformance`] and
//! [`assert_session_conformance`] in its unit tests to guarantee:
//! - Valid [`DriverInfo`] metadata
//! - Non-blocking [`Session::poll`] (returns well under 10 ms when idle)
//! - Every declared capability handles its corresponding [`DeviceCommand`] without error/panic
//! - [`Session::close`] finishes strictly within [`SHUTDOWN_BUDGET`] (400 ms, AGENTS rule 5)

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::caps::{Capabilities, ChainTopology, PresetSlots};
use crate::cmd::{DeviceCommand, DeviceEvent, LooperCmd, StateDelta};
use crate::driver::{Candidate, Driver, DriverInfo, PortSnapshot, Session, WakeFn};
use crate::state::{
    AbSlot, BlockState, ChainState, ConnectionState, Lane, ModelRef, Param, ParamCurve, ParamSpec,
    ParamUnit, PresetSlot, PresetTable, RigState, TempoDiv,
};
use crate::SHUTDOWN_BUDGET;

/// Maximum time an idle [`Session::poll`] call is allowed to take.
pub const MAX_POLL_DURATION: Duration = Duration::from_millis(10);

/// Verify static driver invariants and demo snapshot consistency.
pub fn assert_driver_conformance(driver: &dyn Driver) {
    let info = driver.info();
    assert!(!info.id.trim().is_empty(), "DriverInfo::id must not be empty");
    assert!(
        info.id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
        "DriverInfo::id '{}' must be lowercase kebab-case",
        info.id
    );
    assert!(
        !info.display_name.trim().is_empty(),
        "DriverInfo::display_name must not be empty"
    );
    assert!(
        !info.vendor.trim().is_empty(),
        "DriverInfo::vendor must not be empty"
    );

    if info.is_fallback {
        let candidates = driver.probe(&PortSnapshot::default());
        assert_eq!(
            candidates.len(),
            1,
            "fallback driver '{}' must always return exactly 1 candidate on an empty PortSnapshot",
            info.id
        );
        assert!(
            candidates[0].is_virtual,
            "fallback driver '{}' candidate must have is_virtual = true",
            info.id
        );
    }

    if info.supports_offline_demo {
        assert!(
            driver.demo_state().is_some(),
            "driver '{}' sets supports_offline_demo = true but demo_state() returned None",
            info.id
        );
    }
}

/// Exercise a live (or mock-transport) [`Session`] against every capability it declares, then
/// assert that [`Session::poll`] is non-blocking and [`Session::close`] meets the 400 ms budget.
pub fn assert_session_conformance(mut session: Box<dyn Session>) {
    let caps = session.capabilities().clone();

    // 1. poll() must never block.
    let poll_start = Instant::now();
    let _ = session.poll();
    let poll_elapsed = poll_start.elapsed();
    assert!(
        poll_elapsed <= MAX_POLL_DURATION,
        "Session::poll() took {:?}, exceeding non-blocking limit {:?}",
        poll_elapsed,
        MAX_POLL_DURATION
    );

    // 2. Exercise commands for every declared capability.
    if caps.presets.slots.is_available() {
        if let Some(first) = session.state().presets.slots.first().map(|s| s.index) {
            session
                .send(DeviceCommand::SelectPreset(first))
                .expect("SelectPreset failed on preset-capable session");
        }
    }

    if caps.presets.ab_compare {
        session
            .send(DeviceCommand::SetAb(AbSlot::B))
            .expect("SetAb(B) failed on ab_compare-capable session");
        session
            .send(DeviceCommand::SetAb(AbSlot::A))
            .expect("SetAb(A) failed on ab_compare-capable session");
    }

    if caps.live.tuner {
        session
            .send(DeviceCommand::SetTuner(true))
            .expect("SetTuner(true) failed on tuner-capable session");
        session
            .send(DeviceCommand::SetTuner(false))
            .expect("SetTuner(false) failed on tuner-capable session");
    }

    if caps.live.tap_tempo {
        session
            .send(DeviceCommand::TapTempo)
            .expect("TapTempo failed on tap_tempo-capable session");
    }

    if caps.live.live_eq_spectrum {
        session
            .send(DeviceCommand::SubscribeSpectrum(None))
            .expect("SubscribeSpectrum(None) failed on live_eq_spectrum-capable session");
    }

    if let Some(looper) = caps.live.looper {
        assert!(looper.tracks >= 1, "LooperCaps::tracks must be >= 1");
        session
            .send(DeviceCommand::Looper(LooperCmd::StopAll))
            .expect("Looper(StopAll) failed on looper-capable session");
    }

    if let Some(block) = session.state().chain.blocks.first().cloned() {
        if block.toggleable {
            session
                .send(DeviceCommand::SetBlockOn { block: block.id, on: !block.on })
                .expect("SetBlockOn failed");
            session
                .send(DeviceCommand::SetBlockOn { block: block.id, on: block.on })
                .expect("SetBlockOn restore failed");
        }
        if let Some(param) = block.params.first() {
            session
                .send(DeviceCommand::SetParam {
                    block: block.id,
                    param: param.id,
                    value: param.spec.default,
                })
                .expect("SetParam failed");
        }
        if caps.live.tempo_sync && block.tempo_div.is_some() {
            session
                .send(DeviceCommand::SetBlockTempoDiv {
                    block: block.id,
                    div: TempoDiv::Free,
                })
                .expect("SetBlockTempoDiv failed");
        }
    }

    // Drain any resulting events without blocking.
    for _ in 0..64 {
        let t0 = Instant::now();
        let ev = session.poll();
        assert!(t0.elapsed() <= MAX_POLL_DURATION, "Session::poll() blocked");
        if ev.is_none() {
            break;
        }
    }

    // 3. close() must stay strictly inside the 400 ms non-blocking budget.
    let close_start = Instant::now();
    session.close();
    let close_elapsed = close_start.elapsed();
    assert!(
        close_elapsed <= SHUTDOWN_BUDGET,
        "Session::close() took {:?}, exceeding SHUTDOWN_BUDGET ({:?})",
        close_elapsed,
        SHUTDOWN_BUDGET
    );
}

/// Configurable in-memory driver for unit tests, registry tests, and headless UI previews.
pub struct MockDriver {
    info: DriverInfo,
    usb_match: Option<(u16, u16)>,
    caps: Capabilities,
}

impl MockDriver {
    /// A virtual Standalone fallback driver for tests.
    pub fn standalone() -> Self {
        let mut caps = Capabilities::default();
        caps.presets.slots = PresetSlots::Unlimited;
        caps.presets.rename = true;
        caps.presets.save = true;
        caps.presets.ab_compare = true;
        caps.chain.topology = ChainTopology::FreeForm { max_blocks: None };
        caps.chain.parallel_split = true;
        caps.chain.change_block_type = true;
        caps.live.tuner = true;
        caps.live.tap_tempo = true;
        caps.audio.host_audio_engine = true;
        Self {
            info: DriverInfo {
                id: "standalone",
                display_name: "Standalone",
                vendor: "OpenRig",
                is_fallback: true,
                supports_offline_demo: true,
            },
            usb_match: None,
            caps,
        }
    }

    /// A mock USB hardware pedal driver matching `(vid, pid)`.
    pub fn usb_pedal(
        id: &'static str,
        display_name: &'static str,
        vid: u16,
        pid: u16,
    ) -> Self {
        let mut caps = Capabilities::default();
        caps.presets.slots = PresetSlots::Fixed { count: 16, banks: None };
        caps.presets.save = true;
        caps.chain.topology = ChainTopology::Reorderable;
        caps.live.tuner = true;
        caps.live.tap_tempo = true;
        Self {
            info: DriverInfo {
                id,
                display_name,
                vendor: "Mock Audio",
                is_fallback: false,
                supports_offline_demo: true,
            },
            usb_match: Some((vid, pid)),
            caps,
        }
    }

    fn sample_state() -> RigState {
        RigState {
            connection: ConnectionState::Connected { firmware: Some("mock-1.0.0".into()) },
            presets: PresetTable {
                setlist_name: Some("Default".into()),
                active_index: 0,
                slots: vec![PresetSlot {
                    index: 0,
                    name: "Clean Crunch".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            chain: ChainState {
                split: None,
                blocks: vec![BlockState {
                    id: 1,
                    lane: Lane::Pre,
                    category_label: "DRIVE".into(),
                    model: ModelRef::Fx { id: "drive.sd1".into() },
                    on: true,
                    saved_on: true,
                    toggleable: true,
                    draggable: true,
                    params: vec![Param {
                        id: 0,
                        spec: ParamSpec {
                            label: "Drive".into(),
                            min: 0.0,
                            max: 100.0,
                            default: 40.0,
                            unit: ParamUnit::Percent,
                            curve: ParamCurve::Linear,
                            steps: None,
                            choices: Vec::new(),
                        },
                        value: 40.0,
                        saved: 40.0,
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
            tempo_bpm: Some(120.0),
            ..Default::default()
        }
    }
}

impl Driver for MockDriver {
    fn info(&self) -> DriverInfo {
        self.info.clone()
    }

    fn probe(&self, ports: &PortSnapshot) -> Vec<Candidate> {
        if self.info.is_fallback {
            return vec![Candidate {
                driver_id: self.info.id.into(),
                instance_key: "default".into(),
                label: self.info.display_name.into(),
                detail: Some("PC Audio Engine".into()),
                is_virtual: true,
            }];
        }
        let Some((vid, pid)) = self.usb_match else {
            return Vec::new();
        };
        ports
            .usb
            .iter()
            .filter(|u| u.vid == vid && u.pid == pid)
            .map(|u| Candidate {
                driver_id: self.info.id.into(),
                instance_key: u.serial.clone().unwrap_or_else(|| u.path.clone()),
                label: self.info.display_name.into(),
                detail: u.product.clone(),
                is_virtual: false,
            })
            .collect()
    }

    fn connect(&self, _candidate: &Candidate, wake: WakeFn) -> Result<Box<dyn Session>> {
        Ok(Box::new(MockSession {
            caps: self.caps.clone(),
            state: Self::sample_state(),
            events: VecDeque::new(),
            wake,
        }))
    }

    fn demo_state(&self) -> Option<(Capabilities, RigState)> {
        Some((self.caps.clone(), Self::sample_state()))
    }
}

/// In-memory [`Session`] produced by [`MockDriver`].
pub struct MockSession {
    caps: Capabilities,
    state: RigState,
    events: VecDeque<DeviceEvent>,
    wake: WakeFn,
}

impl Session for MockSession {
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
            DeviceCommand::SetAb(ab) => {
                self.state.ab_slot = ab;
                self.events.push_back(DeviceEvent::StateChanged(StateDelta::Full));
            }
            DeviceCommand::SetTuner(on) => {
                self.state.tuner_on = on;
                self.events.push_back(DeviceEvent::StateChanged(StateDelta::Full));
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
            DeviceCommand::TapTempo
            | DeviceCommand::SubscribeSpectrum(_)
            | DeviceCommand::Looper(_)
            | DeviceCommand::SetBlockTempoDiv { .. } => {}
            _ => {}
        }
        (self.wake)();
        Ok(())
    }

    fn poll(&mut self) -> Option<DeviceEvent> {
        self.events.pop_front()
    }

    fn close(self: Box<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::noop_wake;

    #[test]
    fn mock_standalone_passes_conformance() {
        let driver = MockDriver::standalone();
        assert_driver_conformance(&driver);
        let c = driver.probe(&PortSnapshot::default()).pop().unwrap();
        let session = driver.connect(&c, noop_wake()).unwrap();
        assert_session_conformance(session);
    }

    #[test]
    fn mock_pedal_passes_conformance() {
        let driver = MockDriver::usb_pedal("demo-pedal", "Demo Pedal", 0x1234, 0x5678);
        assert_driver_conformance(&driver);
        let c = Candidate {
            driver_id: "demo-pedal".into(),
            instance_key: "SN001".into(),
            label: "Demo Pedal".into(),
            detail: None,
            is_virtual: false,
        };
        let session = driver.connect(&c, noop_wake()).unwrap();
        assert_session_conformance(session);
    }
}
