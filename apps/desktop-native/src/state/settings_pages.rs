//! The Settings pages the web app draws itself rather than from registry rows: the game
//! locations under Downloads (`DownloadsStorage.svelte`, `lib/storage.ts`), the installed
//! compatibility tools (`CompatibilityTools.svelte`, `compatibility.runners`), Game
//! information (`GameInformation.svelte`, `lib/state/metadata.ts`) and Extensions
//! (`Emulators.svelte`, `lib/emulators.ts`). Each page is groups of lines; a press on a line
//! sends the web app's operation, and the page reads its list again after a change. A remove
//! asks for a second press on the same line. A typed key goes to the host and is never shown.
pub mod compat;
pub mod editor;
pub mod ext_sources;
pub mod extensions;
mod metadata;
pub(crate) mod runtime;
mod section;
mod storage;
mod tools;
use super::settings::{Request, Then as SettingsThen};
use crate::i18n::{tr, tr_with};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The key of what a secret says that has no value.
const NOT_SET: &str = "common.notSet";

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A press runs it.
    Action,
    /// A switch, on or off.
    Switch(bool),
    /// Shown only.
    Info,
    /// A key typed and saved on Enter; the field never shows it.
    Secret,
}

/// One line of a page. `label`, `value`, `help` and the group's title are message keys where
/// the web app has one, else the host's own words.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub key: String,
    pub label: String,
    pub value: String,
    pub help: String,
    pub kind: Kind,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub title: String,
    pub lines: Vec<Line>,
}

/// What a page's reply belongs to.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Section(String),
    Compat(&'static str),
    Executable(String),
    Detail(String, bool),
    /// The release an extension's update offers, by its tag.
    UpdateRead(String, String),
    Configuration(extensions::Transfer, bool),
    DefaultAfterAdd(String),
    PickFolder(String),
    Folders(String),
    /// The copies of removed setups, read or left after a Delete, by its row's key.
    Copies(String),
    Releases(String, bool),
    /// A page's list.
    Loaded(&'static str),
    /// A change made from one line, on a page.
    Acted(String, &'static str),
    /// A source's Test.
    Tested(String),
    /// A change on an extension source, by its row's key.
    ExtSource(String),
    ExtSourceRemoved,
}

/// The pages' lists as the host sent them, and what this session did with them.
#[derive(Clone, Debug, Default)]
pub struct Pages {
    configuration_revision: u64,
    pub editor: Option<editor::Editor>,
    pub writes: section::Writes,
    pub compat: compat::Compatibility,
    pub detail: Option<extensions::Detail>,
    pub order: metadata::Order,
    pub advanced_sources: bool,
    pub versions: Option<String>,
    loading_versions: bool,
    releases: Vec<Value>,
    pub folders: Vec<Value>,
    pub locations: Option<Value>,
    copies: Vec<Value>,
    pub runners: Option<Vec<Value>>,
    pub metadata: Option<Value>,
    pub extensions: Option<Vec<Value>>,
    pub ext_sources: ext_sources::Sources,
    /// The line whose next press removes.
    pub armed: Option<String>,
    /// A line's failure by key; `load` for the open page's list.
    pub errors: HashMap<String, String>,
    /// A line's answer by key (a Test's message).
    pub notes: HashMap<String, String>,
    /// Keys being typed, by line key. Sent on Enter, then dropped.
    pub secrets: Secrets,
}

/// Typed keys; `Debug` names the fields only, so a key never reaches a log.
#[derive(Clone, Default)]
pub struct Secrets(pub HashMap<String, String>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

/// The categories drawn here, partly or whole.
pub const PAGES: [&str; 4] = [
    "Downloads",
    "Compatibility",
    "Game information",
    "Extensions",
];

fn request(op: &'static str, payload: Value, then: Then) -> Request {
    Request {
        op,
        payload,
        then: SettingsThen::Page(then),
    }
}

fn line(key: String, label: impl Into<String>, value: impl Into<String>, kind: Kind) -> Line {
    Line {
        key,
        label: label.into(),
        value: value.into(),
        help: String::new(),
        kind,
        enabled: true,
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn free(bytes: &Value) -> String {
    let Some(mut value) = bytes.as_f64() else {
        return tr("Free space unknown").into();
    };
    let mut units = ["KB", "MB", "GB", "TB"].into_iter();
    let mut unit = "B";
    while value >= 1024. {
        let Some(next) = units.next() else { break };
        value /= 1024.;
        unit = next;
    }
    let size = if unit == "B" {
        format!("{value} B")
    } else {
        format!("{value:.1} {unit}")
    };
    tr_with("{size} free", &[("size", &size)])
}

fn items(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// A failed reply's cause, for the log.
fn cause(error: &Value) -> String {
    error["message"]
        .as_str()
        .or_else(|| error["error"].as_str())
        .map_or_else(|| error.to_string(), str::to_owned)
}

impl Pages {
    /// The open page's list is read again (`chooseCategory`, each page's `load`).
    pub fn load(&mut self, category: &str) -> Vec<Request> {
        self.armed = None;
        self.errors.clear();
        self.notes.clear();
        self.secrets.0.clear();
        let (op, payload, page): (&'static str, Value, &'static str) = match category {
            "Downloads" => ("locations.list", json!({"hostId": "local"}), "Downloads"),
            "Compatibility" => ("compatibility.runners", json!({}), "Compatibility"),
            "Game information" => (
                "metadata.status",
                json!({"hostId": "local"}),
                "Game information",
            ),
            "Extensions" => ("extensions.list", json!({"hostId": "local"}), "Extensions"),
            _ => return Vec::new(),
        };
        let mut reads = vec![request(op, payload, Then::Loaded(page))];
        if category == "Compatibility" {
            reads.extend([compat::config(), compat::jobs()]);
        }
        if category == "Downloads" {
            reads.push(storage::copies());
        }
        if category == "Extensions" {
            reads.push(ext_sources::list());
        }
        reads
    }

    /// The page's groups, after its registry rows.
    pub fn blocks(&self, category: &str) -> Vec<Block> {
        let mut blocks = match category {
            "Downloads" => {
                let mut blocks = self.location_blocks();
                blocks.extend(self.copy_block());
                blocks
            }
            "Compatibility" => self.overview(),
            "Game information" => self.source_blocks(),
            "Extensions" => {
                let mut blocks = self.extension_blocks();
                blocks.extend(self.ext_sources.blocks());
                blocks
            }
            _ => return Vec::new(),
        };
        for line in blocks.iter_mut().flat_map(|b| b.lines.iter_mut()) {
            if self.armed.as_deref() == Some(line.key.as_str()) {
                line.value = tr("Press again to remove").to_owned();
            }
            if let Some(error) = self.errors.get(&line.key) {
                line.help = error.clone();
            } else if let Some(note) = self.notes.get(&line.key) {
                line.help = note.clone();
            }
        }
        if let Some(error) = self.errors.get("load") {
            blocks.insert(
                0,
                Block {
                    title: String::new(),
                    lines: vec![line("load".into(), error.clone(), "", Kind::Info)],
                },
            );
        }
        blocks
    }

    pub fn find(&self, category: &str, key: &str) -> Option<Line> {
        self.blocks(category)
            .into_iter()
            .flat_map(|b| b.lines)
            .find(|l| l.key == key)
    }

    fn tool_blocks(&self) -> Vec<Block> {
        let Some(runners) = &self.runners else {
            return Vec::new();
        };
        let lines: Vec<Line> = runners
            .iter()
            .enumerate()
            .filter(|(_, runner)| {
                self.versions.as_ref().is_none_or(|k| {
                    runner["kind"] == *k || (runner["kind"].is_null() && k == "proton")
                })
            })
            .map(|(at, runner)| {
                let owner = match runner["ownership"].as_str() {
                    Some("managed") => tr("Installed by MyGS"),
                    Some("steam") => tr("From Steam"),
                    Some("custom") => tr("Custom"),
                    _ => tr("On this system"),
                };
                let version = text(&runner["version"]);
                let value = [version.as_str(), owner]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                // Only a tool MyGS installed is removed here; the host refuses one in use.
                let removable = runner["managed"] == true && runner["id"].is_string();
                let key = match removable {
                    true => format!("tool:rm:{}", text(&runner["id"])),
                    false => format!("tool:{at}"),
                };
                let kind = if removable { Kind::Action } else { Kind::Info };
                line(key, text(&runner["name"]), value, kind)
            })
            .collect();
        let lines = if lines.is_empty() {
            vec![line(
                "tool:none".into(),
                "compat.noneInstalled",
                "",
                Kind::Info,
            )]
        } else {
            lines
        };
        vec![Block {
            title: "common.installed".into(),
            lines,
        }]
    }

    fn sources(&self) -> Vec<Value> {
        items(self.metadata.as_ref().and_then(|m| m.get("sources")))
    }

    fn source_blocks(&self) -> Vec<Block> {
        let Some(status) = &self.metadata else {
            return Vec::new();
        };
        let sources = self.sources();
        let locked = status["keyring"] == "unavailable";
        let mut on = Vec::new();
        let mut blocks = Vec::new();
        for source in &sources {
            let id = text(&source["id"]);
            let name = text(&source["name"]);
            let enabled = source["enabled"] == true;
            let keys = items(source.get("keys"));
            let missing = source["needs_key"] == true && keys.iter().any(|k| k["set"] != true);
            let mut row = line(
                format!("src:on:{id}"),
                name.clone(),
                "",
                Kind::Switch(enabled),
            );
            if !enabled && missing {
                row.value = "info.needsKey".into();
            }
            row.enabled = !locked || source["needs_key"] != true;
            on.push(row);
            if source["needs_key"] != true {
                continue;
            }
            let mut lines: Vec<Line> = keys
                .iter()
                .map(|k| {
                    let set = if k["set"] == true { tr("Set") } else { NOT_SET };
                    let mut row = line(
                        format!("src:key:{id}:{}", text(&k["field"])),
                        text(&k["label"]),
                        set,
                        Kind::Secret,
                    );
                    row.enabled = !locked;
                    row.help = "info.keyring".into();
                    row
                })
                .collect();
            let mut test = line(format!("src:test:{id}"), tr("Test"), "", Kind::Action);
            if let Some(last) = source.get("last_test").filter(|t| t.is_object()) {
                test.help = text(&last["message"]);
            }
            lines.push(test);
            if keys.iter().any(|k| k["set"] == true) {
                lines.push(line(
                    format!("src:clear:{id}"),
                    tr("Remove keys"),
                    "",
                    Kind::Action,
                ));
            }
            blocks.push(Block { title: name, lines });
        }
        // The order: each source but the first moves one place up.
        let order: Vec<Line> = sources
            .iter()
            .skip(1)
            .map(|s| {
                let name = text(&s["name"]);
                line(
                    format!("src:up:{}", text(&s["id"])),
                    tr_with("Move {name} up", &[("name", &name)]),
                    "",
                    Kind::Action,
                )
            })
            .collect();
        let mut out = Vec::new();
        if locked {
            out.push(Block {
                title: String::new(),
                lines: vec![line(
                    "src:keyring".into(),
                    "info.keyringUnavailable",
                    "",
                    Kind::Info,
                )],
            });
        }
        out.push(Block {
            title: tr("Sources").into(),
            lines: on,
        });
        out.extend(blocks);
        if !order.is_empty() {
            out.push(Block {
                title: tr("Order").into(),
                lines: order,
            });
        }
        out
    }

    fn extension_blocks(&self) -> Vec<Block> {
        let Some(list) = &self.extensions else {
            return Vec::new();
        };
        let mut sorted = list.clone();
        sorted.sort_by_key(|e| text(&e["name"]).to_lowercase());
        // `roleGroups`: emulators, launchers, then Other; a protocol 1 extension that reports no
        // roles and needs an update was an emulator.
        let role = |e: &Value| {
            let roles = items(e.get("roles"));
            roles
                .iter()
                .filter_map(Value::as_str)
                .find(|r| ["emulator", "launcher"].contains(r))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if roles.is_empty() && e["status"] == "update-required" {
                        "emulator".into()
                    } else {
                        "other".into()
                    }
                })
        };
        let mut blocks = Vec::new();
        for (id, title) in [
            ("emulator", tr("Emulators")),
            ("launcher", tr("Launchers")),
            ("other", tr("Other")),
        ] {
            let lines: Vec<Line> = sorted
                .iter()
                .filter(|e| role(e) == id)
                .map(|e| {
                    let on = e["disabled"] != true;
                    let mut row = line(
                        format!("ext:on:{}", text(&e["id"])),
                        text(&e["name"]),
                        [text(&e["version"]), status(e).into()].join(" · "),
                        Kind::Switch(on),
                    );
                    row.help = tr("This device").into();
                    row
                })
                .collect();
            if !lines.is_empty() {
                blocks.push(Block {
                    title: title.into(),
                    lines,
                });
            }
        }
        if blocks.is_empty() {
            blocks.push(Block {
                title: "common.installed".into(),
                lines: vec![line("ext:none".into(), "ext.none", "", Kind::Info)],
            });
        }
        let mut manage = vec![
            line("ext:store".into(), "extstore.title", "", Kind::Action),
            line("ext:add".into(), "ext.add", "", Kind::Action),
            line("ext:check".into(), "ext.checkUpdates", "", Kind::Action),
            line("ext:scan".into(), "ext.scan", "", Kind::Action),
        ];
        for e in &sorted {
            manage.push(line(
                format!("ext:rm:{}", text(&e["id"])),
                tr_with("Remove {name}", &[("name", &text(&e["name"]))]),
                "",
                Kind::Action,
            ));
        }
        blocks.push(Block {
            title: "ext.manage".into(),
            lines: manage,
        });
        blocks
    }

    /// A press on a line: the change it makes, or the second press a remove asks for.
    pub fn press(&mut self, category: &str, key: &str) -> Vec<Request> {
        if category == "Extensions"
            && let Some(req) = self.extension_action(key, 0)
        {
            return req;
        }
        if category == "Extensions" && key.starts_with("xsrc:") {
            return self.press_source(key);
        }
        let Some(line) = self.find(category, key) else {
            return Vec::new();
        };
        if !line.enabled || matches!(line.kind, Kind::Info | Kind::Secret) {
            return Vec::new();
        }
        if category == "Compatibility"
            && let Some(requests) = self.tool_action(key)
        {
            return requests;
        }
        let removes = [
            "loc:rm:",
            "copy:rm:",
            "component:rm:",
            "tool:rm:",
            "src:clear:",
            "ext:rm:",
        ]
        .iter()
        .any(|p| key.starts_with(p));
        if removes && self.armed.as_deref() != Some(key) {
            self.armed = Some(key.to_owned());
            return Vec::new();
        }
        self.armed = None;
        self.errors.remove(key);
        let acted = |op, payload| {
            vec![request(
                op,
                payload,
                Then::Acted(key.to_owned(), page(category)),
            )]
        };
        if key == "loc:add" || key.starts_with("folder:") {
            return vec![request(
                "app.pick-file",
                json!({"mode":"folder"}),
                Then::PickFolder(key.into()),
            )];
        }
        if let Some(source) = key.strip_prefix("reset:") {
            return vec![request(
                "locations.set-source",
                json!({"source":source,"path":null}),
                Then::Folders(key.into()),
            )];
        }
        if key == "loc:to" {
            return self.next_location().map_or_else(Vec::new, |path| {
                acted(
                    "locations.set-default",
                    json!({"hostId": "local", "path": path}),
                )
            });
        }
        if let Some(path) = key.strip_prefix("loc:rm:") {
            return acted("locations.remove", json!({"hostId": "local", "path": path}));
        }
        if let Some((setup, copy)) = key.strip_prefix("copy:rm:").and_then(|k| k.split_once('/')) {
            return vec![request(
                "locations.remove-copy",
                json!({"setup": setup, "copy": copy}),
                Then::Copies(key.into()),
            )];
        }
        if let Some(id) = key.strip_prefix("component:rm:") {
            return acted("compatibility.components.remove", json!({"id":id}));
        }
        if let Some(id) = key.strip_prefix("tool:rm:") {
            // The confirm named the games pinned to it; they fall back to Default.
            return acted(
                "compatibility.runtime-remove",
                json!({"id": id, "unpin": true}),
            );
        }
        if let Some(id) = key.strip_prefix("src:on:") {
            let Kind::Switch(on) = line.kind else {
                return Vec::new();
            };
            if !on && line.value == "info.needsKey" {
                // The web app opens Connect; here the key lines sit below on the same page.
                self.errors
                    .insert(key.to_owned(), tr("Enter its key below first").into());
                return Vec::new();
            }
            return acted(
                "metadata.set_enabled",
                json!({"hostId": "local", "source": id, "enabled": !on}),
            );
        }
        if let Some(id) = key.strip_prefix("src:test:") {
            self.notes.insert(key.to_owned(), tr("Testing").into());
            return vec![request(
                "metadata.test",
                json!({"hostId": "local", "source": id}),
                Then::Tested(id.to_owned()),
            )];
        }
        if let Some(id) = key.strip_prefix("src:clear:") {
            let source = self.sources().into_iter().find(|s| s["id"] == id);
            return items(source.as_ref().and_then(|s| s.get("keys")))
                .iter()
                .filter(|k| k["set"] == true)
                .flat_map(|k| {
                    acted(
                        "metadata.clear_key",
                        json!({"hostId": "local", "source": id, "field": k["field"]}),
                    )
                })
                .collect();
        }
        if let Some(id) = key.strip_prefix("src:up:") {
            let mut order: Vec<String> = self.sources().iter().map(|s| text(&s["id"])).collect();
            let Some(at) = order.iter().position(|s| s == id).filter(|at| *at > 0) else {
                return Vec::new();
            };
            order.swap(at, at - 1);
            // The rows move at once; the host's order follows on the reload.
            if let Some(sources) = self
                .metadata
                .as_mut()
                .and_then(|m| m["sources"].as_array_mut())
            {
                sources.swap(at, at - 1);
            }
            return acted(
                "metadata.set_order",
                json!({"hostId": "local", "order": order}),
            );
        }
        if let Some(id) = key.strip_prefix("ext:on:") {
            let Kind::Switch(on) = line.kind else {
                return Vec::new();
            };
            return acted(
                "extensions.set_enabled",
                json!({"hostId": "local", "id": id, "enabled": !on}),
            );
        }
        if let Some(id) = key.strip_prefix("ext:rm:") {
            return acted("extensions.remove", json!({"hostId": "local", "id": id}));
        }
        match key {
            "ext:check" => acted("extensions.check_updates", json!({"hostId": "local"})),
            "ext:scan" => acted("control", json!({"type": "reload-library"})),
            _ => Vec::new(),
        }
    }

    /// The location after the default one, wrapping (`Download to`'s next choice).
    fn next_location(&self) -> Option<String> {
        let locations = items(self.locations.as_ref()?.get("locations"));
        let at = locations
            .iter()
            .position(|l| l["default"] == true)
            .unwrap_or(0);
        let next = locations.get((at + 1) % locations.len().max(1))?;
        (locations.len() > 1).then(|| text(&next["path"]))
    }

    /// Enter in a key field: the typed key goes to the host and is dropped here. Empty
    /// removes the stored key (`setKey`).
    pub fn submit(&mut self, key: &str) -> Vec<Request> {
        let typed = self.secrets.0.remove(key).unwrap_or_default();
        let Some(rest) = key.strip_prefix("src:key:") else {
            return Vec::new();
        };
        let Some((source, field)) = rest.split_once(':') else {
            return Vec::new();
        };
        let value = typed.trim();
        let then = Then::Acted(key.to_owned(), "Game information");
        if value.is_empty() {
            return vec![request(
                "metadata.clear_key",
                json!({"hostId": "local", "source": source, "field": field}),
                then,
            )];
        }
        vec![request(
            "metadata.set_key",
            json!({"hostId": "local", "source": source, "field": field, "value": value}),
            then,
        )]
    }

    /// A reply. Returns the cause of a failure for the log, and what to read next.
    pub fn reply(
        &mut self,
        then: Then,
        result: Result<Value, Value>,
    ) -> (Option<String>, Vec<Request>) {
        if matches!(
            then,
            Then::Loaded("Sources") | Then::ExtSource(_) | Then::ExtSourceRemoved
        ) {
            return self.sources_reply(then, result);
        }
        if let Then::UpdateRead(id, tag) = &then {
            return (self.update_read(id, tag, result), vec![]);
        }
        let result = match result {
            Ok(reply) if reply["ok"] == false => Err(reply["error"].clone()),
            other => other,
        };
        match (then, result) {
            (Then::Section(_), _) => unreachable!("section writes are tracked by Settings"),
            (Then::ExtSource(_) | Then::ExtSourceRemoved | Then::UpdateRead(..), _) => {
                unreachable!("answered above")
            }
            (Then::Compat(part), Ok(v)) => {
                let completed = part == "jobs"
                    && items(v.get("jobs")).iter().any(|j| {
                        j["state"] == "completed"
                            && !items(self.compat.jobs.get("jobs"))
                                .iter()
                                .any(|old| old["id"] == j["id"] && old["state"] == "completed")
                    });
                self.compat.accept(part, v);
                if completed {
                    return (
                        None,
                        vec![
                            request(
                                "compatibility.runners",
                                json!({}),
                                Then::Loaded("Compatibility"),
                            ),
                            compat::config(),
                        ],
                    );
                }
                (None, vec![])
            }
            (Then::Executable(key), Ok(v)) => (
                None,
                self.compat
                    .save_path(&key, v["path"].as_str())
                    .into_iter()
                    .collect(),
            ),
            (Then::Compat(_) | Then::Executable(_), Err(error)) => {
                self.errors
                    .insert("load".into(), tr("Could not load").into());
                (Some(cause(&error)), vec![])
            }
            (Then::Configuration(transfer, picked), result) => {
                self.configuration_reply(transfer, picked, result)
            }
            (Then::Detail(id, releases), result) => {
                let mut editor = self.editor.iter();
                let editing = editor.any(|e| e.key.starts_with(editor::FIELD));
                let Some(d) = self.detail.as_mut().filter(|d| d.id == id) else {
                    return (None, vec![]);
                };
                match result {
                    Ok(v) if releases => d.checked(v),
                    // The editor knows its field by its place on the page.
                    Ok(_) if editing => d.stale = true,
                    Ok(v) => d.page = v.get("page").cloned().unwrap_or(v),
                    Err(error) => {
                        self.errors
                            .insert("ext:version".into(), tr("Could not load").into());
                        return (Some(cause(&error)), vec![]);
                    }
                }
                (None, vec![])
            }
            (Then::DefaultAfterAdd(path), Ok(_)) => (
                None,
                vec![request(
                    "locations.set-default",
                    json!({"path":path}),
                    Then::Acted("loc:to".into(), "Downloads"),
                )],
            ),
            (Then::DefaultAfterAdd(_), Err(e)) => {
                self.errors
                    .insert("loc:to".into(), tr("Could not change").into());
                (Some(cause(&e)), vec![])
            }
            (Then::PickFolder(key), Ok(reply)) => {
                let Some(path) = reply["path"].as_str().filter(|p| !p.is_empty()) else {
                    return (None, vec![]);
                };
                let next = if key == "loc:choose" {
                    request(
                        "locations.add",
                        json!({"path":path}),
                        Then::DefaultAfterAdd(path.into()),
                    )
                } else if let Some(source) = key.strip_prefix("folder:") {
                    request(
                        "locations.set-source",
                        json!({"source":source,"path":path}),
                        Then::Folders(key),
                    )
                } else {
                    request(
                        "locations.add",
                        json!({"path":path}),
                        Then::Acted(key, "Downloads"),
                    )
                };
                (None, vec![next])
            }
            (Then::Folders(_), Ok(reply)) => {
                self.folders = items(reply.get("sources"));
                (None, vec![])
            }
            (Then::Copies(_), Ok(reply)) => {
                self.errors.remove(storage::COPIES_UNREAD);
                self.copies = items(reply.get("copies"));
                (None, vec![])
            }
            (Then::Copies(key), Err(error)) => {
                if key == "load" {
                    // A key of its own: the locations' answer clears `load`.
                    self.copies.clear();
                    let words = tr("Could not load");
                    self.errors
                        .insert(storage::COPIES_UNREAD.into(), words.into());
                    return (Some(cause(&error)), vec![]);
                }
                self.errors.insert(key, tr("Could not delete").into());
                // It may be gone all the same, or belong to its setup again.
                (Some(cause(&error)), vec![storage::copies()])
            }
            (Then::PickFolder(k) | Then::Folders(k), Err(error)) => {
                self.errors.insert(k, tr("Could not change").into());
                (Some(cause(&error)), vec![])
            }
            (Then::Releases(kind, newest), result) => self.released(kind, newest, result),
            (Then::Loaded(category), Ok(reply)) => {
                self.errors.remove("load");
                match category {
                    "Downloads" => {
                        self.locations = Some(reply);
                        return (None, vec![storage::sources()]);
                    }
                    "Compatibility" => {
                        self.compat.families = items(reply.get("families"));
                        self.runners = Some(items(reply.get("runners")));
                    }
                    "Game information" => self.metadata = Some(reply),
                    _ => {
                        let list = items(reply.get("extensions"));
                        if self
                            .detail
                            .as_ref()
                            .is_some_and(|d| !list.iter().any(|e| e["id"] == d.id))
                        {
                            self.detail = None;
                        }
                        self.extensions = Some(list);
                        if let Some(d) = &self.detail {
                            return (None, d.read());
                        }
                    }
                }
                (None, Vec::new())
            }
            (Then::Loaded(_), Err(error)) => {
                self.errors
                    .insert("load".into(), tr("Could not load").into());
                (Some(cause(&error)), Vec::new())
            }
            (Then::Acted(key, category), result) => {
                let failed = result.as_ref().err().map(cause);
                if category == "Downloads"
                    && key.starts_with("loc:rm:")
                    && let Err(error) = &result
                {
                    // storage.ts keeps the list and displays the local host's
                    // refusal on the location. Do not infer a reason from text.
                    self.errors.insert(
                        key,
                        crate::state::launch::Failure::from_error(error).message,
                    );
                    return (failed, vec![]);
                }
                if failed.is_some() {
                    self.errors.insert(key, tr("Could not change").into());
                }
                // A location change answers with the new list; the others are read again.
                if let (Ok(reply), "Downloads") = (&result, category) {
                    self.locations = Some(reply.clone());
                    return (failed, vec![storage::sources()]);
                }
                let errors = self.errors.clone();
                let next = self.load(category);
                self.errors = errors;
                (failed, next)
            }
            (Then::Tested(id), result) => {
                let key = format!("src:test:{id}");
                let (ok, message) = match &result {
                    Ok(reply) => (
                        reply["result"]["ok"] == true,
                        text(&reply["result"]["message"]),
                    ),
                    Err(_) => (false, String::new()),
                };
                self.notes.remove(&key);
                if ok {
                    self.notes.insert(key, message);
                } else {
                    self.errors.insert(
                        key,
                        if message.is_empty() {
                            tr("Could not change").into()
                        } else {
                            message
                        },
                    );
                }
                (result.err().map(|e| cause(&e)), Vec::new())
            }
        }
    }
}

fn page(category: &str) -> &'static str {
    PAGES
        .into_iter()
        .find(|p| *p == category)
        .unwrap_or("Downloads")
}

/// `emulatorStatus` for this device's own extension.
fn status(e: &Value) -> &'static str {
    if e["disabled"] == true {
        tr("Disabled")
    } else if e["status"] == "update-required" {
        tr("Update required")
    } else if e["status"] != "ready" {
        tr("Add-on error")
    } else if e["update"]["available"] == true {
        tr("Update available")
    } else {
        tr("Ready")
    }
}

#[cfg(test)]
mod tests;
