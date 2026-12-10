//! Delay family (firmware `fx_process_delay_trails`, fw v1.3.46 SDRAM path): a true stereo delay
//! with its own 2000 ms half-float ring per instance.
//!
//! Sub-models (`FxBlock::sub`):
//! 0 Tape Stereo, 1 Ping-Pong, 2 Crisp Digital, 3 Analog BBD, 4 Modulated, 5 Slapback,
//! 6 4-Tap Modulated (the original taps at 25/50/75/100 % of Time, or the preset's own per-tap
//! settings, [`MtapUnit`]), 7 Reverse (fw v1.3.53: each chunk of Time played backwards by two
//! read heads half a chunk apart, raised-cosine windows summing to one; the line holds twice the
//! Time).
//! Knobs: p0 Time (20..2000 ms on a 0.2 t + 0.8 t² curve, Reverse 20..1000 ms; Slapback 35..150 ms linear),
//! p1 Feedback (0..85 %, Slapback 0..35 %), p2 Mix (0..85 %), p3 Tone / Mod Depth.
//!
//! Memory follows the firmware's SDRAM bookkeeping exactly: the ring length is the current time
//! plus a margin, samples past a "dirty" mark are known to be silent, growing clears only what may
//! hold old echoes, and [`Delay::background_step`] tidies memory the delay gave up, so a delay that
//! starts later clears little or nothing inside an audio block.

use crate::block::{BlockCtx, FxBlock, ToneCfg};
use crate::math::{f_abs, fast_exp2, fast_tanh, fxs_ld, fxs_st, lfo_sin_approx, one_pole_alpha, Buf, Fxs};

/// Ring samples beyond the delay time: modulation swing + interpolation (`DLY_MARGIN`).
pub const DLY_MARGIN: u32 = 128;
/// Each instance's ring: 2000 ms at 48 kHz + the 128-sample margin (`DELAY_SDRAM_SAMPLES`).
pub const DELAY_SDRAM_SAMPLES: u32 = 96_128;
const RING: usize = DELAY_SDRAM_SAMPLES as usize;
const ZERO: Fxs = Fxs::ZERO;

/// The delay time a block's knobs stand for, in ms (firmware `dly_time_ms`, SDRAM curve). This is
/// the one place Time is derived from the knobs; [`Delay::set_time_override_ms`] replaces it.
pub fn time_ms(b: &FxBlock) -> f32 {
    if b.sub & 7 == 5 {
        return 35.0 + (b.p[0] as f32 * (115.0 / 127.0)); // Slapback: 35..150 ms
    }
    let t = b.p[0] as f32 * (1.0 / 127.0);
    // Reverse needs twice its Time in the line, so its knob spans 20..1000 ms
    20.0 + (if b.sub & 7 == REVERSE { 980.0 } else { 1980.0 }) * (0.20 * t + 0.80 * t * t)
}

/// Sub-model 7: Reverse.
pub const REVERSE: u8 = 7;

/// Ring samples a delay of `ms` needs (firmware `fx_delay_need`).
pub fn need_for_ms(ms: f32) -> u32 {
    (ms * 48.0) as u32 + DLY_MARGIN
}

/// Ring samples Reverse needs for `ms`: a whole chunk to play backwards, so twice the time.
pub fn reverse_need_for_ms(ms: f32) -> u32 {
    ((ms * 48.0) as u32) * 2 + DLY_MARGIN
}

/// Taps of the 4-Tap Modulated delay (`MTAP_TAPS`).
pub const MTAP_TAPS: usize = 4;
/// [`MtapUnit::flags`]: tap times in ms (Free) instead of shares of Time (Sync).
pub const MTAP_FLAG_FREE: u8 = 0x01;
/// Sync: `time / 8192` is the share of Time (0 .. 2.0; 8192 = 100 %).
pub const MTAP_SYNC_ONE: u32 = 8192;
/// Free: `time * 2000 / 16383` ms.
pub const MTAP_FREE_MS_MAX: f32 = 2000.0;
/// Tap gain at level 127 (the original taps sit at 0.58 / 0.60).
pub const MTAP_LEVEL_MAX: f32 = 0.6;

// The original fixed taps: shares of Time and per-side gains.
const MTAP_LEGACY_RAT: [f32; MTAP_TAPS] = [0.25, 0.50, 0.75, 1.00];
const MTAP_LEGACY_L: [f32; MTAP_TAPS] = [0.42, 0.16, 0.46, 0.14];
const MTAP_LEGACY_R: [f32; MTAP_TAPS] = [0.16, 0.42, 0.14, 0.46];

/// One tap of a 4-Tap delay's own settings (firmware `mtap_tap_t`, 7-bit clean on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MtapTap {
    /// 14-bit time (wire: `time_hi << 7 | time_lo`). Sync: share of Time, 8192 = 100 %;
    /// Free: `time * 2000 / 16383` ms.
    pub time: u16,
    /// 0..127: share of the block's Feedback this tap sends back (127 = all).
    pub fb_cc: u8,
    /// 0 = left, 64 = centre, 127 = right.
    pub pan_cc: u8,
    /// 0..127 → gain 0 .. [`MTAP_LEVEL_MAX`].
    pub lvl_cc: u8,
}

impl MtapTap {
    /// From the wire's two 7-bit time bytes.
    pub fn from_wire(time_hi: u8, time_lo: u8, fb_cc: u8, pan_cc: u8, lvl_cc: u8) -> Self {
        let time = (((time_hi & 0x7F) as u16) << 7) | (time_lo & 0x7F) as u16;
        Self { time, fb_cc, pan_cc, lvl_cc }
    }

    /// The wire's (`time_hi`, `time_lo`).
    pub fn time_wire(&self) -> (u8, u8) {
        (((self.time >> 7) & 0x7F) as u8, (self.time & 0x7F) as u8)
    }
}

/// A 4-Tap Modulated delay's own per-tap settings (firmware `mtap_unit_t` without its block id).
/// Per preset and per delay block, passed to [`Delay::process`] like [`ToneCfg`]; `None` plays
/// the original fixed taps (presets made before keep their sound exactly).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MtapUnit {
    /// [`MTAP_FLAG_FREE`]
    pub flags: u8,
    pub taps: [MtapTap; MTAP_TAPS],
}

impl MtapUnit {
    /// The original taps as editable settings (firmware `mtap_unit_default`): Sync 25/50/75/100 %,
    /// full feedback share, pans and levels rounded to the nearest 7-bit step. Close to, not
    /// bit-identical with, `None` (the pans and levels are quantised).
    pub fn legacy() -> Self {
        let mut u = Self::default();
        for (t, tap) in u.taps.iter_mut().enumerate() {
            let v = (MTAP_LEGACY_RAT[t] * MTAP_SYNC_ONE as f32) as u32;
            let g = MTAP_LEGACY_L[t] + MTAP_LEGACY_R[t];
            let pan = MTAP_LEGACY_R[t] / g;
            *tap = MtapTap::from_wire(
                ((v >> 7) & 0x7F) as u8,
                (v & 0x7F) as u8,
                127,
                (pan * 127.0 + 0.5) as u8,
                (g / MTAP_LEVEL_MAX * 127.0 + 0.5) as u8,
            );
        }
        u
    }

    pub fn free(&self) -> bool {
        self.flags & MTAP_FLAG_FREE != 0
    }

    /// Switches Sync <-> Free, keeping every tap where it is now in time (`time_ms` = the
    /// block's Time as it plays).
    pub fn set_free(&mut self, free: bool, time_ms: f32) {
        if free == self.free() {
            return;
        }
        let ms: [f32; MTAP_TAPS] = std::array::from_fn(|i| self.tap_ms(i, time_ms));
        self.flags = if free { self.flags | MTAP_FLAG_FREE } else { self.flags & !MTAP_FLAG_FREE };
        for (i, m) in ms.into_iter().enumerate() {
            self.set_tap_ms(i, m, time_ms);
        }
    }

    /// Tap `i`'s delay in ms, given the block's Time.
    pub fn tap_ms(&self, i: usize, time_ms: f32) -> f32 {
        let v = self.taps[i].time.min(0x3FFF) as f32;
        if self.free() {
            v * MTAP_FREE_MS_MAX / 16383.0
        } else {
            v / MTAP_SYNC_ONE as f32 * time_ms
        }
    }

    /// Tap `i`'s time as a share of the block's Time (Free taps are converted).
    pub fn tap_share(&self, i: usize, time_ms: f32) -> f32 {
        if self.free() {
            self.tap_ms(i, time_ms) / time_ms.max(1.0)
        } else {
            self.taps[i].time.min(0x3FFF) as f32 / MTAP_SYNC_ONE as f32
        }
    }

    /// Sets tap `i`'s delay in ms (stored as a share of Time in Sync).
    pub fn set_tap_ms(&mut self, i: usize, ms: f32, time_ms: f32) {
        let v = if self.free() { ms / MTAP_FREE_MS_MAX * 16383.0 } else { ms / time_ms.max(1.0) * MTAP_SYNC_ONE as f32 };
        self.taps[i].time = v.round().clamp(0.0, 16383.0) as u16;
    }

    /// Sets tap `i`'s time as a share of the block's Time (0 .. 2.0).
    pub fn set_tap_share(&mut self, i: usize, share: f32, time_ms: f32) {
        if self.free() {
            self.set_tap_ms(i, share * time_ms, time_ms);
        } else {
            self.taps[i].time = (share * MTAP_SYNC_ONE as f32).round().clamp(0.0, 16383.0) as u16;
        }
    }

    /// Firmware `dsp_set_mtap` input rule: flags limited to Free, 14-bit times, 7-bit values.
    pub fn sanitized(&self) -> Self {
        let mut u = *self;
        u.flags &= MTAP_FLAG_FREE;
        for t in &mut u.taps {
            t.time &= 0x3FFF;
            t.fb_cc &= 0x7F;
            t.pan_cc &= 0x7F;
            t.lvl_cc &= 0x7F;
        }
        u
    }
}

/// What a 4-Tap delay works out from its [`MtapUnit`] (firmware `mtap_rt_t`), recomputed only
/// when the settings change.
#[derive(Clone, Copy, Debug, Default)]
struct MtapRt {
    custom: bool,
    free: bool,
    uniform_fb: bool,
    /// Sync: share of Time; Free: samples.
    t: [f32; MTAP_TAPS],
    gl: [f32; MTAP_TAPS],
    gr: [f32; MTAP_TAPS],
    fl: [f32; MTAP_TAPS],
    /// Feedback ceiling that keeps the loop gain at or under 0.97.
    fb_max: f32,
    src: MtapUnit,
}

impl MtapRt {
    /// `fx_set_mtap` (SDRAM path: custom taps always allowed).
    fn set(&mut self, u: Option<&MtapUnit>) {
        let Some(u) = u else {
            self.custom = false;
            return;
        };
        if self.custom && self.src == *u {
            return;
        }
        self.compute(u);
    }

    /// `mtap_compute`
    fn compute(&mut self, u: &MtapUnit) {
        self.src = *u;
        self.free = u.flags & MTAP_FLAG_FREE != 0;
        let (mut sl, mut sr) = (0.0f32, 0.0f32);
        self.uniform_fb = true;
        for t in 0..MTAP_TAPS {
            let tp = &u.taps[t];
            let v = (tp.time & 0x3FFF) as f32;
            self.t[t] = if self.free { v * (MTAP_FREE_MS_MAX * 48.0 / 16383.0) } else { v * (1.0 / MTAP_SYNC_ONE as f32) };
            let g = (tp.lvl_cc & 0x7F) as f32 * (MTAP_LEVEL_MAX / 127.0);
            let pan = (tp.pan_cc & 0x7F) as f32 * (1.0 / 127.0);
            self.gl[t] = g * (1.0 - pan);
            self.gr[t] = g * pan;
            self.fl[t] = (tp.fb_cc & 0x7F) as f32 * (1.0 / 127.0);
            if tp.fb_cc & 0x7F != u.taps[0].fb_cc & 0x7F {
                self.uniform_fb = false;
            }
            sl += self.gl[t] * self.fl[t];
            sr += self.gr[t] * self.fl[t];
        }
        let smax = if sl > sr { sl } else { sr };
        self.fb_max = if smax > 1e-6 { 0.97 / smax } else { 1.0 };
        self.custom = true;
    }

    /// `mtap_longest`: the longest tap in samples (without modulation) at a Time of `ms`.
    fn longest(&self, ms: f32) -> f32 {
        let mut longest = 0.0f32;
        for &t in &self.t {
            let d = if self.free { t } else { t * ms * 48.0 };
            if d > longest {
                longest = d;
            }
        }
        longest
    }
}

/// Wet Low Cut one-pole coefficient: cc 0 = Off (0.0), 1..127 = 20..1000 Hz (`fx_set_tone_cfg`).
/// Shared by Delay and Reverb.
pub fn wet_lo_cut_coef(cc: u8) -> f32 {
    if cc == 0 {
        0.0
    } else {
        one_pole_alpha(20.0 * fast_exp2(cc as f32 * (5.643_856 / 127.0)))
    }
}

/// Wet High Cut one-pole coefficient: cc 127 = Off (1.0), 0..126 = 800..16000 Hz.
pub fn wet_hi_cut_coef(cc: u8) -> f32 {
    if cc >= 127 {
        1.0
    } else {
        one_pole_alpha(800.0 * fast_exp2(cc as f32 * (4.321_928 / 126.0)))
    }
}

/// In-range index into a ring (the firmware's indices are always below the ring length; the
/// clamp only keeps the audio path panic-free).
#[inline(always)]
fn at(i: u32) -> usize {
    (i as usize).min(RING - 1)
}

/// One delay instance: the firmware's `dly_inst_t` plus its own SDRAM ring.
pub struct Delay {
    buf_l: Vec<Fxs>,
    buf_r: Vec<Fxs>,
    len: u32,
    wr: u32,
    mod_ph: u32,
    lp_l: f32,
    lp_r: f32,
    hp_l: f32,
    hp_r: f32,
    hc_l: f32,
    hc_r: f32,
    /// 4-Tap feedback path when taps send different shares (LP, Low Cut, High Cut, L/R).
    /// Like the firmware, only a full reset zeroes these (a clear or a restart keeps them).
    flp_l: f32,
    flp_r: f32,
    fhp_l: f32,
    fhp_r: f32,
    fhc_l: f32,
    fhc_r: f32,
    mix_slew: f32,
    fb_slew: f32,
    drain_blocks: u32,
    trails_age: u32,
    /// Ring samples `[0, dirty)` may hold old echoes; the rest is silent.
    dirty: u32,
    clear_req: bool,
    /// `[0, len)` is known silent and nothing was written since (lets a clear skip the memset).
    silent: bool,
    /// Cached wet cut coefficients and the cc values they were made from.
    cut_cc: (u8, u8),
    lo_c: f32,
    hi_c: f32,
    mtap: MtapRt,
    /// Exact delay time replacing [`time_ms`] (tempo sync outside parity).
    time_override_ms: Option<f32>,
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

impl Delay {
    /// Allocates the 2 x 96 128-sample half-float ring (384 KB), silent.
    pub fn new() -> Self {
        Self { buf_l: vec![ZERO; RING], buf_r: vec![ZERO; RING], ..Self::state0() }
    }

    /// What `fx_reset_state` does for this instance: clears what may hold echoes, zeroes the state.
    pub fn reset(&mut self) {
        let d = (self.dirty as usize).min(RING);
        self.buf_l[..d].fill(ZERO);
        self.buf_r[..d].fill(ZERO);
        let buf_l = std::mem::take(&mut self.buf_l);
        let buf_r = std::mem::take(&mut self.buf_r);
        // the 4-Tap runtime and a time override are settings, kept like the firmware's g_mtap
        let (mtap, time_override_ms) = (self.mtap, self.time_override_ms);
        *self = Self { buf_l, buf_r, mtap, time_override_ms, ..Self::state0() };
    }

    /// The zeroed state (`memset(g_dly, 0)`) without a ring.
    fn state0() -> Self {
        Self {
            buf_l: Vec::new(),
            buf_r: Vec::new(),
            len: 0,
            wr: 0,
            mod_ph: 0,
            lp_l: 0.0,
            lp_r: 0.0,
            hp_l: 0.0,
            hp_r: 0.0,
            hc_l: 0.0,
            hc_r: 0.0,
            flp_l: 0.0,
            flp_r: 0.0,
            fhp_l: 0.0,
            fhp_r: 0.0,
            fhc_l: 0.0,
            fhc_r: 0.0,
            mix_slew: 0.0,
            fb_slew: 0.0,
            drain_blocks: 0,
            trails_age: 0,
            dirty: 0,
            clear_req: false,
            silent: true,
            cut_cc: (0, 127),
            lo_c: 0.0,
            hi_c: 1.0,
            mtap: MtapRt::default(),
            time_override_ms: None,
        }
    }

    /// 1 while echoes are still ringing (firmware `fx_delay_has_tail`).
    pub fn has_tail(&self) -> bool {
        self.drain_blocks > 0
    }

    /// Wipe the ring and state on the next `process` (enable rising edge; `fx_delay_request_clear`).
    pub fn request_clear(&mut self) {
        self.clear_req = true;
    }

    /// The block is off and silent this step (the firmware's need 0): gives up its ring, so the
    /// next start begins clean. Call instead of `process` when the engine doesn't run it.
    pub fn idle(&mut self) {
        self.resize(0);
    }

    /// Clears up to `max_samples` of ring memory the delay no longer uses (firmware
    /// `fx_background_step`). Returns true if it cleared some. Call between blocks.
    pub fn background_step(&mut self, max_samples: u32) -> bool {
        if self.dirty <= self.len {
            return false;
        }
        let lo = if self.dirty - self.len > max_samples { self.dirty - max_samples } else { self.len };
        let (a, b) = ((lo as usize).min(RING), (self.dirty as usize).min(RING));
        self.buf_l[a..b].fill(ZERO);
        self.buf_r[a..b].fill(ZERO);
        self.dirty = lo;
        true
    }

    /// Current ring length in samples (0 = not playing).
    pub fn ring_len(&self) -> u32 {
        self.len
    }

    /// Ring samples that may hold old echoes (the rest is silent).
    pub fn dirty_len(&self) -> u32 {
        self.dirty
    }

    /// Clears ring samples `[from, to)` (`dly_clear`).
    fn clear(&mut self, from: u32, to: u32) {
        if to <= from {
            return;
        }
        let (a, b) = ((from as usize).min(RING), (to as usize).min(RING));
        self.buf_l[a..b].fill(ZERO);
        self.buf_r[a..b].fill(ZERO);
    }

    /// Sets the ring length (`fx_set_delay_needs` → `dly_resize`, SDRAM path).
    fn resize(&mut self, len: u32) {
        let len = len.min(DELAY_SDRAM_SAMPLES);
        if len == self.len {
            return;
        }
        if len > self.len {
            if self.len == 0 {
                self.wr = 0;
                self.mod_ph = 0;
                self.lp_l = 0.0;
                self.lp_r = 0.0;
                self.hp_l = 0.0;
                self.hp_r = 0.0;
                self.hc_l = 0.0;
                self.hc_r = 0.0;
                self.drain_blocks = 0;
                self.trails_age = 0;
                self.silent = true; // [0, len) is cleared below or was never dirty
            }
            let to = if len < self.dirty { len } else { self.dirty };
            self.clear(self.len, to);
            if len > self.dirty {
                self.dirty = len;
            }
        } else if len > 0 && self.wr >= len {
            self.wr %= len;
        }
        self.len = len;
    }

    /// `dly_clear_inst`
    fn clear_inst(&mut self) {
        if self.len > 0 && !self.silent {
            self.clear(0, self.len);
        }
        self.silent = true;
        self.wr = 0;
        self.mod_ph = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.hp_l = 0.0;
        self.hp_r = 0.0;
        self.hc_l = 0.0;
        self.hc_r = 0.0;
        self.mix_slew = 0.0;
        self.fb_slew = 0.0;
        self.drain_blocks = 0;
        self.trails_age = 0;
        self.clear_req = false;
    }

    fn update_cuts(&mut self, tone: &ToneCfg) {
        let t = tone.sanitized();
        let cc = (t.dly_lo_cc, t.dly_hi_cc);
        if cc != self.cut_cc {
            self.cut_cc = cc;
            self.lo_c = wet_lo_cut_coef(cc.0);
            self.hi_c = wet_hi_cut_coef(cc.1);
        }
    }

    /// Replaces [`time_ms`] of the knobs with an exact delay time in ms (`None` = the knobs).
    /// Outside firmware parity: for tempo sync without the 128-step knob rounding.
    pub fn set_time_override_ms(&mut self, ms: Option<f32>) {
        self.time_override_ms = ms;
    }

    /// Ring samples this delay needs for `b` with its current 4-Tap settings (`fx_delay_need`).
    fn need(&self, b: &FxBlock, ms: f32) -> u32 {
        if b.sub & 7 == 6 && self.mtap.custom {
            return self.mtap.longest(ms) as u32 + DLY_MARGIN;
        }
        if b.sub & 7 == REVERSE {
            return reverse_need_for_ms(ms);
        }
        need_for_ms(ms)
    }

    /// One 48-sample block (`fx_set_mtap` + `fx_set_delay_needs` + `fx_process_delay_trails`).
    /// `taps`: the preset's per-tap settings for this delay block (used by the 4-Tap sub-model;
    /// `None` = the original taps). `ctx.input_en == false` lets the tail ring out.
    pub fn process(
        &mut self,
        l: &mut Buf,
        r: &mut Buf,
        b: &FxBlock,
        tone: &ToneCfg,
        taps: Option<&MtapUnit>,
        ctx: &BlockCtx,
    ) {
        self.update_cuts(tone);
        self.mtap.set(taps);
        let ms = match self.time_override_ms {
            Some(ms) => ms,
            None => time_ms(b),
        };
        self.resize(self.need(b, ms));
        if self.clear_req {
            self.clear_inst();
        }
        if self.len < DLY_MARGIN {
            return; // owns no ring right now
        }
        let input_en = ctx.input_en;
        if !input_en && self.drain_blocks == 0 {
            return;
        }
        self.silent = false;
        let (tl, tl_inv) = (ctx.time_lvl, ctx.time_lvl_inv);
        let len = self.len;

        let mode = b.sub & 7;
        let mt = self.mtap;
        let mt_custom = mode == 6 && mt.custom;
        let time_smp = ms * 48.0;
        let mut dly = time_smp as u32;
        if dly >= len - 64 {
            dly = len - 64;
        }
        // how long the line may sound silent between echoes: the longest tap for own taps
        let dly_blocks = ((if mt_custom {
            mt.longest(ms) as u32
        } else if mode == REVERSE {
            2 * dly
        } else {
            dly
        }) / 48)
            + 32;

        let mut fb_tgt = b.p[1] as f32 * ((if mode == 5 { 0.35 } else { 0.85 }) / 127.0);
        let mix_tgt = b.p[2] as f32 * (0.85 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);
        let pingpong = mode == 1;
        let kill_dry = tone.sanitized().kill_dry() && input_en;
        let lo_c = self.lo_c;
        let hi_c = self.hi_c;
        let lp_c = match mode {
            2 => 0.65 + p3 * 0.34,
            3 => 0.07 + p3 * 0.18,
            0 => 0.14 + p3 * 0.32,
            6 => 0.55,
            _ => 0.22 + p3 * 0.45,
        };
        let mod_span = if mode == 4 {
            12.0 + p3 * 42.0
        } else if mode == 0 {
            4.0 * p3
        } else {
            0.0
        };

        let dl = &mut self.buf_l[..];
        let dr = &mut self.buf_r[..];
        let mut wr = self.wr;
        let mut mph = self.mod_ph;
        // Reverse: the chunk length (Time, as long as half the line allows) and where in it this
        // block starts (kept in mod_ph, which Reverse doesn't use for modulation)
        let (mut rev_t, mut rev_half, mut rev_inc) = (0u32, 0u32, 0.0f32);
        if mode == REVERSE {
            let cap = (len - DLY_MARGIN) / 2;
            rev_t = if dly < 96 { 96 } else { dly };
            if rev_t > cap {
                rev_t = cap;
            }
            if rev_t < 2 {
                rev_t = 2;
            }
            rev_half = rev_t / 2;
            rev_inc = 4_294_967_296.0 / rev_t as f32;
            if mph >= rev_t {
                mph %= rev_t;
            }
        }
        let (mut lp_l, mut lp_r) = (self.lp_l, self.lp_r);
        let (mut hp_l, mut hp_r) = (self.hp_l, self.hp_r);
        let (mut hc_l, mut hc_r) = (self.hc_l, self.hc_r);
        let mut mix = self.mix_slew;
        let mut fb = self.fb_slew;
        let mut in_pk = 0.0f32;
        let mut wet_pk = 0.0f32;
        // 4-Tap with its own taps: feedback shares, and a second filter path when they differ
        let split_fb = mt_custom && !mt.uniform_fb;
        let fb_share = if mt_custom { mt.fl[0] } else { 1.0 };
        if mt_custom && fb_tgt > mt.fb_max {
            fb_tgt = mt.fb_max;
        }
        let (mut fsum_l, mut fsum_r) = (0.0f32, 0.0f32);
        let (mut flp_l, mut flp_r) = (self.flp_l, self.flp_r);
        let (mut fhp_l, mut fhp_r) = (self.fhp_l, self.fhp_r);
        let (mut fhc_l, mut fhc_r) = (self.fhc_l, self.fhc_r);

        for i in 0..48 {
            mix += 0.008 * (mix_tgt - mix);
            fb += 0.008 * (fb_tgt - fb);

            let (tap_l, tap_r);
            if mode == 6 {
                // 4-Tap Modulated Stereo Delay: 4 stereo taps, quadrature LFO. The original taps
                // unless the preset gives this delay its own; own taps size the line for the
                // longest, so their shares count from the full Time.
                let d_base = if mt_custom { (time_smp as u32) as f32 } else { dly as f32 };
                let span = p3 * 44.0;
                let mut sum_l = 0.0f32;
                let mut sum_r = 0.0f32;
                fsum_l = 0.0;
                fsum_r = 0.0;
                for t in 0..4 {
                    let tph = mph.wrapping_add((t as u32) << 30);
                    let base = if !mt_custom {
                        d_base * MTAP_LEGACY_RAT[t]
                    } else if mt.free {
                        mt.t[t]
                    } else {
                        d_base * mt.t[t]
                    };
                    let mut dm = base + lfo_sin_approx(tph) * span;
                    if dm < 4.0 {
                        dm = 4.0;
                    }
                    if dm >= (len - 2) as f32 {
                        dm = (len - 2) as f32;
                    }
                    let id = dm as u32;
                    let fr = dm - id as f32;
                    let r0 = if wr >= id { wr - id } else { wr.wrapping_add(len).wrapping_sub(id) };
                    let r1 = if r0 == 0 { len - 1 } else { r0 - 1 };
                    let sl = fxs_ld(dl[at(r0)]) * (1.0 - fr) + fxs_ld(dl[at(r1)]) * fr;
                    let sr = fxs_ld(dr[at(r0)]) * (1.0 - fr) + fxs_ld(dr[at(r1)]) * fr;
                    let gl = if mt_custom { mt.gl[t] } else { MTAP_LEGACY_L[t] };
                    let gr = if mt_custom { mt.gr[t] } else { MTAP_LEGACY_R[t] };
                    sum_l += sl * gl;
                    sum_r += sr * gr;
                    if split_fb {
                        fsum_l += sl * gl * mt.fl[t];
                        fsum_r += sr * gr * mt.fl[t];
                    }
                }
                tap_l = sum_l;
                tap_r = sum_r;
                mph = mph.wrapping_add(58_000); // ~0.65 Hz
            } else if mode == REVERSE {
                // two read heads play the last chunk backwards, half a chunk apart; each jumps back
                // to the newest audio where its raised-cosine window is silent
                let mut kb = mph + rev_half;
                if kb >= rev_t {
                    kb -= rev_t;
                }
                let (da, db) = (1 + 2 * mph, 1 + 2 * kb);
                let ra = if wr >= da { wr - da } else { wr + len - da };
                let rb = if wr >= db { wr - db } else { wr + len - db };
                let c = lfo_sin_approx(((mph as f32 * rev_inc) as u32).wrapping_add(0x4000_0000));
                let wa = 0.5 - 0.5 * c;
                let wb = 1.0 - wa;
                tap_l = fxs_ld(dl[at(ra)]) * wa + fxs_ld(dl[at(rb)]) * wb;
                tap_r = fxs_ld(dr[at(ra)]) * wa + fxs_ld(dr[at(rb)]) * wb;
                mph += 1;
                if mph >= rev_t {
                    mph = 0;
                }
            } else if mod_span > 0.5 {
                let mut dm = dly as f32 + lfo_sin_approx(mph) * mod_span;
                if dm < 4.0 {
                    dm = 4.0;
                }
                let id = dm as u32;
                let fr = dm - id as f32;
                let r0 = if wr >= id { wr - id } else { wr.wrapping_add(len).wrapping_sub(id) };
                let r1 = if r0 == 0 { len - 1 } else { r0 - 1 };
                tap_l = fxs_ld(dl[at(r0)]) * (1.0 - fr) + fxs_ld(dl[at(r1)]) * fr;
                tap_r = fxs_ld(dr[at(r0)]) * (1.0 - fr) + fxs_ld(dr[at(r1)]) * fr;
                mph = mph.wrapping_add(65_000); // ~0.72 Hz
            } else {
                let rd = if wr >= dly { wr - dly } else { wr + len - dly };
                tap_l = fxs_ld(dl[at(rd)]);
                tap_r = fxs_ld(dr[at(rd)]);
            }

            lp_l += lp_c * (tap_l - lp_l);
            lp_r += lp_c * (tap_r - lp_r);
            if mode == 0 || mode == 3 {
                // Gentle tape / BBD saturation inside the feedback loop
                lp_l = fast_tanh(lp_l * (1.15 * tl_inv)) * (0.90 * tl);
                lp_r = fast_tanh(lp_r * (1.15 * tl_inv)) * (0.90 * tl);
            }

            // Optional Low Cut (HPF) + High Cut (LPF) on the wet repeats
            let mut wl = lp_l;
            let mut wrs = lp_r;
            if lo_c > 0.0 {
                hp_l += lo_c * (wl - hp_l);
                wl -= hp_l;
                hp_r += lo_c * (wrs - hp_r);
                wrs -= hp_r;
            }
            if hi_c < 0.999 {
                hc_l += hi_c * (wl - hc_l);
                wl = hc_l;
                hc_r += hi_c * (wrs - hc_r);
                wrs = hc_r;
            }

            let al = f_abs(wl);
            let ar = f_abs(wrs);
            if al > wet_pk {
                wet_pk = al;
            }
            if ar > wet_pk {
                wet_pk = ar;
            }

            let dry_l = l[i];
            let dry_r = r[i];
            let feed_l = if input_en { dry_l } else { 0.0 };
            let feed_r = if input_en { dry_r } else { 0.0 };
            if input_en {
                let ail = f_abs(dry_l);
                let air = f_abs(dry_r);
                if ail > in_pk {
                    in_pk = ail;
                }
                if air > in_pk {
                    in_pk = air;
                }
            }

            // What goes back into the line: the wet repeats, or for a 4-Tap whose taps send
            // different shares, their own filtered sum (same filters as the wet path)
            let mut bl = wl * fb_share;
            let mut br = wrs * fb_share;
            if split_fb {
                flp_l += lp_c * (fsum_l - flp_l);
                flp_r += lp_c * (fsum_r - flp_r);
                bl = flp_l;
                br = flp_r;
                if lo_c > 0.0 {
                    fhp_l += lo_c * (bl - fhp_l);
                    bl -= fhp_l;
                    fhp_r += lo_c * (br - fhp_r);
                    br -= fhp_r;
                }
                if hi_c < 0.999 {
                    fhc_l += hi_c * (bl - fhc_l);
                    bl = fhc_l;
                    fhc_r += hi_c * (br - fhc_r);
                    br = fhc_r;
                }
            }
            if pingpong {
                dl[at(wr)] = fxs_st(0.5 * (feed_l + feed_r) + br * fb);
                dr[at(wr)] = fxs_st(bl * fb);
            } else {
                dl[at(wr)] = fxs_st(feed_l + bl * fb);
                dr[at(wr)] = fxs_st(feed_r + br * fb);
            }

            if kill_dry {
                l[i] = wl * mix;
                r[i] = wrs * mix;
            } else {
                l[i] = dry_l + wl * mix;
                r[i] = dry_r + wrs * mix;
            }

            wr += 1;
            if wr >= len {
                wr = 0;
            }
        }
        self.wr = wr;
        self.mod_ph = mph;
        self.lp_l = lp_l;
        self.lp_r = lp_r;
        self.hp_l = hp_l;
        self.hp_r = hp_r;
        self.hc_l = hc_l;
        self.hc_r = hc_r;
        self.flp_l = flp_l;
        self.flp_r = flp_r;
        self.fhp_l = fhp_l;
        self.fhp_r = fhp_r;
        self.fhc_l = fhc_l;
        self.fhc_r = fhc_r;
        self.mix_slew = mix;
        self.fb_slew = fb;

        if input_en {
            self.trails_age = 0;
            if in_pk > 0.0005 * tl || wet_pk > 0.0004 * tl {
                self.drain_blocks = dly_blocks;
            } else if self.drain_blocks > 0 {
                self.drain_blocks -= 1;
            }
        } else {
            self.trails_age = self.trails_age.wrapping_add(1);
            if self.trails_age > 10_000 {
                self.drain_blocks = 0;
            } else if wet_pk > 0.0004 * tl {
                self.drain_blocks = dly_blocks;
            } else if self.drain_blocks > 0 {
                self.drain_blocks -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! Ported from the firmware's `fw/tests/test_delay_memory.c` (the SDRAM bookkeeping).
    use super::*;

    const LOUD: Fxs = Fxs::from_f32_const(0.5);

    /// Plays a delay: writes "echoes" over the ring it owns now.
    fn play(d: &mut Delay) {
        let n = d.len as usize;
        d.buf_l[..n].fill(LOUD);
        d.buf_r[..n].fill(-LOUD);
        d.silent = false;
    }

    fn loud(d: &Delay, from: u32, to: u32) -> u32 {
        (from as usize..to as usize).map(|i| (d.buf_l[i] != ZERO) as u32 + (d.buf_r[i] != ZERO) as u32).sum()
    }

    fn tidy_all(d: &mut Delay) {
        for _ in 0..1000 {
            if !d.background_step(4096) {
                break;
            }
        }
    }

    #[test]
    fn after_reset_clears_nothing() {
        let mut d = Delay::new();
        assert_eq!(d.dirty, 0);
        d.resize(29_000);
        assert!(d.len == 29_000 && d.dirty == 29_000);
        assert!(!d.background_step(4096)); // nothing to tidy: the line is all in use
    }

    #[test]
    fn off_then_on_finds_silence() {
        let mut d = Delay::new();
        d.resize(29_000);
        play(&mut d);
        d.idle(); // off and silent: frees its memory
        assert_eq!(d.dirty, 29_000); // the echoes are still in memory
        tidy_all(&mut d);
        assert_eq!(d.dirty, 0);
        assert_eq!(loud(&d, 0, 29_000), 0);
        d.resize(40_000);
        assert_eq!(loud(&d, 0, 40_000), 0);
    }

    #[test]
    fn grow_before_tidy_clears_old_echoes() {
        let mut d = Delay::new();
        d.resize(20_000);
        play(&mut d);
        d.resize(5_000); // shrink: [5000, 20000) holds old echoes
        assert!(d.background_step(4096)); // one chunk tidied, from the top
        assert_eq!(d.dirty, 20_000 - 4096);
        d.resize(30_000); // grow before the tidy is done
        assert_eq!(loud(&d, 0, 5_000), 2 * 5_000); // its own echoes play on
        assert_eq!(loud(&d, 5_000, 30_000), 0); // nothing old in what it gained
        assert_eq!(d.dirty, 30_000);
    }

    #[test]
    fn shrink_tidies_the_rest() {
        let mut d = Delay::new();
        d.resize(30_000);
        play(&mut d);
        d.resize(10_000);
        tidy_all(&mut d);
        assert_eq!(d.dirty, 10_000);
        assert_eq!(loud(&d, 0, 10_000), 2 * 10_000);
        assert_eq!(loud(&d, 10_000, DELAY_SDRAM_SAMPLES), 0);
    }

    #[test]
    fn reset_clears_only_what_was_used() {
        let mut d = Delay::new();
        d.resize(12_000);
        play(&mut d);
        d.reset();
        assert_eq!(d.dirty, 0);
        assert_eq!(d.len, 0);
        assert_eq!(loud(&d, 0, DELAY_SDRAM_SAMPLES), 0);
    }

    #[test]
    fn new_ring_is_silent_at_longest_time() {
        let mut d = Delay::new();
        d.resize(DELAY_SDRAM_SAMPLES);
        assert_eq!(loud(&d, 0, DELAY_SDRAM_SAMPLES), 0);
    }

    #[test]
    fn request_clear_wipes_echoes_and_skips_silent_rings() {
        let b = FxBlock::new(2, [40, 100, 100, 64]);
        let tone = ToneCfg::default();
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut d = Delay::new();
        let (mut l, mut r) = ([0.5f32; 48], [0.5f32; 48]);
        d.process(&mut l, &mut r, &b, &tone, None, &ctx);
        assert!(!d.silent && d.has_tail());
        assert!(loud(&d, 0, d.len) > 0);
        d.request_clear();
        let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
        d.process(&mut l, &mut r, &b, &tone, None, &ctx);
        assert_eq!(loud(&d, 0, d.len), 0);
        assert!(!d.has_tail());
        // a fresh start is known silent: the clear has nothing to do
        let mut e = Delay::new();
        e.resize(need_for_ms(time_ms(&b)));
        assert!(e.silent);
        e.request_clear();
        e.clear_inst();
        assert!(e.silent && !e.clear_req);
    }

    #[test]
    fn time_curve_matches_firmware_points() {
        let t = |sub, p0| time_ms(&FxBlock::new(sub, [p0, 0, 0, 0]));
        assert_eq!(t(0, 0), 20.0);
        assert_eq!(t(0, 127), 2000.0);
        assert_eq!(need_for_ms(time_ms(&FxBlock::new(0, [127, 0, 0, 0]))), DELAY_SDRAM_SAMPLES);
        assert_eq!(t(5, 0), 35.0);
        assert!((t(5, 127) - 150.0).abs() < 1e-3);
    }

    #[test]
    fn trails_ring_out_then_stop() {
        let b = FxBlock::new(2, [10, 60, 100, 64]);
        let tone = ToneCfg::default();
        let dry = [0.0f32; 48];
        let mut d = Delay::new();
        let (mut l, mut r) = ([0.5f32; 48], [0.5f32; 48]);
        d.process(&mut l, &mut r, &b, &tone, None, &BlockCtx::new(&dry));
        let mut ctx = BlockCtx::new(&dry);
        ctx.input_en = false;
        let mut blocks = 0;
        while d.has_tail() && blocks < 20_000 {
            let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
            d.process(&mut l, &mut r, &b, &tone, None, &ctx);
            blocks += 1;
        }
        assert!(blocks > 10 && blocks < 20_000, "{blocks}");
    }

    // ---- ported from the firmware's fw/tests/test_multitap.c ---------------------------------

    const MODEL_4TAP: u8 = 6;

    /// Runs `n` samples (impulse 0.5 at 0 if `imp`), returns the wet part (input subtracted).
    fn run_taps(b: &FxBlock, u: Option<&MtapUnit>, n: usize, imp: bool) -> (Vec<f32>, Vec<f32>, Delay) {
        let tone = ToneCfg::default();
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut d = Delay::new();
        let (mut ol, mut or) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut i = 0;
        while i < n {
            let mut l = [0.0f32; 48];
            if imp && i == 0 {
                l[0] = 0.5;
            }
            let (il, mut r) = (l, l);
            d.process(&mut l, &mut r, b, &tone, u, &ctx);
            for j in 0..48 {
                if i + j < n {
                    ol[i + j] = l[j] - il[j];
                    or[i + j] = r[j] - il[j];
                }
            }
            i += 48;
        }
        (ol, or, d)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |p, v| p.max(v.abs()))
    }

    fn argmax(x: &[f32]) -> usize {
        (0..x.len()).fold(0, |k, i| if x[i].abs() > x[k].abs() { i } else { k })
    }

    fn one_tap(free: bool, time: u16, pan: u8, lvl: u8, fb: u8) -> MtapUnit {
        let mut u = MtapUnit { flags: if free { MTAP_FLAG_FREE } else { 0 }, ..Default::default() };
        u.taps[0] = MtapTap { time, fb_cc: fb, pan_cc: pan, lvl_cc: lvl };
        u
    }

    #[test]
    fn no_settings_is_the_original() {
        let b = FxBlock::new(MODEL_4TAP, [40, 0, 127, 0]);
        let d = Delay::new();
        assert_eq!(d.need(&b, time_ms(&b)), need_for_ms(time_ms(&b)));
        assert!(!d.mtap.custom);
    }

    #[test]
    fn editable_defaults_sound_the_same() {
        let b = FxBlock::new(MODEL_4TAP, [40, 60, 127, 0]);
        let (al, ar, _) = run_taps(&b, None, 48_000, true);
        let u = MtapUnit::legacy();
        let (bl, br, _) = run_taps(&b, Some(&u), 48_000, true);
        let reference = peak(&al);
        let err = (0..al.len()).fold(0.0f32, |e, i| e.max((al[i] - bl[i]).abs()).max((ar[i] - br[i]).abs()));
        assert!(reference > 0.05);
        assert!(err < reference * 0.02, "{err} vs {reference}"); // 7-bit pan / level steps
    }

    #[test]
    fn free_time_lands_in_ms() {
        let b = FxBlock::new(MODEL_4TAP, [100, 0, 127, 0]);
        let u = one_tap(true, (300.0f32 * 16383.0 / MTAP_FREE_MS_MAX + 0.5) as u16, 0, 127, 0);
        let (l, _, d) = run_taps(&b, Some(&u), 24_000, true);
        assert!((argmax(&l) as i32 - 300 * 48).abs() <= 4);
        assert!(d.need(&b, time_ms(&b)) < (time_ms(&b) * 48.0) as u32); // sized for 300 ms
    }

    #[test]
    fn sync_share_counts_from_full_time() {
        let b = FxBlock::new(MODEL_4TAP, [60, 0, 127, 0]);
        let u = one_tap(false, (MTAP_SYNC_ONE / 2) as u16, 0, 127, 0);
        let (l, _, _) = run_taps(&b, Some(&u), 48_000, true);
        let want = time_ms(&b) * 48.0 * 0.5;
        assert!((argmax(&l) as f32 - want).abs() <= 4.0);
    }

    #[test]
    fn pan_and_level() {
        let b = FxBlock::new(MODEL_4TAP, [20, 0, 127, 0]);
        let (l, r, _) = run_taps(&b, Some(&one_tap(true, 2000, 0, 127, 0)), 12_000, true);
        assert!(peak(&l) > 0.03 && peak(&r) < 1e-6);
        let (l, r, _) = run_taps(&b, Some(&one_tap(true, 2000, 64, 0, 0)), 12_000, true);
        assert!(peak(&l) < 1e-6 && peak(&r) < 1e-6);
    }

    #[test]
    fn feedback_never_runs_away() {
        let b = FxBlock::new(MODEL_4TAP, [10, 127, 127, 127]);
        let mut u = MtapUnit::default();
        for (t, tap) in u.taps.iter_mut().enumerate() {
            *tap = MtapTap {
                time: ((t as u32 + 1) * (MTAP_SYNC_ONE / 4)) as u16,
                fb_cc: 127,
                pan_cc: if t & 1 != 0 { 127 } else { 0 },
                lvl_cc: 127,
            };
        }
        let n = 48_000 * 20;
        let last = |l: &[f32], r: &[f32]| peak(&l[n - 48_000..]).max(peak(&r[n - 48_000..]));
        let (l, r, _) = run_taps(&b, Some(&u), n, true);
        let early = peak(&l[..48_000]).max(peak(&r[..48_000]));
        assert!(early > 0.05);
        assert!(last(&l, &r) < early * 0.05);
        u.taps[1].fb_cc = 30;
        u.taps[3].fb_cc = 90;
        let (l, r, d) = run_taps(&b, Some(&u), n, true);
        assert!(!d.mtap.uniform_fb);
        assert!(last(&l, &r) < early * 0.05);
    }

    #[test]
    fn settings_reach_the_runtime_only_when_changed() {
        let mut m = MtapRt::default();
        let mut u = MtapUnit::legacy();
        m.set(Some(&u));
        m.fb_max = -1.0; // marker: survives while the settings stay the same
        m.set(Some(&u));
        assert_eq!(m.fb_max, -1.0);
        u.taps[2].lvl_cc = 10;
        m.set(Some(&u));
        assert!(m.fb_max > 0.0);
        assert!((m.gl[2] + m.gr[2] - 10.0 * MTAP_LEVEL_MAX / 127.0).abs() < 1e-6);
        m.set(None);
        assert!(!m.custom);
    }

    #[test]
    fn legacy_unit_matches_firmware_bytes() {
        let u = MtapUnit::legacy();
        let got: Vec<(u16, u8, u8, u8)> = u.taps.iter().map(|t| (t.time, t.fb_cc, t.pan_cc, t.lvl_cc)).collect();
        assert_eq!(got, vec![(2048, 127, 35, 123), (4096, 127, 92, 123), (6144, 127, 30, 127), (8192, 127, 97, 127)]);
        assert_eq!(MtapTap::from_wire(16, 0, 0, 0, 0).time, 2048);
        assert_eq!(u.taps[3].time_wire(), (64, 0));
    }

    #[test]
    fn tap_helpers_keep_taps_in_place_across_sync_and_free() {
        let mut u = MtapUnit::legacy();
        assert!((u.tap_ms(1, 400.0) - 200.0).abs() < 0.01);
        assert!((u.tap_share(3, 400.0) - 1.0).abs() < 1e-6);
        u.set_free(true, 400.0);
        assert!(u.free());
        assert!((u.tap_ms(1, 400.0) - 200.0).abs() < 0.2, "{}", u.tap_ms(1, 400.0));
        assert!((u.tap_ms(1, 900.0) - u.tap_ms(1, 400.0)).abs() < 1e-3, "free taps ignore Time");
        u.set_tap_share(0, 0.5, 400.0);
        assert!((u.tap_ms(0, 400.0) - 200.0).abs() < 0.2);
        u.set_free(false, 400.0);
        assert!((u.tap_share(0, 400.0) - 0.5).abs() < 1e-3);
        u.set_tap_ms(2, 1000.0, 400.0);
        assert!((u.tap_share(2, 400.0) - 2.0).abs() < 1e-3, "a share tops out at 2x Time");
    }
}
