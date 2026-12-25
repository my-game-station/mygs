//! The library each device last answered with, which the app draws before any host is asked.
//! One file per device in `libraries/` beside `desktop.json`. It is only a cache: a missing,
//! damaged or oversized file is nothing kept and never keeps the settings from loading.
use super::*;
use std::collections::BTreeMap;

/// A host's reply holds at most 32 MiB; its rows as kept are a little longer.
const LIMIT: u64 = 64 << 20;
const VERSION: u64 = 1;

/// The libraries the disk did not take (it is full), kept for this run. Held around every use
/// of the files, so they are written in the order of the answers.
static UNSAVED: Mutex<BTreeMap<String, Vec<Value>>> = Mutex::new(BTreeMap::new());

#[derive(Serialize)]
struct Library<'a> {
    version: u64,
    games: &'a [Value],
}

fn folder() -> PathBuf {
    root().join("libraries")
}
fn file_name(id: &str) -> String {
    format!("{}.json", mygs_library::sha256_hex(id))
}
fn read(id: &str) -> Result<Vec<Value>> {
    let bytes = private_read(&folder().join(file_name(id)), LIMIT)?;
    let mut kept: Value = serde_json::from_slice(&bytes)?;
    match kept.get_mut("games").map(Value::take) {
        Some(Value::Array(games)) if kept["version"] == VERSION => Ok(games),
        _ => bail!("unknown version"),
    }
}
/// Writes nothing when the file already holds these games.
fn write(id: &str, games: &[Value]) -> Result<()> {
    let bytes = serde_json::to_vec(&Library {
        version: VERSION,
        games,
    })?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "the library is too large to keep"
    );
    let name = file_name(id);
    if private_read(&folder().join(&name), LIMIT).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    write_private(&folder(), &name, &bytes, false)
}

/// The library kept from a device's last answer.
pub(super) fn kept(id: &str) -> Result<Vec<Value>> {
    let unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(games) = unsaved.get(id) {
        return Ok(games.clone());
    }
    Ok(read(id).unwrap_or_else(|error| {
        let missing = error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if !missing {
            mygs_library::log::line("desktop", &format!("kept library ignored: {error:#}"));
        }
        vec![]
    }))
}

/// Keeps a device's answer for the next start. A disk that does not take it is only logged:
/// the device did answer.
pub(super) fn keep(id: &str, games: &[Value]) -> Result<()> {
    let mut unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(error) = write(id, games) {
        mygs_library::log::line("desktop", &format!("library not kept: {error:#}"));
        unsaved.insert(id.to_owned(), games.to_vec());
        return Ok(());
    }
    unsaved.remove(id);
    Ok(())
}

/// Drops the libraries of devices this `group.status` answer no longer lists. An answer that
/// does not tell the group (a refusal, a group file the host cannot read) drops nothing.
pub(super) fn keep_members(status: &Value) {
    let members: Vec<&str> = match status["group"]["members"].as_array() {
        Some(members) => members.iter().filter_map(|m| m["id"].as_str()).collect(),
        // This device is alone.
        None if status["me"].is_object() && status["group"].is_null() => vec![],
        None => return,
    };
    let mut unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    unsaved.retain(|id, _| id == "local" || members.contains(&id.as_str()));
    // Never through a link: what it holds is not ours.
    if !std::fs::symlink_metadata(folder()).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let names: Vec<String> = std::iter::once("local")
        .chain(members)
        .map(file_name)
        .collect();
    for entry in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_suffix(".json")
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
        if ours && !names.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
