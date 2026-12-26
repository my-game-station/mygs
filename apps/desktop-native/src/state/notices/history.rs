//! The desktop's local notification history. Only host rows can remain pinned.
//! Restore never replays a banner or an action.
use super::*;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 500_000;
const FILE: &str = "notifications.json";

#[derive(Debug)]
pub struct History {
    directory: PathBuf,
    last: Vec<Toast>,
}

fn action(value: &Action) -> Option<Value> {
    let (kind, target) = match value {
        Action::OpenGame(id) => ("open_game", json!(id)),
        Action::OpenJob(id) => ("open_job", json!(id)),
        Action::ExtensionUpdate {
            id,
            version,
            tag,
            agreed,
        } => (
            "extension_update",
            json!({"id":id,"version":version,"tag":tag,"agreed":agreed}),
        ),
        Action::JoinControllers { host_id, instance } => (
            "join_controllers",
            json!({"hostId":host_id,"instance":instance}),
        ),
        Action::TryController { game, kind } => {
            ("try_controller", json!({"game":game,"kind":kind}))
        }
        // Join decisions must be refreshed by the host. Never persist a
        // request or a URL that could become an executable action.
        _ => return None,
    };
    Some(json!({"kind":kind,"target":target}))
}

fn about(value: &About) -> Value {
    match value {
        About::Game(id) => json!({"game": id}),
        About::Extension(id) => json!({"extension": id}),
        About::Device => json!({"device": true}),
    }
}

fn read_about(value: &Value) -> Option<About> {
    let id = |field: &str| word(&value[field], 256);
    if value["device"] == true {
        return Some(About::Device);
    }
    let extension = || id("extension").map(About::Extension);
    id("game").map(About::Game).or_else(extension)
}

fn encode(items: &[Toast]) -> Vec<u8> {
    let rows: Vec<_> = items
        .iter()
        // A question is read from its host again, and MyGS's own update is told of again.
        .filter(|item| !item.is_ask() && !matches!(item.action, Some(Action::AppUpdate(_))))
        .take(100)
        .map(|item| {
            let severity = match item.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            json!({"id":item.id,"hostId":item.host_id,"time":item.time,
            "message":safe_message(&item.message),"count":item.count,"severity":severity,
            "kind":if item.kind==Kind::NeedsOwner{"needs_owner"}else{"event"},
            "action":item.action.as_ref().and_then(action),
            "about":item.about.as_ref().map(about)})
        })
        .collect();
    json!({"version":1,"items":rows}).to_string().into_bytes()
}

fn decode(data: &[u8]) -> Vec<Toast> {
    if data.len() as u64 > LIMIT {
        return vec![];
    }
    let Ok(value) = serde_json::from_slice::<Value>(data) else {
        return vec![];
    };
    let rows = if value["version"] == 1 {
        &value["items"]
    } else {
        &value
    };
    let mut seen = std::collections::HashSet::new();
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let id = word(&v["id"], 256)?;
            let time = v["time"].as_f64().filter(|t| t.abs() <= 8.64e15)?;
            let message = safe_message(v["message"].as_str()?);
            if message.is_empty() || !seen.insert(id.clone()) {
                return None;
            }
            let host_id = word(&v["hostId"], 128);
            let kind = if host_id.is_some() && (v["kind"] == "needs_owner" || v["pinned"] == true) {
                Kind::NeedsOwner
            } else {
                Kind::Event
            };
            let severity = match v["severity"].as_str().or(v["kind"].as_str()) {
                Some("error") => Severity::Error,
                Some("warning") => Severity::Warning,
                _ => Severity::Info,
            };
            Some(Toast {
                id,
                time,
                message,
                kind,
                severity,
                host_id,
                count: v["count"].as_u64().unwrap_or(1).clamp(1, u32::MAX as u64) as u32,
                action: host_action(&v["action"]).filter(|a| action(a).is_some()),
                about: read_about(&v["about"]),
            })
        })
        .take(100)
        .collect()
}

fn directory(root: &Path) -> io::Result<PathBuf> {
    let path = root.join("notice-history");
    for dir in [root, path.as_path()] {
        if !dir.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(path)
}

impl History {
    pub fn open(root: &Path, banners: &mut Banners) -> io::Result<Self> {
        let directory = directory(root)?;
        let path = directory.join(FILE);
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut data = Vec::new();
            fs::File::open(path)?
                .take(LIMIT + 1)
                .read_to_end(&mut data)?;
            banners.restore(decode(&data));
        }
        Ok(Self {
            directory,
            last: banners.items.clone(),
        })
    }

    pub fn sync(&mut self, items: &[Toast]) -> io::Result<()> {
        if self.last == items {
            return Ok(());
        }
        let data = encode(items);
        if data.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let path = self.directory.join(FILE);
        if !self.directory.symlink_metadata()?.is_dir()
            || path.symlink_metadata().is_ok_and(|m| !m.is_file())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let temp = self.directory.join(format!(".new-{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let result = file.write_all(&data).and_then(|_| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        self.last = items.to_vec();
        Ok(())
    }
}

pub(super) fn redact_fields(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(pos) = rest.find(['=', ':']) {
        let left = rest[..pos].trim_end().trim_end_matches(['"', '\'']);
        let key = left
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .next()
            .unwrap_or_default();
        if !matches!(
            key.to_ascii_lowercase().as_str(),
            "token"
                | "access_token"
                | "refresh_token"
                | "password"
                | "authorization"
                | "secret"
                | "apikey"
                | "api_key"
                | "api-key"
        ) {
            out.push_str(&rest[..=pos]);
            rest = &rest[pos + 1..];
            continue;
        }
        out.push_str(left);
        out.push_str("=[redacted]");
        rest = rest[pos + 1..].trim_start();
        if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            rest = rest[1..].split_once(quote).map_or("", |(_, tail)| tail);
        } else {
            if rest
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("bearer "))
            {
                rest = &rest[7..];
            }
            rest = &rest[rest
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '}'))
                .unwrap_or(rest.len())..];
        }
    }
    out.push_str(rest);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_history_restores_silently_and_does_not_reuse_ids() {
        let root = tempfile::tempdir().unwrap();
        let mut banners = Banners::default();
        let mut history = History::open(root.path(), &mut banners).unwrap();
        banners.add(
            "Finished",
            Severity::Info,
            Some(Action::OpenJob("job".into())),
            Duration::ZERO,
            false,
        );
        history.sync(&banners.items).unwrap();
        let mut restored = Banners::default();
        History::open(root.path(), &mut restored).unwrap();
        assert!(restored.visible().is_empty());
        assert_eq!(restored.items[0].action, banners.items[0].action);
        assert_eq!(
            restored
                .add("New", Severity::Info, None, Duration::ZERO, false)
                .as_deref(),
            Some("local-2")
        );
        let path = history.directory.join(FILE);
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(root.path(), path).unwrap();
        assert!(history.sync(&[]).is_err());
        assert!(History::open(root.path(), &mut restored).is_err());
    }

    #[test]
    fn controller_invites_survive_restart_until_the_host_withdraws_them() {
        let mut banners = Banners::default();
        let invite = json!({"id":"invite","kind":"event","title":"Join","action":{"kind":"join_controllers","target":{"hostId":"deck","instance":"game-1"}}});
        banners.add_host(&invite, true, 1., Duration::ZERO, false);
        let mut again = Banners::default();
        again.restore(decode(&encode(&banners.items)));
        assert_eq!(again.items, banners.items);
        assert!(again.visible().is_empty());
        again.sync_host(&[], 2., Duration::ZERO, false);
        assert!(again.items.is_empty());
    }

    #[test]
    fn an_update_keeps_what_was_agreed_and_an_old_one_has_none() {
        let offer = |agreed: Value| {
            let target = json!({"id":"port","tag":"v2","version":"2","agreed":agreed});
            let action = json!({"kind":"extension_update","target":target});
            let row = json!({"id":"x","kind":"event","title":"Update","action":action});
            let mut banners = Banners::default();
            banners.add_host(&row, false, 1., Duration::ZERO, false);
            banners.items
        };
        let known = offer(json!({"any":["thing",1,null]}));
        assert!(matches!(
            &known[0].action,
            Some(Action::ExtensionUpdate {
                agreed: Some(_),
                ..
            })
        ));
        assert_eq!(decode(&encode(&known)), known);
        // Saved before the host gave its word: the entry stays and installs nothing.
        let mut old: Value = serde_json::from_slice(&encode(&known)).unwrap();
        let target = old["items"][0]["action"]["target"].as_object_mut().unwrap();
        target.remove("agreed").unwrap();
        target.insert("prerelease".into(), json!(true));
        assert_eq!(decode(old.to_string().as_bytes()), offer(json!(null)));
    }

    #[test]
    fn damaged_duplicates_and_local_pins_are_ignored() {
        let old = json!([{"id":"a","message":"OK","time":0,"pinned":true},{"id":"a","message":"Again","time":1},{"time":0},{"id":"b","message":"Bad","time":9e16}]);
        let rows = decode(old.to_string().as_bytes());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, Kind::Event);
        assert!(decode(b"bad").is_empty());
        assert!(decode(&vec![0; 500001]).is_empty());
    }
}
