#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_management_reads_share_one_owned_backend_start() {
    const FLAG: &str = "MYGS_BACKEND_LIFECYCLE_PROBE";
    if std::env::var_os(FLAG).is_none() {
        // Environment and OnceLock desktop state are isolated in a child
        // test process, so parallel tests never observe temporary HOME.
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        for folder in ["home", "config", "data", "run"] {
            std::fs::create_dir(temp.path().join(folder)).unwrap();
        }
        std::fs::set_permissions(
            temp.path().join("run"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let stub = temp.path().join("mygs-host-stub");
        std::fs::write(&stub,r#"#!/usr/bin/python3
import json,os,pathlib,socket,time
root=pathlib.Path(__file__).parent
with (root/'starts').open('a') as count: count.write(str(os.getpid())+'\n')
while not (root/'allow-ready').exists(): time.sleep(.005)
folder=pathlib.Path(os.environ['XDG_RUNTIME_DIR'])/'SOCKETS'
folder.mkdir(mode=0o700,exist_ok=True)
server=socket.socket(socket.AF_UNIX);server.bind(str(folder/'control.sock'));os.chmod(folder/'control.sock',0o600);server.listen()
while True:
 conn,_=server.accept();buf=b''
 with conn:
  while not buf.endswith(b'\n'):
   data=conn.recv(4096)
   if not data: break
   buf+=data
  if not buf: continue
  request=json.loads(buf)
  result={'ok':True,'stop_after_game':False,'management_operations_active':False}
  if request['type']=='management-operation':result={'ok':True,'result':{'pid':os.getpid(),'operation':request['operation']}}
  data=json.dumps(result).encode();header=json.dumps({'status':200,'content_type':'application/json','length':len(data)}).encode()
  conn.sendall(header+b'\n'+data)
  if request['type']=='shutdown':break
server.close();(folder/'control.sock').unlink()
"#.replace("SOCKETS", mygs_library::layout::SOCKETS)).unwrap(); // the child's home is fresh
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bridge::tests::concurrent_management_reads_share_one_owned_backend_start",
                "--nocapture",
            ])
            .env(FLAG, temp.path())
            .env("HOME", temp.path().join("home"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("XDG_DATA_HOME", temp.path().join("data"))
            .env("XDG_RUNTIME_DIR", temp.path().join("run"))
            .env("MYGS_HOST_BINARY", stub)
            .env("MYGS_SYSTEMCTL", "")
            .env_remove("MYGS_INSTANCE")
            .env_remove("MYGS_PROFILE_DIR")
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(20), child)
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(FLAG).unwrap());
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // The detached stub outlives this process unless killed.
            for pid in std::fs::read_to_string(self.0.join("starts"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.parse::<i32>().ok())
            {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
    let _cleanup = Cleanup(root.clone());
    let first = tokio::spawn(async {
        management_operation(
            "steam.native-saves.status",
            &json!({"environmentId":"fixture"}),
        )
        .await
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let pid: u32 = loop {
        if let Some(pid) = std::fs::read_to_string(root.join("starts"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(tokio::time::Instant::now() < deadline, "stub did not start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let mut second = tokio::spawn(async {
        management_operation("steam.preparation", &json!({"environmentId":"fixture"})).await
    });
    // The stub cannot become ready until explicitly released. A correct
    // second read queues behind startup rather than reporting an error.
    let early = tokio::time::timeout(Duration::from_millis(100), &mut second).await;
    std::fs::write(root.join("allow-ready"), b"ready").unwrap();
    let a = first.await.unwrap();
    let b = match early {
        Ok(result) => result.unwrap(),
        Err(_) => second.await.unwrap(),
    };
    crate::host_service::stop(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(a.is_ok(), "{a:?}");
    assert!(b.is_ok(), "{b:?}");
    assert_eq!(a.unwrap()["pid"], pid);
    assert_eq!(b.unwrap()["pid"], pid);
    assert_eq!(
        std::fs::read_to_string(root.join("starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

use super::*;

mod alone;
mod extension_store;
mod group;
mod host_process;
mod launch_options;
mod links;
#[test]
fn standalone_attempt_is_a_bounded_launch_choice_without_a_settings_write() {
    assert_eq!(
        launch_action(&json!({"steamBackend":"standalone"}))
            .unwrap()
            .as_deref(),
        Some("standalone")
    );
    assert_eq!(
        launch_action(&json!({"steamBackend":"standalone","launchAction":"cloud-retry"}))
            .unwrap()
            .as_deref(),
        Some("standalone-cloud-retry")
    );
    assert_eq!(
        launch_action(&json!({"steamBackend":"hybrid"}))
            .unwrap()
            .as_deref(),
        Some("steam-client")
    );
    assert!(launch_action(&json!({"steamBackend":"hybrid","launchAction":"cloud-retry"})).is_err());
    assert!(launch_action(&json!({"steamBackend":"auto"})).is_err());
    assert!(
        launch_action(&json!({"steamBackend":"standalone","launchAction":"installer"})).is_err()
    );
}
#[test]
fn game_ready_progress_keeps_the_starting_game_stage() {
    let frame = json!({"mygs_launch_progress":3,"phase":"starting",
        "stages":["checking","starting_game","playing"],"stage":"starting_game","note":"slow"});
    assert_eq!(startup_progress(&frame).unwrap(), Some("starting"));
    let mut wrong = frame;
    wrong["phase"] = json!("preparing");
    assert!(startup_progress(&wrong).is_err());
}

#[tokio::test(start_paused = true)]
async fn game_ready_progress_allows_a_sixty_second_first_frame() {
    use tokio::io::AsyncWriteExt;
    use tokio::time::{Duration, Instant};

    let (mut reader, mut writer) = tokio::io::duplex(512);
    tokio::spawn(async move {
        let progress = json!({"mygs_launch_progress":3,"phase":"starting",
            "stages":["starting_game","playing"],"stage":"starting_game","note":null});
        writer
            .write_all(format!("{progress}\n").as_bytes())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        writer.write_all(b"{\"ok\":true}\n").await.unwrap();
    });
    let report = Mutex::new(ReceiverReport::connecting());
    let started = Instant::now();
    assert_eq!(
        follow_startup(&mut reader, &report, "starting", started)
            .await
            .unwrap()["ok"],
        true
    );
    assert_eq!(started.elapsed(), Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn preparation_ends_at_180_s_unless_a_frame_carries_update_progress() {
    use tokio::io::AsyncWriteExt;
    use tokio::time::{Duration, Instant};

    // Preparing frames every 10 s for 200 s, the first with or without update progress.
    let follow = |progress: bool| async move {
        let (mut reader, mut writer) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            for at in 0..20 {
                let mut frame = json!({"mygs_launch_progress":2,"phase":"preparing",
                    "stages":["checking","starting_game","playing"],"stage":"checking","note":null});
                if progress && at == 0 {
                    frame["progress"] = json!(0.0);
                }
                let _ = writer.write_all(format!("{frame}\n").as_bytes()).await;
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            let _ = writer.write_all(b"{\"ok\":true}\n").await;
        });
        let started = Instant::now();
        let result = follow_startup(&mut reader, &Mutex::default(), "preparing", started).await;
        (result, started.elapsed())
    };
    let (result, elapsed) = follow(false).await;
    assert!(result.is_err());
    assert_eq!(elapsed, Duration::from_secs(180));
    let (result, elapsed) = follow(true).await;
    assert_eq!(result.unwrap()["ok"], true);
    assert_eq!(elapsed, Duration::from_secs(200));
}

#[test]
fn startup_progress_is_versioned_and_never_an_acceptance() {
    assert_eq!(
        startup_progress(&json!({"mygs_launch_progress":1,"phase":"preparing"})).unwrap(),
        Some("preparing")
    );
    assert_eq!(startup_progress(&json!({"ok":true})).unwrap(), None);
    let v2 = |stage: &str, note: Value| {
        json!({"mygs_launch_progress":2,"phase":"preparing",
            "stages":["checking","signing_in","playing"],"stage":stage,"note":note})
    };
    for note in [Value::Null, json!("slow"), json!("repeat")] {
        assert_eq!(
            startup_progress(&v2("signing_in", note)).unwrap(),
            Some("preparing")
        );
    }
    // Steam's first-run setup: named by the host without being listed.
    assert_eq!(
        startup_progress(&v2("setting_up_steam", Value::Null)).unwrap(),
        Some("preparing")
    );
    // The UI reads stage, stages and note beside the phase; a v1 frame leaves them null.
    let mut report = ReceiverReport::default();
    report.progress(v2("signing_in", json!("repeat")));
    assert_eq!(
        (
            report.phase.as_str(),
            &report.launch["stage"],
            &report.launch["note"]
        ),
        ("preparing", &json!("signing_in"), &json!("repeat"))
    );
    report.progress(json!({"mygs_launch_progress":1,"phase":"starting"}));
    assert_eq!(
        (report.phase.as_str(), &report.launch["stage"]),
        ("starting", &Value::Null)
    );
    let mut extra = v2("checking", Value::Null);
    extra["ok"] = json!(true);
    let mut missing = v2("checking", Value::Null);
    missing.as_object_mut().unwrap().remove("note");
    let mut unknown_listed = v2("checking", Value::Null);
    unknown_listed["stages"] = json!(["checking", "made_up"]);
    // A store update's progress: only while preparing, only 0 to 1.
    let mut updating = v2("checking", Value::Null);
    updating["progress"] = json!(0.4);
    assert_eq!(startup_progress(&updating).unwrap(), Some("preparing"));
    report.progress(updating.clone());
    assert_eq!(report.step("progress"), &json!(0.4));
    let mut too_far = updating.clone();
    too_far["progress"] = json!(1.5);
    let mut starting = updating.clone();
    starting["phase"] = json!("starting");
    for malformed in [
        too_far,
        starting,
        v2("made_up", Value::Null),
        v2("checking", json!("fast")),
        extra,
        missing,
        unknown_listed,
        json!({"mygs_launch_progress":3,"phase":"preparing"}),
        json!({"mygs_launch_progress":2,"phase":"preparing"}),
        json!({"mygs_launch_progress":1,"phase":"accepted"}),
        json!({"mygs_launch_progress":1,"phase":"starting","ok":true}),
    ] {
        assert!(startup_progress(&malformed).is_err());
    }
}
#[tokio::test]
async fn a_status_names_the_hosts_step_from_its_first_frame_until_the_game_is_accepted() {
    let steps = |report: &ReceiverReport| {
        (
            report.phase.clone(),
            report.step("stage").clone(),
            report.step("stages").clone(),
            report.step("note").clone(),
        )
    };
    let nothing = |phase: &str| (phase.to_owned(), Value::Null, Value::Null, Value::Null);
    // A receiver that still connects is on no step: `starting` here read as Starting game
    // and hid every step the host named after it.
    let report = Mutex::new(ReceiverReport::connecting());
    assert_eq!(steps(&report.lock().unwrap()), nothing("connecting"));
    let stages = json!(["checking", "signing_in", "starting_game", "playing"]);
    let frame = |phase: &str, stage: &str, note: Value| {
        let frame = json!({"mygs_launch_progress":2,"phase":phase,
            "stages":stages,"stage":stage,"note":note});
        format!("{frame}\n")
    };
    let said = |text: String| std::io::Cursor::new(text.into_bytes());
    // Signing in is slow: the status names the stage, the list and the note.
    let mut output = said(frame("preparing", "signing_in", json!("slow")));
    let started = tokio::time::Instant::now();
    assert!(
        follow_startup(&mut output, &report, "preparing", started)
            .await
            .is_err(),
        "the receiver left before its reply"
    );
    assert_eq!(
        steps(&report.lock().unwrap()),
        (
            "preparing".to_owned(),
            json!("signing_in"),
            stages.clone(),
            json!("slow")
        )
    );
    // Starting game may be said again when it turns slow, then the reply ends the wait.
    let mut output = said(
        frame("starting", "starting_game", Value::Null)
            + &frame("starting", "starting_game", json!("slow"))
            + "{\"ok\":true,\"running\":\"fixture\"}\n",
    );
    let reply = follow_startup(&mut output, &report, "preparing", started)
        .await
        .unwrap();
    assert_eq!(reply["running"], "fixture");
    let mut report = report.into_inner().unwrap();
    assert_eq!(
        steps(&report),
        (
            "starting".to_owned(),
            json!("starting_game"),
            stages.clone(),
            json!("slow")
        )
    );
    // Preparation cannot come back once startup began.
    let mut output = said(frame("preparing", "checking", Value::Null));
    assert!(
        follow_startup(&mut output, &Mutex::default(), "starting", started)
            .await
            .is_err()
    );
    // The frame outlives the launch. A playing, stopping, stopped or failed receiver names
    // no step: not a note on Playing, and not the next launch's step.
    for phase in ["accepted", "stopping", "stopped", "failed", ""] {
        report.phase = phase.into();
        assert_eq!(steps(&report), nothing(phase));
    }
}
/// A sign-out tells the host whether this app is starting or receiving a game; the host
/// refuses it for stores that need an idle host.
#[test]
fn a_sign_out_carries_the_apps_own_game() {
    let request =
        |starting, receiver| sign_out_request(&json!({"store": "steam"}), starting, receiver);
    assert_eq!(request(false, false)["clientPlaying"], false);
    assert_eq!(request(true, false)["clientPlaying"], true);
    assert_eq!(request(false, true)["clientPlaying"], true);
    assert_eq!(request(false, false)["store"], "steam");
}
#[tokio::test]
async fn owned_backend_control_rejects_a_different_socket_process() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("control.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let (_peer, _) = listener.accept().await.unwrap();
    assert!(ensure_owned_peer(&stream, std::process::id()).is_ok());
    assert!(ensure_owned_peer(&stream, std::process::id() + 1).is_err());
}

#[test]
fn store_operations_are_not_generic_control_kinds() {
    assert!(!allowed_control("downloads.preferences.save"));
}

#[tokio::test]
async fn store_and_download_mutations_are_owner_local() {
    for action in [
        "store.list",
        "store.account",
        "store.sign-in",
        "store.sign-out",
        "store.library",
        "store.sync",
        "store.update",
        "store.verify",
        "store.repair",
        "store.move",
        "store.import",
        "store.web-sign-in.status",
        "store.web-sign-in.cancel",
    ] {
        assert!(
            store_dispatch(action, &json!({"hostId":"remote","store":"steam"}))
                .await
                .unwrap_err()
                .to_string()
                .contains("this device only"),
            "{action}"
        );
    }
    // A remote uninstall goes to that host, but only for a named game.
    assert!(
        store_dispatch(
            "store.uninstall",
            &json!({"hostId":"remote","store":"steam"})
        )
        .await
        .is_err()
    );
    for action in ["steam.status", "steam.cloud.pending"] {
        assert!(
            steam_dispatch(action, &json!({"hostId":"remote"}))
                .await
                .unwrap_err()
                .to_string()
                .contains("this device only")
        );
    }
    assert!(
        downloads_dispatch("downloads.activity", &json!({"hostId":"remote"}))
            .await
            .unwrap_err()
            .to_string()
            .contains("their host")
    );
    // A paired host takes installs and the four job actions through its routes instead.
    assert!(
        jobs_dispatch("jobs.reorder", &json!({"hostId":"remote"}))
            .await
            .unwrap_err()
            .to_string()
            .contains("their host")
    );
}

#[test]
fn retained_steam_runtime_is_discovered_from_its_trusted_exact_path() {
    let _env = lock_env();
    let temporary = tempfile::tempdir().unwrap();
    let runner = temporary
        .path()
        .join("retained-outside-library/Proton - Experimental/proton");
    std::fs::create_dir_all(runner.parent().unwrap()).unwrap();
    std::fs::write(&runner, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&runner);
    std::fs::write(
        runner.parent().unwrap().join("version"),
        "experimental-10.0",
    )
    .unwrap();
    let config = mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Wine,
        family: "wine".into(),
        esync: false,
        fsync: false,
        ..Default::default()
    };
    config.save(temporary.path()).unwrap();
    let before = std::fs::read(temporary.path().join("compatibility.json")).unwrap();
    assert!(
        !config
            .catalogue()
            .unwrap()
            .iter()
            .any(|candidate| candidate.path == runner)
    );
    let hint = json!({"runnerPath":runner,"runnerKind":"proton","runnerProvenance":"selected-installation-recipe"});
    let retained = retained_steam_runtime(&config, &hint)
        .expect("Retained Proton must be available without Steam discovery");
    assert_eq!(retained.default_runner, mygs_runners::RunnerKind::Proton);
    assert_eq!(retained.family, "proton");
    assert_eq!(
        retained.version,
        runner.canonicalize().unwrap().to_string_lossy()
    );
    assert!(
        retained
            .custom_runner_paths
            .contains(&runner.canonicalize().unwrap())
    );
    assert!(!retained.esync && !retained.fsync);
    assert_eq!(config.default_runner, mygs_runners::RunnerKind::Wine);
    assert_eq!(
        std::fs::read(temporary.path().join("compatibility.json")).unwrap(),
        before
    );
    for invalid in [
        json!({"runnerPath":runner,"runnerKind":"wine","runnerProvenance":"selected-installation-recipe"}),
        json!({"runnerPath":runner,"runnerKind":"proton"}),
        json!({"runnerPath":"relative/proton","runnerKind":"proton","runnerProvenance":"selected-installation-recipe"}),
    ] {
        assert!(retained_steam_runtime(&config, &invalid).is_none());
    }
}

#[test]
fn retained_steam_runtime_matches_the_canonical_tool_when_catalogue_keeps_an_alias() {
    let Some(base) = isolated(concat!(
        module_path!(),
        "::retained_steam_runtime_matches_the_canonical_tool_when_catalogue_keeps_an_alias"
    )) else {
        return;
    };
    let home = base.join("home");
    let steam = home.join(".local/share/Steam");
    let runner = steam.join("steamapps/common/Proton - Experimental/proton");
    std::fs::create_dir_all(runner.parent().unwrap()).unwrap();
    std::fs::write(&runner, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&runner);
    std::fs::create_dir_all(home.join(".steam")).unwrap();
    std::os::unix::fs::symlink(&steam, home.join(".steam/steam")).unwrap();
    let config = mygs_runners::CompatibilityConfig::default();
    let canonical = runner.canonicalize().unwrap();
    let catalogue = config.catalogue().unwrap();
    let candidate = catalogue
        .iter()
        .find(|candidate| {
            candidate
                .path
                .canonicalize()
                .is_ok_and(|path| path == canonical)
        })
        .unwrap();
    assert_ne!(
        candidate.path, canonical,
        "First Steam alias should remain in the catalogue"
    );
    let retained = retained_steam_runtime(&config,&json!({"runnerPath":canonical,"runnerKind":"proton","runnerProvenance":"selected-installation-recipe"})).unwrap();
    assert_eq!(retained.version, canonical.to_string_lossy());
    assert_eq!(
        retained
            .resolve(&retained.catalogue().unwrap())
            .unwrap()
            .unwrap()
            .path
            .canonicalize()
            .unwrap(),
        canonical
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn game_options_load_without_a_host_or_optional_steam_preparation_hint() {
    let Some(base) = isolated(concat!(
        module_path!(),
        "::game_options_load_without_a_host_or_optional_steam_preparation_hint"
    )) else {
        return;
    };
    let base = base.as_path();
    let root = mygs_runners::CompatibilityConfig::root_from_home().unwrap();
    let game_id = "ab".repeat(32);
    mygs_runners::save_game_settings(
        &root,
        &game_id,
        &mygs_runners::GameSettings {
            extra_args: vec!["--retained".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let payload = json!({"gameId":game_id});
    let result = compatibility_dispatch("compatibility.game.get", &payload)
        .await
        .unwrap();
    assert_eq!(result["extraArgs"], json!(["--retained"]));
    assert!(result["steamEnvironment"].is_null());
    assert!(
        !base
            .join("run")
            .join(crate::instance().unwrap().daemon_directory)
            .join("control.sock")
            .exists()
    );
    let hint = Arc::new(Mutex::new(
        json!({"ok":false,"error":"Steam preparation unavailable"}),
    ));
    let reply = hint.clone();
    let seen = stub_host(&base.join("run"), move |_| {
        let response = reply.lock().unwrap().clone();
        if response["delay"] == true {
            std::thread::sleep(Duration::from_secs(2));
        }
        response
    });
    let result = compatibility_dispatch("compatibility.game.get", &payload)
        .await
        .unwrap();
    assert_eq!(result["extraArgs"], json!(["--retained"]));
    assert!(result["steamEnvironment"].is_null());
    let trusted = json!({"sourceId":"620","sourceDir":"/trusted/selected/prefix","runnerPath":"/trusted/proton","requiresCopy":true});
    *hint.lock().unwrap() = json!({"ok":true,"result":trusted});
    let result = compatibility_dispatch("compatibility.game.get", &payload)
        .await
        .unwrap();
    assert_eq!(result["steamEnvironment"], trusted);
    assert_eq!(seen.lock().unwrap().len(), 2);
    let retained_tool = base.join("retained/Proton/proton");
    std::fs::create_dir_all(retained_tool.parent().unwrap()).unwrap();
    std::fs::write(&retained_tool, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&retained_tool);
    *hint.lock().unwrap() = json!({"ok":true,"result":{"runnerPath":retained_tool,"runnerKind":"proton","runnerProvenance":"selected-installation-recipe"}});
    mygs_runners::save_game_settings(
        &root,
        &game_id,
        &mygs_runners::GameSettings {
            runtime: Some(mygs_runners::CompatibilityConfig {
                default_runner: mygs_runners::RunnerKind::Native,
                ..Default::default()
            }),
            extra_args: vec!["--retained".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let saved = std::fs::read(root.join("compatibility-games.json")).unwrap();
    let result = compatibility_dispatch("compatibility.game.get", &payload)
        .await
        .unwrap();
    assert_eq!(result["runtime"]["defaultRunner"], "native");
    assert!(
        result["steamEnvironment"].get("runtime").is_none(),
        "Explicit per-game runtime must not be replaced by a source suggestion"
    );
    assert_eq!(
        std::fs::read(root.join("compatibility-games.json")).unwrap(),
        saved
    );
    *hint.lock().unwrap() = json!({"delay":true,"ok":true,"result":trusted});
    let began = std::time::Instant::now();
    let result = compatibility_dispatch("compatibility.game.get", &payload)
        .await
        .unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(result["steamEnvironment"].is_null());
    std::fs::write(
        root.join("compatibility-games.json"),
        "invalid saved settings",
    )
    .unwrap();
    assert!(
        compatibility_dispatch("compatibility.game.get", &payload)
            .await
            .is_err(),
        "Real settings errors must remain visible"
    );
}

#[tokio::test]
async fn storage_operations_stay_on_this_device_and_check_their_fields() {
    for action in [
        "locations.list",
        "locations.add",
        "locations.remove",
        "locations.set-default",
        "locations.sources",
        "locations.set-source",
        "locations.copies",
        "locations.remove-copy",
    ] {
        let error = storage_dispatch(action, &json!({"hostId":"remote"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("their host"), "{action}");
    }
    for (action, payload) in [
        ("locations.add", json!({})),
        ("locations.remove", json!({"path": 3})),
        ("locations.set-source", json!({"path": "/games"})),
        (
            "locations.set-source",
            json!({"source": "steam", "path": 3}),
        ),
    ] {
        assert!(
            storage_dispatch(action, &payload).await.is_err(),
            "{action}"
        );
    }
    for (payload, missing) in [
        (json!({"setup": "one"}), "copy"),
        (json!({"copy": "one"}), "setup"),
    ] {
        let error = storage_dispatch("locations.remove-copy", &payload).await;
        let error = error.unwrap_err().to_string();
        assert_eq!(error, format!("missing or invalid {missing}"));
    }
}

/// Runs `test` again in a child with its own home and XDG directories under a temporary base,
/// since a process reads them once (`mygs_library::home`). The child gets `Some(base)`.
fn isolated(test: &str) -> Option<std::path::PathBuf> {
    const FLAG: &str = "MYGS_BRIDGE_ISOLATED_CASE";
    const BASE: &str = "MYGS_BRIDGE_ISOLATED_BASE";
    let test = test.split_once("::").unwrap().1;
    if std::env::var_os(FLAG).is_some_and(|value| value == test) {
        return std::env::var_os(BASE).map(Into::into);
    }
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    for directory in ["home", "config", "data", "run"] {
        std::fs::create_dir(base.join(directory)).unwrap();
        std::fs::set_permissions(base.join(directory), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(FLAG, test)
        .env(BASE, base)
        .env("HOME", base.join("home"))
        .env("XDG_CONFIG_HOME", base.join("config"))
        .env("XDG_DATA_HOME", base.join("data"))
        .env("XDG_RUNTIME_DIR", base.join("run"))
        .env_remove("XDG_CACHE_HOME")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .status()
        .unwrap();
    assert!(status.success());
    None
}

// Run the bridge against a private compatibility store without changing the parent test environment.
fn compatibility_fixture(test: &str) -> Option<std::path::PathBuf> {
    let test = test.split_once("::").unwrap().1;
    const FLAG: &str = "MYGS_COMPATIBILITY_SAVE_FIXTURE";
    if std::env::var_os(FLAG).is_some() {
        return Some(mygs_runners::CompatibilityConfig::root_from_home().unwrap());
    }
    let temp = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(FLAG, "1")
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path())
        .status()
        .unwrap();
    assert!(status.success());
    None
}

#[tokio::test]
async fn compatibility_save_refuses_play_without_changing_any_field() {
    let Some(root) = compatibility_fixture(concat!(
        module_path!(),
        "::compatibility_save_refuses_play_without_changing_any_field"
    )) else {
        return;
    };
    let game_id = "ab".repeat(32);
    let settings = serde_json::from_value(json!({
        "play": {"fps": 60},
        "extraArgs": ["--retained"]
    }))
    .unwrap();
    mygs_runners::save_game_settings(&root, &game_id, &settings).unwrap();
    let file = root.join("compatibility-games.json");
    let before = std::fs::read(&file).unwrap();
    for payload in [
        json!({"gameId": game_id, "settings": {"play": null, "runtime": {"defaultRunner": "native"}}}),
        json!({"gameId": game_id, "settings": {"play": {"fps": 120}}}),
        json!({"gameId": game_id, "settings": {}, "fields": ["play"]}),
    ] {
        let error = dispatch_typed("compatibility.game.save".into(), payload)
            .await
            .unwrap_err();
        assert_eq!(error["category"], "internal");
        assert_eq!(error["code"], "value-invalid");
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}

#[tokio::test]
async fn compatibility_full_save_preserves_registry_fields() {
    let Some(root) = compatibility_fixture(concat!(
        module_path!(),
        "::compatibility_full_save_preserves_registry_fields"
    )) else {
        return;
    };
    let game_id = "ab".repeat(32);
    let fields = json!({
        "play": {"fps": 120, "refreshRate": 144},
        "perf": {"renderScale": 77, "upscaler": "fsr"},
        "env": ["DXVK_HUD=fps"],
        "proton": {"current": "/tools/proton", "worked": true},
        "reserveControllers": true
    });
    let settings = serde_json::from_value(fields.clone()).unwrap();
    mygs_runners::save_game_settings(&root, &game_id, &settings).unwrap();
    let runtime = json!({"defaultRunner": "native"});
    dispatch_typed(
        "compatibility.game.save".into(),
        json!({"gameId": game_id, "settings": {"runtime": runtime}}),
    )
    .await
    .unwrap();
    let persisted = mygs_runners::game_settings(&root, &game_id).unwrap();
    let persisted = serde_json::to_value(persisted).unwrap();
    assert_eq!(persisted["runtime"]["defaultRunner"], "native");
    for key in ["play", "perf", "env", "proton", "reserveControllers"] {
        assert_eq!(persisted[key], fields[key], "{key}");
    }
}

#[tokio::test]
async fn compatibility_operations_cannot_mutate_remote_hosts() {
    for action in [
        "compatibility.config.get",
        "compatibility.config.save",
        "compatibility.runners",
        "compatibility.game.get",
        "compatibility.game.save",
        "compatibility.runtime-install",
        "compatibility.runtime-remove",
    ] {
        assert!(
            compatibility_dispatch(action, &json!({"hostId":"remote"}))
                .await
                .unwrap_err()
                .to_string()
                .contains("their host")
        );
    }
}

#[tokio::test]
async fn frame_rejects_trailer_and_truncation() {
    for bytes in [
        b"{\"status\":200,\"content_type\":\"application/json\",\"length\":2}\n{}x".as_slice(),
        b"{\"status\":200,\"content_type\":\"application/json\",\"length\":3}\n{}",
    ] {
        assert!(read_local(&mut &*bytes).await.is_err())
    }
}
#[tokio::test]
async fn frame_rejects_large_length() {
    let b = b"{\"status\":200,\"content_type\":\"application/json\",\"length\":4294967295}\n";
    assert!(read_local(&mut &b[..]).await.is_err())
}
#[tokio::test]
async fn frame_accepts_exact_body() {
    let b = b"{\"status\":200,\"content_type\":\"application/json\",\"length\":2}\n{}";
    assert_eq!(
        decode(read_local(&mut &b[..]).await.unwrap()).unwrap(),
        json!({})
    );
}
fn json_reply(body: Value) -> FeatureResponse {
    let body = body.to_string().into_bytes();
    FeatureResponse {
        header: mss_transport::feature::FeatureReplyHeader {
            request_id: 1,
            status: 200,
            content_type: "application/json".into(),
            length: body.len() as u32,
            etag: None,
        },
        body,
    }
}
/// A typed host failure reaches the desktop as `{message, code, category}`; the
/// sentence is unchanged and the store's detail never arrives.
#[test]
fn typed_host_failures_reach_the_desktop_with_their_code() {
    let error = decode(json_reply(json!({
        "ok": false,
        "message": "Connect Epic Games in Accounts first",
        "error": {"category": "account", "code": "signin-required", "message": "Connect Epic Games in Accounts first"},
    })))
    .unwrap_err();
    assert_eq!(format!("{error:#}"), "Connect Epic Games in Accounts first");
    assert_eq!(
        error_value(&error),
        json!({"message": "Connect Epic Games in Accounts first", "code": "signin-required", "category": "account"})
    );
    // A refused launch keeps its launch-time choice.
    let launch = decode(json_reply(json!({
        "ok": false,
        "message": "epic-update-or-offline: Update available. Update the game or play offline.",
        "error": {"category": "conflict", "code": "update-required", "message": "epic-update-or-offline: Update available. Update the game or play offline."},
        "choice": {"choice": "epic_update", "actions": ["epic-update-and-play", "epic-play-offline", "cancel"]},
    })))
    .unwrap_err();
    assert_eq!(error_value(&launch)["choice"]["choice"], "epic_update");
    // The older string reply is still a plain sentence.
    let older = decode(json_reply(json!({"ok": false, "error": "Unknown device."}))).unwrap_err();
    assert_eq!(error_value(&older), json!("Unknown device."));
}
/// A host 404 (an art kind an older host lacks, a game without a cover) is typed
/// `not-found` by its status; its sentence is unchanged and other errors stay text.
#[test]
fn host_404_is_typed_not_found() {
    let reply = |status: u16, body: Value| {
        let mut reply = json_reply(body);
        reply.header.status = status;
        reply
    };
    for body in [json!({"error": "not-found"}), json!({"error": "no-art"})] {
        let error = decode_as(reply(404, body.clone()), false).unwrap_err();
        assert_eq!(format!("{error:#}"), format!("host returned 404: {body}"));
        let value = error_value(&error);
        assert_eq!(value["code"], "not-found");
        assert_eq!(value["category"], "unsupported");
        assert_eq!(value["message"], format!("host returned 404: {body}"));
    }
    let failed = decode(reply(500, json!({"error": "internal"}))).unwrap_err();
    assert_eq!(
        error_value(&failed),
        json!("host returned 500: {\"error\":\"internal\"}")
    );
}
/// The art cache answers for a host it cannot reach, but a picture the host says it no
/// longer has leaves the cache: a stand-in cached earlier is not shown again.
#[test]
fn art_cache_serves_offline_hosts_and_forgets_what_the_host_no_longer_has() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path().join("art");
    let file = dir.join("key.json");
    let image = json!({"dataUrl": "data:image/png;base64,AAAA", "etag": null});
    assert_eq!(art_reply(&dir, &file, Ok(image.clone())).unwrap(), image);
    assert!(file.exists());
    // Transport errors, timeouts and other statuses answer from the cache.
    for error in [
        anyhow::anyhow!("host timed out"),
        anyhow::anyhow!("connection refused"),
        decode(json_reply(json!({"error": "internal"})).with_status(500)).unwrap_err(),
    ] {
        let value = art_reply(&dir, &file, Err(error)).unwrap();
        assert_eq!(value["dataUrl"], image["dataUrl"]);
        assert_eq!(value["cached"], true);
    }
    // A definite not-found removes the entry and reaches the app as `not-found`.
    let missing = decode(json_reply(json!({"error": "no-art"})).with_status(404)).unwrap_err();
    let error = art_reply(&dir, &file, Err(missing)).unwrap_err();
    assert_eq!(error_value(&error)["code"], "not-found");
    assert!(!file.exists());
    // Afterwards an offline host has nothing to show for it.
    assert!(art_reply(&dir, &file, Err(anyhow::anyhow!("host timed out"))).is_err());
}
/// Fast start: a kept picture is answered with no request; the host's later word changes
/// the file only when the picture changed, and tells the app only then.
#[test]
fn kept_art_is_read_first_and_only_a_changed_picture_is_reported() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path().join("art");
    let file = dir.join("key.json");
    // Nothing kept: the app falls through to the host.
    assert!(art_cache::first(&file).is_none());
    let image = json!({"dataUrl": "data:image/png;base64,AAAA", "etag": "v1"});
    art_reply(&dir, &file, Ok(image.clone())).unwrap();
    let first = art_cache::first(&file).unwrap();
    assert_eq!(first["dataUrl"], image["dataUrl"]);
    assert_eq!(first["cached"], true);
    let kept = || art_cache::kept(&file);
    assert_eq!(kept().unwrap()["etag"], "v1");
    // Not modified: a 304 decodes to null, and null changes nothing.
    let mut unchanged = json_reply(json!({})).with_status(304);
    unchanged.header.content_type = "image/png".into();
    unchanged.body.clear();
    assert_eq!(decode(unchanged).unwrap(), Value::Null);
    let said = art_cache::revalidated(&dir, &file, kept(), Ok(Value::Null)).unwrap();
    assert_eq!(said, Value::Null);
    // A host without ETags sends the same picture again: unchanged too.
    let again = json!({"dataUrl": image["dataUrl"], "etag": null});
    let said = art_cache::revalidated(&dir, &file, kept(), Ok(again)).unwrap();
    assert_eq!(said, Value::Null);
    // A host that does not answer keeps the file.
    let said = art_cache::revalidated(&dir, &file, kept(), Err(anyhow::anyhow!("host timed out")));
    assert_eq!(said.unwrap(), Value::Null);
    assert!(kept().is_some());
    // A new picture replaces the file; the app is told, without the picture.
    let next = json!({"dataUrl": "data:image/png;base64,BBBB", "etag": "v2"});
    let said = art_cache::revalidated(&dir, &file, kept(), Ok(next.clone())).unwrap();
    assert_eq!(said, json!({"changed": true}));
    assert_eq!(kept().unwrap(), next);
    // The host has none now: the file goes and the app hears `not-found`.
    let missing = decode(json_reply(json!({"error": "no-art"})).with_status(404)).unwrap_err();
    let error = art_cache::revalidated(&dir, &file, kept(), Err(missing)).unwrap_err();
    assert_eq!(error_value(&error)["code"], "not-found");
    assert!(kept().is_none());
}
/// A damaged file, or one from a format without a picture, is nothing kept.
#[test]
fn damaged_kept_art_is_ignored() {
    let temporary = tempfile::tempdir().unwrap();
    let file = temporary.path().join("key.json");
    for bytes in [
        &b"{\"dataUrl\":\"data:image/png;base"[..],
        b"{\"version\":2}",
        b"",
    ] {
        std::fs::write(&file, bytes).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(art_cache::kept(&file).is_none());
        assert!(art_cache::first(&file).is_none());
    }
}
/// The art folder is bounded: the pictures used longest ago go first, and a picture read
/// from the cache counts as used.
#[test]
fn the_art_folder_is_bounded_by_least_recent_use() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let old = std::time::SystemTime::UNIX_EPOCH;
    let files: Vec<_> = (0..4u64)
        .map(|i| {
            let path = dir.join(format!("{i}.json"));
            std::fs::write(&path, br#"{"dataUrl":"data:image/png;base64,AAAA"}"#).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let at = old + std::time::Duration::from_secs(1000 * (i + 1));
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
            path
        })
        .collect();
    let size = std::fs::metadata(&files[0]).unwrap().len();
    // The oldest was just shown.
    assert!(art_cache::first(&files[0]).is_some());
    art_cache::trim(dir, size * 2);
    let left: Vec<bool> = files.iter().map(|path| path.exists()).collect();
    assert_eq!(left, [true, false, false, true]);
    art_cache::trim(dir, size * 2);
    assert_eq!(files.iter().filter(|path| path.exists()).count(), 2);
}
trait WithStatus {
    fn with_status(self, status: u16) -> Self;
}
impl WithStatus for FeatureResponse {
    fn with_status(mut self, status: u16) -> Self {
        self.header.status = status;
        self
    }
}
/// The host's refusal of a remote install or uninstall reaches the caller as its typed code.
#[test]
fn remote_install_and_uninstall_refusals_keep_their_code() {
    use super::remote::{decode_job_feature, is_job_path};
    for (path, code) in [
        ("/mygs/v1/jobs/install", "remote-install-off"),
        ("/mygs/v1/jobs/uninstall", "remote-uninstall-off"),
    ] {
        assert!(is_job_path(path));
        let reply =
            json_reply(json!({"error": code, "message": "off on this host"})).with_status(403);
        let error = decode_job_feature(reply).unwrap_err();
        let typed = error
            .downcast_ref::<super::control::TypedError>()
            .expect("typed");
        assert_eq!(typed.code, code);
        assert_eq!(typed.category, "unsupported");
    }
}
/// Every refusal of a question's route keeps its code through the generic `feature` path.
#[test]
fn a_refused_answer_keeps_its_code() {
    for (status, code, category) in [
        (409, "ask-answered", "conflict"),
        (409, "ask-changed", "conflict"),
        (410, "ask-unknown", "internal"),
        (403, "own-request", "unsupported"),
        (403, "remote-uninstall-off", "unsupported"),
        (409, "choice-not-offered", "internal"),
        (409, "value-invalid", "internal"),
        (409, "action-failed", "conflict"),
        (400, "invalid-request", "internal"),
        (500, "storage", "storage"),
    ] {
        let error = json!({"code": code, "category": category, "message": "No"});
        let reply = json_reply(json!({"error": error, "message": "No"})).with_status(status);
        let error = super::control::decode_reply(reply, false).unwrap_err();
        let typed = error
            .downcast_ref::<super::control::TypedError>()
            .expect("typed");
        assert_eq!(
            (typed.code.as_str(), typed.category.as_str()),
            (code, category)
        );
    }
}
/// Launch failures that arrive as text (a remote host's refusal through the receiver,
/// an older host) are typed by the store that wrote them.
#[test]
fn launch_failure_text_is_typed_by_its_store() {
    let value = error_value(&anyhow::anyhow!(
        "steam-standalone-failed: Didn't start with MyGS. Play through Steam?"
    ));
    assert_eq!(value["code"], "standalone-failed");
    assert_eq!(value["category"], "conflict");
    assert_eq!(value["choice"]["choice"], "route_fallback");
    assert_eq!(
        value["message"],
        "steam-standalone-failed: Didn't start with MyGS. Play through Steam?"
    );
    let signin = text_error("host returned 409: steam-signin-required").unwrap();
    assert_eq!(
        (signin.code.as_str(), signin.category.as_str()),
        ("signin-required", "account")
    );
    let connection = text_error("epic-connection-required: This game needs a connection").unwrap();
    assert_eq!(connection.code, "connection-required");
    assert_eq!(connection.choice.unwrap()["choice"], "epic_connection");
    // Older hosts and the receiver name a held host only in text.
    for busy in ["A game already owns this host.", "host busy", "host-busy"] {
        assert_eq!(text_error(busy).unwrap().code, "host-busy", "{busy}");
    }
    assert_eq!(
        text_error("host rejected request: connection-test-busy")
            .unwrap()
            .code,
        "connection-test-busy"
    );
    assert_eq!(
        text_error("Choose which progress to keep for this game first")
            .unwrap()
            .code,
        "progress-unknown"
    );
    assert!(text_error("Receiver exited before playback completed").is_none());
}
#[test]
fn svg_is_a_picture_only_on_the_icon_path() {
    let svg = || FeatureResponse {
        header: mss_transport::feature::FeatureReplyHeader {
            request_id: 1,
            status: 200,
            content_type: "image/svg+xml".into(),
            length: 6,
            etag: None,
        },
        body: b"<svg/>".to_vec(),
    };
    assert!(decode(svg()).is_err(), "art never decodes as SVG");
    assert!(
        decode_as(svg(), true).unwrap()["dataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,")
    );
    assert!(is_icon_path(
        "/mygs/v1/extensions/kytyps5/icon/0123456789abcdef"
    ));
    assert!(
        !is_icon_path("/mygs/v1/art/abc/icon")
            && !is_icon_path("/mygs/v1/extensions/kytyps5/settings")
    );
}

#[test]
fn only_art_paths_are_cached_as_images() {
    let id = "a".repeat(64);
    assert!(is_art_path(&format!("/mygs/v1/art/{id}/cover")));
    assert!(!is_art_path(&format!(
        "/mygs/v1/games/{id}/trophies/icon/1-2"
    )));
    assert!(!is_art_path(
        "/mygs/v1/extensions/kytyps5/icon/0123456789abcdef"
    ));
}

fn p() -> &'static str {
    "127.0.0.1:47990"
}
#[test]
fn tv_smooth_default_receiver_args() {
    let args = receiver_args(p(), "game", false, &default_settings()["receiver"]).unwrap();
    for expected in [
        ["--video-transport", "udp"],
        ["--loss-recovery", "request"],
        ["--late-window", "80"],
        ["--early-loss", "on"],
        ["--frame-cap", "single"],
        ["--audio-channels", "stereo"],
        ["--pacing", "on"],
        ["--wifi-guard", "auto"],
        ["--decoder", "auto"],
        ["--zero-copy", "off"],
        ["--vsync", "auto"],
        ["--adaptive-sync", "off"],
        ["--monitor", "auto"],
        ["--system-keys", "off"],
        ["--quit-shortcut", "ctrl+alt+shift+q"],
        ["--release-shortcut", "ctrl+alt+shift+z"],
        ["--fec", "adaptive"],
        ["--fec-scheme", "auto"],
        ["--audio-fec", "on"],
        ["--stats-overlay", "off"],
        ["--packet-size", "standard"],
        ["--media-encryption", "auto"],
        ["--pad-leave", "start+select+lb+rb"],
        ["--pad-stats", "select+lb+rb+x"],
        ["--background-pads", "on"],
        ["--mute-unfocused", "off"],
        ["--microphone", "off"],
    ] {
        assert!(
            args.windows(2).any(|pair| pair == expected),
            "{expected:?}: {args:?}"
        );
    }
    assert!(!args.iter().any(|arg| arg == "--game-mode"));
    assert!(!args.iter().any(|arg| arg == "--pad-combos"));
    let bad = json!({"systemKeys": "grab", "monitor": "auto"});
    assert!(receiver_args(p(), "game", false, &bad).is_err());
}

/// The delivery choices are fixed. A value an older app stored is
/// never sent, the late window follows Latency, and a shortcut can be another chord or off.
#[test]
fn removed_settings_are_sent_with_their_fixed_values_whatever_is_stored() {
    let mut receiver = default_settings()["receiver"].clone();
    for (key, value) in [
        ("videoTransport", json!("quic")),
        ("fecScheme", json!("xor")),
        ("lossRecovery", json!("wait")),
        ("frameCap", json!("off")),
        ("packetSize", json!("1000")),
        ("mediaEncryption", json!("off")),
        ("videoDecoder", json!("software")),
        ("pacing", json!(false)),
        ("earlyLoss", json!(false)),
        ("audioFec", json!(false)),
        ("backgroundPads", json!(false)),
        ("padCombos", json!(false)),
        ("lateWindowMs", json!(200)),
        // A value of a kind this build never stored is ignored too, not an error.
        ("tenBitSdr", json!("yes")),
    ] {
        receiver[key] = value;
    }
    let args = |receiver: &Value| receiver_args(p(), "game", false, receiver).unwrap();
    let has = |args: &[String], flag: &str, value: &str| {
        args.windows(2).any(|pair| pair == [flag, value])
    };
    let sent = args(&receiver);
    for (flag, value) in [
        ("--video-transport", "udp"),
        ("--fec-scheme", "auto"),
        ("--loss-recovery", "request"),
        ("--frame-cap", "single"),
        ("--packet-size", "standard"),
        ("--media-encryption", "auto"),
        ("--decoder", "auto"),
        ("--pacing", "on"),
        ("--early-loss", "on"),
        ("--audio-fec", "on"),
        ("--background-pads", "on"),
        ("--late-window", "80"),
    ] {
        assert!(has(&sent, flag, value), "{flag} {value}: {sent:?}");
    }
    assert!(!sent.iter().any(|arg| arg == "--pad-combos"));
    for (latency, window) in [("low", "40"), ("balanced", "80"), ("quality", "120")] {
        receiver["latency"] = json!(latency);
        assert!(has(&args(&receiver), "--late-window", window), "{latency}");
    }
    receiver["padLeave"] = json!("off");
    receiver["padStats"] = json!("select+lb+rb+y");
    let sent = args(&receiver);
    assert!(has(&sent, "--pad-leave", "off") && has(&sent, "--pad-stats", "select+lb+rb+y"));
    receiver["padLeave"] = json!("a+b");
    assert!(receiver_args(p(), "game", false, &receiver).is_err());
    // Stored values of removed settings pass normalization and stay ignored.
    let stored =
        json!({"receiver": {"lossRecovery": "wait", "lateWindowMs": 200, "padCombos": false}});
    assert!(normalized_settings(stored).is_ok());
}

#[test]
fn settings_registry_ops_reach_the_host_and_match_the_client_copy() {
    for op in [
        "settings.definitions",
        "settings.resolve",
        "settings.set",
        "settings.changes",
        "settings.page.list",
        "settings.page.get",
        "settings.page.set",
    ] {
        assert!(allowed_control(op), "{op}");
        assert!(
            crate::ACTIONS.contains(&op) || op == "settings.changes",
            "{op}"
        );
    }
    // Android's defaults are generated from the same registry.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../apps/android/core/src/main/java/app/mygs/core/settings/RegistryDefaults.kt"
    );
    let kotlin = mygs_library::settings_registry::android_defaults_kotlin();
    if std::env::var_os("MYGS_WRITE_SETTINGS_DEFINITIONS").is_some() {
        std::fs::write(path, &kotlin).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        kotlin,
        "RegistryDefaults.kt is stale"
    );
}

#[test]
fn the_receiver_reports_the_resolution_status() {
    let mut report = ReceiverReport::default();
    note_receiver_line(
        &mut report,
        r#"MyGS resolution: {"game":[3840,2160],"mode":"settings","stream":[1920,1080]}"#,
    );
    assert_eq!(
        report.resolution,
        Some(json!({"mode":"settings","game":[3840,2160],"stream":[1920,1080]}))
    );
    note_receiver_line(
        &mut report,
        r#"MyGS resolution: {"game":null,"mode":"auto","stream":[1280,720]}"#,
    );
    assert_eq!(report.resolution.as_ref().unwrap()["game"], Value::Null);
    // A line that does not check out clears what was there.
    note_receiver_line(
        &mut report,
        r#"MyGS resolution: {"mode":"auto","stream":[0,720]}"#,
    );
    assert_eq!(report.resolution, None);
}

#[test]
fn the_receiver_reports_its_screen_role() {
    let mut report = ReceiverReport::default();
    note_receiver_line(&mut report, "MyGS role: joined");
    assert_eq!(report.role.as_deref(), Some("joined"));
    note_receiver_line(&mut report, "MyGS role: owner");
    assert_eq!(report.role.as_deref(), Some("joined"));
    // Promoted when the lead left: the app offers Close in place of Leave.
    note_receiver_line(&mut report, "MyGS role: lead");
    assert_eq!(report.role.as_deref(), Some("lead"));
}

#[test]
fn the_receiver_reports_the_codec_the_host_chose() {
    let mut report = ReceiverReport::default();
    // The codec in use, for the Video codec row's "Auto (HEVC)"; only known codecs are kept.
    note_receiver_line(&mut report, "MyGS codec: hevc");
    note_receiver_line(&mut report, "MyGS codec: mpeg2");
    assert_eq!(report.codec.as_deref(), Some("hevc"));
}

#[test]
fn default_settings_come_from_the_registry() {
    let d = |key: &str| {
        mygs_library::settings_registry::find(key)
            .unwrap()
            .default_for("desktop")
            .clone()
    };
    let settings = default_settings();
    assert_eq!(settings["sounds"], json!(true));
    assert_eq!(settings["soundVolume"], json!(70));
    for (field, key) in [
        ("fps", "display.fps"),
        ("videoCodec", "streaming.video_codec"),
        ("audioCodec", "streaming.audio_codec"),
        ("audioChannels", "streaming.audio_channels"),
        ("streamAudio", "streaming.audio"),
        ("audioFrame", "streaming.audio_frame"),
        ("latency", "streaming.latency"),
        ("fec", "streaming.fec"),
        ("statsOverlay", "streaming.stats_overlay"),
        ("chroma", "streaming.chroma"),
        ("wifiGuard", "streaming.wifi_guard"),
        ("zeroCopy", "streaming.zero_copy"),
        ("vsync", "streaming.vsync"),
        ("adaptiveSync", "streaming.vrr"),
        ("monitor", "streaming.monitor"),
        ("systemKeys", "streaming.capture_system_keys"),
        ("quitShortcut", "streaming.quit_shortcut"),
        ("releaseShortcut", "streaming.release_shortcut"),
        ("padLeave", "streaming.pad_leave"),
        ("padStats", "streaming.pad_stats"),
        ("muteUnfocused", "streaming.mute_unfocused"),
        ("microphone", "streaming.microphone"),
        ("hdr", "display.hdr"),
        ("showHost", "streaming.show_on_host"),
        ("hostAudio", "streaming.host_audio"),
        ("swapFaceButtons", "input.swap_face_buttons"),
        ("swapMouseButtons", "streaming.swap_mouse_buttons"),
        ("reverseScroll", "streaming.reverse_scroll"),
        ("maxBitrateMbps", "streaming.max_bitrate"),
    ] {
        assert_eq!(settings["receiver"][field], d(key), "{field}");
    }
}

pub(crate) fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ENV.lock().unwrap_or_else(|e| e.into_inner())
}
/// A stand-in for `myhost host`: answers `control.sock` with `reply(request)` and
/// records every request.
fn stub_host(
    runtime: &Path,
    reply: impl Fn(&Value) -> Value + Send + 'static,
) -> Arc<Mutex<Vec<Value>>> {
    stub_socket(runtime, "control.sock", reply)
}
fn stub_socket(
    runtime: &Path,
    socket: &str,
    reply: impl Fn(&Value) -> Value + Send + 'static,
) -> Arc<Mutex<Vec<Value>>> {
    let dir = runtime.join(crate::instance().unwrap().daemon_directory);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join(socket);
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .is_err()
            {
                continue;
            }
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let body = reply(&request).to_string();
            log.lock().unwrap().push(request);
            let header =
                json!({"status": 200, "content_type": "application/json", "length": body.len()});
            let mut stream = stream;
            let _ = stream.write_all(format!("{header}\n{body}").as_bytes());
        }
    });
    seen
}
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Store operations run in the host. The app forwards each with its payload and
/// returns the host's reply or error text unchanged.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn store_operations_are_forwarded_with_their_payload_and_error_text() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
    }
    const KEYRING: &str = "Unlock the desktop keyring, then retry Steam. MyGS requires the Secret Service and /usr/bin/secret-tool";
    const SIGN_IN: &str =
        "Steam sign-in is temporarily unavailable. Check the connection and retry";
    let seen = stub_host(&runtime, |request| match request["type"].as_str() {
        Some("store.sign-in") if request["input"]["input"] == "code" => {
            json!({"ok": false, "error": KEYRING})
        }
        Some("store.sign-in") => json!({"ok": false, "error": SIGN_IN}),
        // A store reply's own `ok` field reaches the UI untouched.
        Some(kind) => json!({"ok": true, "result": {"ok": false, "kind": kind}}),
        None => json!({"ok": false, "error": "unknown-request"}),
    });
    let cases = [
        (
            "store.sign-in",
            json!({"hostId": "local", "store": "steam", "input": {"input": "code", "code": "12345"}}),
        ),
        (
            "store.sign-in",
            json!({"hostId": "local", "store": "steam", "input": {"input": "start"}}),
        ),
        (
            "store.install",
            json!({"hostId": "local", "store": "steam", "game": "620", "location": "/games"}),
        ),
        (
            "steam.game-policy.save",
            json!({"appId": "620", "preference": "hybrid"}),
        ),
        (
            "store.install",
            json!({"store": "epic", "game": "Owned", "location": "/games/Epic"}),
        ),
        ("compatibility.runtime-jobs", json!({})),
        ("compatibility.storage", json!({})),
    ];
    for (op, payload) in &cases {
        let reply = dispatch((*op).into(), payload.clone()).await;
        match (*op, payload["input"]["input"].as_str()) {
            ("store.sign-in", Some("code")) => assert_eq!(reply, Err(KEYRING.into())),
            ("store.sign-in", _) => assert_eq!(reply, Err(SIGN_IN.into())),
            _ => assert_eq!(reply, Ok(json!({"ok": false, "kind": op}))),
        }
    }
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), cases.len(), "{requests:?}");
    for ((op, payload), request) in cases.iter().zip(requests) {
        let mut expected = payload.clone();
        expected["type"] = json!(op);
        assert_eq!(request, expected);
    }
}

/// Game information: the five `metadata.*` ops reach this device's own host with their
/// payload; a saved remote host is refused before anything is sent.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn metadata_ops_reach_only_the_local_host() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
    }
    let seen = stub_host(
        &runtime,
        |request| json!({"ok": true, "kind": request["type"]}),
    );
    let cases = [
        ("metadata.status", json!({"hostId": "local"})),
        (
            "metadata.set_key",
            json!({"hostId": "local", "source": "igdb", "field": "client_id", "value": "k"}),
        ),
        (
            "metadata.clear_key",
            json!({"hostId": "local", "source": "igdb", "field": "client_id"}),
        ),
        (
            "metadata.set_enabled",
            json!({"hostId": "local", "source": "igdb", "enabled": true}),
        ),
        (
            "metadata.test",
            json!({"hostId": "local", "source": "igdb"}),
        ),
        (
            "metadata.set_order",
            json!({"hostId": "local", "order": ["igdb", "steamgriddb", "steam-store"]}),
        ),
    ];
    for (op, payload) in &cases {
        assert!(allowed_control(op), "{op}");
        let reply = dispatch((*op).into(), payload.clone()).await;
        assert_eq!(reply, Ok(json!({"ok": true, "kind": op})));
        let mut remote = payload.clone();
        remote["hostId"] = json!("host");
        assert!(dispatch((*op).into(), remote).await.is_err(), "{op}");
    }
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), cases.len(), "{requests:?}");
    for ((op, payload), request) in cases.iter().zip(requests) {
        let mut expected = payload.clone();
        expected["type"] = json!(op);
        assert_eq!(request, expected);
    }
}

#[test]
fn the_custom_executables_save_keeps_the_default_for_new_games() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let proton = dir.path().join("GE-Proton9-9/proton");
    std::fs::create_dir_all(proton.parent().unwrap()).unwrap();
    std::fs::write(&proton, "fixture").unwrap();
    std::fs::set_permissions(&proton, std::fs::Permissions::from_mode(0o755)).unwrap();
    let pinned = mygs_runners::CompatibilityConfig {
        family: "ge-proton".into(),
        version: proton.to_string_lossy().into(),
        perf: serde_json::from_value(json!({"renderScale": 77})).unwrap(),
        ..Default::default()
    };
    pinned.save(dir.path()).unwrap();
    // A client with a stale copy (still "latest") adds a custom executable.
    let sent = mygs_runners::CompatibilityConfig {
        custom_runner_paths: vec!["/opt/wine-custom/bin/wine".into()],
        umu_executable: Some("/usr/bin/umu-run".into()),
        default_runner: mygs_runners::RunnerKind::Wine,
        family: "wine".into(),
        perf: serde_json::from_value(json!({"renderScale": 100})).unwrap(),
        ..Default::default()
    };
    let saved = host_ops::save_config_keeping_default(dir.path(), sent).unwrap();
    let file = mygs_runners::CompatibilityConfig::load(dir.path()).unwrap();
    for config in [&saved, &file] {
        assert_eq!(config.version, pinned.version);
        assert_eq!(config.perf.render_scale, Some(77));
        assert_eq!(config.default_runner, mygs_runners::RunnerKind::Proton);
        assert_eq!(config.family, "ge-proton");
        assert_eq!(
            config.custom_runner_paths,
            [std::path::PathBuf::from("/opt/wine-custom/bin/wine")]
        );
        assert_eq!(
            config.umu_executable.as_deref(),
            Some(std::path::Path::new("/usr/bin/umu-run"))
        );
    }
}

#[test]
fn paired_page_run_builds_only_a_game_action_request() {
    let game = "ab".repeat(32);
    let host = "paired-host";
    let request = |target: Value| {
        let mut payload = target;
        payload["hostId"] = json!(host);
        payload["item"] = json!("refresh.meta_data-2");
        remote_page_request("page.run", &payload)
    };
    assert_eq!(
        request(json!({"game": game})).unwrap(),
        json!({"method": "POST", "hostId": host,
               "path": format!("/mygs/v1/games/{game}/actions/refresh.meta_data-2")})
    );
    assert!(request(json!({"extension": "testemu"})).is_err());
    assert!(request(json!({"store": "steam"})).is_err());

    for item in ["", ".refresh", "Refresh", "refresh/extra", &"a".repeat(65)] {
        assert!(
            remote_page_request(
                "page.run",
                &json!({"hostId": host, "game": game, "item": item})
            )
            .is_err(),
            "{item}"
        );
    }
}

#[test]
fn store_page_targets_are_owner_only_and_exclusive() {
    assert_eq!(
        page_target(&json!({"store": "fixture"}))
            .map(|(kind, id, _)| (kind, id))
            .unwrap(),
        ("store", "fixture")
    );
    for payload in [
        json!({}),
        json!({"game": "g", "store": "fixture"}),
        json!({"extension": "e", "store": "fixture"}),
        json!({"game": "g", "extension": "e"}),
    ] {
        assert!(page_target(&payload).is_err(), "{payload}");
    }
    for op in ["page.get", "page.set", "page.run"] {
        assert!(
            remote_page_request(
                op,
                &json!({
                    "hostId": "h1", "store": "fixture", "section": "s", "revision": "r",
                    "values": {"choice": "x"}, "item": "open-client"
                })
            )
            .is_err()
        );
    }
    assert!(!crate::ACTIONS.contains(&"store.extras"));
    assert!(!crate::ACTIONS.contains(&"store.extra-action"));
}

#[test]
fn desktop_client_opens_only_an_advertised_owner_command_on_the_requested_steam_page() {
    use std::cell::Cell;

    let game = "g";
    let calls = Cell::new(0);
    let open = || {
        calls.set(calls.get() + 1);
        Ok(())
    };
    // The Steam account page no longer opens the official client.
    let account = json!({"ok": true, "page": {"game": null, "source": {"kind": "store", "id": "steam"},
        "sections": [{"surface": "menu", "items": [{"kind": "button", "id": "sign_in.alternative"}]}]}});
    assert!(
        stores::open_described_client("store", "steam", "sign_in.alternative", account, open)
            .is_err()
    );
    for (key, id, item, game) in [("game", game, "open-client", json!(game))] {
        let page = json!({
            "ok": true,
            "page": {
                "game": game,
                "source": {"kind": "store", "id": "steam"},
                "sections": [{"surface": "menu", "items": [{"kind": "button", "id": item}]}]
            }
        });
        for (field, value) in [
            ("id", json!("different")),
            ("kind", json!("info")),
            ("disabled_reason", json!("Unavailable")),
            ("remote", json!(true)),
            ("launch", json!(true)),
            ("job", json!(true)),
        ] {
            let mut stale = page.clone();
            stale["page"]["sections"][0]["items"][0][field] = value;
            assert!(stores::open_described_client(key, id, item, stale, open).is_err());
        }
        let mut wrong = page.clone();
        wrong["page"]["game"] = json!("different");
        assert!(stores::open_described_client(key, id, item, wrong, open).is_err());
        let mut untrusted = page.clone();
        untrusted["page"]["source"]["id"] = json!("fixture");
        assert!(
            stores::open_described_client(key, id, item, untrusted, open)
                .unwrap()
                .is_none()
        );
        let before = calls.get();
        assert_eq!(
            stores::open_described_client(key, id, item, page.clone(), open).unwrap(),
            Some(page)
        );
        assert_eq!(calls.get(), before + 1);
    }
    assert_eq!(calls.get(), 1);
}

#[tokio::test]
async fn take_over_codes_map_to_conflicts() {
    for code in [
        "game-waiting",
        "game-on-other-screen",
        "game-running-elsewhere",
    ] {
        let reply = json!({
            "ok": false,
            "message": "Cuphead is playing on TV.",
            "error": {"code": code, "category": "conflict", "game": "Cuphead", "device": "TV", "game_id": "cup", "device_id": "tv"},
        });
        let line = format!("{reply}\n");
        let error = read_startup(&mut line.as_bytes()).await.unwrap_err();
        let value = error_value(&error);
        assert_eq!(value["code"], code);
        assert_eq!(value["category"], "conflict");
        assert_eq!(
            value["takeOver"],
            json!({"game": "Cuphead", "device": "TV", "gameId": "cup", "deviceId": "tv"})
        );
    }
    // Watch is offered only when the host says it would admit this device.
    let reply = json!({
        "ok": false,
        "message": "Cuphead is playing on TV.",
        "error": {"code": "game-on-other-screen", "category": "conflict", "game": "Cuphead",
            "device": "TV", "game_id": "cup", "device_id": "tv", "watchable": true},
    });
    let line = format!("{reply}\n");
    let error = read_startup(&mut line.as_bytes()).await.unwrap_err();
    assert_eq!(error_value(&error)["takeOver"]["watchable"], true);
    assert!(error_value(&error)["takeOver"].get("joinable").is_none());
    // A host listing `join-v1` says so: the device offers Join.
    let mut reply = reply;
    reply["error"]["joinable"] = json!(true);
    let line = format!("{reply}\n");
    let error = read_startup(&mut line.as_bytes()).await.unwrap_err();
    assert_eq!(error_value(&error)["takeOver"]["joinable"], true);
}

/// A host's Cloud or route question reaches the desktop with the receiver's refusal; only
/// the named keys pass, and an older host's refusal without actions carries no question.
#[tokio::test]
async fn a_receiver_refusal_carries_the_hosts_launch_question() {
    let question = |error: Value| async move {
        let line = format!(
            "{}\n",
            json!({"ok": false, "message": "Safe.", "error": error})
        );
        error_value(&read_startup(&mut line.as_bytes()).await.unwrap_err())
    };
    let side = json!({"saved": 5, "bytes": 9, "device": "this host"});
    let value = question(json!({"code": "cloud-conflict", "category": "conflict",
        "reason": "versions_diverged", "actions": ["cloud-use-remote", "cloud-use-local"],
        "backup": ["cloud-use-local"], "path": "/home/x",
        "choice": {"local": side, "remote": side, "account": null, "path": "/home/x"}}))
    .await;
    assert_eq!(value["code"], "cloud-conflict");
    assert_eq!(
        value["choice"],
        json!({"choice": "paired_launch", "actions": ["cloud-use-remote", "cloud-use-local"],
            "reason": "versions_diverged", "backup": ["cloud-use-local"],
            "local": side, "remote": side, "account": null})
    );
    let value = question(
        json!({"code": "standalone-failed", "category": "conflict", "actions": ["steam-client"]}),
    )
    .await;
    assert_eq!(
        value["choice"],
        json!({"choice": "paired_launch", "actions": ["steam-client"]})
    );
    for error in [
        json!({"code": "cloud-unavailable", "category": "temporary", "reason": null}),
        json!({"code": "store-failed", "category": "internal", "actions": ["cloud-retry"]}),
    ] {
        assert!(question(error).await.get("choice").is_none());
    }
}

#[test]
fn the_receiver_names_its_summary_end_reason_and_failed_stage() {
    let mut report = ReceiverReport::default();
    for line in [
        "MyGS connect stage: reach-host",
        "MyGS connect failed: reach-h",
        "MyGS stream summary: freezes 0, dropped 0, late 0, FEC repairs 0",
    ] {
        note_receiver_line(&mut report, line);
    }
    assert_eq!(report.failed_stage, None);
    assert_eq!(
        report.summary.as_deref(),
        Some("freezes 0, dropped 0, late 0, FEC repairs 0")
    );
    note_receiver_line(&mut report, "MyGS connect failed: quic-handshake");
    assert_eq!(
        report.named_failure(),
        Some(mss_transport::ConnectStage::QuicHandshake.failure())
    );
    note_receiver_line(&mut report, "MyGS end reason: no-keyframe");
    assert_eq!(
        report.named_failure().as_deref(),
        Some(mss_transport::CloseReason::NoKeyframe.advice())
    );
    // connection-ended (no typed reason) keeps the old words: the step a start failed
    // at, and while playing none of its own, so the receiver's error text stays.
    let mut start = ReceiverReport::default();
    note_receiver_line(&mut start, "MyGS connect failed: first-frame");
    note_receiver_line(&mut start, "MyGS end reason: connection-ended");
    assert_eq!(
        start.named_failure(),
        Some(mss_transport::ConnectStage::FirstFrame.failure())
    );
    let mut playing = ReceiverReport::default();
    note_receiver_line(&mut playing, "MyGS end reason: connection-ended");
    assert_eq!(playing.named_failure(), None);
    let launch = ReceiverReport {
        failed_stage: Some(mss_transport::ConnectStage::Launch),
        ..Default::default()
    };
    assert_eq!(launch.named_failure(), None, "the host's launch text stays");
    // How a game ended reaches the app as its id, even on a clean exit.
    let mut ended = ReceiverReport::default();
    note_receiver_line(&mut ended, "MyGS end reason: game-crashed");
    ended.record_exit(Some(0), true);
    assert_eq!(ended.phase, "stopped");
    assert_eq!(json!(ended.end_reason), json!("game-crashed"));
}

#[test]
fn continued_exit_is_a_stop_with_notice() {
    let mut report = ReceiverReport {
        phase: "accepted".into(),
        stderr: "MyGS session accepted\nContinued on Phone\n".into(),
        ..Default::default()
    };
    report.record_exit(Some(mss_transport::CONTINUED_EXIT_CODE), false);
    assert_eq!(report.phase, "stopped");
    assert_eq!(report.continued_notice(), Some("Continued on Phone"));
    assert!(report.error.is_none());
    assert!(report.typed_refusal().is_none());
}

/// Paired hosts that do not answer hold every feature permit; this device's own host is
/// still asked at once, so local art never waits behind them.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_local_feature_call_does_not_wait_for_paired_host_permits() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::remove_var("MYGS_INSTANCE");
    }
    let seen = stub_socket(&runtime, "api.sock", |_| json!({"games": []}));
    let permits = FEATURES.get_or_init(|| tokio::sync::Semaphore::new(4));
    let held = permits.acquire_many(4).await.unwrap();
    let reply = tokio::time::timeout(
        Duration::from_secs(5),
        feature_uncached(&json!({"hostId": "local", "method": "GET", "path": "/mygs/v1/library"})),
    )
    .await
    .expect("a local call waited for the paired-host permits")
    .unwrap();
    drop(held);
    assert_eq!(reply, json!({"games": []}));
    assert_eq!(seen.lock().unwrap()[0]["path"], "/mygs/v1/library");
}

/// Controllers keep navigating beside a test whose controller is gone.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn only_a_live_controller_test_holds_navigation() {
    for (state, held) in [("waiting", false), ("live", true)] {
        let (_env, _dir, runtime) = group::isolated_runtime();
        let _seen = stub_socket(&runtime, "api.sock", move |_| json!({"state": state}));
        let path = "/mygs/v1/controllers/7/test";
        feature_uncached(&json!({"hostId": "local", "method": "GET", "path": path}))
            .await
            .unwrap();
        assert_eq!(crate::navigation::testing(), held, "{state}");
    }
}

/// `cache: "only"` answers from the art folder and never asks the host, so an offline
/// host's tile does not wait for its search.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn art_for_an_offline_host_comes_only_from_the_cache() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        std::env::remove_var("MYGS_INSTANCE");
    }
    let payload = json!({"hostId": "away", "method": "GET", "path": "/mygs/v1/art/g1/cover", "cache": "only"});
    let error = feature(&payload).await.unwrap_err();
    assert!(format!("{error:#}").contains("art not kept"), "{error:#}");
    let key = Sha256::digest(format!("away:{}", payload["path"]))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let art = root().join("art");
    std::fs::create_dir_all(&art).unwrap();
    std::fs::set_permissions(&art, std::fs::Permissions::from_mode(0o700)).unwrap();
    let file = art.join(format!("{key}.json"));
    std::fs::write(
        &file,
        json!({"dataUrl": "data:image/png;base64,AA"}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let reply = feature(&payload).await.unwrap();
    assert_eq!(reply["dataUrl"], "data:image/png;base64,AA");
    assert_eq!(reply["cached"], true);
}

#[test]
fn remote_uninstall_is_the_hosts_uninstall_route() {
    // A remote uninstall is the paired host's uninstall route with the store and game.
    assert_eq!(
        remote_jobs_request(
            "store.uninstall",
            &json!({"hostId": "h", "store": "steam", "game": "620"}),
        )
        .unwrap(),
        json!({"hostId": "h", "method": "POST", "path": "/mygs/v1/jobs/uninstall",
            "body": {"store": "steam", "id": "620"}})
    );
    assert!(
        remote_jobs_request("store.uninstall", &json!({"hostId": "h", "game": "620"})).is_err()
    );
}

/// The missing-launcher question is gone; a remote install sends no answer and a
/// host's error passes without launcher details.
#[tokio::test]
async fn no_launcher_answer_or_question_passes_through() {
    let remote = remote_jobs_request(
        "store.install",
        &json!({"hostId": "h", "store": "steam", "game": "620", "launcher": "add"}),
    )
    .unwrap();
    assert!(remote["body"].get("launcher").is_none());
    let reply = json!({"ok": false, "message": "Refused",
        "error": {"code": "launcher-required", "category": "conflict", "launcher": {"id": "x"}}});
    let line = format!("{reply}\n");
    let error = read_startup(&mut line.as_bytes()).await.unwrap_err();
    assert!(error_value(&error).get("launcher").is_none());
}

#[test]
fn bundled_descriptions_are_the_registrys() {
    use mygs_library::settings_page::{DeviceFacts, Form, describe, pages};
    // Regenerate with MYGS_WRITE_SETTINGS_DEFINITIONS=1.
    for (form, name) in [(Form::Phone, "phone"), (Form::Tv, "tv")] {
        let list: Vec<Value> = pages(form)
            .into_iter()
            .map(|id| {
                let page = describe(
                    id,
                    form,
                    &DeviceFacts::default(),
                    &Default::default(),
                    &Default::default(),
                )
                .unwrap();
                let title =
                    mygs_page::i18n::text(mygs_page::i18n::Locale::English, &format!("page.{id}"))
                        .unwrap_or(id);
                json!({"id": id, "title": title, "page": page})
            })
            .collect();
        let want = serde_json::to_string_pretty(
            &json!({"vocabulary": mygs_page::VOCABULARY, "pages": list}),
        )
        .unwrap()
            + "\n";
        let path = format!(
            "{}/../apps/android/core/src/main/assets/settings/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        if std::env::var_os("MYGS_WRITE_SETTINGS_DEFINITIONS").is_some() {
            std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
            std::fs::write(&path, &want).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap_or_default(),
            want,
            "{name}.json is stale"
        );
    }
}

#[test]
fn only_an_answer_waits_minutes_for_the_own_host() {
    let limit = super::control::control_limit;
    let answer = mss_transport::feature::ASK_ANSWER_TIMEOUT;
    assert_eq!(limit("ask.answer"), answer);
    for op in ["ask.list", "ask.get", "ask.launch", "status"] {
        assert_eq!(limit(op), Duration::from_secs(30), "{op}");
    }
}
