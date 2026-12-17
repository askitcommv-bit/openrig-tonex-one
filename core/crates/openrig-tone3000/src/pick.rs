//! Which file "Load top match" takes from a tone (PR #67's idea, InstaTone by robbah99): one this
//! app loads (a NAM capture, an A2 one when asked; or an IR), and when a tone comes as a gain
//! ladder (clean ... high gain), the middle one rather than the first.

use pod_tone3000::{api::is_ir, Format, Model, Tone};

/// The model's NAM architecture is A2.
pub fn is_a2(m: &Model) -> bool {
    match &m.architecture_version {
        serde_json::Value::Number(n) => n.as_u64() == Some(2),
        serde_json::Value::String(s) => s.trim().trim_start_matches(['A', 'a']) == "2",
        _ => false,
    }
}

/// The files of `tone` this app can load for `format` (A2 captures only when `a2`), by name.
pub fn usable<'m>(tone: &Tone, models: &'m [Model], format: Format, a2: bool) -> Vec<&'m Model> {
    let mut v: Vec<&Model> = models
        .iter()
        .filter(|m| match format {
            Format::Ir => is_ir(tone, m),
            Format::Nam => !is_ir(tone, m) && (!a2 || is_a2(m)),
        })
        .collect();
    v.sort_by_key(|m| natural_key(&m.name));
    v
}

/// The file to load: the middle of the usable ones (a gain ladder's middle step), if any.
pub fn best<'m>(tone: &Tone, models: &'m [Model], format: Format, a2: bool) -> Option<&'m Model> {
    let v = usable(tone, models, format, a2);
    v.get(v.len().saturating_sub(1) / 2).copied()
}

/// The A2 model whose name holds `wanted` (any case), else the first A2 model.
pub fn named_a2<'m>(models: &'m [Model], wanted: Option<&str>) -> Option<&'m Model> {
    let mut a2 = models.iter().filter(|m| is_a2(m));
    match wanted.map(str::to_lowercase) {
        Some(w) => a2.find(|m| m.name.to_lowercase().contains(&w)),
        None => a2.next(),
    }
}

/// Sorts "Gain 2" before "Gain 10": digit runs compare as numbers.
fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut n = 0u64;
            while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                n = n.saturating_mul(10).saturating_add(d.to_digit(10).unwrap_or(0) as u64);
                chars.next();
            }
            out.push((0, n, String::new()));
        } else {
            let mut t = String::new();
            while let Some(&d) = chars.peek().filter(|d| !d.is_ascii_digit()) {
                t.extend(d.to_lowercase());
                chars.next();
            }
            out.push((1, 0, t));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: u64, name: &str, arch: serde_json::Value) -> Model {
        Model { id, name: name.into(), architecture_version: arch, ..Model::default() }
    }

    #[test]
    fn top_match_takes_the_middle_a2_capture_and_never_an_ir() {
        let tone = Tone { id: 1, format: Some("nam".into()), ..Tone::default() };
        let models = vec![
            m(1, "Plexi Gain 10.nam", 2.into()),
            m(2, "Plexi Gain 2.nam", 2.into()),
            m(3, "Plexi Gain 5.nam", 2.into()),
            m(4, "Plexi Gain 5 A1.nam", 1.into()),
            m(5, "4x12 V30.wav", serde_json::Value::Null),
        ];
        let names: Vec<&str> = usable(&tone, &models, Format::Nam, true).iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Plexi Gain 2.nam", "Plexi Gain 5.nam", "Plexi Gain 10.nam"]);
        assert_eq!(best(&tone, &models, Format::Nam, true).map(|m| m.id), Some(3));
        // Without A2-only the A1 file counts too; two files: the first.
        assert_eq!(usable(&tone, &models, Format::Nam, false).len(), 4);
        assert_eq!(best(&tone, &models[..2], Format::Nam, true).map(|m| m.id), Some(2));
        // IRs only when looking for IRs.
        assert_eq!(best(&tone, &models, Format::Ir, true).map(|m| m.id), Some(5));
        assert!(best(&tone, &[], Format::Nam, true).is_none());
        assert!(is_a2(&m(9, "x", "A2".into())) && !is_a2(&m(9, "x", "1".into())));
    }
}
