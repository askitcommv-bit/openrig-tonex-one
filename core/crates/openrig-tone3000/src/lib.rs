//! The TONE3000 browser every OpenRig app shares, on [`pod_tone3000`]: sign in (or sign up) in the
//! system browser, search the catalog (sort, gear filter, more pages), your TONE3000 favorites and
//! downloads, and the files already on this computer. Two panes on desktop and tablet (results,
//! then the tone with its files), one at a time on a phone.
//!
//! The app owns where a file goes: it hands [`window::show`] its load targets (a preset slot and
//! unit for ToneX One) and gets back [`Loaded`] files to load, each with its [`Provenance`] for a
//! credit ([`credit_note`]). [`Browser`] runs the blocking calls on a worker thread.

pub mod browser;
pub mod pick;
pub mod trash;
pub mod window;

pub use browser::{app_info, is_return_link, starred, Browser, Check, Dirs, FileKind, Listing, Loaded, Local, PackEnd, PackEvent, Placement, Request, Source, Tab, unstage};
pub use pod_tone3000::{Format, Gear, Provenance, Search, Sort};
pub use window::{Action, BrowserUi, TargetSpec};

/// The credit a loaded capture adds to the preset's notes: tone, creator, licence and link.
pub fn credit_note(c: &Provenance) -> String {
    let mut s = format!("TONE3000: {}", c.title.trim());
    if !c.creator.trim().is_empty() {
        s.push_str(&format!(" by {}", c.creator.trim()));
    }
    if let Some(l) = c.license.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
        s.push_str(&format!(" ({l})"));
    }
    if !c.url.trim().is_empty() {
        s.push_str(&format!(" {}", c.url.trim()));
    }
    s
}

/// "Title · by Creator · licence", for a file's line.
pub fn credit_line(c: &Provenance) -> String {
    let mut s = c.title.clone();
    if !c.creator.is_empty() {
        s.push_str(&format!(" · by {}", c.creator));
    }
    if let Some(l) = &c.license {
        s.push_str(&format!(" · {l}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credit_names_the_tone_its_creator_licence_and_link() {
        let c = Provenance {
            tone_id: 7,
            model_id: 9,
            title: "Plexi 1959 ".into(),
            creator: "tester".into(),
            license: Some("cc-by".into()),
            url: "https://www.tone3000.com/tones/7".into(),
        };
        assert_eq!(credit_note(&c), "TONE3000: Plexi 1959 by tester (cc-by) https://www.tone3000.com/tones/7");
        let bare = Provenance { creator: String::new(), license: None, ..c };
        assert_eq!(credit_note(&bare), "TONE3000: Plexi 1959 https://www.tone3000.com/tones/7");
    }
}
