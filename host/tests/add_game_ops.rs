//! The Add game wizard's host operations over the real control socket: `local.inspect`,
//! `local.fix_executable`, `local.update` and the `identity.*` family. Hermetic: the
//! sources are switched off before the host starts, so nothing reaches the network, and
//! the fixture files live in a temporary directory.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use mygs_host::host_daemon::wire;
use pinned_host::*;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::Instant;

async fn op(socket: &Path, request: Value) -> Value {
    let (_, bytes) = tokio::time::timeout(Duration::from_secs(20), wire::call(socket, &request))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn png() -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend(600u32.to_be_bytes());
    data.extend(900u32.to_be_bytes());
    data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    data
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_add_game_operations_inspect_update_identify_and_refuse() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    for dir in [
        "home",
        "config/mygs",
        "data",
        "run",
        "profile",
        "games/shot",
    ] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::set_permissions(base.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        base.join("config/mygs/metadata.json"),
        json!({"version": 1, "sources": {"steam-store": {"enabled": false}}}).to_string(),
    )
    .unwrap();
    let log = fs::File::create(base.join("host.log")).unwrap();
    let mut host = mygs_host_async_in(base)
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
        .unwrap();
    let control = base
        .join("run")
        .join(mygs_library::layout::SOCKETS)
        .join("control.sock");
    let api = base
        .join("run")
        .join(mygs_library::layout::SOCKETS)
        .join("api.sock");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !control.exists() || !api.exists() {
        assert!(Instant::now() < deadline, "host did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // local.inspect: a shortcut resolves to its program, arguments and title.
    let app = base.join("games/shot/ShotLauncher-v1.0.0-rc.2-x86_64.AppImage");
    let mut elf = b"\x7fELF\x02\x01\x01\0AI\x02".to_vec();
    elf.resize(64, 0);
    fs::write(&app, &elf).unwrap();
    let entry = base.join("shot.desktop");
    fs::write(
        &entry,
        format!(
            "[Desktop Entry]\nName=Shot\nExec=\"{}\" --play %U\nPath={}\n",
            app.display(),
            base.join("games/shot").display()
        ),
    )
    .unwrap();
    let shortcut = op(&control, json!({"type": "local.inspect", "path": entry})).await;
    let inspection = &shortcut["inspection"];
    assert_eq!(shortcut["ok"], true, "{shortcut}");
    assert_eq!(inspection["kind"], "desktop");
    assert_eq!(inspection["platform"], "native");
    assert_eq!(inspection["args"], json!(["--play"]));
    assert_eq!(inspection["title"], "Shot");
    assert_eq!(inspection["executable"], json!(app));
    // A file without the exec bit says so, and local.fix_executable sets it.
    let direct = op(&control, json!({"type": "local.inspect", "path": app})).await;
    assert_eq!(direct["inspection"]["kind"], "appimage", "{direct}");
    assert_eq!(direct["inspection"]["title"], "Shot Launcher");
    assert_eq!(direct["inspection"]["executable_bit"], false);
    assert!(
        direct["inspection"]["notes"]
            .to_string()
            .contains("not-executable")
    );
    let fixed = op(
        &control,
        json!({"type": "local.fix_executable", "path": app}),
    )
    .await;
    assert_eq!(fixed["ok"], true, "{fixed}");
    assert_eq!(
        fs::metadata(&app).unwrap().permissions().mode() & 0o100,
        0o100
    );
    // Relative and missing paths are refused, and nothing was run.
    for (path, code) in [
        ("rel/game", "unsupported"),
        ("/nonexistent/game", "storage"),
    ] {
        let refused = op(&control, json!({"type": "local.inspect", "path": path})).await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["error"]["code"], code, "{refused}");
    }

    // local.add then local.update: the record changes, its id does not.
    let program = base.join("games/shot/run.sh");
    executable(&program, "#!/bin/sh\nexit 0\n");
    let added = op(
        &control,
        json!({"type": "local.add", "name": "Shot", "executable": program,
               "cwd": base.join("games/shot")}),
    )
    .await;
    assert_eq!(added["ok"], true, "{added}");
    let game = added["gameId"].as_str().unwrap().to_owned();
    let updated = op(
        &control,
        json!({"type": "local.update", "gameId": game, "name": "Shot 2", "args": ["--x"]}),
    )
    .await;
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["gameId"], game);
    assert_eq!(updated["game"]["name"], "Shot 2");
    assert_eq!(updated["game"]["args"], json!(["--x"]));
    let bad = op(
        &control,
        json!({"type": "local.update", "gameId": game, "executable": "rel"}),
    )
    .await;
    assert_eq!(bad["ok"], false, "{bad}");

    // identity.search: a source without a key is listed, never an error.
    let found = op(
        &control,
        json!({"type": "identity.search", "query": "zelda"}),
    )
    .await;
    assert_eq!(found["ok"], true, "{found}");
    assert_eq!(found["results"], json!([]));
    assert_eq!(found["sources"], json!([]));
    assert_eq!(
        found["unavailable"],
        json!([{"source": "igdb", "code": "account"}])
    );
    let empty = op(&control, json!({"type": "identity.search", "query": "  "})).await;
    assert_eq!(empty["error"]["code"], "unsupported", "{empty}");

    // identity.edit: a title and the owner's own image, then the library and art route show them.
    let revision = |v: Value| v["library"].as_u64().unwrap();
    let before = revision(op(&control, json!({"type": "library.changes"})).await);
    let image = base.join("mine.png");
    fs::write(&image, png()).unwrap();
    let edited = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "name": "Mine", "cover_file": image}),
    )
    .await;
    assert_eq!(edited["ok"], true, "{edited}");
    let art = edited["selected"]["cover"].as_str().unwrap().to_owned();
    assert_eq!(art.len(), 64);
    assert!(revision(op(&control, json!({"type": "library.changes"})).await) > before);
    let library = wire::call(&api, &json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await
        .unwrap()
        .1;
    let library: Value = serde_json::from_slice(&library).unwrap();
    let listed = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Mine")
        .unwrap_or_else(|| panic!("{library}"));
    assert_eq!(listed["matched"], "manual");
    for id in [listed["id"].as_str().unwrap(), art.as_str()] {
        let (header, body) = wire::call(
            &api,
            &json!({"method": "GET", "path": format!("/mygs/v1/art/{id}/cover")}),
        )
        .await
        .unwrap();
        assert_eq!(header["status"], 200, "{id}");
        assert_eq!(body, png());
    }
    // The art store file is private.
    let stored = base.join("config/mygs/art").join(format!("{art}.source"));
    assert_eq!(
        fs::metadata(&stored).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let current = op(&control, json!({"type": "identity.art", "gameId": game})).await;
    assert_eq!(current["ok"], true, "{current}");
    assert_eq!(current["selected"]["cover"], art);
    assert_eq!(current["covers"], json!([]));
    assert_eq!(current["logos"], json!([]));
    assert_eq!(current["selected"]["logo"], Value::Null);

    // A logo: the owner's PNG (never a JPEG), on the library and the art route; No logo
    // takes it away.
    let jpeg = base.join("logo.jpg");
    fs::write(&jpeg, b"\xff\xd8\xff\xe0 a jpeg").unwrap();
    let refused = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "logo_file": jpeg}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    let logo = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "logo_file": image}),
    )
    .await;
    assert_eq!(logo["ok"], true, "{logo}");
    assert_eq!(logo["selected"]["logo"].as_str().map(str::len), Some(64));
    let logo_route = || async {
        let library = wire::call(&api, &json!({"method": "GET", "path": "/mygs/v1/library"}))
            .await
            .unwrap()
            .1;
        let library: Value = serde_json::from_slice(&library).unwrap();
        let listed = library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["name"] == "Mine")
            .cloned()
            .unwrap();
        let path = format!("/mygs/v1/art/{}/logo", listed["id"].as_str().unwrap());
        let (header, body) = wire::call(&api, &json!({"method": "GET", "path": path}))
            .await
            .unwrap();
        (listed["logo"].clone(), header["status"].clone(), body)
    };
    assert_eq!(logo_route().await, (json!(true), json!(200), png()));
    let current = op(&control, json!({"type": "identity.art", "gameId": game})).await;
    assert_eq!(current["selected"]["logo"], logo["selected"]["logo"]);
    let none = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "logo": null}),
    )
    .await;
    assert_eq!(none["selected"]["logo"], Value::Null, "{none}");
    let (listed, status, _) = logo_route().await;
    assert_eq!((listed, status), (Value::Null, json!(404)));
    let current = op(&control, json!({"type": "identity.art", "gameId": game})).await;
    assert_eq!(current["selected"]["logo"], Value::Null);

    // Refusals are typed; a text file is not an image; an unknown game is unknown.
    let text = base.join("notes.txt");
    fs::write(&text, "hello").unwrap();
    let refused = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "cover_file": text}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    let unknown = op(
        &control,
        json!({"type": "identity.edit", "gameId": "ab".repeat(32), "name": "x"}),
    )
    .await;
    assert_eq!(unknown["error"]["code"], "game-unknown", "{unknown}");
    let source = op(
        &control,
        json!({"type": "identity.set", "gameId": game, "source": "igdb", "id": "1"}),
    )
    .await;
    assert_eq!(source["error"]["code"], "signin-required", "{source}");

    // Reset clears the owner's record: the library's own name returns.
    let before = revision(op(&control, json!({"type": "library.changes"})).await);
    let reset = op(
        &control,
        json!({"type": "identity.edit", "gameId": game, "reset": true}),
    )
    .await;
    assert_eq!(reset["ok"], true, "{reset}");
    assert!(revision(op(&control, json!({"type": "library.changes"})).await) > before);
    let library = wire::call(&api, &json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await
        .unwrap()
        .1;
    let library: Value = serde_json::from_slice(&library).unwrap();
    assert!(
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "Shot 2")
    );
    let _ = host.kill().await;
}
