//! Curated Showcase Setlist ("Showcase") built entirely from ToneX One's
//! 16 Built-in Amp Models, 16 Speaker Cabinets, Dual-Mic Studio Positioning, 2-Path Parallel Split,
//! and 12 Stereo FX Blocks — zero external .nam files required!

use crate::tonex::{TonexPreset, TonexSetlist};
use pod_midi::tonex::{
    default_block_lanes, TonexCabMicCfg, TonexSplitCfg, DEFAULT_CHAIN_ORDER, FX_CAB1, FX_CAB2,
    FX_COMP, FX_DELAY, FX_DRIVE, FX_EQ, FX_FILTER, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1, FX_NAM2,
    FX_PITCH, FX_REVERB, LANE_A, LANE_B, LANE_POST, LANE_PRE,
};

pub const SHOWCASE_SETLIST_NAME: &str = "Showcase";

// Mic indices (mic1_type: 0..7; mic2_type: 0=Off, 1..8 = MIC_* + 1)
const MIC_SM57: u8 = 0;
const MIC_R121: u8 = 1;
const MIC_MD421: u8 = 2;
const MIC_U87: u8 = 3;
const MIC_C414: u8 = 5;
const MIC_SM7B: u8 = 6;
const MIC_M160: u8 = 7;

fn dual_mic(
    m1: u8,
    pos1: u8,
    ang1: u8,
    dist1: u8,
    m2: u8,
    pos2: u8,
    ang2: u8,
    dist2: u8,
    blend: u8,
    room: u8,
) -> TonexCabMicCfg {
    TonexCabMicCfg {
        mic1_type: m1,
        mic1_pos: pos1,
        mic1_angle: ang1,
        mic1_dist: dist1,
        mic2_type: m2 + 1,
        mic2_pos: pos2,
        mic2_angle: ang2,
        mic2_dist: dist2,
        mic_blend: blend,
        mic2_phase: 0,
        room_mix: room,
        flags: 0,
    }
}

fn base_preset(name: &str, color_idx: u8, amp_model: u8, gain: u8, master: u8, voice: u8, cab_model: u8) -> TonexPreset {
    let mut p = TonexPreset::default();
    p.name = name.into();
    p.color_idx = color_idx;
    p.gain = gain;
    p.volume = 72;
    p.chain_order = DEFAULT_CHAIN_ORDER;
    p.block_lane = default_block_lanes();
    p.split = TonexSplitCfg::default();

    p.fx[FX_NAM1].enabled = true;
    p.fx[FX_NAM1].model = amp_model;
    p.fx[FX_NAM1].p = [gain, master, voice, 64];

    p.fx[FX_CAB1].enabled = true;
    p.fx[FX_CAB1].model = cab_model;
    p.fx[FX_CAB1].p = [40, 96, 64, 0]; // ~70 Hz HPF, ~9.5 kHz LPF, 0 dB

    p.fx[FX_EQ].enabled = true;
    p.fx[FX_EQ].model = 0;
    p.fx[FX_EQ].p = [64, 64, 64, 64];
    p
}

fn set_eq(p: &mut TonexPreset, model: u8, bass: u8, mid: u8, treble: u8, presence: u8) {
    p.bass = bass;
    p.mid = mid;
    p.treble = treble;
    p.fx[FX_EQ].enabled = true;
    p.fx[FX_EQ].model = model;
    p.fx[FX_EQ].p = [bass, mid, treble, presence];
}

/// Builds the 16-slot "Showcase" guitar & bass rig setlist.
pub fn showcase_setlist() -> TonexSetlist {
    let mut slots = Vec::with_capacity(16);

    // 1. Glassy Thump Clean (Glassy compressed selective-picking / thump clean)
    {
        let mut p = base_preset("Glassy Thump Clean", 4, 3 /* JC-120 */, 38, 72, 74, 11 /* JC 2x12 */);
        p.cab_mics[0] = dual_mic(MIC_U87, 42, 0, 26, MIC_C414, 66, 1, 36, 52, 24);
        p.fx[FX_CAB1].p = [34, 112, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 1; // VCA Studio, slow attack for punch
        p.fx[FX_COMP].p = [74, 68, 84, 64];
        set_eq(&mut p, 3 /* Studio Tilt */, 68, 56, 78, 82);
        p.fx[FX_MOD].enabled = true;
        p.fx[FX_MOD].model = 1; // Tri-Chorus
        p.fx[FX_MOD].p = [22, 42, 34, 18];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 2; // Crisp Digital
        p.fx[FX_DELAY].p = [76, 34, 24, 92];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 1; // Plate
        p.fx[FX_REVERB].p = [58, 48, 32, 92];
        slots.push(p);
    }

    // 2. 8-String Djent (Percussive Diezel VH4 + tight TS808 boost)
    {
        let mut p = base_preset("8-String Djent", 2, 14 /* Diezel VH4 */, 82, 58, 76, 1 /* Mesa 4x12 V30 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 26, 0, 6, MIC_MD421, 56, 1, 14, 48, 10);
        p.fx[FX_CAB1].p = [54, 88, 64, 0]; // Tight 95 Hz HPF for 8-string clarity
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 1; // Hard Metal Gate
        p.fx[FX_GATE].p = [58, 18, 16, 0];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 0; // TS808 Tight Boost
        p.fx[FX_DRIVE].p = [14, 84, 96, 0];
        set_eq(&mut p, 1 /* Mid-Scoop */, 58, 72, 76, 80);
        slots.push(p);
    }

    // 3. Chimey Hybrid Clean (Hyper-articulate Dyna-Squish + Fender Twin chime)
    {
        let mut p = base_preset("Chimey Hybrid Clean", 1, 1 /* Twin '65 */, 44, 68, 72, 8 /* Twin 2x12 */);
        p.cab_mics[0] = dual_mic(MIC_U87, 40, 0, 28, MIC_M160, 64, 1, 20, 50, 26);
        p.fx[FX_CAB1].p = [36, 110, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 2; // Dyna-Squish
        p.fx[FX_COMP].p = [82, 74, 14, 72];
        set_eq(&mut p, 3 /* Studio Tilt */, 62, 60, 82, 84);
        p.fx[FX_MOD].enabled = true;
        p.fx[FX_MOD].model = 1; // Tri-Chorus
        p.fx[FX_MOD].p = [26, 46, 30, 14];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 1; // Plate
        p.fx[FX_REVERB].p = [62, 44, 34, 96];
        slots.push(p);
    }

    // 4. Bright Hybrid Lead (Smooth modern fusion lead on Friedman BE-100)
    {
        let mut p = base_preset("Bright Hybrid Lead", 3, 13 /* Friedman BE-100 */, 76, 66, 70, 7 /* Friedman 4x12 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 32, 0, 10, MIC_R121, 68, 1, 22, 46, 18);
        p.fx[FX_CAB1].p = [42, 92, 66, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 0;
        p.fx[FX_GATE].p = [36, 30, 22, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 2; // Dyna-Squish
        p.fx[FX_COMP].p = [52, 54, 18, 64];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 1; // Klon Centaur
        p.fx[FX_DRIVE].p = [28, 72, 80, 18];
        set_eq(&mut p, 0, 60, 76, 72, 72);
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 1; // Ping-Pong
        p.fx[FX_DELAY].p = [82, 42, 28, 74];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 0; // Hall
        p.fx[FX_REVERB].p = [58, 52, 28, 92];
        slots.push(p);
    }

    // 5. Tight Pop Crunch (Dynamic Vox AC30 + Bluesbreaker sparkle)
    {
        let mut p = base_preset("Tight Pop Crunch", 0, 5 /* Vox AC30 */, 64, 72, 70, 9 /* Vox 2x12 Blue */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 38, 0, 12, MIC_U87, 62, 1, 28, 50, 22);
        p.fx[FX_CAB1].p = [38, 98, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Optical
        p.fx[FX_COMP].p = [54, 48, 22, 62];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 4; // Bluesbreaker
        p.fx[FX_DRIVE].p = [44, 70, 76, 12];
        set_eq(&mut p, 2 /* Warm British */, 60, 72, 76, 70);
        p.fx[FX_MOD].enabled = true;
        p.fx[FX_MOD].model = 0; // Stereo Chorus
        p.fx[FX_MOD].p = [24, 40, 28, 16];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 0; // Tape Stereo
        p.fx[FX_DELAY].p = [78, 36, 24, 68];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 3; // Studio Room
        p.fx[FX_REVERB].p = [46, 56, 26, 86];
        slots.push(p);
    }

    // 6. Liquid Fusion Lead (Singing Soldano SLO-100 + Friedman 4x12 + Mod Delay + Hall)
    {
        let mut p = base_preset("Liquid Fusion Lead", 5, 12 /* Soldano SLO-100 */, 84, 70, 62, 7 /* Friedman 4x12 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 36, 0, 12, MIC_R121, 74, 1, 24, 54, 22);
        p.fx[FX_CAB1].p = [40, 88, 66, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 0;
        p.fx[FX_GATE].p = [34, 34, 24, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Optical Smooth
        p.fx[FX_COMP].p = [58, 52, 24, 62];
        set_eq(&mut p, 2 /* Warm British */, 64, 78, 68, 66);
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 4; // Modulated Delay
        p.fx[FX_DELAY].p = [88, 50, 34, 56];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 0; // Hall
        p.fx[FX_REVERB].p = [76, 54, 38, 102];
        slots.push(p);
    }

    // 7. Ambient Shimmer (Lush prog clean + Shimmer +1 Oct reverb)
    {
        let mut p = base_preset("Ambient Shimmer", 4, 1 /* Twin '65 */, 36, 66, 66, 14 /* Creamback 1x12 */);
        p.cab_mics[0] = dual_mic(MIC_U87, 46, 0, 32, MIC_R121, 70, 1, 26, 52, 32);
        p.fx[FX_CAB1].p = [34, 106, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Optical
        p.fx[FX_COMP].p = [64, 54, 26, 64];
        set_eq(&mut p, 3 /* Studio Tilt */, 66, 60, 74, 72);
        p.fx[FX_MOD].enabled = true;
        p.fx[FX_MOD].model = 1; // Tri-Chorus
        p.fx[FX_MOD].p = [20, 56, 44, 22];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 4; // Modulated Delay
        p.fx[FX_DELAY].p = [96, 58, 42, 64];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 4; // Ambient Shimmer (+1 Oct)
        p.fx[FX_REVERB].p = [86, 42, 50, 78];
        slots.push(p);
    }

    // 8. Singing Wide Lead (SLO-100 + TS808 + Stereo Detune Doubler + Ping-Pong + Hall)
    {
        let mut p = base_preset("Singing Wide Lead", 2, 12 /* Soldano SLO-100 */, 90, 72, 70, 2 /* Marshall 4x12 GB */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 30, 0, 10, MIC_R121, 68, 1, 22, 46, 20);
        p.fx[FX_CAB1].p = [40, 92, 66, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 0;
        p.fx[FX_GATE].p = [40, 28, 20, 0];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 0; // TS808
        p.fx[FX_DRIVE].p = [38, 72, 86, 0];
        // Put Pitch Detune Doubler AFTER Cab for iconic 90s rack Eventide stereo spread!
        p.chain_order = [
            FX_GATE as u8, FX_COMP as u8, FX_FILTER as u8, FX_DRIVE as u8,
            FX_NAM2 as u8, FX_NAM1 as u8, FX_CAB1 as u8, FX_CAB2 as u8,
            FX_EQ as u8, FX_PITCH as u8, FX_MOD as u8, FX_MOD2 as u8,
            FX_DELAY as u8, FX_REVERB as u8,
        ];
        p.fx[FX_PITCH].enabled = true;
        p.fx[FX_PITCH].model = 3; // Detune Doubler (±12 cents)
        p.fx[FX_PITCH].p = [30, 56, 84, 78];
        set_eq(&mut p, 0, 62, 82, 74, 76);
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 1; // Ping-Pong
        p.fx[FX_DELAY].p = [92, 48, 34, 72];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 0; // Hall
        p.fx[FX_REVERB].p = [70, 52, 34, 98];
        slots.push(p);
    }

    // 9. Liquid Wah Solo (Vocal Auto-Wah + TS808 + Friedman BE-100 + Bogner Uberkab)
    {
        let mut p = base_preset("Liquid Wah Solo", 3, 13 /* Friedman BE-100 */, 84, 68, 72, 6 /* Bogner Uberkab */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 30, 0, 8, MIC_MD421, 60, 1, 18, 48, 16);
        p.fx[FX_CAB1].p = [42, 92, 66, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 0;
        p.fx[FX_GATE].p = [38, 28, 20, 0];
        p.fx[FX_FILTER].enabled = true;
        p.fx[FX_FILTER].model = 0; // Auto-Wah (Env Up)
        p.fx[FX_FILTER].p = [62, 72, 66, 92];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 0; // TS808
        p.fx[FX_DRIVE].p = [32, 70, 82, 0];
        set_eq(&mut p, 0, 60, 78, 72, 74);
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 0; // Tape Stereo
        p.fx[FX_DELAY].p = [86, 44, 30, 70];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 1; // Plate
        p.fx[FX_REVERB].p = [62, 50, 28, 92];
        slots.push(p);
    }

    // 10. Prog Rhythm Lead (Liquid Mesa Mark V + Mesa 4x12 V30 + Stereo Chorus + Ping-Pong)
    {
        let mut p = base_preset("Prog Rhythm Lead", 2, 10 /* Mesa Mark V */, 88, 64, 72, 1 /* Mesa 4x12 V30 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 28, 0, 8, MIC_MD421, 62, 1, 16, 46, 14);
        p.fx[FX_CAB1].p = [46, 90, 64, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 1; // Hard Metal Gate
        p.fx[FX_GATE].p = [48, 22, 18, 0];
        set_eq(&mut p, 0 /* 3-Band Classic V */, 74, 46, 78, 76);
        p.fx[FX_MOD].enabled = true;
        p.fx[FX_MOD].model = 0; // Stereo Chorus (subtle rack width)
        p.fx[FX_MOD].p = [22, 34, 24, 14];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 1; // Ping-Pong
        p.fx[FX_DELAY].p = [84, 42, 26, 74];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 0; // Hall
        p.fx[FX_REVERB].p = [60, 56, 26, 94];
        slots.push(p);
    }

    // 11. Smooth Overdrive Lead (Hyper-dynamic Dumble ODS + Creamback 1x12 + R-121/U87)
    {
        let mut p = base_preset("Smooth Overdrive Lead", 3, 4 /* Dumble ODS */, 72, 76, 66, 14 /* Creamback 1x12 */);
        p.cab_mics[0] = dual_mic(MIC_R121, 48, 0, 18, MIC_U87, 64, 1, 28, 48, 24);
        p.fx[FX_CAB1].p = [38, 94, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Light Optical
        p.fx[FX_COMP].p = [36, 36, 30, 64];
        set_eq(&mut p, 2 /* Warm British */, 64, 78, 68, 68);
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 0; // Tape Stereo
        p.fx[FX_DELAY].p = [80, 38, 24, 66];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 3; // Studio Room
        p.fx[FX_REVERB].p = [48, 56, 24, 84];
        slots.push(p);
    }

    // 12. Modern Prog Metal (Tight TS808 + Peavey 5150 + EVH 4x12 + Hard Gate)
    {
        let mut p = base_preset("Modern Prog Metal", 2, 11 /* Peavey 5150 */, 84, 56, 76, 4 /* EVH 4x12 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 26, 0, 6, MIC_MD421, 56, 1, 14, 48, 8);
        p.fx[FX_CAB1].p = [56, 86, 64, 0]; // Ultra-tight 100 Hz HPF
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 1; // Hard Metal Gate
        p.fx[FX_GATE].p = [64, 14, 12, 0];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 0; // TS808 Precision Boost
        p.fx[FX_DRIVE].p = [10, 92, 102, 0];
        set_eq(&mut p, 0, 56, 74, 78, 82);
        slots.push(p);
    }

    // 13. Neo-Soul Clean (Warm '59 Bassman + 4x10 + Harmonic Trem + Analog BBD + Spring)
    {
        let mut p = base_preset("Neo-Soul Clean", 1, 2 /* Bassman '59 */, 52, 74, 62, 12 /* Bassman 4x10 */);
        p.cab_mics[0] = dual_mic(MIC_R121, 44, 0, 20, MIC_U87, 66, 1, 32, 48, 26);
        p.fx[FX_CAB1].p = [34, 96, 66, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Optical
        p.fx[FX_COMP].p = [60, 50, 24, 64];
        set_eq(&mut p, 2 /* Warm British */, 68, 66, 70, 62);
        p.fx[FX_MOD2].enabled = true;
        p.fx[FX_MOD2].model = 4; // Harmonic Tremolo
        p.fx[FX_MOD2].p = [28, 42, 40, 76];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 3; // Analog BBD
        p.fx[FX_DELAY].p = [76, 36, 26, 56];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 2; // Spring Reverb
        p.fx[FX_REVERB].p = [56, 54, 34, 86];
        slots.push(p);
    }

    // 14. Soaring Echo Lead (Big Muff Fuzz + Marshall Plexi + Greenback 4x12 + Tape Echo + Hall)
    {
        let mut p = base_preset("Soaring Echo Lead", 5, 6 /* Marshall Plexi */, 56, 78, 64, 2 /* Marshall 4x12 GB */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 36, 0, 12, MIC_R121, 72, 1, 24, 52, 22);
        p.fx[FX_CAB1].p = [36, 88, 64, 0];
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 0; // Optical sustain
        p.fx[FX_COMP].p = [64, 56, 22, 66];
        p.fx[FX_DRIVE].enabled = true;
        p.fx[FX_DRIVE].model = 3; // Big Muff Fuzz
        p.fx[FX_DRIVE].p = [76, 66, 78, 0];
        set_eq(&mut p, 2 /* Warm British */, 68, 72, 68, 66);
        p.fx[FX_MOD2].enabled = true;
        p.fx[FX_MOD2].model = 0; // 4-Stage Phaser (subtle Univibe/Phase breath)
        p.fx[FX_MOD2].p = [18, 48, 32, 34];
        p.fx[FX_DELAY].enabled = true;
        p.fx[FX_DELAY].model = 0; // Tape Stereo
        p.fx[FX_DELAY].p = [98, 52, 38, 64];
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 0; // Hall
        p.fx[FX_REVERB].p = [74, 52, 38, 100];
        slots.push(p);
    }

    // 15. Dual-Amp · Recto // 5150 (2-Path Parallel Y-Split Stereo Wall!)
    {
        let mut p = base_preset("Dual-Amp · Recto // 5150", 6, 9 /* Dual Recto */, 82, 64, 68, 1 /* Mesa 4x12 V30 */);
        p.cab_mics[0] = dual_mic(MIC_SM57, 30, 0, 8, MIC_R121, 68, 1, 22, 46, 16);
        p.fx[FX_CAB1].p = [46, 90, 64, 0];
        p.fx[FX_GATE].enabled = true;
        p.fx[FX_GATE].model = 1; // Hard Metal Gate
        p.fx[FX_GATE].p = [52, 20, 16, 0];
        // Path B: Peavey 5150 + EVH 4x12
        p.fx[FX_NAM2].enabled = true;
        p.fx[FX_NAM2].model = 11; // Peavey 5150
        p.fx[FX_NAM2].p = [80, 60, 74, 64];
        p.fx[FX_CAB2].enabled = true;
        p.fx[FX_CAB2].model = 4; // EVH 4x12
        p.fx[FX_CAB2].p = [48, 88, 64, 8]; // 0.3 ms micro-align for huge stereo imaging!
        p.cab_mics[1] = dual_mic(MIC_SM57, 28, 0, 8, MIC_MD421, 60, 1, 16, 50, 16);
        // Enable 2-Path Parallel Y-Split (Path A Left, Path B Right, Post Studio Room!)
        p.split = TonexSplitCfg {
            enabled: true,
            split_type: 0, // Y-Split
            xover_cc: 48,
            level_a: 94,
            level_b: 94,
            pan_a: 12,  // Wide Left
            pan_b: 115, // Wide Right
            flags: 0,
            blend_cc: 64,
        };
        p.block_lane[FX_GATE] = LANE_PRE;
        p.block_lane[FX_NAM1] = LANE_A;
        p.block_lane[FX_CAB1] = LANE_A;
        p.block_lane[FX_NAM2] = LANE_B;
        p.block_lane[FX_CAB2] = LANE_B;
        p.block_lane[FX_EQ] = LANE_POST;
        p.block_lane[FX_REVERB] = LANE_POST;
        set_eq(&mut p, 0, 62, 68, 70, 72);
        p.fx[FX_REVERB].enabled = true;
        p.fx[FX_REVERB].model = 3; // Studio Room
        p.fx[FX_REVERB].p = [40, 56, 20, 92];
        slots.push(p);
    }

    // 16. Bass Bi-Amp · SVT // B7K (2-Path Crossover Split @ 300 Hz for Modern Bassists!)
    {
        let mut p = base_preset("Bass Bi-Amp · SVT // B7K", 4, 15 /* Ampeg SVT */, 58, 74, 58, 15 /* Ampeg 8x10 */);
        p.cab_mics[0] = dual_mic(MIC_SM7B, 42, 0, 12, MIC_MD421, 64, 1, 18, 44, 12);
        p.fx[FX_CAB1].p = [0, 74, 68, 0]; // Full sub lows (HPF Off) for clean SVT foundation!
        p.fx[FX_COMP].enabled = true;
        p.fx[FX_COMP].model = 1; // VCA Studio bass comp
        p.fx[FX_COMP].p = [72, 68, 70, 64];
        // Path B (Highs > 300 Hz): Darkglass B7K Ultra + 4x10+Horn for aggressive modern clank
        p.fx[FX_NAM2].enabled = true;
        p.fx[FX_NAM2].model = 16; // Darkglass B7K Ultra
        p.fx[FX_NAM2].p = [78, 66, 78, 64];
        p.fx[FX_CAB2].enabled = true;
        p.fx[FX_CAB2].model = 16; // 4x10 + Horn Modern Bass
        p.fx[FX_CAB2].p = [38, 108, 64, 0];
        p.cab_mics[1] = dual_mic(MIC_U87, 36, 0, 16, MIC_SM57, 46, 0, 10, 48, 12);
        // Enable 2-Path Crossover Split @ ~300 Hz (Lows -> SVT 8x10, Highs -> Darkglass B7K 4x10!)
        p.split = TonexSplitCfg {
            enabled: true,
            split_type: 1, // Crossover (Lows -> A, Highs -> B)
            xover_cc: 42,  // ~300 Hz
            level_a: 98,
            level_b: 92,
            pan_a: 64, // Centered solid low-end!
            pan_b: 64, // Centered modern grind!
            flags: 0,
            blend_cc: 64,
        };
        p.block_lane[FX_COMP] = LANE_PRE;
        p.block_lane[FX_NAM1] = LANE_A;
        p.block_lane[FX_CAB1] = LANE_A;
        p.block_lane[FX_NAM2] = LANE_B;
        p.block_lane[FX_CAB2] = LANE_B;
        p.block_lane[FX_EQ] = LANE_POST;
        set_eq(&mut p, 0, 72, 64, 70, 72);
        slots.push(p);
    }

    TonexSetlist { name: SHOWCASE_SETLIST_NAME.into(), slots }
}
