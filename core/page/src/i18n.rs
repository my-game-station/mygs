//! Labels the host itself adds to a served page, by translatable key. Extension and store
//! text is theirs and is served as written. A request without a locale gets English.
//! The Arabic entries are a first machine-drafted translation for owner review.

use crate::{Description, Kind};

mod settings;
use settings::SETTINGS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    English,
    Arabic,
}

/// A request's optional locale tag (`ar`, `ar-EG`, `ar_EG.UTF-8`); anything else is English.
pub fn locale(tag: Option<&str>) -> Locale {
    match tag.map(|t| t.split(['-', '_', '.']).next().unwrap_or("")) {
        Some(l) if l.eq_ignore_ascii_case("ar") => Locale::Arabic,
        _ => Locale::English,
    }
}

/// Key, English, Arabic. Choice keys are `<setting key>=<value>`.
const CATALOGUE: &[(&str, &str, &str)] = &[
    ("page.working", "Working", "قيد التنفيذ"),
    ("perf.render_scale=33", "Ultra performance", "أداء فائق"),
    ("perf.render_scale=50", "Performance", "الأداء"),
    ("perf.render_scale=59", "Balanced", "متوازن"),
    ("perf.render_scale=67", "Quality", "الجودة"),
    ("perf.render_scale=77", "Ultra quality", "جودة فائقة"),
];

/// The text of `key`, falling back to English; `None` for a key the catalogue lacks.
pub fn text(locale: Locale, key: &str) -> Option<&'static str> {
    CATALOGUE
        .iter()
        .chain(SETTINGS)
        .find(|(k, ..)| *k == key)
        .map(|(_, en, ar)| match locale {
            Locale::Arabic if !ar.is_empty() => *ar,
            _ => *en,
        })
}

/// `local` for `shown` when `shown` is `english`; with a `%s` in `english`, the changing part
/// of `shown` is carried into `local`'s `%s`.
fn shaped(english: &str, local: &str, shown: &str) -> Option<String> {
    let Some((head, tail)) = english.split_once("%s") else {
        return (english == shown).then(|| local.to_owned());
    };
    let part = shown.strip_prefix(head)?.strip_suffix(tail)?;
    (!part.is_empty()).then(|| local.replacen("%s", part, 1))
}

/// The forms a Settings text may be keyed for (`<key>@<form>`).
const FORMS: [&str; 5] = ["", "@desktop", "@android", "@phone", "@tv"];

/// Replaces the host's own English labels on `page`; labels a source wrote stay as written.
/// A page with no `source` is MyGS's own Settings page: its section titles, item labels, help
/// and choice labels are the catalogue's, keyed by id (`group.<group>` for a section
/// `<page>-<group>`).
pub fn localize(page: &mut Description, locale: Locale) {
    if locale == Locale::English {
        return;
    }
    let mine =
        |key: &str, shown: &str| shaped(text(Locale::English, key)?, text(locale, key)?, shown);
    let any = |key: &str, shown: &mut String| {
        if let Some(local) = FORMS
            .iter()
            .find_map(|form| mine(&format!("{key}{form}"), shown))
        {
            *shown = local;
        }
    };
    if page.source.is_none() {
        for section in &mut page.sections {
            if let (Some(title), Some((_, group))) =
                (&mut section.title, section.id.split_once('-'))
            {
                any(&format!("group.{group}"), title);
            }
            for item in &mut section.items {
                any(&item.id, &mut item.label);
                for fact in &mut item.facts {
                    for text in [&mut fact.label, &mut fact.value] {
                        if let Some(local) = SETTINGS
                            .iter()
                            .filter(|(k, ..)| k.starts_with("fact."))
                            .find_map(|(k, ..)| mine(k, text))
                        {
                            *text = local;
                        }
                    }
                }
                if let Some(help) = item.help.as_mut() {
                    any(&format!("{}.help", item.id), help);
                }
                if let Kind::Choice { options, .. } = &mut item.kind {
                    for choice in options {
                        any(&format!("{}={}", item.id, choice.value), &mut choice.label);
                    }
                }
            }
        }
    }
    for item in page.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        if let Some(reason) = item.disabled_reason.as_mut()
            && let Some(local) = mine("page.working", reason)
        {
            *reason = local;
        }
    }
    for (key, support) in &mut page.standard {
        for choice in &mut support.choices {
            let Some(label) = choice.label.as_mut() else {
                continue;
            };
            if let Some(local) = mine(&format!("{key}={}", choice.value), label) {
                *label = local;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_english_and_arabic_and_is_unique() {
        for (i, (key, en, ar)) in CATALOGUE.iter().enumerate() {
            assert!(!en.is_empty() && !ar.is_empty(), "{key}");
            assert!(
                CATALOGUE[..i].iter().all(|(k, ..)| k != key),
                "duplicate {key}"
            );
        }
    }

    #[test]
    fn settings_keys_are_unique_and_have_english() {
        for (i, (key, en, _)) in SETTINGS.iter().enumerate() {
            assert!(!en.is_empty(), "{key}");
            assert!(
                SETTINGS[..i]
                    .iter()
                    .chain(CATALOGUE)
                    .all(|(k, ..)| k != key),
                "duplicate {key}"
            );
        }
    }

    #[test]
    fn a_settings_page_reads_in_arabic_and_an_extension_page_keeps_its_words() {
        let page = || -> Description {
            serde_json::from_value(serde_json::json!({"sections": [{
                "id": "display-display", "surface": "panel", "title": "Display",
                "items": [
                    {"id": "display.windowed", "kind": "choice", "label": "Window", "scope": "device",
                     "options": [{"value": "false", "label": "Fullscreen"}, {"value": "true", "label": "Mine"}]},
                    {"id": "compatibility.default_runtime", "kind": "choice", "label": "Proton version",
                     "scope": "machine", "options": []},
                    {"id": "app.language", "kind": "switch", "label": "Language", "scope": "device"}]}]}))
            .unwrap()
        };
        let mut settings = page();
        localize(&mut settings, Locale::Arabic);
        let s = &settings.sections[0];
        assert_eq!(s.title.as_deref(), Some("العرض"));
        assert_eq!(s.items[0].label, "النافذة");
        let Kind::Choice { options, .. } = &s.items[0].kind else {
            panic!()
        };
        assert_eq!(
            (options[0].label.as_str(), options[1].label.as_str()),
            ("ملء الشاشة", "Mine")
        );
        assert_eq!(
            s.items[1].label,
            text(Locale::Arabic, "compatibility.default_runtime").unwrap()
        );
        assert_eq!(s.items[2].label, "اللغة", "Android's own label");

        let mut extension = page();
        extension.source = Some(crate::SourceRef {
            kind: crate::SourceKind::Extension,
            id: "x".into(),
            name: "X".into(),
            roles: vec![],
        });
        let before = extension.clone();
        localize(&mut extension, Locale::Arabic);
        assert_eq!(extension, before);
    }

    #[test]
    fn android_labels_and_fact_lines_read_in_arabic() {
        let mut page: Description = serde_json::from_value(serde_json::json!({"sections": [{
            "id": "streaming-video", "surface": "panel", "title": "Video",
            "items": [
                {"id": "streaming.video_codec", "kind": "choice", "label": "Video codec",
                 "scope": "device", "options": [{"value": "auto", "label": "Auto (HEVC)"}],
                 "facts": [{"label": "This TV", "value": "No HDR"}]},
                {"id": "display.fps", "kind": "choice", "label": "Frame rate", "scope": "device",
                 "options": [{"value": "-1", "label": "Display refresh"}],
                 "facts": [{"label": "This phone", "value": "Up to 120"},
                           {"label": "Sound held", "value": "15 to 50 ms"}]}]}]}))
        .unwrap();
        localize(&mut page, Locale::Arabic);
        let items = &page.sections[0].items;
        let label = |i: usize| match &items[i].kind {
            Kind::Choice { options, .. } => options[0].label.clone(),
            _ => panic!(),
        };
        assert_eq!(label(0), "تلقائي (HEVC)");
        assert_eq!(label(1), "تحديث الشاشة");
        let fact = |i: usize, f: usize| {
            let fact = &items[i].facts[f];
            (fact.label.as_str(), fact.value.as_str())
        };
        assert_eq!(fact(0, 0), ("هذا التلفزيون", "بلا HDR"));
        assert_eq!(fact(1, 0), ("هذا الهاتف", "حتى 120"));
        assert_eq!(
            fact(1, 1),
            ("الصوت المحتفَظ به", "15 to 50 ms"),
            "no Arabic yet"
        );
    }

    #[test]
    fn locale_tags_and_fallback() {
        assert_eq!(locale(None), Locale::English);
        assert_eq!(locale(Some("ar_EG.UTF-8")), Locale::Arabic);
        assert_eq!(locale(Some("AR")), Locale::Arabic);
        assert_eq!(locale(Some("fr")), Locale::English);
        assert_eq!(text(Locale::Arabic, "missing.key"), None);
        assert_eq!(text(Locale::English, "page.working"), Some("Working"));
    }
}
