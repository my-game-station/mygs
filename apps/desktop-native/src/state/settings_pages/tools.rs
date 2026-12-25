//! Compatibility overview and the version lists behind its three links.
use super::*;
use crate::i18n::{later, tr, tr_with};
const TOOLS: [(&str, &str, &str); 3] = [
    ("proton", "Proton", later("Runs Windows games on Linux.")),
    (
        "steamrt3",
        "Steam Linux Runtime",
        later("The base system Proton runs in, the same one Steam uses."),
    ),
    (
        "umu",
        "UMU",
        later("Starts games outside Steam the way Steam does."),
    ),
];

impl Pages {
    pub(super) fn overview(&self) -> Vec<Block> {
        if let Some(kind) = &self.versions {
            if kind == "older" {
                return self.compat.older();
            }
            if kind == "advanced" {
                return self.compat.advanced_blocks();
            }
            let installed = self
                .compat
                .installed(kind, self.runners.as_deref().unwrap_or_default());
            let mut lines = self.compat.available(kind, &self.releases, &installed);
            let mut blocks = if installed.is_empty() {
                self.tool_blocks()
            } else {
                vec![Block {
                    title: tr("Installed").into(),
                    lines: installed,
                }]
            };
            if lines.is_empty() {
                lines.push(line(
                    "releases".into(),
                    if self.loading_versions {
                        tr("Loading")
                    } else {
                        tr("No versions available")
                    },
                    "",
                    Kind::Info,
                ));
            }
            let title = TOOLS
                .iter()
                .find(|t| t.0 == kind)
                .map_or(tr("Available"), |t| t.1);
            blocks.push(Block {
                title: if kind == self.compat.automatic() {
                    tr("Available")
                } else {
                    title
                }
                .into(),
                lines,
            });
            return blocks;
        }
        let mut summary = Vec::new();
        let mut links = Vec::new();
        for (kind, title, description) in TOOLS {
            let installed = if kind == "proton" {
                self.compat.jobs["protonUse"]
                    .as_array()
                    .and_then(|v| v.first())
            } else {
                self.compat.jobs["installed"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|r| r["kind"] == kind)
            };
            let mut row = line(
                format!("download:{kind}"),
                title,
                installed.map_or_else(|| tr("Not installed").into(), |r| text(&r["version"])),
                if installed.is_some() {
                    Kind::Info
                } else {
                    Kind::Action
                },
            );
            if kind == "proton" && installed.is_some() {
                row.key = "default-runtime".into();
                row.kind = Kind::Action;
                row.label = tr("Proton version").into();
            }
            row.help = description.into();
            if installed.is_none()
                && let Some(job) = self.compat.active_job(kind, None)
            {
                row.value = runtime::status(job).unwrap_or_default();
                if job["state"] != "failed" {
                    row.kind = Kind::Info;
                }
            }
            summary.push(row);
            if kind == "proton" && !self.compat.families.is_empty() {
                // Every Proton family has its versions, installed or not (the default's first).
                let mut families = self.compat.families.iter().collect::<Vec<_>>();
                families.sort_by_key(|f| f["default"] != true);
                for family in families {
                    let kind = family["kind"].as_str().unwrap_or_default();
                    links.push(line(
                        format!("versions:{kind}"),
                        tr_with("{name} versions", &[("name", &text(&family["name"]))]),
                        "›",
                        Kind::Action,
                    ));
                }
                continue;
            }
            links.push(line(
                format!("versions:{kind}"),
                tr_with("{name} versions", &[("name", &title)]),
                "›",
                Kind::Action,
            ));
        }
        links.push(line(
            "tools:advanced".into(),
            tr("Advanced"),
            "›",
            Kind::Action,
        ));
        if self.compat.jobs["olderTools"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        {
            links.push(line(
                "versions:older".into(),
                tr("Older tools"),
                "›",
                Kind::Action,
            ));
        }
        vec![
            Block {
                title: tr("In use").into(),
                lines: summary,
            },
            Block {
                title: tr("Download and remove").into(),
                lines: links,
            },
        ]
    }
    pub(super) fn tool_action(&mut self, key: &str) -> Option<Vec<Request>> {
        if key == "versions:older" {
            self.versions = Some("older".into());
            return Some(vec![]);
        }
        if let Some(req) = self.compat.controls(key) {
            return Some(req);
        }
        if let Some((action, kind)) = key.split_once(':')
            && matches!(action, "download" | "versions")
        {
            let newest = action == "download";
            let kind = if kind == "proton" {
                self.compat.automatic()
            } else {
                kind
            };
            if !newest {
                self.versions = Some(kind.to_owned());
                self.loading_versions = true;
                self.releases.clear();
            }
            return Some(vec![request(
                "compatibility.runtime-releases",
                json!({"kind":kind}),
                Then::Releases(kind.into(), newest),
            )]);
        }
        let i = key.strip_prefix("install:")?.parse::<usize>().ok()?;
        Some(install(
            self.versions.as_deref()?,
            self.releases.get(i)?,
            key,
        ))
    }
    pub(super) fn released(
        &mut self,
        kind: String,
        newest: bool,
        result: Result<Value, Value>,
    ) -> (Option<String>, Vec<Request>) {
        let key = format!("download:{kind}");
        if !newest {
            if self.versions.as_ref() != Some(&kind) {
                return (None, vec![]);
            }
            self.loading_versions = false;
        }
        match result {
            Ok(v) => {
                let rows = items(v.get("releases"));
                if newest {
                    if let Some(r) = rows.first() {
                        return (None, install(&kind, r, &key));
                    }
                    self.errors.insert(key, tr("No versions available").into());
                } else {
                    self.releases = rows;
                }
                (None, vec![])
            }
            Err(e) => {
                self.errors.insert(
                    if newest { key } else { "releases".into() },
                    tr("Could not load").into(),
                );
                (Some(cause(&e)), vec![])
            }
        }
    }
}
fn install(kind: &str, r: &Value, key: &str) -> Vec<Request> {
    let Some(version) = r["version"].as_str() else {
        return vec![];
    };
    vec![request(
        "compatibility.runtime-install",
        json!({"kind":kind,"version":version}),
        Then::Acted(key.into(), "Compatibility"),
    )]
}
#[test]
fn overview_installs_newest_only_after_success_and_lists_do_not_install() {
    let mut p = Pages::default();
    for (kind, _, _) in TOOLS {
        let req = p.press("Compatibility", &format!("download:{kind}"));
        assert_eq!(req[0].op, "compatibility.runtime-releases");
        assert_eq!(req[0].payload["kind"], kind);
        let SettingsThen::Page(then) = req[0].then.clone() else {
            panic!()
        };
        let (_, next) = p.reply(
            then,
            Ok(json!({"releases":[{"version":"new"},{"version":"old"}]})),
        );
        assert_eq!(next[0].op, "compatibility.runtime-install");
        assert_eq!(next[0].payload, json!({"kind":kind,"version":"new"}));
    }
    let req = p.press("Compatibility", "versions:proton");
    let SettingsThen::Page(then) = req[0].then.clone() else {
        panic!()
    };
    assert!(
        p.reply(then, Ok(json!({"releases":[{"version":"one"}]})))
            .1
            .is_empty()
    );
    assert_eq!(
        p.press("Compatibility", "install:0")[0].payload["version"],
        "one"
    );
}
#[cfg(test)]
mod family_links {
    use super::*;
    #[test]
    fn every_proton_family_has_its_versions_link_installed_or_not() {
        let mut p = Pages::default();
        p.compat.families = vec![
            json!({"id":"ge-proton","kind":"proton","name":"GE-Proton","automatic":true}),
            json!({"id":"proton-wineland","kind":"proton-wineland","name":"Proton-Wineland","default":true}),
            json!({"id":"proton-cachyos","kind":"proton-cachyos","name":"Proton-CachyOS"}),
        ];
        let links: Vec<_> = p.overview()[1]
            .lines
            .iter()
            .map(|l| (l.key.clone(), l.label.clone()))
            .collect();
        let want = |k: &str, l: &str| (format!("versions:{k}"), format!("{l} versions"));
        assert_eq!(
            links[..3],
            [
                want("proton-wineland", "Proton-Wineland"),
                want("proton", "GE-Proton"),
                want("proton-cachyos", "Proton-CachyOS"),
            ]
        );
        let req = p.press("Compatibility", "versions:proton-cachyos");
        assert_eq!(req[0].payload["kind"], "proton-cachyos");
    }
}
