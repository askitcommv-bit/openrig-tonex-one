//! Reverb family (firmware `fx_process_reverb_trails`, fw v1.3.46): a stereo Freeverb-style tank
//! (4 damped combs + 2 allpasses per ear, half-float storage) with its own wet cuts and trails.
//!
//! Sub-models (`FxBlock::sub`):
//! 0 Hall, 1 Plate, 2 Spring, 3 Studio Room, 4 Ambient Shimmer (+1 octave fed back into the tank),
//! 5 Studio Plate, 6 Cloud (fw v1.3.53: the figure-of-eight tank of [`crate::dsp::plate`]),
//! 7 unnamed (the firmware runs it with the Hall settings).
//! Knobs: p0 Decay (comb feedback; Studio Plate / Cloud: the tank's decay), p1 Damping, p2 Mix
//! (0..78 %), p3 Stereo Width (Shimmer: shimmer amount; its width is fixed at 0.90).

use crate::block::{BlockCtx, FxBlock, ToneCfg};
use crate::dsp::delay::{wet_hi_cut_coef, wet_lo_cut_coef};
use crate::dsp::pitch::PitchVoice;
use crate::dsp::plate::{Plate, PlateMode};
use crate::math::{f_abs, f_to_q15, fast_tanh, fxs_ld, fxs_st, Buf, Fxs};

// Freeverb comb / allpass lengths tuned at 48 kHz (+ stereo spread 23).
const RC_L: [u16; 4] = [1215, 1293, 1390, 1476];
const RA_L: [u16; 2] = [605, 480];
const SPREAD: u16 = 23;
const SHIM_BUF_LEN: usize = 2048;
const SHIM_BUF_MASK: u32 = SHIM_BUF_LEN as u32 - 1;
const ZERO: Fxs = Fxs::ZERO;


/// One reverb's memory (`rev_tank_t`): shimmer ring + 8 combs + 4 allpasses (~30 KB).
struct Tank {
    shim_buf: Vec<i16>,
    /// L0..L3, R0..R3
    rc: [Vec<Fxs>; 8],
    /// L0, L1, R0, R1
    ra: [Vec<Fxs>; 4],
}

impl Tank {
    fn new() -> Self {
        let c = |n: u16| vec![ZERO; n as usize];
        Self {
            shim_buf: vec![0; SHIM_BUF_LEN],
            rc: [
                c(RC_L[0]),
                c(RC_L[1]),
                c(RC_L[2]),
                c(RC_L[3]),
                c(RC_L[0] + SPREAD),
                c(RC_L[1] + SPREAD),
                c(RC_L[2] + SPREAD),
                c(RC_L[3] + SPREAD),
            ],
            ra: [c(RA_L[0]), c(RA_L[1]), c(RA_L[0] + SPREAD), c(RA_L[1] + SPREAD)],
        }
    }

    fn clear(&mut self) {
        self.shim_buf.fill(0);
        for b in self.rc.iter_mut().chain(self.ra.iter_mut()) {
            b.fill(ZERO);
        }
    }
}

/// `rev_comb` (the C signature, argument for argument)
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn comb(buf: &mut [Fxs], len: u16, idx: &mut u16, filt: &mut f32, input: f32, fb: f32, damp1: f32, damp2: f32) -> f32 {
    let mut k = *idx;
    if k >= len {
        k = 0;
    }
    let Some(cell) = buf.get_mut(k as usize) else { return 0.0 };
    let out = fxs_ld(*cell);
    let f = out * damp2 + *filt * damp1;
    *filt = f;
    *cell = fxs_st(input + f * fb);
    k += 1;
    if k >= len {
        k = 0;
    }
    *idx = k;
    out
}

/// `rev_allpass`
#[inline(always)]
fn allpass(buf: &mut [Fxs], len: u16, idx: &mut u16, input: f32, coef: f32) -> f32 {
    let mut k = *idx;
    if k >= len {
        k = 0;
    }
    let Some(cell) = buf.get_mut(k as usize) else { return 0.0 };
    let bufout = fxs_ld(*cell);
    let out = -input + bufout;
    *cell = fxs_st(input + bufout * coef);
    k += 1;
    if k >= len {
        k = 0;
    }
    *idx = k;
    out
}

/// The per-instance state (`rev_inst_t` without the tank pointer).
#[derive(Clone, Copy, Default)]
struct RevState {
    rc_i: [u16; 8],
    rc_f: [f32; 8],
    ra_i: [u16; 4],
    shim_wr: u32,
    shim_v: PitchVoice,
    shim_lp: f32,
    shim_dc_x: f32,
    shim_dc_y: f32,
    hp_l: f32,
    hp_r: f32,
    hc_l: f32,
    hc_r: f32,
    mix_slew: f32,
    trail_out: f32,
    drain_blocks: u32,
    trails_age: u32,
    clear_req: bool,
}

/// One reverb instance with its own tank.
pub struct Reverb {
    t: Tank,
    /// Studio Plate / Cloud's tank (the firmware shares the Freeverb tank's memory; here it has
    /// its own, and behaves the same: either tank starts silent when the other was in use).
    pl: Plate,
    s: RevState,
    cut_cc: (u8, u8),
    lo_c: f32,
    hi_c: f32,
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}

impl Reverb {
    /// Allocates the tank (~30 KB), silent.
    pub fn new() -> Self {
        Self { t: Tank::new(), pl: Plate::new(), s: RevState::default(), cut_cc: (0, 127), lo_c: 0.0, hi_c: 1.0 }
    }

    /// What `fx_reset_state` does for this instance: silent tank, zeroed state.
    pub fn reset(&mut self) {
        self.t.clear();
        self.pl.reset();
        self.s = RevState::default();
    }

    /// True while the tail is still ringing (firmware `fx_reverb_has_tail`).
    pub fn has_tail(&self) -> bool {
        self.s.drain_blocks > 0
    }

    /// Wipe the tank on the next `process` (enable rising edge, sub-model change;
    /// `fx_reverb_request_clear`).
    pub fn request_clear(&mut self) {
        self.s.clear_req = true;
    }

    fn update_cuts(&mut self, tone: &ToneCfg) {
        let t = tone.sanitized();
        let cc = (t.rev_lo_cc, t.rev_hi_cc);
        if cc != self.cut_cc {
            self.cut_cc = cc;
            self.lo_c = wet_lo_cut_coef(cc.0);
            self.hi_c = wet_hi_cut_coef(cc.1);
        }
    }

    /// One 48-sample block (`fx_process_reverb_trails`). Adds the wet signal to `l` / `r`;
    /// `ctx.input_en == false` lets the tail ring out with no new input.
    #[allow(clippy::needless_range_loop)] // comb c indexes four parallel arrays, as in the C
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, tone: &ToneCfg, ctx: &BlockCtx) {
        self.update_cuts(tone);
        if self.s.clear_req {
            self.reset(); // rev_clear_inst: tank and state
        }
        let input_en = ctx.input_en;
        if !input_en && self.s.drain_blocks == 0 {
            return;
        }
        let (tl, tl_inv) = (ctx.time_lvl, ctx.time_lvl_inv);

        let mode = b.sub & 7;
        match mode {
            5 => return self.process_plate(l, r, b, input_en, tl, PlateMode::Plate),
            6 => return self.process_plate(l, r, b, input_en, tl, PlateMode::Cloud),
            7 => {
                let iv = tone.shimmer_interval();
                return self.process_plate_shimmer(l, r, b, input_en, tl, iv);
            }
            _ => {}
        }
        if self.pl.mode() != PlateMode::None {
            self.reset(); // back from the plate / cloud tank: start the combs clean
        }
        // Comb lengths & diffusion per architecture
        let mut cl: [u16; 8] = [
            RC_L[0],
            RC_L[1],
            RC_L[2],
            RC_L[3],
            RC_L[0] + SPREAD,
            RC_L[1] + SPREAD,
            RC_L[2] + SPREAD,
            RC_L[3] + SPREAD,
        ];
        let mut fb_min = 0.55f32;
        let mut fb_span = 0.39f32;
        let mut ap_c = 0.50f32;
        let mut damp_off = 0.12f32;

        if mode == 1 {
            // Plate: dense bright metallic tail
            cl = [860, 950, 1040, 1130, 883, 973, 1063, 1153];
            ap_c = 0.62;
            damp_off = 0.04;
            fb_min = 0.60;
            fb_span = 0.35;
        } else if mode == 2 {
            // Spring: bouncy short tank
            cl = [420, 510, 640, 790, 439, 529, 659, 809];
            ap_c = 0.68;
            fb_min = 0.50;
            fb_span = 0.40;
        } else if mode == 3 {
            // Studio Room
            cl = [540, 620, 710, 810, 563, 643, 733, 833];
            fb_min = 0.42;
            fb_span = 0.36;
        } else if mode == 4 {
            // Ambient Shimmer
            fb_min = 0.56;
            fb_span = 0.28;
            damp_off = 0.14;
        }
        let ra_len = [RA_L[0], RA_L[1], RA_L[0] + SPREAD, RA_L[1] + SPREAD];

        let fb = fb_min + (b.p[0] as f32 * (fb_span / 127.0));
        let mut damp1 = damp_off + (b.p[1] as f32 * (0.68 / 127.0));
        if damp1 > 0.88 {
            damp1 = 0.88;
        }
        let damp2 = 1.0 - damp1;
        let mix_tgt = b.p[2] as f32 * (0.78 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);
        let width = if mode == 4 { 0.90 } else { 0.5 + p3 * 0.5 };
        let shim_amt = if mode == 4 { 0.12 + p3 * 0.42 } else { 0.0 };

        let s = &mut self.s;
        let t = &mut self.t;
        let mut mix = s.mix_slew;
        let mut swr = s.shim_wr;
        let (mut slp, mut sdx, mut sdy) = (s.shim_lp, s.shim_dc_x, s.shim_dc_y);
        let (mut rhp_l, mut rhp_r) = (s.hp_l, s.hp_r);
        let (mut rhc_l, mut rhc_r) = (s.hc_l, s.hc_r);
        let (rlo_c, rhi_c) = (self.lo_c, self.hi_c);
        let mut to = s.trail_out;
        let fading = !input_en && s.trails_age >= 9_800;
        let to_tgt = if fading { 1.0f32 } else { 0.0 };
        let to_step = if fading { 1.0 / (200.0 * 48.0) } else { 1.0 / (6.0 * 48.0) };
        let mut in_pk = 0.0f32;
        let mut wet_pk = 0.0f32;

        for i in 0..48 {
            mix += 0.008 * (mix_tgt - mix);
            let wet1 = mix * (0.5 * width + 0.5);
            let wet2 = mix * (0.5 * (1.0 - width));

            let mut input = if input_en { 0.25 * (l[i] + r[i]) } else { 0.0 };
            if input_en {
                let ai = f_abs(input);
                if ai > in_pk {
                    in_pk = ai;
                }
            }
            let mut oct_out = 0.0f32;
            if mode == 4 {
                // +1 octave of the tail (SOLA phase-locked), DC block + warm LPF
                let raw_oct = s.shim_v.step(&t.shim_buf, SHIM_BUF_MASK, swr, 1024.0, 2.0);
                let hp = 0.985 * (sdy + raw_oct - sdx);
                sdx = raw_oct;
                sdy = hp;
                slp += 0.36 * (hp - slp);
                oct_out = fast_tanh(slp * tl_inv) * tl;
                input += oct_out * shim_amt * 0.14;
            }

            let mut out_l = 0.0f32;
            for c in 0..4 {
                out_l += comb(&mut t.rc[c], cl[c], &mut s.rc_i[c], &mut s.rc_f[c], input, fb, damp1, damp2);
            }
            out_l = allpass(&mut t.ra[0], ra_len[0], &mut s.ra_i[0], out_l, ap_c);
            out_l = allpass(&mut t.ra[1], ra_len[1], &mut s.ra_i[1], out_l, ap_c);

            let mut out_r = 0.0f32;
            for c in 4..8 {
                out_r += comb(&mut t.rc[c], cl[c], &mut s.rc_i[c], &mut s.rc_f[c], input, fb, damp1, damp2);
            }
            out_r = allpass(&mut t.ra[2], ra_len[2], &mut s.ra_i[2], out_r, ap_c);
            out_r = allpass(&mut t.ra[3], ra_len[3], &mut s.ra_i[3], out_r, ap_c);

            if mode == 4 {
                // Normalise the comb sum (0.20x) before storing into the shimmer pitch ring
                if let Some(cell) = t.shim_buf.get_mut((swr & SHIM_BUF_MASK) as usize) {
                    *cell = f_to_q15(0.20 * (out_l + out_r));
                }
                swr = swr.wrapping_add(1);
            }

            let mut wl = out_l * wet1 + out_r * wet2 + oct_out * (mix * shim_amt * 0.45);
            let mut wr = out_r * wet1 + out_l * wet2 + oct_out * (mix * shim_amt * 0.45);
            if rlo_c > 0.0 {
                rhp_l += rlo_c * (wl - rhp_l);
                wl -= rhp_l;
                rhp_r += rlo_c * (wr - rhp_r);
                wr -= rhp_r;
            }
            if rhi_c < 0.999 {
                rhc_l += rhi_c * (wl - rhc_l);
                wl = rhc_l;
                rhc_r += rhi_c * (wr - rhc_r);
                wr = rhc_r;
            }
            let al = f_abs(wl);
            let ar = f_abs(wr);
            if al > wet_pk {
                wet_pk = al;
            }
            if ar > wet_pk {
                wet_pk = ar;
            }
            let tf = trail_fade_step(&mut to, to_tgt, to_step);
            if tf < 1.0 {
                wl *= tf;
                wr *= tf;
            }

            l[i] += wl;
            r[i] += wr;
        }
        s.mix_slew = mix;
        s.trail_out = to;
        s.shim_wr = swr;
        s.shim_lp = slp;
        s.shim_dc_x = sdx;
        s.shim_dc_y = sdy;
        s.hp_l = rhp_l;
        s.hp_r = rhp_r;
        s.hc_l = rhc_l;
        s.hc_r = rhc_r;
        s.track_tail(in_pk, wet_pk, input_en, tl);
    }

    /// Reverb models 5 Studio Plate and 6 Cloud (`rev_plate_block`): the figure-of-eight tank,
    /// then mix, width and what every type does ([`Reverb::finish`]).
    fn process_plate(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, input_en: bool, tl: f32, mode: PlateMode) {
        self.plate_inner(l, r, b, input_en, tl, mode, 0);
    }

    /// Reverb model 7 Shimmer Plate: p3 is the shifted share (width stays full), `interval`
    /// the preset's ([`crate::block::ToneCfg::shimmer_interval`]).
    fn process_plate_shimmer(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, input_en: bool, tl: f32, interval: u8) {
        self.plate_inner(l, r, b, input_en, tl, PlateMode::Shimmer, interval);
    }

    #[allow(clippy::too_many_arguments)]
    fn plate_inner(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, input_en: bool, tl: f32, mode: PlateMode, interval: u8) {
        let shimmer = mode == PlateMode::Shimmer;
        let mut input = [0.0f32; 48];
        let mut in_pk = 0.0f32;
        for i in 0..48 {
            let x = if input_en { 0.25 * (l[i] + r[i]) } else { 0.0 };
            input[i] = x;
            in_pk = in_pk.max(f_abs(x));
        }
        let (mut wl, mut wr) = ([0.0f32; 48], [0.0f32; 48]);
        let amt = if shimmer { b.p[3] as f32 * (1.0 / 127.0) } else { 0.0 };
        self.pl.block(mode, &input, &mut wl, &mut wr, b.p[0] as f32 * (1.0 / 127.0), b.p[1] as f32 * (1.0 / 127.0), amt, interval);

        let mix_tgt = b.p[2] as f32 * (0.78 / 127.0);
        let width = if shimmer { 1.0 } else { 0.5 + b.p[3] as f32 * (0.5 / 127.0) };
        let mut mix = self.s.mix_slew;
        for i in 0..48 {
            mix += 0.008 * (mix_tgt - mix);
            let (w1, w2) = (mix * (0.5 * width + 0.5), mix * (0.5 * (1.0 - width)));
            let (yl, yr) = (wl[i], wr[i]);
            wl[i] = yl * w1 + yr * w2;
            wr[i] = yr * w1 + yl * w2;
        }
        self.s.mix_slew = mix;
        self.finish(l, r, &wl, &wr, in_pk, input_en, tl);
    }

    /// The wet signal's Low / High Cuts, added to the dry signal, and the tail tracking
    /// (`rev_finish`).
    #[allow(clippy::too_many_arguments)]
    fn finish(&mut self, l: &mut Buf, r: &mut Buf, wbl: &[f32; 48], wbr: &[f32; 48], in_pk: f32, input_en: bool, tl: f32) {
        let s = &mut self.s;
        let (rlo_c, rhi_c) = (self.lo_c, self.hi_c);
        let mut to = s.trail_out;
        let fading = !input_en && s.trails_age >= 9_800;
        let to_tgt = if fading { 1.0f32 } else { 0.0 };
        let to_step = if fading { 1.0 / (200.0 * 48.0) } else { 1.0 / (6.0 * 48.0) };
        let mut wet_pk = 0.0f32;
        for i in 0..48 {
            let (mut wl, mut wr) = (wbl[i], wbr[i]);
            if rlo_c > 0.0 {
                s.hp_l += rlo_c * (wl - s.hp_l);
                wl -= s.hp_l;
                s.hp_r += rlo_c * (wr - s.hp_r);
                wr -= s.hp_r;
            }
            if rhi_c < 0.999 {
                s.hc_l += rhi_c * (wl - s.hc_l);
                wl = s.hc_l;
                s.hc_r += rhi_c * (wr - s.hc_r);
                wr = s.hc_r;
            }
            wet_pk = wet_pk.max(f_abs(wl)).max(f_abs(wr));
            let tf = trail_fade_step(&mut to, to_tgt, to_step);
            if tf < 1.0 {
                wl *= tf;
                wr *= tf;
            }
            l[i] += wl;
            r[i] += wr;
        }
        s.trail_out = to;
        s.track_tail(in_pk, wet_pk, input_en, tl);
    }
}

#[inline(always)]
fn trail_fade_step(to: &mut f32, to_tgt: f32, to_step: f32) -> f32 {
    if *to != to_tgt {
        if *to < to_tgt {
            *to = (*to + to_step).min(to_tgt);
        } else {
            *to = (*to - to_step).max(to_tgt);
        }
    }
    if *to > 0.0 {
        let t = 1.0 - *to;
        t * t * (3.0 - 2.0 * t)
    } else {
        1.0
    }
}

impl RevState {
    /// Whether a tail still rings (the end of `rev_finish`).
    fn track_tail(&mut self, in_pk: f32, wet_pk: f32, input_en: bool, tl: f32) {
        let s = self;
        if input_en {
            s.trails_age = 0;
            if in_pk > 0.0003 * tl || wet_pk > 0.0003 * tl {
                s.drain_blocks = 180;
            } else if s.drain_blocks > 0 {
                s.drain_blocks -= 1;
            }
        } else {
            s.trails_age = s.trails_age.wrapping_add(1);
            if s.trails_age >= 10_000 {
                s.drain_blocks = 0;
                s.clear_req = true;
            } else if wet_pk > 0.0003 * tl {
                s.drain_blocks = 150;
            } else if s.drain_blocks > 0 {
                s.drain_blocks -= 1;
                if s.drain_blocks == 0 && s.trail_out > 0.0 {
                    s.clear_req = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Energy near `f` Hz (the strongest of f -1 %, f, f +1 %) by Goertzel.
    fn tone_energy(w: &[f32], f: f64) -> f64 {
        (-1..=1)
            .map(|k| {
                let c = 2.0 * (2.0 * std::f64::consts::PI * f * (1.0 + 0.01 * k as f64) / 48_000.0).cos();
                let (mut s1, mut s2) = (0.0f64, 0.0f64);
                for &x in w {
                    let s0 = x as f64 + c * s1 - s2;
                    s2 = s1;
                    s1 = s0;
                }
                s1 * s1 + s2 * s2 - c * s1 * s2
            })
            .fold(0.0, f64::max)
    }

    /// The wet tail (1.0..2.5 s) of a 0.5 s 220 Hz note into Shimmer Plate.
    fn shimmer_tail(interval: u8, shimmer: u8) -> Vec<f32> {
        let b = FxBlock::new(7, [110, 30, 127, shimmer]);
        let mut tone = ToneCfg::default();
        tone.set_shimmer_interval(interval);
        let mut rv = Reverb::new();
        let mut out = Vec::new();
        for k in 0..2500usize {
            let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
            for i in 0..48 {
                let t = (k * 48 + i) as f32 / 48_000.0;
                let x = if t < 0.5 { 0.4 * (2.0 * std::f32::consts::PI * 220.0 * t).sin() } else { 0.0 };
                l[i] = x;
                r[i] = x;
            }
            let dry = l;
            rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
            if k >= 1000 {
                out.extend(l.iter().zip(dry.iter()).map(|(y, d)| y - d));
            }
        }
        out
    }

    #[test]
    fn shimmer_plate_climbs_by_the_presets_interval() {
        for (iv, f) in [(0u8, 440.0), (1, 329.6), (2, 440.0), (2, 329.6), (3, 110.0)] {
            let on = shimmer_tail(iv, 127);
            let off = shimmer_tail(iv, 0);
            let r_on = tone_energy(&on, f) / tone_energy(&on, 220.0);
            let r_off = tone_energy(&off, f) / tone_energy(&off, 220.0);
            let gain_db = 10.0 * (r_on / r_off).log10();
            assert!(gain_db > 20.0, "interval {iv}, {f} Hz: +{gain_db:.1} dB");
            assert!(10.0 * r_on.log10() > -20.0, "interval {iv}, {f} Hz: {:.1} dB under the note", 10.0 * r_on.log10());
        }
    }

    #[test]
    fn shimmer_plate_at_full_decay_never_runs_away() {
        for iv in 0..4u8 {
            let b = FxBlock::new(7, [127, 0, 127, 127]);
            let mut tone = ToneCfg::default();
            tone.set_shimmer_interval(iv);
            let mut rv = Reverb::new();
            let mut lv = [0.0f64; 3];
            let mut peak = 0.0f32;
            let mut seed = 11u32;
            for k in 0..(40 * 1000usize) {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                for i in 0..48 {
                    if k * 48 + i < 9600 {
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        let x = 0.3 * ((seed >> 16) as f32 / 32_768.0 - 1.0);
                        l[i] = x;
                        r[i] = x;
                    }
                }
                let dry = l;
                rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
                let slot = match k / 1000 {
                    1 => 0,
                    19 => 1,
                    39 => 2,
                    _ => usize::MAX,
                };
                for i in 0..48 {
                    let w = l[i] - dry[i];
                    assert!(w.is_finite());
                    peak = peak.max(w.abs());
                    if slot != usize::MAX {
                        lv[slot] += (w * w) as f64;
                    }
                }
            }
            assert!(peak < 3.0, "interval {iv}: peak {peak}");
            assert!(lv[2] < lv[1] && lv[1] < 4.0 * lv[0], "interval {iv}: {lv:?} (1-2 s, 19-20 s, 39-40 s)");
        }
    }

    #[test]
    fn clear_and_tail() {
        let b = FxBlock::new(0, [100, 50, 100, 64]);
        let tone = ToneCfg::default();
        let dry = [0.0f32; 48];
        let mut rv = Reverb::new();
        let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
        l[0] = 0.8;
        r[0] = 0.8;
        rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
        assert!(rv.has_tail());
        let mut ctx = BlockCtx::new(&dry);
        ctx.input_en = false;
        let mut n = 0;
        while rv.has_tail() && n < 20_000 {
            let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
            rv.process(&mut l, &mut r, &b, &tone, &ctx);
            n += 1;
        }
        assert!(n > 150 && n < 20_000, "{n}");
        rv.request_clear();
        let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
        rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
        assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0));
    }

    #[test]
    fn pitch_voice_unison_holds() {
        let buf = vec![0i16; 2048];
        let mut v = PitchVoice::default();
        assert_eq!(v.step(&buf, 2047, 0, 1024.0, 1.0), 0.0);
        assert!(v.inited && v.dir_up && v.ph == 0.5);
    }

    #[test]
    fn trails_10s_cap_fades_smoothly_to_zero() {
        // 1. Natural 10 s cap on Cloud (sub 6, exercises `Reverb::finish` path).
        {
            let b = FxBlock::new(6, [127, 0, 127, 127]);
            let tone = ToneCfg::default();
            let mut rv = Reverb::new();
            let mut seed = 42u32;
            for _ in 0..400 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                for i in 0..48 {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let x = 0.45 * ((seed >> 16) as f32 / 32_768.0 - 1.0);
                    l[i] = x;
                    r[i] = x;
                }
                let dry = l;
                rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
            }
            let dry = [0.0f32; 48];
            let mut ctx = BlockCtx::new(&dry);
            ctx.input_en = false;
            let mut pk_pre_fade = 0.0f32;
            let mut last_sample_pk = 0.0f32;
            let mut prev = 0.0f32;
            let mut max_cutoff_jump = 0.0f32;
            let mut n = 0usize;
            while rv.has_tail() && n < 10_500 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b, &tone, &ctx);
                let blk_pk = l.iter().chain(r.iter()).fold(0.0f32, |m, &x| m.max(x.abs()));
                if (9750..9800).contains(&n) {
                    pk_pre_fade = pk_pre_fade.max(blk_pk);
                }
                if n >= 9995 {
                    for &s in &l {
                        max_cutoff_jump = max_cutoff_jump.max((s - prev).abs());
                        prev = s;
                    }
                } else {
                    prev = l[47];
                }
                last_sample_pk = l[47].abs().max(r[47].abs());
                n += 1;
            }
            assert!(!rv.has_tail(), "Cloud: tail never stopped");
            assert_eq!(n, 10_000, "Cloud: expected exact 10 s cap at 10000 blocks, got {n}");
            assert!(pk_pre_fade > 0.005, "Cloud: tail died before 9.8 s (pk={pk_pre_fade})");
            assert_eq!(last_sample_pk, 0.0, "Cloud: final sample at 10 s cap was not silent ({last_sample_pk})");
            assert!(max_cutoff_jump < 1e-4, "Cloud: step jump at 10 s cutoff ({max_cutoff_jump})");
            assert!(rv.s.clear_req, "Cloud: clear_req not armed at 10 s cap");

            // Post-cap re-enable with silent input must wipe the tank (zero ghost tail!).
            let mut ghost_pk = 0.0f32;
            for _ in 0..20 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
                ghost_pk = l.iter().chain(r.iter()).fold(ghost_pk, |m, &x| m.max(x.abs()));
            }
            assert_eq!(ghost_pk, 0.0, "Cloud: ghost tail leaked on post-cap re-enable ({ghost_pk})");
            assert_eq!(rv.s.trail_out, 0.0, "Cloud: trail_out not reset after post-cap clear");
        }

        // 1b. Quiet Cloud tail at Mix=1 must still reach terminal clear and never leak when re-enabled at Mix=127.
        {
            let b_quiet = FxBlock::new(6, [127, 0, 1, 127]);
            let b_loud = FxBlock::new(6, [127, 0, 127, 127]);
            let tone = ToneCfg::default();
            let mut rv = Reverb::new();
            for k in 0..400usize {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                for i in 0..48 {
                    let t = (k * 48 + i) as f32 * (2.0 * std::f32::consts::PI * 110.0 / 48_000.0);
                    let x = 0.03 * t.sin();
                    l[i] = x;
                    r[i] = x;
                }
                let dry = l;
                rv.process(&mut l, &mut r, &b_quiet, &tone, &BlockCtx::new(&dry));
            }
            let dry = [0.0f32; 48];
            let mut ctx = BlockCtx::new(&dry);
            ctx.input_en = false;
            let mut n = 0usize;
            while rv.has_tail() && n < 10_500 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b_quiet, &tone, &ctx);
                n += 1;
            }
            assert!(!rv.has_tail() && n <= 10_000, "Quiet Cloud tail did not stop by 10 s ({n})");
            assert!(rv.s.clear_req, "Quiet Cloud tail escaped clear_req (n={n}, to={})", rv.s.trail_out);
            let mut ghost_pk = 0.0f32;
            for _ in 0..20 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b_loud, &tone, &BlockCtx::new(&dry));
                ghost_pk = l.iter().chain(r.iter()).fold(ghost_pk, |m, &x| m.max(x.abs()));
            }
            assert_eq!(ghost_pk, 0.0, "Quiet Cloud tail leaked on Mix=127 re-enable ({ghost_pk})");
        }

        // 2. Freeverb Hall (sub 0, exercises `Reverb::process` path directly at 9.75..10.0 s).
        {
            let b = FxBlock::new(0, [127, 0, 127, 127]);
            let tone = ToneCfg::default();
            let mut rv = Reverb::new();
            let mut seed = 99u32;
            for _ in 0..300 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                for i in 0..48 {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let x = 0.45 * ((seed >> 16) as f32 / 32_768.0 - 1.0);
                    l[i] = x;
                    r[i] = x;
                }
                let dry = l;
                rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
            }
            rv.s.trails_age = 9_750;
            let dry = [0.0f32; 48];
            let mut ctx = BlockCtx::new(&dry);
            ctx.input_en = false;
            let mut pk_pre_fade = 0.0f32;
            let mut pk_last_2ms = 0.0f32;
            let mut last_sample_pk = 0.0f32;
            let mut prev = 0.0f32;
            let mut max_cutoff_jump = 0.0f32;
            let mut n = 0usize;
            while rv.has_tail() && n < 400 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b, &tone, &ctx);
                let blk_pk = l.iter().chain(r.iter()).fold(0.0f32, |m, &x| m.max(x.abs()));
                if n < 50 {
                    pk_pre_fade = pk_pre_fade.max(blk_pk);
                }
                if n >= 248 {
                    pk_last_2ms = pk_last_2ms.max(blk_pk);
                }
                if n >= 249 {
                    for &s in &l {
                        max_cutoff_jump = max_cutoff_jump.max((s - prev).abs());
                        prev = s;
                    }
                } else {
                    prev = l[47];
                }
                last_sample_pk = l[47].abs().max(r[47].abs());
                n += 1;
            }
            assert!(!rv.has_tail(), "Freeverb: tail never stopped");
            assert_eq!(n, 250, "Freeverb: expected exact cap 250 blocks after age=9750, got {n}");
            assert!(pk_pre_fade > 0.01, "Freeverb: tail missing before fade (pk={pk_pre_fade})");
            assert!(
                pk_last_2ms < pk_pre_fade * 0.01,
                "Freeverb: tail did not fade cleanly before cap (pre={pk_pre_fade}, last2ms={pk_last_2ms})"
            );
            assert_eq!(last_sample_pk, 0.0, "Freeverb: final sample at 10 s cap was not silent ({last_sample_pk})");
            assert!(max_cutoff_jump < 1e-4, "Freeverb: step jump at 10 s cutoff ({max_cutoff_jump})");
            assert!(rv.s.clear_req, "Freeverb: clear_req not armed at 10 s cap");

            // Post-cap re-enable with silent input must emit exact silence (no ghost tail).
            let mut ghost_pk = 0.0f32;
            for _ in 0..20 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
                ghost_pk = l.iter().chain(r.iter()).fold(ghost_pk, |m, &x| m.max(x.abs()));
            }
            assert_eq!(ghost_pk, 0.0, "Freeverb: ghost tail leaked on post-cap re-enable ({ghost_pk})");
            assert_eq!(rv.s.trail_out, 0.0, "Freeverb: trail_out not reset after post-cap clear");

            // Mid-fade re-enable (~9900 ms, before cap) smoothly recovers live tail without clearing.
            let mut rv2 = Reverb::new();
            let mut seed2 = 123u32;
            for _ in 0..300 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                for i in 0..48 {
                    seed2 = seed2.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let x = 0.45 * ((seed2 >> 16) as f32 / 32_768.0 - 1.0);
                    l[i] = x;
                    r[i] = x;
                }
                let dry2 = l;
                rv2.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry2));
            }
            rv2.s.trails_age = 9_800;
            for _ in 0..100 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv2.process(&mut l, &mut r, &b, &tone, &ctx);
            }
            assert!(rv2.s.trail_out > 0.45 && rv2.s.trail_out < 0.55);
            assert!(!rv2.s.clear_req);
            let mut rec_pk = 0.0f32;
            for _ in 0..10 {
                let (mut l, mut r) = ([0.0f32; 48], [0.0f32; 48]);
                rv2.process(&mut l, &mut r, &b, &tone, &BlockCtx::new(&dry));
                rec_pk = l.iter().chain(r.iter()).fold(rec_pk, |m, &x| m.max(x.abs()));
            }
            assert_eq!(rv2.s.trail_out, 0.0, "Freeverb: mid-fade trail_out did not recover");
            assert!(rec_pk > 0.01, "Freeverb: live tail lost on mid-fade recovery ({rec_pk})");
        }
    }
}
