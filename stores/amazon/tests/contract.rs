//! Amazon Games through the store contract: the shared suite and the Amazon mappings, on a
//! scripted nile, an in-memory Secret Service and a temporary data folder. No network,
//! account or game. The ids and titles are made up.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_amazon::{AmazonStore, SessionVault};
use mygs_store_contract::testing::{self, ContractFixture, RecordedProgress, StopSwitch};
use mygs_store_contract::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

mod uninstall;

const ALPHA: &str = "amzn1.adg.product.7a1c0e52-0d6b-4b8e-9a51-000000000001";
const BETA: &str = "amzn1.adg.product.7a1c0e52-0d6b-4b8e-9a51-000000000002";
const FINISH: &str = "https://www.amazon.com/?openid.assoc_handle=amzn_sonic_games_launcher&openid.oa2.authorization_code=fixture-code";

/// A nile stand-in following nile 1.2.0's commands and files: it keeps its state in
/// `$NILE_CONFIG_PATH/nile` (with Amazon's list of an installed build's files), logs to stderr as `LEVEL [NAME]:\t message` and exits 0 after
/// most failures. Every call is appended to `calls.jsonl` beside it. Markers beside it:
/// `nile-fail` (install, update and verify log an error), `early` (install makes the game's
/// folders and fails before the first file), `slow` (install runs for 30 s and
/// writes its pid to `pid`), `refresh` (library sync renews the session file), `next/` (the
/// files of a newer build, which update writes first), `full/` (the build's files, which
/// install writes over what is there), `hold` (a run waits while it is there, with the
/// installed games it read before), `linger` (a run waits after it wrote its record and
/// `recorded`), `import-wait` (an import writes `importing` and waits). It knows no `uninstall`: nile's own
/// would delete changed files.
const NILE: &str = r##"#!/usr/bin/python3
import os,sys,json,time,shutil,hashlib
from pathlib import Path
cfg=Path(os.environ['NILE_CONFIG_PATH'])/'nile'
cfg.mkdir(parents=True,exist_ok=True)
host=Path(sys.argv[0]).resolve().parent
a=sys.argv[1:]
with open(host/'calls.jsonl','a') as f: f.write(json.dumps(a)+'\n')
def log(level,name,msg): print('%s [%s]:\t %s'%(level,name,msg),file=sys.stderr,flush=True)
ALPHA='amzn1.adg.product.7a1c0e52-0d6b-4b8e-9a51-000000000001'
BETA='amzn1.adg.product.7a1c0e52-0d6b-4b8e-9a51-000000000002'
EXE={ALPHA:'Alpha.exe',BETA:'Beta.exe'}
LIB=[{'id':'f1e2d3c4-0001-4a5b-8c9d-alpha0000001','state':'LIVE','product':{'id':ALPHA,'title':'Alpha: Quest™','sku':'SKU-ALPHA-01','productDetail':{'iconUrl':'https://m.media-amazon.com/images/alpha-icon.png','details':{'backgroundUrl1':'https://m.media-amazon.com/images/alpha-bg1.jpg','logoUrl':'http://insecure.example/logo.png'}}}},
     {'id':'f1e2d3c4-0002-4a5b-8c9d-beta00000002','state':'LIVE','product':{'id':BETA,'title':'Beta Racer','sku':'SKU-BETA-02','productDetail':{}}},
     {'id':'f1e2d3c4-0003','state':'LIVE','product':{'id':BETA,'title':'Beta Racer again'}}]
def logged_in(): return (cfg/'current_user.json').exists()
def need_login():
    if not logged_in(): log('ERROR','CLI','User not logged in'); sys.exit(1)
def installed():
    p=cfg/'installed.json'
    return json.loads(p.read_text()) if p.exists() else []
def find(i): return next((g for g in installed() if g['id']==i),None)
def field(i,b):
    n,l=len(b),b''
    while n>127: l+=bytes([n&127|128]); n>>=7
    return bytes([i<<3|2])+l+bytes([n])+b
def listing(d,names):
    out=b''
    for n in names:
        b=(d/n).read_bytes()
        # Sizes stay below 128 here.
        out+=field(2,field(1,n.replace('/','\\').encode())+bytes([24,len(b)])+field(5,bytes([8,0])+field(2,hashlib.sha256(b).digest())))
    header=field(1,bytes([8,0]))
    return len(header).to_bytes(4,'big')+header+field(1,out)
def record(i,path,names=None):
    (cfg/'manifests').mkdir(exist_ok=True)
    if names is not None: (cfg/'manifests'/(i+'.raw')).write_bytes(listing(path,['fuel.json','bin/'+EXE[i],*names]))
    games=[g for g in installed() if g['id']!=i]
    games.append({'id':i,'version':'version-2','path':str(path),'size':2097152})
    (cfg/'installed.json').write_text(json.dumps(games))
def arg(name): return a[a.index('--'+name)+1] if '--'+name in a else None
def positional():
    skip=False
    for x in a[1:]:
        if skip: skip=False; continue
        if x in ('--json','--info','--force'): continue
        if x.startswith('--'): skip=True; continue
        return x
def progress(pct): log('INFO','PROGRESS','= Progress: %.2f %d/2097152, Running for: 00:00:01'%(pct,pct*20971))
def files(d,i):
    (d/'bin').mkdir(parents=True,exist_ok=True)
    (d/'bin'/EXE[i]).write_text('game')
    (d/'fuel.json').write_text(json.dumps({'SchemaVersion':'2','Main':{'Command':'bin\\'+EXE[i],'Args':['-windowed'],'WorkingSubdirOverride':'bin'}}))
cmd=a[0]
# Like nile: the records as they are now are what a run writes back at its end.
old=installed()
if cmd!='import' and (host/'hold').exists() and '--info' not in a:
    installed=lambda: old
    (host/'pid').write_text(str(os.getpid()))
    while (host/'hold').exists(): time.sleep(0.02)
if cmd=='auth' and '--login' in a:
    if logged_in(): log('ERROR','CLI','You are already logged in'); sys.exit(0)
    print(json.dumps({'client_id':'4649585455524553','code_verifier':'fixture-verifier','serial':'FIXTURESERIAL','url':'https://amazon.com/ap/signin?openid.oa2.code_challenge=fixture'}))
elif cmd=='auth' and '--logout' in a:
    if not logged_in(): log('ERROR','AUTH_MANAGER','You are not logged in'); sys.exit(0)
    for p in list(cfg.iterdir()):
        if p.name=='current_user.json' or p.suffix=='.enc': p.unlink()
    log('INFO','AUTH_MANAGER','Successfully deregistered a device')
elif cmd=='register':
    if logged_in(): log('ERROR','CLI','You are already logged in'); sys.exit(0)
    if (arg('code'),arg('code-verifier'),arg('serial'))!=('fixture-code','fixture-verifier','FIXTURESERIAL'):
        log('ERROR','AUTH_MANAGER','Failed to register a device'); sys.exit(0)
    (cfg/'current_user.json').write_text(json.dumps({'name':'tester','user_id':'amzn1.account.FIXTUREUSER'}))
    (cfg/'5f1c0ffee5f1c0ffee5f1c0ffee5f1c0.enc').write_text('ENCRYPTED fixture-refresh fixture-access')
    (cfg/'library.json').write_text(json.dumps(LIB))
elif cmd=='library':
    need_login()
    enc=cfg/'5f1c0ffee5f1c0ffee5f1c0ffee5f1c0.enc'
    if 'fixture-access' not in enc.read_text(): log('ERROR','LIBRARY','There was an error syncing library'); sys.exit(1)
    if (host/'refresh').exists(): enc.write_text('ENCRYPTED fixture-refresh fixture-access-renewed')
    (cfg/'library.json').write_text(json.dumps(LIB))
elif cmd in ('install','update','verify'):
    i=positional()
    if i not in EXE: log('ERROR','CLI',"Couldn't find what you are looking for"); sys.exit(0)
    need_login()
    if '--info' in a: print(json.dumps({'download_size':1048576})); sys.exit(0)
    rec=find(i)
    if cmd!='install' and not rec: log('ERROR','CLI','Game is not installed'); sys.exit(0)
    d=Path(rec['path']) if rec else Path(arg('path'))
    if cmd=='install' and (cfg/'manifests'/(i+'.raw')).exists():
        log('INFO','DOWNLOAD','Game is up to date'); record(i,d); sys.exit(0)
    d.mkdir(parents=True,exist_ok=True)
    if (host/'early').exists():
        (d/'bin').mkdir(exist_ok=True)
        log('ERROR','DOWNLOAD','Connection reset by peer'); sys.exit(0)
    (d/'part.bin').write_text('part')
    if cmd=='install' and (host/'full').exists(): shutil.copytree(host/'full',d,dirs_exist_ok=True)
    new=[]
    if cmd=='update' and (host/'next').exists():
        shutil.copytree(host/'next',d,dirs_exist_ok=True)
        new=[p.name for p in (host/'next').iterdir() if p.is_file()]
    if (host/'nile-fail').exists(): log('ERROR','DOWNLOAD','Connection reset by peer'); sys.exit(0)
    if (host/'slow').exists():
        (host/'pid').write_text(str(os.getpid()))
        for n in range(600): progress(n/10); time.sleep(0.05)
    for pct in (25,50,100): progress(pct)
    os.remove(d/'part.bin')
    if not new: files(d,i)
    record(i,d,new)
    if (host/'linger').exists():
        (host/'recorded').write_text('')
        while (host/'linger').exists(): time.sleep(0.02)
elif cmd=='import':
    path=Path(arg('path')); i=positional()
    if (host/'import-wait').exists():
        (host/'importing').write_text('')
        while (host/'import-wait').exists(): time.sleep(0.02)
    if i not in EXE: log('ERROR','CLI','No game match'); sys.exit(0)
    if not (path/'bin'/EXE[i]).exists() or not (path/'fuel.json').exists(): log('ERROR','IMPORT','There are missing or corrupted files. Failed import.'); sys.exit(0)
    record(i,path,[])
else:
    log('ERROR','CLI','fake nile: unknown command'); sys.exit(2)
"##;

/// The Secret Service in memory, counting every call.
#[derive(Default)]
struct Vault {
    items: Mutex<HashMap<String, String>>,
    calls: AtomicUsize,
    locked: std::sync::atomic::AtomicBool,
}

impl SessionVault for Vault {
    fn get(&self, account: &str) -> anyhow::Result<Option<String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.items.lock().unwrap().get(account).cloned())
    }
    fn put(&self, account: &str, secret: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.items
            .lock()
            .unwrap()
            .insert(account.into(), secret.into());
        Ok(())
    }
    fn remove(&self, account: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.items.lock().unwrap().remove(account);
        Ok(())
    }
    fn remove_all(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.locked.load(Ordering::SeqCst), "locked");
        self.items.lock().unwrap().clear();
        Ok(())
    }
}

struct Fixture {
    dir: PathBuf,
    vault: Arc<Vault>,
    store: AmazonStore,
}

impl Fixture {
    fn data(&self) -> PathBuf {
        self.dir.join("data")
    }
    fn nile_calls(&self) -> Vec<Value> {
        fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn session_files(&self) -> Vec<String> {
        fs::read_dir(self.data().join("nile"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n == "current_user.json" || n.ends_with(".enc"))
            .collect()
    }
    fn mark(&self, name: &str) {
        fs::write(self.dir.join(name), "").unwrap();
    }
}

/// A fresh, signed-out store under `parent` with Beta installed by MyGS earlier.
fn fixture(parent: &Path) -> Fixture {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = parent.join(format!("f{}", NEXT.fetch_add(1, Ordering::SeqCst)));
    let beta = dir.join("games/Beta Racer");
    fs::create_dir_all(beta.join("bin")).unwrap();
    fs::write(beta.join("bin/Beta.exe"), "game").unwrap();
    fs::write(
        beta.join("fuel.json"),
        json!({"Main": {"Command": "bin\\Beta.exe", "Args": ["-windowed"],
            "WorkingSubdirOverride": "bin"}})
        .to_string(),
    )
    .unwrap();
    let nile_dir = dir.join("data/nile");
    fs::create_dir_all(&nile_dir).unwrap();
    fs::write(
        nile_dir.join("installed.json"),
        json!([{"id": BETA, "version": "version-1", "path": beta, "size": 4}]).to_string(),
    )
    .unwrap();
    let nile = dir.join("nile");
    fs::write(&nile, NILE).unwrap();
    fs::set_permissions(&nile, fs::Permissions::from_mode(0o700)).unwrap();
    let import = dir.join("import/Alpha");
    fs::create_dir_all(import.join("bin")).unwrap();
    fs::write(import.join("bin/Alpha.exe"), "game").unwrap();
    fs::write(import.join("fuel.json"), "{}").unwrap();
    let vault = Arc::new(Vault::default());
    let store = AmazonStore::new(dir.join("data"), nile, vault.clone());
    Fixture { dir, vault, store }
}

#[test]
fn signing_out_with_a_damaged_account_file_clears_the_keyring_first() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    let file = f.data().join("account.json");
    fs::write(&file, "{\"account\":").unwrap();
    let items = || f.vault.items.lock().unwrap().len();
    f.vault
        .items
        .lock()
        .unwrap()
        .insert("a".into(), "secret".into());
    f.vault.locked.store(true, Ordering::SeqCst);
    assert!(f.store.sign_out().is_err());
    assert!(file.exists() && items() == 1);
    f.vault.locked.store(false, Ordering::SeqCst);
    f.store.sign_out().unwrap();
    assert!(!file.exists() && items() == 0);
    assert!(f.nile_calls().is_empty(), "no session to end at Amazon");
}

fn contract(parent: &Path, installable: bool) -> ContractFixture {
    let Fixture { dir, store, .. } = fixture(parent);
    ContractFixture {
        store: Box::new(store),
        sign_in: sign_in_inputs(),
        installable: installable.then(|| ALPHA.into()),
        launchable: Some(BETA.into()),
        location: dir.join("library"),
        import_source: Some(dir.join("import/Alpha")),
        move_to: None,
    }
}

fn sign_in_inputs() -> Vec<SignInInput> {
    vec![serde_json::from_value(json!({"input": "web_page", "finish_url": FINISH})).unwrap()]
}

fn sign_in(store: &AmazonStore) {
    assert!(matches!(
        store.sign_in_step(SignInInput::Start).unwrap(),
        SignInStep::WebPage { .. }
    ));
    let done = store.sign_in_step(sign_in_inputs().remove(0)).unwrap();
    assert!(
        matches!(done, SignInStep::Done { account } if account.state == AccountState::Connected)
    );
}

fn download(f: &Fixture, location: &Path) -> InstallPlan {
    plan_download(f, location).unwrap()
}

fn plan_download(f: &Fixture, location: &Path) -> StoreResult<InstallPlan> {
    f.store.plan_install(&InstallRequest {
        game: ALPHA.into(),
        action: JobAction::Download,
        location: Some(location.into()),
        languages: vec![],
        platform: None,
        source: None,
    })
}

fn job(plan: &InstallPlan, payload: Value, cancelled: bool) -> JobInput {
    JobInput {
        id: "job".into(),
        game: plan.game.clone(),
        action: plan.action,
        payload,
        progress: JobProgress::default(),
        cancelled,
        keep_data: false,
    }
}

fn game(store: &AmazonStore, id: &str) -> Option<StoreGame> {
    store.library().unwrap().into_iter().find(|g| g.id == id)
}

#[test]
fn amazon_passes_the_store_contract() {
    let parent = tempfile::tempdir().unwrap();
    // Signed out, the library lists installed games only, so the suite's fresh library
    // cannot hold a game to install: the install checks run below after sign-in.
    testing::run_contract_suite(&|| contract(parent.path(), false));
    let factory = || contract(parent.path(), true);
    testing::install_moves_through_its_states(&factory);
    testing::install_follows_the_platform_choice(&factory);
    testing::cancel_without_data_removes_partial_install(&factory);
    testing::partial_data_is_listed_and_discarded(&factory);
    testing::import_adopts_files_on_disk(&factory);
    testing::unknown_games_are_errors_not_unsupported(&factory);
}

#[test]
fn signed_out_reads_local_files_only_and_starts_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    // A library list left behind does not count while signed out.
    fs::write(
        f.data().join("nile/library.json"),
        json!([{"product": {"id": ALPHA, "title": "Alpha"}}]).to_string(),
    )
    .unwrap();
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
    let games = f.store.library().unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].id, BETA);
    assert_eq!(games[0].install, InstallState::Installed);
    assert_eq!(f.store.sync().unwrap_err().code, codes::SIGNIN_REQUIRED);
    let request = InstallRequest {
        game: ALPHA.into(),
        action: JobAction::Download,
        location: Some(f.dir.join("library")),
        languages: vec![],
        platform: None,
        source: None,
    };
    assert_eq!(
        f.store.plan_install(&request).unwrap_err().code,
        codes::GAME_UNKNOWN
    );
    f.store
        .route_facts(BETA, &[])
        .and(f.store.partial_data(&Default::default()))
        .unwrap();
    assert!(f.nile_calls().is_empty(), "{:?}", f.nile_calls());
    assert_eq!(f.vault.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn the_session_lives_in_the_vault_and_on_disk_only_while_nile_runs() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let account = mygs_library::log::account("amzn1.account.FIXTUREUSER");
    let stored = f
        .vault
        .items
        .lock()
        .unwrap()
        .get(&account)
        .cloned()
        .unwrap();
    assert!(
        stored.contains("current_user.json"),
        "the copy names nile's files"
    );
    assert!(f.session_files().is_empty(), "{:?}", f.session_files());
    let saved: Value =
        serde_json::from_slice(&fs::read(f.data().join("account.json")).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({"version": 1, "account": account, "name": "tester"})
    );
    let mode = fs::metadata(f.data().join("account.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(f.store.account().unwrap().name.as_deref(), Some("tester"));

    // nile renews its session during a run: the renewed copy is kept.
    f.mark("refresh");
    f.store.sync().unwrap();
    let renewed = f
        .vault
        .items
        .lock()
        .unwrap()
        .get(&account)
        .cloned()
        .unwrap();
    assert_ne!(renewed, stored);
    assert!(f.session_files().is_empty());
    f.store.sync().unwrap();

    // Sign-in again is refused; sign-out deregisters, forgets and keeps installed titles.
    let again = f.store.sign_in_step(SignInInput::Start).unwrap_err();
    assert_eq!(again.code, codes::ALREADY_SIGNED_IN);
    f.store.sign_out().unwrap();
    assert!(f.vault.items.lock().unwrap().is_empty());
    assert!(!f.data().join("account.json").exists());
    assert!(!f.data().join("nile/library.json").exists());
    assert!(f.session_files().is_empty());
    let calls = f.nile_calls();
    assert_eq!(calls.last().unwrap(), &json!(["auth", "--logout"]));
    // No call carried a session secret; the one-time code goes only to `register`.
    for call in &calls {
        let text = call.to_string();
        assert!(!text.contains("fixture-access"), "{text}");
        assert!(
            !text.contains("fixture-code") || call[0] == "register",
            "{text}"
        );
    }
    let games = f.store.library().unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(
        games[0].title, "Beta Racer",
        "the title is kept over the sign-out"
    );
}

#[test]
fn a_wrong_finish_address_is_rejected_and_needs_a_new_start() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    let early = f
        .store
        .sign_in_step(
            serde_json::from_value(json!({"input": "web_page", "finish_url": FINISH})).unwrap(),
        )
        .unwrap_err();
    assert_eq!(early.code, codes::SIGNIN_OUT_OF_ORDER);
    f.store.sign_in_step(SignInInput::Start).unwrap();
    let wrong = json!({"input": "web_page", "finish_url": "https://evil.example/?openid.oa2.authorization_code=x"});
    let error = f
        .store
        .sign_in_step(serde_json::from_value(wrong).unwrap())
        .unwrap_err();
    assert_eq!(error.code, codes::SIGNIN_REJECTED);
    let refused = json!({"input": "web_page",
        "finish_url": "https://www.amazon.com/?openid.oa2.authorization_code=other-code"});
    f.store.sign_in_step(SignInInput::Start).unwrap();
    let error = f
        .store
        .sign_in_step(serde_json::from_value(refused).unwrap())
        .unwrap_err();
    assert_eq!(error.code, codes::SIGNIN_REJECTED);
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
    assert!(f.vault.items.lock().unwrap().is_empty());
}

#[test]
fn the_library_maps_nile_entitlements() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let games = f.store.library().unwrap();
    assert_eq!(games.len(), 2, "a repeated entitlement is listed once");
    let alpha = game(&f.store, ALPHA).unwrap();
    assert_eq!(alpha.title, "Alpha: Quest\u{2122}");
    assert_eq!(alpha.install, InstallState::NotInstalled);
    assert_eq!(alpha.platforms, vec![Platform::Windows]);
    assert_eq!(
        alpha.artwork.hero.as_deref(),
        Some("https://m.media-amazon.com/images/alpha-bg1.jpg")
    );
    assert_eq!(alpha.artwork.logo, None, "only https artwork");
    assert_eq!(alpha.ids[0].scheme, "amazon-adg");
    assert_eq!(alpha.ids[0].value, ALPHA);
    let beta = game(&f.store, BETA).unwrap();
    assert_eq!(beta.title, "Beta Racer");
    assert_eq!(beta.build.as_deref(), Some("version-1"));
    assert_eq!(beta.owner, Some(InstallOwner::Mygs));
    assert_eq!(beta.installations.len(), 1);
}

#[test]
fn the_recipe_runs_fuel_json_with_proton() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let recipe = f
        .store
        .recipe(&LaunchRequest {
            game: BETA.into(),
            route: mygs_store_amazon::ROUTE.into(),
            offline: false,
            runtime_retry: None,
        })
        .unwrap();
    let beta = f.dir.join("games/Beta Racer");
    assert_eq!(recipe.executable, beta.join("bin/Beta.exe"));
    assert_eq!(recipe.arguments.command_line(), vec!["-windowed"]);
    assert_eq!(recipe.working_directory, Some(beta.join("bin")));
    assert_eq!(recipe.compatibility_tool.as_deref(), Some("proton"));
    let env = &recipe.environment;
    assert_eq!(env["AMAZON_GAMES_FUEL_PRODUCT_SKU"], "SKU-BETA-02");
    assert_eq!(env["AMAZON_GAMES_FUEL_DISPLAY_NAME"], "tester");
    assert!(env["FUEL_DIR"].starts_with(f.data().to_str().unwrap()));
    // A fuel.json pointing outside the game's folder is not run.
    fs::write(
        beta.join("fuel.json"),
        json!({"Main": {"Command": "..\\..\\evil.exe"}}).to_string(),
    )
    .unwrap();
    let launch = LaunchRequest {
        game: BETA.into(),
        route: mygs_store_amazon::ROUTE.into(),
        offline: false,
        runtime_retry: None,
    };
    assert_eq!(
        f.store.recipe(&launch).unwrap_err().code,
        codes::INSTALLATION_NOT_READY
    );
    assert!(!f.store.readiness(&launch).unwrap().ready());
}

#[test]
fn a_download_reports_progress_and_the_old_job_payload_still_runs() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let library = f.dir.join("library");
    let plan = download(&f, &library);
    assert_eq!(plan.download_bytes, Some(1048576));
    // The extension queued `{"location", "store": <its payload>}`.
    let old = json!({"location": library, "store": {"title": "Alpha: Quest\u{2122}",
        "folder": "Alpha Quest", "bytes": 1048576}});
    let worker = f.store.job_worker(JobAction::Download).unwrap();
    let progress = RecordedProgress::default();
    let outcome = worker
        .run(&job(&plan, old, false), &progress, &StopSwitch::default())
        .unwrap();
    assert!(matches!(outcome, JobOutcome::Completed(_)));
    let reported = progress.0.into_inner().unwrap();
    let last = reported.last().unwrap();
    assert_eq!((last.done, last.total), (Some(1048576), Some(1048576)));
    assert_eq!(reported[0].fraction, Some(0.25));
    let alpha = game(&f.store, ALPHA).unwrap();
    assert_eq!(alpha.install, InstallState::Installed);
    assert_eq!(alpha.installations[0].path, library.join("Alpha Quest"));
    assert!(
        f.store
            .partial_data(&Default::default())
            .unwrap()
            .is_empty()
    );
    assert!(f.session_files().is_empty());
}

#[test]
fn a_stopped_download_ends_nile_and_keeps_its_partial_data() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let plan = download(&f, &f.dir.join("library"));
    f.mark("slow");
    let stop = Arc::new(StopSwitch::default());
    let later = stop.clone();
    let pid = f.dir.join("pid");
    let watcher = std::thread::spawn(move || {
        while !pid.exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        later.0.store(true, Ordering::SeqCst);
    });
    let worker = f.store.job_worker(JobAction::Download).unwrap();
    let progress = RecordedProgress::default();
    let started = std::time::Instant::now();
    let outcome = worker
        .run(&job(&plan, plan.payload.clone(), false), &progress, &*stop)
        .unwrap();
    watcher.join().unwrap();
    assert!(matches!(outcome, JobOutcome::Stopped));
    assert!(started.elapsed().as_secs() < 10);
    let pid = fs::read_to_string(f.dir.join("pid")).unwrap();
    assert!(
        !Path::new("/proc").join(pid.trim()).exists(),
        "nile is gone"
    );
    assert!(!progress.0.lock().unwrap().is_empty());
    assert!(f.session_files().is_empty());
    let partial = f.store.partial_data(&Default::default()).unwrap();
    assert_eq!(partial.len(), 1);
    assert_eq!(partial[0].game, ALPHA);
    assert!(partial[0].bytes > 0);
    assert_ne!(
        game(&f.store, ALPHA).unwrap().install,
        InstallState::Installed
    );
    // The cancel run removes the folder the download started, and nothing else.
    fs::remove_file(f.dir.join("slow")).unwrap();
    worker
        .run(
            &job(&plan, plan.payload.clone(), true),
            &progress,
            &StopSwitch::default(),
        )
        .unwrap();
    assert!(!f.dir.join("library/Alpha Quest").exists());
    assert!(f.dir.join("library").exists());
    assert!(
        f.store
            .partial_data(&Default::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_failed_nile_run_is_a_temporary_job_error() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    sign_in(&f.store);
    let plan = download(&f, &f.dir.join("library"));
    f.mark("nile-fail");
    let worker = f.store.job_worker(JobAction::Download).unwrap();
    let error = worker
        .run(
            &job(&plan, plan.payload.clone(), false),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Temporary, codes::CONNECTION_REQUIRED)
    );
    assert_ne!(
        game(&f.store, ALPHA).unwrap().install,
        InstallState::Installed
    );
    // The partial download is kept for the retry, which resumes into the same folder.
    assert_eq!(f.store.partial_data(&Default::default()).unwrap().len(), 1);
    fs::remove_file(f.dir.join("nile-fail")).unwrap();
    let outcome = worker
        .run(
            &job(&plan, plan.payload.clone(), false),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap();
    assert!(matches!(outcome, JobOutcome::Completed(_)));
    // A worker of another action refuses the job.
    let verify = f.store.job_worker(JobAction::Verify).unwrap();
    let mismatch = verify
        .run(
            &job(&plan, plan.payload.clone(), false),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(mismatch.code, codes::JOB_MISMATCH);
}

#[test]
fn a_missing_nile_is_reported_not_run() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path());
    fs::remove_file(f.dir.join("nile")).unwrap();
    assert_eq!(f.store.account().unwrap().state, AccountState::Unavailable);
    let error = f.store.sign_in_step(SignInInput::Start).unwrap_err();
    assert_eq!(error.code, codes::ENVIRONMENT_REQUIRED);
}
