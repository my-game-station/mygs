//! The extension store and source ops: admitted for this device's own app, forwarded field by
//! field, and refused for a saved host.
use super::group::isolated_runtime;
use super::*;

type Op = (&'static str, fn() -> Value);
const OPS: &[Op] = &[
    ("extensions.sources.list", || json!({})),
    (
        "extensions.sources.add",
        || json!({"url": "https://a.example/s"}),
    ),
    ("extensions.sources.accept", || json!({"source": "ab12"})),
    (
        "extensions.sources.enable",
        || json!({"source": "mygs-extensions", "enabled": false}),
    ),
    (
        "extensions.sources.remove",
        || json!({"source": "ab12", "confirm": true}),
    ),
    ("extensions.sources.refresh", || json!({"source": "ab12"})),
    ("extensions.store.list", || json!({})),
    (
        "extensions.store.choose",
        || json!({"repository": "github.com/o/r", "source": "ab12"}),
    ),
    (
        "extensions.store.inspect",
        || json!({"repository": "github.com/o/r"}),
    ),
    (
        "extensions.store.image",
        || json!({"repository": "github.com/o/r", "which": "icon"}),
    ),
    (
        "extensions.store.about",
        || json!({"repository": "github.com/o/r"}),
    ),
];

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn store_and_source_ops_are_admitted() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(
        &runtime,
        |request| json!({"ok": true, "kind": request["type"]}),
    );
    for (op, payload) in OPS {
        assert!(crate::ACTIONS.contains(op), "{op}");
        let reply = dispatch((*op).into(), payload()).await;
        assert_eq!(reply, Ok(json!({"ok": true, "kind": op})), "{op}");
        let mut remote = payload();
        remote["hostId"] = json!("saved");
        assert!(dispatch((*op).into(), remote).await.is_err(), "{op}");
    }
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), OPS.len(), "{requests:?}");
    for ((op, payload), request) in OPS.iter().zip(requests) {
        let mut expected = payload();
        expected["type"] = json!(op);
        assert_eq!(request, expected);
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_store_install_passes_its_entry_on() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(&runtime, |_| json!({"ok": true}));
    let store = json!({"source": "ab12", "repository": "github.com/o/r"});
    let payload = json!({"url": "https://github.com/o/r", "commit": "abc", "confirmRunsAsUser": true, "store": store});
    dispatch("extensions.install".into(), payload)
        .await
        .unwrap();
    let request = seen.lock().unwrap()[0].clone();
    assert_eq!(request["store"], store);
    let bad = json!({"url": "https://github.com/o/r", "commit": "abc", "confirmRunsAsUser": true, "store": "x"});
    assert!(dispatch("extensions.install".into(), bad).await.is_err());
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn enable_needs_a_boolean_before_the_host_is_asked() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(&runtime, |_| json!({"ok": true}));
    for payload in [
        json!({"source": "mygs-extensions"}),
        json!({"source": "mygs-extensions", "enabled": "false"}),
    ] {
        let reply = dispatch("extensions.sources.enable".into(), payload).await;
        assert!(reply.is_err(), "{reply:?}");
    }
    assert!(seen.lock().unwrap().is_empty());
}

/// The changes of a recomp's release reach the app whole, and its yes reaches the host.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_changed_recomp_is_asked_about_and_accepted() {
    let (_env, _dir, runtime) = isolated_runtime();
    let hash = "a".repeat(64);
    let changes = json!({"file": hash, "more": 2, "settings": 3, "items": [
        {"kind": "programs", "step": "setup", "label": null, "old": "a.sh", "new": "b.sh", "cut": false,
            "setting": null, "option": null},
        {"kind": "setting", "step": null, "label": "View", "old": null, "new": "id: view", "cut": true,
            "setting": 1, "option": null},
    ]});
    let refused = json!({"ok": false, "code": "recomp-file-changed",
        "error": "recomp-file-changed", "changes": changes});
    let reply = refused.clone();
    let seen = stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("extensions.install") => reply.clone(),
        _ => json!({"ok": true}),
    });
    let mut install = json!({"url": "https://github.com/o/r", "commit": "abc",
        "confirmRunsAsUser": true});
    let answer = dispatch("extensions.install".into(), install.clone()).await;
    assert_eq!(answer, Ok(refused.clone()));
    install["accept_file"] = json!(hash);
    let answer = dispatch("extensions.install".into(), install).await;
    assert_eq!(answer, Ok(refused));
    let resume = json!({"id": "job", "accept_file": hash});
    dispatch("jobs.resume".into(), resume.clone())
        .await
        .unwrap();
    let requests = seen.lock().unwrap().clone();
    assert!(requests[0].get("accept_file").is_none());
    assert_eq!(requests[1]["accept_file"], json!(hash));
    assert_eq!(requests[2]["accept_file"], json!(hash));
    // Never for a job of another device.
    let mut remote = resume;
    remote["hostId"] = json!("saved");
    assert!(dispatch("jobs.resume".into(), remote).await.is_err());
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// One refusal of each family as the host writes it reaches the app whole.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_refusal_with_a_text_code_is_a_normal_reply_with_all_its_fields() {
    let (_env, _dir, runtime) = isolated_runtime();
    let refused = |code: &str| json!({"ok": false, "code": code, "error": code});
    let installed = json!({"ok": false, "code": "source-has-installed",
        "error": "source-has-installed", "installed": [{"id": "recomp-a", "name": "A"}]});
    let typed = json!({"ok": false, "message": "raw",
        "error": {"category": "conflict", "code": "recomp-files-kept", "message": "raw"}});
    let page = json!({"ok": false, "error": "value-invalid"});
    let replies = json!({
        "extensions.sources.add": refused("source-exists"),
        "extensions.sources.remove": installed,
        "extensions.store.choose": refused("source-unknown"),
        "extensions.store.inspect": typed,
        "extensions.install": refused("store-id-mismatch"),
        "settings.page.set": page,
        "extensions.list": refused("busy"),
    });
    let answers = replies.clone();
    stub_host(&runtime, move |request| {
        answers[request["type"].as_str().unwrap()].clone()
    });
    let call = |op: &str, payload: Value| dispatch_typed(op.to_owned(), payload);
    let source = json!({"source": "ab12"});
    let item = json!({"repository": "github.com/o/r", "source": "ab12"});
    let install = json!({"url": "https://github.com/o/r", "commit": "a".repeat(40),
        "confirmRunsAsUser": true});
    for (op, payload) in [
        (
            "extensions.sources.add",
            json!({"url": "https://a.example/s"}),
        ),
        ("extensions.sources.remove", source),
        ("extensions.store.choose", item.clone()),
        ("extensions.install", install),
        ("settings.page.set", json!({"page": "hosting"})),
    ] {
        assert_eq!(call(op, payload).await, Ok(replies[op].clone()), "{op}");
    }
    let error = call("extensions.store.inspect", item).await.unwrap_err();
    assert_eq!(
        error["code"], "recomp-files-kept",
        "a typed refusal stays one"
    );
    assert!(
        call("extensions.list", json!({})).await.is_err(),
        "other ops"
    );
}

/// The app's fields for test releases reach the host as sent, and a missing one stays out.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_release_that_was_shown_is_passed_on() {
    let (_env, _dir, runtime) = isolated_runtime();
    let seen = stub_host(&runtime, |_| json!({"ok": true}));
    let url = "https://github.com/o/r";
    let cases = [
        (
            "extensions.inspect",
            json!({"url": url}),
            json!({"testReleases": true}),
            json!({"test_releases": true}),
        ),
        (
            "extensions.store.inspect",
            json!({"repository": "github.com/o/r"}),
            json!({"testReleases": true}),
            json!({"test_releases": true}),
        ),
        (
            "extensions.inspect",
            json!({"id": "kytyps5"}),
            json!({"tag": "v1"}),
            json!({"tag": "v1"}),
        ),
        (
            "extensions.install",
            json!({"url": url, "confirmRunsAsUser": true}),
            json!({"agreed": {"tag": "v1", "file": null}}),
            json!({"agreed": {"tag": "v1", "file": null}}),
        ),
        (
            "extensions.install_release",
            json!({"url": url, "tag": "v1", "confirmRunsAsUser": true}),
            json!({"agreed": {"tag": "v1"}}),
            json!({"agreed": {"tag": "v1"}}),
        ),
    ];
    for (op, payload, fields, expected) in cases {
        dispatch(op.into(), payload.clone()).await.unwrap();
        let plain = seen.lock().unwrap().last().unwrap().clone();
        for key in expected.as_object().unwrap().keys() {
            assert!(plain.get(key).is_none(), "{op}: {plain}");
        }
        let mut payload = payload;
        let fields = fields.as_object().unwrap().clone();
        payload.as_object_mut().unwrap().extend(fields);
        dispatch(op.into(), payload).await.unwrap();
        let mut wanted = plain;
        let expected = expected.as_object().unwrap().clone();
        wanted.as_object_mut().unwrap().extend(expected);
        assert_eq!(*seen.lock().unwrap().last().unwrap(), wanted);
    }
}
