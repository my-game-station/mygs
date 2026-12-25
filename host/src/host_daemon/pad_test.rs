//! `/mygs/v1/controllers/<id>/test`: one controller's live state and outputs while a test
//! page is open. `GET` starts the test helper (`myhost pad-test`) for that controller if
//! it is not running, and answers with its latest state; `POST` sends one output command
//! (rumble, light, player lights, trigger effect). Each controller has its own test, so a
//! read for one controller (or for one that is gone) never disturbs another's. A test
//! that nobody has read for `IDLE` ends: the helper's stdin closes and it stops the
//! motors and frees the triggers on its way out; one that does not leave is killed, and
//! all of them go with the daemon (their stdin closes, `kill_on_drop`). Refused while the
//! controllers are in a game, so a test never disturbs play.
use super::controllers::{self, Pad};
use super::wire::WireReply;
use super::{Shared, blocking};
use crate::controller_relay::pad_test::command;
use crate::feature::TrustedClient;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// A test nobody reads for this long ends.
pub const IDLE: Duration = Duration::from_secs(3);
/// Stick positions kept between two reads (about a quarter of a second of movement).
const TRAIL: usize = 64;
/// How long the helper gets to stop the motors after its stdin closes, or to take a command.
const LEAVE: Duration = Duration::from_secs(1);
/// A helper that ended is not started again sooner than this after its start, so one that
/// cannot run is not started on every read.
const RESTART: Duration = Duration::from_secs(1);
/// Lines of a helper's stderr that reach the log; the rest is drained and dropped.
const STDERR_LINES: usize = 8;

/// The controller id of a test path, if the path is one.
pub fn pad_of(path: &str) -> Option<&str> {
    let id = path
        .strip_prefix("/mygs/v1/controllers/")?
        .strip_suffix("/test")?;
    ((1..=10).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

#[derive(Default)]
struct Latest {
    frame: Option<Value>,
    /// The highest value of each button since the last read, so a press shorter than the
    /// reader's interval still shows.
    peak: Vec<f64>,
    /// Every stick position since the last read, oldest first, so a fast circle read over
    /// the network keeps its shape. Bounded: the oldest go first.
    trail: std::collections::VecDeque<Value>,
    ended: bool,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    latest: Arc<Mutex<Latest>>,
    started: Instant,
    touched: Instant,
}

/// The running tests by controller id, and how a helper is started.
pub struct Tests {
    /// The helper's program and leading arguments; the controller's nodes follow.
    helper: Vec<String>,
    sys: PathBuf,
    sessions: tokio::sync::Mutex<std::collections::HashMap<String, Session>>,
}

impl Tests {
    pub fn new(helper: Vec<String>, sys: PathBuf) -> Self {
        Self {
            helper,
            sys,
            sessions: Default::default(),
        }
    }
    /// The installed helper: this program's `pad-test`.
    pub fn installed() -> Self {
        let program = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "myhost".into());
        Self::new(vec![program, "pad-test".into()], controllers::sys_root())
    }

    fn start(&self, pad: &Pad) -> std::io::Result<Session> {
        let mut child = Command::new(&self.helper[0])
            .args(&self.helper[1..])
            .args(pad.event.iter().chain(pad.hidraw.iter()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut kept = 0;
            while let Ok(Some(line)) = lines.next_line().await {
                if kept < STDERR_LINES {
                    kept += 1;
                    mygs_library::log::line("host", &format!("controller test helper: {line}"));
                }
            }
        });
        let latest = Arc::new(Mutex::new(Latest::default()));
        let sink = latest.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut latest = sink.lock().expect("pad test state");
                if let Some(buttons) = frame["buttons"].as_array() {
                    latest.peak.resize(buttons.len(), 0.);
                    for (peak, value) in latest.peak.iter_mut().zip(buttons) {
                        *peak = peak.max(value.as_f64().unwrap_or(0.));
                    }
                }
                if latest.trail.back() != Some(&frame["axes"]) {
                    if latest.trail.len() == TRAIL {
                        latest.trail.pop_front();
                    }
                    latest.trail.push_back(frame["axes"].clone());
                }
                latest.frame = Some(frame);
            }
            sink.lock().expect("pad test state").ended = true;
        });
        Ok(Session {
            child,
            stdin,
            latest,
            started: Instant::now(),
            touched: Instant::now(),
        })
    }

    /// Closes the helper's stdin so it leaves cleanly, and kills it if it does not.
    fn end(session: Session) {
        let Session {
            mut child, stdin, ..
        } = session;
        drop(stdin);
        tokio::spawn(async move {
            if tokio::time::timeout(LEAVE, child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
        });
    }

    /// The latest state of `id`, starting its test if needed. `None`: no such controller.
    pub async fn read(&self, id: &str) -> Option<Value> {
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get_mut(id)
            && session.latest.lock().expect("pad test state").ended
        {
            if session.started.elapsed() < RESTART {
                session.touched = Instant::now();
                return Some(json!({"state": "waiting"}));
            }
            Self::end(sessions.remove(id).expect("ended session"));
        }
        if !sessions.contains_key(id) {
            let sys = self.sys.clone();
            let wanted = id.to_owned();
            let pad =
                blocking(move || controllers::pads(&sys).into_iter().find(|p| p.id == wanted))
                    .await?;
            match self.start(&pad) {
                Ok(session) => sessions.insert(id.to_owned(), session),
                Err(error) => {
                    mygs_library::log::line("host", &format!("controller test helper: {error}"));
                    return Some(json!({"state": "unavailable"}));
                }
            };
        }
        let session = sessions.get_mut(id).expect("session");
        session.touched = Instant::now();
        let mut latest = session.latest.lock().expect("pad test state");
        let Some(mut frame) = latest.frame.clone() else {
            return Some(json!({"state": "waiting"}));
        };
        if let Some(buttons) = frame["buttons"].as_array_mut() {
            for (value, peak) in buttons.iter_mut().zip(&latest.peak) {
                *value = json!(peak.max(value.as_f64().unwrap_or(0.)));
            }
        }
        latest.peak.iter_mut().for_each(|p| *p = 0.);
        frame["trail"] = Value::Array(latest.trail.drain(..).collect());
        frame["state"] = json!("live");
        Some(frame)
    }

    /// Sends one output command to the running test of `id`. False without one. A helper
    /// that does not take the command in time is ended: the tests are locked meanwhile.
    pub async fn send(&self, id: &str, line: &str) -> bool {
        let mut sessions = self.sessions.lock().await;
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        session.touched = Instant::now();
        let line = format!("{line}\n");
        let write = session.stdin.write_all(line.as_bytes());
        match tokio::time::timeout(LEAVE, write).await {
            Ok(written) => written.is_ok(),
            Err(_) => {
                mygs_library::log::line("host", "controller test helper: took no command");
                Self::end(sessions.remove(id).expect("stuck session"));
                false
            }
        }
    }

    /// Ends every test nobody has read for `idle`. True while a test still runs.
    pub async fn expire(&self, idle: Duration) -> bool {
        let mut sessions = self.sessions.lock().await;
        let unread: Vec<String> = sessions
            .iter()
            .filter(|(_, s)| s.touched.elapsed() >= idle)
            .map(|(id, _)| id.clone())
            .collect();
        for id in unread {
            Self::end(sessions.remove(&id).expect("unread session"));
        }
        !sessions.is_empty()
    }

    /// Ends every test now (a game starts, the host stops).
    pub async fn stop(&self) {
        for (_, session) in self.sessions.lock().await.drain() {
            Self::end(session);
        }
    }
}

/// Ends an unread test; cheap while none runs.
pub(super) async fn run(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        if shared.pad_tests.expire(IDLE).await && controllers::playing(&shared).await.is_some() {
            shared.pad_tests.stop().await;
        }
    }
}

pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    id: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> WireReply {
    if method != "GET" && method != "POST" {
        return WireReply::error(405, "method-not-allowed");
    }
    if !controllers::paired(shared, client).await {
        return WireReply::error(403, "not-paired");
    }
    if controllers::playing(shared).await.is_some() {
        return WireReply::error(409, "in-game");
    }
    if method == "GET" {
        return match shared.pad_tests.read(id).await {
            Some(state) => WireReply::json(200, &state),
            None => WireReply::error(404, "not-found"),
        };
    }
    // One command, in the helper's own form; anything else never reaches it.
    let Some(line) = body.map(Value::to_string).filter(|l| command(l).is_some()) else {
        return WireReply::error(400, "bad-body");
    };
    if shared.pad_tests.send(id, &line).await {
        WireReply::json(200, &json!({"ok": true}))
    } else {
        WireReply::error(409, "no-test")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fake `/sys` with controller 7, and a helper script that prints one frame and then
    /// copies its commands to `out`.
    fn fixture(dir: &std::path::Path) -> Tests {
        let sys = dir.join("sys");
        let real = sys.join("devices/usb/hid7/input/input7");
        fs::create_dir_all(real.join("capabilities")).unwrap();
        fs::create_dir_all(real.join("id")).unwrap();
        fs::create_dir_all(real.join("event8")).unwrap();
        fs::write(real.join("name"), "Test Pad").unwrap();
        fs::write(real.join("capabilities/key"), "7fdb000000000000 0 0 0 0").unwrap();
        fs::write(real.join("capabilities/abs"), "3003f").unwrap();
        fs::create_dir_all(sys.join("class/input")).unwrap();
        std::os::unix::fs::symlink(&real, sys.join("class/input/input7")).unwrap();
        let script = format!(
            r#"echo "$1" > {out}.args; echo '{{"buttons":[1,0.4],"axes":[0,0,0,0]}}'; echo '{{"buttons":[0,0.1],"axes":[0.5,0,0,0]}}'; cat >> {out}; echo done >> {out}"#,
            out = dir.join("out").display()
        );
        Tests::new(vec!["sh".into(), "-c".into(), script, "helper".into()], sys)
    }

    async fn live(tests: &Tests) -> Value {
        for _ in 0..100 {
            let state = tests.read("7").await.unwrap();
            if state["state"] == "live" && state["axes"][0] == 0.5 {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the helper never reported");
    }

    #[tokio::test]
    async fn a_read_starts_the_helper_and_keeps_short_presses() {
        let dir = tempfile::tempdir().unwrap();
        let tests = fixture(dir.path());
        assert!(tests.read("9").await.is_none(), "no such controller");
        let state = live(&tests).await;
        // The first frame's press is over, but nobody had read it yet.
        assert_eq!(state["buttons"], json!([1.0, 0.4]));
        // Both stick positions since the last read, in order; the next read starts empty.
        assert_eq!(state["trail"], json!([[0, 0, 0, 0], [0.5, 0, 0, 0]]));
        let next = tests.read("7").await.unwrap();
        assert_eq!(next["buttons"], json!([0.0, 0.1]));
        assert_eq!(next["trail"], json!([]));
        assert_eq!(
            fs::read_to_string(dir.path().join("out.args"))
                .unwrap()
                .trim(),
            "event8"
        );
    }

    #[tokio::test]
    async fn commands_reach_the_helper_and_an_unread_test_ends() {
        let dir = tempfile::tempdir().unwrap();
        let tests = fixture(dir.path());
        assert!(!tests.send("7", r#"{"players":2}"#).await, "no test yet");
        live(&tests).await;
        assert!(tests.send("7", r#"{"players":2}"#).await);
        // Asking for a controller that is gone leaves this test running.
        assert!(tests.read("9").await.is_none());
        assert_eq!(tests.read("7").await.unwrap()["state"], "live");
        assert!(
            !tests.send("8", r#"{"players":2}"#).await,
            "another controller"
        );
        assert!(tests.expire(Duration::from_secs(60)).await, "still read");
        assert!(!tests.expire(Duration::ZERO).await, "ended once unread");
        // Its stdin closed: the helper finished on its own.
        for _ in 0..100 {
            let out = fs::read_to_string(dir.path().join("out")).unwrap_or_default();
            if out.ends_with("done\n") {
                assert_eq!(out, "{\"players\":2}\ndone\n");
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the helper was not ended cleanly");
    }

    #[tokio::test]
    async fn a_helper_that_cannot_run_is_not_started_on_every_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut tests = fixture(dir.path());
        let starts = dir.path().join("starts");
        let script = format!("echo x >> {}; echo broken >&2", starts.display());
        tests.helper = vec!["sh".into(), "-c".into(), script, "helper".into()];
        for _ in 0..10 {
            assert_eq!(tests.read("7").await.unwrap()["state"], "waiting");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(fs::read_to_string(starts).unwrap(), "x\n");
    }

    #[test]
    fn only_a_numbered_test_path_is_a_test() {
        assert_eq!(pad_of("/mygs/v1/controllers/138/test"), Some("138"));
        assert_eq!(pad_of("/mygs/v1/controllers/138"), None);
        assert_eq!(pad_of("/mygs/v1/controllers/../test"), None);
        assert_eq!(pad_of("/mygs/v1/controllers//test"), None);
        assert_eq!(pad_of("/mygs/v1/controllers/12345678901/test"), None);
    }
}
