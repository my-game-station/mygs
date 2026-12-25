use super::*;
use crate::{credentials::Session, standalone::RuntimeConfig};
const ACCOUNT: &str = "76561198000000000";
struct FixtureStarter {
    root: PathBuf,
    config: RuntimeConfig,
    port: u16,
}
impl Starter for FixtureStarter {
    fn core_port(&self) -> u16 {
        self.port
    }
    fn runtime_directory(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }
    fn reference_plan(
        &self,
        app: &str,
        account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<Option<crate::core_reference::ReferencePlan>> {
        mapping.map_or(Ok(None), |mapping| {
            plan_reference(&self.root, &self.config, app, account, mapping, true)
        })
    }

    fn official_client_running(&self) -> bool {
        self.root.join("official-client").exists()
    }
    fn validate(&self, _app: &str, _account: &str) -> Result<()> {
        if self.root.join("payload-missing").exists() {
            return Err(crate::policy::LaunchRequirement::RuntimeSetup.into());
        }
        Ok(())
    }
    fn start<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
    ) -> Starting<'a> {
        Box::pin(async move {
            // An install job that locks the game after the broker's own look at the lock.
            let _job = self.root.join("job-starts").exists().then(|| {
                mygs_library::content_lease::ContentLease::write(
                    &self.root.join(format!("app-{app}.lock")),
                )
                .unwrap()
            });
            crate::standalone::start_owned_for_app(
                &self.config,
                &self.root,
                &Session {
                    steam_id: account.into(),
                    account_name: "fixture".into(),
                    refresh_token: "SESSION_CANARY_PRIVATE".into(),
                },
                target,
                Some(app),
            )
            .await
        })
    }
}
async fn fixture() -> (tempfile::TempDir, SessionCoordinator) {
    fixture_with_idle(IDLE).await
}
async fn fixture_with_idle(idle: Duration) -> (tempfile::TempDir, SessionCoordinator) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.path().join("session.json"),format!(r#"{{"steamId":"{ACCOUNT}","accountName":"fixture","version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000"}}"#)).unwrap();
    fs::set_permissions(
        root.path().join("session.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let binary = root.path().join("runtime");
    let source = r#"#!/usr/bin/python3
import sys,json,pathlib,os,signal,time
root=pathlib.Path(__file__).parent
def stop(*args):
 if root.joinpath('slow-stop').exists():time.sleep(3.3)
 root.joinpath('stopped').touch();sys.exit(0)
signal.signal(signal.SIGTERM,stop)
for line in sys.stdin:
 r=json.loads(line);op=r['operation']
 if op=='login':
  with root.joinpath('logins').open('a') as f:f.write('login\n')
  if root.joinpath('grandchild').exists():
   # A process the core starts that leaves its group and ignores a stop.
   child=os.fork()
   if child==0:
    os.setsid();signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(60);os._exit(0)
   root.joinpath('grandchild-pid').write_text(str(child))
  if root.joinpath('slow-login').exists():time.sleep(float(root.joinpath('slow-login').read_text()))
  # The first cores get no connection to Steam: said only to a host that asks.
  if root.joinpath('no-connection').exists() and 'connectLimitMs' in r['payload']:
   print(json.dumps({'id':r['id'],'ok':False,'error':'signin_connect_stalled'}),flush=True);continue
  if root.joinpath('reject-login').exists():
   print(json.dumps({'id':r['id'],'ok':False,'error':root.joinpath('reject-login').read_text() or 'signin_credentials_rejected'}),flush=True);continue
 if op=='cloud.sync':root.joinpath('syncing').touch();time.sleep(30)
 if op=='status' and root.joinpath('slow-status').exists():time.sleep(float(root.joinpath('slow-status').read_text()))
 value={'ready':True,'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib','pid':os.getpid(),'playing_elsewhere':root.joinpath('elsewhere').exists(),'offline':root.joinpath('offline').exists()}
 if op=='cloud.capability':
  value={'state':'disabled','reason':'cloud_unsupported'} if root.joinpath('cloud-unsupported').exists() else {'state':'unavailable','reason':'cloud_setup_unavailable'}
 if op=='cloud.compare':value={'local':{'files':[]},'remote':{'files':[]}}
 if op=='app.running':
  if root.joinpath('old-core').exists():
   print(json.dumps({'id':r['id'],'ok':False,'error':'unsupported_operation','result':{'stage':'request','failure_type':'state'}}),flush=True);continue
  if root.joinpath('hung-app').exists():time.sleep(30)
  value={'running':root.joinpath('app-running').exists()}
 print(json.dumps({'id':r['id'],'ok':True,'result':value}),flush=True)
 if op=='quit':
  if root.joinpath('slow-stop').exists():time.sleep(30)
  break
"#;
    assert!(std::process::Command::new("/usr/bin/python3").args(["-c","import pathlib,sys;p=pathlib.Path(sys.argv[1]);p.write_text(sys.argv[2]);p.chmod(0o700)"]).arg(&binary).arg(source).status().unwrap().success());
    let starter = FixtureStarter {
        root: root.path().into(),
        config: RuntimeConfig {
            binary,
            root: root.path().join("core"),
            home: root.path().join("home"),
        },
        port: std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port(),
    };
    fs::write(root.path().join("core-port"), starter.port.to_string()).unwrap();
    let coordinator = SessionCoordinator::start_with_idle(root.path(), Arc::new(starter), idle)
        .await
        .unwrap();
    (root, coordinator)
}
#[tokio::test]
async fn repeated_play_and_recovery_reuse_one_authenticated_core() {
    let (root, mut coordinator) = fixture().await;
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    let mut first = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let pid = first.id();
    assert!(!cleanup_proven(root.path()).await.unwrap());
    assert!(Runtime::acquire(root.path(), "620", ACCOUNT).await.is_err());
    first.stop().await;
    assert!(cleanup_proven(root.path()).await.unwrap());
    let mut next = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(next.id(), pid);
    next.stop().await;
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\n"
    );
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    coordinator.shutdown().await;
}
#[tokio::test]
async fn offline_core_is_reported_and_replaced_by_a_fresh_sign_in_on_the_next_play() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("offline"), "").unwrap();
    let mut first = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(first.is_offline());
    first.stop().await;
    // The network may be back: an offline core is never reused, so Cloud can resume.
    fs::remove_file(root.path().join("offline")).unwrap();
    // Past the sign-in budget's short success cooldown.
    tokio::time::sleep(Duration::from_millis(3100)).await;
    let mut next = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(!next.is_offline());
    next.stop().await;
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\nlogin\n"
    );
    coordinator.shutdown().await;
}
#[tokio::test]
async fn dropped_cloud_lease_drains_before_quiescence_and_shutdown() {
    let (root, mut coordinator) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let mut request = Box::pin(runtime.request("cloud.sync", json!({})));
    tokio::select! {_=&mut request=>panic!("fixture should stay pending"),_=async{while !root.path().join("syncing").exists(){tokio::time::sleep(Duration::from_millis(5)).await;}}=>{}}
    drop(request);
    drop(runtime);
    tokio::time::timeout(Duration::from_secs(3), async {
        while !root.path().join("stopped").exists() {
            assert!(!cleanup_proven(root.path()).await.unwrap_or(false));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !cleanup_proven(root.path()).await.unwrap_or(false) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_game_that_never_reaches_steam_abandons_the_lease_and_the_core_drains() {
    use crate::standalone::{Registration, check_registration};
    let ahead = tokio::time::Instant::now() + Duration::from_secs(25);
    let (root, mut coordinator) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(runtime.app_running(620).await.unwrap(), Some(false));
    fs::write(root.path().join("app-running"), "").unwrap();
    assert_eq!(
        check_registration(&mut runtime, 620, None, ahead, &mut Some(false)).await,
        Some(Registration::Started)
    );
    // An older core does not know the check: the lease stays and the game goes on as before.
    fs::write(root.path().join("old-core"), "").unwrap();
    assert_eq!(
        check_registration(&mut runtime, 620, None, ahead, &mut Some(false)).await,
        Some(Registration::Unknown)
    );
    runtime.request("status", json!({})).await.unwrap();
    fs::remove_file(root.path().join("old-core")).unwrap();
    // A core stuck on the check counts as not started; the launch it ends abandons the core,
    // and the stop drains it instead of keeping it warm.
    fs::write(root.path().join("hung-app"), "").unwrap();
    assert_eq!(
        check_registration(&mut runtime, 620, None, ahead, &mut Some(false)).await,
        Some(Registration::NotStarted)
    );
    runtime.abandon();
    assert!(runtime.request("status", json!({})).await.is_err());
    // The guard ends cleanly only when the drained core's cleanup is proven.
    assert!(runtime.stop().await);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(root.path().join("stopped").exists()
            && cleanup_proven(root.path()).await.unwrap_or(false))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    coordinator.shutdown().await;
}
fn gone(pid: u32) -> bool {
    crate::core_process::Observation::new(pid).is_none_or(|p| !p.alive())
}
#[tokio::test]
async fn a_not_started_launch_resets_the_core_and_the_next_launch_gets_a_fresh_one() {
    use crate::standalone::{Registration, check_registration};
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("grandchild"), "").unwrap();
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let first = runtime.id();
    let escaped: u32 = fs::read_to_string(root.path().join("grandchild-pid"))
        .unwrap()
        .parse()
        .unwrap();
    // A process of this host still holds the core's port after the core is gone.
    let mut holder = hold_core_port(root.path()).await;
    fs::write(root.path().join("hung-app"), "").unwrap();
    let ahead = tokio::time::Instant::now() + Duration::from_secs(25);
    assert_eq!(
        check_registration(&mut runtime, 620, None, ahead, &mut Some(false)).await,
        Some(Registration::NotStarted)
    );
    runtime.abandon();
    // The guard's clean game-not-started end needs this proof.
    assert!(runtime.stop().await);
    assert!(gone(escaped), "the core's setsid child outlived the drain");
    assert!(
        tokio::time::timeout(Duration::from_secs(1), holder.wait())
            .await
            .is_ok(),
        "the port holder outlived the reset"
    );
    fs::remove_file(root.path().join("hung-app")).unwrap();
    fs::remove_file(root.path().join("grandchild")).unwrap();
    // Past the sign-in budget's short success cooldown.
    tokio::time::sleep(Duration::from_millis(3100)).await;
    let mut next = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_ne!(next.id(), first);
    assert_eq!(next.app_running(620).await.unwrap(), Some(false));
    assert!(next.stop().await);
    coordinator.shutdown().await;
}
/// A child of this process listening on the fixture core's port.
async fn hold_core_port(root: &Path) -> tokio::process::Child {
    let port = writer_port(root);
    let holder = tokio::process::Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import socket,sys,time\ns=socket.socket();s.bind(('127.0.0.1',int(sys.argv[1])));s.listen();time.sleep(60)",
        ])
        .arg(port.to_string())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = holder.id().unwrap();
    while !crate::core_process::listeners(port).contains(&pid) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    holder
}
fn writer_port(root: &Path) -> u16 {
    fs::read_to_string(root.join("core-port"))
        .unwrap()
        .parse()
        .unwrap()
}
#[tokio::test]
async fn a_reset_never_touches_a_core_a_lease_holds_or_one_kept_warm() {
    let (root, mut coordinator) = fixture().await;
    let mut lease = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let pid = lease.id();
    assert!(!reset_after_abandon(root.path()).await.unwrap());
    lease.request("status", json!({})).await.unwrap();
    assert!(lease.stop().await);
    // Released: the core stays warm for the next launch.
    assert!(!reset_after_abandon(root.path()).await.unwrap());
    let mut next = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(next.id(), pid);
    assert!(next.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn another_service_joins_without_taking_over_the_owner() {
    let (root, mut owner) = fixture().await;
    let mut joined = SessionCoordinator::start(root.path()).await.unwrap();
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    runtime.stop().await;
    joined.shutdown().await;
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    stop_account(root.path(), ACCOUNT).await.unwrap();
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    owner.shutdown().await;
}
/// Steam's sign-out (`logout` runs `stop_account`) stops the core it kept warm. A core
/// a game's lease holds is never stopped under it: the stop is refused, as the host refuses
/// the sign-out itself while a game runs, and the core stops at the next sign-out.
#[tokio::test]
async fn sign_out_stops_the_warm_core_and_never_one_a_game_holds() {
    let (root, mut coordinator) = fixture().await;
    let mut lease = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let pid = lease.id().expect("the core runs");
    assert!(stop_account(root.path(), ACCOUNT).await.is_err());
    assert!(!gone(pid), "a held core keeps running");
    assert!(lease.stop().await);
    assert!(!gone(pid), "a released core stays warm");
    stop_account(root.path(), ACCOUNT).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !gone(pid) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the signed-out account's core stops");
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    coordinator.shutdown().await;
}
/// A session file nobody can read names no account: the sign-out still ends the running core,
/// and says so when it cannot.
#[tokio::test]
async fn sign_out_with_an_unreadable_session_stops_the_running_core() {
    let (root, mut coordinator) = fixture().await;
    let helper = root.path().join("helper");
    let source = r#"#!/usr/bin/python3
import sys,json,os
root=os.environ['MYGS_STEAM_ROOT']
for line in sys.stdin:
 r=json.loads(line)
 if r['operation']=='logout': os.unlink(root+'/session.json')
 print(json.dumps({'id':r['id'],'ok':True,'result':{'available':True,'authenticated':False}}),flush=True)
"#;
    assert!(std::process::Command::new("/usr/bin/python3").args(["-c","import pathlib,sys;p=pathlib.Path(sys.argv[1]);p.write_text(sys.argv[2]);p.chmod(0o700)"]).arg(&helper).arg(source).status().unwrap().success());
    let mut lease = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let pid = lease.id().expect("the core runs");
    let session = root.path().join("session.json");
    fs::write(&session, r#"{"version":2,"steamId":"#).unwrap();
    let service = crate::SteamService::new(root.path().into(), helper).unwrap();
    // A game holds the core: no sign-out is claimed and the file stays for another try.
    assert!(service.request("logout", json!({})).await.is_err());
    assert!(!gone(pid) && session.exists());
    assert!(lease.stop().await);
    service.request("logout", json!({})).await.unwrap();
    assert!(!session.exists());
    tokio::time::timeout(Duration::from_secs(3), async {
        while !gone(pid) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the core stops");
    service.shutdown().await;
    coordinator.shutdown().await;
}
#[tokio::test]
async fn live_catalogue_identity_works_before_native_play_without_restoring_a_session() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (root, mut owner) = fixture().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let provider: StatusProvider = Arc::new(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(
                json!({"authenticated":true,"steam_id":ACCOUNT,"private":"CATALOGUE_CANARY_PRIVATE"}),
            )
        })
    });
    let registration = register_catalogue_status(root.path(), provider)
        .await
        .unwrap();
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!root.path().join("logins").exists());
    drop(registration);
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    owner.shutdown().await;
}
#[tokio::test]
async fn unauthenticated_ipc_cannot_touch_an_existing_account_core() {
    use tokio::io::AsyncReadExt;
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    runtime.stop().await;
    let mut stream = UnixStream::connect(root.path().join("core-session.sock"))
        .await
        .unwrap();
    stream
        .write_all(b"{\"authorization\":\"UNTRUSTED_CANARY\"}\n")
        .await
        .unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert!(bytes.is_empty());
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    owner.shutdown().await;
}
#[tokio::test]
async fn idle_core_expires_without_an_account_sign_in_or_game_takeover() {
    let (root, mut owner) = fixture_with_idle(Duration::from_millis(10)).await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    runtime.stop().await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while verified_steam_account(root.path()).await.unwrap().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\n"
    );
    owner.shutdown().await;
}
#[tokio::test]
async fn playing_elsewhere_stops_only_our_core_without_reauthentication() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    fs::write(root.path().join("elsewhere"), b"").unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !status(root.path())
            .await
            .is_ok_and(|value| value["playing_elsewhere"] == true)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    runtime.stop().await;
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\n"
    );
    owner.shutdown().await;
}
#[tokio::test]
async fn coordinator_error_output_never_contains_unexpected_native_text() {
    use tokio::io::AsyncReadExt;
    let (mut read, mut write) = tokio::io::duplex(4096);
    reply(
        &mut write,
        &json!("test"),
        Err(anyhow::anyhow!("COORDINATOR_CANARY_PRIVATE")),
    )
    .await
    .unwrap();
    drop(write);
    let mut text = String::new();
    read.read_to_string(&mut text).await.unwrap();
    assert!(!text.contains("COORDINATOR_CANARY_PRIVATE"));
    assert!(text.contains("coordinator_unavailable"));
}
#[tokio::test]
async fn explicit_quiescence_drains_the_idle_core_but_normal_release_preserves_it() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(runtime.stop().await);
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    assert!(quiescent(root.path()).await.unwrap());
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}
#[tokio::test]
async fn incomplete_or_corrupt_writer_evidence_never_certifies_this_boot_idle() {
    let (root, mut owner) = fixture().await;
    write_fence(root.path(), "620", &[]).unwrap();
    assert!(!cleanup_proven(root.path()).await.unwrap());
    assert!(
        quiescent(root.path())
            .await
            .unwrap_err()
            .to_string()
            .contains("Restart the host")
    );
    fs::write(root.path().join("core-session-writers.json"), b"corrupt").unwrap();
    assert!(quiescent(root.path()).await.is_err());
    assert!(!cleanup_proven(root.path()).await.unwrap());
    owner.shutdown().await;
}
#[tokio::test]
async fn a_recoverable_fence_whose_writers_exited_does_not_block_status() {
    let (root, mut owner) = fixture().await;
    let gone = crate::core_process::Observation {
        pid: u32::MAX - 1,
        birth: 1,
    };
    publish_fence(root.path(), "620", &[gone], true).unwrap();
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}
#[tokio::test]
async fn an_explicit_new_boot_recovery_can_retire_an_unknown_old_writer_fence() {
    let (root, mut owner) = fixture().await;
    write_fence(root.path(), "620", &[]).unwrap();
    let mut fence = writer_fence(root.path()).unwrap().unwrap();
    fence.boot = "00000000-0000-0000-0000-000000000000".into();
    fs::write(
        root.path().join("core-session-writers.json"),
        serde_json::to_vec(&fence).unwrap(),
    )
    .unwrap();
    assert!(quiescent(root.path()).await.unwrap());
    assert!(cleanup_proven(root.path()).await.unwrap());
    owner.shutdown().await;
}
#[tokio::test]
async fn creator_exit_drains_the_core_even_if_an_unrelated_child_keeps_the_socket() {
    use std::os::fd::{AsRawFd, FromRawFd};
    let (root, mut owner) = fixture().await;
    let source = r#"import socket,json,pathlib,sys,os,time
root=pathlib.Path(sys.argv[1]);s=socket.socket(socket.AF_UNIX);s.connect(str(root/'core-session.sock'))
s.sendall((json.dumps({'authorization':(root/'core-session.key').read_text()})+'\n').encode())
s.sendall((json.dumps({'id':'acquire','operation':'acquire','payload':{'appId':'620','steamId':'76561198000000000'}})+'\n').encode())
reply=json.loads(s.makefile().readline());assert reply['ok'],reply
child=os.fork()
if child==0:time.sleep(30);os._exit(0)
(root/'socket-holder').write_text(str(child))
"#;
    let result = tokio::process::Command::new("/usr/bin/python3")
        .args(["-c", source])
        .arg(root.path())
        .status()
        .await
        .unwrap();
    assert!(result.success());
    let pid = fs::read_to_string(root.path().join("socket-holder"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
    assert!(fd >= 0);
    let holder = unsafe { fs::File::from_raw_fd(fd) };
    let outcome = tokio::time::timeout(Duration::from_secs(4), async {
        while !cleanup_proven(root.path()).await.unwrap_or(false)
            || verified_steam_account(root.path()).await.unwrap().is_some()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let survived = crate::core_process::Observation::new(pid).is_some_and(|p| p.alive());
    unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            holder.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        );
    }
    assert!(
        survived,
        "the inherited socket holder must remain unrelated"
    );
    outcome.unwrap();
    owner.shutdown().await;
}

#[tokio::test]
async fn missing_binary_and_rejected_login_do_not_leave_an_unknown_writer_fence() {
    let (root, mut owner) = fixture().await;
    fs::remove_file(root.path().join("runtime")).unwrap();
    assert!(Runtime::acquire(root.path(), "620", ACCOUNT).await.is_err());
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
    let (root, mut owner) = fixture().await;
    fs::write(root.path().join("reject-login"), b"").unwrap();
    let error = Runtime::acquire(root.path(), "620", ACCOUNT)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("Sign out"), "{error}");
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}

#[tokio::test]
async fn temporary_logon_failures_and_budget_refusal_leave_no_reboot_fence() {
    for code in ["signin_timeout", "signin_unavailable"] {
        let (root, mut owner) = fixture().await;
        fs::write(root.path().join("reject-login"), code).unwrap();
        let error = Runtime::acquire(root.path(), "620", ACCOUNT)
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("Restart the host"), "{error}");
        assert!(cleanup_proven(root.path()).await.unwrap());
        assert!(!root.path().join("core-session-writers.json").exists());
        owner.shutdown().await;
    }
    // A failed sign-in leaves a backoff: the budget refuses the next launch before it
    // starts anything. (The short gap after a sign-in that worked is waited out.)
    let (root, mut owner) = fixture().await;
    fs::write(root.path().join("reject-login"), "signin_timeout").unwrap();
    assert!(Runtime::acquire(root.path(), "620", ACCOUNT).await.is_err());
    fs::remove_file(root.path().join("reject-login")).unwrap();
    assert!(Runtime::acquire(root.path(), "620", ACCOUNT).await.is_err());
    assert_eq!(logins(root.path()).await, 1, "the refused launch signed in");
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}

#[tokio::test]
async fn catalogue_identity_registration_reconnects_after_broker_restart_without_sign_in() {
    let (root, mut owner) = fixture().await;
    let provider: StatusProvider =
        Arc::new(|| Box::pin(async { Ok(json!({"authenticated":true,"steam_id":ACCOUNT})) }));
    let registration = register_catalogue_status(root.path(), provider)
        .await
        .unwrap();
    assert_eq!(
        verified_steam_account(root.path())
            .await
            .unwrap()
            .as_deref(),
        Some(ACCOUNT)
    );
    owner.shutdown().await;
    let mut replacement = SessionCoordinator::start(root.path()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while verified_steam_account(root.path())
            .await
            .unwrap_or(None)
            .as_deref()
            != Some(ACCOUNT)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!root.path().join("logins").exists());
    drop(registration);
    replacement.shutdown().await;
}
#[tokio::test]
async fn content_mutation_drains_matching_idle_core_and_preserves_parallel_other_games() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(prepare_content_mutation(root.path(), "620").await.is_err());
    prepare_content_mutation(root.path(), "730").await.unwrap();
    assert!(runtime.stop().await);
    prepare_content_mutation(root.path(), "620").await.unwrap();
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}
#[tokio::test]
async fn maximum_writer_set_roundtrips_and_an_oversized_set_never_replaces_it() {
    let (root, mut owner) = fixture().await;
    let mut writers = (0..128)
        .map(|i| crate::core_process::Observation {
            pid: u32::MAX - i,
            birth: u64::MAX,
        })
        .collect::<Vec<_>>();
    publish_fence(root.path(), "620", &writers, true).unwrap();
    let before = fs::read(root.path().join("core-session-writers.json")).unwrap();
    assert!(before.len() > 4096);
    assert_eq!(
        writer_fence(root.path()).unwrap().unwrap().survivors.len(),
        128
    );
    writers.push(crate::core_process::Observation { pid: 2, birth: 1 });
    assert!(publish_fence(root.path(), "620", &writers, true).is_err());
    assert_eq!(
        fs::read(root.path().join("core-session-writers.json")).unwrap(),
        before
    );
    let mut invalid = writer_fence(root.path()).unwrap().unwrap();
    invalid.boot = String::new();
    fs::write(
        root.path().join("core-session-writers.json"),
        serde_json::to_vec(&invalid).unwrap(),
    )
    .unwrap();
    assert!(writer_fence(root.path()).is_err());
    assert!(quiescent(root.path()).await.is_err());
    owner.shutdown().await;
}
#[tokio::test]
async fn malformed_cloud_reply_is_evicted_in_the_owner_before_returning_an_error() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(runtime.request("cloud.status", json!({})).await.is_err());
    assert!(runtime.stop().await);
    assert_eq!(verified_steam_account(root.path()).await.unwrap(), None);
    owner.shutdown().await;
}

#[tokio::test]
async fn a_cloud_comparison_passes_through_a_lease() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let sides = runtime.request("cloud.compare", json!({})).await.unwrap();
    assert!(sides["local"].is_object() && sides["remote"].is_object());
    assert!(runtime.stop().await);
    owner.shutdown().await;
}

#[tokio::test]
async fn control_drain_deadline_covers_a_slow_verified_graceful_shutdown() {
    let (root, mut owner) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(runtime.stop().await);
    fs::write(root.path().join("slow-stop"), b"").unwrap();
    let began = Instant::now();
    assert!(quiescent(root.path()).await.unwrap());
    assert!(began.elapsed() >= Duration::from_secs(3));
    assert!(!root.path().join("core-session-writers.json").exists());
    owner.shutdown().await;
}
#[tokio::test]
async fn an_exec_failure_with_no_child_does_not_leave_an_incomplete_writer_fence() {
    let (root, mut owner) = fixture().await;
    let busy = fs::OpenOptions::new()
        .write(true)
        .open(root.path().join("runtime"))
        .unwrap();
    assert!(Runtime::acquire(root.path(), "620", ACCOUNT).await.is_err());
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    drop(busy);
    owner.shutdown().await;
}
#[test]
fn keyring_failures_keep_their_fixed_actionable_code_instead_of_restart() {
    let error = anyhow::Error::new(crate::credentials::CredentialStoreUnavailable)
        .context("Private credential lookup failed");
    assert_eq!(error_code(&error), "credential_store_unavailable");
}
#[tokio::test]
async fn typed_signin_wait_crosses_actor_reply_without_private_payloads() {
    use tokio::io::AsyncReadExt;
    let root = tempfile::tempdir().unwrap();
    let account = "76561198000000000";
    crate::core_auth_budget::Attempt::begin(root.path(), account, "RETRY_CANARY_PRIVATE")
        .unwrap()
        .finish(crate::core_auth_budget::Outcome::RateLimited)
        .unwrap();
    let error =
        crate::core_auth_budget::Attempt::begin(root.path(), account, "RETRY_CANARY_PRIVATE")
            .err()
            .unwrap();
    let (mut read, mut write) = tokio::io::duplex(4096);
    reply(&mut write, &json!("wait"), Err(error)).await.unwrap();
    drop(write);
    let mut bytes = Vec::new();
    read.read_to_end(&mut bytes).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["error"], "signin_rate_limited");
    assert!(
        value["retry_after"]
            .as_u64()
            .is_some_and(|seconds| (1..=60).contains(&seconds))
    );
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("RETRY_CANARY_PRIVATE")
    );
    let (mut read, mut write) = tokio::io::duplex(4096);
    let busy = anyhow::Error::new(crate::core_auth_budget::SignInProgress)
        .context("PRIVATE_PROGRESS_CANARY");
    reply(&mut write, &json!("busy"), Err(busy)).await.unwrap();
    drop(write);
    let mut bytes = Vec::new();
    read.read_to_end(&mut bytes).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["error"], "signin_in_progress");
    assert!(value.get("retry_after").is_none());
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("PRIVATE_PROGRESS_CANARY")
    );
}

fn existing_fixture_starter(root: &Path) -> Arc<dyn Starter> {
    Arc::new(FixtureStarter {
        root: root.into(),
        config: RuntimeConfig {
            binary: root.join("runtime"),
            root: root.join("core"),
            home: root.join("home"),
        },
        port: writer_port(root),
    })
}
#[tokio::test]
async fn idle_desktop_broker_promotes_to_host_without_stopping_a_new_host_lease() {
    let (root, mut desktop) = fixture().await;
    let mut host = SessionCoordinator::start_host_with(
        root.path(),
        existing_fixture_starter(root.path()),
        IDLE,
    )
    .await
    .unwrap();
    assert!(host.host_listener());
    assert!(host.owns_listener());
    let mut next = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    desktop.shutdown().await;
    assert_eq!(
        next.request("status", json!({})).await.unwrap()["authenticated"],
        true
    );
    next.stop().await;
    host.shutdown().await;
}
#[tokio::test]
async fn host_promotion_refuses_an_active_desktop_lease_without_native_auth_or_takeover() {
    let (root, mut desktop) = fixture().await;
    let mut current = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let pid = current.id();
    let mut joined = SessionCoordinator::start_host_with(
        root.path(),
        existing_fixture_starter(root.path()),
        IDLE,
    )
    .await
    .unwrap();
    assert!(!joined.host_listener());
    assert!(!joined.owns_listener());
    assert_eq!(
        current.request("status", json!({})).await.unwrap()["authenticated"],
        true
    );
    assert_eq!(current.id(), pid);
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\n"
    );
    joined.shutdown().await;
    current.stop().await;
    desktop.shutdown().await;
}
#[tokio::test]
async fn explicit_content_retry_recovers_a_proved_old_boot_writer_without_authentication() {
    let (root, mut old) = fixture().await;
    old.shutdown().await;
    write_fence(root.path(), "620", &[]).unwrap();
    let mut fence = writer_fence(root.path()).unwrap().unwrap();
    fence.boot = "00000000-0000-0000-0000-000000000000".into();
    fs::write(
        root.path().join("core-session-writers.json"),
        serde_json::to_vec(&fence).unwrap(),
    )
    .unwrap();
    let mut owner =
        SessionCoordinator::start_with(root.path(), existing_fixture_starter(root.path()))
            .await
            .unwrap();
    assert!(!cleanup_proven(root.path()).await.unwrap());
    prepare_content_mutation(root.path(), "620").await.unwrap();
    assert!(!root.path().join("core-session-writers.json").exists());
    assert!(!root.path().join("logins").exists());
    assert!(cleanup_proven(root.path()).await.unwrap());
    owner.shutdown().await;
}

#[tokio::test]
async fn promotion_drains_a_cached_idle_core_without_another_sign_in() {
    let (root, mut desktop) = fixture().await;
    let mut first = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let observation = crate::core_process::Observation::new(first.id().unwrap()).unwrap();
    first.stop().await;
    let mut host = SessionCoordinator::start_host_with(
        root.path(),
        existing_fixture_starter(root.path()),
        IDLE,
    )
    .await
    .unwrap();
    assert!(host.host_listener());
    assert!(!observation.alive());
    assert_eq!(
        fs::read_to_string(root.path().join("logins")).unwrap(),
        "login\n"
    );
    desktop.shutdown().await;
    host.shutdown().await;
}

#[test]
fn missing_runtime_payload_keeps_a_safe_setup_error_code() {
    let error: anyhow::Error = crate::policy::LaunchRequirement::RuntimeSetup.into();
    assert_eq!(error_code(&error), "runtime_setup_required");
}

#[tokio::test]
async fn early_payload_failure_crosses_lease_reply_without_authentication_attempt() {
    let (root, mut owner) = fixture().await;
    fs::write(root.path().join("payload-missing"), "").unwrap();
    let error = Runtime::acquire(root.path(), "620", ACCOUNT)
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.downcast_ref::<crate::policy::LaunchRequirement>(),
        Some(&crate::policy::LaunchRequirement::RuntimeSetup)
    );
    assert!(!root.path().join("logins").exists());
    assert!(!root.path().join("core-auth-budget").exists());
    owner.shutdown().await;
}

struct ProtectedFixtureStarter {
    root: PathBuf,
    config: RuntimeConfig,
    plan: crate::core_reference::ReferencePlan,
    enriched: Option<crate::core_reference::ReferencePlan>,
}
impl Starter for ProtectedFixtureStarter {
    fn reference_plan(
        &self,
        _app: &str,
        account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<Option<crate::core_reference::ReferencePlan>> {
        ensure!(account == ACCOUNT, "account_mismatch");
        mapping
            .map(|mapping| {
                ensure!(
                    mapping.content_path == self.plan.content_path
                        && mapping.compat_data_path == self.plan.compat_data_path,
                    "content_mapping_unverified"
                );
                self.plan.revalidate()?;
                Ok(self.plan.clone())
            })
            .transpose()
    }
    fn start<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
    ) -> Starting<'a> {
        Box::pin(async move {
            let mut reference = None;
            self.start_reference(app, account, target, &mut reference)
                .await
        })
    }
    fn start_reference<'a>(
        &'a self,
        _app: &'a str,
        _account: &'a str,
        target: &'a mut Option<Runtime>,
        reference: &'a mut Option<crate::core_reference::ReferencePlan>,
    ) -> Starting<'a> {
        Box::pin(async move {
            if reference.is_some()
                && let Some(enriched) = self.enriched.as_ref()
            {
                *reference = Some(enriched.clone());
            }
            if let Some(plan) = reference.as_ref() {
                plan.prepare()?;
                fs::write(self.root.join("reference-fingerprint"), &plan.fingerprint)?;
                fs::write(self.root.join("reference-prepared"), b"prepared")?;
            }
            if self.root.join("fail-reference-start").exists() {
                anyhow::bail!("fixture start failed");
            }
            if self.root.join("slow-reference-start").exists() {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            *target = Some(Runtime::spawn(&self.config).await?);
            target
                .as_mut()
                .unwrap()
                .login("fixture", "FIXTURE_REFERENCE_TOKEN", ACCOUNT)
                .await
        })
    }
}

async fn protected_fixture() -> (
    crate::core_reference::tests::Fixture,
    SessionCoordinator,
    crate::core_reference::ReferencePlan,
) {
    protected_fixture_with_software(false).await
}
async fn protected_fixture_with_software(
    software: bool,
) -> (
    crate::core_reference::tests::Fixture,
    SessionCoordinator,
    crate::core_reference::ReferencePlan,
) {
    let mut f = crate::core_reference::tests::Fixture::new();
    let binary = f.source.join("reference-core");
    fs::write(&binary, r#"#!/usr/bin/python3
import sys,json,pathlib,os,time
root=pathlib.Path(__file__).parent
for line in sys.stdin:
 r=json.loads(line);op=r['operation']
 value={'ready':True,'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib','pid':os.getpid(),'playing_elsewhere':False,'reference_fingerprint':root.joinpath('reference-fingerprint').read_text()}
 if op.startswith('cloud.'):
  root.joinpath('inspect-entered').touch()
  if root.joinpath('slow-inspect').exists():time.sleep(0.2)
  value={'reason':None,'roots':[]}
 print(json.dumps({'id':r['id'],'ok':True,'result':value}),flush=True)
 if op=='quit':break
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    f.config.binary = binary;
    fs::write(f.source.join("session.json"), format!(r#"{{"steamId":"{ACCOUNT}","accountName":"fixture","version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000"}}"#)).unwrap();
    fs::set_permissions(
        f.source.join("session.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    if software {
        f.software(9001, "Verified runtime", None);
    }
    let base = f.plan().unwrap();
    let plan = if software {
        f.plan_with_dependencies(&[9001]).unwrap()
    } else {
        base.clone()
    };
    let starter = ProtectedFixtureStarter {
        root: f.source.clone(),
        config: f.config.clone(),
        plan: base,
        enriched: software.then(|| plan.clone()),
    };
    let coordinator = SessionCoordinator::start_with_idle(&f.source, Arc::new(starter), IDLE)
        .await
        .unwrap();
    (f, coordinator, plan)
}
async fn wait_for_reference(predicate: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn failed_reference_start_retires_prepared_aliases_without_native_writers() {
    let (f, mut coordinator, plan) = protected_fixture().await;
    fs::write(f.source.join("fail-reference-start"), b"fail").unwrap();
    assert!(
        Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
            .await
            .is_err()
    );
    assert!(f.source.join("reference-prepared").exists());
    assert!(
        !plan.core_content_path.exists(),
        "failed start lost prepared alias retirement authority"
    );
    assert!(cleanup_proven(&f.source).await.unwrap());
    assert_eq!(
        fs::read(f.mapping.content_path.join("asset.bin")).unwrap(),
        b"original asset"
    );
    coordinator.shutdown().await;
}
#[tokio::test]
async fn cancelled_reference_start_retires_aliases_created_before_the_first_await() {
    let (f, mut coordinator, plan) = protected_fixture().await;
    fs::write(f.source.join("slow-reference-start"), b"slow").unwrap();
    let root = f.source.clone();
    let mapping = f.mapping.clone();
    let pending =
        tokio::spawn(
            async move { Runtime::acquire_for_mapping(&root, "620", ACCOUNT, &mapping).await },
        );
    wait_for_reference(|| f.source.join("reference-prepared").exists()).await;
    assert!(plan.core_content_path.exists());
    pending.abort();
    let _ = pending.await;
    wait_for_reference(|| !plan.core_content_path.exists()).await;
    assert!(cleanup_proven(&f.source).await.unwrap());
    coordinator.shutdown().await;
}
#[tokio::test]
async fn quiescence_retires_reference_aliases_only_after_the_owned_core_exits() {
    let (f, mut coordinator, plan) = protected_fixture().await;
    let mut runtime = Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
        .await
        .unwrap();
    let pid = runtime.id().unwrap();
    assert!(plan.core_content_path.exists());
    assert!(
        !quiescent(&f.source).await.unwrap(),
        "an active lease cannot be retired"
    );
    assert!(plan.core_content_path.exists());
    assert!(runtime.stop().await);
    assert!(
        plan.core_content_path.exists(),
        "ordinary release preserves the healthy idle core"
    );
    assert!(quiescent(&f.source).await.unwrap());
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert!(!plan.core_content_path.exists());
    coordinator.shutdown().await;
}
fn change_reference_manifest(f: &crate::core_reference::tests::Fixture) {
    let path = f
        .mapping
        .content_path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("appmanifest_620.acf");
    let body = fs::read_to_string(&path).unwrap();
    fs::write(path, body.replace("\"buildid\" \"7\"", "\"buildid\" \"8\"")).unwrap();
}
#[tokio::test]
async fn reference_change_before_cloud_is_rejected_before_native_entry() {
    let (f, mut coordinator, plan) = protected_fixture().await;
    let mut runtime = Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
        .await
        .unwrap();
    let binding = runtime
        .cloud_binding(
            620,
            f.mapping.content_path.clone(),
            crate::standalone::cloud::CloudPlatform::LinuxNative,
            None,
        )
        .unwrap();
    change_reference_manifest(&f);
    let error = runtime.cloud_inspect(&binding).await.unwrap_err();
    assert!(error.to_string().contains("cloud-action-required"));
    assert!(!f.source.join("inspect-entered").exists());
    assert!(!plan.core_content_path.exists());
    runtime.stop().await;
    coordinator.shutdown().await;
}
#[tokio::test]
async fn reference_change_during_cloud_cannot_return_a_successful_result() {
    let (f, mut coordinator, plan) = protected_fixture().await;
    let mut runtime = Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
        .await
        .unwrap();
    let binding = runtime
        .cloud_binding(
            620,
            f.mapping.content_path.clone(),
            crate::standalone::cloud::CloudPlatform::LinuxNative,
            None,
        )
        .unwrap();
    fs::write(f.source.join("slow-inspect"), b"slow").unwrap();
    let pending = tokio::spawn(async move {
        let result = runtime.cloud_inspect(&binding).await;
        runtime.stop().await;
        result
    });
    wait_for_reference(|| f.source.join("inspect-entered").exists()).await;
    change_reference_manifest(&f);
    let error = pending.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("cloud-action-required"));
    assert!(!plan.core_content_path.exists());
    coordinator.shutdown().await;
}

#[tokio::test]
async fn fixed_native_preparation_phase_survives_actor_without_private_causes() {
    let error = preparation_error(
        "credentials",
        anyhow::anyhow!("PRIVATE_NATIVE_DIAGNOSTIC_CANARY"),
    );
    let (mut read, mut write) = tokio::io::duplex(4096);
    reply(&mut write, &json!("phase"), Err(error))
        .await
        .unwrap();
    drop(write);
    let mut bytes = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut read, &mut bytes)
        .await
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("PRIVATE_NATIVE_DIAGNOSTIC_CANARY"));
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["error"], "native_operation_failed");
    assert_eq!(value["stage"], "credentials");
    assert_eq!(value["failure_type"], "unavailable");
}

#[tokio::test]
async fn ordinary_cloud_supported_acquire_does_not_require_a_disabled_capability() {
    let (root, mut coordinator) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(runtime.id().is_some());
    assert!(!runtime.confirmed_cloud_unsupported());
    assert!(runtime.stop().await);
    coordinator.shutdown().await;
}

#[tokio::test]
async fn missing_cached_appinfo_uses_authenticated_cloud_capability() {
    let (root, mut coordinator) = fixture().await;
    let prefix = root.path().join("prefix");
    let mapping = crate::core_reference::ReferenceMapping {
        content_path: root.path().join("content"),
        compat_data_path: Some(prefix),
        native_roots: None,
        compat_tool: None,
        shared: Vec::new(),
    };
    // No cached record and no authenticated answer: preserve Retry.
    let error = Runtime::acquire_for_mapping(root.path(), "4084710", ACCOUNT, &mapping)
        .await
        .err()
        .expect("Cloud capability is unknown");
    assert_eq!(
        crate::standalone::cloud::action_reason(&error).as_deref(),
        Some("cloud_setup_unavailable")
    );
    fs::write(root.path().join("cloud-unsupported"), []).unwrap();
    let mut runtime = Runtime::acquire_for_mapping(root.path(), "4084710", ACCOUNT, &mapping)
        .await
        .unwrap();
    assert!(runtime.confirmed_cloud_unsupported());
    assert!(!root.path().join("syncing").exists());
    assert!(runtime.stop().await);
    coordinator.shutdown().await;
}

#[tokio::test]
async fn readonly_cloud_capability_is_forwarded_without_requiring_disabled_or_draining_core() {
    let (root, mut coordinator) = fixture().await;
    let mut runtime = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    let binding = runtime
        .cloud_binding(
            620,
            root.path().join("content"),
            crate::standalone::cloud::CloudPlatform::LinuxNative,
            None,
        )
        .unwrap();
    let capability = runtime.cloud_capability(&binding).await.unwrap();
    assert_eq!(
        capability.state,
        crate::standalone::cloud::CloudState::Unavailable
    );
    assert_eq!(
        capability.reason.as_deref(),
        Some("cloud_setup_unavailable")
    );
    assert!(!root.path().join("syncing").exists());
    assert!(runtime.stop().await);
    assert!(status(root.path()).await.unwrap()["authenticated"] == true);
    coordinator.shutdown().await;
}

#[tokio::test]
async fn cloud_setup_phase_survives_actor_with_only_retry_and_local_actions() {
    let (mut read, mut write) = tokio::io::duplex(4096);
    reply(
        &mut write,
        &json!("phase"),
        Err(crate::standalone::cloud::setup_at("startup_baseline")),
    )
    .await
    .unwrap();
    drop(write);
    let mut bytes = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut read, &mut bytes)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["error"], "cloud_setup_unavailable");
    assert_eq!(value["stage"], "startup_baseline");
    assert!(
        !crate::standalone::cloud::setup_at("PRIVATE_STAGE_CANARY")
            .to_string()
            .contains("PRIVATE_STAGE_CANARY")
    );
}

#[tokio::test]
async fn enriched_reference_recovery_reuses_the_live_core_with_pending_local_changes() {
    let (f, mut coordinator, plan) = protected_fixture_with_software(true).await;
    let mut first = Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
        .await
        .unwrap();
    let pid = first.id();
    assert!(first.stop().await);
    fs::write(
        f.mapping
            .content_path
            .join("saves")
            .join(ACCOUNT)
            .join("new-progress.sav"),
        b"newer local progress",
    )
    .unwrap();
    let mut recovered = Runtime::acquire_for_mapping(&f.source, "620", ACCOUNT, &f.mapping)
        .await
        .unwrap();
    assert_eq!(
        recovered.id(),
        pid,
        "base-vs-enriched fingerprint comparison must not drain the known baseline"
    );
    assert!(plan.software[0].core_path.exists());
    assert!(recovered.stop().await);
    assert!(quiescent(&f.source).await.unwrap());
    assert!(!plan.core_content_path.exists() && !plan.software[0].core_path.exists());
    assert_eq!(
        fs::read(
            f.mapping
                .content_path
                .join("saves")
                .join(ACCOUNT)
                .join("new-progress.sav")
        )
        .unwrap(),
        b"newer local progress"
    );
    coordinator.shutdown().await;
}

/// Fixture cores that log every start and sign-in; the stages are the two bounded starts.
struct CountingStages {
    config: RuntimeConfig,
    target: Option<Runtime>,
}
impl CountingStages {
    async fn start_core(&mut self) -> Result<()> {
        self.target = Some(Runtime::spawn(&self.config).await?);
        self.target
            .as_mut()
            .unwrap()
            .login("fixture", "COUNTING_TOKEN", ACCOUNT)
            .await
    }
}
impl ReferenceStages for CountingStages {
    fn baseline(&mut self) -> Baseline<'_> {
        Box::pin(async move {
            self.start_core().await?;
            if self.target.as_ref().is_some_and(Runtime::is_offline) {
                return Ok(None);
            }
            assert!(self.target.as_mut().unwrap().stop().await);
            self.target = None;
            Ok(Some(crate::standalone::cloud::StartupProof {
                manifest: self.config.root.join("baseline.json"),
                sha256: "0".repeat(64),
                remote_version: "7".into(),
            }))
        })
    }
    fn sandboxed(&mut self, _startup: crate::standalone::cloud::StartupProof) -> Starting<'_> {
        Box::pin(self.start_core())
    }
}
#[tokio::test]
async fn a_matching_cloud_record_starts_one_core_and_signs_in_once() {
    async fn count(case: &str) -> (usize, usize) {
        let temp = tempfile::tempdir().unwrap();
        let (source, binding, saves) =
            crate::standalone::cloud::tests::recorded_startup_fixture(temp.path());
        match case {
            "no record" => fs::remove_dir_all(temp.path().join("cloud-records")).unwrap(),
            "changed local" => fs::write(saves.join("progress.sav"), b"changed!").unwrap(),
            "offline" => {
                fs::remove_dir_all(temp.path().join("cloud-records")).unwrap();
                fs::write(temp.path().join("offline"), b"").unwrap();
            }
            _ => {}
        }
        let binary = temp.path().join("counting-core");
        fs::write(&binary, r#"#!/usr/bin/python3
import sys,json,pathlib,os
root=pathlib.Path(__file__).parent
with root.joinpath('starts').open('a') as f:f.write('start\n')
for line in sys.stdin:
 r=json.loads(line);op=r['operation']
 if op=='login':
  with root.joinpath('logins').open('a') as f:f.write('login\n')
  if root.joinpath('slow-login').exists():time.sleep(float(root.joinpath('slow-login').read_text()))
 value={'ready':True,'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib','pid':os.getpid(),'playing_elsewhere':False,'offline':root.joinpath('offline').exists()}
 print(json.dumps({'id':r['id'],'ok':True,'result':value}),flush=True)
 if op=='quit':break
"#).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut stages = CountingStages {
            config: RuntimeConfig {
                binary,
                root: temp.path().join("core"),
                home: binding.home.clone(),
            },
            target: None,
        };
        let recorded =
            crate::standalone::cloud::recorded_startup(&source, &binding, "plan", false, &[])
                .map(|(proof, _)| proof);
        start_reference_stages(&mut stages, recorded).await.unwrap();
        assert!(stages.target.as_mut().unwrap().stop().await);
        let lines = |name: &str| {
            fs::read_to_string(temp.path().join(name))
                .unwrap_or_default()
                .lines()
                .count()
        };
        (lines("starts"), lines("logins"))
    }
    assert_eq!(count("matching record").await, (1, 1));
    assert_eq!(count("no record").await, (2, 2));
    assert_eq!(count("changed local").await, (2, 2));
    assert_eq!(count("offline").await, (1, 1));
}

/// One line of the lease protocol, as a caller that speaks it by hand reads it.
async fn lease_line(read: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), line(read))
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}
#[tokio::test]
async fn an_acquire_reports_core_start_and_sign_in_only_to_a_caller_that_asks() {
    let (root, mut coordinator) = fixture().await;
    let acquire = |progress: bool| {
        let mut bytes = json!({"id":"1","operation":"acquire","payload":{"appId":"620","steamId":ACCOUNT,"progress":progress}}).to_string();
        bytes.push('\n');
        bytes
    };
    let (read, mut write) = connect(root.path()).await.unwrap().into_split();
    let mut read = BufReader::new(read);
    write.write_all(acquire(true).as_bytes()).await.unwrap();
    let mut stages = Vec::new();
    let reply = loop {
        let value = lease_line(&mut read).await;
        if value.get("id").is_some() {
            break value;
        }
        assert!(value.get("ok").is_none(), "{value}");
        if let Some(stage) = value["progress"]["stage"].as_str() {
            stages.push(stage.to_owned());
        }
    };
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(stages, ["starting_steam", "signing_in"]);
    drop((read, write));
    coordinator.shutdown().await;
    // An older caller reads the first line as the reply: it must be the reply.
    let (root, mut coordinator) = fixture().await;
    let (read, mut write) = connect(root.path()).await.unwrap().into_split();
    let mut read = BufReader::new(read);
    write.write_all(acquire(false).as_bytes()).await.unwrap();
    let reply = lease_line(&mut read).await;
    assert_eq!((&reply["id"], &reply["ok"]), (&json!("1"), &json!(true)));
    drop((read, write));
    coordinator.shutdown().await;
}

async fn logins(root: &Path) -> usize {
    fs::read_to_string(root.join("logins"))
        .unwrap_or_default()
        .lines()
        .count()
}
fn warm_code(error: &anyhow::Error) -> String {
    error
        .downcast_ref::<crate::standalone::CoreFailure>()
        .map(|failure| failure.0.clone())
        .unwrap_or_else(|| format!("{error:#}"))
}
fn warmup_refused(error: &anyhow::Error) -> bool {
    warm_code(error) == "warmup_refused"
}
#[tokio::test]
async fn a_launch_after_a_warm_up_reuses_the_warm_core_without_a_second_start() {
    let (root, mut coordinator) = fixture().await;
    // The warm-up shows life but names no launch stage.
    let (read, mut write) = connect(root.path()).await.unwrap().into_split();
    let mut read = BufReader::new(read);
    let mut request = json!({"id":"1","operation":"acquire","payload":{"appId":"620","steamId":ACCOUNT,"progress":true,"warmup":true}}).to_string();
    request.push('\n');
    write.write_all(request.as_bytes()).await.unwrap();
    let reply = loop {
        let value = lease_line(&mut read).await;
        if value.get("id").is_some() {
            break value;
        }
        assert_eq!(value["progress"], json!({}), "a warm-up names no stage");
    };
    assert_eq!(reply["result"]["warmed"], true, "{reply}");
    drop((read, write));
    // The core stays, idle: nothing is leased and no game owns it.
    let idle = status(root.path()).await.unwrap();
    assert_eq!(
        (&idle["authenticated"], &idle["active_lease"]),
        (&json!(true), &json!(false)),
        "{idle}"
    );
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 1, "the launch signed in again");
    // A second warm-up of the warm game starts nothing either, and never takes a lease.
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    launch.request("status", json!({})).await.unwrap();
    assert!(launch.stop().await);
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    assert_eq!(logins(root.path()).await, 1);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_launch_that_arrives_during_a_warm_up_waits_for_it_and_never_fails() {
    let (root, mut coordinator) = fixture().await;
    let game = root.path().join("steamapps/common/game");
    fs::create_dir_all(&game).unwrap();
    fs::write(root.path().join("steamapps/appmanifest_620.acf"),r#""AppState" { "appid" "620" "name" "Fixture" "StateFlags" "4" "installdir" "game" "buildid" "1" "InstalledDepots" { "621" { "manifest" "123" } } }"#).unwrap();
    fs::write(root.path().join("slow-login"), "1.5").unwrap();
    let warm = tokio::spawn({
        let root = root.path().to_owned();
        async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    let during = status(root.path()).await.unwrap();
    assert_eq!(during["warming"], true, "{during}");
    assert!(
        crate::standalone::services_available(root.path())
            .await
            .is_ok()
    );
    // Play on the page being warmed: the launch's installation check runs before its
    // acquire and must not meet a lease of the warm-up.
    crate::ensure_installation_idle(root.path(), "620", &game).unwrap();
    // A launch cancelled beside a warm-up left nothing on the core.
    assert!(
        cleanup_proven(root.path()).await.unwrap(),
        "a warm-up read as a launch's lease"
    );
    // The host stops the warm-up at the first sign of a launch: the caller goes away, the
    // broker finishes the sign-in, and the launch gets that core.
    warm.abort();
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(
        logins(root.path()).await,
        1,
        "the warm-up's sign-in was wasted"
    );
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_warm_up_gives_way_to_quiescence_with_full_cleanup() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("slow-login"), "30").unwrap();
    let warm = tokio::spawn({
        let root = root.path().to_owned();
        async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    // The official client is about to start: the sign-in is cut after the short wait.
    assert!(quiescent(root.path()).await.unwrap());
    assert_eq!(
        warm_code(&warm.await.unwrap().unwrap_err()),
        "warmup_gave_way",
        "giving way is no failure of Steam support"
    );
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert!(!root.path().join("core-session-writers.json").exists());
    assert_eq!(status(root.path()).await.unwrap()["warming"], Value::Null);
    // The sign-in that was cut may not have worked: no other warm-up tries one.
    fs::remove_file(root.path().join("slow-login")).unwrap();
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    // It left no in-flight cooldown: the launch signs in itself, and warm-ups run again.
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    assert!(quiescent(root.path()).await.unwrap());
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    assert_eq!(logins(root.path()).await, 3);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_failed_warm_up_sign_in_costs_the_launch_nothing_and_stops_other_warm_ups() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("reject-login"), "signin_timeout").unwrap();
    assert_eq!(
        warm_code(
            &Runtime::warm(root.path(), "620", ACCOUNT, None)
                .await
                .unwrap_err()
        ),
        "signin_timeout"
    );
    fs::remove_file(root.path().join("reject-login")).unwrap();
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    assert_eq!(logins(root.path()).await, 1, "a second warm-up signed in");
    // No backoff from the warm-up: the launch waits out the short gap and signs in.
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_core_that_gets_no_connection_to_steam_is_replaced_once_and_counts_as_one_sign_in() {
    for warm in [false, true] {
        let (root, mut coordinator) = fixture().await;
        fs::write(root.path().join("no-connection"), "").unwrap();
        let before = crate::core_auth_budget::spare(root.path(), ACCOUNT);
        if warm {
            Runtime::warm(root.path(), "620", ACCOUNT, None)
                .await
                .unwrap();
        }
        let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
        // The second core is not asked to give up: it takes the time it needs.
        assert_eq!(logins(root.path()).await, 2, "warm={warm}");
        assert_eq!(
            crate::core_auth_budget::spare(root.path(), ACCOUNT),
            before - 1,
            "nothing of the first login reached Steam"
        );
        assert!(launch.stop().await);
        assert!(cleanup_proven(root.path()).await.unwrap());
        coordinator.shutdown().await;
    }
}
#[tokio::test]
async fn a_launch_does_not_wait_out_the_slow_sign_in_of_another_games_warm_up() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("slow-login"), "20").unwrap();
    let warm = tokio::spawn({
        let root = root.path().to_owned();
        async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
    });
    while logins(root.path()).await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fs::remove_file(root.path().join("slow-login")).unwrap();
    let pressed = Instant::now();
    let mut launch = Runtime::acquire(root.path(), "400", ACCOUNT).await.unwrap();
    assert!(
        pressed.elapsed() < Duration::from_secs(12),
        "{:?}",
        pressed.elapsed()
    );
    assert_eq!(
        warm_code(&warm.await.unwrap().unwrap_err()),
        "warmup_gave_way"
    );
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_launch_of_another_game_during_or_just_after_a_warm_up_signs_in_itself() {
    // An offline warm-up keeps no core, so the launch has to start its own right behind
    // the warm-up's sign-in, as the launch of a game with another protected view does.
    for during in [true, false] {
        let (root, mut coordinator) = fixture().await;
        fs::write(root.path().join("offline"), "").unwrap();
        fs::write(root.path().join("slow-login"), "0.8").unwrap();
        let warm = tokio::spawn({
            let root = root.path().to_owned();
            async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
        });
        if during {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(status(root.path()).await.unwrap()["warming"], true);
        } else {
            assert!(warmup_refused(&warm.await.unwrap().unwrap_err()));
        }
        let mut launch = Runtime::acquire(root.path(), "400", ACCOUNT)
            .await
            .unwrap_or_else(|error| panic!("during={during}: {error:#}"));
        assert_eq!(logins(root.path()).await, 2);
        assert!(launch.stop().await);
        coordinator.shutdown().await;
    }
}
#[tokio::test]
async fn a_launch_waiting_for_its_own_warm_up_is_told_the_stage_it_is_in() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("slow-login"), "1.5").unwrap();
    let warm = tokio::spawn({
        let root = root.path().to_owned();
        async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (read, mut write) = connect(root.path()).await.unwrap().into_split();
    let mut read = BufReader::new(read);
    let mut request = json!({"id":"1","operation":"acquire","payload":{"appId":"620","steamId":ACCOUNT,"progress":true}}).to_string();
    request.push('\n');
    write.write_all(request.as_bytes()).await.unwrap();
    let mut stages = Vec::new();
    let reply = loop {
        let value = lease_line(&mut read).await;
        if value.get("id").is_some() {
            break value;
        }
        if let Some(stage) = value["progress"]["stage"].as_str() {
            stages.push(stage.to_owned());
        }
    };
    assert_eq!(reply["ok"], true, "{reply}");
    // Once, not on every alive line: a second identical stage would read as a repeat.
    assert_eq!(stages, ["signing_in"]);
    assert_eq!(logins(root.path()).await, 1);
    warm.await.unwrap().unwrap();
    drop((read, write));
    coordinator.shutdown().await;
}
/// A starter with a step before its core start, as the baseline start of a protected
/// launch: the core start that follows makes the give-way check.
struct SteppedStarter(Arc<dyn Starter>, PathBuf);
impl Starter for SteppedStarter {
    fn start<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
    ) -> Starting<'a> {
        Box::pin(async move {
            let mut steps = fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(self.1.join("steps"))?;
            writeln!(steps, "step")?;
            tokio::time::sleep(Duration::from_millis(800)).await;
            self.0.start(app, account, target).await
        })
    }
}
async fn stepped_fixture() -> (tempfile::TempDir, SessionCoordinator) {
    let (root, mut plain) = fixture().await;
    plain.shutdown().await;
    let starter = SteppedStarter(existing_fixture_starter(root.path()), root.path().into());
    let coordinator = SessionCoordinator::start_with_idle(root.path(), Arc::new(starter), IDLE)
        .await
        .unwrap();
    (root, coordinator)
}
async fn steps(root: &Path) -> usize {
    fs::read_to_string(root.join("steps"))
        .unwrap_or_default()
        .lines()
        .count()
}
/// A warm-up whose caller leaves after 300 ms, as the store does at the host's stop.
async fn abandoned_warm_up(root: &Path, app: &'static str) {
    let warm = tokio::spawn({
        let root = root.to_owned();
        async move { Runtime::warm(&root, app, ACCOUNT, None).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    warm.abort();
    let _ = warm.await;
}
#[tokio::test]
async fn a_stopped_warm_up_starts_no_other_core_and_the_newest_game_warms_after_it() {
    let (root, mut coordinator) = stepped_fixture().await;
    // The host stops the warm-up (a game of another store starts, or a newer page was
    // opened): the step in flight ends and the core start after it never happens.
    abandoned_warm_up(root.path(), "620").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while status(root.path()).await.unwrap()["warming"] == true {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (steps(root.path()).await, logins(root.path()).await),
        (1, 0),
        "a stopped warm-up started a core"
    );
    // A newer page's warm-up waits for the step in flight instead of being refused.
    abandoned_warm_up(root.path(), "620").await;
    Runtime::warm(root.path(), "400", ACCOUNT, None)
        .await
        .unwrap();
    assert_eq!(
        (steps(root.path()).await, logins(root.path()).await),
        (3, 1),
        "the stopped warm-up signed in, or the newest game was not warmed"
    );
    assert_eq!(status(root.path()).await.unwrap()["warming"], Value::Null);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_stopped_warm_up_runs_on_when_its_own_game_is_wanted_again() {
    // Back to the page that was left: its warm-up was not lost.
    let (root, mut coordinator) = stepped_fixture().await;
    abandoned_warm_up(root.path(), "620").await;
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    assert_eq!(
        (steps(root.path()).await, logins(root.path()).await),
        (1, 1)
    );
    coordinator.shutdown().await;
    // Play on the page's game: the host stops the warm-up, the launch takes its core.
    for launch_first in [false, true] {
        let (root, mut coordinator) = stepped_fixture().await;
        let warm = tokio::spawn({
            let root = root.path().to_owned();
            async move { Runtime::warm(&root, "620", ACCOUNT, None).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let acquire = tokio::spawn({
            let root = root.path().to_owned();
            async move {
                if !launch_first {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Runtime::acquire(&root, "620", ACCOUNT).await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        warm.abort();
        let mut launch = acquire.await.unwrap().unwrap();
        assert_eq!(
            (steps(root.path()).await, logins(root.path()).await),
            (1, 1),
            "launch_first={launch_first}"
        );
        assert!(launch.stop().await);
        coordinator.shutdown().await;
    }
}
#[tokio::test]
async fn a_warm_up_that_waited_beside_a_launch_lets_the_launch_go_first() {
    let (root, mut coordinator) = stepped_fixture().await;
    let spawn_warm = |app: &'static str| {
        let root = root.path().to_owned();
        tokio::spawn(async move { Runtime::warm(&root, app, ACCOUNT, None).await })
    };
    let warm = spawn_warm("620");
    tokio::time::sleep(Duration::from_millis(200)).await;
    // A newer page's warm-up queues for the slot, then the first game is launched.
    let newer = spawn_warm("400");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(
        warmup_refused(&newer.await.unwrap().unwrap_err()),
        "a warm-up took the core ahead of a waiting launch"
    );
    warm.await.unwrap().unwrap();
    assert_eq!(
        (steps(root.path()).await, logins(root.path()).await),
        (1, 1)
    );
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn an_acquire_waits_out_a_slot_held_for_a_moment() {
    let (root, mut coordinator) = fixture().await;
    let mut first = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(first.stop().await);
    // The idle core's refresh now holds the slot for most of every second.
    fs::write(root.path().join("slow-status"), "1.2").unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT)
        .await
        .expect("the idle refresh refused a launch");
    fs::remove_file(root.path().join("slow-status")).unwrap();
    assert_eq!(logins(root.path()).await, 1);
    assert!(launch.stop().await);
    // Beside the official client the warm core is stopped, and a launch starts its own.
    fs::write(root.path().join("official-client"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    fs::remove_file(root.path().join("official-client")).unwrap();
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn an_acquire_outlasts_a_status_read_that_stops_a_stalled_core() {
    let (root, mut coordinator) = fixture().await;
    let mut first = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(first.stop().await);
    // The warm core stalls: a status read holds the slot for its 2 s limit and then for
    // the core's stop (3.3 s here), longer than any single wait of the read itself.
    fs::write(root.path().join("slow-stop"), "").unwrap();
    fs::write(root.path().join("slow-status"), "30").unwrap();
    let read = tokio::spawn({
        let root = root.path().to_owned();
        async move { status(&root).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    fs::remove_file(root.path().join("slow-status")).unwrap();
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT)
        .await
        .expect("a status read of a stalled warm core refused a launch");
    fs::remove_file(root.path().join("slow-stop")).unwrap();
    assert_eq!(logins(root.path()).await, 2, "the stalled core was kept");
    let _ = read.await;
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_launch_check_waits_out_the_stop_of_a_stalled_warm_core() {
    let (root, mut coordinator) = fixture().await;
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    // The warm core stalls. The check's own read meets it: 2 s for the answer, then the
    // core's stop (3.3 s here), and the broker reads as in use until that ends.
    fs::write(root.path().join("slow-stop"), "").unwrap();
    fs::write(root.path().join("slow-status"), "30").unwrap();
    let check = tokio::spawn({
        let root = root.path().to_owned();
        async move {
            let free = "127.0.0.1:0".parse().unwrap();
            crate::standalone::services_free_soon(&root, &root.join("steam.pid"), free).await
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    fs::remove_file(root.path().join("slow-status")).unwrap();
    assert!(
        check.await.unwrap().unwrap(),
        "the stop of a stalled warm core refused a launch"
    );
    fs::remove_file(root.path().join("slow-stop")).unwrap();
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2, "the stalled core was kept");
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_launch_that_meets_a_stalled_warm_core_starts_its_own() {
    let (root, mut coordinator) = fixture().await;
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    fs::write(root.path().join("slow-status"), "30").unwrap();
    let launch = tokio::spawn({
        let root = root.path().to_owned();
        async move { Runtime::acquire(&root, "620", ACCOUNT).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    fs::remove_file(root.path().join("slow-status")).unwrap();
    let mut launch = launch
        .await
        .unwrap()
        .expect("a stalled warm core failed the launch that reused it");
    assert_eq!(logins(root.path()).await, 2, "the stalled core was kept");
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_warm_up_starts_no_core_beside_an_install_job_that_took_the_game() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("job-starts"), "").unwrap();
    assert_eq!(
        warm_code(
            &Runtime::warm(root.path(), "620", ACCOUNT, None)
                .await
                .unwrap_err()
        ),
        "warmup_gave_way"
    );
    assert_eq!(
        logins(root.path()).await,
        0,
        "a core started beside the job"
    );
    assert!(!root.path().join("core-session-writers.json").exists());
    assert!(cleanup_proven(root.path()).await.unwrap());
    // Nothing failed: the next warm-up runs once the job is done.
    fs::remove_file(root.path().join("job-starts")).unwrap();
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    assert_eq!(logins(root.path()).await, 1);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn an_offline_warm_up_keeps_no_core_and_stops_other_warm_ups() {
    let (root, mut coordinator) = fixture().await;
    fs::write(root.path().join("offline"), "").unwrap();
    for _ in 0..2 {
        assert!(warmup_refused(
            &Runtime::warm(root.path(), "620", ACCOUNT, None)
                .await
                .unwrap_err()
        ));
    }
    assert_eq!(
        logins(root.path()).await,
        1,
        "an offline sign-in was repeated"
    );
    // No offline core is left for the launch to stop first.
    assert_ne!(status(root.path()).await.unwrap()["authenticated"], true);
    assert!(cleanup_proven(root.path()).await.unwrap());
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_warm_up_is_never_claimed_over_an_open_cleanup() {
    let (root, mut coordinator) = fixture().await;
    // Writers of an earlier core that never proved their exit.
    write_fence(root.path(), "620", &[]).unwrap();
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    assert_eq!(logins(root.path()).await, 0);
    assert!(!cleanup_proven(root.path()).await.unwrap());
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_warm_up_leaves_a_launch_its_sign_ins() {
    let (root, mut coordinator) = fixture().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let budget = root.path().join("core-auth-budget");
    fs::create_dir(&budget).unwrap();
    fs::set_permissions(&budget, fs::Permissions::from_mode(0o700)).unwrap();
    let row = budget.join(format!("{ACCOUNT}.json"));
    // Three sign-ins in the window leave three: fewer than a warm-up and a launch need.
    fs::write(&row, json!({"version":1,"generation":"","window_start":now,"attempts":3,"failures":0,"next_allowed":0,"rejected":false,"attempt_times":[now,now,now]}).to_string()).unwrap();
    fs::set_permissions(&row, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    assert_eq!(logins(root.path()).await, 0, "the warm-up signed in");
    // The launch itself still has its sign-in.
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_warm_up_asked_to_give_way_starts_no_other_core() {
    assert!(warmup_may_continue().is_ok(), "a launch is never asked");
    assert!(!in_warmup());
    GIVE_WAY
        .scope(None, async {
            assert!(warmup_may_continue().is_ok() && !in_warmup())
        })
        .await;
    let (ask, asked) = watch::channel(0);
    GIVE_WAY
        .scope(Some(asked), async {
            assert!(warmup_may_continue().is_ok() && in_warmup());
            ask_to_give_way(&ask, GIVE_WAY_AT_STEP);
            assert_eq!(
                warm_code(&warmup_may_continue().unwrap_err()),
                "warmup_gave_way"
            );
            // A weaker ask never lowers a stronger one.
            ask_to_give_way(&ask, GIVE_WAY_NOW);
            ask_to_give_way(&ask, GIVE_WAY_AT_STEP);
            assert_eq!(*ask.borrow(), GIVE_WAY_NOW);
        })
        .await;
}
/// A core kept warm stalls: a status read holds the slot for its 2 s limit and then for
/// the core's stop (3.3 s here). No warm-up claims the slot meanwhile.
async fn stalled_warm_core(root: &Path) -> tokio::task::JoinHandle<Result<Value>> {
    Runtime::warm(root, "620", ACCOUNT, None).await.unwrap();
    fs::write(root.join("slow-stop"), "").unwrap();
    fs::write(root.join("slow-status"), "30").unwrap();
    let read = tokio::spawn({
        let root = root.to_owned();
        async move { status(&root).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    read
}
#[tokio::test]
async fn quiescence_waits_out_the_stop_of_a_stalled_warm_core() {
    let (root, mut coordinator) = fixture().await;
    let read = stalled_warm_core(root.path()).await;
    assert!(
        quiescent(root.path()).await.unwrap(),
        "the stop of a stalled warm core refused Play through Steam"
    );
    let _ = read.await;
    assert!(cleanup_proven(root.path()).await.unwrap());
    assert_eq!(logins(root.path()).await, 1);
    coordinator.shutdown().await;
}
#[tokio::test]
async fn a_launch_that_ends_beside_the_stop_of_a_stalled_warm_core_is_released() {
    let (root, mut coordinator) = fixture().await;
    let read = stalled_warm_core(root.path()).await;
    // Once the stop has begun the broker reads as leased, though no launch holds it.
    tokio::time::timeout(Duration::from_secs(5), async {
        while cleanup_proven(root.path()).await.unwrap_or(true) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the stalled core was never stopped");
    assert!(
        cleanup_proven_soon(root.path()).await.unwrap(),
        "the stop of a stalled warm core kept a launch's admission"
    );
    let _ = read.await;
    coordinator.shutdown().await;
}
#[tokio::test]
async fn playing_elsewhere_seen_by_a_warm_core_ends_with_that_core() {
    let (root, mut coordinator) = fixture().await;
    Runtime::warm(root.path(), "620", ACCOUNT, None)
        .await
        .unwrap();
    // The account plays on another machine: the idle refresh sees it and stops the core.
    fs::write(root.path().join("elsewhere"), b"").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !status(root.path())
            .await
            .is_ok_and(|value| value["playing_elsewhere"] == true)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // It stops there. Nothing asks Steam again without a core, so the flag must not stay.
    fs::remove_file(root.path().join("elsewhere")).unwrap();
    tokio::time::sleep(ELSEWHERE_HOLD).await;
    let free = "127.0.0.1:0".parse().unwrap();
    assert!(
        crate::standalone::services_free_soon(root.path(), &root.path().join("steam.pid"), free)
            .await
            .unwrap(),
        "a stopped core's playing elsewhere still refuses launches"
    );
    // No warm-up signs in again beside a session one just met; the launch does.
    assert!(warmup_refused(
        &Runtime::warm(root.path(), "620", ACCOUNT, None)
            .await
            .unwrap_err()
    ));
    assert_eq!(logins(root.path()).await, 1, "a warm-up signed in again");
    let mut launch = Runtime::acquire(root.path(), "620", ACCOUNT).await.unwrap();
    assert_eq!(logins(root.path()).await, 2);
    assert!(launch.stop().await);
    coordinator.shutdown().await;
}

#[test]
fn readiness_creates_no_save_root_and_reports_the_baseline_pending() {
    let mut f = crate::core_reference::tests::Fixture::new();
    let prefix = f.proton();
    let save = prefix.join("drive_c/users/steamuser/AppData/Roaming/Cuphead");
    std::fs::remove_dir(&save).unwrap();
    assert!(baseline_missing_with(
        &f.source, &f.config, "620", ACCOUNT, &f.mapping
    ));
    assert!(!save.exists());
    plan_reference(&f.source, &f.config, "620", ACCOUNT, &f.mapping, true)
        .unwrap()
        .unwrap();
    assert!(save.is_dir());
}
