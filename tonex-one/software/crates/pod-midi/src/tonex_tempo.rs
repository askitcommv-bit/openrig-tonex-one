//! Tap tempo and tempo sync (firmware v1.3.52, tracker y1).
//!
//! The pedal keeps one BPM (in flash) and, per preset and per block, the beat division a Delay's
//! Time or a Mod's Rate follows. It counts taps itself (a MIDI button mapped to Tap Tempo, or the
//! app's Tap button) and turns BPM + division into the block's `p0`, so a controller plugged
//! straight into the pedal gets what the app shows. Mirrors the firmware's `fw/tempo.h` and
//! `fw/fx_curves.h`; both sides test the same rules.
//!
//! Older firmware has none of this: the app then counts the taps and sends each synced block its
//! `p0` itself, as before ([`TapCounter`], [`block_p0`]).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::tonex::{
    fx_effective_block, fx_sub_model, FXEXT_LOFI_DELAY, FXMOD2_SLICER, FXMOD_MODERN_STEREO, FX_DELAY, FX_DYNEQ,
    FX_FILTER, FX_MOD, FX_MOD2, FX_NUM_BLOCKS,
};

/// First firmware that keeps the tempo and counts taps itself.
pub const TEMPO_FW: (u8, u8, u8) = (1, 3, 52);

/// First firmware that knows the 1/16 division (#36). Between [`TEMPO_FW`] and this one the pedal
/// reads it as Free; before [`TEMPO_FW`] the app works the Time / Rate out itself, so 1/16 works.
pub const SIXTEENTH_FW: (u8, u8, u8) = (1, 3, 69);

/// The pedal's MIDI map action for a tap (`fw/midi_map.h` `MM_ACT_TAP_TEMPO`).
pub const PEDAL_ACT_TAP_TEMPO: u8 = 24;

/// First firmware with exact beat-clock downbeat sync (`0x4F 04` Beat One, #141).
pub const BEAT_CLOCK_FW: (u8, u8, u8) = (1, 4, 7);

/// First firmware with LFO Auto-Filter tempo sync and 24-PPQN MIDI Clock follower (#193).
pub const FILTER_TEMPO_FW: (u8, u8, u8) = (1, 4, 45);

/// The pedal's MIDI map action for Beat One downbeat reset (`fw/midi_map.h` `MM_ACT_BEAT_ONE`).
pub const PEDAL_ACT_BEAT_ONE: u8 = 27;

/// BPM range (the pedal keeps it x10).
pub const BPM_MIN: f32 = 40.0;
pub const BPM_MAX: f32 = 240.0;
pub const BPM_DEFAULT: f32 = 120.0;

/// A beat division, numbered as the firmware numbers it (`TEMPO_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum TempoSubdiv {
    /// The block keeps its own Time / Rate.
    #[default]
    Free,
    Quarter,
    Dotted8th,
    Eighth,
    Triplet8th,
    Half,
    /// Firmware v1.3.69+ ([`SIXTEENTH_FW`], #36).
    Sixteenth,
}

impl TempoSubdiv {
    /// In wire order (the firmware's numbers).
    pub const ALL: [TempoSubdiv; 7] = [
        TempoSubdiv::Free,
        TempoSubdiv::Quarter,
        TempoSubdiv::Dotted8th,
        TempoSubdiv::Eighth,
        TempoSubdiv::Triplet8th,
        TempoSubdiv::Half,
        TempoSubdiv::Sixteenth,
    ];

    /// In the order the menus list them: the common ones first, 1/16 after the eighths.
    pub const MENU: [TempoSubdiv; 7] = [
        TempoSubdiv::Free,
        TempoSubdiv::Quarter,
        TempoSubdiv::Dotted8th,
        TempoSubdiv::Eighth,
        TempoSubdiv::Triplet8th,
        TempoSubdiv::Sixteenth,
        TempoSubdiv::Half,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TempoSubdiv::Free => "Free",
            TempoSubdiv::Quarter => "1/4",
            TempoSubdiv::Dotted8th => "1/8d",
            TempoSubdiv::Eighth => "1/8",
            TempoSubdiv::Triplet8th => "1/8t",
            TempoSubdiv::Half => "1/2",
            TempoSubdiv::Sixteenth => "1/16",
        }
    }

    pub fn wire(self) -> u8 {
        self as u8
    }

    /// Unknown numbers (newer firmware) read as Free.
    pub fn from_wire(v: u8) -> TempoSubdiv {
        Self::ALL.get(v as usize).copied().unwrap_or_default()
    }

    /// One beat of this division in ms at `bpm` (Free counts as a quarter note).
    pub fn delay_ms(self, bpm: f32) -> f32 {
        let q = 60_000.0 / clamp_bpm(bpm);
        match self {
            TempoSubdiv::Free | TempoSubdiv::Quarter => q,
            TempoSubdiv::Dotted8th => q * 0.75,
            TempoSubdiv::Eighth => q * 0.5,
            TempoSubdiv::Triplet8th => q / 3.0,
            TempoSubdiv::Half => q * 2.0,
            TempoSubdiv::Sixteenth => q * 0.25,
        }
    }

    /// An LFO cycling once per this division, in Hz.
    pub fn lfo_hz(self, bpm: f32) -> f32 {
        1000.0 / self.delay_ms(bpm)
    }
}

pub fn clamp_bpm(bpm: f32) -> f32 {
    if bpm.is_finite() { bpm.clamp(BPM_MIN, BPM_MAX) } else { BPM_DEFAULT }
}

/// BPM as the pedal keeps it (x10, one decimal).
pub fn bpm_x10(bpm: f32) -> u16 {
    (clamp_bpm(bpm) * 10.0).round() as u16
}

/// A preset's tempo sync: per block, the division its Time / Rate follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TonexTempoCfg {
    pub div: [TempoSubdiv; FX_NUM_BLOCKS],
}

impl TonexTempoCfg {
    /// Nothing synced (presets made before v1.4.84, and every new one).
    pub fn is_free(&self) -> bool {
        self.div.iter().all(|d| *d == TempoSubdiv::Free)
    }

    pub fn get(&self, block: usize) -> TempoSubdiv {
        self.div.get(block).copied().unwrap_or_default()
    }

    pub fn set(&mut self, block: usize, div: TempoSubdiv) {
        if let Some(d) = self.div.get_mut(block) {
            *d = div;
        }
    }

    pub fn to_wire(&self) -> [u8; FX_NUM_BLOCKS] {
        std::array::from_fn(|b| self.div[b].wire())
    }

    pub fn from_wire(w: &[u8]) -> TonexTempoCfg {
        TonexTempoCfg { div: std::array::from_fn(|b| TempoSubdiv::from_wire(w.get(b).copied().unwrap_or(0) & 0x7F)) }
    }
}

/// Saved as the firmware's numbers, one per block.
impl Serialize for TonexTempoCfg {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_wire().serialize(s)
    }
}

impl<'de> Deserialize<'de> for TonexTempoCfg {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(TonexTempoCfg::from_wire(&Vec::<u8>::deserialize(d)?))
    }
}

/// What the pedal's state dump says about tempo (v1.3.52+: `<div[14]> <bpm_x10 hi7 lo7>` after
/// the 4-Tap settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TonexTempoState {
    pub cfg: TonexTempoCfg,
    pub bpm_x10: u16,
}

/// Bytes the tempo adds to the state dump.
pub const TEMPO_DUMP_LEN: usize = FX_NUM_BLOCKS + 2;

impl TonexTempoState {
    pub fn from_dump(b: &[u8]) -> Option<TonexTempoState> {
        if b.len() < TEMPO_DUMP_LEN {
            return None;
        }
        let x10 = ((b[FX_NUM_BLOCKS] as u16 & 0x7F) << 7) | (b[FX_NUM_BLOCKS + 1] as u16 & 0x7F);
        Some(TonexTempoState { cfg: TonexTempoCfg::from_wire(&b[..FX_NUM_BLOCKS]), bpm_x10: x10 })
    }

    pub fn bpm(&self) -> f32 {
        clamp_bpm(self.bpm_x10 as f32 / 10.0)
    }
}

/// `TEMPO` (`0x4F`) messages.
pub fn msg_set_bpm(bpm: f32) -> [u8; 9] {
    let x = bpm_x10(bpm);
    [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 0x00, ((x >> 7) & 0x7F) as u8, (x & 0x7F) as u8, 0xF7]
}

pub fn msg_tap() -> [u8; 7] {
    [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 0x01, 0xF7]
}

/// Every block's division of `Some(slot)` (`0..=149`) or the live preset (`None`).
/// `Some(127)` wraps in `0x6A` so it never collides with the legacy `0x7F` live sentinel.
pub fn msg_set_all_opt(slot: Option<u8>, cfg: &TonexTempoCfg) -> Vec<u8> {
    let mut payload = Vec::with_capacity(2 + FX_NUM_BLOCKS);
    payload.push(0x03);
    payload.push(slot.map_or(0x7F, |s| s & 0x7F));
    payload.extend_from_slice(&cfg.to_wire());
    if let Some(s) = slot.filter(|&s| s >= 127) {
        crate::tonex_proto::wrap_slot_ext(s as usize, 0x4F, &payload)
    } else {
        let mut m = Vec::with_capacity(6 + payload.len());
        m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x4F]);
        m.extend_from_slice(&payload);
        m.push(0xF7);
        m
    }
}

/// Every block's division of a slot (`0..=149`) or the live preset (`0x7F`).
pub fn msg_set_all(slot_or_live: u8, cfg: &TonexTempoCfg) -> Vec<u8> {
    msg_set_all_opt((slot_or_live != 0x7F).then_some(slot_or_live), cfg)
}

/// The tap rule (the firmware's, and the app's before v1.4.84): the last 5 taps; a gap over 2 s
/// starts again; gaps between 0.15 and 2 s count; their average gives a whole BPM, 40..240.
/// Used for firmware older than [`TEMPO_FW`], where the app still counts.
#[derive(Debug, Clone, Default)]
pub struct TapCounter {
    t: Vec<u64>,
}

impl TapCounter {
    /// A tap at `now_ms` (any ms clock). The new BPM, or None while there's no tempo yet.
    pub fn tap(&mut self, now_ms: u64) -> Option<f32> {
        if self.t.last().is_some_and(|&l| now_ms < l || now_ms - l > 2000) {
            self.t.clear();
        }
        if self.t.len() == 5 {
            self.t.remove(0);
        }
        self.t.push(now_ms);
        let gaps: Vec<u64> = self.t.windows(2).map(|w| w[1].saturating_sub(w[0])).filter(|&d| d > 150 && d < 2000).collect();
        if gaps.is_empty() {
            return None;
        }
        let (sum, n) = (gaps.iter().sum::<u64>(), gaps.len() as u64);
        let bpm = (60_000 * n + sum / 2) / sum;
        Some(bpm.clamp(BPM_MIN as u64, BPM_MAX as u64) as f32)
    }
}

/// What follows the tempo in a block (by its effective category).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempoKind {
    /// Delay Time, in ms.
    Delay,
    /// Mod Rate, in Hz.
    Mod,
    /// Mod 2 Rate (the Rotary's horn, or Pattern Slicer), in Hz.
    Mod2,
    /// Lo-Fi / Glitch Delay Time, in ms (quadratic 20..1500 ms).
    LofiDelay,
    /// LFO Auto-Filter Rate (Filter sub-model 4), in Hz (0.25..7.75 Hz).
    Filter,
}

/// Block `blk` with model `raw_model`: what it can sync, and its sub-model.
pub fn tempo_kind(blk: usize, raw_model: u8) -> Option<(TempoKind, u8)> {
    let sub = fx_sub_model(blk, raw_model);
    let kind = match fx_effective_block(blk, raw_model) {
        FX_DELAY => TempoKind::Delay,
        FX_MOD if sub < FXMOD_MODERN_STEREO => TempoKind::Mod,
        FX_MOD2 => TempoKind::Mod2,
        FX_DYNEQ if sub == FXEXT_LOFI_DELAY => TempoKind::LofiDelay,
        FX_FILTER if sub == 4 => TempoKind::Filter,
        _ => return None,
    };
    Some((kind, sub))
}

/// Mod Rate in Hz at `p0` (`fx_curve_mod_hz`: Pitch Vibrato, mode 4, reaches higher).
pub fn mod_rate_hz(sub: u8, p0: u8) -> f32 {
    0.12 + p0 as f32 * (if sub == 4 { 8.5 } else { 5.5 } / 127.0)
}

/// Mod 2 Rate in Hz at `p0` (`fx_curve_mod2_hz`: the Rotary's Rate is its horn, 0.8..8 Hz;
/// Pattern Slicer runs 0.5..12 Hz).
pub fn mod2_rate_hz(sub: u8, p0: u8) -> f32 {
    if sub == FXMOD2_SLICER {
        0.5 + p0 as f32 * (11.5 / 127.0)
    } else if sub == 5 {
        0.8 + p0 as f32 * (7.2 / 127.0)
    } else {
        0.15 + p0 as f32 * (if sub == 3 || sub == 4 { 10.5 } else { 6.5 } / 127.0)
    }
}

/// Lo-Fi / Glitch Delay Time in ms at `p0` (quadratic 20..1500 ms).
pub fn lofi_delay_ms(p0: u8) -> f32 {
    let t = p0 as f32 / 127.0;
    20.0 + 1480.0 * t * t
}

/// LFO Auto-Filter Rate in Hz at `p0` (`fx_curve_filter_lfo_hz`: 0.25..7.75 Hz).
pub fn filter_lfo_hz(p0: u8) -> f32 {
    0.25 + p0 as f32 * (7.5 / 127.0)
}

/// The block's Time (ms) or Rate (Hz) at `p0`. `sdram`: the pedal runs the 2-second delays.
pub fn curve(kind: TempoKind, sub: u8, sdram: bool, p0: u8) -> f32 {
    match kind {
        TempoKind::Delay if sdram => crate::tonex::delay_time_ms_sdram(sub, p0),
        TempoKind::Delay => crate::tonex::delay_time_ms(sub, p0),
        TempoKind::Mod => mod_rate_hz(sub, p0),
        TempoKind::Mod2 => mod2_rate_hz(sub, p0),
        TempoKind::LofiDelay => lofi_delay_ms(p0),
        TempoKind::Filter => filter_lfo_hz(p0),
    }
}

/// The `p0` whose value is nearest `target` (the firmware's `tempo_p0_for`: every curve rises with
/// p0, so a binary search; targets past an end land on 0 or 127).
pub fn p0_for(kind: TempoKind, sub: u8, sdram: bool, target: f32) -> u8 {
    let (mut lo, mut hi) = (0u8, 127u8);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if curve(kind, sub, sdram, mid) < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo > 0 && target - curve(kind, sub, sdram, lo - 1) < curve(kind, sub, sdram, lo) - target {
        lo -= 1;
    }
    lo
}

/// The `p0` that puts block `blk` (model `raw_model`) on `div` at `bpm`; None when it can't sync
/// or isn't synced.
pub fn block_p0(blk: usize, raw_model: u8, div: TempoSubdiv, bpm: f32, sdram: bool) -> Option<u8> {
    if div == TempoSubdiv::Free {
        return None;
    }
    let (kind, sub) = tempo_kind(blk, raw_model)?;
    let target = match kind {
        TempoKind::Delay | TempoKind::LofiDelay => div.delay_ms(bpm),
        TempoKind::Mod | TempoKind::Mod2 | TempoKind::Filter => div.lfo_hz(bpm),
    };
    Some(p0_for(kind, sub, sdram, target))
}

/// A tap on a block left on Free: a Delay takes one beat (a quarter note) as its Time, and its
/// knob stays free to turn afterwards; a Mod on Free keeps its own Rate. The firmware's
/// `dsp_tempo_tap_free` (v1.3.52).
pub fn tap_free_p0(blk: usize, raw_model: u8, div: TempoSubdiv, bpm: f32, sdram: bool) -> Option<u8> {
    if div != TempoSubdiv::Free
        || !matches!(tempo_kind(blk, raw_model)?.0, TempoKind::Delay | TempoKind::LofiDelay)
    {
        return None;
    }
    block_p0(blk, raw_model, TempoSubdiv::Quarter, bpm, sdram)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_sets_a_free_delay_to_one_beat_and_leaves_free_mods_alone() {
        let q = block_p0(FX_DELAY, 1, TempoSubdiv::Quarter, 90.0, true);
        assert!(q.is_some());
        assert_eq!(tap_free_p0(FX_DELAY, 1, TempoSubdiv::Free, 90.0, true), q);
        assert_eq!(tap_free_p0(FX_DELAY, 1, TempoSubdiv::Eighth, 90.0, true), None, "synced: the tempo moves it");
        assert_eq!(tap_free_p0(FX_MOD, 0, TempoSubdiv::Free, 90.0, true), None, "a Mod on Free keeps its Rate");
    }

    /// fw tests/test_tempo.c, the same cases.
    #[test]
    fn taps_follow_the_firmwares_rule() {
        let mut t = TapCounter::default();
        assert_eq!(t.tap(1000), None, "one tap: nothing yet");
        assert_eq!(t.tap(1500), Some(120.0));
        let mut u = TapCounter::default();
        u.tap(0);
        u.tap(480);
        assert_eq!(u.tap(1000), Some(120.0), "uneven taps average");
        let mut g = TapCounter::default();
        g.tap(0);
        assert_eq!(g.tap(500), Some(120.0));
        assert_eq!(g.tap(3000), None, "a long gap starts again");
        assert_eq!(g.tap(3750), Some(80.0));
        let mut b = TapCounter::default();
        b.tap(0);
        assert_eq!(b.tap(100), None, "a bounce isn't a beat");
        assert_eq!(b.tap(600), Some(120.0));
        let mut f = TapCounter::default();
        f.tap(0);
        assert_eq!(f.tap(151), Some(240.0), "fast taps clamp at 240");
        let mut s = TapCounter::default();
        s.tap(0);
        assert_eq!(s.tap(1900), Some(40.0), "slow taps clamp at 40");
        let mut w = TapCounter::default();
        let mut now = 0;
        for _ in 0..6 {
            w.tap(now);
            now += 600;
        }
        assert_eq!(w.tap(now), Some(100.0));
        let mut bpm = None;
        for _ in 0..4 {
            now += 400;
            bpm = w.tap(now);
        }
        assert_eq!(bpm, Some(150.0), "the last five taps only");
    }

    #[test]
    fn divisions_in_ms_and_hz() {
        assert_eq!(TempoSubdiv::Quarter.delay_ms(120.0), 500.0);
        assert_eq!(TempoSubdiv::Dotted8th.delay_ms(120.0), 375.0);
        assert_eq!(TempoSubdiv::Half.delay_ms(120.0), 1000.0);
        assert!((TempoSubdiv::Triplet8th.delay_ms(120.0) - 166.667).abs() < 0.01);
        assert!((TempoSubdiv::Dotted8th.lfo_hz(120.0) - 8.0 / 3.0).abs() < 0.001);
        assert!((TempoSubdiv::Eighth.lfo_hz(120.0) - 4.0).abs() < 0.001);
        // #36, as fw/tempo.h TEMPO_SIXTEENTH: 125 ms and 8 Hz at 120 BPM.
        assert!((TempoSubdiv::Sixteenth.delay_ms(120.0) - 125.0).abs() < 0.001);
        assert!((TempoSubdiv::Sixteenth.lfo_hz(120.0) - 8.0).abs() < 0.001);
        assert_eq!(TempoSubdiv::Sixteenth.wire(), 6, "fw/tempo.h TEMPO_SIXTEENTH");
        let mut menu = TempoSubdiv::MENU.to_vec();
        menu.sort_by_key(|d| d.wire());
        assert_eq!(menu, TempoSubdiv::ALL, "the menu lists every division once");
        assert_eq!(TempoSubdiv::Quarter.delay_ms(10.0), 1500.0, "clamped to 40 BPM");
    }

    #[test]
    fn wire_numbers_are_the_firmwares() {
        for (i, d) in TempoSubdiv::ALL.iter().enumerate() {
            assert_eq!(d.wire(), i as u8);
            assert_eq!(TempoSubdiv::from_wire(i as u8), *d);
        }
        assert_eq!(TempoSubdiv::from_wire(9), TempoSubdiv::Free, "newer numbers read as Free");
        assert_eq!(msg_set_bpm(120.0), [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 0, 9, 48, 0xF7], "1200 = 9 x 128 + 48");
        assert_eq!(msg_tap(), [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 1, 0xF7]);
        let mut c = TonexTempoCfg::default();
        c.set(FX_DELAY, TempoSubdiv::Dotted8th);
        let m = msg_set_all(0x7F, &c);
        assert_eq!(&m[..7], &[0xF0, 0x7D, 0x4E, 0x32, 0x4F, 3, 0x7F]);
        assert_eq!(m.len(), 7 + FX_NUM_BLOCKS + 1);
        assert_eq!(m[7 + FX_DELAY], 2);
        let mut dump = c.to_wire().to_vec();
        dump.extend_from_slice(&[9, 48]);
        let st = TonexTempoState::from_dump(&dump).unwrap();
        assert_eq!((st.cfg, st.bpm()), (c, 120.0));
        assert!(TonexTempoState::from_dump(&dump[..5]).is_none(), "older firmware: no tempo");
    }

    #[test]
    fn presets_save_only_what_is_synced() {
        let c = TonexTempoCfg::default();
        assert!(c.is_free());
        let mut d = c;
        d.set(FX_MOD, TempoSubdiv::Eighth);
        let json = serde_json::to_string(&d).unwrap();
        let back: TonexTempoCfg = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
        let short: TonexTempoCfg = serde_json::from_str("[0, 0, 0]").unwrap();
        assert!(short.is_free(), "a shorter list (fewer blocks) reads as Free");
    }

    /// The firmware's curves (fx_curves.h) and its p0 search, value for value.
    #[test]
    fn p0_is_the_nearest_on_every_curve() {
        for kind in [TempoKind::Delay, TempoKind::Mod, TempoKind::Mod2, TempoKind::LofiDelay, TempoKind::Filter] {
            for sub in 0..=6u8 {
                for sdram in [false, true] {
                    let is_delay = matches!(kind, TempoKind::Delay | TempoKind::LofiDelay);
                    let mut target = if is_delay { 10.0 } else { 0.05 };
                    let step = if is_delay { 7.3 } else { 0.037 };
                    while target < if is_delay { 2100.0 } else { 12.0 } {
                        let p = p0_for(kind, sub, sdram, target);
                        let best = (curve(kind, sub, sdram, p) - target).abs();
                        assert!((0..128u8).all(|q| best <= (curve(kind, sub, sdram, q) - target).abs() + 1e-4));
                        target += step;
                    }
                }
            }
        }
        assert!((mod2_rate_hz(5, 127) - 8.0).abs() < 1e-4, "Rotary horn tops out at 8 Hz");
        assert!((mod2_rate_hz(FXMOD2_SLICER, 0) - 0.5).abs() < 1e-4, "Slicer starts at 0.5 Hz");
        assert!((mod2_rate_hz(FXMOD2_SLICER, 127) - 12.0).abs() < 1e-4, "Slicer tops out at 12 Hz");
        assert!((lofi_delay_ms(0) - 20.0).abs() < 1e-4, "Lo-Fi Delay starts at 20 ms");
        assert!((lofi_delay_ms(127) - 1500.0).abs() < 1e-4, "Lo-Fi Delay tops out at 1500 ms");
        assert!((mod_rate_hz(4, 127) - 8.62).abs() < 1e-4, "Pitch Vibrato tops out at 8.62 Hz");
        assert!((filter_lfo_hz(0) - 0.25).abs() < 1e-4, "LFO Auto-Filter starts at 0.25 Hz");
        assert!((filter_lfo_hz(127) - 7.75).abs() < 1e-4, "LFO Auto-Filter tops out at 7.75 Hz");
        let lofi_raw = crate::tonex::fx_encode_model(FX_DELAY, FX_DYNEQ, FXEXT_LOFI_DELAY);
        assert_eq!(tempo_kind(FX_DELAY, lofi_raw), Some((TempoKind::LofiDelay, FXEXT_LOFI_DELAY)));
        assert!(block_p0(FX_DELAY, lofi_raw, TempoSubdiv::Quarter, 120.0, true).is_some());
        assert_eq!(tempo_kind(FX_FILTER, 4), Some((TempoKind::Filter, 4)));
        assert_eq!(tempo_kind(FX_FILTER, 0), None);
        assert_eq!(tempo_kind(FX_FILTER, 5), None);
        let p_flt = block_p0(FX_FILTER, 4, TempoSubdiv::Quarter, 120.0, true).unwrap();
        assert!((filter_lfo_hz(p_flt) - 2.0).abs() < 0.04);
        assert_eq!(tap_free_p0(FX_FILTER, 4, TempoSubdiv::Free, 120.0, true), None);
    }

    #[test]
    fn only_delay_and_mod_blocks_sync() {
        assert!(block_p0(FX_DELAY, 1, TempoSubdiv::Quarter, 120.0, true).is_some());
        assert_eq!(block_p0(FX_DELAY, 1, TempoSubdiv::Free, 120.0, true), None);
        assert_eq!(block_p0(crate::tonex::FX_NUM_BLOCKS - 1, 0, TempoSubdiv::Quarter, 120.0, true).is_some(), tempo_kind(FX_NUM_BLOCKS - 1, 0).is_some());
        let p = block_p0(FX_DELAY, 1, TempoSubdiv::Quarter, 120.0, true).unwrap();
        assert!((crate::tonex::delay_time_ms_sdram(1, p) - 500.0).abs() < 15.0);
    }
}
