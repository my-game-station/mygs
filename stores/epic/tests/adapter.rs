#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_downloads::{JobPhase, JobRecord, JobSink, MemoryJobs, Outcome};
use mygs_store_epic::{
    EpicService, EpicVault, KEYRING_MESSAGE, VaultFuture, discover_cached_library,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::TempDir;
use tokio::sync::watch;

#[path = "adapter/cloud_proof.rs"]
mod cloud_proof;
#[path = "adapter/cloud_two_hosts.rs"]
mod cloud_two_hosts;

type Runs =
    Arc<std::sync::Mutex<HashMap<String, (watch::Sender<bool>, tokio::task::JoinHandle<()>)>>>;

/// The host's side of Epic downloads in miniature: a memory job list, one worker task per
/// queued job, and the old `epic.downloads`, pause, cancel and resume ops on top.
/// The Secret Service in memory: tests never reach the owner's keyring.
#[derive(Default)]
struct Vault {
    items: std::sync::Mutex<HashMap<String, String>>,
    locked: AtomicBool,
}
impl EpicVault for Vault {
    fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String> {
        Box::pin(async move {
            anyhow::ensure!(!self.locked.load(Ordering::SeqCst), KEYRING_MESSAGE);
            self.items
                .lock()
                .unwrap()
                .get(account)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!(KEYRING_MESSAGE))
        })
    }
    fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            anyhow::ensure!(!self.locked.load(Ordering::SeqCst), KEYRING_MESSAGE);
            self.items
                .lock()
                .unwrap()
                .insert(account.into(), secret.into());
            Ok(())
        })
    }
    fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            anyhow::ensure!(!self.locked.load(Ordering::SeqCst), KEYRING_MESSAGE);
            self.items.lock().unwrap().remove(account);
            Ok(())
        })
    }
    fn remove_all(&self) -> VaultFuture<'_, ()> {
        Box::pin(async move {
            anyhow::ensure!(!self.locked.load(Ordering::SeqCst), KEYRING_MESSAGE);
            self.items.lock().unwrap().clear();
            Ok(())
        })
    }
}
impl Vault {
    /// The one stored session.
    fn session(&self) -> Option<Value> {
        let items = self.items.lock().unwrap();
        assert!(items.len() <= 1);
        items
            .values()
            .next()
            .map(|s| serde_json::from_str(s).unwrap())
    }
    fn set_session(&self, change: impl FnOnce(&mut Value)) {
        let mut items = self.items.lock().unwrap();
        let secret = items.values_mut().next().unwrap();
        let mut value: Value = serde_json::from_str(secret).unwrap();
        change(&mut value);
        *secret = value.to_string();
    }
}

/// Files under `dir` whose content contains `needle`.
fn files_containing(dir: &std::path::Path, needle: &str) -> Vec<PathBuf> {
    let mut found = vec![];
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        if meta.is_dir() {
            found.extend(files_containing(&entry.path(), needle));
        } else if meta.is_file()
            && fs::read(entry.path()).is_ok_and(|b| String::from_utf8_lossy(&b).contains(needle))
        {
            found.push(entry.path());
        }
    }
    found
}

/// Files under the Epic root or the run directory root containing `needle`.
fn leaked(dir: &std::path::Path, needle: &str) -> Vec<PathBuf> {
    let mut found = files_containing(&dir.join("epic"), needle);
    found.extend(files_containing(&dir.join("runtime"), needle));
    found
}

#[derive(Clone)]
struct Host {
    service: EpicService,
    jobs: Arc<MemoryJobs>,
    runs: Runs,
    hold: Arc<AtomicBool>,
    vault: Arc<Vault>,
}
impl std::ops::Deref for Host {
    type Target = EpicService;
    fn deref(&self) -> &EpicService {
        &self.service
    }
}
impl Host {
    fn new(service: EpicService) -> Self {
        let jobs = Arc::new(MemoryJobs::default());
        service.attach_jobs(jobs.clone());
        Self {
            service,
            jobs,
            runs: Default::default(),
            hold: Default::default(),
            vault: Default::default(),
        }
    }
    fn set(&self, id: &str, change: impl FnOnce(&mut JobRecord)) {
        if let Some(record) = self.jobs.records_mut().iter_mut().find(|r| r.id == id) {
            change(record);
        }
    }
    fn schedule(&self) {
        if self.hold.load(Ordering::SeqCst) {
            return;
        }
        for record in self.jobs.records("epic") {
            let mut runs = self.runs.lock().unwrap();
            if record.phase != JobPhase::Queued || runs.contains_key(&record.id) {
                continue;
            }
            self.set(&record.id, |r| r.phase = JobPhase::Running);
            let (stop, stopped) = watch::channel(false);
            let host = self.clone();
            let key = record.id.clone();
            let task = tokio::spawn(async move {
                let (progress, mut reports) = watch::channel(record.progress.clone());
                let (watcher_host, id) = (host.clone(), record.id.clone());
                let watcher = tokio::spawn(async move {
                    while reports.changed().await.is_ok() {
                        let p = reports.borrow_and_update().clone();
                        watcher_host.set(&id, |r| r.progress = p);
                    }
                });
                let mut running = record.clone();
                running.phase = JobPhase::Running;
                let result = host.service.transfer(&running, progress, stopped).await;
                let _ = watcher.await;
                host.set(&record.id, |r| match result {
                    Ok(Outcome::Completed(value)) => {
                        r.phase = JobPhase::Completed;
                        r.payload["outcome"] = value;
                    }
                    Ok(Outcome::Stopped) => {}
                    Err(error) => {
                        r.phase = JobPhase::Failed;
                        r.status = error.message;
                        r.last_error = Some(error.category);
                    }
                });
                host.runs.lock().unwrap().remove(&record.id);
            });
            runs.insert(key, (stop, task));
        }
    }
    async fn halt(&self, id: &str, phase: Option<JobPhase>) {
        let run = self.runs.lock().unwrap().remove(id);
        if let Some((stop, task)) = run {
            stop.send_replace(true);
            let _ = task.await;
        }
        if let Some(phase) = phase {
            self.set(id, |r| r.phase = phase);
        }
    }
    async fn request(&self, op: &str, payload: Value) -> anyhow::Result<Value> {
        let id = || -> anyhow::Result<String> {
            Ok(payload
                .get("job_id")
                .or_else(|| payload.get("jobId"))
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("Select an Epic download"))?
                .to_owned())
        };
        let downloads = || json!({"jobs": self.jobs.records("epic").iter().map(mygs_store_epic::download_job).collect::<Vec<_>>()});
        match op {
            "epic.downloads" => Ok(downloads()),
            "epic.pause" => {
                self.halt(&id()?, Some(JobPhase::PausedByUser)).await;
                Ok(json!({}))
            }
            "epic.cancel" => {
                self.halt(&id()?, Some(JobPhase::Cancelled)).await;
                Ok(json!({}))
            }
            "epic.resume" => {
                let id = id()?;
                let record = self
                    .jobs
                    .records("epic")
                    .into_iter()
                    .find(|r| r.id == id)
                    .ok_or_else(|| anyhow::anyhow!("Epic download was not found"))?;
                let reply = if record.phase.finished() {
                    anyhow::ensure!(
                        !self
                            .jobs
                            .records("epic")
                            .iter()
                            .any(|r| !r.phase.finished() && r.game_id == record.game_id),
                        "An operation for this Epic game is already queued"
                    );
                    let mut payload = record.payload.clone();
                    payload.as_object_mut().unwrap().remove("outcome");
                    let new = self.jobs.submit(
                        record.kind,
                        "epic",
                        record.game_id,
                        record.title,
                        record.cover,
                        payload,
                    )?;
                    mygs_store_epic::download_job(&new)
                } else {
                    self.set(&id, |r| r.phase = JobPhase::Queued);
                    mygs_store_epic::download_job(&record)
                };
                self.schedule();
                Ok(serde_json::to_value(reply)?)
            }
            _ => {
                let reply = self.service.request(op, payload).await?;
                self.schedule();
                Ok(reply)
            }
        }
    }
    async fn shutdown(&self) {
        let ids: Vec<String> = self.runs.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.halt(&id, None).await;
        }
        self.service.shutdown().await;
    }
}

fn fixture() -> (TempDir, Host) {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("legendary");
    fs::write(&binary, r##"#!/usr/bin/python3
import os,sys,json,time
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
root.mkdir(parents=True,exist_ok=True)
# A private run directory links the shared state; Legendary writes through the links.
state=Path(os.readlink(root/'metadata')).parent if (root/'metadata').is_symlink() else root
a=sys.argv[1:]
with open(state/'calls.jsonl','a') as f: f.write(json.dumps(a)+'\n')
if (root/'user.json').exists():
    with open(state/'sessions.jsonl','a') as f: f.write(json.dumps({'cmd':a[0],'config':str(root),'refreshed':json.loads((root/'user.json').read_text()).get('refresh_token','').endswith('-refreshed')})+'\n')
cmd=a[0]
if (state/'cloud-slowly').exists() and cmd in ('list-saves','sync-saves'): time.sleep(1.8)
if cmd=='auth':
    if '--delete' in a:
        (root/'user.json').unlink(missing_ok=True)
    else:
        if (root/'user.json').exists(): sys.exit(0)
        code=sys.stdin.readline().strip()
        if code=='fail-secret':
            print('access_token=super-secret account_id=private',file=sys.stderr)
            sys.exit(1)
        other=code.startswith('other')
        json.dump({'displayName':'Other Player' if other else 'Test Player','refresh_token':'private-token','account_id':'other' if other else 'private','expires_at':'2999-01-01T00:00:00.000Z'},open(root/'user.json','w'))
elif cmd=='list-games' and (root/'user.json').exists() and json.loads((root/'user.json').read_text()).get('account_id')=='other':
    print(json.dumps([{'app_name':'uninstalled','app_title':'Owned Uninstalled'}]))
elif cmd=='list-games':
    print(json.dumps([{'app_name':'fixture','app_title':'Fixture Game','asset_infos':{'Windows':{'build_version':'2' if not (state/'new-version').exists() else 'new-version'},'Linux':{'build_version':'linux-version'},'Mac':{'build_version':'mac-version'}},'metadata':{'description':'A fixture','keyImages':[{'type':'DieselGameBoxTall','url':'https://example.com/cover.jpg'}]}},{'app_name':'uninstalled','app_title':'Owned Uninstalled'}]))
elif cmd=='status':
    session=json.loads((root/'user.json').read_text())
    if (state/'invalid-grant').exists():
        (root/'user.json').unlink()
        print('[Core] ERROR: Stored credentials are no longer valid! Please login again.',file=sys.stderr)
        sys.exit(1)
    time.sleep(.2)
    session['fixture_refreshed']=True
    session['refresh_token']=session['refresh_token']+'-refreshed'
    session['expires_at']='2999-01-02T00:00:00.000Z'
    (root/'user.json').write_text(json.dumps(session))
elif cmd=='list-installed':
    platform=(state/'installed-platform').read_text() if (state/'installed-platform').exists() else 'Windows'
    version={'Linux':'linux-version','Mac':'mac-version'}.get(platform,'new-version' if (state/'new-version').exists() else '1')
    print(json.dumps([{'app_name':'fixture','title':'Fixture Game','install_path':str(state.parent/'game'),'executable':'fixture.exe','version':version,'platform':platform,'can_run_offline':not (state/'online-only').exists(),'install_size':123}]))
elif cmd=='info':
    print(json.dumps({'game':{'app_name':a[1]},'install':{},'manifest':{'download_size':4096,'disk_size':8192}}))
elif cmd=='launch' and (state/'no-network').exists() and '--offline' not in a:
    print("[Core] ERROR: HTTP request for login failed: ConnectionError('fixture'), please try again later.",file=sys.stderr)
    print('[cli] ERROR: Login failed, cannot continue!',file=sys.stderr)
    sys.exit(1)
elif cmd=='launch' and (state/'out-of-date').exists() and '--offline' not in a:
    print('[cli] ERROR: Game is out of date, please update or launch with update check skipping!',file=sys.stderr)
    sys.exit(1)
elif cmd=='launch' and '--offline' in a and (state/'require-identity').exists() and not ((root/'user.json').exists() and json.loads((root/'user.json').read_text()).get('account_id') and 'refresh_token' not in json.loads((root/'user.json').read_text())):
    # Real Legendary reads the account id for an offline launch; no token is needed.
    print("TypeError: 'NoneType' object is not subscriptable",file=sys.stderr)
    sys.exit(1)
elif cmd=='launch':
    print(json.dumps({'game_directory':str(state.parent/'game'),'game_executable':'fixture.exe','working_directory':str(state.parent/'game'),'launch_command':[],'game_parameters':['--game'],'user_parameters':[],'egl_parameters':['-AUTH_PASSWORD=epic-private'],'environment':{'GAME_VAR':'ok','MYGS_ENVIRONMENT_ID':'provider-value','MYGS_INSTALLER_SESSION':'provider-session'}}))
elif cmd=='list-saves':
    cloud=Path((state/'cloud-at').read_text()) if (state/'cloud-at').exists() else state/'cloud'
    print('Save games:')
    if (state/'cloud-list-fail').exists(): sys.exit(1)
    print('- Fixture Game ("fixture")')
    names=sorted(os.listdir(cloud)) if cloud.exists() else []
    if (state/'late').exists(): (state/'late').unlink(); names=names[:-1]
    for name in names: print(' +', name)
elif cmd=='download-saves':
    # Every version Epic lists, each into <install_dir>/.saves/<app>/<version>.
    import shutil,calendar,configparser
    # It runs with a state of its own; the fixture's is beside this program.
    state=Path(sys.argv[0]).resolve().parent/'epic/legendary'
    if os.environ.get('TZ')!='UTC': sys.exit(3)
    cloud=Path((state/'cloud-at').read_text()) if (state/'cloud-at').exists() else state/'cloud'
    config=configparser.ConfigParser(); config.optionxform=str; config.read(root/'config.ini')
    saves=Path(config['Legendary']['install_dir'])/'.saves'/a[1]
    for version in sorted(os.listdir(cloud)):
        print('[Core] INFO: Downloading "%s/manifests/%s"...'%(a[1],version),file=sys.stderr)
        to=saves/version[:-len('.manifest')]
        shutil.copytree(cloud/version,to)
        when=calendar.timegm(time.strptime(version,'%Y.%m.%d-%H.%M.%S.manifest'))
        for p in to.rglob('*'): os.utime(p,(when,when))
        if (state/('broken-'+version)).exists() or (state/'cloud-all-broken').exists() or (state/'cloud-unreadable').exists():
            print('[Core] ERROR: Chunk part for slot.sav is missing, file may be corrupted!',file=sys.stderr)
    if (state/'cloud-download-nothing').exists():
        if (state/'cloud-download-nothing').read_text()=='error':
            print('[Core] ERROR: Download failed, status code: 403',file=sys.stderr)
        sys.exit(0)
    if (state/'cloud-disk-full').exists():
        print("OSError: [Errno 28] No space left on device",file=sys.stderr); sys.exit(1)
    if (state/'cloud-rival-reading-all').exists():
        os.rename(state/'cloud-rival-reading-all',cloud/'2090.01.01-00.00.00.manifest')
        with open(cloud.parent/'cloud-order','a') as f: f.write('2090.01.01-00.00.00.manifest\n')
    print('[Core] INFO: Successfully completed savegame download.',file=sys.stderr)
elif cmd=='sync-saves':
    if (state/'cloud-fail').exists():
        print('[cli] ERROR: Uploading failed',file=sys.stderr)
        sys.exit(1)
    import shutil,calendar
    path=Path(a[a.index('--save-path')+1])
    cloud=Path((state/'cloud-at').read_text()) if (state/'cloud-at').exists() else state/'cloud'
    cloud.mkdir(exist_ok=True)
    fmt='%Y.%m.%d-%H.%M.%S.manifest'
    if os.environ.get('TZ')!='UTC': sys.exit(3)
    # Like Legendary, an installed list it was given names the save path afterwards.
    (root/'installed.json').write_text(json.dumps({'fixture':{'save_path':str(path)}}))
    # Uploads in the order they came, beside the cloud: file times change as MyGS sets modes.
    order=cloud.parent/'cloud-order'
    def uploaded(name):
        with open(order,'a') as f: f.write(name+'\n')
        return cloud/name
    # The game's filters, which leave a file out of an upload and out of the emptied folder.
    metadata=json.loads((state/'metadata/fixture.json').read_text())['metadata']['customAttributes']
    def filters(name): return metadata[name]['value'].split(',') if name in metadata else None
    def hit(name,patterns):
        from fnmatch import fnmatchcase
        return any((p[-1:]=='/' and name.startswith(p)) or name.endswith(p) or fnmatchcase(name,p) for p in patterns)
    include,exclude=filters('CloudIncludeList'),filters('CloudExcludeList')
    def left_out(p):
        name=str(p.relative_to(path))
        return bool((include and not hit(name,include)) or (exclude and hit(name,exclude)))
    def mark(name): return (state/name).exists()
    def pause(name):
        if mark('pause-'+name):
            (state/('at-'+name)).write_text('')
            while mark('pause-'+name): time.sleep(.01)
    if '--force-upload' in a:
        pause('upload')
        newest=int(max(p.stat().st_mtime for p in path.rglob('*') if p.is_file()))
        to=cloud/time.strftime(fmt,time.gmtime(newest))
        if mark('cloud-rival-before'):
            os.rename(state/'cloud-rival-before',uploaded(time.strftime(fmt,time.gmtime(newest-1))))
        if mark('cloud-slow'): time.sleep(30)
        # Refused by Epic: Legendary never looks at the answer and ends well.
        if not mark('cloud-refuse'):
            sent=[p for p in path.rglob('*') if p.is_file() and not left_out(p)]
            if not sent: print('[Core] INFO: No files to upload.',file=sys.stderr); sys.exit(0)
            uploaded(to.name).mkdir()
            for p in sent:
                (to/p.relative_to(path)).parent.mkdir(parents=True,exist_ok=True)
                shutil.copyfile(p,to/p.relative_to(path))
            files=sorted(p for p in to.rglob('*') if p.is_file())
            if mark('cloud-part'): files[-1].unlink()
            if mark('cloud-broken') or mark('cloud-stop'):
                files[-1].write_text(''); (state/('broken-'+to.name)).write_text('')
            if mark('cloud-other-contents'): files[-1].write_text('something else')
        if mark('cloud-rival-late'):
            old='2020.01.01-00.00.00.manifest'
            os.rename(state/'cloud-rival-late',uploaded(old))
        if mark('cloud-rival-after'):
            os.rename(state/'cloud-rival-after',uploaded(time.strftime(fmt,time.gmtime(newest+1))))
        if mark('cloud-play-meanwhile'): shutil.copy(state/'cloud-play-meanwhile',(state/'cloud-play-target').read_text())
        if mark('cloud-list-late'): (state/'late').write_text('')
        if mark('cloud-list-fail-after-upload'): (state/'cloud-list-fail').write_text('')
        pause('check')
        if mark('cloud-stop'): sys.exit(1)
    else:
        # Legendary empties the save folder, then writes what it got.
        # The save uploaded last, whatever its name says.
        version=[name for name in order.read_text().split() if (cloud/name).exists()][-1]
        for p in path.rglob('*'):
            if p.is_file() and not left_out(p): p.unlink()
        if mark('cloud-download-nothing'):
            # Legendary has emptied the folder, brings nothing and exits 0: with an error line
            # when Epic refused the file, without one when no save was listed any more.
            if (state/'cloud-download-nothing').read_text()=='error':
                print('[Core] ERROR: Download failed, status code: 403',file=sys.stderr)
            sys.exit(0)
        shutil.copytree(cloud/version,path,dirs_exist_ok=True)
        if mark('cloud-stop-reading'): (state/'cloud-list-fail').write_text(''); sys.exit(1)
        when=calendar.timegm(time.strptime(version,fmt))
        for p in path.rglob('*'): os.utime(p,(when,when))
        if mark('cloud-rival-reading'): os.rename(state/'cloud-rival-reading',uploaded('2090.01.01-00.00.00.manifest'))
        if mark('cloud-disk-full'):
            print("OSError: [Errno 28] No space left on device",file=sys.stderr); sys.exit(1)
        if mark('broken-'+version) or mark('cloud-unreadable'):
            print('[Core] ERROR: Chunk part for slot.sav is missing, file may be corrupted!',file=sys.stderr)
        print('[Core] INFO: Successfully completed savegame download.',file=sys.stderr)
elif cmd in ['install','uninstall']:
    (state.parent/'partial.download').write_text('partial game data')
    if (state/'fast-no-install').exists(): sys.exit(0)
    if (state/'soft-failure').exists():
        print('[cli] ERROR: account_id=private access_token=super-secret',file=sys.stderr)
        sys.exit(0)
    for i in range(100):
        print('Progress: %.2f%% (10/100)' % i, file=sys.stderr,flush=True)
        time.sleep(.1)
"##).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(dir.path().join("epic/game")).unwrap();
    fs::write(dir.path().join("epic/game/fixture.exe"), "fixture").unwrap();
    // The default settings pick a runtime from the real home's Steam folders; the fixture's own keep tests hermetic.
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Native,
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let vault = Arc::new(Vault::default());
    let mut service = Host::new(
        EpicService::new(dir.path().join("epic"), binary)
            .with_accounts(vault.clone(), dir.path().join("runtime/mygs-epic")),
    );
    service.vault = vault;
    (dir, service)
}

#[tokio::test]
async fn login_code_uses_stdin_and_private_config() {
    let (dir, service) = fixture();
    let status = service
        .request("epic.login", json!({"code":"the-secret-code"}))
        .await
        .unwrap();
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["display_name"], "Test Player");
    assert!(!status.to_string().contains("private"));
    let epic = dir.path().join("epic");
    let calls = fs::read_to_string(epic.join("legendary/calls.jsonl")).unwrap();
    assert!(!calls.contains("the-secret-code"));
    assert!(calls.contains("--disable-webview"));
    // The token is in the vault only; nothing under the Epic root or the run root holds it.
    assert_eq!(
        service.vault.session().unwrap()["refresh_token"],
        "private-token"
    );
    assert!(!epic.join("legendary/user.json").exists());
    assert!(leaked(dir.path(), "private-token").is_empty());
    assert!(
        fs::read_dir(dir.path().join("runtime/mygs-epic"))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(
        fs::metadata(&epic).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(
        service
            .request("epic.login", json!({"code":" "}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn errors_never_include_external_credentials() {
    let (_dir, service) = fixture();
    let err = service
        .request("epic.login", json!({"code":"fail-secret"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(!err.contains("super-secret"));
    assert!(!err.contains("private"));
}

#[tokio::test]
async fn sync_keeps_uninstalled_owned_games_and_artwork() {
    let (dir, service) = fixture();
    let result = service.request("epic.sync", json!({})).await.unwrap();
    let games = result["games"].as_array().unwrap();
    assert_eq!(games.len(), 2);
    let installed = games.iter().find(|g| g["app_name"] == "fixture").unwrap();
    assert_eq!(installed["installed"], true);
    assert_eq!(installed["cover_url"], "https://example.com/cover.jpg");
    assert_eq!(installed["available_version"], "2");
    assert_eq!(
        games
            .iter()
            .find(|g| g["app_name"] == "uninstalled")
            .unwrap()["installed"],
        false
    );
    assert_eq!(
        discover_cached_library(&dir.path().join("epic"))
            .unwrap()
            .games
            .len(),
        2
    );
}

#[tokio::test]
async fn native_and_proton_recipes_keep_argument_boundaries() {
    // UMU discovery reads the real data folder and PATH. Run the body in a child with an
    // empty HOME, XDG folders and PATH, so a UMU the owner's host installed cannot replace
    // the Steam client Proton recipe under test.
    const CHILD: &str = "MYGS_ISOLATED_EPIC_UMU";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_and_proton_recipes_keep_argument_boundaries",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("PATH", home.path().join("bin"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    service.request("epic.settings.save",json!({"app_name":"fixture","settings":{"runner":"native","extra_args":["a b","$(false)"]}})).await.unwrap();
    let native = service.launch_recipe("fixture").await.unwrap();
    assert!(!native.proton_without_steam_input);
    assert!(!native.env.contains_key("MYGS_ENVIRONMENT_ID"));
    assert!(!native.env.contains_key("MYGS_INSTALLER_SESSION"));
    assert_eq!(native.executable, dir.path().join("epic/game/fixture.exe"));
    assert!(native.args.contains(&"a b".to_owned()));
    assert!(native.args.contains(&"$(false)".to_owned()));
    let proton = dir.path().join("proton");
    fs::write(&proton, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o700)).unwrap();
    let prefix = dir.path().join("compat");
    let steam = dir.path().join("steam");
    fs::create_dir(&steam).unwrap();
    service.request("epic.settings.save",json!({"app_name":"fixture","settings":{"runner":"proton","runner_path":proton,"prefix":prefix,"steam_client_path":steam,"esync":false,"fsync":false}})).await.unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(recipe.executable, proton);
    assert_eq!(recipe.args[0], "waitforexitandrun");
    // Proton with the Steam client's directory is still a launch MyGS runs itself.
    assert!(recipe.proton_without_steam_input);
    // Esync and Fsync are always on; an older "off" setting no longer applies.
    assert_eq!(recipe.env["PROTON_NO_ESYNC"], "");
    assert_eq!(recipe.env["PROTON_NO_FSYNC"], "");
    assert_eq!(
        recipe.env["STEAM_COMPAT_DATA_PATH"],
        prefix.to_string_lossy()
    );
    assert!(service.launch_recipe("uninstalled").await.is_err());
}

#[tokio::test]
async fn download_status_remains_responsive_and_cancel_preserves_files() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let started = service
        .request(
            "epic.install",
            json!({"app_name":"uninstalled","install_dir":dir.path().join("games")}),
        )
        .await
        .unwrap();
    let id = started["id"].as_str().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let jobs = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        service.request("epic.downloads", json!({})),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(jobs["jobs"][0]["state"], "running");
    assert!(jobs["jobs"][0]["progress"].is_number());
    service
        .request("epic.cancel", json!({"job_id":id}))
        .await
        .unwrap();
    for _ in 0..50 {
        let jobs = service.request("epic.downloads", json!({})).await.unwrap();
        if jobs["jobs"][0]["state"] == "cancelled" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let jobs = service.request("epic.downloads", json!({})).await.unwrap();
    assert_eq!(jobs["jobs"][0]["state"], "cancelled");
    let calls = fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    assert_eq!(
        fs::read_to_string(
            dir.path()
                .join("epic/transfers/uninstalled/partial.download")
        )
        .unwrap(),
        "partial game data"
    );
    assert!(
        calls
            .lines()
            .all(|line| serde_json::from_str::<Vec<String>>(line).unwrap()[0] != "uninstall")
    );
    let resumed = service
        .request("epic.resume", json!({"job_id":id}))
        .await
        .unwrap();
    assert_ne!(resumed["id"], Value::String(id.to_owned()));
    let jobs = service.request("epic.downloads", json!({})).await.unwrap();
    // The cancelled job stays in history beside the new one.
    assert_eq!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["state"] != "cancelled")
            .count(),
        1
    );
    assert!(
        service
            .request("epic.resume", json!({"job_id":id}))
            .await
            .is_err()
    );
    service
        .request("epic.cancel", json!({"job_id":resumed["id"]}))
        .await
        .unwrap();
}

#[tokio::test]
async fn missing_helper_and_unsafe_paths_are_actionable() {
    let dir = tempfile::tempdir().unwrap();
    let service = EpicService::new(
        dir.path().join("epic"),
        PathBuf::from("/no-such-mygs-legendary"),
    );
    let status = service.request("epic.status", json!({})).await.unwrap();
    assert_eq!(status["available"], false);
    assert!(
        status["setup_url"]
            .as_str()
            .unwrap()
            .starts_with("https://")
    );
    assert!(
        service
            .request(
                "epic.config.save",
                json!({"config":{"legendaryExecutable":"./relative"}})
            )
            .await
            .is_err()
    );
    assert!(
        service
            .request("epic.install", json!({"app_name":"--help"}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn logout_removes_account_catalog_but_keeps_game_files() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture-code"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let game = dir.path().join("epic/game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("save.dat"), "new progress").unwrap();
    let status = service.request("epic.logout", json!({})).await.unwrap();
    assert_eq!(status["authenticated"], false);
    assert!(service.vault.session().is_none());
    assert!(!dir.path().join("epic/metadata.json").exists());
    // The owned catalog goes; the installed game stays manageable.
    let library = service.request("epic.library", json!({})).await.unwrap();
    let games = library["games"].as_array().unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0]["app_name"], "fixture");
    assert_eq!(games[0]["owner"], "Test Player");
    assert_eq!(
        fs::read_to_string(game.join("save.dat")).unwrap(),
        "new progress"
    );
    let error = service
        .launch_recipe("fixture")
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("Test Player"), "{error}");
}

#[tokio::test]
async fn invalid_grant_reports_expired_and_reconnect_restores_the_account() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    assert_eq!(
        service.request("epic.status", json!({})).await.unwrap()["state"],
        "signed_in"
    );
    service.vault.set_session(|session| {
        session["expires_at"] = "2001-01-01T00:00:00.000Z".into();
    });
    fs::write(dir.path().join("epic/legendary/invalid-grant"), "").unwrap();
    assert!(service.request("epic.sync", json!({})).await.is_err());
    let status = service.request("epic.status", json!({})).await.unwrap();
    assert_eq!(status["state"], "expired");
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["display_name"], "Test Player");
    fs::remove_file(dir.path().join("epic/legendary/invalid-grant")).unwrap();
    // Reconnect is the normal sign-in.
    let status = service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    assert_eq!(status["state"], "signed_in");
    assert_eq!(
        service.vault.session().unwrap()["expires_at"],
        "2999-01-01T00:00:00.000Z"
    );
    service.request("epic.sync", json!({})).await.unwrap();
}

#[tokio::test]
async fn another_account_keeps_installed_games_listed_and_uninstallable() {
    let (_dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    service.request("epic.logout", json!({})).await.unwrap();
    assert_eq!(
        service.request("epic.status", json!({})).await.unwrap()["state"],
        "signed_out"
    );
    service
        .request("epic.login", json!({"code":"other-account"}))
        .await
        .unwrap();
    let library = service.request("epic.sync", json!({})).await.unwrap();
    let games = library["games"].as_array().unwrap();
    let installed = games.iter().find(|g| g["app_name"] == "fixture").unwrap();
    assert_eq!(installed["installed"], true);
    assert_eq!(installed["owner"], "Test Player");
    let owned = games
        .iter()
        .find(|g| g["app_name"] == "uninstalled")
        .unwrap();
    assert!(owned.get("owner").is_none());
    let error = service
        .launch_recipe("fixture")
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("Test Player"), "{error}");
    let error = service
        .request("epic.update", json!({"app_name":"fixture"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Test Player"), "{error}");
    service.hold.store(true, Ordering::SeqCst);
    let job = service
        .request("epic.uninstall", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    assert_eq!(job["kind"], "uninstall");
    // Signing back in as the owner makes it the account's game again.
    service
        .halt(job["id"].as_str().unwrap(), Some(JobPhase::Cancelled))
        .await;
    service.request("epic.logout", json!({})).await.unwrap();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    let library = service.request("epic.sync", json!({})).await.unwrap();
    let installed = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["app_name"] == "fixture")
        .unwrap()
        .clone();
    assert!(installed.get("owner").is_none());
}

#[tokio::test]
async fn config_survives_service_recreation_and_symlinks_are_rejected() {
    let (dir, service) = fixture();
    service
        .request(
            "epic.config.save",
            json!({"config":{"legendaryExecutable":dir.path().join("legendary")}}),
        )
        .await
        .unwrap();
    let restored = EpicService::for_root(dir.path().join("epic")).unwrap();
    assert_eq!(
        restored.request("epic.status", json!({})).await.unwrap()["available"],
        true
    );
    let outside = dir.path().join("external.json");
    fs::write(&outside, "{\"refresh_token\":\"must-not-read\"}").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&outside, dir.path().join("epic/metadata.json")).unwrap();
    assert!(restored.request("epic.status", json!({})).await.is_err());
    fs::remove_file(dir.path().join("epic/metadata.json")).unwrap();
    std::os::unix::fs::symlink(&outside, dir.path().join("epic/legendary/user.json")).unwrap();
    assert!(restored.request("epic.sync", json!({})).await.is_err());
    assert_eq!(
        fs::metadata(outside).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[tokio::test]
async fn cancelling_queued_job_does_not_start_its_helper() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    service.hold.store(true, Ordering::SeqCst);
    service
        .request("epic.install", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    let queued = service
        .request("epic.install", json!({"app_name":"uninstalled"}))
        .await
        .unwrap();
    service
        .request("epic.cancel", json!({"job_id":queued["id"]}))
        .await
        .unwrap();
    service.shutdown().await;
    let jobs = service.request("epic.downloads", json!({})).await.unwrap();
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["state"] == "cancelled" || j["state"] == "queued")
    );
    let calls = fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    assert!(!calls.lines().any(|line| {
        let args = serde_json::from_str::<Vec<String>>(line).unwrap();
        args[0] == "install" && args[1] == "uninstalled"
    }));
}

#[tokio::test]
async fn install_is_not_completed_until_installed_metadata_confirms_it() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(dir.path().join("epic/legendary/fast-no-install"), "").unwrap();
    service
        .request("epic.install", json!({"app_name":"uninstalled"}))
        .await
        .unwrap();
    for _ in 0..100 {
        let jobs = service.request("epic.downloads", json!({})).await.unwrap();
        if jobs["jobs"][0]["state"] == "failed" {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("An install without installed metadata must not report success");
}

#[tokio::test]
async fn repair_error_logged_with_success_exit_is_a_sanitized_failure() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(dir.path().join("epic/legendary/soft-failure"), "").unwrap();
    service
        .request("epic.repair", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    for _ in 0..100 {
        let jobs = service.request("epic.downloads", json!({})).await.unwrap();
        if jobs["jobs"][0]["state"] == "failed" {
            assert!(!jobs.to_string().contains("super-secret"));
            assert!(!jobs.to_string().contains("account_id"));
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("A reported helper error must not be shown as successful repair");
}

#[tokio::test]
async fn umu_recipe_uses_selected_proton_without_a_shell_or_steam() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let proton = dir.path().join("GE-Proton/proton");
    fs::create_dir(proton.parent().unwrap()).unwrap();
    fs::write(
        proton.parent().unwrap().join("toolmanifest.vdf"),
        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
    )
    .unwrap();
    fs::write(&proton, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o700)).unwrap();
    let umu = dir.path().join("umu-run");
    fs::write(&umu, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&umu, fs::Permissions::from_mode(0o700)).unwrap();
    service
        .request("epic.config.save", json!({"config":{"umuExecutable":umu}}))
        .await
        .unwrap();
    let prefix = dir.path().join("umu-prefix");
    service.request("epic.settings.save",json!({"app_name":"fixture","settings":{"runner":"proton","runner_path":proton,"prefix":prefix,"extra_args":["one argument"]}})).await.unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(recipe.executable, umu);
    assert_eq!(
        recipe.args[0],
        dir.path().join("epic/game/fixture.exe").to_string_lossy()
    );
    assert_eq!(
        recipe.env["PROTONPATH"],
        proton.parent().unwrap().to_string_lossy()
    );
    assert_eq!(recipe.env["WINEPREFIX"], prefix.to_string_lossy());
    assert_eq!(recipe.env["GAMEID"], "umu-default");
    assert_eq!(recipe.env["STORE"], "egs");
    assert!(recipe.args.contains(&"one argument".into()));
    // The host records this prefix as the game's progress location.
    assert_eq!(recipe.prefix.as_deref(), Some(prefix.as_path()));
}

#[tokio::test]
async fn a_native_recipe_has_no_prefix() {
    let (_dir, service) = native_fixture().await;
    assert_eq!(service.launch_recipe("fixture").await.unwrap().prefix, None);
}

#[tokio::test]
async fn login_requires_sign_out_before_replacing_an_existing_account() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"first-account"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let calls = fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    let error = service
        .request("epic.login", json!({"code":"different-account"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.to_lowercase().contains("sign out"));
    assert_eq!(
        fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap(),
        calls
    );
    assert_eq!(
        service.request("epic.library", json!({})).await.unwrap()["games"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn concurrent_login_codes_cannot_be_accepted_as_the_same_account() {
    let (dir, service) = fixture();
    let (first, second) = tokio::join!(
        service.request("epic.login", json!({"code":"first-account"})),
        service.request("epic.login", json!({"code":"second-account"})),
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let error = first.err().or_else(|| second.err()).unwrap().to_string();
    assert!(error.to_lowercase().contains("sign out"));
    let calls = fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| serde_json::from_str::<Vec<String>>(line).unwrap()[0] == "auth")
            .count(),
        1
    );
}

#[tokio::test]
async fn manual_pause_retains_job_and_checkpoint_until_explicit_resume() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let job = service
        .request("epic.install", json!({"app_name":"uninstalled"}))
        .await
        .unwrap();
    let id = job["id"].as_str().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    service
        .request("epic.pause", json!({"job_id":id}))
        .await
        .unwrap();
    for _ in 0..100 {
        let jobs = service.request("epic.downloads", json!({})).await.unwrap();
        if jobs["jobs"][0]["state"] == "paused" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let jobs = service.request("epic.downloads", json!({})).await.unwrap();
    assert_eq!(jobs["jobs"][0]["state"], "paused");
    let resumed = service
        .request("epic.resume", json!({"job_id":id}))
        .await
        .unwrap();
    assert_eq!(resumed["id"], id);
    service.shutdown().await;
    assert!(
        dir.path()
            .join("epic/transfers/uninstalled/partial.download")
            .exists()
    );
}

#[tokio::test]
async fn automatic_updates_only_enqueue_after_shared_opt_in() {
    let (_dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    assert!(
        service.request("epic.downloads", json!({})).await.unwrap()["jobs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let scheduler = service.scheduler().unwrap();
    let mut settings = scheduler.settings();
    settings.automatic_updates = true;
    scheduler.save_settings(settings).unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let jobs = service.request("epic.downloads", json!({})).await.unwrap();
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(jobs["jobs"][0]["kind"], "update");
    let records = service.jobs.records("epic");
    assert_eq!(records[0].kind, mygs_downloads::JobKind::Update);
    assert_eq!(records[0].game_id.as_deref(), Some("epic:fixture"));
    // The host holds it while a game runs.
    assert_eq!(records[0].payload["automatic"], true);
    service.shutdown().await;
}

#[tokio::test]
async fn parallel_transfers_refresh_an_expiring_token_once_and_never_copy_it() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    service.vault.set_session(|session| {
        session["expires_at"] = "2001-01-01T00:00:00.000Z".into();
    });
    let calls = dir.path().join("epic/legendary/calls.jsonl");
    let before = fs::read_to_string(&calls).unwrap();
    for app in ["uninstalled", "fixture"] {
        let kind = if app == "fixture" {
            "repair"
        } else {
            "install"
        };
        service
            .request(&format!("epic.{kind}"), json!({"app_name":app}))
            .await
            .unwrap();
    }
    let sessions = dir
        .path()
        .join("epic/transfers/uninstalled/legendary/sessions.jsonl");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !fs::read_to_string(&sessions).is_ok_and(|s| s.contains("install")) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    service.shutdown().await;
    let refreshes = fs::read_to_string(&calls).unwrap()[before.len()..]
        .lines()
        .filter(|line| line.contains("\"status\""))
        .count()
        + fs::read_to_string(
            dir.path()
                .join("epic/transfers/fixture/legendary/calls.jsonl"),
        )
        .unwrap_or_default()
        .lines()
        .chain(
            fs::read_to_string(
                dir.path()
                    .join("epic/transfers/uninstalled/legendary/calls.jsonl"),
            )
            .unwrap()
            .lines(),
        )
        .filter(|line| line.contains("\"status\""))
        .count();
    assert_eq!(refreshes, 1);
    // Every transfer ran with the refreshed token in a private run directory.
    for line in fs::read_to_string(&sessions).unwrap().lines() {
        let run: Value = serde_json::from_str(line).unwrap();
        // The shared state copied into the transfer brings the sign-in run's lines too.
        if run["cmd"] != "install" {
            continue;
        }
        assert_eq!(run["refreshed"], true, "{line}");
        assert!(
            run["config"]
                .as_str()
                .unwrap()
                .contains("runtime/mygs-epic/run-")
        );
    }
    let session = service.vault.session().unwrap();
    assert_eq!(session["refresh_token"], "private-token-refreshed");
    assert_eq!(session["expires_at"], "2999-01-02T00:00:00.000Z");
    assert!(leaked(dir.path(), "private-token").is_empty());
}

#[tokio::test]
async fn an_older_token_left_by_a_run_never_replaces_a_newer_one() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    service.vault.set_session(|session| {
        session["expires_at"] = "2001-01-01T00:00:00.000Z".into();
    });
    // The refresh run rotates the token; a later run leaving the old one changes nothing.
    service.request("epic.sync", json!({})).await.unwrap();
    assert_eq!(
        service.vault.session().unwrap()["refresh_token"],
        "private-token-refreshed"
    );
    service.vault.set_session(|session| {
        session["expires_at"] = "3000-01-01T00:00:00.000Z".into();
        session["refresh_token"] = "newest".into();
    });
    service.request("epic.sync", json!({})).await.unwrap();
    assert_eq!(service.vault.session().unwrap()["refresh_token"], "newest");
    assert!(!dir.path().join("epic/legendary/user.json").exists());
}

#[tokio::test]
async fn leftover_token_file_moves_into_the_vault_at_start() {
    let (dir, service) = fixture();
    let leftover = dir.path().join("epic/legendary/user.json");
    fs::create_dir_all(leftover.parent().unwrap()).unwrap();
    fs::write(&leftover, json!({"displayName":"Old Player","refresh_token":"leftover-token","account_id":"private","expires_at":"2999-01-01T00:00:00.000Z"}).to_string()).unwrap();
    fs::set_permissions(&leftover, fs::Permissions::from_mode(0o600)).unwrap();
    service.vault.locked.store(true, Ordering::SeqCst);
    assert!(service.keep_leftover_tokens().await.is_err());
    assert!(leftover.exists());
    service.vault.locked.store(false, Ordering::SeqCst);
    service.keep_leftover_tokens().await.unwrap();
    assert!(!leftover.exists());
    let status = service.request("epic.status", json!({})).await.unwrap();
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["display_name"], "Old Player");
    assert_eq!(
        service.vault.session().unwrap()["refresh_token"],
        "leftover-token"
    );
}

#[tokio::test]
async fn locked_keyring_blocks_sign_in_without_writing_a_token_file() {
    let (dir, service) = fixture();
    service.vault.locked.store(true, Ordering::SeqCst);
    let error = service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error, KEYRING_MESSAGE);
    assert!(leaked(dir.path(), "private-token").is_empty());
    let status = service.request("epic.status", json!({})).await.unwrap();
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["state"], "keyring_locked");
    service.vault.locked.store(false, Ordering::SeqCst);
    service
        .request("epic.login", json!({"code":"fixture"}))
        .await
        .unwrap();
    service.vault.locked.store(true, Ordering::SeqCst);
    let error = service
        .request("epic.sync", json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error, KEYRING_MESSAGE);
    assert_eq!(
        service.request("epic.status", json!({})).await.unwrap()["state"],
        "keyring_locked"
    );
    service.vault.locked.store(false, Ordering::SeqCst);
    service.request("epic.sync", json!({})).await.unwrap();
    assert_eq!(
        service.request("epic.status", json!({})).await.unwrap()["state"],
        "signed_in"
    );
    let calls = fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    assert!(!calls.contains("private-token"));
}

#[tokio::test]
async fn platform_specific_versions_are_used_for_updates() {
    for (platform, version) in [("Linux", "linux-version"), ("Mac", "mac-version")] {
        let (dir, service) = fixture();
        service.request("epic.status", json!({})).await.unwrap();
        fs::write(
            dir.path().join("epic/legendary/installed-platform"),
            platform,
        )
        .unwrap();
        let library = service.request("epic.sync", json!({})).await.unwrap();
        let game = library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["app_name"] == "fixture")
            .unwrap();
        assert_eq!(game["available_version"], version);
        fs::write(dir.path().join("epic/legendary/fast-no-install"), "").unwrap();
        service
            .request("epic.update", json!({"app_name":"fixture"}))
            .await
            .unwrap();
        assert_eq!(finished_job(&service).await["state"], "completed");
    }
}

#[tokio::test]
async fn update_refreshes_available_version_before_comparing_installation() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(dir.path().join("epic/legendary/new-version"), "").unwrap();
    fs::write(dir.path().join("epic/legendary/fast-no-install"), "").unwrap();
    service
        .request("epic.update", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    assert_eq!(finished_job(&service).await["state"], "completed");
    let library = service.request("epic.library", json!({})).await.unwrap();
    let game = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["app_name"] == "fixture")
        .unwrap();
    assert_eq!(game["version"], "new-version");
    assert_eq!(game["available_version"], "new-version");
}

async fn finished_job(service: &Host) -> Value {
    for _ in 0..100 {
        let jobs = service.request("epic.downloads", json!({})).await.unwrap();
        let job = &jobs["jobs"][0];
        if job["state"] == "completed" || job["state"] == "failed" {
            return job.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("fixture job did not finish within its test time limit");
}

#[tokio::test]
async fn bundled_helper_takes_precedence_over_legacy_override() {
    let (dir, original) = fixture();
    let root = original.root().to_path_buf();
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("config.json"),
        json!({"legendaryExecutable":"/missing/old-custom-helper"}).to_string(),
    )
    .unwrap();
    let bundled = EpicService::with_bundled_helper(root.clone(), dir.path().join("legendary"));
    assert!(
        bundled.request("config.get", json!({})).await.unwrap()["legendaryExecutable"].is_null()
    );
    let config = bundled
        .request(
            "config.save",
            json!({"config":{"legendaryExecutable":"/missing/old-custom-helper"}}),
        )
        .await
        .unwrap();
    assert!(config["legendaryExecutable"].is_null());
    assert_eq!(
        bundled.request("status", json!({})).await.unwrap()["available"],
        true
    );
    assert_eq!(
        bundled.request("sync", json!({})).await.unwrap()["games"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let missing = EpicService::with_bundled_helper(root, dir.path().join("missing-package-helper"));
    let status = missing.request("status", json!({})).await.unwrap();
    assert_eq!(status["available"], false);
    assert!(status["error"].as_str().unwrap().contains("Reinstall MyGS"));
}

#[tokio::test]
async fn shared_default_and_game_override_apply_without_losing_legacy_settings() {
    use mygs_runners::{CompatibilityConfig, GameSettings, RunnerKind};
    use sha2::{Digest, Sha256};
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let wine = dir.path().join("wine");
    fs::write(&wine, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        version: wine.to_string_lossy().into_owned(),
        custom_runner_paths: vec![wine.clone()],
        ..Default::default()
    };
    config.save(dir.path()).unwrap();
    let inherited = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(inherited.executable, wine);
    service
        .request(
            "epic.settings.save",
            json!({"app_name":"fixture","settings":{"offline":true,"language":"en"}}),
        )
        .await
        .unwrap();
    assert_eq!(
        service.launch_recipe("fixture").await.unwrap().executable,
        wine
    );
    service.request("epic.settings.save", json!({"app_name":"fixture","settings":{"runner":"native","extra_args":["legacy argument"]}})).await.unwrap();
    assert_ne!(
        service.launch_recipe("fixture").await.unwrap().executable,
        wine
    );
    let id: String = Sha256::digest(b"epicgames:fixture")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    mygs_runners::save_game_settings(
        dir.path(),
        &id,
        &GameSettings {
            runtime: Some(config),
            extra_args: vec!["generic argument".into()],
            env: vec!["DXVK_HUD=fps".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let overridden = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(overridden.executable, wine);
    assert_eq!(
        overridden.env.get("DXVK_HUD").map(String::as_str),
        Some("fps")
    );
    assert!(overridden.args.contains(&"legacy argument".into()));
    assert!(overridden.args.contains(&"generic argument".into()));
    fs::remove_file(dir.path().join("compatibility-games.json")).unwrap();
    assert_eq!(
        service.launch_recipe("fixture").await.unwrap().executable,
        wine
    );
    // An explicit game override remains usable while the shared config is broken.
    mygs_runners::save_game_settings(
        dir.path(),
        &id,
        &GameSettings {
            runtime: Some(CompatibilityConfig {
                default_runner: RunnerKind::Wine,
                family: "wine".into(),
                version: wine.to_string_lossy().into_owned(),
                custom_runner_paths: vec![wine.clone()],
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    fs::write(dir.path().join("compatibility.json"), b"invalid").unwrap();
    assert_eq!(
        service.launch_recipe("fixture").await.unwrap().executable,
        wine
    );
    fs::write(
        dir.path().join("epic/legendary/installed-platform"),
        "Linux",
    )
    .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    assert_ne!(
        service.launch_recipe("fixture").await.unwrap().executable,
        wine
    );
}

#[tokio::test]
async fn explicit_shared_environment_is_prepared_at_launch_and_keeps_prefix_and_authentication() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let wine = dir.path().join("wine");
    fs::write(&wine, "fixture").unwrap();
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Wine,
        family: "wine".into(),
        version: wine.to_string_lossy().into_owned(),
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let environments =
        mygs_runners::EnvironmentStore::new(dir.path().into(), dir.path().join("data"));
    let environment = environments
        .create("epic-selected", mygs_runners::WindowsArch::Win64)
        .unwrap();
    fs::write(environment.prefix.join("save.dat"), "new progress").unwrap();
    use sha2::{Digest, Sha256};
    let id: String = Sha256::digest(b"epicgames:fixture")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    mygs_runners::save_game_settings(
        dir.path(),
        &id,
        &mygs_runners::GameSettings {
            environment_id: Some(environment.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    // Unbound and populated: the launch prepares it for the selected tool first.
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(
        recipe.env["WINEPREFIX"],
        environment.prefix.to_string_lossy()
    );
    assert_eq!(recipe.env["GAME_VAR"], "ok");
    assert!(
        recipe
            .args
            .iter()
            .any(|a| a == "-AUTH_PASSWORD=epic-private")
    );
    assert_eq!(
        fs::read_to_string(environment.prefix.join("save.dat")).unwrap(),
        "new progress"
    );
    assert!(!dir.path().join("epic/prefixes/fixture").exists());
    assert_eq!(
        environments
            .record(&environment.id)
            .unwrap()
            .runner_binding
            .unwrap()
            .path,
        wine
    );
}

#[tokio::test]
async fn explicit_runtime_retry_is_one_recipe_and_preserves_epic_arguments() {
    use mygs_runners::{CompatibilityConfig, GameSettings, RunnerKind, installed_runner_id};
    use sha2::{Digest, Sha256};
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let first = dir.path().join("wine-old/bin/wine");
    let second = dir.path().join("wine-new/bin/wine");
    for runner in [&first, &second] {
        fs::create_dir_all(runner.parent().unwrap()).unwrap();
        fs::write(runner, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(runner, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        version: first.to_str().unwrap().into(),
        custom_runner_paths: vec![first.clone(), second.clone()],
        ..Default::default()
    };
    config.save(dir.path()).unwrap();
    let id = format!("{:x}", Sha256::digest(b"epicgames:fixture"));
    mygs_runners::save_game_settings(
        dir.path(),
        &id,
        &GameSettings {
            runtime: Some(config.clone()),
            extra_args: vec!["saved argument".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let before = fs::read(dir.path().join("compatibility-games.json")).unwrap();
    let candidate = config
        .catalogue()
        .unwrap()
        .into_iter()
        .find(|runner| runner.path == second)
        .unwrap();
    let retry = service
        .launch_recipe_attempt("fixture", Some(&installed_runner_id(&candidate)))
        .await
        .unwrap();
    assert_eq!(retry.executable, second);
    assert!(retry.args.contains(&"-AUTH_PASSWORD=epic-private".into()));
    assert!(retry.args.contains(&"saved argument".into()));
    assert_eq!(retry.env["GAME_VAR"], "ok");
    assert_eq!(
        fs::read(dir.path().join("compatibility-games.json")).unwrap(),
        before
    );
    assert_eq!(
        service.launch_recipe("fixture").await.unwrap().executable,
        first
    );
    assert!(
        service
            .launch_recipe_attempt("fixture", Some(second.to_str().unwrap()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn content_leases_protect_the_playing_title_even_when_bulk_pause_is_disabled() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let root = dir.path().join("epic");
    let game = mygs_store_epic::read_installation(&root, "fixture").unwrap();
    let blocked = service
        .request("epic.update", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    let blocked_id = blocked["id"].as_str().unwrap().to_owned();
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let jobs = service.request("epic.downloads", json!({})).await.unwrap();
            let job = jobs["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|job| job["id"] == blocked_id)
                .unwrap();
            if job["state"] == "failed" {
                break job.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    let other = service
        .request("epic.install", json!({"app_name":"uninstalled"}))
        .await
        .unwrap();
    let other_started = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !root.join("transfers/uninstalled/partial.download").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    let reader_blocked = mygs_store_epic::read_installation(&root, "uninstalled").is_err();
    service
        .request("epic.cancel", json!({"job_id":other["id"]}))
        .await
        .unwrap();
    let released = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Ok(lease) = mygs_store_epic::read_installation(&root, "uninstalled") {
                drop(lease);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    service.shutdown().await;
    assert!(
        result.unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("in use")
    );
    assert!(
        !root.join("transfers/fixture/partial.download").exists(),
        "blocked title's helper must never mutate content"
    );
    assert!(
        other_started.is_ok(),
        "another title can still download while gaming"
    );
    assert!(
        reader_blocked,
        "game cannot enter while its transfer is active"
    );
    assert!(
        released.is_ok(),
        "cancellation releases only after the helper has stopped"
    );
    assert!(
        mygs_library::content_lease::ContentLease::write(
            &root.join("transfers/fixture/operation.lock")
        )
        .is_err()
    );
    drop(game);
    // A child another test forks keeps a copy of a just-released lock until its exec.
    let released = (0..80).any(|_| {
        let lock = root.join("transfers/fixture/operation.lock");
        let taken = mygs_library::content_lease::ContentLease::write(&lock).is_ok();
        if !taken {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        taken
    });
    assert!(released);
}

#[tokio::test]
async fn uninstall_preserves_progress_and_retries_original_authority_after_registry_failure() {
    uninstall_with_registration_retry(false).await;
}

#[tokio::test]
async fn uninstall_completes_after_another_accounts_game_leaves_the_library() {
    uninstall_with_registration_retry(true).await;
}

async fn uninstall_with_registration_retry(other_account: bool) {
    use sha1::{Digest, Sha1};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("epic");
    let canonical = root.join("legendary");
    let game = root.join("game");
    fs::create_dir_all(&canonical).unwrap();
    fs::create_dir(&game).unwrap();
    fs::write(game.join("game.bin"), b"original").unwrap();
    fs::write(game.join("config.dat"), b"new progress").unwrap();
    fs::write(game.join("unknown.save"), b"latest progress").unwrap();
    let info = json!({"fixture":{"app_name":"fixture","title":"Fixture","install_path":game,"executable":"game.bin","version":"1","platform":"Linux","can_run_offline":true,"install_size":8,"install_tags":[]}});
    fs::write(canonical.join("installed.json"), info.to_string()).unwrap();
    let manifest = |entries: &[(&str, &str)]| {
        serde_json::to_vec(&entries.iter().map(|(name,bytes)|json!({"filename":name,"sha_hash":format!("{:x}",Sha1::digest(bytes.as_bytes())),"file_size":bytes.len(),"install_tags":[],"flags":0})).collect::<Vec<_>>()).unwrap()
    };
    fs::write(
        canonical.join("manifest.json"),
        manifest(&[("game.bin", "original"), ("config.dat", "default")]),
    )
    .unwrap();
    let helper = dir.path().join("legendary");
    fs::write(&helper,r##"#!/usr/bin/python3
import sys,os,json
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
host=root.parents[2] if root.parent.parent.name=='transfers' else root.parent
a=sys.argv[1:]
with open(host/'calls','a') as f:f.write(json.dumps(a)+'\n')
if a[0]=='list-games':print(json.dumps([] if (host/'other-account').exists() else [{'app_name':'fixture','app_title':'Fixture','asset_infos':{'Linux':{'build_version':'1'}}}]))
elif a[0]=='list-installed':print(json.dumps(list(json.loads((root/'installed.json').read_text()).values())))
elif a[0]=='list-files':print((root/'manifest.json').read_text())
elif a[0]=='uninstall':
 assert '--keep-files' in a and '--skip-uninstaller' in a
 if (host/'fail-registry').exists():sys.exit(1)
 installed=json.loads((root/'installed.json').read_text());installed.pop(a[1],None);(root/'installed.json').write_text(json.dumps(installed))
else:sys.exit(2)
"##).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    if other_account {
        fs::write(root.join("other-account"), b"").unwrap();
    }
    let service = Host::new(EpicService::new(root.clone(), helper));
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(root.join("fail-registry"), b"fail once").unwrap();
    let first = service
        .request("epic.uninstall", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    async fn wait(service: &Host, id: &Value) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let jobs = service.request("epic.downloads", json!({})).await.unwrap();
                let job = jobs["jobs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|job| job["id"] == *id)
                    .unwrap();
                if matches!(
                    job["state"].as_str(),
                    Some("completed" | "failed" | "cancelled")
                ) {
                    break job.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
    let failed = wait(&service, &first["id"]).await;
    assert_eq!(failed["state"], "failed");
    assert!(!game.join("game.bin").exists());
    assert_eq!(fs::read(game.join("config.dat")).unwrap(), b"new progress");
    assert!(
        mygs_store_epic::uninstall::UninstallPlan::load(&root.join("transfers/fixture"), "fixture")
            .unwrap()
            .is_some()
    );
    // Retry may not trust a changed provider manifest to claim these newer save bytes.
    fs::write(
        canonical.join("manifest.json"),
        manifest(&[("config.dat", "new progress")]),
    )
    .unwrap();
    fs::remove_file(root.join("fail-registry")).unwrap();
    let retry = service
        .request("epic.resume", json!({"job_id":first["id"]}))
        .await
        .unwrap();
    assert_eq!(wait(&service, &retry["id"]).await["state"], "completed");
    assert_eq!(fs::read(game.join("config.dat")).unwrap(), b"new progress");
    assert_eq!(
        fs::read(game.join("unknown.save")).unwrap(),
        b"latest progress"
    );
    assert!(
        mygs_store_epic::uninstall::UninstallPlan::load(&root.join("transfers/fixture"), "fixture")
            .unwrap()
            .is_none()
    );
    let installed: Value =
        serde_json::from_slice(&fs::read(canonical.join("installed.json")).unwrap()).unwrap();
    assert!(installed.get("fixture").is_none());
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("list-files"))
            .count(),
        1
    );
    service.shutdown().await;
}

#[tokio::test]
async fn storage_round_trip_preserves_unified_pinned_runtime_and_has_no_private_runtime_dependency()
{
    let (dir, service) = fixture();
    let pinned = dir.path().join("CustomProton/proton");
    fs::create_dir_all(pinned.parent().unwrap()).unwrap();
    fs::write(&pinned, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&pinned, fs::Permissions::from_mode(0o700)).unwrap();
    let original = mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "proton".into(),
        version: pinned.to_string_lossy().into_owned(),
        custom_runner_paths: vec![pinned.clone()],
        ..Default::default()
    };
    original.save(dir.path()).unwrap();
    fs::write(
        dir.path().join("epic/config.json"),
        json!({"defaultRunner":"wine","customRunnerPaths":["/old/private/wine"]}).to_string(),
    )
    .unwrap();
    let mut loaded = service.request("epic.config.get", json!({})).await.unwrap();
    loaded["downloadDirectory"] = json!(dir.path().join("games"));
    service
        .request("epic.config.save", json!({"config":loaded}))
        .await
        .unwrap();
    let saved = mygs_runners::CompatibilityConfig::load(dir.path()).unwrap();
    assert_eq!(saved.family, "proton");
    assert_eq!(saved.version, original.version);
    assert_eq!(saved.custom_runner_paths, original.custom_runner_paths);
    let refs: serde_json::Value = serde_json::from_slice(
        &fs::read(dir.path().join("tool-references/epicgames.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(refs["paths"], json!([]));
}

// These complete recipes and helper arguments were checked against 2d84f37df.
// All credentials below belong only to the local fake helper.
#[tokio::test]
async fn launch_recipe_matrix_matches_review_baseline() {
    for kind in ["native", "wine", "proton"] {
        for offline in [false, true] {
            for language in [None, Some("fr")] {
                let (dir, service) = fixture();
                let root = dir.path();
                service.request("epic.sync", json!({})).await.unwrap();
                let runner = match kind {
                    "wine" => root.join("test-wine/bin/wine"),
                    "proton" => root.join("CustomProton/proton"),
                    _ => root.join("unused"),
                };
                let umu = root.join("umu-run");
                fs::create_dir_all(runner.parent().unwrap()).unwrap();
                if kind == "proton" {
                    fs::write(
                        runner.parent().unwrap().join("toolmanifest.vdf"),
                        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
                    )
                    .unwrap();
                }
                for path in [&runner, &umu] {
                    fs::write(path, "#!/bin/sh\necho wine-9.0\n").unwrap();
                    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
                }
                service
                    .request("epic.config.save", json!({"config":{"umuExecutable":umu}}))
                    .await
                    .unwrap();
                service
                    .request(
                        "epic.settings.save",
                        json!({"app_name":"fixture","settings":{
                            "runner":kind,"runner_path":(kind != "native").then_some(&runner),
                            "language":language,"extra_args":["two words"],
                            "prefix":root.join("prefix"),"esync":false,"fsync":false
                        }}),
                    )
                    .await
                    .unwrap();
                let host = EpicService::new(root.join("epic"), root.join("legendary"));
                let recipe = host
                    .launch_recipe_for(
                        "fixture",
                        None,
                        offline.then_some(mygs_store_epic::PLAY_OFFLINE),
                    )
                    .await
                    .unwrap();
                assert_eq!(recipe.offline, offline);
                let actual = json!({"executable":recipe.executable,"cwd":recipe.cwd,
                    "install_path":recipe.install_path,"args":recipe.args,"env":recipe.env});
                let actual: Value = serde_json::from_str(
                    &actual.to_string().replace(root.to_str().unwrap(), "$ROOT"),
                )
                .unwrap();
                let game = "$ROOT/epic/game/fixture.exe";
                let mut env = json!({"GAME_VAR":"ok"});
                let args = if kind == "native" {
                    json!(["--game", "-AUTH_PASSWORD=epic-private", "two words"])
                } else {
                    let path = if kind == "wine" {
                        "$ROOT/test-wine/bin/wine"
                    } else {
                        "$ROOT/CustomProton/proton"
                    };
                    env["MYGS_RUNNER_BINDING"] = json!(json!({"id":path,"kind":kind,"family":kind,"path":path,"version":if kind == "wine" { "9.0" } else { "CustomProton" }}).to_string());
                    // Compare the binding structurally because its JSON field order is not part of the contract.
                    // Esync and Fsync are always on, even though the settings say off.
                    env["WINEESYNC"] = json!("1");
                    env["WINEFSYNC"] = json!("1");
                    env["WINEPREFIX"] = json!("$ROOT/prefix");
                    if kind == "wine" {
                        env["WINEARCH"] = json!("win64");
                    } else {
                        env["PROTON_NO_ESYNC"] = json!("");
                        env["PROTON_NO_FSYNC"] = json!("");
                        if std::path::Path::new("/proc/driver/nvidia/version").exists() {
                            env["PROTON_ENABLE_NVAPI"] = json!("1");
                        }
                        env["PROTONPATH"] = json!("$ROOT/CustomProton");
                        env["GAMEID"] = json!("umu-default");
                        env["STORE"] = json!("egs");
                        for (key, value) in [
                            ("UMU_HTTP_RETRIES", "0"),
                            ("UMU_HTTP_TIMEOUT", "5"),
                            ("UMU_NO_PROTON", "0"),
                            ("UMU_NO_RUNTIME", "0"),
                            ("UMU_RUNTIME_UPDATE", "0"),
                        ] {
                            env[key] = json!(value);
                        }
                    }
                    json!([game, "--game", "-AUTH_PASSWORD=epic-private", "two words"])
                };
                let mut actual = actual;
                if kind != "native" {
                    actual["env"]["MYGS_RUNNER_BINDING"] = serde_json::from_str(
                        actual["env"]["MYGS_RUNNER_BINDING"].as_str().unwrap(),
                    )
                    .unwrap();
                    env["MYGS_RUNNER_BINDING"] =
                        serde_json::from_str(env["MYGS_RUNNER_BINDING"].as_str().unwrap()).unwrap();
                }
                assert_eq!(
                    actual,
                    json!({"executable":match kind {"native"=>game,"wine"=>"$ROOT/test-wine/bin/wine",_=>"$ROOT/umu-run"},"cwd":"$ROOT/epic/game","install_path":"$ROOT/epic/game","args":args,"env":env}),
                    "{kind} offline={offline} language={language:?}"
                );
                let calls = fs::read_to_string(root.join("epic/legendary/calls.jsonl")).unwrap();
                let call: Value = serde_json::from_str(calls.lines().last().unwrap()).unwrap();
                let mut expected = vec!["launch", "fixture", "--json", "--no-wine"];
                if let Some(language) = language {
                    expected.extend(["--language", language]);
                }
                if offline {
                    expected.push("--offline");
                }
                assert_eq!(call, json!(expected));
                service.shutdown().await;
            }
        }
    }
}

#[tokio::test]
async fn fresh_host_launch_leaves_jobs_and_tool_references_unchanged() {
    let (dir, desktop) = fixture();
    desktop.request("epic.sync", json!({})).await.unwrap();
    desktop
        .request(
            "epic.settings.save",
            json!({"app_name":"fixture","settings":{"runner":"native"}}),
        )
        .await
        .unwrap();
    desktop.shutdown().await;
    let root = dir.path().join("epic");
    let jobs = json!(["queued", "running", "paused"].map(|state| json!({
        "job":{"id":format!("host-must-not-start-{state}"),"app_name":state,"kind":"install","state":state,"progress":12.5,"message":null},
        "spec":{"app_name":state,"kind":"install","install_dir":null,"platform":null}
    })));
    fs::write(root.join("jobs.json"), jobs.to_string()).unwrap();
    let paths = [
        root.join("jobs.json"),
        dir.path().join("tool-references/epicgames.json"),
    ];
    let before: Vec<_> = paths
        .iter()
        .map(fs::read)
        .collect::<Result<_, _>>()
        .unwrap();
    let host = EpicService::new(root.clone(), dir.path().join("legendary"));
    host.launch_recipe("fixture").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    for (path, bytes) in paths.iter().zip(&before) {
        assert_eq!(
            &fs::read(path).unwrap(),
            bytes,
            "{} changed",
            path.display()
        );
    }
    assert!(desktop.jobs.records("epic").is_empty());
    let calls = fs::read_to_string(root.join("legendary/calls.jsonl")).unwrap();
    assert!(!calls.contains("\"install\""));
}

#[tokio::test]
async fn failed_download_is_a_typed_error_with_one_redacted_cause() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(dir.path().join("epic/legendary/soft-failure"), "").unwrap();
    service.hold.store(true, Ordering::SeqCst);
    service
        .request("epic.repair", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    let mut record = service.jobs.records("epic").remove(0);
    record.phase = JobPhase::Running;
    let (progress, _) = watch::channel(Default::default());
    let (_stop, stop) = watch::channel(false);
    let error = service.transfer(&record, progress, stop).await.unwrap_err();
    assert_eq!(error.category, mygs_downloads::ErrorCategory::Internal);
    assert!(error.cause.contains("ERROR:"), "{}", error.cause);
    assert!(!error.cause.contains("super-secret"), "{}", error.cause);
    assert!(!error.message.contains("super-secret"));
    service.shutdown().await;
}

/// UMU and a Proton directory as the umu recipe test builds them; returns the UMU script.
async fn umu_proton_game(dir: &TempDir, service: &Host, umu_body: &str) -> PathBuf {
    service.request("epic.sync", json!({})).await.unwrap();
    let proton = dir.path().join("GE-Proton/proton");
    fs::create_dir(proton.parent().unwrap()).unwrap();
    fs::write(
        proton.parent().unwrap().join("toolmanifest.vdf"),
        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
    )
    .unwrap();
    fs::write(&proton, "#!/bin/sh\nexit 0\n").unwrap();
    let umu = dir.path().join("umu-run");
    fs::write(&umu, format!("#!/bin/sh\n{umu_body}\n")).unwrap();
    for path in [&proton, &umu] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    service
        .request("epic.config.save", json!({"config":{"umuExecutable":umu}}))
        .await
        .unwrap();
    let settings = json!({"runner":"proton","runner_path":proton,"prefix":dir.path().join("prefix"),"steam_client_path":dir.path().join("steam")});
    service
        .request(
            "epic.settings.save",
            json!({"app_name":"fixture","settings":settings}),
        )
        .await
        .unwrap();
    umu
}

fn list_prerequisite(dir: &TempDir) {
    fs::create_dir_all(dir.path().join("epic/game/redist")).unwrap();
    fs::write(dir.path().join("epic/game/redist/vc.exe"), "installer").unwrap();
    fs::write(
        dir.path().join("epic/legendary/installed.json"),
        json!({"fixture":{"install_path":dir.path().join("epic/game"),"prereq_info":{
            "ids":["vcredist"],"name":"Visual C++","path":"redist/vc.exe","args":"/quiet"}}})
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn listed_prerequisites_install_once_per_prefix_through_the_games_own_runner() {
    let (dir, service) = fixture();
    let log = dir.path().join("installer-runs");
    umu_proton_game(
        &dir,
        &service,
        &format!("echo \"$GAMEID $@\" >> {}", log.display()),
    )
    .await;
    // A game that lists nothing plans nothing.
    assert!(
        service
            .launch_recipe("fixture")
            .await
            .unwrap()
            .requirements
            .is_empty()
    );
    list_prerequisite(&dir);
    let recipe = service.launch_recipe("fixture").await.unwrap();
    let [requirement] = recipe.requirements.as_slice() else {
        panic!("one requirement expected");
    };
    assert_eq!(requirement.name, "Visual C++");
    assert_eq!(requirement.executable, dir.path().join("umu-run"));
    assert_eq!(
        requirement.args,
        [
            dir.path().join("epic/game/redist/vc.exe").to_str().unwrap(),
            "/quiet"
        ]
    );
    assert_eq!(requirement.env["WINEPREFIX"], recipe.env["WINEPREFIX"]);
    assert!(!log.exists(), "planning a launch installs nothing");
    mygs_store_epic::install_requirements(&recipe.requirements)
        .await
        .unwrap();
    assert!(
        service
            .launch_recipe("fixture")
            .await
            .unwrap()
            .requirements
            .is_empty()
    );
    mygs_store_epic::install_requirements(&recipe.requirements)
        .await
        .unwrap();
    let runs = fs::read_to_string(&log).unwrap();
    assert_eq!(runs.lines().count(), 1, "{runs}");
    assert!(runs.starts_with("umu-default "), "{runs}");
    // A different prefix installs it again.
    service.request("epic.settings.save",json!({"app_name":"fixture","settings":{"runner":"proton","runner_path":dir.path().join("GE-Proton/proton"),"prefix":dir.path().join("second")}})).await.unwrap();
    assert_eq!(
        service
            .launch_recipe("fixture")
            .await
            .unwrap()
            .requirements
            .len(),
        1
    );
}

#[tokio::test]
async fn a_failed_prerequisite_names_itself_and_is_tried_again_next_launch() {
    let (dir, service) = fixture();
    umu_proton_game(&dir, &service, "exit 7").await;
    list_prerequisite(&dir);
    let recipe = service.launch_recipe("fixture").await.unwrap();
    let error = mygs_store_epic::install_requirements(&recipe.requirements)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Visual C++"), "{error:#}");
    assert_eq!(
        service
            .launch_recipe("fixture")
            .await
            .unwrap()
            .requirements
            .len(),
        1
    );
}

#[tokio::test]
async fn a_requirement_whose_installer_is_outside_the_game_never_runs_or_blocks_play() {
    let (dir, service) = fixture();
    umu_proton_game(&dir, &service, "exit 0").await;
    list_prerequisite(&dir);
    fs::write(
        dir.path().join("epic/legendary/installed.json"),
        json!({"fixture":{"prereq_info":{"ids":["x"],"name":"Escape","path":"../../evil.exe"}}})
            .to_string(),
    )
    .unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert!(recipe.requirements.is_empty());
}

#[tokio::test]
async fn umu_game_id_comes_from_the_table_and_defaults_to_umu_default() {
    let (dir, service) = fixture();
    umu_proton_game(&dir, &service, "exit 0").await;
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(recipe.env["GAMEID"], "umu-default");
    fs::write(
        dir.path().join("epic/umu-ids.json"),
        r#"{"fixture":"umu-4242"}"#,
    )
    .unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(recipe.env["GAMEID"], "umu-4242");
    assert_eq!(recipe.env["STORE"], "egs");
}

#[tokio::test]
async fn native_linux_is_only_accepted_for_games_with_a_linux_build() {
    let (_dir, service) = fixture();
    let library = service.request("epic.sync", json!({})).await.unwrap();
    let platforms = |app: &str| -> Vec<String> {
        let game = library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["app_name"] == app)
            .unwrap();
        serde_json::from_value(game["platforms"].clone()).unwrap()
    };
    assert_eq!(platforms("fixture"), ["Linux", "Mac", "Windows"]);
    assert!(platforms("uninstalled").is_empty());
    let error = service
        .request(
            "epic.install",
            json!({"app_name":"uninstalled","platform":"Linux"}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no Linux build"), "{error:#}");
    assert!(
        service
            .request(
                "epic.install",
                json!({"app_name":"uninstalled","platform":"Windows"}),
            )
            .await
            .is_ok()
    );
    service.shutdown().await;
}

#[tokio::test]
async fn anti_cheat_games_use_steams_runtime_or_say_they_need_it() {
    let (dir, service) = fixture();
    umu_proton_game(&dir, &service, "exit 0").await;
    let steam = dir.path().join("steam");
    fs::create_dir_all(steam.join("steamapps")).unwrap();
    fs::create_dir_all(dir.path().join("epic/game/EasyAntiCheat")).unwrap();
    let error = service.launch_recipe("fixture").await.err().unwrap();
    assert_eq!(
        error.downcast_ref::<mygs_store_epic::EpicLaunchError>(),
        Some(&mygs_store_epic::EpicLaunchError::RuntimeRequired),
        "{error:#}"
    );
    assert!(
        format!("{error:#}").contains("Proton EasyAntiCheat Runtime"),
        "{error:#}"
    );
    fs::create_dir_all(steam.join("steamapps/common/Proton EasyAntiCheat Runtime")).unwrap();
    fs::write(
        steam.join("steamapps/appmanifest_1826330.acf"),
        "\"AppState\"\n{\n\t\"StateFlags\"\t\t\"4\"\n\t\"installdir\"\t\t\"Proton EasyAntiCheat Runtime\"\n}\n",
    )
    .unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert_eq!(
        recipe.env["PROTON_EAC_RUNTIME"],
        steam
            .join("steamapps/common/Proton EasyAntiCheat Runtime")
            .to_string_lossy()
    );
    assert!(!recipe.env.contains_key("PROTON_BATTLEYE_RUNTIME"));
    fs::write(dir.path().join("epic/game/BEService.exe"), "").unwrap();
    let error = service.launch_recipe("fixture").await.err().unwrap();
    assert!(
        format!("{error:#}").contains("Proton BattlEye Runtime"),
        "{error:#}"
    );
}

fn launches(dir: &TempDir) -> Vec<Vec<String>> {
    fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .filter(|call| call[0] == "launch")
        .collect()
}

fn launch_error(error: &anyhow::Error) -> mygs_store_epic::EpicLaunchError {
    *error
        .downcast_ref::<mygs_store_epic::EpicLaunchError>()
        .unwrap_or_else(|| panic!("{error:#}"))
}

async fn native_fixture() -> (TempDir, Host) {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(
        dir.path().join("epic/legendary/installed-platform"),
        "Linux",
    )
    .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    (dir, service)
}

#[tokio::test]
async fn a_pending_update_offers_update_or_offline_at_play() {
    use mygs_store_epic::EpicLaunchError;
    let (dir, service) = native_fixture().await;
    let legendary = dir.path().join("epic/legendary");
    fs::write(legendary.join("out-of-date"), "").unwrap();
    let error = service.launch_recipe("fixture").await.err().unwrap();
    assert_eq!(launch_error(&error), EpicLaunchError::UpdateOrOffline);
    assert_eq!(
        EpicLaunchError::UpdateOrOffline.choice().unwrap()["actions"],
        json!(["epic-update-and-play", "epic-play-offline", "cancel"])
    );
    let offline = service
        .launch_recipe_for("fixture", None, Some("epic-play-offline"))
        .await
        .unwrap();
    assert!(offline.offline);
    assert!(launches(&dir).last().unwrap().contains(&"--offline".into()));

    fs::write(legendary.join("online-only"), "").unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let error = service.launch_recipe("fixture").await.err().unwrap();
    assert_eq!(launch_error(&error), EpicLaunchError::UpdateRequired);
    let error = service
        .launch_recipe_for("fixture", None, Some("epic-play-offline"))
        .await
        .err()
        .unwrap();
    assert_eq!(launch_error(&error), EpicLaunchError::ConnectionRequired);
}

#[tokio::test]
async fn no_connection_plays_offline_by_itself_or_says_it_needs_one() {
    use mygs_store_epic::EpicLaunchError;
    let (dir, service) = native_fixture().await;
    let legendary = dir.path().join("epic/legendary");
    let online = service.launch_recipe("fixture").await.unwrap();
    assert!(!online.offline);
    assert!(!launches(&dir).last().unwrap().contains(&"--offline".into()));

    fs::write(legendary.join("no-network"), "").unwrap();
    let before = launches(&dir).len();
    let offline = service.launch_recipe("fixture").await.unwrap();
    assert!(offline.offline);
    let tried = &launches(&dir)[before..];
    assert_eq!(tried.len(), 2, "{tried:?}");
    assert!(!tried[0].contains(&"--offline".into()));
    assert!(tried[1].contains(&"--offline".into()));

    fs::write(legendary.join("online-only"), "").unwrap();
    fs::remove_file(legendary.join("no-network")).unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    fs::write(legendary.join("no-network"), "").unwrap();
    let error = service.launch_recipe("fixture").await.err().unwrap();
    assert_eq!(launch_error(&error), EpicLaunchError::ConnectionRequired);
    assert_eq!(error.to_string(), "This game needs a connection");
}

#[tokio::test]
async fn an_offline_launch_names_the_player_without_a_token() {
    let (dir, service) = native_fixture().await;
    service
        .request("epic.login", json!({"code":"the-secret-code"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let legendary = dir.path().join("epic/legendary");
    fs::write(legendary.join("require-identity"), "").unwrap();
    fs::write(legendary.join("no-network"), "").unwrap();
    let offline = service.launch_recipe("fixture").await.unwrap();
    assert!(offline.offline);
    assert!(leaked(dir.path(), "private-token").is_empty());
}

#[tokio::test]
async fn the_removed_offline_setting_is_ignored_and_dropped_on_save() {
    let (dir, service) = native_fixture().await;
    let settings = dir.path().join("epic/settings.json");
    fs::write(
        &settings,
        json!({"fixture":{"offline":true,"extra_args":["kept"]}}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let recipe = service.launch_recipe("fixture").await.unwrap();
    assert!(!recipe.offline);
    assert!(!launches(&dir).last().unwrap().contains(&"--offline".into()));
    let read = service
        .request("epic.settings.get", json!({"app_name":"fixture"}))
        .await
        .unwrap();
    assert!(read.get("offline").is_none());
    assert_eq!(read["extra_args"], json!(["kept"]));
    service
        .request(
            "epic.settings.save",
            json!({"app_name":"fixture","settings":read}),
        )
        .await
        .unwrap();
    let stored: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    assert!(stored["fixture"].get("offline").is_none(), "{stored}");
}

#[tokio::test]
async fn sync_records_the_size_of_a_pending_update() {
    let (dir, service) = fixture();
    let library = service.request("epic.sync", json!({})).await.unwrap();
    let game = |library: &Value| {
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["app_name"] == "fixture")
            .unwrap()
            .clone()
    };
    assert_eq!(game(&library)["update_size"], 4096);
    let uninstalled = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["app_name"] == "uninstalled")
        .unwrap()
        .clone();
    assert!(uninstalled["update_size"].is_null());
    fs::write(dir.path().join("epic/legendary/new-version"), "").unwrap();
    let current = service.request("epic.sync", json!({})).await.unwrap();
    assert!(game(&current)["update_size"].is_null());
}

/// Legendary metadata declaring cloud saves, as Rise of the Tomb Raider does.
fn cloud_metadata(dir: &TempDir) {
    let metadata = dir.path().join("epic/legendary/metadata");
    fs::create_dir_all(&metadata).unwrap();
    fs::write(
        metadata.join("fixture.json"),
        json!({"app_name":"fixture","metadata":{"customAttributes":{
            "CloudSaveFolder":{"type":"STRING","value":"{UserDir}/Fixture/{EpicID}/"}}}})
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn the_cloud_save_folder_resolves_inside_the_given_user_directory() {
    let (dir, service) = fixture();
    service
        .request("epic.login", json!({"code":"code"}))
        .await
        .unwrap();
    service.request("epic.sync", json!({})).await.unwrap();
    let root = dir.path().join("epic");
    let user = dir.path().join("prefix/pfx/drive_c/users/steamuser");
    // Without CloudSaveFolder the saves stay on this host.
    assert!(!mygs_store_epic::has_cloud_saves(&root, "fixture"));
    assert_eq!(
        service.cloud_save_folder("fixture", &user).await.unwrap(),
        None
    );
    let library = service.request("epic.library", json!({})).await.unwrap();
    assert_eq!(library["games"][0]["cloud_saves"], false);
    cloud_metadata(&dir);
    assert!(mygs_store_epic::has_cloud_saves(&root, "fixture"));
    // The game page says where the saves live.
    let library = service.request("epic.library", json!({})).await.unwrap();
    assert_eq!(library["games"][0]["app_name"], "fixture");
    assert_eq!(library["games"][0]["cloud_saves"], true);
    let folder = service
        .cloud_save_folder("fixture", &user)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(folder.path, user.join("Documents/Fixture/private"));
}

/// A signed-in cloud game, its save folder and its Cloud records.
type Backups = Arc<std::sync::Mutex<Vec<Vec<(String, String)>>>>;
struct Cloud {
    dir: TempDir,
    service: Host,
    folder: mygs_store_epic::SaveFolder,
    records: mygs_library::cloud_record::RecordStore,
    backups: Backups,
    /// Whether each backup is kept whatever the limits.
    pinned: Arc<std::sync::Mutex<Vec<bool>>>,
    saves: std::sync::atomic::AtomicUsize,
}
impl Cloud {
    async fn new() -> Self {
        let (dir, service) = fixture();
        service
            .request("epic.login", json!({"code":"code"}))
            .await
            .unwrap();
        service.request("epic.sync", json!({})).await.unwrap();
        cloud_metadata(&dir);
        let user = dir.path().join("prefix/pfx/drive_c/users/steamuser");
        let folder = service
            .cloud_save_folder("fixture", &user)
            .await
            .unwrap()
            .unwrap();
        let records = mygs_library::cloud_record::RecordStore::at(dir.path().join("cloud-records"));
        Self {
            dir,
            service,
            folder,
            records,
            backups: Default::default(),
            pinned: Default::default(),
            saves: Default::default(),
        }
    }
    fn save(&self, name: &str, content: &str) {
        fs::create_dir_all(&self.folder.path).unwrap();
        let path = self.folder.path.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        // Minutes apart, from 1 December 2026 on: the clock decides nothing here.
        let minute = self.saves.fetch_add(1, Ordering::SeqCst) + 1;
        self.set_time(name, 1_796_083_200 + 60 * minute as u64);
    }
    fn set_time(&self, name: &str, seconds: u64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        let file = fs::File::options()
            .write(true)
            .open(self.folder.path.join(name));
        file.unwrap().set_modified(time).unwrap();
    }
    /// Epic's versions, oldest first.
    fn versions(&self) -> Vec<String> {
        let cloud = self.dir.path().join("epic/legendary/cloud");
        let mut names: Vec<_> = fs::read_dir(cloud)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    fn local(&self) -> Vec<(String, String)> {
        files_in(&self.folder.path)
    }
    /// Another machine uploads `content` as the next remote manifest.
    fn remote_save(&self, name: &str, content: &str) {
        let cloud = self.dir.path().join("epic/legendary/cloud");
        fs::create_dir_all(&cloud).unwrap();
        // A year after the newest one.
        let year = self
            .versions()
            .last()
            .map_or(2025, |v| v[..4].parse().unwrap());
        let next = cloud.join(format!("{}.12.02-00.00.00.manifest", year + 1));
        fs::create_dir(&next).unwrap();
        fs::write(next.join(name), content).unwrap();
        let order = cloud.with_file_name("cloud-order");
        let mut order = fs::File::options()
            .create(true)
            .append(true)
            .open(order)
            .unwrap();
        writeln!(order, "{}", next.file_name().unwrap().to_str().unwrap()).unwrap();
    }
    fn remote(&self) -> Vec<(String, String)> {
        let cloud = self.dir.path().join("epic/legendary/cloud");
        let mut names: Vec<_> = fs::read_dir(&cloud)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        names.sort();
        names.last().map(|p| files_in(p)).unwrap_or_default()
    }
    fn transfers(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.dir.path().join("epic/legendary/calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .filter(|call| call[0] == "sync-saves")
            .collect()
    }
    fn uploads(&self) -> usize {
        let up = |call: &&Vec<String>| call[6] == "--force-upload";
        self.transfers().iter().filter(up).count()
    }
    async fn play(&self, action: Option<&str>) -> anyhow::Result<bool> {
        let backups = self.backups.clone();
        let kept = self.pinned.clone();
        let fails = self.dir.path().join("backup-fails");
        let backup = move |path: &std::path::Path, pinned: bool| {
            anyhow::ensure!(!fails.exists(), "Not enough free space for a save backup");
            kept.lock().unwrap().push(pinned);
            backups.lock().unwrap().push(files_in(path));
            Ok(())
        };
        self.service
            .sync_before_play(
                &self.folder,
                &self.records,
                mygs_store_epic::CloudChoice::from_launch_action(action)?,
                &backup,
            )
            .await
    }
    async fn exit(&self) -> anyhow::Result<()> {
        self.service
            .sync_after_play(&self.folder, &self.records)
            .await
    }
    /// The one Cloud record of the game, as written.
    fn record(&self) -> Value {
        let account = fs::read_dir(self.dir.path().join("cloud-records/epic"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let file = fs::read_dir(account).unwrap().next().unwrap().unwrap();
        serde_json::from_slice(&fs::read(file.path()).unwrap()).unwrap()
    }
}
fn files_in(dir: &std::path::Path) -> Vec<(String, String)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}
fn pair(name: &str, content: &str) -> Vec<(String, String)> {
    vec![(name.into(), content.into())]
}

#[tokio::test]
async fn one_sided_changes_sync_without_asking_and_identical_sides_do_nothing() {
    let cloud = Cloud::new().await;
    // First launch: only this host has saves, so they upload.
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
    let upload = &cloud.transfers()[0];
    assert_eq!(upload[1..4], ["fixture", "-y", "--save-path"]);
    assert_eq!(upload[5..], ["--skip-download", "--force-upload"]);
    // Legendary only ever sees private folders of MyGS, and Epic's copy was read back.
    let private = cloud.dir.path().join("epic/cloud-backup/fixture");
    let transfers = cloud.transfers();
    assert_eq!(transfers.len(), 2);
    assert_eq!(transfers[1][5..], ["--skip-upload", "--force-download"]);
    for transfer in &transfers {
        assert!(transfer[4].starts_with(private.to_str().unwrap()));
    }
    assert_eq!(fs::read_dir(&private).unwrap().count(), 0);
    assert_eq!(cloud.record()["proven"], true);
    // Identical sides: no transfer at all.
    cloud.play(None).await.unwrap();
    cloud.exit().await.unwrap();
    assert_eq!(cloud.transfers().len(), 2);
    // Played here: the exit uploads.
    cloud.save("slot.sav", "two");
    cloud.exit().await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "two"));
    // Played elsewhere: the next launch backs this host's saves up, then downloads.
    cloud.remote_save("slot.sav", "three");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "three"));
    assert_eq!(
        *cloud.backups.lock().unwrap(),
        vec![pair("slot.sav", "two")]
    );
    let download = cloud.transfers().pop().unwrap();
    assert_eq!(download[5..], ["--skip-upload", "--force-download"]);
    // Nothing changed since: in sync again.
    let before = cloud.transfers().len();
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.transfers().len(), before);
    // The record is the shared store-neutral one and holds no credential or account id.
    let records = fs::read_dir(cloud.dir.path().join("cloud-records/epic"))
        .unwrap()
        .count();
    assert_eq!(records, 1);
    assert!(files_containing(&cloud.dir.path().join("cloud-records"), "private").is_empty());
    let calls = fs::read_to_string(cloud.dir.path().join("epic/legendary/calls.jsonl")).unwrap();
    assert!(!calls.contains("private-token"));
}

#[tokio::test]
async fn a_stopped_upload_retry_ends_and_stays_pending() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.service.note_pending_upload("fixture").unwrap();
    let (_stop, stopped) = tokio::sync::watch::channel(true);
    assert!(
        cloud
            .service
            .ended_by(stopped)
            .retry_upload(&cloud.folder, &cloud.records)
            .await
            .is_err()
    );
    assert!(cloud.transfers().is_empty());
    assert_eq!(cloud.service.pending_uploads().unwrap(), ["fixture"]);
    // The service itself goes on: the next retry sends it.
    cloud
        .service
        .retry_upload(&cloud.folder, &cloud.records)
        .await
        .unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
}

#[tokio::test]
async fn an_emptied_save_folder_restores_from_epic_and_never_uploads_nothing() {
    let cloud = Cloud::new().await;
    // No saves yet on either side: nothing to do.
    cloud.play(None).await.unwrap();
    cloud.exit().await.unwrap();
    assert!(cloud.transfers().is_empty());
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    // The prefix was wiped: the saves come back, also after the game ran on nothing.
    fs::remove_dir_all(&cloud.folder.path).unwrap();
    cloud.exit().await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "one"));
    assert_eq!(cloud.uploads(), 1);
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "one"));
    let download = cloud.transfers().pop().unwrap();
    assert_eq!(download[5..], ["--skip-upload", "--force-download"]);
}

#[tokio::test]
async fn both_sides_changed_returns_the_shared_conflict_choice() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "here");
    cloud.remote_save("slot.sav", "there");
    let error = cloud.play(None).await.unwrap_err().to_string();
    let issue: Value =
        serde_json::from_str(error.strip_prefix("cloud-action-required:").unwrap()).unwrap();
    assert_eq!(issue["choice"], "cloud_conflict");
    assert_eq!(
        issue["backup"],
        json!(["cloud-use-remote", "cloud-use-local"])
    );
    assert_eq!(issue["state"], "conflict");
    assert_eq!(
        issue["actions"],
        json!(["cloud-use-remote", "cloud-use-local", "cancel"])
    );
    assert_eq!(issue["local"]["device"], "this host");
    assert!(issue["local"]["saved"].as_u64().is_some());
    assert_eq!(issue["remote"]["saved"], 1_827_705_600u64);
    // The choice is the owner's: nothing moved meanwhile.
    assert_eq!(cloud.local(), pair("slot.sav", "here"));
    assert_eq!(cloud.uploads(), 1);
    // Use Cloud backs this host's copy up and downloads.
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "there"));
    assert_eq!(
        *cloud.backups.lock().unwrap(),
        vec![pair("slot.sav", "here")]
    );
    // Use this host backs Epic's copy up and uploads.
    cloud.save("slot.sav", "mine");
    cloud.remote_save("slot.sav", "theirs");
    cloud.play(Some("cloud-use-local")).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "mine"));
    assert_eq!(
        cloud.backups.lock().unwrap().last(),
        Some(&pair("slot.sav", "theirs"))
    );
}

#[tokio::test]
async fn no_record_with_saves_on_both_sides_asks_and_an_empty_side_takes_the_other() {
    let cloud = Cloud::new().await;
    cloud.remote_save("slot.sav", "cloud");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "cloud"));
    let fresh = Cloud::new().await;
    fresh.remote_save("slot.sav", "cloud");
    fresh.save("slot.sav", "local");
    assert!(
        fresh
            .play(None)
            .await
            .unwrap_err()
            .to_string()
            .contains("\"choice\":\"cloud_conflict\"")
    );
}

#[tokio::test]
async fn offline_play_marks_local_newer_and_the_next_launch_uploads_without_asking() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud
        .service
        .mark_played_offline("fixture", &cloud.records)
        .unwrap();
    // Played offline without a save change: still nothing to send.
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.uploads(), 1);
    cloud
        .service
        .mark_played_offline("fixture", &cloud.records)
        .unwrap();
    cloud.save("slot.sav", "offline");
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "offline"));
    // "Play with this host's saves" also leaves them for the next launch to upload.
    cloud.save("slot.sav", "local");
    cloud.play(Some("cloud-local")).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "offline"));
    cloud.play(None).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "local"));
}

#[tokio::test]
async fn a_failed_transfer_offers_retry_or_this_hosts_saves() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    fs::write(cloud.dir.path().join("epic/legendary/cloud-fail"), "").unwrap();
    let error = cloud.play(None).await.unwrap_err().to_string();
    assert!(error.contains("\"code\":\"sync_failed\""), "{error}");
    assert!(error.contains("cloud-retry") && error.contains("cloud-local"));
    assert!(cloud.exit().await.is_err());
}

#[tokio::test]
async fn an_upload_whose_version_epic_cannot_list_stays_pending_and_compares_again() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    let version = cloud.record()["remoteVersion"].clone();
    // Played here; Legendary reports the upload done but Epic's saves cannot be listed after it.
    cloud.save("slot.sav", "second");
    let state = cloud.dir.path().join("epic/legendary");
    fs::write(state.join("cloud-list-fail-after-upload"), "").unwrap();
    assert!(cloud.exit().await.is_err());
    assert_eq!(cloud.remote(), pair("slot.sav", "second"));
    // Nothing proves the upload landed: the record keeps the last confirmed sync, names
    // what the session left, and the upload stays pending.
    let record = cloud.record();
    assert_eq!(record["remoteVersion"], version);
    assert_eq!(record["files"][0]["size"], 3);
    assert_eq!(record["exit"]["uploaded"], false);
    assert_eq!(record["exit"]["files"][0]["size"], 6);
    assert_eq!(cloud.service.pending_uploads().unwrap(), ["fixture"]);
    // The next launch reads what Epic holds: it is this host's own upload, all of it there.
    fs::remove_file(state.join("cloud-list-fail-after-upload")).unwrap();
    fs::remove_file(state.join("cloud-list-fail")).unwrap();
    assert!(cloud.play(None).await.unwrap());
    assert_eq!(cloud.uploads(), 2);
    assert_eq!(cloud.record()["proven"], true);
    assert_eq!(cloud.record()["remoteVersion"], cloud.versions()[1]);
    assert!(cloud.service.pending_uploads().unwrap().is_empty());
    // The same for a first upload, which has no record yet.
    let fresh = Cloud::new().await;
    fresh.save("slot.sav", "one");
    let state = fresh.dir.path().join("epic/legendary");
    fs::write(state.join("cloud-list-fail-after-upload"), "").unwrap();
    assert!(!fresh.play(None).await.unwrap());
    assert!(!fresh.dir.path().join("cloud-records/epic").exists());
    assert_eq!(fresh.service.pending_uploads().unwrap(), ["fixture"]);
    fs::remove_file(state.join("cloud-list-fail-after-upload")).unwrap();
    fs::remove_file(state.join("cloud-list-fail")).unwrap();
    assert!(fresh.play(None).await.unwrap());
    assert_eq!(fresh.uploads(), 1);
}

#[tokio::test]
async fn an_empty_listing_over_recorded_saves_never_uploads() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    // Epic lists no saves at all (Legendary can print an error and still exit 0).
    fs::remove_dir_all(cloud.dir.path().join("epic/legendary/cloud")).unwrap();
    cloud.save("slot.sav", "two");
    let error = cloud.play(None).await.unwrap_err().to_string();
    assert!(error.contains("\"code\":\"sync_failed\""), "{error}");
    assert!(cloud.exit().await.is_err());
    assert_eq!(cloud.uploads(), 1);
}

#[tokio::test]
async fn a_cloud_answer_applies_only_to_a_live_conflict_and_backs_up_epics_copy() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    let stale = |error: anyhow::Error| {
        let error = error.to_string();
        assert!(error.contains("\"code\":\"conflict_changed\""), "{error}");
    };
    // In sync, or changed on one side only: an answer to an old question moves nothing.
    stale(cloud.play(Some("cloud-use-local")).await.unwrap_err());
    cloud.save("slot.sav", "two");
    stale(cloud.play(Some("cloud-use-remote")).await.unwrap_err());
    assert_eq!(cloud.local(), pair("slot.sav", "two"));
    assert_eq!(cloud.uploads(), 1);
    // A live conflict: Use this host keeps Epic's copy as a backup before it uploads.
    cloud.remote_save("slot.sav", "there");
    cloud.play(Some("cloud-use-local")).await.unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "two"));
    assert_eq!(
        *cloud.backups.lock().unwrap(),
        vec![pair("slot.sav", "there")]
    );
    assert_eq!(cloud.local(), pair("slot.sav", "two"));
}

#[tokio::test]
async fn a_failed_upload_stays_pending_until_a_retry_or_the_next_launch_sends_it() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "two");
    let fail = cloud.dir.path().join("epic/legendary/cloud-fail");
    fs::write(&fail, "").unwrap();
    assert!(cloud.exit().await.is_err());
    // The failed upload keeps the last confirmed files and names what the session left.
    let record = cloud.record();
    assert_eq!(record["exit"]["uploaded"], false);
    assert_eq!(record["exit"]["files"][0]["size"], 3);
    assert_ne!(record["exit"]["files"], record["files"]);
    cloud.service.note_pending_upload("fixture").unwrap();
    assert_eq!(cloud.service.pending_uploads().unwrap(), ["fixture"]);
    // The retry fails while Epic still refuses, and the upload stays pending.
    assert!(
        cloud
            .service
            .retry_upload(&cloud.folder, &cloud.records)
            .await
            .is_err()
    );
    assert_eq!(cloud.service.pending_uploads().unwrap(), ["fixture"]);
    fs::remove_file(&fail).unwrap();
    cloud
        .service
        .retry_upload(&cloud.folder, &cloud.records)
        .await
        .unwrap();
    assert_eq!(cloud.remote(), pair("slot.sav", "two"));
    assert!(cloud.service.pending_uploads().unwrap().is_empty());
    // A retry never overwrites a newer remote copy: that is the owner's choice at Play.
    cloud.save("slot.sav", "three");
    cloud.remote_save("slot.sav", "elsewhere");
    cloud.service.note_pending_upload("fixture").unwrap();
    let error = cloud
        .service
        .retry_upload(&cloud.folder, &cloud.records)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("\"choice\":\"cloud_conflict\""));
    assert_eq!(cloud.remote(), pair("slot.sav", "elsewhere"));
    // The next launch handles it; its choice clears the pending upload.
    cloud.play(Some("cloud-use-local")).await.unwrap();
    assert!(cloud.service.pending_uploads().unwrap().is_empty());
    // Epic moved while this host's saves did not: the retry sends nothing and the upload
    // stays pending for Play.
    cloud.remote_save("slot.sav", "newer");
    cloud.service.note_pending_upload("fixture").unwrap();
    assert!(
        cloud
            .service
            .retry_upload(&cloud.folder, &cloud.records)
            .await
            .is_err()
    );
    assert_eq!(cloud.service.pending_uploads().unwrap(), ["fixture"]);
    assert_eq!(cloud.local(), pair("slot.sav", "three"));
    assert!(cloud.service.note_pending_upload("../x").is_err());
}

#[tokio::test]
async fn a_game_language_write_changes_only_the_language() {
    let (dir, service) = fixture();
    service.request("epic.sync", json!({})).await.unwrap();
    let root = dir.path().join("epic");
    fs::write(
        root.join("settings.json"),
        json!({"fixture":{"offline":true,"extra_args":["kept"]}}).to_string(),
    )
    .unwrap();
    service
        .request(
            "settings.language",
            json!({"app_name":"fixture","language":"fr"}),
        )
        .await
        .unwrap();
    let read = |root: &std::path::Path| -> Value {
        serde_json::from_slice(&fs::read(root.join("settings.json")).unwrap()).unwrap()
    };
    let stored = read(&root);
    assert_eq!(stored["fixture"]["language"], "fr");
    assert_eq!(stored["fixture"]["extra_args"], json!(["kept"]));
    assert_eq!(stored["fixture"]["offline"], true);
    assert!(stored["fixture"].get("runner").is_none());
    service
        .request(
            "settings.language",
            json!({"app_name":"fixture","language":null}),
        )
        .await
        .unwrap();
    assert!(read(&root)["fixture"]["language"].is_null());
    assert!(
        service
            .request(
                "settings.language",
                json!({"app_name":"fixture","language":"fr; rm"}),
            )
            .await
            .is_err()
    );
    assert_eq!(mygs_store_epic::language_code("french"), Some("fr"));
    assert_eq!(mygs_store_epic::language_name("pt-BR"), Some("brazilian"));
    assert_eq!(mygs_store_epic::language_code("klingon"), None);
}

/// The `list-games` runs Legendary was asked for, in order.
fn list_games_calls(dir: &TempDir) -> Vec<Vec<String>> {
    fs::read_to_string(dir.path().join("epic/legendary/calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .filter(|args| args.first().map(String::as_str) == Some("list-games"))
        .collect()
}

#[tokio::test]
async fn a_sync_refreshes_every_games_metadata_once_a_day() {
    let (dir, service) = fixture();
    let forced = |calls: &[Vec<String>]| -> Vec<bool> {
        calls
            .iter()
            .map(|args| args.iter().any(|a| a == "--force-refresh"))
            .collect()
    };
    // No forced refresh known yet: the first sync forces one, the next do not.
    service.request("epic.sync", json!({})).await.unwrap();
    service.request("sync", json!({})).await.unwrap();
    assert_eq!(forced(&list_games_calls(&dir)), [true, false]);
    // A day after the last forced refresh, a periodic sync forces one again.
    let state = dir.path().join("epic/sync-state.json");
    let stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&state).unwrap()).unwrap();
    let at = stored["forced_at"].as_u64().unwrap();
    fs::write(&state, json!({"forced_at": at - 24 * 60 * 60}).to_string()).unwrap();
    service.request("sync", json!({})).await.unwrap();
    service.request("sync", json!({})).await.unwrap();
    assert_eq!(forced(&list_games_calls(&dir)), [true, false, true, false]);
}

/// Both sides changed: this host holds "here", Epic "there".
async fn conflicting() -> Cloud {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "one");
    cloud.play(None).await.unwrap();
    cloud.save("slot.sav", "here");
    cloud.remote_save("slot.sav", "there");
    cloud
}

#[tokio::test]
async fn a_cloud_answer_replaces_nothing_when_the_backup_fails() {
    for action in ["cloud-use-remote", "cloud-use-local"] {
        let cloud = conflicting().await;
        fs::write(cloud.dir.path().join("backup-fails"), "").unwrap();
        cloud.play(Some(action)).await.unwrap_err();
        assert_eq!(cloud.local(), pair("slot.sav", "here"), "{action}");
        assert_eq!(cloud.remote(), pair("slot.sav", "there"), "{action}");
    }
}

#[tokio::test]
async fn a_download_that_brings_nothing_replaces_nothing() {
    let mut wrong = vec![];
    for told in ["error", "silent"] {
        for action in ["cloud-use-local", "cloud-use-remote"] {
            let cloud = conflicting().await;
            let nothing = cloud
                .dir
                .path()
                .join("epic/legendary/cloud-download-nothing");
            fs::write(&nothing, told).unwrap();
            let played = cloud.play(Some(action)).await.is_ok();
            let here = cloud.local();
            // A game that starts now makes a new save and uploads it.
            if played {
                cloud.save("slot.sav", "new game");
                let _ = cloud.exit().await;
            }
            let (epic, kept) = (cloud.remote(), cloud.backups.lock().unwrap().clone());
            println!("{told} {action}: plays={played} here={here:?} epic={epic:?} kept={kept:?}");
            if played || here != pair("slot.sav", "here") || epic != pair("slot.sav", "there") {
                wrong.push(format!("{told} {action}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The host stopped while Epic's save was put in place: one file is new, one is still here's,
/// and the rest waits in the download's own folder.
#[tokio::test]
async fn a_download_stopped_half_way_asks_again_and_is_never_taken_for_progress() {
    let cloud = conflicting().await;
    cloud.save("half.sav", "epic's");
    let waiting = cloud.folder.path.join(".mygs-download");
    fs::create_dir(&waiting).unwrap();
    fs::write(waiting.join("rest.sav"), "epic's").unwrap();
    // Neither the next launch nor the end of a game uploads the mix.
    let asked = cloud.play(None).await.unwrap_err().to_string();
    assert!(asked.contains("\"choice\":\"cloud_conflict\""), "{asked}");
    let _ = cloud.exit().await;
    assert_eq!(cloud.remote(), pair("slot.sav", "there"));
    // The answer finishes it, and what lay there is kept.
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "there"));
    assert!(!waiting.exists());
    assert_eq!(cloud.remote(), pair("slot.sav", "there"));
}

#[tokio::test]
async fn an_answer_whose_backup_failed_is_asked_again_with_the_reason() {
    for action in ["cloud-use-remote", "cloud-use-local"] {
        let cloud = conflicting().await;
        let fails = cloud.dir.path().join("backup-fails");
        fs::write(&fails, "").unwrap();
        let error = cloud.play(Some(action)).await.unwrap_err().to_string();
        let asked: Value =
            serde_json::from_str(error.strip_prefix("cloud-action-required:").unwrap()).unwrap();
        assert_eq!(asked["code"], "conflict_preservation_failed", "{action}");
        assert_eq!(asked["choice"], "cloud_conflict", "{action}");
        // The same answer works once there is room.
        fs::remove_file(&fails).unwrap();
        cloud.play(Some(action)).await.unwrap();
        let (lost, won) = match action {
            "cloud-use-remote" => ("here", "there"),
            _ => ("there", "here"),
        };
        assert_eq!(cloud.local(), pair("slot.sav", won), "{action}");
        assert_eq!(cloud.remote(), pair("slot.sav", won), "{action}");
        assert_eq!(
            *cloud.backups.lock().unwrap(),
            vec![pair("slot.sav", lost)],
            "{action}"
        );
    }
}

/// The same with no sync on record: the mix carries Epic's save time, which alone would make
/// it Epic's save.
#[tokio::test]
async fn a_first_download_stopped_half_way_is_never_in_sync() {
    let cloud = Cloud::new().await;
    cloud.save("slot.sav", "mix");
    cloud.save("other.sav", "here");
    cloud.remote_save("slot.sav", "there");
    // 2026.12.02-00.00.00, the version the fake lists.
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_796_169_600);
    let mix = fs::File::options()
        .write(true)
        .open(cloud.folder.path.join("slot.sav"))
        .unwrap();
    mix.set_modified(time).unwrap();
    let other = fs::File::options()
        .write(true)
        .open(cloud.folder.path.join("other.sav"))
        .unwrap();
    other.set_modified(time).unwrap();
    let note = cloud.folder.path.join(".mygs-download");
    fs::create_dir(&note).unwrap();
    fs::write(note.join("rest.sav"), "there").unwrap();
    for _ in 0..2 {
        let asked = cloud.play(None).await.unwrap_err().to_string();
        assert!(asked.contains("\"choice\":\"cloud_conflict\""), "{asked}");
        assert!(cloud.exit().await.is_ok());
        assert_eq!(cloud.remote(), pair("slot.sav", "there"));
        assert!(note.exists());
        // An answer that fails leaves the note too.
        fs::write(cloud.dir.path().join("backup-fails"), "").unwrap();
        cloud.play(Some("cloud-use-remote")).await.unwrap_err();
        fs::remove_file(cloud.dir.path().join("backup-fails")).unwrap();
    }
    // The answer sends this host's files and nothing of the stopped download.
    cloud.play(Some("cloud-use-local")).await.unwrap();
    let sent: Vec<_> = cloud.remote().into_iter().map(|(name, _)| name).collect();
    assert_eq!(sent, ["other.sav", "slot.sav"]);
    assert!(!note.exists());
}

/// The game can write in its save folder: a link in the download's place is never followed.
#[tokio::test]
async fn a_link_in_place_of_the_download_folder_is_never_followed() {
    let cloud = conflicting().await;
    let outside = cloud.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("precious"), "mine").unwrap();
    let link = cloud.folder.path.join(".mygs-download");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), pair("slot.sav", "there"));
    assert_eq!(files_in(&outside), pair("precious", "mine"));
    assert!(fs::symlink_metadata(&link).is_err());
}

/// The same, with a placement that really fails: nothing of it stays, and the player is asked.
#[tokio::test]
async fn a_placement_that_fails_half_way_asks_at_the_next_launch() {
    let cloud = Cloud::new().await;
    cloud.save("a.sav", "here");
    cloud.remote_save("a.sav", "there");
    let versions = cloud.dir.path().join("epic/legendary/cloud");
    let version = versions.join(cloud.versions().last().unwrap());
    fs::write(version.join("b.sav"), "there").unwrap();
    // Epic's saves carry the time its version is named by.
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_796_169_600);
    for name in ["a.sav", "b.sav"] {
        let file = fs::File::options().write(true).open(version.join(name));
        file.unwrap().set_modified(time).unwrap();
    }
    // A folder with something in it stands where the second file goes.
    let blocked = cloud.folder.path.join("b.sav");
    fs::create_dir(&blocked).unwrap();
    std::os::unix::fs::symlink("nowhere", blocked.join("link")).unwrap();
    cloud.play(Some("cloud-use-remote")).await.unwrap_err();
    assert_eq!(cloud.local(), pair("a.sav", "here"), "taken back");
    let asked = cloud.play(None).await.unwrap_err().to_string();
    assert!(asked.contains("\"choice\":\"cloud_conflict\""), "{asked}");
    // Once the way is free the answer finishes it.
    fs::remove_dir_all(&blocked).unwrap();
    cloud.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(cloud.local(), cloud.remote());
    assert!(!cloud.folder.path.join(".mygs-download").exists());
}
