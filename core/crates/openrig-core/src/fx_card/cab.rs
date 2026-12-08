//! The cab block: the dual-mic studio of the built-in cabs (a speaker cone to drag the mics on,
//! mic types, angles, position, distance, blend, phase, room, quick combos), the custom IR's
//! dual IR mix, and the cut slopes. All of it lives in the block's mic setup (`cab_mic`).

use super::extras::asset_buttons;
use super::knob::setting_row;
use super::{AssetKind, Card, MapTarget, SettingKey, LABEL_W};
use crate::rig::{self, inline_label, unsaved};
use crate::theme;
use crate::views::eq_panel::CutSlope;
use crate::widgets::apply_wheel_u8_distinct;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};
use openrig_fx::catalog::{settings, ParamSpec, MICS};
use openrig_fx::dsp::cab::{CabMic, CAB_FLAG_DUAL_IR_MIX, CAB_FLAG_HI_SLOPE_SH, CAB_FLAG_LO_SLOPE_SH, CAB_FLAG_MIC1_MUTE, CAB_FLAG_MIC2_MUTE};

const MIC1_COLOR: Color32 = Color32::from_rgb(75, 200, 220);
const MIC2_COLOR: Color32 = Color32::from_rgb(245, 160, 70);
const ANGLES: [&str; 3] = ["0° On-Axis", "45°", "90° Off-Axis"];

fn mic_cfg(card: &Card) -> (CabMic, Option<CabMic>) {
    (card.block.cab_mic.unwrap_or_default(), card.saved().map(|s| s.cab_mic.unwrap_or_default()))
}

fn commit(card: &mut Card, cfg: CabMic) {
    if cfg != card.block.cab_mic.unwrap_or_default() {
        card.block.cab_mic = Some(cfg);
        card.changed = true;
    }
}

/// Where the cone position puts the mic: on the dust cap, its edge, the cone, the outer cone.
fn zone(pos: u8) -> &'static str {
    match pos {
        0..=20 => "Dust cap centre",
        21..=52 => "On the dust cap",
        53..=75 => "Dust cap edge",
        76..=108 => "Cone",
        _ => "Outer cone",
    }
}

/// A [`settings::MicSetup`] as a mic setup, keeping `keep`'s cut slopes and dual IR flag.
fn setup(m: &settings::MicSetup, keep: &CabMic) -> CabMic {
    CabMic {
        mic1_type: m.mic1_type,
        mic1_pos: m.mic1_pos,
        mic1_angle: m.mic1_angle,
        mic1_dist: m.mic1_dist,
        mic2_type: m.mic2_type,
        mic2_pos: m.mic2_pos,
        mic2_angle: m.mic2_angle,
        mic2_dist: m.mic2_dist,
        mic_blend: m.mic_blend,
        mic2_phase: m.mic2_phase,
        room_mix: m.room_mix,
        flags: keep.flags & !(CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE),
    }
}

/// Front-view cone geometry: `pos_cc` slides the capsule out from the dust cap (0) to the edge
/// (127); `dist_cc` pulls it back toward the viewer, so only its size grows (1.0 close, 1.9 far).
pub(crate) fn mic_visual_pos(center: egui::Pos2, r_outer: f32, pos_cc: u8, dist_cc: u8, side: f32) -> (egui::Pos2, f32) {
    let frac = pos_cc as f32 / 127.0;
    let scale = 1.0 + 0.9 * dist_cc as f32 / 127.0;
    (pos2(center.x + side * frac * (r_outer - 8.0), center.y + side * 10.0), scale)
}

/// One pointer step on the cone: across sets the position, the vertical drag moves the distance
/// relatively (a plain click never jumps it).
pub(crate) fn mic_drag_step(center: egui::Pos2, r_outer: f32, cone_h: f32, ptr_x: f32, delta_y: f32, side: f32, dist: f32) -> (u8, f32) {
    let pos_cc = (((ptr_x - center.x) * side / (r_outer - 8.0)).clamp(0.0, 1.0) * 127.0).round() as u8;
    let next = if delta_y != 0.0 { dist + delta_y / cone_h.max(1.0) * 127.0 } else { dist };
    (pos_cc, next.clamp(0.0, 127.0))
}

/// A compact inline slider ("Pos:" slider readout) for the studio's rows.
#[allow(clippy::too_many_arguments)]
fn inline_setting(card: &mut Card, ui: &mut egui::Ui, label: &str, p: &ParamSpec, v: &mut u8, saved: Option<u8>, default: u8, readout_w: f32, key: SettingKey, hover: Option<&str>) {
    let before = *v;
    let saved = saved.filter(|s| *s != before);
    let mut l = inline_label(ui, RichText::new(label).size(11.0).color(if saved.is_some() { unsaved::UNSAVED } else { theme::MUTED }));
    if let Some(s) = saved {
        l = l.on_hover_text(format!("Saved: {}", p.format(s)));
    }
    let mut r = ui.add(rig::primary_slider(ui, v, 0..=p.max).show_value(false));
    if let Some(s) = saved {
        unsaved::saved_tick(ui, &r, s as f32 / p.max as f32);
    }
    rig::reset_on_double_click(ui, &mut r, v, default);
    apply_wheel_u8_distinct(ui, &mut r, v, 0..=p.max, |x| p.format(x));
    if r.changed() && !rig::slider_change_is_primary(ui, &r) {
        *v = before;
    }
    if let Some(h) = hover {
        r = r.on_hover_text(h);
    }
    rig::typable_u8_parse(ui, key, readout_w, v, 0..=p.max, |x| p.format(x), |t| p.parse(t), |t: String| RichText::new(t).monospace().size(10.5).color(theme::MUTED));
    card.mapping(ui, MapTarget::Setting(key), &[&r, &l]);
}

fn mute_toggle(ui: &mut egui::Ui, flags: &mut u8, bit: u8, solo_hint: &str) {
    let muted = *flags & bit != 0;
    if ui.selectable_label(muted, if muted { "Muted" } else { "Mute" }).on_hover_text(solo_hint).clicked() {
        *flags ^= bit;
    }
}

fn angle_chips(ui: &mut egui::Ui, angle: &mut u8, saved: Option<u8>) {
    let saved = saved.filter(|s| s != angle);
    let l = inline_label(ui, RichText::new("Angle:").size(11.0).color(if saved.is_some() { unsaved::UNSAVED } else { theme::MUTED }));
    if let Some(s) = saved {
        l.on_hover_text(format!("Saved: {}", ANGLES[(s as usize).min(2)]));
    }
    for (i, a) in ANGLES.iter().enumerate() {
        ui.selectable_value(angle, i as u8, *a);
    }
}

fn mic_combo(ui: &mut egui::Ui, id: &str, value: &mut u8, offset: u8, with_off: bool, saved: bool) {
    let text = match value.checked_sub(offset) {
        _ if with_off && *value == 0 => "Off (Single Mic)",
        Some(i) => MICS.get(i as usize).map_or("?", |m| m.name),
        None => "?",
    };
    let text = RichText::new(text).color(if saved { unsaved::UNSAVED } else { theme::TEXT });
    egui::ComboBox::from_id_salt(ui.id().with(id)).selected_text(text).width(185.0).show_ui(ui, |ui| {
        if with_off {
            ui.selectable_value(value, 0, "Off (Single Mic)");
        }
        for (i, m) in MICS.iter().enumerate() {
            ui.selectable_value(value, i as u8 + offset, m.name);
        }
    });
}

/// The dual-mic studio of a built-in cab.
pub(crate) fn studio(card: &mut Card, ui: &mut egui::Ui) {
    let (mut cfg, saved) = mic_cfg(card);
    let def = CabMic::default();
    egui::Frame::default()
        .fill(Color32::from_rgb(22, 24, 30))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 52, 62)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                inline_label(ui, RichText::new("Studio Mics & Positioning:").strong().size(11.5).color(theme::TEXT));
                if ui.small_button("SM57 + R-121").on_hover_text("Classic studio combo: SM57 on the cap edge, 0° + Royer R-121 on the cone, 45°").clicked() {
                    cfg = setup(&settings::MIC_DEFAULTS[0], &cfg);
                }
                if ui.small_button("SM57 + MD421").on_hover_text("Modern metal combo: SM57 close, 0° + Sennheiser MD421 on the edge, 45°").clicked() {
                    let m = settings::MicSetup { mic1_type: 0, mic1_pos: 28, mic1_angle: 0, mic1_dist: 6, mic2_type: 3, mic2_pos: 58, mic2_angle: 1, mic2_dist: 16, mic_blend: 52, mic2_phase: 0, room_mix: 12 };
                    cfg = setup(&m, &cfg);
                }
                if ui.small_button("U87 + M160").on_hover_text("Clean studio jazz: Neumann U87 + Beyerdynamic M160 ribbon").clicked() {
                    let m = settings::MicSetup { mic1_type: 3, mic1_pos: 46, mic1_angle: 0, mic1_dist: 34, mic2_type: 8, mic2_pos: 68, mic2_angle: 1, mic2_dist: 20, mic_blend: 56, mic2_phase: 0, room_mix: 28 };
                    cfg = setup(&m, &cfg);
                }
                if ui.small_button("Single SM57").on_hover_text("One Shure SM57 on the cap edge, 0°, close").clicked() {
                    let m = settings::MicSetup { mic1_type: 0, mic1_pos: 34, mic1_angle: 0, mic1_dist: 8, mic2_type: 0, room_mix: 14, ..settings::MIC_DEFAULTS[0] };
                    cfg = setup(&m, &cfg);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                cone(ui, &mut cfg);
                ui.add_space(6.0);
                ui.vertical(|ui| mic_rows(card, ui, &mut cfg, saved.as_ref(), &def));
            });
        });
    commit(card, cfg);
}

/// The speaker cone with both mics on it (drag them: across = position, up / down = distance).
fn cone(ui: &mut egui::Ui, cfg: &mut CabMic) {
    let (rect, resp) = ui.allocate_exact_size(vec2(126.0, 126.0), Sense::click_and_drag());
    let center = rect.center();
    let r_outer = 54.0_f32;
    let r_cap = 17.0_f32;
    let mic2_on = (1..=8).contains(&cfg.mic2_type);
    let drag_id = ui.id().with("cab_mic_drag");
    if resp.drag_started() || resp.clicked() {
        if let Some(ptr) = resp.interact_pointer_pos() {
            let (m1, _) = mic_visual_pos(center, r_outer, cfg.mic1_pos, cfg.mic1_dist, -1.0);
            let (m2, _) = mic_visual_pos(center, r_outer, cfg.mic2_pos, cfg.mic2_dist, 1.0);
            let pick: u8 = if mic2_on && ptr.distance_sq(m2) < ptr.distance_sq(m1) { 2 } else { 1 };
            let start = if pick == 2 { cfg.mic2_dist } else { cfg.mic1_dist } as f32;
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, (pick, start)));
        }
    }
    if resp.dragged() || resp.clicked() {
        if let Some(ptr) = resp.interact_pointer_pos() {
            let (pick, dist): (u8, f32) = ui.ctx().data(|d| d.get_temp(drag_id)).unwrap_or((1, cfg.mic1_dist as f32));
            let dy = if resp.dragged() { resp.drag_delta().y } else { 0.0 };
            let side = if pick == 2 && mic2_on { 1.0 } else { -1.0 };
            let (pos_cc, next) = mic_drag_step(center, r_outer, rect.height(), ptr.x, dy, side, dist);
            if side > 0.0 {
                cfg.mic2_pos = pos_cc;
                cfg.mic2_dist = next.round() as u8;
            } else {
                cfg.mic1_pos = pos_cc;
                cfg.mic1_dist = next.round() as u8;
            }
            ui.ctx().data_mut(|d| d.insert_temp(drag_id, (pick, next)));
        }
    }
    resp.on_hover_text("Drag Mic 1 (cyan, left) or Mic 2 (amber, right) · across: dust cap ↔ edge · up / down: close ↔ room (the mic grows toward you)");

    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(16, 18, 22));
    p.circle_filled(center, r_outer, Color32::from_rgb(30, 32, 38));
    p.circle_stroke(center, r_outer, Stroke::new(2.0_f32, Color32::from_rgb(65, 68, 78)));
    p.circle_stroke(center, r_outer * 0.72, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
    p.circle_stroke(center, r_outer * 0.48, Stroke::new(0.8_f32, Color32::from_rgb(46, 49, 58)));
    p.circle_filled(center, r_cap, Color32::from_rgb(44, 47, 56));
    p.circle_stroke(center, r_cap, Stroke::new(1.2_f32, Color32::from_rgb(80, 84, 96)));
    let draw_mic = |pos_cc: u8, angle: u8, dist_cc: u8, side: f32, col: Color32, label: &str, muted: bool| {
        let (m, scale) = mic_visual_pos(center, r_outer, pos_cc, dist_cc, side);
        let a: f32 = match angle {
            1 => side * 0.78,
            2 => side * 1.45,
            _ => 0.0,
        };
        let c = if muted { Color32::from_rgb(95, 100, 112) } else { col };
        p.line_segment([m, pos2(m.x + a.sin() * 14.0 * scale, m.y + a.cos() * 14.0 * scale)], Stroke::new(3.5 * scale, c.gamma_multiply(0.8)));
        p.circle_filled(m, 4.5 * scale, c);
        p.text(pos2(m.x, m.y - 4.5 * scale - 4.5), egui::Align2::CENTER_BOTTOM, label, egui::FontId::monospace(9.0), c);
    };
    draw_mic(cfg.mic1_pos, cfg.mic1_angle, cfg.mic1_dist, -1.0, MIC1_COLOR, MICS[(cfg.mic1_type & 7) as usize].short, cfg.flags & CAB_FLAG_MIC1_MUTE != 0);
    if mic2_on {
        draw_mic(cfg.mic2_pos, cfg.mic2_angle, cfg.mic2_dist, 1.0, MIC2_COLOR, MICS[(cfg.mic2_type - 1) as usize].short, cfg.flags & CAB_FLAG_MIC2_MUTE != 0);
    }
    p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, Color32::from_rgb(50, 54, 64)), egui::StrokeKind::Inside);
}

fn mic_rows(card: &mut Card, ui: &mut egui::Ui, cfg: &mut CabMic, saved: Option<&CabMic>, def: &CabMic) {
    ui.horizontal_wrapped(|ui| {
        inline_label(ui, RichText::new("Mic 1:").strong().size(11.5).color(MIC1_COLOR));
        mute_toggle(ui, &mut cfg.flags, CAB_FLAG_MIC1_MUTE, "Mute Mic 1 to hear Mic 2 alone");
        let red = saved.is_some_and(|s| s.mic1_type != cfg.mic1_type);
        mic_combo(ui, "mic1_type", &mut cfg.mic1_type, 0, false, red);
        angle_chips(ui, &mut cfg.mic1_angle, saved.map(|s| s.mic1_angle));
    });
    ui.horizontal_wrapped(|ui| {
        let hover = zone(cfg.mic1_pos);
        inline_setting(card, ui, "Pos:", &settings::MIC_POS, &mut cfg.mic1_pos, saved.map(|s| s.mic1_pos), def.mic1_pos, 74.0, SettingKey::Mic1Pos, Some(hover));
        inline_setting(card, ui, "Dist:", &settings::MIC_DIST, &mut cfg.mic1_dist, saved.map(|s| s.mic1_dist), def.mic1_dist, 68.0, SettingKey::Mic1Dist, None);
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        inline_label(ui, RichText::new("Mic 2:").strong().size(11.5).color(MIC2_COLOR));
        if cfg.mic2_type >= 1 {
            mute_toggle(ui, &mut cfg.flags, CAB_FLAG_MIC2_MUTE, "Mute Mic 2 to hear Mic 1 alone");
        }
        let red = saved.is_some_and(|s| s.mic2_type != cfg.mic2_type);
        mic_combo(ui, "mic2_type", &mut cfg.mic2_type, 1, true, red);
        if cfg.mic2_type >= 1 {
            angle_chips(ui, &mut cfg.mic2_angle, saved.map(|s| s.mic2_angle));
        }
    });
    if cfg.mic2_type >= 1 {
        ui.horizontal_wrapped(|ui| {
            let hover = zone(cfg.mic2_pos);
            inline_setting(card, ui, "Pos:", &settings::MIC_POS, &mut cfg.mic2_pos, saved.map(|s| s.mic2_pos), def.mic2_pos, 74.0, SettingKey::Mic2Pos, Some(hover));
            inline_setting(card, ui, "Dist:", &settings::MIC_DIST, &mut cfg.mic2_dist, saved.map(|s| s.mic2_dist), def.mic2_dist, 68.0, SettingKey::Mic2Dist, None);
        });
        ui.horizontal_wrapped(|ui| {
            inline_setting(card, ui, "Mic 1↔2 Blend:", &settings::MIC_BLEND, &mut cfg.mic_blend, saved.map(|s| s.mic_blend), def.mic_blend, 84.0, SettingKey::MicBlend, None);
            phase_box(ui, cfg, saved, "Phase 180°", "Flip Mic 2's polarity");
        });
    }
    ui.horizontal_wrapped(|ui| {
        inline_setting(card, ui, "Room Ambience:", &settings::ROOM_MIX, &mut cfg.room_mix, saved.map(|s| s.room_mix), def.room_mix, 48.0, SettingKey::RoomMix, None);
    });
}

fn phase_box(ui: &mut egui::Ui, cfg: &mut CabMic, saved: Option<&CabMic>, text: &str, hint: &str) {
    let mut inv = cfg.mic2_phase != 0;
    let red = saved.is_some_and(|s| s.mic2_phase != cfg.mic2_phase);
    let col = if red { unsaved::UNSAVED } else { theme::MUTED };
    if ui.checkbox(&mut inv, RichText::new(text).size(11.0).color(col)).on_hover_text(hint).changed() {
        cfg.mic2_phase = u8::from(inv);
    }
}

/// Low / High Cut slopes of the cab (drawn under the High Cut knob).
pub(crate) fn cut_slopes(card: &mut Card, ui: &mut egui::Ui) {
    let (mut cfg, saved) = mic_cfg(card);
    let slope_bits = |c: &CabMic| (c.lo_slope(), c.hi_slope());
    let saved = saved.map(|s| slope_bits(&s)).filter(|s| *s != slope_bits(&cfg));
    ui.horizontal(|ui| {
        let text = saved.map(|(l, h)| format!("Low {} · High {}", CutSlope::from_bits(l).label(), CutSlope::from_bits(h).label()));
        unsaved::setting_label(ui, LABEL_W, "Cut Slopes", 12.0, text.as_deref());
        for (label, shift, id) in [("Low:", CAB_FLAG_LO_SLOPE_SH, "cab_lo_slope"), ("High:", CAB_FLAG_HI_SLOPE_SH, "cab_hi_slope")] {
            ui.label(RichText::new(label).size(11.0).color(theme::MUTED));
            let cur = CutSlope::from_bits((cfg.flags >> shift) & 3);
            egui::ComboBox::from_id_salt(ui.id().with(id)).selected_text(cur.short_label()).width(64.0).show_ui(ui, |ui| {
                for s in CutSlope::ALL {
                    if ui.selectable_label(cur == s, s.label()).clicked() {
                        cfg.flags = (cfg.flags & !(3 << shift)) | (s.to_bits() << shift);
                    }
                }
            });
            ui.add_space(8.0);
        }
    });
    commit(card, cfg);
}

/// The custom IR's dual IR mix: a second IR blended into the same convolution.
pub(crate) fn dual_ir(card: &mut Card, ui: &mut egui::Ui) {
    let (mut cfg, saved) = mic_cfg(card);
    let on = cfg.dual_ir_mix();
    let red = saved.is_some_and(|s| s.dual_ir_mix() != on);
    let mut want = on;
    let r = ui.checkbox(&mut want, RichText::new("Dual IR Mix (blend IR 1 + IR 2)").size(11.5).strong().color(if red { unsaved::UNSAVED } else { theme::TEXT }));
    r.on_hover_text("Blends this block's IR with a second one in a single convolution: no extra CPU");
    if want != on {
        cfg.flags ^= CAB_FLAG_DUAL_IR_MIX;
    }
    if cfg.dual_ir_mix() {
        let ir2 = card.block.asset(AssetKind::Ir2.role()).map(|a| a.name.clone());
        let ir2_changed = card.saved().is_some_and(|s| s.asset("ir2") != card.block.asset("ir2"));
        egui::Frame::group(ui.style()).fill(theme::PANEL).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("IR 2:").size(11.5).strong().color(theme::CYAN));
                let col = if ir2_changed { unsaved::UNSAVED } else { theme::TEXT };
                ui.label(RichText::new(ir2.as_deref().unwrap_or("None loaded")).size(11.5).color(col));
                asset_buttons(card, ui, AssetKind::Ir2, "Load IR 2 .wav…", "Clear IR 2", true);
            });
            ui.add_space(4.0);
            let mut blend = cfg.mic_blend;
            if setting_row(card, ui, "ir_blend", "IR 1 ↔ IR 2 Blend", &settings::MIC_BLEND, &mut blend, saved.map(|s| s.mic_blend), None, Some(MapTarget::Setting(SettingKey::MicBlend))).0 {
                cfg.mic_blend = blend;
            }
            ui.horizontal_wrapped(|ui| {
                phase_box(ui, &mut cfg, saved.as_ref(), "IR 2 Phase 180°", "Flip IR 2's polarity");
                for (text, bit) in [("Mute IR 1", CAB_FLAG_MIC1_MUTE), ("Mute IR 2", CAB_FLAG_MIC2_MUTE)] {
                    let mut m = cfg.flags & bit != 0;
                    let red = saved.is_some_and(|s| (s.flags & bit != 0) != m);
                    if ui.checkbox(&mut m, RichText::new(text).size(11.5).color(if red { unsaved::UNSAVED } else { theme::TEXT })).changed() {
                        cfg.flags ^= bit;
                    }
                }
            });
        });
    }
    commit(card, cfg);
}
