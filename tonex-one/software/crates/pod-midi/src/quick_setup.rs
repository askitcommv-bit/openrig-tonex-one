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
    /// CC 14..36 sets the pedal's controls and settings (the built-in chart before v1.3.46).
    ClassicCcChart,
}

impl QuickSetup {
    pub const ALL: [QuickSetup; 2] = [QuickSetup::PresetsOnProgramChange, QuickSetup::ClassicCcChart];

    pub fn label(self) -> &'static str {
        match self {
            QuickSetup::PresetsOnProgramChange => "Map presets to Program Change 0–15",
            QuickSetup::ClassicCcChart => "Restore the classic CC chart (CC 14–36)",
        }
    }

    /// The mappings it makes on `channel` (0..=15, or [`ANY_CHANNEL`]).
    pub fn mappings(self, channel: u8) -> Vec<(Control, Target)> {
        match self {
            QuickSetup::PresetsOnProgramChange => {
                (0..16u8).map(|n| (Control::Pc { channel, program: n }, Target::TonexPreset { slot: n })).collect()
            }
            QuickSetup::ClassicCcChart => PARAM_IDS.map(|cc| (Control::Cc { channel, cc }, Target::TonexParam { cc })).collect()
        }
    }

    /// One line per mapping, channel aside: "PC 0 → preset 1", "CC 19 → Bypass (64-127 bypassed, 0-63 playing)".
    pub fn detail(self) -> Vec<String> {
        match self {
            QuickSetup::PresetsOnProgramChange => (0..16u8).map(|n| format!("PC {n} → preset {}", n + 1)).collect(),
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
        message.push_str(&format!(" Kept as they were: {}.", kept.join(", ")));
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
}
