//! Epic through the store contract: the shared suite and the Epic mappings, on a scripted
//! Legendary, an in-memory vault and a temporary data root. No network, account or game.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_library::cloud_record::RecordStore;
use mygs_store_contract::codes::{
    self, ALREADY_SIGNED_IN, BUSY, CONNECTION_REQUIRED, GAME_UNKNOWN, JOB_MISMATCH, NOT_INSTALLED,
    SIGNIN_OUT_OF_ORDER, SIGNIN_REJECTED, SIGNIN_REQUIRED, UPDATE_REQUIRED,
};
use mygs_store_contract::testing::{
    ContractFixture, RecordedProgress, StopSwitch, run_contract_suite,
};
use mygs_store_contract::*;
use mygs_store_epic::{
    Auth, CloudHost, EpicHttp, EpicService, EpicStore, EpicVault, HttpFuture, HttpRequest,
    HttpResponse, KEYRING_MESSAGE, OAUTH, VaultFuture,
};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const INSTALLED: &str = "installed-game";
const FRESH: &str = "fresh-game";
const FINISH: &str = "https://localhost/launcher/authorized?code=contract-code";

/// A Legendary stand-in. State lives in MyGS's own files: `installed.json` of the config dir
/// it is given, and `cloud/` beside it for remote saves. Markers in the fixture dir change
/// its answers: `remote-build` (catalog build of the installed game), `no-network`,
/// `expires-soon` (the session `auth` saves is due for renewal), `refuse-refresh` (Epic
/// refuses the session at the next `status`), `fail-move` (the next `move` fails once).
const LEGENDARY: &str = r##"#!/usr/bin/python3
import os,sys,json,time,hashlib,shutil
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
root.mkdir(parents=True,exist_ok=True)
state=Path(os.readlink(root/'metadata')).parent if (root/'metadata').is_symlink() else root
host=Path(sys.argv[0]).resolve().parent
a=sys.argv[1:]
with open(host/'calls.jsonl','a') as f: f.write(json.dumps(a)+'\n')
cmd=a[0]
def installed():
    p=root/'installed.json'
    return json.loads(p.read_text()) if p.exists() else {}
def save(data): (root/'installed.json').write_text(json.dumps(data))
def build(): return (host/'remote-build').read_text() if (host/'remote-build').exists() else '1'
if cmd=='auth':
    code=sys.stdin.readline().strip()
    if code=='slow-code': time.sleep(1)
    elif code!='contract-code':
        print('[cli] ERROR: Login attempt failed',file=sys.stderr); sys.exit(1)
    expires='2000' if (host/'expires-soon').exists() else '2999'
    json.dump({'displayName':'Contract Player','account_id':'contractaccount','refresh_token':'contract-token','expires_at':expires+'-01-01T00:00:00.000Z'},open(root/'user.json','w'))
elif cmd=='status':
    if (host/'refuse-refresh').exists():
        (root/'user.json').unlink()
        print('[cli] ERROR: Login failed',file=sys.stderr); sys.exit(1)
elif cmd=='list-games':
    print(json.dumps([
      {'app_name':'fresh-game','app_title':'Fresh Game','asset_infos':{'Windows':{'build_version':'1'},'Linux':{'build_version':'1'}},'metadata':{'keyImages':[{'type':'DieselGameBoxTall','url':'https://example.test/fresh.jpg'}]}},
      {'app_name':'installed-game','app_title':'Installed Game','asset_infos':{'Linux':{'build_version':build()}}},
    ]))
elif cmd=='list-installed': print(json.dumps(list(installed().values())))
elif cmd=='info': print(json.dumps({'manifest':{'download_size':2048}}))
elif cmd=='install':
    app=a[1]; data=installed()
    for i in (25,50,75,100):
        print('Progress: %.2f%% (%d/4)'%(i,i//25),file=sys.stderr,flush=True); time.sleep(.02)
    if '--base-path' in a:
        folder=Path(a[a.index('--base-path')+1])/app; folder.mkdir(parents=True,exist_ok=True)
        (folder/'game.exe').write_text('game')
        platform=a[a.index('--platform')+1] if '--platform' in a else 'Windows'
        data[app]={'app_name':app,'title':app,'install_path':str(folder),'executable':'game.exe','version':'1','platform':platform,'install_size':4,'can_run_offline':True,'install_tags':[]}
    else:
        data[app]['version']=build()
    save(data)
elif cmd=='list-files':
    base=Path(installed()[a[1]]['install_path']); out=[]
    for p in sorted(base.rglob('*')):
        if p.is_file() and not p.is_symlink():
            b=p.read_bytes(); out.append({'filename':str(p.relative_to(base)),'sha_hash':hashlib.sha1(b).hexdigest(),'file_size':len(b),'install_tags':[],'flags':0})
    print(json.dumps(out))
elif cmd=='uninstall':
    data=installed(); data.pop(a[1],None); save(data)
elif cmd=='verify':
    if (Path(installed()[a[1]]['install_path'])/'corrupt').exists():
        (root/'tmp').mkdir(exist_ok=True); (root/'tmp'/(a[1]+'.repair')).write_text('x')
elif cmd=='move' and (host/'fail-move').exists():
    (host/'fail-move').unlink(); print('[cli] ERROR: fixture move failure',file=sys.stderr); sys.exit(1)
elif cmd=='move':
    data=installed(); rec=data[a[1]]; new=Path(a[2])/Path(rec['install_path']).name
    if '--skip-move' not in a: shutil.move(rec['install_path'],new)
    rec['install_path']=str(new); save(data)
elif cmd=='import':
    app=a[1]; path=Path(a[2]); data=installed()
    if not path.is_dir(): print('[cli] ERROR: Game path does not exist',file=sys.stderr); sys.exit(1)
    platform=a[a.index('--platform')+1] if '--platform' in a else 'Windows'
    data[app]={'app_name':app,'title':app,'install_path':str(path),'executable':'game.exe','version':build(),'platform':platform,'install_size':4,'can_run_offline':True,'install_tags':[]}
    save(data)
elif cmd=='launch' and (host/'no-network').exists() and '--offline' not in a:
    print("[Core] ERROR: HTTP request for login failed: ConnectionError('fixture'), please try again later.",file=sys.stderr)
    sys.exit(1)
elif cmd=='launch' and build()!=installed()[a[1]]['version'] and '--offline' not in a:
    print('[cli] ERROR: Game is out of date, please update or launch with update check skipping!',file=sys.stderr)
    sys.exit(1)
elif cmd=='launch':
    rec=installed()[a[1]]
    print(json.dumps({'game_directory':rec['install_path'],'game_executable':rec['executable'],'working_directory':rec['install_path'],'launch_command':[],'game_parameters':['--offline-run'] if '--offline' in a else [],'user_parameters':[],'egl_parameters':[] if '--offline' in a else ['-AUTH_LOGIN=unused','-AUTH_PASSWORD=contract-exchange-token','-AUTH_TYPE=exchangecode']}))
elif cmd=='list-saves':
    cloud=state/'cloud'
    print('Save games:')
    for name in sorted(os.listdir(cloud)) if cloud.exists() else []: print(' +', name)
elif cmd=='sync-saves':
    path=Path(a[a.index('--save-path')+1]); cloud=state/'cloud'; cloud.mkdir(exist_ok=True)
    if '--force-upload' in a:
        newest=int(max(p.stat().st_mtime for p in path.rglob('*') if p.is_file()))
        shutil.copytree(path,cloud/time.strftime('%Y.%m.%d-%H.%M.%S.manifest',time.gmtime(newest)))
        if (host/'refuse-upload').exists(): shutil.rmtree(cloud/sorted(os.listdir(cloud))[-1])
    else:
        import calendar
        version=sorted(os.listdir(cloud))[-1]
        shutil.rmtree(path); shutil.copytree(cloud/version,path)
        when=calendar.timegm(time.strptime(version,'%Y.%m.%d-%H.%M.%S.manifest'))
        for p in path.rglob('*'): os.utime(p,(when,when))
else: sys.exit(2)
"##;

/// The Secret Service in memory: tests never reach the owner's keyring.
#[derive(Default)]
struct Vault(Mutex<HashMap<String, String>>);
impl EpicVault for Vault {
    fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .get(account)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!(KEYRING_MESSAGE))
        })
    }
    fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().insert(account.into(), secret.into());
            Ok(())
        })
    }
    fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().remove(account);
            Ok(())
        })
    }
    fn remove_all(&self) -> VaultFuture<'_, ()> {
        self.0.lock().unwrap().clear();
        Box::pin(async { Ok(()) })
    }
}

struct Fixture {
    dir: PathBuf,
    store: EpicStore,
    backups: Arc<Mutex<Vec<PathBuf>>>,
    vault: Arc<Vault>,
    epic: Arc<Script>,
}

/// Epic's account service as a script: each request takes the next reply; with none left it
/// is a transport failure. Never the network.
#[derive(Default)]
struct Script {
    replies: Mutex<std::collections::VecDeque<(u16, serde_json::Value)>>,
    sent: Mutex<Vec<HttpRequest>>,
}
impl Script {
    fn reply(&self, status: u16, body: serde_json::Value) {
        self.replies.lock().unwrap().push_back((status, body));
    }
    fn sent(&self) -> Vec<HttpRequest> {
        self.sent.lock().unwrap().clone()
    }
}
impl EpicHttp for Script {
    fn send(&self, request: HttpRequest) -> HttpFuture<'_> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(request);
            let (status, body) = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("no network in tests"))?;
            Ok(HttpResponse {
                status,
                body: body.to_string().into_bytes(),
            })
        })
    }
}

/// A fresh Epic root under `parent`: an installed native game with cloud saves, the owned
/// catalog synced while signed out, and everything (state, runs, records, saves) inside it.
fn fixture(parent: &Path, runtime: &tokio::runtime::Handle) -> Fixture {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = parent.join(format!(
        "f{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let root = dir.join("epic");
    let canonical = root.join("legendary");
    fs::create_dir_all(canonical.join("metadata")).unwrap();
    let game = dir.join("games").join(INSTALLED);
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("game.bin"), "game").unwrap();
    fs::write(
        canonical.join("installed.json"),
        json!({INSTALLED: {"app_name":INSTALLED,"title":"Installed Game","install_path":game,
            "executable":"game.bin","version":"1","platform":"Linux","install_size":4,
            "can_run_offline":true,"install_tags":[],"language":"fr"}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        canonical.join(format!("metadata/{INSTALLED}.json")),
        json!({"metadata":{"customAttributes":{"CloudSaveFolder":{"value":"{InstallDir}/Saves"}}}})
            .to_string(),
    )
    .unwrap();
    let legendary = dir.join("legendary");
    fs::write(&legendary, LEGENDARY).unwrap();
    fs::set_permissions(&legendary, fs::Permissions::from_mode(0o700)).unwrap();
    let vault = Arc::new(Vault::default());
    let service =
        EpicService::new(root.clone(), legendary).with_accounts(vault.clone(), dir.join("runtime"));
    // Never the owner's Epic state.
    assert!(service.root().starts_with(parent));
    assert_ne!(
        Some(service.root()),
        mygs_store_epic::default_root().ok().as_deref()
    );
    let backups = Arc::new(Mutex::new(vec![]));
    let user = dir.join("prefix/drive_c/users/steamuser");
    let kept = backups.clone();
    let cloud = CloudHost {
        records: Arc::new(RecordStore::at(dir.join("cloud-records"))),
        save_user: Arc::new(move |_| Ok(Some(user.clone()))),
        backup: Arc::new(move |_, path, place, _| {
            assert!(place.is_absolute() && !place.to_string_lossy().contains("cloud-backup"));
            kept.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }),
    };
    // The host passes its single-flight sync; the tests sync directly.
    let (synced, handle) = (service.clone(), runtime.clone());
    let after: mygs_store_epic::AfterSignIn = Arc::new(move || {
        handle
            .block_on(synced.request("sync", json!({})))
            .map(|_| ())
    });
    let epic = Arc::new(Script::default());
    let store =
        EpicStore::new(service, runtime.clone(), cloud, Some(after)).with_http(epic.clone());
    store.sync().unwrap();
    Fixture {
        dir,
        store,
        backups,
        vault,
        epic,
    }
}

fn contract_fixture(parent: &Path, runtime: &tokio::runtime::Handle) -> ContractFixture {
    let Fixture { dir, store, .. } = fixture(parent, runtime);
    let import = dir.join("import").join(FRESH);
    fs::create_dir_all(&import).unwrap();
    fs::write(import.join("game.exe"), "game").unwrap();
    ContractFixture {
        store: Box::new(store),
        sign_in: sign_in_inputs(),
        installable: Some(FRESH.into()),
        launchable: Some(INSTALLED.into()),
        location: dir.join("library"),
        import_source: Some(import),
        move_to: Some(dir.join("library2")),
    }
}

fn sign_in_inputs() -> Vec<SignInInput> {
    vec![
        serde_json::from_value(json!({"input":"web_page","finish_url":FINISH})).unwrap(),
        SignInInput::Continue,
    ]
}

fn sign_in(store: &EpicStore) {
    store.sign_in_step(SignInInput::Start).unwrap();
    let mut last = None;
    for input in sign_in_inputs() {
        last = Some(store.sign_in_step(input).unwrap());
    }
    assert!(matches!(last, Some(SignInStep::Done { .. })));
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

fn launch(game: &str, offline: bool) -> LaunchRequest {
    LaunchRequest {
        game: game.into(),
        route: mygs_store_epic::ROUTE.into(),
        offline,
        runtime_retry: None,
    }
}

fn failed(check: &Readiness) -> Vec<&str> {
    check
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| c.code.as_str())
        .collect()
}

#[test]
fn epic_passes_the_store_contract() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let handle = runtime.handle().clone();
    run_contract_suite(&|| contract_fixture(parent.path(), &handle));
}

fn legendary_runs(dir: &Path) -> usize {
    fs::read_to_string(dir.join("calls.jsonl")).map_or(0, |log| log.lines().count())
}

/// Signed out, Epic answers from local files and runs no Legendary. The fixture's own
/// set-up sync is counted out.
#[test]
fn signed_out_epic_runs_no_legendary() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let fixture = contract_fixture(parent.path(), runtime.handle());
    let dir = fixture.location.parent().unwrap().to_path_buf();
    let before = legendary_runs(&dir);
    mygs_store_contract::testing::signed_out_starts_nothing(fixture, &|| {
        legendary_runs(&dir) - before
    });
}

/// After a sign-out the background calls run no Legendary again.
#[test]
fn signed_out_again_epic_runs_no_legendary() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    sign_in(&f.store);
    f.store.sign_out().unwrap();
    let before = legendary_runs(&f.dir);
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
    f.store.library().unwrap();
    let refused = f.store.get_ready(None, &StopSwitch::default()).unwrap_err();
    assert_eq!(refused.code, "signin-required");
    assert_eq!(legendary_runs(&f.dir), before);
}

/// `store.install` plans as `epic.install` did: no plan without Legendary, and a plan after
/// a shutdown lets automatic updates run again.
#[test]
fn installs_plan_like_the_older_epic_install() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    let request = InstallRequest {
        game: FRESH.into(),
        action: JobAction::Download,
        location: None,
        languages: vec![],
        platform: None,
        source: None,
    };
    runtime.block_on(f.store.service().shutdown());
    assert!(f.store.service().stopping());
    f.store.plan_install(&request).unwrap();
    assert!(
        !f.store.service().stopping(),
        "a new install resets the stop"
    );
    fs::remove_file(f.dir.join("legendary")).unwrap();
    // The account card says Epic support is missing instead of offering a sign-in.
    let account = f.store.account().unwrap();
    assert_eq!(account.state, AccountState::Unavailable);
    assert_eq!(
        account.message.as_deref(),
        Some("Epic Games support unavailable. Reinstall MyGS.")
    );
    assert!(account.name.is_none());
    let missing = f.store.plan_install(&request).unwrap_err();
    // The same refusal `epic.install` gave for a missing Legendary.
    assert_eq!(
        missing.message,
        "The selected executable is missing or cannot be executed"
    );
}

#[test]
fn sign_in_opens_the_guarded_epic_page_then_waits_for_legendary() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    match f.store.sign_in_step(SignInInput::Start).unwrap() {
        SignInStep::Choose { methods } => {
            assert_eq!(
                methods,
                [
                    SignInMethod::Qr,
                    SignInMethod::WebPage,
                    SignInMethod::BrowserCapture,
                    SignInMethod::Browser
                ]
            )
        }
        other => panic!("expected the methods, got {}", other.kind()),
    }
    let choose = |method| f.store.sign_in_step(SignInInput::Choose { method });
    match choose(SignInMethod::WebPage).unwrap() {
        SignInStep::WebPage {
            url,
            finish_prefix,
            navigation,
        } => {
            assert_eq!(url, "https://www.epicgames.com/id/login?responseType=code");
            assert_eq!(finish_prefix, "https://localhost/launcher/authorized");
            assert!(navigation.public_https);
            assert_eq!(
                navigation.allowed_origins,
                ["https://www.epicgames.com", "https://epicgames.com"]
            );
            for domain in [
                "google.com",
                "apple.com",
                "playstation.net",
                "epicgames.com",
            ] {
                assert!(
                    navigation.popup_domains.iter().any(|d| d == domain),
                    "{domain}"
                );
            }
        }
        other => panic!("expected the web page, got {}", other.kind()),
    }
    let bad = serde_json::from_value(
        json!({"input":"web_page","finish_url":"https://localhost/launcher/authorized?error=denied"}),
    )
    .unwrap();
    let refused = f.store.sign_in_step(bad).unwrap_err();
    assert_eq!(refused.code, SIGNIN_REJECTED);
    let waiting = f.store.sign_in_step(sign_in_inputs().remove(0)).unwrap();
    assert_eq!(waiting.kind(), "waiting");
    match f.store.sign_in_step(SignInInput::Continue).unwrap() {
        SignInStep::Done { account } => {
            assert_eq!(account.state, AccountState::Connected);
            assert_eq!(account.name.as_deref(), Some("Contract Player"));
        }
        other => panic!("expected done, got {}", other.kind()),
    }
    // The code went to Legendary on stdin, never in arguments.
    let calls = fs::read_to_string(f.dir.join("calls.jsonl")).unwrap();
    assert!(!calls.contains("contract-code"));
    // The after-sign-in hook synced the new session's catalog.
    assert!(f.store.library().unwrap().iter().any(|g| g.id == FRESH));
    let again = f.store.sign_in_step(SignInInput::Start).unwrap_err();
    assert_eq!(again.code, ALREADY_SIGNED_IN);
}

#[test]
fn sign_in_by_browser_capture_reads_the_redirect_json_and_takes_its_code() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    f.store.sign_in_step(SignInInput::Start).unwrap();
    match f
        .store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::BrowserCapture,
        })
        .unwrap()
    {
        SignInStep::BrowserCapture {
            url,
            finish_prefix,
            field,
        } => {
            assert!(url.starts_with("https://www.epicgames.com/id/login?redirectUrl="));
            assert_eq!(
                finish_prefix,
                "https://www.epicgames.com/id/api/redirect?clientId=34a02cf8f4414e29b15921876da36f9a&responseType=code"
            );
            assert_eq!(field, "authorizationCode");
        }
        other => panic!("expected the capture step, got {}", other.kind()),
    }
    // The client answers with the captured value as a code.
    let step = f
        .store
        .sign_in_step(SignInInput::Code {
            code: Secret::new("contract-code"),
        })
        .unwrap();
    assert_eq!(step.kind(), "waiting");
    match f.store.sign_in_step(SignInInput::Continue).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::Connected),
        other => panic!("expected done, got {}", other.kind()),
    }
    let calls = fs::read_to_string(f.dir.join("calls.jsonl")).unwrap();
    assert!(!calls.contains("contract-code"));
}

#[test]
fn sign_in_in_the_browser_takes_the_pasted_epic_json() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    let code = |text: &str| SignInInput::Code {
        code: Secret::new(text),
    };
    // A code before the browser step is out of order.
    f.store.sign_in_step(SignInInput::Start).unwrap();
    assert_eq!(
        f.store
            .sign_in_step(code("contract-code"))
            .unwrap_err()
            .code,
        SIGNIN_OUT_OF_ORDER
    );
    match f
        .store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Browser,
        })
        .unwrap()
    {
        SignInStep::Code {
            kind: CodeKind::Browser,
            link: Some(link),
            ..
        } => {
            assert!(
                link.url
                    .starts_with("https://www.epicgames.com/id/login?redirectUrl=")
            );
            assert!(
                link.url
                    .contains("clientId%3D34a02cf8f4414e29b15921876da36f9a")
            );
        }
        other => panic!("expected the browser code step, got {}", other.kind()),
    }
    // A wrong paste is refused without echoing it, and the field stays.
    let refused = f
        .store
        .sign_in_step(code(
            r#"{"redirectUrl":"https://example.test/secret-paste"}"#,
        ))
        .unwrap_err();
    assert_eq!(refused.code, SIGNIN_REJECTED);
    assert!(!format!("{refused:?}").contains("secret-paste"));
    let pasted = r#"{"warning":"Do not share this code","redirectUrl":"https://localhost/launcher/authorized?code=contract-code","authorizationCode":"contract-code","exchangeCode":null,"sid":null}"#;
    assert_eq!(
        f.store.sign_in_step(code(pasted)).unwrap().kind(),
        "waiting"
    );
    match f.store.sign_in_step(SignInInput::Continue).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::Connected),
        other => panic!("expected done, got {}", other.kind()),
    }
    let calls = fs::read_to_string(f.dir.join("calls.jsonl")).unwrap();
    assert!(!calls.contains("contract-code"));
}

fn finish(code: &str) -> SignInInput {
    serde_json::from_value(json!({"input":"web_page",
        "finish_url":format!("https://localhost/launcher/authorized?code={code}")}))
    .unwrap()
}

#[test]
fn cancel_after_the_login_finished_signs_out_again() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    f.store.sign_in_step(SignInInput::Start).unwrap();
    f.store.sign_in_step(finish("contract-code")).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while f.store.account().unwrap().state != AccountState::Connected {
        assert!(
            std::time::Instant::now() < deadline,
            "login never connected"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    match f.store.sign_in_step(SignInInput::Cancel).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::SignedOut),
        other => panic!("expected done, got {}", other.kind()),
    }
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
}

#[test]
fn start_cancel_and_sign_out_wait_for_a_continue_in_progress() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = Arc::new(fixture(parent.path(), runtime.handle()));
    f.store.sign_in_step(SignInInput::Start).unwrap();
    f.store.sign_in_step(finish("slow-code")).unwrap();
    // Legendary takes a second; a Start now would drop the login.
    assert_eq!(
        f.store.sign_in_step(SignInInput::Start).unwrap_err().code,
        BUSY
    );
    let polling = {
        let f = f.clone();
        std::thread::spawn(move || f.store.sign_in_step(SignInInput::Continue))
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    for input in [
        SignInInput::Start,
        SignInInput::Cancel,
        SignInInput::Continue,
    ] {
        let error = f.store.sign_in_step(input).unwrap_err();
        assert_eq!(
            (error.category, error.code.as_str()),
            (ErrorCategory::Conflict, BUSY)
        );
    }
    assert_eq!(f.store.sign_out().unwrap_err().code, BUSY);
    match polling.join().unwrap().unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::Connected),
        other => panic!("expected done, got {}", other.kind()),
    }
    // Finished: sign-in inputs are ordinary again.
    assert_eq!(
        f.store.sign_in_step(SignInInput::Start).unwrap_err().code,
        ALREADY_SIGNED_IN
    );
    f.store.sign_out().unwrap();
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
}

#[test]
fn a_rejected_code_fails_sign_in_with_an_account_error() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    f.store.sign_in_step(SignInInput::Start).unwrap();
    let wrong = serde_json::from_value(
        json!({"input":"web_page","finish_url":"https://localhost/launcher/authorized?code=wrong"}),
    )
    .unwrap();
    f.store.sign_in_step(wrong).unwrap();
    let error = f.store.sign_in_step(SignInInput::Continue).unwrap_err();
    assert!(!error.is_unsupported());
    assert!(!error.message.contains("wrong"));
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
}

/// How often the Legendary stand-in ran `status`, the run that renews a session.
fn renewals(f: &Fixture) -> usize {
    fs::read_to_string(f.dir.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with(r#"["status""#))
        .count()
}

#[test]
fn getting_ready_renews_a_session_near_its_end_and_reads_it_every_five_minutes_at_most() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let stop = mygs_store_contract::testing::StopSwitch::default();
    let f = fixture(parent.path(), runtime.handle());
    fs::write(f.dir.join("expires-soon"), "").unwrap();
    sign_in(&f.store);
    let before = renewals(&f);
    // With a game there is nothing to prepare: no run.
    f.store.get_ready(Some(INSTALLED), &stop).unwrap();
    assert_eq!(renewals(&f), before);
    f.store.get_ready(None, &stop).unwrap();
    assert_eq!(renewals(&f), before + 1, "the session was not renewed");
    // The host asks every few seconds: the session is read again after five minutes.
    f.store.get_ready(None, &stop).unwrap();
    assert_eq!(
        renewals(&f),
        before + 1,
        "a second renewal inside five minutes"
    );

    // Epic refuses the session at the renewal: the account is not ready any more.
    let f = fixture(parent.path(), runtime.handle());
    fs::write(f.dir.join("expires-soon"), "").unwrap();
    sign_in(&f.store);
    fs::write(f.dir.join("refuse-refresh"), "").unwrap();
    let refused = f.store.get_ready(None, &stop).unwrap_err();
    assert_eq!(refused.category, ErrorCategory::Account, "{refused:?}");
    assert_eq!(f.store.account().unwrap().state, AccountState::Expired);
}

#[test]
fn a_pending_update_blocks_online_play_unless_the_game_plays_offline() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    sign_in(&f.store);
    fs::write(f.dir.join("remote-build"), "2").unwrap();
    f.store.sync().unwrap();
    let game = f
        .store
        .library()
        .unwrap()
        .into_iter()
        .find(|g| g.id == INSTALLED)
        .unwrap();
    assert_eq!(game.install, InstallState::UpdateAvailable);
    assert_eq!(game.build.as_deref(), Some("1"));
    // The game plays offline, so the route stays available (Update and play, or
    // Play offline); online readiness asks for the update, offline readiness passes.
    let facts = f.store.route_facts(INSTALLED, &[]).unwrap();
    assert!(facts.routes[0].available());
    let online = f.store.readiness(&launch(INSTALLED, false)).unwrap();
    assert_eq!(failed(&online), [UPDATE_REQUIRED]);
    let offline = f.store.readiness(&launch(INSTALLED, true)).unwrap();
    assert!(offline.ready());
    let error = f.store.recipe(&launch(INSTALLED, false)).unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Conflict, UPDATE_REQUIRED)
    );
    // No start, whatever its route, on saves a download left half in place.
    let saves = f.dir.join("half-placed");
    for folder in ["new", "old"] {
        fs::create_dir_all(saves.join(".mygs-download").join(folder)).unwrap();
    }
    fs::write(saves.join("slot.sav"), "played since").unwrap();
    let journal = json!({"version": 1, "folder": saves, "ready": true, "time": 1,
        "new": [{"name": "slot.sav", "size": 1, "sha1": "0"}], "old": []});
    let placing = f.dir.join("epic/cloud-placing");
    fs::create_dir_all(&placing).unwrap();
    fs::set_permissions(&placing, fs::Permissions::from_mode(0o700)).unwrap();
    let placing = placing.join(format!("{INSTALLED}.json"));
    fs::write(&placing, journal.to_string()).unwrap();
    assert!(f.store.recipe(&launch(INSTALLED, true)).is_err());
    // Once the game no longer syncs nobody can be asked: all of it is kept, and the game starts.
    let metadata = f
        .dir
        .join(format!("epic/legendary/metadata/{INSTALLED}.json"));
    fs::write(metadata, r#"{"metadata":{"customAttributes":{}}}"#).unwrap();
    f.store.recipe(&launch(INSTALLED, true)).unwrap();
    assert_eq!(*f.backups.lock().unwrap(), std::slice::from_ref(&saves));
    assert!(!placing.exists() && !saves.join(".mygs-download").exists());
    let recipe = f.store.recipe(&launch(INSTALLED, true)).unwrap();
    assert!(recipe.arguments.contains("--offline-run"));
    assert!(recipe.played_offline);
    let calls = fs::read_to_string(f.dir.join("calls.jsonl")).unwrap();
    assert!(calls.contains(r#"["launch", "installed-game", "--json", "--no-wine", "--offline"]"#));

    // Without offline play the update is a route blocker and offline launch needs a connection.
    let installed = f.dir.join("epic/legendary/installed.json");
    let text = fs::read_to_string(&installed)
        .unwrap()
        .replace(r#""can_run_offline": true"#, r#""can_run_offline": false"#)
        .replace(r#""can_run_offline":true"#, r#""can_run_offline":false"#);
    fs::write(&installed, text).unwrap();
    f.store.sync().unwrap();
    let facts = f.store.route_facts(INSTALLED, &[]).unwrap();
    let blockers: Vec<_> = facts.routes[0]
        .blockers
        .iter()
        .map(|b| b.code.as_str())
        .collect();
    assert_eq!(blockers, [UPDATE_REQUIRED]);
    let offline = f.store.readiness(&launch(INSTALLED, true)).unwrap();
    assert!(failed(&offline).contains(&CONNECTION_REQUIRED));
    let error = f.store.recipe(&launch(INSTALLED, true)).unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Temporary, CONNECTION_REQUIRED)
    );
}

#[test]
fn no_connection_launches_offline_by_itself_and_signed_out_play_needs_sign_in() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    // Signed out: an online launch is not ready, an offline one is.
    let online = f.store.readiness(&launch(INSTALLED, false)).unwrap();
    assert_eq!(failed(&online), [SIGNIN_REQUIRED]);
    assert!(f.store.readiness(&launch(INSTALLED, true)).unwrap().ready());
    sign_in(&f.store);
    // Online, the exchange token is a secret argument: in the command line, never in Debug.
    let online = f.store.recipe(&launch(INSTALLED, false)).unwrap();
    assert!(!online.played_offline);
    assert_eq!(online.prefix, None, "a native game has no prefix");
    assert!(online.prepare.is_empty());
    assert!(
        online
            .arguments
            .command_line()
            .contains(&"-AUTH_PASSWORD=contract-exchange-token".to_string())
    );
    assert!(online.arguments.contains("-AUTH_TYPE=exchangecode"));
    assert!(!format!("{online:?}").contains("contract-exchange-token"));
    // A confirmed sync gives the game a Cloud record.
    let saves = f.dir.join("games").join(INSTALLED).join("Saves");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot.sav"), "here").unwrap();
    f.store
        .cloud(INSTALLED, CloudRequest::UploadAfterExit)
        .unwrap();
    let records = RecordStore::at(f.dir.join("cloud-records"));
    let accounts: Vec<_> = fs::read_dir(f.dir.join("cloud-records/epic"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(accounts.len(), 1, "one signed-in account");
    let record = || {
        records
            .get(
                mygs_store_epic::RECORD_STORE,
                &accounts[0],
                &mygs_store_epic::record_game_id(INSTALLED),
            )
            .unwrap()
            .unwrap()
    };
    assert!(!record().local_newer);
    fs::write(f.dir.join("no-network"), "").unwrap();
    // The service falls back to offline when the game supports it, and the store marks this
    // host's saves newer for the next online launch.
    let offline = f.store.recipe(&launch(INSTALLED, false)).unwrap();
    let calls = fs::read_to_string(f.dir.join("calls.jsonl")).unwrap();
    assert!(calls.lines().last().unwrap().contains("--offline"));
    assert!(offline.played_offline);
    assert!(record().local_newer);
}

#[test]
fn cloud_conflicts_carry_facts_and_resolve_keeps_the_chosen_side() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    // Signed out, the cloud needs the account.
    let error = f.store.cloud(INSTALLED, CloudRequest::State).unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Account, SIGNIN_REQUIRED)
    );
    sign_in(&f.store);
    let saves = f.dir.join("games").join(INSTALLED).join("Saves");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot.sav"), "here").unwrap();
    assert_eq!(
        f.store.cloud(INSTALLED, CloudRequest::State).unwrap(),
        CloudState::LocalNewer
    );
    assert!(matches!(
        f.store
            .cloud(INSTALLED, CloudRequest::UploadAfterExit)
            .unwrap(),
        CloudState::Synced { .. }
    ));
    // These saves are in the game folder and no user folder is there to cover: an uninstall
    // asks.
    assert_eq!(
        f.store.cloud(INSTALLED, CloudRequest::State).unwrap(),
        CloudState::NotTracked
    );
    // Both sides change: another machine uploads, this host plays.
    let cloud = f.dir.join("epic/legendary/cloud");
    let remote = cloud.join("2099.12.09-00.00.00.manifest");
    fs::create_dir_all(&remote).unwrap();
    fs::write(remote.join("slot.sav"), "there and longer").unwrap();
    fs::write(saves.join("slot.sav"), "here, later").unwrap();
    let state = f
        .store
        .cloud(INSTALLED, CloudRequest::DownloadBeforeLaunch)
        .unwrap();
    match &state {
        CloudState::Conflict {
            local,
            remote,
            other_account,
        } => {
            assert_eq!(local.bytes, Some(11));
            assert_eq!(local.device.as_deref(), Some("this host"));
            assert!(remote.modified.is_some());
            assert_eq!(*other_account, None);
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert!(matches!(
        f.store.cloud(INSTALLED, CloudRequest::State).unwrap(),
        CloudState::Conflict { .. }
    ));
    assert!(f.backups.lock().unwrap().is_empty());
    let resolved = f
        .store
        .cloud(INSTALLED, CloudRequest::Resolve(CloudChoice::Remote))
        .unwrap();
    assert!(matches!(resolved, CloudState::Synced { .. }));
    assert_eq!(
        fs::read_to_string(saves.join("slot.sav")).unwrap(),
        "there and longer"
    );
    // The host's backup ran before the download replaced this host's saves.
    assert_eq!(*f.backups.lock().unwrap(), std::slice::from_ref(&saves));
    // A game without cloud saves keeps them on this host.
    sign_in_and_install_fresh(&f);
    assert_eq!(
        f.store.cloud(FRESH, CloudRequest::State).unwrap(),
        CloudState::NotTracked
    );
}

/// Synced, which deletes saves without a question, needs a proven record for the listed version,
/// the same files now, and every file of the user folder among them.
#[test]
fn only_saves_read_back_from_epic_that_cover_the_user_folder_are_synced_for_an_uninstall() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    fs::write(
        f.dir
            .join(format!("epic/legendary/metadata/{INSTALLED}.json")),
        json!({"metadata":{"customAttributes":{"CloudSaveFolder":{"value":"{UserDir}/G"}}}})
            .to_string(),
    )
    .unwrap();
    sign_in(&f.store);
    let transfers = || calls(&f).iter().filter(|c| c[0] == "sync-saves").count();
    let state = || {
        let before = transfers();
        let state = f.store.cloud(INSTALLED, CloudRequest::State).unwrap();
        assert_eq!(transfers(), before, "asking transfers nothing");
        state
    };
    let ask = |request| f.store.cloud(INSTALLED, request);
    // Nothing on either side.
    assert_eq!(state(), CloudState::NotTracked);
    let documents = f.dir.join("prefix/drive_c/users/steamuser/Documents");
    let slot = documents.join("G/slot.sav");
    fs::create_dir_all(slot.parent().unwrap()).unwrap();
    fs::write(&slot, "here").unwrap();
    assert_eq!(state(), CloudState::LocalNewer);
    // Legendary says an upload Epic refused is done.
    fs::write(f.dir.join("refuse-upload"), "").unwrap();
    let refused = ask(CloudRequest::UploadAfterExit).unwrap_err();
    assert_eq!(refused.category, ErrorCategory::Temporary);
    let before_play = ask(CloudRequest::DownloadBeforeLaunch).unwrap();
    assert_eq!(before_play, CloudState::LocalNewer, "Play goes on");
    assert_eq!(state(), CloudState::LocalNewer);
    fs::remove_file(f.dir.join("refuse-upload")).unwrap();
    let uploaded = ask(CloudRequest::UploadAfterExit).unwrap();
    assert!(matches!(uploaded, CloudState::Synced { .. }));
    assert!(matches!(state(), CloudState::Synced { at: Some(_) }));
    // One more file of the player that Epic does not hold.
    fs::write(documents.join("notes.txt"), "mine").unwrap();
    assert_eq!(state(), CloudState::NotTracked);
    fs::remove_file(documents.join("notes.txt")).unwrap();
    // A record from before MyGS read Epic's copy back proves nothing until it is read.
    let account = fs::read_dir(f.dir.join("cloud-records/epic"))
        .unwrap()
        .next();
    let record = fs::read_dir(account.unwrap().unwrap().path())
        .unwrap()
        .next();
    let record = record.unwrap().unwrap().path();
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert_eq!(
        old.as_object_mut().unwrap().remove("proven"),
        Some(json!(true))
    );
    fs::write(&record, old.to_string()).unwrap();
    assert_eq!(state(), CloudState::NotTracked);
    ask(CloudRequest::DownloadBeforeLaunch).unwrap();
    assert!(matches!(state(), CloudState::Synced { .. }));
    // Changed here, and changed elsewhere.
    fs::write(&slot, "here, later").unwrap();
    assert_eq!(state(), CloudState::LocalNewer);
    fs::write(&slot, "here").unwrap();
    let remote = f
        .dir
        .join("epic/legendary/cloud/2099.12.09-00.00.00.manifest");
    fs::create_dir_all(&remote).unwrap();
    fs::write(remote.join("slot.sav"), "there and longer").unwrap();
    assert_eq!(state(), CloudState::NotTracked);
}

/// Another Epic account's saves never go up with this account, and a game that is gone has
/// none to send; neither says that anything is in the cloud.
#[test]
fn nothing_goes_up_for_another_account_or_a_game_that_is_gone() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    fs::write(
        f.dir
            .join(format!("epic/legendary/metadata/{INSTALLED}.json")),
        json!({"metadata":{"customAttributes":{"CloudSaveFolder":{"value":"{UserDir}/G"}}}})
            .to_string(),
    )
    .unwrap();
    sign_in(&f.store);
    let saves = f.dir.join("prefix/drive_c/users/steamuser/Documents/G");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot.sav"), "here").unwrap();
    let ask = |request| f.store.cloud(INSTALLED, request).unwrap();
    assert_eq!(ask(CloudRequest::State), CloudState::LocalNewer);
    let library = f.dir.join("epic/library.json");
    let known: serde_json::Value = serde_json::from_slice(&fs::read(&library).unwrap()).unwrap();
    let change = |name: &str, value: serde_json::Value| {
        let mut library = known.clone();
        let games = library["games"].as_array_mut().unwrap();
        let game = games.iter_mut().find(|g| g["app_name"] == INSTALLED);
        game.unwrap()[name] = value;
        library.to_string()
    };
    fs::write(&library, change("owner", json!("Someone"))).unwrap();
    for request in [CloudRequest::State, CloudRequest::UploadAfterExit] {
        assert_eq!(ask(request), CloudState::NotTracked);
    }
    assert!(!f.store.service().gone(INSTALLED));
    // Gone: the state is still read, without an install folder.
    let gone = change("installed", json!(false)).replace(
        &format!(
            "\"install_path\":{}",
            json!(f.dir.join("games").join(INSTALLED))
        ),
        "\"install_path\":null",
    );
    assert!(gone.contains("\"install_path\":null"));
    fs::write(&library, gone).unwrap();
    assert!(f.store.service().gone(INSTALLED));
    assert_eq!(ask(CloudRequest::State), CloudState::LocalNewer);
    assert_eq!(ask(CloudRequest::UploadAfterExit), CloudState::NotTracked);
    assert!(f.store.confirms_uploads());
    assert!(!calls(&f).iter().any(|c| c[0] == "sync-saves"));
}

/// Installs the fresh game through the contract's own plan and worker.
fn sign_in_and_install_fresh(f: &Fixture) {
    let plan = f
        .store
        .plan_install(&InstallRequest {
            game: FRESH.into(),
            action: JobAction::Download,
            location: Some(f.dir.join("library")),
            languages: vec![],
            platform: Some(Platform::Linux),
            source: None,
        })
        .unwrap();
    assert_eq!(plan.locations[0].path, f.dir.join("library"));
    assert_eq!(plan.payload["platform"], "Linux");
    assert_eq!(plan.payload["kind"], "install");
    let progress = RecordedProgress::default();
    let outcome = f
        .store
        .job_worker(JobAction::Download)
        .unwrap()
        .run(
            &JobInput {
                id: "contract-download".into(),
                game: FRESH.into(),
                action: JobAction::Download,
                payload: plan.payload,
                progress: JobProgress::default(),
                cancelled: false,
                keep_data: false,
            },
            &progress,
            &StopSwitch::default(),
        )
        .unwrap();
    assert!(matches!(outcome, JobOutcome::Completed(_)));
    let reported = progress.0.into_inner().unwrap();
    assert!(
        reported
            .iter()
            .any(|p| p.fraction.is_some_and(|f| f > 0.0 && f < 1.0))
    );
    // "Preparing" until Legendary's first progress line, "Finishing" once the transfer ends.
    fn step(p: &JobProgress) -> Option<&str> {
        p.step.as_deref()
    }
    assert_eq!(
        step(&reported[0]),
        Some(mygs_store_contract::steps::PREPARING)
    );
    assert_eq!(reported[0].fraction, None);
    let moving = reported.iter().position(|p| p.fraction.is_some()).unwrap();
    assert!(
        reported[moving..]
            .iter()
            .all(|p| step(p) != Some("Preparing"))
    );
    let finishing = reported
        .iter()
        .position(|p| step(p) == Some(mygs_store_contract::steps::FINISHING))
        .unwrap();
    assert!(finishing > moving);
    let game = f
        .store
        .library()
        .unwrap()
        .into_iter()
        .find(|g| g.id == FRESH)
        .unwrap();
    assert_eq!(game.install, InstallState::Installed);
    assert_eq!(game.platform, Platform::Linux);
}

#[test]
fn workers_refuse_another_actions_job_and_keep_data_when_asked() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    sign_in(&f.store);
    let repair = f
        .store
        .plan_install(&InstallRequest {
            game: INSTALLED.into(),
            action: JobAction::Repair,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap();
    let job = |payload: serde_json::Value, cancelled: bool, keep_data: bool| JobInput {
        id: "contract-job".into(),
        game: INSTALLED.into(),
        action: JobAction::Repair,
        payload,
        progress: JobProgress::default(),
        cancelled,
        keep_data,
    };
    let wrong = f
        .store
        .job_worker(JobAction::Uninstall)
        .unwrap()
        .run(
            &job(repair.payload.clone(), false, false),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap_err();
    assert_eq!(wrong.code, JOB_MISMATCH);
    // A cancel that keeps data never runs the service's partial-data removal.
    let partial = f
        .dir
        .join("epic/transfers")
        .join(INSTALLED)
        .join("legendary/tmp");
    std::os::unix::fs::DirBuilderExt::mode(fs::DirBuilder::new().recursive(true), 0o700)
        .create(&partial)
        .unwrap();
    let worker = f.store.job_worker(JobAction::Repair).unwrap();
    let kept = worker
        .run(
            &job(repair.payload.clone(), true, true),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap();
    assert_eq!(kept, JobOutcome::Stopped);
    assert!(partial.exists());
    worker
        .run(
            &job(repair.payload.clone(), true, false),
            &RecordedProgress::default(),
            &StopSwitch::default(),
        )
        .unwrap();
    assert!(!partial.exists());
    // Updating a game that is not installed is refused with a typed error.
    let error = f
        .store
        .plan_install(&InstallRequest {
            game: FRESH.into(),
            action: JobAction::Update,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        })
        .unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Storage, NOT_INSTALLED)
    );
}

#[test]
fn epic_pages_carry_language_and_legendary_check() {
    use mygs_page::{Kind, Scope, validate::find};
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    let global = f.store.extras(None).unwrap();
    let (_, check) = find(&global, "legendary.check").unwrap();
    assert!(matches!(check.kind, Kind::Button { launch: false, .. }));
    assert_eq!(
        f.store
            .extra_action(None, "legendary.check", json!({}))
            .unwrap(),
        json!({"available": true})
    );
    let game = f.store.extras(Some(INSTALLED)).unwrap();
    let (section, language) = find(&game, "language").unwrap();
    assert_eq!(section.id, "epic.language");
    assert_eq!(language.scope, Some(Scope::Game));
    let Kind::Choice { options, .. } = &language.kind else {
        panic!("language choice")
    };
    assert!(
        options
            .iter()
            .any(|option| option.value == "french" && option.label == "Français")
    );
    assert!(section.items.iter().any(|item| matches!(
        &item.kind, Kind::Info { text, .. } if text == "Français"
    )));
    let (_, offline) = find(&game, mygs_store_epic::PLAY_OFFLINE).unwrap();
    assert!(matches!(offline.kind, Kind::Button { launch: true, .. }));
    assert!(!offline.remote);
    assert!(find(&game, mygs_store_epic::UPDATE_AND_PLAY).is_none());
    assert!(find(&game, "cloud-local").is_none()); // Native game.

    fs::write(f.dir.join("remote-build"), "2").unwrap();
    f.store.sync().unwrap();
    let update = f.store.extras(Some(INSTALLED)).unwrap();
    let (_, update) = find(&update, mygs_store_epic::UPDATE_AND_PLAY).unwrap();
    assert!(matches!(update.kind, Kind::Button { launch: true, .. }));
    assert!(!update.remote);
    let unknown = f.store.extras(Some("contract-no-such-game")).unwrap_err();
    assert_eq!(unknown.code, GAME_UNKNOWN);
}

/// Whether any process of `group` still exists (a zombie counts until it is reaped).
fn group_alive(group: i32) -> bool {
    unsafe { libc::kill(-group, 0) == 0 }
}

#[test]
fn a_stopped_preparation_ends_the_installers_process_group() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    let prefix = f.dir.join("prefix");
    fs::create_dir_all(&prefix).unwrap();
    let pids = f.dir.join("installer.pids");
    // A slow installer with a helper: the shell (the group leader) and a background sleep.
    let script = format!(
        "echo $$ > '{0}'; sleep 60 & echo $! >> '{0}'; wait",
        pids.display()
    );
    let requirement = mygs_store_epic::Requirement {
        name: "Slow requirement".into(),
        keys: vec!["slow".into()],
        prefix: prefix.clone(),
        executable: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: f.dir.clone(),
        env: Default::default(),
    };
    let step = PrepareStep {
        label: requirement.name.clone(),
        payload: serde_json::to_value(&requirement).unwrap(),
    };
    let stop = Arc::new(StopSwitch::default());
    let stopper = {
        let (stop, pids) = (stop.clone(), pids.clone());
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while fs::read_to_string(&pids).map_or(0, |t| t.lines().count()) < 2 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "installer never started"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            stop.0.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };
    let started = std::time::Instant::now();
    let error = f.store.prepare(INSTALLED, &step, &*stop).unwrap_err();
    stopper.join().unwrap();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Cancelled, codes::CANCELLED)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    let listed: Vec<i32> = fs::read_to_string(&pids)
        .unwrap()
        .lines()
        .map(|line| line.trim().parse().unwrap())
        .collect();
    let group = listed[0];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while group_alive(group) {
        assert!(
            std::time::Instant::now() < deadline,
            "the installer's process group {group} is still running"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Not recorded as installed: the next launch tries again.
    assert!(!prefix.join(".mygs-prerequisites.json").exists());
}

fn ask(game: &str, action: JobAction, location: Option<PathBuf>) -> InstallRequest {
    InstallRequest {
        game: game.into(),
        action,
        location,
        languages: vec![],
        platform: None,
        source: None,
    }
}

fn run_plan(store: &EpicStore, plan: &InstallPlan) -> StoreResult<JobOutcome> {
    store.job_worker(plan.action).unwrap().run(
        &JobInput {
            id: format!("job-{:?}", plan.action),
            game: plan.game.clone(),
            action: plan.action,
            payload: plan.payload.clone(),
            progress: JobProgress::default(),
            cancelled: false,
            keep_data: false,
        },
        &RecordedProgress::default(),
        &StopSwitch::default(),
    )
}

fn calls(f: &Fixture) -> Vec<Vec<String>> {
    fs::read_to_string(f.dir.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Verify runs `legendary verify` and fails as integrity when Legendary records a
/// repair; Move checks the folder, moves the bytes itself and lets Legendary only record the
/// new place; Import adopts a folder through `legendary import`.
#[test]
fn verify_move_and_import_go_through_legendary() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    sign_in(&f.store);
    let game = f.dir.join("games").join(INSTALLED);

    let verify = f
        .store
        .plan_install(&ask(INSTALLED, JobAction::Verify, None))
        .unwrap();
    run_plan(&f.store, &verify).unwrap();
    assert!(
        calls(&f)
            .iter()
            .any(|c| c[0] == "verify" && c[1] == INSTALLED)
    );
    fs::write(game.join("corrupt"), "").unwrap();
    let damaged = run_plan(&f.store, &verify).unwrap_err();
    assert_eq!(damaged.category, ErrorCategory::Integrity);
    fs::remove_file(game.join("corrupt")).unwrap();

    fs::create_dir_all(game.join("inside")).unwrap();
    for bad in [Some(game.join("inside")), Some(f.dir.join("games")), None] {
        let refused = f
            .store
            .plan_install(&ask(INSTALLED, JobAction::Move, bad))
            .unwrap_err();
        assert_eq!(refused.code, codes::INVALID_REQUEST);
    }
    fs::remove_dir(game.join("inside")).unwrap();
    let destination = f.dir.join("library2");
    let moving = f
        .store
        .plan_install(&ask(INSTALLED, JobAction::Move, Some(destination.clone())))
        .unwrap();
    assert!(
        !calls(&f).iter().any(|c| c[0] == "move"),
        "planning moves nothing"
    );
    run_plan(&f.store, &moving).unwrap();
    let target = destination.canonicalize().unwrap().join(INSTALLED);
    assert_eq!(fs::read_to_string(target.join("game.bin")).unwrap(), "game");
    assert!(!game.exists());
    let moved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(f.dir.join("epic/legendary/installed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(moved[INSTALLED]["install_path"], target.to_str().unwrap());
    assert_eq!(
        moved[INSTALLED]["language"], "fr",
        "the rest of the record is kept"
    );
    let base = target.parent().unwrap().to_str().unwrap().to_owned();
    assert!(calls(&f).contains(&vec![
        "move".to_owned(),
        INSTALLED.to_owned(),
        base,
        "--skip-move".to_owned()
    ]));
    let listed = f.store.library().unwrap();
    let copy = &listed
        .iter()
        .find(|g| g.id == INSTALLED)
        .unwrap()
        .installations;
    assert_eq!(copy.len(), 1);
    assert_eq!(copy[0].path, target);

    let mut import = ask(FRESH, JobAction::Import, None);
    assert_eq!(
        f.store.plan_install(&import).unwrap_err().code,
        codes::SOURCE_REQUIRED
    );
    let source = f.dir.join("found").join(FRESH);
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("game.exe"), "game").unwrap();
    import.source = Some(source.clone());
    let plan = f.store.plan_install(&import).unwrap();
    run_plan(&f.store, &plan).unwrap();
    let fresh = f.store.library().unwrap();
    let fresh = fresh.iter().find(|g| g.id == FRESH).unwrap();
    assert_eq!(fresh.install, InstallState::Installed);
    assert_eq!(fresh.installations[0].path, source);
    let again = f.store.plan_install(&import).unwrap_err();
    assert_eq!(again.code, codes::ALREADY_INSTALLED);
}

/// A Move whose Legendary record step fails puts the folder back, so installed.json and the
/// folder agree and the game can be moved again.
#[test]
fn failed_move_record_puts_the_folder_back() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    sign_in(&f.store);
    let game = f.dir.join("games").join(INSTALLED);
    let destination = f.dir.join("library2");
    let moving = f
        .store
        .plan_install(&ask(INSTALLED, JobAction::Move, Some(destination.clone())))
        .unwrap();
    fs::write(f.dir.join("fail-move"), "").unwrap();
    run_plan(&f.store, &moving).unwrap_err();
    assert!(calls(&f).iter().any(|c| c[0] == "move"));
    assert_eq!(fs::read_to_string(game.join("game.bin")).unwrap(), "game");
    assert!(!destination.join(INSTALLED).exists());
    let record: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(f.dir.join("epic/legendary/installed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        record[INSTALLED]["install_path"],
        game.canonicalize().unwrap().to_str().unwrap()
    );
    let again = f
        .store
        .plan_install(&ask(INSTALLED, JobAction::Move, Some(destination.clone())))
        .unwrap();
    run_plan(&f.store, &again).unwrap();
    assert!(
        destination
            .canonicalize()
            .unwrap()
            .join(INSTALLED)
            .join("game.bin")
            .exists()
    );
}

// Device code sign-in, on the scripted account service.

const ACTIVATE: &str = "https://www.epicgames.com/activate?userCode=ABCD1234";

/// Steps 1 and 2: the Switch client's token, then a code polled every second.
fn script_device_code(epic: &Script) {
    epic.reply(200, json!({"access_token": "switch-client-token"}));
    epic.reply(
        200,
        json!({"device_code": "device-code-secret", "user_code": "ABCD1234",
            "verification_uri": "https://www.epicgames.com/activate",
            "verification_uri_complete": ACTIVATE, "expires_in": 600, "interval": 1}),
    );
}

fn launcher_session() -> serde_json::Value {
    json!({"access_token": "launcher-access", "expires_in": 7200,
        "expires_at": "2999-01-01T00:00:00.000Z", "token_type": "bearer",
        "refresh_token": "launcher-refresh", "refresh_expires": 28800,
        "refresh_expires_at": "2999-01-01T08:00:00.000Z", "account_id": "contractaccount",
        "client_id": "launcher", "displayName": "Contract Player", "app": "launcher"})
}

fn pending() -> (u16, serde_json::Value) {
    (
        400,
        json!({"errorCode": "errors.com.epicgames.account.oauth.authorization_pending"}),
    )
}

fn choose_qr(f: &Fixture) -> SignInStep {
    script_device_code(&f.epic);
    f.store.sign_in_step(SignInInput::Start).unwrap();
    f.store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Qr,
        })
        .unwrap()
}

/// A poll after the interval.
fn poll(f: &Fixture) -> StoreResult<SignInStep> {
    std::thread::sleep(std::time::Duration::from_millis(1050));
    f.store.sign_in_step(SignInInput::Continue)
}

fn kills(epic: &Script) -> Vec<String> {
    epic.sent()
        .into_iter()
        .filter(|r| r.method == "DELETE")
        .map(|r| r.url.rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[test]
fn device_code_sign_in_shows_the_code_polls_and_keeps_the_launcher_session() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    match choose_qr(&f) {
        SignInStep::Qr {
            payload,
            expires_at: Some(_),
            link: Some(link),
        } => {
            assert_eq!(payload.0, ACTIVATE);
            assert_eq!(
                (link.label.as_str(), link.url.as_str()),
                ("Open in browser", ACTIVATE)
            );
        }
        other => panic!("expected the code, got {}", other.kind()),
    }
    let (status, body) = pending();
    f.epic.reply(status, body);
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    // Approved: the Switch session, its exchange code, the launcher session, two kills.
    f.epic
        .reply(200, json!({"access_token": "switch-user-token"}));
    f.epic.reply(200, json!({"code": "exchange-code-secret"}));
    f.epic.reply(200, launcher_session());
    f.epic.reply(204, json!({}));
    f.epic.reply(204, json!({}));
    match poll(&f).unwrap() {
        SignInStep::Done { account } => {
            assert_eq!(account.state, AccountState::Connected);
            assert_eq!(account.name.as_deref(), Some("Contract Player"));
        }
        other => panic!("expected done, got {}", other.kind()),
    }
    // The vault holds Epic's reply verbatim: Legendary's user.json.
    let stored: Vec<serde_json::Value> = f
        .vault
        .0
        .lock()
        .unwrap()
        .values()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(stored, [launcher_session()]);
    assert_eq!(kills(&f.epic), ["switch-user-token", "switch-client-token"]);
    let sent = f.epic.sent();
    let basic = |r: &HttpRequest| match &r.auth {
        Auth::Basic { id, .. } => Some(id.clone()),
        Auth::Bearer(_) => None,
    };
    let switch = basic(&sent[0]).unwrap();
    assert_eq!(sent[0].url, format!("{OAUTH}/token"));
    assert_eq!(
        sent[0].form,
        [("grant_type", "client_credentials".to_owned())]
    );
    assert_eq!(sent[1].url, format!("{OAUTH}/deviceAuthorization"));
    assert_eq!(sent[1].auth, Auth::Bearer("switch-client-token".into()));
    assert_eq!(sent[1].form, [("prompt", "login".to_owned())]);
    assert_eq!(basic(&sent[2]), Some(switch.clone()));
    assert_eq!(sent[4].auth, Auth::Bearer("switch-user-token".into()));
    assert_eq!(sent[4].url, format!("{OAUTH}/exchange"));
    assert_eq!(
        basic(&sent[5]).as_deref(),
        Some("34a02cf8f4414e29b15921876da36f9a")
    );
    assert_eq!(
        sent[5].form,
        [
            ("grant_type", "exchange_code".to_owned()),
            ("exchange_code", "exchange-code-secret".to_owned()),
            ("token_type", "eg1".to_owned()),
        ]
    );
    // No token in any URL other than the kill endpoint's own path.
    for request in &sent[..6] {
        for secret in ["switch-", "launcher-", "device-code", "exchange-code"] {
            assert!(!request.url.contains(secret), "{}", request.url);
        }
    }
    // Signed in: the library sync ran with the stored session.
    assert!(f.store.library().unwrap().iter().any(|g| g.id == FRESH));
}

#[test]
fn polling_before_the_interval_or_after_slow_down_does_not_call_epic() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    // The desktop polls every 1.5 s; faster answers the code again without Epic.
    assert_eq!(
        f.store.sign_in_step(SignInInput::Continue).unwrap().kind(),
        "qr"
    );
    assert_eq!(f.epic.sent().len(), 2);
    f.epic.reply(
        400,
        json!({"errorCode": "errors.com.epicgames.account.oauth.slow_down"}),
    );
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert_eq!(f.epic.sent().len(), 3);
    // slow_down added 5 s to the interval.
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert_eq!(f.epic.sent().len(), 3);
}

#[test]
fn an_expired_or_denied_code_ends_the_attempt_and_its_switch_session() {
    for (body, code) in [
        (
            json!({"errorCode": "errors.com.epicgames.not_found"}),
            codes::SIGNIN_EXPIRED,
        ),
        (
            json!({"errorCode": "errors.com.epicgames.account.oauth.authorization_denied"}),
            SIGNIN_REJECTED,
        ),
    ] {
        let parent = tempfile::tempdir().unwrap();
        let runtime = runtime();
        let f = fixture(parent.path(), runtime.handle());
        choose_qr(&f);
        f.epic.reply(400, body);
        f.epic.reply(204, json!({}));
        assert_eq!(poll(&f).unwrap_err().code, code);
        assert_eq!(kills(&f.epic), ["switch-client-token"]);
        // The attempt is over.
        assert_eq!(
            f.store
                .sign_in_step(SignInInput::Continue)
                .unwrap_err()
                .code,
            SIGNIN_OUT_OF_ORDER
        );
        assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
    }
}

#[test]
fn a_failed_exchange_still_kills_the_switch_session() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    f.epic
        .reply(200, json!({"access_token": "switch-user-token"}));
    f.epic.reply(200, json!({"code": "exchange-code-secret"}));
    f.epic.reply(
        400,
        json!({"errorCode": "errors.com.epicgames.account.oauth.exchange_code_not_found"}),
    );
    assert_eq!(poll(&f).unwrap_err().code, SIGNIN_REJECTED);
    // The kills got no reply (a transport failure): logged, the sign-in result unchanged.
    assert_eq!(kills(&f.epic), ["switch-user-token", "switch-client-token"]);
    assert!(f.vault.0.lock().unwrap().is_empty());
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
}

#[test]
fn cancel_or_a_new_attempt_kills_the_switch_session_and_no_answer_is_connection_required() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    match f.store.sign_in_step(SignInInput::Cancel).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::SignedOut),
        other => panic!("expected done, got {}", other.kind()),
    }
    assert_eq!(kills(&f.epic), ["switch-client-token"]);
    // A second code replaces the first, whose session ends.
    choose_qr(&f);
    f.epic.reply(204, json!({}));
    script_device_code(&f.epic);
    f.store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Qr,
        })
        .unwrap();
    assert_eq!(kills(&f.epic).len(), 2);
    // Epic out of reach.
    f.store.sign_in_step(SignInInput::Cancel).unwrap();
    f.store.sign_in_step(SignInInput::Start).unwrap();
    let error = f
        .store
        .sign_in_step(SignInInput::Choose {
            method: SignInMethod::Qr,
        })
        .unwrap_err();
    assert_eq!(error.code, CONNECTION_REQUIRED);
}

#[test]
fn a_lost_poll_keeps_the_code_and_a_later_approval_still_signs_in() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    // A server error, then no answer at all (no reply scripted): the code stays.
    f.epic.reply(503, json!({}));
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert!(kills(&f.epic).is_empty());
    f.epic
        .reply(200, json!({"access_token": "switch-user-token"}));
    f.epic.reply(200, json!({"code": "exchange-code-secret"}));
    f.epic.reply(200, launcher_session());
    match poll(&f).unwrap() {
        SignInStep::Done { account } => assert_eq!(account.state, AccountState::Connected),
        other => panic!("expected done, got {}", other.kind()),
    }
}

#[test]
fn throttling_slows_the_polls_like_slow_down() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    f.epic.reply(
        429,
        json!({"errorCode": "errors.com.epicgames.common.throttled"}),
    );
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert_eq!(f.epic.sent().len(), 3);
    assert_eq!(poll(&f).unwrap().kind(), "qr");
    assert_eq!(f.epic.sent().len(), 3);
}

#[test]
fn a_launcher_session_that_cannot_be_kept_is_ended_and_odd_tokens_never_reach_a_url() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    choose_qr(&f);
    f.epic
        .reply(200, json!({"access_token": "switch/user?token"}));
    f.epic.reply(200, json!({"code": "exchange-code-secret"}));
    let mut unkeepable = launcher_session();
    unkeepable["account_id"] = json!("");
    f.epic.reply(200, unkeepable);
    assert!(poll(&f).is_err());
    assert!(f.vault.0.lock().unwrap().is_empty());
    assert_eq!(kills(&f.epic), ["switch-client-token", "launcher-access"]);
}

#[test]
fn host_shutdown_ends_a_shown_code() {
    let parent = tempfile::tempdir().unwrap();
    let runtime = runtime();
    let f = fixture(parent.path(), runtime.handle());
    f.store.shutdown();
    assert!(kills(&f.epic).is_empty(), "no attempt, nothing to end");
    choose_qr(&f);
    f.store.shutdown();
    assert_eq!(kills(&f.epic), ["switch-client-token"]);
    assert_eq!(
        f.store
            .sign_in_step(SignInInput::Continue)
            .unwrap_err()
            .code,
        SIGNIN_OUT_OF_ORDER
    );
}
