//! A fake browser: a bash script that speaks the pipe protocol on fds 3 and 4, logs its
//! arguments and its profile's mode, and answers as each test needs.
use super::*;
use base64::Engine;
use std::os::unix::fs::PermissionsExt;

const CODE: &str = "fixture-captured-code";
const FINISH: &str = "https://sign-in.example.test/finish?client=1";

fn target() -> Target {
    Target::from_step(
        &json!({"step": "browser_capture", "url": "https://sign-in.example.test/login",
        "finish_prefix": FINISH, "field": "code"}),
    )
    .unwrap()
}

fn limits(lifetime_ms: u64) -> Limits {
    Limits {
        lifetime: Duration::from_millis(lifetime_ms),
        close: Duration::from_millis(500),
    }
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The fake browser with `body` after its logging; it writes `run.log` beside itself.
fn fake(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-browser");
    let log = dir.join("run.log");
    executable(
        &path,
        &format!(
            r#"#!/bin/bash
log='{log}'
echo "pid=$$" >> "$log"
for a in "$@"; do
  printf 'arg=%s\n' "$a" >> "$log"
  case $a in --user-data-dir=*) stat -c 'mode=%a' "${{a#--user-data-dir=}}" >> "$log";; esac
done
{body}
"#,
            log = log.display()
        ),
    );
    path
}

fn body(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// Answers the protocol. After `Page.navigate` it sends `events`; bodies are by request id.
fn serving(events: &[Value], bodies: &[(&str, &str)]) -> String {
    let send = |value: &Value| format!("send '{value}'\n");
    let events: String = events.iter().map(send).collect();
    let bodies: String = bodies
        .iter()
        .map(|(id, text)| {
            format!(
                "{id}) send \"{{\\\"id\\\":$id,\\\"result\\\":{{\\\"body\\\":\\\"{}\\\",\\\"base64Encoded\\\":true}}}}\";;\n",
                body(text)
            )
        })
        .collect();
    format!(
        r#"send() {{ printf '%s\0' "$1" >&4; }}
reply() {{ send "{{\"id\":$id,\"result\":$1}}"; }}
while IFS= read -r -d '' msg <&3; do
  [[ $msg =~ \"id\":([0-9]+) ]] && id=${{BASH_REMATCH[1]}}
  [[ $msg =~ \"method\":\"([A-Za-z.]+)\" ]] && method=${{BASH_REMATCH[1]}}
  echo "call=$method" >> "$log"
  case $method in
    Target.getTargets) reply '{{"targetInfos":[{{"targetId":"T1","type":"page"}}]}}';;
    Target.attachToTarget) reply '{{"sessionId":"S1"}}';;
    Network.enable) reply '{{}}';;
    Page.navigate) reply '{{}}'
{events};;
    Network.getResponseBody)
      [[ $msg =~ \"requestId\":\"([A-Z0-9]+)\" ]]; request=${{BASH_REMATCH[1]}}
      echo "body=$request" >> "$log"
      case $request in
{bodies}      esac;;
    Browser.close) reply '{{}}'; exit 0;;
  esac
done
"#
    )
}

fn response(session: &str, request: &str, url: &str) -> [Value; 2] {
    [
        json!({"method": "Network.responseReceived", "sessionId": session,
            "params": {"requestId": request, "response": {"url": url}}}),
        json!({"method": "Network.loadingFinished", "sessionId": session,
            "params": {"requestId": request}}),
    ]
}

fn profiles(runtime: &Path) -> Vec<String> {
    std::fs::read_dir(runtime)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(PROFILE_PREFIX))
        .collect()
}

fn log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("run.log")).unwrap_or_default()
}

/// The profile was 0700 while the browser ran, and is gone after.
fn profile_was_private_and_removed(dir: &Path, runtime: &Path) {
    let log = log(dir);
    assert!(log.contains("mode=700"), "{log}");
    assert!(profiles(runtime).is_empty(), "{:?}", profiles(runtime));
}

fn process_gone(dir: &Path) -> bool {
    let log = log(dir);
    let pid: i32 = log
        .lines()
        .find_map(|l| l.strip_prefix("pid="))
        .unwrap()
        .parse()
        .unwrap();
    // SAFETY: signal 0 only checks the pid.
    unsafe { libc::kill(pid, 0) != 0 }
}

#[tokio::test]
async fn captures_the_field_of_the_matching_response_only_and_closes_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    // A crash before would have left this; the start sweeps it.
    std::fs::create_dir(runtime.path().join(format!("{PROFILE_PREFIX}stale"))).unwrap();
    let mut events = Vec::new();
    events.extend(response(
        "S1",
        "R0",
        "https://other.example.test/finish?client=1",
    ));
    events.extend(response("S2", "R2", FINISH));
    events.extend(response("S1", "R3", FINISH));
    events.extend(response("S1", "R1", &format!("{FINISH}&state=1")));
    let program = fake(
        dir.path(),
        &serving(
            &events,
            &[
                ("R0", r#"{"code":"wrong-address"}"#),
                ("R2", r#"{"code":"wrong-session"}"#),
                ("R3", r#"{"warning":"no code yet"}"#),
                ("R1", &format!(r#"{{"code":"{CODE}"}}"#)),
            ],
        ),
    );
    let captured = capture(
        &program,
        runtime.path(),
        &target(),
        limits(10_000),
        Group::default(),
    )
    .await;
    assert_eq!(captured.as_deref(), Ok(CODE));
    let log = log(dir.path());
    assert!(
        !log.contains("body=R0") && !log.contains("body=R2"),
        "{log}"
    );
    assert!(log.contains("body=R3") && log.contains("call=Browser.close"));
    // The browser's arguments: a fresh profile, the pipe, no automation flag, no code.
    assert!(log.contains("arg=--remote-debugging-pipe") && log.contains("arg=about:blank"));
    assert!(log.contains("arg=--password-store=basic"), "{log}");
    assert!(
        !log.contains("--enable-automation") && !log.contains(CODE),
        "{log}"
    );
    profile_was_private_and_removed(dir.path(), runtime.path());
    assert!(process_gone(dir.path()));
}

#[tokio::test]
async fn a_browser_that_never_finishes_times_out_and_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let program = fake(dir.path(), "exec sleep 600");
    let result = capture(
        &program,
        runtime.path(),
        &target(),
        limits(300),
        Group::default(),
    )
    .await;
    assert_eq!(result, Err(Failure::Expired));
    profile_was_private_and_removed(dir.path(), runtime.path());
    assert!(process_gone(dir.path()));
}

#[tokio::test]
async fn a_browser_that_crashes_or_closes_its_tab_reports_closed() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let program = fake(dir.path(), "exit 3");
    let result = capture(
        &program,
        runtime.path(),
        &target(),
        limits(10_000),
        Group::default(),
    )
    .await;
    assert_eq!(result, Err(Failure::BrowserClosed));
    profile_was_private_and_removed(dir.path(), runtime.path());

    let dir = tempfile::tempdir().unwrap();
    let detached = json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S1"}});
    let program = fake(dir.path(), &serving(&[detached], &[]));
    let result = capture(
        &program,
        runtime.path(),
        &target(),
        limits(10_000),
        Group::default(),
    )
    .await;
    assert_eq!(result, Err(Failure::BrowserClosed));
    profile_was_private_and_removed(dir.path(), runtime.path());
}

#[test]
fn detection_takes_the_first_candidate_and_skips_sandboxed_builds() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let path = std::env::join_paths([&first, &second]).unwrap();
    assert_eq!(find_browser(&path), None);
    executable(&first.join("brave-browser"), "#!/bin/sh\n");
    executable(&second.join("chromium"), "#!/bin/sh\n");
    assert_eq!(find_browser(&path), Some(second.join("chromium")));
    // A snap wrapper and a file that is not executable are skipped.
    executable(
        &first.join("google-chrome-stable"),
        "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n",
    );
    std::fs::write(first.join("google-chrome"), "#!/bin/sh\n").unwrap();
    assert_eq!(find_browser(&path), Some(second.join("chromium")));
    executable(&second.join("google-chrome"), "#!/bin/sh\n");
    assert_eq!(find_browser(&path), Some(second.join("google-chrome")));
}

#[test]
fn a_step_needs_https_pages_and_a_field() {
    let step = |url: &str, field: &str| {
        Target::from_step(&json!({"step": "browser_capture", "url": url,
            "finish_prefix": FINISH, "field": field}))
    };
    assert!(step("https://sign-in.example.test/", "code").is_ok());
    assert!(step("http://sign-in.example.test/", "code").is_err());
    assert!(step("https://user:pw@sign-in.example.test/", "code").is_err());
    assert!(step("https://sign-in.example.test/", "").is_err());
    assert!(Target::from_step(&json!({"step": "web_page"})).is_err());
}

#[tokio::test]
async fn the_attempt_sends_the_captured_value_as_a_code_or_fails_without_a_browser() {
    use crate::web_sign_in::Manager;
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let events = response("S1", "R1", FINISH);
    let fake = fake(
        dir.path(),
        &serving(&events, &[("R1", &format!(r#"{{"code":"{CODE}"}}"#))]),
    );
    std::fs::rename(fake, bin.join("chromium")).unwrap();
    let inputs = Arc::new(Mutex::new(Vec::new()));
    let seen = inputs.clone();
    let request: crate::bridge::Requester = Arc::new(move |op, payload| {
        assert_eq!(op, "store.sign-in");
        let input = payload["input"].clone();
        seen.lock().unwrap().push(input.clone());
        Box::pin(async move {
            Ok(if input["input"] == "code" {
                json!({"step": "waiting"})
            } else {
                json!({"step": "done", "account": {"state": "connected"}})
            })
        })
    });
    let step = json!({"step": "browser_capture", "url": "https://sign-in.example.test/login",
        "finish_prefix": FINISH, "field": "code"});
    let manager = Manager::new();
    let path = bin.clone().into_os_string();
    let started = manager.start_capture(
        request.clone(),
        "fixture".into(),
        &step,
        &path,
        Some(runtime.path().into()),
    );
    let snapshot = started.unwrap();
    let state = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = manager.status(&snapshot.id).unwrap().state;
            if !matches!(state.as_str(), "waiting" | "exchanging") {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(state, "connected");
    assert_eq!(
        *inputs.lock().unwrap(),
        [
            json!({"input": "code", "code": CODE}),
            json!({"input": "continue"})
        ]
    );
    assert!(profiles(runtime.path()).is_empty());

    let empty = dir.path().join("empty").into_os_string();
    let Err(error) = manager.start_capture(
        request,
        "fixture".into(),
        &step,
        &empty,
        Some(runtime.path().into()),
    ) else {
        panic!("a capture started without a browser");
    };
    assert_eq!(error.downcast_ref::<Failure>(), Some(&Failure::NoBrowser));
}

#[tokio::test]
async fn cancelling_the_attempt_kills_the_browser_before_it_returns() {
    use crate::web_sign_in::Manager;
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::rename(fake(dir.path(), "exec sleep 600"), bin.join("chromium")).unwrap();
    let request: crate::bridge::Requester = Arc::new(|_, _| Box::pin(async { Ok(json!({})) }));
    let step = json!({"step": "browser_capture", "url": "https://sign-in.example.test/login",
        "finish_prefix": FINISH, "field": "code"});
    let manager = Manager::new();
    let path = bin.into_os_string();
    let snapshot = manager
        .start_capture(
            request,
            "fixture".into(),
            &step,
            &path,
            Some(runtime.path().into()),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !log(dir.path()).contains("mode=") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        manager.cancel(&snapshot.id).await.unwrap().state,
        "cancelled"
    );
    assert!(process_gone(dir.path()), "the browser outlived its attempt");
}
