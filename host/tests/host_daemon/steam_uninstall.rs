//! Uninstalling a Steam game whose saves are not in Steam Cloud.
use super::*;

const ENVIRONMENT: &str = "steam-account-76561198000000000-4711";

/// An installed Steam game with a save of the Windows user `user` in its own environment and no
/// Cloud record. Answers its library id and the save.
fn offline_game(f: &Fixture, user: &str) -> (String, PathBuf) {
    steam_helper(&f.base.join("steam-helper.py"));
    let content = f.base.join("library/steamapps/common/Offline Game");
    put(&content, "game.exe", b"MZ");
    let steam = f.base.join("steam");
    put(
        &steam,
        "library.json",
        json!({"games": [{"app_id": "4711", "title": "Offline Game", "installed": true,
            "managed": true, "platform": "windows", "install_path": content}], "synced_at": 1})
        .to_string()
        .as_bytes(),
    );
    put(
        &steam,
        "installs.json",
        json!({"4711": {"appId": "4711", "installDir": content, "platform": "windows"}})
            .to_string()
            .as_bytes(),
    );
    chmod(&steam, "700");
    let game = sha256_hex("steam:4711");
    let environments = mygs_runners::EnvironmentStore::new(
        f.base.clone(),
        mygs_library::layout::data(&f.inputs.data_home),
    );
    let prefix = environments
        .create(ENVIRONMENT, mygs_runners::WindowsArch::Win64)
        .unwrap()
        .prefix;
    mygs_runners::update_game_settings(&f.base, &game, |settings| {
        settings.environment_id = Some(ENVIRONMENT.into());
        Ok(())
    })
    .unwrap();
    let save = format!("drive_c/users/{user}/AppData/Roaming/Game/save.dat");
    put(&prefix, &save, b"progress");
    (game, prefix.join(save))
}

/// No Cloud record at all, the normal state of a game without Steam Cloud: the uninstall
/// asks, and the finished job leaves the saves until the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_steam_game_without_a_cloud_record_asks_before_its_saves_go() {
    let f = fixture();
    let (_, save) = offline_game(&f, "steamuser");

    let mut host = sockets_up(start_on(f, false, None, None)).await;
    uninstalled(&host).await;
    assert_eq!(fs::read(&save).ok().as_deref(), Some(&b"progress"[..]));
    host.shutdown().await.unwrap();
}

/// Uninstalls the offline game: it asks, and the job has ended when this returns.
async fn uninstalled(host: &Host) {
    let reply = host
        .op(json!({"type": "store.uninstall", "store": "steam", "game": "4711"}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = steam_job(host).await;
        if job["phase"]["state"] == "completed" {
            break;
        }
        assert!(Instant::now() < deadline, "never uninstalled: {job}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The host acts on the finished job a moment later.
    let journal =
        mygs_library::layout::data(&host.f.inputs.data_home).join("uninstall-saves/journal.json");
    loop {
        let journal: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        let games = journal["games"].as_object().unwrap();
        if games.values().all(|game| game["removed"] == true) {
            break;
        }
        assert!(Instant::now() < deadline, "never carried out: {journal}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(reply["result"]["saves"]["question"], "no_cloud", "{reply}");
}

fn answer(ask: &Value, choice: &str) -> Value {
    json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
        "choice": choice})
}

/// Plain Wine names the user folder after the login. "No" keeps its saves and the next
/// environment gets them back under the same name.
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_wine_setup_asks_and_no_keeps_the_saves() {
    let f = fixture();
    let (game, save) = offline_game(&f, "ali");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    uninstalled(&host).await;
    assert_eq!(fs::read(&save).unwrap(), b"progress");
    let ask = asks::owner_asks(&host).await.remove(0);
    assert_eq!(ask["question"]["id"], "saves-no-cloud", "{ask}");
    let reply = host.op(answer(&ask, "keep")).await;
    assert_eq!(reply["done"], "kept", "{reply}");
    let data = mygs_library::layout::data(&host.f.inputs.data_home);
    let kept = data.join("kept-saves").join(&game);
    assert_eq!(reply["kept"], json!(kept), "{reply}");
    let file = kept.join("Other Windows users (MyGS)/ali/AppData/Roaming/Game/save.dat");
    assert_eq!(fs::read(file).unwrap(), b"progress");
    assert!(!save.exists());
    assert!(asks::owner_asks(&host).await.is_empty());

    let environments = mygs_runners::EnvironmentStore::new(host.f.base.clone(), data);
    environments
        .create(ENVIRONMENT, mygs_runners::WindowsArch::Win64)
        .unwrap();
    assert!(environments.restore_kept_saves(ENVIRONMENT, &game).unwrap());
    assert_eq!(fs::read(&save).unwrap(), b"progress");
    assert!(!kept.exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_wine_setup_asks_and_yes_removes_the_saves_and_the_setups_copies() {
    let f = fixture();
    let (_, save) = offline_game(&f, "ali");
    let copies = mygs_library::layout::data(&f.inputs.data_home).join("environment-snapshots");
    let (own, other) = (
        copies.join(ENVIRONMENT).join("one"),
        copies.join("other/one"),
    );
    put(&own, "prefix/save.dat", b"older");
    put(&other, "prefix/save.dat", b"another game's");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    uninstalled(&host).await;
    assert_eq!(fs::read(&save).unwrap(), b"progress");
    let ask = asks::owner_asks(&host).await.remove(0);
    let body = ask["question"]["body"].as_str().unwrap_or_default();
    assert!(body.contains("stored copies"), "{ask}");
    assert!(own.is_dir());
    let reply = host.op(answer(&ask, "delete")).await;
    assert_eq!(reply["done"], "removed", "{reply}");
    assert!(!own.exists() && other.join("prefix/save.dat").is_file());
    let prefix = save.ancestors().nth(7).unwrap();
    assert!(prefix.ends_with(ENVIRONMENT) && !prefix.exists());
    host.shutdown().await.unwrap();
}

/// A removal that is refused, here for a user folder that cannot be read, is not done: the
/// question stays open and the same answer works once the folder can be read.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_removal_leaves_the_question_open() {
    let f = fixture();
    let (_, save) = offline_game(&f, "ali");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    uninstalled(&host).await;
    // A file where the user folders are cannot be listed by anyone, root included.
    let users = save.ancestors().nth(5).unwrap();
    assert!(users.ends_with("drive_c/users"));
    let aside = users.with_file_name("aside");
    fs::rename(users, &aside).unwrap();
    fs::write(users, b"damaged").unwrap();
    for choice in ["delete", "keep"] {
        let ask = asks::owner_asks(&host).await.remove(0);
        let reply = host.op(answer(&ask, choice)).await;
        assert_eq!(reply["done"], "asked", "{choice}: {reply}");
        let line = reply["next"]["question"]["body"].as_str().unwrap();
        assert!(line.contains("was not removed"), "{line}");
    }
    assert!(users.is_file() && aside.is_dir());
    fs::remove_file(users).unwrap();
    fs::rename(&aside, users).unwrap();
    let ask = asks::owner_asks(&host).await.remove(0);
    let reply = host.op(answer(&ask, "keep")).await;
    assert_eq!(reply["done"], "kept", "{reply}");
    host.shutdown().await.unwrap();
}

/// A host from before asked "not uploaded" for such a game. "Upload first" uploads nothing, so
/// the saves stay and the question that is left offers to keep them.
#[tokio::test(flavor = "multi_thread")]
async fn upload_first_keeps_a_steam_games_saves_without_proof_of_a_sync() {
    let f = fixture();
    let (game, save) = offline_game(&f, "steamuser");
    let folder = mygs_library::layout::data(&f.inputs.data_home).join("uninstall-saves");
    let journal = json!({"version": 1, "games": {&game: {"title": "Offline Game",
        "store": "steam", "game": "4711", "job": "gone",
        "environment": "steam-account-76561198000000000-4711",
        "question": "not_uploaded", "removed": true}}});
    put(&folder, "journal.json", journal.to_string().as_bytes());
    chmod(&folder, "700");
    chmod(&folder.join("journal.json"), "600");

    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = asks::owner_asks(&host).await.remove(0);
    let reply = host.op(answer(&ask, "upload")).await;
    assert_eq!(reply["done"], "asked", "{reply}");
    assert_eq!(fs::read(&save).unwrap(), b"progress");
    assert_eq!(reply["next"]["question"]["id"], "saves-no-cloud", "{reply}");
    // Nothing was pending, so nothing was uploaded: it must not say so.
    assert!(reply["next"]["question"].get("body").is_none(), "{reply}");
    let kept = host.op(answer(&reply["next"], "keep")).await;
    assert_eq!(kept["done"], "kept", "{kept}");
    host.shutdown().await.unwrap();
}

/// Progress Steam Cloud does not have. No Steam core runs here, so its upload fails: the
/// uninstall goes on, the saves and the question stay, and once the game is gone the player may
/// keep them. A conflict is never uploaded. A restart changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_steam_upload_that_fails_or_would_pick_a_side_leaves_the_saves_and_the_question() {
    use mygs_store_steam::standalone::cloud::{
        CloudBackend, CloudBinding, CloudPlatform, CloudState, CloudStatus, SaveJournal,
    };
    const STEAM_ID: &str = "76561198000000000";
    for state in [CloudState::PendingUpload, CloudState::Conflict] {
        let f = fixture();
        let (_, save) = offline_game(&f, "steamuser");
        let steam = f.base.join("steam");
        let session = json!({"version": 2, "steamId": STEAM_ID, "accountName": "owner",
            "credentialRef": "0".repeat(64)});
        put(&steam, "session.json", session.to_string().as_bytes());
        chmod(&steam.join("session.json"), "600");
        let binding = CloudBinding {
            backend: CloudBackend::Standalone,
            app_id: 4711,
            steam_id: STEAM_ID.into(),
            content_path: f.base.join("library/steamapps/common/Offline Game"),
            home: f.base.join("home"),
            platform: CloudPlatform::LinuxNative,
            compat_data_path: None,
        };
        let status = CloudStatus {
            state,
            reason: None,
        };
        let journal = SaveJournal::new(steam.join("cloud-journal"));
        journal.mark(&binding, status).unwrap();

        let mut host = sockets_up(start_on(f, false, None, None)).await;
        if state == CloudState::PendingUpload {
            // Its retry waits as a job of the same store and game, which refuses no uninstall.
            epic_uninstall::until("a retry", async || upload_retries(&host).await > 0).await;
        }
        let reply = host
            .op(json!({"type": "store.uninstall", "store": "steam", "game": "4711"}))
            .await;
        let question = &reply["result"]["saves"]["question"];
        assert_eq!(question, "not_uploaded", "{state:?}: {reply}");
        let deadline = Instant::now() + Duration::from_secs(40);
        while !epic_uninstall::carried_out(&host) {
            assert!(Instant::now() < deadline, "{}", steam_job(&host).await);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(fs::read(&save).unwrap(), b"progress");
        assert_eq!(
            upload_retries(&host).await,
            0,
            "none for a game that is gone"
        );
        host.shutdown().await.unwrap();
        let mut host = restarted(host).await;
        let ask = asks::owner_asks(&host).await.remove(0);
        assert_eq!(ask["question"]["id"], "saves-not-uploaded", "{ask}");
        let reply = host.op(answer(&ask, "upload")).await;
        assert_eq!(reply["next"]["question"]["id"], "saves-no-cloud", "{reply}");
        let reply = host.op(answer(&reply["next"], "keep")).await;
        assert_eq!(reply["done"], "kept", "{reply}");
        host.shutdown().await.unwrap();
    }
}

/// The upload retries that run or wait.
async fn upload_retries(host: &Host) -> usize {
    let reply = host.op(json!({"type": "jobs.list"})).await;
    let over = ["completed", "cancelled", "failed"];
    let waits = |job: &&Value| {
        job["kind"] == "cloud_upload" && !over.contains(&job["phase"]["state"].as_str().unwrap())
    };
    reply["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(waits)
        .count()
}

/// The uninstall's job is not in the list of jobs: its end could not be written (a full disk).
/// A game that is gone is asked about, whatever was answered before; one that is still
/// installed keeps everything, also when the host sees that only after it asked.
#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_whose_job_is_unknown_asks_unless_the_game_is_still_there() {
    for (installed, back) in [(false, false), (false, true), (true, true)] {
        let f = fixture();
        let (game, save) = offline_game(&f, "steamuser");
        let setup = save.ancestors().nth(7).unwrap().join("system.reg");
        fs::write(&setup, b"registry").unwrap();
        let steam = f.base.join("steam");
        let content = f.base.join("library/steamapps/common/Offline Game");
        let away = f.base.join("away");
        let lists =
            ["library.json", "installs.json"].map(|n| (n, fs::read(steam.join(n)).unwrap()));
        if !installed {
            fs::rename(&content, &away).unwrap();
            put(&steam, "library.json", br#"{"games": [], "synced_at": 1}"#);
            put(&steam, "installs.json", b"{}");
        }
        let folder = mygs_library::layout::data(&f.inputs.data_home).join("uninstall-saves");
        let journal = json!({"version": 1, "games": {&game: {"title": "Offline Game",
            "store": "steam", "game": "4711", "job": "gone", "environment": ENVIRONMENT,
            "question": "no_cloud", "choice": "delete"}}});
        put(&folder, "journal.json", journal.to_string().as_bytes());
        chmod(&folder, "700");
        chmod(&folder.join("journal.json"), "600");

        let mut host = sockets_up(start_on(f, false, None, None)).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let journal: Value =
                serde_json::from_slice(&fs::read(folder.join("journal.json")).unwrap()).unwrap();
            let entry = &journal["games"][&game];
            if (installed && entry.is_null()) || (!installed && entry["lost"] == true) {
                break;
            }
            assert!(Instant::now() < deadline, "{installed}: {journal}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(fs::read(&save).unwrap(), b"progress", "{installed}");
        if !installed {
            // The question follows the journal.
            let ask = loop {
                if let Some(ask) = asks::owner_asks(&host).await.pop() {
                    break ask;
                }
                assert!(Instant::now() < deadline, "never asked");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            if back {
                // Its drive is there again; the player still says Yes.
                fs::rename(&away, &content).unwrap();
                for (name, list) in &lists {
                    put(&steam, name, list);
                }
                let reply = host.op(answer(&ask, "delete")).await;
                assert_eq!(reply["done"], "nothing", "{reply}");
                assert_eq!(fs::read(&save).unwrap(), b"progress");
                assert_eq!(fs::read(&setup).unwrap(), b"registry");
                assert!(asks::owner_asks(&host).await.is_empty());
            } else {
                let reply = host.op(answer(&ask, "keep")).await;
                assert_eq!(reply["done"], "kept", "{reply}");
            }
        }
        host.shutdown().await.unwrap();
    }
}
