//! The host inspects, previews, and copies saves. The panel keeps only the
//! current review and sends its opaque ID on explicit confirmation.
use super::*;
use crate::i18n::{later, tr};
use crate::state::game_page::store_game_id;

type Call = (PanelThen, &'static str, Value);
pub const ROOTS: [(&str, &str); 4] = [
    ("home", later("Home folder")),
    ("config", later("Settings")),
    ("data", later("Data")),
    ("cache", later("Cache")),
];
pub const PREFIX: &str = "panel:native-saves:";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Inspect,
    Preview,
    Apply,
    Cancel,
    Status,
}

#[derive(Default)]
pub struct Migration {
    pub app: Option<String>,
    pub expanded: bool,
    pub busy: bool,
    pub inspection: Value,
    pub job: Value,
    pub error: Option<&'static str>,
    pub target: String,
    pub directories: Vec<Value>,
    pub show_files: bool,
    operation: String,
}

fn call(op: Op, name: &'static str, args: Value) -> Call {
    (PanelThen::NativeSaves(op), name, args)
}
pub fn backend(id: &Value) -> &'static str {
    if id == "hybrid" {
        tr("Steam app")
    } else {
        "MyGS"
    }
}

impl Migration {
    pub fn new(game: &Game) -> Self {
        Self {
            app: (game.host_id == "local" && game.source.eq_ignore_ascii_case("steam"))
                .then(|| store_game_id(game))
                .flatten(),
            target: "standalone".into(),
            directories: vec![json!({"root":"data","relative":""})],
            ..Default::default()
        }
    }

    pub fn active(&self) -> bool {
        matches!(self.job["state"].as_str(), Some("reviewing" | "copying"))
    }

    pub fn ready(&self) -> bool {
        self.job["state"] == "ready" && self.job["summary"].is_object()
    }

    /// Files are read, asked about or copied: Cancel is there, and the buttons before it are not.
    pub fn runs(&self) -> bool {
        self.active() || self.ready()
    }

    fn editable(&self) -> bool {
        !self.busy && !self.active() && !self.ready() && self.inspection["previous"].is_object()
    }

    pub fn can_review(&self) -> bool {
        self.editable()
            && self.inspection["clientRunning"] != true
            && !self.directories.is_empty()
            && self.directories.len() <= 16
            && self
                .directories
                .iter()
                .all(|d| d["relative"].as_str().is_some_and(|s| !s.trim().is_empty()))
    }

    pub fn edit(&mut self, index: usize, value: String) {
        if self.editable()
            && let Some(dir) = self.directories.get_mut(index)
        {
            dir["relative"] = json!(value);
        }
    }

    pub fn press(&mut self, key: &str) -> Option<Call> {
        let app = self.app.clone()?;
        if self.busy {
            return None;
        }
        let request = match key {
            "open" | "inspect" if !self.active() && !self.ready() => {
                self.expanded = true;
                if key == "open" && !self.inspection.is_null() {
                    return None;
                }
                call(
                    Op::Inspect,
                    "steam.native-saves.inspect",
                    json!({"appId":app}),
                )
            }
            "review" if self.can_review() => {
                let directories: Vec<_> = self.directories.iter().map(|d| json!({
                    "root":d["root"], "relative": d["relative"].as_str().unwrap_or_default().trim(),
                })).collect();
                self.operation.clear();
                self.job = Value::Null;
                call(
                    Op::Preview,
                    "steam.native-saves.preview",
                    json!({
                        "appId":app,"targetBackend":self.target,"directories":directories,
                    }),
                )
            }
            "files" if self.ready() => {
                self.show_files = !self.show_files;
                return None;
            }
            "confirm" if self.ready() => {
                let id = self.job["reviewId"].as_str()?;
                call(
                    Op::Apply,
                    "steam.native-saves.apply",
                    json!({"reviewId":id,"confirmed":true}),
                )
            }
            "cancel" if !self.operation.is_empty() && (self.ready() || self.active()) => call(
                Op::Cancel,
                "steam.native-saves.cancel",
                json!({"operationId":self.operation}),
            ),
            _ if self.editable() => {
                if key == "target" {
                    self.target = if self.target == "hybrid" {
                        "standalone"
                    } else {
                        "hybrid"
                    }
                    .into();
                } else if key == "add" && self.directories.len() < 16 {
                    self.directories.push(json!({"root":"data","relative":""}));
                } else if let Some(i) =
                    index(key, "remove:").filter(|i| *i < self.directories.len())
                {
                    self.directories.remove(i);
                } else if let Some(i) = index(key, "root:")
                    && let Some(dir) = self.directories.get_mut(i)
                {
                    let next = ROOTS
                        .iter()
                        .position(|(id, _)| dir["root"] == *id)
                        .map_or(0, |i| (i + 1) % ROOTS.len());
                    dir["root"] = json!(ROOTS[next].0);
                }
                return None;
            }
            _ => return None,
        };
        self.busy = true;
        self.error = None;
        Some(request)
    }

    pub fn polling(&self) -> bool {
        self.active() && !self.busy
    }

    pub fn poll(&mut self) -> Option<Call> {
        if !self.polling() {
            return None;
        }
        Some(self.status())
    }

    fn status(&mut self) -> Call {
        self.busy = true;
        call(
            Op::Status,
            "steam.native-saves.status",
            json!({"operationId":self.operation}),
        )
    }

    pub fn reply(&mut self, op: Op, result: Result<Value, Value>) -> Option<Call> {
        self.busy = false;
        let Some(value) = result.ok().filter(|value| value["ok"] != false) else {
            self.error = Some(match op {
                Op::Inspect => tr("Could not read the saves"),
                Op::Preview => tr("Could not check the saves"),
                Op::Apply => tr("Could not move the saves"),
                Op::Cancel => tr("Could not cancel the move"),
                Op::Status => tr("Could not check the move"),
            });
            return None;
        };
        self.error = None;
        match op {
            Op::Inspect => {
                if self.operation.is_empty() {
                    let previous = &value["previous"];
                    self.target = if previous["backend"] == "standalone" {
                        "hybrid"
                    } else {
                        "standalone"
                    }
                    .into();
                    if let Some(dirs) = previous["directories"]
                        .as_array()
                        .filter(|d| !d.is_empty() && d.len() <= 16)
                    {
                        self.directories.clone_from(dirs);
                    }
                }
                self.inspection = value;
            }
            Op::Preview | Op::Apply => {
                let Some(id) = value["operationId"].as_str().filter(|id| !id.is_empty()) else {
                    self.error = Some(tr("Could not check the move"));
                    return None;
                };
                self.operation = id.into();
                self.job =
                    json!({"state": if op == Op::Preview { "reviewing" } else { "copying" }});
                self.show_files = false;
                return Some(self.status());
            }
            Op::Cancel => {
                self.job = json!({"state":"reviewing"});
                return Some(self.status());
            }
            Op::Status => {
                if value["operationId"] == self.operation {
                    if value["state"] == "failed" || value["error"].is_string() {
                        self.error = Some(tr("Could not move the saves"));
                    }
                    self.job = value;
                }
            }
        }
        None
    }

    pub fn controls(&self) -> Vec<String> {
        if self.app.is_none() {
            return vec![];
        }
        if self.ready() {
            return ["files", "cancel", "confirm"].map(str::to_owned).to_vec();
        }
        if self.active() {
            return vec!["cancel".into()];
        }
        let mut keys = vec!["open".into()];
        if self.expanded {
            keys.push("inspect".into());
            if self.inspection["previous"].is_object() {
                keys.push("target".into());
                for i in 0..self.directories.len() {
                    keys.extend([
                        format!("root:{i}"),
                        format!("input:{i}"),
                        format!("remove:{i}"),
                    ]);
                }
                if self.directories.len() < 16 {
                    keys.push("add".into());
                }
                if self.can_review() {
                    keys.push("review".into());
                }
            }
        }
        keys
    }
}

pub fn index(key: &str, kind: &str) -> Option<usize> {
    key.strip_prefix(kind)?.parse().ok()
}

#[test]
fn migration_requires_review_id_and_refreshes_status_through_apply() {
    let mut saves = Migration {
        app: Some("42".into()),
        ..Default::default()
    };
    assert!(saves.press("confirm").is_none());
    assert_eq!(saves.press("open").unwrap().1, "steam.native-saves.inspect");
    saves.reply(
        Op::Inspect,
        Ok(json!({"previous":{"backend":"hybrid","directories":[
            {"root":"data","relative":"Game/saves"}
        ]}})),
    );
    let (_, action, args) = saves.press("review").unwrap();
    assert_eq!(action, "steam.native-saves.preview");
    assert_eq!(args["directories"][0]["relative"], "Game/saves");
    assert_eq!(
        saves
            .reply(Op::Preview, Ok(json!({"operationId":"reviewing"})))
            .unwrap()
            .1,
        "steam.native-saves.status"
    );
    saves.reply(
        Op::Status,
        Ok(json!({"operationId":"reviewing","state":"ready","reviewId":"review","summary":{}})),
    );
    assert_eq!(
        saves.press("confirm").unwrap().2,
        json!({"reviewId":"review","confirmed":true})
    );
    assert_eq!(
        saves
            .reply(Op::Apply, Ok(json!({"operationId":"copy"})))
            .unwrap()
            .2["operationId"],
        "copy"
    );
    saves.reply(
        Op::Status,
        Ok(json!({"operationId":"copy","state":"completed"})),
    );
    assert!(!saves.active());
}
