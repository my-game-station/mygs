//! Versions are identified by family and version, not their index on a
//! changing release list. A completed download moves to Installed.
use super::super::downloads::format_bytes;
use super::*;
use crate::i18n::{later, tr, tr_with};
/// The key of what the version for new games says of itself.
pub const IN_USE: &str = "compat.defaultTag";
pub fn status(job: &Value) -> Option<String> {
    let percent = job["progress"].as_f64().map(f64::round);
    let with = |word: &'static str, share: &'static str| match percent {
        Some(n) => tr_with(share, &[("n", &n)]),
        None => tr(word).into(),
    };
    let message = job["message"].as_str().filter(|m| !m.is_empty());
    Some(match job["state"].as_str()? {
        "queued" => tr("Waiting").into(),
        "running" => with(later("Downloading"), later("Downloading · {n}%")),
        "paused"
            if job["manual_paused"] != true
                && items(job.get("pause_reasons")).is_empty()
                && message.is_some() =>
        {
            message?.into()
        }
        "paused" => with(later("Paused"), later("Paused · {n}%")),
        "failed" => message.unwrap_or(tr("Download failed")).into(),
        _ => return None,
    })
}
fn version(j: &Value) -> &str {
    j["version"]
        .as_str()
        .or_else(|| j["app_name"].as_str()?.split_once(' ').map(|p| p.1))
        .unwrap_or_default()
}
fn family(j: &Value) -> &str {
    j["package_kind"]
        .as_str()
        .or_else(|| j["app_name"].as_str()?.split_once(' ').map(|p| p.0))
        .unwrap_or_default()
}
/// "2026-12-20", with a time behind it or not, as "20 Dec 2026".
pub(crate) fn plain_date(stored: &str) -> Option<String> {
    let mut date = stored.get(..10)?.split('-');
    let year = date.next()?.parse::<u32>().ok()?;
    let month = date.next()?.parse::<usize>().ok()?.checked_sub(1)?;
    let day = date.next()?.parse::<u32>().ok()?;
    let months = [
        tr("Jan"),
        tr("Feb"),
        tr("Mar"),
        tr("Apr"),
        tr("May"),
        tr("Jun"),
        tr("Jul"),
        tr("Aug"),
        tr("Sep"),
        tr("Oct"),
        tr("Nov"),
        tr("Dec"),
    ];
    let short = months.get(month)?;
    Some(format!("{day} {short} {year}"))
}
fn release_meta(r: &Value) -> String {
    let size = r["size"]
        .as_f64()
        .filter(|n| *n > 0.)
        .map(format_bytes)
        .unwrap_or_else(|| tr("Size unknown").into());
    let date = || plain_date(r["published"].as_str()?);
    date().map_or_else(|| size.clone(), |date| format!("{date} · {size}"))
}
impl compat::Compatibility {
    pub fn active_job(&self, kind: &str, v: Option<&str>) -> Option<&Value> {
        self.jobs["jobs"]
            .as_array()?
            .iter()
            .filter(|j| {
                family(j) == kind && v.is_none_or(|v| v == version(j)) && status(j).is_some()
            })
            .min_by_key(|j| j["state"] == "failed")
    }
    pub fn installed(&self, kind: &str, runners: &[Value]) -> Vec<Line> {
        let proton = items(self.jobs.get("protonUse"));
        let automatic = self.automatic();
        let used = proton
            .iter()
            .filter(|r| r["kind"].as_str().unwrap_or(automatic) == kind)
            .collect::<Vec<_>>();
        let family = self
            .families
            .iter()
            .find(|f| f["id"] == self.config["family"])
            .and_then(|f| f["kind"].as_str())
            .unwrap_or(automatic);
        let pinned = runners
            .iter()
            .find(|r| r["path"].is_string() && r["path"] == self.config["version"])
            .and_then(|r| r["version"].as_str());
        let current = used
            .iter()
            .position(|r| Some(version(r)) == pinned)
            .unwrap_or(0);
        used.into_iter()
            .enumerate()
            .map(|(i, r)| {
                let default = i == current && family == kind;
                let games = r["games"].as_u64().unwrap_or_default();
                // A version games use is removable too: its pins fall back to Default.
                let remove = !default && r["id"].is_string();
                let size = format_bytes(r["bytes"].as_f64().unwrap_or_default());
                let count =
                    crate::i18n::count(games as usize, "Used by 1 game", "Used by {n} games");
                let mut row = line(
                    if remove {
                        format!("tool:rm:{}", text(&r["id"]))
                    } else {
                        format!("used:{}", text(&r["id"]))
                    },
                    version(r),
                    if remove { tr("Remove") } else { "" },
                    if remove { Kind::Action } else { Kind::Info },
                );
                row.help = if default {
                    IN_USE.into()
                } else {
                    format!("{size} · {count}")
                };
                row
            })
            .collect()
    }
    pub fn available(&self, kind: &str, releases: &[Value], installed: &[Line]) -> Vec<Line> {
        let mut rows = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut push = |v: &str, index: Option<usize>| {
            if v.is_empty() || installed.iter().any(|r| r.label == v) || !seen.insert(v.to_owned())
            {
                return;
            }
            let job = self.active_job(kind, Some(v));
            if let Some(j) = job.filter(|j| j["state"] != "failed")
                && let Some(id) = j["id"].as_str()
            {
                let (op, name) = if j["state"] == "paused" {
                    ("resume", tr("Resume"))
                } else {
                    ("pause", tr("Pause"))
                };
                let mut entry = line(format!("{op}:{id}"), v, name, Kind::Action);
                entry.help = status(j).unwrap_or_default();
                rows.push(entry);
                rows.push(line(format!("cancel:{id}"), v, tr("Cancel"), Kind::Action));
            } else if let Some(i) = index {
                let mut r = line(format!("install:{i}"), v, tr("Download"), Kind::Action);
                r.help = job
                    .and_then(status)
                    .unwrap_or_else(|| release_meta(&releases[i]));
                rows.push(r);
            }
        };
        for (i, r) in releases.iter().enumerate() {
            push(version(r), Some(i));
        }
        for j in items(self.jobs.get("jobs"))
            .iter()
            .filter(|j| family(j) == kind)
        {
            push(version(j), None);
        }
        rows
    }
}
impl Pages {
    pub fn runtime_version(&self, key: &str) -> Option<String> {
        let (op, id) = key.split_once(':')?;
        if !matches!(op, "pause" | "resume" | "cancel") {
            return None;
        }
        self.compat.jobs["jobs"]
            .as_array()?
            .iter()
            .find(|j| j["id"] == id)
            .map(|j| version(j).into())
    }
    pub fn runtime_target(&self, version: &str) -> Option<String> {
        self.overview()
            .into_iter()
            .flat_map(|b| b.lines)
            .find(|l| l.label == version)
            .map(|l| l.key)
    }
}
#[test]
fn protected_versions_and_jobs_keep_one_row_per_release() {
    let c = compat::Compatibility {
        jobs: json!({"protonUse":[{"id":"a","version":"A","games":0},{"id":"b","version":"B","games":1},{"id":"c","version":"C","games":0}],"jobs":[{"id":"p","state":"paused","app_name":"proton D","message":"No space"},{"id":"f","state":"failed","app_name":"proton E"}]}),
        ..Default::default()
    };
    let used = c.installed("proton", &[]);
    assert_eq!(
        used.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["used:a", "tool:rm:b", "tool:rm:c"],
        "only the default is kept; a used version can be removed"
    );
    let rows = c.available(
        "proton",
        &[
            json!({"version":"A"}),
            json!({"version":"D"}),
            json!({"version":"E"}),
            json!({"version":"F","published":"2026-10-14","size":0}),
        ],
        &used,
    );
    assert_eq!(rows[0].help, "No space");
    assert_eq!(rows[1].value, "Cancel");
    assert_eq!(rows[2].value, "Download");
    assert_eq!(rows[3].help, "14 Oct 2026 · Size unknown");
    assert_eq!(
        status(&json!({"state":"running","progress":37})).unwrap(),
        "Downloading · 37%"
    );
}
