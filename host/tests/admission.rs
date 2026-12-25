use mygs_host::admission::{
    Admission, AdmissionCode, AdmissionConfig, InProcessRuntimeOwner, LocalOwner, REAP_INTERVAL,
    spawn_reaper,
};
use mygs_host::feature::TrustedClient;
use mygs_host::launch_resolver::{
    RuntimeRequest, SessionRuntimeOwner, host_steam_marker, process_start as owner_start,
};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    os::{fd::AsRawFd, unix::fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const REMOTE: &str = "11111111-2222-4333-8444-555555555555";
const PHONE: &str = "44444444-5555-4666-8777-888888888888";
const LOCAL: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const GAME: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SESSION: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const TOKEN: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const OTHER: &str = "3333333333333333333333333333333333333333333333333333333333333333";

struct Fixture {
    _dir: tempfile::TempDir,
    xdg: PathBuf,
    game_dir: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let xdg = dir.path().join("run");
        let game_dir = dir.path().join("game");
        std::fs::DirBuilder::new().mode(0o700).create(&xdg).unwrap();
        std::fs::create_dir(&game_dir).unwrap();
        Self {
            _dir: dir,
            xdg,
            game_dir,
        }
    }
    fn config(&self) -> AdmissionConfig {
        let mut config = AdmissionConfig::new(&self.xdg);
        // Never depend on processes running on the test machine.
        config.legacy_process_prefix = "mygs-no-such-proc".into();
        config.local_owner = Some(LocalOwner {
            id: LOCAL.into(),
            pid: std::process::id(),
        });
        config
    }
    fn admission(&self) -> Admission {
        Admission::new(self.config()).unwrap()
    }
    fn request(&self, state: &str) -> RuntimeRequest {
        request_for(&self.game_dir, std::process::id(), state)
    }
    fn acquired_reservation(&self, client: &str) -> (Admission, RuntimeRequest, File) {
        let mut admission = self.admission();
        let mut request = self.request("starting");
        request.client_id = client.into();
        admission.handle(&request, Some(&self.game_dir)).unwrap();
        request.state = "claim".into();
        admission.handle(&request, None).unwrap();
        let guard = hold(&admission.lifetime_lock());
        request.state = "acquired".into();
        admission.handle(&request, None).unwrap();
        (admission, request, guard)
    }
}
fn request_for(game_dir: &Path, pid: u32, state: &str) -> RuntimeRequest {
    RuntimeRequest {
        session_id: SESSION.into(),
        game: GAME.into(),
        client_id: REMOTE.into(),
        runtime_directory: game_dir.into(),
        state: state.into(),
        owner_pid: pid,
        owner_start: owner_start(pid).unwrap(),
        reservation_token: TOKEN.into(),
        end: None,
        end_message: None,
        takeover: false,
    }
}

fn hold(path: &Path) -> File {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    file
}
fn free(path: &Path) -> bool {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap();
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}
const SETTLE: Duration = Duration::from_secs(1);
/// A sibling test's fork can hold a dup of a descriptor until its exec, so a
/// lock is never asserted free right after its holder is dropped: wait for it.
fn wait_free(path: &Path) {
    let deadline = Instant::now() + SETTLE;
    while !free(path) {
        assert!(
            Instant::now() < deadline,
            "{} never became free",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// Same window for `reap`, which probes the lifetime lock.
fn wait_reaped(admission: &mut Admission) {
    let deadline = Instant::now() + SETTLE;
    while !admission.reap() {
        assert!(Instant::now() < deadline, "reservation never reaped");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn write_marker(admission: &Admission, guard_pid: u32, guard_start: &str) -> PathBuf {
    let marker = host_steam_marker(&admission.lifetime_lock());
    let record = format!(
        r#"{{"version":1,"attempt":"{SESSION}","guard_pid":{guard_pid},"guard_start":"{guard_start}","verified_empty":false}}"#
    );
    std::fs::write(&marker, record).unwrap();
    marker
}

type Step = (
    &'static str,
    fn(&mut RuntimeRequest),
    Result<&'static str, AdmissionCode>,
);
fn same(_: &mut RuntimeRequest) {}
fn local(r: &mut RuntimeRequest) {
    r.client_id = LOCAL.into();
}
fn other_session(r: &mut RuntimeRequest) {
    r.session_id = OTHER.into();
    r.reservation_token = OTHER.into();
}
fn other_token(r: &mut RuntimeRequest) {
    r.reservation_token = OTHER.into();
}
fn other_runtime(r: &mut RuntimeRequest) {
    r.runtime_directory = "/nonexistent-other".into();
}
fn wrong_birth(r: &mut RuntimeRequest) {
    r.owner_start = "1".into();
}
fn bad_state(r: &mut RuntimeRequest) {
    r.state = "running".into();
}
fn bad_session(r: &mut RuntimeRequest) {
    r.session_id = "short".into();
}
fn bad_client(r: &mut RuntimeRequest) {
    r.client_id = "not-a-uuid".into();
}
fn relative_runtime(r: &mut RuntimeRequest) {
    r.runtime_directory = "game".into();
}
fn trailing_slash(r: &mut RuntimeRequest) {
    r.runtime_directory.push("");
}
fn local_wrong_pid(r: &mut RuntimeRequest) {
    r.client_id = LOCAL.into();
    r.owner_pid = 1;
    r.owner_start = owner_start(1).unwrap();
}

#[test]
fn transitions_table() {
    use AdmissionCode::*;
    let cases: &[(&str, &[Step])] = &[
        (
            "remote happy path",
            &[
                ("starting", same, Ok("")),
                ("ready", same, Ok("false")),
                ("claim", same, Ok("lock")),
                ("ready", same, Ok("false")),
                ("acquired", same, Ok("")),
                ("ready", same, Ok("true")),
                ("closed", same, Ok("")),
            ],
        ),
        (
            "local happy path",
            &[
                ("starting", local, Ok("")),
                ("claim", local, Ok("lock")),
                ("acquired", local, Ok("")),
                ("spawned", local, Ok("")),
                ("ready", local, Ok("true")),
                ("closed", local, Ok("")),
            ],
        ),
        (
            "spawned is local only",
            &[
                ("starting", same, Ok("")),
                ("claim", same, Ok("lock")),
                ("acquired", same, Ok("")),
                ("spawned", same, Err(InvalidRuntimeTransition)),
            ],
        ),
        (
            "claim only once",
            &[
                ("starting", same, Ok("")),
                ("claim", same, Ok("lock")),
                ("claim", same, Err(InvalidRuntimeTransition)),
            ],
        ),
        (
            "acquired needs claim",
            &[
                ("starting", same, Ok("")),
                ("acquired", same, Err(InvalidRuntimeTransition)),
            ],
        ),
        (
            "spawned needs acquired",
            &[
                ("starting", local, Ok("")),
                ("claim", local, Ok("lock")),
                ("spawned", local, Err(InvalidRuntimeTransition)),
            ],
        ),
        (
            "starting twice",
            &[
                ("starting", same, Ok("")),
                ("starting", same, Err(HostBusy)),
            ],
        ),
        (
            "second runtime is busy",
            &[
                ("starting", same, Ok("")),
                ("starting", other_session, Err(HostBusy)),
                ("claim", other_session, Err(RuntimeMismatch)),
                ("closed", other_session, Err(RuntimeMismatch)),
                ("claim", same, Ok("lock")),
            ],
        ),
        (
            "token mismatch",
            &[
                ("starting", same, Ok("")),
                ("claim", other_token, Err(RuntimeMismatch)),
            ],
        ),
        (
            "birth-time mismatch",
            &[
                ("starting", wrong_birth, Err(InvalidRuntime)),
                ("starting", same, Ok("")),
                ("claim", wrong_birth, Err(RuntimeMismatch)),
            ],
        ),
        (
            "runtime must be the resolved cwd",
            &[
                ("starting", other_runtime, Err(InvalidRuntime)),
                ("starting", trailing_slash, Err(InvalidRuntime)),
            ],
        ),
        (
            "no reservation",
            &[
                ("claim", same, Err(RuntimeMismatch)),
                ("ready", same, Err(RuntimeMismatch)),
                ("closed", same, Ok("")),
            ],
        ),
        (
            "closed releases",
            &[
                ("starting", same, Ok("")),
                ("closed", same, Ok("")),
                ("claim", same, Err(RuntimeMismatch)),
                ("starting", other_session, Ok("")),
            ],
        ),
        (
            "malformed",
            &[
                ("starting", bad_state, Err(InvalidRuntime)),
                ("starting", bad_session, Err(InvalidRuntime)),
                ("starting", bad_client, Err(InvalidRuntime)),
                ("starting", relative_runtime, Err(InvalidRuntime)),
            ],
        ),
        (
            "local must come from the local owner",
            &[("starting", local_wrong_pid, Err(InvalidLocalOwner))],
        ),
    ];
    for (name, steps) in cases {
        let fixture = Fixture::new();
        let mut admission = fixture.admission();
        let mut guard_lock = None;
        for (index, (state, mutate, expected)) in steps.iter().enumerate() {
            let mut request = fixture.request(state);
            mutate(&mut request);
            if *state == "acquired" && expected.is_ok() {
                guard_lock = Some(hold(&admission.lifetime_lock()));
            }
            if *state == "closed" && expected.is_ok() && guard_lock.take().is_some() {
                wait_free(&admission.lifetime_lock());
            }
            // The owner resolved the game to the fixture game dir.
            let result = admission.handle(&request, Some(&fixture.game_dir));
            match (expected, result) {
                (Ok(kind), Ok(value)) => {
                    assert_eq!(value["ok"], true, "{name} step {index}");
                    match *kind {
                        "lock" => assert_eq!(
                            value["local_game_lock"],
                            admission.lifetime_lock().to_str().unwrap(),
                            "{name} step {index}"
                        ),
                        "true" | "false" => {
                            assert_eq!(value["acquired"], *kind == "true", "{name} step {index}")
                        }
                        _ => {}
                    }
                }
                (Err(code), Err(error)) => {
                    assert_eq!(error.code, *code, "{name} step {index}: {}", error.reason)
                }
                (expected, got) => {
                    panic!("{name} step {index} {state}: expected {expected:?}, got {got:?}")
                }
            }
        }
        drop(guard_lock);
    }
}

#[test]
fn hand_over_moves_the_reservation_to_the_new_client() {
    let fixture = Fixture::new();
    let (mut admission, mut request, guard) = fixture.acquired_reservation(REMOTE);
    admission.hand_over(&request, PHONE).unwrap();
    assert_eq!(admission.active_client(), Some(PHONE));

    request.state = "closed".into();
    assert_eq!(
        admission.handle(&request, None).unwrap_err().code,
        AdmissionCode::RuntimeMismatch
    );
    request.client_id = PHONE.into();
    drop(guard);
    wait_free(&admission.lifetime_lock());
    assert_eq!(admission.handle(&request, None).unwrap()["ok"], true);
    assert_eq!(admission.active_client(), None);
}

#[test]
fn closing_marks_the_reservation_until_the_close_fails_or_ends() {
    let fixture = Fixture::new();
    let (mut admission, mut request, guard) = fixture.acquired_reservation(REMOTE);
    assert!(!admission.closing());
    request.state = "closing".into();
    admission.handle(&request, None).unwrap();
    // Shown as closed, still holding the host.
    assert!(admission.closing());
    assert_eq!(admission.active_game(), Some((GAME, false)));
    request.state = "close-failed".into();
    admission.handle(&request, None).unwrap();
    assert!(!admission.closing());
    // Another runtime cannot mark this game as closing.
    let mut other = request.clone();
    other.state = "closing".into();
    other.reservation_token = OTHER.into();
    assert_eq!(
        admission.handle(&other, None).unwrap_err().code,
        AdmissionCode::RuntimeMismatch
    );
    assert!(!admission.closing());
    request.state = "closing".into();
    admission.handle(&request, None).unwrap();
    drop(guard);
    wait_free(&admission.lifetime_lock());
    request.state = "closed".into();
    admission.handle(&request, None).unwrap();
    assert!(!admission.closing() && admission.active_game().is_none());
}

#[test]
fn hand_over_stores_the_exact_client_id() {
    let fixture = Fixture::new();
    let (mut admission, request, _guard) = fixture.acquired_reservation(REMOTE);
    admission.hand_over(&request, "phone").unwrap();
    assert_eq!(admission.active_client(), Some("phone"));
}

#[test]
fn hand_over_refuses_a_mismatched_token() {
    let fixture = Fixture::new();
    let (mut admission, mut request, _guard) = fixture.acquired_reservation(REMOTE);
    request.reservation_token = OTHER.into();
    assert_eq!(
        admission.hand_over(&request, "phone").unwrap_err().code,
        AdmissionCode::RuntimeMismatch
    );
    assert_eq!(admission.active_client(), Some(REMOTE));
}

#[test]
fn hand_over_refuses_before_acquired() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let mut request = fixture.request("starting");
    admission.handle(&request, Some(&fixture.game_dir)).unwrap();
    request.state = "claim".into();
    admission.handle(&request, None).unwrap();
    assert_eq!(
        admission.hand_over(&request, "phone").unwrap_err().code,
        AdmissionCode::InvalidRuntimeTransition
    );
    assert_eq!(admission.active_client(), Some(REMOTE));
}

#[test]
fn hand_over_refuses_a_local_reservation() {
    let fixture = Fixture::new();
    let (mut admission, request, _guard) = fixture.acquired_reservation(LOCAL);
    assert_eq!(
        admission.hand_over(&request, "phone").unwrap_err().code,
        AdmissionCode::InvalidRuntimeTransition
    );
    assert_eq!(admission.active_client(), Some(LOCAL));
}

#[test]
fn error_codes_keep_daemon_strings_and_statuses() {
    use AdmissionCode::*;
    let table = [
        (HostBusy, "host-busy", 409),
        (RuntimeMismatch, "runtime-mismatch", 409),
        (InvalidRuntimeTransition, "invalid-runtime-transition", 409),
        (HostOwnershipBlocked, "host-ownership-blocked", 409),
        (InvalidRuntime, "invalid-runtime", 400),
        (InvalidLocalOwner, "invalid-local-owner", 403),
    ];
    for (code, text, status) in table {
        assert_eq!((code.as_str(), code.status()), (text, status));
    }
}

#[test]
fn acquired_requires_the_lifetime_lock_and_release_reaps() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    admission.handle(&fixture.request("claim"), None).unwrap();
    assert_eq!(
        admission
            .handle(&fixture.request("acquired"), None)
            .unwrap_err()
            .code,
        AdmissionCode::InvalidRuntimeTransition
    );
    let guard = hold(&admission.lifetime_lock());
    admission
        .handle(&fixture.request("acquired"), None)
        .unwrap();
    assert!(!admission.reap() && admission.busy());
    wait_free(&admission.admission_lock()); // released at `acquired`
    drop(guard);
    wait_reaped(&mut admission);
    assert!(!admission.busy());
}

#[test]
fn running_reports_a_session_only_once_acquired() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    assert_eq!(admission.running(), None, "reserved is not running");
    admission.handle(&fixture.request("claim"), None).unwrap();
    assert_eq!(admission.running(), None);
    let guard = hold(&admission.lifetime_lock());
    admission
        .handle(&fixture.request("acquired"), None)
        .unwrap();
    assert_eq!(admission.running(), Some((SESSION, GAME)));
    drop(guard);
    wait_reaped(&mut admission);
    assert_eq!(admission.running(), None);
}

/// Local takeover is recorded at `acquired`, and only for a game on this host's screen.
#[test]
fn takeover_is_kept_only_for_a_local_acquired_game() {
    for (is_local, kept) in [(true, true), (false, false)] {
        let fixture = Fixture::new();
        let mut admission = fixture.admission();
        let request = |state: &str| {
            let mut request = fixture.request(state);
            if is_local {
                local(&mut request);
            }
            request
        };
        admission
            .handle(&request("starting"), Some(&fixture.game_dir))
            .unwrap();
        admission.handle(&request("claim"), None).unwrap();
        let _guard = hold(&admission.lifetime_lock());
        assert!(!admission.takeover(), "not before acquired");
        let mut acquired = request("acquired");
        acquired.takeover = true;
        admission.handle(&acquired, None).unwrap();
        assert_eq!(admission.takeover(), kept, "local: {is_local}");
    }
}

#[test]
fn starting_refused_while_lifetime_lock_is_held() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let _game = hold(&admission.lifetime_lock());
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostBusy
    );
    wait_free(&admission.admission_lock()); // a refused start must not keep the admission lock
    drop(_game);
    wait_free(&admission.lifetime_lock());
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
}

#[test]
fn unsafe_lifetime_lock_fails_closed() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    std::fs::write(admission.lifetime_lock(), b"").unwrap();
    std::fs::set_permissions(
        admission.lifetime_lock(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostBusy
    );
}

#[test]
fn reservation_deadline_expires_before_acquired() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.reservation_deadline = Duration::from_millis(100);
    let mut admission = Admission::new(config).unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    admission.handle(&fixture.request("claim"), None).unwrap();
    assert!(!admission.reap());
    std::thread::sleep(Duration::from_millis(150));
    assert!(admission.reap());
    assert_eq!(
        admission
            .handle(&fixture.request("acquired"), None)
            .unwrap_err()
            .code,
        AdmissionCode::RuntimeMismatch
    );
    wait_free(&admission.admission_lock());
}

#[test]
fn deadline_does_not_apply_once_acquired() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.reservation_deadline = Duration::from_millis(50);
    let mut admission = Admission::new(config).unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    admission.handle(&fixture.request("claim"), None).unwrap();
    let _guard = hold(&admission.lifetime_lock());
    admission
        .handle(&fixture.request("acquired"), None)
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(!admission.reap() && admission.busy());
}

#[test]
fn host_steam_marker_blocks_until_cleared() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let marker = host_steam_marker(&admission.lifetime_lock());
    std::fs::write(&marker, b"{}").unwrap();
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostOwnershipBlocked
    );
    std::fs::remove_file(&marker).unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
}

fn sleeper(executable: &Path) -> Child {
    Command::new(executable)
        .arg("30")
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn legacy_emulator_process_blocks_admission() {
    let fixture = Fixture::new();
    let probe = fixture.xdg.parent().unwrap().join("mygslegacyprobe");
    std::fs::copy("/bin/sleep", &probe).unwrap();
    let mut config = fixture.config();
    config.legacy_process_prefix = "mygslegacyprobe".into();
    let mut admission = Admission::new(config).unwrap();
    let Ok(mut child) = Command::new(&probe).arg("30").stdin(Stdio::null()).spawn() else {
        eprintln!("skipped: cannot exec from the temp dir (noexec mount?)");
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    // Wait until the exec'd image names the process.
    while std::fs::read_to_string(format!("/proc/{}/comm", child.id()))
        .unwrap_or_default()
        .trim()
        != "mygslegacyprobe"
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostBusy
    );
    child.kill().unwrap();
    child.wait().unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
}

#[tokio::test]
async fn crashed_owner_is_reaped_within_one_interval() {
    let fixture = Fixture::new();
    let mut owner = sleeper(Path::new("/bin/sleep"));
    let admission = Arc::new(Mutex::new(fixture.admission()));
    let request = request_for(&fixture.game_dir, owner.id(), "starting");
    admission
        .lock()
        .unwrap()
        .handle(&request, Some(&fixture.game_dir))
        .unwrap();
    let admission_lock = admission.lock().unwrap().admission_lock();
    assert!(!free(&admission_lock));
    let reaper = spawn_reaper(&admission);
    owner.kill().unwrap();
    owner.wait().unwrap();
    let died = Instant::now();
    while admission.lock().unwrap().busy() {
        assert!(
            died.elapsed() < REAP_INTERVAL + SETTLE,
            "not reaped within one interval"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    wait_free(&admission_lock);
    drop(admission);
    tokio::time::timeout(Duration::from_secs(1), reaper)
        .await
        .unwrap()
        .unwrap();
}

const HELPER_ENV: &str = "MYGS_ADMISSION_HELPER_ROOT";

/// Runs only when re-executed by `two_processes_contend_for_the_admission_lock`:
/// holds a reservation in its own process until stdin closes.
#[test]
fn admission_helper() {
    let Some(root) = std::env::var_os(HELPER_ENV) else {
        return;
    };
    let root = PathBuf::from(root);
    let mut config = AdmissionConfig::new(&root.join("run"));
    config.legacy_process_prefix = "mygs-no-such-proc".into();
    let mut admission = Admission::new(config).unwrap();
    let game_dir = root.join("game");
    let mut request = request_for(&game_dir, std::process::id(), "starting");
    request.session_id = OTHER.into();
    request.reservation_token = OTHER.into();
    admission.handle(&request, Some(&game_dir)).unwrap();
    println!("HELD");
    let _ = std::io::stdin().lines().count();
}

#[test]
fn two_processes_contend_for_the_admission_lock() {
    let fixture = Fixture::new();
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "admission_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, fixture.xdg.parent().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
    assert!(
        lines.any(|line| line.unwrap().contains("HELD")),
        "helper never reserved"
    );
    let mut admission = fixture.admission();
    let refused = admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap_err();
    assert_eq!(
        (refused.code, refused.reason),
        (AdmissionCode::HostBusy, "admission lock held")
    );
    drop(helper.stdin.take());
    assert!(helper.wait().unwrap().success());
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
}

#[tokio::test]
async fn in_process_owner_matches_the_daemon_error_surface() {
    let fixture = Fixture::new();
    let game_dir = fixture.game_dir.clone();
    let owner = InProcessRuntimeOwner {
        admission: Arc::new(Mutex::new(fixture.admission())),
        resolve: Box::new(move |_, game| (game == GAME).then(|| game_dir.clone())),
    };
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: REMOTE.into(),
        name: "Phone".into(),
    };
    let owner: &dyn SessionRuntimeOwner = &owner;
    assert_eq!(
        owner
            .session_runtime(&client, &fixture.request("starting"))
            .await
            .unwrap()["ok"],
        true
    );
    let mut second = fixture.request("starting");
    other_session(&mut second);
    assert_eq!(
        owner
            .session_runtime(&client, &second)
            .await
            .unwrap_err()
            .to_string(),
        "host-busy"
    );
    let claim = owner
        .session_runtime(&client, &fixture.request("claim"))
        .await
        .unwrap();
    assert!(
        claim["local_game_lock"]
            .as_str()
            .unwrap()
            .ends_with("kytyps5/emulator.lock")
    );
    let error = owner
        .session_runtime(&client, &fixture.request("acquired"))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "owner launch operation rejected (409)");
    assert_eq!(
        error
            .downcast_ref::<mygs_host::admission::AdmissionError>()
            .unwrap()
            .code,
        AdmissionCode::InvalidRuntimeTransition
    );
    let stranger = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: LOCAL.into(),
        name: "This PC".into(),
    };
    let error = owner
        .session_runtime(&stranger, &fixture.request("ready"))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "owner launch operation rejected (400)");
}

#[test]
fn lock_directory_is_revalidated_on_every_open() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let dir = admission.lifetime_lock().parent().unwrap().to_owned();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostBusy
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    admission.handle(&fixture.request("closed"), None).unwrap();
    // A symlink swapped in for the directory is refused too.
    let moved = dir.with_file_name("moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    assert_eq!(
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap_err()
            .code,
        AdmissionCode::HostBusy
    );
}

#[test]
fn marker_keeps_the_reservation_against_the_reaper() {
    let fixture = Fixture::new();
    let mut owner = sleeper(Path::new("/bin/sleep"));
    let mut admission = fixture.admission();
    let request = request_for(&fixture.game_dir, owner.id(), "starting");
    admission.handle(&request, Some(&fixture.game_dir)).unwrap();
    let marker = write_marker(
        &admission,
        std::process::id(),
        &owner_start(std::process::id()).unwrap(),
    );
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(!admission.reap() && admission.busy());
    assert_eq!(admission.active(), Some((SESSION, false)));
    std::fs::remove_file(marker).unwrap();
    assert!(admission.reap() && !admission.busy());
}

#[test]
fn marker_refuses_closed_until_cleared() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    let marker = write_marker(
        &admission,
        std::process::id(),
        &owner_start(std::process::id()).unwrap(),
    );
    assert_eq!(
        admission
            .handle(&fixture.request("closed"), None)
            .unwrap_err()
            .code,
        AdmissionCode::HostOwnershipBlocked
    );
    assert!(admission.busy());
    std::fs::remove_file(marker).unwrap();
    admission.handle(&fixture.request("closed"), None).unwrap();
    assert!(!admission.busy());
}

#[test]
fn ready_is_blocked_when_the_marker_guard_is_dead() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    write_marker(
        &admission,
        std::process::id(),
        &owner_start(std::process::id()).unwrap(),
    );
    assert_eq!(
        admission.handle(&fixture.request("ready"), None).unwrap()["acquired"],
        false
    );
    write_marker(&admission, std::process::id(), "1");
    assert_eq!(
        admission
            .handle(&fixture.request("ready"), None)
            .unwrap_err()
            .code,
        AdmissionCode::HostOwnershipBlocked
    );
}

#[test]
fn preparing_owns_host_with_heartbeats_then_starts_a_fresh_guard_deadline() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    // Preparing outlives the reservation deadline; the heartbeat and total budget never expire here.
    config.reservation_deadline = Duration::from_millis(300);
    config.preparation_deadline = Duration::from_secs(30);
    config.preparation_heartbeat = Duration::from_secs(10);
    let mut admission = Admission::new(config).unwrap();
    admission
        .handle(&fixture.request("starting"), Some(&fixture.game_dir))
        .unwrap();
    admission
        .handle(&fixture.request("preparing"), None)
        .unwrap();
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(100));
        admission
            .handle(&fixture.request("preparing"), None)
            .unwrap();
        assert!(!admission.reap());
    }
    assert!(admission.preparing());
    assert_eq!(
        admission
            .handle(&fixture.request("claim"), None)
            .unwrap_err()
            .code,
        AdmissionCode::InvalidRuntimeTransition
    );
    admission
        .handle(&fixture.request("prepared"), None)
        .unwrap();
    assert!(!admission.preparing());
    assert!(!admission.reap());
    assert!(
        admission
            .handle(&fixture.request("preparing"), None)
            .is_err(),
        "the total preparation budget cannot be restarted"
    );
    admission.handle(&fixture.request("claim"), None).unwrap();
    admission.handle(&fixture.request("closed"), None).unwrap();
    assert!(!admission.busy());
}

#[test]
fn preparing_requires_live_heartbeats_and_cannot_renew_its_total_budget() {
    for total_expired in [false, true] {
        let fixture = Fixture::new();
        let mut config = fixture.config();
        config.preparation_deadline = if total_expired {
            Duration::from_millis(15)
        } else {
            Duration::from_secs(1)
        };
        config.preparation_heartbeat = if total_expired {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(15)
        };
        let mut admission = Admission::new(config).unwrap();
        admission
            .handle(&fixture.request("starting"), Some(&fixture.game_dir))
            .unwrap();
        admission
            .handle(&fixture.request("preparing"), None)
            .unwrap();
        std::thread::sleep(Duration::from_millis(25));
        assert!(
            admission
                .handle(&fixture.request("preparing"), None)
                .is_err()
        );
        assert!(
            admission.busy(),
            "expired native preparation stays quarantined until owned cleanup"
        );
        admission.handle(&fixture.request("closed"), None).unwrap();
        assert!(!admission.busy());
        wait_free(&admission.admission_lock());
    }
}

#[test]
fn dead_preparer_remains_quarantined_until_owned_core_cleanup_is_confirmed() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let mut owner = Command::new("/bin/sleep").arg("10").spawn().unwrap();
    let mut request = request_for(&fixture.game_dir, owner.id(), "starting");
    admission.handle(&request, Some(&fixture.game_dir)).unwrap();
    request.state = "preparing".into();
    admission.handle(&request, None).unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(!admission.reap());
    assert!(admission.busy());
    assert!(admission.preparation_blocked());
    request.state = "closed".into();
    admission.handle(&request, None).unwrap();
    assert!(!admission.busy());
}

#[test]
fn explicit_dead_preparation_recovery_requires_source_drain_and_inherited_barrier_release() {
    use std::os::unix::process::CommandExt;
    struct Owned(Child);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    let mut owner = Owned(Command::new("/bin/sleep").arg("10").spawn().unwrap());
    let mut request = request_for(&fixture.game_dir, owner.0.id(), "starting");
    admission.handle(&request, Some(&fixture.game_dir)).unwrap();
    request.state = "preparing".into();
    admission.handle(&request, None).unwrap();
    assert!(
        admission.recover_dead_preparation(true, false).is_err(),
        "A live owner cannot be recovered"
    );
    let held = hold(&admission.lifetime_lock());
    let fd = held.as_raw_fd();
    let mut command = Command::new("/bin/sleep");
    command.arg("10");
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut descendant = Owned(command.spawn().unwrap());
    drop(held);
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    assert!(!admission.reap());
    assert!(
        admission.recover_dead_preparation(false, false).is_err(),
        "Missing core acknowledgement never proves safe cleanup"
    );
    assert!(
        admission.recover_dead_preparation(true, false).is_err(),
        "A descendant still owns the lifetime barrier"
    );
    descendant.0.kill().unwrap();
    descendant.0.wait().unwrap();
    wait_free(&admission.lifetime_lock());
    assert!(
        admission.recover_dead_preparation(false, false).is_err(),
        "Source acknowledgement remains required after descendants stop"
    );
    assert!(admission.recover_dead_preparation(true, false).unwrap());
    assert!(!admission.busy());
    wait_free(&admission.admission_lock());
}

#[test]
fn local_preparation_recovers_once_its_launcher_exited_although_the_daemon_owns_it() {
    let fixture = Fixture::new();
    let mut admission = fixture.admission();
    // A local reservation's owner is the daemon itself (here: this test process).
    let mut request = fixture.request("starting");
    local(&mut request);
    admission.handle(&request, Some(&fixture.game_dir)).unwrap();
    request.state = "preparing".into();
    admission.handle(&request, None).unwrap();
    assert!(
        admission.recover_dead_preparation(true, true).is_err(),
        "A running local launcher still owns its preparation"
    );
    assert!(admission.recover_dead_preparation(true, false).unwrap());
    assert!(!admission.busy());
    wait_free(&admission.admission_lock());
}
