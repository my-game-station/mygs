//! Fake children: small `sh` scripts stand in for `myclient controllers`.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const JOINED: &str = r#"{"mygs_controllers":1,"state":"joined"}"#;

struct Fixture {
    dir: tempfile::TempDir,
    spawns: Arc<AtomicUsize>,
    join: Arc<ControllerJoin>,
}
/// `script` runs as `sh -c script <bootstrap copy>`; it gets the bootstrap on stdin.
fn fixture(script: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let spawns = Arc::new(AtomicUsize::new(0));
    let (count, script, copy) = (
        spawns.clone(),
        script.to_owned(),
        dir.path().join("bootstrap"),
    );
    let join = ControllerJoin::new(
        Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(&script)
                .arg(&copy)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
        }),
        Timing {
            startup: Duration::from_millis(400),
            leave_grace: Duration::from_millis(300),
            poll: Duration::from_millis(10),
        },
    );
    Fixture { dir, spawns, join }
}
impl Fixture {
    fn request(&self, session: &str) -> JoinRequest {
        JoinRequest {
            host: "linux-0123456789abcdef".into(),
            session_id: session.into(),
            endpoint: "192.0.2.7:47998".into(),
        }
    }
    fn bootstrap(&self, session: &str) -> Option<Bootstrap> {
        Some(Bootstrap {
            endpoint: "192.0.2.7:47998".into(),
            certificate: "30820102".into(),
            identity: DeviceKey {
                certificate: "3082".into(),
                key: "5ec2e7".into(),
            },
            session_id: session.into(),
        })
    }
    async fn reaches(&self, phase: Phase) -> Status {
        for _ in 0..300 {
            let status = self.join.status();
            if status.state == phase {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never reached {phase:?}: {:?}", self.join.status());
    }
}

#[tokio::test]
async fn join_passes_the_keys_on_stdin_and_reports_joined() {
    let f = fixture(&format!("cat > \"$0\"; echo '{JOINED}'; exec sleep 30"));
    let reply = f.join.join(f.request("s1"), f.bootstrap("s1"));
    assert_eq!(reply["state"], "joining");
    let status = f.reaches(Phase::Joined).await;
    assert_eq!(status.session_id.as_deref(), Some("s1"));
    let copy = std::fs::read(f.dir.path().join("bootstrap")).unwrap();
    let bootstrap = Bootstrap::read(&copy[..]).unwrap();
    assert_eq!(bootstrap.identity.key, "5ec2e7");
    assert_eq!(bootstrap.certificate, "30820102");
    assert_eq!(
        (bootstrap.endpoint.as_str(), bootstrap.session_id.as_str()),
        ("192.0.2.7:47998", "s1")
    );
    // Status never carries the key.
    assert!(!status.json().to_string().contains("5ec2e7"));
    // The same join again is idempotent; another game is refused while one is held.
    assert_eq!(
        f.join.join(f.request("s1"), f.bootstrap("s1"))["state"],
        "joined"
    );
    assert_eq!(
        f.join.join(f.request("s2"), f.bootstrap("s2"))["error"],
        "busy"
    );
    assert_eq!(f.spawns.load(Ordering::SeqCst), 1);
    let left = f.join.leave().await;
    assert_eq!(left["state"], "idle");
    assert!(left.get("failure").is_none(), "{left}");
    assert_eq!(f.join.leave().await["state"], "idle", "leave is idempotent");
}

#[tokio::test]
async fn a_refusal_returns_to_idle_with_its_reason() {
    let f = fixture(
        r#"cat > /dev/null; echo '{"mygs_controllers":1,"state":"failed","reason":"busy"}'; exit 1"#,
    );
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    let status = f.reaches(Phase::Idle).await;
    assert_eq!(status.failure.as_deref(), Some("busy"));
    // A later join starts a fresh child.
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    f.reaches(Phase::Idle).await;
    assert_eq!(f.spawns.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_left_line_read_after_the_exit_is_still_a_clean_leave() {
    // The child exits first; its `left` line reaches the reader only afterwards.
    let f = fixture(&format!(
        r#"cat > /dev/null; echo '{JOINED}'; (sleep 0.1; echo '{{"mygs_controllers":1,"state":"left"}}') & exit 0"#
    ));
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    assert_eq!(f.reaches(Phase::Idle).await.failure, None);
}

#[tokio::test]
async fn exits_without_a_reason_are_typed() {
    let f = fixture(&format!("cat > /dev/null; echo '{JOINED}'; exit 3"));
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    assert_eq!(
        f.reaches(Phase::Idle).await.failure.as_deref(),
        Some("exited")
    );
    let revoked = fixture(&format!(
        "cat > /dev/null; exit {}",
        mss_transport::REVOKED_EXIT_CODE
    ));
    revoked
        .join
        .join(revoked.request("s1"), revoked.bootstrap("s1"));
    assert_eq!(
        revoked.reaches(Phase::Idle).await.failure.as_deref(),
        Some("revoked")
    );
}

#[tokio::test]
async fn a_child_that_never_joins_is_stopped_at_the_startup_deadline() {
    let f = fixture("cat > /dev/null; exec sleep 30");
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    assert_eq!(
        f.reaches(Phase::Idle).await.failure.as_deref(),
        Some("timeout")
    );
}

#[tokio::test]
async fn a_child_ignoring_leave_is_killed_after_the_grace() {
    let f = fixture(&format!(
        "trap '' TERM; cat > /dev/null; echo '{JOINED}'; exec sleep 30"
    ));
    f.join.join(f.request("s1"), f.bootstrap("s1"));
    f.reaches(Phase::Joined).await;
    let left = f.join.leave().await;
    assert_eq!(left["state"], "idle");
    assert!(left.get("failure").is_none());
}

#[tokio::test]
async fn unknown_members_and_spawn_failures_spawn_nothing_or_report() {
    let f = fixture("exit 0");
    assert_eq!(f.join.join(f.request("s1"), None)["error"], "profile");
    assert_eq!(f.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(f.join.status().state, Phase::Idle);

    let failing = ControllerJoin::new(
        Box::new(|| Err(std::io::Error::other("no binary"))),
        Timing::default(),
    );
    assert_eq!(
        failing.join(f.request("s1"), f.bootstrap("s1"))["error"],
        "spawn_failed"
    );
    assert_eq!(failing.status().failure.as_deref(), Some("spawn_failed"));
}

#[test]
fn join_requests_and_bootstraps_are_validated() {
    let good = json!({"host":"h","session_id":"s1","endpoint":"192.0.2.1:1"});
    assert!(JoinRequest::from_json(good.as_object().unwrap()).is_ok());
    for (key, bad) in [
        ("endpoint", json!("not an address")),
        ("session_id", json!("../x")),
        ("host", json!("")),
    ] {
        let mut request = good.clone();
        request[key] = bad;
        assert!(
            JoinRequest::from_json(request.as_object().unwrap()).is_err(),
            "{key}"
        );
    }
    let big = vec![b' '; crate::client_keys::LIMIT + 1];
    assert!(Bootstrap::read(&big[..]).is_err());
    // A device that is not a member of this device's group gets no keys, and no child.
    let dir = tempfile::tempdir().unwrap();
    let me = mss_transport::ServerIdentity::generate();
    let request = JoinRequest::from_json(good.as_object().unwrap()).unwrap();
    assert!(bootstrap(dir.path(), me, &request).is_none());

    let line = Progress::new(ChildState::Failed, Some("no_game")).line();
    assert_eq!(
        line,
        r#"{"mygs_controllers":1,"state":"failed","reason":"no_game"}"#
    );
    assert!(valid_reason("stale_session") && !valid_reason("Bad Reason"));
}
