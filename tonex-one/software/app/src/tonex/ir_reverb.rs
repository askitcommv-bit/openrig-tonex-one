use super::{keep_passthrough, TonexEvent, TonexManager, TonexMidi};
use pod_midi::tonex::ReverbStatus;
use std::path::PathBuf;
use std::sync::mpsc::{channel, TryRecvError};
use std::time::{Duration, Instant};

pub(super) struct Upload {
    device: TonexMidi,
    result: anyhow::Result<ReverbStatus>,
    name: String,
    events: Vec<TonexEvent>,
}

impl TonexManager {
    pub fn reverb_uploading(&self) -> bool {
        self.reverb_job.is_some()
    }

    pub fn can_upload_reverb(&self) -> bool {
        self.supports_ir_reverb()
            && !self.is_auto_push_busy()
            && !self.is_browsing_other_setlist()
            && !self.is_ble_transport()
            && !self.fw_boot_active
            && self.usb_switch.is_none()
    }

    /// Sends a WAV to the pedal's IR Reverb (RAM only) on a worker that borrows the device.
    pub(super) fn start_reverb_upload(&mut self, path: PathBuf) {
        if !self.can_upload_reverb() {
            self.error = Some("Connect the pedal over USB and finish other transfers first.".into());
            return;
        }
        let Some(mut device) = self.device.take() else {
            return;
        };
        let (tx, rx) = channel();
        self.reverb_job = Some(rx);
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let mut events = Vec::new();
            let result = device.upload_reverb_ir(&path, |ev| keep_passthrough(&mut events, ev));
            let _ = tx.send(Upload {
                device,
                result,
                name,
                events,
            });
            ctx.request_repaint();
        });
    }

    pub(super) fn pump_reverb_upload(&mut self) -> bool {
        let Some(job) = &self.reverb_job else {
            return false;
        };
        match job.try_recv() {
            Ok(Upload {
                mut device,
                result,
                name,
                events,
            }) => {
                self.reverb_job = None;
                match result {
                    Ok(status) => {
                        self.reverb_status = Some(status);
                        self.status = Some(format!("Loaded {name} into pedal RAM"));
                        self.reverb_name = Some(name);
                        self.error = None;
                    }
                    Err(e) => {
                        self.error = Some(format!("Reverb IR upload failed: {e:#}"));
                        self.reverb_name = None;
                        self.reverb_status = None;
                        let _ = device.request_reverb_status();
                    }
                }
                self.replay_events.extend(events);
                self.device = Some(device);
                self.last_ping = Instant::now();
                false
            }
            Err(TryRecvError::Empty) => {
                self.ctx.request_repaint_after(Duration::from_millis(40));
                true
            }
            Err(TryRecvError::Disconnected) => {
                self.reverb_job = None;
                self.handle_disconnect();
                self.error = Some("Reverb IR worker stopped unexpectedly".into());
                true
            }
        }
    }
}
