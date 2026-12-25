use mss_session::ProcessVisibility;
use mygs_extension::supervisor::Timeouts;
use mygs_host::CaptureMethod;
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{HostLibrary, InProcessLibrary, LibraryInputs, RunState};
use mygs_host::resolver::{
    InProcessResolver, LaunchRequest, LaunchResolver, SessionKind, SessionPlan,
};
use mygs_library::sha256_hex;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;

const OWNER: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";
const PEER: &str = "0f0e0d0c-0b0a-4908-8706-050403020101";

/// Exercise the owner cache and launch contract without logging in, contacting
/// Epic, starting a host service, or launching a game.
#[tokio::test]
async fn epic_catalog_and_direct_recipes_obey_owner_and_install_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("epic");
    let game_dir = root.join("game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(game_dir.join("fixture.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(
        game_dir.join("fixture.sh"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let helper = base.join("legendary-fixture");
    fs::write(&helper, r##"#!/usr/bin/python3
import json,os,sys
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
root.mkdir(parents=True,exist_ok=True)
a=sys.argv[1:]
with open(root/'calls.jsonl','a') as f: f.write(json.dumps(a)+'\n')
game=str(root.parent/'game')
if a[0]=='list-games':
    print(json.dumps([{'app_name':'installed','app_title':'Epic Fixture'},{'app_name':'owned','app_title':'Owned Uninstalled'}]))
elif a[0]=='list-installed':
    print(json.dumps([{'app_name':'installed','title':'Epic Fixture','install_path':game,'executable':'fixture.sh','platform':'Linux','can_run_offline':True}]))
elif a[0]=='launch':
    assert '--json' in a
    print(json.dumps({'game_directory':game,'game_executable':'fixture.sh','working_directory':game,'launch_command':[],'game_parameters':['a b'],'user_parameters':[],'egl_parameters':[],'environment':{'GAME_VAR':'ok'}}))
else:
    sys.exit(2)
"##).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    // The host's own service: launches below resolve through this same instance.
    let epic = mygs_host::host_daemon::stores::epic_service(&root).unwrap();
    epic.request(
        "epic.config.save",
        json!({"config":{"legendaryExecutable":helper}}),
    )
    .await
    .unwrap();
    epic.request("epic.sync", json!({})).await.unwrap();
    epic.request(
        "epic.settings.save",
        json!({"app_name":"installed","settings":{"runner":"native"}}),
    )
    .await
    .unwrap();
    let host_jobs = std::sync::Arc::new(mygs_downloads::MemoryJobs::default());
    epic.attach_jobs(host_jobs.clone());
    let jobs = json!(["queued", "running", "paused"].map(|state| json!({
        "job":{"id":format!("host-must-not-start-{state}"),"app_name":"installed","kind":"install","state":state,"progress":12.5,"message":null},
        "spec":{"app_name":"installed","kind":"install","install_dir":null,"platform":null}
    })));
    fs::write(
        root.join("jobs.json"),
        serde_json::to_vec_pretty(&jobs).unwrap(),
    )
    .unwrap();
    let protected_paths = [
        root.join("jobs.json"),
        base.join("tool-references/epicgames.json"),
    ];
    let protected_bytes: Vec<_> = protected_paths
        .iter()
        .map(|path| fs::read(path).unwrap())
        .collect();
    let calls_before_launches = fs::read_to_string(root.join("legendary/calls.jsonl")).unwrap();
    let ini = base.join("Kyty.ini");
    fs::write(
        &ini,
        format!(
            "[Launcher]\nsteam_roots={}\n",
            base.join("empty-steam").display()
        ),
    )
    .unwrap();
    let library = InProcessLibrary::new(HostLibrary::new(
        LibraryInputs {
            launcher_ini: ini,
            local_games: base.join("local-games.json"),
            extensions: base.join("extensions"),
            data_home: base.join("data"),
        },
        Timeouts::default(),
    ));
    library.reload().await;
    let installed = sha256_hex("epicgames:installed");
    let owned = sha256_hex("epicgames:owned");
    let listed = library
        .0
        .lock()
        .await
        .library_body(None, &RunState::default());
    let games = listed["games"].as_array().unwrap();
    assert_eq!(games.len(), 2);
    let game = games.iter().find(|game| game["id"] == installed).unwrap();
    assert_eq!(
        (game["source"].clone(), game["source_id"].clone()),
        (json!("epicgames"), json!("installed"))
    );
    assert_eq!(game["installed"], true);
    assert_eq!(game["launch_ready"], true);
    assert!(game.get("extension").is_none());
    let absent = games.iter().find(|game| game["id"] == owned).unwrap();
    assert_eq!(
        (absent["installed"].clone(), absent["launch_ready"].clone()),
        (json!(false), json!(false))
    );
    assert_eq!(absent["readiness_reason"], "not-installed");
    assert_eq!(
        library
            .0
            .lock()
            .await
            .local_launch_title(&installed)
            .as_deref(),
        Some("Epic Fixture")
    );
    let art = root.join("art");
    fs::create_dir(&art).unwrap();
    let image = art.join(format!("{installed}.image"));
    let png = b"\x89PNG\r\n\x1a\nfixture";
    fs::write(&image, png).unwrap();
    let served = library.0.lock().await.art(&installed, "icon", None);
    assert_eq!(
        (served.status, served.body.as_slice()),
        (200, png.as_slice())
    );
    assert_eq!(
        library
            .0
            .lock()
            .await
            .art(&installed, "background", served.etag.as_deref())
            .status,
        304
    );
    fs::remove_file(&image).unwrap();
    std::os::unix::fs::symlink(game_dir.join("fixture.sh"), &image).unwrap();
    assert_eq!(
        library.0.lock().await.art(&installed, "icon", None).status,
        404
    );

    let owner = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: OWNER.into(),
        name: "Local".into(),
    };
    let peer = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: PEER.into(),
        name: "Client".into(),
    };
    let resolver = InProcessResolver {
        library: library.clone(),
        clients: base.join("clients"),
        local_owner: Some(OWNER.into()),
    };
    let request = |client, game_id, local| LaunchRequest {
        client,
        game_id,
        local,
        target: None,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    for (client, local) in [(&owner, true), (&peer, false)] {
        let resolved = resolver
            .resolve(request(client, &installed, local))
            .await
            .unwrap();
        assert_eq!(resolved.game.executable, game_dir.join("fixture.sh"));
        assert_ne!(resolved.game.executable, helper);
        assert!(resolved.game.args.contains(&"a b".into()));
        assert_eq!(resolved.game.process_visibility, ProcessVisibility::Private);
        assert_eq!(resolved.session.kind, SessionKind::store("epic"));
        assert_eq!(
            resolved.session.standard_capture(false),
            mygs_runners::standard::Capture::Gamescope
        );
        assert!(resolved.session.scrub_inherited());
        assert_eq!(
            SessionPlan::from_wire(&resolved.session.to_wire())
                .unwrap()
                .kind,
            SessionKind::store("epic")
        );
        // Check the real owner-local and peer resolver paths, including their
        // library reads: the host's jobs and reference files stay as they were.
        for (path, bytes) in protected_paths.iter().zip(&protected_bytes) {
            assert_eq!(
                fs::read(path).unwrap(),
                *bytes,
                "{} changed",
                path.display()
            );
        }
        assert!(mygs_downloads::JobSink::records(&*host_jobs, "epic").is_empty());
    }
    let calls_before = fs::read_to_string(root.join("legendary/calls.jsonl")).unwrap();
    let launch_calls: Vec<Value> = calls_before
        .strip_prefix(&calls_before_launches)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        launch_calls,
        vec![json!(["launch", "installed", "--json", "--no-wine"]); 2],
        "resolving launches must not start download workers or other Legendary operations"
    );
    assert!(
        resolver
            .resolve(request(&peer, &installed, true))
            .await
            .unwrap_err()
            .to_string()
            .contains("invalid-local-owner")
    );
    assert!(
        resolver
            .resolve(request(&owner, &installed, false))
            .await
            .is_err()
    );
    let error = resolver
        .resolve(request(&peer, &owned, false))
        .await
        .unwrap_err();
    let typed = error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .unwrap();
    assert_eq!(typed.code, mygs_store_contract::codes::NOT_INSTALLED);
    assert_eq!(typed.category, mygs_store_contract::ErrorCategory::Storage);
    assert_eq!(
        fs::read_to_string(root.join("legendary/calls.jsonl")).unwrap(),
        calls_before,
        "refused requests must not invoke Legendary"
    );
    assert!(
        calls_before
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|args| args[0] == "launch")
            .all(|args| args.as_array().unwrap().contains(&json!("--json")))
    );

    // Broken source metadata keeps the last good snapshot; a later logout clears it.
    fs::write(root.join("library.json"), "{").unwrap();
    library.reload().await;
    assert_eq!(library.0.lock().await.games().len(), 2);
    fs::remove_file(root.join("library.json")).unwrap();
    library.reload().await;
    assert!(library.0.lock().await.games().is_empty());
    epic.shutdown().await;
}
