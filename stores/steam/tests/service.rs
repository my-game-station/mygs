#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_downloads::{
    ErrorCategory, JobKind, JobPhase, JobRecord, JobSink, MemoryJobs, Outcome, Progress,
};
use mygs_store_steam::SteamService;
use serde_json::json;
use std::sync::Arc;
use std::{fs, os::unix::fs::PermissionsExt};
fn helper(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("helper.py");
    fs::write(&path,r#"#!/usr/bin/env python3
import sys,json,os
for line in sys.stdin:
 r=json.loads(line);op=r['operation'];p=r['payload'];root=os.environ['MYGS_STEAM_ROOT']
 if op=='explode' or p.get('explode'): sys.exit(1)
 if op=='status': out={'available':True,'authenticated':False,'steam_id':None,'display_name':None,'error':None}
 elif op=='sync':
  out={'games':[{'app_id':'620','title':'Fixture','installed':False,'platform':'linux','install_size':0}],'synced_at':1}
  open(root+'/library.json','w').write(json.dumps(out))
 elif op=='logout':
  for name in ('session.json','library.json'):
   try: os.unlink(root+'/'+name)
   except FileNotFoundError: pass
  out={'authenticated':False}
 elif op=='install':
  out={'app_id':p['appId'],'title':'Fixture','installed':True,'install_path':p['installDir'],'platform':'linux','install_size':0}
 else: out={}
 print(json.dumps({'id':r['id'],'ok':True,'result':out}),flush=True)
"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}
#[tokio::test]
async fn source_keeps_helper_session_and_cached_owned_library_private() {
    let dir = tempfile::tempdir().unwrap();
    let s = SteamService::new(dir.path().join("steam"), helper(dir.path())).unwrap();
    assert_eq!(
        s.request("status", json!({})).await.unwrap()["authenticated"],
        false
    );
    assert_eq!(
        s.request("sync", json!({})).await.unwrap()["games"][0]["app_id"],
        "620"
    );
    assert_eq!(
        s.request("library", json!({})).await.unwrap()["games"][0]["title"],
        "Fixture"
    );
    assert_eq!(
        fs::metadata(s.root()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    s.shutdown().await;
}
#[tokio::test]
async fn rejects_invalid_app_and_relative_install_before_helper_work() {
    let dir = tempfile::tempdir().unwrap();
    let s = SteamService::new(dir.path().join("steam"), helper(dir.path())).unwrap();
    for p in [
        json!({"appId":"../620","installDir":"/games"}),
        json!({"appId":"620","installDir":"relative"}),
    ] {
        assert!(s.request("install", p).await.is_err());
    }
    s.shutdown().await;
}
#[tokio::test]
async fn helper_exit_fails_pending_request_without_hanging_or_raw_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let s = SteamService::new(dir.path().join("steam"), helper(dir.path())).unwrap();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            s.request("sync", json!({"explode":true}))
        )
        .await
        .unwrap()
        .is_err()
    );
    s.shutdown().await;
}

#[tokio::test]
async fn logout_works_with_a_session_of_an_unknown_version_or_a_damaged_one() {
    for content in [
        r#"{"version":99,"steamId":"76561198000000000","accountName":"owner"}"#,
        r#"{"version":2,"steamId":"#,
    ] {
        let d = tempfile::tempdir().unwrap();
        let s = SteamService::new(d.path().join("steam"), helper(d.path())).unwrap();
        let session = s.root().join("session.json");
        fs::write(&session, content).unwrap();
        fs::set_permissions(&session, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(mygs_store_steam::credentials::read_metadata(s.root()).is_err());
        s.request("logout", json!({})).await.unwrap();
        assert!(!session.exists(), "{content}");
        assert!(!s.root().join("library.json").exists(), "{content}");
        s.shutdown().await;
    }
}

#[tokio::test]
async fn logout_keeps_only_installed_launch_metadata_and_returns_usable_status() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("steam");
    let exe = helper(d.path());
    let s = SteamService::new(root.clone(), exe).unwrap();
    let game = d.path().join("library/steamapps/common/620");
    fs::create_dir_all(&game).unwrap();
    fs::write(
        game.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("appmanifest_620.acf"),
        "manifest",
    )
    .unwrap();
    fs::write(root.join("library.json"),json!({"games":[{"app_id":"620","title":"Installed","installed":true,"install_path":game,"platform":"linux"},{"app_id":"621","title":"Uninstalled","installed":false,"platform":"linux"}],"synced_at":1}).to_string()).unwrap();
    let status = s.request("logout", json!({})).await.unwrap();
    assert_eq!(status["available"], true);
    let library = s.request("library", json!({})).await.unwrap();
    assert_eq!(library["games"].as_array().unwrap().len(), 1);
    assert_eq!(library["games"][0]["app_id"], "620");
    s.shutdown().await;
}

#[test]
fn a_running_installation_or_unfinished_publication_blocks_launch() {
    use std::os::fd::AsRawFd;
    let d = tempfile::tempdir().unwrap();
    let game = d.path().join("steamapps/common/game");
    fs::create_dir_all(&game).unwrap();
    fs::write(d.path().join("steamapps/appmanifest_620.acf"),r#""AppState" { "appid" "620" "name" "Fixture" "StateFlags" "4" "installdir" "game" "buildid" "1" "InstalledDepots" { "621" { "manifest" "123" } } }"#).unwrap();
    let lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(d.path().join("app-620.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(mygs_store_steam::ensure_installation_idle(d.path(), "620", &game).is_err());
    drop(lock);
    assert!(mygs_store_steam::ensure_installation_idle(d.path(), "620", &game).is_ok());
    fs::write(game.join(".mygs-publish.json"), "pending").unwrap();
    assert!(mygs_store_steam::ensure_installation_idle(d.path(), "620", &game).is_err());
}

#[tokio::test]
async fn shutdown_does_not_allow_a_late_ui_poll_to_restart_the_helper() {
    let d = tempfile::tempdir().unwrap();
    let s = SteamService::new(d.path().join("steam"), helper(d.path())).unwrap();
    s.shutdown().await;
    assert!(s.request("status", json!({})).await.is_err());
}

#[test]
fn cached_native_readiness_recovers_after_permissions_are_repaired_without_rewriting_state() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("steam");
    let apps = dir.path().join("library/steamapps");
    let install = apps.join("common/Native");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&install).unwrap();
    fs::write(apps.join("appmanifest_1147940.acf"), b"registered").unwrap();
    let executable = install.join("3dSen.exe");
    fs::write(&executable, b"fixture").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o644)).unwrap();
    let cached = json!({"games":[{
        "app_id":"1147940", "installed":true, "managed":true,
        "install_path":install, "platform":"linux",
        "launch_readiness":"requires_prerequisites",
        "required_prerequisites":["launch_configuration"],
        "launch_configs":[{"executable":"3dSen.exe","config":{"oslist":"linux"}}]
    }],"synced_at":1});
    let bytes = serde_json::to_vec(&cached).unwrap();
    // Test the retained catalogue as well as the normal library cache.
    for name in ["installed-library.json", "library.json"] {
        fs::write(root.join(name), &bytes).unwrap();
    }
    let game = || {
        mygs_store_steam::discover_cached_library(&root)
            .unwrap()
            .games
            .remove(0)
    };
    assert_eq!(game().launch_readiness, "requires_prerequisites");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let repaired = game();
    assert_eq!(repaired.launch_readiness, "ready");
    assert!(repaired.required_prerequisites.is_empty());
    assert_eq!(repaired.launch.unwrap().executable, executable);
    assert_eq!(fs::read(root.join("library.json")).unwrap(), bytes);
    let mut actual_prerequisite = cached;
    actual_prerequisite["games"][0]["required_prerequisites"] =
        json!(["launch_configuration", "vcredist"]);
    fs::write(
        root.join("library.json"),
        serde_json::to_vec(&actual_prerequisite).unwrap(),
    )
    .unwrap();
    let repaired = game();
    assert_eq!(repaired.launch_readiness, "requires_prerequisites");
    assert_eq!(repaired.required_prerequisites, ["vcredist"]);
}

fn attached(service: &SteamService) -> Arc<MemoryJobs> {
    let jobs = Arc::new(MemoryJobs::default());
    service.attach_jobs(jobs.clone());
    jobs
}
async fn run(
    service: &SteamService,
    record: &JobRecord,
) -> (Result<Outcome, mygs_downloads::JobError>, Progress) {
    let (progress, reports) = tokio::sync::watch::channel(Progress::default());
    let (_stop, stop) = tokio::sync::watch::channel(false);
    let result = service.transfer(record, progress, stop).await;
    let last = reports.borrow().clone();
    (result, last)
}

#[tokio::test]
async fn install_is_one_registry_job_that_blocks_a_second_operation_and_sign_out() {
    let d = tempfile::tempdir().unwrap();
    let s = SteamService::new(d.path().join("steam"), helper(d.path())).unwrap();
    let install = json!({"appId":"620","installDir":d.path().join("games")});
    assert!(
        s.request("install", install.clone()).await.is_err(),
        "no registry, no job"
    );
    let jobs = attached(&s);
    let job = s.request("install", install.clone()).await.unwrap();
    assert_eq!(job["state"], "queued");
    assert_eq!(job["app_id"], "620");
    let records = jobs.records("steam");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, job["id"]);
    assert_eq!(records[0].kind, JobKind::Download);
    assert_eq!(records[0].game_id.as_deref(), Some("steam:620"));
    assert_eq!(records[0].payload["operation"], "install");
    assert!(
        records[0].payload["request"]["installDir"]
            .as_str()
            .unwrap()
            .contains("games")
    );
    assert!(s.request("install", install.clone()).await.is_err());
    assert!(s.request("logout", json!({})).await.is_err());
    jobs.records_mut()[0].phase = JobPhase::Cancelled;
    assert!(s.request("logout", json!({})).await.is_ok());
    assert!(s.request("install", install).await.is_ok());
    assert!(
        !d.path().join("steam/jobs.json").exists(),
        "the service keeps no job store"
    );
    s.shutdown().await;
}

#[tokio::test]
async fn transfer_reports_safe_progress_and_completes() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("progress.py");
    fs::write(&executable, r#"#!/usr/bin/env python3
import sys,json,time
for line in sys.stdin:
 r=json.loads(line)
 if r['operation']=='install':
  print(json.dumps({'event':'progress','request_id':r['id'],'progress':0.125,'message':'private-canary','downloaded_bytes':125,'total_bytes':1000,'bytes_per_second':50,'eta_seconds':18}),flush=True)
  time.sleep(0.3)
 print(json.dumps({'id':r['id'],'ok':True,'result':{}}),flush=True)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let service = SteamService::new(dir.path().join("steam"), executable).unwrap();
    let jobs = attached(&service);
    service
        .request(
            "install",
            json!({"appId":"620","installDir":dir.path().join("games")}),
        )
        .await
        .unwrap();
    let mut record = jobs.records("steam").remove(0);
    let (result, progress) = run(&service, &record).await;
    assert!(matches!(result, Ok(Outcome::Completed(_))), "{result:?}");
    assert_eq!(progress.done, Some(125));
    assert_eq!(progress.total, Some(1000));
    assert_eq!(progress.fraction, Some(0.125));
    record.progress = progress;
    record.phase = JobPhase::Running;
    record.status = "Downloading".into();
    let old = mygs_store_steam::download_job(&record);
    assert_eq!((old.state.as_str(), old.progress), ("running", Some(12.5)));
    assert_eq!(
        (old.downloaded_bytes, old.total_bytes),
        (Some(125), Some(1000))
    );
    assert_eq!(old.bytes_per_second, Some(50.0));
    assert_eq!(old.eta_seconds, Some(18.0));
    assert_eq!(old.message.as_deref(), Some("Downloading"));
    service.shutdown().await;
}

#[tokio::test]
async fn install_update_and_repair_fetch_shared_apps_after_the_game() {
    let dir = tempfile::tempdir().unwrap();
    let exe = helper(dir.path());
    let script = fs::read_to_string(&exe).unwrap().replace(
        "elif op=='install':",
        r#"elif op in ('install','update','repair'):
  open(root+'/calls','a').write(op+'\n')
  out={'app_id':p['appId'],'installed':True,'managed':True,'platform':p.get('platform', 'windows'),'install_size':0,
       'install_path':os.path.join(os.path.dirname(root),'games/steamapps/common/620'),
       'required_prerequisites':['steam_shared_app:42','steam_shared_app:42','steam_shared_app:43']}
 elif op=='install_shared':
  open(root+'/calls','a').write(p['app']+' '+p['game']+' '+p['path']+'\n')
  if p['app']=='42':
   print(json.dumps({'id':r['id'],'ok':False,'error':'No depot'}),flush=True);continue
  out={}
 elif op=='unused':"#,
    );
    fs::write(&exe, script).unwrap();
    let games = dir.path().join("games");
    fs::create_dir_all(games.join("steamapps/common/620")).unwrap();
    fs::write(games.join("steamapps/appmanifest_620.acf"), "fixture").unwrap();
    let service = SteamService::new(dir.path().join("steam"), exe).unwrap();
    let jobs = attached(&service);
    service
        .request("install", json!({"appId":"620","installDir":games}))
        .await
        .unwrap();
    let mut record = jobs.records("steam").remove(0);
    for (operation, kind) in [
        ("install", JobKind::Download),
        ("update", JobKind::Update),
        ("repair", JobKind::Repair),
    ] {
        record.kind = kind;
        record.payload["operation"] = json!(operation);
        assert!(matches!(
            run(&service, &record).await.0.unwrap(),
            Outcome::Completed(_)
        ));
    }
    record.payload["request"]["platform"] = json!("linux");
    assert!(matches!(
        run(&service, &record).await.0.unwrap(),
        Outcome::Completed(_)
    ));
    let expected: String = ["install", "update", "repair"]
        .into_iter()
        .map(|op| {
            format!(
                "{op}\n42 620 {games}\n43 620 {games}\n",
                games = games.display()
            )
        })
        .collect();
    assert_eq!(
        fs::read_to_string(service.root().join("calls")).unwrap(),
        expected + "repair\n"
    );
    service.shutdown().await;
}

#[tokio::test]
async fn failed_transfer_is_a_typed_error_with_a_redacted_cause() {
    let dir = tempfile::tempdir().unwrap();
    let exe = helper(dir.path());
    let script = fs::read_to_string(&exe).unwrap().replace("elif op=='install':", "elif op=='install':\n  print(json.dumps({'id':r['id'],'ok':False,'error':'server exploded token=private-secret'}),flush=True);continue");
    fs::write(&exe, script).unwrap();
    let service = SteamService::new(dir.path().join("steam"), exe).unwrap();
    let jobs = attached(&service);
    service
        .request(
            "install",
            json!({"appId":"620","installDir":dir.path().join("games")}),
        )
        .await
        .unwrap();
    let record = jobs.records("steam").remove(0);
    let error = run(&service, &record).await.0.unwrap_err();
    assert_eq!(error.category, ErrorCategory::Internal);
    assert!(
        error.message.starts_with("Steam could not complete"),
        "{}",
        error.message
    );
    assert!(error.cause.contains("server exploded"), "{}", error.cause);
    assert!(!error.cause.contains("private-secret"), "{}", error.cause);
    service.shutdown().await;
}

#[tokio::test]
async fn cancel_without_keeping_data_removes_staged_files_only() {
    let d = tempfile::tempdir().unwrap();
    let s = SteamService::new(d.path().join("steam"), helper(d.path())).unwrap();
    let jobs = attached(&s);
    s.request(
        "install",
        json!({"appId":"620","installDir":d.path().join("games")}),
    )
    .await
    .unwrap();
    let mut record = jobs.records("steam").remove(0);
    let folder =
        std::path::PathBuf::from(record.payload["request"]["installDir"].as_str().unwrap());
    fs::create_dir_all(folder.join(".mygs-partial/bin")).unwrap();
    fs::write(folder.join(".mygs-partial/bin/chunk"), b"partial").unwrap();
    record.phase = JobPhase::Cancelled;
    assert!(matches!(run(&s, &record).await.0, Ok(Outcome::Stopped)));
    assert!(!folder.exists(), "the empty new folder goes too");
    // An update keeps the installed files beside the staging folder.
    fs::create_dir_all(folder.join(".mygs-partial")).unwrap();
    fs::write(folder.join("game.bin"), b"installed").unwrap();
    record.payload["operation"] = json!("update");
    assert!(matches!(run(&s, &record).await.0, Ok(Outcome::Stopped)));
    assert!(!folder.join(".mygs-partial").exists());
    assert_eq!(fs::read(folder.join("game.bin")).unwrap(), b"installed");
    s.shutdown().await;
}
