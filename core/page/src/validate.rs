//! Id and text checks, and lookups over a description.

use crate::standard;
use crate::value::{LIST_ITEMS, TEXT_LEN, colour, holds};
use crate::{
    Card, Choice, Description, Entry, Item, Kind, Presentation, Scope, Section, Stop, Surface,
    Translation,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// `^[a-z0-9][a-z0-9._-]{0,63}$`.
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=64).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
}

/// 1 to 128 of `[A-Za-z0-9._-]`.
pub fn valid_entry_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Not blank, at most `max` characters, no control characters.
pub fn short_line(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
}

/// Whether the kind carries a value (1.2.1).
pub fn is_value(kind: &Kind) -> bool {
    !matches!(
        kind,
        Kind::Info { .. }
            | Kind::Rows { .. }
            | Kind::Cards { .. }
            | Kind::Button { .. }
            | Kind::Progress { .. }
            | Kind::Unknown
    )
}

fn items(d: &Description) -> impl Iterator<Item = (&Section, &Item)> {
    d.sections
        .iter()
        .flat_map(|s| s.items.iter().map(move |i| (s, i)))
}

/// The item `id` and its section.
pub fn find<'a>(d: &'a Description, id: &str) -> Option<(&'a Section, &'a Item)> {
    items(d).find(|(_, i)| i.id == id)
}

/// Every value item of the description, in order.
pub fn value_items(d: &Description) -> impl Iterator<Item = &Item> {
    items(d).map(|(_, i)| i).filter(|i| is_value(&i.kind))
}

/// Which page a description is for; it sets the allowed surfaces and scopes (1.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    Game,
    Extension,
    /// MyGS's own Settings pages: like `Extension`, without launch buttons.
    Settings,
}

/// Check a source-form description. Clears host-only fields, drops bad items and sections
/// (each drop is one warning line, no ids beyond the item's), refuses the whole on the rules
/// of 1.3. Does not touch icons or paths (the host does, section 3.6).
pub fn sanitize(mut d: Description, page: PageKind) -> anyhow::Result<(Description, Vec<String>)> {
    anyhow::ensure!(d.sections.len() <= 32, "more than 32 sections");
    let total: usize = d.sections.iter().map(|s| s.items.len()).sum();
    anyhow::ensure!(total <= 512, "more than 512 items");
    let heroes = d.sections.iter().filter(|s| s.surface == Surface::Hero);
    anyhow::ensure!(heroes.count() <= 1, "more than one hero section");
    let (support, mut warnings) = standard::sanitize(std::mem::take(&mut d.standard));
    d.standard = support;
    let mut note = |what: &str, id: &str, why: &str| {
        warnings.push(format!("dropped {what} {}: {why}", quoted(id)));
    };
    // Count each section as received, even when reserved ids are dropped below.
    let item_counts: Vec<_> = d.sections.iter().map(|s| s.items.len()).collect();
    for s in &mut d.sections {
        s.items.retain(|i| {
            if standard::KEYS.contains(&i.id.as_str()) {
                note("item", &i.id, "reserved id");
                return false;
            }
            true
        });
    }
    let mut seen = BTreeSet::new();
    for s in &d.sections {
        for id in std::iter::once(&s.id).chain(s.items.iter().map(|i| &i.id)) {
            anyhow::ensure!(seen.insert(id), "duplicate id {}", quoted(id));
        }
    }

    d.revision.clear();
    d.source = None;
    d.game = None;
    d.launcher_game = None;
    for s in &mut d.sections {
        s.revision.clear();
        if matches!(s.surface, Surface::Hero | Surface::Menu) {
            s.title = None;
        }
        for i in &mut s.items {
            i.value = Value::Null;
            i.from = None;
            i.job_id = None;
            i.locked = None;
            i.no_reset = false;
            i.facts.clear();
            if let Kind::Choice { options, .. } | Kind::Multi { options, .. } = &mut i.kind {
                options.iter_mut().for_each(|o| o.locked = false);
            }
            if !is_value(&i.kind) {
                i.scope = None;
                i.restart = None;
                i.default = Value::Null;
            }
            if !matches!(i.kind, Kind::Button { .. }) {
                i.icon = None;
            }
        }
    }

    let mut item_counts = item_counts.into_iter();
    d.sections.retain(|s| {
        check_section(s, page, item_counts.next().expect("one count per section"))
            .map_err(|why| note("section", &s.id, &why))
            .is_ok()
    });
    for s in &mut d.sections {
        let surface = s.surface;
        s.items.retain(|i| {
            check_item(i, surface, page)
                .map_err(|why| note("item", &i.id, &why))
                .is_ok()
        });
    }
    if page == PageKind::Extension {
        // One launch button per extension page: it is the extension's launcher session.
        let mut launch = false;
        for s in &mut d.sections {
            s.items.retain(|i| {
                if !matches!(i.kind, Kind::Button { launch: true, .. }) {
                    return true;
                }
                if std::mem::replace(&mut launch, true) {
                    note("item", &i.id, "a second launch button");
                    return false;
                }
                true
            });
        }
    }
    // A chain of visible_if falls together: repeat until nothing more drops.
    loop {
        let values: HashMap<&str, &Item> = value_items(&d).map(|i| (i.id.as_str(), i)).collect();
        let bad: Vec<String> = items(&d)
            .map(|(_, i)| i)
            .filter(|i| {
                i.visible_if.as_ref().is_some_and(|v| {
                    v.key == i.id
                        || !values
                            .get(v.key.as_str())
                            .is_some_and(|t| holds(t, &v.equals))
                })
            })
            .map(|i| i.id.clone())
            .collect();
        if bad.is_empty() {
            break;
        }
        for s in &mut d.sections {
            s.items.retain(|i| !bad.contains(&i.id));
        }
        for id in &bad {
            note("item", id, "bad visible_if");
        }
    }
    let job_buttons: BTreeSet<String> = items(&d)
        .map(|(_, i)| i)
        .filter(|i| matches!(i.kind, Kind::Button { job: true, .. }))
        .map(|i| i.id.clone())
        .collect();
    for s in &mut d.sections {
        s.items.retain(|i| {
            if let Kind::Progress { job } = &i.kind
                && !job_buttons.contains(job)
            {
                note("item", &i.id, "job does not name a job button");
                return false;
            }
            true
        });
    }
    d.sections.retain(|s| {
        !s.items.is_empty() || {
            note("section", &s.id, "no items left");
            false
        }
    });
    crate::reach::settle(&mut d);
    Ok((d, warnings))
}

/// A source-supplied id as it goes into a warning: Debug-quoted, at most 64 characters.
pub(crate) fn quoted(id: &str) -> String {
    format!("{:?}", id.chars().take(64).collect::<String>())
}

pub(crate) fn need(ok: bool, why: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| why.to_string())
}

/// At most `max` characters, no control characters; may be empty.
pub(crate) fn one_line(text: &str, max: usize) -> bool {
    text.chars().count() <= max && !text.chars().any(char::is_control)
}

pub(crate) fn unique<T: Ord>(it: impl IntoIterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    it.into_iter().all(|x| seen.insert(x))
}

fn own_id(id: &str) -> Result<(), String> {
    need(valid_id(id), "bad id")?;
    need(!id.starts_with("mygs."), "reserved id")
}

/// `^[a-z]{2,3}(-[A-Za-z0-9]{1,8}){0,3}$`.
fn valid_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let lang = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    (2..=3).contains(&lang.len())
        && lang.bytes().all(|b| b.is_ascii_lowercase())
        && rest.len() <= 3
        && rest
            .iter()
            .all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `max` is the most characters of a title, a label and a help line.
pub(crate) fn translations(
    t: &BTreeMap<String, Translation>,
    max: [usize; 3],
) -> Result<(), String> {
    let [title, label, help] = max;
    need(t.len() <= 32, "more than 32 translations")?;
    need(
        t.iter().all(|(tag, tr)| {
            valid_tag(tag)
                && tr.title.as_deref().is_none_or(|s| short_line(s, title))
                && tr.label.as_deref().is_none_or(|s| short_line(s, label))
                && tr.help.as_deref().is_none_or(|s| one_line(s, help))
        }),
        "bad translation",
    )
}

fn check_section(s: &Section, page: PageKind, received_items: usize) -> Result<(), String> {
    own_id(&s.id)?;
    need(received_items <= 128, "more than 128 items")?;
    if matches!(
        s.surface,
        Surface::Panel | Surface::Banner | Surface::Overlay
    ) {
        need(
            s.title.as_deref().is_some_and(|t| short_line(t, 40)),
            "bad title",
        )?;
    }
    match page {
        PageKind::Game if s.surface == Surface::Panel => {
            need(s.tab.is_some(), "panel without tab")?
        }
        PageKind::Game => need(s.tab.is_none(), "tab off a panel")?,
        PageKind::Extension | PageKind::Settings => {
            need(
                s.surface == Surface::Panel,
                "extension pages have panels only",
            )?;
            need(s.tab.is_none(), "tab on an extension page")?;
        }
    }
    translations(&s.translations, [40, 80, 200])?;
    let known = || s.items.iter().filter(|i| i.kind != Kind::Unknown);
    let allowed = |k: &Kind| match s.surface {
        Surface::Panel => true,
        Surface::Hero | Surface::Menu => matches!(k, Kind::Button { .. }),
        Surface::Banner => matches!(
            k,
            Kind::Cards { .. } | Kind::Rows { .. } | Kind::Progress { .. }
        ),
        Surface::Overlay => is_value(k) || matches!(k, Kind::Button { .. } | Kind::Info { .. }),
    };
    need(
        known().all(|i| allowed(&i.kind)),
        "a kind not allowed on this surface",
    )?;
    // An unknown item does not count here; step 4 drops it, and an emptied hero goes after.
    need(
        s.surface != Surface::Hero || (!s.items.is_empty() && known().count() <= 1),
        "a hero holds exactly one item",
    )
}

fn check_item(i: &Item, surface: Surface, page: PageKind) -> Result<(), String> {
    need(i.kind != Kind::Unknown, "unknown kind")?;
    own_id(&i.id)?;
    need(short_line(&i.label, 80), "bad label")?;
    need(
        i.help.as_deref().is_none_or(|h| one_line(h, 200)),
        "bad help",
    )?;
    need(
        i.disabled_reason
            .as_deref()
            .is_none_or(|r| short_line(r, 80)),
        "bad disabled_reason",
    )?;
    translations(&i.translations, [40, 80, 200])?;
    if is_value(&i.kind) {
        let scope = i.scope.ok_or("no scope")?;
        need(
            page == PageKind::Game || matches!(scope, Scope::Device | Scope::Machine),
            "scope not allowed on an extension page",
        )?;
    }
    if let Kind::Button { launch: true, .. } = i.kind {
        need(
            surface == Surface::Menu || (page == PageKind::Extension && surface == Surface::Panel),
            "launch button outside a menu or an extension panel",
        )?;
    }
    check_kind(i)
}

fn options(options: &[Choice]) -> Result<(), String> {
    need(
        (1..=256).contains(&options.len())
            && unique(options.iter().map(|o| &o.value))
            && options
                .iter()
                .all(|o| one_line(&o.value, 255) && short_line(&o.label, 80)),
        "bad options",
    )
}

fn numeric(
    min: Option<i64>,
    max: Option<i64>,
    step: Option<i64>,
    unit: &Option<String>,
    stops: &[Stop],
) -> Result<(), String> {
    need(min.zip(max).is_none_or(|(a, b)| a <= b), "min above max")?;
    need(step.is_none_or(|s| s >= 1), "step below 1")?;
    need(unit.as_deref().is_none_or(|u| short_line(u, 8)), "bad unit")?;
    need(
        stops.len() <= 32
            && unique(stops.iter().map(|s| s.value))
            && stops.iter().all(|s| {
                min.is_none_or(|m| s.value >= m)
                    && max.is_none_or(|m| s.value <= m)
                    && s.label.as_deref().is_none_or(|l| short_line(l, 32))
            }),
        "bad stops",
    )
}

fn null_label(nullable: bool, label: &Option<String>) -> Result<(), String> {
    need(
        label
            .as_deref()
            .is_none_or(|l| nullable && short_line(l, 40)),
        "bad null_label",
    )
}

fn max_len(n: Option<u32>) -> Result<(), String> {
    need(n.is_none_or(|n| (1..=TEXT_LEN).contains(&n)), "bad max_len")
}

fn card(c: &Card) -> bool {
    valid_entry_id(&c.id)
        && short_line(&c.label, 80)
        && c.description.as_deref().is_none_or(|d| one_line(d, 300))
        && c.percent.is_none_or(|p| (0.0..=100.0).contains(&p))
        && c.tier.as_deref().is_none_or(|t| {
            (1..=16).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_lowercase())
        })
        && c.unlocked_at.as_deref().is_none_or(|t| {
            t.len() == 20
                && t.bytes().zip(b"0000-00-00T00:00:00Z").all(|(c, p)| {
                    if *p == b'0' {
                        c.is_ascii_digit()
                    } else {
                        c == *p
                    }
                })
        })
}

/// The rules of the item's own kind (sheet 1.3), then its default.
fn check_kind(item: &Item) -> Result<(), String> {
    match &item.kind {
        Kind::Choice {
            options: o,
            presentation,
        } => {
            options(o)?;
            need(
                *presentation != Some(Presentation::Segmented) || (2..=4).contains(&o.len()),
                "segmented needs 2 to 4 options",
            )?;
        }
        Kind::Multi {
            options: o,
            min_items,
            max_items,
        } => {
            options(o)?;
            let max = max_items.map_or(o.len(), |n| n as usize);
            need(
                min_items.unwrap_or(0) as usize <= max && max >= 1 && max <= o.len(),
                "bad min_items or max_items",
            )?;
        }
        Kind::Slider {
            min,
            max,
            step,
            unit,
            stops,
        } => numeric(Some(*min), Some(*max), *step, unit, stops)?,
        Kind::Number {
            min,
            max,
            step,
            unit,
            stops,
        } => numeric(*min, *max, *step, unit, stops)?,
        Kind::Range {
            min,
            max,
            unit,
            stops,
        } => numeric(*min, *max, None, unit, stops)?,
        Kind::Text {
            max_len: n,
            nullable,
            null_label: l,
            ..
        } => {
            max_len(*n)?;
            null_label(*nullable, l)?;
        }
        Kind::Secret { max_len: n } => max_len(*n)?,
        Kind::Path {
            nullable,
            null_label: l,
            ..
        } => null_label(*nullable, l)?,
        Kind::List {
            entry,
            max_items,
            max_len: n,
            pick,
        } => {
            need(
                max_items.is_none_or(|m| (1..=LIST_ITEMS).contains(&m)),
                "bad max_items",
            )?;
            max_len(*n)?;
            need(
                pick.is_none() || *entry == Entry::Path,
                "pick without entry path",
            )?;
        }
        Kind::Colour {
            nullable,
            null_label: l,
            palette,
        } => {
            null_label(*nullable, l)?;
            need(
                palette.len() <= 32
                    && unique(palette.iter().map(|c| &c.value))
                    && palette.iter().all(|c| {
                        colour(&c.value).as_deref() == Some(c.value.as_str())
                            && short_line(&c.label, 32)
                    }),
                "bad palette",
            )?;
        }
        Kind::Info { text, .. } => need(short_line(text, 200), "bad text")?,
        Kind::Button { confirm, .. } => need(
            confirm.as_deref().is_none_or(|c| short_line(c, 120)),
            "bad confirm",
        )?,
        Kind::ToggleList { entries, .. } => need(
            entries.len() <= 512
                && unique(entries.iter().map(|e| &e.id))
                && entries.iter().all(|e| {
                    valid_entry_id(&e.id)
                        && short_line(&e.label, 80)
                        && e.description.as_deref().is_none_or(|d| one_line(d, 300))
                }),
            "bad entries",
        )?,
        Kind::Rows { rows, folder } => {
            need(
                rows.len() <= 256
                    && unique(rows.iter().filter_map(|r| r.id.as_ref()))
                    && rows.iter().all(|r| {
                        r.id.as_deref().is_none_or(valid_entry_id)
                            && short_line(&r.label, 80)
                            && one_line(&r.value, 200)
                    }),
                "bad rows",
            )?;
            need(
                folder.as_ref().is_none_or(|f| f.is_absolute()),
                "folder not absolute",
            )?;
        }
        Kind::Cards { cards } => need(
            cards.len() <= 1024 && unique(cards.iter().map(|c| &c.id)) && cards.iter().all(card),
            "bad cards",
        )?,
        Kind::Progress { job } => need(short_line(job, 64), "bad job")?,
        Kind::Switch | Kind::Unknown => {}
    }
    need(
        item.default.is_null() || holds(item, &item.default),
        "bad default",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    fn example() -> Description {
        serde_json::from_str(include_str!("../tests/fixtures/served-example.json")).unwrap()
    }

    #[test]
    fn ids_and_lines() {
        for ok in ["vsync", "gpu.scale", "0-7", "a_b-c.d", &"a".repeat(64)] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in ["", "Vsync", ".a", "-a", "a b", "a/b", &"a".repeat(65)] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(
            valid_entry_id("EP9000-PPSA01234_00-ADDON0000000001")
                && valid_entry_id(&"A".repeat(128))
        );
        assert!(!valid_entry_id("") && !valid_entry_id("a b") && !valid_entry_id(&"A".repeat(129)));
        assert!(short_line(&"é".repeat(80), 80) && !short_line(&"é".repeat(81), 80));
        assert!(!short_line("  ", 80) && !short_line("a\nb", 80) && !short_line("a\tb", 80));
    }

    #[test]
    fn lookups() {
        let d = example();
        assert_eq!(
            find(&d, "gpu.scale").map(|(s, _)| s.id.as_str()),
            Some("kytyps5.graphics")
        );
        assert!(
            find(&d, "kytyps5.graphics").is_none(),
            "find looks up items, not sections"
        );
        let values: Vec<_> = value_items(&d).map(|i| i.id.as_str()).collect();
        assert_eq!(
            values,
            [
                "vsync",
                "gpu.precision",
                "gpu.scale",
                "gpu.async",
                "cheats",
                "speed"
            ]
        );
        assert!(
            is_value(&find(&d, "cheats").unwrap().1.kind)
                && !is_value(&find(&d, "cheats.fetch").unwrap().1.kind)
        );
    }

    use serde_json::{Value, json};

    fn game() -> Value {
        json!({"sections": [
            {"id": "g", "surface": "panel", "tab": "source", "title": "Graphics", "items": [
                {"id": "vsync", "kind": "switch", "label": "VSync", "scope": "game_on_device", "default": true},
                {"id": "speed", "kind": "slider", "label": "Speed", "min": 1, "max": 4, "scope": "device", "default": 1},
                {"id": "async", "kind": "switch", "label": "Async", "scope": "device", "visible_if": {"key": "vsync", "equals": false}}]},
            {"id": "h", "surface": "hero", "items": [{"id": "build", "kind": "button", "label": "Build"}]},
            {"id": "m", "surface": "menu", "items": [{"id": "launch.x", "kind": "button", "label": "Launch X", "launch": true}]},
            {"id": "b", "surface": "banner", "title": "Trophies", "items": [
                {"id": "t", "kind": "cards", "label": "Trophies", "cards": [{"id": "0-1", "label": "First", "tier": "gold"}]}]},
            {"id": "o", "surface": "overlay", "title": "Live", "items": [
                {"id": "fps", "kind": "number", "label": "FPS", "min": 30, "max": 120, "scope": "game_on_device", "restart": "live"}]}
        ]})
    }

    fn run(v: Value, kind: PageKind) -> anyhow::Result<(Vec<String>, Vec<String>)> {
        let (d, warnings) = sanitize(serde_json::from_value(v).unwrap(), kind)?;
        let ids = d
            .sections
            .iter()
            .flat_map(|s| std::iter::once(s.id.clone()).chain(s.items.iter().map(|i| i.id.clone())))
            .collect();
        Ok((ids, warnings))
    }

    fn patched(f: impl Fn(&mut Value)) -> Value {
        let mut v = game();
        f(&mut v);
        v
    }
    const ALL: [&str; 12] = [
        "g", "vsync", "speed", "async", "h", "build", "m", "launch.x", "b", "t", "o", "fps",
    ];
    fn without(gone: &[&str]) -> Vec<String> {
        ALL.iter()
            .filter(|i| !gone.contains(i))
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn a_valid_game_page_passes_unchanged() {
        assert_eq!(run(game(), PageKind::Game).unwrap(), (without(&[]), vec![]));
    }

    #[test]
    fn bad_items_are_dropped_alone() {
        let cases: Vec<(Value, Vec<&str>)> = vec![
            (
                patched(|v| {
                    v["sections"][0]["items"][0]["label"] = json!("");
                }),
                vec!["vsync", "async"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][1]["min"] = json!(5);
                }),
                vec!["speed"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][0]["default"] = json!("yes");
                }),
                vec!["vsync", "async"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][1]
                        .as_object_mut()
                        .unwrap()
                        .remove("scope");
                }),
                vec!["speed"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][1]["id"] = json!("Bad Id");
                }),
                vec!["speed"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][2]["visible_if"]["key"] = json!("missing");
                }),
                vec!["async"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][2]["visible_if"]["equals"] = json!(3);
                }),
                vec!["async"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][1]["help"] = json!("two\nlines");
                }),
                vec!["speed"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"][1]["translations"] =
                        json!({"EN": {"label": "Speed"}});
                }),
                vec!["speed"],
            ),
            (
                patched(|v| {
                    v["sections"][3]["items"][0]["cards"][0]["tier"] = json!("Gold");
                }),
                vec!["b", "t"],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id": "beam", "kind": "hologram", "label": "B"}));
                }),
                vec![],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id": "l2", "kind": "button", "label": "L", "launch": true}));
                }),
                vec![],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"].as_array_mut().unwrap().push(
                        json!({"id": "seg", "kind": "choice", "label": "S", "scope": "device",
                "presentation": "segmented", "options": [{"value": "a", "label": "A"}]}),
                    );
                }),
                vec![],
            ),
            (
                patched(|v| {
                    v["sections"][0]["items"].as_array_mut().unwrap().push(
                        json!({"id": "tl", "kind": "toggle_list", "label": "T", "scope": "game",
                "entries": [{"id": "x", "label": "X"}, {"id": "x", "label": "Y"}]}),
                    );
                }),
                vec![],
            ),
        ];
        for (v, gone) in cases {
            let (ids, warnings) = run(v.clone(), PageKind::Game).unwrap();
            assert_eq!(ids, without(&gone), "{v}");
            assert!(
                !warnings.is_empty() && warnings.iter().all(|w| w.starts_with("dropped ")),
                "{warnings:?}"
            );
        }
    }

    #[test]
    fn bad_sections_are_dropped_with_their_items() {
        let cases: Vec<(Value, Vec<&str>)> = vec![
            (
                patched(|v| {
                    v["sections"][0].as_object_mut().unwrap().remove("tab");
                }),
                vec!["g", "vsync", "speed", "async"],
            ),
            (
                patched(|v| {
                    v["sections"][3].as_object_mut().unwrap().remove("title");
                }),
                vec!["b", "t"],
            ),
            (
                patched(|v| {
                    v["sections"][2]["items"].as_array_mut().unwrap().push(
                        json!({"id": "sw", "kind": "switch", "label": "S", "scope": "device"}),
                    );
                }),
                vec!["m", "launch.x"],
            ),
            (
                patched(|v| {
                    v["sections"][1]["items"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id": "b2", "kind": "button", "label": "B2"}));
                }),
                vec!["h", "build"],
            ),
            (
                patched(|v| {
                    v["sections"][4]["id"] = json!("mygs.live");
                }),
                vec!["o", "fps"],
            ),
            (
                patched(|v| {
                    v["sections"][4]["items"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id": "c", "kind": "cards", "label": "C", "cards": []}));
                }),
                vec!["o", "fps"],
            ),
        ];
        for (v, gone) in cases {
            let (ids, warnings) = run(v.clone(), PageKind::Game).unwrap();
            assert_eq!(ids, without(&gone), "{v}");
            assert_eq!(warnings.len(), 1, "{warnings:?}");
        }
    }

    #[test]
    fn some_faults_refuse_the_whole_description() {
        let many = |n: usize, per: usize| {
            json!({"sections": (0..n).map(|s| json!({"id": format!("s{s}"), "surface": "panel", "tab": "source", "title": "S",
            "items": (0..per).map(|i| json!({"id": format!("i{s}-{i}"), "kind": "info", "label": "I", "text": "t"})).collect::<Vec<_>>()})).collect::<Vec<_>>()})
        };
        for v in [
            patched(|v| {
                v["sections"][4]["items"][0]["id"] = json!("speed");
            }),
            patched(|v| {
                v["sections"][0]["items"][0]["id"] = json!("o");
            }),
            patched(|v| {
                v["sections"].as_array_mut().unwrap().push(json!({"id": "h2", "surface": "hero", "items": [{"id": "b9", "kind": "button", "label": "B"}]}));
            }),
            many(33, 1),
            many(5, 103),
        ] {
            assert!(run(v.clone(), PageKind::Game).is_err(), "accepted {v}");
        }
        assert!(
            run(many(32, 1), PageKind::Game).is_ok() && run(many(4, 128), PageKind::Game).is_ok()
        );
    }

    #[test]
    fn an_extension_page_has_only_untabbed_panels_and_device_or_machine_rows() {
        let v = json!({"sections": [
            {"id": "e", "surface": "panel", "title": "Emulator", "items": [
                {"id": "folders", "kind": "list", "entry": "path", "label": "Folders", "scope": "machine"},
                {"id": "speed", "kind": "number", "label": "Speed", "scope": "device"},
                {"id": "per", "kind": "switch", "label": "Per game", "scope": "game"}]},
            {"id": "t", "surface": "panel", "tab": "display", "title": "Tabbed", "items": [{"id": "x", "kind": "info", "label": "X", "text": "x"}]},
            {"id": "h", "surface": "hero", "items": [{"id": "b", "kind": "button", "label": "B"}]}]});
        let (ids, warnings) = run(v, PageKind::Extension).unwrap();
        assert_eq!(ids, ["e", "folders", "speed"]);
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn an_extension_panel_may_carry_a_launch_button() {
        let page = |launch: Value| json!({"sections": [{"id": "e", "surface": "panel", "title": "Store", "items": launch}]});
        let open = json!({"id": "open", "kind": "button", "label": "Open", "launch": true, "remote": true});
        let (ids, warnings) = run(page(json!([open])), PageKind::Extension).unwrap();
        assert_eq!(ids, ["e", "open"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        let second = json!({"id": "two", "kind": "button", "label": "Two", "launch": true});
        let (ids, warnings) = run(page(json!([open, second])), PageKind::Extension).unwrap();
        assert_eq!(ids, ["e", "open"], "one launch button per extension page");
        assert_eq!(warnings.len(), 1);
        let game = json!({"sections": [{"id": "p", "surface": "panel", "tab": "display", "title": "P",
            "items": [{"id": "open", "kind": "button", "label": "Open", "launch": true}]}]});
        let (ids, _) = run(game, PageKind::Game).unwrap();
        assert!(
            ids.is_empty(),
            "a game panel refuses a launch button: {ids:?}"
        );
    }

    #[test]
    fn empty_lists_and_free_option_values_are_kept() {
        let v = patched(|v| {
            let items = v["sections"][0]["items"].as_array_mut().unwrap();
            items.push(json!({"id": "mic", "kind": "choice", "label": "Mic", "scope": "device", "default": "",
                "options": [{"value": "", "label": "Default"}, {"value": "a".repeat(255), "label": "Long"}]}));
            items.push(json!({"id": "tl", "kind": "toggle_list", "label": "T", "scope": "game", "default": [], "entries": []}));
            items.push(json!({"id": "rw", "kind": "rows", "label": "R", "rows": []}));
        });
        let (ids, warnings) = run(v, PageKind::Game).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            ["mic", "tl", "rw"]
                .iter()
                .all(|i| ids.iter().any(|x| x == i))
        );
        let long = patched(|v| {
            v["sections"][0]["items"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id": "mic", "kind": "choice", "label": "Mic",
            "scope": "device", "options": [{"value": "a".repeat(256), "label": "Too long"}]}));
        });
        assert_eq!(run(long, PageKind::Game).unwrap().0, without(&[]));
        let ctl = patched(|v| {
            v["sections"][0]["items"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id": "mic", "kind": "choice", "label": "Mic",
            "scope": "device", "options": [{"value": "a\nb", "label": "Bad"}]}));
        });
        assert_eq!(run(ctl, PageKind::Game).unwrap().0, without(&[]));
    }

    #[test]
    fn standard_invalid_entries_are_dropped_without_losing_the_page() {
        let invalid = [
            ("unknown.key", json!({"level": "honoured"})),
            ("display.fps", json!({"level": "override"})),
            ("display.fps", json!({"level": "fixed"})),
            ("display.fps", json!({"level": "fixed", "values": [30, 60]})),
            (
                "display.fps",
                json!({"level": "honoured", "min": 120, "max": 60}),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "values": vec![60; 65]}),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "requires": {
                    "play": "local", "capture": "none", "a": "a", "b": "b", "c": "c"
                }}),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "requires": {"viewer": "local"}}),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "requires": {"capture": "direct"}}),
            ),
            (
                "display.fps",
                json!({"level": "honoured", "values": ["60"]}),
            ),
            (
                "display.resolution",
                json!({"level": "honoured", "values": ["current"]}),
            ),
            (
                "display.resolution",
                json!({"level": "honoured", "values": ["4294967296x1"]}),
            ),
            (
                "display.vrr",
                json!({"level": "honoured", "values": ["on"]}),
            ),
            (
                "perf.low_latency",
                json!({"level": "honoured", "values": ["auto"]}),
            ),
            ("perf.upscaler", json!({"level": "honoured", "method": ""})),
            (
                "perf.upscaler",
                json!({"level": "honoured", "method": "dlss\nfsr"}),
            ),
            (
                "perf.upscaler",
                json!({"level": "honoured", "method": "a".repeat(33)}),
            ),
            ("display.fps", json!({"level": "honoured", "method": "fsr"})),
        ];
        for (key, support) in invalid {
            let mut v = game();
            v["standard"] = json!({"display.hdr": {"level": "fixed", "values": [false]}});
            v["standard"][key] = support;
            let mut original: Description = serde_json::from_value(v).unwrap();
            let (d, warnings) = sanitize(original.clone(), PageKind::Game).unwrap();
            crate::reach::settle(&mut original);
            assert_eq!(d.sections, original.sections);
            assert_eq!(d.standard.len(), 1, "{key}");
            assert_eq!(d.standard["display.hdr"], original.standard["display.hdr"]);
            assert_eq!(warnings.len(), 1, "{key}: {warnings:?}");
            assert!(warnings[0].contains(key));
        }
    }

    #[test]
    fn standard_malformed_entry_is_dropped_without_losing_the_page() {
        let mut v = game();
        v["standard"] = json!({
            "display.fps": {"level": "maybe"},
            "display.vrr": {"level": "honoured", "values": true},
            "display.refresh_rate": {"level": "honoured", "min": "60"},
            "display.hdr": {"level": "fixed", "values": [false]},
            "perf.low_latency": {"level": "honoured", "requires": {"play": "remote"}}
        });
        let mut original: Description = serde_json::from_value(game()).unwrap();
        let decoded: Description = serde_json::from_value(v).unwrap();
        assert_eq!(decoded.sections, original.sections);
        crate::reach::settle(&mut original);
        assert_eq!(
            decoded
                .standard
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["display.hdr", "perf.low_latency"]
        );
        let (d, warnings) = sanitize(decoded, PageKind::Game).unwrap();
        assert_eq!(d.sections, original.sections);
        assert_eq!(
            d.standard.keys().map(String::as_str).collect::<Vec<_>>(),
            ["display.hdr"]
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("perf.low_latency"));

        for whole in [json!([]), json!("fps"), Value::Null] {
            let mut v = game();
            v["standard"] = whole;
            let decoded: Description = serde_json::from_value(v).unwrap();
            let plain: Description = serde_json::from_value(game()).unwrap();
            assert_eq!(decoded.sections, plain.sections);
            assert!(decoded.standard.is_empty());
        }
    }

    #[test]
    fn standard_ids_are_reserved_for_both_page_kinds() {
        for page in [PageKind::Game, PageKind::Extension] {
            let mut section = json!({"id": "graphics", "surface": "panel", "title": "Graphics",
            "items": [
                {"id": "vsync", "kind": "switch", "label": "VSync", "scope": "device"},
                {"id": "display.fps", "kind": "switch", "label": "FPS", "scope": "device"}
            ]});
            if page == PageKind::Game {
                section["tab"] = json!("source");
            }
            let (ids, warnings) = run(json!({"sections": [section.clone()]}), page).unwrap();
            assert_eq!(ids, ["graphics", "vsync"]);
            assert_eq!(warnings.len(), 1);

            let items = section["items"].as_array_mut().unwrap();
            items.push(items[1].clone());
            let (ids, warnings) = run(json!({"sections": [section.clone()]}), page).unwrap();
            assert_eq!(ids, ["graphics", "vsync"]);
            assert_eq!(warnings.len(), 2);

            let items = section["items"].as_array_mut().unwrap();
            items.extend((0..126).map(
                |n| json!({"id": format!("item-{n}"), "kind": "info", "label": "I", "text": "t"}),
            ));
            let (ids, warnings) = run(json!({"sections": [section]}), page).unwrap();
            assert!(ids.is_empty());
            assert!(warnings.iter().any(|w| w.contains("more than 128 items")));
        }
    }

    #[test]
    fn progress_binds_only_to_a_surviving_job_button() {
        let source = json!({"sections": [
            {"id": "actions", "surface": "panel", "tab": "source", "title": "Actions", "items": [
                {"id": "build", "kind": "button", "job": true, "label": "Build", "job_id": "forged"},
                {"id": "ordinary", "kind": "button", "label": "Ordinary", "job_id": "forged"},
                {"id": "invalid", "kind": "button", "job": true, "label": " "},
                {"id": "hidden", "kind": "button", "job": true, "label": "Hidden",
                    "visible_if": {"key": "absent", "equals": true}}
            ]},
            {"id": "tracker", "surface": "banner", "title": "Progress", "items": [
                {"id": "good-progress", "kind": "progress", "label": "Build", "job": "build", "job_id": "forged"},
                {"id": "ordinary-progress", "kind": "progress", "label": "Ordinary", "job": "ordinary"},
                {"id": "invalid-progress", "kind": "progress", "label": "Invalid", "job": "invalid"},
                {"id": "hidden-progress", "kind": "progress", "label": "Hidden", "job": "hidden"}
            ]},
            {"id": "empty-tracker", "surface": "banner", "title": "Progress", "items": [
                {"id": "absent-progress", "kind": "progress", "label": "Absent", "job": "absent"}
            ]}
        ]});
        let (page, warnings) =
            sanitize(serde_json::from_value(source).unwrap(), PageKind::Game).unwrap();
        for id in ["build", "ordinary", "good-progress"] {
            assert!(find(&page, id).unwrap().1.job_id.is_none(), "{id}");
        }
        assert_eq!(find(&page, "good-progress").unwrap().0.id, "tracker");
        for id in [
            "ordinary-progress",
            "invalid-progress",
            "hidden-progress",
            "absent-progress",
        ] {
            assert!(find(&page, id).is_none(), "kept {id}");
            assert!(
                warnings
                    .iter()
                    .any(|w| w.starts_with(&format!("dropped item {id:?}: ")))
            );
        }
        assert!(page.sections.iter().all(|s| s.id != "empty-tracker"));
        assert!(
            warnings
                .iter()
                .any(|w| w == "dropped section \"empty-tracker\": no items left")
        );
    }

    #[test]
    fn host_only_fields_and_misplaced_keys_are_cleared() {
        let v = patched(|v| {
            v["revision"] = json!("ffffffffffffffff");
            v["game"] = json!("x");
            v["sections"][0]["items"][0]["job_id"] = json!("0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f");
            v["standard"] = json!({"display.fps": {"level": "honoured", "values": [30, 60]}});
            v["sections"][0]["revision"] = json!("1");
            v["sections"][0]["items"][0]["value"] = json!(false);
            v["sections"][0]["items"][0]["from"] = json!("device");
            v["sections"][0]["items"][0]["icon"] = json!("a.svg");
            v["sections"][1]["title"] = json!("Ignored");
            v["sections"][1]["items"][0]["scope"] = json!("device");
            v["sections"][1]["items"][0]["default"] = json!(1);
        });
        let (d, warnings) = sanitize(serde_json::from_value(v).unwrap(), PageKind::Game).unwrap();
        assert!(warnings.is_empty());
        let mut expected = game();
        expected["standard"] = json!({"display.fps": {"level": "honoured", "values": [30, 60]}});
        let mut clean: Description = serde_json::from_value(expected).unwrap();
        crate::reach::settle(&mut clean);
        assert_eq!(d, clean);
    }
}
