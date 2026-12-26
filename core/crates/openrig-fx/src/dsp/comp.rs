//! Comp family (firmware `comp.c` `comp_process` + `fx.c` `fx_process_comp` / `fx_take_comp_meters`).
//!
//! Eight models voiced after classic compressors (sub-model: p0 / p1 / p2 / p3):
//!
//! | sub | style of | engine | knobs |
//! |---|---|---|---|
//! | 0 | Demeter Compulator (Opto) | optical, feed-forward | Compression / Speed / Blend / Level |
//! | 1 | studio VCA (p1 = 127: limiter) | VCA, feed-forward, auto makeup | Threshold / Ratio / Attack / Level |
//! | 2 | MXR Dyna Comp | OTA feedback loop | Sensitivity / Attack / Tone / Output |
//! | 3 | Ross Compressor | OTA feedback loop | Sustain / Attack / Tone / Level |
//! | 4 | Keeley C+ / Wampler Ego / Xotic SP | OTA feedback loop + dry blend | Sustain / Blend / Tone / Level |
//! | 5 | Boss CS-3 | VCA pedal, feed-forward | Sustain / Attack / Tone / Level |
//! | 6 | Origin Cali76 (1176) | FET, feed-forward | Input / Ratio (4, 8, 12, 20, All) / Release / Output |
//! | 7 | Dan Armstrong Orange Squeezer | JFET, feed-forward | Squeeze / Tone / Blend / Level |
//!
//! Feed-forward models: level detector (peak or mean square) → two soft-knee segments → attack /
//! release in dB with a slow stage (two-stage release) → gain. OTA models run the pedal loop: the
//! detector follows the circuit's own output, so the pick clicks through before it clamps. Then a
//! colour stage (high-pass, low-pass or tilt Tone, even / odd saturation), a ceiling towards 0 dBFS
//! and the dry blend. A hiss guard withdraws the added gain between notes (never below unity).
//!
//! Each instance also keeps the meter holds the firmware keeps per slot ([`Comp::take_meters`]).

// Parity: firmware literals digit for digit and its compare-and-assign clamps (no `clamp`).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp)]

use crate::block::{BlockCtx, FxBlock, ToneCfg};
use crate::math::{coef_ms, db_to_lin_approx, f_abs, fast_exp2, fast_log2, fast_tanh, lin_to_db_approx, Buf};

const BLOCK: usize = 48;
/// Below this input level the added gain is withdrawn ...
const HISS_FLOOR_DB: f32 = -60.0;
/// ... by 2 dB per dB, down to unity gain at most.
const HISS_RATIO: f32 = 2.0;
/// Gain computer rate: every 4 samples (12 kHz).
const CTRL: usize = 4;
/// Pedal Output / Level knob: noon = calibrated level, ±15 dB.
const OUT_RANGE_DB: f32 = 15.0;
const CEIL_KNEE: f32 = 0.7;
/// −70 dBFS mean square over a block: quieter blocks don't move the gain meter.
const COMP_METER_MIN_E: f32 = 1e-7 * 48.0;

const CAL_OPTO: f32 = -6.1;
const CAL_DYNA: f32 = 5.5;
const CAL_ROSS: f32 = 2.8;
const CAL_BLEND: f32 = 0.0;
const CAL_CS3: f32 = 0.9;
const CAL_FET: f32 = -5.8;
const CAL_SQUEEZER: f32 = -6.2;

const COMP_VCA: u8 = 1;
const COMP_DYNA: u8 = 2;
const COMP_ROSS: u8 = 3;
const COMP_BLEND: u8 = 4;
const COMP_CS3: u8 = 5;
const COMP_FET: u8 = 6;
const COMP_SQUEEZER: u8 = 7;

/// The compressor's DSP state (firmware `comp_state_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompState {
    /// Input level detector: peak (or mean square for the RMS models).
    pub env: f32,
    /// OTA models: envelope of the circuit's own output.
    pub fb_env: f32,
    /// Gain reduction in dB: fast and slow (program-dependent release).
    pub gf: f32,
    pub gs: f32,
    /// Hiss-guard attenuation in dB.
    pub gx: f32,
    /// Linear gain at the last control point.
    pub g: f32,
    z1_l: f32,
    z1_r: f32,
    z2_l: f32,
    z2_r: f32,
    /// Largest gain reduction in the last block, dB (drives the colour stage of the next one).
    pub gr_max: f32,
    /// Metering of the last block (left channel): peaks and sums of squares in and out.
    pub m_in_pk: f32,
    pub m_out_pk: f32,
    pub m_in_e: f32,
    pub m_out_e: f32,
}

impl Default for CompState {
    /// Firmware `comp_reset`.
    fn default() -> Self {
        Self {
            env: 0.0,
            fb_env: 0.0,
            gf: 0.0,
            gs: 0.0,
            gx: 0.0,
            g: 1.0,
            z1_l: 0.0,
            z1_r: 0.0,
            z2_l: 0.0,
            z2_r: 0.0,
            gr_max: 0.0,
            m_in_pk: 0.0,
            m_out_pk: 0.0,
            m_in_e: 0.0,
            m_out_e: 0.0,
        }
    }
}

/// What a compressor did since the last [`Comp::take_meters`] (firmware `fx_take_comp_meters`,
/// one slot).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompMeters {
    /// The block gain (out vs in) furthest from 0 dB as the pedal sends it: 64 + 2 x dB, 0.5 dB
    /// steps, clamped to 0..127 (−32..+31.5 dB). 64 when every block was quieter than −70 dBFS.
    pub gain: u8,
    /// The same gain unrounded, in dB; None when every block was quieter than −70 dBFS.
    pub gain_db: Option<f32>,
    /// Peak going in (left channel).
    pub in_pk: f32,
    /// Peak coming out (left channel).
    pub out_pk: f32,
}

/// Meter holds since the last take (firmware `comp_meter_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MeterHold {
    gain_db: f32,
    in_pk: f32,
    out_pk: f32,
    has_gain: bool,
}

/// One compressor block: its DSP state and its meter holds.
#[derive(Clone, Debug, Default)]
pub struct Comp {
    pub st: CompState,
    meter: MeterHold,
}

impl Comp {
    pub fn new() -> Self {
        Self::default()
    }

    /// Firmware `fx_reset_slot_state` for the compressor (`comp_reset`), plus the meter holds.
    pub fn reset(&mut self) {
        self.st = CompState::default();
        self.meter = MeterHold::default();
    }

    /// One 48-sample block (firmware `fx_process_comp`): compresses `l` / `r` in place and updates
    /// the meter holds (hiss guard enabled).
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, ctx: &BlockCtx) {
        self.process_with_tone(l, r, b, &ToneCfg::default(), ctx);
    }

    /// One 48-sample block with preset [`ToneCfg`] (`comp_hiss_guard`).
    pub fn process_with_tone(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, tone: &ToneCfg, _ctx: &BlockCtx) {
        comp_process_ex(&mut self.st, b.sub & 7, &b.p, tone.sanitized().comp_hiss_guard(), l, r);
        let m = &mut self.meter;
        let c = &self.st;
        if c.m_in_pk > m.in_pk {
            m.in_pk = c.m_in_pk;
        }
        if c.m_out_pk > m.out_pk {
            m.out_pk = c.m_out_pk;
        }
        if c.m_in_e > COMP_METER_MIN_E {
            let g = 3.0103 * fast_log2((c.m_out_e + 1e-12) / c.m_in_e);
            if !m.has_gain || f_abs(g) > f_abs(m.gain_db) {
                m.gain_db = g;
            }
            m.has_gain = true;
        }
    }

    /// The meters since the last call, then clears them (firmware `fx_take_comp_meters` for this
    /// block's slot; the pedal calls it 25 times a second).
    pub fn take_meters(&mut self) -> CompMeters {
        let m = self.meter;
        self.meter = MeterHold::default();
        let mut s = if m.has_gain { 64.0 + 2.0 * m.gain_db } else { 64.0 };
        s += if s >= 0.0 { 0.5 } else { -0.5 };
        let gain = if s >= 127.0 {
            127
        } else if s <= 0.0 {
            0
        } else {
            s as u8
        };
        CompMeters { gain, gain_db: m.has_gain.then_some(m.gain_db), in_pk: m.in_pk, out_pk: m.out_pk }
    }
}

/// One block's voicing (firmware `voicing_t`).
#[derive(Clone, Copy, Default)]
struct Voicing {
    fb: bool,
    rms: bool,
    auto_mk: bool,
    drive_db: f32,
    out_db: f32,
    ref_db: f32,
    mk: f32,
    thr1: f32,
    slope1: f32,
    knee1: f32,
    ik1: f32,
    thr2: f32,
    slope2: f32,
    knee2: f32,
    ik2: f32,
    det_gain_db: f32,
    det_c: f32,
    atk: f32,
    rel: f32,
    slow_frac: f32,
    s_chg: f32,
    s_rel: f32,
    vt: f32,
    s: f32,
    fb_atk: f32,
    fb_rel: f32,
    ota_k: f32,
    dry: f32,
    sat: f32,
    sat_gr: f32,
    even: f32,
    lp_hz: f32,
    tilt_db: f32,
    tilt_hz: f32,
    hp_hz: f32,
}

#[inline(always)]
fn t7(v: u8) -> f32 {
    (v & 0x7F) as f32 * (1.0 / 127.0)
}

/// base * ratio^t, for log-scaled knobs.
#[inline(always)]
fn log_map(base: f32, ratio: f32, t: f32) -> f32 {
    base * fast_exp2(fast_log2(ratio) * t)
}

/// One-pole coefficient for a time constant in ms, at the gain computer's rate.
#[inline(always)]
fn coef_ctrl(ms: f32) -> f32 {
    1.0 / (1.0 + ms * (48.0 / CTRL as f32))
}

/// Soft-knee gain reduction for `over` dB above threshold; ik = 1 / (2 knee).
#[inline(always)]
fn knee_gr(over: f32, slope: f32, knee: f32, ik: f32) -> f32 {
    if slope <= 0.0 {
        return 0.0;
    }
    let hk = 0.5 * knee;
    if over <= -hk {
        return 0.0;
    }
    if over >= hk {
        return slope * over;
    }
    let t = over + hk;
    slope * t * t * ik
}

#[inline(always)]
fn curve_gr(v: &Voicing, lvl_db: f32) -> f32 {
    knee_gr(lvl_db - v.thr1, v.slope1, v.knee1, v.ik1) + knee_gr(lvl_db - v.thr2, v.slope2, v.knee2, v.ik2)
}

/// Tone tilt knob: 64 = flat, 0 / 127 = −/+ max_db.
#[inline(always)]
fn tilt_knob(p: u8, max_db: f32) -> f32 {
    ((p & 0x7F) as f32 - 64.0) * (max_db / 63.0)
}

/// Output / Level knob of the pedal models, around the model's calibration.
#[inline(always)]
fn pedal_out(cal_db: f32, p3: u8) -> f32 {
    cal_db + ((p3 & 0x7F) as f32 - 64.0) * (OUT_RANGE_DB / 63.0)
}

fn voice(model: u8, p: &[u8; 4]) -> Voicing {
    let (t0, t1, t2) = (t7(p[0]), t7(p[1]), t7(p[2]));
    let mut v = Voicing { det_c: 1.0 - coef_ms(20.0), tilt_hz: 1500.0, ..Voicing::default() };

    match model {
        COMP_VCA => {
            let ratio = 1.5 + 18.5 * t1 * t1;
            let limit = (p[1] & 0x7F) >= 127;
            v.thr1 = -10.0 - 40.0 * t0;
            v.slope1 = if limit { 1.0 } else { 1.0 - 1.0 / ratio };
            v.knee1 = if limit { 3.0 } else { 6.0 };
            v.atk = coef_ctrl(log_map(0.3, 200.0, t2));
            v.rel = coef_ctrl(80.0);
            v.slow_frac = if limit { 0.7 } else { 0.6 };
            v.s_chg = coef_ctrl(300.0);
            v.s_rel = coef_ctrl(if limit { 1500.0 } else { 700.0 });
            v.auto_mk = true;
            v.ref_db = -20.0;
            v.mk = 0.85;
            v.out_db = ((p[3] & 0x7F) as f32 - 64.0) * (12.0 / 63.0);
            v.sat = 0.0;
        }
        COMP_DYNA => {
            v.fb = true;
            v.drive_db = 30.0 * t0;
            v.vt = 0.035;
            v.s = 10.0;
            v.fb_atk = coef_ms(log_map(1.0, 25.0, t1));
            v.fb_rel = 1.0 - coef_ms(1000.0);
            v.ota_k = 1.5;
            v.lp_hz = log_map(4500.0, 12000.0 / 4500.0, t2);
            v.sat = 0.3;
            v.out_db = pedal_out(CAL_DYNA, p[3]);
        }
        COMP_ROSS => {
            v.fb = true;
            v.drive_db = 30.0 * t0;
            v.vt = 0.04;
            v.s = 7.0;
            v.fb_atk = coef_ms(log_map(1.0, 25.0, t1));
            v.fb_rel = 1.0 - coef_ms(700.0);
            v.ota_k = 0.8;
            v.lp_hz = log_map(6000.0, 14000.0 / 6000.0, t2);
            v.sat = 0.2;
            v.out_db = pedal_out(CAL_ROSS, p[3]);
        }
        COMP_BLEND => {
            v.fb = true;
            v.drive_db = 30.0 * t0;
            v.vt = 0.045;
            v.s = 6.0;
            v.fb_atk = coef_ms(10.0);
            v.fb_rel = 1.0 - coef_ms(450.0);
            v.ota_k = 0.3;
            v.dry = t1;
            v.tilt_db = tilt_knob(p[2], 8.0);
            v.tilt_hz = 1800.0;
            v.out_db = pedal_out(CAL_BLEND, p[3]);
        }
        COMP_CS3 => {
            v.drive_db = 36.0 * t0;
            v.thr1 = -24.0;
            v.slope1 = 0.9;
            v.knee1 = 4.0;
            v.det_c = 1.0 - coef_ms(10.0);
            v.atk = coef_ctrl(log_map(0.5, 80.0, t1));
            v.rel = coef_ctrl(200.0);
            v.slow_frac = 0.5;
            v.s_chg = coef_ctrl(300.0);
            v.s_rel = coef_ctrl(600.0);
            v.tilt_db = tilt_knob(p[2], 10.0);
            v.tilt_hz = 2000.0;
            v.sat = 0.5;
            v.out_db = pedal_out(CAL_CS3, p[3]);
        }
        COMP_FET => {
            const RATIOS: [f32; 5] = [4.0, 8.0, 12.0, 20.0, 20.0];
            const KNEES: [f32; 5] = [6.0, 4.0, 3.0, 2.0, 0.5];
            let zone = ((p[1] & 0x7F) as usize * 5 / 128).min(4);
            let all = zone == 4;
            v.drive_db = 36.0 * t0;
            v.thr1 = if all { -21.0 } else { -18.0 };
            v.slope1 = 1.0 - 1.0 / RATIOS[zone];
            v.knee1 = KNEES[zone];
            v.det_gain_db = if all { 2.0 } else { 0.0 };
            v.det_c = 1.0 - coef_ms(10.0);
            v.atk = coef_ctrl(if all { 0.15 } else { 0.25 });
            v.rel = coef_ctrl(log_map(50.0, 22.0, t2));
            v.sat = if all { 0.8 } else { 0.4 };
            v.sat_gr = if all { 0.08 } else { 0.04 };
            v.out_db = pedal_out(CAL_FET, p[3]);
        }
        COMP_SQUEEZER => {
            v.drive_db = 24.0 * t0;
            v.thr1 = -22.0;
            v.slope1 = 0.6;
            v.knee1 = 12.0;
            v.rms = true;
            v.det_c = coef_ms(10.0);
            v.atk = coef_ctrl(15.0);
            v.rel = coef_ctrl(400.0);
            v.lp_hz = log_map(2500.0, 4.0, t1);
            v.hp_hz = 150.0;
            v.dry = t2;
            v.even = 0.3;
            v.sat = 0.6;
            v.out_db = pedal_out(CAL_SQUEEZER, p[3]);
        }
        // 0: Opto (also the C `default:`)
        _ => {
            v.drive_db = 30.0 * t0;
            v.thr1 = -26.0;
            v.slope1 = 0.75;
            v.knee1 = 18.0;
            v.thr2 = -14.0;
            v.slope2 = 0.15;
            v.knee2 = 12.0;
            v.rms = true;
            v.det_c = coef_ms(5.0);
            v.atk = coef_ctrl(10.0);
            v.rel = coef_ctrl(log_map(150.0, 40.0 / 150.0, t1));
            v.slow_frac = 0.4;
            v.s_chg = coef_ctrl(250.0);
            v.s_rel = coef_ctrl(log_map(2000.0, 0.15, t1));
            v.dry = t2;
            v.sat = 0.5;
            v.out_db = pedal_out(CAL_OPTO, p[3]);
        }
    }
    if v.knee1 < 0.1 {
        v.knee1 = 0.1;
    }
    if v.knee2 < 0.1 {
        v.knee2 = 0.1;
    }
    v.ik1 = 0.5 / v.knee1;
    v.ik2 = 0.5 / v.knee2;
    if v.auto_mk {
        v.out_db += v.mk * curve_gr(&v, v.ref_db);
    }
    v
}

/// Cubic soft saturation, unity gain for small signals, flat at ±2/(3k); ik = 1/k.
#[inline(always)]
fn sat_odd(x: f32, k: f32, ik: f32) -> f32 {
    let mut u = x * k;
    if u > 1.0 {
        u = 1.0;
    }
    if u < -1.0 {
        u = -1.0;
    }
    (u - u * u * u * (1.0 / 3.0)) * ik
}

/// Transparent below −3 dBFS, then rounds off towards 0 dBFS.
#[inline(always)]
fn ceiling(x: f32) -> f32 {
    let a = f_abs(x);
    if a <= CEIL_KNEE {
        return x;
    }
    let y = CEIL_KNEE + (1.0 - CEIL_KNEE) * fast_tanh((a - CEIL_KNEE) * (1.0 / (1.0 - CEIL_KNEE)));
    if x < 0.0 {
        -y
    } else {
        y
    }
}

/// OTA input stage (the CA3080's tanh-shaped transfer as a cubic), ik = 1/k.
#[inline(always)]
fn ota(x: f32, k: f32, ik: f32) -> f32 {
    if k > 0.0 {
        sat_odd(x, k, ik)
    } else {
        x
    }
}

#[inline(always)]
fn onepole_a(hz: f32) -> f32 {
    let w = 6.283_185_3 * hz * (1.0 / 48_000.0);
    w / (1.0 + w)
}

/// Colour stage settings for one block.
#[derive(Clone, Copy, Default)]
struct Colour {
    even: f32,
    hp_a: f32,
    lp_a: f32,
    tilt_a: f32,
    tilt_lo: f32,
    tilt_hi: f32,
    k: f32,
    ik: f32,
}

#[inline(always)]
fn colour(c: &Colour, mut w: f32, z1: &mut f32, z2: &mut f32) -> f32 {
    if c.even > 0.0 {
        w += c.even * w * w;
    }
    if c.hp_a > 0.0 {
        *z2 += c.hp_a * (w - *z2);
        w -= *z2;
    }
    if c.lp_a > 0.0 {
        *z1 += c.lp_a * (w - *z1);
        w = *z1;
    } else if c.tilt_a > 0.0 {
        *z1 += c.tilt_a * (w - *z1);
        w = *z1 * c.tilt_lo + (w - *z1) * c.tilt_hi;
    }
    if c.k > 0.0 {
        w = sat_odd(w, c.k, c.ik);
    }
    ceiling(w)
}

/// Firmware `comp_process`: one block of model `model` (0..7) with knobs `p` and hiss guard on.
pub fn comp_process(st: &mut CompState, model: u8, p: &[u8; 4], l: &mut Buf, r: &mut Buf) {
    comp_process_ex(st, model, p, true, l, r);
}

/// Firmware `comp_process` with optional low-level hiss guard (`ToneCfg::comp_hiss_guard`).
pub fn comp_process_ex(st: &mut CompState, model: u8, p: &[u8; 4], hiss_guard: bool, l: &mut Buf, r: &mut Buf) {
    let v = voice(model, p);

    let mut mono = true;
    let mut m_pk = 0.0f32;
    let mut m_e = 0.0f32;
    for i in 0..BLOCK {
        if l[i] != r[i] {
            mono = false;
        }
        let a = f_abs(l[i]);
        if a > m_pk {
            m_pk = a;
        }
        m_e += l[i] * l[i];
    }
    st.m_in_pk = m_pk;
    st.m_in_e = m_e;

    let (mut env, mut fb_env, mut gf, mut gs, mut gx, mut g_prev) = (st.env, st.fb_env, st.gf, st.gs, st.gx, st.g);
    let (mut z1l, mut z1r, mut z2l, mut z2r) = (st.z1_l, st.z1_r, st.z2_l, st.z2_r);
    let mut gr_max = 0.0f32;
    let boost = v.drive_db + v.out_db;
    let wet_g = 1.0 - v.dry;
    let x_chg = coef_ctrl(80.0);
    let x_open = coef_ctrl(2.0);
    let in_rel = 1.0 - coef_ms(20.0);
    let pre = db_to_lin_approx(v.drive_db);
    let ota_ik = if v.ota_k > 0.0 { 1.0 / v.ota_k } else { 0.0 };
    let log2_ivt = if v.vt > 0.0 { -fast_log2(v.vt) } else { 0.0 };

    let mut c = Colour { even: v.even, ..Colour::default() };
    if v.hp_hz > 0.0 {
        c.hp_a = onepole_a(v.hp_hz);
    }
    if v.lp_hz > 0.0 {
        c.lp_a = onepole_a(v.lp_hz);
    }
    if v.tilt_db > 0.05 || v.tilt_db < -0.05 {
        c.tilt_lo = db_to_lin_approx(-0.5 * v.tilt_db);
        c.tilt_hi = db_to_lin_approx(0.5 * v.tilt_db);
        c.tilt_a = onepole_a(v.tilt_hz);
    }
    c.k = v.sat + v.sat_gr * st.gr_max;
    c.ik = if c.k > 0.0 { 1.0 / c.k } else { 0.0 };

    for i0 in (0..BLOCK).step_by(CTRL) {
        // input detector, every sample
        for i in i0..i0 + CTRL {
            let mut pk = f_abs(l[i]);
            if !mono {
                let ar = f_abs(r[i]);
                if ar > pk {
                    pk = ar;
                }
            }
            if v.rms {
                env += v.det_c * (pk * pk - env);
            } else if v.fb {
                env = if pk > env { pk } else { env * in_rel };
            } else {
                env = if pk > env { pk } else { env * v.det_c };
            }
        }
        let in_db = if v.rms { 3.0103 * fast_log2(env + 1e-12) } else { lin_to_db_approx(env + 1e-9) };

        // hiss guard (both engines)
        let mut gx_t = 0.0f32;
        if hiss_guard && in_db < HISS_FLOOR_DB && boost > 0.0 {
            gx_t = (HISS_FLOOR_DB - in_db) * HISS_RATIO;
            if gx_t > boost {
                gx_t = boost;
            }
        }
        gx += (if gx_t > gx { x_chg } else { x_open }) * (gx_t - gx);

        if v.fb {
            // gain cell from the loop's envelope, then run the loop sample by sample
            let e = fb_env;
            let mut pw = if e > 1e-6 { fast_exp2(v.s * (fast_log2(e) + log2_ivt)) } else { 0.0 };
            if pw > 1e6 {
                pw = 1e6;
            }
            let gcell = 1.0 / (1.0 + pw);
            let gr = -lin_to_db_approx(gcell);
            if gr > gr_max {
                gr_max = gr;
            }
            let dg = (gcell - g_prev) * (1.0 / CTRL as f32);
            let mut gc = g_prev;
            let og = db_to_lin_approx(v.out_db - gx);
            for i in i0..i0 + CTRL {
                gc += dg;
                let xl = l[i];
                let yl = ota(xl, v.ota_k, ota_ik) * pre * gc;
                let mut ay = f_abs(yl);
                let mut yr = 0.0f32;
                if !mono {
                    yr = ota(r[i], v.ota_k, ota_ik) * pre * gc;
                    let ar = f_abs(yr);
                    if ar > ay {
                        ay = ar;
                    }
                }
                fb_env = if ay > fb_env { fb_env + v.fb_atk * (ay - fb_env) } else { fb_env * v.fb_rel };
                let wl = colour(&c, yl * og, &mut z1l, &mut z2l);
                if mono {
                    if wet_g > 0.0 {
                        let y = wl * wet_g + xl * v.dry;
                        l[i] = y;
                        r[i] = y;
                    }
                } else {
                    let xr = r[i];
                    let wr = colour(&c, yr * og, &mut z1r, &mut z2r);
                    if wet_g > 0.0 {
                        l[i] = wl * wet_g + xl * v.dry;
                        r[i] = wr * wet_g + xr * v.dry;
                    }
                }
            }
            g_prev = gcell;
            continue;
        }

        // feed-forward gain computer
        let target = curve_gr(&v, in_db + v.drive_db + v.det_gain_db);
        gf += (if target > gf { v.atk } else { v.rel }) * (target - gf);
        let mut gr = gf;
        if v.slow_frac > 0.0 {
            let ts = v.slow_frac * gf;
            gs += (if ts > gs { v.s_chg } else { v.s_rel }) * (ts - gs);
            if gs > gr {
                gr = gs;
            }
        }
        if gr > gr_max {
            gr_max = gr;
        }

        let g_new = db_to_lin_approx(v.drive_db + v.out_db - gr - gx);
        let dg = (g_new - g_prev) * (1.0 / CTRL as f32);
        let mut g = g_prev;
        for i in i0..i0 + CTRL {
            g += dg;
            let xl = l[i];
            let wl = colour(&c, xl * g, &mut z1l, &mut z2l);
            if mono {
                if wet_g > 0.0 {
                    let y = wl * wet_g + xl * v.dry;
                    l[i] = y;
                    r[i] = y;
                }
            } else {
                let xr = r[i];
                let wr = colour(&c, xr * g, &mut z1r, &mut z2r);
                if wet_g > 0.0 {
                    l[i] = wl * wet_g + xl * v.dry;
                    r[i] = wr * wet_g + xr * v.dry;
                }
            }
        }
        g_prev = g_new;
    }
    if mono {
        z1r = z1l;
        z2r = z2l;
    }

    m_pk = 0.0;
    m_e = 0.0;
    for &x in l.iter() {
        let a = f_abs(x);
        if a > m_pk {
            m_pk = a;
        }
        m_e += x * x;
    }
    st.m_out_pk = m_pk;
    st.m_out_e = m_e;

    st.env = env;
    st.fb_env = fb_env;
    st.gf = gf;
    st.gs = gs;
    st.gx = gx;
    st.g = g_prev;
    st.z1_l = z1l;
    st.z1_r = z1r;
    st.z2_l = z2l;
    st.z2_r = z2r;
    st.gr_max = gr_max;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, blk: usize) -> Buf {
        let mut b = [0.0; BLOCK];
        for (i, x) in b.iter_mut().enumerate() {
            let n = (blk * BLOCK + i) as f32;
            *x = amp * (n * 0.05).sin();
        }
        b
    }

    #[test]
    fn meters_hold_and_clear() {
        crate::math::enable_ftz();
        let mut c = Comp::new();
        let dry = [0.0; BLOCK];
        let ctx = BlockCtx::new(&dry);
        // silence: no gain reading, peaks 0
        let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
        c.process(&mut l, &mut r, &FxBlock::new(1, [64; 4]), &ctx);
        let m = c.take_meters();
        assert_eq!((m.gain, m.gain_db, m.in_pk, m.out_pk), (64, None, 0.0, 0.0));
        for k in 0..20 {
            let mut l = tone(0.3, k);
            let mut r = l;
            c.process(&mut l, &mut r, &FxBlock::new(1, [127, 100, 64, 64]), &ctx);
        }
        let m = c.take_meters();
        assert!(m.gain_db.is_some() && m.in_pk > 0.29 && m.out_pk > 0.0);
        assert_eq!(c.take_meters().gain_db, None, "take clears the holds");
    }

    #[test]
    fn mono_block_keeps_channels_equal() {
        crate::math::enable_ftz();
        let dry = [0.0; BLOCK];
        let ctx = BlockCtx::new(&dry);
        for sub in 0..8 {
            let mut c = Comp::new();
            for k in 0..10 {
                let mut l = tone(0.5, k);
                let mut r = l;
                c.process(&mut l, &mut r, &FxBlock::new(sub, [100, 64, 64, 64]), &ctx);
                assert_eq!(l, r, "sub {sub}");
                assert!(l.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
            }
        }
    }

    #[test]
    fn hiss_guard_flag_toggles_low_level_pullback() {
        crate::math::enable_ftz();
        let dry = [0.0; BLOCK];
        let ctx = BlockCtx::new(&dry);
        // -74 dBFS signal with high drive boost (CS-3, Sustain=127, Level=64).
        let amp = 0.0002;
        let blk = FxBlock::new(COMP_CS3, [127, 0, 64, 64]);
        let mut guarded = Comp::new();
        let mut unguarded = Comp::new();
        let tone_on = ToneCfg::default();
        assert!(tone_on.comp_hiss_guard());
        let mut tone_off = ToneCfg::default();
        tone_off.set_comp_hiss_guard(false);
        assert!(!tone_off.comp_hiss_guard());

        let (mut pk_on, mut pk_off) = (0.0f32, 0.0f32);
        for k in 0..120 {
            let mut l1 = tone(amp, k);
            let mut r1 = l1;
            guarded.process_with_tone(&mut l1, &mut r1, &blk, &tone_on, &ctx);
            pk_on = l1.iter().fold(0.0f32, |m, &x| m.max(x.abs()));

            let mut l2 = tone(amp, k);
            let mut r2 = l2;
            unguarded.process_with_tone(&mut l2, &mut r2, &blk, &tone_off, &ctx);
            pk_off = l2.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        }
        assert!(pk_off > pk_on * 4.0, "hiss guard off keeps full boost ({pk_off} vs {pk_on})");
    }

    #[test]
    fn clean_blend_100pct_is_bit_exact_unity_mono_and_stereo() {
        crate::math::enable_ftz();
        let cases = [(0u8, "Opto"), (COMP_BLEND, "Blend"), (COMP_SQUEEZER, "Squeezer")];
        for (model, name) in cases {
            for hiss_guard in [false, true] {
                for stereo in [false, true] {
                    let mut st = CompState::default();
                    let p = [127u8, 127, 127, 127];
                    let mut sample_t = 0usize;
                    for _blk in 0..200 {
                        let mut l = [0.0f32; BLOCK];
                        let mut r = [0.0f32; BLOCK];
                        for i in 0..BLOCK {
                            let xl = 0.25 * (2.0 * core::f32::consts::PI * 220.0 * (sample_t + i) as f32 / 48_000.0).sin();
                            l[i] = xl;
                            r[i] = if stereo {
                                0.18 * (2.0 * core::f32::consts::PI * 330.0 * (sample_t + i) as f32 / 48_000.0).cos()
                            } else {
                                xl
                            };
                        }
                        let dry_l = l;
                        let dry_r = r;
                        comp_process_ex(&mut st, model, &p, hiss_guard, &mut l, &mut r);
                        for i in 0..BLOCK {
                            assert_eq!(
                                l[i].to_bits(),
                                dry_l[i].to_bits(),
                                "{name} hg={hiss_guard} stereo={stereo} L sample {i} mismatch"
                            );
                            assert_eq!(
                                r[i].to_bits(),
                                dry_r[i].to_bits(),
                                "{name} hg={hiss_guard} stereo={stereo} R sample {i} mismatch"
                            );
                        }
                        sample_t += BLOCK;
                    }
                }
            }
        }
    }
}
