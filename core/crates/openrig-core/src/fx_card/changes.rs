//! What differs from the saved block, named the way the card names it ("Mix", "On/Off",
//! "Wet Low Cut"), for the header's unsaved hover. Settings compare as they play (a setting left
//! at its default equals no setting).

use super::AssetKind;
use openrig_fx::catalog::{Family, ModelSpec};
use openrig_fx::chain::ChainBlock;
use openrig_fx::dsp::cab::CAB_FLAG_DUAL_IR_MIX;
use openrig_fx::dsp::delay::MtapUnit;

/// Unsaved changes of `b` against `saved`.
pub(crate) fn list(
    b: &ChainBlock,
    saved: &ChainBlock,
    spec: Option<&ModelSpec>,
    lanes: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |s: &str| out.push(s.to_string());
    let same_family = b.family() == saved.family();
    if b.model != saved.model {
        add(if same_family { "Model" } else { "Type" });
    }
    if b.enabled != saved.enabled {
        add("On/Off");
    }
    if same_family {
        for i in 0..4 {
            if b.p[i] != saved.p[i] {
                match spec.map(|m| &m.params[i]) {
                    Some(p) if p.hidden => {}
                    Some(p) => add(p.label),
                    None => add(["Knob 1", "Knob 2", "Knob 3", "Knob 4"][i]),
                }
            }
        }
    }
    if lanes && b.lane != saved.lane {
        add("Path");
    }
    if !same_family {
        // Another family's settings mean nothing here: the type change says it all.
        return out;
    }
    if b.sync != saved.sync {
        add("Tempo Sync");
    }

    let (t, st) = (b.tone.unwrap_or_default(), saved.tone.unwrap_or_default());
    if t.kill_dry() != st.kill_dry() {
        add("Kill Dry");
    }
    if t.gate_sidechain() != st.gate_sidechain() {
        add("Key Source");
    }
    if b.family() == Some(Family::Reverb) && t.shimmer_interval() != st.shimmer_interval() {
        add("Interval");
    }
    let wet = |t: &openrig_fx::block::ToneCfg| match b.family() {
        Some(Family::Reverb) => (t.rev_lo_cc, t.rev_hi_cc),
        _ => (t.dly_lo_cc, t.dly_hi_cc),
    };
    let (w, sw) = (wet(&t), wet(&st));
    if w.0 != sw.0 {
        add("Wet Low Cut");
    }
    if w.1 != sw.1 {
        add("Wet High Cut");
    }

    let (e, se) = (b.eq.unwrap_or_default(), saved.eq.unwrap_or_default());
    if e.bands != se.bands || e.flags != se.flags {
        add("EQ Bands");
    }
    if e.level_cc != se.level_cc {
        add("Output Level");
    }
    let (c, sc) = (
        b.eq_cut.unwrap_or_default(),
        saved.eq_cut.unwrap_or_default(),
    );
    if c.lo_cc != sc.lo_cc || t.eq_lo_slope() != st.eq_lo_slope() {
        add("Low Cut");
    }
    if c.hi_cc != sc.hi_cc || t.eq_hi_slope() != st.eq_hi_slope() {
        add("High Cut");
    }

    let (m, sm) = (
        b.cab_mic.unwrap_or_default(),
        saved.cab_mic.unwrap_or_default(),
    );
    let dual = m.flags & CAB_FLAG_DUAL_IR_MIX != 0;
    if (m.mic1_type, m.mic1_pos, m.mic1_angle, m.mic1_dist)
        != (sm.mic1_type, sm.mic1_pos, sm.mic1_angle, sm.mic1_dist)
    {
        add("Mic 1");
    }
    if (m.mic2_type, m.mic2_pos, m.mic2_angle, m.mic2_dist)
        != (sm.mic2_type, sm.mic2_pos, sm.mic2_angle, sm.mic2_dist)
    {
        add("Mic 2");
    }
    if m.mic_blend != sm.mic_blend {
        add(if dual { "IR Blend" } else { "Mic Blend" });
    }
    if m.mic2_phase != sm.mic2_phase {
        add(if dual { "IR 2 Phase" } else { "Mic 2 Phase" });
    }
    if m.room_mix != sm.room_mix {
        add("Room");
    }
    if m.flags & 0x03 != sm.flags & 0x03 {
        add("Mute");
    }
    if m.lo_slope() != sm.lo_slope() || m.hi_slope() != sm.hi_slope() {
        add("Cut Slopes");
    }
    if (m.flags ^ sm.flags) & CAB_FLAG_DUAL_IR_MIX != 0 {
        add("Dual IR Mix");
    }

    if b.mtap.unwrap_or_else(MtapUnit::legacy) != saved.mtap.unwrap_or_else(MtapUnit::legacy) {
        add("Taps");
    }
    let (tw, stw) = (b.twin.unwrap_or_default(), saved.twin.unwrap_or_default());
    if tw.rate() != stw.rate() {
        add("Mod Rate");
    }
    if tw.sat() != stw.sat() {
        add("Saturation");
    }
    if tw.spacing() != stw.spacing() {
        add("Spacing");
    }
    for kind in [AssetKind::Nam, AssetKind::Ir, AssetKind::Ir2] {
        let (a, sa) = (b.asset(kind.role()), saved.asset(kind.role()));
        if a.map(|x| (&x.sha256, &x.path, &x.name)) != sa.map(|x| (&x.sha256, &x.path, &x.name)) {
            add(kind.label());
        }
    }
    out
}
