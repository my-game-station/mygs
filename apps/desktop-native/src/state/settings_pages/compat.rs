//! Compatibility reads are independent. Do not save an incomplete config if
//! one of the reads failed. Host storage removal requires explicit confirmation.
use super::*;
use crate::i18n::tr;
#[derive(Clone, Debug, Default)]
pub struct Compatibility {
    pub config: Value,
    pub jobs: Value,
    pub families: Vec<Value>,
    pub storage: Vec<Value>,
}
pub fn jobs() -> Request {
    request(
        "compatibility.runtime-jobs",
        json!({}),
        Then::Compat("jobs"),
    )
}
pub fn config() -> Request {
    request(
        "compatibility.config.get",
        json!({}),
        Then::Compat("config"),
    )
}
pub fn advanced() -> Vec<Request> {
    vec![request(
        "compatibility.storage",
        json!({}),
        Then::Compat("storage"),
    )]
}
impl Compatibility {
    /// The kind of the family new games use when nothing else is chosen (`default` in
    /// families.toml), else the one older settings called Automatic.
    pub fn automatic(&self) -> &str {
        self.families
            .iter()
            .find(|f| f["default"] == true)
            .or_else(|| self.families.iter().find(|f| f["automatic"] == true))
            .and_then(|f| f["kind"].as_str())
            .unwrap_or("proton")
    }
    pub fn accept(&mut self, part: &str, v: Value) {
        match part {
            "storage" => self.storage = items(v.get("items")),
            "jobs" => self.jobs = v,
            "config" => self.config = v,
            _ => {}
        }
    }
    pub fn older(&self) -> Vec<Block> {
        let lines = items(self.jobs.get("olderTools"))
            .iter()
            .map(|tool| {
                let can_remove = tool["defaultUses"] == false
                    && tool["gameIds"].as_array().is_some_and(Vec::is_empty);
                let family = match tool["kind"].as_str() {
                    Some("wine") => "Wine-GE",
                    Some("dxvk") => "DXVK",
                    _ => "VKD3D",
                };
                let op = if tool["component"] == true {
                    "component"
                } else {
                    "tool"
                };
                line(
                    format!("{op}:rm:{}", text(&tool["id"])),
                    format!("{family} {}", text(&tool["version"])),
                    super::super::downloads::format_bytes(
                        tool["bytes"].as_f64().unwrap_or_default(),
                    ),
                    if can_remove { Kind::Action } else { Kind::Info },
                )
            })
            .collect();
        vec![Block {
            title: tr("Older tools").into(),
            lines,
        }]
    }
    pub fn advanced_blocks(&self) -> Vec<Block> {
        let mut blocks = Vec::new();
        let mut lines = vec![line(
            "exec:umu".into(),
            tr("UMU executable"),
            self.config["umuExecutable"]
                .as_str()
                .unwrap_or(tr("Automatic")),
            Kind::Action,
        )];
        if self.config["umuExecutable"].is_string() {
            lines.push(line(
                "exec:reset".into(),
                tr("Reset UMU executable"),
                "",
                Kind::Action,
            ));
        }
        for (i, path) in items(self.config.get("customRunnerPaths"))
            .iter()
            .enumerate()
        {
            lines.push(line(
                format!("exec:remove:{i}"),
                path.as_str()
                    .unwrap_or_default()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default(),
                tr("Remove"),
                Kind::Action,
            ));
        }
        lines.push(line(
            "exec:add".into(),
            tr("Add executable"),
            "›",
            Kind::Action,
        ));
        for l in &mut lines {
            l.enabled = self.config.is_object();
        }
        blocks.push(Block {
            title: tr("Custom executables").into(),
            lines,
        });
        let mut lines: Vec<_> = self
            .storage
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let title = match item["kind"].as_str() {
                    Some("download-cache") => tr("Cached download"),
                    Some("removal-leftovers") => tr("Removal leftovers"),
                    Some("staging") => tr("Staged files"),
                    _ => tr("Retained files"),
                };
                line(
                    format!("storage:{}", text(&item["id"])),
                    format!("{title} {}", i + 1),
                    text(&item["reason"]),
                    if item["canRemove"] == true {
                        Kind::Action
                    } else {
                        Kind::Info
                    },
                )
            })
            .collect();
        if lines.is_empty() {
            lines.push(line("empty".into(), "storage.none", "", Kind::Info));
        }
        lines.push(line(
            "refresh-storage".into(),
            "storage.refresh",
            "›",
            Kind::Action,
        ));
        blocks.push(Block {
            title: "storage.stored".into(),
            lines,
        });
        blocks
    }
    pub fn save_path(&self, key: &str, path: Option<&str>) -> Option<Request> {
        if !self.config.is_object() {
            return None;
        }
        let mut config = self.config.clone();
        match key {
            "exec:umu" => config["umuExecutable"] = json!(path?),
            "exec:reset" => config["umuExecutable"] = Value::Null,
            _ => {
                let paths = config["customRunnerPaths"].as_array_mut()?;
                if key == "exec:add" {
                    let v = json!(path?);
                    if paths.contains(&v) {
                        return None;
                    }
                    paths.push(v);
                } else {
                    let at = key.strip_prefix("exec:remove:")?.parse::<usize>().ok()?;
                    paths.get(at)?;
                    paths.remove(at);
                }
            }
        }
        Some(request(
            "compatibility.config.save",
            json!({"config":config}),
            Then::Compat("config"),
        ))
    }
    pub fn controls(&self, key: &str) -> Option<Vec<Request>> {
        if key == "refresh-storage" {
            return Some(advanced());
        }
        if key.starts_with("exec:") {
            return Some(if matches!(key, "exec:umu" | "exec:add") {
                vec![request(
                    "app.pick-file",
                    json!({"mode":"open"}),
                    Then::Executable(key.into()),
                )]
            } else {
                self.save_path(key, None).into_iter().collect()
            });
        }
        let (action, id) = key.split_once(':')?;
        let op = match action {
            "pause" => "compatibility.runtime-pause",
            "resume" => "compatibility.runtime-resume",
            "cancel" => "compatibility.runtime-cancel",
            _ => return None,
        };
        Some(vec![request(
            op,
            json!({"jobId":id}),
            Then::Acted(key.into(), "Compatibility"),
        )])
    }
}
#[test]
fn executable_configuration_preserves_other_fields_and_in_use_older_tools_stay() {
    let mut c = Compatibility::default();
    assert!(c.save_path("exec:umu", Some("/umu")).is_none());
    c.accept(
        "config",
        json!({"customRunnerPaths":["/one"],"version":"latest"}),
    );
    assert!(c.save_path("exec:add", Some("/one")).is_none());
    let saved = c.save_path("exec:add", Some("/two")).unwrap();
    assert_eq!(
        saved.payload["config"],
        json!({"customRunnerPaths":["/one","/two"],"version":"latest"})
    );
    c.accept("jobs",json!({"olderTools":[{"id":"old","kind":"wine","gameIds":["x"],"defaultUses":false}],"jobs":[{"id":"job","version":"fixture","state":"paused","package_kind":"proton"}]}));
    assert_eq!(c.older()[0].lines[0].kind, Kind::Info);
    assert_eq!(c.available("proton", &[], &[])[0].key, "resume:job");
    assert_eq!(
        c.controls("resume:job").unwrap()[0].payload,
        json!({"jobId":"job"})
    );
}
