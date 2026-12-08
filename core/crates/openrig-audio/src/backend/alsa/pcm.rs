//! One opened ALSA PCM, driven the way the router drives WASAPI: `wait()` polls the PCM's file
//! descriptors (the period interrupt for `hw:` devices, the plugin's fd for the servers),
//! `read()` drains what's there without blocking, `render()` tops the device buffer up.
//!
//! - Opened non-blocking, so a busy device fails at once with `EBUSY` instead of waiting, and
//!   no read or write can ever block the worker thread.
//! - mmap access where the device offers it (samples are encoded straight into the DMA buffer),
//!   read/write access otherwise (all plugins).
//! - Native formats float / S32 / S24_3LE / S16 go through the crate's converters; a card with
//!   none of them reports [`OpenError::NoNativeFormat`] so the caller can retry via `plughw:`.
//! - Xruns recover in place: prepare (or resume), re-prime with silence, restart, count it.
//!   Never `snd_pcm_recover()`, which can sleep for seconds on a suspended device.

use crate::backend::{StreamLost, WaitOutcome};
use crate::convert::{decode_capture_append, encode_render_buffer, SampleFormat, StreamFormat};
use crate::types::ChannelMix;
use ::alsa::pcm::{Access, Format, Frames, HwParams, State, PCM};
use ::alsa::poll::Flags;
use ::alsa::{Direction, PollDescriptors, ValueOr};
use std::cell::{Cell, RefCell};

/// Largest transfer in one go (frames); bigger backlogs are moved in several chunks.
const CHUNK_FRAMES: usize = 4096;
/// Sample rate asked for first: the rate of the rigs and of most USB interfaces.
pub(super) const PREFERRED_RATE: u32 = 48_000;

/// Native formats in order of preference, with the converter that handles each.
const FORMATS: [(Format, SampleFormat); 4] = [
    (Format::FloatLE, SampleFormat::F32),
    (Format::S32LE, SampleFormat::I32),
    (Format::S243LE, SampleFormat::I24Packed),
    (Format::S16LE, SampleFormat::I16),
];

/// How to configure a PCM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Request {
    /// Period (interrupt interval) in frames.
    pub period: u32,
    /// Periods in the device buffer.
    pub periods: u32,
    pub rate: u32,
    /// A `hw:` device: never let ALSA resample, run at a native rate (the router resamples).
    pub direct: bool,
}

/// Why an open failed, sorted by what the caller can do about it.
#[derive(Debug)]
pub(super) enum OpenError {
    /// Another program holds the device (on desktops: the sound server).
    Busy,
    /// The device runs, but in none of the sample formats we encode; `plughw:` can convert.
    NoNativeFormat(String),
    Other(anyhow::Error),
}

impl OpenError {
    pub fn into_anyhow(self, name: &str) -> anyhow::Error {
        match self {
            OpenError::Busy => anyhow::anyhow!("{name} is in use by another program"),
            OpenError::NoNativeFormat(why) => anyhow::anyhow!("{name}: {why}"),
            OpenError::Other(e) => e,
        }
    }
}

fn errno(e: &::alsa::Error) -> i32 {
    // alsa 0.9 stores errno negated on some paths and positive on others.
    e.errno().abs()
}

fn describe(e: &::alsa::Error) -> String {
    let n = errno(e);
    let text = std::io::Error::from_raw_os_error(n);
    format!("{} failed: {text}", e.func())
}

pub(super) struct Pcm {
    pcm: PCM,
    /// The ALSA name it was opened with (`hw:CARD=One,DEV=0`, `pulse`, ...).
    pub name: String,
    dir: Direction,
    pub fmt: StreamFormat,
    pub period: u32,
    pub buffer: u32,
    mmap: bool,
    fds: RefCell<Vec<libc::pollfd>>,
    /// Encode / decode buffer for read/write access (and silence priming).
    raw: RefCell<Vec<u8>>,
    xruns: Cell<u64>,
    lost: Cell<bool>,
}

impl Pcm {
    /// Opens and configures `name`; nothing runs until [`Pcm::start`].
    pub fn open(name: &str, dir: Direction, req: Request) -> Result<Pcm, OpenError> {
        let pcm = PCM::new(name, dir, true).map_err(|e| match errno(&e) {
            libc::EBUSY => OpenError::Busy,
            libc::ENOENT | libc::ENODEV | libc::ENXIO => {
                OpenError::Other(anyhow::anyhow!("{name} is not available (unplugged or not configured)"))
            }
            _ => OpenError::Other(anyhow::anyhow!("opening {name}: {}", describe(&e))),
        })?;
        let (fmt, mmap, period, buffer) = configure(&pcm, name, dir, req)?;
        let fds = pcm
            .get()
            .map_err(|e| OpenError::Other(anyhow::anyhow!("{name}: {}", describe(&e))))?;
        Ok(Pcm {
            pcm,
            name: name.to_string(),
            dir,
            fmt,
            period,
            buffer,
            mmap,
            fds: RefCell::new(fds),
            raw: RefCell::new(Vec::with_capacity(CHUNK_FRAMES * fmt.block_align())),
            xruns: Cell::new(0),
            lost: Cell::new(false),
        })
    }

    pub fn xruns(&self) -> u64 {
        self.xruns.get()
    }

    fn block(&self) -> usize {
        self.fmt.block_align()
    }

    fn lose(&self) -> StreamLost {
        self.lost.set(true);
        StreamLost
    }

    /// Starts IO. Playback first fills the whole buffer with silence, so the first period never
    /// underruns (and mmap playback, which never starts by itself, starts here).
    pub fn start(&self) -> anyhow::Result<()> {
        if self.dir == Direction::Playback {
            self.write_silence(self.buffer as usize).map_err(|_| anyhow::anyhow!("{}: priming failed", self.name))?;
        }
        if self.pcm.state() != State::Running {
            self.pcm.start().map_err(|e| anyhow::anyhow!("{}: {}", self.name, describe(&e)))?;
        }
        Ok(())
    }

    /// Back to running after an xrun or a suspend, without sleeping.
    fn recover(&self, err: i32) -> Result<(), StreamLost> {
        match err {
            libc::EAGAIN | libc::EINTR => return Ok(()),
            libc::EPIPE | libc::ESTRPIPE => {}
            // ENODEV / EBADFD / ENOTTY: unplugged or the server went away.
            _ => return Err(self.lose()),
        }
        if self.pcm.state() == State::Disconnected {
            return Err(self.lose());
        }
        self.xruns.set(self.xruns.get() + 1);
        if err == libc::ESTRPIPE && self.pcm.resume().is_ok() {
            return Ok(());
        }
        self.pcm.prepare().map_err(|_| self.lose())?;
        if self.dir == Direction::Playback {
            self.write_silence(self.buffer as usize)?;
        }
        // Read/write playback may have started itself on the full buffer (start threshold).
        if self.pcm.state() == State::Prepared {
            self.pcm.start().map_err(|_| self.lose())?;
        }
        Ok(())
    }

    /// What the PCM's state says when `poll` reports nothing or an error.
    fn check_state(&self) -> Result<bool, StreamLost> {
        match self.pcm.state() {
            State::XRun => self.recover(libc::EPIPE).map(|_| true),
            State::Suspended => self.recover(libc::ESTRPIPE).map(|_| true),
            State::Disconnected => Err(self.lose()),
            _ => Ok(false),
        }
    }

    /// Waits up to `timeout_ms` for the next period (data to read, or room to write).
    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        if self.lost.get() {
            return WaitOutcome::Failed;
        }
        let mut fds = self.fds.borrow_mut();
        // SAFETY: `fds` is a valid array of `fds.len()` pollfds owned here.
        let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms.min(i32::MAX as u32) as i32) };
        if r < 0 {
            return if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                WaitOutcome::Timeout
            } else {
                self.lose();
                WaitOutcome::Failed
            };
        }
        if r == 0 {
            return match self.check_state() {
                Ok(true) => WaitOutcome::Ready,
                Ok(false) => WaitOutcome::Timeout,
                Err(_) => WaitOutcome::Failed,
            };
        }
        let flags = match self.pcm.revents(&fds[..]) {
            Ok(f) => f,
            Err(_) => {
                self.lose();
                return WaitOutcome::Failed;
            }
        };
        drop(fds);
        if flags.intersects(Flags::ERR | Flags::HUP | Flags::NVAL) {
            return match self.check_state() {
                Err(_) => WaitOutcome::Failed,
                // An error flag in a healthy state: let the next transfer find out.
                Ok(_) => WaitOutcome::Ready,
            };
        }
        let want = if self.dir == Direction::Playback { Flags::OUT } else { Flags::IN };
        if flags.intersects(want) {
            WaitOutcome::Ready
        } else {
            WaitOutcome::Timeout
        }
    }

    /// Frames the device can take (playback) or has ready (capture); recovers an xrun first.
    fn avail(&self) -> Result<usize, StreamLost> {
        match self.pcm.avail_update() {
            Ok(n) => Ok(n.max(0) as usize),
            Err(e) => {
                self.recover(errno(&e))?;
                Ok(0)
            }
        }
    }

    /// Frames queued for the device (playback).
    pub fn queued(&self) -> Result<usize, StreamLost> {
        let avail = self.avail()?;
        Ok((self.buffer as usize).saturating_sub(avail))
    }

    /// Drains every captured frame into `out` (replacing its contents), as stereo.
    pub fn read(&self, out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        out.clear();
        if self.lost.get() {
            return Err(StreamLost);
        }
        let (fmt, block) = (self.fmt, self.block());
        loop {
            let avail = self.avail()?;
            if avail == 0 {
                break;
            }
            let want = avail.min(CHUNK_FRAMES);
            let io = self.pcm.io_bytes();
            let got = if self.mmap {
                io.mmap(want, |buf| {
                    let frames = buf.len() / block;
                    decode_capture_append(buf, frames, fmt, out);
                    frames
                })
            } else {
                let mut raw = self.raw.borrow_mut();
                raw.resize(want * block, 0);
                io.readi(&mut raw[..]).inspect(|&n| decode_capture_append(&raw[..n * block], n, fmt, out))
            };
            drop(io);
            match got {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    self.recover(errno(&e))?;
                    break;
                }
            }
        }
        Ok(out.len())
    }

    /// Queues `frames` (mix, gain and soft limit applied while encoding); returns the peak.
    pub fn render(&self, frames: &[[f32; 2]], mix: ChannelMix, gain: f32) -> Result<f32, StreamLost> {
        if self.lost.get() {
            return Err(StreamLost);
        }
        let (fmt, block) = (self.fmt, self.block());
        let mut peak = 0.0f32;
        let mut done = 0;
        while done < frames.len() {
            let rest = &frames[done..];
            let io = self.pcm.io_bytes();
            let wrote = if self.mmap {
                io.mmap(rest.len(), |buf| {
                    let n = (buf.len() / block).min(rest.len());
                    peak = peak.max(encode_render_buffer(&rest[..n], fmt, mix, gain, &mut buf[..n * block]));
                    n
                })
            } else {
                let mut raw = self.raw.borrow_mut();
                let n = rest.len().min(CHUNK_FRAMES);
                raw.resize(n * block, 0);
                peak = peak.max(encode_render_buffer(&rest[..n], fmt, mix, gain, &mut raw[..]));
                io.writei(&raw[..])
            };
            drop(io);
            match wrote {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) => {
                    self.recover(errno(&e))?;
                    break;
                }
            }
        }
        self.kick()?;
        Ok(peak)
    }

    /// Queues `frames` frames of silence.
    fn write_silence(&self, frames: usize) -> Result<(), StreamLost> {
        let block = self.block();
        let mut left = frames;
        while left > 0 {
            let io = self.pcm.io_bytes();
            let wrote = if self.mmap {
                io.mmap(left, |buf| {
                    let n = (buf.len() / block).min(left);
                    buf[..n * block].fill(0);
                    n
                })
            } else {
                let mut raw = self.raw.borrow_mut();
                let n = left.min(CHUNK_FRAMES);
                raw.clear();
                raw.resize(n * block, 0);
                io.writei(&raw[..])
            };
            drop(io);
            match wrote {
                Ok(0) => break,
                Ok(n) => left -= n.min(left),
                Err(e) if errno(&e) == libc::EAGAIN => break,
                Err(_) => return Err(self.lose()),
            }
        }
        Ok(())
    }

    /// Playback that was re-prepared (or is mmap, which never starts itself) runs again.
    fn kick(&self) -> Result<(), StreamLost> {
        if self.dir == Direction::Playback && self.pcm.state() == State::Prepared {
            self.pcm.start().map_err(|_| self.lose())?;
        }
        Ok(())
    }
}

impl Drop for Pcm {
    fn drop(&mut self) {
        // Stop at once (no drain); the PCM closes when `self.pcm` drops right after.
        let _ = self.pcm.drop();
    }
}

/// Period sizes tried in turn when a device refuses the requested buffer (some USB devices
/// reject their own advertised minimum): the request, then twice and four times it.
fn period_attempts(period: u32) -> [u32; 3] {
    [period, period * 2, period * 4]
}

/// Negotiates hw and sw params: (format, mmap access, period, buffer).
fn configure(pcm: &PCM, name: &str, dir: Direction, req: Request) -> Result<(StreamFormat, bool, u32, u32), OpenError> {
    let fail = |e: ::alsa::Error| OpenError::Other(anyhow::anyhow!("configuring {name}: {}", describe(&e)));
    let mut last_err = None;
    for period in period_attempts(req.period.max(16)) {
        let hwp = HwParams::any(pcm).map_err(fail)?;
        if req.direct {
            let _ = hwp.set_rate_resample(false);
        }
        // `set_*` calls leave the configuration space untouched when they fail (SND_TRY).
        let mmap = hwp.set_access(Access::MMapInterleaved).is_ok();
        if !mmap {
            hwp.set_access(Access::RWInterleaved).map_err(fail)?;
        }
        let Some(&(format, sample_format)) = FORMATS.iter().find(|(f, _)| hwp.test_format(*f).is_ok()) else {
            return Err(OpenError::NoNativeFormat(
                "the device offers no float, 32-, 24- or 16-bit sample format".into(),
            ));
        };
        hwp.set_format(format).map_err(fail)?;
        if hwp.set_channels_near(2).is_err() {
            return Err(OpenError::NoNativeFormat("the device refused every channel count".into()));
        }
        hwp.set_rate_near(req.rate, ValueOr::Nearest).map_err(fail)?;
        let p = hwp.set_period_size_near(period as Frames, ValueOr::Nearest).map_err(fail)?;
        hwp.set_buffer_size_near(p * req.periods.max(2) as Frames).map_err(fail)?;
        match pcm.hw_params(&hwp) {
            Ok(()) => {}
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        }
        drop(hwp);
        let cur = pcm.hw_params_current().map_err(fail)?;
        let rate = cur.get_rate().map_err(fail)?;
        let channels = cur.get_channels().map_err(fail)?;
        let period = cur.get_period_size().map_err(fail)?.max(1) as u32;
        let buffer = cur.get_buffer_size().map_err(fail)?.max(1) as u32;
        let mmap = cur.get_access().is_ok_and(|a| a == Access::MMapInterleaved);
        drop(cur);
        if !(1..=64).contains(&channels) {
            return Err(OpenError::NoNativeFormat(format!("the device runs {channels} channels")));
        }
        let swp = pcm.sw_params_current().map_err(fail)?;
        // Wake once a period is free (playback) or ready (capture).
        swp.set_avail_min(period as Frames).map_err(fail)?;
        // Playback starts itself once the buffer is full again (read/write access after an
        // xrun); `Pcm::start` / `kick` start it explicitly otherwise.
        let start_at = if dir == Direction::Playback { buffer as Frames } else { 1 };
        swp.set_start_threshold(start_at).map_err(fail)?;
        pcm.sw_params(&swp).map_err(fail)?;
        let fmt = StreamFormat { sample_rate: rate, channels: channels as u16, sample_format };
        return Ok((fmt, mmap, period, buffer));
    }
    Err(last_err.map(fail).unwrap_or_else(|| OpenError::Other(anyhow::anyhow!("configuring {name} failed"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_attempts_grow() {
        assert_eq!(period_attempts(64), [64, 128, 256]);
    }
}
