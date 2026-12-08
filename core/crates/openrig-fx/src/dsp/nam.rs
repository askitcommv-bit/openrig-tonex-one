//! `nam` family: the NAM slot block (firmware `run_nam_block`, `fw/dsp.c`).
//!
//! The pedal runs one fixed NAM A2-Lite model; here the slot runs any `.nam` file through
//! [`openrig_nam::NamModel`] and applies the firmware's block knobs exactly as `run_nam_block`
//! does:
//!
//! - `p[0]` input gain ([`input_gain_curve`]: x0.25 .. x1 .. x4) on the mono collapse
//!   `0.5 * (l + r)`;
//! - `p[1]` output gain (`p * 2/127`), `p[2]` mix (dry `1 - p/127`, wet `p/127`);
//! - `p[3]` align delay on the wet path ([`align_target_samples`]: 0..5 ms fine align in 1/16 ms
//!   steps, then 5.74..40 ms doubling), reached through the firmware's per-sample slew.
//!
//! With no model loaded the block passes the signal through untouched, as the firmware does when
//! `nam_ok == 0`.
//!
//! Models trained at other rates than 48 kHz run behind a pair of [`openrig_nam::resample`]
//! resamplers; the dry path is then delayed by the same amount so Mix blends in phase, and
//! [`Nam::latency`] reports it. 48 kHz models add no latency and match the firmware formulas to
//! the bit.
//!
//! Loading: [`NamSlot::prepare`] builds and prewarms a model off the audio thread; [`Nam::swap`]
//! crossfades to it over 10 ms on the audio thread without allocating, and the old slot comes
//! back through [`Nam::take_retired`] once the fade is done, to be dropped off the audio thread.

use std::path::{Path, PathBuf};

use openrig_nam::resample::{Resampler, RoundTripPlan};
use openrig_nam::{Metadata, NamError, NamModel};

use crate::block::{BlockCtx, FxBlock};
use crate::math::{Buf, BLOCK};

/// The engine rate, which a NAM model must run at to need no resampling.
const ENGINE_RATE: u32 = 48_000;
/// Firmware `NAM_ALIGN_BUF_LEN`: 2048 samples, enough for the 40 ms (1920-sample) maximum.
const ALIGN_LEN: usize = 2048;
const ALIGN_MASK: u32 = ALIGN_LEN as u32 - 1;
/// Dry history for latency compensation (any resampled model's latency is far below this).
const DRY_LEN: usize = 4096;
const DRY_MASK: usize = DRY_LEN - 1;
/// Capture swap crossfade: 10 ms.
pub const SWAP_FADE_SAMPLES: usize = 480;
/// Slots (fading out, queued, or finished and waiting for [`Nam::take_retired`]) the block can
/// hold besides the active one.
const RETIRED_CAP: usize = 3;

/// Firmware `input_gain_curve`: 0..1 -> x0.25 (-12 dB) at 0, x1.0 at 0.5, x4.0 (+12 dB) at 1.
#[inline]
pub fn input_gain_curve(norm: f32) -> f32 {
    if norm <= 0.5 {
        0.25 + norm * 1.5
    } else {
        let t = (norm - 0.5) * 2.0;
        1.0 + t * t * 3.0
    }
}

/// The align delay the firmware slews to for `p[3]`, in samples at 48 kHz: 0 for 0, then
/// 3 samples (1/16 ms) per step up to 240 (5 ms) at 80, then 240 + (cc - 80) * 1680/47 up to
/// 1920 (40 ms) at 127.
#[inline]
pub fn align_target_samples(cc: u8) -> f32 {
    let cc = cc & 0x7F;
    if cc == 0 {
        0.0
    } else if cc <= 80 {
        cc as f32 * 3.0
    } else {
        240.0 + ((cc - 80) as f32 * (1680.0 / 47.0))
    }
}

/// What was loaded into a slot.
#[derive(Clone, Debug)]
pub struct NamInfo {
    /// The file's metadata name, else the file name, else "NAM capture".
    pub name: String,
    pub path: Option<PathBuf>,
    pub architecture: String,
    /// `.nam` format version.
    pub version: String,
    /// The rate the model runs at (Hz); 48 kHz when the file does not say.
    pub sample_rate: f64,
    /// Size control breakpoints (empty for single-size models) and the size picked at load.
    pub slimmable_breakpoints: Vec<f64>,
    pub slimmable_size: f64,
    /// Latency the slot adds at 48 kHz (0 for 48 kHz models).
    pub latency: usize,
    /// Loudness, calibration levels, gear and author, as the file states them. The block does
    /// not normalise loudness itself: like the ToneX app's auto-level, set the Level knob.
    pub metadata: Metadata,
}

/// The pair of resamplers around a model that does not run at 48 kHz.
struct RatePath {
    down: Resampler<1>,
    up: Resampler<1>,
    mid_in: Vec<f32>,
    mid_out: Vec<f32>,
    /// Leading zero samples still to emit (the planned output lag).
    lag_left: usize,
    lag: usize,
}

impl RatePath {
    fn run(&mut self, model: &mut NamModel, input: &Buf, out: &mut Buf) {
        self.down.push(input.as_chunks::<1>().0);
        let n = self.down.pull(self.mid_in.as_chunks_mut::<1>().0);
        model.process(&self.mid_in[..n], &mut self.mid_out[..n]);
        self.up.push(self.mid_out[..n].as_chunks::<1>().0);
        let mut w = 0;
        while self.lag_left > 0 && w < BLOCK {
            out[w] = 0.0;
            self.lag_left -= 1;
            w += 1;
        }
        w += self.up.pull(out[w..].as_chunks_mut::<1>().0);
        // The plan makes this unreachable; never leave stale samples if it were not.
        out[w..].fill(0.0);
    }

    fn reset(&mut self) {
        self.down.reset();
        self.up.reset();
        self.lag_left = self.lag;
    }
}

/// A loaded, prewarmed model, ready to be swapped into a [`Nam`] block.
pub struct NamSlot {
    model: NamModel,
    rate: Option<RatePath>,
    info: NamInfo,
}

/// What [`NamSlot::prepare`] returns and [`Nam::swap`] takes: boxed, so moving it on the audio
/// thread is a pointer copy.
pub type Prepared = Box<NamSlot>;

impl std::fmt::Debug for NamSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamSlot").field("info", &self.info).finish_non_exhaustive()
    }
}

impl NamSlot {
    /// Loads a `.nam` file, picks the model size (`0.0..=1.0`, 1 = full; ignored by single-size
    /// models), sizes and prewarms everything. Call off the audio thread: it allocates and costs
    /// as much CPU as the model's prewarm.
    pub fn prepare(path: impl AsRef<Path>, size: f64) -> Result<Prepared, NamError> {
        let path = path.as_ref();
        let model = NamModel::load(path)?;
        Ok(Self::from_model(model, Some(path), size))
    }

    /// Like [`NamSlot::prepare`] from the bytes of a `.nam` file.
    pub fn from_bytes(bytes: &[u8], size: f64) -> Result<Prepared, NamError> {
        Ok(Self::from_model(NamModel::from_bytes(bytes)?, None, size))
    }

    /// Wraps an already loaded model (`path` only names it).
    pub fn from_model(mut model: NamModel, path: Option<&Path>, size: f64) -> Prepared {
        let size = if size.is_finite() { size.clamp(0.0, 1.0) } else { 1.0 };
        let model_rate = model.sample_rate().round().clamp(1.0, u32::MAX as f64) as u32;
        let rate = if model_rate == ENGINE_RATE {
            model.set_max_block_size(BLOCK);
            None
        } else {
            let plan = RoundTripPlan::new(ENGINE_RATE, model_rate, 1, BLOCK);
            let mid = plan.down_output_for(BLOCK);
            model.set_max_block_size(mid);
            Some(RatePath {
                down: plan.down::<1>(BLOCK + 8),
                up: plan.up::<1>(plan.up_buffer_for(BLOCK)),
                mid_in: vec![0.0; mid],
                mid_out: vec![0.0; mid],
                lag_left: plan.lag_block,
                lag: plan.lag_block,
            })
        };
        if model.is_slimmable() {
            model.set_slimmable_size(size);
        }
        let latency = rate.as_ref().map_or(0, |_| {
            RoundTripPlan::new(ENGINE_RATE, model_rate, 1, BLOCK).latency_block()
        });
        let meta = model.metadata().clone();
        let name = meta
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| path.and_then(|p| p.file_stem()).and_then(|s| s.to_str()).map(str::to_owned))
            .unwrap_or_else(|| "NAM capture".to_owned());
        let info = NamInfo {
            name,
            path: path.map(Path::to_path_buf),
            architecture: model.architecture().to_owned(),
            version: model.version().to_string(),
            sample_rate: model.sample_rate(),
            slimmable_breakpoints: model.slimmable_breakpoints(),
            slimmable_size: size,
            latency,
            metadata: meta,
        };
        Box::new(NamSlot { model, rate, info })
    }

    pub fn info(&self) -> &NamInfo {
        &self.info
    }

    /// Samples of delay the slot adds at 48 kHz.
    pub fn latency(&self) -> usize {
        self.info.latency
    }

    pub fn model(&self) -> &NamModel {
        &self.model
    }

    /// One 48 kHz block through the model (and its resamplers).
    fn run(&mut self, input: &Buf, out: &mut Buf) {
        match &mut self.rate {
            None => self.model.process(input, out),
            Some(rp) => rp.run(&mut self.model, input, out),
        }
    }

    /// Clears the resamplers. The model keeps its state: resetting it means a prewarm, too much
    /// CPU for the audio thread (the firmware does not reset its NAM either).
    fn reset_rate(&mut self) {
        if let Some(rp) = &mut self.rate {
            rp.reset();
        }
    }
}

/// The NAM slot block (see the module docs). One instance = one NAM block in a chain.
pub struct Nam {
    cur: Option<Prepared>,
    /// Fading out while `fading`.
    from: Option<Prepared>,
    /// A swap requested during a fade (`Some(None)` = unload), started when the fade ends.
    pending: Option<Option<Prepared>>,
    retired: [Option<Prepared>; RETIRED_CAP],
    fading: bool,
    fade_pos: usize,
    fade: Vec<f32>,
    /// Firmware `g_nam_dly[unit]`, `g_nam_dly_wr`, `g_nam_dly_slew`.
    align: Vec<f32>,
    align_wr: u32,
    align_slew: f32,
    dry_l: Vec<f32>,
    dry_r: Vec<f32>,
    dry_wr: usize,
    nam_in: Buf,
    wet: Buf,
    wet_b: Buf,
    w: Buf,
}

impl Default for Nam {
    fn default() -> Self {
        Self::new()
    }
}

impl Nam {
    pub fn new() -> Self {
        let fade = (0..SWAP_FADE_SAMPLES)
            .map(|t| {
                let x = (t + 1) as f64 / SWAP_FADE_SAMPLES as f64;
                (0.5 - 0.5 * (std::f64::consts::PI * x).cos()) as f32
            })
            .collect();
        Nam {
            cur: None,
            from: None,
            pending: None,
            retired: [None, None, None],
            fading: false,
            fade_pos: 0,
            fade,
            align: vec![0.0; ALIGN_LEN],
            align_wr: 0,
            align_slew: 0.0,
            dry_l: vec![0.0; DRY_LEN],
            dry_r: vec![0.0; DRY_LEN],
            dry_wr: 0,
            nam_in: [0.0; BLOCK],
            wet: [0.0; BLOCK],
            wet_b: [0.0; BLOCK],
            w: [0.0; BLOCK],
        }
    }

    /// Firmware `nam_align_reset_all` (preset commit): clears the align delay line and its write
    /// position (the slew is kept, as in the firmware), the dry history and the resamplers, and
    /// ends a running swap fade at once. Models keep their state. Allocation-free.
    pub fn reset(&mut self) {
        self.align.fill(0.0);
        self.align_wr = 0;
        self.dry_l.fill(0.0);
        self.dry_r.fill(0.0);
        self.dry_wr = 0;
        self.finish_fade();
        if let Some(s) = &mut self.cur {
            s.reset_rate();
        }
    }

    /// Whether a model is active (the target of a running fade counts).
    pub fn is_loaded(&self) -> bool {
        self.cur.is_some()
    }

    /// The active slot's info.
    pub fn info(&self) -> Option<&NamInfo> {
        self.cur.as_deref().map(NamSlot::info)
    }

    /// Samples of delay the block adds at 48 kHz now: the active model's (0 with none, or with a
    /// 48 kHz model). Changes when a swap starts.
    pub fn latency(&self) -> usize {
        self.cur.as_ref().map_or(0, |s| s.latency())
    }

    /// Whether a swap crossfade is running.
    pub fn is_swapping(&self) -> bool {
        self.fading
    }

    fn outside(&self) -> usize {
        self.from.is_some() as usize
            + self.pending.is_some() as usize
            + self.retired.iter().filter(|s| s.is_some()).count()
    }

    fn retire(&mut self, slot: Prepared) {
        if let Some(free) = self.retired.iter_mut().find(|s| s.is_none()) {
            *free = Some(slot);
        }
        // Unreachable: `outside() <= RETIRED_CAP` is kept by every method.
    }

    /// Crossfades (10 ms) from the current model, or the dry pass-through, to `next` (`None`
    /// unloads). Allocation-free; call on the audio thread between blocks.
    ///
    /// If a fade is running, `next` is queued and starts when it ends; a slot queued earlier and
    /// never heard is returned for the caller to drop. `next` itself comes back unused only when
    /// the block already holds [`RETIRED_CAP`] slots nobody collected with [`Nam::take_retired`].
    /// Whatever is returned must be dropped off the audio thread.
    #[must_use = "a returned slot must be dropped off the audio thread"]
    pub fn swap(&mut self, next: Option<Prepared>) -> Option<Prepared> {
        if let Some(queued) = self.pending.as_mut() {
            return std::mem::replace(queued, next);
        }
        if self.fading {
            if self.outside() >= RETIRED_CAP {
                return next;
            }
            self.pending = Some(next);
            return None;
        }
        if self.cur.is_none() && next.is_none() {
            return None;
        }
        if self.cur.is_some() && self.outside() >= RETIRED_CAP {
            return next;
        }
        self.from = self.cur.take();
        self.cur = next;
        self.fading = true;
        self.fade_pos = 0;
        None
    }

    /// Replaces the model at once, with no fade (for a preset commit while the output is muted).
    /// Returns the previous model; a fading-out or queued slot moves to [`Nam::take_retired`].
    #[must_use = "the returned slot must be dropped off the audio thread"]
    pub fn swap_now(&mut self, next: Option<Prepared>) -> Option<Prepared> {
        self.finish_fade();
        if let Some(Some(q)) = self.pending.take() {
            self.retire(q);
        }
        std::mem::replace(&mut self.cur, next)
    }

    /// A slot that finished fading out (or was superseded), for the caller to drop off the audio
    /// thread. Call after `process` until it returns `None`.
    pub fn take_retired(&mut self) -> Option<Prepared> {
        self.retired.iter_mut().find_map(Option::take)
    }

    fn finish_fade(&mut self) {
        self.fading = false;
        self.fade_pos = 0;
        if let Some(old) = self.from.take() {
            self.retire(old);
        }
    }

    /// Firmware `run_nam_block` for one 48-sample block, in place.
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let base = self.dry_wr;
        for i in 0..BLOCK {
            let k = (base + i) & DRY_MASK;
            self.dry_l[k] = l[i];
            self.dry_r[k] = r[i];
        }
        self.dry_wr = (base + BLOCK) & DRY_MASK;

        if !self.fading {
            if let Some(next) = self.pending.take() {
                self.from = self.cur.take();
                self.cur = next;
                self.fading = self.from.is_some() || self.cur.is_some();
                self.fade_pos = 0;
            }
        }
        if !self.fading && self.cur.is_none() {
            return; // nam_ok == 0: the block is skipped
        }

        let in_g = input_gain_curve(b.p[0] as f32 * (1.0 / 127.0));
        let out_g = b.p[1] as f32 * (2.0 / 127.0);
        let mix = b.p[2] as f32 * (1.0 / 127.0);
        let dry_m = 1.0 - mix;
        let dly_cc = b.p[3] & 0x7F;
        for i in 0..BLOCK {
            self.nam_in[i] = 0.5 * (l[i] + r[i]) * in_g;
        }

        if !self.fading {
            let lat = match &mut self.cur {
                Some(slot) => {
                    slot.run(&self.nam_in, &mut self.wet);
                    slot.latency().min(DRY_LEN - BLOCK)
                }
                None => return,
            };
            self.align_wet(dly_cc, out_g, mix);
            if lat == 0 {
                for i in 0..BLOCK {
                    l[i] = l[i] * dry_m + self.w[i];
                    r[i] = r[i] * dry_m + self.w[i];
                }
            } else {
                for i in 0..BLOCK {
                    let k = (base + i + DRY_LEN - lat) & DRY_MASK;
                    l[i] = self.dry_l[k] * dry_m + self.w[i];
                    r[i] = self.dry_r[k] * dry_m + self.w[i];
                }
            }
            return;
        }

        // Swap crossfade: both sides run; each one's dry is delayed by its own latency.
        let mut g_to = [0.0f32; BLOCK];
        for (i, g) in g_to.iter_mut().enumerate() {
            *g = self.fade[(self.fade_pos + i).min(SWAP_FADE_SAMPLES - 1)];
        }
        let mut wet = [0.0f32; BLOCK];
        let (mut dl, mut dr) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        let (mut pl, mut pr) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        for side in 0..2 {
            let slot = if side == 0 { self.from.as_deref_mut() } else { self.cur.as_deref_mut() };
            let gain = |i: usize| if side == 0 { 1.0 - g_to[i] } else { g_to[i] };
            match slot {
                Some(s) => {
                    s.run(&self.nam_in, &mut self.wet_b);
                    let lat = s.latency().min(DRY_LEN - BLOCK);
                    for i in 0..BLOCK {
                        let g = gain(i);
                        let k = (base + i + DRY_LEN - lat) & DRY_MASK;
                        wet[i] += g * self.wet_b[i];
                        dl[i] += g * self.dry_l[k];
                        dr[i] += g * self.dry_r[k];
                    }
                }
                None => {
                    for i in 0..BLOCK {
                        let g = gain(i);
                        pl[i] += g * l[i];
                        pr[i] += g * r[i];
                    }
                }
            }
        }
        self.wet = wet;
        self.align_wet(dly_cc, out_g, mix);
        for i in 0..BLOCK {
            l[i] = pl[i] + dl[i] * dry_m + self.w[i];
            r[i] = pr[i] + dr[i] * dry_m + self.w[i];
        }
        self.fade_pos += BLOCK;
        if self.fade_pos >= SWAP_FADE_SAMPLES {
            self.finish_fade();
        }
    }

    /// The firmware's align delay + output gain + mix on `self.wet`, into `self.w` (the wet
    /// term added to each channel).
    fn align_wet(&mut self, dly_cc: u8, out_g: f32, mix: f32) {
        let target_d = align_target_samples(dly_cc);
        if dly_cc > 0 || self.align_slew > 0.05 {
            let mut wr = self.align_wr;
            let mut cur_d = self.align_slew;
            for i in 0..BLOCK {
                let raw = self.wet[i];
                self.align[(wr & ALIGN_MASK) as usize] = raw;
                cur_d += 0.02 * (target_d - cur_d);
                let di = cur_d as u32;
                let frac = cur_d - di as f32;
                let s0 = self.align[(wr.wrapping_sub(di) & ALIGN_MASK) as usize];
                let s1 = self.align[(wr.wrapping_sub(di).wrapping_sub(1) & ALIGN_MASK) as usize];
                self.w[i] = (s0 + frac * (s1 - s0)) * out_g * mix;
                wr = wr.wrapping_add(1);
            }
            self.align_wr = wr;
            self.align_slew = cur_d;
        } else {
            // Keep the ring primed so turning Align up from 0 has no gap.
            let mut wr = self.align_wr;
            for i in 0..BLOCK {
                self.align[(wr & ALIGN_MASK) as usize] = self.wet[i];
                wr = wr.wrapping_add(1);
            }
            self.align_wr = wr;
            self.align_slew = 0.0;
            for i in 0..BLOCK {
                self.w[i] = self.wet[i] * out_g * mix;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resample::tests::heap_ops;
    use std::time::Instant;

    fn identity(rate: f64, gain: f32) -> Prepared {
        let json = format!(
            r#"{{"version":"0.5.4","architecture":"Linear","config":{{"receptive_field":1,"bias":false}},"weights":[{gain}],"sample_rate":{rate}}}"#
        );
        NamSlot::from_bytes(json.as_bytes(), 1.0).unwrap()
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../openrig-nam/tests/data").join(name)
    }

    fn noise(seed: u32, n: usize) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((s >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.8
            })
            .collect()
    }

    /// Direct transcription of firmware `run_nam_block` (identity model) for comparison.
    struct RefBlock {
        dbuf: Vec<f32>,
        wr: u32,
        slew: f32,
    }

    impl RefBlock {
        fn new() -> Self {
            RefBlock { dbuf: vec![0.0; 2048], wr: 0, slew: 0.0 }
        }

        fn run(&mut self, l: &mut [f32; 48], r: &mut [f32; 48], p: [u8; 4]) {
            let in_g = {
                let norm = p[0] as f32 * (1.0f32 / 127.0f32);
                if norm <= 0.5f32 {
                    0.25f32 + norm * 1.5f32
                } else {
                    let t = (norm - 0.5f32) * 2.0f32;
                    1.0f32 + t * t * 3.0f32
                }
            };
            let out_g = p[1] as f32 * (2.0f32 / 127.0f32);
            let mix = p[2] as f32 * (1.0f32 / 127.0f32);
            let dry_m = 1.0f32 - mix;
            let dly_cc = p[3] & 0x7F;
            let mut out = [0.0f32; 48];
            for i in 0..48 {
                out[i] = 0.5f32 * (l[i] + r[i]) * in_g; // identity model
            }
            let mut target_d = 0.0f32;
            if dly_cc > 0 {
                if dly_cc <= 80 {
                    target_d = dly_cc as f32 * 3.0f32;
                } else {
                    target_d = 240.0f32 + ((dly_cc - 80) as f32 * (1680.0f32 / 47.0f32));
                }
            }
            if dly_cc > 0 || self.slew > 0.05f32 {
                let mut wr = self.wr;
                let mut cur_d = self.slew;
                for i in 0..48 {
                    self.dbuf[(wr & 2047) as usize] = out[i];
                    cur_d += 0.02f32 * (target_d - cur_d);
                    let di = cur_d as u32;
                    let frac = cur_d - di as f32;
                    let s0 = self.dbuf[(wr.wrapping_sub(di) & 2047) as usize];
                    let s1 = self.dbuf[(wr.wrapping_sub(di).wrapping_sub(1) & 2047) as usize];
                    let w = (s0 + frac * (s1 - s0)) * out_g * mix;
                    l[i] = l[i] * dry_m + w;
                    r[i] = r[i] * dry_m + w;
                    wr = wr.wrapping_add(1);
                }
                self.wr = wr;
                self.slew = cur_d;
            } else {
                let mut wr = self.wr;
                for &o in &out {
                    self.dbuf[(wr & 2047) as usize] = o;
                    wr = wr.wrapping_add(1);
                }
                self.wr = wr;
                self.slew = 0.0;
                for i in 0..48 {
                    let w = out[i] * out_g * mix;
                    l[i] = l[i] * dry_m + w;
                    r[i] = r[i] * dry_m + w;
                }
            }
        }
    }

    fn blocks(sig: &[f32]) -> impl Iterator<Item = [f32; 48]> + '_ {
        sig.as_chunks::<48>().0.iter().copied()
    }

    #[test]
    fn knob_curves_match_hand_computed_values() {
        assert_eq!(input_gain_curve(0.0), 0.25);
        assert_eq!(input_gain_curve(0.5), 1.0);
        assert_eq!(input_gain_curve(1.0), 4.0);
        assert_eq!(input_gain_curve(0.25), 0.625);
        assert_eq!(input_gain_curve(0.75), 1.75);
        // p = 64: norm = 64/127 = 0.503937; t = 0.0078740; 1 + 3 t^2 = 1.000186.
        assert!((input_gain_curve(64.0 * (1.0 / 127.0)) - 1.000_186).abs() < 1e-6);
        assert_eq!(align_target_samples(0), 0.0);
        assert_eq!(align_target_samples(1), 3.0); // 0.0625 ms
        assert_eq!(align_target_samples(80), 240.0); // 5.00 ms
        // 81: 240 + 1680/47 = 275.7447 (5.74 ms); 127: 240 + 1680 = 1920 (40 ms).
        assert!((align_target_samples(81) - 275.744_7).abs() < 1e-3);
        assert!((align_target_samples(127) - 1920.0).abs() < 1e-3);
        assert_eq!(align_target_samples(128 + 80), 240.0); // 7-bit, as the firmware masks
        // Output and mix: p1 = 127 -> x2, p2 = 127 -> all wet.
        assert!((127.0f32 * (2.0 / 127.0) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn identity_model_matches_firmware_formulas_bit_for_bit() {
        let mut nam = Nam::new();
        assert!(nam.swap_now(Some(identity(48_000.0, 1.0))).is_none());
        let mut fw = RefBlock::new();
        let (ln, rn) = (noise(1, 48 * 1200), noise(2, 48 * 1200));
        let knobs: [[u8; 4]; 12] = [
            [64, 64, 127, 0],
            [0, 127, 64, 0],
            [127, 32, 100, 1],
            [90, 64, 127, 40],
            [90, 64, 127, 80],
            [30, 100, 50, 81],
            [64, 64, 127, 127],
            [64, 64, 127, 0], // slew decays back through the > 0.05 branch
            [64, 0, 127, 0],
            [127, 127, 0, 20],
            [10, 64, 127, 100],
            [64, 64, 127, 0],
        ];
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        for (k, (bl, br)) in blocks(&ln).zip(blocks(&rn)).enumerate() {
            let p = knobs[(k / 100) % knobs.len()];
            let (mut l1, mut r1, mut l2, mut r2) = (bl, br, bl, br);
            nam.process(&mut l1, &mut r1, &FxBlock::new(0, p), &ctx);
            fw.run(&mut l2, &mut r2, p);
            for i in 0..48 {
                assert_eq!(l1[i].to_bits(), l2[i].to_bits(), "block {k} sample {i} knobs {p:?} (L)");
                assert_eq!(r1[i].to_bits(), r2[i].to_bits(), "block {k} sample {i} knobs {p:?} (R)");
            }
        }
    }

    #[test]
    fn align_delay_lands_where_the_formula_says() {
        for (cc, want) in [(80u8, 240usize), (127, 1920), (1, 3), (40, 120)] {
            let mut nam = Nam::new();
            let _ = nam.swap_now(Some(identity(48_000.0, 1.0)));
            let dry = [0.0f32; 48];
            let ctx = BlockCtx::new(&dry);
            // p0 = 64 rounds to x1.000186; p1 = 127 -> x2 (approx); p2 = 127 all wet.
            let b = FxBlock::new(0, [64, 127, 127, cc]);
            let mut z = ([0.0f32; 48], [0.0f32; 48]);
            for _ in 0..400 {
                nam.process(&mut z.0, &mut z.1, &b, &ctx); // settle the slew
            }
            let mut out = Vec::new();
            for k in 0..50 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                if k == 0 {
                    l[0] = 1.0;
                    r[0] = 1.0;
                }
                nam.process(&mut l, &mut r, &b, &ctx);
                out.extend_from_slice(&l);
            }
            let peak = out.iter().enumerate().fold((0, 0.0f32), |a, (i, &v)| if v.abs() > a.1 { (i, v.abs()) } else { a });
            assert_eq!(peak.0, want, "cc {cc}");
            let gain = input_gain_curve(64.0 * (1.0 / 127.0)) * (127.0 * (2.0 / 127.0));
            // The float slew stalls a few thousandths of a sample short at long delays (the step
            // drops below half an ulp of cur_d), as on the pedal: up to ~0.3% goes to the
            // neighbouring sample.
            assert!((peak.1 - gain).abs() < 0.005 * gain, "cc {cc}: {} vs {gain}", peak.1);
        }
    }

    #[test]
    fn no_model_passes_through_untouched() {
        let mut nam = Nam::new();
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let (ln, rn) = (noise(3, 4800), noise(4, 4800));
        for (bl, br) in blocks(&ln).zip(blocks(&rn)) {
            let (mut l, mut r) = (bl, br);
            nam.process(&mut l, &mut r, &FxBlock::new(0, [127, 127, 64, 100]), &ctx);
            assert_eq!((l, r), (bl, br));
        }
        assert_eq!(nam.latency(), 0);
    }

    #[test]
    fn resampled_model_keeps_mix_in_phase() {
        for rate in [44_100.0, 96_000.0, 32_000.0] {
            let mut nam = Nam::new();
            let _ = nam.swap_now(Some(identity(rate, 1.0)));
            let lat = nam.latency();
            assert!(lat > 0);
            let dry = [0.0f32; 48];
            let ctx = BlockCtx::new(&dry);
            let p = [64u8, 64, 64, 0];
            let in_g = input_gain_curve(64.0 * (1.0 / 127.0));
            let (out_g, mix) = (64.0f32 * (2.0 / 127.0), 64.0f32 * (1.0 / 127.0));
            let n = 48 * 1000;
            let tone = |i: usize, f: f64| (0.4 * (2.0 * std::f64::consts::PI * f * i as f64 / 48_000.0).sin()) as f32;
            let (li, ri): (Vec<f32>, Vec<f32>) = (0..n).map(|i| (tone(i, 440.0), tone(i, 1250.0))).unzip();
            let (mut lo, mut ro) = (li.clone(), ri.clone());
            for k in 0..n / 48 {
                let (l, r) = (&mut lo[k * 48..k * 48 + 48], &mut ro[k * 48..k * 48 + 48]);
                nam.process(l.try_into().unwrap(), r.try_into().unwrap(), &FxBlock::new(0, p), &ctx);
            }
            let mut worst = 0.0f32;
            for i in 4000..n {
                let j = i - lat;
                let w = 0.5 * (li[j] + ri[j]) * in_g * out_g * mix;
                worst = worst.max((lo[i] - (li[j] * (1.0 - mix) + w)).abs());
                worst = worst.max((ro[i] - (ri[j] * (1.0 - mix) + w)).abs());
            }
            eprintln!("{rate} Hz model: latency {lat} samples, worst error vs delayed ideal {:.1} dB", 20.0 * worst.log10());
            assert!(worst < 2e-4, "{rate}: {worst}");
        }
    }

    #[test]
    fn swap_crossfades_and_returns_the_old_model_afterwards() {
        let mut nam = Nam::new();
        let _ = nam.swap_now(Some(identity(48_000.0, 1.0)));
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let b = FxBlock::new(0, [64, 64, 127, 0]); // all wet
        let k = input_gain_curve(64.0 * (1.0 / 127.0)) * (64.0 * (2.0 / 127.0));
        let ones = ([0.5f32; 48], [0.5f32; 48]);
        let run = |nam: &mut Nam| {
            let (mut l, mut r) = ones;
            nam.process(&mut l, &mut r, &b, &ctx);
            l
        };
        assert!((run(&mut nam)[47] - 0.5 * k).abs() < 1e-6);
        assert!(nam.swap(Some(identity(48_000.0, -1.0))).is_none());
        assert!(nam.is_swapping());
        // Queue a third model mid-fade, then replace it: the replaced one comes straight back.
        let mut prev = 0.5 * k;
        for blk in 0..SWAP_FADE_SAMPLES / 48 {
            if blk == 3 {
                assert!(nam.swap(Some(identity(48_000.0, 0.25))).is_none());
                let back = nam.swap(Some(identity(48_000.0, 0.5))).expect("displaced queued slot");
                assert_eq!(back.info().name, "NAM capture");
            }
            let l = run(&mut nam);
            for &v in &l {
                assert!(v <= prev + 1e-6, "fade not monotonic");
                prev = v;
            }
            if blk + 1 < SWAP_FADE_SAMPLES / 48 {
                assert!(nam.is_swapping());
            }
        }
        assert!((prev + 0.5 * k).abs() < 1e-6, "fade ends on the new model: {prev}");
        // The queued 0.5 model now fades in from the -1 model.
        for _ in 0..SWAP_FADE_SAMPLES / 48 {
            run(&mut nam);
        }
        assert!((run(&mut nam)[47] - 0.25 * k).abs() < 1e-6);
        let mut n_retired = 0;
        while nam.take_retired().is_some() {
            n_retired += 1;
        }
        assert_eq!(n_retired, 2, "the +1 and -1 models come back after their fades");
        // Unload fades back to the dry signal.
        assert!(nam.swap(None).is_none());
        for _ in 0..SWAP_FADE_SAMPLES / 48 {
            run(&mut nam);
        }
        assert_eq!(run(&mut nam), ones.0);
        assert!(nam.take_retired().is_some());
        assert!(!nam.is_loaded());
    }

    #[test]
    fn real_models_match_direct_inference() {
        for name in ["wavenet_a1_standard.nam", "A2.nam"] {
            let mut nam = Nam::new();
            let _ = nam.swap_now(Some(NamSlot::prepare(fixture(name), 1.0).unwrap()));
            let mut direct = NamModel::load(fixture(name)).unwrap();
            let dry = [0.0f32; 48];
            let ctx = BlockCtx::new(&dry);
            let p = [64u8, 127, 127, 0];
            let in_g = input_gain_curve(64.0 * (1.0 / 127.0));
            let out_g = 127.0f32 * (2.0 / 127.0);
            let x = noise(9, 48 * 200);
            let mono: Vec<f32> = x.iter().map(|&v| 0.5 * (v + v) * in_g).collect();
            let mut y = vec![0.0f32; mono.len()];
            direct.process(&mono, &mut y);
            for (k, blk) in blocks(&x).enumerate() {
                let (mut l, mut r) = (blk, blk);
                nam.process(&mut l, &mut r, &FxBlock::new(0, p), &ctx);
                let mix = 127.0f32 * (1.0 / 127.0);
                for i in 0..48 {
                    let w = y[k * 48 + i] * out_g * mix;
                    let want = blk[i] * (1.0 - mix) + w;
                    assert_eq!(l[i].to_bits(), want.to_bits(), "{name} block {k} sample {i}");
                    assert_eq!(r[i], l[i]);
                }
            }
            assert_eq!(nam.latency(), 0);
        }
    }

    #[test]
    fn audio_path_does_not_allocate() {
        let mut nam = Nam::new();
        let a = identity(44_100.0, 1.0);
        let b2 = NamSlot::prepare(fixture("wavenet_a1_standard.nam"), 1.0).unwrap();
        let c = identity(48_000.0, -1.0);
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut retired = Vec::with_capacity(256);
        let mut slots = [Some(a), Some(b2), Some(c)];
        let ops = heap_ops(|| {
            let (mut l, mut r) = ([0.1f32; 48], [-0.2f32; 48]);
            for k in 0..200 {
                if k % 7 == 0 {
                    let next = slots[(k / 7) % 3].take();
                    if let Some(back) = nam.swap(next) {
                        slots[(k / 7) % 3] = Some(back);
                    }
                }
                let p = [64, 64, (k % 128) as u8, (k % 128) as u8];
                nam.process(&mut l, &mut r, &FxBlock::new(0, p), &ctx);
                while let Some(s) = nam.take_retired() {
                    if retired.len() < retired.capacity() {
                        retired.push(s);
                    }
                }
            }
            nam.reset();
        });
        assert_eq!(ops, 0, "{ops} heap operations on the audio path");
    }

    /// CPU per 48-sample block, release: `cargo test -p openrig-fx --release --lib nam_cpu -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn nam_cpu() {
        crate::math::enable_ftz();
        let a1 = std::fs::read(fixture("wavenet_a1_standard.nam")).unwrap();
        let mut a1_441: serde_json::Value = serde_json::from_slice(&a1).unwrap();
        a1_441["sample_rate"] = serde_json::json!(44100);
        let cases: Vec<(&str, Prepared)> = vec![
            ("A1 standard (48 kHz)", NamSlot::prepare(fixture("wavenet_a1_standard.nam"), 1.0).unwrap()),
            ("A1 standard as 44.1 kHz (resampled)", NamSlot::from_model(NamModel::from_json(&a1_441).unwrap(), None, 1.0)),
            ("A2 full (8-channel)", NamSlot::prepare(fixture("A2.nam"), 1.0).unwrap()),
            ("A2 light (3-channel)", NamSlot::prepare(fixture("A2.nam"), 0.0).unwrap()),
        ];
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let sig = noise(5, 48);
        let b = FxBlock::new(0, [64, 64, 127, 0]);
        for (name, slot) in cases {
            let mut nam = Nam::new();
            let _ = nam.swap_now(Some(slot));
            let mut times = Vec::with_capacity(20_000);
            for k in 0..22_000 {
                let mut l: [f32; 48] = sig.as_slice().try_into().unwrap();
                let mut r = l;
                let t = Instant::now();
                nam.process(&mut l, &mut r, &b, &ctx);
                let dt = t.elapsed().as_secs_f64() * 1e6;
                if k >= 2000 {
                    times.push(dt);
                }
                std::hint::black_box(&l);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            let p50 = times[times.len() / 2];
            let p99 = times[times.len() * 99 / 100];
            eprintln!(
                "{name:<40} mean {mean:6.1} us  median {p50:6.1} us  p99 {p99:6.1} us  = {:4.1}% of the 1 ms block",
                mean / 10.0
            );
        }
    }
}
