//! Extended FX family (`FXCAT_EXT = 15`): Attack Doubler (`sub = 7`, firmware `fx_v16_process_doubler`).
//! Sub-models 0..6 remain pass-through in `openrig-fx` until ported individually.

use crate::block::{BlockCtx, FxBlock};
use crate::math::Buf;

const DBL_BLOCK: usize = 32;
const DBL_RING_BLOCKS: usize = 100;
const DBL_RING_SIZE: usize = DBL_RING_BLOCKS * DBL_BLOCK;
const DBL_XFADE_LEN: i32 = 384;
const DBL_INV_XFADE: f32 = 1.0 / 384.0;
const DBL_PRE_ATTACK: i32 = 96;
const DBL_RISE_BLOCKS: i32 = 2;
const DBL_DECAY_BLOCKS: i32 = 60;
const DBL_HOLDOFF_BLOCKS: i32 = 150;
const DBL_NO_CROSS: i16 = -10_000;
const DBL_GAIN_SMOOTH: f32 = 0.0014;
const DBL_POWER_FLOOR: f32 = 3.162e-6;
const DBL_RISE_ALPHA: f32 = 0.9794;
const DBL_FALL_ALPHA: f32 = 0.9998;
const DBL_THRESHOLD: f32 = 0.3;
const DBL_MIN_WIN_MS: f32 = 2.5;
const DBL_BACK_MS: f32 = 4.5;
const DBL_FWD_MS: f32 = 4.5;
const DBL_ENV_DEPTH: f32 = 0.5;
const DBL_MAX_DELAY_MS: f32 = 64.0;

const DBL_GF: [f32; 7] = [
    0.001_307_286_3, 0.002_611_164_2, 0.005_208_762_5, 0.010_363_825,
    0.020_517_242,   0.040_226_43,    0.040_226_43,
];
const DBL_AF: [f32; 7] = [
    0.997_385_43, 0.994_777_67, 0.989_582_47, 0.979_272_35,
    0.958_965_52, 0.919_547_14, 0.919_547_14,
];
const DBL_GS: [f32; 7] = [
    0.000_327_142_23, 0.000_654_070_6, 0.001_307_286_3, 0.002_611_164_2,
    0.005_208_762_5,  0.010_363_825,   0.010_363_825,
];
const DBL_AS: [f32; 7] = [
    0.999_345_72, 0.998_691_86, 0.997_385_43, 0.994_777_67,
    0.989_582_47, 0.979_272_35, 0.979_272_35,
];

#[inline(always)]
fn v16_san(x: f32) -> f32 {
    let exp = x.to_bits() & 0x7F80_0000;
    if exp == 0x7F80_0000 || exp == 0 {
        return 0.0;
    }
    if x > 32.0 {
        return 32.0;
    }
    if x < -32.0 {
        return -32.0;
    }
    x
}

#[inline(always)]
fn v16_flush_denorm(x: f32) -> f32 {
    let exp = x.to_bits() & 0x7F80_0000;
    if exp == 0x7F80_0000 || exp == 0 || x.abs() < 1e-24 {
        0.0
    } else {
        x
    }
}

#[inline(always)]
fn v16_exp2(p: f32) -> f32 {
    let mut ip = p as i32;
    if p < ip as f32 {
        ip -= 1;
    }
    let fp = p - ip as f32;
    let m = 1.0 + fp * (0.693_147_2 + fp * (0.240_226_51 + fp * (0.055_504_11 + fp * 0.009_618_13)));
    let exp = ip + 127;
    if exp < 1 {
        return 0.0;
    }
    let exp = exp.min(250) as u32;
    m * f32::from_bits(exp << 23)
}

#[inline(always)]
fn imod(v: i32, m: i32) -> i32 {
    let r = v % m;
    if r < 0 { r + m } else { r }
}

#[inline(always)]
fn dbl_rand_u01(rng: &mut u32) -> f32 {
    let mut s = *rng;
    if s == 0 {
        s = 0x6D2B_79F5;
    }
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    *rng = s;
    (s >> 8) as f32 * (1.0 / 16_777_216.0)
}

#[derive(Clone, Debug)]
struct AttackDoubler {
    inited: bool,
    holdoff: i32,
    power_env: f32,
    hb_s1: [f32; 6],
    hb_s2: [f32; 6],
    hb_s3: [f32; 6],
    sm_zf: [f32; 7],
    sm_zs: [f32; 7],
    delay_rng: u32,
    gain_rng: u32,
    fx_gain_cur: f32,
    last_cross_neg: i16,
    prev_sample: f32,
    write_pos: i32,
    write_blk: i32,
    pos_dist: i32,
    cur_delay_samples: i32,
    old_delay_samples: i32,
    crossfading: bool,
    xfade_pos: i32,
    target_off_samp: i32,
    last_sel_blk: i32,
    prev_tap_pos: i32,
    gain_countdown: i32,
    env_blocks_left: i32,
    env_cur: f32,
    rise_step: f32,
    decay_step: f32,
    env_sample: f32,
    env_sample_step: f32,
    env_samples_left: i32,
    stage_pos: usize,
    stage_clean: [f32; DBL_BLOCK],
    stage_audio: [f32; DBL_BLOCK],
    cross_off: [i16; DBL_RING_BLOCKS],
    cross_dist: [i32; DBL_RING_BLOCKS],
    ring: [f32; DBL_RING_SIZE],
}

impl AttackDoubler {
    fn new() -> Box<Self> {
        Box::new(Self {
            inited: false,
            holdoff: 0,
            power_env: 0.0,
            hb_s1: [0.0; 6],
            hb_s2: [0.0; 6],
            hb_s3: [0.0; 6],
            sm_zf: [0.0; 7],
            sm_zs: [0.0; 7],
            delay_rng: 0x6D2B_79F5,
            gain_rng: 0x9E37_79B9,
            fx_gain_cur: 1.0,
            last_cross_neg: DBL_NO_CROSS,
            prev_sample: 0.0,
            write_pos: 0,
            write_blk: 0,
            pos_dist: 0,
            cur_delay_samples: 48,
            old_delay_samples: 48,
            crossfading: false,
            xfade_pos: 0,
            target_off_samp: 10,
            last_sel_blk: -1,
            prev_tap_pos: 0,
            gain_countdown: 0,
            env_blocks_left: -1,
            env_cur: 1.0,
            rise_step: 0.0,
            decay_step: 0.0,
            env_sample: 1.0,
            env_sample_step: 0.0,
            env_samples_left: 0,
            stage_pos: 0,
            stage_clean: [0.0; DBL_BLOCK],
            stage_audio: [0.0; DBL_BLOCK],
            cross_off: [DBL_NO_CROSS; DBL_RING_BLOCKS],
            cross_dist: [0; DBL_RING_BLOCKS],
            ring: [0.0; DBL_RING_SIZE],
        })
    }

    fn reset(&mut self) {
        self.inited = false;
        self.holdoff = 0;
        self.power_env = 0.0;
        self.hb_s1 = [0.0; 6];
        self.hb_s2 = [0.0; 6];
        self.hb_s3 = [0.0; 6];
        self.sm_zf = [0.0; 7];
        self.sm_zs = [0.0; 7];
        self.delay_rng = 0x6D2B_79F5;
        self.gain_rng = 0x9E37_79B9;
        self.fx_gain_cur = 1.0;
        self.last_cross_neg = DBL_NO_CROSS;
        self.prev_sample = 0.0;
        self.write_pos = 0;
        self.write_blk = 0;
        self.pos_dist = 0;
        self.cur_delay_samples = 48;
        self.old_delay_samples = 48;
        self.crossfading = false;
        self.xfade_pos = 0;
        self.target_off_samp = 10;
        self.last_sel_blk = -1;
        self.prev_tap_pos = 0;
        self.gain_countdown = 0;
        self.env_blocks_left = -1;
        self.env_cur = 1.0;
        self.rise_step = 0.0;
        self.decay_step = 0.0;
        self.env_sample = 1.0;
        self.env_sample_step = 0.0;
        self.env_samples_left = 0;
        self.stage_pos = 0;
        self.stage_clean = [0.0; DBL_BLOCK];
        self.stage_audio = [0.0; DBL_BLOCK];
        self.cross_off = [DBL_NO_CROSS; DBL_RING_BLOCKS];
        self.cross_dist = [0; DBL_RING_BLOCKS];
        self.ring.fill(0.0);
    }

    fn band_smooth(&mut self, band: usize, x: &[f32], n: usize) -> f32 {
        let mut zf = self.sm_zf[band];
        let mut zs = self.sm_zs[band];
        let gf = DBL_GF[band];
        let af = DBL_AF[band];
        let gs = DBL_GS[band];
        let a_s = DBL_AS[band];
        let cascade = band < 6;
        let mut last_f = 0.0f32;
        let mut last_s = 0.0f32;
        for &v in &x[..n] {
            let x2 = v * v;
            let wf = zf * af + x2;
            let yf = (wf + zf) * gf;
            zf = wf;
            let s_in = if cascade { yf } else { x2 };
            let ws = zs * a_s + s_in;
            let ys = (ws + zs) * gs;
            zs = ws;
            last_f = yf;
            last_s = ys;
        }
        self.sm_zf[band] = v16_flush_denorm(zf);
        self.sm_zs[band] = v16_flush_denorm(zs);
        let denom = (last_f + last_s).max(1e-12);
        (last_f - last_s) / denom
    }

    fn onset_process(&mut self, blk32: &[f32; DBL_BLOCK]) -> bool {
        let mut pe = self.power_env;
        for &x in blk32 {
            let p = x * x;
            let a = if p > pe { DBL_RISE_ALPHA } else { DBL_FALL_ALPHA };
            pe = (pe - p) * a + p;
        }
        self.power_env = v16_flush_denorm(pe);
        let above = self.power_env > DBL_POWER_FLOOR;

        let mut buf = *blk32;
        let mut lo = [0.0f32; DBL_BLOCK];
        let mut hi = [0.0f32; DBL_BLOCK];
        let mut len = DBL_BLOCK;
        let mut score_sum = 0.0f32;
        const C1: f32 = 1.0 / 3.0;
        const C2: f32 = 2.0 / 3.0;

        for stage in 0..6 {
            let mut s1 = self.hb_s1[stage];
            let mut s2 = self.hb_s2[stage];
            let mut s3 = self.hb_s3[stage];
            for idx in 0..len {
                let v = buf[idx];
                let a = C2 * s3 + C1 * s1;
                let t = (v - s2) * C1;
                let b = t + s2;
                let old_s3 = s3;
                s1 = b;
                s2 = old_s3;
                s3 = t + v;
                lo[idx] = 0.5 * (b + a);
                hi[idx] = 0.5 * (b - a);
            }
            self.hb_s1[stage] = v16_flush_denorm(s1);
            self.hb_s2[stage] = v16_flush_denorm(s2);
            self.hb_s3[stage] = v16_flush_denorm(s3);

            score_sum += self.band_smooth(stage, &hi, len);
            if stage < 5 {
                let next_len = len >> 1;
                for k in 0..next_len {
                    buf[k] = lo[k << 1];
                }
                len = next_len;
            } else {
                score_sum += self.band_smooth(6, &lo, len);
            }
        }

        let avg = score_sum * (1.0 / 7.0);
        let mut fired = false;
        if avg > DBL_THRESHOLD && self.holdoff == 0 && above {
            self.holdoff = DBL_HOLDOFF_BLOCKS;
            fired = true;
        }
        if self.holdoff > 0 {
            self.holdoff -= 1;
        }
        fired
    }

    fn record_crossings(&mut self, blk32: &[f32; DBL_BLOCK]) {
        let wb = self.write_pos >> 5;
        self.write_blk = wb;
        let mut first_neg = -1i32;
        let mut first_dist = -1i32;
        let mut prev = self.prev_sample;
        let mut pdist = self.pos_dist;
        for (k, &x) in blk32.iter().enumerate() {
            let neg_c = x < 0.0 && prev >= 0.0;
            let pos_c = x > 0.0 && prev <= 0.0;
            prev = x;
            pdist = if pos_c { 0 } else { (pdist + 1).min(DBL_RING_SIZE as i32) };
            if first_neg < 0 && neg_c {
                first_neg = k as i32;
                first_dist = pdist;
            }
        }
        self.prev_sample = prev;
        self.pos_dist = pdist;
        if first_neg >= 0 {
            self.last_cross_neg = (-(wb + 1)) as i16;
            self.cross_off[wb as usize] = first_neg as i16;
            self.cross_dist[wb as usize] = first_dist;
        } else {
            self.cross_off[wb as usize] = self.last_cross_neg;
            self.cross_dist[wb as usize] = 100;
        }
    }

    fn find_ref_crossing(&mut self) -> (i32, i32) {
        let rb = DBL_RING_BLOCKS as i32;
        let rs = DBL_RING_SIZE as i32;
        let start_blk = self.prev_tap_pos >> 5;
        let avail = imod(self.write_blk - start_blk + 1, rb);
        let max_ahead = ((self.target_off_samp >> 5) - 1).clamp(0, 7);
        let scan = avail.min(max_ahead);
        let off0 = self.cross_off[start_blk as usize] as i32;

        let (valid0, cand) = if off0 < 0 {
            let c = -off0 - 1;
            if c >= 0 && c < rb {
                let r8 = imod(self.write_blk - start_blk, rb);
                let rc = imod(start_blk - c, rb);
                (((r8 + rc) < rb) as i32, c)
            } else {
                (0, c)
            }
        } else {
            ((off0 <= 31) as i32, start_blk)
        };

        let dist_blk = imod(start_blk - cand, rb);
        let c_hp = if cand >= 0 && cand < rb { self.cross_dist[cand as usize] } else { -1 };
        let mut best_hp = 1i32;
        let mut best_blk = start_blk;
        if valid0 != 0 && dist_blk < 16 && c_hp > -1 {
            best_hp = c_hp;
            best_blk = cand;
        }

        for step in 1..scan {
            let b = imod(start_blk + step, rb);
            let ob = self.cross_off[b as usize] as i32;
            if (0..=31).contains(&ob) {
                let hp = self.cross_dist[b as usize];
                if hp > best_hp {
                    best_hp = hp;
                    best_blk = b;
                }
            }
        }

        self.last_sel_blk = best_blk;
        let out_ref_hp = self.cross_dist[best_blk as usize];
        let ob = self.cross_off[best_blk as usize] as i32;
        let best_smp = (best_blk << 5) + if (0..32).contains(&ob) { ob } else { 0 };
        let p = self.prev_tap_pos;
        let out_delta = if p >= best_smp {
            let d_back = p - best_smp;
            let d_fwd = best_smp - p + rs;
            if d_back < d_fwd { best_smp - p } else { best_smp - p + rs }
        } else {
            let d_fwd = best_smp - p;
            let d_back = p - best_smp + rs;
            if d_fwd < d_back { best_smp - p } else { best_smp - p - rs }
        };
        (out_delta, out_ref_hp)
    }

    fn find_target_pos(&self, ref_hp: i32, mut ref_off: i32, arg_fwd: f32, arg_back: f32) -> i32 {
        let rb = DBL_RING_BLOCKS as i32;
        let rs = DBL_RING_SIZE as i32;
        if ref_off == DBL_NO_CROSS as i32 {
            ref_off = DBL_XFADE_LEN / 2;
        }

        let center = ref_off - self.target_off_samp;
        let hi_lim = ref_off.min(31);
        let lo_lim = ref_off.max(0) - (rs - DBL_BLOCK as i32);
        let hi_rel = (center + (arg_back * 48.0) as i32).min(hi_lim);
        let mut lo_rel = (center - (arg_fwd * 48.0) as i32).max(lo_lim);
        if lo_rel > hi_rel {
            lo_rel = hi_rel;
        }

        let hi_pos = imod(self.write_pos + hi_rel, rs);
        let lo_pos = imod(self.write_pos + lo_rel, rs);
        let hi_blk = hi_pos >> 5;
        let hi_sub = hi_pos & 31;
        let lo_blk = lo_pos >> 5;
        let lo_sub = lo_pos & 31;
        let clamped = center.clamp(lo_rel, hi_rel);
        let fb_pos = imod(self.write_pos + clamped, rs);
        let fb_blk = fb_pos >> 5;

        let count = imod(hi_blk - lo_blk, rb) + 1;
        let mut best_diff = 2000i32;
        let mut best_blk = fb_blk;
        for i in 0..count {
            let b = imod(lo_blk + i, rb);
            let ob = self.cross_off[b as usize] as i32;
            if !(0..32).contains(&ob) || b == self.last_sel_blk {
                continue;
            }
            if b == lo_blk && ob < lo_sub {
                continue;
            }
            if b == hi_blk && ob > hi_sub {
                continue;
            }
            let diff = (self.cross_dist[b as usize] - ref_hp).abs();
            if diff < best_diff {
                best_diff = diff;
                best_blk = b;
            }
        }
        if best_diff < 2000 {
            let ob = self.cross_off[best_blk as usize] as i32;
            imod((best_blk << 5) + ob - ref_off, rs)
        } else {
            imod(fb_pos - ref_off, rs)
        }
    }

    fn retarget(&mut self, min_delay_ms: f32, span_ms: f32) {
        let rs = DBL_RING_SIZE as i32;
        let u = dbl_rand_u01(&mut self.delay_rng);
        let nom = (u * span_ms + min_delay_ms).min(DBL_MAX_DELAY_MS);
        let back = if nom - DBL_BACK_MS < DBL_MIN_WIN_MS {
            (nom - DBL_MIN_WIN_MS).max(0.0)
        } else {
            DBL_BACK_MS
        };
        let factor = if (DBL_BACK_MS - back) <= 0.0 { 1.0 } else { 0.5 };
        let arg_fwd = DBL_FWD_MS + 0.2 * factor * (DBL_BACK_MS - back);

        self.target_off_samp = (nom * 48.0) as i32;
        self.prev_tap_pos = imod(self.write_pos - self.cur_delay_samples, rs);

        let (ref_off, ref_hp) = self.find_ref_crossing();
        let new_pos = self.find_target_pos(ref_hp, ref_off, arg_fwd, back);
        let lag_samp = imod(self.write_pos - new_pos, rs).clamp(0, rs - DBL_BLOCK as i32);

        self.old_delay_samples = self.cur_delay_samples;
        self.cur_delay_samples = lag_samp;
        self.crossfading = true;
        self.xfade_pos = 0;
        self.gain_countdown = lag_samp - DBL_PRE_ATTACK;
    }

    fn step_env_block(&mut self) -> (f32, f32) {
        if self.gain_countdown > 0 {
            self.gain_countdown -= DBL_BLOCK as i32;
            if self.gain_countdown <= 0 {
                let ug = dbl_rand_u01(&mut self.gain_rng);
                let peak = 1.0 + (ug - 0.5) * DBL_ENV_DEPTH;
                self.rise_step = (peak - 1.0) * (1.0 / DBL_RISE_BLOCKS as f32);
                self.decay_step = (1.0 - peak) * (1.0 / DBL_DECAY_BLOCKS as f32);
                self.env_blocks_left = DBL_RISE_BLOCKS + DBL_DECAY_BLOCKS;
                self.env_cur = 1.0;
            }
        }
        if self.env_blocks_left > 0 {
            let nxt = self.env_cur + if self.env_blocks_left > DBL_DECAY_BLOCKS { self.rise_step } else { self.decay_step };
            let out_start = self.env_cur;
            let out_step = (nxt - self.env_cur) * (1.0 / DBL_BLOCK as f32);
            self.env_cur = nxt;
            self.env_blocks_left -= 1;
            (out_start, out_step)
        } else {
            (1.0, 0.0)
        }
    }

    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, dry: &Buf) {
        let spread_ms = 3.0 + (b.p[0] & 0x7F) as f32 * (17.0 / 127.0);
        let level_db = -12.0 + (b.p[1] & 0x7F) as f32 * (18.0 / 127.0);
        let fx_gain_tgt = v16_exp2(level_db * 0.166_096_4);
        let use_sc = (b.p[2] & 0x7F) < 64;

        if !self.inited {
            self.delay_rng = 0x6D2B_79F5;
            self.gain_rng = 0x9E37_79B9;
            self.last_cross_neg = DBL_NO_CROSS;
            self.cross_off.fill(DBL_NO_CROSS);
            self.cur_delay_samples = 48;
            self.old_delay_samples = 48;
            self.target_off_samp = 10;
            self.last_sel_blk = -1;
            self.env_blocks_left = -1;
            self.env_cur = 1.0;
            self.env_sample = 1.0;
            self.fx_gain_cur = fx_gain_tgt;
            self.inited = true;
        }

        let rs = DBL_RING_SIZE as i32;
        for k in 0..48 {
            let xl = v16_san(l[k]);
            let xr = v16_san(r[k]);
            let cln = if use_sc { v16_san(dry[k]) } else { 0.5 * (xl + xr) };
            let slot = self.write_pos + self.stage_pos as i32;

            self.ring[slot as usize] = xr;
            self.stage_audio[self.stage_pos] = xr;
            self.stage_clean[self.stage_pos] = cln;

            let mut s_out = self.ring[imod(slot - self.cur_delay_samples, rs) as usize];
            if self.crossfading {
                let t = (self.xfade_pos as f32 * DBL_INV_XFADE).clamp(0.0, 1.0);
                let old_s = self.ring[imod(slot - self.old_delay_samples, rs) as usize];
                s_out = (1.0 - t) * old_s + t * s_out;
                self.xfade_pos += 1;
                if self.xfade_pos >= DBL_XFADE_LEN {
                    self.xfade_pos = 0;
                    self.crossfading = false;
                }
            }

            if self.stage_pos == 0 {
                let (next_start, next_step) = self.step_env_block();
                if next_start != 1.0 || next_step != 0.0 {
                    self.env_sample = next_start;
                    self.env_sample_step = next_step;
                    self.env_samples_left = DBL_BLOCK as i32;
                } else {
                    self.env_sample = 1.0;
                    self.env_sample_step = 0.0;
                    self.env_samples_left = 0;
                }
            }

            let env_g = if self.env_samples_left > 0 {
                let g = self.env_sample;
                self.env_sample += self.env_sample_step;
                self.env_samples_left -= 1;
                g
            } else {
                1.0
            };

            self.fx_gain_cur += DBL_GAIN_SMOOTH * (fx_gain_tgt - self.fx_gain_cur);
            l[k] = xl;
            r[k] = v16_san(s_out * env_g * self.fx_gain_cur);

            self.stage_pos += 1;
            if self.stage_pos >= DBL_BLOCK {
                self.stage_pos = 0;
                let clean = self.stage_clean;
                let audio = self.stage_audio;
                let fired = self.onset_process(&clean);
                self.record_crossings(&audio);
                if fired {
                    self.retarget(spread_ms, 10.0);
                }
                self.write_pos += DBL_BLOCK as i32;
                if self.write_pos >= rs {
                    self.write_pos -= rs;
                }
                self.write_blk = self.write_pos >> 5;
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Ext {
    last_sub: u8,
    doubler: Box<AttackDoubler>,
}

impl Default for Ext {
    fn default() -> Self {
        Self::new()
    }
}

impl Ext {
    pub fn new() -> Self {
        Self { last_sub: u8::MAX, doubler: AttackDoubler::new() }
    }

    pub fn reset(&mut self) {
        self.last_sub = u8::MAX;
        self.doubler.reset();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx) {
        let mode = b.sub & 7;
        if self.last_sub != mode {
            if mode == 7 {
                self.doubler.reset();
            }
            self.last_sub = mode;
        }
        if mode == 7 {
            self.doubler.process(l, r, b, ctx.dry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_doubler_left_identity_and_retrigger() {
        let mut ext = Ext::new();
        let b = FxBlock::new(7, [22, 94, 0, 0]);
        const N: usize = 48 * 300;
        let mut l_in = vec![0.0f32; N];
        for burst in 0..2usize {
            let s0 = 480 + burst * 6400;
            for k in 0..3200usize {
                let i = s0 + k;
                if i >= N {
                    break;
                }
                let t = k as f32 / 48_000.0;
                l_in[i] = 0.25 * (-t / 0.002).exp() * (k as f32 * 1.73).sin()
                    + 0.20 * (2.0 * std::f32::consts::PI * 196.0 * t).sin() * (-t / 0.05).exp();
            }
        }
        let mut max_l_err = 0.0f32;
        let mut diff_lr = 0.0f32;
        let mut lags = Vec::new();
        for blk in 0..(N / 48) {
            let off = blk * 48;
            let mut bl = [0.0f32; 48];
            let mut br = [0.0f32; 48];
            let mut bdry = [0.0f32; 48];
            bl.copy_from_slice(&l_in[off..off + 48]);
            br.copy_from_slice(&l_in[off..off + 48]);
            bdry.copy_from_slice(&l_in[off..off + 48]);
            let ctx = BlockCtx::new(&bdry);
            ext.process(&mut bl, &mut br, &b, &ctx);
            for i in 0..48 {
                max_l_err = max_l_err.max((bl[i] - l_in[off + i]).abs());
                diff_lr = diff_lr.max((bl[i] - br[i]).abs());
                assert!(bl[i].is_finite() && br[i].is_finite());
            }
            if blk == 40 || blk == 175 {
                lags.push(ext.doubler.cur_delay_samples);
            }
        }
        assert_eq!(max_l_err, 0.0, "left direct channel must be bit-exact");
        assert!(diff_lr > 0.05, "right channel must diverge from left");
        assert!(lags[0] >= 120 && lags[1] >= 120, "lags should trigger past 1 ms initial: {lags:?}");
        assert_ne!(lags[0], lags[1], "two 133 ms-spaced attacks should pick distinct lags");
    }

    #[test]
    fn sub_switch_resets_doubler_state() {
        let mut ext = Ext::new();
        let dry = [0.5f32; 48];
        let ctx = BlockCtx::new(&dry);
        let b_dbl = FxBlock::new(7, [22, 94, 0, 0]);
        let b_deq = FxBlock::new(0, [127, 64, 64, 0]);
        let mut l = [0.5f32; 48];
        let mut r = [0.5f32; 48];
        ext.process(&mut l, &mut r, &b_dbl, &ctx);
        assert!(ext.doubler.inited);
        ext.process(&mut l, &mut r, &b_deq, &ctx);
        let z = [0.0f32; 48];
        let zctx = BlockCtx::new(&z);
        let mut zl = [0.0f32; 48];
        let mut zr = [0.0f32; 48];
        ext.process(&mut zl, &mut zr, &b_dbl, &zctx);
        assert!(zr.iter().all(|&x| x == 0.0), "stale doubler ring must not replay after sub switch");
    }
}
