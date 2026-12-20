//! 4-Band Dynamic EQ editor panel (Firmware v1.3.61+, #33; DSP contributed by @ikaridubwarrior-prog).
//!
//! Shows starter presets, the frequency response graph (core `dyneq_graph`, #33), 4 band selector
//! cards with live per-band gain-reduction meter bars, and per-band Frequency / Q / Static Gain /
//! Dynamic Range / Threshold / Knee / Attack / Release controls. Each Dynamic EQ block edits its own
//! settings (firmware v1.3.73+, #79). Phone and desktop friendly.

use crate::intent::Intent;
use crate::theme;
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, vec2, Color32, RichText, Sense, Stroke};
use openrig_core::views::dyneq_graph::{self, DynEqBandView, DynEqGraphEdit, GainLimits};
use openrig_core::views::eq_panel::{db_to_gain_cc, hz_to_freq_cc};
use openrig_core::views::eq_spectrum::{self, SpectrumShow};
use openrig_core::rig;
use pod_midi::tonex::{fx_is_dyneq, TonexDynEqCfg, DYNEQ_BANDS, DYNEQ_STARTER_PRESETS, FX_NUM_BLOCKS};

/// The live curve's colour: the Dynamic EQ card's.
const LIVE_COLOR: Color32 = Color32::from_rgb(95, 210, 175);

const LABEL_W: f32 = 104.0;
const VALUE_W: f32 = 72.0;

const BAND_COLORS: [Color32; DYNEQ_BANDS] = [
    Color32::from_rgb(95, 195, 130),
    Color32::from_rgb(90, 175, 245),
    Color32::from_rgb(240, 165, 75),
    Color32::from_rgb(215, 125, 245),
];

fn fmt_hz(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else {
        format!("{:.0} Hz", hz)
    }
}

fn fmt_signed_db(db: f32) -> String {
    if db.abs() < 0.05 {
        "0.0 dB".into()
    } else {
        format!("{db:+.1} dB")
    }
}

fn fmt_ms(ms: f32) -> String {
    if ms < 10.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

fn u8_slider_row(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    val: &mut u8,
    max: u8,
    def_v: u8,
    fmt: impl Fn(u8) -> String,
) -> bool {
    let mut changed = false;
    if ui.available_width() < 430.0 {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(12.0).color(theme::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let typed = rig::typable_u8(ui, id, VALUE_W, val, 0..=max, &fmt, |t: String| {
                        RichText::new(t).size(12.0).monospace().color(theme::TEXT)
                    });
                    if typed {
                        changed = true;
                    }
                });
            });
            ui.scope(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                let prev = *val;
                let mut resp = ui.add(rig::primary_slider(ui, val, 0..=max).show_value(false));
                rig::reset_on_double_click(ui, &mut resp, val, def_v.min(max));
                let wheel = openrig_core::widgets::apply_wheel_u8(ui, &mut resp, val, 0..=max, 1);
                if resp.changed() && !rig::slider_change_is_primary(ui, &resp) {
                    *val = prev;
                }
                if resp.changed() || wheel {
                    changed = true;
                }
            });
        });
    } else {
        openrig_core::adaptive::row(ui, |ui| {
            ui.add_sized(
                [LABEL_W, 18.0],
                egui::Label::new(RichText::new(label).size(12.0).color(theme::MUTED)),
            );
            let avail = (ui.available_width() - VALUE_W - 12.0).clamp(110.0, 260.0);
            ui.spacing_mut().slider_width = avail;
            let prev = *val;
            let mut resp = ui.add(rig::primary_slider(ui, val, 0..=max).show_value(false));
            rig::reset_on_double_click(ui, &mut resp, val, def_v.min(max));
            let wheel = openrig_core::widgets::apply_wheel_u8(ui, &mut resp, val, 0..=max, 1);
            if resp.changed() && !rig::slider_change_is_primary(ui, &resp) {
                *val = prev;
            }
            let typed = rig::typable_u8(ui, id, VALUE_W, val, 0..=max, &fmt, |t: String| {
                RichText::new(t).size(12.0).monospace().color(theme::TEXT)
            });
            if resp.changed() || wheel || typed {
                changed = true;
            }
        });
    }
    changed
}

pub fn show(ui: &mut egui::Ui, tonex: &TonexManager, blk: usize, out: &mut Vec<Intent>) {
    let pedal = tonex.pedal_name();
    if !tonex.dyneq_supported() {
        ui.label(
            RichText::new(format!("Dynamic EQ requires {pedal} firmware v1.3.61 or later."))
                .size(11.5)
                .color(theme::WARN),
        );
        return;
    }

    let mut cfg = tonex.dyneq.for_block(blk);
    let live_db = tonex.dyneq_band_db[blk.min(tonex.dyneq_band_db.len() - 1)];
    let before = cfg;
    let sel_id = egui::Id::new(("dyneq_sel", blk));
    let mut sel: usize = ui.ctx().data(|d| d.get_temp(sel_id)).unwrap_or(0).min(DYNEQ_BANDS - 1);

    ui.add_space(4.0);
    // Starter preset chips
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Starter:").size(11.5).color(theme::MUTED));
        for &(name, macros, preset_cfg) in DYNEQ_STARTER_PRESETS {
            let active = cfg == preset_cfg;
            let btn = openrig_core::widgets::choice_chip(
                ui,
                active,
                RichText::new(name).size(11.5),
                theme::CYAN,
            );
            if btn.clicked() {
                cfg = preset_cfg;
                for (pidx, &val) in macros.iter().enumerate() {
                    out.push(Intent::Tonex(TonexIntent::SetFxParam { block: blk, pidx, value: val }));
                }
            }
        }
        if ui
            .small_button("Reset")
            .on_hover_text("Reset all 4 Dynamic EQ bands to built-in defaults")
            .clicked()
        {
            cfg = TonexDynEqCfg::default();
        }
    });

    // Older firmware plays one setting on every Dynamic EQ block: say so where it matters.
    let dyneq_blocks = (0..FX_NUM_BLOCKS).filter(|&b| fx_is_dyneq(&tonex.fx, b)).count();
    if dyneq_blocks > 1 && !tonex.dyneq_per_block() {
        ui.label(
            RichText::new(
                "This firmware plays one Dynamic EQ setting on every Dynamic EQ block. Update to \
                 v1.3.73 to give each block its own.",
            )
            .size(11.0)
            .color(theme::WARN),
        );
    }

    // Frequency response (#33): static curve, live curve, range shading, draggable band points.
    ui.add_space(6.0);
    let live = tonex.is_connected() && tonex.fx.get(blk).is_some_and(|b| b.enabled);
    let views: Vec<DynEqBandView> = (0..DYNEQ_BANDS)
        .map(|i| {
            let b = cfg.bands[i];
            DynEqBandView {
                on: b.enabled(),
                freq_hz: b.freq_hz(),
                q: b.q_val(),
                static_db: b.gain_db(),
                range_db: b.range_db(),
                live_db: live.then_some(live_db[i]),
                color: BAND_COLORS[i],
            }
        })
        .collect();
    let amount = tonex.fx.get(blk).map_or(1.0, |b| f32::from(b.p[0] & 0x7F) / 127.0);
    let graph_id = egui::Id::new(("dyneq_graph", blk));
    let live = tonex.pedal_fw().spectrum().then(|| tonex.spectrum_feed(blk as u8));
    let graph_edit = dyneq_graph::show_dyneq_graph_live(
        ui,
        graph_id,
        LIVE_COLOR,
        &views,
        amount,
        GainLimits::default(),
        &mut sel,
        176.0,
        live,
    );
    if live.is_some() && eq_spectrum::show(ui.ctx()) != SpectrumShow::Off {
        tonex.want_spectrum(blk as u8);
    } else {
        tonex.clear_spectrum_want();
    }
    match graph_edit {
        Some(edit) => apply_graph_edit(&mut cfg, edit),
        None => {}
    }

    ui.add_space(6.0);
    // 4-band selector tabs with live GR meter bar
    ui.horizontal_wrapped(|ui| {
        for i in 0..DYNEQ_BANDS {
            let band = cfg.bands[i];
            let on = band.enabled();
            let is_sel = sel == i;
            let accent = BAND_COLORS[i];
            let gr_db = live_db[i];

            let fill = if is_sel {
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 34)
            } else {
                theme::BG
            };
            let stroke = if is_sel {
                Stroke::new(1.5_f32, accent)
            } else {
                Stroke::new(1.0_f32, Color32::from_rgb(52, 58, 68))
            };

            let (rect, resp) = ui.allocate_exact_size(vec2(108.0, 44.0), Sense::click());
            if resp.clicked() {
                sel = i;
            }
            let p = ui.painter();
            p.rect(rect, 5.0, fill, stroke, egui::StrokeKind::Inside);

            // Status dot + Band N + Freq
            let dot_pos = rect.left_top() + vec2(10.0, 12.0);
            let dot_col = if on { accent } else { Color32::from_rgb(72, 78, 88) };
            p.circle_filled(dot_pos, 3.5, dot_col);
            let title_col = if on { theme::TEXT } else { theme::MUTED };
            p.text(
                rect.left_top() + vec2(19.0, 12.0),
                egui::Align2::LEFT_CENTER,
                format!("B{} · {}", i + 1, fmt_hz(band.freq_hz())),
                egui::FontId::proportional(11.5),
                title_col,
            );

            // Live GR bar across bottom half of the tab
            let bar = egui::Rect::from_min_max(
                rect.left_bottom() + vec2(7.0, -14.0),
                rect.right_bottom() + vec2(-7.0, -7.0),
            );
            p.rect_filled(bar, 2.0, Color32::from_rgb(24, 28, 34));
            let center_x = bar.center().x;
            let frac = (gr_db / 24.0).clamp(-1.0, 1.0);
            if frac.abs() > 0.01 {
                let fill_rect = if frac < 0.0 {
                    egui::Rect::from_min_max(
                        egui::pos2(center_x + frac * bar.width() * 0.5, bar.top()),
                        egui::pos2(center_x, bar.bottom()),
                    )
                } else {
                    egui::Rect::from_min_max(
                        egui::pos2(center_x, bar.top()),
                        egui::pos2(center_x + frac * bar.width() * 0.5, bar.bottom()),
                    )
                };
                let bar_col = if frac < 0.0 {
                    Color32::from_rgb(240, 155, 65)
                } else {
                    Color32::from_rgb(80, 215, 130)
                };
                p.rect_filled(fill_rect, 2.0, bar_col);
            }
            // Center 0 dB tick
            p.line_segment(
                [egui::pos2(center_x, bar.top()), egui::pos2(center_x, bar.bottom())],
                Stroke::new(1.0_f32, Color32::from_rgb(100, 108, 120)),
            );

            // Compact live dB readout on hover
            resp.on_hover_text(format!(
                "Band {}: {} · Q {:.2} · Range {} · Thr {:.1} dB\nLive gain: {}",
                i + 1,
                fmt_hz(band.freq_hz()),
                band.q_val(),
                fmt_signed_db(band.range_db()),
                band.thr_db(),
                fmt_signed_db(gr_db),
            ));
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(sel_id, sel));

    ui.add_space(6.0);
    // Selected band detail controls
    let def_band = TonexDynEqCfg::default().bands[sel];
    let b = &mut cfg.bands[sel];
    let live_db = live_db[sel];
    ui.horizontal_wrapped(|ui| {
        let mut on = b.enabled();
        if ui
            .checkbox(&mut on, RichText::new(format!("Band {} Active", sel + 1)).strong().color(BAND_COLORS[sel]))
            .changed()
        {
            b.set_enabled(on);
        }
        ui.add_space(8.0);
        let live_col = if live_db < -0.2 {
            Color32::from_rgb(240, 155, 65)
        } else if live_db > 0.2 {
            Color32::from_rgb(80, 215, 130)
        } else {
            theme::MUTED
        };
        ui.label(RichText::new(format!("Live: {}", fmt_signed_db(live_db))).size(11.5).monospace().color(live_col));
    });

    ui.add_space(2.0);
    let snap = *b;
    u8_slider_row(ui, ("dyneq_freq", blk, sel), "Frequency", &mut b.freq_cc, 127, def_band.freq_cc, |v| {
        let mut t = snap;
        t.freq_cc = v;
        fmt_hz(t.freq_hz())
    });
    u8_slider_row(ui, ("dyneq_q", blk, sel), "Q (Width)", &mut b.q_cc, 127, def_band.q_cc, |v| {
        let mut t = snap;
        t.q_cc = v;
        format!("{:.2}", t.q_val())
    });
    u8_slider_row(ui, ("dyneq_range", blk, sel), "Dynamic Range", &mut b.range_cc, 127, def_band.range_cc, |v| {
        let mut t = snap;
        t.range_cc = v;
        fmt_signed_db(t.range_db())
    });
    u8_slider_row(ui, ("dyneq_thr", blk, sel), "Threshold", &mut b.thr_cc, 127, def_band.thr_cc, |v| {
        let mut t = snap;
        t.thr_cc = v;
        format!("{:.1} dB", t.thr_db())
    });
    u8_slider_row(ui, ("dyneq_gain", blk, sel), "Static Gain", &mut b.gain_cc, 127, def_band.gain_cc, |v| {
        let mut t = snap;
        t.gain_cc = v;
        fmt_signed_db(t.gain_db())
    });
    let mut knee = snap.knee_raw();
    if u8_slider_row(ui, ("dyneq_knee", blk, sel), "Knee", &mut knee, 63, def_band.knee_raw(), |v| {
        format!("{:.1} dB", 1.0 + 0.5 * v as f32)
    }) {
        b.set_knee_raw(knee);
    }
    u8_slider_row(ui, ("dyneq_att", blk, sel), "Attack", &mut b.att_cc, 127, def_band.att_cc, |v| {
        let mut t = snap;
        t.att_cc = v;
        fmt_ms(t.att_ms())
    });
    u8_slider_row(ui, ("dyneq_rel", blk, sel), "Release", &mut b.rel_cc, 127, def_band.rel_cc, |v| {
        let mut t = snap;
        t.rel_cc = v;
        fmt_ms(t.rel_ms())
    });

    if cfg != before {
        out.push(Intent::Tonex(TonexIntent::SetDynEq { block: blk, cfg }));
    }
}

fn apply_graph_edit(cfg: &mut TonexDynEqCfg, edit: DynEqGraphEdit) {
    match edit {
        DynEqGraphEdit::Move { band, freq_hz, static_db } => {
            cfg.bands[band].set_enabled(true);
            cfg.bands[band].freq_cc = hz_to_freq_cc(freq_hz);
            cfg.bands[band].gain_cc = db_to_gain_cc(static_db);
        }
        DynEqGraphEdit::Q { band, steps } => {
            let q = &mut cfg.bands[band].q_cc;
            *q = (i32::from(*q) + steps * 2).clamp(0, 127) as u8;
        }
        DynEqGraphEdit::ResetGain { band } => cfg.bands[band].gain_cc = 64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_disabled_band_enables_only_that_band() {
        let mut cfg = TonexDynEqCfg::default();
        for b in &mut cfg.bands {
            b.set_enabled(false);
        }
        assert!(cfg.bands.iter().all(|b| !b.enabled()), "default bands start disabled");

        apply_graph_edit(
            &mut cfg,
            DynEqGraphEdit::Move { band: 2, freq_hz: 1000.0, static_db: -3.0 },
        );

        assert!(cfg.bands[2].enabled(), "dragged band must auto-enable");
        assert!(!cfg.bands[0].enabled());
        assert!(!cfg.bands[1].enabled());
        assert!(!cfg.bands[3].enabled());
        assert_eq!(cfg.bands[2].freq_cc, hz_to_freq_cc(1000.0));
        assert_eq!(cfg.bands[2].gain_cc, db_to_gain_cc(-3.0));
    }
}
