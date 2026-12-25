//! The Firmware window's Hardware check card (#25): a read-only report of the board to paste into
//! GitHub, and on the ToneX One a guided LED check that fixes LEDs whose colours come out wrong.

use super::{action_button, inline_callout, pill, step_card, BtnStyle, CardTone};
use crate::intent::Intent;
use crate::theme;
use crate::tonex::hw_check::{order_from_seen, report_text, LedOrders, Seen, LED_NAMES};
use crate::tonex::{TonexIntent, TonexManager};
use eframe::egui::{self, RichText};
use pod_midi::tonex::Board;

/// The palette colours the check lights, in step order: red, green, blue (fw LED_SET indexes).
const STEP_PALETTE: [u8; 3] = [2, 0, 1];

/// The LED check in progress: which colour is lit and what the user saw on each LED so far.
#[derive(Debug, Clone)]
struct LedCheck {
    step: usize,
    /// `seen[led][pin]`: the colour LED `led` showed while its pin `pin` was lit.
    seen: [[Seen; 3]; 4],
    /// The order before the check, put back on Cancel.
    before: LedOrders,
}

/// The card's own state, kept with the Firmware window's.
#[derive(Debug, Clone, Default)]
pub struct HwCheckUi {
    led: Option<LedCheck>,
    /// The last check's outcome, shown under the buttons.
    note: Option<String>,
    /// An LED check finished in this window: the report carries what the user saw.
    checked: bool,
}

fn light(out: &mut Vec<Intent>, step: usize) {
    out.push(Intent::Tonex(TonexIntent::LedOverride(Some(STEP_PALETTE[step]))));
}

/// Draws the card. `can_boot_check`: a ToneX One whose firmware lacks the check, which the app can
/// boot into RAM (nothing written).
pub(super) fn card(ui: &mut egui::Ui, tonex: &TonexManager, st: &mut HwCheckUi, busy: bool, out: &mut Vec<Intent>) {
    let board = tonex.board.unwrap_or_default();
    let supported = tonex.hw_check_supported();
    step_card(ui, CardTone::Locked, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Hardware check").strong().size(13.5).color(theme::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                pill(ui, "READ-ONLY", theme::CYAN);
            });
        });
        if !supported {
            match board {
                Board::ToneXOne => {
                    ui.label(
                        RichText::new(
                            "Helps us find ToneX One board revisions (e.g. an ALT light with the wrong colours, \
                             #25). Boots this app's firmware into RAM: nothing is written, and the pedal is back on its \
                             installed firmware at the next power-up.",
                        )
                        .size(11.0)
                        .color(theme::MUTED),
                    );
                    let label = format!("Boot the hardware check ({}) to RAM", crate::sdp::TONEX_ONE_FW.version);
                    if action_button(ui, ui.available_width(), &label, !busy, BtnStyle::Secondary).clicked() {
                        out.push(Intent::FirmwareBootRam);
                    }
                }
                _ => {
                    ui.label(
                        RichText::new("Needs firmware with the hardware check: boot this app's build with Step 1.")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                }
            }
            return;
        }

        let w = ui.available_width();
        let has_leds = matches!(board, Board::ToneXOne | Board::ToneXOnePlus);
        let half = if has_leds { (w - 8.0) / 2.0 } else { w };
        ui.horizontal(|ui| {
            if action_button(ui, half, "Hardware report", !busy && st.led.is_none(), BtnStyle::Secondary).clicked() {
                out.push(Intent::Tonex(TonexIntent::RequestHwReport));
            }
            if has_leds
                && action_button(ui, half, "LED check", !busy && st.led.is_none(), BtnStyle::Secondary).clicked()
            {
                let before = tonex.hw.orders.unwrap_or_default();
                st.led = Some(LedCheck { step: 0, seen: [[Seen::Red, Seen::Green, Seen::Blue]; 4], before });
                st.note = None;
                out.push(Intent::Tonex(TonexIntent::SetLedOrder { orders: [0; 4], save: false }));
                light(out, 0);
            }
        });

        if let Some(check) = st.led.as_mut() {
            match led_check_steps(ui, check, out) {
                LedStep::Continue => {}
                LedStep::Cancel => {
                    out.push(Intent::Tonex(TonexIntent::SetLedOrder { orders: check.before, save: false }));
                    out.push(Intent::Tonex(TonexIntent::LedOverride(None)));
                    st.led = None;
                }
                LedStep::Done(orders) => {
                    out.push(Intent::Tonex(TonexIntent::SetLedOrder { orders, save: true }));
                    out.push(Intent::Tonex(TonexIntent::LedOverride(None)));
                    // The report pairs the LEDs' electrical fingerprint with what the user saw,
                    // the data that lets the firmware tell these boards apart by itself (#25).
                    out.push(Intent::Tonex(TonexIntent::RequestHwReport));
                    st.checked = true;
                    st.note = Some(if orders == [0; 4] {
                        "All four lights show the right colours.".into()
                    } else {
                        let fixed: Vec<&str> =
                            (0..4).filter(|&i| orders[i] != 0).map(|i| LED_NAMES[i]).collect();
                        format!("Fixed the colours of {}.", fixed.join(", "))
                    });
                    st.led = None;
                }
                LedStep::Mixed => {
                    st.note = Some("Each light has to show red, green and blue once each. Please run the check again.".into());
                    out.push(Intent::Tonex(TonexIntent::SetLedOrder { orders: check.before, save: false }));
                    out.push(Intent::Tonex(TonexIntent::LedOverride(None)));
                    st.led = None;
                }
            }
        }
        if let Some(note) = &st.note {
            let fixed_any = tonex.hw.orders.is_some_and(|o| o != [0; 4]);
            let saved = match tonex.hw.saved {
                _ if !fixed_any => "",
                Some(0) | Some(1) => " Saved on the pedal.",
                Some(2) => " This app puts it back each time the pedal connects, and the pedal keeps it once OpenRig is installed.",
                Some(3) => " The pedal couldn't save it: this app puts it back each time the pedal connects.",
                _ => "",
            };
            inline_callout(ui, theme::OK, &format!("{note}{saved}"));
        }

        if let Some((_, words)) = &tonex.hw.report {
            let text = report_text(
                words,
                tonex.pedal_name(),
                &tonex.fw_version_label().unwrap_or_default(),
                tonex.chip_uid,
                if has_leds { tonex.hw.orders.map(|o| (o, st.checked)) } else { None },
            );
            egui::ScrollArea::vertical().max_height(150.0).id_salt("hw_report").show(ui, |ui| {
                ui.label(RichText::new(&text).monospace().size(10.0).color(theme::TEXT));
            });
            ui.horizontal(|ui| {
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                ui.label(
                    RichText::new("Paste it into GitHub issue #25 or #32. It holds the pedal's chip ID and nothing personal.")
                        .size(10.5)
                        .color(theme::MUTED),
                );
            });
        }
    });
}

enum LedStep {
    Continue,
    Cancel,
    Done(LedOrders),
    Mixed,
}

/// Draws the current step: what each LED showed, then Cancel / Next (Finish on the last step).
fn led_check_steps(ui: &mut egui::Ui, check: &mut LedCheck, out: &mut Vec<Intent>) -> LedStep {
    let expect = Seen::ALL[check.step];
    ui.add_space(2.0);
    ui.label(
        RichText::new(format!(
            "Step {} of 3: all four lights should now be {}. Click the colour each one really shows.",
            check.step + 1,
            expect.label().to_uppercase()
        ))
        .size(11.5)
        .strong()
        .color(theme::TEXT),
    );
    for (led, name) in LED_NAMES.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_sized([60.0, 20.0], egui::Label::new(RichText::new(*name).size(11.0).color(theme::MUTED)));
            for s in Seen::ALL {
                let on = check.seen[led][check.step] == s;
                if openrig_core::widgets::choice_chip(
                    ui,
                    on,
                    s.label(),
                    ui.visuals().selection.bg_fill,
                )
                .clicked()
                {
                    check.seen[led][check.step] = s;
                }
            }
        });
    }
    let w = (ui.available_width() - 8.0) / 2.0;
    let mut res = LedStep::Continue;
    ui.horizontal(|ui| {
        if action_button(ui, w, "Cancel", true, BtnStyle::Secondary).clicked() {
            res = LedStep::Cancel;
        }
        let last = check.step == 2;
        if action_button(ui, w, if last { "Finish" } else { "Next" }, true, BtnStyle::PrimaryCyan).clicked() {
            if last {
                let orders: Option<Vec<u8>> = check.seen.iter().map(|s| order_from_seen(*s)).collect();
                res = match orders.and_then(|o| LedOrders::try_from(o).ok()) {
                    Some(o) => LedStep::Done(o),
                    None => LedStep::Mixed,
                };
            } else {
                check.step += 1;
                light(out, check.step);
            }
        }
    });
    res
}
