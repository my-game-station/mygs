//! Benign installer probes with real local admission and guardian cleanup. No Wine,
//! store account, user game, or saved data is used: the runner executes fixture Python.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use mygs_host::host_daemon::wire;
use pinned_host::*;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::Instant;

async fn op(socket: &Path, request: Value) -> Value {
    let (_, bytes) = tokio::time::timeout(Duration::from_secs(35), wire::call(socket, &request))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
async fn terminal(socket: &Path, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let result = op(
            socket,
            json!({"type":"local.installer.status","sessionId":id}),
        )
        .await;
        if result["session"]["state"] != "running" {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "installer exceeded fixture deadline: {result}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
fn start_host(base: &Path, log_name: &str) -> tokio::process::Child {
    let log = fs::File::create(base.join(log_name)).unwrap();
    mygs_host_async_in(base)
        .args(["host", base.join("profile").to_str().unwrap()])
        .current_dir(base)
        .env("HOME", base.join("home"))
        .env("XDG_CONFIG_HOME", base.join("config"))
        .env("XDG_DATA_HOME", base.join("data"))
        .env("XDG_RUNTIME_DIR", base.join("run"))
        .env("MYGS_HOST_NO_AUTOSTART", "1")
        .env("MYGS_HOST_TEST_LEGACY_PREFIX", "mygs-fixture-none")
        .env_remove("MYGS_HOST_INSTANCE")
        .env_remove("MYGS_LINUX_INSTANCE")
        .env_remove("MYGS_PROFILE_DIR")
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}
#[tokio::test(flavor = "multi_thread")]
async fn installers_register_patch_and_cancel_only_owned_children() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    for dir in [
        "home",
        "config/mygs",
        "data",
        "run",
        "profile",
        "media",
        "media2",
    ] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::set_permissions(base.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
    let wine = base.join("wine");
    fs::write(
        &wine,
        "#!/bin/sh\nif [ \"$1\" = msiexec ]; then shift 2; fi\nexec /usr/bin/python3 \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(base.join("config/mygs/compatibility.json"),json!({"defaultRunner":"wine","family":"wine","version":wine,"customRunnerPaths":[wine],"esync":false,"fsync":false}).to_string()).unwrap();
    let mut host = start_host(base, "host.log");
    let socket = base
        .join("run")
        .join(mygs_library::layout::SOCKETS)
        .join("control.sock");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(
            Instant::now() < deadline,
            "host did not start: {}",
            fs::read_to_string(base.join("host.log")).unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        op(&socket, json!({"type":"local.disc.list"})).await["mounts"],
        json!([])
    );
    let refused = op(
        &socket,
        json!({"type":"local.disc.mount","image":base.join("unapproved.iso")}),
    )
    .await;
    assert_eq!(refused["ok"], false);
    let source = base.join("media/setup.exe");
    fs::write(&source,"import os,pathlib,time\np=pathlib.Path(os.environ['WINEPREFIX'])\n(p/'game.exe').write_text('fixture game')\ntime.sleep(1)\n").unwrap();
    let first = op(
        &socket,
        json!({"type":"local.installer.begin","name":"Fixture","source":source}),
    )
    .await;
    assert_eq!(
        first["ok"],
        true,
        "{first}; {}",
        fs::read_to_string(base.join("host.log")).unwrap()
    );
    let id = first["session"]["id"].as_str().unwrap();
    let env_id = first["session"]["environmentId"].as_str().unwrap();
    let result = terminal(&socket, id).await;
    assert_eq!(result["session"]["state"], "awaitingExecutable", "{result}");
    let prefix = mygs_library::layout::data(&base.join("data"))
        .join("environments")
        .join(env_id);
    let rejected = op(
        &socket,
        json!({"type":"local.installer.finish","sessionId":id,"executable":source}),
    )
    .await;
    assert_eq!(rejected["ok"], false);
    let finish=op(&socket,json!({"type":"local.installer.finish","sessionId":id,"executable":prefix.join("game.exe")})).await;
    assert_eq!(finish["ok"], true, "{finish}");
    let game = finish["gameId"].as_str().unwrap();
    let patch = base.join("media/patch.msi");
    fs::write(&patch,"import os,pathlib,time,sys\n(pathlib.Path(os.environ['WINEPREFIX'])/'patched').write_text('yes')\ntime.sleep(1)\nsys.exit(194)\n").unwrap();
    let patch = op(
        &socket,
        json!({"type":"local.installer.begin","gameId":game,"source":patch}),
    )
    .await;
    assert_eq!(patch["ok"], true, "{patch}");
    assert_eq!(patch["session"]["environmentId"], env_id);
    let patch_id = patch["session"]["id"].as_str().unwrap();
    assert_eq!(
        terminal(&socket, patch_id).await["session"]["state"],
        "awaitingExecutable"
    );
    assert!(prefix.join("patched").exists());
    assert_eq!(op(&socket,json!({"type":"local.installer.finish","sessionId":patch_id,"executable":prefix.join("game.exe")})).await["gameId"],game);
    let failed_source = base.join("media/partial.exe");
    fs::write(&failed_source,"import os,pathlib,time,sys\np=pathlib.Path(os.environ['WINEPREFIX'])\n(p/'recoverable.exe').write_text('partially installed game')\ntime.sleep(1)\nsys.exit(7)\n").unwrap();
    let failed = op(
        &socket,
        json!({"type":"local.installer.begin","name":"Recoverable game","source":failed_source}),
    )
    .await;
    assert_eq!(failed["ok"], true, "{failed}");
    let failed_id = failed["session"]["id"].as_str().unwrap();
    let failed_prefix = mygs_library::layout::data(&base.join("data"))
        .join("environments")
        .join(failed["session"]["environmentId"].as_str().unwrap());
    assert_eq!(
        terminal(&socket, failed_id).await["session"]["state"],
        "failed"
    );
    let pending: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("config/mygs/local-games.json")).unwrap())
            .unwrap();
    assert!(
        pending.to_string().contains(failed_id),
        "Failed or interrupted installers must retain their explicit environment/registration context"
    );
    let recovered=op(&socket,json!({"type":"local.installer.finish","sessionId":failed_id,"executable":failed_prefix.join("recoverable.exe")})).await;
    assert_eq!(
        recovered["ok"], true,
        "The owner can explicitly register files left by a partial install: {recovered}"
    );
    let source = base.join("media/cancel.exe");
    fs::write(&source,"import os,pathlib,subprocess,time\np=pathlib.Path(os.environ['WINEPREFIX'])\nc=subprocess.Popen(['/bin/sleep','12'])\n(p/'child.pid').write_text(str(c.pid))\ntime.sleep(15)\n").unwrap();
    let unrelated_drive = prefix.join("dosdevices/d:");
    std::os::unix::fs::symlink(base.join("media"), &unrelated_drive).unwrap();
    let mut unrelated = tokio::process::Command::new("/bin/sleep")
        .arg("12")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let cancel = op(
        &socket,
        json!({"type":"local.installer.begin","gameId":game,"source":source}),
    )
    .await;
    assert_eq!(cancel["ok"], true, "{cancel}");
    let cancel_id = cancel["session"]["id"].as_str().unwrap();
    assert_eq!(
        op(
            &socket,
            json!({"type":"local.installer.cancel","sessionId":id})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        op(
            &socket,
            json!({"type":"local.installer.status","sessionId":cancel_id})
        )
        .await["session"]["state"],
        "running"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !prefix.join("child.pid").exists() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let media = op(
        &socket,
        json!({"type":"local.installer.media","sessionId":cancel_id,"path":base.join("media")}),
    )
    .await;
    assert_eq!(media["ok"], true, "{media}");
    let media2 = op(
        &socket,
        json!({"type":"local.installer.media","sessionId":cancel_id,"path":base.join("media2")}),
    )
    .await;
    assert_eq!(media2["ok"], true, "{media2}");
    assert_eq!(media2["media"]["drive"], media["media"]["drive"]);
    let cancelled = op(
        &socket,
        json!({"type":"local.installer.cancel","sessionId":cancel_id}),
    )
    .await;
    assert_eq!(cancelled["session"]["state"], "cancelled", "{cancelled}");
    let pid = fs::read_to_string(prefix.join("child.pid")).unwrap();
    let process = Path::new("/proc").join(&pid).join("stat");
    assert!(
        !process.exists()
            || fs::read_to_string(process)
                .unwrap()
                .split(')')
                .nth(1)
                .unwrap()
                .trim_start()
                .starts_with('Z'),
        "owned installer child survived cancellation"
    );
    assert!(!std::path::PathBuf::from(media["media"]["link"].as_str().unwrap()).is_symlink());
    assert!(prefix.join("game.exe").exists());
    assert!(
        unrelated_drive.is_symlink(),
        "foreign media mapping was removed"
    );
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "unrelated child was stopped"
    );
    unrelated.kill().await.unwrap();
    unrelated.wait().await.unwrap();
    // Simulate a daemon crash after an installer wrote files but before it
    // produced a trustworthy completion acknowledgement.
    let interrupted_source = base.join("media/interrupted.exe");
    fs::write(&interrupted_source,"import os,pathlib,time\np=pathlib.Path(os.environ['WINEPREFIX'])\n(p/'interrupted-game.exe').write_text('retained installed bytes')\ntime.sleep(15)\n").unwrap();
    let interrupted=op(&socket,json!({"type":"local.installer.begin","name":"Interrupted game","source":interrupted_source})).await;
    assert_eq!(interrupted["ok"], true, "{interrupted}");
    let interrupted_id = interrupted["session"]["id"].as_str().unwrap();
    let interrupted_prefix = mygs_library::layout::data(&base.join("data"))
        .join("environments")
        .join(interrupted["session"]["environmentId"].as_str().unwrap());
    let ready = Instant::now() + Duration::from_secs(30);
    while !interrupted_prefix.join("interrupted-game.exe").exists() {
        assert!(Instant::now() < ready);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    host.kill().await.unwrap();
    host.wait().await.unwrap();
    host = start_host(base, "host-restarted.log");
    let ready = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(
            tokio::time::timeout(
                Duration::from_millis(300),
                wire::call(&socket, &json!({"type":"status"}))
            )
            .await,
            Ok(Ok(_))
        ) {
            break;
        }
        assert!(Instant::now() < ready, "restarted host did not answer");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let reconciled = terminal(&socket, interrupted_id).await;
    assert_eq!(
        reconciled["session"]["state"], "interrupted",
        "{reconciled}"
    );
    let recovered=op(&socket,json!({"type":"local.installer.finish","sessionId":interrupted_id,"executable":interrupted_prefix.join("interrupted-game.exe")})).await;
    assert_eq!(
        recovered["ok"], true,
        "Restart must retain the files and registration context for owner review: {recovered}"
    );
    assert_eq!(op(&socket, json!({"type":"shutdown"})).await["ok"], true);
    tokio::time::timeout(Duration::from_secs(15), host.wait())
        .await
        .unwrap()
        .unwrap();
}
