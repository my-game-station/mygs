//! The host's automatic reconnect against a scripted helper. A separate test binary:
//! its helper processes must not race the flock-based tests in `service.rs`.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::SteamService;
use serde_json::json;
use std::time::{Duration, Instant};
use std::{fs, os::unix::fs::PermissionsExt};
/// A helper whose saved session is not connected. `account.resume` replies with the next
/// scripted outcome and is counted in `resumes`; `sync` is counted in `syncs`. With `old`
/// it is a helper from before automatic reconnect.
fn reconnect_helper(
    dir: &std::path::Path,
    outcomes: &[&str],
    needs_sign_in: bool,
    old: bool,
) -> std::path::PathBuf {
    let path = dir.join("reconnect-helper.py");
    fs::write(&path, format!(r#"#!/usr/bin/env python3
import sys,json,os
outcomes={outcomes:?}
connected=False
def fail(r,error,code=None,retry=None):
 reply={{'id':r['id'],'ok':False,'error':error}}
 if code: reply['error_code']=code
 if retry: reply['retry_after']=retry
 print(json.dumps(reply),flush=True)
for line in sys.stdin:
 r=json.loads(line);op=r['operation'];root=os.environ['MYGS_STEAM_ROOT']
 state={{'session_saved':True,'authenticated':connected,'needs_sign_in':{needs},'consent_required':False,'connecting':False,'login_active':False}}
 if {old} and op.startswith('account.'):
  fail(r,'Unsupported Steam operation');continue
 if op=='account.resume':
  open(root+'/resumes','a').write('x')
  outcome=outcomes.pop(0) if outcomes else 'ready'
  if outcome=='limited':
   fail(r,'Steam sign-in is cooling down. Wait and retry','rate_limited',120);continue
  if outcome=='offline':
   fail(r,'Steam request failed. Check the connection and retry','request_failed');continue
  if outcome=='keyring':
   fail(r,'Unlock the desktop keyring, then retry Steam','credential_store_unavailable');continue
  connected=True;state['authenticated']=True
 if op=='sync':
  open(root+'/syncs','a').write('x')
  out={{'games':[],'synced_at':1}}
 elif op=='status':
  out=dict(state,available=True,steam_id=None,display_name=None,error=None)
 else:
  out=state if op in ('account.state','account.resume') else {{}}
 print(json.dumps({{'id':r['id'],'ok':True,'result':out}}),flush=True)
"#, needs = if needs_sign_in { "True" } else { "False" }, old = if old { "True" } else { "False" })).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}
fn count(root: &std::path::Path, name: &str) -> usize {
    fs::read_to_string(root.join(name)).map_or(0, |s| s.len())
}
fn service(dir: &tempfile::TempDir, outcomes: &[&str], needs_sign_in: bool) -> SteamService {
    SteamService::new(
        dir.path().join("steam"),
        reconnect_helper(dir.path(), outcomes, needs_sign_in, false),
    )
    .unwrap()
}

#[tokio::test]
async fn a_saved_session_is_resumed_without_a_manual_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &[], false);
    assert!(s.keep_connected().await.unwrap());
    assert!(s.keep_connected().await.unwrap());
    assert_eq!(
        count(s.root(), "resumes"),
        1,
        "a connected session is not signed in again"
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_cooling_down_resume_waits_as_long_as_steam_asks() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &["limited"], false);
    let before = Instant::now();
    assert!(!s.keep_connected().await.unwrap());
    let wait = s.next_reconnect().await.unwrap() - before;
    assert!(wait >= Duration::from_secs(120), "{wait:?}");
    assert!(!s.keep_connected().await.unwrap());
    assert_eq!(
        count(s.root(), "resumes"),
        1,
        "no attempt before the wait ends"
    );
    s.shutdown().await;
}

#[tokio::test]
async fn an_offline_resume_backs_off_from_30_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &["offline"], false);
    let before = Instant::now();
    assert!(!s.keep_connected().await.unwrap());
    let wait = s.next_reconnect().await.unwrap() - before;
    assert!(
        wait >= Duration::from_secs(30) && wait < Duration::from_secs(40),
        "{wait:?}"
    );
    assert_eq!(count(s.root(), "resumes"), 1);
    s.shutdown().await;
}

#[tokio::test]
async fn a_revoked_sign_in_is_never_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &[], true);
    for _ in 0..3 {
        assert!(!s.keep_connected().await.unwrap());
    }
    assert_eq!(count(s.root(), "resumes"), 0);
    s.shutdown().await;
}

#[tokio::test]
async fn an_erroring_or_silent_coordinator_blocks_the_reconnect_and_catalogue_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &[], false);
    // Start the service and its coordinator, then make the coordinator accept and never
    // answer, like one busy in a launch or holding a stale observation.
    s.request("consent.status", json!({})).await.unwrap();
    let socket = s.root().join("core-session.sock");
    assert!(socket.exists());
    fs::remove_file(&socket).unwrap();
    let _silent = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    assert!(!s.keep_connected().await.unwrap());
    assert_eq!(
        count(s.root(), "resumes"),
        0,
        "a silent coordinator is busy"
    );
    // Catalogue work (the 15-minute sync, the downloads toggle) checks first and does
    // not resume either; the helper itself never signs in for it.
    s.request("sync", json!({})).await.unwrap();
    assert_eq!(count(s.root(), "syncs"), 1);
    assert_eq!(count(s.root(), "resumes"), 0);
    // A socket that refuses connections errors at once: still busy.
    drop(_silent);
    assert!(!s.keep_connected().await.unwrap());
    assert_eq!(
        count(s.root(), "resumes"),
        0,
        "an erroring coordinator is busy"
    );
    s.shutdown().await;
}

#[tokio::test]
async fn catalogue_work_resumes_a_disconnected_session_when_the_core_is_idle() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &[], false);
    s.request("sync", json!({})).await.unwrap();
    assert_eq!(count(s.root(), "resumes"), 1);
    assert_eq!(count(s.root(), "syncs"), 1);
    s.shutdown().await;
}

#[tokio::test]
async fn a_locked_keyring_retries_within_2_minutes_and_names_the_cause_after_3_failures() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &["keyring", "keyring", "keyring"], false);
    for attempt in 1..=3 {
        let before = Instant::now();
        assert!(!s.keep_connected().await.unwrap());
        let wait = s.next_reconnect().await.unwrap() - before;
        assert!(wait <= Duration::from_secs(121), "{wait:?}");
        let status = s.request("status", json!({})).await.unwrap();
        let expected = if attempt >= 3 {
            json!("Unlock the keyring")
        } else {
            json!(null)
        };
        assert_eq!(status["error"], expected, "attempt {attempt}");
        assert_eq!(status["needs_sign_in"], false);
        s.reconnect_now().await;
    }
    s.shutdown().await;
}

#[tokio::test]
async fn an_older_helper_is_named_instead_of_failing_silently() {
    let dir = tempfile::tempdir().unwrap();
    let s = SteamService::new(
        dir.path().join("steam"),
        reconnect_helper(dir.path(), &[], false, true),
    )
    .unwrap();
    let error = s.keep_connected().await.unwrap_err();
    assert!(
        format!("{error:#}").contains("older than the host"),
        "{error:#}"
    );
    // The account card would otherwise show Connecting with no cause.
    let status = s.request("status", json!({})).await.unwrap();
    assert_eq!(status["authenticated"], false);
    assert_eq!(
        status["error"],
        json!("Steam support needs updating. Reinstall MyGS.")
    );
    assert!(!s.check_connection().await);
    let status = s.request("status", json!({})).await.unwrap();
    assert_eq!(
        status["error"],
        json!("Steam support needs updating. Reinstall MyGS.")
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_retryable_drop_leaves_no_check_error_in_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(&dir, &["offline"], false);
    assert!(!s.keep_connected().await.unwrap());
    let status = s.request("status", json!({})).await.unwrap();
    assert_eq!(status["error"], json!(null));
    s.shutdown().await;
}
