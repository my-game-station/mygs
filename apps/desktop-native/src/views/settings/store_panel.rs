//! Store-declared panel controls on Compatibility > Advanced. Each edit
//! carries the revision of its own section. Only one action can run at once.
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::settings_pages::{Block, Kind as LineKind, Line};

pub(super) const PREFIX: &str = "settings:page:store:";
fn advanced(app: &App) -> bool {
    app.settings_page.category == Some("Compatibility")
        && app.settings_page.pages.versions.as_deref() == Some("advanced")
}
fn sections(app: &App) -> impl Iterator<Item = (&str, &Value)> {
    let stores = &app.accounts.stores;
    stores.entries.iter().flat_map(|store| {
        stores
            .pages
            .get(&store.id)
            .and_then(|p| p["sections"].as_array())
            .into_iter()
            .flatten()
            .filter(|s| s["surface"] == "panel")
            .map(|s| (store.id.as_str(), s))
    })
}
fn key(store: &str, s: &Value, i: &Value) -> String {
    format!(
        "store:{store}:{}:{}",
        s["id"].as_str().unwrap_or_default(),
        i["id"].as_str().unwrap_or_default()
    )
}
fn visible(page: &Value, item: &Value) -> bool {
    let Some(key) = item["visible_if"]["key"].as_str() else {
        return true;
    };
    page["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .find(|candidate| candidate["id"] == key)
        .is_some_and(|candidate| field_value(candidate) == item["visible_if"]["equals"])
}

fn field_value(item: &Value) -> Value {
    crate::state::settings_pages::editor::value(item)
}

fn items(section: &Value) -> impl Iterator<Item = &Value> {
    section["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["id"] != "language" && i["id"].is_string())
}
pub(super) fn find<'a>(app: &'a App, id: &str) -> Option<(&'a str, &'a Value, &'a Value)> {
    if !advanced(app) {
        return None;
    }
    let target = id.strip_prefix(pages::PAGE)?;
    sections(app).find_map(|(store, s)| {
        items(s)
            .find(|i| key(store, s, i) == target && visible(&app.accounts.stores.pages[store], i))
            .map(|i| (store, s, i))
    })
}
pub(super) fn blocks(app: &App, category: &str) -> Vec<Block> {
    let mut blocks = app.settings_page.pages.visible_blocks(category);
    if category == "Extensions" {
        if let Some(d) = &app.settings_page.pages.detail
            && let Some(version) = super::versions::installing(app, &d.id)
            && let Some(b) = blocks
                .first_mut()
                .filter(|b| b.lines.iter().any(|l| l.key == "ext:version"))
        {
            b.lines
                .retain(|l| !matches!(l.key.as_str(), "ext:update" | "ext:skip"));
            b.lines.insert(
                0,
                Line {
                    key: "ext:installing".into(),
                    label: tr("Installing").into(),
                    value: version,
                    kind: LineKind::Info,
                    help: String::new(),
                    enabled: false,
                },
            );
        } else if app.settings_page.pages.detail.is_none() {
            for l in blocks.iter_mut().flat_map(|b| &mut b.lines) {
                if let Some(id) = l.key.strip_prefix("extension:")
                    && let Some(version) = super::versions::installing(app, id)
                {
                    let version = i18n::isolated(app.language, version);
                    l.value = tr_with("Installing {version}", &[("version", &version)]);
                }
            }
        }
    }
    if !advanced(app) {
        return blocks;
    }
    for (store, section) in sections(app) {
        let mut lines = vec![];
        for item in items(section).filter(|i| visible(&app.accounts.stores.pages[store], i)) {
            let id = key(store, section, item);
            if let Some(readonly) = readonly_lines(app, &id, item) {
                lines.extend(readonly);
                continue;
            }

            let v = if item["value"].is_null() {
                &item["default"]
            } else {
                &item["value"]
            };
            let (kind, value) = match item["kind"].as_str() {
                Some("button") => (LineKind::Action, "›".into()),
                Some("switch") => (LineKind::Switch(v == true), String::new()),
                Some("info") => (
                    LineKind::Info,
                    item["text"].as_str().unwrap_or_default().into(),
                ),
                Some("choice") => {
                    let label = item["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|o| o["value"] == *v)
                        .and_then(|o| o["label"].as_str())
                        .unwrap_or_default();
                    (LineKind::Action, label.into())
                }
                Some(
                    "multi" | "toggle_list" | "colour" | "path" | "slider" | "number" | "range"
                    | "list" | "text" | "secret",
                ) => (
                    LineKind::Action,
                    crate::state::settings_pages::editor::label(item),
                ),
                _ => continue,
            };
            lines.push(Line {
                key: id,
                label: item["label"].as_str().unwrap_or_default().into(),
                value,
                kind,
                help: item["disabled_reason"].as_str().unwrap_or_default().into(),
                enabled: (!app.settings_page.store_busy || item["kind"] != "button")
                    && item["disabled_reason"].is_null(),
            });
        }
        if !lines.is_empty() {
            blocks.push(Block {
                title: section["title"].as_str().unwrap_or_default().into(),
                lines,
            });
        }
    }
    blocks
}
pub(super) fn question<'a>(app: &'a App, id: &str) -> Option<&'a str> {
    if app.settings_page.store_busy {
        return None;
    }
    let (_, _, item) = find(app, id)?;
    if item["kind"] != "button" || !item["disabled_reason"].is_null() {
        return None;
    }
    item["confirm"].as_str().filter(|s| !s.is_empty())
}
pub(super) fn action(
    app: &mut App,
    id: &str,
    delta: i64,
    confirmed: bool,
) -> Option<Task<Message>> {
    if app.settings_page.store_busy {
        return None;
    }
    let (store, s, i) = find(app, id)?;
    if !i["disabled_reason"].is_null() {
        return None;
    }
    let name = i["id"].as_str()?;
    let store = store.to_owned();
    let v = if i["value"].is_null() {
        &i["default"]
    } else {
        &i["value"]
    };
    let next = match i["kind"].as_str()? {
        "button" if delta == 0 => {
            if !confirmed && question(app, id).is_some() {
                return None;
            }
            let name = name.to_owned();
            let requests = app.accounts.stores.run_action(&store, &name);
            app.settings_page.store_busy = true;
            return Some(accounts::run(requests));
        }
        "switch" => json!(if delta == 0 { v != true } else { delta > 0 }),
        "choice" => {
            let opts = i["options"].as_array()?;
            let index = opts.iter().position(|o| o["value"] == *v)?;
            let at = if delta == 0 {
                (index + 1) % opts.len()
            } else {
                index.checked_add_signed(delta as isize)?
            };
            opts.get(at)?.get("value")?.clone()
        }
        _ => return None,
    };
    let revision = s["revision"].as_str()?;
    let payload = json!({"hostId":"local","store":store,"section":s["id"],"revision":revision,"values":{name:next}});
    app.settings_page.store_busy = true;
    Some(Task::perform(bridge::call("page.set", payload), move |r| {
        Message::Settings(Msg::StorePage(store.clone(), r))
    }))
}
pub(super) fn reload(app: &App) -> Task<Message> {
    if !advanced(app) || app.settings_page.store_busy {
        return Task::none();
    }
    Task::batch(
        app.accounts
            .stores
            .entries
            .iter()
            .filter(|entry| !app.settings_page.pages.writes.writing_store(&entry.id))
            .map(|entry| {
                let id = entry.id.clone();
                Task::perform(
                    bridge::call("page.get", json!({"hostId":"local","store":id})),
                    move |r| {
                        Message::Accounts(accounts::Msg::Reply(
                            crate::state::stores::Then::Page(id.clone()),
                            r,
                        ))
                    },
                )
            }),
    )
}

pub(super) fn write(
    app: &mut App,
    editor: &crate::state::settings_pages::editor::Editor,
    value: Value,
    delay: bool,
) -> Task<Message> {
    let Some((store, section, item)) = find(app, &pages::key(&editor.key)) else {
        return Task::none();
    };
    if item["id"] != editor.spec["id"] || !item["disabled_reason"].is_null() {
        return Task::none();
    }
    let (Some(section_id), Some(id)) = (section["id"].as_str(), item["id"].as_str()) else {
        return Task::none();
    };
    let (store, section_id, id) = (store.to_owned(), section_id.to_owned(), id.to_owned());
    let Some(section) = app
        .accounts
        .stores
        .pages
        .get_mut(&store)
        .and_then(|page| page["sections"].as_array_mut())
        .and_then(|sections| sections.iter_mut().find(|s| s["id"] == section_id))
    else {
        return Task::none();
    };
    if let Some(item) = section["items"]
        .as_array_mut()
        .and_then(|items| items.iter_mut().find(|i| i["id"] == id))
        && item["kind"] != "secret"
    {
        item["value"] = value.clone();
        if editor.store_orderable() {
            item["entries"] = editor.spec["entries"].clone();
        }
    }
    let page = &mut app.settings_page;
    let Some(token) = page
        .pages
        .writes
        .queue_store(&store, section, &id, value, &page.saves)
    else {
        return Task::none();
    };
    if delay {
        Task::perform(
            async { tokio::time::sleep(settings::DELAY).await },
            move |_| Message::Settings(Msg::SectionReady(token)),
        )
    } else {
        run(page.pages.writes.ready(token))
    }
}

fn readonly_lines(app: &App, key: &str, item: &Value) -> Option<Vec<Line>> {
    let row = |key: String, label: &Value, value: &Value| Line {
        key,
        label: label.as_str().unwrap_or_default().into(),
        value: value.as_str().map(str::to_owned).unwrap_or_else(|| {
            if value.is_null() {
                String::new()
            } else {
                value.to_string()
            }
        }),
        kind: LineKind::Info,
        help: String::new(),
        enabled: false,
    };
    match item["kind"].as_str()? {
        "rows" => {
            let rows = item["rows"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            Some(if rows.is_empty() {
                vec![row(key.into(), &item["label"], &json!(tr("None")))]
            } else {
                rows.iter()
                    .enumerate()
                    .map(|(i, value)| {
                        row(format!("{key}:row:{i}"), &value["label"], &value["value"])
                    })
                    .collect()
            })
        }
        "cards" => Some(vec![row(key.into(), &item["label"], &Value::Null)]),
        "progress" => Some(
            app.downloads
                .jobs()
                .iter()
                .find(|j| j.host_id.is_none() && item["job_id"] == j.id)
                .map(|_| row(key.into(), &item["label"], &Value::Null))
                .into_iter()
                .collect(),
        ),
        _ => None,
    }
}

pub(super) fn readonly_view<'a>(
    app: &'a App,
    key: &str,
    p: Palette,
) -> Option<Element<'a, Message>> {
    let (_, _, item) = find(app, &pages::key(key))?;
    match item["kind"].as_str()? {
        "cards" => {
            let entries = item["cards"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|card| ui::cards::Entry {
                    name: card["label"].as_str().unwrap_or_default().into(),
                    description: card["description"].as_str().unwrap_or_default().into(),
                    tier: match card["tier"].as_str() {
                        Some("platinum") => Some(ui::cards::Tier::Platinum),
                        Some("gold") => Some(ui::cards::Tier::Gold),
                        Some("silver") => Some(ui::cards::Tier::Silver),
                        Some("bronze") => Some(ui::cards::Tier::Bronze),
                        _ => None,
                    },
                    hidden: card["hidden"] == true,
                    unlocked: card["unlocked"] == true,
                    date: card["unlocked_at"].as_str().map(str::to_owned),
                    art: None,
                })
                .collect::<Vec<_>>();
            Some(ui::cards::cards(
                &entries,
                (app.window_size.width * 0.45).max(tokens::PROGRESS_CARD_MIN),
                p,
            ))
        }
        "progress" => {
            let job = app
                .downloads
                .jobs()
                .into_iter()
                .find(|j| j.host_id.is_none() && item["job_id"] == j.id)?;
            let label = item["label"].as_str().unwrap_or_default().to_owned();
            Some(ui::progress::job_progress(
                label,
                &job,
                crate::views::downloads::now_secs(),
                p,
            ))
        }
        _ => None,
    }
}

#[test]
fn store_sections_show_typed_fields_and_respect_visibility() {
    let mut app = App::default();
    app.settings_page.category = Some("Compatibility");
    app.settings_page.pages.versions = Some("advanced".into());
    app.accounts.stores.reply(
        crate::state::stores::Then::List,
        Ok(json!({"stores":[{
            "identity":{"id":"demo","name":"Demo"}, "source":"demo"
        }]})),
        0.,
    );
    app.accounts.stores.pages.insert("demo".into(), json!({"sections":[{
        "id":"fields","surface":"panel","revision":"rev","items":[
            {"id":"mode","kind":"switch","label":"Mode","value":false},
            {"id":"range","kind":"range","label":"Range","value":[1,2]},
            {"id":"toggle","kind":"toggle_list","label":"Mods","value":["a"],"entries":[{"id":"a","label":"A"}]},
            {"id":"facts","kind":"rows","rows":[{"label":"Version","value":"1"}]},
            {"id":"trophies","kind":"cards","cards":[]},
            {"id":"secret","kind":"secret","label":"Key","visible_if":{"key":"mode","equals":true}}
        ]
    }]}));
    let lines = blocks(&app, "Compatibility")
        .into_iter()
        .flat_map(|b| b.lines)
        .collect::<Vec<_>>();
    for label in ["Mode", "Range", "Mods", "Version"] {
        assert!(lines.iter().any(|line| line.label == label), "{label}");
    }
    assert!(!lines.iter().any(|line| line.label == "Key"));
    let (store, section, range) = find(&app, "settings:page:store:demo:fields:range").unwrap();
    assert_eq!(range["kind"], "range");
    let (store, section) = (store.to_owned(), section.clone());
    let token = app
        .settings_page
        .pages
        .writes
        .queue_store(
            &store,
            &section,
            "range",
            json!([2, 3]),
            &app.settings_page.saves,
        )
        .unwrap();
    let sent = app.settings_page.pages.writes.ready(token);
    assert_eq!(
        sent[0].payload,
        json!({"store":"demo","hostId":"local","section":"fields","revision":"rev","values":{"range":[2,3]}})
    );
}

#[test]
fn a_dangerous_store_button_asks_on_cancel() {
    for (danger, first) in [(true, dialogs::CANCEL), (false, dialogs::OK)] {
        let mut app = App::default();
        app.settings_page.category = Some("Compatibility");
        app.settings_page.pages.versions = Some("advanced".into());
        app.accounts.stores.reply(
            crate::state::stores::Then::List,
            Ok(json!({"stores":[{
                "identity":{"id":"demo","name":"Demo"}, "source":"demo"
            }]})),
            0.,
        );
        let wipe = json!({"id":"wipe","kind":"button","label":"Wipe","confirm":"Wipe it?",
            "danger":danger});
        let page = json!({"sections":[{"id":"s","surface":"panel","revision":"1","items":[wipe]}]});
        app.accounts.stores.pages.insert("demo".into(), page);
        let _ = dialogs::confirm(&mut app, "settings:page:store:demo:s:wipe");
        assert_eq!(app.route.modal, dialogs::MODAL);
        assert_eq!(app.focus.focused.as_deref(), Some(first));
        // The drawn fill: `gallery::focus::every_question_fills_and_focuses_the_right_answer`.
    }
}
