//! Extension detail is keyed by the installation. A late page or release
//! reply must never populate the next installation's controls.
use super::*;
use crate::i18n::{current, isolated, tr, tr_with};

/// The About line whose value is the source's own name, never a message key.
pub const SOURCE_NAME: &str = "meta:source";

/// The installed extensions; the open one's page and releases are read after it.
pub fn list() -> Request {
    let then = Then::Loaded("Extensions");
    request("extensions.list", json!({"hostId": "local"}), then)
}

#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub id: String,
    pub page: Value,
    pub releases: Value,
    pub info: bool,
    /// A newer page came while one of its fields was being edited: it is read again after.
    pub stale: bool,
    /// The offered update is being read, or why it could not be (a refusal's code).
    pub reading: bool,
    pub unread: Option<String>,
    /// What was read for it: the window asks about it.
    pub asks: Option<Value>,
    /// Its game and what comes next there (`views/next.rs`).
    pub game: Option<(String, String)>,
    configuration: Option<Transfer>,
}
impl Detail {
    pub fn read(&self) -> Vec<Request> {
        vec![
            request(
                "page.get",
                json!({"hostId":"local","extension":self.id}),
                Then::Detail(self.id.clone(), false),
            ),
            request(
                "extensions.releases",
                json!({"hostId":"local","id":self.id}),
                Then::Detail(self.id.clone(), true),
            ),
        ]
    }
    /// A releases reply. The host's stored answer does not know that the last check failed, so
    /// the reason stays until a later check worked.
    pub fn checked(&mut self, mut reply: Value) {
        let old = &mut self.releases;
        if !reply["error"].is_string()
            && old["error"].is_string()
            && reply["checked_at"] == old["checked_at"]
        {
            reply["error"] = old["error"].take();
        }
        *old = reply;
        self.unread = None;
    }
    /// The offered update, when its release can be installed. It may have no channel.
    pub fn update(&self) -> Option<&Value> {
        let update = &self.releases["update"];
        let tag = update["tag"].as_str()?;
        let mut listed = self.releases["releases"].as_array()?.iter();
        listed
            .any(|r| r["tag"] == tag && r["installable"] == true)
            .then_some(update)
    }
    fn channels(&self) -> Vec<Value> {
        let mut out = vec![];
        for c in items(self.releases.get("channels")).into_iter().take(8) {
            if c["id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && id.chars().count() <= 32)
                && c["name"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty() && name.chars().count() <= 128)
                && !out.iter().any(|old: &Value| old["id"] == c["id"])
            {
                out.push(c);
            }
        }
        out
    }
    pub fn item(&self, key: &str) -> Option<&Value> {
        let (i, j) = editor::indices(key)?;
        self.page["sections"].get(i)?["items"].get(j)
    }
    fn blocks(&self, installed: &Value) -> Vec<Block> {
        if self.info {
            let lines = [
                (tr("Version"), "version"),
                (tr("Repository"), "source_url"),
                (tr("License"), "license"),
                (tr("Build"), "method"),
                (tr("Previous version"), "previous_version"),
            ]
            .into_iter()
            .filter_map(|(label, id)| {
                let v = installed[id].as_str()?;
                Some(line(format!("meta:{id}"), label, v, Kind::Info))
            })
            .chain(
                // No key at all: installed from a pasted address.
                installed.get("store_source").map(|source| {
                    let (key, name) = if source["gone"] == true {
                        ("meta:source-gone", "sources.gone".into())
                    } else {
                        (SOURCE_NAME, text(&source["name"]))
                    };
                    line(key.into(), "extstore.source", name, Kind::Info)
                }),
            )
            .collect();
            return vec![Block {
                title: tr_with("About {name}", &[("name", &text(&installed["name"]))]),
                lines,
            }];
        }
        let mut lines = vec![];
        if let Some(v) = self.update().and_then(|u| u["version"].as_str()) {
            let v = isolated(current(), v.to_owned());
            lines.push(line(
                "ext:update".into(),
                tr_with("Update to {v}", &[("v", &v)]),
                tr("Update"),
                Kind::Action,
            ));
            lines.push(line("ext:skip".into(), tr("Skip"), "", Kind::Action));
        }
        let mut version = text(&installed["version"]);
        if let Some(name) = self
            .channels()
            .iter()
            .find(|c| c["id"] == self.releases["channel"])
            .and_then(|c| c["name"].as_str())
        {
            version.push_str(&format!(" · {name}"));
        }
        lines.push(line(
            "ext:version".into(),
            tr("Version"),
            version,
            Kind::Action,
        ));
        let mut blocks = vec![Block {
            title: tr("Version").into(),
            lines,
        }];
        if let Some((title, next)) = &self.game {
            let row = line("ext:game".into(), title, next, Kind::Action);
            let title = "extstore.type.game".into();
            blocks.insert(
                0,
                Block {
                    title,
                    lines: vec![row],
                },
            );
        }
        for (i, section) in items(self.page.get("sections")).iter().enumerate() {
            if section["surface"].as_str().is_some_and(|s| s != "panel") {
                continue;
            }
            let mut lines = vec![];
            for (j, item) in items(section.get("items")).iter().enumerate() {
                if let Some(required) = item["visible_if"]["key"].as_str() {
                    let current = self.page["sections"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|s| s["items"].as_array().into_iter().flatten())
                        .find(|r| r["id"] == required)
                        .map(editor::value);
                    if current.as_ref() != Some(&item["visible_if"]["equals"]) {
                        continue;
                    }
                }
                let k = format!("extension-field:{i}:{j}");
                let label = text(&item["label"]);
                let mut entry = match item["kind"].as_str() {
                    Some("switch") => line(k, label, "", Kind::Switch(editor::value(item) == true)),
                    Some("choice") => {
                        let selected = items(item.get("options"))
                            .into_iter()
                            .find(|o| o["value"] == editor::value(item));
                        line(
                            k,
                            label,
                            selected.map_or_else(String::new, |o| text(&o["label"])),
                            Kind::Action,
                        )
                    }
                    Some(
                        "multi" | "toggle_list" | "colour" | "path" | "slider" | "number" | "range"
                        | "list" | "text" | "secret",
                    ) => line(k, label, editor::label(item), Kind::Action),
                    Some("info") => line(k, label, text(&item["text"]), Kind::Info),
                    Some("button")
                        if item["launch"] == true
                            || (item["danger"] != true && item["confirm"].is_null()) =>
                    {
                        line(k, label, "›", Kind::Action)
                    }
                    _ => continue,
                };
                entry.enabled = item["disabled_reason"].is_null() && item["remote"] != true;
                entry.help = text(&item["disabled_reason"]);
                lines.push(entry);
            }
            if !lines.is_empty() {
                blocks.push(Block {
                    title: text(&section["title"]),
                    lines,
                });
            }
        }
        blocks.push(Block {
            title: String::new(),
            lines: vec![line(
                "extension-info".into(),
                tr("About"),
                "›",
                Kind::Action,
            )],
        });
        let mut check = line(
            "ext:refresh".into(),
            tr("Check for updates"),
            "",
            Kind::Action,
        );
        match self.releases["error"].as_str() {
            Some("rate-limited") => check.help = "ext.check.limited".into(),
            Some("unreachable") => check.help = "ext.check.unreachable".into(),
            Some(_) => check.help = "ext.check.failed".into(),
            None if self.releases["checked_at"].is_string() => check.value = tr("Checked").into(),
            None => {}
        }
        let mut maintenance = vec![
            check,
            line(
                format!("ext:on:{}", self.id),
                tr("Enabled"),
                "",
                Kind::Switch(installed["disabled"] != true),
            ),
        ];
        if installed["rollback"] == true
            || installed["previous_version"].is_string()
            || installed["can_rollback"] == true
        {
            maintenance.push(line(
                "ext:rollback".into(),
                tr("Roll back"),
                "",
                Kind::Action,
            ));
        }
        for importing in [true, false] {
            let mut row = line(
                Transfer::key(importing).into(),
                if importing {
                    tr("Import configuration")
                } else {
                    tr("Export configuration")
                },
                "",
                Kind::Action,
            );
            row.enabled = self.configuration.is_none();
            maintenance.push(row);
        }
        maintenance.push(line(
            format!("ext:rm:{}", self.id),
            tr("Remove"),
            "",
            Kind::Action,
        ));
        blocks.push(Block {
            title: tr("Maintenance").into(),
            lines: maintenance,
        });
        blocks
    }
    fn field(&self, key: &str, delta: i64) -> Option<Request> {
        let (i, j) = key.strip_prefix("extension-field:")?.split_once(':')?;
        let section = self.page["sections"].get(i.parse::<usize>().ok()?)?;
        let item = section["items"].get(j.parse::<usize>().ok()?)?;
        if item["launch"] == true || item["remote"] == true || !item["disabled_reason"].is_null() {
            return None;
        }
        let name = item["id"].as_str()?;
        let reply = Then::Detail(self.id.clone(), false);
        let value = match item["kind"].as_str()? {
            "switch" => json!(if delta == 0 {
                item["value"] != true
            } else {
                delta > 0
            }),
            "choice" => {
                let choices = item["options"].as_array()?;
                let index = choices
                    .iter()
                    .position(|o| o["value"] == editor::value(item))?;
                let next = if delta == 0 {
                    (index + 1) % choices.len()
                } else {
                    index.checked_add_signed(delta as isize)?
                };
                choices.get(next)?.get("value")?.clone()
            }
            "button" if delta == 0 && item["danger"] != true && item["confirm"].is_null() => {
                return Some(request(
                    "page.run",
                    json!({"extension":self.id,"hostId":"local","item":name}),
                    Then::Acted(key.into(), "Extensions"),
                ));
            }
            _ => return None,
        };
        let revision = section["revision"].as_str()?;
        Some(request(
            "page.set",
            json!({"hostId":"local","extension":self.id,"section":section["id"],"revision":revision,"values":{name:value}}),
            reply,
        ))
    }
}
impl Pages {
    /// Installs the offered update when the host said what it is; otherwise reads it first.
    fn start_update(&mut self) -> Option<Vec<Request>> {
        self.armed = None;
        let d = self.detail.as_mut()?;
        let update = d.update()?.clone();
        if d.reading {
            return Some(vec![]);
        }
        d.unread = None;
        let mut payload = json!({"hostId": "local", "id": d.id, "tag": update["tag"]});
        if update["agreed"].is_null() {
            d.reading = true;
            payload["testReleases"] = json!(true);
            let then = Then::UpdateRead(d.id.clone(), text(&update["tag"]));
            return Some(vec![request("extensions.inspect", payload, then)]);
        }
        payload["agreed"] = update["agreed"].clone();
        payload["confirmRunsAsUser"] = json!(true);
        let then = Then::Acted("ext:update".into(), "Extensions");
        Some(vec![request("extensions.install_release", payload, then)])
    }
    /// The answer for an update that had to be read first. Returns the failure for the log.
    pub(super) fn update_read(
        &mut self,
        id: &str,
        tag: &str,
        result: Result<Value, Value>,
    ) -> Option<String> {
        let d = self.detail.as_mut().filter(|d| d.id == id)?;
        d.reading = false;
        // Another offer came meanwhile, or none is left.
        if d.update().is_none_or(|u| u["tag"] != tag) {
            return None;
        }
        let code = crate::state::ext_store::refusal(&result);
        let summary = result.ok().map(|mut reply| reply["summary"].take());
        d.asks = summary.filter(|s| code.is_none() && s["tag"] == tag && !s["agreed"].is_null());
        if d.asks.is_some() {
            return None;
        }
        let code = code.unwrap_or_else(|| "other".into());
        d.unread = Some(code.clone());
        Some(format!("the update could not be read ({code})"))
    }
    pub fn extension_view(&self, mut blocks: Vec<Block>) -> Vec<Block> {
        if let Some(d) = &self.detail
            && let Some(e) = self.extensions.iter().flatten().find(|e| e["id"] == d.id)
        {
            blocks = d.blocks(e);
            for l in blocks.iter_mut().flat_map(|b| &mut b.lines) {
                if self.armed.as_ref() == Some(&l.key) {
                    l.value = tr("Press again to confirm").into();
                }
                if let Some(note) = self.notes.get(&l.key) {
                    l.value = note.clone();
                }
                if let Some(error) = self.errors.get(&l.key) {
                    l.help = error.clone();
                }
            }
            return blocks;
        }
        for b in &mut blocks {
            b.lines.retain(|l| !l.key.starts_with("ext:rm:"));
            for l in &mut b.lines {
                if let Some(id) = l.key.strip_prefix("ext:on:") {
                    l.key = format!("extension:{id}");
                    l.kind = Kind::Action;
                }
            }
        }
        blocks
    }
    pub fn extension_action(&mut self, key: &str, delta: i64) -> Option<Vec<Request>> {
        if let Some(id) = key.strip_prefix("extension:") {
            for importing in [true, false] {
                self.errors.remove(Transfer::key(importing));
                self.notes.remove(Transfer::key(importing));
            }
            self.detail = Some(Detail {
                id: id.into(),
                ..Default::default()
            });
            return Some(self.detail.as_ref()?.read());
        }
        if matches!(key, "ext:import-config" | "ext:export-config") {
            return Some(self.pick_configuration(key == "ext:import-config", delta));
        }
        if key == "ext:update" {
            return self.start_update();
        }
        let d = self.detail.as_ref()?;
        if key.starts_with("extension-field:") {
            return Some(d.field(key, delta).into_iter().collect());
        }
        let id = &d.id;
        let mut payload = json!({"hostId":"local","id":id});
        let mut then = Then::Detail(id.clone(), true);
        let op = match key {
            "ext:refresh" => {
                payload["refresh"] = json!(true);
                "extensions.releases"
            }
            "ext:skip" => {
                payload["version"] = d.releases["update"].get("version")?.clone();
                "extensions.skip_update"
            }
            "ext:rollback" => {
                then = Then::Acted(key.into(), "Extensions");
                "extensions.rollback"
            }
            _ if key.starts_with("channel:") => {
                let next = key.strip_prefix("channel:")?;
                if !d.channels().iter().any(|c| c["id"] == next) {
                    return None;
                }
                payload["channel"] = json!(next);
                "extensions.set_channel"
            }
            _ => return None,
        };
        if op == "extensions.rollback" && self.armed.as_deref() != Some(key) {
            self.armed = Some(key.into());
            return Some(vec![]);
        }
        self.armed = None;
        Some(vec![request(op, payload, then)])
    }
}
#[test]
fn about_names_the_store_source_or_says_it_is_gone() {
    let detail = Detail {
        info: true,
        ..Default::default()
    };
    let source = |installed: Value| {
        let lines = detail.blocks(&installed).remove(0).lines;
        lines
            .into_iter()
            .find(|l| l.key.starts_with(SOURCE_NAME))
            .map(|l| l.value)
    };
    assert_eq!(source(json!({"name":"A"})), None);
    assert_eq!(
        source(json!({"store_source":{"id":"s","name":"RecompGS"}})).as_deref(),
        Some("RecompGS")
    );
    assert_eq!(
        source(json!({"store_source":{"id":"s","gone":true}})).as_deref(),
        Some("sources.gone")
    );
}

#[test]
fn revisions_channels_and_late_detail_replies() {
    let mut p = Pages::default();
    let requests = p.press("Extensions", "extension:one");
    assert_eq!(requests[0].payload["extension"], "one");
    p.press("Extensions", "extension:two");
    p.reply(
        Then::Detail("one".into(), false),
        Ok(json!({"page":{"sections":[]}})),
    );
    assert_eq!(p.detail.as_ref().unwrap().page, Value::Null);
    p.reply(Then::Detail("two".into(),false),Ok(json!({"page":{"sections":[{"id":"input","revision":"r1","items":[{"kind":"switch","id":"swap","value":false}]}]}})));
    let write = p.press("Extensions", "extension-field:0:0");
    assert_eq!(write[0].op, "page.set");
    assert_eq!(
        write[0].payload,
        json!({"hostId":"local","extension":"two","section":"input","revision":"r1","values":{"swap":true}})
    );
    p.reply(
        Then::Detail("two".into(), true),
        Ok(json!({"channels":[{"id":"stable","name":"Stable"},{"id":"stable","name":"Stable"}]})),
    );
    assert_eq!(p.detail.as_ref().unwrap().channels().len(), 1);
    assert_eq!(
        p.press("Extensions", "channel:stable")[0].op,
        "extensions.set_channel"
    );
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    id: String,
    importing: bool,
    revision: u64,
}

impl Transfer {
    fn key(importing: bool) -> &'static str {
        if importing {
            "ext:import-config"
        } else {
            "ext:export-config"
        }
    }
}

impl Pages {
    fn pick_configuration(&mut self, importing: bool, delta: i64) -> Vec<Request> {
        let Some(d) = self.detail.as_mut().filter(|d| {
            self.extensions
                .as_ref()
                .is_some_and(|installed| installed.iter().any(|e| e["id"] == d.id))
                && !d.info
                && d.configuration.is_none()
        }) else {
            return vec![];
        };
        if delta != 0 || self.versions.is_some() {
            return vec![];
        }
        let transfer = Transfer {
            id: d.id.clone(),
            importing,
            revision: self.configuration_revision,
        };
        self.configuration_revision = self.configuration_revision.wrapping_add(1);
        d.configuration = Some(transfer.clone());
        self.errors.remove(Transfer::key(importing));
        self.notes.remove(Transfer::key(importing));
        vec![request(
            "app.pick-file",
            json!({"mode": if importing { "open" } else { "save" }}),
            Then::Configuration(transfer, false),
        )]
    }

    pub(super) fn configuration_reply(
        &mut self,
        transfer: Transfer,
        picked: bool,
        result: Result<Value, Value>,
    ) -> (Option<String>, Vec<Request>) {
        let Some(d) = self
            .detail
            .as_mut()
            .filter(|d| d.configuration.as_ref() == Some(&transfer))
        else {
            return (None, vec![]);
        };
        let key = Transfer::key(transfer.importing);
        match result {
            Ok(v) if !picked => {
                if let Some(path) = v["path"].as_str().filter(|p| !p.is_empty()) {
                    return (
                        None,
                        vec![request(
                            if transfer.importing {
                                "configuration.import"
                            } else {
                                "configuration.export"
                            },
                            json!({"id": transfer.id, "path": path}),
                            Then::Configuration(transfer, true),
                        )],
                    );
                }
                d.configuration = None;
                (None, vec![])
            }
            Ok(_) => {
                d.configuration = None;
                self.notes.insert(
                    key.into(),
                    if transfer.importing {
                        tr("Configuration imported")
                    } else {
                        tr("Configuration exported")
                    }
                    .into(),
                );
                (None, if transfer.importing { d.read() } else { vec![] })
            }
            Err(error) => {
                d.configuration = None;
                self.errors.insert(
                    key.into(),
                    if transfer.importing {
                        tr("Could not import configuration")
                    } else {
                        tr("Could not export configuration")
                    }
                    .into(),
                );
                // The picker or host error can contain the selected private path.
                let code = crate::state::launch::Failure::from_error(&error).code;
                (
                    Some(format!(
                        "configuration transfer failed ({})",
                        code.as_deref().unwrap_or("unknown")
                    )),
                    vec![],
                )
            }
        }
    }
}

#[test]
fn configuration_picker_cancels_checks_installation_and_reloads_after_import() {
    let mut p = Pages {
        extensions: Some(vec![json!({"id":"demo","name":"Demo"})]),
        ..Default::default()
    };
    p.press("Extensions", "extension:demo");
    let start = |p: &mut Pages, importing| p.press("Extensions", Transfer::key(importing));
    let pick = start(&mut p, true).remove(0);
    assert_eq!(pick.payload["mode"], "open");
    assert!(start(&mut p, false).is_empty());
    let (err, next) = p.reply(extract(pick.then), Ok(json!({"path":null})));
    assert!(err.is_none() && next.is_empty());

    let pick = start(&mut p, true).remove(0);
    let (_, mut next) = p.reply(extract(pick.then), Ok(json!({"path":"/example/config"})));
    let import = next.remove(0);
    assert_eq!(import.op, "configuration.import");
    assert_eq!(import.payload["id"], "demo");
    assert_eq!(
        p.reply(extract(import.then), Ok(json!({}))).1[0].op,
        "page.get"
    );

    let save = start(&mut p, false).remove(0);
    assert_eq!(save.payload["mode"], "save");
    let (_, mut next) = p.reply(extract(save.then), Ok(json!({"path":"/example/config"})));
    let export = next.remove(0);
    assert_eq!(export.op, "configuration.export");
    assert!(
        p.reply(
            extract(export.then),
            Err(json!({"code":"permission-denied"}))
        )
        .0
        .is_some()
    );

    let pick = start(&mut p, true).remove(0);
    p.press("Extensions", "extension:other");
    assert!(
        p.reply(extract(pick.then), Ok(json!({"path":"/example/config"})))
            .1
            .is_empty()
    );
    assert!(start(&mut p, true).is_empty());
}

#[cfg(test)]
fn extract(then: SettingsThen) -> Then {
    let SettingsThen::Page(then) = then else {
        panic!("expected page reply")
    };
    then
}
