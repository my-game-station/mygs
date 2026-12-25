//! The trusted group's actions: forwarded to the control socket as they are; the old pairing,
//! trust and saved-host actions are gone; this device's key never reaches the app.
use super::*;
use crate::bridge::group;

pub(super) fn isolated_runtime() -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    PathBuf,
) {
    let env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
    }
    (env, dir, runtime)
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn group_actions_reach_the_control_socket() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(
        &runtime,
        |request| json!({"ok": true, "kind": request["type"]}),
    );
    let payload = |op: &str| match op {
        "group.ask" | "group.invite" => json!({"device": "ab"}),
        "group.cancel" => json!({"request": "r1"}),
        "group.decide" => json!({"request": "r1", "pick": 42, "group_name": "Home"}),
        "group.remove" => json!({"device": "ab"}),
        "group.rename" | "device.rename" => json!({"name": "Den"}),
        _ => json!({}),
    };
    for op in group::ACTIONS {
        assert!(crate::ACTIONS.contains(op), "{op}");
        let reply = dispatch((*op).into(), payload(op)).await;
        assert_eq!(reply, Ok(json!({"ok": true, "kind": op})), "{op}");
    }
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), group::ACTIONS.len(), "{requests:?}");
    for (op, request) in group::ACTIONS.iter().zip(requests) {
        let mut expected = payload(op);
        expected["type"] = json!(op);
        assert_eq!(request, expected);
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn old_trust_actions_are_refused() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(&runtime, |_| json!({"ok": true}));
    for op in [
        "trust.sync",
        "peers.list",
        "peers.remove",
        "profiles.list",
        "profiles.rename",
        "my-devices.status",
        "my-devices.join.request",
        "pairing.password.set",
        "pairing.password.connect",
        "pairing.request.start",
        "discovery",
        // The bridge's own: never from the app.
        "group.device-key",
        "group.peer",
        "group.sync",
        "group.reported",
    ] {
        assert!(!crate::ACTIONS.contains(&op), "{op}");
        assert!(dispatch(op.into(), json!({})).await.is_err(), "{op}");
        assert!(!allowed_control(op), "{op}");
        let through = dispatch("control".into(), json!({"type": op})).await;
        assert!(through.is_err(), "{op}");
    }
    for old in ["devices.list", "pairing.approve", "pair-ticket", "unpair"] {
        assert!(!allowed_control(old), "{old}");
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn device_key_is_never_in_a_reply_or_log() {
    let (_env, _dir, runtime) = isolated_runtime();
    let me = mss_transport::ServerIdentity::generate().unwrap();
    let hex = mss_transport::cursor::hex;
    let (certificate, key) = (hex(me.certificate_der()), hex(me.private_key_der()));
    let seen = {
        let (certificate, key) = (certificate.clone(), key.clone());
        stub_host(&runtime, move |request| match request["type"].as_str() {
            Some("group.device-key") => json!({"certificate": certificate, "key": key}),
            Some("group.status") => json!({
                "me": {"id": "me", "name": "Den", "kind": "computer"},
                "group": {"id": "g", "name": "Home", "members": [
                    {"id": "me", "name": "Den", "kind": "computer", "online": true, "this": true},
                    {"id": "ab", "name": "Office", "kind": "computer", "online": false, "this": false},
                ]},
                "incoming": [], "outgoing": null, "offline": false,
            }),
            _ => json!({"ok": false, "error": "not-member"}),
        })
    };
    // The key slot is process-wide: start from nothing, whatever ran before.
    group::forget_key();
    let held = group::device_key().await.unwrap();
    assert_eq!(held.fingerprint(), me.fingerprint());
    let status = dispatch("group.status".into(), json!({})).await.unwrap();
    // A member this host does not know: the refusal carries the code, not the key.
    let refused = dispatch_typed(
        "status".into(),
        json!({"hostId": "0000000000000000000000000000000000000000000000000000000000000000"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        group::members().await,
        Some(vec![json!({"id": "ab", "name": "Office"})])
    );
    let key_body = &key[key.len() - 64..];
    for text in [status.to_string(), refused.to_string()] {
        assert!(!text.contains(key_body), "{text}");
    }
    // The key went one way: nothing the bridge sent back to the host carries it.
    for request in seen.lock().unwrap().iter() {
        assert!(!request.to_string().contains(key_body), "{request}");
    }
    // Only `myclient`'s stdin gets it.
    let keys = group::receiver_bootstrap(b"peer", None).await.unwrap();
    let keys: Value = serde_json::from_slice(&keys).unwrap();
    assert_eq!(keys["identity"]["key"], key);
    assert_eq!(keys["certificate"], hex(b"peer"));
}

/// A host that does not answer is not a group without other members.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_members_are_unknown_while_the_host_is_down() {
    let (_env, _dir, _runtime) = isolated_runtime();
    assert_eq!(group::members().await, None);
}

/// Leaving gives this device a new key (the host rekeys): the next member connection fetches it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn leave_drops_the_cached_device_key() {
    let (_env, _dir, runtime) = isolated_runtime();
    let keys = [
        mss_transport::ServerIdentity::generate().unwrap(),
        mss_transport::ServerIdentity::generate().unwrap(),
    ];
    let hex = mss_transport::cursor::hex;
    let served: Vec<Value> = keys
        .iter()
        .map(|k| json!({"certificate": hex(k.certificate_der()), "key": hex(k.private_key_der())}))
        .collect();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("group.device-key") => {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            served[n.min(1)].clone()
        }
        _ => json!({"ok": true}),
    });
    group::forget_key();
    assert_eq!(
        group::device_key().await.unwrap().fingerprint(),
        keys[0].fingerprint()
    );
    // Cached: no second fetch.
    assert_eq!(
        group::device_key().await.unwrap().fingerprint(),
        keys[0].fingerprint()
    );
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    dispatch("group.leave".into(), json!({})).await.unwrap();
    assert_eq!(
        group::device_key().await.unwrap().fingerprint(),
        keys[1].fingerprint()
    );
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
}
