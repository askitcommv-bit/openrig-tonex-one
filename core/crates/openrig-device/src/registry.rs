//! Compiled-in [`DriverRegistry`], startup target resolution, Standalone fallback, hot-plug
//! detection, and per-device claim status.
//!
//! All decision logic here is pure and deterministic so startup, device picker, switching, and
//! multi-window claiming can be tested without touching OS locks or hardware ports.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::driver::{Candidate, Driver, DriverInfo, PortSnapshot};

/// Whether a discovered device is free to open in this window or held by another OpenRig window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimStatus {
    Free,
    InUseByOtherWindow,
}

/// One discovered device paired with its claim status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEntry {
    pub candidate: Candidate,
    pub claim: ClaimStatus,
}

/// What the unified OpenRig app should open at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDecision {
    /// Open this target immediately (either the sole free hardware device, or the Standalone
    /// fallback when zero free hardware devices are attached).
    AutoOpen(Candidate),
    /// Multiple free hardware devices are connected: show the Device Picker.
    /// `preselected` holds the last-used device's `claim_key` if still present and free.
    ShowPicker {
        devices: Vec<DeviceEntry>,
        fallback: Candidate,
        preselected: Option<String>,
    },
}

/// One entry in the top-bar Device Switcher menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchTarget {
    pub candidate: Candidate,
    pub claim: ClaimStatus,
    pub is_current: bool,
}

/// Hot-plug notification emitted when a physical device appears while running Standalone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotplugEvent {
    DeviceConnected(Candidate),
    DeviceRemoved { claim_key: String },
}

/// Registry of all compiled-in OpenRig drivers (physical devices + the Standalone fallback).
#[derive(Default)]
pub struct DriverRegistry {
    drivers: Vec<Arc<dyn Driver>>,
}

impl DriverRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a compiled-in driver. Rejects duplicate driver IDs or multiple fallback drivers.
    pub fn register(&mut self, driver: Arc<dyn Driver>) -> Result<()> {
        let info = driver.info();
        if info.id.trim().is_empty() {
            return Err(anyhow!("driver id must not be empty"));
        }
        if self.drivers.iter().any(|d| d.info().id == info.id) {
            return Err(anyhow!("duplicate driver id '{}'", info.id));
        }
        if info.is_fallback && self.fallback_driver().is_some() {
            return Err(anyhow!(
                "only one fallback (Standalone) driver may be registered"
            ));
        }
        self.drivers.push(driver);
        Ok(())
    }

    pub fn drivers(&self) -> &[Arc<dyn Driver>] {
        &self.drivers
    }

    pub fn infos(&self) -> Vec<DriverInfo> {
        self.drivers.iter().map(|d| d.info()).collect()
    }

    pub fn get(&self, driver_id: &str) -> Option<Arc<dyn Driver>> {
        self.drivers.iter().find(|d| d.info().id == driver_id).cloned()
    }

    pub fn fallback_driver(&self) -> Option<Arc<dyn Driver>> {
        self.drivers.iter().find(|d| d.info().is_fallback).cloned()
    }

    /// Probe all registered drivers against one shared [`PortSnapshot`].
    ///
    /// Runs on a background worker thread (never on the UI thread).
    pub fn probe_all(&self, ports: &PortSnapshot) -> Vec<Candidate> {
        let mut out = Vec::new();
        for driver in &self.drivers {
            out.extend(driver.probe(ports));
        }
        out
    }

    /// Resolve what the app should open at startup:
    /// - **0 free physical devices** (or `force_standalone = true`) → `AutoOpen(fallback)`
    /// - **1 free physical device** → `AutoOpen(that device)`
    /// - **2+ free physical devices** → `ShowPicker` with `last_claim_key` preselected if free
    pub fn resolve_startup(
        &self,
        ports: &PortSnapshot,
        claimed_by_other_windows: &HashSet<String>,
        last_claim_key: Option<&str>,
        force_standalone: bool,
    ) -> Result<StartupDecision> {
        let candidates = self.probe_all(ports);
        let fallback = candidates
            .iter()
            .find(|c| self.is_fallback_candidate(c))
            .cloned()
            .ok_or_else(|| anyhow!("no Standalone fallback driver available"))?;

        if force_standalone {
            return Ok(StartupDecision::AutoOpen(fallback));
        }

        let mut physical: Vec<DeviceEntry> = candidates
            .into_iter()
            .filter(|c| !self.is_fallback_candidate(c))
            .map(|c| {
                let claim = if claimed_by_other_windows.contains(&c.claim_key()) {
                    ClaimStatus::InUseByOtherWindow
                } else {
                    ClaimStatus::Free
                };
                DeviceEntry { candidate: c, claim }
            })
            .collect();

        let free_physical: Vec<&DeviceEntry> = physical
            .iter()
            .filter(|e| e.claim == ClaimStatus::Free)
            .collect();

        match free_physical.len() {
            0 => Ok(StartupDecision::AutoOpen(fallback)),
            1 => Ok(StartupDecision::AutoOpen(free_physical[0].candidate.clone())),
            _ => {
                let preselected = last_claim_key
                    .filter(|key| {
                        free_physical
                            .iter()
                            .any(|e| e.candidate.claim_key() == *key)
                    })
                    .map(str::to_string);
                // Put free devices first in stable order, in-use devices after.
                physical.sort_by_key(|e| matches!(e.claim, ClaimStatus::InUseByOtherWindow));
                Ok(StartupDecision::ShowPicker { devices: physical, fallback, preselected })
            }
        }
    }

    /// Build the list shown in the top-bar Device Switcher menu: all connected physical devices
    /// followed by the Standalone fallback.
    pub fn switch_targets(
        &self,
        ports: &PortSnapshot,
        claimed_by_other_windows: &HashSet<String>,
        current_claim_key: Option<&str>,
    ) -> Vec<SwitchTarget> {
        let candidates = self.probe_all(ports);
        let mut physical = Vec::new();
        let mut fallback = Vec::new();

        for c in candidates {
            let key = c.claim_key();
            let is_current = current_claim_key == Some(key.as_str());
            let claim = if !is_current && claimed_by_other_windows.contains(&key) {
                ClaimStatus::InUseByOtherWindow
            } else {
                ClaimStatus::Free
            };
            let target = SwitchTarget { candidate: c, claim, is_current };
            if self.is_fallback_candidate(&target.candidate) {
                fallback.push(target);
            } else {
                physical.push(target);
            }
        }

        physical.extend(fallback);
        physical
    }

    /// Diff two physical candidate snapshots to emit hot-plug banner events while in Standalone.
    pub fn diff_hotplug(previous: &[Candidate], current: &[Candidate]) -> Vec<HotplugEvent> {
        let prev_keys: HashSet<String> = previous
            .iter()
            .filter(|c| !c.is_virtual)
            .map(Candidate::claim_key)
            .collect();
        let curr_keys: HashSet<String> = current
            .iter()
            .filter(|c| !c.is_virtual)
            .map(Candidate::claim_key)
            .collect();

        let mut events = Vec::new();
        for c in current {
            if !c.is_virtual && !prev_keys.contains(&c.claim_key()) {
                events.push(HotplugEvent::DeviceConnected(c.clone()));
            }
        }
        for c in previous {
            if !c.is_virtual && !curr_keys.contains(&c.claim_key()) {
                events.push(HotplugEvent::DeviceRemoved { claim_key: c.claim_key() });
            }
        }
        events
    }

    fn is_fallback_candidate(&self, c: &Candidate) -> bool {
        self.get(&c.driver_id)
            .map(|d| d.info().is_fallback)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::UsbDeviceInfo;
    use crate::testkit::MockDriver;

    fn registry_with_two_pedals_and_standalone() -> DriverRegistry {
        let mut reg = DriverRegistry::new();
        reg.register(Arc::new(MockDriver::standalone())).unwrap();
        reg.register(Arc::new(MockDriver::usb_pedal("pedal-a", "Pedal A", 0x1111, 0x0001)))
            .unwrap();
        reg.register(Arc::new(MockDriver::usb_pedal("pedal-b", "Pedal B", 0x2222, 0x0002)))
            .unwrap();
        reg
    }

    #[test]
    fn zero_devices_falls_back_to_standalone() {
        let reg = registry_with_two_pedals_and_standalone();
        let decision = reg
            .resolve_startup(&PortSnapshot::default(), &HashSet::new(), None, false)
            .unwrap();
        match decision {
            StartupDecision::AutoOpen(c) => {
                assert_eq!(c.driver_id, "standalone");
                assert!(c.is_virtual);
            }
            other => panic!("expected AutoOpen(standalone), got {other:?}"),
        }
    }

    #[test]
    fn single_free_device_auto_opens() {
        let reg = registry_with_two_pedals_and_standalone();
        let ports = PortSnapshot {
            usb: vec![UsbDeviceInfo {
                vid: 0x1111,
                pid: 0x0001,
                serial: Some("SN-1".into()),
                path: "usb-1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let decision = reg
            .resolve_startup(&ports, &HashSet::new(), None, false)
            .unwrap();
        match decision {
            StartupDecision::AutoOpen(c) => {
                assert_eq!(c.driver_id, "pedal-a");
                assert_eq!(c.instance_key, "SN-1");
            }
            other => panic!("expected AutoOpen(pedal-a), got {other:?}"),
        }
    }

    #[test]
    fn single_device_already_claimed_falls_back_to_standalone() {
        let reg = registry_with_two_pedals_and_standalone();
        let ports = PortSnapshot {
            usb: vec![UsbDeviceInfo {
                vid: 0x1111,
                pid: 0x0001,
                serial: Some("SN-1".into()),
                path: "usb-1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut claimed = HashSet::new();
        claimed.insert("pedal-a:SN-1".into());
        let decision = reg.resolve_startup(&ports, &claimed, None, false).unwrap();
        match decision {
            StartupDecision::AutoOpen(c) => assert_eq!(c.driver_id, "standalone"),
            other => panic!("expected standalone fallback when device claimed, got {other:?}"),
        }
    }

    #[test]
    fn two_free_devices_show_picker_with_last_used_preselected() {
        let reg = registry_with_two_pedals_and_standalone();
        let ports = PortSnapshot {
            usb: vec![
                UsbDeviceInfo {
                    vid: 0x1111,
                    pid: 0x0001,
                    serial: Some("SN-1".into()),
                    path: "usb-1".into(),
                    ..Default::default()
                },
                UsbDeviceInfo {
                    vid: 0x2222,
                    pid: 0x0002,
                    serial: Some("SN-2".into()),
                    path: "usb-2".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let decision = reg
            .resolve_startup(&ports, &HashSet::new(), Some("pedal-b:SN-2"), false)
            .unwrap();
        match decision {
            StartupDecision::ShowPicker { devices, fallback, preselected } => {
                assert_eq!(devices.len(), 2);
                assert_eq!(fallback.driver_id, "standalone");
                assert_eq!(preselected.as_deref(), Some("pedal-b:SN-2"));
            }
            other => panic!("expected ShowPicker, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_fallback_or_id_is_rejected() {
        let mut reg = DriverRegistry::new();
        reg.register(Arc::new(MockDriver::standalone())).unwrap();
        assert!(reg.register(Arc::new(MockDriver::standalone())).is_err());
    }

    #[test]
    fn hotplug_diff_detects_attach_and_detach_only_for_physical_devices() {
        let reg = registry_with_two_pedals_and_standalone();
        let empty = reg.probe_all(&PortSnapshot::default());
        let with_a = reg.probe_all(&PortSnapshot {
            usb: vec![UsbDeviceInfo {
                vid: 0x1111,
                pid: 0x0001,
                serial: Some("SN-1".into()),
                path: "usb-1".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        let attached = DriverRegistry::diff_hotplug(&empty, &with_a);
        assert_eq!(attached.len(), 1);
        assert!(matches!(&attached[0], HotplugEvent::DeviceConnected(c) if c.driver_id == "pedal-a"));

        let detached = DriverRegistry::diff_hotplug(&with_a, &empty);
        assert_eq!(detached.len(), 1);
        assert!(matches!(&detached[0], HotplugEvent::DeviceRemoved { claim_key } if claim_key == "pedal-a:SN-1"));
    }
}
