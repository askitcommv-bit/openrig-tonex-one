//! One-click MIDI setups for the ToneX One (the MIDI pill's "Quick setup", app v1.4.66).
//!
//! From firmware v1.3.46 the pedal does nothing with MIDI unless it is mapped: Program Change 0..15
//! no longer picks presets 1..16 and the CC 14..36 chart no longer sets its controls. These two
//! setups put that behaviour back as ordinary mappings, on the channel the user picks, so every one
//! shows in the app and can be changed or removed like any other. [`QuickSetup::detail`] lists
//! exactly what each maps (the release notes print the same list).

use crate::map::{Control, Target, ANY_CHANNEL};
use crate::router::Router;
use crate::tonex::{param_name, PARAM_IDS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickSetup {
    /// Program Change 0..15 selects presets 1..16 (what every firmware before v1.3.46 did on any channel).
    PresetsOnProgramChange,
    /// Program Change 0..127 selects presets 1..128 (and Bank Select CC 32 = 1 + PC 0..21 selects
    /// presets 129..150 on 150-slot setups, both in-app and standalone on FW v1.4.44+).
    PresetsOnProgramChange128,
    /// CC 14..36 sets the pedal's controls and settings (the built-in chart before v1.3.46).
    ClassicCcChart,
}

impl QuickSetup {
    pub const ALL: &'static [QuickSetup] = &[
        QuickSetup::PresetsOnProgramChange,
        QuickSetup::PresetsOnProgramChange128,
        QuickSetup::ClassicCcChart,
    ];

    pub const LEGACY: &'static [QuickSetup] = &[
        QuickSetup::PresetsOnProgramChange,
        QuickSetup::ClassicCcChart,
    ];

    /// Quick setups appropriate for a pedal/setlist with `slot_count` slots.
    pub fn for_slot_count(slot_count: usize) -> &'static [QuickSetup] {
        if slot_count > 16 { Self::ALL } else { Self::LEGACY }
    }

    pub fn label(self) -> &'static str {
        match self {
            QuickSetup::PresetsOnProgramChange => "Map presets to Program Change 0–15",
            QuickSetup::PresetsOnProgramChange128 => "Map presets to Program Change 0-127 (+ CC 32)",
            QuickSetup::ClassicCcChart => "Restore the classic CC chart (CC 14–36)",
        }
    }

    /// The mappings it makes on `channel` (0..=15, or [`ANY_CHANNEL`]).
    pub fn mappings(self, channel: u8) -> Vec<(Control, Target)> {
        match self {
            QuickSetup::PresetsOnProgramChange => {
                (0..16u8).map(|n| (Control::Pc { channel, program: n }, Target::TonexPreset { slot: n })).collect()
            }
            QuickSetup::PresetsOnProgramChange128 => {
                (0..128u8).map(|n| (Control::Pc { channel, program: n }, Target::TonexPreset { slot: n })).collect()
            }
            QuickSetup::ClassicCcChart => PARAM_IDS.map(|cc| (Control::Cc { channel, cc }, Target::TonexParam { cc })).collect()
        }
    }

    /// One line per mapping (or concise summary for 128-preset setups).
    pub fn detail(self) -> Vec<String> {
        match self {
            QuickSetup::PresetsOnProgramChange => (0..16u8).map(|n| format!("PC {n} → preset {}", n + 1)).collect(),
            QuickSetup::PresetsOnProgramChange128 => vec![
                "PC 0 -> preset 1 ... PC 127 -> preset 128 (128 mappings)".into(),
                "Bank Select CC 32 = 1 + PC 0..21 -> presets 129..150".into(),
                "Firmware v1.4.44+ (256-slot MIDI memory) stores all 128 standalone on the pedal".into(),
            ],
            QuickSetup::ClassicCcChart => PARAM_IDS
                .filter_map(|cc| param_name(cc).map(|(name, values)| format!("CC {cc} → {name} ({values})")))
                .collect(),
        }
    }

    pub fn note(self) -> &'static str {
        "A function that already has a mapping keeps it and is left out. Anything else on these messages keeps running too."
    }

    /// What applying it says, e.g. "Program Change 0–15 on channel 1 now select presets 1–16."
    fn done_text(self, channel: u8) -> String {
        let on = if channel == ANY_CHANNEL { "on any channel".to_string() } else { format!("on channel {}", channel + 1) };
        match self {
            QuickSetup::PresetsOnProgramChange => format!("Program Change 0–15 {on} now select presets 1–16."),
            QuickSetup::PresetsOnProgramChange128 => {
                format!("Program Change 0-127 {on} now select presets 1-128 (Bank Select CC 32 = 1 + PC 0-21 selects 129-150).")
            }
            QuickSetup::ClassicCcChart => format!("CC 14–36 {on} now set the pedal's controls, as in the classic chart."),
        }
    }
}

/// What applying a setup did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickResult {
    pub added: usize,
    /// The functions left out because they already had a mapping, e.g. "ToneX slot 3 (Note 60 ch 1)".
    pub kept: Vec<String>,
    /// One sentence for the user.
    pub message: String,
}

/// Adds `setup`'s mappings on `channel` (0..=15, or [`ANY_CHANNEL`]) to `router`'s map. A function
/// that already has a mapping keeps it (a footswitch already picking preset 3 stays as it is).
/// `describe` names a control for the message, e.g. "Note 60 ch 1".
pub fn apply(router: &mut Router, setup: QuickSetup, channel: u8, describe: impl Fn(Control) -> String) -> QuickResult {
    let mut added = 0usize;
    let mut kept = Vec::new();
    for (control, target) in setup.mappings(channel) {
        if let Some(m) = router.map().mapping_for_target(&target) {
            if m.control != control {
                kept.push(format!("{} ({})", target.label(), describe(m.control)));
            }
            continue;
        }
        router.assign(control, target, false, crate::map::Press::Any);
        added += 1;
    }
    let mut message = setup.done_text(channel);
    if !kept.is_empty() {
        const MAX_SHOWN: usize = 6;
        if kept.len() <= MAX_SHOWN {
            message.push_str(&format!(" Kept as they were: {}.", kept.join(", ")));
        } else {
            message.push_str(&format!(
                " Kept {} existing mapping(s) as they were (including: {}).",
                kept.len(),
                kept[..MAX_SHOWN].join(", "),
            ));
        }
    }
    QuickResult { added, kept, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::MidiMap;
    use crate::router::TonexAction;
    use crate::Message;

    #[test]
    fn presets_on_program_change_put_back_what_older_firmware_did() {
        let mut r = Router::new(MidiMap::default());
        let res = apply(&mut r, QuickSetup::PresetsOnProgramChange, 0, |_| String::new());
        assert_eq!(res.added, 16);
        for n in 0..16u8 {
            assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: n }, false), vec![TonexAction::SelectSlot(n)]);
        }
        assert_eq!(r.handle_tonex(Message::Pc { channel: 1, program: 3 }, false), vec![], "only on the chosen channel");
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 16 }, false), vec![]);
        assert_eq!(QuickSetup::PresetsOnProgramChange.detail()[2], "PC 2 → preset 3");
    }

    #[test]
    fn the_classic_chart_maps_all_23_controls_and_lists_them() {
        let mut r = Router::new(MidiMap::default());
        let res = apply(&mut r, QuickSetup::ClassicCcChart, ANY_CHANNEL, |_| String::new());
        assert_eq!(res.added, 23);
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 9, cc: 19, value: 127 }, false),
            vec![TonexAction::SetCc { cc: 19, value: 127 }],
            "CC 19 bypasses again, the same way: through the pedal's parameter"
        );
        let detail = QuickSetup::ClassicCcChart.detail();
        assert_eq!(detail.len(), 23, "every CC 14..36 has a name");
        assert_eq!(detail[0], "CC 14 → Gain (0-127)");
        assert!(detail[5].starts_with("CC 19 → Bypass"));
        assert!(res.message.contains("on any channel"));
    }

    #[test]
    fn functions_already_mapped_keep_their_control() {
        let mut r = Router::new(MidiMap::default());
        let foot = Control::Note { channel: 0, note: 60 };
        r.assign(foot, Target::TonexPreset { slot: 2 }, false, crate::map::Press::Any);
        let res = apply(&mut r, QuickSetup::PresetsOnProgramChange, 0, |_| "Note 60 ch 1".into());
        assert_eq!(res.added, 15);
        assert_eq!(r.map().control_of(&Target::TonexPreset { slot: 2 }), Some(foot));
        assert_eq!(res.kept, vec!["ToneX slot 3 (Note 60 ch 1)".to_string()]);
        assert!(res.message.ends_with("Kept as they were: ToneX slot 3 (Note 60 ch 1)."));
        // Applying it again adds nothing and keeps nothing new to say.
        let again = apply(&mut r, QuickSetup::PresetsOnProgramChange, 0, |_| "Note 60 ch 1".into());
        assert_eq!((again.added, again.kept.len()), (0, 1));
    }

    #[test]
    fn presets_on_program_change_128_maps_0_to_127_and_supports_cc32_bank_select() {
        assert_eq!(QuickSetup::for_slot_count(16), QuickSetup::LEGACY);
        assert_eq!(QuickSetup::for_slot_count(150), QuickSetup::ALL);

        let mut r = Router::new(MidiMap::default());
        // Applying 0..15 first then 0..127 adds only the remaining 112 with zero kept warnings.
        let first = apply(&mut r, QuickSetup::PresetsOnProgramChange, 0, |_| String::new());
        assert_eq!(first.added, 16);
        let res = apply(&mut r, QuickSetup::PresetsOnProgramChange128, 0, |_| String::new());
        assert_eq!(res.added, 112);
        assert!(res.kept.is_empty());
        assert_eq!(r.map().mappings.len(), 128);

        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false), vec![TonexAction::SelectSlot(0)]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 127 }, false), vec![TonexAction::SelectSlot(127)]);
        // Bank Select CC 32 = 1 + PC 0..21 selects slots 128..149 (presets 129..150).
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 32, value: 1 }, false), vec![]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false), vec![TonexAction::SelectSlot(128)]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 21 }, false), vec![TonexAction::SelectSlot(149)]);

        // Kept notice stays compact when more than 6 presets already have custom controls.
        let mut r2 = Router::new(MidiMap::default());
        for s in 0..8u8 {
            r2.assign(Control::Note { channel: 0, note: 36 + s }, Target::TonexPreset { slot: s }, false, crate::map::Press::Any);
        }
        let res2 = apply(&mut r2, QuickSetup::PresetsOnProgramChange128, 0, |_| "Note ch 1".into());
        assert_eq!((res2.added, res2.kept.len()), (120, 8));
        assert!(res2.message.contains("Kept 8 existing mapping(s)"));
    }
}
