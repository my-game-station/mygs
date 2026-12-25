//! The owned host process: its binary, environment, emulator operations, start, stop and logs.
use super::*;

#[test]
fn host_spawn_env_is_the_fixed_list() {
    let home = tempfile::tempdir().unwrap();
    let env = host_spawn_env(home.path());
    let names: Vec<_> = env.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        [
            "__NV_PRIME_RENDER_OFFLOAD",
            "__VK_LAYER_NV_optimus",
            "XDG_CACHE_HOME",
            "__GL_SHADER_DISK_CACHE_PATH",
            "CUDA_CACHE_PATH",
            "MESA_SHADER_CACHE_DIR"
        ]
    );
    assert!(!names.contains(&"MYGS_PROFILE_DIR"));
}
#[test]
fn host_binary_prefers_the_override_then_the_app_then_the_install() {
    let dir = tempfile::tempdir().unwrap();
    let (app, home) = (dir.path().join("app"), dir.path().join("home"));
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(home.join(".local/opt/mygs/libexec")).unwrap();
    assert!(host_binary(&app, &home, None).is_err());
    let installed = home.join(".local/opt/mygs/libexec/myhost");
    std::fs::write(&installed, b"").unwrap();
    // A file without the executable bit is not a host binary.
    assert!(host_binary(&app, &home, None).is_err());
    make_executable(&installed);
    assert_eq!(host_binary(&app, &home, None).unwrap(), installed);
    let packaged = app.join("libexec/myhost");
    std::fs::create_dir_all(packaged.parent().unwrap()).unwrap();
    std::fs::write(&packaged, b"").unwrap();
    make_executable(&packaged);
    assert_eq!(host_binary(&app, &home, None).unwrap(), packaged);
    let beside = app.join("myhost");
    std::fs::write(&beside, b"").unwrap();
    make_executable(&beside);
    assert_eq!(host_binary(&app, &home, None).unwrap(), beside);
    let explicit = dir.path().join("custom");
    std::fs::write(&explicit, b"").unwrap();
    assert!(
        host_binary(&app, &home, Some(explicit.clone())).is_err(),
        "not executable"
    );
    make_executable(&explicit);
    assert_eq!(
        host_binary(&app, &home, Some(explicit.clone())).unwrap(),
        explicit
    );
    assert!(host_binary(&app, &home, Some("relative".into())).is_err());
    assert!(host_binary(&app, &home, Some(dir.path().join("missing"))).is_err());
}
// The env guard serialises tests that set process environment variables.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn emulator_operations_use_the_stub_host_and_never_reach_a_remote_one() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`; no other test reads these.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    let seen = stub_host(&runtime, |request| match request["type"].as_str() {
        Some("extensions.list") => {
            json!({"ok": true, "extensions": [{"id": "kytyps5", "name": "KytyPS5", "version": "1.0.0", "status": "ready", "schema": []}]})
        }
        Some("page.get") => {
            json!({"ok": true, "page": {"revision": "r", "sections": [{"id": "general", "surface": "panel", "title": "General", "revision": "0123456789abcdef", "items": [{"id": "speed", "kind": "number", "label": "Speed", "scope": "machine", "value": 2, "from": "machine"}, {"id": "vsync", "kind": "switch", "label": "Vsync", "scope": "device", "value": true, "from": "default"}]}]}})
        }
        Some("page.set") => json!({"ok": true, "page": {"sections": []}}),
        Some("extensions.install") => json!({"ok": true, "id": "kytyps5", "version": "1.0.0"}),
        _ => json!({"ok": true}),
    });
    let call = |op: &str, payload: Value| {
        let op = op.to_owned();
        async move { dispatch(op, payload).await }
    };
    let list = call("extensions.list", json!({})).await.unwrap();
    assert_eq!(
        (list["hostId"].clone(), list["extensions"][0]["id"].clone()),
        (json!("local"), json!("kytyps5"))
    );
    // Install needs the confirmation before anything is sent.
    let before = seen.lock().unwrap().len();
    let refused = call(
        "extensions.install",
        json!({"url": "https://github.com/o/r", "commit": "a".repeat(40)}),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("runs as your user"), "{refused}");
    assert_eq!(seen.lock().unwrap().len(), before);
    let installed = call("extensions.install", json!({"url": "https://github.com/o/r", "commit": "a".repeat(40), "confirmRunsAsUser": true})).await.unwrap();
    assert_eq!(installed["id"], "kytyps5");
    let request = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        (&request["type"], &request["confirm_runs_as_user"]),
        (&json!("extensions.install"), &json!(true))
    );
    // Installs and removals stay local.
    let before = seen.lock().unwrap().len();
    for (op, payload) in [
        (
            "extensions.remove",
            json!({"hostId": "remote", "id": "kytyps5"}),
        ),
        (
            "extensions.install",
            json!({"hostId": "remote", "url": "https://github.com/o/r", "commit": "a", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.inspect",
            json!({"hostId": "remote", "url": "https://github.com/o/r"}),
        ),
    ] {
        assert!(call(op, payload).await.is_err(), "{op}");
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        before,
        "a remote operation reached the local host"
    );
    // Export and import round trip through the extension page.
    let file = runtime.join("config.json");
    call(
        "configuration.export",
        json!({"id": "kytyps5", "path": file}),
    )
    .await
    .unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({"extension": "kytyps5", "values": {"speed": 2}})
    );
    assert!(
        call("configuration.import", json!({"id": "other", "path": file}))
            .await
            .is_err()
    );
    call(
        "configuration.import",
        json!({"id": "kytyps5", "path": file}),
    )
    .await
    .unwrap();
    let set = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        set,
        json!({"type": "page.set", "extension": "kytyps5", "section": "general", "revision": "0123456789abcdef", "values": {"speed": 2}})
    );
    // The old emulator operations are gone.
    for kind in ["get-emulator-preferences", "set-emulator-preferences"] {
        assert!(
            call("control", json!({"type": kind})).await.is_err(),
            "{kind}"
        );
    }
}
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn emulator_release_operations_reach_this_device_only_and_validate_their_input() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`; no other test reads these.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    let seen = stub_host(&runtime, |request| match request["type"].as_str() {
        Some("extensions.install_release") => json!({"ok": true, "job_id": "j1"}),
        _ => json!({"ok": true, "channel": "stable", "channels": {}, "releases": []}),
    });
    let call = |op: &str, payload: Value| {
        let op = op.to_owned();
        async move { dispatch(op, payload).await }
    };
    let last = || seen.lock().unwrap().last().unwrap().clone();
    call("extensions.releases", json!({"id": "kytyps5"}))
        .await
        .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.releases", "id": "kytyps5"})
    );
    call(
        "extensions.releases",
        json!({"id": "kytyps5", "refresh": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.releases", "id": "kytyps5", "refresh": true})
    );
    // Any channel id the emulator may declare; the host checks that it does.
    call(
        "extensions.set_channel",
        json!({"id": "kytyps5", "channel": "testing"}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.set_channel", "id": "kytyps5", "channel": "testing"})
    );
    assert!(
        call(
            "extensions.set_channel",
            json!({"id": "kytyps5", "channel": "Not An Id"}),
        )
        .await
        .is_err()
    );
    call(
        "extensions.skip_update",
        json!({"id": "kytyps5", "version": "0.8.0-testing.1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.skip_update", "id": "kytyps5", "version": "0.8.0-testing.1"})
    );
    let started = call(
        "extensions.install_release",
        json!({"id": "kytyps5", "tag": "v0.7.0", "confirmRunsAsUser": true}),
    )
    .await
    .unwrap();
    assert_eq!(started["job_id"], "j1");
    assert_eq!(
        last(),
        json!({"type": "extensions.install_release", "id": "kytyps5", "tag": "v0.7.0", "confirm_runs_as_user": true})
    );
    // A first install names the repository instead of an installed emulator.
    call(
        "extensions.install_release",
        json!({"url": "https://github.com/o/r", "tag": "v0.8.0-preview.20261115", "confirmRunsAsUser": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.install_release", "url": "https://github.com/o/r", "tag": "v0.8.0-preview.20261115", "confirm_runs_as_user": true})
    );
    // The add dialog's channel rides with a first install.
    call(
        "extensions.install_release",
        json!({"url": "https://github.com/o/r", "tag": "v0.8.0-testing.1", "channel": "testing", "confirmRunsAsUser": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.install_release", "url": "https://github.com/o/r", "tag": "v0.8.0-testing.1", "channel": "testing", "confirm_runs_as_user": true})
    );
    // A package tree in a folder on this device (extension development).
    call(
        "extensions.install_local",
        json!({"path": "/work/ext", "confirmRunsAsUser": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.install_local", "path": "/work/ext", "confirm_runs_as_user": true})
    );
    let before = seen.lock().unwrap().len();
    for (op, payload) in [
        ("extensions.install_local", json!({"path": "/work/ext"})),
        (
            "extensions.install_local",
            json!({"hostId": "remote", "path": "/work/ext", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.install_local",
            json!({"confirmRunsAsUser": true}),
        ),
        (
            "extensions.install_release",
            json!({"url": "https://github.com/o/r", "tag": "v1", "channel": "Alpha", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.releases",
            json!({"hostId": "remote", "id": "kytyps5"}),
        ),
        ("extensions.releases", json!({"id": "Ky ty"})),
        (
            "extensions.set_channel",
            json!({"id": "kytyps5", "channel": "a_b"}),
        ),
        (
            "extensions.set_channel",
            json!({"hostId": "remote", "id": "kytyps5", "channel": "testing"}),
        ),
        ("extensions.skip_update", json!({"id": "kytyps5"})),
        (
            "extensions.skip_update",
            json!({"id": "kytyps5", "version": "1.0 rc"}),
        ),
        (
            "extensions.install_release",
            json!({"id": "kytyps5", "tag": "v1.0.0"}),
        ),
        (
            "extensions.install_release",
            json!({"id": "kytyps5", "tag": "v1.0.0", "confirmRunsAsUser": false}),
        ),
        (
            "extensions.install_release",
            json!({"id": "kytyps5", "tag": "--force", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.install_release",
            json!({"id": "kytyps5", "tag": "a b", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.install_release",
            json!({"tag": "v1.0.0", "confirmRunsAsUser": true}),
        ),
        (
            "extensions.install_release",
            json!({"hostId": "remote", "id": "kytyps5", "tag": "v1.0.0", "confirmRunsAsUser": true}),
        ),
    ] {
        assert!(call(op, payload.clone()).await.is_err(), "{op} {payload}");
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        before,
        "a refused operation reached the host"
    );
}
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn emulator_management_operations_reach_this_device_only_and_validate_their_input() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`; no other test reads these.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    let seen = stub_host(&runtime, |request| match request["type"].as_str() {
        Some("extensions.icon") => {
            json!({"ok": true, "content_type": "image/svg+xml", "data": "PHN2Zy8+"})
        }
        Some("start-local-game") => json!({"ok": true}),
        _ => json!({"ok": true}),
    });
    let call = |op: &str, payload: Value| {
        let op = op.to_owned();
        async move { dispatch(op, payload).await }
    };
    let last = || seen.lock().unwrap().last().unwrap().clone();
    // Remove keeps the data unless asked.
    call("extensions.remove", json!({"id": "kytyps5"}))
        .await
        .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.remove", "id": "kytyps5"})
    );
    call(
        "extensions.remove",
        json!({"id": "kytyps5", "deleteData": true}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.remove", "id": "kytyps5", "delete_data": true})
    );
    call("extensions.check_updates", json!({})).await.unwrap();
    assert_eq!(last(), json!({"type": "extensions.check_updates"}));
    call("extensions.check_updates", json!({"id": "kytyps5"}))
        .await
        .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.check_updates", "id": "kytyps5"})
    );
    call("extensions.rollback", json!({"id": "kytyps5"}))
        .await
        .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.rollback", "id": "kytyps5"})
    );
    call(
        "extensions.set_enabled",
        json!({"id": "kytyps5", "enabled": false}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "extensions.set_enabled", "id": "kytyps5", "enabled": false})
    );
    assert!(
        call(
            "extensions.set_enabled",
            json!({"id": "kytyps5", "enabled": "no"})
        )
        .await
        .is_err()
    );
    // The icon comes back as a data URL; a wrong type or bad key never reaches the host.
    let icon = call(
        "extensions.icon",
        json!({"id": "kytyps5", "key": "general"}),
    )
    .await
    .unwrap();
    assert_eq!(icon["dataUrl"], "data:image/svg+xml;base64,PHN2Zy8+");
    assert!(icon_data_url(&json!({"content_type": "text/html", "data": "AAAA"})).is_err());
    assert!(icon_data_url(&json!({"content_type": "image/png", "data": "***"})).is_err());
    let before = seen.lock().unwrap().len();
    assert!(
        call("extensions.icon", json!({"id": "kytyps5", "key": "../x"}))
            .await
            .is_err()
    );
    assert!(
        call("extensions.icon", json!({"id": "Ky ty", "key": "a"}))
            .await
            .is_err()
    );
    let n = seen.lock().unwrap().len();
    call("extensions.install", json!({"url": "https://github.com/o/r", "commit": "a".repeat(40), "confirmRunsAsUser": true, "repair": true})).await.unwrap();
    assert_eq!(last()["repair"], true);
    call("extensions.install", json!({"url": "https://github.com/o/r", "commit": "a".repeat(40), "confirmRunsAsUser": true})).await.unwrap();
    assert!(last().get("repair").is_none());
    assert_eq!(seen.lock().unwrap().len(), n + 2);
    let after = seen.lock().unwrap().len();
    for (op, payload) in [
        (
            "extensions.remove",
            json!({"hostId": "remote", "id": "kytyps5", "deleteData": true}),
        ),
        ("extensions.check_updates", json!({"hostId": "remote"})),
        (
            "extensions.rollback",
            json!({"hostId": "remote", "id": "kytyps5"}),
        ),
        (
            "extensions.set_enabled",
            json!({"hostId": "remote", "id": "kytyps5", "enabled": true}),
        ),
    ] {
        assert!(call(op, payload).await.is_err(), "{op}");
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        after,
        "a refused operation reached the host"
    );
    assert_eq!(before + 2, after);
    call(
        "receiver.start",
        json!({"gameId": "g1", "launchAction": "cheats"}),
    )
    .await
    .unwrap();
    assert_eq!(last()["launch_action"], "cheats");
    call("receiver.start", json!({"gameId": "g1"}))
        .await
        .unwrap();
    assert!(last().get("launch_action").is_none());
    let sent = seen.lock().unwrap().len();
    assert!(
        call(
            "receiver.start",
            json!({"gameId": "g1", "launchAction": "a b"})
        )
        .await
        .is_err()
    );
    assert_eq!(seen.lock().unwrap().len(), sent);
    // A launch variant rides the local launch request; a bad id is refused first.
    assert_eq!(launch_action(&json!({})).unwrap(), None);
    assert_eq!(
        launch_action(&json!({"launchAction": "cheats"}))
            .unwrap()
            .as_deref(),
        Some("cheats")
    );
    assert!(launch_action(&json!({"launchAction": "--x y"})).is_err());
    assert!(launch_action(&json!({"launchAction": ""})).is_err());
}
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn stopping_the_owned_host_asks_it_to_shut_down_first() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    // The serving process must itself be our Child: a test-process socket with an
    // unrelated sleep Child would bypass the real peer-PID ownership boundary.
    let child = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import json, os, pathlib, socket, sys
root = pathlib.Path(sys.argv[1])
folder = root / "SOCKETS"
folder.mkdir(mode=0o700)
server = socket.socket(socket.AF_UNIX)
server.bind(str(folder / "control.sock"))
os.chmod(folder / "control.sock", 0o600)
server.settimeout(10)
server.listen(1)
(root / "ready").touch()
connection, _ = server.accept()
request = json.loads(connection.makefile("rb").readline())
(root / "seen.json").write_text(json.dumps(request))
body = b'{"ok":true}'
header = {"status":200,"content_type":"application/json","length":len(body)}
connection.sendall(json.dumps(header).encode() + b"\n" + body)
connection.close()
server.close()
"#
            .replace("SOCKETS", crate::instance().unwrap().daemon_directory),
        )
        .arg(&runtime)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !runtime.join("ready").exists() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    lock().unwrap().backend = Some(child);
    stop_child(false).await.unwrap();
    let seen: Value =
        serde_json::from_slice(&std::fs::read(runtime.join("seen.json")).unwrap()).unwrap();
    assert_eq!(seen, json!({"type":"shutdown"}));
    assert!(lock().unwrap().backend.is_none());
}
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn stopping_falls_back_to_sigterm_when_shutdown_fails() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    // No control socket: `shutdown` cannot be delivered.
    let child = Command::new("sleep")
        .arg("600")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    lock().unwrap().backend = Some(child);
    stop_child(false).await.unwrap();
    assert!(lock().unwrap().backend.is_none());
}
/// closing the app stops its own work only; Exit MyGS stops the host.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn desktop_shutdown_leaves_the_host_running() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
    }
    let seen = stub_host(
        &runtime,
        |_| json!({"ok": true, "management_operations_active": true, "operation":"cloud-recovery"}),
    );
    dispatch_typed("shutdown".into(), json!({})).await.unwrap();
    assert!(seen.lock().unwrap().is_empty());
    let error = dispatch_typed("shutdown".into(), json!({"exitMygs":true}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "management-active");
    assert_eq!(error["category"], "conflict");
    let kinds: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| r["type"].clone())
        .collect();
    assert!(!kinds.contains(&json!("shutdown")), "{kinds:?}");
}
/// Hosting off and on are host switches, never a host stop.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn hosting_off_and_on_switch_hosting_and_keep_the_host() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
        std::env::remove_var("MYGS_SYSTEMCTL");
    }
    let playing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let game = playing.clone();
    let seen = stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("hosting.disable") => json!({"ok": true, "hosting": false}),
        Some("hosting.enable") => json!({"ok": true, "hosting": true}),
        _ => json!({"ok": true, "stop_after_game": false,
            "stream_game_running": game.load(std::sync::atomic::Ordering::SeqCst)}),
    });
    let kinds = || -> Vec<Value> {
        seen.lock()
            .unwrap()
            .iter()
            .map(|r| r["type"].clone())
            .filter(|kind| kind != "status")
            .collect()
    };
    let stopped = dispatch("backend.stop".into(), json!({"afterGame": false}))
        .await
        .unwrap();
    assert_eq!(stopped["hosting"], false);
    assert_eq!(kinds(), [json!("hosting.disable")]);
    dispatch("backend.stop".into(), json!({})).await.unwrap();
    dispatch("backend.stop".into(), json!({"afterGame": true}))
        .await
        .unwrap();
    assert_eq!(
        kinds(),
        [
            json!("hosting.disable"),
            json!("hosting.disable"),
            json!("stop-after-game")
        ]
    );
    // "End game and stop hosting" ends the game, then turns hosting off.
    seen.lock().unwrap().clear();
    playing.store(true, std::sync::atomic::Ordering::SeqCst);
    dispatch("backend.stop".into(), json!({"afterGame": false}))
        .await
        .unwrap();
    assert_eq!(kinds(), [json!("stop-game"), json!("hosting.disable")]);
    playing.store(false, std::sync::atomic::Ordering::SeqCst);
    seen.lock().unwrap().clear();
    let started = dispatch("backend.start".into(), json!({})).await.unwrap();
    assert_eq!(started["ok"], true);
    let sent = kinds();
    assert_eq!(sent.last().unwrap(), &json!("hosting.enable"), "{sent:?}");
    assert!(!sent.contains(&json!("shutdown")), "{sent:?}");
}
#[test]
fn host_log_is_in_the_app_data_dir() {
    let _env = lock_env();
    // SAFETY: serialised by `lock_env`.
    unsafe { std::env::remove_var("XDG_DATA_HOME") };
    assert_eq!(
        host_log_path(Path::new("/h")),
        Path::new("/h/.local/share/mygs-desktop/host.log")
    );
}
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn page_ops_reach_the_control_socket_or_the_paired_routes() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`; no other test reads these.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
    }
    let seen = stub_host(&runtime, |_| json!({"ok": true}));
    let call = |op: &str, payload: Value| {
        let op = op.to_owned();
        async move { dispatch(op, payload).await }
    };
    let last = || seen.lock().unwrap().last().unwrap().clone();
    call("page.get", json!({"hostId": "local", "game": "g1"}))
        .await
        .unwrap();
    assert_eq!(last(), json!({"type": "page.get", "game": "g1"}));
    call(
        "page.set",
        json!({"hostId": "local", "extension": "kytyps5", "section": "s", "revision": "r", "values": {"a": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "page.set", "extension": "kytyps5", "section": "s", "revision": "r", "values": {"a": 1}})
    );
    call(
        "page.run",
        json!({"hostId": "local", "game": "g1", "item": "x"}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "page.run", "game": "g1", "item": "x"})
    );
    call("page.get", json!({"hostId": "local", "store": "steam"}))
        .await
        .unwrap();
    assert_eq!(last(), json!({"type": "page.get", "store": "steam"}));
    call(
        "page.set",
        json!({"hostId": "local", "store": "fixture", "section": "s", "revision": "r", "values": {"mode": "auto"}}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "page.set", "store": "fixture", "section": "s", "revision": "r", "values": {"mode": "auto"}})
    );
    call(
        "page.run",
        json!({"hostId": "local", "store": "fixture", "item": "open-client"}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type": "page.run", "store": "fixture", "item": "open-client"})
    );
    call(
        "page.job",
        json!({"hostId":"local","extension":"kytyps5","item":"tools.build"}),
    )
    .await
    .unwrap();
    assert_eq!(
        last(),
        json!({"type":"page.job","extension":"kytyps5","item":"tools.build"})
    );
    let before = seen.lock().unwrap().len();
    let refused = call(
        "page.run",
        json!({"hostId": "remote-1", "store": "fixture", "item": "x"}),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("this device only"), "{refused}");
    assert!(
        call(
            "page.get",
            json!({"hostId": "local", "game": "g1", "extension": "kytyps5"})
        )
        .await
        .is_err()
    );
    assert_eq!(seen.lock().unwrap().len(), before);
}
#[test]
fn page_remote_requests_name_the_paired_routes() {
    let id = "ab".repeat(32);
    assert_eq!(
        remote_page_request("page.get", &json!({"hostId": "h1", "game": id})).unwrap(),
        json!({"hostId": "h1", "method": "GET", "path": format!("/mygs/v1/games/{id}/page")})
    );
    assert_eq!(
        remote_page_request(
            "page.set",
            &json!({"hostId": "h1", "extension": "kytyps5", "section": "s", "revision": "r", "values": {"a": 1}})
        )
        .unwrap(),
        json!({"hostId": "h1", "method": "PUT", "path": "/mygs/v1/extensions/kytyps5/values", "body": {"section": "s", "revision": "r", "values": {"a": 1}}})
    );
    assert!(
        remote_page_request(
            "page.set",
            &json!({"hostId": "h1", "game": id, "section": "s", "revision": "r", "values": []})
        )
        .is_err()
    );
}

#[test]
fn page_job_uses_the_generic_paired_game_route() {
    let game = "ab".repeat(32);
    let p = json!({"hostId":"h1","game":game,"item":"cheats.build"});
    assert_eq!(
        remote_page_request("page.job", &p).unwrap(),
        json!({"hostId":"h1","method":"POST","path":format!("/mygs/v1/games/{game}/jobs/cheats.build")})
    );
    for invalid in [
        json!({"hostId":"h1","extension":"testemu","item":"tools.build"}),
        json!({"hostId":"h1","game":game,"extension":"testemu","item":"tools.build"}),
        json!({"hostId":"h1","game":"ab","item":"cheats.build"}),
        json!({"hostId":"h1","game":"AB".repeat(32),"item":"cheats.build"}),
        json!({"hostId":"h1","game":game,"item":"Bad.item"}),
        json!({"hostId":"h1","game":game,"item":"bad/item"}),
    ] {
        assert!(remote_page_request("page.job", &invalid).is_err());
    }
    // m2: an ordinary game action has its own paired route.
    assert_eq!(
        remote_page_request("page.run", &p).unwrap(),
        json!({"hostId":"h1","method":"POST","path":format!("/mygs/v1/games/{game}/actions/cheats.build")})
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn live_overlay_bridge_forwards_only_the_local_values_and_keeps_partial_refusal() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    // SAFETY: serialised by `lock_env`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::remove_var("MYGS_INSTANCE");
    }
    let partial = json!({
        "ok": false,
        "message": "The game refused a setting",
        "error": {"category": "conflict", "code": "live-refused", "message": "The game refused a setting", "layer": "game"},
        "applied": {"display.fps": 30},
        "values": {"speed": 2},
        "refused": {"detail": "Busy"}
    });
    let reply = partial.clone();
    let seen = stub_host(&runtime, move |request| {
        if request["values"]["display.fps"] == 60 {
            json!({"ok": true, "applied": [], "values": {}, "refused": {}})
        } else {
            reply.clone()
        }
    });
    let values = json!({"display.fps": 30, "speed": 2, "detail": true});
    let result = dispatch_typed(
        "session.settings.apply".into(),
        json!({"hostId": "local", "game": "ignored", "values": values}),
    )
    .await
    .unwrap();
    assert_eq!(result["error"]["code"], "live-refused");
    assert_eq!(result["error"]["layer"], "game");
    assert_eq!(result, partial);
    assert_eq!(
        *seen.lock().unwrap(),
        [json!({"type": "session.settings.apply", "values": values})]
    );

    let refused = dispatch_typed(
        "session.settings.apply".into(),
        json!({"hostId": "remote", "values": values}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused["code"], "owner-only");
    assert_eq!(seen.lock().unwrap().len(), 1);

    let invalid = dispatch_typed(
        "session.settings.apply".into(),
        json!({"hostId": "local", "values": {"display.fps": 60}}),
    )
    .await
    .unwrap_err();
    assert_eq!(invalid["code"], "store-failed");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn continue_here_starts_the_receiver_on_loopback_with_take_over() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    let receiver = runtime.join("receiver");
    std::fs::write(
        &receiver,
        "#!/bin/sh\nif [ \"$1\" = --display-mode ]; then\n  echo '[1920,1080]'\n  exit\nfi\nprintf '%s\\n' \"$@\" > \"$0.args\"\ncat > \"$0.stdin\"\nprintf '%s\\n' '{\"ok\":true,\"running\":\"cup\"}'\n",
    )
    .unwrap();
    make_executable(&receiver);
    // SAFETY: serialised by lock_env.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::set_var("MYGS_CLIENT_BINARY", &receiver);
    }
    let token = "a".repeat(64);
    let device = "00000000-0000-4000-8000-000000000001";
    let grant = json!({"ok":true,"port":12345,"certificate_der":"aabb",
        "device":device,"token":token,"name":"GamingPc"});
    crate::bridge::group::forget_key();
    let me = mss_transport::ServerIdentity::generate().unwrap();
    let key = json!({"certificate": mss_transport::cursor::hex(me.certificate_der()),
        "key": mss_transport::cursor::hex(me.private_key_der())});
    let seen = stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("session.continue-here") => grant.clone(),
        Some("group.device-key") => key.clone(),
        // The game's own audio codec on this device replaces the general one.
        Some("settings.resolve") => json!({"ok":true,"values":{
            "streaming.audio_codec":{"value":"pcm","source":"game_on_device"}}}),
        _ => json!({"ok":false,"error":"unexpected request"}),
    });
    let original = {
        let mut state = lock().unwrap();
        std::mem::replace(
            &mut state.store.settings["receiver"],
            json!({
                "width":1280,"height":720,"fps":60,"windowed":true,"audioCodec":"opus",
            }),
        )
    };
    let reply = dispatch(
        "receiver.continue_here".into(),
        json!({"gameId":"cup","takeOverFrom":{"game":"cup","device":"tv"}}),
    )
    .await;
    lock().unwrap().store.settings["receiver"] = original;
    // SAFETY: serialised by lock_env.
    unsafe { std::env::remove_var("MYGS_CLIENT_BINARY") };
    assert_eq!(reply.unwrap()["running"], "cup");
    stop_child(true).await.unwrap();
    // This device's key is fetched once per process: another test may have fetched it.
    let seen: Vec<Value> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request["type"] != "group.device-key")
        .cloned()
        .collect();
    assert_eq!(
        seen,
        [
            json!({"type":"settings.resolve","gameId":"cup"}),
            json!({"type":"session.continue-here"})
        ]
    );
    let args = std::fs::read_to_string(runtime.join("receiver.args")).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "127.0.0.1:12345",
            "launch",
            "cup",
            "--play",
            "--width",
            "1280",
            "--height",
            "720",
            "--fps",
            "60",
            // The fixed delivery values ride on every launch.
            "--late-window",
            "80",
            "--audio-codec",
            "pcm",
            "--video-transport",
            "udp",
            "--fec-scheme",
            "auto",
            "--loss-recovery",
            "request",
            "--frame-cap",
            "single",
            "--packet-size",
            "standard",
            "--media-encryption",
            "auto",
            "--decoder",
            "auto",
            "--pacing",
            "on",
            "--early-loss",
            "on",
            "--audio-fec",
            "on",
            "--background-pads",
            "on",
            "--take-over",
            "--take-over-from",
            r#"{"device":"tv","game":"cup"}"#,
        ]
    );
    let bootstrap: Value =
        serde_json::from_slice(&std::fs::read(runtime.join("receiver.stdin")).unwrap()).unwrap();
    // The keys go over stdin only: the host's certificate, this device's key, the grant.
    assert_eq!(bootstrap["certificate"], "aabb");
    assert_eq!(
        bootstrap["grant"],
        json!({"device": device, "token": token})
    );
    assert!(
        bootstrap["identity"]["key"]
            .as_str()
            .is_some_and(|k| !k.is_empty())
    );
    assert!(!args.contains(&token));
}

/// Play here of the game a device streams from this host: the host answers the local start
/// with a Continue here grant and this host's own player starts on it (Slime Rancher 2,
/// 17 December 2026, was refused host-busy).
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn play_here_of_a_game_a_device_streams_starts_the_player_on_the_grant() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    let receiver = runtime.join("receiver");
    std::fs::write(
        &receiver,
        "#!/bin/sh\nif [ \"$1\" = --display-mode ]; then\n  echo '[1920,1080]'\n  exit\nfi\nprintf '%s\\n' \"$@\" > \"$0.args\"\ncat > \"$0.stdin\"\nprintf '%s\\n' '{\"ok\":true,\"running\":\"cup\"}'\n",
    )
    .unwrap();
    make_executable(&receiver);
    // SAFETY: serialised by lock_env.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::set_var("MYGS_CLIENT_BINARY", &receiver);
    }
    let token = "b".repeat(64);
    let grant = json!({"ok":true,"port":23456,"certificate_der":"aabb",
        "device":"00000000-0000-4000-8000-000000000002","token":token,"name":"GamingPc",
        "continue_here":true});
    crate::bridge::group::forget_key();
    let me = mss_transport::ServerIdentity::generate().unwrap();
    let key = json!({"certificate": mss_transport::cursor::hex(me.certificate_der()),
        "key": mss_transport::cursor::hex(me.private_key_der())});
    let seen = stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("start-local-game") => grant.clone(),
        Some("group.device-key") => key.clone(),
        Some("settings.resolve") => json!({"ok":true,"values":{}}),
        _ => json!({"ok":true}),
    });
    let reply = dispatch(
        "receiver.start".into(),
        json!({"hostId":"local","gameId":"cup","resume":false}),
    )
    .await;
    // SAFETY: serialised by lock_env.
    unsafe { std::env::remove_var("MYGS_CLIENT_BINARY") };
    let reply = reply.unwrap();
    stop_child(true).await.unwrap();
    assert_eq!(reply["phase"], "accepted", "{reply}");
    assert!(reply.get("generation").is_none());
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|request| request["type"] == "start-local-game")
    );
    let args = std::fs::read_to_string(runtime.join("receiver.args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[..3], ["127.0.0.1:23456", "launch", "cup"]);
    assert_eq!(args.last(), Some(&"--take-over"));
    assert!(!args.contains(&"--windowed"));
    let bootstrap: Value =
        serde_json::from_slice(&std::fs::read(runtime.join("receiver.stdin")).unwrap()).unwrap();
    assert_eq!(bootstrap["grant"]["token"], json!(token));
}

/// Continue here for a game played on this host's own screen that a device plays: the host
/// gives it back to the window and no receiver starts.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn continue_here_for_the_hosts_own_game_starts_no_receiver() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().canonicalize().unwrap();
    let receiver = runtime.join("receiver");
    std::fs::write(
        &receiver,
        "#!/bin/sh\nif [ \"$1\" = --display-mode ]; then\n  echo '[1920,1080]'\n  exit\nfi\ntouch \"$0.started\"\n",
    )
    .unwrap();
    make_executable(&receiver);
    // SAFETY: serialised by lock_env.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", runtime.join("config"));
        std::env::set_var("MYGS_CLIENT_BINARY", &receiver);
    }
    let seen = stub_host(&runtime, move |request| match request["type"].as_str() {
        Some("session.continue-here") => json!({"ok":true,"window":true}),
        Some("settings.resolve") => json!({"ok":true,"values":{}}),
        _ => json!({"ok":false,"error":"unexpected request"}),
    });
    let reply = dispatch(
        "receiver.continue_here".into(),
        json!({"gameId":"cup","takeOverFrom":{"game":"cup","device":"tv"}}),
    )
    .await
    .unwrap();
    // SAFETY: serialised by lock_env.
    unsafe { std::env::remove_var("MYGS_CLIENT_BINARY") };
    assert_eq!(reply["local"], true);
    assert_eq!(reply["running"], "cup");
    assert!(!runtime.join("receiver.started").exists(), "no receiver");
    assert!(
        seen.lock()
            .unwrap()
            .contains(&json!({"type":"session.continue-here"}))
    );
}

/// The pad thread reads `receiver_running` instead of locking State every tick: it follows
/// start, stop and a receiver that exits on its own, with nobody asking for its status.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn the_receiver_running_flag_follows_start_stop_and_exit() {
    let _env = lock_env();
    let dir = tempfile::tempdir().unwrap();
    let playing = dir.path().join("playing");
    std::fs::write(
        &playing,
        "#!/bin/sh\nprintf '%s\\n' '{\"ok\":true,\"running\":\"g\"}'\nexec sleep 30\n",
    )
    .unwrap();
    make_executable(&playing);
    let mut command = Command::new(&playing);
    // A test run started in the background ignores SIGINT, and so would this stand-in.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    start_receiver(command, b"{}").await.unwrap();
    assert!(receiver_running());
    stop_child(true).await.unwrap();
    assert!(!receiver_running());

    let ends = dir.path().join("ends");
    std::fs::write(
        &ends,
        "#!/bin/sh\nprintf '%s\\n' '{\"ok\":true,\"running\":\"g\"}'\n",
    )
    .unwrap();
    make_executable(&ends);
    start_receiver(Command::new(&ends), b"{}").await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while receiver_running() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!receiver_running());
    stop_child(true).await.unwrap();
}
