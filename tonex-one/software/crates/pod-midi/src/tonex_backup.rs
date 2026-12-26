//! Step 2's verified read of the pedal's flash (FW v1.3.70+, #31).
//!
//! The pedal reads the whole chip once (the check pass, one CRC-32 per 4 KB sector), then serves
//! each sector from two more reads that must agree with each other and with the check pass. Where
//! they don't, it reads each 512-byte chunk 17 more times and every bit takes the value most reads
//! gave; the bits the reads disagreed on come with the chunk ([`WeakBit`]). Erased or zeroed
//! chunks travel as one byte.
//!
//! Here: [`read_verified`] drives the pedal (keeping [`VINFLIGHT`] chunks asked for, so the pedal
//! reads the next sector while USB carries the last), and [`Assembly`] checks every chunk's
//! CRC-32, places it by its offset and, once all are in, checks every sector of the image against
//! the check pass unless the pedal reported it.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::tonex::{crc32_ieee, FlashProbeDiag, FlashVChunk, PedalErrorCode, TonexEvent, TonexFlashInfo, TonexMidi};
use crate::tonex_flash::{flash_refusal, transfer_detail, FlashProgress};

/// Bytes per verified chunk.
pub const VCHUNK: usize = 512;
/// Chunks per request (the firmware takes up to 16).
pub const VREQ: usize = 8;
/// Chunks asked for and not yet in: as many as the WinMM input buffers (midir keeps 16), so a
/// burst never outruns them, and two requests deep, so the pedal never waits for the next one.
pub const VINFLIGHT: usize = 16;
/// The first firmware with the verified read.
pub const FW_VERIFIED: (u8, u8, u8) = (1, 3, 70);
/// Bytes per flash sector (one check-pass CRC each).
pub const VSECTOR: usize = 4096;
/// Reads per chunk when the pedal votes.
pub const VOTES: u8 = 17;

/// A flash bit the pedal's reads disagreed on, or a whole sector (`bit == None`) whose reads all
/// agreed yet differed from the check pass (a cell that reads one way for a while, then the other).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WeakBit {
    pub offset: u32,
    pub bit: Option<u8>,
    /// Of the [`VOTES`] reads, how many gave 1.
    pub ones: u8,
}

impl WeakBit {
    /// The value the backup keeps for this bit (the majority).
    pub fn saved(&self) -> u8 {
        u8::from(self.ones * 2 > VOTES)
    }

    /// One line for people: `0x002748C8 bit 3: saved 0 (5 of 17 reads gave 1)`.
    pub fn describe(&self) -> String {
        match self.bit {
            Some(b) => format!(
                "0x{:08X} bit {b}: saved {} ({} of {VOTES} reads gave 1)",
                self.offset,
                self.saved(),
                self.ones
            ),
            None => format!(
                "sector 0x{:08X}: every read agreed, but not with the check pass a little earlier",
                self.offset
            ),
        }
    }
}

/// The image being put together.
pub struct Assembly {
    data: Vec<u8>,
    got: Vec<bool>,
    done: usize,
    weak: BTreeSet<WeakBit>,
    /// Chunks that came as one repeated byte (erased or zeroed flash).
    pub uniform: usize,
}

impl Assembly {
    pub fn new(size: usize) -> Self {
        let chunks = size.div_ceil(VCHUNK);
        Self { data: vec![0; size], got: vec![false; chunks], done: 0, weak: BTreeSet::new(), uniform: 0 }
    }

    pub fn total(&self) -> usize {
        self.got.len()
    }

    pub fn done(&self) -> usize {
        self.done
    }

    pub fn has(&self, chunk: usize) -> bool {
        self.got.get(chunk).copied().unwrap_or(false)
    }

    pub fn is_complete(&self) -> bool {
        self.done == self.got.len()
    }

    /// Takes one chunk. `Ok(false)`: a copy of one already in, or one this image has no place
    /// for. `Err`: the pedal couldn't read it (stops the backup).
    pub fn accept(&mut self, c: &FlashVChunk) -> Result<bool, String> {
        let off = c.offset as usize;
        match c.status {
            0 => {}
            3 => {
                return Err(format!(
                    "Flash around 0x{off:08X} reads too inconsistently to back up: more than 32 bits \
                     of one 512-byte piece changed between reads. Nothing was written to flash."
                ))
            }
            s => return Err(format!("The pedal couldn't read flash at 0x{off:08X} (status {s}). Nothing was written to flash.")),
        }
        let idx = off / VCHUNK;
        let want = self.data.len().saturating_sub(off).min(VCHUNK);
        if off % VCHUNK != 0 || idx >= self.got.len() || c.len as usize != want || c.data.len() != want {
            return Ok(false);
        }
        if crc32_ieee(&c.data) != c.crc32 {
            return Ok(false); // damaged on the way: asked for again
        }
        if self.got[idx] {
            return Ok(false);
        }
        self.data[off..off + want].copy_from_slice(&c.data);
        self.got[idx] = true;
        self.done += 1;
        if c.data.iter().all(|&b| b == c.data[0]) {
            self.uniform += 1;
        }
        let sector = (off / VSECTOR * VSECTOR) as u32;
        for &(i, bit, ones) in &c.weak {
            self.weak.insert(match bit {
                0..=7 => WeakBit { offset: sector + i as u32, bit: Some(bit), ones },
                _ => WeakBit { offset: sector, bit: None, ones: 0 },
            });
        }
        Ok(true)
    }

    /// The chunks still missing in `[from, to)`, as requests of at most `max` chunks.
    pub fn missing_runs(&self, from: usize, to: usize, max: usize) -> Vec<(usize, usize)> {
        let to = to.min(self.got.len());
        let mut runs = Vec::new();
        let mut i = from;
        while i < to {
            if self.got[i] {
                i += 1;
                continue;
            }
            let start = i;
            while i < to && !self.got[i] && i - start < max.max(1) {
                i += 1;
            }
            runs.push((start, i - start));
        }
        runs
    }

    /// The finished image and its weak bits, once every sector matches the pedal's check pass
    /// (`check_crcs`, one per sector) or was reported by it.
    pub fn finish(self, check_crcs: &[u32]) -> Result<(Vec<u8>, Vec<WeakBit>), String> {
        if !self.is_complete() {
            return Err(format!("Backup incomplete: {} of {} pieces arrived.", self.done, self.got.len()));
        }
        let sectors = self.data.len().div_ceil(VSECTOR);
        if check_crcs.len() != sectors {
            return Err(format!(
                "The pedal's check pass covers {} sectors, the image has {sectors}. Nothing was saved.",
                check_crcs.len()
            ));
        }
        let reported: BTreeSet<u32> = self.weak.iter().map(|w| w.offset / VSECTOR as u32).collect();
        for (s, (sector, &crc)) in self.data.chunks(VSECTOR).zip(check_crcs).enumerate() {
            if crc32_ieee(sector) != crc && !reported.contains(&(s as u32)) {
                return Err(format!(
                    "Sector 0x{:08X} of the downloaded image doesn't match what the pedal read in its check \
                     pass. Nothing was saved; please run Step 2 again.",
                    s * VSECTOR
                ));
            }
        }
        Ok((self.data, self.weak.into_iter().collect()))
    }
}

/// What [`read_verified`] read.
pub struct VerifiedRead {
    pub data: Vec<u8>,
    pub weak: Vec<WeakBit>,
    /// The read mode the pedal settled on (0 Quad, 1 Dual, 2 1-bit fast, 3 1-bit slow).
    pub mode: u8,
    pub check_s: f32,
    pub download_s: f32,
    /// Chunks that came as one byte (erased or zeroed flash).
    pub uniform: usize,
    /// Chunks asked for again (lost or damaged on the way).
    pub resent: usize,
}

const CANCELLED: &str = "Backup cancelled (read-only - nothing written to flash).";

/// Diagnostic tail appended to verified-backup errors so Copy error details captures JEDEC + mode.
fn backup_diag(
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    mode: u8,
    tried: u8,
    probe_fail: u8,
    probe_diag: Option<FlashProbeDiag>,
) -> String {
    let fw = running_fw
        .map(|(a, b, c)| format!("v{a}.{b}.{c}"))
        .unwrap_or_else(|| "unknown".into());
    let mut diag = format!(
        "Diag: JEDEC={} size={} fw={fw} mode={mode} tried=0x{tried:02X} probe_fail=0x{probe_fail:02X}",
        info.jedec_hex(),
        info.flash_size
    );
    if let Some(d) = probe_diag {
        diag.push_str(&format!(
            " sr={:02X}/{:02X}/{:02X} diff=0x{:08X}({:08X}^={:08X})",
            d.sr[0], d.sr[1], d.sr[2], d.diff_off, d.w1, d.w2
        ));
    }
    diag
}

/// The pedal's answer to a backup command, `Err` when it refused one (stops the backup).
fn refused(ev: &TonexEvent) -> Result<(), String> {
    flash_refusal(ev).map_or(Ok(()), Err)
}

/// Step 2 the verified way. `Ok(None)`: this firmware doesn't have it (before v1.3.70, or no
/// SDRAM for its buffers): use the SHA-256 way.
pub fn read_verified(
    dev: &mut TonexMidi,
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<Option<VerifiedRead>, String> {
    read_verified_with(dev, info, running_fw, (VREQ, VINFLIGHT), cancel, on_progress)
}

/// [`read_verified`] with `(chunks per request, chunks in flight)` of the caller's choosing (bench).
pub fn read_verified_with(
    dev: &mut TonexMidi,
    info: &TonexFlashInfo,
    running_fw: Option<(u8, u8, u8)>,
    (vreq, vinflight): (usize, usize),
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(FlashProgress<'_>),
) -> Result<Option<VerifiedRead>, String> {
    let (vreq, vinflight) = (vreq.clamp(1, 16), vinflight.max(vreq.clamp(1, 16)));
    if running_fw.is_some_and(|v| v < FW_VERIFIED) {
        return Ok(None);
    }
    let size = info.flash_size as usize;
    let summary = info.summary();
    let total_b = Some(size as u64);

    // The check pass, with the pedal's progress ticks.
    let started = Instant::now();
    dev.request_flash_prepare().map_err(|e| format!("Failed to start the backup: {e}"))?;
    let mut last_heard: Option<Instant> = None;
    let (mode, tried, probe_fail, probe_diag) = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        match dev.poll_timeout(Duration::from_millis(80)) {
            Some(TonexEvent::PedalError { cmd: 0x2E, code: PedalErrorCode::UnknownCommand }) => return Ok(None),
            Some(TonexEvent::FlashVerifyProgress { pass: 3, mode, pct }) => {
                last_heard = Some(Instant::now());
                let pct = pct.min(100);
                on_progress(FlashProgress {
                    fraction: 0.02 + 0.13 * f32::from(pct) / 100.0,
                    stage: &format!("Checking {summary} · {pct}%"),
                    detail: &format!("Reading the whole chip once (read-only, mode {mode})"),
                    bytes_done: None,
                    bytes_total: total_b,
                });
            }
            Some(TonexEvent::FlashPrepared { status, mode, tried, probe_fail, probe_diag }) => match status {
                0 => break (mode, tried, probe_fail, probe_diag),
                2 => return Ok(None),
                4 => {
                    let diag = backup_diag(info, running_fw, mode, tried, probe_fail, probe_diag);
                    return Err(format!(
                        "The pedal couldn't read its flash during the check pass (mode {mode}, tried 0x{tried:02X}, \
                         probe failed 0x{probe_fail:02X}). Nothing was written to flash.\n{diag}"
                    ));
                }
                s => return Err(format!("The flash isn't ready (status {s}). Reload the firmware in Step 1 and try again.")),
            },
            Some(ev) => refused(&ev)?,
            None => {
                let quiet = last_heard.map_or(started.elapsed(), |t| t.elapsed());
                if last_heard.is_none() && quiet > Duration::from_secs(5) {
                    if running_fw.is_none() {
                        return Ok(None);
                    }
                    return Err("The pedal didn't answer the backup request. Reconnect USB-C and try again.".into());
                }
                if quiet > Duration::from_secs(20) {
                    return Err("The pedal went quiet during the check pass. Reconnect USB-C and try again.".into());
                }
            }
        }
    };
    let diag = backup_diag(info, running_fw, mode, tried, probe_fail, probe_diag);
    let check_crcs = read_check_crcs(dev, size.div_ceil(VSECTOR), cancel)?;
    let check_s = started.elapsed().as_secs_f32();

    // The download: VINFLIGHT chunks asked for at all times, in requests of VREQ.
    let dl_started = Instant::now();
    let mut asm = Assembly::new(size);
    let total = asm.total();
    let mut inflight: VecDeque<(usize, usize)> = VecDeque::new();
    let mut next = 0usize;
    let mut resent = 0usize;
    let mut stalls = 0u32;
    let mut last_rx = Instant::now();
    let mut last_ui = Instant::now() - Duration::from_secs(1);
    let ask = |dev: &mut TonexMidi, inflight: &mut VecDeque<(usize, usize)>, (s, n): (usize, usize)| {
        dev.request_flash_verified((s * VCHUNK) as u32, n as u8)
            .map_err(|e| format!("USB MIDI error during backup: {e}"))?;
        inflight.push_back((s, n));
        Ok::<(), String>(())
    };
    while !asm.is_complete() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        loop {
            let waiting: usize = inflight.iter().map(|&(s, n)| (s..s + n).filter(|&i| !asm.has(i)).count()).sum();
            if next >= total || waiting + vreq > vinflight {
                break;
            }
            let n = vreq.min(total - next);
            ask(dev, &mut inflight, (next, n))?;
            next += n;
        }
        match dev.poll_timeout(Duration::from_millis(60)) {
            Some(TonexEvent::FlashVChunk(c)) => {
                last_rx = Instant::now();
                stalls = 0;
                let idx = c.offset as usize / VCHUNK;
                asm.accept(&c).map_err(|e| format!("{e}\n{diag}"))?;
                // The pedal answers requests in order: what an earlier one still misses was lost.
                if let Some(p) = inflight.iter().position(|&(s, n)| (s..s + n).contains(&idx)) {
                    let lost: Vec<(usize, usize)> =
                        inflight.drain(..p).flat_map(|(s, n)| asm.missing_runs(s, s + n, vreq)).collect();
                    for run in lost {
                        resent += run.1;
                        ask(dev, &mut inflight, run)?;
                    }
                }
                inflight.retain(|&(s, n)| (s..s + n).any(|i| !asm.has(i)));
                if last_ui.elapsed() >= Duration::from_millis(50) || asm.is_complete() {
                    last_ui = Instant::now();
                    let done_b = (asm.done() * VCHUNK).min(size);
                    let pct = asm.done() as f32 / total.max(1) as f32;
                    let mut detail = transfer_detail(done_b, size, dl_started.elapsed().as_secs_f32());
                    let weak = asm.weak.len();
                    if resent > 0 {
                        detail.push_str(&format!(" · {resent} resent"));
                    }
                    if weak > 0 {
                        detail.push_str(&format!(" · {weak} weak bit{} voted", if weak == 1 { "" } else { "s" }));
                    }
                    on_progress(FlashProgress {
                        fraction: 0.15 + 0.84 * pct,
                        stage: &format!("Downloading {summary} · {:.0}%", pct * 100.0),
                        detail: &detail,
                        bytes_done: Some(done_b as u64),
                        bytes_total: total_b,
                    });
                }
            }
            Some(ev) => refused(&ev)?,
            None if last_rx.elapsed() >= Duration::from_millis(800) => {
                stalls += 1;
                if stalls > 20 {
                    return Err("USB MIDI stalled during backup. Reconnect USB-C and try again.".into());
                }
                last_rx = Instant::now();
                let lost: Vec<(usize, usize)> =
                    inflight.drain(..).flat_map(|(s, n)| asm.missing_runs(s, s + n, vreq)).collect();
                for run in lost {
                    resent += run.1;
                    ask(dev, &mut inflight, run)?;
                }
            }
            None => {}
        }
    }
    let uniform = asm.uniform;
    let (data, weak) = asm.finish(&check_crcs).map_err(|e| format!("{e}\n{diag}"))?;
    Ok(Some(VerifiedRead { data, weak, mode, check_s, download_s: dl_started.elapsed().as_secs_f32(), uniform, resent }))
}

/// The check pass's CRC-32 per sector, `sectors` of them.
fn read_check_crcs(dev: &mut TonexMidi, sectors: usize, cancel: &AtomicBool) -> Result<Vec<u32>, String> {
    const FAILED: &str = "The pedal's check-pass table didn't arrive whole. Nothing was saved; please run Step 2 again.";
    const PART_SECTORS: usize = 128;
    // Small burst size avoids overflowing WinMM SysEx input buffers under CPU load (#172).
    const WINDOW: usize = 2;
    let want_parts = sectors.div_ceil(PART_SECTORS);
    let mut parts: Vec<Option<Vec<u32>>> = vec![None; want_parts];
    let mut first = 0usize;
    while first < want_parts {
        let end = (first + WINDOW).min(want_parts);
        let mut attempts = 0;
        loop {
            // Ask again only for what is still missing in this window (all of it the first time).
            let ask = (first..end).find(|&i| parts[i].is_none());
            let Some(from) = ask else { break };
            if attempts == 6 {
                return Err(FAILED.into());
            }
            attempts += 1;
            dev.request_flash_check_crcs(from as u8, (end - from) as u8).map_err(|e| format!("USB MIDI error during backup: {e}"))?;
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED.into());
                }
                match dev.poll_timeout(Duration::from_millis(40)) {
                    Some(TonexEvent::FlashCheckCrcs { part, parts: n, crcs }) => {
                        let pi = part as usize;
                        if n as usize != want_parts || pi >= want_parts {
                            continue;
                        }
                        let expected = (sectors - pi * PART_SECTORS).min(PART_SECTORS);
                        if crcs.len() != expected {
                            continue;
                        }
                        parts[pi] = Some(crcs);
                        if parts[first..end].iter().all(Option::is_some) {
                            break;
                        }
                    }
                    Some(ev) => refused(&ev)?,
                    None => {}
                }
            }
        }
        first += WINDOW;
    }
    let all: Vec<u32> = parts.into_iter().flatten().flatten().collect();
    if all.len() == sectors {
        Ok(all)
    } else {
        Err(FAILED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(size: usize) -> Vec<u8> {
        let mut d: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        if size >= VSECTOR * 3 {
            d[VSECTOR * 2..VSECTOR * 3].fill(0xFF); // an erased sector
        }
        d
    }

    fn chunk(img: &[u8], idx: usize, weak: Vec<(u16, u8, u8)>) -> FlashVChunk {
        let off = idx * VCHUNK;
        let data = img[off..off + VCHUNK].to_vec();
        FlashVChunk { status: 0, offset: off as u32, len: VCHUNK as u16, crc32: crc32_ieee(&data), data, weak }
    }

    fn crcs(img: &[u8]) -> Vec<u32> {
        img.chunks(VSECTOR).map(crc32_ieee).collect()
    }

    #[test]
    fn chunks_in_any_order_make_the_exact_image() {
        let img = image(VSECTOR * 4);
        let mut a = Assembly::new(img.len());
        let mut order: Vec<usize> = (0..a.total()).collect();
        order.reverse();
        order.swap(3, 17);
        for i in order {
            assert_eq!(a.accept(&chunk(&img, i, vec![])), Ok(true));
        }
        assert_eq!(a.accept(&chunk(&img, 5, vec![])), Ok(false), "a repeat changes nothing");
        assert_eq!(a.uniform, 8, "the erased sector's chunks");
        let (out, weak) = a.finish(&crcs(&img)).unwrap();
        assert_eq!(out, img);
        assert!(weak.is_empty());
    }

    #[test]
    fn a_damaged_or_misplaced_chunk_is_refused_and_asked_for_again() {
        let img = image(VSECTOR * 2);
        let mut a = Assembly::new(img.len());
        let mut bad = chunk(&img, 3, vec![]);
        bad.data[7] ^= 1;
        assert_eq!(a.accept(&bad), Ok(false), "CRC mismatch");
        let mut odd = chunk(&img, 3, vec![]);
        odd.offset += 1;
        assert_eq!(a.accept(&odd), Ok(false), "not on a chunk boundary");
        let mut far = chunk(&img, 3, vec![]);
        far.offset = (VSECTOR * 9) as u32;
        assert_eq!(a.accept(&far), Ok(false), "past the end");
        for i in [0, 1, 2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
            a.accept(&chunk(&img, i, vec![])).unwrap();
        }
        assert_eq!(a.missing_runs(0, a.total(), VREQ), vec![(3, 2)]);
        assert!(a.finish(&crcs(&img)).is_err(), "incomplete");
    }

    #[test]
    fn missing_runs_are_split_into_requests_the_pedal_takes() {
        let a = Assembly::new(VCHUNK * 40);
        assert_eq!(a.missing_runs(0, 40, 16), vec![(0, 16), (16, 16), (32, 8)]);
        assert_eq!(a.missing_runs(30, 99, 8), vec![(30, 8), (38, 2)]);
    }

    #[test]
    fn a_pedal_read_error_stops_the_backup() {
        let mut a = Assembly::new(VSECTOR);
        let c = FlashVChunk { status: 1, offset: 512, len: 512, crc32: 0, data: vec![], weak: vec![] };
        assert!(a.accept(&c).unwrap_err().contains("0x00000200"));
        let c = FlashVChunk { status: 3, ..c };
        assert!(a.accept(&c).unwrap_err().contains("too inconsistently"));
    }

    /// froggy666uk's pedal: bit 3 of 0x2748C8 reads 1 now and then. The pedal votes it to 0 and
    /// reports it; the sector then differs from the check pass (which read a 1 there), and that's
    /// allowed because it was reported. Reported bits come out sorted, once.
    #[test]
    fn reported_bits_are_kept_and_their_sector_may_differ_from_the_check_pass() {
        let mut img = image(VSECTOR * 2);
        let mut check = img.clone();
        img[VSECTOR + 0x8C8] &= !0x08;
        check[VSECTOR + 0x8C8] |= 0x08;
        let mut a = Assembly::new(img.len());
        for i in 0..a.total() {
            let weak = if i == (VSECTOR + 0x8C8) / VCHUNK { vec![(0x8C8, 3, 5)] } else { vec![] };
            a.accept(&chunk(&img, i, weak)).unwrap();
        }
        let (out, weak) = a.finish(&crcs(&check)).unwrap();
        assert_eq!(out, img);
        assert_eq!(weak, vec![WeakBit { offset: (VSECTOR + 0x8C8) as u32, bit: Some(3), ones: 5 }]);
        assert_eq!(weak[0].saved(), 0);
        assert_eq!(weak[0].describe(), "0x000018C8 bit 3: saved 0 (5 of 17 reads gave 1)");
    }

    #[test]
    fn a_whole_sector_report_comes_once_however_many_chunks_carry_it() {
        let img = image(VSECTOR * 2);
        let mut check = crcs(&img);
        check[1] ^= 0xDEAD;
        let mut a = Assembly::new(img.len());
        for i in 0..a.total() {
            let weak = if i >= 8 { vec![(0, 0xFF, 0)] } else { vec![] };
            a.accept(&chunk(&img, i, weak)).unwrap();
        }
        let (_, weak) = a.finish(&check).unwrap();
        assert_eq!(weak, vec![WeakBit { offset: VSECTOR as u32, bit: None, ones: 0 }]);
        assert!(weak[0].describe().starts_with("sector 0x00001000"));
    }

    /// The end-to-end check: a sector the pedal didn't report must match its check pass, or
    /// nothing is saved (a transfer or put-together fault, not the flash).
    #[test]
    fn an_unreported_sector_that_differs_from_the_check_pass_saves_nothing() {
        let img = image(VSECTOR * 2);
        let mut check = crcs(&img);
        check[0] ^= 1;
        let mut a = Assembly::new(img.len());
        for i in 0..a.total() {
            a.accept(&chunk(&img, i, vec![])).unwrap();
        }
        assert!(a.finish(&check).unwrap_err().contains("Sector 0x00000000"));
        let mut a = Assembly::new(img.len());
        for i in 0..a.total() {
            a.accept(&chunk(&img, i, vec![])).unwrap();
        }
        assert!(a.finish(&check[..1]).is_err(), "a check pass of the wrong size");
    }

    #[test]
    fn the_wire_format_parses_data_uniform_and_weak_chunks() {
        let data: Vec<u8> = (0..512u32).map(|i| i as u8).collect();
        let crc = crc32_ieee(&data);
        let mut raw = vec![0x00, 0x02, 0, 0, 0x00, 0x02];
        raw.extend(crc.to_le_bytes());
        raw.extend([0, 0, 1, 0xC8, 0x08, 3, 5]);
        raw.extend(&data);
        let c = FlashVChunk::parse(0, &raw).unwrap();
        assert_eq!((c.offset, c.len, c.crc32), (512, 512, crc));
        assert_eq!(c.weak, vec![(0x8C8, 3, 5)]);
        assert_eq!(c.data, data);

        let ff = vec![0xFF; 512];
        let mut raw = vec![0, 0, 0, 0, 0x00, 0x02];
        raw.extend(crc32_ieee(&ff).to_le_bytes());
        raw.extend([1, 0xFF, 0]);
        let c = FlashVChunk::parse(0, &raw).unwrap();
        assert_eq!(c.data, ff, "one byte on the wire, 512 in the image");

        assert!(FlashVChunk::parse(0, &raw[..12]).is_none(), "too short");
        let mut short = vec![0, 0, 0, 0, 0x00, 0x02, 0, 0, 0, 0, 0, 0, 0];
        short.extend([1, 2, 3]);
        assert!(FlashVChunk::parse(0, &short).is_none(), "data cut off");
        assert_eq!(FlashVChunk::parse(3, &raw).unwrap().status, 3);
    }

    /// A pedal at the other end of a test MIDI port: answers the verified backup's commands from
    /// `flash` the way FW v1.3.70 does (uniform chunks as one byte, weak bits with their chunk),
    /// and can lose or damage replies on the way.
    mod sim {
        use super::super::*;
        use crate::tonex::pack_7bit_into;
        use openrig_midi::{Backend, InputConnection, InputSink, OutputPort};
        use std::collections::{BTreeMap, BTreeSet};
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        pub struct Pedal {
            pub flash: Vec<u8>,
            /// What the check pass read, when it differs from `flash`.
            pub check: Option<Vec<u8>>,
            /// Chunk index -> weak bits reported with it.
            pub weak: BTreeMap<usize, Vec<(u16, u8, u8)>>,
            /// Chunks lost on their first trip.
            pub lose: BTreeSet<usize>,
            /// Chunks damaged on their first trip.
            pub damage: BTreeSet<usize>,
            pub old_firmware: bool,
            /// Check-table parts lost on their first trip.
            pub lose_part: BTreeSet<usize>,
            /// A check-table part that never arrives.
            pub always_lose_part: Option<usize>,
            /// Check-table parts corrupted to drop the last CRC on their first trip.
            pub shorten_part: BTreeSet<usize>,
            /// Check-table parts corrupted to append an extra CRC (oversized/merged) on their first trip.
            pub merge_part: BTreeSet<usize>,
            /// Chunk reported as status=3 (unstable sector).
            pub unstable: Option<usize>,
            pub served: usize,
            pub sink: Option<InputSink>,
        }

        impl Pedal {
            fn reply(&mut self, m: Vec<u8>) {
                if let Some(s) = self.sink.as_mut() {
                    s(&m);
                }
            }
            fn private(&mut self, cmd: u8, head: &[u8], raw: &[u8]) {
                let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, cmd];
                m.extend_from_slice(head);
                pack_7bit_into(raw, &mut m);
                m.push(0xF7);
                self.reply(m);
            }
            fn handle(&mut self, b: &[u8]) {
                if b.len() < 6 || b[..4] != [0xF0, 0x7D, 0x4E, 0x32] {
                    return;
                }
                match (b[4], &b[5..b.len() - 1]) {
                    (0x2E, _) if self.old_firmware => self.reply(vec![0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x2E, 0x01, 0xF7]),
                    (0x2E, []) => {
                        for pct in [0u8, 50, 100] {
                            self.reply(vec![0xF0, 0x7D, 0x4E, 0x32, 0x4A, 3, 2, pct, 0xF7]);
                        }
                        self.reply(vec![0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0, 2, 0x04, 0, 0xF7]);
                    }
                    (0x2E, [1, first, count]) => {
                        let src = self.check.clone().unwrap_or_else(|| self.flash.clone());
                        let crcs: Vec<u32> = src.chunks(VSECTOR).map(crc32_ieee).collect();
                        let parts = crcs.len().div_ceil(128);
                        let to = (*first as usize + *count as usize).min(parts);
                        for i in *first as usize..to {
                            if self.lose_part.remove(&i) || self.always_lose_part == Some(i) {
                                continue;
                            }
                            let mut raw: Vec<u8> = crcs[i * 128..((i + 1) * 128).min(crcs.len())].iter().flat_map(|c| c.to_le_bytes()).collect();
                            if self.shorten_part.remove(&i) && raw.len() >= 4 {
                                raw.truncate(raw.len() - 4);
                            } else if self.merge_part.remove(&i) {
                                raw.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
                            }
                            self.private(0x2E, &[0x10, i as u8, parts as u8], &raw);
                        }
                    }
                    (0x2F, [o0, o1, o2, o3, o4, cnt]) => {
                        let off = (*o0 as usize) | (*o1 as usize) << 7 | (*o2 as usize) << 14 | (*o3 as usize) << 21 | (*o4 as usize) << 28;
                        for k in 0..*cnt as usize {
                            let idx = off / VCHUNK + k;
                            let at = idx * VCHUNK;
                            if at >= self.flash.len() {
                                break;
                            }
                            self.served += 1;
                            let d = self.flash[at..at + VCHUNK].to_vec();
                            let weak = self.weak.get(&idx).cloned().unwrap_or_default();
                            let uniform = d.iter().all(|&x| x == d[0]);
                            let mut raw = (at as u32).to_le_bytes().to_vec();
                            raw.extend((VCHUNK as u16).to_le_bytes());
                            raw.extend(crc32_ieee(&d).to_le_bytes());
                            raw.extend([u8::from(uniform), d[0], weak.len() as u8]);
                            for (i, bit, ones) in &weak {
                                raw.extend(i.to_le_bytes());
                                raw.extend([*bit, *ones]);
                            }
                            if !uniform {
                                raw.extend(&d);
                            }
                            if self.lose.remove(&idx) {
                                continue;
                            }
                            if self.damage.remove(&idx) && !uniform {
                                let n = raw.len();
                                raw[n - 1] ^= 0x10;
                            }
                            let status = if self.unstable == Some(idx) { 3 } else { 0 };
                            self.private(0x2F, &[status], &raw);
                        }
                    }
                    _ => {}
                }
            }
        }

        pub type Shared = Arc<Mutex<Pedal>>;
        struct Out(Shared);
        impl OutputPort for Out {
            fn send(&mut self, bytes: &[u8]) -> bool {
                self.0.lock().unwrap().handle(bytes);
                true
            }
        }
        struct Ports(Shared);
        impl Backend for Ports {
            fn inputs(&mut self) -> Vec<(String, String)> {
                vec![("in".into(), crate::tonex::Board::ToneXOne.usb_name().into())]
            }
            fn outputs(&mut self) -> Vec<(String, String)> {
                vec![("out".into(), crate::tonex::Board::ToneXOne.usb_name().into())]
            }
            fn open_input(&mut self, _: &str, sink: InputSink) -> Result<InputConnection, String> {
                self.0.lock().unwrap().sink = Some(sink);
                Ok(Box::new(()))
            }
            fn open_output(&mut self, _: &str) -> Result<Box<dyn OutputPort>, String> {
                Ok(Box::new(Out(Arc::clone(&self.0))))
            }
        }

        pub fn connect(p: Pedal) -> (TonexMidi, Shared) {
            let shared = Arc::new(Mutex::new(p));
            let dev = TonexMidi::connect_via(&mut Ports(Arc::clone(&shared)), Arc::new(|| {}), "test").unwrap();
            (dev, shared)
        }

        pub fn info(size: usize) -> TonexFlashInfo {
            TonexFlashInfo {
                ok: true,
                rom_version: 0,
                flash_size: size as u32,
                page_size: 256,
                jedec_mfg: 0xEF,
                jedec_type: 0x40,
                jedec_cap: 0x18,
                openrig_installed: false,
            }
        }
    }

    #[test]
    fn backup_diag_appends_optional_probe_details() {
        let info = sim::info(4096);
        let base = "Diag: JEDEC=EF4018 size=4096 fw=unknown mode=2 tried=0x07 probe_fail=0x03";
        assert_eq!(backup_diag(&info, None, 2, 7, 3, None), base);
        let d = FlashProbeDiag { sr: [0x81, 2, 0xFF], diff_off: 0xABCD, w1: 0x80030201, w2: 0xFE060504 };
        assert_eq!(
            backup_diag(&info, None, 2, 7, 3, Some(d)),
            format!("{base} sr=81/02/FF diff=0x0000ABCD(80030201^=FE060504)")
        );
    }

    fn run(p: sim::Pedal) -> (Result<Option<VerifiedRead>, String>, sim::Shared) {
        let size = p.flash.len();
        let (mut dev, shared) = sim::connect(p);
        let r = read_verified(&mut dev, &sim::info(size), Some(FW_VERIFIED), &AtomicBool::new(false), &mut |_| {});
        (r, shared)
    }

    const SIM_SIZE: usize = VSECTOR * 64; // 256 KB, 512 chunks

    #[test]
    fn the_check_table_comes_a_window_at_a_time_and_lost_parts_are_asked_again() {
        // 1200 sectors = 10 parts: two windows, the last part short. Part 0 lost (the count comes
        // from the others) and part 9 lost (the last window's own retry).
        let img = image(VSECTOR * 1200);
        let want: Vec<u32> = img.chunks(VSECTOR).map(crc32_ieee).collect();
        let (mut dev, shared) = sim::connect(sim::Pedal { flash: img, lose_part: [0, 9].into(), ..Default::default() });
        let got = read_check_crcs(&mut dev, 1200, &AtomicBool::new(false)).unwrap();
        assert_eq!(got, want);
        assert!(shared.lock().unwrap().lose_part.is_empty(), "both lost parts were asked again");
    }

    #[test]
    fn a_check_table_part_lost_three_times_fails_without_a_guess() {
        let img = image(VSECTOR * 300);
        let (mut dev, shared) = sim::connect(sim::Pedal { flash: img, ..Default::default() });
        shared.lock().unwrap().always_lose_part = Some(1);
        let err = read_check_crcs(&mut dev, 300, &AtomicBool::new(false)).unwrap_err();
        assert!(err.contains("didn't arrive whole"), "{err}");
    }

    #[test]
    fn shortened_or_oversized_check_table_parts_are_retried() {
        let img = image(VSECTOR * 400);
        let want: Vec<u32> = img.chunks(VSECTOR).map(crc32_ieee).collect();
        let (mut dev, shared) = sim::connect(sim::Pedal {
            flash: img,
            shorten_part: [0].into(),
            merge_part: [2].into(),
            ..Default::default()
        });
        let got = read_check_crcs(&mut dev, 400, &AtomicBool::new(false)).unwrap();
        assert_eq!(got, want);
        let st = shared.lock().unwrap();
        assert!(st.shorten_part.is_empty(), "shortened part was retried");
        assert!(st.merge_part.is_empty(), "oversized/merged part was retried");
    }

    #[test]
    fn the_whole_loop_reads_a_healthy_pedal_exactly_and_asks_once_per_chunk() {
        let img = image(SIM_SIZE);
        let (r, shared) = run(sim::Pedal { flash: img.clone(), ..Default::default() });
        let r = r.unwrap().expect("verified path");
        assert_eq!(r.data, img);
        assert!(r.weak.is_empty());
        assert_eq!((r.resent, r.uniform, r.mode), (0, 8, 2));
        assert_eq!(shared.lock().unwrap().served, SIM_SIZE / VCHUNK);
    }

    #[test]
    fn lost_and_damaged_chunks_are_asked_for_again() {
        let img = image(SIM_SIZE);
        let last = SIM_SIZE / VCHUNK - 1;
        let pedal = sim::Pedal {
            flash: img.clone(),
            lose: [5, 77, 300, last].into(), // `last`: nothing after it, so only the stall timer finds it
            damage: [9, 200].into(),
            ..Default::default()
        };
        let (r, _) = run(pedal);
        let r = r.unwrap().unwrap();
        assert_eq!(r.data, img);
        assert_eq!(r.resent, 6);
    }

    #[test]
    fn weak_bits_come_through_and_their_sector_may_differ_from_the_check_pass() {
        let mut img = image(SIM_SIZE);
        let at = VSECTOR * 40 + 0x8C8;
        img[at] &= !0x08;
        let mut check = img.clone();
        check[at] |= 0x08;
        let pedal = sim::Pedal {
            flash: img.clone(),
            check: Some(check),
            weak: [(at / VCHUNK, vec![(0x8C8, 3, 5)])].into(),
            ..Default::default()
        };
        let (r, _) = run(pedal);
        let r = r.unwrap().unwrap();
        assert_eq!(r.data, img);
        assert_eq!(r.weak, vec![WeakBit { offset: at as u32, bit: Some(3), ones: 5 }]);
    }

    #[test]
    fn a_sector_the_pedal_did_not_report_must_match_its_check_pass() {
        let img = image(SIM_SIZE);
        let mut check = img.clone();
        check[VSECTOR * 7 + 3] ^= 0x40;
        let (r, _) = run(sim::Pedal { flash: img, check: Some(check), ..Default::default() });
        assert!(r.err().unwrap().contains("Sector 0x00007000"));
    }

    #[test]
    fn an_older_firmware_hands_over_to_the_sha256_way() {
        let (r, shared) = run(sim::Pedal { flash: image(SIM_SIZE), old_firmware: true, ..Default::default() });
        assert!(r.unwrap().is_none());
        assert_eq!(shared.lock().unwrap().served, 0);
        let size = SIM_SIZE;
        let (mut dev, _) = sim::connect(sim::Pedal { flash: image(size), ..Default::default() });
        let r = read_verified(&mut dev, &sim::info(size), Some((1, 3, 69)), &AtomicBool::new(false), &mut |_| {});
        assert!(r.unwrap().is_none(), "known older firmware: not even asked");
    }

    #[test]
    fn an_unstable_chunk_error_includes_jedec_and_mode_diagnostics() {
        let (r, _) = run(sim::Pedal {
            flash: image(SIM_SIZE),
            unstable: Some(4),
            ..Default::default()
        });
        let err = match r {
            Err(e) => e,
            Ok(_) => panic!("expected unstable chunk error"),
        };
        assert!(err.contains("too inconsistently"), "{err}");
        assert!(err.contains("Diag: JEDEC=EF4018"), "{err}");
        assert!(err.contains("fw=v1.3.70"), "{err}");
        assert!(err.contains("mode=2 tried=0x04 probe_fail=0x00"), "{err}");
    }
}
