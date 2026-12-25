//! Whether a slot still holds the preset the unsaved edits belong to is a question about the sound:
//! the pedal may answer with other bytes in places the preset doesn't play.

use super::*;
use crate::views::unsaved;
use openrig_core::rig::NodeId;

const SLOT: u8 = 2;

/// `m`'s saved preset `slot` as the pedal reports it. `leftovers`: with other settings in what no
/// block of it plays.
fn reported(m: &TonexManager, slot: u8, leftovers: bool) -> tonex::StoredPreset {
    let snap = m.preset_snapshot(slot);
    let mut fx = TonexManager::fx_state_from_snapshot(&snap, snap.knobs);
    if leftovers {
        let mut eq = MultiBandEqCfg::default().to_bytes();
        eq.iter_mut().for_each(|b| *b = 99);
        assert!(!fx_is_multiband_eq(&fx.blocks, FX_REVERB));
        fx.eq_ext_blocks[FX_REVERB] = Some(eq);
        assert!((0..FX_NUM_BLOCKS).all(|b| !fx_is_dyneq(&fx.blocks, b)), "no Dynamic EQ in it");
        let mut dyneq = fx.dyneq.unwrap();
        dyneq.preset.bands[0].freq_cc ^= 0x15;
        fx.dyneq = Some(dyneq);
    }
    tonex::StoredPreset {
        gain: snap.gain,
        bass: snap.bass,
        mid: snap.mid,
        treble: snap.treble,
        volume: snap.volume,
        color_idx: snap.color_idx,
        route_mode: snap.route_mode,
        fx,
    }
}

/// The pedal reports `slot`: what plays now, then the stored preset.
pub(super) fn plays(m: &mut TonexManager, slot: u8, live_leftovers: bool, stored_leftovers: bool) {
    m.suppress_hw_readback_until = None;
    let live = reported(m, slot, live_leftovers);
    m.apply_fx_state(live.fx);
    let stored = reported(m, slot, stored_leftovers);
    m.on_stored_preset(slot, Some(&stored));
}

#[test]
fn leftovers_in_a_stored_preset_are_no_edits_and_drop_none() {
    let mut m = TonexManager::new(egui::Context::default());
    m.keep_bank_files = true;
    m.fw_ver = Some((1, 4, 15));
    m.pedal_setlist = PedalSetlist::Known(m.active_setlist);
    m.device = Some(recording_pedal::connect().0);
    m.valid_mask = 0xFFFF;
    m.apply(TonexIntent::SelectSlot(SLOT));
    plays(&mut m, SLOT, false, true);
    assert_eq!(m.active_slot, SLOT);
    assert!(!m.is_dirty(), "nobody edited it");

    let turned = m.fx[FX_COMP].p[1] ^ 0x20;
    m.apply(TonexIntent::SetFxParam { block: FX_COMP, pidx: 1, value: turned });
    assert!(m.is_dirty());
    let ctx = egui::Context::default();
    unsaved::publish(&ctx, &m);
    let marked: Vec<usize> = (0..FX_NUM_BLOCKS).filter(|&b| !unsaved::node_changes(&ctx, &m, NodeId::Block(b)).is_empty()).collect();
    assert_eq!(marked, [FX_COMP], "only what was turned is marked");

    m.apply(TonexIntent::SelectSlot(SLOT + 1));
    plays(&mut m, SLOT + 1, true, false);
    assert!(!m.is_dirty() && m.is_slot_dirty(SLOT));
    for (live, stored) in [(true, false), (false, true), (true, true)] {
        m.apply(TonexIntent::SelectSlot(SLOT));
        plays(&mut m, SLOT, live, stored);
        assert!(m.is_dirty(), "the edit is still there");
        assert_eq!(m.fx[FX_COMP].p[1], turned);
        m.apply(TonexIntent::SelectSlot(SLOT + 1));
        plays(&mut m, SLOT + 1, stored, live);
        assert!(!m.is_dirty());
    }
}
