//! The host's questions over both sockets: a paired device asks for a USB device, another one
//! or the owner answers.
use super::*;
use mss_transport::group::{DeviceKey, DeviceKind, Payload};
use mygs_host::host_daemon::asks::{Asks, Moment, NewRecord, Record, Subject};

/// Two devices of this host's group, as clients.
pub(super) struct Group {
    pub(super) laptop: Value,
    pub(super) tv: Value,
}

/// Puts two members into the profile's group before the host starts.
pub(super) fn group(profile: &Path) -> Group {
    let native = profile.join("native");
    for dir in [profile, &native] {
        fs::create_dir_all(dir).unwrap();
        chmod(dir, "700");
    }
    let me = mss_transport::ServerIdentity::load_or_create(native.join("identity")).unwrap();
    let mut owner = mygs_host::group::GroupOwner::open(&native, &me).unwrap();
    let mut join = |name: &str, at: u64| {
        let dir = tempfile::tempdir().unwrap();
        let other = mss_transport::ServerIdentity::load_or_create(dir.path().join("i")).unwrap();
        let card = |i, name| {
            DeviceKey::from_identity(i)
                .unwrap()
                .card(name, DeviceKind::Computer)
        };
        let device = card(&other, name);
        let (subject, payload) = if owner.group_id().is_none() {
            let founders = [card(&me, "Host"), device];
            let group_name = "Home".into();
            (
                None,
                Payload::Create {
                    founders,
                    group_name,
                },
            )
        } else {
            (Some(other.fingerprint()), Payload::Add { device })
        };
        owner.sign(subject, payload, at).unwrap();
        json!({"id": mygs_host::group::client_id(&other.fingerprint()), "name": name})
    };
    Group {
        laptop: join("Laptop", 1),
        tv: join("TV", 2),
    }
}

async fn grouped(prefs: Option<String>) -> (Host, Group) {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    (sockets_up(start_on(f, false, prefs, None)).await, group)
}

pub(super) async fn call(
    host: &Host,
    client: &Value,
    method: &str,
    path: &str,
    body: Value,
) -> (u64, Value) {
    let request = json!({"method": method, "path": path, "body": body, "client": client});
    let (status, _, body) = host.api_call(request).await;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, body)
}

pub(super) async fn asks(host: &Host, client: &Value) -> Vec<Value> {
    let (status, body) = call(host, client, "GET", "/mygs/v1/asks", Value::Null).await;
    assert_eq!(status, 200, "{body}");
    body["asks"].as_array().unwrap().clone()
}

pub(super) async fn owner_asks(host: &Host) -> Vec<Value> {
    let reply = host.op(json!({"type": "ask.list"})).await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["asks"].as_array().unwrap().clone()
}

pub(super) async fn answer(host: &Host, client: &Value, ask: &Value, choice: &str) -> (u64, Value) {
    let path = format!("/mygs/v1/asks/{}/answer", ask["id"].as_str().unwrap());
    let body = json!({"revision": ask["revision"], "choice": choice});
    call(host, client, "POST", &path, body).await
}

/// The laptop's request for its wheel: the state it hears.
async fn wheel(host: &Host, client: &Value) -> Value {
    let device = json!({"bus_id": "1-2", "busnum": 1, "devnum": 7, "vendor": 0x046d,
        "product": 0xc24f, "speed": "high", "class": 0, "name": "Wheel"});
    let (status, body) = call(host, client, "POST", "/mygs/v1/usb/forward", device).await;
    assert_eq!(status, 200, "{body}");
    body["state"].clone()
}

/// The questions in this client's notifications.
pub(super) async fn noticed(host: &Host, client: &Value) -> Vec<String> {
    let (status, body) = call(host, client, "GET", "/mygs/v1/notifications", Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().unwrap();
    items
        .iter()
        .filter_map(|i| i["ask"].as_str().map(str::to_owned))
        .collect()
}

/// A question stored before the host starts, asked by `origin`.
fn stored(f: &Fixture, origin: Option<&Value>, id: &str, question: Value) -> Record {
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let question = serde_json::from_value(question).unwrap();
    let new = NewRecord {
        subject: Subject::Extension {
            ext: "testemu".into(),
            game: id.into(),
            moment: Moment::BeforeLaunch,
            depth: 0,
        },
        origin: origin.map(|c| c["id"].as_str().unwrap().to_owned()),
        approval: false,
        background: false,
        game: None,
        game_title: Some("Sample".into()),
        question: mygs_page::question::sanitize(question).unwrap(),
        expires: None,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    Asks::new(&data.join("asks")).post(new, now).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_answers_and_the_first_one_sees_it_gone() {
    let (mut host, group) = grouped(None).await;
    assert_eq!(wheel(&host, &group.laptop).await, "waiting");
    assert_eq!(wheel(&host, &group.laptop).await, "waiting");
    let shown = asks(&host, &group.tv).await;
    assert_eq!(shown.len(), 1, "asked once: {shown:?}");
    let ask = &shown[0];
    assert_eq!(ask["question"]["title"], "Laptop wants to use Wheel");
    assert_eq!(
        (&ask["mine"], &ask["present"], &ask["hold"]),
        (&json!(false), &json!("toast"), &json!(false))
    );
    assert_eq!(owner_asks(&host).await[0]["id"], ask["id"]);
    assert_eq!(
        noticed(&host, &group.tv).await,
        [ask["id"].as_str().unwrap()]
    );

    // The asker neither sees nor approves its own request.
    assert!(asks(&host, &group.laptop).await.is_empty());
    assert!(noticed(&host, &group.laptop).await.is_empty());
    let (status, refused) = answer(&host, &group.laptop, ask, "allow").await;
    assert_eq!(
        (status, &refused["error"]["code"]),
        (403, &json!("own-request"))
    );
    assert_eq!(wheel(&host, &group.laptop).await, "waiting");

    let (status, done) = answer(&host, &group.tv, ask, "allow").await;
    assert_eq!((status, &done["done"]), (200, &json!("allowed")), "{done}");
    assert_eq!(wheel(&host, &group.laptop).await, "allowed");
    assert!(owner_asks(&host).await.is_empty());
    assert!(noticed(&host, &group.tv).await.is_empty());
    let late = json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
        "choice": "deny"});
    let late = host.op(late).await;
    assert_eq!(
        (&late["ok"], &late["error"]["code"]),
        (&json!(false), &json!("ask-answered"))
    );
    assert_eq!(wheel(&host, &group.laptop).await, "allowed");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hold_is_true_while_a_game_runs() {
    use std::os::fd::AsRawFd;
    let (mut host, group) = grouped(None).await;
    wheel(&host, &group.laptop).await;
    assert_eq!(asks(&host, &group.tv).await[0]["hold"], false);
    // A local game holds this lock for as long as it lives.
    let lock = host
        .runtime
        .join(mygs_host::admission::LOCK_DIR)
        .join(mygs_host::admission::LIFETIME_LOCK);
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)
        .unwrap();
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
    assert_eq!(asks(&host, &group.tv).await[0]["hold"], true);
    assert_eq!(owner_asks(&host).await[0]["hold"], true);
    drop(file);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subject_that_goes_with_a_restart_closes_with_its_notice() {
    let (mut host, group) = grouped(None).await;
    wheel(&host, &group.laptop).await;
    let old = owner_asks(&host).await[0]["id"].clone();
    host.shutdown().await.unwrap();
    let mut host = restarted(host).await;
    assert!(owner_asks(&host).await.is_empty());
    assert!(noticed(&host, &group.tv).await.is_empty());
    // The laptop asks again, as a new question.
    assert_eq!(wheel(&host, &group.laptop).await, "waiting");
    let again = owner_asks(&host).await;
    assert_ne!(again[0]["id"], old);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_sees_and_takes_only_what_it_may() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let choices = |yes: Value| {
        let mut yes_choice = json!({"id": "yes", "label": "Yes"});
        yes_choice
            .as_object_mut()
            .unwrap()
            .extend(yes.as_object().unwrap().clone());
        json!([{"id": "no", "label": "No", "default": true}, yes_choice])
    };
    let removal = json!({"id": "removal", "title": "Remove?",
        "choices": choices(json!({"switch": "uninstall"}))});
    let secret = json!({"id": "secret", "title": "Host only?", "reach": "host",
        "choices": choices(json!({}))});
    let danger = json!({"id": "danger", "title": "Erase?",
        "choices": choices(json!({"role": "danger"}))});
    let removal = stored(&f, Some(&group.laptop), "a", removal);
    let secret = stored(&f, Some(&group.laptop), "b", secret);
    let danger = stored(&f, None, "c", danger);
    let prefs = "[host]\nremote_uninstall=false\n".to_owned();
    let mut host = sockets_up(start_on(f, false, Some(prefs), None)).await;

    let of = |list: &[Value], r: &Record| list.iter().find(|a| a["id"] == r.id.as_str()).cloned();
    let laptop = asks(&host, &group.laptop).await;
    let tv = asks(&host, &group.tv).await;

    // The switch is off: refused with its code, and still open.
    let ask = of(&laptop, &removal).unwrap();
    assert_eq!(
        (&ask["mine"], &ask["present"]),
        (&json!(true), &json!("window"))
    );
    assert_eq!(ask["question"]["choices"][1]["locked"], true);
    let (status, refused) = answer(&host, &group.laptop, &ask, "yes").await;
    let code = &refused["error"]["code"];
    assert_eq!((status, code), (403, &json!("remote-uninstall-off")));
    assert!(of(&asks(&host, &group.laptop).await, &removal).is_some());
    // On another device it is never a window, and a locked choice has no button there.
    let ask = of(&tv, &removal).unwrap();
    assert_eq!(
        (&ask["mine"], &ask["present"]),
        (&json!(false), &json!("toast_open"))
    );
    assert_eq!(of(&tv, &danger).unwrap()["present"], "toast_open");

    // A host question: its device only learns where it is answered, another one nothing.
    let ask = of(&laptop, &secret).unwrap();
    assert!(
        ask["locked"].is_string() && ask.get("question").is_none(),
        "{ask}"
    );
    assert!(ask.get("present").is_none());
    assert!(!json!(laptop).to_string().contains("Host only?"));
    assert!(of(&tv, &secret).is_none());
    let path = format!("/mygs/v1/asks/{}", secret.id);
    assert_eq!(
        call(&host, &group.tv, "GET", &path, Value::Null).await.0,
        410
    );
    let ask = json!({"id": secret.id, "revision": secret.revision});
    assert_eq!(answer(&host, &group.tv, &ask, "yes").await.0, 410);
    let (status, refused) = answer(&host, &group.laptop, &ask, "yes").await;
    let code = &refused["error"]["code"];
    assert_eq!((status, code), (409, &json!("choice-not-offered")));
    for client in [&group.laptop, &group.tv] {
        assert!(!noticed(&host, client).await.contains(&secret.id));
    }
    let whole = owner_asks(&host).await;
    assert_eq!(
        of(&whole, &secret).unwrap()["question"]["title"],
        "Host only?"
    );

    // Not a member: nothing at all.
    let stranger = json!({"id": PHONE, "name": "Phone"});
    let read = call(&host, &stranger, "GET", "/mygs/v1/asks", Value::Null).await;
    assert_eq!(read.0, 403);
    let body = json!({"revision": 1});
    let path = format!("/mygs/v1/asks/{}/answer", danger.id);
    let (status, refused) = call(&host, &group.tv, "POST", &path, body).await;
    assert_eq!(
        (status, &refused["error"]["code"]),
        (400, &json!("invalid-request"))
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_storage_failure_is_not_the_answers_fault() {
    let (mut host, group) = grouped(None).await;
    wheel(&host, &group.laptop).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    let file = mygs_library::layout::data(&host.f.inputs.data_home).join("asks/asks.json");
    let kept = fs::read(&file).unwrap();
    fs::write(&file, "{").unwrap();
    let (status, refused) = answer(&host, &group.tv, &ask, "allow").await;
    assert_eq!(
        (status, &refused["error"]["code"]),
        (500, &json!("storage"))
    );
    fs::write(&file, kept).unwrap();
    assert_eq!(answer(&host, &group.tv, &ask, "allow").await.0, 200);
    host.shutdown().await.unwrap();
}

/// Where this fixture's compatibility settings live (`LibraryInputs::config_root`).
fn config_root(f: &Fixture) -> PathBuf {
    f.inputs.local_games.parent().unwrap().to_path_buf()
}

/// The uninstall journal of a host that stopped with one game's question open; `change` goes
/// over the entry.
fn waiting_uninstall(f: &Fixture, device: Option<&Value>, change: Value) -> String {
    let game = "1".repeat(64);
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let config = config_root(f);
    let environments = mygs_runners::EnvironmentStore::new(config.clone(), data.clone());
    let arch = mygs_runners::WindowsArch::Win64;
    let prefix = environments.create("game-1111", arch).unwrap().prefix;
    let saves = prefix.join("drive_c/users/steamuser/Saved Games/g");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("save.dat"), b"save").unwrap();
    mygs_runners::update_game_settings(&config, &game, |s| {
        s.environment_id = Some("game-1111".into());
        Ok(())
    })
    .unwrap();
    let folder = data.join("uninstall-saves");
    fs::create_dir_all(&folder).unwrap();
    chmod(&folder, "700");
    let mut entry = json!({"title": "Hades", "store": "gog", "game": "1", "job": "gone",
        "environment": "game-1111", "question": "no_cloud", "removed": true,
        "device": device.map(|d| d["id"].clone())});
    let change = change.as_object().unwrap().clone();
    entry.as_object_mut().unwrap().extend(change);
    let journal = json!({"version": 1, "games": {&game: entry}});
    fs::write(folder.join("journal.json"), journal.to_string()).unwrap();
    chmod(&folder.join("journal.json"), "600");
    game
}

/// A restarted host asks a waiting saves question once.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_host_asks_the_waiting_saves_question() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let game = waiting_uninstall(&f, Some(&group.laptop), json!({}));
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let list = host.op(json!({"type": "notifications.list"})).await;
    let open: Vec<&Value> = list["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["resolved"] == false)
        .collect();
    assert_eq!(open.len(), 1, "{list}");
    assert_eq!(open[0]["action"]["kind"], "ask");

    // The device that started it, and any other one, may answer; the path stays here.
    let ask = asks(&host, &group.tv).await.remove(0);
    assert_eq!(
        (&ask["game"], &ask["game_title"]),
        (&json!(game), &json!("Hades"))
    );
    assert_eq!(asks(&host, &group.laptop).await[0]["mine"], true);
    let (status, done) = answer(&host, &group.tv, &ask, "keep").await;
    assert_eq!((status, &done["done"]), (200, &json!("kept")), "{done}");
    assert!(done.get("kept").is_none() && !done.to_string().contains('/'));
    let kept = data.join(format!("kept-saves/{game}/Saved Games/g/save.dat"));
    assert!(kept.is_file());
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// A Play runs in another process and ends the uninstall's entry there: the question and its
/// notification go at once, not at the next minute.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_clears_the_saves_question_at_once() {
    let f = fixture();
    waiting_uninstall(&f, None, json!({}));
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    // Long enough for the host to have seen the entry.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(owner_asks(&host).await.len(), 1);
    let journal = data.join("uninstall-saves/journal.json");
    let next = journal.with_extension("next");
    fs::write(&next, r#"{"version": 1, "games": {}}"#).unwrap();
    chmod(&next, "600");
    fs::rename(&next, &journal).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !owner_asks(&host).await.is_empty() {
        assert!(Instant::now() < deadline, "the question stays open");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The same sweep closes the notification, just after the question.
    let open = |n: &Value| n["resolved"] == false && n["action"]["kind"] == "ask";
    loop {
        let list = host.op(json!({"type": "notifications.list"})).await;
        if !list["notifications"].as_array().unwrap().iter().any(open) {
            break;
        }
        assert!(Instant::now() < deadline, "the notification stays: {list}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_that_is_back_closes_its_saves_question() {
    let f = fixture();
    waiting_uninstall(&f, None, json!({}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = owner_asks(&host).await.remove(0);
    // As a Play in another process does: the entry goes, the record does not know.
    let data = mygs_library::layout::data(&host.f.inputs.data_home);
    let journal = json!({"version": 1, "games": {}});
    fs::write(
        data.join("uninstall-saves/journal.json"),
        journal.to_string(),
    )
    .unwrap();
    let late = json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
        "choice": "delete"});
    let late = host.op(late).await;
    assert_eq!(late["error"]["code"], "ask-answered", "{late}");
    assert!(owner_asks(&host).await.is_empty());
    let environments = mygs_runners::EnvironmentStore::new(config_root(&host.f), data);
    assert!(
        environments.record("game-1111").is_ok(),
        "nothing was removed"
    );
    host.shutdown().await.unwrap();
}

/// Where a launch reads the compatibility settings: the pinned test home.
fn tool_root() -> PathBuf {
    hermetic_home();
    mygs_runners::CompatibilityConfig::root_from_home().unwrap()
}

/// A local Windows game pinned to a version that is gone. Answers its library id.
fn pinned_game(f: &Fixture) -> String {
    // The test home is shared by every test of this binary.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (key, environment) = (format!("pinned-{n}"), format!("pinned-win-{n}"));
    let config = tool_root();
    let environments = mygs_runners::EnvironmentStore::with_config_root(config.clone()).unwrap();
    let arch = mygs_runners::WindowsArch::Win64;
    environments.create(&environment, arch).unwrap();
    let exe = f.base.join("pinned.exe");
    fs::write(&exe, "fixture").unwrap();
    let game: mygs_library::local::LocalGame = serde_json::from_value(json!({"key": key,
        "name": "Pinned", "executable": exe, "cwd": f.base, "platform": "windows",
        "environment_id": environment}))
    .unwrap();
    let id = game.library_game().id;
    fs::write(&f.inputs.local_games, json!({"games": [game]}).to_string()).unwrap();
    pin_to_missing(f, &id);
    id
}

/// Pins `id` to a version that is not there, where the library and a launch read it.
fn pin_to_missing(f: &Fixture, id: &str) {
    let pin = |tag: &str| mygs_runners::CompatibilityConfig {
        family: "ge-proton".into(),
        version: f
            .base
            .join(format!("tools/proton-{tag}/proton"))
            .display()
            .to_string(),
        ..Default::default()
    };
    for root in [tool_root(), config_root(f)] {
        mygs_runners::update_game_settings(&root, id, |s| {
            s.runtime = Some(pin("GE-Proton10-26"));
            Ok(())
        })
        .unwrap();
    }
}

/// A Windows game installed from Epic, pinned to a missing version. Legendary is a script.
async fn epic_game(f: &Fixture) -> String {
    let root = config_root(f).join("epic");
    put(&root, "game/fixture.exe", b"fixture");
    put(
        &f.base,
        "legendary-fixture",
        br##"#!/usr/bin/python3
import json,os,sys
from pathlib import Path
a=sys.argv[1:]
game=str(Path(os.environ['LEGENDARY_CONFIG_PATH']).parent/'game')
if a[0]=='list-games':
    print(json.dumps([{'app_name':'pinned','app_title':'Epic Fixture'}]))
elif a[0]=='list-installed':
    print(json.dumps([{'app_name':'pinned','title':'Epic Fixture','install_path':game,'executable':'fixture.exe','platform':'Windows','can_run_offline':True}]))
else:
    sys.exit(2)
"##,
    );
    let helper = f.base.join("legendary-fixture");
    chmod(&helper, "700");
    // The same instance the host started below uses.
    let epic = host_daemon::stores::epic_service(&root).unwrap();
    let config = json!({"config": {"legendaryExecutable": helper}});
    epic.request("epic.config.save", config).await.unwrap();
    epic.request("epic.sync", json!({})).await.unwrap();
    let id = sha256_hex("epicgames:pinned");
    pin_to_missing(f, &id);
    id
}

/// A Windows game MyGS installed from Steam, pinned to a missing version.
fn steam_game(f: &Fixture) -> String {
    let root = config_root(f).join("steam");
    let install = root.join("managed/steamapps/common/Fixture");
    put(&install, "game.exe", b"fixture");
    let manifest =
        br#""AppState" { "appid" "777" "installdir" "Fixture" "buildid" "1" "StateFlags" "4" }"#;
    put(&root, "managed/steamapps/appmanifest_777.acf", manifest);
    let game = json!({"app_id": "777", "title": "Steam Fixture", "installed": true,
        "managed": true, "platform": "windows", "install_path": install,
        "launch_readiness": "ready",
        "launch": {"executable": install.join("game.exe"), "cwd": install}});
    fs::write(
        root.join("library.json"),
        json!({"games": [game]}).to_string(),
    )
    .unwrap();
    let id = sha256_hex("steam:777");
    pin_to_missing(f, &id);
    id
}

/// A refused Play of `game` from a device and on the host asks the same question.
async fn asks_from_both(f: Fixture, group: Group, game: &str, title: &str) {
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    refused_play(&host, &group.tv, game).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    assert_eq!(ask["question"]["title"], "GE-Proton10-26 is not installed");
    assert_eq!(
        (&ask["game_title"], &ask["mine"]),
        (&json!(title), &json!(true))
    );
    let (status, done) = answer(&host, &group.tv, &ask, "cancel").await;
    assert_eq!(status, 200, "{done}");

    let start = json!({"type": "start-local-game", "game": game});
    let refused = host.op(start).await;
    assert_eq!(refused["error"]["code"], "runtime-required", "{refused}");
    let ask = owner_asks(&host).await.remove(0);
    assert_eq!((&ask["game"], &ask["mine"]), (&json!(game), &json!(true)));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_pin_of_an_epic_game_asks() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let game = epic_game(&f).await;
    asks_from_both(f, group, &game, "Epic Fixture").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_pin_of_a_steam_game_asks() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let game = steam_game(&f);
    asks_from_both(f, group, &game, "Steam Fixture").await;
}

async fn refused_play(host: &Host, client: &Value, game: &str) {
    let body = json!({"game": game});
    let path = "/mygs/internal/resolve-launch";
    let (status, refused) = call(host, client, "POST", path, body).await;
    let code = &refused["error"];
    assert_eq!(
        (status, code),
        (409, &json!("runtime-required")),
        "{refused}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_pin_asks_the_device_that_streams() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let game = pinned_game(&f);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    refused_play(&host, &group.tv, &game).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    assert_eq!(ask["question"]["title"], "GE-Proton10-26 is not installed");
    assert_eq!(
        (&ask["mine"], &ask["present"]),
        (&json!(true), &json!("window"))
    );
    assert_eq!(
        (&ask["game"], &ask["game_title"]),
        (&json!(game), &json!("Pinned"))
    );
    // Playing from another device moves the question there.
    refused_play(&host, &group.laptop, &game).await;
    let moved = asks(&host, &group.laptop).await.remove(0);
    assert_eq!((&moved["id"], &moved["mine"]), (&ask["id"], &json!(true)));
    assert_eq!(asks(&host, &group.tv).await[0]["mine"], false);
    let (status, done) = answer(&host, &group.laptop, &moved, "cancel").await;
    assert_eq!(
        (status, &done["done"]),
        (200, &json!("cancelled")),
        "{done}"
    );
    assert!(owner_asks(&host).await.is_empty());

    // Another version picked since then ends the question, and stays picked.
    refused_play(&host, &group.tv, &game).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    let config = tool_root();
    mygs_runners::update_game_settings(&config, &game, |s| {
        s.runtime.as_mut().unwrap().version = "/tools/proton-GE-Proton10-27/proton".into();
        Ok(())
    })
    .unwrap();
    let (status, late) = answer(&host, &group.tv, &ask, "cancel").await;
    assert_eq!(
        (status, &late["error"]["code"]),
        (409, &json!("ask-answered"))
    );
    let settings = mygs_runners::game_settings(&config, &game).unwrap();
    assert!(settings.runtime.unwrap().version.contains("10-27"));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_pin_asks_after_a_local_start() {
    let f = fixture();
    let game = pinned_game(&f);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    // The launcher asks the host for the plan and is refused.
    let started = host
        .op(json!({"type": "start-local-game", "game": game}))
        .await;
    let code = &started["error"]["code"];
    assert_eq!(code, "runtime-required", "{started}");
    let deadline = Instant::now() + Duration::from_secs(20);
    let ask = loop {
        if let Some(ask) = owner_asks(&host).await.pop() {
            break ask;
        }
        assert!(Instant::now() < deadline, "never asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!((&ask["game"], &ask["mine"]), (&json!(game), &json!(true)));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_download_with_remote_install_off() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    let game = pinned_game(&f);
    let prefs = "[host]\nremote_install=false\n".to_owned();
    let mut host = sockets_up(start_on(f, false, Some(prefs), None)).await;
    refused_play(&host, &group.tv, &game).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    let (status, refused) = answer(&host, &group.tv, &ask, "download").await;
    let code = &refused["error"]["code"];
    assert_eq!((status, code), (403, &json!("remote-install-off")));
    assert_eq!(owner_asks(&host).await[0]["id"], ask["id"]);
    host.shutdown().await.unwrap();
}

/// The game is gone, so nothing can upload its progress later: the saves may be kept instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_upload_asks_what_to_do_with_the_saves() {
    let f = fixture();
    let question = json!({"question": "not_uploaded", "store": "epic"});
    waiting_uninstall(&f, None, question);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = owner_asks(&host).await.remove(0);
    // Nobody is signed in to this store, so nothing can be uploaded.
    let upload = json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
        "choice": "upload"});
    let reply = host.op(upload).await;
    assert_eq!(reply["done"], "asked", "{reply}");
    assert_eq!(reply["next"]["question"]["id"], "saves-no-cloud", "{reply}");
    let again = owner_asks(&host).await;
    assert_eq!((again.len(), &again[0]["id"]), (1, &ask["id"]));
    assert_ne!(again[0]["revision"], ask["revision"]);
    let environments = mygs_runners::EnvironmentStore::new(
        config_root(&host.f),
        mygs_library::layout::data(&host.f.inputs.data_home),
    );
    assert!(environments.has_saves("game-1111").unwrap());
    host.shutdown().await.unwrap();
}

/// GOG has no cloud: "Upload first" can never work, so the saves may be kept instead.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_to_a_store_without_a_cloud_asks_what_to_do_with_the_saves() {
    let f = fixture();
    let group = group(&f.base.join("profile"));
    waiting_uninstall(&f, None, json!({"question": "not_uploaded"}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    let (status, reply) = answer(&host, &group.tv, &ask, "upload").await;
    assert_eq!((status, &reply["done"]), (200, &json!("asked")), "{reply}");
    let next = &reply["next"];
    assert_eq!(next["question"]["id"], "saves-no-cloud", "{reply}");
    assert_eq!(asks(&host, &group.tv).await.len(), 1);
    let (_, done) = answer(&host, &group.tv, next, "keep").await;
    assert_eq!(done["done"], "kept", "{done}");
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// A host that stopped while "Upload first" ran asks again: the same question, or the journal's
/// when that has moved on to the next one.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_answer_is_asked_again() {
    for (journal, id, choice) in [
        ("not_uploaded", "saves-not-uploaded", "delete"),
        ("no_cloud", "saves-no-cloud", "keep"),
    ] {
        let f = fixture();
        let game = waiting_uninstall(&f, None, json!({"question": journal}));
        let data = mygs_library::layout::data(&f.inputs.data_home);
        let question = json!({"id": "saves-not-uploaded", "title": "Latest progress",
            "choices": [{"id": "upload", "label": "Upload first", "default": true},
                {"id": "delete", "label": "Delete saves", "role": "danger"}]});
        let new = NewRecord {
            subject: Subject::UninstallSaves { game: game.clone() },
            origin: None,
            approval: false,
            background: false,
            game: Some(game),
            game_title: Some("Hades".into()),
            question: mygs_page::question::sanitize(serde_json::from_value(question).unwrap())
                .unwrap(),
            expires: None,
        };
        let store = Asks::new(&data.join("asks"));
        let old = store.post(new, 1).unwrap();
        let _ = store
            .take(
                &old.id,
                old.revision,
                "upload",
                &Default::default(),
                "",
                None,
                2,
            )
            .unwrap();
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        let open = owner_asks(&host).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["question"]["id"], id);
        let reply = host
            .op(json!({"type": "ask.answer", "id": open[0]["id"],
                "revision": open[0]["revision"], "choice": choice}))
            .await;
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(owner_asks(&host).await.is_empty());
        host.shutdown().await.unwrap();
    }
}

/// A question that was answered, or whose saves went before the host stopped, is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_asks_nothing_that_is_settled() {
    for gone in [false, true] {
        let f = fixture();
        let change = if gone {
            json!({})
        } else {
            json!({"choice": "keep"})
        };
        waiting_uninstall(&f, None, change);
        let data = mygs_library::layout::data(&f.inputs.data_home);
        let environments = mygs_runners::EnvironmentStore::new(config_root(&f), data.clone());
        if gone {
            environments.remove_environment("game-1111").unwrap();
        }
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        assert!(owner_asks(&host).await.is_empty(), "gone={gone}");
        let journal = fs::read_to_string(data.join("uninstall-saves/journal.json")).unwrap();
        assert_eq!(journal.contains("Hades"), !gone, "{journal}");
        host.shutdown().await.unwrap();
    }
}

/// "Use default" leaves nothing missing: the next Play gets past the tool, for each store.
#[tokio::test(flavor = "multi_thread")]
async fn use_default_lets_the_next_play_go_on() {
    // A process of its own: the default tool is the whole test home's.
    if isolated_steam_client("asks::use_default_lets_the_next_play_go_on") {
        return;
    }
    let mut f = fixture();
    // As on a real host, where the library and a launch read the same folder.
    let home = tool_root();
    fs::create_dir_all(&home).unwrap();
    chmod(&home, "700");
    f.inputs.local_games = home.join("local-games.json");
    let group = group(&f.base.join("profile"));
    let games = [pinned_game(&f), epic_game(&f).await, steam_game(&f)];
    let default = f.base.join("tools/GE-Proton10-27");
    put(&default, "proton", b"#!/bin/sh\nexit 0\n");
    chmod(&default.join("proton"), "755");
    let manifest = br#""manifest" { "compatmanager_layer_name" "proton" }"#;
    put(&default, "toolmanifest.vdf", manifest);
    // A game MyGS installs from Steam gets a Windows setup of its own.
    let environments = mygs_runners::EnvironmentStore::with_config_root(home.clone()).unwrap();
    let arch = mygs_runners::WindowsArch::Win64;
    environments.create("steam-win", arch).unwrap();
    mygs_runners::update_game_settings(&home, &games[2], |s| {
        s.environment_id = Some("steam-win".into());
        Ok(())
    })
    .unwrap();
    // The files of a Steam client, which Proton needs for a Steam game.
    put(&f.base, "Steam/linux64/steamclient.so", b"fixture");
    chmod(&f.base.join("Steam/linux64/steamclient.so"), "755");
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: default.join("proton").display().to_string(),
        ..Default::default()
    }
    .save(&home)
    .unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    for game in &games {
        refused_play(&host, &group.tv, game).await;
        let ask = asks(&host, &group.tv).await.remove(0);
        let first = &ask["question"]["choices"][0];
        assert_eq!(first["label"], "Use default (GE-Proton10-27)", "{ask}");
        let (status, done) = answer(&host, &group.tv, &ask, "default").await;
        assert_eq!((status, &done["then"]), (200, &json!("play")), "{done}");
        let settings = mygs_runners::game_settings(&home, game).unwrap();
        assert!(settings.runtime.is_none());

        let body = json!({"game": game});
        let path = "/mygs/internal/resolve-launch";
        let (_, next) = call(&host, &group.tv, "POST", path, body).await;
        assert_ne!(next["error"], "runtime-required", "{next}");
        assert!(asks(&host, &group.tv).await.is_empty());
        let (_, library) = call(&host, &group.tv, "GET", "/mygs/v1/library", Value::Null).await;
        let games = library["games"].as_array().unwrap();
        let listed = games.iter().find(|g| g["id"] == game.as_str()).unwrap();
        assert_eq!(listed["launch_ready"], true, "{listed}");
    }
    host.shutdown().await.unwrap();
}

/// A removal the host refuses is told with the game and the reason, never with a path,
/// and the question stays until it worked.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_removal_is_told_and_can_be_tried_again() {
    let prefix = |f: &Fixture| {
        mygs_library::layout::data(&f.inputs.data_home).join("environments/game-1111")
    };
    let close = |f: &Fixture, mode: &str| {
        chmod(&prefix(f).join("drive_c/users/steamuser"), mode);
        fs::read_dir(prefix(f).join("drive_c/users/steamuser")).is_err()
    };

    // With a question: the same one comes back with the reason.
    let f = fixture();
    let group = group(&f.base.join("profile"));
    waiting_uninstall(&f, Some(&group.tv), json!({}));
    if !close(&f, "000") {
        return;
    }
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = asks(&host, &group.tv).await.remove(0);
    let (status, reply) = answer(&host, &group.tv, &ask, "delete").await;
    assert_eq!((status, &reply["done"]), (200, &json!("asked")), "{reply}");
    let next = &reply["next"];
    let line = next["question"]["body"].as_str().unwrap();
    assert!(
        line.contains("Hades") && line.contains("cannot be read"),
        "{line}"
    );
    assert!(!reply.to_string().contains("steamuser"), "{reply}");
    assert_eq!(next["question"]["id"], "saves-no-cloud");
    close(&host.f, "700");
    let (_, kept) = answer(&host, &group.tv, next, "keep").await;
    assert_eq!(kept["done"], "kept", "{kept}");
    host.shutdown().await.unwrap();

    // Without one: a notice, on every device. A removal that stopped half way, with a rest
    // that still cannot be removed.
    let f = fixture();
    let group = super::asks::group(&f.base.join("profile"));
    let refused = json!({"question": null, "removed": false, "ended": true,
        "refused": "unreadable"});
    waiting_uninstall(&f, None, refused);
    let rest = prefix(&f).with_file_name(".removing-game-1111");
    fs::rename(prefix(&f), &rest).unwrap();
    let closed = rest.join("drive_c/closed");
    fs::create_dir_all(closed.join("inner")).unwrap();
    chmod(&closed, "500");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    let notice = loop {
        let (_, body) = call(
            &host,
            &group.tv,
            "GET",
            "/mygs/v1/notifications",
            Value::Null,
        )
        .await;
        if let Some(notice) = body["items"].as_array().unwrap().first() {
            break notice.clone();
        }
        assert!(Instant::now() < deadline, "never told");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(notice["title"], "Windows setup not removed");
    let line = notice["body"].as_str().unwrap();
    assert!(
        line.contains("Hades") && line.contains("cannot be read"),
        "{line}"
    );
    chmod(&closed, "700");
    host.shutdown().await.unwrap();
}

/// The reason of a refusal goes with it: a later answer that fails for another cause does not
/// say that the setup was not removed.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_that_is_over_is_not_repeated() {
    let f = fixture();
    let user = mygs_library::layout::data(&f.inputs.data_home)
        .join("environments/game-1111/drive_c/users/steamuser");
    waiting_uninstall(
        &f,
        None,
        json!({"question": "not_uploaded", "store": "epic", "removed": false, "ended": true,
            "refused": "in_use"}),
    );
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    // The start tried again, and it worked: only the saves are left to ask about.
    let deadline = Instant::now() + Duration::from_secs(20);
    let ask = loop {
        let ask = owner_asks(&host).await.pop();
        if let Some(ask) = ask.filter(|a| a["question"].get("body").is_none()) {
            break ask;
        }
        assert!(Instant::now() < deadline, "the old reason stayed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let answer = |ask: &Value, choice: &str| {
        json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
            "choice": choice})
    };
    chmod(&user, "000");
    if fs::read_dir(&user).is_ok() {
        return;
    }
    let refused = host.op(answer(&ask, "upload")).await;
    assert!(refused["next"]["question"]["body"].is_string(), "{refused}");
    chmod(&user, "700");
    // Nobody is signed in to this store: the upload fails, and nothing is said of the setup.
    let failed = host.op(answer(&refused["next"], "upload")).await;
    assert_eq!(failed["done"], "asked", "{failed}");
    let ask = owner_asks(&host).await.remove(0);
    assert!(ask["question"].get("body").is_none(), "{ask}");
    host.shutdown().await.unwrap();
}
