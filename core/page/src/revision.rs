//! Revisions: short content hashes so a client can tell which sections changed.

use crate::{Description, Section};
use sha2::{Digest, Sha256};

/// First 16 lower-case hex digits of the SHA-256 of `bytes`.
fn short_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Revision of one section: hash of its JSON with `revision` cleared.
pub fn section_revision(s: &Section) -> String {
    let mut s = s.clone();
    s.revision.clear();
    for item in &mut s.items {
        if item.job_id.take().is_some() {
            item.disabled_reason = None;
        }
    }
    // A Section is plain serde data; serialisation cannot fail.
    short_hash(&serde_json::to_vec(&s).expect("section serialises"))
}

/// Fill every section's revision, then hash their join, any standard map and any served job
/// bindings.
pub fn stamp(d: &mut Description) {
    for s in &mut d.sections {
        s.revision = section_revision(s);
    }
    let mut joined = d
        .sections
        .iter()
        .map(|s| s.revision.as_str())
        .collect::<Vec<_>>()
        .join(",");
    if !d.standard.is_empty() {
        joined.push(',');
        joined.push_str(&serde_json::to_string(&d.standard).expect("standard map serialises"));
    }
    let bindings: Vec<_> = d
        .sections
        .iter()
        .flat_map(|section| &section.items)
        .filter_map(|item| {
            item.job_id
                .as_deref()
                .map(|job| (item.id.as_str(), job, item.disabled_reason.as_deref()))
        })
        .collect();
    if !bindings.is_empty() {
        joined.push(',');
        joined.push_str(&serde_json::to_string(&bindings).expect("job bindings serialise"));
    }
    d.revision = short_hash(joined.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Description;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn example() -> Description {
        serde_json::from_str(include_str!("../tests/fixtures/served-example.json")).unwrap()
    }

    #[test]
    fn standard_changes_only_the_description_revision() {
        let mut d = example();
        stamp(&mut d);
        let baseline = d.clone();
        let sections = d
            .sections
            .iter()
            .map(|s| s.revision.as_str())
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(baseline.revision, short_hash(sections.as_bytes()));

        d.standard = serde_json::from_value(json!({
            "display.fps": {"level": "honoured", "values": [30, 60]}
        }))
        .unwrap();
        stamp(&mut d);
        let input = format!(
            "{sections},{}",
            r#"{"display.fps":{"level":"honoured","live":"next_launch","applier":"source","values":[30,60]}}"#
        );
        assert_eq!(d.revision, short_hash(input.as_bytes()));
        assert_ne!(d.revision, baseline.revision);
        assert_eq!(d.sections, baseline.sections);

        d.standard.clear();
        stamp(&mut d);
        assert_eq!(d, baseline);
    }

    #[test]
    fn a_value_change_moves_only_its_section() {
        let mut d = example();
        stamp(&mut d);
        let before = d.clone();
        d.sections[0].items[0].value = json!(true);
        stamp(&mut d);
        assert_ne!(d.sections[0].revision, before.sections[0].revision);
        assert!(
            d.sections[1..]
                .iter()
                .zip(&before.sections[1..])
                .all(|(a, b)| a.revision == b.revision)
        );
        assert_ne!(d.revision, before.revision);
    }

    #[test]
    fn bound_job_fields_change_the_page_revision_not_the_section_revision() {
        let mut page: Description = serde_json::from_value(json!({"sections": [{
            "id": "tools", "surface": "panel", "title": "Tools", "items": [
                {"id": "build", "kind": "button", "label": "Build", "job": true},
                {"id": "progress", "kind": "progress", "label": "Progress", "job": "build"}
            ]
        }]}))
        .unwrap();
        let milestone_one = short_hash(&serde_json::to_vec(&page.sections[0]).unwrap());
        stamp(&mut page);
        let original = page.revision.clone();
        assert_eq!(page.sections[0].revision, milestone_one);
        assert_eq!(original, short_hash(milestone_one.as_bytes()));

        page.sections[0].items[0].job_id = Some("job-1".into());
        page.sections[0].items[1].job_id = Some("job-1".into());
        let mut previous = original.clone();
        for reason in ["Relinking", "Writing"] {
            page.sections[0].items[0].disabled_reason = Some(reason.into());
            stamp(&mut page);
            assert_eq!(page.sections[0].revision, milestone_one);
            let bindings = json!([["build", "job-1", reason], ["progress", "job-1", null]]);
            assert_eq!(
                page.revision,
                short_hash(format!("{milestone_one},{bindings}").as_bytes())
            );
            assert_ne!(page.revision, previous);
            previous.clone_from(&page.revision);
        }
        for item in &mut page.sections[0].items {
            item.job_id = None;
            item.disabled_reason = None;
        }
        stamp(&mut page);
        assert_eq!(page.sections[0].revision, milestone_one);
        assert_ne!(page.revision, previous);
        assert_eq!(page.revision, original);

        page.sections[0].items[0].disabled_reason = Some("Relinking".into());
        stamp(&mut page);
        assert_ne!(page.sections[0].revision, milestone_one);
    }

    #[test]
    fn revisions_ignore_old_revisions_and_join_in_order() {
        let mut a = example();
        let mut b = example();
        b.revision = "junk".into();
        b.sections
            .iter_mut()
            .for_each(|s| s.revision = "junk".into());
        stamp(&mut a);
        stamp(&mut b);
        assert_eq!(a, b);
        assert!(a.sections.iter().all(|s| {
            s.revision.len() == 16
                && s.revision
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        }));
        let joined = a
            .sections
            .iter()
            .map(|s| s.revision.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let want: String = Sha256::digest(joined.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(a.revision, want);
        assert_eq!(section_revision(&a.sections[0]), a.sections[0].revision);
    }
}
