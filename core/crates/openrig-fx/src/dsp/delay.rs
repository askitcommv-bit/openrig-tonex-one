//! Delay family (firmware `fx_process_delay_trails`, fw v1.3.46 SDRAM path): a true stereo delay
//! with its own 2000 ms half-float ring per instance.
//!
//! Sub-models (`FxBlock::sub`):
//! 0 Tape Stereo, 1 Ping-Pong, 2 Crisp Digital, 3 Analog BBD, 4 Modulated, 5 Slapback,
//! 6 4-Tap Modulated (the original taps at 25/50/75/100 % of Time, or the preset's own per-tap
//! settings, [`MtapUnit`]), 7 Reverse (fw v1.3.53: each chunk of Time played backwards by two
//! read heads half a chunk apart, raised-cosine windows summing to one; the line holds twice the
//! Time), 8 Twin Echo ([`super::twin`]: its first echo has a line of its own).
//! Knobs: p0 Time (20..2000 ms on a 0.2 t + 0.8 t² curve, Reverse 20..1000 ms; Slapback 35..150 ms linear),
//! p1 Feedback (0..85 %, Slapback 0..35 %), p2 Mix (0..85 %), p3 Tone / Mod Depth.
//!
//! Memory follows the firmware's SDRAM bookkeeping exactly: the ring length is the current time
//! plus a margin (the Twin Echo always has the whole ring), samples past a "dirty" mark are known to
//! be silent, growing clears only what may hold old echoes, and [`Delay::background_step`] tidies
//! memory the delay gave up, so a delay that starts later clears little or nothing inside an audio
//! block.

use crate::block::{BlockCtx, FxBlock, ToneCfg};
use super::twin::{self, Twin, TwinCfg};
use crate::math::{f_abs, fast_exp2, fast_tanh, fxs_ld, fxs_st, lfo_sin_approx, one_pole_alpha, Buf, Fxs};

/// Ring samples beyond the delay time: modulation swing + interpolation (`DLY_MARGIN`).
pub const DLY_MARGIN: u32 = 128;
/// Each instance's ring: 2000 ms at 48 kHz + the widest modulation (Twin Echo: 3.75 ms)
/// (`DELAY_SDRAM_SAMPLES`).
pub const DELAY_SDRAM_SAMPLES: u32 = 96_512;
const RING: usize = DELAY_SDRAM_SAMPLES as usize;
const ZERO: Fxs = Fxs::ZERO;

/// The delay time a block's knobs stand for, in ms (firmware `dly_time_ms`, SDRAM curve). This is
/// the one place Time is derived from the knobs; [`Delay::set_time_override_ms`] replaces it.
pub fn time_ms(b: &FxBlock) -> f32 {
    let sub = sub_model(b.sub);
    if sub == 5 {
        return 35.0 + (b.p[0] as f32 * (115.0 / 127.0)); // Slapback: 35..150 ms
    }
    let t = b.p[0] as f32 * (1.0 / 127.0);
    // Reverse needs twice its Time in the line, so its knob spans 20..1000 ms
    20.0 + (if sub == REVERSE { 980.0 } else { 1980.0 }) * (0.20 * t + 0.80 * t * t)
}

/// Sub-model 7: Reverse.
pub const REVERSE: u8 = 7;
/// Sub-model 8: Twin Echo ([`super::twin`]).
pub const TWIN: u8 = 8;

/// The sub-model a number plays: the Twin Echo by its own, any other by its low 3 bits
/// (`fx_sub_model`).
pub fn sub_model(sub: u8) -> u8 {
    if sub == TWIN {
        TWIN
    } else {
        sub & 7
    }
}

/// Ring samples a delay of `ms` needs (firmware `fx_delay_need`).
pub fn need_for_ms(ms: f32) -> u32 {
    (ms * 48.0) as u32 + DLY_MARGIN
}

/// Ring samples Reverse needs for `ms`: a whole chunk to play backwards, so twice the time.
pub fn reverse_need_for_ms(ms: f32) -> u32 {
    ((ms * 48.0) as u32) * 2 + DLY_MARGIN
}

/// Echo 2's time in the Twin Echo, in samples: 20 and 2000 ms.
const TWIN_SHORTEST: u32 = 960;
const TWIN_LONGEST: u32 = 96_000;

/// A tail ends after 10 s at the latest, fading out over 50 ms (`DLY_TRAILS_MAX`, `DLY_TRAILS_OUT`).
const TRAILS_MAX: u32 = 10_000;
const TRAILS_OUT: f32 = 48.0 / 2400.0;
/// One block of the 5 ms the echoes take to fade out or in around a change of type (`DLY_TURN`).
const TURN: f32 = 48.0 / 240.0;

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

/// The Wet Cuts on one side of a block of repeats, with each filter's memory.
fn wet_cuts(x: &mut Buf, lo_c: f32, hp: &mut f32, hi_c: f32, hc: &mut f32) {
    for w in x {
        if lo_c > 0.0 {
            *hp += lo_c * (*w - *hp);
            *w -= *hp;
        }
        if hi_c < 0.999 {
            *hc += hi_c * (*w - *hc);
            *w = *hc;
        }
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
    /// The Twin Echo's first echo uses the cuts' memory.
    flp_l: f32,
    flp_r: f32,
    fhp_l: f32,
    fhp_r: f32,
    fhc_l: f32,
    fhc_r: f32,
    mix_slew: f32,
    fb_slew: f32,
    duck_env: f32,
    duck_gain: f32,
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
    /// The type that plays on the line, with the knobs and the Time it plays, and whether one goes over to
    /// another (`dly_turn`).
    kind: u8,
    knobs: FxBlock,
    ms: f32,
    turning: bool,
    /// How far the echoes are faded out: 0 = heard, 1 = silent.
    out: f32,
    /// How much of the dry signal Kill Dry takes, its step per sample in this block, and how far a change of
    /// it is (0..1).
    cut: f32,
    dcut: f32,
    cut_ph: f32,
    /// Another type played into the ring that rings now: its echoes may lie anywhere in it, so it keeps its
    /// whole length.
    whole: bool,
    twin: Twin,
    /// The Twin Echo's settings as last given; `twin` has the ones it plays.
    twin_set: TwinCfg,
    /// The Twin Echo's first echo, left / right. Never cleared: [`Twin`] knows how much of it is its own.
    twin_l: Vec<Fxs>,
    twin_r: Vec<Fxs>,
    /// Exact delay time replacing [`time_ms`] (tempo sync outside parity).
    time_override_ms: Option<f32>,
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

impl Delay {
    /// Allocates the 2 x 96 512-sample half-float ring (386 KB), silent, and the Twin Echo's second
    /// line (289 KB).
    pub fn new() -> Self {
        Self {
            buf_l: vec![ZERO; RING],
            buf_r: vec![ZERO; RING],
            twin_l: vec![ZERO; twin::LINE],
            twin_r: vec![ZERO; twin::LINE],
            ..Self::state0()
        }
    }

    /// What `fx_reset_state` does for this instance: clears what may hold echoes, zeroes the state.
    pub fn reset(&mut self) {
        let d = (self.dirty as usize).min(RING);
        self.buf_l[..d].fill(ZERO);
        self.buf_r[..d].fill(ZERO);
        let buf_l = std::mem::take(&mut self.buf_l);
        let buf_r = std::mem::take(&mut self.buf_r);
        let twin_l = std::mem::take(&mut self.twin_l);
        let twin_r = std::mem::take(&mut self.twin_r);
        // the 4-Tap runtime, the Twin Echo's settings and a time override are settings, kept like
        // the firmware's g_mtap
        let (mtap, time_override_ms) = (self.mtap, self.time_override_ms);
        let twin_set = self.twin_set;
        *self = Self { buf_l, buf_r, twin_l, twin_r, mtap, twin_set, time_override_ms, ..Self::state0() };
    }

    /// Fills both lines of the Twin Echo's first echo with loud noise, as the pedal's memory has at power-up.
    #[cfg(test)]
    pub(super) fn fill_own_lines(&mut self) {
        for (i, x) in self.twin_l.iter_mut().chain(&mut self.twin_r).enumerate() {
            *x = fxs_st(if i % 7 < 3 { 0.9 } else { -0.9 });
        }
    }

    /// Takes over the smoothed Mix, Feedback and ducking of `d`, which a Delay switched off keeps.
    #[cfg(test)]
    pub(super) fn start_with_the_mix_of(&mut self, d: &Delay) {
        (self.mix_slew, self.fb_slew) = (d.mix_slew, d.fb_slew);
        (self.duck_env, self.duck_gain) = (d.duck_env, d.duck_gain);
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
            duck_env: 0.0,
            duck_gain: 1.0,
            drain_blocks: 0,
            trails_age: 0,
            dirty: 0,
            clear_req: false,
            silent: true,
            cut_cc: (0, 127),
            lo_c: 0.0,
            hi_c: 1.0,
            mtap: MtapRt::default(),
            kind: 0,
            knobs: FxBlock::default(),
            ms: 0.0,
            turning: false,
            out: 0.0,
            cut: 0.0,
            dcut: 0.0,
            cut_ph: 0.0,
            whole: false,
            twin: Twin::default(),
            twin_set: TwinCfg::default(),
            twin_l: Vec::new(),
            twin_r: Vec::new(),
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

    /// The block is off this step, and silent or without trails (the firmware's need 0): lets go of its echoes
    /// and gives up its ring, so the next start begins clean. Call instead of `process` when the engine doesn't
    /// run it (`fx_delay_let_go`).
    pub fn idle(&mut self) {
        self.drain_blocks = 0;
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
                self.forget();
                self.drain_blocks = 0;
                self.trails_age = 0;
                self.whole = false;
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

    /// The filters forget what they heard, and the Twin Echo its first line. A change of type is over,
    /// too (`dly_forget`).
    fn forget(&mut self) {
        (self.lp_l, self.lp_r) = (0.0, 0.0);
        (self.hp_l, self.hp_r, self.hc_l, self.hc_r) = (0.0, 0.0, 0.0, 0.0);
        (self.fhp_l, self.fhp_r, self.fhc_l, self.fhc_r) = (0.0, 0.0, 0.0, 0.0);
        self.twin.on = false;
        self.turning = false;
        (self.out, self.dcut) = (0.0, 0.0);
    }

    /// `dly_clear_inst`
    fn clear_inst(&mut self) {
        if self.len > 0 && !self.silent {
            self.clear(0, self.len);
        }
        self.silent = true;
        self.wr = 0;
        self.mod_ph = 0;
        self.forget();
        self.flp_l = 0.0;
        self.flp_r = 0.0;
        self.mix_slew = 0.0;
        self.fb_slew = 0.0;
        self.duck_env = 0.0;
        self.duck_gain = 1.0;
        self.drain_blocks = 0;
        self.trails_age = 0;
        self.whole = false;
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

    /// The Twin Echo's settings besides the knobs (`fx_delay_set_ext_p`).
    pub fn set_twin(&mut self, cfg: &TwinCfg) {
        self.twin_set = cfg.sanitized();
    }

    /// Ring samples type `kind` needs with its current 4-Tap settings (`fx_delay_need`).
    fn need(&self, kind: u8, ms: f32) -> u32 {
        match kind {
            _ if self.whole => DELAY_SDRAM_SAMPLES,
            6 if self.mtap.custom => self.mtap.longest(ms) as u32 + DLY_MARGIN,
            REVERSE => reverse_need_for_ms(ms),
            TWIN => DELAY_SDRAM_SAMPLES,
            _ => need_for_ms(ms),
        }
    }

    /// Wet ducking (v1.3.67): follows the dry input's peak and turns down only the echoes that are
    /// heard, never the feedback. Echoes on their way out (`out`) go down by the same gain. Returns
    /// the gain the block starts with and its step per sample (`dly_duck`).
    fn duck(&mut self, l: &Buf, r: &Buf, duck_cc: u8, input_en: bool, tl_inv: f32) -> (f32, f32) {
        let mut duck_g = if self.duck_gain > 0.0 || self.out > 0.0 { self.duck_gain } else { 1.0 };
        let mut duck_tgt = 1.0;
        if duck_cc > 0 {
            let mut blk_pk = 0.0f32;
            if input_en {
                for i in 0..48 {
                    blk_pk = blk_pk.max(f_abs(l[i])).max(f_abs(r[i]));
                }
            }
            let mut env = self.duck_env;
            env += (if blk_pk > env { 0.25 } else { 0.012 }) * (blk_pk - env);
            self.duck_env = env;
            let excess = env * tl_inv - 0.012;
            if excess > 0.0 {
                let depth = duck_cc as f32 * (0.94 / 127.0);
                duck_tgt = 1.0 - depth * (excess / (excess + 0.032));
            }
        } else if duck_g < 0.9999 {
            self.duck_env *= 0.9;
        } else {
            self.duck_env = 0.0;
            duck_g = 1.0;
        }
        if self.out > 0.0 {
            duck_tgt *= twin::fade_shape(1.0 - self.out);
        }
        (duck_g, (duck_tgt - duck_g) * (1.0 / 48.0))
    }

    /// Does the line still ring after this block? `quiet_blocks`: how long it may sound silent
    /// between echoes (`dly_rings`).
    fn rings(&mut self, input_en: bool, in_pk: f32, wet_pk: f32, quiet_blocks: u32, tl: f32) {
        if input_en {
            self.trails_age = 0;
            if in_pk > 0.0005 * tl || wet_pk > 0.0004 * tl {
                self.drain_blocks = quiet_blocks;
            } else if self.drain_blocks > 0 {
                self.drain_blocks -= 1;
            }
        } else {
            if wet_pk > 0.0004 * tl {
                self.drain_blocks = quiet_blocks;
            } else if self.drain_blocks > 0 {
                self.drain_blocks -= 1;
            }
            self.trails_age = self.trails_age.saturating_add(1);
            if self.trails_age > TRAILS_MAX {
                if self.out >= 1.0 {
                    self.clear_req = true;
                } else {
                    self.out += TRAILS_OUT;
                }
            }
        }
    }

    /// Every type makes its echoes in its own way, so while the Delay rings the ones it plays fade out first,
    /// in 5 ms, and the new type's fade in. A silent Delay goes over at once. Returns the type that plays this
    /// block (`dly_turn`).
    fn turn(&mut self, kind: u8) -> u8 {
        let rings = self.drain_blocks > 0;
        if rings && self.out < 1.0 {
            self.out = (self.out + TURN).min(1.0);
            self.turning = true;
            return self.kind;
        }
        self.forget();
        (self.flp_l, self.flp_r) = (0.0, 0.0);
        self.kind = kind;
        self.turning = rings;
        self.out = if rings { 1.0 - TURN } else { 0.0 };
        self.whole = rings;
        if rings && self.len < DELAY_SDRAM_SAMPLES {
            self.unroll();
        }
        kind
    }

    /// Lays the ring out from its oldest sample to its newest, so that it can grow to its whole length
    /// without a gap in what it holds. The oldest 5 ms fade in, because before them is silence now. The
    /// firmware's ring has the whole length from the start.
    fn unroll(&mut self) {
        let (len, wr) = (self.len as usize, self.wr as usize);
        for b in [&mut self.buf_l, &mut self.buf_r] {
            if wr < len {
                b[..len].rotate_left(wr);
            }
            for (i, x) in b[..len].iter_mut().take(240).enumerate() {
                *x = fxs_st(twin::fade_shape(i as f32 * (1.0 / 240.0)) * fxs_ld(*x));
            }
        }
        self.wr = self.len;
    }

    /// Kill Dry of the new type: the dry signal goes there in 5 ms from the start of the change
    /// (`dly_turn_dry`).
    fn turn_dry(&mut self, to: f32) {
        self.cut_ph += (to - self.cut_ph).clamp(-TURN, TURN);
        self.dcut = (twin::fade_shape(self.cut_ph) - self.cut) * (1.0 / 48.0);
    }

    /// What the block put into the line fades out and in with the echoes, from `out0` to `out`: the two types
    /// put different things into it, and a step there is a click one Time later (`dly_turn_line`).
    fn turn_line(&mut self, out0: f32) {
        let g0 = twin::fade_shape(1.0 - out0);
        let dg = (twin::fade_shape(1.0 - self.out) - g0) * (1.0 / 48.0);
        let (len, own) = (self.len as usize, twin::written(&self.twin) as usize);
        let fade = |b: &mut [Fxs], wr: usize| {
            let (len, mut g) = (b.len(), g0);
            for i in 0..48 {
                g += dg;
                let x = &mut b[(wr + len - 48 + i) % len];
                *x = fxs_st(g * fxs_ld(*x));
            }
        };
        fade(&mut self.buf_l[..len], self.wr as usize);
        fade(&mut self.buf_r[..len], self.wr as usize);
        if self.kind == TWIN {
            fade(&mut self.twin_l, own);
            fade(&mut self.twin_r, own);
        }
        self.cut += self.dcut * 48.0;
        if self.out == 0.0 {
            self.turning = false;
        }
    }

    /// The Twin Echo ([`super::twin`]): a Delay whose echoes come from two lines
    /// (`dly_twin_trails`).
    fn twin_trails(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, tone: &ToneCfg, ms: f32, ctx: &BlockCtx) {
        let input_en = ctx.input_en;
        let len = self.len as usize;
        // Tempo sync reaches below the knob's shortest time, where an echo would be due within the
        // block that is being read
        let time = ((ms * 48.0) as u32).clamp(TWIN_SHORTEST, TWIN_LONGEST);
        let (mut duck_g, duck_step) = self.duck(l, r, tone.dly_duck_cc, input_en, ctx.time_lvl_inv);

        let mut one = twin::Line { b: [&mut self.twin_l, &mut self.twin_r], wr: 0, heard: 0 };
        let mut two = twin::Line { b: [&mut self.buf_l[..len], &mut self.buf_r[..len]], wr: self.wr, heard: self.len };
        let mut wet: twin::Wet = [[[0.0; 48]; 2]; 2];
        twin::read(&mut self.twin, &mut one, &two, time, b.p[3] as f32 * (1.0 / 127.0), &mut wet);
        // The Wet Cuts sit in both feedbacks. Echo 1 has the filter memory of a 4-Tap's second path.
        let (lo_c, hi_c) = (self.lo_c, self.hi_c);
        let [[l1, r1], [l2, r2]] = &mut wet;
        wet_cuts(l1, lo_c, &mut self.fhp_l, hi_c, &mut self.fhc_l);
        wet_cuts(r1, lo_c, &mut self.fhp_r, hi_c, &mut self.fhc_r);
        wet_cuts(l2, lo_c, &mut self.hp_l, hi_c, &mut self.hc_l);
        wet_cuts(r2, lo_c, &mut self.hp_r, hi_c, &mut self.hc_r);

        let fb_tgt = b.p[1] as f32 * (0.96 / 127.0);
        let mix_tgt = b.p[2] as f32 * (1.00 / 127.0);
        let mut cut = self.cut;
        let fb0 = self.fb_slew;
        let (mut mix, mut fb) = (self.mix_slew, fb0);
        let (mut in_pk, mut wet_pk) = (0.0f32, 0.0f32);
        let (mut in_l, mut in_r) = ([0.0f32; 48], [0.0f32; 48]);
        for i in 0..48 {
            mix += 0.008 * (mix_tgt - mix);
            fb += 0.008 * (fb_tgt - fb);
            duck_g += duck_step;
            if input_en {
                in_l[i] = l[i];
                in_r[i] = r[i];
            }
            in_pk = in_pk.max(f_abs(in_l[i])).max(f_abs(in_r[i]));
            for echo in &wet {
                wet_pk = wet_pk.max(f_abs(echo[0][i])).max(f_abs(echo[1][i]));
            }
            cut += self.dcut;
            let dry_g = if input_en { 1.0 - cut } else { 1.0 };
            let w_mix = twin::OUT * mix * duck_g;
            l[i] = l[i] * dry_g + (wet[0][0][i] + wet[1][0][i]) * w_mix;
            r[i] = r[i] * dry_g + (wet[0][1][i] + wet[1][1][i]) * w_mix;
        }
        twin::write(&mut self.twin, &mut one, &mut two, &in_l, &in_r, &wet, fb0, fb, ctx.time_lvl);

        self.wr = two.wr;
        self.mix_slew = mix;
        self.fb_slew = fb;
        self.duck_gain = duck_g;
        self.rings(input_en, in_pk, wet_pk, twin::longest(&self.twin) / 48 + 32, ctx.time_lvl);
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
        if self.clear_req {
            self.clear_inst();
        }
        let new = sub_model(b.sub);
        let other = new != self.kind;
        let ringing = self.drain_blocks > 0;
        // the type that fades out before another takes over keeps the knobs and settings it played with
        if !(other && ringing && self.out < 1.0) {
            self.mtap.set(taps);
            self.twin.set = self.twin_set;
            self.knobs = *b;
            self.ms = self.time_override_ms.unwrap_or_else(|| time_ms(b));
        }
        let (knobs, ms) = (self.knobs, self.ms);
        let b = &knobs;
        let input_en = ctx.input_en;
        let out0 = self.out;
        let mode = if !other {
            self.kind = new;
            self.whole &= ringing;
            if out0 > 0.0 && self.trails_age <= TRAILS_MAX {
                self.out = (out0 - TURN).max(0.0);
            }
            new
        } else if ringing || input_en {
            self.turn(new)
        } else {
            new
        };
        self.resize(self.need(mode, ms));
        if self.len < DLY_MARGIN {
            return; // owns no ring right now
        }
        if !input_en && self.drain_blocks == 0 {
            return;
        }
        self.silent = false;
        let tone_s = tone.sanitized();
        let kill = if tone_s.kill_dry() { 1.0 } else { 0.0 };
        if self.turning {
            self.turn_dry(kill);
        } else {
            (self.cut, self.cut_ph, self.dcut) = (kill, kill, 0.0);
        }
        if mode == TWIN {
            self.twin_trails(l, r, b, &tone_s, ms, ctx);
        } else {
            self.line_trails(l, r, b, &tone_s, mode, ms, ctx);
        }
        if self.turning {
            self.turn_line(out0);
        }
    }

    /// The eight types that play on one line (`dly_line_trails`).
    #[allow(clippy::too_many_arguments)]
    fn line_trails(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, tone_s: &ToneCfg, mode: u8, ms: f32, ctx: &BlockCtx) {
        let input_en = ctx.input_en;
        let (tl, tl_inv) = (ctx.time_lvl, ctx.time_lvl_inv);
        let len = self.len;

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

        let mut fb_tgt = b.p[1] as f32 * ((if mode == 5 { 0.50 } else { 0.96 }) / 127.0);
        let mix_tgt = b.p[2] as f32 * (1.00 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);
        let pingpong = mode == 1;
        let mut cut = self.cut;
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

        let (mut duck_g, duck_step) = self.duck(l, r, tone_s.dly_duck_cc, input_en, tl_inv);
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
            duck_g += duck_step;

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

            // Unity-slope tape / BBD saturation on wet/feedback path only (keeps LPF state unity-gain)
            let mut wl = lp_l;
            let mut wrs = lp_r;
            if mode == 0 || mode == 3 {
                wl = fast_tanh(wl * tl_inv) * tl;
                wrs = fast_tanh(wrs * tl_inv) * tl;
            }

            // Optional Low Cut (HPF) + High Cut (LPF) on the wet repeats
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

            let w_mix = mix * duck_g;
            cut += self.dcut;
            let dry_g = if input_en { 1.0 - cut } else { 1.0 };
            l[i] = dry_l * dry_g + wl * w_mix;
            r[i] = dry_r * dry_g + wrs * w_mix;

            wr += 1;
            if wr >= len {
                wr = 0;
            }
        }
        self.duck_gain = duck_g;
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

        self.rings(input_en, in_pk, wet_pk, dly_blocks, tl);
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
        assert_eq!(need_for_ms(time_ms(&FxBlock::new(0, [127, 0, 0, 0]))), 96_128);
        assert_eq!((t(TWIN, 0), t(TWIN, 127)), (20.0, 2000.0));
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
        assert_eq!(d.need(b.sub, time_ms(&b)), need_for_ms(time_ms(&b)));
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
        assert!(d.need(b.sub, time_ms(&b)) < (time_ms(&b) * 48.0) as u32); // sized for 300 ms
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

    #[test]
    fn dark_tape_and_bbd_keep_unity_dc_gain_and_decay_cleanly() {
        for mode in [0u8, 3u8] {
            // Single-repeat DC/LF gain check: fb=0, mix=100%, p3=0 (darkest tone).
            let b = FxBlock::new(mode, [10, 0, 127, 0]);
            let mut d = Delay::new();
            let tone = ToneCfg::default();
            let mut wet_peak = 0.0f32;
            for k in 0..400usize {
                let x = if k < 150 { 0.05f32 } else { 0.0 };
                let (mut l, mut r) = ([x; 48], [x; 48]);
                let dry = l;
                let ctx = BlockCtx::new(&dry);
                d.process(&mut l, &mut r, &b, &tone, None, &ctx);
                if k >= 200 {
                    for i in 0..48 {
                        wet_peak = wet_peak.max((l[i] - dry[i]).abs());
                    }
                }
            }
            assert!(
                wet_peak <= 0.052,
                "mode {mode} dark LPF boosted repeat above unity: wet_peak={wet_peak:.5} (in=0.05)"
            );
            assert!(wet_peak >= 0.035, "mode {mode} wet repeat missing: wet_peak={wet_peak:.5}");

            // Moderate feedback (60%) on dark BBD/Tape must produce a distinct second repeat and decay cleanly.
            let b_fb = FxBlock::new(mode, [10, 76, 127, 0]);
            let mut d_fb = Delay::new();
            let mut rep1_pk = 0.0f32;
            let mut rep2_pk = 0.0f32;
            let mut late_pk = 0.0f32;
            for k in 0..2000usize {
                let x = if k < 20 { 0.05f32 } else { 0.0 };
                let (mut l, mut r) = ([x; 48], [x; 48]);
                let dry = l;
                let ctx = BlockCtx::new(&dry);
                d_fb.process(&mut l, &mut r, &b_fb, &tone, None, &ctx);
                for i in 0..48 {
                    let w = (l[i] - dry[i]).abs();
                    if (50..110).contains(&k) {
                        rep1_pk = rep1_pk.max(w);
                    } else if (115..190).contains(&k) {
                        rep2_pk = rep2_pk.max(w);
                    } else if k >= 1600 {
                        late_pk = late_pk.max(w);
                    }
                }
            }
            assert!(rep1_pk > 0.015, "mode {mode} first repeat missing: rep1={rep1_pk:.5}");
            assert!(
                rep2_pk > rep1_pk * 0.20 && rep2_pk < rep1_pk * 0.85,
                "mode {mode} second repeat out of expected feedback range: rep1={rep1_pk:.5} rep2={rep2_pk:.5}"
            );
            assert!(
                late_pk < rep1_pk * 0.10,
                "mode {mode} dark feedback failed to decay: rep1={rep1_pk:.5} late={late_pk:.5}"
            );

            // Max feedback (127) across dark/bright tones and non-unity time_lvl must stay bounded
            // and quarter-level scaling must match normalized unity-level repeats.
            let (mut dark_unity_r1, mut dark_unity_r2) = (0.0f32, 0.0f32);
            for (ci, (tone_cc, tl)) in [(0u8, 1.0f32), (127u8, 1.0f32), (0u8, 0.25f32)].into_iter().enumerate() {
                let b_max = FxBlock::new(mode, [10, 127, 127, tone_cc]);
                let mut d_max = Delay::new();
                let (mut r1_pk, mut r2_pk) = (0.0f32, 0.0f32);
                let mut max_early = 0.0f32;
                let mut max_late = 0.0f32;
                for k in 0..6000usize {
                    let x = if k < 20 { 0.08 * tl } else { 0.0 };
                    let (mut l, mut r) = ([x; 48], [x; 48]);
                    let dry = l;
                    let mut ctx = BlockCtx::new(&dry);
                    ctx.time_lvl = tl;
                    ctx.time_lvl_inv = 1.0 / tl;
                    d_max.process(&mut l, &mut r, &b_max, &tone, None, &ctx);
                    for i in 0..48 {
                        let w = (l[i] - dry[i]).abs();
                        if (50..110).contains(&k) {
                            r1_pk = r1_pk.max(w);
                        } else if (115..190).contains(&k) {
                            r2_pk = r2_pk.max(w);
                        }
                        if (50..300).contains(&k) {
                            max_early = max_early.max(w);
                        } else if k >= 5500 {
                            max_late = max_late.max(w);
                        }
                    }
                }
                assert!(
                    max_early > 0.01 * tl && max_late < max_early * 0.5,
                    "mode {mode} tone={tone_cc} tl={tl} max feedback runaway: early={max_early:.5} late={max_late:.5}"
                );
                if ci == 0 {
                    dark_unity_r1 = r1_pk;
                    dark_unity_r2 = r2_pk;
                } else if ci == 2 {
                    let norm_r1 = r1_pk / tl;
                    let norm_r2 = r2_pk / tl;
                    assert!(
                        (norm_r1 - dark_unity_r1).abs() < 0.002 && (norm_r2 - dark_unity_r2).abs() < 0.002,
                        "mode {mode} quarter-level scaling mismatch: r1={norm_r1:.5} vs {dark_unity_r1:.5}, r2={norm_r2:.5} vs {dark_unity_r2:.5}"
                    );
                }
            }
        }
    }
}
