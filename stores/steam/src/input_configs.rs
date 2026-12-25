//! The official Steam Input configurations of installed games, downloaded through the helper
//! (`workshop.fetch`) in the background after a library sync and kept where Valve keeps them:
//! `<runtime>/steamapps/workshop/content/241100/<id>/<file>`. `steam_input_layouts` reads them
//! at launch; nothing here runs on the launch path. Each id has a record beside its folder
//! (`.<id>.json`) so it is asked again at most once a day.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

const CONFIGS_APP: &str = "241100";
const REFRESH_SECS: u64 = 24 * 60 * 60;
/// Ids asked per round; the rest wait for the next sync.
const MAX_PER_ROUND: usize = 64;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Record {
    version: u32,
    checked: u64,
    #[serde(default)]
    time_updated: u64,
    /// The cached file's name in the id's folder; None when the item cannot be downloaded.
    #[serde(default)]
    file: Option<String>,
}

pub(crate) fn folder(runtime: &Path) -> PathBuf {
    runtime.join("steamapps/workshop/content").join(CONFIGS_APP)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

/// The official configuration ids of installed MyGS copies, each once (Steam-app copies
/// get theirs from Steam).
pub(crate) fn wanted(library: &crate::types::SteamLibrary) -> Vec<String> {
    let ids: BTreeSet<String> = library
        .games
        .iter()
        .filter(|game| game.installed && game.managed)
        .filter_map(|game| game.controllers.as_ref())
        .flat_map(|c| c.official_configs.iter().map(|config| config.id.clone()))
        .filter(|id| valid_id(id))
        .collect();
    ids.into_iter().collect()
}

/// A private directory, created if missing; a link in its place is refused.
fn private_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "Steam Input configuration folder is not a directory"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?,
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn record(base: &Path, id: &str) -> Option<Record> {
    let path = base.join(format!(".{id}.json"));
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?)
        .ok()
        .filter(|r: &Record| r.version == 1)
}

fn due(base: &Path, id: &str, now: u64) -> bool {
    let Some(record) = record(base, id) else {
        return true;
    };
    let file_present = record.file.as_ref().is_none_or(|file| {
        fs::symlink_metadata(base.join(id).join(file)).is_ok_and(|m| m.is_file())
    });
    !file_present || now.saturating_sub(record.checked) >= REFRESH_SECS
}

fn save_record(base: &Path, id: &str, record: &Record) -> Result<()> {
    crate::state_files::write_json(&base.join(format!(".{id}.json")), record)
}

/// Keeps one fetched configuration: the file goes in the id's folder (replacing any other),
/// then its record.
fn store(base: &Path, id: &str, fetched: &Value, now: u64) -> Result<()> {
    let filename = fetched["filename"].as_str().context("no file name")?;
    ensure!(
        !filename.is_empty()
            && filename.len() <= 128
            && !filename.starts_with('.')
            && filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._ -".contains(&b)),
        "Steam Input configuration name is not safe"
    );
    let content = fetched["content"].as_str().context("no content")?;
    ensure!(
        content.len() <= MAX_BYTES,
        "Steam Input configuration is too large"
    );
    let time_updated = fetched["time_updated"].as_u64().unwrap_or(0);
    let previous = record(base, id);
    let dir = base.join(id);
    if previous.as_ref().is_some_and(|r| {
        r.time_updated == time_updated
            && r.file.as_deref() == Some(filename)
            && fs::read(dir.join(filename)).is_ok_and(|bytes| bytes == content.as_bytes())
    }) {
        return save_record(
            base,
            id,
            &Record {
                checked: now,
                ..previous.unwrap()
            },
        );
    }
    private_directory(&dir)?;
    // Written beside the folder, then renamed in, so a launch never reads half a file.
    let mut file = tempfile::NamedTempFile::new_in(base)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(content.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(dir.join(filename))?;
    for entry in fs::read_dir(&dir)?.flatten() {
        if entry.file_name() != filename {
            let _ = fs::remove_file(entry.path());
        }
    }
    save_record(
        base,
        id,
        &Record {
            version: 1,
            checked: now,
            time_updated,
            file: Some(filename.into()),
        },
    )
}

/// Asks the helper for every due id. An item that cannot be downloaded is recorded and asked
/// again a day later; any other failure ends the round (offline, reconnecting) unrecorded.
pub(crate) async fn refresh<F, Fut>(
    runtime: &Path,
    ids: &[String],
    now: u64,
    fetch: F,
) -> Result<usize>
where
    F: Fn(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    ensure!(
        fs::symlink_metadata(runtime.join("steamapps")).is_ok_and(|m| m.is_dir()),
        "Steam core runtime has no steamapps"
    );
    let base = folder(runtime);
    private_directory(&base)?;
    let mut stored = 0;
    for id in ids
        .iter()
        .filter(|id| valid_id(id) && due(&base, id, now))
        .take(MAX_PER_ROUND)
    {
        match fetch(json!({"id": id})).await {
            Ok(fetched) => {
                store(&base, id, &fetched, now)?;
                stored += 1;
            }
            Err(error) if crate::process::error_code(&error) == Some("workshop_unavailable") => {
                let previous = record(&base, id).unwrap_or_default();
                save_record(
                    &base,
                    id,
                    &Record {
                        version: 1,
                        checked: now,
                        ..previous
                    },
                )?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(stored)
}

static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts one background round unless one is running; failures are logged, never shown.
pub(crate) fn spawn_refresh(helper: crate::process::Helper, library: &crate::types::SteamLibrary) {
    use std::sync::atomic::Ordering;
    let ids = wanted(library);
    let Ok(config) = crate::standalone::RuntimeConfig::from_env() else {
        return;
    };
    if ids.is_empty() || RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async move {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let result = refresh(&config.root, &ids, now, |payload| {
            let helper = helper.clone();
            async move { helper.call("workshop.fetch", payload).await }
        })
        .await;
        RUNNING.store(false, Ordering::Release);
        match result {
            Ok(0) => {}
            Ok(stored) => mygs_library::log::line(
                "steam",
                &format!("Steam Input configurations updated: {stored}"),
            ),
            Err(error) => mygs_library::log::line(
                "steam",
                &format!(
                    "Steam Input configurations will be fetched later: {}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            ),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const VDF: &str = "\"controller_mappings\"\n{\n}\n";

    fn runtime() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        fs::create_dir_all(runtime.join("steamapps")).unwrap();
        (dir, runtime)
    }

    fn fetched(name: &str, updated: u64) -> Value {
        json!({"id":"1","filename":name,"time_updated":updated,"content":VDF})
    }

    #[test]
    fn configurations_are_kept_where_the_launch_reads_them_and_refreshed_daily() {
        let (_dir, runtime) = runtime();
        let asked = Mutex::new(Vec::new());
        let ids = vec!["100".to_string(), "200".to_string()];
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let round = |now: u64, name: &'static str| {
            rt.block_on(refresh(&runtime, &ids, now, |payload| {
                let id = payload["id"].as_str().unwrap().to_string();
                asked.lock().unwrap().push(id.clone());
                async move {
                    if id == "200" {
                        Err(anyhow::Error::new(crate::process::HelperFailure::coded(
                            "workshop_unavailable",
                        )))
                    } else {
                        Ok(fetched(name, 5))
                    }
                }
            }))
        };
        assert_eq!(round(1_000, "a.vdf").unwrap(), 1);
        let file = folder(&runtime).join("100/a.vdf");
        assert_eq!(fs::read_to_string(&file).unwrap(), VDF);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Within a day nothing is asked again, the unavailable one included.
        round(1_000 + 3_600, "a.vdf").unwrap();
        assert_eq!(*asked.lock().unwrap(), ["100", "200"]);
        // A day later both are asked; a renamed file replaces the old one.
        round(1_000 + REFRESH_SECS, "b.vdf").unwrap();
        assert_eq!(asked.lock().unwrap().len(), 4);
        let names: Vec<_> = fs::read_dir(folder(&runtime).join("100"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["b.vdf"]);
        // A deleted file is fetched again at once.
        fs::remove_file(folder(&runtime).join("100/b.vdf")).unwrap();
        round(1_000 + REFRESH_SECS + 1, "b.vdf").unwrap();
        assert_eq!(asked.lock().unwrap().len(), 5);
    }

    #[test]
    fn a_failed_round_records_nothing_and_unsafe_answers_are_refused() {
        let (_dir, runtime) = runtime();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ids = vec!["100".to_string()];
        let offline = rt.block_on(refresh(&runtime, &ids, 1, |_| async {
            Err(anyhow::Error::new(crate::process::HelperFailure::coded(
                "steam_reconnecting",
            )))
        }));
        assert!(offline.is_err());
        assert!(due(&folder(&runtime), "100", 2));
        for name in ["../x.vdf", ".hidden", "a/b"] {
            let result = rt.block_on(refresh(&runtime, &ids, 1, |_| async move {
                Ok(fetched(name, 1))
            }));
            assert!(result.is_err(), "{name}");
        }
        assert!(!folder(&runtime).join("x.vdf").exists());
        // Ids that are not digits are never asked.
        let asked = rt.block_on(refresh(&runtime, &["../1".into()], 1, |_| async {
            panic!("asked")
        }));
        assert_eq!(asked.unwrap(), 0);
    }

    #[test]
    fn only_installed_mygs_copies_configurations_are_wanted() {
        let library: crate::types::SteamLibrary = serde_json::from_value(json!({
            "games": [
                {"app_id":"1","title":"A","installed":true,"managed":true,"controllers":{"official_configs":[
                    {"device":"xbox","id":"10"},{"device":"dualsense","id":"11"}]}},
                {"app_id":"2","title":"B","installed":false,"managed":true,"controllers":{"official_configs":[
                    {"device":"xbox","id":"20"}]}},
                {"app_id":"3","title":"C","installed":true,"managed":true,"controllers":{"official_configs":[
                    {"device":"xbox","id":"10"}]}},
                {"app_id":"4","title":"D","installed":true,"controllers":{"official_configs":[
                    {"device":"xbox","id":"40"}]}}
            ]
        }))
        .unwrap();
        assert_eq!(wanted(&library), ["10", "11"]);
    }
}
