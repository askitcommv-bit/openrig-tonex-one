//! Capture and render streams with the same contract as the WASAPI and Core Audio backends,
//! and the plan that decides what each endpoint and mode open.
//!
//! On ALSA the endpoint decides the path and the mode decides the buffer:
//! - a `hw:` card is always exclusive: Exclusive asks 2 periods (lowest latency), Low-Latency 3
//!   (safer on USB, whose period interrupts jitter by up to a USB frame), Standard 3 larger ones.
//!   A card with none of our sample formats is reopened via `plughw:` (ALSA converts). A card
//!   the sound server holds (`EBUSY`) runs through PipeWire, else PulseAudio, aimed at the same
//!   device when the server can name it.
//! - `default`, `pipewire` and `pulse` are always shared: an Exclusive request runs Low-Latency
//!   and says why.

use super::device::{self, direction, Server, Target};
use super::pcm::{OpenError, Pcm, Request, PREFERRED_RATE};
use super::rt::{self, RealtimeGuard};
use crate::backend::{StreamInfo, StreamLost, WaitOutcome};
use crate::types::{BufferPreference, ChannelMix, Flow, LatencyMode};
use ::alsa::Direction;
use anyhow::{anyhow, bail};

/// Smallest period "Auto (Lowest)" asks of a `hw:` device; 32 only when picked explicitly.
const HW_AUTO_PERIOD: u32 = 64;

/// The buffer plan for a `hw:` device.
fn hw_request(mode: LatencyMode, buffer: BufferPreference) -> Request {
    let (auto, periods) = match mode {
        LatencyMode::Exclusive => (HW_AUTO_PERIOD, 2),
        LatencyMode::SharedLowLatency => (HW_AUTO_PERIOD, 3),
        LatencyMode::SharedStandard => (256, 3),
    };
    Request { period: buffer.target_frames().unwrap_or(auto), periods, rate: PREFERRED_RATE, direct: true }
}

/// The buffer plan for a sound-server PCM. PipeWire follows small periods (its graph quantum
/// adapts), the PulseAudio plugin glitches below about 5 ms.
fn server_request(server: Option<Server>, mode: LatencyMode, buffer: BufferPreference) -> Request {
    let auto = match (mode, server) {
        (LatencyMode::SharedStandard, _) => 512,
        (_, Some(Server::PipeWire)) => 128,
        _ => 256,
    };
    Request { period: buffer.target_frames().unwrap_or(auto), periods: 3, rate: PREFERRED_RATE, direct: false }
}

/// The mode a sound-server path really runs in.
fn shared(mode: LatencyMode) -> LatencyMode {
    match mode {
        LatencyMode::Exclusive => LatencyMode::SharedLowLatency,
        other => other,
    }
}

/// Where to go when the sound server holds a card: each server PCM, aimed at the card's own node
/// when the server named it. Without a node, playback may go to the server's default output,
/// but capture may not (a laptop mic into a guitar rig at high gain can howl).
fn busy_fallbacks(servers: &[Server], node: Option<&str>, flow: Flow) -> Vec<(Server, String, bool)> {
    servers
        .iter()
        .filter_map(|&s| match node {
            Some(node) => Some((s, s.pcm_for_node(node), true)),
            None if flow == Flow::Playback => Some((s, s.pcm().to_string(), false)),
            None => None,
        })
        .collect()
}

fn busy_message(card: &str) -> String {
    format!(
        "{card} is in use by another program, usually the sound server (PipeWire or PulseAudio). \
         Choose the PipeWire or PulseAudio endpoint, or close what holds the card"
    )
}

/// Opens one leg (`flow`) of `endpoint_id` per the plan above.
fn open_leg(
    endpoint_id: &str,
    flow: Flow,
    mode: LatencyMode,
    buffer: BufferPreference,
    allow_fallback: bool,
) -> anyhow::Result<(Pcm, StreamInfo)> {
    let dir = direction(flow);
    let mut notes = Vec::new();
    let (pcm, actual_mode) = match Target::parse(endpoint_id) {
        Target::Hw { card, dev } => open_hw(&card, dev, flow, mode, buffer, allow_fallback, &mut notes)?,
        Target::Virtual(name) => {
            let server = Server::of_pcm(&name);
            if mode == LatencyMode::Exclusive {
                let label = server.map_or_else(|| name.clone(), |s| s.label().to_string());
                notes.push(format!("{label} is shared by the sound server and can't run exclusively"));
            }
            let pcm = Pcm::open(&name, dir, server_request(server, mode, buffer))
                .map_err(|e| e.into_anyhow(&name))?;
            (pcm, shared(mode))
        }
    };
    if !rt::available() {
        notes.push(rt::HINT.to_string());
    }
    let info = StreamInfo {
        format: pcm.fmt,
        actual_mode,
        buffer_frames: pcm.buffer,
        period_frames: pcm.period,
        // Playback keeps the whole device buffer queued: that is the latency a listener hears.
        queue_frames: if flow == Flow::Playback { pcm.buffer } else { pcm.period },
        fallback_reason: (!notes.is_empty()).then(|| notes.join("; ")),
    };
    Ok((pcm, info))
}

fn open_hw(
    card: &str,
    dev: u32,
    flow: Flow,
    mode: LatencyMode,
    buffer: BufferPreference,
    allow_fallback: bool,
    notes: &mut Vec<String>,
) -> anyhow::Result<(Pcm, LatencyMode)> {
    let dir = direction(flow);
    let req = hw_request(mode, buffer);
    let hw = device::hw_id(card, dev);
    match Pcm::open(&hw, dir, req) {
        Ok(pcm) => Ok((pcm, mode)),
        Err(OpenError::NoNativeFormat(why)) => {
            let plug = format!("plug{hw}");
            let pcm = Pcm::open(&plug, dir, Request { direct: false, ..req }).map_err(|e| e.into_anyhow(&plug))?;
            notes.push(format!("{} is converted by ALSA (plughw): {why}", device::card_name(card)));
            Ok((pcm, mode))
        }
        Err(OpenError::Busy) if allow_fallback => open_through_server(card, dev, flow, mode, buffer, notes),
        Err(OpenError::Busy) => bail!(busy_message(&device::card_name(card))),
        Err(OpenError::Other(e)) => Err(e),
    }
}

/// The card is held (by the sound server, on a desktop): go through the server instead.
fn open_through_server(
    card: &str,
    dev: u32,
    flow: Flow,
    mode: LatencyMode,
    buffer: BufferPreference,
    notes: &mut Vec<String>,
) -> anyhow::Result<(Pcm, LatencyMode)> {
    let dir = direction(flow);
    let (card_label, index) = device::card_info(card).unwrap_or_else(|| (card.to_string(), -1));
    let servers = device::servers(dir);
    if servers.is_empty() {
        bail!(busy_message(&card_label));
    }
    let node = (index >= 0).then(|| device::server_node(index, dev, flow)).flatten();
    let candidates = busy_fallbacks(&servers, node.as_deref(), flow);
    if candidates.is_empty() {
        bail!(
            "{card_label} is held by the sound server, which didn't name its input. \
             Choose the PipeWire or PulseAudio endpoint, or close what holds the card"
        );
    }
    let mut last = None;
    for (server, pcm_name, same_device) in candidates {
        match Pcm::open(&pcm_name, dir, server_request(Some(server), shared(mode), buffer)) {
            Ok(pcm) => {
                notes.push(if same_device {
                    format!("{card_label} is held by the sound server, so it runs through {}", server.label())
                } else {
                    format!(
                        "{card_label} is held by the sound server, which didn't name it, so sound goes to {}'s default output",
                        server.label()
                    )
                });
                return Ok((pcm, shared(mode)));
            }
            Err(e) => last = Some(e.into_anyhow(&pcm_name)),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!(busy_message(&card_label))))
}

/// Low-latency ALSA capture stream.
pub struct CaptureStream {
    pcm: Pcm,
    info: StreamInfo,
}

impl CaptureStream {
    /// Opens and configures the capture side of `endpoint_id` without starting it.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let (pcm, info) = open_leg(endpoint_id, Flow::Recording, mode, buffer, allow_fallback)?;
        Ok(Self { pcm, info })
    }

    /// Records what Linux plays on the output `render_id`: the sound server's monitor of that
    /// output (of the default output for `default` / `pipewire` / `pulse`), through ALSA's pulse
    /// plugin, which PulseAudio and PipeWire's pulse server both serve. A card opened directly
    /// has no monitor, so recording it back needs the server to play it.
    pub fn open_loopback(render_id: &str) -> anyhow::Result<Self> {
        if !device::servers(Direction::Capture).contains(&Server::Pulse) {
            bail!(
                "Recording what Linux plays needs ALSA's PulseAudio plugin (libasound2-plugins or \
                 alsa-plugins-pulseaudio) and PulseAudio or PipeWire's pulse server"
            );
        }
        let pcm_name = match Target::parse(render_id) {
            Target::Hw { card, dev } => {
                let (label, index) = device::card_info(&card).unwrap_or_else(|| (card.clone(), -1));
                let sink = (index >= 0).then(|| device::server_node(index, dev, Flow::Playback)).flatten();
                let sink = sink.ok_or_else(|| {
                    anyhow!("{label} isn't played through the sound server, so what it plays can't be recorded back")
                })?;
                Server::Pulse.pcm_for_node(&format!("{sink}.monitor"))
            }
            Target::Virtual(_) => Server::Pulse.pcm_for_node("@DEFAULT_MONITOR@"),
        };
        let mode = LatencyMode::SharedLowLatency;
        let req = server_request(Some(Server::Pulse), mode, BufferPreference::AutoLowest);
        let pcm = Pcm::open(&pcm_name, Direction::Capture, req).map_err(|e| e.into_anyhow(&pcm_name))?;
        let info = StreamInfo {
            format: pcm.fmt,
            actual_mode: mode,
            buffer_frames: pcm.buffer,
            period_frames: pcm.period,
            queue_frames: pcm.period,
            fallback_reason: (!rt::available()).then(|| rt::HINT.to_string()),
        };
        Ok(Self { pcm, info })
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        self.pcm.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.pcm.wait(timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream: `SCHED_FIFO`.
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::acquire()
    }

    /// Drains every captured frame into `out` (replacing its contents) as stereo `[f32; 2]`.
    pub fn read_into(&mut self, out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        self.pcm.read(out)
    }

    /// Overruns recovered so far (each one lost the frames the device couldn't hold).
    pub fn xruns(&self) -> u64 {
        self.pcm.xruns()
    }

    /// The ALSA PCM name actually opened (`hw:CARD=…`, `plughw:…`, `pipewire:NODE=…`).
    pub fn pcm_name(&self) -> &str {
        &self.pcm.name
    }
}

/// Low-latency ALSA render stream.
pub struct RenderStream {
    pcm: Pcm,
    info: StreamInfo,
}

impl RenderStream {
    /// Opens and configures the playback side of `endpoint_id` without starting it.
    pub fn open(
        endpoint_id: &str,
        mode: LatencyMode,
        buffer: BufferPreference,
        allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        let (pcm, info) = open_leg(endpoint_id, Flow::Playback, mode, buffer, allow_fallback)?;
        Ok(Self { pcm, info })
    }

    /// Fills the device buffer with silence and starts it.
    pub fn start(&mut self) -> anyhow::Result<()> {
        self.pcm.start()
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        self.pcm.wait(timeout_ms)
    }

    /// Real-time scheduling for the worker thread serving this stream: `SCHED_FIFO`.
    pub fn realtime_guard(&self) -> Option<RealtimeGuard> {
        RealtimeGuard::acquire()
    }

    /// Tops the device buffer back up: `fill` synthesises the missing frames into `scratch`,
    /// then they are mixed, gained, soft-limited and encoded into the device's format (straight
    /// into the DMA buffer with mmap access). Returns the block peak.
    pub fn render_block<F>(
        &mut self,
        mix: ChannelMix,
        gain: f32,
        scratch: &mut Vec<[f32; 2]>,
        mut fill: F,
    ) -> Result<f32, StreamLost>
    where
        F: FnMut(&mut [[f32; 2]]),
    {
        let queued = self.pcm.queued()?;
        let n = (self.info.queue_frames as usize).saturating_sub(queued);
        if n == 0 {
            return Ok(0.0);
        }
        scratch.resize(n, [0.0, 0.0]);
        fill(&mut scratch[..n]);
        self.pcm.render(&scratch[..n], mix, gain)
    }

    /// Underruns recovered so far (each one is a short gap of silence).
    pub fn xruns(&self) -> u64 {
        self.pcm.xruns()
    }

    /// The ALSA PCM name actually opened (`hw:CARD=…`, `plughw:…`, `pipewire:NODE=…`).
    pub fn pcm_name(&self) -> &str {
        &self.pcm.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hw_plans_follow_the_mode() {
        let auto = BufferPreference::AutoLowest;
        assert_eq!(hw_request(LatencyMode::Exclusive, auto), Request { period: 64, periods: 2, rate: 48_000, direct: true });
        assert_eq!(hw_request(LatencyMode::SharedLowLatency, auto).periods, 3);
        assert_eq!(hw_request(LatencyMode::SharedStandard, auto).period, 256);
        assert_eq!(hw_request(LatencyMode::Exclusive, BufferPreference::Samples32).period, 32);
        assert_eq!(hw_request(LatencyMode::SharedLowLatency, BufferPreference::Samples128).period, 128);
    }

    #[test]
    fn server_plans_never_claim_exclusive() {
        assert_eq!(shared(LatencyMode::Exclusive), LatencyMode::SharedLowLatency);
        assert_eq!(shared(LatencyMode::SharedStandard), LatencyMode::SharedStandard);
        let auto = BufferPreference::AutoLowest;
        assert_eq!(server_request(Some(Server::PipeWire), LatencyMode::SharedLowLatency, auto).period, 128);
        assert_eq!(server_request(Some(Server::Pulse), LatencyMode::SharedLowLatency, auto).period, 256);
        assert_eq!(server_request(None, LatencyMode::SharedStandard, auto).period, 512);
        assert!(!server_request(None, LatencyMode::SharedLowLatency, auto).direct);
    }

    #[test]
    fn busy_cards_fall_back_pipewire_first_and_never_to_a_random_input() {
        let both = [Server::PipeWire, Server::Pulse];
        let named = busy_fallbacks(&both, Some("alsa_output.usb-ToneX"), Flow::Playback);
        assert_eq!(
            named,
            vec![
                (Server::PipeWire, "pipewire:NODE=alsa_output.usb-ToneX".to_string(), true),
                (Server::Pulse, "pulse:DEVICE=alsa_output.usb-ToneX".to_string(), true),
            ]
        );
        let unnamed_out = busy_fallbacks(&both, None, Flow::Playback);
        assert_eq!(unnamed_out[0], (Server::PipeWire, "pipewire".to_string(), false));
        assert!(busy_fallbacks(&both, None, Flow::Recording).is_empty());
        assert_eq!(busy_fallbacks(&[Server::Pulse], Some("in"), Flow::Recording).len(), 1);
    }
}
