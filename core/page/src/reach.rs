//! Reach: where an item or a choice may be used (design 2). Pure.

use crate::{Description, Entry, Item, Kind, Pick, Reach, TextFormat, Translation};
use serde_json::Value;

/// The loosest reach the host allows for this item, whatever the source declares.
pub fn ceiling(item: &Item) -> Reach {
    match &item.kind {
        Kind::Path { .. } | Kind::Secret { .. } | Kind::List { .. } => Reach::Host,
        Kind::Rows {
            folder: Some(_), ..
        } => Reach::Host,
        Kind::Text {
            format: Some(TextFormat::Command | TextFormat::Unknown),
            ..
        } => Reach::Host,
        _ => Reach::Anywhere,
    }
}

/// The declared reach, never looser than the ceiling. A button that is not `remote` is
/// `host` (the protocol 2 flag maps onto reach).
pub fn effective(item: &Item) -> Reach {
    let button = match item.kind {
        Kind::Button { .. } if !item.remote => Reach::Host,
        _ => Reach::Anywhere,
    };
    item.reach
        .unwrap_or(Reach::Anywhere)
        .max(ceiling(item))
        .max(button)
}

/// Sets every item's reach to `effective` and every choice's to at least its item's. A
/// button that is not `anywhere` is not `remote`: nothing reads a remote switch before stage 2.
pub fn settle(d: &mut Description) {
    for item in d.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        let reach = effective(item);
        item.reach = Some(reach);
        if reach != Reach::Anywhere {
            item.remote = false;
        }
        if let Kind::Choice { options, .. } | Kind::Multi { options, .. } = &mut item.kind {
            for choice in options {
                choice.reach = Some(choice.reach.unwrap_or(reach).max(reach));
            }
        }
    }
}

/// A paired device looking at a page; `host` names the machine for "Do this on <host>".
pub struct RemoteViewer<'a> {
    pub host: &'a str,
}

/// Whether the viewer may use something of this reach. `None` is the local owner. Stage 1:
/// a remote viewer may use only `anywhere` (the remote switches come in stage 2).
pub fn allows(reach: Reach, viewer: Option<&RemoteViewer>) -> bool {
    viewer.is_none() || reach == Reach::Anywhere
}

/// Locks what a remote viewer may not use, on a settled page. A locked item is rebuilt from
/// an allowlist: id, label, label translations, reach, advanced and the kind tag with its
/// data emptied.
pub fn for_remote(d: &mut Description, viewer: &RemoteViewer) {
    for item in d.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        let reach = effective(item);
        if !allows(reach, Some(viewer)) {
            *item = locked(item, reach, viewer.host);
            continue;
        }
        if let Kind::Choice { options, .. } | Kind::Multi { options, .. } = &mut item.kind {
            for choice in options {
                choice.locked = !allows(choice.reach.unwrap_or(reach).max(reach), Some(viewer));
            }
        }
    }
}

fn locked(item: &Item, reach: Reach, host: &str) -> Item {
    let translations = item
        .translations
        .iter()
        .filter_map(|(tag, t)| {
            t.label.clone().map(|label| {
                let label = Some(label);
                (
                    tag.clone(),
                    Translation {
                        label,
                        ..Translation::default()
                    },
                )
            })
        })
        .collect();
    Item {
        id: item.id.clone(),
        label: item.label.clone(),
        help: None,
        icon: None,
        visible_if: None,
        disabled_reason: None,
        translations,
        scope: None,
        restart: None,
        default: Value::Null,
        value: Value::Null,
        from: None,
        remote: false,
        job_id: None,
        reach: Some(reach),
        locked: Some(host.to_string()),
        no_reset: false,
        advanced: item.advanced,
        facts: Vec::new(),
        kind: empty(&item.kind),
    }
}

/// The same kind tag with no data.
fn empty(kind: &Kind) -> Kind {
    match kind {
        Kind::Switch => Kind::Switch,
        Kind::Choice { .. } => Kind::Choice {
            options: Vec::new(),
            presentation: None,
        },
        Kind::Multi { .. } => Kind::Multi {
            options: Vec::new(),
            min_items: None,
            max_items: None,
        },
        Kind::Slider { .. } => Kind::Slider {
            min: 0,
            max: 0,
            step: None,
            unit: None,
            stops: Vec::new(),
        },
        Kind::Number { .. } => Kind::Number {
            min: None,
            max: None,
            step: None,
            unit: None,
            stops: Vec::new(),
        },
        Kind::Text { .. } => Kind::Text {
            max_len: None,
            format: None,
            nullable: false,
            null_label: None,
        },
        Kind::Secret { .. } => Kind::Secret { max_len: None },
        Kind::Path { .. } => Kind::Path {
            pick: Pick::default(),
            nullable: false,
            null_label: None,
        },
        Kind::List { .. } => Kind::List {
            entry: Entry::default(),
            max_items: None,
            max_len: None,
            pick: None,
        },
        Kind::Colour { .. } => Kind::Colour {
            nullable: false,
            null_label: None,
            palette: Vec::new(),
        },
        Kind::Range { .. } => Kind::Range {
            min: None,
            max: None,
            unit: None,
            stops: Vec::new(),
        },
        Kind::Info { .. } => Kind::Info {
            text: String::new(),
            copy: false,
        },
        Kind::Button { .. } => Kind::Button {
            confirm: None,
            danger: false,
            job: false,
            launch: false,
        },
        Kind::ToggleList { .. } => Kind::ToggleList {
            entries: Vec::new(),
            orderable: false,
        },
        Kind::Rows { .. } => Kind::Rows {
            rows: Vec::new(),
            folder: None,
        },
        Kind::Cards { .. } => Kind::Cards { cards: Vec::new() },
        Kind::Progress { .. } => Kind::Progress { job: String::new() },
        Kind::Unknown => Kind::Unknown,
    }
}
