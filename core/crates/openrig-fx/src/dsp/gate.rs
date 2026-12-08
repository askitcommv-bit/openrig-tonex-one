//! Gate family (firmware `fx_process_gate`): 0 Classic Gate, 1 Hard Metal Gate, 2 Downward Expander.

use crate::block::{BlockCtx, FxBlock, ToneCfg};
use crate::math::{db_to_lin_approx, f_abs, fast_exp2, fast_log2, Buf};

/// A gate's detector level, gain and hold, handed from the outgoing preset's first gate to the
/// incoming one on a preset switch (firmware `fx_gate_state_t`, GitHub #24).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateState {
    pub env: f32,
    pub gain: f32,
    pub hold: u32,
}

impl Default for GateState {
    fn default() -> Self {
        Self { env: 0.0, gain: 1.0, hold: 0 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Gate {
    pub st: GateState,
}

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.st = GateState::default();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, tone: &ToneCfg, ctx: &BlockCtx) {
        let st = &mut self.st;
        let sub = b.sub & 7;
        let thresh_db = -80.0 + (b.p[0] as f32 * (60.0 / 127.0));
        let sc: Option<&Buf> = if tone.gate_sidechain() { Some(ctx.dry) } else { None };

        if sub == 2 {
            // Downward Expander: soft-knee C1 gain curve in dB + 0.2 ms attack
            let r_norm = b.p[1] as f32 * (1.0 / 126.0);
            let ratio = if b.p[1] >= 127 { 40.0 } else { 1.5 + r_norm * r_norm * 18.5 };
            let mut slope = ratio - 1.0;
            if slope > 30.0 {
                slope = 30.0;
            }
            let knee_db = b.p[2] as f32 * (20.0 / 127.0);
            let half_k = 0.5 * knee_db;
            let rel_ms = fast_exp2(b.p[3] as f32 * (6.906_89 / 127.0));
            let mut rel_c = 1.0 / (rel_ms * 48.0);
            if rel_c > 0.35 {
                rel_c = 0.35;
            }
            let atk_c = 0.10f32;

            let mut env = st.env;
            let mut gn = st.gain;
            for i in 0..48 {
                let pk = match sc {
                    Some(sc) => f_abs(sc[i]),
                    None => {
                        let al = f_abs(l[i]);
                        let ar = f_abs(r[i]);
                        if al > ar {
                            al
                        } else {
                            ar
                        }
                    }
                };
                if pk > env {
                    env += 0.50 * (pk - env);
                } else {
                    env += 0.004 * (pk - env);
                }
                let env_db = 6.0206 * fast_log2(env + 1e-6);
                let under = thresh_db - env_db;
                let att_db = if under <= -half_k {
                    0.0
                } else if knee_db > 0.1 && under < half_k {
                    let x = under + half_k;
                    slope * (x * x) / (2.0 * knee_db)
                } else {
                    slope * under
                };
                let tgt_g = if att_db <= 0.01 {
                    1.0
                } else if att_db >= 78.0 {
                    0.0
                } else {
                    fast_exp2(-att_db * (1.0 / 6.0206))
                };
                let c = if tgt_g > gn { atk_c } else { rel_c };
                gn += c * (tgt_g - gn);
                l[i] *= gn;
                r[i] *= gn;
            }
            st.env = env;
            st.gain = gn;
            st.hold = 0;
            return;
        }

        let hard = sub == 1;
        let thresh = db_to_lin_approx(thresh_db);
        let rel_ms = (if hard { 8.0 } else { 20.0 })
            + (b.p[1] as f32 * ((if hard { 180.0 } else { 480.0 }) / 127.0));
        let rel_coef = 1.0 / (rel_ms * 48.0);
        let hold_n = b.p[2] as u32 * if hard { 24 } else { 56 };
        let floor_g = if hard { 0.0 } else { b.p[3] as f32 * (0.35 / 127.0) };
        let atk_c = if hard { 0.25 } else { 0.08 };
        let (up_c, dn_c) = if hard { (0.45, 0.008) } else { (0.25, 0.002) };

        let mut env = st.env;
        let mut gn = st.gain;
        let mut hc = st.hold;
        for i in 0..48 {
            let pk = match sc {
                Some(sc) => f_abs(sc[i]),
                None => {
                    let al = f_abs(l[i]);
                    let ar = f_abs(r[i]);
                    if al > ar {
                        al
                    } else {
                        ar
                    }
                }
            };
            if pk > env {
                env += up_c * (pk - env);
            } else {
                env += dn_c * (pk - env);
            }
            if env >= thresh {
                hc = hold_n;
                gn += atk_c * (1.0 - gn);
            } else if hc > 0 {
                hc -= 1;
                gn += 0.06 * (1.0 - gn);
            } else {
                gn += rel_coef * (floor_g - gn);
            }
            l[i] *= gn;
            r[i] *= gn;
        }
        st.env = env;
        st.gain = gn;
        st.hold = hc;
    }
}
