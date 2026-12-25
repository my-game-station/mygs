//! Tests that need a process of their own: the app state and the home folder are read once per
//! process, and an AppImage install is known by the running program's path.
use super::*;

/// Runs test `name` in a child with a fresh home, as the copy an AppImage of build `old` keeps
/// there. In that child: the fixture's folder (`home`, `config`, `data`, `run`).
fn alone(name: &str) -> Option<PathBuf> {
    const FLAG: &str = "MYGS_ALONE_TEST";
    if let Some(root) = std::env::var_os(FLAG) {
        return Some(root.into());
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for folder in ["home", "config", "data", "run"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    std::fs::set_permissions(root.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let program = root.join("home/.local/opt/mygs-appimage/old/mygs");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    let test = std::env::current_exe().unwrap();
    std::fs::hard_link(&test, &program)
        .or_else(|_| std::fs::copy(&test, &program).map(|_| ()))
        .unwrap();
    let output = std::process::Command::new(program)
        .args(["--exact", &format!("bridge::tests::alone::{name}")])
        .args(["--nocapture", "--include-ignored"])
        .env(FLAG, &root)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("MYGS_SYSTEMCTL", "")
        .env_remove("MYGS_INSTANCE")
        .env_remove("MYGS_PROFILE_DIR")
        .env_remove("MYGS_LAUNCHER_WRAPPER")
        .env_remove("APPIMAGE")
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    println!("{text}");
    None
}

fn put(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}
/// `count` library rows of about 2 KB, as a host lists them.
fn rows(host: &str, count: usize, title: &str) -> Vec<Value> {
    (0..count)
        .map(|n| {
            json!({"id": format!("{n:064x}"), "title": format!("{title} {n}"), "source": "steam",
                "description": "d".repeat(900), "info": {"summary": "s".repeat(900)},
                "hostId": host, "online": true})
        })
        .collect()
}
/// `desktop.json` with settings that are not the defaults.
fn settings_file() -> Vec<u8> {
    let mut settings = default_settings();
    settings["soundVolume"] = json!(37);
    settings["receiver"]["windowed"] = json!(true);
    settings["playFirst"] = json!(["steam"]);
    serde_json::to_vec_pretty(&json!({"settings": settings})).unwrap()
}
async fn library(payload: Value) -> Vec<Value> {
    let reply = dispatch("library".into(), payload).await.unwrap();
    reply["games"].as_array().unwrap().clone()
}
async fn cached(id: &str) -> Vec<Value> {
    library(json!({"hostId": id, "cached": true})).await
}
/// Every file under the app's folder with its inode and size: a replaced file has a new inode.
fn files() -> std::collections::BTreeMap<PathBuf, (u64, u64)> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                found.insert(entry.path(), (meta.ino(), meta.len()));
            }
        }
    }
    found
}
/// The files written between two looks, and their bytes.
fn written(
    before: &std::collections::BTreeMap<PathBuf, (u64, u64)>,
    after: &std::collections::BTreeMap<PathBuf, (u64, u64)>,
) -> (usize, u64) {
    let new = after
        .iter()
        .filter(|(path, now)| before.get(*path) != Some(*now));
    new.fold((0, 0), |(count, bytes), (_, now)| {
        (count + 1, bytes + now.1)
    })
}

#[tokio::test]
async fn kept_libraries_are_private_and_a_damaged_one_is_no_cache() {
    if alone("kept_libraries_are_private_and_a_damaged_one_is_no_cache").is_none() {
        return;
    }
    put(&root().join("desktop.json"), &settings_file());
    games_cache::keep("local", &rows("local", 9, "Local")).unwrap();
    games_cache::keep("ab", &rows("ab", 13, "Away")).unwrap();
    let shown = cached("ab").await;
    assert_eq!(
        (shown.len(), &shown[7]["title"], &shown[7]["online"]),
        (13, &json!("Away 7"), &json!(false))
    );
    let folder = root().join("libraries");
    assert_eq!(std::fs::metadata(&folder).unwrap().mode() & 0o777, 0o700);
    let mut kept: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    kept.sort_by_key(|path| std::fs::metadata(path).unwrap().len());
    assert_eq!(kept.len(), 2);
    for path in &kept {
        assert_eq!(std::fs::metadata(path).unwrap().mode() & 0o777, 0o600);
    }
    let (local, away) = (&kept[0], &kept[1]);
    for damaged in [
        "{\"version\":1,\"games\":[{",
        "[]",
        "{\"version\":2,\"games\":[{\"id\":\"a\"}]}",
    ] {
        std::fs::write(local, damaged).unwrap();
        assert!(cached("local").await.is_empty(), "{damaged}");
    }
    std::fs::File::options()
        .write(true)
        .open(away)
        .unwrap()
        .set_len(65 << 20)
        .unwrap();
    assert!(cached("ab").await.is_empty());
    assert_eq!(saved_settings().unwrap()["soundVolume"], 37);
}

#[tokio::test]
async fn a_library_read_writes_only_what_changed() {
    let Some(place) = alone("a_library_read_writes_only_what_changed") else {
        return;
    };
    put(&root().join("desktop.json"), &settings_file());
    let games = Arc::new(Mutex::new(rows("local", 3, "First")));
    let listed = games.clone();
    stub_socket(
        &place.join("run"),
        "api.sock",
        move |_| json!({"games": *listed.lock().unwrap()}),
    );
    assert_eq!(library(json!({})).await.len(), 3);
    let before = files();
    assert_eq!(library(json!({})).await.len(), 3);
    assert_eq!(files(), before, "an unchanged library is not written");

    *games.lock().unwrap() = rows("local", 4, "Second");
    assert_eq!(library(json!({})).await.len(), 4);
    let settings = root().join("desktop.json");
    let after = files();
    assert_eq!(written(&before, &after).0, 1);
    assert_eq!(after[&settings], before[&settings], "the settings stay");
    assert_eq!(cached("local").await[3]["title"], "Second 3");
}

#[tokio::test]
async fn only_an_answer_that_tells_the_group_drops_a_kept_library() {
    let name = "only_an_answer_that_tells_the_group_drops_a_kept_library";
    let Some(place) = alone(name) else {
        return;
    };
    put(&root().join("desktop.json"), &settings_file());
    for id in ["local", "ab", "cd"] {
        games_cache::keep(id, &rows(id, 2, "Kept")).unwrap();
    }
    let status = Arc::new(Mutex::new(Value::Null));
    let answer = status.clone();
    stub_host(&place.join("run"), move |_| answer.lock().unwrap().clone());
    let me = json!({"id": "me", "name": "Den"});
    let group = |ids: &[&str]| {
        let members: Vec<_> = ids.iter().map(|id| json!({"id": id})).collect();
        json!({"me": me, "group": {"id": "g", "members": members}})
    };
    // Neither a file of another name nor anything behind a link is ours to delete.
    let folder = root().join("libraries");
    cached("local").await;
    let notes = folder.join("notes.json");
    put(&notes, b"{}");
    let unread = json!({"ok": false, "error": {"code": "storage"}});
    for (reply, kept) in [
        (unread, [2, 2, 2]),
        (json!({"ok": true}), [2, 2, 2]),
        (group(&["me", "ab"]), [2, 2, 0]),
        (json!({"me": me, "group": null}), [2, 0, 0]),
    ] {
        *status.lock().unwrap() = reply.clone();
        let _ = dispatch("group.status".into(), json!({})).await;
        for (id, games) in ["local", "ab", "cd"].into_iter().zip(kept) {
            assert_eq!(cached(id).await.len(), games, "{id} after {reply}");
        }
    }
    assert!(notes.exists());
    let elsewhere = place.join("elsewhere");
    let theirs = elsewhere.join(format!("{}.json", "a".repeat(64)));
    put(&theirs, b"{}");
    let _ = std::fs::remove_dir_all(&folder);
    std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
    dispatch("group.status".into(), json!({})).await.unwrap();
    assert!(theirs.exists());
}

#[tokio::test]
async fn a_disk_that_takes_no_library_still_shows_the_hosts_answer() {
    let name = "a_disk_that_takes_no_library_still_shows_the_hosts_answer";
    let Some(place) = alone(name) else {
        return;
    };
    let settings = root().join("desktop.json");
    put(&settings, &settings_file());
    let games = Arc::new(Mutex::new(rows("local", 2, "First")));
    let listed = games.clone();
    stub_socket(
        &place.join("run"),
        "api.sock",
        move |_| json!({"games": *listed.lock().unwrap()}),
    );
    library(json!({})).await;
    // Nothing can be replaced here any more, as on a full disk.
    let folder = root().join("libraries");
    let _ = std::fs::remove_dir_all(&folder);
    put(&folder, b"");
    std::fs::remove_file(&settings).unwrap();
    put(&settings.join("in-the-way"), b"");

    *games.lock().unwrap() = rows("local", 5, "Second");
    let reply = dispatch("library".into(), json!({})).await.unwrap();
    assert_eq!(reply["online"], true);
    assert_eq!(reply["games"].as_array().unwrap().len(), 5);
    // The last answer still stands for this run once the host is gone.
    assert_eq!(cached("local").await[4]["title"], "Second 4");
    // With space again the next read keeps it.
    std::fs::remove_file(&folder).unwrap();
    library(json!({})).await;
    assert_eq!(cached("local").await.len(), 5);
}

/// Exiting never asks about Cloud and changes no record: not one of a conflict, nor one that nobody
/// can read. The next launch of that game through MyGS settles a conflict by the newest save:
/// `a_conflict_keeps_the_newest_save_without_asking` in `stores/steam/src/cloud.rs`.
#[tokio::test]
async fn no_cloud_record_stops_the_exit() {
    if alone("no_cloud_record_stops_the_exit").is_none() {
        return;
    }
    use mygs_store_steam::standalone::cloud::{
        CloudBackend, CloudBinding, CloudPlatform, CloudState, CloudStatus, SaveJournal,
    };
    let root = mygs_store_steam::default_root().unwrap();
    let journal = root.join("cloud-journal");
    std::fs::create_dir_all(&root).unwrap();
    let conflict = CloudBinding {
        backend: CloudBackend::Standalone,
        app_id: 620,
        steam_id: "76561198000000001".into(),
        content_path: "/games/one".into(),
        home: "/home/player".into(),
        platform: CloudPlatform::LinuxNative,
        compat_data_path: None,
    };
    let status = CloudStatus {
        state: CloudState::Conflict,
        reason: Some("versions_diverged".into()),
    };
    let records = SaveJournal::new(journal.clone());
    records.mark(&conflict, status.clone()).unwrap();
    let record = journal.join("76561198000000001/620.json");
    let conflicting = std::fs::read(&record).unwrap();
    // An older desktop still sends `allowPendingCloud`.
    for request in [
        json!({}),
        json!({"allowPendingCloud": true}),
        json!({"allowPendingCloud": false}),
    ] {
        let exit = dispatch("shutdown".into(), request.clone()).await;
        assert_eq!(exit, Ok(json!({"ok": true})), "{request}");
        assert_eq!(std::fs::read(&record).unwrap(), conflicting, "{request}");
        assert_eq!(records.load(&conflict).unwrap().as_ref(), Some(&status));
    }
    // Nor one of a newer build, whatever its mode.
    put(&record, b"{\"version\":2,\"from\":\"a newer build\"}");
    let before = std::fs::read(&record).unwrap();
    for mode in [0o600, 0o644] {
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            dispatch("shutdown".into(), json!({})).await,
            Ok(json!({"ok": true})),
            "{mode:o}"
        );
    }
    assert_eq!(std::fs::read(&record).unwrap(), before);
}

/// An update replaces the AppImage file; the copy of the build before it stays on disk.
#[tokio::test]
async fn login_tray_and_shortcuts_start_the_appimage_not_a_builds_copy() {
    let Some(place) = alone("login_tray_and_shortcuts_start_the_appimage_not_a_builds_copy") else {
        return;
    };
    let appimage = place.join("My Games.AppImage");
    std::fs::write(&appimage, b"").unwrap();
    let copy = place.join("home/.local/opt/mygs-appimage/old/bin/mygs-desktop");
    put(&copy, b"#!/bin/sh\n");
    make_executable(&copy);
    // SAFETY: the only test of this process.
    unsafe {
        std::env::set_var("MYGS_LAUNCHER_WRAPPER", &copy);
        std::env::set_var("APPIMAGE", &appimage);
    }
    assert_eq!(crate::app::launcher_exec().unwrap(), appimage);
    let made = dispatch(
        "shortcut.create".into(),
        json!({"hostId": "ab", "gameId": "a".repeat(64), "title": "Game", "source": "steam"}),
    )
    .await
    .unwrap();
    let applications = place.join("data/applications");
    let read = |path: &Path| std::fs::read_to_string(path).unwrap();
    let now = format!("Exec=\"{}\" ", appimage.display());
    let shortcut = applications.join(made["name"].as_str().unwrap());
    assert!(read(&shortcut).contains(&now), "{}", read(&shortcut));

    // What an older build and an AppImage file that is gone left behind.
    let login = mygs_library::layout::autostart(&config());
    let entry = |program: &str, rest: &str| {
        format!(
            "[Desktop Entry]\nName=Mine\nExec=\"{program}\" {rest}\nX-GNOME-Autostart-enabled=false\n"
        )
    };
    let link = "\"mygs://play?host=ab&game=g2\"";
    let old = applications.join("mygs-play-old.desktop");
    let gone = applications.join("mygs-play-gone.desktop");
    let other = applications.join("mygs-play-other.desktop");
    let foreign = applications.join("editor.desktop");
    let escaped = applications.join("mygs-play-escaped.desktop");
    let odd = place.join("50% $x/Other.AppImage");
    put(&odd, b"");
    let odd = format!(
        "Exec={} {link}\n",
        crate::bridge::quote(&odd.to_string_lossy())
    );
    put(&escaped, odd.as_bytes());
    put(&login, entry(&copy.to_string_lossy(), "--tray").as_bytes());
    put(&old, entry(&copy.to_string_lossy(), link).as_bytes());
    put(&gone, entry("/nowhere/MyGS-0.1.AppImage", link).as_bytes());
    put(&other, entry("/usr/bin/mygs", link).as_bytes());
    put(&foreign, entry(&copy.to_string_lossy(), link).as_bytes());
    let untouched = (read(&other), read(&foreign));
    repoint_entries();
    let new = appimage.to_string_lossy();
    assert_eq!(read(&login), entry(&new, "--tray"));
    assert_eq!(read(&old), entry(&new, link));
    assert_eq!(read(&gone), entry(&new, link));
    assert_eq!((read(&other), read(&foreign)), untouched);
    assert_eq!(read(&escaped), odd, "that AppImage is still there");
}
