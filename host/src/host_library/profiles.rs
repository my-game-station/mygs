//! The per-device profile store under `<profile>/clients/<uuid>/` in the Qt daemon's format
//! (legacy-host-contract 5): `client.json` `{last_seen,name}`, `games/<id>.json`
//! `{version:1,settings{},cheats{}}` and `games/<id>.patch.json`. The folder is the client id
//! as sent; files are written atomically, 0600, in 0700 folders, never through a link.
use super::files::read_beneath;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::fs::DirBuilder;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LIMIT: u64 = 1 << 20;
/// How old `client.json` gets before a request of the same device writes it again.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// A device id: an older version's UUID, or the certificate's 64-character hex
/// fingerprint. Both are path-safe; `client_dir` folds case.
fn valid_client(id: &str) -> bool {
    crate::feature::is_uuid_any_case(id)
        || (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn valid_game(id: &str) -> bool {
    super::files::hex64(id)
}

/// The device folder `<clients>/<id>` for a client id, resolving an existing folder whose name
/// matches the id case-insensitively (an exact match wins, then any case). When none exists the
/// id is kept as sent, to be created in that one case (the case the daemon writes). This is the
/// single rule the routes, `touch_client` and the launch path share, so one device never ends up
/// with two folders of different case.
pub(super) fn client_dir(clients: &Path, id: &str) -> PathBuf {
    let Ok(entries) = std::fs::read_dir(clients) else {
        return clients.join(id);
    };
    let lower = id.to_ascii_lowercase();
    let mut variants: Vec<String> = Vec::new();
    for name in entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
    {
        if name == id {
            return clients.join(name);
        }
        if name.to_ascii_lowercase() == lower {
            variants.push(name);
        }
    }
    // Several case variants and none exact: the first in sorted order, so every call agrees.
    variants.sort();
    if variants.len() > 1 {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            mygs_library::log::line(
                "host",
                &format!(
                    "myhost host: several client folders differ only in case for {id}; using {}",
                    variants[0]
                ),
            )
        });
    }
    clients.join(variants.first().map_or(id, String::as_str))
}

/// `relative` below `clients`, as a real 0700 folder chain: missing folders are created 0700,
/// a link or a non-folder anywhere refuses.
fn private_dir(clients: &Path, relative: &[&str]) -> Result<PathBuf> {
    let mut dir = clients.to_path_buf();
    let mut parts = vec![""];
    parts.extend_from_slice(relative);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            dir.push(part);
        }
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_dir(), "{} is not a folder", dir.display()),
            Err(_) => DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .with_context(|| format!("cannot create {}", dir.display()))?,
        }
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// Write `bytes` to `<dir>/<name>` atomically with mode 0600.
fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::Builder::new().prefix(".tmp-").tempfile_in(dir)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map_err(|e| e.error)?;
    Ok(())
}

/// `clients/<id>/client.json` = `{"last_seen":<UTC ISO time>,"name":<name>}`, as the daemon
/// wrote it: on a valid client request, at most once a minute unless the name changed.
/// Failures are logged, never fatal.
pub fn touch_client(clients: &Path, id: &str, name: &str) {
    if !valid_client(id) {
        return;
    }
    let folder = client_dir(clients, id);
    if touched_recently(clients, folder_name(&folder), name) {
        return;
    }
    let body = json!({"last_seen": utc_now(), "name": name}).to_string();
    let dir = private_dir(clients, &[folder_name(&folder)])
        .and_then(|dir| write_private(&dir, "client.json", body.as_bytes()));
    if let Err(e) = dir {
        mygs_library::log::line("host", &format!("myhost: cannot touch client {id}: {e:#}"));
    }
}

/// Whether `client.json` names this device and is under a minute old. A time in the future,
/// a link or an unreadable file is not recent, so it is written again.
fn touched_recently(clients: &Path, folder: &str, name: &str) -> bool {
    let relative = format!("{folder}/client.json");
    let recent = clients
        .join(&relative)
        .symlink_metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < TOUCH_EVERY));
    recent
        && read_beneath(clients, &relative, LIMIT)
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|doc| doc["name"] == name && doc["last_seen"].is_string())
}

/// The last path component (the resolved client folder name) as a `&str`.
fn folder_name(folder: &Path) -> &str {
    folder.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// The stored game profile: `Ok(None)` when there is none, an error when it cannot be read or
/// is not `{version:1, settings?{}}` (`profile-corrupt`).
pub(super) fn read_game(
    clients: &Path,
    id: &str,
    game: &str,
) -> Result<Option<Map<String, Value>>> {
    ensure!(
        valid_client(id) && valid_game(game),
        "invalid-client-or-game"
    );
    let folder = folder_name(&client_dir(clients, id)).to_owned();
    let relative = format!("{folder}/games/{game}.json");
    let Some(bytes) = read_beneath(clients, &relative, LIMIT) else {
        ensure!(
            clients.join(&relative).symlink_metadata().is_err(),
            "{relative} is not a regular file of 1 to {LIMIT} bytes"
        );
        return Ok(None);
    };
    let Ok(Value::Object(doc)) = serde_json::from_slice::<Value>(&bytes) else {
        bail!("{relative} is not a JSON object")
    };
    ensure!(
        doc.get("version") == Some(&json!(1)),
        "{relative} is not version 1"
    );
    ensure!(
        matches!(
            doc.get("settings"),
            None | Some(Value::Object(_)) | Some(Value::Null)
        ),
        "{relative} has no settings object"
    );
    Ok(Some(doc))
}

/// Store `doc` as the game profile.
pub(super) fn write_game(
    clients: &Path,
    id: &str,
    game: &str,
    doc: &Map<String, Value>,
) -> Result<()> {
    ensure!(
        valid_client(id) && valid_game(game),
        "invalid-client-or-game"
    );
    let folder = client_dir(clients, id);
    let dir = private_dir(clients, &[folder_name(&folder), "games"])?;
    write_private(
        &dir,
        &format!("{game}.json"),
        Value::Object(doc.clone()).to_string().as_bytes(),
    )
}

/// The device's own player settings for an extension, `clients/<id>/emulators/<ext>.json`
/// (`{version:1,settings{}}`): empty when there is none, an error when it cannot be read.
pub(super) fn read_emulator(clients: &Path, id: &str, ext: &str) -> Result<Map<String, Value>> {
    ensure!(mygs_extension::manifest::valid_id(ext), "invalid-extension");
    let Some(bytes) = read_client_file(clients, id, &format!("emulators/{ext}.json"))? else {
        return Ok(Map::new());
    };
    let Ok(Value::Object(doc)) = serde_json::from_slice::<Value>(&bytes) else {
        bail!("profile-corrupt")
    };
    ensure!(doc.get("version") == Some(&json!(1)), "profile-corrupt");
    match doc.get("settings") {
        Some(Value::Object(settings)) => Ok(settings.clone()),
        None | Some(Value::Null) => Ok(Map::new()),
        _ => bail!("profile-corrupt"),
    }
}

/// Store the device's player settings for an extension.
pub(super) fn write_emulator(
    clients: &Path,
    id: &str,
    ext: &str,
    settings: &Map<String, Value>,
) -> Result<()> {
    ensure!(mygs_extension::manifest::valid_id(ext), "invalid-extension");
    let doc = json!({"version": 1, "settings": settings}).to_string();
    write_client_file(
        clients,
        id,
        &["emulators"],
        &format!("{ext}.json"),
        doc.as_bytes(),
    )
}

/// Bytes of `clients/<id>/<relative>` (`Ok(None)` when absent); a link or an odd file refuses.
pub(super) fn read_client_file(
    clients: &Path,
    id: &str,
    relative: &str,
) -> Result<Option<Vec<u8>>> {
    ensure!(valid_client(id), "invalid-client");
    let relative = format!("{}/{relative}", folder_name(&client_dir(clients, id)));
    let Some(bytes) = read_beneath(clients, &relative, LIMIT) else {
        ensure!(
            clients.join(&relative).symlink_metadata().is_err(),
            "{relative} is not a regular file of 1 to {LIMIT} bytes"
        );
        return Ok(None);
    };
    Ok(Some(bytes))
}

/// Write `clients/<id>/<dirs...>/<name>` atomically, 0600, in 0700 folders, never through a link.
pub(super) fn write_client_file(
    clients: &Path,
    id: &str,
    dirs: &[&str],
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    ensure!(valid_client(id), "invalid-client");
    let folder = client_dir(clients, id);
    let mut chain = vec![folder_name(&folder)];
    chain.extend_from_slice(dirs);
    write_private(&private_dir(clients, &chain)?, name, bytes)
}

/// Remove `clients/<id>/<dirs...>/<name>`; absent is fine, a link anywhere refuses.
pub(super) fn remove_client_file(
    clients: &Path,
    id: &str,
    dirs: &[&str],
    name: &str,
) -> Result<()> {
    ensure!(valid_client(id), "invalid-client");
    let folder = folder_name(&client_dir(clients, id)).to_owned();
    let mut chain = vec![folder.as_str()];
    chain.extend_from_slice(dirs);
    let Some(dir) = resolve_beneath(clients, &chain)? else {
        return Ok(());
    };
    match std::fs::remove_file(dir.join(name)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("Cannot remove {name}"))
        }
        _ => Ok(()),
    }
}

/// Resolve `clients/<parts...>` as a real folder chain, refusing a link or non-folder anywhere.
/// `Ok(None)` when the chain does not exist yet (nothing to act on).
fn resolve_beneath(clients: &Path, parts: &[&str]) -> Result<Option<PathBuf>> {
    let mut dir = clients.to_path_buf();
    for part in parts {
        dir.push(part);
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_dir(), "{} is not a folder", dir.display()),
            Err(_) => return Ok(None),
        }
    }
    Ok(Some(dir))
}

/// UTC now as `YYYY-MM-DDTHH:MM:SSZ` (Qt's `Qt::ISODate` for a UTC time).
fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    iso_utc(secs)
}

fn iso_utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// One device's own values for one game, `clients/<id>/game-values/<game>.json`
/// (`{version:1,values{}}`), by registry key: empty when there is none, an error when it
/// cannot be read. The settings registry checks every value before it is stored.
pub fn read_game_values(clients: &Path, id: &str, game: &str) -> Result<Map<String, Value>> {
    ensure!(valid_game(game), "invalid-game");
    let Some(bytes) = read_client_file(clients, id, &format!("game-values/{game}.json"))? else {
        return Ok(Map::new());
    };
    let Ok(Value::Object(doc)) = serde_json::from_slice::<Value>(&bytes) else {
        bail!("profile-corrupt")
    };
    ensure!(doc.get("version") == Some(&json!(1)), "profile-corrupt");
    match doc.get("values") {
        Some(Value::Object(values)) => {
            let mut values = values.clone();
            values.remove("streaming.capture");
            Ok(values)
        }
        None | Some(Value::Null) => Ok(Map::new()),
        _ => bail!("profile-corrupt"),
    }
}

/// The device's full screen as its receiver listed it at its last attach,
/// `clients/<id>/screen.json` (`{version:1,screen:[w,h]}`).
pub fn device_screen(clients: &Path, id: &str) -> Option<(u32, u32)> {
    let bytes = read_client_file(clients, id, "screen.json")
        .ok()
        .flatten()?;
    let doc = serde_json::from_slice::<Value>(&bytes).ok()?;
    let side = |i: usize| {
        doc["screen"][i]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (64..=16384).contains(n))
    };
    (doc["version"] == 1).then_some(())?;
    Some((side(0)?, side(1)?))
}

/// Remember the device's full screen; written on every attach, so a changed display is seen.
pub fn remember_device_screen(clients: &Path, id: &str, (width, height): (u32, u32)) -> Result<()> {
    write_client_file(
        clients,
        id,
        &[],
        "screen.json",
        json!({"version": 1, "screen": [width, height]})
            .to_string()
            .as_bytes(),
    )
}

/// Change one device's values for one game and store them atomically; an unreadable file is
/// refused, never replaced, so a value is not lost to a bad read.
pub fn update_game_values(
    clients: &Path,
    id: &str,
    game: &str,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<Map<String, Value>> {
    // One writer at a time, so two quick changes from one device never lose either.
    static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut values = read_game_values(clients, id, game)?;
    change(&mut values);
    let doc = json!({"version": 1, "values": values}).to_string();
    write_client_file(
        clients,
        id,
        &["game-values"],
        &format!("{game}.json"),
        doc.as_bytes(),
    )?;
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_named_by_its_certificate_fingerprint_keeps_its_screen() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        let id = "a1".repeat(32);
        remember_device_screen(&clients, &id, (2412, 1080)).unwrap();
        assert_eq!(device_screen(&clients, &id), Some((2412, 1080)));
        assert_eq!(
            device_screen(&clients, &id.to_uppercase()),
            Some((2412, 1080))
        );
        for bad in [
            "a1".repeat(32)[1..].to_owned(),
            "g1".repeat(32),
            "../".repeat(21) + "a",
        ] {
            let error = remember_device_screen(&clients, &bad, (2412, 1080)).unwrap_err();
            assert_eq!(error.to_string(), "invalid-client");
        }
    }

    #[test]
    fn a_device_screen_is_kept_and_replaced_on_the_next_attach() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        let id = "FBEA1107-B8A1-9308-F214-9436AC325AC5";
        assert_eq!(device_screen(&clients, id), None);
        remember_device_screen(&clients, id, (3840, 2160)).unwrap();
        assert_eq!(device_screen(&clients, id), Some((3840, 2160)));
        remember_device_screen(&clients, id, (1920, 1080)).unwrap();
        assert_eq!(device_screen(&clients, id), Some((1920, 1080)));
        let path = clients.join(id).join("screen.json");
        std::fs::write(&path, r#"{"version":1,"screen":[0,1080]}"#).unwrap();
        assert_eq!(device_screen(&clients, id), None);
    }

    #[test]
    fn iso_utc_matches_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_761_986_788), "2025-11-01T08:46:28Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn touch_writes_a_private_client_json_and_refuses_links() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        let id = "FBEA1107-B8A1-9308-F214-9436AC325AC5";
        touch_client(&clients, id, "Phone");
        let path = clients.join(id).join("client.json");
        let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["name"], "Phone");
        assert_eq!(v.as_object().unwrap().len(), 2);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(clients.join(id))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        touch_client(&clients, "not-a-uuid", "x");
        assert_eq!(std::fs::read_dir(&clients).unwrap().count(), 1);
        // A linked client folder is never written through.
        let other = dir.path().join("elsewhere");
        std::fs::create_dir(&other).unwrap();
        let linked = "0f0e0d0c-0b0a-4908-8706-050403020100";
        std::os::unix::fs::symlink(&other, clients.join(linked)).unwrap();
        touch_client(&clients, linked, "x");
        assert!(!other.join("client.json").exists());
    }

    #[test]
    fn a_touch_within_a_minute_leaves_the_file_alone() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        let id = "FBEA1107-B8A1-9308-F214-9436AC325AC5";
        let path = clients.join(id).join("client.json");
        // The inode after a touch: every write replaces the file.
        let touch = |name: &str| {
            touch_client(&clients, id, name);
            std::fs::symlink_metadata(&path).unwrap().ino()
        };
        let set_time = |at: SystemTime| {
            std::fs::File::open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap()
        };
        let first = touch("Phone");
        assert_eq!(touch("Phone"), first);
        let renamed = touch("Tablet");
        assert_ne!(renamed, first, "a new name is written at once");
        set_time(SystemTime::now() - Duration::from_secs(61));
        let old = touch("Tablet");
        assert_ne!(old, renamed, "an old file is written again");
        set_time(SystemTime::now() + Duration::from_secs(3600));
        assert_ne!(touch("Tablet"), old, "a time in the future is not recent");
        std::fs::write(&path, b"{").unwrap();
        touch("Tablet");
        let doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(doc["name"], "Tablet", "a broken file is written again");
    }

    #[test]
    fn client_dir_resolves_an_existing_folder_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        std::fs::create_dir_all(&clients).unwrap();
        let upper = "FBEA1107-B8A1-9308-F214-9436AC325AC5";
        let lower = upper.to_ascii_lowercase();
        // No folder yet: the id is kept as sent, to be created in that one case.
        assert_eq!(client_dir(&clients, &lower), clients.join(&lower));
        // An existing upper-case folder is reused for a lower-case id (no second folder).
        std::fs::create_dir(clients.join(upper)).unwrap();
        assert_eq!(client_dir(&clients, &lower), clients.join(upper));
        assert_eq!(
            client_dir(&clients, upper),
            clients.join(upper),
            "an exact match still wins"
        );
        // read, write, touch and the launch path all land on the same existing folder.
        let game = "ab".repeat(32);
        write_game(
            &clients,
            &lower,
            &game,
            &json!({"version": 1, "settings": {"a": "1"}})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap();
        assert!(
            clients
                .join(upper)
                .join(format!("games/{game}.json"))
                .is_file()
        );
        assert_eq!(
            std::fs::read_dir(&clients).unwrap().count(),
            1,
            "nothing new created"
        );
        let read = read_game(&clients, &lower, &game).unwrap().unwrap();
        assert_eq!(read["settings"]["a"], "1");
        touch_client(&clients, &lower, "Phone");
        assert!(clients.join(upper).join("client.json").is_file());
        assert_eq!(std::fs::read_dir(&clients).unwrap().count(), 1);
    }

    #[test]
    fn client_dir_picks_the_first_sorted_variant() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        std::fs::create_dir_all(clients.join("ABCDEF00-0000-4000-8000-000000000001")).unwrap();
        std::fs::create_dir_all(clients.join("AbCdEf00-0000-4000-8000-000000000001")).unwrap();
        for _ in 0..3 {
            assert_eq!(
                client_dir(&clients, "abcdef00-0000-4000-8000-000000000001"),
                clients.join("ABCDEF00-0000-4000-8000-000000000001")
            );
        }
    }

    #[test]
    fn emulator_settings_are_private_per_device_and_refuse_links() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        std::fs::create_dir_all(&clients).unwrap();
        let id = "0f0e0d0c-0b0a-4908-8706-050403020100";
        assert!(
            read_emulator(&clients, id, "kytyps5").unwrap().is_empty(),
            "none yet"
        );
        let settings = json!({"speed": 3}).as_object().unwrap().clone();
        write_emulator(&clients, id, "kytyps5", &settings).unwrap();
        assert_eq!(read_emulator(&clients, id, "kytyps5").unwrap(), settings);
        assert!(read_emulator(&clients, id, "other").unwrap().is_empty());
        let file = clients.join(id).join("emulators/kytyps5.json");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert!(
            write_emulator(&clients, id, "../x", &settings).is_err()
                && read_emulator(&clients, id, "a/b").is_err()
        );
        std::fs::write(&file, b"{").unwrap();
        assert!(
            read_emulator(&clients, id, "kytyps5").is_err(),
            "corrupt fails"
        );
        // A linked emulators folder is never written through.
        let linked = "11112222-3333-4444-8555-666677778888";
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(clients.join(linked)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, clients.join(linked).join("emulators")).unwrap();
        assert!(write_emulator(&clients, linked, "kytyps5", &settings).is_err());
        assert!(!elsewhere.join("kytyps5.json").exists());
    }
}
