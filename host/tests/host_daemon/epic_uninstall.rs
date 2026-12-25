//! An Epic game whose newest progress is not in the cloud: it goes up before the uninstall
//! removes the game. A scripted Legendary, no account and no real game.
use super::*;
use mygs_library::progress::{Established, Location, OWNER, Store as Progress};
use mygs_store_epic::{EpicService, EpicVault, VaultFuture};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// State beside the script. Markers: `refuse` (Epic takes nothing, Legendary ends well),
/// `slow` (an upload waits while it is there), `hold` (so does the removal's first step). The
/// folder `rival` is a save another device uploads under this host's.
const LEGENDARY: &str = r##"#!/usr/bin/python3
import os,sys,json,time,hashlib,shutil,calendar,configparser
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH']); host=Path(sys.argv[0]).resolve().parent
a=sys.argv[1:]; cmd=a[0]; cloud=host/'cloud'; cloud.mkdir(exist_ok=True)
def timed(what):
    with open(host/'times','a') as f: f.write('%.2f %s %s\n'%(time.time(),what,cmd))
import atexit; timed('+'); atexit.register(timed,'-')
def log(what):
    with open(host/'calls','a') as f: f.write(what+'\n')
def installed():
    p=root/'installed.json'
    return json.loads(p.read_text()) if p.exists() else {}
def dated(folder,version):
    when=calendar.timegm(time.strptime(version,'%Y.%m.%d-%H.%M.%S.manifest'))
    for p in folder.rglob('*'): os.utime(p,(when,when))
def wait(name):
    while (host/name).exists(): time.sleep(.02)
if cmd=='auth':
    sys.stdin.readline()
    json.dump({'displayName':'Player','account_id':'player','refresh_token':'t','expires_at':'2999-01-01T00:00:00.000Z'},open(root/'user.json','w'))
elif cmd=='list-games': print((host/'games.json').read_text())
elif cmd=='list-installed': print(json.dumps(list(installed().values())))
elif cmd=='list-files':
    log('remove'); wait('hold')
    base=Path(installed()[a[1]]['install_path'])
    print(json.dumps([{'filename':p.name,'sha_hash':hashlib.sha1(p.read_bytes()).hexdigest(),'file_size':p.stat().st_size,'install_tags':[],'flags':0} for p in base.iterdir()]))
elif cmd=='uninstall':
    data=installed(); data.pop(a[1],None); (root/'installed.json').write_text(json.dumps(data))
elif cmd=='list-saves':
    for name in sorted(os.listdir(cloud)): print(' +', name)
elif cmd=='download-saves':
    config=configparser.ConfigParser(); config.optionxform=str; config.read(root/'config.ini')
    for name in sorted(os.listdir(cloud)):
        print('[Core] INFO: Downloading "%s/manifests/%s"...'%(a[1],name),file=sys.stderr)
        to=Path(config['Legendary']['install_dir'])/'.saves'/a[1]/name[:-len('.manifest')]
        shutil.copytree(cloud/name,to); dated(to,name)
    print('[Core] INFO: Successfully completed savegame download.',file=sys.stderr)
elif cmd=='sync-saves':
    path=Path(a[a.index('--save-path')+1])
    if a[1] not in installed(): print('[cli] CRITICAL: Game not installed',file=sys.stderr); sys.exit(1)
    if '--force-upload' in a:
        log('upload'); wait('slow')
        newest=int(max(p.stat().st_mtime for p in path.rglob('*') if p.is_file()))
        fmt='%Y.%m.%d-%H.%M.%S.manifest'
        if (host/'rival').exists(): os.rename(host/'rival',cloud/time.strftime(fmt,time.gmtime(newest-1)))
        if not (host/'refuse').exists():
            shutil.copytree(path,cloud/time.strftime('%Y.%m.%d-%H.%M.%S.manifest',time.gmtime(newest)))
        log('uploaded')
    else:
        newest=sorted(os.listdir(cloud))[-1]
        shutil.rmtree(path); shutil.copytree(cloud/newest,path); dated(path,newest)
"##;

#[derive(Default)]
struct Vault(Mutex<HashMap<String, String>>);
impl EpicVault for Vault {
    fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String> {
        let found = self.0.lock().unwrap().get(account).cloned();
        Box::pin(async move { found.ok_or_else(|| anyhow::anyhow!("signed out")) })
    }
    fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()> {
        self.0.lock().unwrap().insert(account.into(), secret.into());
        Box::pin(async { Ok(()) })
    }
    fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()> {
        self.0.lock().unwrap().remove(account);
        Box::pin(async { Ok(()) })
    }
    fn remove_all(&self) -> VaultFuture<'_, ()> {
        self.0.lock().unwrap().clear();
        Box::pin(async { Ok(()) })
    }
}

/// A signed-in Epic with one installed Windows game and a save Epic does not have.
struct Epic {
    /// Its own app name: the progress and Cloud records are in the tests' one home.
    app: String,
    vault: Arc<Vault>,
    fake: PathBuf,
    save: PathBuf,
    prefix: PathBuf,
    times: fs::File,
}

/// A failed test shows when each Legendary run started (+) and ended (-). The folder is gone by
/// then, the open file is not.
impl Drop for Epic {
    fn drop(&mut self) {
        println!(
            "{}",
            std::io::read_to_string(&self.times).unwrap_or_default()
        );
    }
}

impl Epic {
    async fn new(f: &Fixture, app: &str) -> Self {
        let fake = f.base.join("epic-fake");
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join("legendary"), LEGENDARY).unwrap();
        chmod(&fake.join("legendary"), "700");
        let games = json!([{"app_name": app, "app_title": "Epic Game",
            "asset_infos": {"Windows": {"build_version": "1"}}}]);
        fs::write(fake.join("games.json"), games.to_string()).unwrap();
        let content = f.base.join("library/epic-game");
        put(&content, "game.exe", b"MZ");
        let legendary = f.base.join("epic/legendary");
        let installed = json!({app: {"app_name": app, "title": "Epic Game",
            "install_path": content, "executable": "game.exe", "version": "1",
            "platform": "Windows", "install_size": 2, "can_run_offline": true,
            "install_tags": []}});
        put(
            &legendary,
            "installed.json",
            installed.to_string().as_bytes(),
        );
        let metadata = json!({"app_name": app, "metadata": {"customAttributes": {
            "CloudSaveFolder": {"value": "{UserDir}/G"}}}});
        let file = format!("metadata/{app}.json");
        put(&legendary, &file, metadata.to_string().as_bytes());
        for private in [f.base.join("epic"), legendary.clone()] {
            chmod(&private, "700");
        }

        let game = sha256_hex(&format!("epicgames:{app}"));
        let environments = mygs_runners::EnvironmentStore::new(
            f.base.clone(),
            mygs_library::layout::data(&f.inputs.data_home),
        );
        let arch = mygs_runners::WindowsArch::Win64;
        let id = format!("epic-{app}");
        let prefix = environments.create(&id, arch).unwrap().prefix;
        mygs_runners::update_game_settings(&f.base, &game, |settings| {
            settings.environment_id = Some(id.clone());
            Ok(())
        })
        .unwrap();
        let place = Location::Prefix {
            prefix: prefix.clone(),
        };
        let store = Progress::from_home().unwrap();
        let how = Established::FirstLaunch;
        let title = format!("epicgames:{app}");
        store.establish(&game, &title, OWNER, place, how).unwrap();
        let save = prefix.join("drive_c/users/steamuser/Documents/G/slot.sav");
        put(save.parent().unwrap(), "slot.sav", b"progress");
        fs::write(fake.join("times"), "").unwrap();
        let epic = Self {
            times: fs::File::open(fake.join("times")).unwrap(),
            app: app.into(),
            vault: Arc::default(),
            fake,
            save,
            prefix,
        };
        let service = epic.service(f);
        let code = json!({"code": "code"});
        service.request("login", code).await.unwrap();
        service.request("sync", json!({})).await.unwrap();
        epic
    }
    /// The Epic service of one host run, as a new host process builds it.
    fn service(&self, f: &Fixture) -> EpicService {
        let service = EpicService::new(f.base.join("epic"), self.fake.join("legendary"))
            .with_accounts(self.vault.clone(), f.base.join("epic-runs"));
        host_daemon::stores::share_epic_service(service.clone());
        service
    }
    fn mark(&self, name: &str) {
        fs::write(self.fake.join(name), "").unwrap();
    }
    fn unmark(&self, name: &str) {
        fs::remove_file(self.fake.join(name)).unwrap();
    }
    /// A save another device uploaded.
    fn remote(&self, version: &str, content: &[u8]) {
        put(&self.fake.join("cloud").join(version), "slot.sav", content);
    }
    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.fake.join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }
    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }
    /// Uninstalls: the reply asks about the progress and does not wait for the upload.
    async fn uninstall(&self, host: &Host) {
        let request = json!({"type": "store.uninstall", "store": "epic", "game": self.app});
        let reply = host.op(request).await;
        assert_eq!(reply["ok"], true, "{reply}");
        let question = &reply["result"]["saves"]["question"];
        assert_eq!(question, "not_uploaded", "{reply}");
    }
    async fn job(&self, host: &Host) -> Value {
        let reply = host.op(json!({"type": "jobs.list"})).await;
        let jobs = reply["jobs"].as_array().unwrap();
        let found = jobs.iter().find(|job| job["kind"] == "uninstall");
        found.cloned().unwrap_or(Value::Null)
    }
    async fn phase(&self, host: &Host, phase: &str) {
        until(phase, async || {
            self.job(host).await["phase"]["state"] == phase
        })
        .await;
    }
    async fn called(&self, call: &str) {
        until(call, async || self.count(call) > 0).await;
    }
}

pub(super) async fn until(what: &str, met: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !met().await {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// The host did its part after the store's job: the entries left wait for an answer.
pub(super) fn carried_out(host: &Host) -> bool {
    let data = mygs_library::layout::data(&host.f.inputs.data_home);
    let journal = fs::read(data.join("uninstall-saves/journal.json")).unwrap();
    let journal: Value = serde_json::from_slice(&journal).unwrap();
    let games = journal["games"].as_object().unwrap();
    games.values().all(|game| game["removed"] == true)
}

async fn asked(host: &Host) -> Vec<String> {
    let asks = asks::owner_asks(host).await;
    let id = |ask: &Value| ask["question"]["id"].as_str().unwrap().to_owned();
    asks.iter().map(id).collect()
}

async fn answer(host: &Host, choice: &str) -> Value {
    let ask = asks::owner_asks(host).await.remove(0);
    let (id, revision) = (&ask["id"], &ask["revision"]);
    let answer = json!({"type": "ask.answer", "id": id, "revision": revision, "choice": choice});
    host.op(answer).await
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_goes_up_before_the_files_go_and_ends_the_question() {
    let f = fixture();
    let epic = Epic::new(&f, "up-first").await;
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.uninstall(&host).await;
    epic.phase(&host, "completed").await;
    until("the setup goes", async || !epic.prefix.exists()).await;
    assert_eq!(epic.calls(), ["upload", "uploaded", "remove"]);
    until("no question", async || asked(&host).await.is_empty()).await;
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_upload_or_a_conflict_uninstalls_and_the_saves_can_be_kept() {
    for (app, conflict) in [("refused", false), ("conflict", true)] {
        let f = fixture();
        let epic = Epic::new(&f, app).await;
        if conflict {
            epic.remote("2099.01.01-00.00.00.manifest", b"theirs");
        } else {
            epic.mark("refuse");
        }
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        epic.uninstall(&host).await;
        epic.phase(&host, "completed").await;
        // Never a side picked: a conflict is not touched.
        assert_eq!(epic.count("upload"), usize::from(!conflict), "{app}");
        assert_eq!(asked(&host).await, ["saves-not-uploaded"], "{app}");
        assert_eq!(fs::read(&epic.save).unwrap(), b"progress");
        // The game is gone: "Upload first" cannot work any more and offers to keep them.
        until("carried out", async || carried_out(&host)).await;
        let reply = answer(&host, "upload").await;
        assert_eq!(reply["done"], "asked", "{app}: {reply}");
        assert_eq!(reply["next"]["question"]["id"], "saves-no-cloud");
        assert_eq!(asked(&host).await, ["saves-no-cloud"], "{app}");
        let reply = answer(&host, "keep").await;
        assert_eq!(reply["done"], "kept", "{app}: {reply}");
        let kept = PathBuf::from(reply["kept"].as_str().unwrap());
        let kept = fs::read(kept.join("Documents/G/slot.sav")).unwrap();
        assert_eq!(kept, b"progress");
        host.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_files_change_the_question_and_only_one_is_open() {
    let f = fixture();
    let epic = Epic::new(&f, "other-files").await;
    let documents = epic.save.ancestors().nth(2).unwrap();
    put(documents, "notes.txt", b"mine");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.uninstall(&host).await;
    epic.phase(&host, "completed").await;
    until("the other question", async || {
        asked(&host).await == ["saves-no-cloud"]
    })
    .await;
    let ask = asks::owner_asks(&host).await.remove(0);
    let line = "Your progress is uploaded. Other files here are not.";
    assert_eq!(ask["question"]["body"], line, "{ask}");
    assert!(documents.join("notes.txt").is_file());
    host.shutdown().await.unwrap();
}

/// The host stops after the upload and before the first file goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_between_upload_and_removal_goes_on_without_a_second_upload() {
    let f = fixture();
    let epic = Epic::new(&f, "restart").await;
    epic.mark("hold");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.uninstall(&host).await;
    epic.called("remove").await;
    assert_eq!(epic.calls(), ["upload", "uploaded", "remove"]);
    host.shutdown().await.unwrap();
    assert!(epic.save.is_file());
    epic.unmark("hold");
    epic.service(&host.f);
    let mut host = restarted(host).await;
    epic.phase(&host, "completed").await;
    until("the setup goes", async || !epic.prefix.exists()).await;
    assert_eq!(epic.count("upload"), 1);
    host.shutdown().await.unwrap();
}

/// Both answers given while the upload runs count, and neither starts a second one.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_during_the_upload_is_not_lost() {
    for choice in ["upload", "delete"] {
        let f = fixture();
        let epic = Epic::new(&f, &format!("answer-{choice}")).await;
        epic.mark("slow");
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        epic.uninstall(&host).await;
        epic.called("upload").await;
        let reply = answer(&host, choice).await;
        assert_eq!(reply["done"], "waiting", "{choice}: {reply}");
        if choice == "delete" {
            // The game goes at once, its saves once nothing reads them any more.
            epic.phase(&host, "completed").await;
            assert_eq!(epic.count("uploaded"), 0);
            assert!(epic.save.is_file());
        }
        epic.unmark("slow");
        epic.phase(&host, "completed").await;
        until("the setup goes", async || !epic.prefix.exists()).await;
        assert_eq!(epic.count("upload"), 1, "{choice}");
        until("no question", async || asked(&host).await.is_empty()).await;
        host.shutdown().await.unwrap();
    }
}

/// Cancel means what it means today: the uninstall ends and nothing was removed.
#[tokio::test(flavor = "multi_thread")]
async fn cancel_during_the_upload_removes_nothing() {
    let f = fixture();
    let epic = Epic::new(&f, "cancel").await;
    let service = epic.service(&f);
    epic.mark("slow");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.uninstall(&host).await;
    epic.called("upload").await;
    let job = epic.job(&host).await;
    assert_eq!(job["progress"]["step"], "Preparing", "{job}");
    let cancel = json!({"type": "jobs.cancel", "id": job["id"], "keepData": false});
    let reply = host.op(cancel).await;
    assert_eq!(reply["ok"], true, "{reply}");
    epic.phase(&host, "cancelled").await;
    // Not uploaded as far as anyone knows: the mark stays, so a retry comes again.
    assert_eq!(service.pending_uploads().unwrap(), [epic.app.as_str()]);
    epic.unmark("slow");
    until("no question", async || asked(&host).await.is_empty()).await;
    assert_eq!(epic.count("remove"), 0);
    assert!(epic.save.is_file());
    assert!(host.f.base.join("library/epic-game/game.exe").is_file());

    // Retry is a new uninstall: it uploads and asks as the first one did.
    let again = json!({"type": "jobs.resume", "id": job["id"]});
    let reply = host.op(again).await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(
        reply["id"].is_string() && reply["id"] != job["id"],
        "{reply}"
    );
    until("uninstalled", async || {
        let list = host.op(json!({"type": "jobs.list"})).await;
        let jobs = list["jobs"].as_array().unwrap();
        let new = jobs.iter().find(|j| j["id"] == reply["id"]);
        new.is_some_and(|j| j["phase"]["state"] == "completed")
    })
    .await;
    until("the setup goes", async || !epic.prefix.exists()).await;
    assert_eq!(epic.count("remove"), 1);
    host.shutdown().await.unwrap();
}

/// Whatever a Play of the game is answered while its upload runs, it does not wait for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_does_not_wait_for_the_upload() {
    let f = fixture();
    let group = asks::group(&f.base.join("profile"));
    let epic = Epic::new(&f, "play").await;
    epic.mark("slow");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.uninstall(&host).await;
    epic.called("upload").await;
    let game = sha256_hex(&format!("epicgames:{}", epic.app));
    let play = json!({"method": "POST", "path": "/mygs/internal/resolve-launch",
        "body": {"game": game}, "client": group.tv});
    let limit = Duration::from_secs(20);
    let (status, _, _) = tokio::time::timeout(limit, host.api_call(play))
        .await
        .expect("a Play waits for the upload");
    assert_ne!(status, 0);
    assert_eq!(epic.count("uploaded"), 0, "the upload still runs");
    epic.unmark("slow");
    epic.phase(&host, "completed").await;
    host.shutdown().await.unwrap();
}

/// What a Play does in the game's own process once it has the game's setup: the entry goes and
/// its job is named.
fn played(f: &Fixture) {
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let journal = data.join("uninstall-saves/journal.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    let games = value["games"].as_object().unwrap();
    assert_eq!(games.len(), 1);
    let job = games.values().next().unwrap()["job"].clone();
    value["games"] = json!({});
    value["back"] = json!([job]);
    let next = journal.with_extension("next");
    fs::write(&next, value.to_string()).unwrap();
    chmod(&next, "600");
    fs::rename(next, journal).unwrap();
}

/// The player starts the game and quits it again before the upload ends, or while the host is
/// down: the uninstall is over and the game stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_during_the_upload_ends_the_uninstall_for_good() {
    for down in [false, true] {
        let f = fixture();
        let epic = Epic::new(&f, &format!("back-{down}")).await;
        epic.mark("slow");
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        epic.uninstall(&host).await;
        epic.called("upload").await;
        if down {
            host.shutdown().await.unwrap();
            played(&host.f);
            epic.unmark("slow");
            epic.service(&host.f);
            host = restarted(host).await;
        } else {
            played(&host.f);
        }
        epic.phase(&host, "cancelled").await;
        if !down {
            epic.unmark("slow");
        }
        until("no question", async || asked(&host).await.is_empty()).await;
        // Not at the next start either.
        host.shutdown().await.unwrap();
        epic.service(&host.f);
        let mut host = restarted(host).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(epic.job(&host).await["phase"]["state"], "cancelled");
        assert_eq!(epic.count("remove"), 0, "{down}");
        assert!(epic.save.is_file());
        assert!(host.f.base.join("library/epic-game/game.exe").is_file());
        host.shutdown().await.unwrap();
    }
}

/// An upload that takes too long lets the game go. Its saves and the question stay; what still
/// arrives cannot be read back any more, so it proves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_takes_too_long_lets_the_uninstall_go_on() {
    let f = fixture();
    let epic = Epic::new(&f, "too-long").await;
    epic.mark("slow");
    let short = Timing {
        uninstall_upload: Duration::from_millis(500),
        ..timing()
    };
    let mut host = sockets_up(start_timed(f, false, None, None, short)).await;
    epic.uninstall(&host).await;
    epic.phase(&host, "completed").await;
    assert_eq!((epic.count("remove"), epic.count("uploaded")), (1, 0));
    assert!(epic.save.is_file());
    assert_eq!(asked(&host).await, ["saves-not-uploaded"]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!carried_out(&host), "the setup is touched under the upload");
    epic.unmark("slow");
    until("it arrives", async || epic.count("uploaded") == 1).await;
    // Its setup waited for it: nothing goes under an upload.
    until("carried out", async || carried_out(&host)).await;
    let reply = answer(&host, "upload").await;
    assert_eq!(reply["next"]["question"]["id"], "saves-no-cloud", "{reply}");
    assert_eq!(epic.count("upload"), 1);
    assert_eq!(fs::read(&epic.save).unwrap(), b"progress");
    host.shutdown().await.unwrap();
}

/// A retry of the game's upload that still runs is the one upload; none is left afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_retry_and_the_uninstall_never_upload_at_once() {
    let f = fixture();
    let epic = Epic::new(&f, "retry").await;
    let service = epic.service(&f);
    service.note_pending_upload(&epic.app).unwrap();
    epic.mark("slow");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    epic.called("upload").await;
    epic.uninstall(&host).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(epic.calls(), ["upload"]);
    epic.unmark("slow");
    epic.phase(&host, "completed").await;
    until("the setup goes", async || !epic.prefix.exists()).await;
    assert_eq!(epic.count("upload"), 1);
    let reply = host.op(json!({"type": "jobs.list"})).await;
    let left = reply["jobs"].as_array().unwrap().iter().filter(|job| {
        let phase = job["phase"]["state"].as_str().unwrap();
        job["kind"] == "cloud_upload" && !["completed", "cancelled", "failed"].contains(&phase)
    });
    assert_eq!(left.count(), 0, "{reply}");
    assert!(service.pending_uploads().unwrap().is_empty());
    host.shutdown().await.unwrap();
}

/// Nothing is uploaded from a setup whose folders cannot all be read, nor for saves in shared
/// Windows folders, which no cloud covers.
#[tokio::test(flavor = "multi_thread")]
async fn no_upload_without_every_player_folder_or_for_shared_folders() {
    for shared in [false, true] {
        let f = fixture();
        let epic = Epic::new(&f, &format!("folders-{shared}")).await;
        if shared {
            let folder = epic.prefix.join("drive_c/ProgramData/Game");
            put(&folder, "slot.sav", b"shared");
        } else {
            let elsewhere = f.base.join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            let link = epic.prefix.join("drive_c/users/other");
            std::os::unix::fs::symlink(elsewhere, link).unwrap();
        }
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        let request = json!({"type": "store.uninstall", "store": "epic", "game": epic.app});
        let reply = host.op(request).await;
        assert!(reply["result"]["saves"]["question"].is_string(), "{reply}");
        epic.phase(&host, "completed").await;
        until("one question", async || asked(&host).await.len() == 1).await;
        assert_eq!(epic.count("upload"), 0, "{shared}");
        assert!(epic.save.is_file());
        host.shutdown().await.unwrap();
    }
}

/// The launch step of the game with the player's answer, as the launcher runs it.
async fn before_play(
    epic: &Epic,
    f: &Fixture,
    cloud: bool,
    answer: Option<&str>,
) -> anyhow::Result<()> {
    let game = sha256_hex(&format!("epicgames:{}", epic.app));
    let game = json!({"id": game, "name": "Epic Game", "executable": "/games/a"});
    let mut session = mygs_host::resolver::SessionPlan::epic();
    let root = f.base.join("epic");
    let facts = json!({"epic_app_name": epic.app, "epic_state_root": root,
        "epic_cloud": cloud, "cloud_action": answer});
    for (key, value) in facts.as_object().unwrap() {
        session.applied.insert(key.clone(), value.clone());
    }
    let launch = mygs_host::resolver::ResolvedLaunch {
        game: serde_json::from_value(game)?,
        session,
    };
    mygs_host::epic_cloud::prepare(&launch).await.map(drop)
}

/// The side that went with the player's answer comes back into the game's own folder.
#[tokio::test(flavor = "multi_thread")]
async fn the_losing_side_is_restored_from_the_saves_page_into_the_games_folder() {
    for (answer, chosen, lost) in [
        ("cloud-use-remote", "theirs", "progress"),
        ("cloud-use-local", "progress", "theirs"),
    ] {
        let f = fixture();
        let epic = Epic::new(&f, &format!("restore-{answer}")).await;
        epic.service(&f);
        put(&epic.fake.join("rival"), "slot.sav", b"theirs");
        // It goes up over a save of another device.
        before_play(&epic, &f, true, None).await.unwrap();
        assert_eq!(epic.count("uploaded"), 1);
        if answer == "cloud-use-remote" {
            // This host's save is only in its own upload now.
            fs::remove_file(&epic.save).unwrap();
        }
        assert!(before_play(&epic, &f, true, None).await.is_err(), "asks");
        before_play(&epic, &f, true, Some(answer)).await.unwrap();
        assert_eq!(fs::read_to_string(&epic.save).unwrap(), chosen);

        // The launch step writes in the tests' one home; this host has a data folder of its own.
        let made = mygs_host::operations::progress::Backups::from_home().unwrap();
        let game = sha256_hex(&format!("epicgames:{}", epic.app));
        let kept = mygs_library::layout::data(&f.inputs.data_home).join("progress-backups");
        fs::create_dir_all(&kept).unwrap();
        let copied = std::process::Command::new("cp")
            .arg("-a")
            .args([made.root().join(&game), kept])
            .status();
        assert!(copied.unwrap().success());
        let mut host = sockets_up(start_on(f, false, None, None)).await;
        let list = json!({"type": "progress.backups.list", "gameId": game});
        let list = host.op(list).await;
        let mut restored = vec![];
        for backup in list["backups"].as_array().unwrap() {
            fs::remove_file(&epic.save).unwrap();
            let restore = json!({"type": "progress.backups.restore", "gameId": game,
                "backupId": backup["id"]});
            let reply = host.op(restore).await;
            assert_eq!(reply["ok"], true, "{reply}");
            restored.push(fs::read_to_string(&epic.save).expect("in the game's folder"));
        }
        assert!(
            restored.iter().any(|save| save == lost),
            "{answer}: {restored:?}"
        );
        host.shutdown().await.unwrap();
    }
}

/// A game that no longer syncs has no question that could end a download left half in place:
/// all of it is kept and the game starts; without the backup it does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_placed_download_never_holds_a_game_without_cloud_for_good() {
    let f = fixture();
    let epic = Epic::new(&f, "no-cloud-left").await;
    epic.service(&f);
    let saves = epic.save.parent().unwrap();
    put(&saves.join(".mygs-download/old"), "slot.sav", b"before");
    fs::create_dir_all(saves.join(".mygs-download/new")).unwrap();
    let journal = json!({"version": 1, "folder": saves, "ready": true, "time": 1,
        "new": [{"name": "slot.sav", "size": 1, "sha1": "0"}], "old": ["slot.sav"]});
    let placing = f.base.join("epic/cloud-placing");
    put(
        &placing,
        &format!("{}.json", epic.app),
        journal.to_string().as_bytes(),
    );
    let placing = placing.join(format!("{}.json", epic.app));
    // One file cannot be read, so the backup fails.
    chmod(&epic.save, "000");
    assert!(before_play(&epic, &f, false, None).await.is_err());
    assert!(placing.exists() && saves.join(".mygs-download/old/slot.sav").exists());
    chmod(&epic.save, "600");
    before_play(&epic, &f, false, None).await.unwrap();
    assert!(!placing.exists() && !saves.join(".mygs-download").exists());
    assert_eq!(fs::read(&epic.save).unwrap(), b"progress");
    let game = sha256_hex(&format!("epicgames:{}", epic.app));
    let backups = mygs_host::operations::progress::Backups::from_home().unwrap();
    let kept = backups.list(&game).unwrap();
    assert_eq!((kept.len(), kept[0].pinned), (1, true));
    let into = f.base.join("kept");
    backups.restore_into(&kept[0], &into, &|| false).unwrap();
    let read = |name: &str| fs::read(into.join(name)).unwrap();
    assert_eq!(read("slot.sav"), b"progress");
    assert_eq!(read(".mygs-download/old/slot.sav"), b"before");
}
