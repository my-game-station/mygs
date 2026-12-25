//! Steam behind the store contract, over a scripted helper (its own credential vault is a
//! private file in the temporary Steam root), a temporary data root and fixed host facts.
//! Nothing here reads the real Steam root, the owner's account or real game files.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_library::cloud_record::SyncRecord;
use mygs_store_contract::testing::{ContractFixture, run_contract_suite};
use mygs_store_contract::*;
use mygs_store_steam::policy::Official;
use mygs_store_steam::standalone::cloud::{
    CloudBackend, CloudBinding, CloudPlatform, CloudState as SteamCloud, CloudStatus, SaveJournal,
    record_game_id, records_at,
};
use mygs_store_steam::{HostFacts, SteamService, SteamStore};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fs, os::unix::fs::PermissionsExt};

const STEAM_ID: &str = "76561197960265729";
const OTHER_ID: &str = "76561197960265730";

/// The scripted helper. Sign-in: password `fixture-password` asks for the e-mail code
/// `12345` (user `confirm` waits for a device confirmation instead); a QR is approved on
/// the second poll. Files in the Steam root steer it: `fail-<operation>` makes that
/// operation fail with the error code written in the file.
const HELPER: &str = r#"#!/usr/bin/env python3
import sys,json,os,time,shutil
root=os.environ['MYGS_STEAM_ROOT']
def path(n): return os.path.join(root,n)
def has(n): return os.path.exists(path(n))
def log(op): open(path('ops.log'),'a').write(op+'\n')
def signed(): return has('session.json')
def remember():
 fd=os.open(path('session.json'),os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
 os.write(fd,json.dumps({'version':2,'steamId':'76561197960265729','accountName':'owner','credentialRef':'a'*64}).encode());os.close(fd)
def library():
 try: return json.load(open(path('library.json')))
 except FileNotFoundError: return {'games':[],'synced_at':1}
def put(game):
 lib=library();lib['games']=[g for g in lib['games'] if g['app_id']!=game['app_id']]+[game]
 open(path('library.json'),'w').write(json.dumps(lib))
def find(app): return next((g for g in library()['games'] if g['app_id']==app),None)
def manifest(directory,app):
 apps=os.path.dirname(os.path.dirname(directory))
 os.makedirs(directory,exist_ok=True)
 open(os.path.join(apps,'appmanifest_'+app+'.acf'),'w').write('"AppState" { "appid" "%s" "name" "Fixture" "StateFlags" "4" "installdir" "%s" "buildid" "1" "InstalledDepots" { "621" { "manifest" "123" } } }'%(app,os.path.basename(directory)))
 exe=os.path.join(directory,'game.sh');open(exe,'w').write('#!/bin/sh\n');os.chmod(exe,0o755)
def installed(app,directory,platform):
 game=dict(find(app) or {'app_id':app,'title':'Fixture'})
 game.update({'installed':True,'managed':True,'install_path':directory,'platform':platform or 'linux','version':'1','available_version':'1'})
 put(game);return game
attempts={}
def view(id):
 a=attempts[id];out={'id':id,'state':a['state'],'guards':a['guards'],'expires_at':int(time.time())+300}
 if a.get('error'): out['error']=a['error']
 if a.get('progress'): out['progress']=a['progress']
 if a['qr'] and a['state'] in ('pending','guard'): out['qr_url']='https://s.team/q/1/fixture'
 return out
def status():
 on=signed() and not has('offline')
 return {'available':True,'authenticated':on,'steam_id':'76561197960265729' if signed() else None,'display_name':'Owner' if signed() else None,'session_saved':signed(),'needs_sign_in':has('needs-sign-in'),'consent_required':has('consent-changed'),'error':None}
open(path('spawns.log'),'a').write('1\n')
for line in sys.stdin:
 r=json.loads(line);op=r['operation'];p=r['payload'];log(op)
 def reply(out): print(json.dumps({'id':r['id'],'ok':True,'result':out}),flush=True)
 def fail(error,code=None):
  out={'id':r['id'],'ok':False,'error':error}
  if code: out['error_code']=code
  print(json.dumps(out),flush=True)
 def progress(done):
  print(json.dumps({'event':'progress','request_id':r['id'],'progress':done*100/4096,'downloaded_bytes':done,'total_bytes':4096}),flush=True)
 if has('fail-'+op):
  fail('Steam failed token=private-token',open(path('fail-'+op)).read().strip());continue
 if op=='consent.status': reply({'version':'steam-auth-v1','acknowledged':has('consent-ok'),'account_bound':False,'notice':'Fixture notice'})
 elif op=='consent.accept':
  if p.get('version')!='steam-auth-v1': fail('The Steam account notice has changed. Review it again','consent_required');continue
  open(path('consent-ok'),'w').write('1')
  if has('consent-changed'): os.unlink(path('consent-changed'))
  reply({'version':'steam-auth-v1','acknowledged':True,'notice':'Fixture notice'})
 elif op=='login.start':
  if p.get('method')=='qr':
   attempts['qr']={'state':'guard','qr':True,'guards':['DeviceCode'],'polls':0};reply(view('qr'))
  elif p.get('password')!='fixture-password':
   attempts['pw']={'state':'error','qr':False,'guards':[],'error':'Steam username or password was not accepted'};reply(view('pw'))
  else:
   guards=['DeviceConfirmation'] if p.get('username')=='confirm' else ['EmailCode']
   attempts['pw']={'state':'guard','qr':False,'guards':guards,'polls':0};reply(view('pw'))
 elif op=='login.submit':
  a=attempts[p['id']]
  if p.get('code')!='12345': fail('Steam Guard code was not accepted');continue
  a['code']=True;reply(view(p['id']))
 elif op=='login.status':
  a=attempts[p['id']];a['polls']=a.get('polls',0)+1
  if a['qr']: a['progress']={1:'scanned',2:'signing_in'}.get(a['polls'],a.get('progress'))
  if a['state'] in ('pending','guard') and (a.get('code') or (a['qr'] and a['polls']>=3) or 'DeviceConfirmation' in a['guards']):
   remember();a['state']='authenticated'
  reply(view(p['id']))
 elif op=='login.cancel':
  attempts[p['id']]['state']='cancelled';reply(view(p['id']))
 elif op=='status': reply(status())
 elif op in ('account.state','account.resume'): reply({'session_saved':signed(),'authenticated':signed() and not has('offline'),'needs_sign_in':False,'consent_required':False,'connecting':False,'login_active':False})
 elif op=='logout':
  if signed(): os.unlink(path('session.json'))
  reply({'authenticated':False})
 elif op=='sync': reply(library())
 elif op=='install':
  progress(2048);progress(4096)
  manifest(p['installDir'],p['appId']);reply(installed(p['appId'],p['installDir'],p.get('platform')))
 elif op in ('update','verify','repair'):
  progress(4096);reply(find(p['appId']))
 elif op=='move':
  game=dict(find(p['appId']));old=game['install_path'];new=p['targetDir']
  os.makedirs(os.path.dirname(new),exist_ok=True);shutil.move(old,new)
  acf='appmanifest_'+p['appId']+'.acf'
  shutil.move(os.path.join(os.path.dirname(os.path.dirname(old)),acf),os.path.join(os.path.dirname(os.path.dirname(new)),acf))
  game['install_path']=new;put(game);reply(game)
 elif op=='import':
  directory=os.path.join(p['destinationLibrary'],'steamapps','common',p['appId'])
  manifest(directory,p['appId']);reply(installed(p['appId'],directory,p.get('platform')))
 elif op=='uninstall':
  game=dict(find(p['appId']));directory=game['install_path']
  shutil.rmtree(directory)
  os.unlink(os.path.join(os.path.dirname(os.path.dirname(directory)),'appmanifest_'+p['appId']+'.acf'))
  game.update({'installed':False,'install_path':None});put(game)
  if has('installs.json'):
   records=json.load(open(path('installs.json')));records.pop(p['appId'],None)
   open(path('installs.json'),'w').write(json.dumps(records))
  reply({'uninstalled':True})
 elif op=='install.forget':
  records=json.load(open(path('installs.json')));os.rmdir(records[p['appId']]['installDir']);del records[p['appId']]
  open(path('installs.json'),'w').write(json.dumps(records));reply({'forgotten':True})
 else: reply({})
"#;

/// Points the runtime override variables at a fixture folder and clears the launch-mode
/// override, once per test binary, so results never depend on the owner's runtime binary.
fn isolate_runtime_environment() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = std::env::temp_dir().join(format!("mygs-steam-contract-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        // SAFETY: runs once before any store of this binary exists, so nothing reads the
        // environment concurrently.
        unsafe {
            std::env::set_var("MYGS_STEAM_RUNTIME_BINARY", base.join("mygs-steam-runtime"));
            std::env::set_var("MYGS_STEAM_RUNTIME_ROOT", base.join("runtime"));
            std::env::set_var("MYGS_STEAM_RUNTIME_HOME", base.join("home"));
            std::env::remove_var("MYGS_STEAM_BACKEND");
        }
    });
}

/// A not installed game (620) and one installed by the official client (440).
const LAUNCHABLE: &str = "440";
const INSTALLABLE: &str = "620";

struct Fixture {
    dir: tempfile::TempDir,
    official: Arc<std::sync::Mutex<Official>>,
    /// URLs handed to the official client; nothing is started.
    handed: Arc<std::sync::Mutex<Vec<String>>>,
    runtime_ready: Arc<std::sync::atomic::AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config/mygs/steam");
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let helper = dir.path().join("helper.py");
        fs::write(&helper, HELPER).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let fixture = Self {
            dir,
            official: Arc::new(std::sync::Mutex::new(Official::NotInstalled)),
            handed: Default::default(),
            runtime_ready: Arc::new(true.into()),
        };
        let copy = fixture.official_copy();
        fs::create_dir_all(&copy).unwrap();
        let game = copy.join("game.sh");
        fs::write(&game, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&game, fs::Permissions::from_mode(0o755)).unwrap();
        fixture.write_manifest("4");
        // The Steam app's own list of the copy's one file.
        let lists = fixture.official_library().join("depotcache");
        fs::create_dir_all(&lists).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/441_123.manifest"),
            lists.join("441_123.manifest"),
        )
        .unwrap();
        fs::create_dir_all(fixture.import_source()).unwrap();
        fs::write(fixture.import_source().join("data.pak"), b"fixture").unwrap();
        let configs = serde_json::json!([{"executable":"game.sh","config":{"oslist":"linux"}}]);
        let library = serde_json::json!({"games":[
            {"app_id":INSTALLABLE,"title":"Portal 2","installed":false,"platform":"linux",
             "install_size":4096,"launch_configs":configs},
            {"app_id":LAUNCHABLE,"title":"Team Fortress 2","installed":true,"managed":false,
             "install_path":copy,"platform":"linux","version":"7","available_version":"7",
             "install_size":8192,"launch_readiness":"ready","launch_configs":configs}
        ],"synced_at":1});
        fs::write(root.join("library.json"), library.to_string()).unwrap();
        fixture
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("config/mygs/steam")
    }
    fn official_library(&self) -> PathBuf {
        self.dir.path().join("official")
    }
    fn official_copy(&self) -> PathBuf {
        self.official_library().join("steamapps/common/Fixture440")
    }
    fn location(&self) -> PathBuf {
        self.dir.path().join("games")
    }
    fn import_source(&self) -> PathBuf {
        self.dir.path().join("import/620")
    }
    fn write_manifest(&self, flags: &str) {
        fs::write(
            self.official_library().join("steamapps/appmanifest_440.acf"),
            format!(
                r#""AppState" {{ "appid" "440" "name" "Fixture" "StateFlags" "{flags}" "installdir" "Fixture440" "buildid" "7" "InstalledDepots" {{ "441" {{ "manifest" "123" }} }} }}"#
            ),
        )
        .unwrap();
    }
    /// Records the launchable copy as MyGS's own: its route no longer follows the Steam app.
    fn mygs_copy(&self) {
        let records = serde_json::json!({
            LAUNCHABLE: {"appId": LAUNCHABLE, "installDir": self.official_copy()}
        });
        self.file("installs.json", &records.to_string());
    }
    fn file(&self, name: &str, text: &str) {
        fs::write(self.root().join(name), text).unwrap();
    }
    fn ops(&self) -> String {
        fs::read_to_string(self.root().join("ops.log")).unwrap_or_default()
    }

    /// The store, with its paths checked to be inside this fixture.
    fn store(&self) -> TestedStore {
        self.store_with(|_| {})
    }

    /// The store with host facts changed by `change`.
    fn store_with(&self, change: impl FnOnce(&mut HostFacts)) -> TestedStore {
        isolate_runtime_environment();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let service = SteamService::new(self.root(), self.dir.path().join("helper.py")).unwrap();
        assert!(service.root().starts_with(self.dir.path()));
        if let Ok(real) = mygs_store_steam::default_root() {
            assert!(!service.root().starts_with(&real), "the real Steam root");
        }
        let official = self.official.clone();
        let ready = self.runtime_ready.clone();
        let handed = self.handed.clone();
        let mut facts = HostFacts {
            roots: vec![self.official_library()],
            recipes: Default::default(),
            official: Arc::new(move || *official.lock().unwrap()),
            hand_to_client: Arc::new(move |url| {
                handed.lock().unwrap().push(url.to_owned());
                Ok(())
            }),
            official_idle: Arc::new(|| false),
            standalone_runtime: Arc::new(move || ready.load(std::sync::atomic::Ordering::SeqCst)),
            core_steam_clients: Arc::new(Vec::new),
            runtime_tools: None,
            progress: None,
            cloud_admission: None,
        };
        change(&mut facts);
        for path in &facts.roots {
            assert!(path.starts_with(self.dir.path()));
        }
        TestedStore {
            store: Some(SteamStore::new(service, runtime.handle().clone(), facts)),
            runtime: Some(runtime),
        }
    }

    fn contract(self) -> ContractFixture {
        let store = self.store();
        let location = self.location();
        let import_source = Some(self.import_source());
        let move_to = Some(self.dir.path().join("games2"));
        ContractFixture {
            store: Box::new(Owned(store, self)),
            sign_in: password_sign_in("owner"),
            installable: Some(INSTALLABLE.into()),
            launchable: Some(LAUNCHABLE.into()),
            location,
            import_source,
            move_to,
        }
    }
}

/// A store that shuts its helper down and drops its runtime when the test is done.
struct TestedStore {
    store: Option<SteamStore>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl std::ops::Deref for TestedStore {
    type Target = SteamStore;
    fn deref(&self) -> &SteamStore {
        self.store.as_ref().unwrap()
    }
}

impl Drop for TestedStore {
    fn drop(&mut self) {
        if let (Some(store), Some(runtime)) = (self.store.take(), self.runtime.take()) {
            runtime.block_on(store.service().shutdown());
            drop(store);
            runtime.shutdown_timeout(std::time::Duration::from_secs(5));
        }
    }
}

/// The store and the temporary directory it lives in, as the suite's `Box<dyn Store>`.
/// Fields drop in order: the store shuts down before its directory goes.
struct Owned(TestedStore, #[allow(dead_code)] Fixture);

impl Store for Owned {
    fn identity(&self) -> StoreIdentity {
        self.0.identity()
    }
    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }
    fn account(&self) -> StoreResult<Account> {
        self.0.account()
    }
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        self.0.sign_in_step(input)
    }
    fn sign_out(&self) -> StoreResult<()> {
        self.0.sign_out()
    }
    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        self.0.library()
    }
    fn sync(&self) -> StoreResult<()> {
        self.0.sync()
    }
    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        self.0.plan_install(request)
    }
    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        self.0.job_worker(action)
    }
    fn partial_data(
        &self,
        busy: &std::collections::BTreeSet<String>,
    ) -> StoreResult<Vec<PartialData>> {
        self.0.partial_data(busy)
    }
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        self.0.discard_partial_data(game, stop)
    }
    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        self.0.select_installation(game, installation)
    }
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        self.0.route_facts(game, evidence)
    }
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        self.0.readiness(request)
    }
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        self.0.recipe(request)
    }
    fn get_ready(&self, game: Option<&str>, stop: &dyn StopSignal) -> StoreResult<()> {
        self.0.get_ready(game, stop)
    }
    fn prepares(&self, game: &str) -> bool {
        self.0.prepares(game)
    }
    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        self.0.cloud(game, request)
    }
    fn client_update(&self, game: &str) -> StoreResult<Option<JobProgress>> {
        self.0.client_update(game)
    }
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        self.0.extras(game)
    }
    fn extra_action(&self, game: Option<&str>, action: &str, input: Value) -> StoreResult<Value> {
        self.0.extra_action(game, action, input)
    }
}

#[test]
fn library_reports_a_steam_app_copy_as_installed_with_an_uninstalled_cache_row() {
    let fixture = Fixture::new();
    fixture.file(
        "library.json",
        r#"{"games":[{"app_id":"440","title":"Fixture","installed":false}]}"#,
    );
    let second = fixture.dir.path().join("second-library");
    let store = fixture.store_with(|facts| facts.roots.push(second.clone()));
    let game = || store.library().unwrap().into_iter().next().unwrap();
    let installed = game();
    let owner = InstallOwner::Client {
        name: "Steam".into(),
        read_only: true,
    };
    assert_eq!(installed.install, InstallState::Installed);
    assert_eq!(installed.build.as_deref(), Some("7"));
    assert_eq!(installed.owner.as_ref(), Some(&owner));
    assert_eq!(installed.installations.len(), 1);
    let copy = &installed.installations[0];
    assert_eq!(copy.path, fixture.official_copy());
    assert_eq!(copy.owner, owner);
    store
        .select_installation(LAUNCHABLE, Some(&copy.id))
        .unwrap();

    fixture.write_manifest("6");
    let updating = game();
    assert_eq!(updating.install, InstallState::UpdateAvailable);
    assert_eq!(
        updating.selected_installation.as_deref(),
        Some(copy.id.as_str())
    );

    let manifest = fixture
        .official_library()
        .join("steamapps/appmanifest_440.acf");
    fs::create_dir_all(second.join("steamapps/common/Fixture440")).unwrap();
    let second_manifest = second.join("steamapps/appmanifest_440.acf");
    fs::rename(manifest, &second_manifest).unwrap();
    let missing = game();
    assert_eq!(missing.install, InstallState::NotInstalled);
    assert_eq!(missing.installations.len(), 1);
    store.select_installation(LAUNCHABLE, None).unwrap();
    assert_eq!(game().install, InstallState::UpdateAvailable);

    fixture.file("installs.json", r#"{"440":{"appId":"440","pending":true}}"#);
    assert_eq!(game().install, InstallState::NotInstalled);
    fs::remove_file(fixture.root().join("installs.json")).unwrap();
    fs::remove_file(second_manifest).unwrap();
    assert_eq!(game().install, InstallState::NotInstalled);
}

/// A Steam app copy with a pending update shows it, MyGS applies it while the Steam app
/// is closed, and leaves it to the Steam app while it runs, reading its progress.
#[test]
fn a_steam_app_copy_with_a_pending_update_is_updated_by_mygs_or_by_steam() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let game = |store: &TestedStore| {
        store
            .library()
            .unwrap()
            .into_iter()
            .find(|g| g.id == LAUNCHABLE)
            .unwrap()
    };
    let manifest = |flags: &str, bytes: &str| {
        fs::write(
            fixture.official_library().join("steamapps/appmanifest_440.acf"),
            format!(
                r#""AppState" {{ "appid" "440" "name" "Fixture" "StateFlags" "{flags}" "installdir" "Fixture440" "buildid" "7" {bytes} "InstalledDepots" {{ "441" {{ "manifest" "123" }} }} }}"#
            ),
        )
        .unwrap();
    };
    assert_eq!(game(&store).install, InstallState::Installed);
    assert_eq!(store.client_update(LAUNCHABLE).unwrap(), None);
    for flags in ["6", "1030"] {
        manifest(flags, r#""BytesToDownload" "4096" "BytesDownloaded" "0""#);
        let pending = game(&store);
        assert_eq!(pending.install, InstallState::UpdateAvailable, "{flags}");
        assert_eq!(pending.update_size, Some(4096), "{flags}");
    }
    manifest("6", "");
    assert_eq!(game(&store).update_size, None);
    let update = InstallRequest {
        game: LAUNCHABLE.into(),
        action: JobAction::Update,
        location: None,
        languages: vec![],
        platform: None,
        source: None,
    };
    // Steam closed: the helper updates the Steam app's own folder.
    *fixture.official.lock().unwrap() = Official::Closed;
    let plan = store.plan_install(&update).unwrap();
    assert_eq!(
        plan.payload["request"]["installDir"],
        serde_json::json!(fixture.official_copy())
    );
    // Steam open: it applies the update when the game starts through it.
    *fixture.official.lock().unwrap() = Official::Running;
    let refused = store.plan_install(&update).unwrap_err();
    assert_eq!(
        (refused.category, refused.code.as_str()),
        (ErrorCategory::Conflict, codes::UPDATE_BY_CLIENT)
    );
    manifest(
        "1026",
        r#""BytesToDownload" "4096" "BytesDownloaded" "1024""#,
    );
    let progress = store.client_update(LAUNCHABLE).unwrap().unwrap();
    assert_eq!((progress.done, progress.total), (Some(1024), Some(4096)));
    assert_eq!(progress.fraction, Some(0.25));
    // Half written while Steam updates: an error the launch takes as no news, not the end.
    fs::write(
        fixture
            .official_library()
            .join("steamapps/appmanifest_440.acf"),
        r#""AppState" { "appid" "440" "StateFlags" "#,
    )
    .unwrap();
    let unreadable = store.client_update(LAUNCHABLE).unwrap_err();
    assert_eq!(unreadable.code, codes::INSTALLATION_NOT_READY);
    // Applied: nothing pending, and Steam's own update is no longer reported.
    manifest("4", r#""BytesToDownload" "4096" "BytesDownloaded" "4096""#);
    assert_eq!(store.client_update(LAUNCHABLE).unwrap(), None);
    assert_eq!(game(&store).install, InstallState::Installed);
}

fn password_sign_in(username: &str) -> Vec<SignInInput> {
    vec![
        SignInInput::Accept {
            version: "steam-auth-v1".into(),
        },
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
        SignInInput::Password {
            username: username.into(),
            password: Secret::new("fixture-password"),
        },
        SignInInput::Code {
            code: Secret::new("12345"),
        },
        SignInInput::Continue,
    ]
}

fn step(store: &SteamStore, input: SignInInput) -> SignInStep {
    store
        .sign_in_step(input)
        .unwrap_or_else(|e| panic!("{} {}", e.code, e.message))
}

fn signed_in(store: &SteamStore) {
    step(store, SignInInput::Start);
    let mut last = None;
    for input in password_sign_in("owner") {
        last = Some(step(store, input));
    }
    assert_eq!(last.unwrap().kind(), "done");
}

fn launch(route: &str) -> LaunchRequest {
    LaunchRequest {
        game: LAUNCHABLE.into(),
        route: route.into(),
        offline: false,
        runtime_retry: None,
    }
}

fn codes(blockers: &[Blocker]) -> Vec<&str> {
    blockers.iter().map(|b| b.code.as_str()).collect()
}

#[test]
fn steam_passes_the_store_contract() {
    run_contract_suite(&|| Fixture::new().contract());
}

impl Fixture {
    /// How many times the helper started.
    fn spawns(&self) -> usize {
        spawns(&self.root())
    }
}

fn spawns(root: &Path) -> usize {
    fs::read_to_string(root.join("spawns.log")).map_or(0, |log| log.lines().count())
}

/// Signed out, Steam answers from local files and the helper never starts.
#[test]
fn signed_out_steam_starts_no_helper() {
    let fixture = Fixture::new();
    let root = fixture.root();
    mygs_store_contract::testing::signed_out_starts_nothing(fixture.contract(), &|| spawns(&root));
}

/// A game the Steam app installed stays listed and launch-checkable while MyGS's Steam
/// is signed out, and the helper never starts for it.
#[test]
fn signed_out_steam_still_lists_and_checks_the_steam_app_game() {
    let fixture = Fixture::new();
    *fixture.official.lock().unwrap() = Official::Closed;
    let store = fixture.store();
    let game = store
        .library()
        .unwrap()
        .into_iter()
        .find(|game| game.id == LAUNCHABLE)
        .expect("the Steam app's game is listed");
    assert_eq!(game.install, InstallState::Installed);
    store.route_facts(LAUNCHABLE, &[]).unwrap();
    assert!(store.readiness(&launch("client")).unwrap().ready());
    assert_eq!(fixture.spawns(), 0);
}

/// Signing out stops the helper the sign-in started; a later sign-in starts it again.
#[test]
fn signing_out_stops_the_helper() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    assert_eq!(fixture.spawns(), 1);
    store.sign_out().unwrap();
    assert_eq!(store.account().unwrap().state, AccountState::SignedOut);
    store.library().unwrap();
    let _ = store.get_ready(None, &mygs_store_contract::testing::StopSwitch::default());
    assert_eq!(fixture.spawns(), 1);
    // The released helper is gone: the next sign-in starts a new one.
    step(&store, SignInInput::Start);
    assert_eq!(fixture.spawns(), 2);
}

struct NeverStop;
impl mygs_library::sweep::Stop for NeverStop {
    fn stop(&self) -> bool {
        false
    }
}

/// Staged files in a library with no job, and the pending
/// record that would refuse a new install elsewhere. Both go; the helper drops the record.
#[test]
fn a_partial_download_without_a_job_goes_with_its_pending_record() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let game = fixture.location().join("steamapps/common/620");
    fs::create_dir_all(game.join(".mygs-partial")).unwrap();
    fs::write(game.join(".mygs-partial/chunk"), [0u8; 64]).unwrap();
    let records = serde_json::json!({
        "620": {"appId": "620", "installDir": game, "pending": true, "files": []}
    });
    fixture.file("installs.json", &records.to_string());
    let listed = store.partial_data(&Default::default()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].game.as_str(), listed[0].bytes), ("620", 64));
    let busy = ["steam:620".to_owned()].into();
    assert!(store.partial_data(&busy).unwrap().is_empty());
    let swept = store.discard_partial_data("steam:620", &NeverStop).unwrap();
    assert_eq!((swept.bytes, swept.failed, swept.stopped), (64, 0, false));
    assert!(!game.exists() && fixture.ops().contains("install.forget"));
    assert!(store.partial_data(&Default::default()).unwrap().is_empty());
}

#[test]
fn password_guard_code_then_waits_for_steam_before_done() {
    let fixture = Fixture::new();
    let store = fixture.store();
    assert_eq!(store.account().unwrap().state, AccountState::SignedOut);
    let notice = step(&store, SignInInput::Start);
    assert!(
        matches!(&notice, SignInStep::Notice { version, text, link: Some(link) } if version == "steam-auth-v1" && text == "Fixture notice" && link.url.starts_with("https://store.steampowered.com/"))
    );
    let wrong = store
        .sign_in_step(SignInInput::Accept {
            version: "steam-auth-v0".into(),
        })
        .unwrap_err();
    assert_eq!(
        (wrong.category, wrong.code.as_str()),
        (ErrorCategory::Conflict, "notice-changed")
    );
    let inputs = password_sign_in("owner");
    let kinds: Vec<_> = inputs
        .into_iter()
        .map(|input| step(&store, input))
        .collect();
    assert_eq!(
        kinds.iter().map(SignInStep::kind).collect::<Vec<_>>(),
        ["choose", "password", "code", "waiting", "done"]
    );
    assert!(matches!(
        &kinds[2],
        SignInStep::Code {
            kind: CodeKind::Email,
            prompt: Some(prompt),
            label: Some(label),
            ..
        } if prompt == "Enter the Steam Guard code from your email." && label == "Steam Guard code"
    ));
    let SignInStep::Done { account } = &kinds[4] else {
        unreachable!()
    };
    assert_eq!(account.state, AccountState::Connected);
    assert_eq!(account.name.as_deref(), Some("Owner"));
    // The notice is not asked again once accepted.
    store.sign_out().unwrap();
    assert_eq!(step(&store, SignInInput::Start).kind(), "choose");
}

#[test]
fn a_device_confirmation_waits_and_a_qr_is_polled_until_approved() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fixture.file("consent-ok", "1");
    assert_eq!(step(&store, SignInInput::Start).kind(), "choose");
    step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
    );
    let waiting = step(
        &store,
        SignInInput::Password {
            username: "confirm".into(),
            password: Secret::new("fixture-password"),
        },
    );
    assert!(
        matches!(&waiting, SignInStep::Waiting { message } if message == "Approve sign-in in the Steam app")
    );
    assert_eq!(step(&store, SignInInput::Continue).kind(), "done");
    store.sign_out().unwrap();

    step(&store, SignInInput::Start);
    let qr = step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Qr,
        },
    );
    assert!(
        matches!(&qr, SignInStep::Qr { payload, expires_at: Some(_), link: None } if payload.0 == "https://s.team/q/1/fixture")
    );
    // Scanned, then approved: the spent QR gives way to what happens next.
    assert!(
        matches!(step(&store, SignInInput::Continue), SignInStep::Waiting { message } if message == "Approve sign-in in the Steam app")
    );
    assert!(
        matches!(step(&store, SignInInput::Continue), SignInStep::Waiting { message } if message == "Signing in to Steam")
    );
    assert_eq!(step(&store, SignInInput::Continue).kind(), "done");
    assert_eq!(store.account().unwrap().state, AccountState::Connected);
}

#[test]
fn choose_switches_the_method_mid_flow_and_drops_the_attempt() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fixture.file("consent-ok", "1");
    step(&store, SignInInput::Start);
    step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
    );
    // From the password step.
    let qr = step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Qr,
        },
    );
    assert_eq!(qr.kind(), "qr");
    // From the QR step: the helper attempt is cancelled.
    let password = step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
    );
    assert_eq!(password.kind(), "password");
    assert!(fixture.ops().contains("login.cancel"));
    let code = step(
        &store,
        SignInInput::Password {
            username: "owner".into(),
            password: Secret::new("fixture-password"),
        },
    );
    assert_eq!(code.kind(), "code");
    // From the code step.
    assert_eq!(
        step(
            &store,
            SignInInput::Choose {
                method: SignInMethod::Qr
            }
        )
        .kind(),
        "qr"
    );
    let web = store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::WebPage,
        })
        .unwrap_err();
    assert_eq!(web.code, "method-unavailable");
    assert_eq!(store.account().unwrap().state, AccountState::SignedOut);
}

#[test]
fn rejected_sign_in_inputs_are_account_errors() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fixture.file("consent-ok", "1");
    let early = store.sign_in_step(SignInInput::Continue).unwrap_err();
    assert_eq!(
        (early.category, early.code.as_str()),
        (ErrorCategory::Account, "signin-out-of-order")
    );
    step(&store, SignInInput::Start);
    step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
    );
    let rejected = store
        .sign_in_step(SignInInput::Password {
            username: "owner".into(),
            password: Secret::new("wrong"),
        })
        .unwrap_err();
    assert_eq!(
        (rejected.category, rejected.code.as_str()),
        (ErrorCategory::Account, "signin-rejected")
    );
    assert_eq!(
        rejected.message,
        "Steam username or password was not accepted"
    );
    // Choose recovers after a rejection.
    step(
        &store,
        SignInInput::Choose {
            method: SignInMethod::Password,
        },
    );
    step(
        &store,
        SignInInput::Password {
            username: "owner".into(),
            password: Secret::new("fixture-password"),
        },
    );
    let code = store
        .sign_in_step(SignInInput::Code {
            code: Secret::new("00000"),
        })
        .unwrap_err();
    assert_eq!(
        (code.category, code.code.as_str()),
        (ErrorCategory::Account, "signin-rejected")
    );
    assert_eq!(
        code.message,
        "Steam Guard verification failed. Try a new code"
    );
    // The code step stays open for another try.
    assert_eq!(
        step(
            &store,
            SignInInput::Code {
                code: Secret::new("12345")
            }
        )
        .kind(),
        "waiting"
    );
}

#[test]
fn helper_failures_reach_the_contract_with_stable_codes() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    fixture.file("fail-sync", "steam_reconnecting");
    let sync = store.sync().unwrap_err();
    assert_eq!(
        (sync.category, sync.code.as_str()),
        (ErrorCategory::Temporary, "reconnecting")
    );
    assert!(!sync.detail.contains("private-token"), "{}", sync.detail);
    fixture.file("fail-sync", "request_failed");
    assert_eq!(store.sync().unwrap_err().code, "connection-required");
    fixture.file("fail-sync", "session_expired");
    let expired = store.sync().unwrap_err();
    assert_eq!(
        (expired.category, expired.code.as_str()),
        (ErrorCategory::Account, "signin-required")
    );
    // A failed job keeps the job's category and names the code.
    fixture.file("fail-verify", "steam_reconnecting");
    let plan = store
        .plan_install(&InstallRequest {
            game: LAUNCHABLE.into(),
            action: JobAction::Verify,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    assert_eq!(plan.payload["operation"], "verify");
    assert_eq!(
        plan.payload["request"]["installDir"],
        fixture.official_copy().to_str().unwrap()
    );
    let worker = store.job_worker(JobAction::Verify).unwrap();
    let failed = worker
        .run(
            &JobInput {
                id: "job-1".into(),
                game: format!("steam:{LAUNCHABLE}"),
                action: JobAction::Verify,
                payload: plan.payload.clone(),
                progress: JobProgress::default(),
                cancelled: false,
                keep_data: false,
            },
            &mygs_store_contract::testing::RecordedProgress::default(),
            &mygs_store_contract::testing::StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(
        (failed.category, failed.code.as_str()),
        (ErrorCategory::Temporary, "reconnecting")
    );
    // A job given to the wrong worker is refused before the helper runs it.
    let wrong = store
        .job_worker(JobAction::Uninstall)
        .unwrap()
        .run(
            &JobInput {
                id: "job-2".into(),
                game: LAUNCHABLE.into(),
                action: JobAction::Uninstall,
                payload: plan.payload,
                progress: JobProgress::default(),
                cancelled: false,
                keep_data: false,
            },
            &mygs_store_contract::testing::RecordedProgress::default(),
            &mygs_store_contract::testing::StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(wrong.code, "job-mismatch");
}

#[test]
fn uninstalling_the_preferred_mygs_copy_falls_back_to_the_steam_app_copy() {
    use mygs_store_steam::{installation, steam};
    use serde_json::json;

    let fixture = Fixture::new();
    let managed = fixture.location().join("steamapps/common/Fixture440");
    fs::create_dir_all(&managed).unwrap();
    fs::copy(
        fixture
            .official_library()
            .join("steamapps/appmanifest_440.acf"),
        fixture.location().join("steamapps/appmanifest_440.acf"),
    )
    .unwrap();
    fixture.file(
        "installs.json",
        &json!({LAUNCHABLE: {"appId": LAUNCHABLE, "installDir": managed}}).to_string(),
    );
    fixture.file(
        "library.json",
        &json!({"games": [{
            "app_id": LAUNCHABLE, "title": "Fixture", "installed": true,
            "managed": true, "platform": "linux", "install_path": managed,
        }]})
        .to_string(),
    );
    let roots = [fixture.official_library(), fixture.location()];
    let store = fixture.store_with(|facts| facts.roots = roots.to_vec());
    let selected = installation::installation_id(LAUNCHABLE, &managed).unwrap();
    store
        .select_installation(LAUNCHABLE, Some(&selected))
        .unwrap();
    let discover =
        || steam::discover_with_preferences(&roots, &Default::default(), &fixture.root());
    assert_eq!(discover()[0].directory, managed);

    let plan = store
        .plan_install(&InstallRequest {
            game: LAUNCHABLE.into(),
            action: JobAction::Uninstall,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    assert!(matches!(
        run_planned(&store, &plan).unwrap(),
        JobOutcome::Completed(_)
    ));
    assert!(!managed.exists());
    let games = discover();
    assert_eq!(games.len(), 1);
    assert!(games[0].installed);
    assert_eq!(games[0].directory, fixture.official_copy());
}

/// The Steam app's own copy uninstalls: with Steam open the Steam app does it; with
/// Steam closed MyGS removes its folder and manifest and keeps its saves; a payload pointing
/// outside the library is refused.
#[test]
fn a_steam_app_copy_uninstalls_through_steam_or_in_place() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let saves = fixture
        .official_library()
        .join("steamapps/compatdata/440/pfx");
    fs::create_dir_all(&saves).unwrap();
    let manifest = fixture
        .official_library()
        .join("steamapps/appmanifest_440.acf");
    let plan = store
        .plan_install(&InstallRequest {
            game: LAUNCHABLE.into(),
            action: JobAction::Uninstall,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    assert_eq!(plan.payload["operation"], "uninstall");
    assert_eq!(plan.payload["request"]["clientCopy"], true);
    let run = |payload: Value| {
        store.job_worker(JobAction::Uninstall).unwrap().run(
            &JobInput {
                id: "job-uninstall".into(),
                game: format!("steam:{LAUNCHABLE}"),
                action: JobAction::Uninstall,
                payload,
                progress: JobProgress::default(),
                cancelled: false,
                keep_data: false,
            },
            &mygs_store_contract::testing::RecordedProgress::default(),
            &mygs_store_contract::testing::StopSwitch::default(),
        )
    };
    // Steam open: handed to Steam, no file touched. An uninstall MyGS began ends with that: the
    // same build installed again later is not one it began on.
    *fixture.official.lock().unwrap() = Official::Running;
    fixture.file("uninstall-440.json", "{}");
    assert!(matches!(
        run(plan.payload.clone()).unwrap(),
        JobOutcome::Completed(_)
    ));
    assert_eq!(*fixture.handed.lock().unwrap(), ["steam://uninstall/440"]);
    assert!(fixture.official_copy().is_dir() && manifest.is_file());
    assert!(!fixture.root().join("uninstall-440.json").exists());
    // A path outside the library's steamapps/common is refused.
    *fixture.official.lock().unwrap() = Official::Closed;
    let outside = fixture.dir.path().join("official/Fixture440");
    fs::create_dir_all(&outside).unwrap();
    let mut escaped = plan.payload.clone();
    escaped["request"]["installDir"] = serde_json::json!(outside);
    let refused = run(escaped).unwrap_err();
    assert_eq!(
        (refused.category, refused.code.as_str()),
        (ErrorCategory::Conflict, codes::INSTALLATION_CHANGED)
    );
    assert!(outside.is_dir() && fixture.official_copy().is_dir() && manifest.is_file());
    // A running MyGS launch of the copy holds the reader's lease: the removal waits for it.
    let reader =
        mygs_library::content_lease::ContentLease::read(&fixture.root().join("app-440.lock"))
            .unwrap();
    let busy = run(plan.payload.clone()).unwrap_err();
    assert_eq!(
        (busy.category, busy.code.as_str()),
        (ErrorCategory::Conflict, codes::BUSY)
    );
    assert!(fixture.official_copy().is_dir() && manifest.is_file());
    // The reader's lease outlives its value on purpose (it passes to the game): unlock it.
    // SAFETY: the descriptor is the lease's own, open for this call.
    unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&reader), libc::LOCK_UN) };
    drop(reader);
    // Steam closed: Steam's files and the manifest go, saves stay, also one in the game's own
    // folder, and nothing reaches the helper or Steam.
    fs::write(fixture.official_copy().join("one.sav"), "progress").unwrap();
    run(plan.payload).unwrap();
    assert_eq!(fs::read_dir(fixture.official_copy()).unwrap().count(), 1);
    assert_eq!(
        fs::read(fixture.official_copy().join("one.sav")).unwrap(),
        b"progress"
    );
    assert!(!manifest.exists());
    // The folder that stays is no installed game.
    let library = store.library().unwrap();
    assert!(
        !library
            .iter()
            .any(|g| g.id == LAUNCHABLE && g.install == InstallState::Installed)
    );
    assert!(saves.is_dir());
    assert_eq!(fixture.handed.lock().unwrap().len(), 1);
    assert!(!fixture.ops().contains("uninstall"));
}

/// The helper removes the copy MyGS has now, so a job for another folder never reaches it.
#[test]
fn an_uninstall_of_a_folder_mygs_left_does_not_remove_its_copy_elsewhere() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let here = fixture.dir.path().join("now");
    fs::create_dir_all(&here).unwrap();
    // Also when neither can be resolved, as on a drive that is not connected.
    for now in [here, fixture.dir.path().join("not-connected")] {
        let there = now.is_dir();
        let records = serde_json::json!({LAUNCHABLE: {"appId": LAUNCHABLE, "installDir": now}});
        fixture.file("installs.json", &records.to_string());
        let payload = serde_json::json!({"operation": "uninstall", "appId": LAUNCHABLE,
        "request": {"appId": LAUNCHABLE, "installDir": "/before"}, "automatic": false});
        let refused = store.job_worker(JobAction::Uninstall).unwrap().run(
            &JobInput {
                id: "job-left".into(),
                game: format!("steam:{LAUNCHABLE}"),
                action: JobAction::Uninstall,
                payload,
                progress: JobProgress::default(),
                cancelled: false,
                keep_data: false,
            },
            &mygs_store_contract::testing::RecordedProgress::default(),
            &mygs_store_contract::testing::StopSwitch::default(),
        );
        let error = refused.unwrap_err();
        // Internal and without a wait: the job fails, and nothing tries it again by itself.
        assert_eq!(
            (error.category, error.code.as_str(), error.retry_after),
            (ErrorCategory::Internal, codes::INSTALLATION_UNKNOWN, None)
        );
        assert_eq!(
            error.message,
            "This game is in another folder now. Uninstall it again"
        );
        assert!(now.is_dir() == there && !fixture.ops().contains("uninstall"));
    }
}

/// With any MyGS copy of the game (here a pending record), Uninstall stays MyGS's own.
#[test]
fn a_mygs_record_keeps_uninstall_off_the_steam_app_copy() {
    let fixture = Fixture::new();
    fixture.file(
        "installs.json",
        &serde_json::json!({LAUNCHABLE: {"appId": LAUNCHABLE, "installDir": "/elsewhere", "pending": true}})
            .to_string(),
    );
    let store = fixture.store();
    let plan = store.plan_install(&InstallRequest {
        game: LAUNCHABLE.into(),
        action: JobAction::Uninstall,
        location: None,
        languages: vec![],
        platform: None,
        source: None,
    });
    assert!(plan.map_or(true, |plan| plan.payload["request"]["clientCopy"].is_null()));
}

#[test]
fn installs_plan_into_the_chosen_folder_and_refuse_wrong_states() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let request = |game: &str, action| InstallRequest {
        game: game.into(),
        action,
        location: Some(fixture.location()),
        languages: vec!["french".into()],
        platform: None,
        source: None,
    };
    let plan = store
        .plan_install(&request(INSTALLABLE, JobAction::Download))
        .unwrap();
    assert_eq!(plan.title.as_deref(), Some("Portal 2"));
    assert_eq!(plan.languages, ["french"]);
    assert_eq!(plan.download_bytes, Some(4096));
    let folder = fixture.location().join("steamapps/common/620");
    assert_eq!(plan.locations[0].path, folder);
    assert_eq!(
        plan.payload["request"]["installDir"],
        folder.to_str().unwrap()
    );
    assert_eq!(plan.payload["appId"], INSTALLABLE);
    let present = store
        .plan_install(&request(LAUNCHABLE, JobAction::Download))
        .unwrap_err();
    assert_eq!(
        (present.category, present.code.as_str()),
        (ErrorCategory::Conflict, "already-installed")
    );
    let missing = store
        .plan_install(&request(INSTALLABLE, JobAction::Uninstall))
        .unwrap_err();
    assert_eq!(missing.code, "not-installed");
    let import = store
        .plan_install(&request(INSTALLABLE, JobAction::Import))
        .unwrap_err();
    assert_eq!(import.code, "source-required");
    // The official client's copy is Steam's to repair or move.
    for action in [JobAction::Repair, JobAction::Move] {
        let official = store
            .plan_install(&request(LAUNCHABLE, action))
            .unwrap_err();
        assert_eq!(
            (official.category, official.code.as_str()),
            (ErrorCategory::Conflict, codes::CONFLICT),
            "{action:?}"
        );
    }
    let mut relative = request(INSTALLABLE, JobAction::Download);
    relative.location = Some("games".into());
    assert!(!store.plan_install(&relative).unwrap_err().is_unsupported());
}

/// `store.install` plans as `steam.install` did: the game's own language when the request
/// names none, and no plan once Steam support is shutting down.
#[test]
fn installs_plan_like_the_older_steam_install() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let request = InstallRequest {
        game: INSTALLABLE.into(),
        action: JobAction::Download,
        location: Some(fixture.location()),
        languages: vec![],
        platform: None,
        source: None,
    };
    // `steam.install` accepted an app the cached library does not list yet (a paired
    // client's install before the next sync); the plan does too, for downloads only.
    let unlisted = InstallRequest {
        game: "730".into(),
        platform: Some(Platform::Linux),
        ..request.clone()
    };
    let plan = store.plan_install(&unlisted).unwrap();
    assert_eq!(plan.payload["appId"], "730");
    assert_eq!(plan.payload["request"]["platform"], "linux");
    assert!(
        store
            .plan_install(&InstallRequest {
                action: JobAction::Update,
                ..unlisted.clone()
            })
            .unwrap_err()
            .code
            == "game-unknown"
    );
    let plan = store.plan_install(&request).unwrap();
    let view = mygs_store_steam::content::game_view(&fixture.root(), INSTALLABLE).unwrap();
    assert_eq!(
        plan.payload["request"]["language"],
        view["effectiveLanguage"]
    );
    store
        .runtime
        .as_ref()
        .unwrap()
        .block_on(store.service().shutdown());
    let refused = store.plan_install(&request).unwrap_err();
    // The same typed refusal the `steam.install` alias answers.
    let older =
        mygs_store_steam::contract::store_error(&anyhow::anyhow!("Steam support is shutting down"));
    assert_eq!(
        (refused.category, refused.code, refused.message),
        (older.category, older.code, older.message)
    );
}

#[test]
fn a_stored_launch_mode_is_ignored_and_routing_stays_automatic() {
    let fixture = Fixture::new();
    fixture.mygs_copy();
    let store = fixture.store();
    signed_in(&store);
    // An old host-wide choice is never read; only a game's own choice counts.
    for stored in ["hybrid", "standalone", "auto"] {
        fs::write(
            fixture.root().join("launch-policy.json"),
            format!(r#"{{"backend":"{stored}"}}"#),
        )
        .unwrap();
        *fixture.official.lock().unwrap() = Official::Closed;
        let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
        assert_eq!(facts.preferred.as_deref(), Some("standalone"), "{stored}");
        // A busy Steam app asks to close it; a MyGS copy never plays through it.
        *fixture.official.lock().unwrap() = Official::Running;
        let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
        assert_eq!(facts.preferred, None, "{stored}");
    }
}

#[test]
fn routes_follow_the_steam_launch_policy() {
    let fixture = Fixture::new();
    let store = fixture.store();
    // Signed out, no official client: neither route can run.
    let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
    assert_eq!(facts.build.as_deref(), Some("7"));
    let routes: Vec<_> = facts.routes.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(routes, ["standalone", "client"]);
    assert_eq!(codes(&facts.routes[0].blockers), ["signin-required"]);
    assert_eq!(codes(&facts.routes[1].blockers), ["client-required"]);
    assert_eq!(facts.preferred, None);
    let refused = store.recipe(&launch("standalone")).unwrap_err();
    assert_eq!(
        (refused.category, refused.code.as_str()),
        (ErrorCategory::Account, "signin-required")
    );

    signed_in(&store);
    let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
    assert!(facts.routes[0].available());
    assert_eq!(codes(&facts.routes[1].blockers), ["client-required"]);
    // A Steam-app copy needs the Steam app unless the owner chooses standalone.
    assert_eq!(facts.preferred, None);
    let recipe = store.recipe(&launch("standalone")).unwrap();
    assert_eq!(recipe.executable, fixture.official_copy().join("game.sh"));
    assert_eq!(recipe.environment["SteamAppId"], LAUNCHABLE);
    assert_eq!(recipe.environment["MYGS_STEAM_BACKEND"], "standalone");
    assert_eq!(
        recipe.environment["MYGS_STEAM_INSTALL_PATH"],
        fixture.official_copy().to_str().unwrap()
    );

    // The official client runs: standalone needs it closed, the client route is preferred.
    *fixture.official.lock().unwrap() = Official::Running;
    let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
    assert_eq!(codes(&facts.routes[0].blockers), ["close-required"]);
    assert!(facts.routes[1].available());
    assert_eq!(facts.preferred.as_deref(), Some("client"));
    let client = store.recipe(&launch("client")).unwrap();
    assert_eq!(client.environment["MYGS_STEAM_BACKEND"], "hybrid");

    // No standalone runtime.
    *fixture.official.lock().unwrap() = Official::Closed;
    fixture
        .runtime_ready
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let facts = store.route_facts(LAUNCHABLE, &[]).unwrap();
    assert_eq!(codes(&facts.routes[0].blockers), ["runtime-required"]);
    let readiness = store.readiness(&launch("standalone")).unwrap();
    assert!(!readiness.ready());
    assert!(
        readiness
            .checks
            .iter()
            .any(|c| c.code == "runtime-required" && !c.passed)
    );
    assert!(store.readiness(&launch("client")).unwrap().ready());
}

#[test]
fn getting_a_game_ready_is_done_not_now_or_stopped() {
    use mygs_store_contract::testing::StopSwitch;
    let fixture = Fixture::new();
    let store = fixture.store();
    let go = StopSwitch::default();
    // Signed out: the account session is not ready.
    let signed_out = store.get_ready(None, &go).unwrap_err();
    assert_eq!(
        (signed_out.category, signed_out.code.as_str()),
        (ErrorCategory::Account, "signin-required")
    );
    signed_in(&store);
    // A stop that is already set starts nothing.
    let stopped = store
        .get_ready(Some(LAUNCHABLE), &StopSwitch::on())
        .unwrap_err();
    assert_eq!(stopped.category, ErrorCategory::Cancelled);
    // Beside the official client nothing is warmed now: the host asks again later, so
    // the game is not written off for the rest of the host's run.
    *fixture.official.lock().unwrap() = Official::Running;
    let not_now = store.get_ready(Some(LAUNCHABLE), &go).unwrap_err();
    assert_eq!(
        (not_now.category, not_now.code.as_str()),
        (ErrorCategory::Conflict, "busy")
    );
    // A game that is not installed has nothing to warm: done.
    *fixture.official.lock().unwrap() = Official::Closed;
    store.get_ready(Some(INSTALLABLE), &go).unwrap();
    // The host keeps no such game ready, nor one that is not in the library.
    assert!(!store.prepares(INSTALLABLE) && !store.prepares("999999"));
}

#[test]
fn readiness_names_a_busy_or_incomplete_installation() {
    use std::os::fd::AsRawFd;
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    assert!(store.readiness(&launch("standalone")).unwrap().ready());
    let lock = fs::File::create(fixture.root().join("app-440.lock")).unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let failed = |readiness: Readiness| -> Vec<String> {
        readiness
            .checks
            .into_iter()
            .filter(|c| !c.passed)
            .map(|c| c.code)
            .collect()
    };
    assert_eq!(
        failed(store.readiness(&launch("standalone")).unwrap()),
        ["busy"]
    );
    drop(lock);
    // Steam has an update pending for the copy (StateFlags 6): it stays installed,
    // and the launch waits for the update.
    fixture.write_manifest("6");
    assert_eq!(
        failed(store.readiness(&launch("standalone")).unwrap()),
        ["update-required"]
    );
    // No Steam app to apply it: the client route waits for the update too.
    assert_eq!(
        failed(store.readiness(&launch("client")).unwrap()),
        ["update-required"]
    );
    // The Steam app applies the update when it starts the game.
    *fixture.official.lock().unwrap() = Official::Closed;
    assert!(store.readiness(&launch("client")).unwrap().ready());
    assert_eq!(
        store
            .route_facts(LAUNCHABLE, &[])
            .unwrap()
            .preferred
            .as_deref(),
        Some("client")
    );
    assert_eq!(
        failed(store.readiness(&launch("standalone")).unwrap()),
        ["update-required"]
    );
    fixture.write_manifest("2");
    assert_eq!(
        failed(store.readiness(&launch("standalone")).unwrap()),
        ["not-installed"]
    );
}

#[test]
fn route_evidence_reads_only_this_build() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let record = |build: &str, launch: Evidence, at| EvidenceRecord {
        game: LAUNCHABLE.into(),
        build: Some(build.into()),
        route: "standalone".into(),
        launch,
        failure: None,
        cloud: Evidence::Unknown,
        online: Evidence::Unknown,
        anti_cheat: Evidence::Unknown,
        at,
    };
    let facts = store
        .route_facts(
            LAUNCHABLE,
            &[
                record("7", Evidence::Working, 1),
                record("8", Evidence::Unsupported, 2),
            ],
        )
        .unwrap();
    assert_eq!(facts.routes[0].evidence.launch, Evidence::Working);
    assert_eq!(facts.routes[1].evidence, RouteEvidence::default());
}

fn binding(account: &str, root: &Path) -> CloudBinding {
    CloudBinding {
        backend: CloudBackend::Standalone,
        app_id: 440,
        steam_id: account.into(),
        content_path: root.join("official/steamapps/common/Fixture440"),
        home: root.join("home"),
        platform: CloudPlatform::LinuxNative,
        compat_data_path: None,
    }
}

#[test]
fn cloud_reads_the_journal_and_names_another_account() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    // No record of any sync: nothing shows that the saves are in the cloud.
    assert_eq!(
        store.cloud(LAUNCHABLE, CloudRequest::State).unwrap(),
        CloudState::NotTracked
    );
    // Nothing recorded to resolve: the state stays as it is.
    assert_eq!(
        store
            .cloud(LAUNCHABLE, CloudRequest::Resolve(CloudChoice::Local))
            .unwrap(),
        CloudState::Synced { at: None }
    );
    // Progress of another account waiting for upload.
    journal
        .mark(
            &binding(OTHER_ID, fixture.dir.path()),
            CloudStatus {
                state: SteamCloud::PendingUpload,
                reason: None,
            },
        )
        .unwrap();
    let state = store.cloud(LAUNCHABLE, CloudRequest::State).unwrap();
    let CloudState::Conflict { other_account, .. } = &state else {
        panic!("{state:?}")
    };
    assert_eq!(other_account.as_deref(), Some("Steam account …5730"));
    // Only that account can resolve it.
    let other = store
        .cloud(LAUNCHABLE, CloudRequest::Resolve(CloudChoice::Remote))
        .unwrap_err();
    assert_eq!(
        (other.category, other.code.as_str()),
        (ErrorCategory::Account, "signin-required")
    );
    assert_eq!(
        other.message,
        "Sign in to Steam account …5730 to resolve its Cloud progress"
    );
    // This account's own conflict.
    journal
        .mark(
            &binding(STEAM_ID, fixture.dir.path()),
            CloudStatus {
                state: SteamCloud::Conflict,
                reason: Some("versions_diverged".into()),
            },
        )
        .unwrap();
    assert!(matches!(
        store
            .cloud(LAUNCHABLE, CloudRequest::DownloadBeforeLaunch)
            .unwrap(),
        CloudState::Conflict {
            other_account: None,
            ..
        }
    ));
    let missing = store.cloud("999999", CloudRequest::State).unwrap_err();
    assert_eq!(missing.code, "game-unknown");
}

/// The game's own Windows environment with a save written now; answers the save.
fn windows_save(fixture: &Fixture) -> PathBuf {
    let config = fixture.root().parent().unwrap().to_path_buf();
    let environments =
        mygs_runners::EnvironmentStore::new(config.clone(), fixture.dir.path().join("data"));
    let id = format!("steam-account-{STEAM_ID}-{LAUNCHABLE}");
    let prefix = environments
        .create(&id, mygs_runners::WindowsArch::Win64)
        .unwrap()
        .prefix;
    mygs_runners::update_game_settings(&config, &record_game_id(440), |settings| {
        settings.environment_id = Some(id.clone());
        Ok(())
    })
    .unwrap();
    let save = prefix.join("drive_c/users/steamuser/AppData/Roaming/Game/save.dat");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::write(&save, b"progress").unwrap();
    save
}

/// A Steam Cloud sync confirmed now that holds `files` (name, content), hashes in upper case.
fn confirmed_sync(fixture: &Fixture, account: &str, files: &[(&str, &[u8])]) -> SyncRecord {
    use mygs_library::cloud_record::{CloudFile, Direction, Sides};
    use sha1::{Digest, Sha1};
    let files: Vec<_> = files
        .iter()
        .map(|(name, content)| CloudFile {
            name: (*name).into(),
            size: content.len() as u64,
            sha1: format!("{:X}", Sha1::digest(content)),
        })
        .collect();
    let sides = Sides {
        remote_version: "1".into(),
        local: files.clone(),
        remote: files,
        ..Default::default()
    };
    let record = SyncRecord::confirmed(
        "steam",
        "steam:440",
        account,
        &sides,
        Direction::Upload,
        None,
    );
    records_at(&fixture.root())
        .confirm(&record_game_id(440), &record)
        .unwrap();
    record
}

const SAVED: &[(&str, &[u8])] = &[("save.dat", b"progress")];

fn cloud_now(store: &SteamStore) -> CloudState {
    store.cloud(LAUNCHABLE, CloudRequest::State).unwrap()
}

#[test]
fn cloud_says_not_tracked_for_saves_that_never_synced() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    windows_save(&fixture);
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
    // A sync that found nothing on either side holds none of the saves.
    confirmed_sync(&fixture, STEAM_ID, &[]);
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_says_not_tracked_when_steam_has_no_cloud_or_it_is_off() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    windows_save(&fixture);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    for reason in [Some("cloud_unsupported".to_owned()), None] {
        journal
            .mark(
                &binding(STEAM_ID, fixture.dir.path()),
                CloudStatus {
                    state: SteamCloud::Disabled,
                    reason,
                },
            )
            .unwrap();
        assert_eq!(cloud_now(&store), CloudState::NotTracked);
    }
}

#[test]
fn cloud_does_not_trust_a_sync_of_other_contents() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    // Synced, then played with Cloud off, which leaves no journal entry. Same size, and the
    // sync looks later than the save: only the contents tell (a clock that was ahead).
    let save = windows_save(&fixture);
    fs::write(&save, b"PROGRESS").unwrap();
    let mut record = confirmed_sync(&fixture, STEAM_ID, SAVED);
    record.confirmed += 100_000;
    records_at(&fixture.root())
        .confirm(&record_game_id(440), &record)
        .unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
    // An old modification time changes nothing.
    fs::File::options()
        .write(true)
        .open(&save)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
    // A journal entry that still says up to date is no proof either.
    SaveJournal::new(fixture.root().join("cloud-journal"))
        .mark(
            &binding(STEAM_ID, fixture.dir.path()),
            CloudStatus {
                state: SteamCloud::UpToDate,
                reason: None,
            },
        )
        .unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_does_not_trust_a_sync_that_covers_only_some_files() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    // The save is older than the sync, which holds the settings only.
    let save = windows_save(&fixture);
    fs::write(save.with_file_name("settings.ini"), b"volume=3").unwrap();
    confirmed_sync(&fixture, STEAM_ID, &[("settings.ini", b"volume=3")]);
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_does_not_answer_synced_without_a_user_folder() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let save = windows_save(&fixture);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    fs::remove_dir_all(save.ancestors().nth(4).unwrap()).unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

/// Plain Wine names the user folder after the login: without `steamuser` there is still
/// something to lose.
#[test]
fn cloud_checks_every_user_folder_of_the_setup() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let save = windows_save(&fixture);
    let record = confirmed_sync(&fixture, STEAM_ID, SAVED);
    let synced = CloudState::Synced {
        at: Some(record.confirmed),
    };
    let steamuser = save.ancestors().nth(4).unwrap().to_path_buf();
    let login = steamuser.with_file_name("ali");
    // umu's link to it is no second folder.
    std::os::unix::fs::symlink("steamuser", &login).unwrap();
    assert_eq!(cloud_now(&store), synced);
    fs::remove_file(&login).unwrap();
    // Beside a covered `steamuser`.
    fs::create_dir_all(&login).unwrap();
    fs::write(login.join("slot2.sav"), b"only here").unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
    // Alone, covered and not.
    fs::remove_dir_all(&login).unwrap();
    fs::rename(&steamuser, &login).unwrap();
    assert_eq!(cloud_now(&store), synced);
    fs::write(login.join("slot2.sav"), b"only here").unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
    fs::remove_file(login.join("slot2.sav")).unwrap();
    // Public is no player; a listing that fails is no proof.
    let public = steamuser.with_file_name("Public");
    fs::create_dir_all(&public).unwrap();
    fs::write(public.join("shared"), b"anything").unwrap();
    assert_eq!(cloud_now(&store), synced);
    let users = steamuser.parent().unwrap();
    fs::remove_dir_all(users).unwrap();
    fs::write(users, b"damaged").unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_never_skips_a_folder_for_its_name() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let save = windows_save(&fixture);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    for folder in ["Cache", "logs", "Temp"] {
        let folder = save.with_file_name(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("slot"), b"other").unwrap();
        assert_eq!(cloud_now(&store), CloudState::NotTracked, "{folder:?}");
        fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn cloud_does_not_answer_synced_without_an_environment_to_check() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_does_not_trust_a_sync_before_an_offline_play() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    windows_save(&fixture);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    records_at(&fixture.root())
        .mark_local_newer("steam", STEAM_ID, &record_game_id(440))
        .unwrap();
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn cloud_says_synced_when_it_holds_every_file() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let mut record = confirmed_sync(&fixture, STEAM_ID, SAVED);
    // The sync is older than the save file: times do not count.
    record.confirmed -= 100_000;
    records_at(&fixture.root())
        .confirm(&record_game_id(440), &record)
        .unwrap();
    let save = windows_save(&fixture);
    // Nothing to lose in an empty file, a link or Windows' own temporary folder.
    fs::write(save.with_file_name("empty"), b"").unwrap();
    let outside = fixture.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("mine"), b"elsewhere").unwrap();
    std::os::unix::fs::symlink(&outside, save.with_file_name("link")).unwrap();
    let user = save.ancestors().nth(4).unwrap();
    assert!(user.ends_with("steamuser"));
    fs::create_dir_all(user.join("AppData/Local/Temp")).unwrap();
    fs::write(user.join("AppData/Local/Temp/x.tmp"), b"scratch").unwrap();
    let at = Some(record.confirmed);
    assert_eq!(cloud_now(&store), CloudState::Synced { at });
    // Signing out does not take the saves out of the cloud.
    store.sign_out().unwrap();
    assert_eq!(cloud_now(&store), CloudState::Synced { at });
}

#[test]
fn cloud_counts_every_unfinished_sync_of_another_account_as_not_uploaded() {
    let fixture = Fixture::new();
    let store = fixture.store();
    windows_save(&fixture);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    for signed_out in [true, false] {
        if !signed_out {
            signed_in(&store);
        }
        for state in [
            SteamCloud::PendingUpload,
            SteamCloud::Conflict,
            SteamCloud::Syncing,
            SteamCloud::Failed,
            SteamCloud::Unavailable,
        ] {
            journal
                .mark(
                    &binding(OTHER_ID, fixture.dir.path()),
                    CloudStatus {
                        state,
                        reason: None,
                    },
                )
                .unwrap();
            assert!(
                matches!(
                    cloud_now(&store),
                    CloudState::Conflict {
                        other_account: Some(_),
                        ..
                    }
                ),
                "{state:?}, signed out: {signed_out}"
            );
        }
    }
}

#[test]
fn cloud_sees_an_old_local_only_entry_the_summaries_leave_out() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    windows_save(&fixture);
    confirmed_sync(&fixture, STEAM_ID, SAVED);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    let mine = binding(STEAM_ID, fixture.dir.path());
    journal
        .mark(
            &mine,
            CloudStatus {
                state: SteamCloud::PendingUpload,
                reason: None,
            },
        )
        .unwrap();
    let path = fixture
        .root()
        .join(format!("cloud-journal/{STEAM_ID}/440.json"));
    let mut entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    entry["phase"] = "local_only".into();
    fs::write(&path, entry.to_string()).unwrap();
    assert!(journal.summaries(STEAM_ID).unwrap().is_empty());
    assert!(journal.all_summaries().unwrap().is_empty());
    assert_eq!(cloud_now(&store), CloudState::NotTracked);
}

#[test]
fn steam_pages_carry_installation_selection_language_and_owner_actions() {
    use mygs_page::{Kind, Surface, Tab, validate::find};
    use serde_json::json;

    struct Runtime(std::sync::Mutex<Value>);
    impl mygs_store_steam::RuntimeTools for Runtime {
        fn status(&self) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + '_>> {
            panic!("describing a page must not reattach setup")
        }
        fn page_status(&self) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + '_>> {
            let status = self.0.lock().unwrap().clone();
            Box::pin(async { status })
        }
        fn setup(
            &self,
        ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send + '_>> {
            panic!("describing a page must not start setup")
        }
        fn pause(
            &self,
        ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send + '_>> {
            panic!("describing a page must not pause setup")
        }
        fn resume(
            &self,
        ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send + '_>> {
            panic!("describing a page must not resume setup")
        }
        fn cancel(
            &self,
        ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send + '_>> {
            panic!("describing a page must not cancel setup")
        }
    }

    let fixture = Fixture::new();
    *fixture.official.lock().unwrap() = Official::Closed;
    let mut library: Value =
        serde_json::from_str(&fs::read_to_string(fixture.root().join("library.json")).unwrap())
            .unwrap();
    library["games"][1]["managed"] = json!(true);
    library["games"][1]["language"] = json!("french");
    library["games"][1]["available_languages"] = json!(["english", "french"]);
    fixture.file("library.json", &library.to_string());
    let second_root = fixture.dir.path().join("second-library");
    fs::create_dir_all(second_root.join("steamapps/common/Fixture440")).unwrap();
    fs::copy(
        fixture
            .official_library()
            .join("steamapps/appmanifest_440.acf"),
        second_root.join("steamapps/appmanifest_440.acf"),
    )
    .unwrap();
    let runtime = Arc::new(Runtime(std::sync::Mutex::new(json!({
        "state":"setup_required", "helperAvailable":true
    }))));
    let store = fixture.store_with(|facts| {
        facts.roots.push(second_root);
        facts.runtime_tools = Some(runtime.clone());
    });
    let library = store.library().unwrap();
    let copies = &library
        .iter()
        .find(|g| g.id == LAUNCHABLE)
        .unwrap()
        .installations;
    assert_eq!(copies.len(), 2);
    let id = &copies[0].id;
    store.select_installation(LAUNCHABLE, Some(id)).unwrap();

    let page = store.extras(Some(LAUNCHABLE)).unwrap();
    let (installations, selected) = find(&page, "installations.selected").unwrap();
    assert_eq!(installations.id, "steam.installations");
    assert_eq!(installations.tab, Some(Tab::Maintenance));
    let Kind::Choice { options, .. } = &selected.kind else {
        panic!("installation choice")
    };
    assert_eq!(
        options
            .iter()
            .map(|option| &option.value)
            .collect::<Vec<_>>(),
        copies.iter().map(|copy| &copy.id).collect::<Vec<_>>()
    );
    assert_eq!(selected.default, json!(id));
    assert!(installations.items.iter().any(|item| matches!(
        &item.kind, Kind::Rows { rows, .. } if rows.len() == copies.len()
    )));
    let serialized = serde_json::to_string(&page).unwrap();
    assert!(!serialized.contains(fixture.dir.path().to_str().unwrap()));
    for value in [json!(copies[1].id), Value::Null] {
        store
            .extra_action(
                Some(LAUNCHABLE),
                "installations.selected",
                json!({"value":value}),
            )
            .unwrap();
        let page = store.extras(Some(LAUNCHABLE)).unwrap();
        assert_eq!(
            find(&page, "installations.selected").unwrap().1.default,
            value
        );
    }
    let (language, choice) = find(&page, "language").unwrap();
    assert_eq!(language.id, "steam.language");
    assert!(language.items.iter().any(|item| matches!(
        &item.kind, Kind::Info { text, .. } if text == "Français"
    )));
    let Kind::Choice { options, .. } = &choice.kind else {
        panic!("language choice")
    };
    assert_eq!(
        options.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
        ["english", "french"]
    );
    let (menu, manage) = find(&page, "open-client").unwrap();
    assert_eq!(menu.surface, Surface::Menu);
    assert!(!manage.remote);
    assert!(menu.items.iter().all(|item| !item.remote));
    assert!(find(&page, "standalone").is_none());

    fixture.file(
        &format!("import-{INSTALLABLE}.json"),
        &json!({
            "version":1, "appId":INSTALLABLE, "sourceDir":fixture.import_source(),
            "destinationLibrary":fixture.location(), "phase":"copying"
        })
        .to_string(),
    );
    let recovery = store.extras(Some(INSTALLABLE)).unwrap();
    let (_, discard) = find(&recovery, "import.discard").unwrap();
    assert!(matches!(
        &discard.kind,
        Kind::Button {
            confirm: Some(_),
            ..
        }
    ));
    let (_, import) = find(&recovery, "store.import").unwrap();
    assert!(!import.remote);
    assert!(matches!(
        import.kind,
        Kind::Button {
            job: false,
            launch: false,
            ..
        }
    ));

    let plan = store
        .plan_install(&InstallRequest {
            game: INSTALLABLE.into(),
            action: JobAction::Import,
            source: None,
            location: None,
            languages: vec![],
            platform: None,
        })
        .unwrap();
    assert_eq!(
        plan.payload["request"]["sourceDir"],
        json!(fixture.import_source())
    );
    assert_eq!(
        plan.payload["request"]["destinationLibrary"],
        json!(fixture.location())
    );

    let global = store.extras(None).unwrap();
    let tool_buttons = |page: &mygs_page::Description| {
        let tool = page
            .sections
            .iter()
            .find(|section| section.id == "steam.tool")
            .unwrap();
        tool.items
            .iter()
            .filter(|item| matches!(item.kind, Kind::Button { .. }))
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    };
    assert!(matches!(
        &find(&global, "runtime.status").unwrap().1.kind,
        Kind::Info { text, .. } if text == "Setup required"
    ));
    assert_eq!(tool_buttons(&global), ["runtime.setup"]);
    for (state, job, expected) in [
        ("ready", "completed", vec![]),
        ("setup_required", "failed", vec!["runtime.setup"]),
        (
            "setting_up",
            "paused",
            vec!["runtime.resume", "runtime.cancel"],
        ),
        (
            "setting_up",
            "running",
            vec!["runtime.pause", "runtime.cancel"],
        ),
    ] {
        *runtime.0.lock().unwrap() =
            json!({"state":state,"helperAvailable":true,"job":{"state":job}});
        assert_eq!(tool_buttons(&store.extras(None).unwrap()), expected);
    }
    // Accounts offers no official Steam choice and no host-wide launch mode.
    assert!(find(&global, "sign_in.alternative").is_none());
    assert!(find(&global, "steam.launch_mode").is_none());
    assert!(global.sections.iter().all(|s| s.surface != Surface::Menu));
}

#[test]
fn steam_menu_offers_only_eligible_launch_actions() {
    use mygs_page::{Kind, validate::find};

    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    let mine = binding(STEAM_ID, fixture.dir.path());
    let assert_menu = |standalone, expected: &[&str]| {
        let page = store.extras(Some(LAUNCHABLE)).unwrap();
        assert_eq!(find(&page, "standalone").is_some(), standalone);
        for id in [
            "cloud-retry",
            "cloud-local",
            "cloud-use-local",
            "cloud-use-remote",
        ] {
            for (action, available) in [
                // A Steam-app copy's own route is the Steam app, which owns its progress.
                (id.to_owned(), false),
                (
                    format!("standalone-{id}"),
                    standalone && expected.contains(&id),
                ),
            ] {
                let item = find(&page, &action).map(|(_, item)| item);
                assert_eq!(item.is_some(), available, "{action}");
                if let Some(item) = item {
                    assert!(!item.remote, "{action}");
                    assert!(matches!(item.kind, Kind::Button { launch: true, .. }));
                }
            }
        }
    };

    assert_menu(true, &[]);
    for (state, expected) in [
        (SteamCloud::Disabled, &[][..]),
        (SteamCloud::Failed, &["cloud-retry", "cloud-local"][..]),
        (SteamCloud::Unavailable, &["cloud-retry", "cloud-local"][..]),
        (
            SteamCloud::Conflict,
            &["cloud-use-local", "cloud-use-remote"][..],
        ),
    ] {
        journal
            .mark(
                &mine,
                CloudStatus {
                    state,
                    reason: None,
                },
            )
            .unwrap();
        assert_menu(true, expected);
    }
    *fixture.official.lock().unwrap() = Official::Running;
    assert_menu(false, &[]);
}

/// Every path under `root` with its size and modification time.
fn snapshot(root: &Path) -> Vec<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let meta = entry.path().symlink_metadata().unwrap();
            if meta.is_dir() {
                stack.push(entry.path());
            }
            out.push((entry.path(), meta.len(), meta.modified().ok()));
        }
    }
    out.sort();
    out
}

#[test]
fn cloud_recovery_waits_for_host_admission() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    let mine = binding(STEAM_ID, fixture.dir.path());
    let refused = |request| {
        let before = snapshot(fixture.dir.path());
        let error = store.cloud(LAUNCHABLE, request).unwrap_err();
        assert_eq!(
            (error.category, error.code.as_str()),
            (ErrorCategory::Conflict, "busy"),
            "{request:?}"
        );
        // No installation lease, core, coordinator call or journal change happened.
        assert_eq!(snapshot(fixture.dir.path()), before, "{request:?}");
    };
    journal
        .mark(
            &mine,
            CloudStatus {
                state: SteamCloud::PendingUpload,
                reason: None,
            },
        )
        .unwrap();
    assert_eq!(
        store.cloud(LAUNCHABLE, CloudRequest::State).unwrap(),
        CloudState::LocalNewer
    );
    refused(CloudRequest::UploadAfterExit);
    journal
        .mark(
            &mine,
            CloudStatus {
                state: SteamCloud::Conflict,
                reason: Some("versions_diverged".into()),
            },
        )
        .unwrap();
    refused(CloudRequest::Resolve(CloudChoice::Local));
    refused(CloudRequest::Resolve(CloudChoice::Remote));
}

#[test]
fn runtime_actions_refuse_without_the_host_runtime() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
    let watched = [
        mygs_store_steam::default_root().unwrap(),
        home.join(".local/share/mygs"),
        home.join(".config/mygs"),
    ];
    let state = || {
        watched
            .iter()
            .map(|path| fs::metadata(path).ok().and_then(|m| m.modified().ok()))
            .collect::<Vec<_>>()
    };
    let before = state();
    for action in [
        "runtime.setup",
        "runtime.status",
        "runtime.pause",
        "runtime.resume",
        "runtime.cancel",
    ] {
        let error = store.extra_action(None, action, Value::Null).unwrap_err();
        assert_eq!(
            (error.category, error.code.as_str()),
            (ErrorCategory::Conflict, "runtime-required"),
            "{action}"
        );
    }
    assert_eq!(state(), before, "the owner's MyGS folders changed");
}

/// A Windows copy in Steam's own prefix, launched through an explicit owner recipe.
fn windows_fixture(fixture: &Fixture) -> serde_json::Map<String, Value> {
    let copy = fixture
        .official_library()
        .join("steamapps/common/Fixture450");
    fs::create_dir_all(&copy).unwrap();
    fs::write(copy.join("game.exe"), b"fixture").unwrap();
    fs::write(
        fixture.official_library().join("steamapps/appmanifest_450.acf"),
        r#""AppState" { "appid" "450" "name" "Windows" "StateFlags" "4" "installdir" "Fixture450" "buildid" "9" "InstalledDepots" { "451" { "manifest" "123" } } }"#,
    )
    .unwrap();
    let tool = fixture.dir.path().join("tools/proton");
    fs::create_dir_all(tool.parent().unwrap()).unwrap();
    fs::write(&tool, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let prefix = fixture.official_library().join("steamapps/compatdata/450");
    fs::create_dir_all(&prefix).unwrap();
    let path = fixture.root().join("library.json");
    let mut library: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    library["games"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "app_id": "450", "title": "Windows Game", "installed": true, "managed": false,
            "install_path": copy, "platform": "windows", "version": "9", "available_version": "9",
            "launch_readiness": "ready"
        }));
    fs::write(&path, library.to_string()).unwrap();
    serde_json::json!({"450": {
        "executable": tool, "cwd": copy,
        "args": ["waitforexitandrun", copy.join("game.exe")],
        "env": {"STEAM_COMPAT_DATA_PATH": prefix}
    }})
    .as_object()
    .unwrap()
    .clone()
}

#[test]
fn a_steam_prefix_game_needs_the_hosts_progress_facts() {
    use mygs_store_steam::ProgressFacts;
    use mygs_store_steam::progress::Location;
    let fixture = Fixture::new();
    let recipes = windows_fixture(&fixture);
    *fixture.official.lock().unwrap() = Official::Closed;
    let windows = |route: &str| LaunchRequest {
        game: "450".into(),
        route: route.into(),
        offline: false,
        runtime_retry: None,
    };
    // Without the host's progress facts.
    let store = fixture.store_with(|facts| facts.recipes = recipes.clone());
    signed_in(&store);
    let facts = store.route_facts("450", &[]).unwrap();
    assert_eq!(facts.preferred, None);
    assert_eq!(codes(&facts.routes[0].blockers), ["progress-unknown"]);
    assert!(facts.routes[1].available());
    assert_eq!(
        store.recipe(&windows("standalone")).unwrap_err().code,
        "progress-unknown"
    );
    let client = store.recipe(&windows("client")).unwrap();
    assert_eq!(client.environment["MYGS_STEAM_BACKEND"], "hybrid");
    assert_eq!(client.compatibility_tool.as_deref(), Some("proton"));
    // The game runs in Steam's prefix; Steam lists no preparation of its own.
    assert_eq!(client.prefix, client.progress_location);
    assert!(client.prefix.is_some());
    assert!(client.prepare.is_empty() && !client.played_offline);
    // The host's runtime retry reaches the compatibility attempt: an unknown runner fails.
    let retry = LaunchRequest {
        runtime_retry: Some("contract-no-such-runner".into()),
        ..windows("client")
    };
    let refused = store.recipe(&retry).unwrap_err();
    assert!(!refused.is_unsupported(), "{}", refused.code);
    drop(store);

    // The host reports that the backup does not fit, then that it does.
    let fits = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reader = {
        let (fits, seen) = (fits.clone(), seen.clone());
        Arc::new(
            move |game: &str, install: &mygs_store_steam::progress::Install| {
                seen.lock().unwrap().push(game.to_owned());
                Ok(ProgressFacts {
                    location: Some(Location::SteamPrefix {
                        prefix: install.prefix.clone().unwrap(),
                    }),
                    no_backup_space: !fits.load(std::sync::atomic::Ordering::SeqCst),
                })
            },
        )
    };
    let store = fixture.store_with(|facts| {
        facts.recipes = recipes.clone();
        facts.progress = Some(reader);
    });
    let facts = store.route_facts("450", &[]).unwrap();
    assert_eq!(codes(&facts.routes[0].blockers), ["backup-space"]);
    assert_eq!(facts.preferred.as_deref(), Some("client"));
    fits.store(true, std::sync::atomic::Ordering::SeqCst);
    let facts = store.route_facts("450", &[]).unwrap();
    assert!(facts.routes[0].available());
    // A Steam-app copy stays with the Steam app unless the owner chooses standalone.
    assert_eq!(facts.preferred.as_deref(), Some("client"));
    let recipe = store.recipe(&windows("standalone")).unwrap();
    assert_eq!(recipe.environment["MYGS_STEAM_BACKEND"], "standalone");
    assert_eq!(
        recipe.progress_location,
        Some(fixture.official_library().join("steamapps/compatdata/450"))
    );
    // The host's game id: the library id of `steam:450`.
    assert_eq!(
        seen.lock().unwrap()[0],
        mygs_store_steam::standalone::cloud::record_game_id(450)
    );
}

/// A saved session that is not connected and has nothing for the owner to fix is Steam
/// reconnecting or cooling down: the card says it is waiting.
#[test]
fn a_reconnecting_saved_session_is_waiting_for_steam() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    assert!(!store.account().unwrap().waiting);
    fixture.file("offline", "1");
    let account = store.account().unwrap();
    assert_eq!(account.state, AccountState::Offline);
    assert!(account.waiting);
    fixture.file("needs-sign-in", "1");
    assert!(!store.account().unwrap().waiting);
}

/// A job that fails while Steam reconnects retries when the next reconnect may start, not
/// on the job's short backoff.
#[test]
fn a_job_failing_while_steam_reconnects_waits_for_the_next_reconnect() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    fixture.file("offline", "1");
    fixture.file("fail-verify", "steam_reconnecting");
    let plan = store
        .plan_install(&InstallRequest {
            game: LAUNCHABLE.into(),
            action: JobAction::Verify,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    let failed = run_planned(&store, &plan).unwrap_err();
    assert_eq!(failed.code, "reconnecting");
    // The job's reconnect attempt failed: the next one is the first backoff (30 s).
    let wait = failed.retry_after.expect("the next reconnect");
    assert!((20..=40).contains(&wait), "{wait}");
}

/// A saved session whose account notice changed needs the owner (Connect on the card), and
/// accepting the notice again keeps the saved session: no new sign-in starts.
#[test]
fn a_changed_notice_on_a_saved_session_is_accepted_without_signing_in_again() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    fs::remove_file(fixture.root().join("consent-ok")).unwrap();
    fixture.file("consent-changed", "1");
    fixture.file("offline", "1");
    let account = store.account().unwrap();
    assert_eq!(account.state, AccountState::Expired);
    assert!(account.message.is_some_and(|m| m.contains("notice")));
    assert_eq!(step(&store, SignInInput::Start).kind(), "notice");
    let before = fixture.ops().matches("login.start").count();
    let done = step(
        &store,
        SignInInput::Accept {
            version: "steam-auth-v1".into(),
        },
    );
    assert_eq!(done.kind(), "done");
    assert_eq!(fixture.ops().matches("login.start").count(), before);
    assert!(fixture.root().join("session.json").exists());
    // A saved session that still needs a fresh sign-in signs in after the notice.
    fixture.file("needs-sign-in", "1");
    fs::remove_file(fixture.root().join("consent-ok")).unwrap();
    fixture.file("consent-changed", "1");
    assert_eq!(step(&store, SignInInput::Start).kind(), "notice");
    assert_eq!(
        step(
            &store,
            SignInInput::Accept {
                version: "steam-auth-v1".into(),
            },
        )
        .kind(),
        "choose"
    );
}

fn run_planned(store: &SteamStore, plan: &InstallPlan) -> StoreResult<JobOutcome> {
    store.job_worker(plan.action).unwrap().run(
        &JobInput {
            id: format!("job-{:?}", plan.action),
            game: format!("steam:{}", plan.game),
            action: plan.action,
            payload: plan.payload.clone(),
            progress: JobProgress::default(),
            cancelled: false,
            keep_data: false,
        },
        &mygs_store_contract::testing::RecordedProgress::default(),
        &mygs_store_contract::testing::StopSwitch::default(),
    )
}

#[test]
fn steam_move_preserves_pending_cloud_work_for_its_source_copy() {
    use mygs_store_steam::standalone::cloud::{
        CloudBackend, CloudBinding, CloudPlatform, SaveJournal,
    };
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let mut request = InstallRequest {
        game: INSTALLABLE.into(),
        action: JobAction::Download,
        location: Some(fixture.location()),
        languages: vec![],
        platform: None,
        source: None,
    };
    run_planned(&store, &store.plan_install(&request).unwrap()).unwrap();
    let source = fixture.location().join("steamapps/common/620");
    request.action = JobAction::Move;
    request.location = Some(fixture.dir.path().join("moved"));
    let plan = store.plan_install(&request).unwrap();

    let journal = SaveJournal::new(fixture.root().join("cloud-journal"));
    let binding = CloudBinding {
        backend: CloudBackend::Standalone,
        app_id: 620,
        steam_id: "76561198000000000".into(),
        content_path: source.clone(),
        home: fixture.dir.path().join("home"),
        platform: CloudPlatform::LinuxNative,
        compat_data_path: None,
    };
    journal.mark_pending(&binding).unwrap();
    assert!(
        run_planned(&store, &plan).is_err(),
        "pending work appeared after planning"
    );
    assert!(source.join("game.sh").is_file());
    assert!(journal.load(&binding).unwrap().is_some());
    assert!(store.plan_install(&request).is_err());

    journal.clear(&binding).unwrap();
    run_planned(&store, &plan).unwrap();
    assert!(!source.exists());
}

/// Repair runs the helper's repair on the MyGS copy; Move checks the destination before
/// anything moves, then the helper moves the folder and its ACF, and the library follows.
#[test]
fn repair_and_move_go_through_the_helper_and_refuse_bad_folders() {
    let fixture = Fixture::new();
    let store = fixture.store();
    signed_in(&store);
    let ask = |action: JobAction, location: Option<PathBuf>| InstallRequest {
        game: INSTALLABLE.into(),
        action,
        location,
        languages: vec![],
        platform: None,
        source: None,
    };
    let download = store
        .plan_install(&ask(JobAction::Download, Some(fixture.location())))
        .unwrap();
    run_planned(&store, &download).unwrap();
    let folder = fixture.location().join("steamapps/common/620");
    assert!(folder.join("game.sh").is_file());

    let marker = fixture.root().join("install-scripts/620.json");
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, b"completion marker").unwrap();
    let repair = store.plan_install(&ask(JobAction::Repair, None)).unwrap();
    assert!(
        marker.is_file(),
        "planning alone must keep the completion marker"
    );
    assert_eq!(repair.payload["operation"], "repair");
    run_planned(&store, &repair).unwrap();
    assert!(
        !marker.exists(),
        "a completed repair invalidates the marker"
    );
    assert!(fixture.ops().lines().any(|op| op == "repair"));

    fs::create_dir_all(folder.join("inside")).unwrap();
    for bad in [folder.join("inside"), fixture.location()] {
        let refused = store
            .plan_install(&ask(JobAction::Move, Some(bad)))
            .unwrap_err();
        assert_eq!(refused.code, codes::INVALID_REQUEST);
    }
    fs::remove_dir(folder.join("inside")).unwrap();
    let missing = store.plan_install(&ask(JobAction::Move, None)).unwrap_err();
    assert_eq!(missing.code, codes::INVALID_REQUEST);
    assert!(!fixture.ops().lines().any(|op| op == "move"));

    let destination = fixture.dir.path().join("games2");
    let moving = store
        .plan_install(&ask(JobAction::Move, Some(destination.clone())))
        .unwrap();
    let target = destination
        .canonicalize()
        .unwrap_or_else(|_| fixture.dir.path().canonicalize().unwrap().join("games2"))
        .join("steamapps/common/620");
    assert_eq!(
        moving.payload["request"]["targetDir"],
        target.to_str().unwrap()
    );
    assert_eq!(moving.payload["request"]["moveBytes"], 0);
    run_planned(&store, &moving).unwrap();
    assert!(target.join("game.sh").is_file() && !folder.exists());
    assert!(
        target
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("appmanifest_620.acf")
            .is_file()
    );
    let moved = store.library().unwrap();
    let game = moved.iter().find(|g| g.id == INSTALLABLE).unwrap();
    assert_eq!(game.install, InstallState::Installed);
}

/// The host runs Steam jobs through `SteamService::transfer`, not the contract worker: a
/// Steam-app copy's uninstall must take the same in-place or hand-over path there, never the
/// helper (which refused it with "not managed by MyGS" on the owner's PC).
#[test]
fn the_host_steam_worker_uninstalls_a_steam_app_copy() {
    let fixture = Fixture::new();
    let plan = fixture
        .store()
        .plan_install(&InstallRequest {
            game: LAUNCHABLE.into(),
            action: JobAction::Uninstall,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    let manifest = fixture
        .official_library()
        .join("steamapps/appmanifest_440.acf");
    // The helper is never started: a missing program would fail the job.
    let service =
        mygs_store_steam::SteamService::new(fixture.root(), fixture.dir.path().join("no-helper"))
            .unwrap();
    let (official, handed) = (fixture.official.clone(), fixture.handed.clone());
    service.set_client_copy_facts((
        Arc::new(move || *official.lock().unwrap()),
        Arc::new(move |url: &str| {
            handed.lock().unwrap().push(url.to_owned());
            Ok(())
        }),
    ));
    let record = mygs_downloads::JobRecord {
        id: "job-uninstall".into(),
        kind: mygs_downloads::JobKind::Uninstall,
        store: "steam".into(),
        game_id: Some(format!("steam:{LAUNCHABLE}")),
        title: None,
        cover: None,
        created: 0,
        updated: 0,
        order: 0,
        phase: mygs_downloads::JobPhase::Running,
        status: String::new(),
        progress: Default::default(),
        last_error: None,
        last_error_code: None,
        last_error_input: None,
        history: vec![],
        payload: plan.payload.clone(),
        stage: None,
        extension: None,
        step: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let run = || {
        let (progress, _) = tokio::sync::watch::channel(Default::default());
        let (_stop, stop) = tokio::sync::watch::channel(false);
        runtime.block_on(service.transfer(&record, progress, stop))
    };
    // Steam open: handed to Steam, nothing removed.
    *fixture.official.lock().unwrap() = Official::Running;
    assert!(matches!(run(), Ok(mygs_downloads::Outcome::Completed(_))));
    assert_eq!(*fixture.handed.lock().unwrap(), ["steam://uninstall/440"]);
    assert!(fixture.official_copy().is_dir() && manifest.is_file());
    // Steam closed: MyGS removes the folder and the manifest in place.
    *fixture.official.lock().unwrap() = Official::Closed;
    assert!(matches!(run(), Ok(mygs_downloads::Outcome::Completed(_))));
    assert!(!fixture.official_copy().exists() && !manifest.exists());
}
