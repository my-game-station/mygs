use mygs_extension::adapter::{
    Adapter, AdapterError, AdapterSpec, Busy, HostCalls, MAX_IN_FLIGHT, NoHostCalls, TimedOut,
    hello_blocking,
};
use mygs_extension::manifest::Manifest;
use mygs_extension::protocol::Event;
use mygs_extension::supervisor::{Supervisor, Timeouts};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

const T: Duration = Duration::from_secs(2);

const TEST_MANIFEST: &str = "id = \"testemu\"\nname = \"Test\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\nprotocol = 2\nroles = [\"emulator\"]\nadapter = \"bin/adapter\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n[install.release]\nasset = \"t-{version}.tar.zst\"\nsha256_asset = \"{asset}.sha256\"\n";

fn setup(mode: &str) -> (tempfile::TempDir, AdapterSpec) {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("mode"), mode).unwrap();
    std::fs::create_dir(t.path().join("games")).unwrap();
    std::fs::write(t.path().join("games/a.rom"), b"A").unwrap();
    std::fs::write(t.path().join("games/b.rom"), b"B").unwrap();
    let spec = AdapterSpec {
        program: env!("CARGO_BIN_EXE_mygs-test-adapter").into(),
        data_dir: t.path().into(),
        manifest: Manifest::parse(TEST_MANIFEST).unwrap(),
    };
    (t, spec)
}

fn adapter(spec: &AdapterSpec) -> (Arc<Adapter>, tokio::sync::broadcast::Receiver<Event>) {
    let (tx, rx) = tokio::sync::broadcast::channel(64);
    (Arc::new(Adapter::spawn(spec, tx, none()).unwrap()), rx)
}

fn none() -> Arc<dyn HostCalls> {
    Arc::new(NoHostCalls)
}

/// A host that keeps secrets in a map, keyed by extension and key.
#[derive(Default)]
struct MapHost(std::sync::Mutex<std::collections::HashMap<(String, String), String>>);

impl HostCalls for MapHost {
    fn call(
        &self,
        ext: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, (String, String)> {
        let key = (
            ext.to_string(),
            params["key"].as_str().unwrap_or("").to_string(),
        );
        let mut map = self.0.lock().unwrap();
        match method {
            "secret.get" => Ok(json!({"value": map.get(&key)})),
            "secret.set" => {
                match params["value"].as_str() {
                    Some(v) => map.insert(key, v.to_string()),
                    None => map.remove(&key),
                };
                Ok(json!({}))
            }
            _ => Err(("invalid-request".into(), "unknown".into())),
        }
    }
}

/// An adapter that keeps calling the host and never reads its replies is treated as dead,
/// with the replies waiting for it bounded.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_stops_reading_is_dead_not_a_growing_queue() {
    let (_t, spec) = setup("flood-host-calls");
    let (tx, _rx) = tokio::sync::broadcast::channel(64);
    let a = Adapter::spawn(&spec, tx, Arc::new(MapHost::default())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while a.alive() {
        assert!(Instant::now() < deadline, "still taking replies");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(a.call("hello", json!({}), T).await.is_err());
}

fn fast() -> Timeouts {
    Timeouts {
        call: Duration::from_secs(2),
        library: Duration::from_secs(2),
        describe: Duration::from_secs(2),
        idle: Duration::from_secs(600),
        backoff: Duration::from_millis(50),
    }
}

/// True once `/proc/<pid>` is gone, i.e. the process was reaped.
fn pid_is_gone(pid: u32) -> bool {
    !std::path::Path::new(&format!("/proc/{pid}")).exists()
}

async fn wait_for_pid_gone(pid: u32) {
    for _ in 0..50 {
        if pid_is_gone(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pid {pid} is still alive after waiting");
}

fn pid(t: &tempfile::TempDir) -> u32 {
    std::fs::read_to_string(t.path().join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn hello_and_library() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    let hello = s.hello().await.unwrap();
    assert_eq!(hello.roles, vec!["emulator".to_string()]);
    let games = s.call("library.list", json!({})).await.unwrap();
    assert_eq!(
        games["games"][0]["identity"]["value"],
        "559aead08264d5795d3909718cdd05abd49572e84fe55590eef31a88a08fdffd"
    );
}

#[tokio::test]
async fn hello_must_match_the_manifest_and_unknown_features_are_warnings() {
    for (file, text, needle) in [
        ("mode", "bad-protocol", "protocol"),
        ("roles", "[\"launcher\"]", "role"),
        ("version", "9.9.9", "version"),
    ] {
        let (t, spec) = setup("ok");
        std::fs::write(t.path().join(file), text).unwrap();
        let e = Supervisor::new(spec, fast(), none())
            .hello()
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains(needle), "{file}: {e:#}");
    }
    let (t, spec) = setup("ok");
    std::fs::write(
        t.path().join("features"),
        "[\"library\", \"page\", \"teleport\"]",
    )
    .unwrap();
    let s = Supervisor::new(spec, fast(), none());
    s.hello().await.unwrap();
    assert!(
        s.take_warnings()
            .await
            .iter()
            .any(|w| w.contains("teleport"))
    );
}

/// A protocol 3 adapter starts under a protocol 3 manifest, and the host advertises 3.
#[tokio::test]
async fn a_protocol_3_adapter_says_hello_under_its_manifest() {
    let (t, mut spec) = setup("ok");
    std::fs::write(t.path().join("protocol"), "3").unwrap();
    let e = Supervisor::new(spec.clone(), fast(), none())
        .hello()
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("protocol"), "{e:#}");
    spec.manifest =
        Manifest::parse(&TEST_MANIFEST.replace("protocol = 2", "protocol = 3")).unwrap();
    let hello = Supervisor::new(spec, fast(), none()).hello().await.unwrap();
    assert_eq!(hello.protocol, 3);
    let sent: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(t.path().join("hello-params.json")).unwrap())
            .unwrap();
    assert_eq!(sent["protocol"], 3);
}

#[tokio::test]
async fn minimal_environment() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    let keys = s.call("env", json!({})).await.unwrap();
    for k in keys.as_array().unwrap() {
        assert!(
            ["PATH", "HOME", "LANG"].contains(&k.as_str().unwrap()),
            "leaked {k}"
        );
    }
}

#[tokio::test]
async fn calls_through_the_supervisor_do_not_wait_for_each_other() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    s.hello().await.unwrap();
    let start = Instant::now();
    let (_, fast_done) = tokio::join!(s.call("sleep", json!({"ms": 600})), async {
        s.call("env", json!({})).await.unwrap();
        start.elapsed()
    });
    assert!(fast_done < Duration::from_millis(400), "{fast_done:?}");
}

#[tokio::test]
async fn a_timeout_keeps_the_adapter_and_three_in_a_row_restart_it() {
    let (t, spec) = setup("ok");
    let mut timeouts = fast();
    timeouts.call = Duration::from_millis(100);
    let s = Supervisor::new(spec, timeouts, none());
    s.hello().await.unwrap();
    let first = pid(&t);
    let sleep = || s.call("sleep", json!({"ms": 300}));
    assert!(
        sleep()
            .await
            .unwrap_err()
            .downcast_ref::<TimedOut>()
            .is_some()
    );
    assert!(sleep().await.is_err());
    s.call("env", json!({})).await.unwrap();
    assert!(sleep().await.is_err() && sleep().await.is_err());
    assert!(
        s.running().await && pid(&t) == first,
        "a reply in between resets the count"
    );
    assert!(sleep().await.is_err());
    assert!(!s.running().await, "the third timeout in a row restarts it");
    wait_for_pid_gone(first).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.call("env", json!({})).await.unwrap();
    assert_ne!(pid(&t), first);
}

#[tokio::test]
async fn library_list_has_its_own_timeout() {
    let (_t, spec) = setup("slow");
    let mut timeouts = fast();
    timeouts.library = Duration::from_millis(200);
    let s = Supervisor::new(spec, timeouts, none());
    s.hello().await.unwrap();
    let start = Instant::now();
    let e = s.call("library.list", json!({})).await.unwrap_err();
    assert!(e.downcast_ref::<TimedOut>().is_some(), "{e:#}");
    assert!(
        format!("{e:#}").contains("library.list"),
        "the context names the method: {e:#}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert!(s.running().await, "one timeout keeps the adapter");
}

#[tokio::test]
async fn an_error_reply_does_not_restart() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    assert!(s.call("nope", json!({})).await.is_err());
    assert!(s.running().await);
    assert!(s.call("page.describe", json!({})).await.is_ok());
}

#[tokio::test]
async fn crash_restarts_after_backoff() {
    let (t, spec) = setup("crash");
    let s = Supervisor::new(spec, fast(), none());
    assert!(s.call("library.list", json!({})).await.is_err());
    assert!(!s.running().await);
    let early = s.call("library.list", json!({})).await.unwrap_err();
    assert!(format!("{early:#}").contains("restarting"), "{early:#}");
    std::fs::write(t.path().join("mode"), "ok").unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(s.call("library.list", json!({})).await.is_ok());
    assert!(s.last_error().await.is_none());
}

#[tokio::test]
async fn idle_reap_waits_for_calls_and_holds() {
    let (_t, spec) = setup("ok");
    let mut timeouts = fast();
    timeouts.idle = Duration::ZERO;
    let s = Arc::new(Supervisor::new(spec, timeouts, none()));
    s.hello().await.unwrap();
    let call = {
        let s = s.clone();
        tokio::spawn(async move { s.call("sleep", json!({"ms": 300})).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.reap_idle().await;
    assert!(s.running().await, "never while a call is in flight");
    call.await.unwrap().unwrap();
    let hold = s.hold();
    s.reap_idle().await;
    assert!(s.running().await, "never while a hold lives");
    drop(hold);
    s.reap_idle().await;
    assert!(!s.running().await);
}

#[tokio::test]
async fn stop_ends_calls_in_flight() {
    let (t, spec) = setup("ok");
    let s = Arc::new(Supervisor::new(spec, fast(), none()));
    s.hello().await.unwrap();
    let first = pid(&t);
    let call = {
        let s = s.clone();
        tokio::spawn(async move { s.call("sleep", json!({"ms": 1900})).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let start = Instant::now();
    s.stop().await;
    assert!(call.await.unwrap().is_err());
    assert!(start.elapsed() < Duration::from_millis(500));
    wait_for_pid_gone(first).await;
}

#[tokio::test]
async fn subscribers_survive_a_restart() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    let mut rx = s.subscribe();
    s.call("emit", json!({"event": {"method": "page.changed"}}))
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap(),
        Event::PageChanged { game: None }
    );
    s.stop().await;
    s.call("emit", json!({"event": {"method": "library.changed"}}))
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap(),
        Event::LibraryChanged { games: None }
    );
}

#[test]
fn blocking_hello_for_the_installer() {
    let (_t, spec) = setup("ok");
    assert_eq!(
        hello_blocking(&spec, Duration::from_secs(2))
            .unwrap()
            .version,
        "0.1.0"
    );
    let (_t2, spec) = setup("bad-protocol");
    assert!(hello_blocking(&spec, Duration::from_secs(2)).is_err());
}

#[test]
fn blocking_hello_kills_a_hanging_adapter() {
    let (t, spec) = setup("hello-hang");
    let start = std::thread::spawn({
        let spec = spec.clone();
        move || hello_blocking(&spec, Duration::from_millis(300))
    });
    let pid = loop {
        if let Ok(s) = std::fs::read_to_string(t.path().join("pid"))
            && let Ok(pid) = s.trim().parse::<u32>()
        {
            break pid;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        start.join().unwrap().is_err(),
        "hello never answered, must time out"
    );
    // hello_blocking() has already returned, so the kill-and-wait in its
    // guard has already run; the process must be gone, not just dying.
    assert!(pid_is_gone(pid), "adapter pid {pid} should be gone");
}

#[tokio::test]
async fn values_round_trip_through_the_supervisor() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    let set = s
        .call(
            "values.set",
            json!({"scope": "machine", "values": {"folders": ["/roms"]}}),
        )
        .await
        .unwrap();
    assert_eq!(set["values"]["folders"], json!(["/roms"]));
    let get = s
        .call("values.get", json!({"scope": "machine"}))
        .await
        .unwrap();
    assert_eq!(get["values"]["folders"], json!(["/roms"]));
}

#[tokio::test]
async fn the_reference_adapter_rejects_values_its_page_does_not_hold() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    assert!(
        s.call(
            "values.set",
            json!({"scope": "machine", "values": {"folders": "/roms"}})
        )
        .await
        .is_err()
    );
    assert!(
        s.call(
            "values.set",
            json!({"scope": "machine", "values": {"speed": 9}})
        )
        .await
        .is_err()
    );
    let get = s
        .call("values.get", json!({"scope": "machine"}))
        .await
        .unwrap();
    assert!(get["values"].get("folders").is_none());
}

#[tokio::test]
async fn replies_for_ids_nobody_waits_for_are_dropped() {
    for mode in ["stale-reply", "ahead-reply"] {
        let (_t, spec) = setup(mode);
        let (a, _rx) = adapter(&spec);
        let r = a
            .call("page.describe", json!({"game": "a"}), T)
            .await
            .unwrap();
        assert!(
            !r["sections"].as_array().unwrap().is_empty(),
            "{mode}: the real reply"
        );
        assert!(
            a.take_warnings()
                .iter()
                .any(|w| w.contains("no call waits")),
            "{mode}"
        );
    }
}

#[tokio::test]
async fn calls_run_side_by_side_and_answer_out_of_order() {
    let (_t, spec) = setup("ok");
    let (a, _rx) = adapter(&spec);
    let start = Instant::now();
    let (slow, fast) = tokio::join!(a.call("sleep", json!({"ms": 600}), T), async {
        let r = a.call("env", json!({}), T).await;
        (r, start.elapsed())
    });
    assert!(slow.is_ok() && fast.0.is_ok());
    assert!(
        fast.1 < Duration::from_millis(400),
        "env waited for sleep: {:?}",
        fast.1
    );
}

#[tokio::test]
async fn a_timeout_fails_only_that_call() {
    let (_t, spec) = setup("ok");
    let (a, _rx) = adapter(&spec);
    let e = a
        .call("sleep", json!({"ms": 400}), Duration::from_millis(100))
        .await
        .unwrap_err();
    assert!(e.downcast_ref::<TimedOut>().is_some(), "{e:#}");
    assert!(a.alive());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(a.call("env", json!({}), T).await.is_ok());
    assert!(
        a.take_warnings()
            .iter()
            .any(|w| w.contains("no call waits"))
    );
}

#[tokio::test]
async fn at_most_32_calls_are_in_flight_and_a_dropped_call_frees_its_slot() {
    let (_t, spec) = setup("ok");
    let (a, _rx) = adapter(&spec);
    let held: Vec<_> = (0..MAX_IN_FLIGHT)
        .map(|_| {
            let a = a.clone();
            tokio::spawn(async move { a.call("sleep", json!({"ms": 500}), T).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let e = a.call("env", json!({}), T).await.unwrap_err();
    assert!(e.downcast_ref::<Busy>().is_some(), "{e:#}");
    for h in held {
        h.abort();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        a.call("env", json!({}), T).await.is_ok(),
        "aborted calls must free their slots before their replies arrive"
    );
}

#[tokio::test]
async fn a_cancelled_large_call_never_cuts_a_frame() {
    let (_t, spec) = setup("ok");
    let (a, _rx) = adapter(&spec);
    let pad = "x".repeat(900 * 1024);
    let _ = a
        .call("env", json!({"pad": pad}), Duration::from_micros(1))
        .await;
    assert!(a.call("env", json!({}), T).await.is_ok());
    assert!(a.alive());
}

#[tokio::test]
async fn events_arrive_typed_also_from_an_idle_adapter() {
    let (_t, spec) = setup("ok");
    let (a, mut rx) = adapter(&spec);
    a.call(
        "emit",
        json!({"event": {"method": "library.changed", "params": {"games": ["a"]}}}),
        T,
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap(),
        Event::LibraryChanged {
            games: Some(vec!["a".into()])
        }
    );
    a.call(
        "emit",
        json!({"event": {"method": "page.changed"}, "delay_ms": 200}),
        T,
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap(),
        Event::PageChanged { game: None }
    );
    for bad in [
        json!({"method": "teleport.now"}),
        json!({"method": "settings.changed", "params": {"scope": "device"}}),
        json!({"method": "teleport.now"}),
    ] {
        a.call("emit", json!({"event": bad}), T).await.unwrap();
    }
    a.call(
        "emit",
        json!({"event": {"method": "settings.changed", "params": {"scope": "machine"}}}),
        T,
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap(),
        Event::SettingsChanged {
            scope: mygs_page::Scope::Machine,
            game: None
        }
    );
    assert_eq!(a.take_warnings().len(), 2, "one warning per method name");
}

#[tokio::test]
async fn an_event_flood_never_blocks_replies() {
    let (_t, spec) = setup("ok");
    let (a, mut rx) = adapter(&spec);
    a.call(
        "emit",
        json!({"event": {"method": "page.changed"}, "repeat": 300}),
        T,
    )
    .await
    .unwrap();
    assert!(a.call("env", json!({}), T).await.is_ok());
    assert!(matches!(
        tokio::time::timeout(T, rx.recv()).await.unwrap(),
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
    ));
}

#[tokio::test]
async fn end_of_stream_fails_every_pending_call() {
    let (_t, spec) = setup("crash");
    let (a, _rx) = adapter(&spec);
    let (sleeping, crashed) = tokio::join!(a.call("sleep", json!({"ms": 1500}), T), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        a.call("library.list", json!({}), T).await
    });
    let e = sleeping.unwrap_err();
    assert!(
        e.downcast_ref::<TimedOut>().is_none(),
        "failed at once, not by timeout: {e:#}"
    );
    assert!(crashed.is_err() && !a.alive());
}

#[tokio::test]
async fn kill_stops_the_process_group_now() {
    let (t, spec) = setup("ok");
    let (a, _rx) = adapter(&spec);
    a.call("env", json!({}), T).await.unwrap();
    let pid: u32 = std::fs::read_to_string(t.path().join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pending = {
        let a = a.clone();
        tokio::spawn(async move { a.call("sleep", json!({"ms": 1500}), T).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    a.kill();
    assert!(pending.await.unwrap().is_err());
    wait_for_pid_gone(pid).await;
}

#[tokio::test]
async fn an_adapter_can_store_and_read_a_secret_through_the_host() {
    let (_t, spec) = setup("ok");
    let host = Arc::new(MapHost::default());
    let s = Supervisor::new(spec, fast(), host.clone());
    let set = json!({"method": "secret.set", "params": {"key": "token", "value": "abc"}});
    assert_eq!(s.call("host.call", set).await.unwrap(), json!({}));
    let get = json!({"method": "secret.get", "params": {"key": "token"}});
    assert_eq!(
        s.call("host.call", get).await.unwrap(),
        json!({"value": "abc"})
    );
    assert_eq!(
        host.0
            .lock()
            .unwrap()
            .get(&("testemu".into(), "token".into())),
        Some(&"abc".to_string()),
        "scoped to the manifest's extension id"
    );
    let e = s
        .call("host.call", json!({"method": "nope", "params": {}}))
        .await
        .unwrap_err();
    let e = e
        .downcast_ref::<AdapterError>()
        .expect("the refusal reaches the adapter");
    assert!(e.message.contains("invalid-request"), "{}", e.message);
    assert!(s.running().await);
}

#[tokio::test]
async fn a_host_without_host_calls_refuses_them() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    let get = json!({"method": "secret.get", "params": {"key": "token"}});
    let e = s.call("host.call", get).await.unwrap_err();
    let e = e.downcast_ref::<AdapterError>().unwrap();
    assert!(e.message.contains("unsupported"), "{}", e.message);
}

#[tokio::test]
async fn a_host_call_never_reaches_the_environment() {
    let (_t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), Arc::new(MapHost::default()));
    let set = json!({"method": "secret.set", "params": {"key": "token", "value": "s3cr3t"}});
    s.call("host.call", set).await.unwrap();
    let keys = s.call("env", json!({})).await.unwrap();
    for k in keys.as_array().unwrap() {
        assert!(
            ["PATH", "HOME", "LANG"].contains(&k.as_str().unwrap()),
            "unexpected {k}"
        );
    }
}

fn starts(t: &tempfile::TempDir) -> usize {
    std::fs::read_to_string(t.path().join("starts"))
        .unwrap_or_default()
        .lines()
        .count()
}

#[tokio::test]
async fn a_read_is_retried_once_after_a_crash() {
    let (t, spec) = setup("crash-once");
    let s = Supervisor::new(spec, fast(), none());
    let games = s.call("library.list", json!({})).await.unwrap();
    assert!(games["games"].is_array());
    assert_eq!(starts(&t), 2, "one restart");
    assert!(s.running().await);
}

/// Until the adapter is busy with `ask.describe` and answers nothing else.
async fn holding(t: &tempfile::TempDir) {
    let seen = async {
        while !t.path().join("holding").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let limit = Duration::from_secs(60);
    tokio::time::timeout(limit, seen).await.expect("holding");
}

/// The same when the adapter crashes in another call, whichever of the two notices it first: a
/// call that is not awaited yet notices nothing.
#[tokio::test]
async fn a_read_behind_a_crashing_call_is_answered() {
    for read_first in [false, true] {
        let (t, spec) = setup("asks-crash");
        let later = t.path().join("crash-later");
        std::fs::write(&later, b"").unwrap();
        let s = Supervisor::new(spec, fast(), none());
        s.hello().await.unwrap();
        let long = Some(Duration::from_secs(20));
        let mut ask = std::pin::pin!(s.call_within("ask.describe", json!({}), long));
        let mut read = std::pin::pin!(s.call_within("library.list", json!({}), long));
        tokio::select! {
            asked = &mut ask => panic!("{asked:?}"),
            () = holding(&t) => {}
        }
        tokio::select! {
            read = &mut read => panic!("{read:?}"),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        std::fs::remove_file(later).unwrap();
        let games = if read_first {
            let games = read.await;
            assert!(ask.await.is_err());
            games
        } else {
            assert!(ask.await.is_err());
            s.forgive(false).await;
            read.await
        };
        assert!(games.is_ok(), "read first: {read_first}: {games:?}");
        assert_eq!(starts(&t), 2);
    }
}

/// A call that may change something is never sent twice, so its adapter stays.
#[tokio::test]
async fn a_stuck_adapter_stays_while_a_change_waits_behind_it() {
    let (t, spec) = setup("asks-silent");
    let s = Arc::new(Supervisor::new(spec, fast(), none()));
    let long = Some(Duration::from_secs(20));
    let ask = || s.call_within("ask.describe", json!({}), Some(Duration::from_millis(500)));
    let _own = s.hold();
    s.hello().await.unwrap();
    assert!(ask().await.unwrap_err().is::<TimedOut>());
    holding(&t).await;
    let write = {
        let s = s.clone();
        tokio::spawn(async move { s.call_within("values.set", json!({}), long).await })
    };
    tokio::task::yield_now().await;
    s.forgive(true).await;
    assert_eq!(starts(&t), 1, "a change is under way");
    assert!(!write.is_finished());
    write.abort();
    let _ = write.await;
}

/// An adapter stuck in a call nobody waits for is replaced, and a read behind that call is
/// answered by the next one. While a game or a job holds the adapter, it stays.
#[tokio::test]
async fn a_stuck_adapter_gives_way_and_the_read_behind_it_is_answered() {
    let (t, spec) = setup("asks-silent");
    let s = Arc::new(Supervisor::new(spec, fast(), none()));
    let long = Some(Duration::from_secs(20));
    let ask = || s.call_within("ask.describe", json!({}), Some(Duration::from_millis(500)));
    let own = s.hold();
    s.hello().await.unwrap();

    let game = s.hold();
    assert!(ask().await.unwrap_err().is::<TimedOut>());
    s.forgive(true).await;
    assert_eq!(starts(&t), 1, "in use");
    drop(game);

    let read = {
        let s = s.clone();
        tokio::spawn(async move { s.call_within("library.list", json!({}), long).await })
    };
    assert!(ask().await.unwrap_err().is::<TimedOut>());
    s.forgive(true).await;
    let games = read.await.unwrap().unwrap();
    assert!(games["games"].is_array());
    assert_eq!(starts(&t), 2);
    drop(own);
}

/// The same when a process the adapter left behind keeps its output open: the read is asked
/// again at once, not when its own time is over.
#[tokio::test]
async fn a_read_behind_a_stopped_adapter_does_not_wait_for_its_output_to_close() {
    let (t, spec) = setup("asks-silent");
    std::fs::write(t.path().join("leave-behind"), b"").unwrap();
    let s = Supervisor::new(spec, fast(), none());
    s.hello().await.unwrap();
    let ask = async {
        let limit = Some(Duration::from_millis(500));
        let asked = s.call_within("ask.describe", json!({}), limit).await;
        assert!(asked.unwrap_err().is::<TimedOut>());
        // On a slow disk it may get there only now; stopped earlier, it leaves nothing behind.
        holding(&t).await;
        s.forgive(true).await;
    };
    let read = async {
        holding(&t).await;
        s.call("library.list", json!({})).await
    };
    let ((), games) = tokio::join!(ask, read);
    assert!(games.is_ok(), "{games:?}");
    assert_eq!(starts(&t), 2);
}

#[tokio::test]
async fn a_job_plan_is_not_retried_after_a_crash() {
    let (t, spec) = setup("crash-once");
    let s = Supervisor::new(spec, fast(), none());
    let e = s.call("job.plan", json!({})).await.unwrap_err();
    assert!(
        e.downcast_ref::<AdapterError>().is_none(),
        "the crash, not a reply: {e:#}"
    );
    assert_eq!(starts(&t), 1, "no restart for a job");
    assert!(!s.running().await);
}

#[tokio::test]
async fn a_second_crash_backs_off_as_before() {
    let (t, spec) = setup("crash");
    let s = Supervisor::new(spec, fast(), none());
    assert!(s.call("library.list", json!({})).await.is_err());
    assert_eq!(starts(&t), 2, "the read was retried once, then gave up");
    let early = s.call("library.list", json!({})).await.unwrap_err();
    assert!(format!("{early:#}").contains("restarting"), "{early:#}");
    assert_eq!(starts(&t), 2, "no start inside the backoff");
}

#[tokio::test]
async fn an_adapter_that_died_while_idle_is_restarted_at_once() {
    let (t, spec) = setup("ok");
    let s = Supervisor::new(spec, fast(), none());
    s.hello().await.unwrap();
    let first = pid(&t);
    std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    wait_for_pid_gone(first).await;
    let games = s.call("library.list", json!({})).await.unwrap();
    assert!(games["games"].is_array());
    assert_eq!(starts(&t), 2, "one restart, no backoff");
}

/// A `hello` that does not fit the manifest fails the same way each time without starting the
/// adapter again (no restart loop) until `stop`, which an install, repair or rollback calls.
#[tokio::test]
async fn an_adapter_whose_hello_does_not_fit_the_manifest_is_not_restarted_until_stop() {
    let (t, mut spec) = setup("ok");
    spec.manifest = Manifest::parse(&TEST_MANIFEST.replace("0.1.0", "0.2.0")).unwrap();
    let s = Supervisor::new(spec, fast(), none());
    let first = format!("{:#}", s.hello().await.unwrap_err());
    assert!(
        first.contains("does not match the manifest version"),
        "{first}"
    );
    let started = t.path().join("hello-params.json");
    std::fs::remove_file(&started).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await; // past the 50 ms backoff
    for _ in 0..3 {
        assert_eq!(format!("{:#}", s.hello().await.unwrap_err()), first);
    }
    assert!(!started.exists(), "the adapter was started again");
    s.stop().await;
    std::fs::write(t.path().join("version"), "0.2.0").unwrap();
    assert_eq!(s.hello().await.unwrap().version, "0.2.0");
}
